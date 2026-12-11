//! `ComicInfo.xml` (the Anansi schema used by ComicRack, Komga, Kavita, ...).
//! Only the fields shelfd uses are read; anything malformed is ignored.

use quick_xml::Reader;
use quick_xml::events::Event;

use super::{Direction, ItemMeta};

pub const FILE_NAME: &str = "ComicInfo.xml";
/// Refuse to parse anything bigger: real files are a few KB.
pub const MAX_SIZE: u64 = 1024 * 1024;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ComicInfo {
    pub title: Option<String>,
    pub series: Option<String>,
    pub number: Option<String>,
    pub volume: Option<String>,
    pub summary: Option<String>,
    pub writer: Option<String>,
    pub penciller: Option<String>,
    pub manga: Option<String>,
    /// `<Pages><Page Image="n" Type="FrontCover"/></Pages>`
    pub front_cover: Option<usize>,
}

impl ComicInfo {
    /// Parse; `None` if this is not a ComicInfo document at all.
    pub fn parse(xml: &[u8]) -> Option<Self> {
        let mut reader = Reader::from_reader(xml);
        let mut buf = Vec::new();
        let mut info = ComicInfo::default();
        let mut depth = 0usize;
        let mut saw_root = false;
        let mut field: Option<String> = None;
        let mut text = String::new();

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => {
                    depth += 1;
                    let name = e.local_name().as_ref().to_string();
                    match depth {
                        1 => saw_root = name.eq_ignore_ascii_case("ComicInfo"),
                        2 => {
                            field = Some(name);
                            text.clear();
                        }
                        3 => info.check_cover_page(&e),
                        _ => {}
                    }
                }
                Ok(Event::Empty(e)) => {
                    let name = e.local_name();
                    if depth == 0 && name.as_ref().eq_ignore_ascii_case("ComicInfo") {
                        saw_root = true;
                    } else if depth == 2 {
                        info.check_cover_page(&e);
                    }
                }
                Ok(Event::Text(e)) if depth == 2 => text.push_str(&e.xml10_content()),
                Ok(Event::CData(e)) if depth == 2 => text.push_str(&e.xml10_content()),
                Ok(Event::GeneralRef(e)) if depth == 2 => {
                    if let Ok(Some(c)) = e.resolve_char_ref() {
                        text.push(c);
                    } else {
                        text.push_str(match e.as_ref() {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => "",
                        });
                    }
                }
                Ok(Event::End(_)) => {
                    if depth == 2
                        && let Some(name) = field.take()
                    {
                        info.set(&name, text.trim());
                    }
                    depth = depth.saturating_sub(1);
                }
                Ok(Event::Eof) => break,
                Err(_) => break, // keep whatever parsed cleanly
                _ => {}
            }
            buf.clear();
        }
        saw_root.then_some(info)
    }

    fn set(&mut self, name: &str, value: &str) {
        if value.is_empty() {
            return;
        }
        let slot = match name.to_ascii_lowercase().as_str() {
            "title" => &mut self.title,
            "series" => &mut self.series,
            "number" => &mut self.number,
            "volume" => &mut self.volume,
            "summary" => &mut self.summary,
            "writer" => &mut self.writer,
            "penciller" => &mut self.penciller,
            "manga" => &mut self.manga,
            _ => return,
        };
        *slot = Some(value.to_string());
    }

    fn check_cover_page(&mut self, e: &quick_xml::events::BytesStart<'_>) {
        if !e.local_name().as_ref().eq_ignore_ascii_case("Page") || self.front_cover.is_some() {
            return;
        }
        let mut image = None;
        let mut is_cover = false;
        for attr in e.attributes().flatten() {
            let value = attr
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .unwrap_or_default();
            match attr.key.local_name().as_ref() {
                "Image" => image = value.trim().parse().ok(),
                "Type" => is_cover = value.trim().eq_ignore_ascii_case("FrontCover"),
                _ => {}
            }
        }
        if is_cover {
            self.front_cover = image;
        }
    }

    /// `YesAndRightToLeft` means RTL; `No` means a western comic (LTR).
    /// Plain `Yes` only says "manga", so the direction is left to the default.
    pub fn direction(&self) -> Option<Direction> {
        match self.manga.as_deref()?.to_ascii_lowercase().as_str() {
            "yesandrighttoleft" => Some(Direction::Rtl),
            "no" => Some(Direction::Ltr),
            _ => None,
        }
    }

    pub fn into_meta(self) -> ItemMeta {
        let direction = self.direction();
        let authors = [self.writer, self.penciller]
            .into_iter()
            .flatten()
            .flat_map(|s| {
                s.split(',')
                    .map(|a| a.trim().to_string())
                    .collect::<Vec<_>>()
            })
            .filter(|a| !a.is_empty())
            .fold(Vec::new(), |mut acc, a| {
                if !acc.contains(&a) {
                    acc.push(a);
                }
                acc
            });
        ItemMeta {
            title: self.title,
            series: self.series,
            volume: self.volume.as_deref().and_then(parse_number),
            number: self.number.as_deref().and_then(parse_number),
            authors,
            summary: self.summary,
            direction,
            cover_page: self.front_cover,
        }
    }
}

fn parse_number(s: &str) -> Option<f64> {
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<ComicInfo xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <Title>Romance Dawn</Title>
  <Series>One Piece</Series>
  <Number>1.5</Number>
  <Volume>1</Volume>
  <Summary>Luffy &amp; friends &lt;3 &#x263A;</Summary>
  <Writer>Eiichiro Oda, Someone Else</Writer>
  <Penciller>Eiichiro Oda</Penciller>
  <Manga>YesAndRightToLeft</Manga>
  <Pages>
    <Page Image="0" Type="InnerCover" />
    <Page Image="2" Type="FrontCover" ImageSize="1234" />
  </Pages>
</ComicInfo>"#;

    #[test]
    fn parses_fields() {
        let info = ComicInfo::parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(info.title.as_deref(), Some("Romance Dawn"));
        assert_eq!(info.summary.as_deref(), Some("Luffy & friends <3 ☺"));
        assert_eq!(info.front_cover, Some(2));
        assert_eq!(info.direction(), Some(Direction::Rtl));

        let meta = info.into_meta();
        assert_eq!(meta.series.as_deref(), Some("One Piece"));
        assert_eq!(meta.number, Some(1.5));
        assert_eq!(meta.volume, Some(1.0));
        assert_eq!(meta.authors, ["Eiichiro Oda", "Someone Else"]);
        assert_eq!(meta.cover_page, Some(2));
    }

    #[test]
    fn direction_values() {
        let with = |m: &str| {
            ComicInfo {
                manga: Some(m.into()),
                ..Default::default()
            }
            .direction()
        };
        assert_eq!(with("YesAndRightToLeft"), Some(Direction::Rtl));
        assert_eq!(with("No"), Some(Direction::Ltr));
        assert_eq!(with("Yes"), None);
        assert_eq!(with("Unknown"), None);
    }

    #[test]
    fn tolerates_junk() {
        assert_eq!(ComicInfo::parse(b"not xml at all"), None);
        assert_eq!(ComicInfo::parse(b"<Other><Title>x</Title></Other>"), None);
        assert_eq!(
            ComicInfo::parse(b"<ComicInfo/>"),
            Some(ComicInfo::default())
        );
        // Truncated documents keep what parsed.
        let info = ComicInfo::parse(b"<ComicInfo><Title>T</Title><Series>S").unwrap();
        assert_eq!(info.title.as_deref(), Some("T"));
        // Non-numeric numbers are dropped from the metadata.
        let meta =
            ComicInfo::parse(b"<ComicInfo><Number>abc</Number><Volume>-1</Volume></ComicInfo>")
                .unwrap()
                .into_meta();
        assert_eq!((meta.number, meta.volume), (None, None));
    }
}
