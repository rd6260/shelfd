//! Reflowable content: a book made of sections (spine documents) that the
//! client lays out itself. A section is served as a flat list of simple
//! [`Block`]s, so the app renders it with its own typography and a reading
//! position is just `(section, block, character offset)`.

use serde::Serialize;

use super::FormatError;

/// Bump whenever the block conversion changes output for the same input:
/// it is part of section URLs (so cached sections are refetched) and tells
/// clients that stored block indices may have shifted.
pub const BLOCKS_VERSION: u32 = 1;

/// One document of the reading order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SectionEntry {
    /// Path inside the archive.
    #[serde(skip)]
    pub name: String,
    /// Uncompressed size of the document: a weight for whole-book percentages.
    #[serde(rename = "size_bytes")]
    pub size: u64,
    /// `false` for auxiliary content (EPUB `linear="no"`), reachable by links.
    pub linear: bool,
    /// From the first table-of-contents entry pointing at this section.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A table-of-contents entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TocEntry {
    pub title: String,
    /// `None` if the target is not in the reading order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<usize>,
    /// Element id inside the section.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TocEntry>,
}

/// Reading order and table of contents.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Book {
    pub sections: Vec<SectionEntry>,
    pub toc: Vec<TocEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockKind {
    Paragraph,
    Heading {
        /// 1..=6
        level: u8,
    },
    ListItem {
        /// `"•"`, or `"3."` in an ordered list.
        marker: String,
    },
    /// Whitespace and line breaks are significant.
    Preformatted,
    Image {
        /// Path inside the archive; the API turns it into `url`.
        #[serde(skip)]
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
    },
    /// A thematic break (`<hr>`).
    Rule,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Block {
    #[serde(flatten)]
    pub kind: BlockKind,
    /// Text runs; empty for images and rules.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<Span>,
    /// Blockquote nesting depth.
    #[serde(skip_serializing_if = "is_zero")]
    pub quote: u8,
    /// List nesting depth (0 outside lists).
    #[serde(skip_serializing_if = "is_zero")]
    pub indent: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// Element ids at or inside this block, for links and the TOC to land on.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
}

impl Block {
    pub fn new(kind: BlockKind) -> Self {
        Self {
            kind,
            spans: Vec::new(),
            quote: 0,
            indent: 0,
            align: None,
            ids: Vec::new(),
        }
    }

    /// Concatenated span text (character offsets in locators count into this).
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// Inline formatting of a [`Span`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Style {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub strike: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub code: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sup: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sub: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Link {
    /// Inside the book.
    Internal {
        section: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        anchor: Option<String>,
    },
    /// `http(s):` or `mailto:`.
    External { url: String },
}

/// A run of text with one style. `\n` is a line break.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Span {
    pub text: String,
    #[serde(flatten)]
    pub style: Style,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
}

/// Random access to the sections and resources of a reflowable item.
pub trait ReflowSource: Send {
    fn book(&self) -> &Book;
    /// The section's content as blocks. Image blocks name archive paths.
    fn section(&mut self, index: usize) -> Result<Vec<Block>, FormatError>;
    /// A file inside the book (images), by archive path.
    fn resource(&mut self, path: &str) -> Result<Vec<u8>, FormatError>;
    /// At most the first `max` bytes of a resource.
    fn resource_head(&mut self, path: &str, max: usize) -> Result<Vec<u8>, FormatError> {
        let mut bytes = self.resource(path)?;
        bytes.truncate(max);
        Ok(bytes)
    }
}
