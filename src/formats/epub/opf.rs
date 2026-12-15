//! `META-INF/container.xml` and the OPF package document: metadata,
//! manifest and spine. EPUB 2 and 3, including Calibre's series metadata.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};

use super::xml::{self, attr, collapse_ws, push_ref};
use crate::formats::{Direction, ItemMeta};

/// Path of the container document inside every EPUB.
pub const CONTAINER: &str = "META-INF/container.xml";
/// Font obfuscation and DRM declarations.
pub const ENCRYPTION: &str = "META-INF/encryption.xml";

/// The package document's path, from `container.xml`.
pub fn rootfile(container: &[u8]) -> Option<String> {
    let mut reader = xml::reader(container);
    let mut buf = Vec::new();
    let mut first = None;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) if xml::name(&e) == "rootfile" => {
                let Some(path) = attr(&e, "full-path").filter(|p| !p.is_empty()) else {
                    continue;
                };
                let media = attr(&e, "media-type").unwrap_or_default();
                if media == "application/oebps-package+xml" {
                    return Some(path);
                }
                first.get_or_insert(path);
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    first
}

/// Archive paths of encrypted resources (`encryption.xml`). Font
/// obfuscation is harmless; encrypted content documents mean DRM.
pub fn encrypted_paths(encryption: &[u8]) -> Vec<String> {
    let mut reader = xml::reader(encryption);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) if xml::name(&e) == "cipherreference" => {
                if let Some(uri) = attr(&e, "uri") {
                    out.push(xml::percent_decode(uri.trim_start_matches('/')));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManifestItem {
    /// Archive path.
    pub path: String,
    pub media_type: String,
    /// EPUB 3 `properties`, e.g. `nav`, `cover-image`.
    pub properties: Vec<String>,
}

impl ManifestItem {
    pub fn is_document(&self) -> bool {
        matches!(
            self.media_type.as_str(),
            "application/xhtml+xml" | "text/html" | "application/xml" | "text/xml"
        )
    }

    pub fn is_image(&self) -> bool {
        self.media_type.starts_with("image/")
    }

    pub fn has_property(&self, p: &str) -> bool {
        self.properties.iter().any(|x| x == p)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Package {
    pub meta: ItemMeta,
    /// By manifest id.
    pub manifest: HashMap<String, ManifestItem>,
    /// `(manifest id, linear)` in reading order.
    pub spine: Vec<(String, bool)>,
    /// Manifest id of the EPUB 2 NCX table of contents.
    pub ncx: Option<String>,
    /// Archive path of the cover image.
    pub cover: Option<String>,
}

impl Package {
    /// Spine entries that are content documents, as `(path, linear)`.
    pub fn reading_order(&self) -> Vec<(&str, bool)> {
        self.spine
            .iter()
            .filter_map(|(id, linear)| {
                let item = self.manifest.get(id)?;
                item.is_document().then_some((item.path.as_str(), *linear))
            })
            .collect()
    }

    /// The EPUB 3 navigation document.
    pub fn nav(&self) -> Option<&ManifestItem> {
        self.manifest.values().find(|i| i.has_property("nav"))
    }

    /// The EPUB 2 NCX: the spine's `toc` attribute, else by media type.
    pub fn ncx(&self) -> Option<&ManifestItem> {
        self.ncx
            .as_ref()
            .and_then(|id| self.manifest.get(id))
            .or_else(|| {
                self.manifest
                    .values()
                    .find(|i| i.media_type == "application/x-dtbncx+xml")
            })
    }
}

/// What the metadata section says, before it is turned into [`ItemMeta`].
#[derive(Default)]
struct RawMeta {
    title: Option<String>,
    /// `(id, name, role)`
    creators: Vec<(Option<String>, String, Option<String>)>,
    description: Option<String>,
    /// `<meta name=... content=...>` (EPUB 2 style, used by Calibre)
    named: HashMap<String, String>,
    /// `(id, name)` of EPUB 3 `belongs-to-collection` metas.
    collections: Vec<(Option<String>, String)>,
    /// `(target id, property, value)` of EPUB 3 `refines` metas.
    refines: Vec<(String, String, String)>,
}

impl RawMeta {
    fn refined(&self, id: &Option<String>, property: &str) -> Option<&str> {
        let id = id.as_deref()?;
        self.refines
            .iter()
            .find(|(target, p, _)| target == id && p == property)
            .map(|(_, _, v)| v.as_str())
    }

    fn into_meta(self, rtl: bool) -> ItemMeta {
        // Authors only (EPUB 2 `opf:role`, EPUB 3 refined `role`), unless
        // no creator is marked as one.
        let role = |(id, _, role): &(Option<String>, String, Option<String>)| {
            role.clone()
                .or_else(|| self.refined(id, "role").map(str::to_string))
        };
        let is_author = |c: &(Option<String>, String, Option<String>)| {
            role(c).is_none_or(|r| r.eq_ignore_ascii_case("aut"))
        };
        let mut authors: Vec<String> = Vec::new();
        let picked: Vec<_> = if self.creators.iter().any(is_author) {
            self.creators.iter().filter(|c| is_author(c)).collect()
        } else {
            self.creators.iter().collect()
        };
        for (_, name, _) in picked {
            if !authors.contains(name) {
                authors.push(name.clone());
            }
        }

        let calibre_series = self.named.get("calibre:series").cloned();
        let calibre_index = self.named.get("calibre:series_index").cloned();
        let collection = self
            .collections
            .iter()
            .find(|(id, _)| self.refined(id, "collection-type") == Some("series"))
            .or(self.collections.first());
        let (series, index) = match (calibre_series, collection) {
            (Some(s), _) => (Some(s), calibre_index),
            (None, Some((id, name))) => (
                Some(name.clone()),
                self.refined(id, "group-position").map(str::to_string),
            ),
            (None, None) => (None, None),
        };
        ItemMeta {
            title: self.title,
            series,
            // A series index is a book number: shelfd calls that a volume.
            volume: index
                .and_then(|i| i.trim().parse::<f64>().ok())
                .filter(|n| n.is_finite() && *n >= 0.0),
            number: None,
            authors,
            summary: self.description,
            direction: rtl.then_some(Direction::Rtl),
            cover_page: None,
        }
    }
}

/// An element whose text is being collected.
enum Collecting {
    Title,
    Creator {
        id: Option<String>,
        role: Option<String>,
    },
    Description,
    Meta {
        id: Option<String>,
        property: String,
        refines: Option<String>,
    },
}

/// Parse the package document at archive path `opf_path`.
pub fn parse(bytes: &[u8], opf_path: &str) -> Package {
    let mut reader = xml::reader(bytes);
    let mut buf = Vec::new();
    let mut pkg = Package::default();
    let mut raw = RawMeta::default();
    let mut rtl = false;
    let mut cover_id = None;
    let mut collecting: Option<(Collecting, String, usize)> = None;
    let mut depth = 0usize;

    loop {
        let event = match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(e) => e,
        };
        match event {
            Event::Start(e) => {
                depth += 1;
                if collecting.is_none()
                    && let Some(c) = start_collecting(&e, &mut raw, &mut cover_id)
                {
                    collecting = Some((c, String::new(), depth));
                }
                element(&e, opf_path, &mut pkg, &mut rtl);
            }
            Event::Empty(e) => {
                // Empty metas carry their data in attributes.
                start_collecting(&e, &mut raw, &mut cover_id);
                element(&e, opf_path, &mut pkg, &mut rtl);
            }
            Event::Text(t) => {
                if let Some((_, text, _)) = &mut collecting {
                    text.push_str(&t.xml10_content());
                }
            }
            Event::CData(t) => {
                if let Some((_, text, _)) = &mut collecting {
                    text.push_str(&t.xml10_content());
                }
            }
            Event::GeneralRef(r) => {
                if let Some((_, text, _)) = &mut collecting {
                    push_ref(text, &r);
                }
            }
            Event::End(_) => {
                if collecting.as_ref().is_some_and(|(_, _, d)| *d == depth)
                    && let Some((c, text, _)) = collecting.take()
                {
                    finish_collecting(c, &text, &mut raw);
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        buf.clear();
    }

    pkg.meta = raw.into_meta(rtl);
    pkg.cover = find_cover(&pkg, cover_id.as_deref());
    pkg
}

/// For metadata elements: start collecting their text (returned), or record
/// attribute-only metas directly.
fn start_collecting(
    e: &BytesStart<'_>,
    raw: &mut RawMeta,
    cover_id: &mut Option<String>,
) -> Option<Collecting> {
    match xml::name(e).as_str() {
        "title" => Some(Collecting::Title),
        "creator" => Some(Collecting::Creator {
            id: attr(e, "id"),
            role: attr(e, "role").filter(|r| !r.is_empty()),
        }),
        "description" => Some(Collecting::Description),
        "meta" => {
            if let (Some(name), Some(content)) = (attr(e, "name"), attr(e, "content")) {
                if name == "cover" {
                    *cover_id = Some(content.clone());
                }
                raw.named.entry(name).or_insert(content);
                return None;
            }
            Some(Collecting::Meta {
                id: attr(e, "id"),
                property: attr(e, "property")?,
                refines: attr(e, "refines").map(|r| r.trim_start_matches('#').to_string()),
            })
        }
        _ => None,
    }
}

fn finish_collecting(c: Collecting, text: &str, raw: &mut RawMeta) {
    let value = collapse_ws(text);
    match c {
        Collecting::Description => {
            let text = xml::strip_tags(text);
            if !text.is_empty() {
                raw.description.get_or_insert(text);
            }
        }
        _ if value.is_empty() => {}
        Collecting::Title => {
            raw.title.get_or_insert(value);
        }
        Collecting::Creator { id, role } => raw.creators.push((id, value, role)),
        Collecting::Meta {
            id,
            property,
            refines,
        } => match (property.as_str(), refines) {
            ("belongs-to-collection", None) => raw.collections.push((id, value)),
            (_, Some(target)) => raw.refines.push((target, property, value)),
            _ => {}
        },
    }
}

/// Manifest items and spine entries.
fn element(e: &BytesStart<'_>, opf_path: &str, pkg: &mut Package, rtl: &mut bool) {
    match xml::name(e).as_str() {
        "item" => {
            let (Some(id), Some(href)) = (attr(e, "id"), attr(e, "href")) else {
                return;
            };
            let Some((path, _)) = xml::resolve_href(opf_path, &href) else {
                return; // remote resource
            };
            let item = ManifestItem {
                path,
                media_type: attr(e, "media-type")
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase(),
                properties: attr(e, "properties")
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_string)
                    .collect(),
            };
            pkg.manifest.entry(id).or_insert(item);
        }
        "itemref" => {
            if let Some(idref) = attr(e, "idref") {
                let linear = attr(e, "linear").is_none_or(|l| l.trim() != "no");
                pkg.spine.push((idref, linear));
            }
        }
        "spine" => {
            pkg.ncx = attr(e, "toc");
            *rtl = attr(e, "page-progression-direction").is_some_and(|d| d == "rtl");
        }
        _ => {}
    }
}

/// The cover image: EPUB 3 `cover-image`, then the EPUB 2 `<meta
/// name="cover">`, then an image whose id or file name says "cover".
fn find_cover(pkg: &Package, cover_id: Option<&str>) -> Option<String> {
    let mut images: Vec<(&String, &ManifestItem)> =
        pkg.manifest.iter().filter(|(_, i)| i.is_image()).collect();
    images.sort_by(|a, b| a.1.path.cmp(&b.1.path)); // deterministic
    if let Some((_, i)) = images.iter().find(|(_, i)| i.has_property("cover-image")) {
        return Some(i.path.clone());
    }
    if let Some(item) = cover_id.and_then(|id| pkg.manifest.get(id))
        && item.is_image()
    {
        return Some(item.path.clone());
    }
    images
        .iter()
        .find(|(id, i)| {
            let file = i.path.rsplit('/').next().unwrap_or("");
            id.to_ascii_lowercase().contains("cover") || file.to_ascii_lowercase().contains("cover")
        })
        .map(|(_, i)| i.path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPUB2: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>The Final   Empire</dc:title>
    <dc:creator opf:role="aut">Brandon Sanderson</dc:creator>
    <dc:creator opf:role="trl">Some Translator</dc:creator>
    <dc:description>&lt;p&gt;Ash falls&amp;nbsp;from the sky.&lt;/p&gt;&lt;p&gt;Mist.&lt;/p&gt;</dc:description>
    <meta name="calibre:series" content="Mistborn"/>
    <meta name="calibre:series_index" content="1.0"/>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="cover-img" href="Images/Cover%20Art.jpg" media-type="image/jpeg"/>
    <item id="c1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="c2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
    <item id="css" href="style.css" media-type="text/css"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="c1"/>
    <itemref idref="css"/>
    <itemref idref="missing"/>
    <itemref idref="c2" linear="no"/>
  </spine>
</package>"#;

    #[test]
    fn epub2_package() {
        let pkg = parse(EPUB2.as_bytes(), "OEBPS/content.opf");
        assert_eq!(pkg.meta.title.as_deref(), Some("The Final Empire"));
        assert_eq!(pkg.meta.authors, ["Brandon Sanderson"]);
        assert_eq!(pkg.meta.series.as_deref(), Some("Mistborn"));
        assert_eq!(pkg.meta.volume, Some(1.0));
        assert_eq!(
            pkg.meta.summary.as_deref(),
            Some("Ash falls from the sky.\nMist.")
        );
        assert_eq!(pkg.meta.direction, None);
        assert_eq!(pkg.cover.as_deref(), Some("OEBPS/Images/Cover Art.jpg"));
        assert_eq!(
            pkg.reading_order(),
            [
                ("OEBPS/Text/ch1.xhtml", true),
                ("OEBPS/Text/ch2.xhtml", false)
            ]
        );
        assert_eq!(pkg.ncx().unwrap().path, "OEBPS/toc.ncx");
        assert!(pkg.nav().is_none());
    }

    const EPUB3: &str = r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title id="t1">Volume Two</dc:title>
    <dc:title id="t2">Subtitle</dc:title>
    <dc:creator id="a1">Author One</dc:creator>
    <meta refines="#a1" property="role" scheme="marc:relators">aut</meta>
    <dc:creator id="i1">Illustrator</dc:creator>
    <meta refines="#i1" property="role" scheme="marc:relators">ill</meta>
    <meta property="belongs-to-collection" id="other">Imprint Line</meta>
    <meta property="belongs-to-collection" id="c01">Some Series</meta>
    <meta refines="#c01" property="collection-type">series</meta>
    <meta refines="#c01" property="group-position">2</meta>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="img" href="cover.png" media-type="image/png" properties="cover-image"/>
    <item id="ch" href="ch.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine page-progression-direction="rtl"><itemref idref="ch"/></spine>
</package>""##;

    #[test]
    fn epub3_package() {
        let pkg = parse(EPUB3.as_bytes(), "content.opf");
        assert_eq!(pkg.meta.title.as_deref(), Some("Volume Two"));
        assert_eq!(pkg.meta.authors, ["Author One"]);
        assert_eq!(pkg.meta.series.as_deref(), Some("Some Series"));
        assert_eq!(pkg.meta.volume, Some(2.0));
        assert_eq!(pkg.meta.direction, Some(Direction::Rtl));
        assert_eq!(pkg.cover.as_deref(), Some("cover.png"));
        assert_eq!(pkg.nav().unwrap().path, "nav.xhtml");
        assert_eq!(pkg.reading_order(), [("ch.xhtml", true)]);
    }

    #[test]
    fn creators_without_roles_and_cover_by_name() {
        let opf = r#"<package><metadata>
            <dc:creator>A</dc:creator><dc:creator>B</dc:creator><dc:creator>A</dc:creator>
          </metadata><manifest>
            <item id="i1" href="img/p1.jpg" media-type="image/jpeg"/>
            <item id="i2" href="img/front-COVER.jpg" media-type="image/jpeg"/>
          </manifest></package>"#;
        let pkg = parse(opf.as_bytes(), "x.opf");
        assert_eq!(pkg.meta.authors, ["A", "B"]);
        assert_eq!(pkg.cover.as_deref(), Some("img/front-COVER.jpg"));
        assert_eq!(pkg.meta.series, None);
    }

    #[test]
    fn container_and_encryption() {
        let c = br#"<container><rootfiles>
            <rootfile full-path="other.xml" media-type="text/plain"/>
            <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
          </rootfiles></container>"#;
        assert_eq!(rootfile(c).as_deref(), Some("OEBPS/content.opf"));
        assert_eq!(rootfile(b"<container/>"), None);
        assert_eq!(rootfile(b"garbage"), None);

        let enc = br#"<encryption><EncryptedData><CipherData>
            <CipherReference URI="OEBPS/Text/ch%201.xhtml"/></CipherData></EncryptedData></encryption>"#;
        assert_eq!(encrypted_paths(enc), ["OEBPS/Text/ch 1.xhtml"]);
    }
}
