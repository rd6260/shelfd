//! XHTML content documents to flat [`Block`]s.
//!
//! The conversion keeps structure and meaning, not presentation: block
//! elements become paragraphs, headings, list items, preformatted text,
//! images and rules; inline elements become styled spans and links.
//! Stylesheets are ignored; only inline `style` attributes and old-style
//! `align` are read, for bold/italic/underline/strike and alignment.
//!
//! The parser is lenient like a browser: void elements may lack their `/`,
//! end tags may be missing or mismatched, and HTML entities are known.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};

use super::xml::{self, attr, push_ref};
use crate::formats::ImageKind;
use crate::formats::reflow::{Align, Block, BlockKind, Link, Span, Style};

/// Convert the document at archive path `doc_path`. `sections` maps archive
/// paths of the reading order to section indexes, for internal links.
pub fn convert(bytes: &[u8], doc_path: &str, sections: &HashMap<String, usize>) -> Vec<Block> {
    let mut c = Converter {
        doc_path,
        sections,
        blocks: Vec::new(),
        stack: Vec::new(),
        para: None,
        pending_ids: Vec::new(),
    };
    let mut reader = xml::reader(bytes);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => c.start(&e, false),
            Ok(Event::Empty(e)) => c.start(&e, true),
            Ok(Event::End(e)) => c.end(&e.local_name().as_ref().to_ascii_lowercase()),
            Ok(Event::Text(t)) => c.text(&t.xml10_content()),
            Ok(Event::CData(t)) => c.text(&t.xml10_content()),
            Ok(Event::GeneralRef(r)) => {
                let mut s = String::new();
                push_ref(&mut s, &r);
                c.text(&s);
            }
            Ok(Event::Eof) | Err(_) => break, // keep what parsed
            _ => {}
        }
        buf.clear();
    }
    c.finish()
}

/// Elements that never have content, even when written without `/>`.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements whose content is not shown.
const HIDDEN: &[&str] = &[
    "head", "script", "style", "title", "template", "noscript", "rp", "rt", "object", "video",
    "audio", "iframe", "button", "select", "textarea",
];

/// Elements that end the current paragraph when they start or end.
const BLOCK: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "html",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

struct Elem {
    name: String,
    hidden: bool,
    style: Style,
    link: Option<Link>,
    align: Option<Align>,
    /// Next number, for `ol`.
    counter: Option<i64>,
    /// For `li`: whether its marker went to a block already.
    marker: Option<String>,
}

/// The paragraph being built.
struct Para {
    kind: BlockKind,
    quote: u8,
    indent: u8,
    align: Option<Align>,
    spans: Vec<Span>,
    ids: Vec<String>,
}

struct Converter<'a> {
    doc_path: &'a str,
    sections: &'a HashMap<String, usize>,
    blocks: Vec<Block>,
    stack: Vec<Elem>,
    para: Option<Para>,
    /// Ids seen before any content: they go to the next block.
    pending_ids: Vec<String>,
}

impl Converter<'_> {
    fn hidden(&self) -> bool {
        self.stack.iter().any(|e| e.hidden)
    }

    fn in_pre(&self) -> bool {
        self.stack.iter().any(|e| e.name == "pre")
    }

    fn start(&mut self, e: &BytesStart<'_>, empty: bool) {
        let name = xml::name(e);
        let empty = empty || VOID.contains(&name.as_str());
        let inline_style = attr(e, "style")
            .map(|s| parse_style(&s))
            .unwrap_or_default();
        let hidden = HIDDEN.contains(&name.as_str())
            || inline_style.hidden
            || attr(e, "hidden").is_some()
            || attr(e, "type").is_some_and(|t| t.split_whitespace().any(|t| t == "pagebreak"));

        if self.hidden() {
            if !empty {
                self.push_elem(name, true, Style::default(), None, None);
            }
            return;
        }

        if BLOCK.contains(&name.as_str()) || matches!(name.as_str(), "hr" | "img" | "image") {
            self.flush();
        }
        for id in [
            attr(e, "id"),
            (name == "a").then(|| attr(e, "name")).flatten(),
        ]
        .into_iter()
        .flatten()
        .filter(|id| !id.is_empty())
        {
            self.add_id(id);
        }

        match name.as_str() {
            "br" => self.push_text("\n", true),
            "hr" => self.push_block(Block::new(BlockKind::Rule)),
            "img" => {
                if let Some(src) = attr(e, "src") {
                    let alt = attr(e, "alt")
                        .map(|a| xml::collapse_ws(&a))
                        .filter(|a| !a.is_empty());
                    self.image(&src, alt);
                }
            }
            // SVG cover pages: `<svg><image xlink:href="cover.jpg"/></svg>`.
            "image" => {
                if let Some(href) = attr(e, "href") {
                    self.image(&href, None);
                }
            }
            _ => {}
        }
        if empty {
            return;
        }

        let mut style = Style::default();
        match name.as_str() {
            "b" | "strong" | "th" => style.bold = true,
            "i" | "em" | "cite" | "dfn" | "var" => style.italic = true,
            "u" | "ins" => style.underline = true,
            "s" | "strike" | "del" => style.strike = true,
            "code" | "kbd" | "samp" | "tt" => style.code = true,
            "sup" => style.sup = true,
            "sub" => style.sub = true,
            _ => {}
        }
        style.bold |= inline_style.bold;
        style.italic |= inline_style.italic;
        style.underline |= inline_style.underline;
        style.strike |= inline_style.strike;

        let link = (name == "a")
            .then(|| attr(e, "href"))
            .flatten()
            .and_then(|href| self.link(&href));
        let align = inline_style
            .align
            .or_else(|| attr(e, "align").and_then(|a| parse_align(&a)))
            .or((name == "center").then_some(Align::Center));
        let mut elem_hidden = hidden;
        if name == "svg" {
            elem_hidden = false; // its <image> is handled above; text inside is skipped below
        }
        self.push_elem(name.clone(), elem_hidden, style, link, align);
        let elem = self.stack.last_mut().expect("just pushed");
        match name.as_str() {
            "ol" => {
                elem.counter = Some(
                    attr(e, "start")
                        .and_then(|s| s.trim().parse().ok())
                        .unwrap_or(1),
                )
            }
            "li" => {
                let number = self
                    .stack
                    .iter_mut()
                    .rev()
                    .skip(1)
                    .find(|e| e.name == "ol" || e.name == "ul")
                    .map(|list| match &mut list.counter {
                        Some(n) => {
                            let marker = format!("{n}.");
                            *n += 1;
                            marker
                        }
                        None => "•".to_string(),
                    })
                    .unwrap_or_else(|| "•".to_string());
                self.stack.last_mut().expect("just pushed").marker = Some(number);
            }
            _ => {}
        }
    }

    fn push_elem(
        &mut self,
        name: String,
        hidden: bool,
        style: Style,
        link: Option<Link>,
        align: Option<Align>,
    ) {
        self.stack.push(Elem {
            name,
            hidden,
            style,
            link,
            align,
            counter: None,
            marker: None,
        });
    }

    fn end(&mut self, name: &str) {
        let Some(pos) = self.stack.iter().rposition(|e| e.name == name) else {
            return; // stray end tag
        };
        let was_hidden = self.hidden();
        while self.stack.len() > pos {
            let elem = self.stack.pop().expect("len > pos");
            if !was_hidden && BLOCK.contains(&elem.name.as_str()) {
                self.flush();
            }
        }
    }

    fn text(&mut self, text: &str) {
        if self.stack.is_empty() || self.hidden() || self.stack.iter().any(|e| e.name == "svg") {
            return; // outside the document element, hidden, or SVG text
        }
        if self.in_pre() {
            self.push_text(text, false);
        } else {
            self.push_text(&collapse_spaces(text), false);
        }
    }

    /// Append text to the current paragraph (starting one if needed).
    fn push_text(&mut self, text: &str, line_break: bool) {
        if text.is_empty() {
            return;
        }
        let pre = self.in_pre();
        if self.para.is_none() {
            if !pre && !line_break && text == " " {
                return; // whitespace between blocks
            }
            self.open_para();
        }
        let mut style = Style::default();
        let mut link = None;
        for e in &self.stack {
            let s = e.style;
            style.bold |= s.bold;
            style.italic |= s.italic;
            style.underline |= s.underline;
            style.strike |= s.strike;
            style.code |= s.code;
            style.sup |= s.sup;
            style.sub |= s.sub;
            if e.link.is_some() {
                link = e.link.clone();
            }
        }
        let para = self.para.as_mut().expect("opened above");
        let mut text = text.to_string();
        if !pre {
            let at_line_start = para
                .spans
                .last()
                .is_none_or(|s| s.text.ends_with([' ', '\n']));
            if at_line_start {
                text = text.trim_start_matches(' ').to_string();
            }
            if line_break && let Some(last) = para.spans.last_mut() {
                let trimmed = last.text.trim_end_matches(' ').len();
                last.text.truncate(trimmed);
            }
        }
        if text.is_empty() {
            return;
        }
        match para.spans.last_mut() {
            Some(last) if last.style == style && last.link == link => last.text.push_str(&text),
            _ => para.spans.push(Span { text, style, link }),
        }
    }

    /// Start a paragraph shaped by the open elements.
    fn open_para(&mut self) {
        let mut kind = BlockKind::Paragraph;
        for e in self.stack.iter_mut().rev() {
            match e.name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    kind = BlockKind::Heading {
                        level: e.name.as_bytes()[1] - b'0',
                    };
                    break;
                }
                "pre" => {
                    kind = BlockKind::Preformatted;
                    break;
                }
                "li" => {
                    if let Some(marker) = e.marker.take() {
                        kind = BlockKind::ListItem { marker };
                    }
                    break;
                }
                _ => {}
            }
        }
        let (quote, indent, align) = self.context();
        self.para = Some(Para {
            kind,
            quote,
            indent,
            align,
            spans: Vec::new(),
            ids: std::mem::take(&mut self.pending_ids),
        });
    }

    /// Blockquote depth, list depth and alignment of the open elements.
    fn context(&self) -> (u8, u8, Option<Align>) {
        let count = |names: &[&str]| {
            self.stack
                .iter()
                .filter(|e| names.contains(&e.name.as_str()))
                .count()
                .min(u8::MAX as usize) as u8
        };
        let align = self.stack.iter().rev().find_map(|e| e.align);
        (count(&["blockquote"]), count(&["ol", "ul"]), align)
    }

    fn add_id(&mut self, id: String) {
        match &mut self.para {
            Some(p) if !p.spans.is_empty() => p.ids.push(id),
            _ => self.pending_ids.push(id),
        }
    }

    /// End the current paragraph, keeping it if it has any text.
    fn flush(&mut self) {
        let Some(mut para) = self.para.take() else {
            return;
        };
        if !matches!(para.kind, BlockKind::Preformatted) {
            while let Some(last) = para.spans.last_mut() {
                let trimmed = last.text.trim_end_matches([' ', '\n']).len();
                last.text.truncate(trimmed);
                if !last.text.is_empty() {
                    break;
                }
                para.spans.pop();
            }
        } else if let Some(first) = para.spans.first_mut()
            && first.text.starts_with('\n')
        {
            first.text.remove(0); // a newline right after <pre> is not content
        }
        if para
            .spans
            .iter()
            .all(|s| s.text.trim_matches([' ', '\n', '\t']).is_empty())
        {
            // Nothing to show: its ids move on to the next block.
            para.ids.append(&mut self.pending_ids);
            self.pending_ids = para.ids;
            return;
        }
        self.blocks.push(Block {
            kind: para.kind,
            spans: para.spans,
            quote: para.quote,
            indent: para.indent,
            align: para.align,
            ids: para.ids,
        });
    }

    fn push_block(&mut self, mut block: Block) {
        let (quote, indent, align) = self.context();
        block.quote = quote;
        block.indent = indent;
        block.align = align;
        block.ids = std::mem::take(&mut self.pending_ids);
        self.blocks.push(block);
    }

    fn image(&mut self, src: &str, alt: Option<String>) {
        let Some((path, _)) = xml::resolve_href(self.doc_path, src) else {
            return; // remote images are not fetched
        };
        if !ImageKind::from_name(&path).is_some_and(ImageKind::is_supported) {
            return; // SVG, AVIF, ...: the app cannot show them
        }
        self.flush();
        self.push_block(Block::new(BlockKind::Image {
            path,
            url: None,
            alt,
            width: None,
            height: None,
        }));
    }

    fn link(&self, href: &str) -> Option<Link> {
        let href = href.trim();
        if xml::has_scheme(href) {
            let scheme = href.split(':').next().unwrap_or("").to_ascii_lowercase();
            return matches!(scheme.as_str(), "http" | "https" | "mailto").then(|| {
                Link::External {
                    url: href.to_string(),
                }
            });
        }
        let (path, anchor) = xml::resolve_href(self.doc_path, href)?;
        let section = *self.sections.get(&path)?;
        Some(Link::Internal { section, anchor })
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush();
        if !self.pending_ids.is_empty()
            && let Some(last) = self.blocks.last_mut()
        {
            last.ids.append(&mut self.pending_ids);
        }
        self.blocks
    }
}

/// Collapse runs of HTML whitespace (not no-break spaces) to one space.
fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c') {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

#[derive(Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    align: Option<Align>,
    hidden: bool,
}

/// The few properties of a `style` attribute that carry meaning.
fn parse_style(css: &str) -> InlineStyle {
    let mut s = InlineStyle::default();
    for decl in css.split(';') {
        let Some((prop, value)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        let value = value
            .trim()
            .trim_end_matches("!important")
            .trim()
            .to_ascii_lowercase();
        match prop.as_str() {
            "font-weight" => {
                s.bold = value == "bold"
                    || value == "bolder"
                    || value.parse::<u32>().is_ok_and(|w| w >= 600)
            }
            "font-style" => s.italic = value == "italic" || value == "oblique",
            "text-decoration" | "text-decoration-line" => {
                s.underline = value.contains("underline");
                s.strike = value.contains("line-through");
            }
            "text-align" => s.align = parse_align(&value),
            "display" => s.hidden = value == "none",
            _ => {}
        }
    }
    s
}

fn parse_align(value: &str) -> Option<Align> {
    match value.trim().to_ascii_lowercase().as_str() {
        "center" | "middle" => Some(Align::Center),
        "right" | "end" => Some(Align::Right),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sections() -> HashMap<String, usize> {
        [("OEBPS/Text/ch1.xhtml", 0), ("OEBPS/Text/ch2.xhtml", 1)]
            .into_iter()
            .map(|(p, i)| (p.to_string(), i))
            .collect()
    }

    fn conv(body: &str) -> Vec<Block> {
        let doc = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>Ignored</title><style>p {{ color: red }}</style></head>
<body>{body}</body></html>"#
        );
        convert(doc.as_bytes(), "OEBPS/Text/ch1.xhtml", &sections())
    }

    fn texts(blocks: &[Block]) -> Vec<String> {
        blocks.iter().map(Block::text).collect()
    }

    fn span(text: &str) -> Span {
        Span {
            text: text.into(),
            style: Style::default(),
            link: None,
        }
    }

    #[test]
    fn paragraphs_and_whitespace() {
        let b = conv(
            "<p>  Hello,\n   world! </p>\n<p>Second&nbsp;&nbsp;one</p><p>   </p><p>&#160;</p>
             <div>Loose text<p>inner</p>tail</div>",
        );
        assert_eq!(
            texts(&b),
            [
                "Hello, world!",
                "Second\u{a0}\u{a0}one",
                "\u{a0}",
                "Loose text",
                "inner",
                "tail"
            ]
        );
        assert!(b.iter().all(|b| b.kind == BlockKind::Paragraph));
    }

    #[test]
    fn inline_styles_merge_into_spans() {
        let b = conv(
            r#"<p>Plain <b>bold <i>both</i></b><i> italic</i> <span style="font-weight: 700">heavy</span>
               <em>a</em><em>b</em> x<sup>2</sup></p>"#,
        );
        let spans = &b[0].spans;
        let bold = Style {
            bold: true,
            ..Style::default()
        };
        let italic = Style {
            italic: true,
            ..Style::default()
        };
        let both = Style {
            bold: true,
            italic: true,
            ..Style::default()
        };
        let sup = Style {
            sup: true,
            ..Style::default()
        };
        let got: Vec<(&str, Style)> = spans.iter().map(|s| (s.text.as_str(), s.style)).collect();
        assert_eq!(
            got,
            [
                ("Plain ", Style::default()),
                ("bold ", bold),
                ("both", both),
                (" italic", italic),
                (" ", Style::default()),
                ("heavy", bold),
                (" ", Style::default()),
                ("ab", italic),
                (" x", Style::default()),
                ("2", sup),
            ]
        );
    }

    #[test]
    fn headings_rules_and_line_breaks() {
        let b = conv(
            r#"<h1 class="chapter">Chapter <span>1</span></h1><h3>Sub</h3><hr/>
               <p>line one <br/> line two<br></p><p>after</p>"#,
        );
        assert_eq!(b[0].kind, BlockKind::Heading { level: 1 });
        assert_eq!(b[0].spans, [span("Chapter 1")]);
        assert_eq!(b[1].kind, BlockKind::Heading { level: 3 });
        assert_eq!(b[2].kind, BlockKind::Rule);
        assert_eq!(b[3].text(), "line one\nline two");
        assert_eq!(b[4].text(), "after", "<br> without / is void");
    }

    #[test]
    fn links_internal_external_and_dropped() {
        let b = conv(
            r##"<p><a href="ch2.xhtml#note1">note</a> <a href="#top">top</a>
               <a href="https://example.com/">web</a> <a href="javascript:x()">js</a>
               <a href="../Images/a.jpg">not a section</a></p>"##,
        );
        let links: Vec<(&str, Option<Link>)> = b[0]
            .spans
            .iter()
            .map(|s| (s.text.as_str(), s.link.clone()))
            .collect();
        assert_eq!(
            links,
            [
                (
                    "note",
                    Some(Link::Internal {
                        section: 1,
                        anchor: Some("note1".into())
                    })
                ),
                (" ", None),
                (
                    "top",
                    Some(Link::Internal {
                        section: 0,
                        anchor: Some("top".into())
                    })
                ),
                (" ", None),
                (
                    "web",
                    Some(Link::External {
                        url: "https://example.com/".into()
                    })
                ),
                (" js not a section", None),
            ]
        );
    }

    #[test]
    fn ids_land_on_blocks() {
        let b = conv(
            r#"<div id="start"><h2 id="h">Title</h2></div>
               <p>Text <span id="mid">here</span> <a name="old"></a></p>
               <p id="empty"></p><p>Next</p><span id="end"></span>"#,
        );
        assert_eq!(b[0].ids, ["start", "h"]);
        assert_eq!(b[1].ids, ["mid", "old"]);
        assert_eq!(b[2].ids, ["empty", "end"]);
    }

    #[test]
    fn images_become_blocks() {
        let b = conv(
            r#"<p>Before<img src="../Images/pic%201.png" alt=" A  picture "/>after</p>
               <div class="svg"><svg xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 10 10">
               <title>svg title</title><image width="10" height="10" xlink:href="../Images/cover.jpeg"/></svg></div>
               <p><img src="../Images/drawing.svg"/><img src="https://example.com/x.jpg"/></p>"#,
        );
        assert_eq!(texts(&b), ["Before", "", "after", ""]);
        assert_eq!(
            b[1].kind,
            BlockKind::Image {
                path: "OEBPS/Images/pic 1.png".into(),
                url: None,
                alt: Some("A picture".into()),
                width: None,
                height: None
            }
        );
        assert!(
            matches!(&b[3].kind, BlockKind::Image { path, .. } if path == "OEBPS/Images/cover.jpeg")
        );
    }

    #[test]
    fn lists_quotes_and_alignment() {
        let b = conv(
            r#"<ol start="3"><li>three</li><li><p>four</p><p>more</p>
                 <ul><li>nested</li></ul></li></ol>
               <blockquote><p>quoted</p><blockquote>deeper</blockquote></blockquote>
               <p style="text-align: center">centred</p><div align="right"><p>right</p></div>
               <center>old</center>"#,
        );
        let marker = |m: &str| BlockKind::ListItem { marker: m.into() };
        assert_eq!(b[0].kind, marker("3."));
        assert_eq!((b[0].text(), b[0].indent), ("three".into(), 1));
        assert_eq!(b[1].kind, marker("4."));
        assert_eq!(b[2].kind, BlockKind::Paragraph);
        assert_eq!((b[2].text(), b[2].indent), ("more".into(), 1));
        assert_eq!(b[3].kind, marker("•"));
        assert_eq!(b[3].indent, 2);
        assert_eq!((b[4].text(), b[4].quote), ("quoted".into(), 1));
        assert_eq!((b[5].text(), b[5].quote), ("deeper".into(), 2));
        assert_eq!(b[6].align, Some(Align::Center));
        assert_eq!(b[7].align, Some(Align::Right));
        assert_eq!(b[8].align, Some(Align::Center));
        assert_eq!(b[8].indent, 0);
    }

    #[test]
    fn preformatted_keeps_whitespace() {
        let b = conv("<pre>\nfn main() {\n    x  y\n}\n</pre><p>a</p>");
        assert_eq!(b[0].kind, BlockKind::Preformatted);
        assert_eq!(b[0].text(), "fn main() {\n    x  y\n}\n");
    }

    #[test]
    fn hidden_content_is_skipped() {
        let b = conv(
            r#"<p>漢<ruby>字<rp>(</rp><rt>じ</rt><rp>)</rp></ruby>です</p>
               <script>alert("x")</script><p style="display:none">gone</p>
               <p>Page<span epub:type="pagebreak" id="p12" title="12">12</span>break</p>"#,
        );
        assert_eq!(texts(&b), ["漢字です", "Pagebreak"]);
        assert_eq!(b[1].ids, ["p12"]);
    }

    #[test]
    fn sloppy_markup() {
        // Unclosed paragraphs, mismatched and stray end tags, unknown entities.
        let b = conv("<p>one<p>two <b>bold</i> still</b></span> three &bogus; &mdash;</div>");
        assert_eq!(texts(&b), ["one", "two bold still three &bogus; —"]);
        // A truncated document keeps what parsed.
        let b = convert(
            b"<html><body><p>kept</p><p>also <b",
            "x.xhtml",
            &HashMap::new(),
        );
        assert_eq!(texts(&b), ["kept", "also"]);
        assert!(convert(b"", "x.xhtml", &HashMap::new()).is_empty());
        assert!(convert(b"\xff\xfe garbage", "x.xhtml", &HashMap::new()).is_empty());
    }

    #[test]
    fn tables_become_paragraphs() {
        let b = conv("<table><tr><th>Name</th><td>Value</td></tr></table>");
        assert_eq!(texts(&b), ["Name", "Value"]);
        assert!(b[0].spans[0].style.bold);
    }
}
