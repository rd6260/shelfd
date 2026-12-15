//! Tables of contents: the EPUB 3 navigation document (`<nav epub:type="toc">`)
//! and the EPUB 2 NCX (`<navMap>`). Both become a tree of titles with
//! archive-path targets; mapping targets to sections happens in the caller.

use quick_xml::events::Event;

use super::xml::{self, attr, collapse_ws, push_ref};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawToc {
    pub title: String,
    /// `(archive path, fragment)`
    pub target: Option<(String, Option<String>)>,
    pub children: Vec<RawToc>,
}

/// Open elements while parsing. Only entries carry data.
enum Frame {
    Entry(RawToc),
    /// An element whose text belongs to the nearest entry's title.
    Label,
    /// Any other element (nested lists hide their text from the entry title).
    Other,
}

struct Builder {
    stack: Vec<(String, Frame)>,
    roots: Vec<RawToc>,
}

impl Builder {
    fn new() -> Self {
        Self {
            stack: Vec::new(),
            roots: Vec::new(),
        }
    }

    fn push(&mut self, name: String, frame: Frame) {
        self.stack.push((name, frame));
    }

    fn entry_mut(&mut self) -> Option<&mut RawToc> {
        self.stack.iter_mut().rev().find_map(|(_, f)| match f {
            Frame::Entry(e) => Some(e),
            _ => None,
        })
    }

    /// The entry whose title text is being read, if text here belongs to one.
    fn label_target(&mut self, labels_only: bool) -> Option<&mut RawToc> {
        let mut saw_label = false;
        for (name, frame) in self.stack.iter_mut().rev() {
            match frame {
                Frame::Label => saw_label = true,
                Frame::Entry(e) => return (saw_label || !labels_only).then_some(e),
                Frame::Other if name == "ol" || name == "ul" => return None,
                Frame::Other => {}
            }
        }
        None
    }

    fn text(&mut self, text: &str, labels_only: bool) {
        if let Some(e) = self.label_target(labels_only) {
            e.title.push_str(text);
        }
    }

    /// Close the innermost open element called `name` (and anything left
    /// open inside it: sloppy markup).
    fn end(&mut self, name: &str) {
        let Some(pos) = self.stack.iter().rposition(|(n, _)| n == name) else {
            return;
        };
        while self.stack.len() > pos {
            let (_, frame) = self.stack.pop().expect("len > pos");
            if let Frame::Entry(mut entry) = frame {
                entry.title = collapse_ws(&entry.title);
                self.attach(entry);
            }
        }
    }

    fn attach(&mut self, entry: RawToc) {
        // An entry without a title is no use itself, but its children are.
        let items = if entry.title.is_empty() {
            entry.children
        } else {
            vec![entry]
        };
        match self.entry_mut() {
            Some(parent) => parent.children.extend(items),
            None => self.roots.extend(items),
        }
    }

    fn finish(mut self) -> Vec<RawToc> {
        self.end_all();
        self.roots
    }

    fn end_all(&mut self) {
        if let Some((name, _)) = self.stack.first() {
            let name = name.clone();
            self.end(&name);
        }
    }
}

/// The `toc` nav of an EPUB 3 navigation document at archive path `path`
/// (or its first nav if none is marked as the toc).
pub fn parse_nav(bytes: &[u8], path: &str) -> Vec<RawToc> {
    let mut reader = xml::reader(bytes);
    let mut buf = Vec::new();
    // `(is the toc, entries)` per nav element.
    let mut navs: Vec<(bool, Vec<RawToc>)> = Vec::new();
    let mut current: Option<(bool, Builder)> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = xml::name(&e);
                match (&mut current, name.as_str()) {
                    (None, "nav") => {
                        let is_toc = attr(&e, "type")
                            .is_some_and(|t| t.split_whitespace().any(|t| t == "toc"));
                        current = Some((is_toc, Builder::new()));
                    }
                    (None, _) => {}
                    (Some((_, b)), "li") => b.push(name.clone(), Frame::Entry(RawToc::default())),
                    (Some((_, b)), "a") => {
                        if let Some(entry) = b.entry_mut()
                            && entry.target.is_none()
                        {
                            entry.target =
                                attr(&e, "href").and_then(|h| xml::resolve_href(path, &h));
                        }
                        b.push(name.clone(), Frame::Label);
                    }
                    (Some((_, b)), _) => b.push(name.clone(), Frame::Other),
                }
            }
            Ok(Event::Empty(_)) => {}
            Ok(Event::Text(t)) => {
                if let Some((_, b)) = &mut current {
                    b.text(&t.xml10_content(), false);
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if let Some((_, b)) = &mut current {
                    let mut s = String::new();
                    push_ref(&mut s, &r);
                    b.text(&s, false);
                }
            }
            Ok(Event::End(e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if name == "nav"
                    && let Some((is_toc, b)) = current.take()
                {
                    navs.push((is_toc, b.finish()));
                } else if let Some((_, b)) = &mut current {
                    b.end(&name);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    if let Some((is_toc, b)) = current.take() {
        navs.push((is_toc, b.finish())); // unterminated document
    }
    let pick = navs.iter().position(|(toc, _)| *toc).unwrap_or(0);
    navs.into_iter()
        .nth(pick)
        .map(|(_, e)| e)
        .unwrap_or_default()
}

/// The `navMap` of an EPUB 2 NCX at archive path `path`.
pub fn parse_ncx(bytes: &[u8], path: &str) -> Vec<RawToc> {
    let mut reader = xml::reader(bytes);
    let mut buf = Vec::new();
    let mut b = Builder::new();
    let mut in_map = false;

    let start =
        |b: &mut Builder, in_map: &mut bool, e: &quick_xml::events::BytesStart<'_>, empty: bool| {
            let name = xml::name(e);
            if name == "navmap" {
                *in_map = !empty;
                return;
            }
            if !*in_map {
                return;
            }
            match name.as_str() {
                "content" => {
                    if let Some(entry) = b.entry_mut()
                        && entry.target.is_none()
                    {
                        entry.target = attr(e, "src").and_then(|s| xml::resolve_href(path, &s));
                    }
                    if !empty {
                        b.push(name, Frame::Other);
                    }
                }
                _ if empty => {}
                "navpoint" => b.push(name, Frame::Entry(RawToc::default())),
                "text" => b.push(name, Frame::Label),
                _ => b.push(name, Frame::Other),
            }
        };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => start(&mut b, &mut in_map, &e, false),
            Ok(Event::Empty(e)) => start(&mut b, &mut in_map, &e, true),
            Ok(Event::Text(t)) if in_map => b.text(&t.xml10_content(), true),
            Ok(Event::CData(t)) if in_map => b.text(&t.xml10_content(), true),
            Ok(Event::GeneralRef(r)) if in_map => {
                let mut s = String::new();
                push_ref(&mut s, &r);
                b.text(&s, true);
            }
            Ok(Event::End(e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if name == "navmap" {
                    b.end_all();
                    in_map = false;
                } else if in_map {
                    b.end(&name);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    b.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(title: &str, path: &str, frag: Option<&str>, children: Vec<RawToc>) -> RawToc {
        RawToc {
            title: title.into(),
            target: Some((path.into(), frag.map(str::to_string))),
            children,
        }
    }

    #[test]
    fn nav_document() {
        let nav = r#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body>
          <nav epub:type="landmarks"><ol><li><a href="cover.xhtml">Cover</a></li></ol></nav>
          <nav epub:type="toc" id="toc"><h1>Contents</h1>
            <ol>
              <li><a href="Text/ch1.xhtml">Chapter
                  One &amp; <em>More</em></a></li>
              <li><span>Part Two</span>
                <ol>
                  <li><a href="Text/ch2.xhtml#s1">Two A</a></li>
                  <li><a href="Text/ch2.xhtml#s2">Two B</a></li>
                </ol>
              </li>
              <li><ol><li><a href="Text/ch3.xhtml">Lifted</a></li></ol></li>
              <li><a href="Text/ch4.xhtml"></a></li>
            </ol>
          </nav></body></html>"#;
        assert_eq!(
            parse_nav(nav.as_bytes(), "OEBPS/nav.xhtml"),
            [
                t("Chapter One & More", "OEBPS/Text/ch1.xhtml", None, vec![]),
                RawToc {
                    title: "Part Two".into(),
                    target: None,
                    children: vec![
                        t("Two A", "OEBPS/Text/ch2.xhtml", Some("s1"), vec![]),
                        t("Two B", "OEBPS/Text/ch2.xhtml", Some("s2"), vec![]),
                    ],
                },
                t("Lifted", "OEBPS/Text/ch3.xhtml", None, vec![]),
            ]
        );
    }

    #[test]
    fn nav_without_toc_type_uses_first_nav() {
        let nav = r#"<nav><ol><li><a href="a.xhtml">A</a></li></ol></nav>"#;
        assert_eq!(
            parse_nav(nav.as_bytes(), "nav.xhtml"),
            [t("A", "a.xhtml", None, vec![])]
        );
        assert!(parse_nav(b"<html/>", "nav.xhtml").is_empty());
    }

    #[test]
    fn ncx() {
        let ncx = r#"<ncx><docTitle><text>Book</text></docTitle><navMap>
          <navPoint id="n1" playOrder="1">
            <navLabel><text>Prologue</text></navLabel>
            <content src="Text/pro.xhtml"/>
          </navPoint>
          <navPoint id="n2"><navLabel><text>Part &#8544;</text></navLabel>
            <content src="Text/p1.xhtml#start"/>
            <navPoint id="n3"><navLabel><text>Chapter 1</text></navLabel>
              <content src="Text/c1.xhtml"/></navPoint>
          </navPoint>
        </navMap><pageList><pageTarget><navLabel><text>1</text></navLabel>
          <content src="Text/pro.xhtml#p1"/></pageTarget></pageList></ncx>"#;
        assert_eq!(
            parse_ncx(ncx.as_bytes(), "OEBPS/toc.ncx"),
            [
                t("Prologue", "OEBPS/Text/pro.xhtml", None, vec![]),
                t(
                    "Part Ⅰ",
                    "OEBPS/Text/p1.xhtml",
                    Some("start"),
                    vec![t("Chapter 1", "OEBPS/Text/c1.xhtml", None, vec![])]
                ),
            ]
        );
    }

    #[test]
    fn broken_markup_keeps_what_parsed() {
        let nav =
            r#"<nav epub:type="toc"><ol><li><a href="a.xhtml">A</a><li><a href="b.xhtml">B</a>"#;
        let toc = parse_nav(nav.as_bytes(), "n.xhtml");
        assert_eq!(toc.len(), 1);
        assert_eq!(toc[0].title, "A");
        assert_eq!(toc[0].children, [t("B", "b.xhtml", None, vec![])]);
    }
}
