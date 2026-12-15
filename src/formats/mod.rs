//! The format plugin layer.
//!
//! A [`Format`] knows how to recognise one kind of source (a file or a
//! directory), describe it ([`Inspection`]) and open it ([`Content`]). The
//! library scanner, cache and API only talk to this interface, so adding a
//! format (PDF, ...) means adding one implementation to [`Registry`].
//!
//! Content comes in reading modes: paged images ([`PagedSource`]: CBZ, image
//! folders) and reflowable books ([`ReflowSource`]: EPUB), whose sections are
//! served as simple blocks for the client to lay out.

pub mod cbz;
pub mod comicinfo;
pub mod epub;
pub mod image_dir;
pub mod natsort;
pub mod reflow;
pub mod sniff;

use std::fmt;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use reflow::ReflowSource;
pub use sniff::ImageKind;

/// Upper bound on a single page, against zip bombs and absurd files.
pub const MAX_PAGE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadingMode {
    /// A sequence of page images (manga, comics).
    Paged,
    /// Text the client lays out itself (EPUB).
    Reflowable,
}

impl ReadingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paged => "paged",
            Self::Reflowable => "reflowable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Ltr,
    Rtl,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
        }
    }
}

/// Metadata embedded in the source itself. Every field is optional: the
/// scanner falls back to folder and file names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    /// Chapter / issue number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    /// Index into the page list of the cover, if not the first page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_page: Option<usize>,
}

impl ItemMeta {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// One page of paged content.
#[derive(Debug, Clone, PartialEq)]
pub struct PageEntry {
    /// Path inside the archive, or file name inside the folder.
    pub name: String,
    /// From the extension; [`ImageKind::sniff`] on the bytes is authoritative.
    pub kind: ImageKind,
    /// Uncompressed size in bytes.
    pub size: u64,
}

/// A cheap description of a source: no page is decoded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inspection {
    pub meta: ItemMeta,
    /// Pages in reading order (empty for non-paged formats).
    pub pages: Vec<PageEntry>,
    /// Image entries left out because the app cannot display them.
    pub skipped: Vec<String>,
    /// Sections in reading order (empty for paged formats).
    pub sections: Vec<reflow::SectionEntry>,
}

impl Inspection {
    /// Whether there is anything to read.
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty() && self.sections.is_empty()
    }
}

/// What [`Format::detect`] gets to look at.
pub enum Probe<'a> {
    File {
        path: &'a Path,
        /// Lowercased extension, without the dot.
        ext: &'a str,
        /// The first bytes of the file (up to 16).
        head: &'a [u8],
    },
    Dir {
        path: &'a Path,
    },
}

/// Opened content, by reading mode.
pub enum Content {
    Paged(Box<dyn PagedSource>),
    Reflowable(Box<dyn ReflowSource>),
}

/// Random access to the pages of a paged item.
pub trait PagedSource: Send {
    fn pages(&self) -> &[PageEntry];
    fn read_page(&mut self, index: usize) -> Result<Vec<u8>, FormatError>;

    /// At most the first `max` bytes of a page: enough to read its header.
    fn read_page_head(&mut self, index: usize, max: usize) -> Result<Vec<u8>, FormatError> {
        let mut bytes = self.read_page(index)?;
        bytes.truncate(max);
        Ok(bytes)
    }
}

pub trait Format: Send + Sync {
    /// Stable identifier stored in the database (`items.format`).
    fn id(&self) -> &'static str;
    fn reading_mode(&self) -> ReadingMode;
    /// File extensions (lowercase) this format may handle; empty for
    /// directory formats. Used to avoid reading unrelated files.
    fn extensions(&self) -> &'static [&'static str] {
        &[]
    }
    fn detect(&self, probe: &Probe<'_>) -> bool;
    fn inspect(&self, path: &Path) -> Result<Inspection, FormatError>;
    fn open(&self, path: &Path) -> Result<Content, FormatError>;

    /// Raw bytes of the cover image, or `None` if there is no image at all.
    fn cover(&self, path: &Path) -> Result<Option<(Vec<u8>, ImageKind)>, FormatError> {
        let cover_page = self.inspect(path)?.meta.cover_page;
        match self.open(path)? {
            Content::Paged(mut src) => {
                let count = src.pages().len();
                if count == 0 {
                    return Ok(None);
                }
                let index = cover_page.filter(|&i| i < count).unwrap_or(0);
                let bytes = src.read_page(index)?;
                let kind = ImageKind::sniff(&bytes).unwrap_or(src.pages()[index].kind);
                Ok(Some((bytes, kind)))
            }
            // Formats with a cover image of their own override this.
            Content::Reflowable(_) => Ok(None),
        }
    }
}

#[derive(Debug)]
pub enum FormatError {
    Io(io::Error),
    /// The source is damaged or not what its name claims.
    Corrupt(String),
    PageOutOfRange {
        index: usize,
        count: usize,
    },
    SectionOutOfRange {
        index: usize,
        count: usize,
    },
    /// A file the source refers to is not in it.
    MissingEntry(String),
    /// Readable in principle, but not by shelfd (DRM, ...).
    Unsupported(String),
    TooLarge {
        name: String,
        size: u64,
    },
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Corrupt(m) => write!(f, "corrupt: {m}"),
            Self::PageOutOfRange { index, count } => {
                write!(f, "page {index} out of range (0..{count})")
            }
            Self::SectionOutOfRange { index, count } => {
                write!(f, "section {index} out of range (0..{count})")
            }
            Self::MissingEntry(name) => write!(f, "{name} is not in the archive"),
            Self::Unsupported(m) => write!(f, "unsupported: {m}"),
            Self::TooLarge { name, size } => {
                write!(
                    f,
                    "{name} is {size} bytes, over the {MAX_PAGE_BYTES} byte limit"
                )
            }
        }
    }
}

impl std::error::Error for FormatError {}

impl From<io::Error> for FormatError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// The available formats, in detection order.
pub struct Registry {
    formats: Vec<Box<dyn Format>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new(vec![
            Box::new(cbz::Cbz),
            Box::new(epub::Epub),
            Box::new(image_dir::ImageDir),
        ])
    }
}

impl Registry {
    pub fn new(formats: Vec<Box<dyn Format>>) -> Self {
        Self { formats }
    }

    pub fn by_id(&self, id: &str) -> Option<&dyn Format> {
        self.formats
            .iter()
            .find(|f| f.id() == id)
            .map(|f| f.as_ref())
    }

    /// The format handling this file, if any. Only files with a known
    /// extension are opened (to read their magic bytes).
    pub fn detect_file(&self, path: &Path) -> io::Result<Option<&dyn Format>> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let mut candidates = self
            .formats
            .iter()
            .filter(|f| f.extensions().contains(&ext.as_str()))
            .peekable();
        if candidates.peek().is_none() {
            return Ok(None);
        }
        let head = read_head(path)?;
        let probe = Probe::File {
            path,
            ext: &ext,
            head: &head,
        };
        Ok(candidates.find(|f| f.detect(&probe)).map(|f| f.as_ref()))
    }

    /// The format handling this directory as a single item, if any.
    pub fn detect_dir(&self, path: &Path) -> Option<&dyn Format> {
        let probe = Probe::Dir { path };
        self.formats
            .iter()
            .find(|f| f.detect(&probe))
            .map(|f| f.as_ref())
    }
}

fn read_head(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut head = Vec::with_capacity(16);
    std::fs::File::open(path)?.take(16).read_to_end(&mut head)?;
    Ok(head)
}

/// Read at most [`MAX_PAGE_BYTES`] from `reader`, which claims `size` bytes.
fn read_limited(reader: impl io::Read, name: &str, size: u64) -> Result<Vec<u8>, FormatError> {
    use std::io::Read;
    let too_large = || FormatError::TooLarge {
        name: name.to_string(),
        size,
    };
    if size > MAX_PAGE_BYTES {
        return Err(too_large());
    }
    let mut buf = Vec::with_capacity(size as usize);
    reader.take(MAX_PAGE_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_PAGE_BYTES {
        return Err(too_large());
    }
    Ok(buf)
}

/// Sort page candidates (with any per-page payload `T`) into reading order
/// and split off the image kinds the app cannot display.
fn finish_pages<T>(mut found: Vec<(PageEntry, T)>) -> (Vec<(PageEntry, T)>, Vec<String>) {
    found.sort_by(|(a, _), (b, _)| natsort::natural_path_cmp(&a.name, &b.name));
    let (pages, skipped): (Vec<_>, Vec<_>) =
        found.into_iter().partition(|(p, _)| p.kind.is_supported());
    (pages, skipped.into_iter().map(|(p, _)| p.name).collect())
}
