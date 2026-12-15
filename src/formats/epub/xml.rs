//! Lenient XML reading shared by the EPUB parsers. Real-world EPUB files are
//! often sloppy: mismatched end tags, HTML entities like `&nbsp;`, unquoted
//! attributes. Everything here tolerates that and keeps what it can.

use quick_xml::Reader;
use quick_xml::events::{BytesRef, BytesStart};

use super::entities;

pub fn reader(bytes: &[u8]) -> Reader<&[u8]> {
    let mut reader = Reader::from_reader(bytes);
    let config = reader.config_mut();
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    reader
}

/// Lowercased local name (without any namespace prefix).
pub fn name(e: &BytesStart<'_>) -> String {
    e.local_name().as_ref().to_ascii_lowercase()
}

/// An attribute's value by lowercased local name, entities decoded.
pub fn attr(e: &BytesStart<'_>, local: &str) -> Option<String> {
    e.html_attributes()
        .with_checks(false)
        .flatten()
        .find_map(|a| {
            let key = a.key.local_name().as_ref().to_ascii_lowercase();
            (key == local).then(|| decode_entities(&a.value))
        })
}

/// Append the text of an entity or character reference (`&amp;`, `&#233;`).
/// Unknown entities are kept literally.
pub fn push_ref(out: &mut String, r: &BytesRef<'_>) {
    if let Ok(Some(c)) = r.resolve_char_ref() {
        out.push(c);
        return;
    }
    let name = r.as_ref();
    match resolve_named(name) {
        Some(c) => out.push(c),
        None => {
            out.push('&');
            out.push_str(name);
            out.push(';');
        }
    }
}

fn resolve_named(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => return entities::lookup(name),
    })
}

/// Decode `&name;`, `&#nnn;` and `&#xhh;` in a string. Anything that is not
/// a known reference is left as it is.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let decoded = rest[1..]
            .find(';')
            .filter(|&end| end <= 32)
            .and_then(|end| {
                let name = &rest[1..=end];
                let c = if let Some(num) = name.strip_prefix('#') {
                    let n = match num.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok(),
                        None => num.parse().ok(),
                    };
                    n.and_then(char::from_u32)
                } else {
                    resolve_named(name)
                };
                c.map(|c| (c, end + 2))
            });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Collapse runs of whitespace to single spaces and trim.
pub fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Plain text from a string that may hold HTML markup (OPF descriptions are
/// often escaped HTML): tags dropped, block ends turned into line breaks.
pub fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let Some(gt) = rest[lt..].find('>') else {
            rest = &rest[lt..];
            break;
        };
        let tag = rest[lt + 1..lt + gt]
            .trim_start_matches('/')
            .to_ascii_lowercase();
        let tag = tag
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or("");
        if matches!(
            tag,
            "p" | "br" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        ) {
            out.push('\n');
        }
        rest = &rest[lt + gt + 1..];
    }
    out.push_str(rest);
    let text = decode_entities(&out);
    text.lines()
        .map(collapse_ws)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `%xx` escapes decoded (hrefs in EPUBs are URLs). Invalid escapes and
/// non-UTF-8 results are kept literally.
pub fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// Resolve `href` (relative to the document at archive path `base`) to an
/// archive path and an optional fragment. `None` for external URLs and for
/// paths escaping the archive root. An empty path means `base` itself.
pub fn resolve_href(base: &str, href: &str) -> Option<(String, Option<String>)> {
    let href = href.trim();
    let (path, fragment) = match href.split_once('#') {
        Some((p, f)) => (p, Some(percent_decode(f)).filter(|f| !f.is_empty())),
        None => (href, None),
    };
    if has_scheme(path) {
        return None;
    }
    let path = path.split('?').next().unwrap_or("");
    if path.is_empty() {
        return Some((base.to_string(), fragment));
    }
    let path = percent_decode(path);
    let mut parts: Vec<&str> = if path.starts_with('/') {
        Vec::new()
    } else {
        base.split('/').collect()
    };
    parts.pop(); // the base document's own name (or "" for an absolute path)
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some((parts.join("/"), fragment))
}

/// Whether `s` starts with a URL scheme like `http:` or `mailto:`.
pub fn has_scheme(s: &str) -> bool {
    match s.find(':') {
        Some(colon) => {
            let scheme = &s[..colon];
            !scheme.is_empty()
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_in_strings() {
        assert_eq!(decode_entities("a &amp; b"), "a & b");
        assert_eq!(decode_entities("&eacute;t&#233;&#xE9;"), "étéé");
        assert_eq!(decode_entities("x&nbsp;y"), "x\u{a0}y");
        assert_eq!(decode_entities("AT&T &bogus; & ;"), "AT&T &bogus; & ;");
        assert_eq!(decode_entities("&#xD800;"), "&#xD800;", "not a char");
    }

    #[test]
    fn stripping_markup() {
        assert_eq!(
            strip_tags("<p>One &amp;  two</p><p>Three<br/>four</p>"),
            "One & two\nThree\nfour"
        );
        assert_eq!(strip_tags("plain"), "plain");
        assert_eq!(strip_tags("a < b"), "a < b");
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b%2Fc"), "a b/c");
        assert_eq!(percent_decode("%E2%80%94"), "—");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
    }

    #[test]
    fn resolving_hrefs() {
        let r = |base, href| resolve_href(base, href);
        assert_eq!(
            r("OEBPS/Text/ch1.xhtml", "ch2.xhtml#s1"),
            Some(("OEBPS/Text/ch2.xhtml".into(), Some("s1".into())))
        );
        assert_eq!(
            r("OEBPS/Text/ch1.xhtml", "../Images/a%20b.jpg"),
            Some(("OEBPS/Images/a b.jpg".into(), None))
        );
        assert_eq!(
            r("OEBPS/Text/ch1.xhtml", "#note"),
            Some(("OEBPS/Text/ch1.xhtml".into(), Some("note".into())))
        );
        assert_eq!(
            r("content.opf", "./ch.xhtml"),
            Some(("ch.xhtml".into(), None))
        );
        assert_eq!(r("a/b.xhtml", "/c.xhtml"), Some(("c.xhtml".into(), None)));
        assert_eq!(r("a/b.xhtml", "../../x.jpg"), None, "escapes the root");
        assert_eq!(r("a/b.xhtml", "https://example.com/x"), None);
        assert_eq!(r("a/b.xhtml", "mailto:x@example.com"), None);
    }
}
