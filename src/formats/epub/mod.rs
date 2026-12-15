//! EPUB 2 and 3 books (reflowable).
//!
//! `container.xml` names the OPF package document, which gives the metadata,
//! the reading order (spine) and the cover; the table of contents comes from
//! the EPUB 3 navigation document, else the EPUB 2 NCX. Sections are
//! converted to blocks on demand ([`xhtml`]). Fixed-layout books are read as
//! reflowable too; DRM-protected books are refused.

mod entities;
pub mod opf;
pub mod toc;
pub mod xhtml;
mod xml;

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use zip::ZipArchive;

use super::reflow::{Block, BlockKind, Book, ReflowSource, SectionEntry, TocEntry};
use super::{
    Content, Format, FormatError, ImageKind, Inspection, Probe, ReadingMode, read_limited,
};
use opf::Package;
use toc::RawToc;

pub struct Epub;

const ZIP_MAGIC: &[u8] = b"PK\x03\x04";
/// Refuse bigger metadata documents (container, OPF, NCX, nav).
const MAX_XML_BYTES: u64 = 16 * 1024 * 1024;

type Archive = ZipArchive<BufReader<File>>;

/// Zip entries by name, with a case-insensitive fallback: books made on
/// case-insensitive file systems often get the case of their links wrong.
struct Entries {
    exact: HashMap<String, usize>,
    lower: HashMap<String, usize>,
}

impl Entries {
    fn new(archive: &Archive) -> Result<Self, FormatError> {
        let mut exact = HashMap::new();
        let mut lower = HashMap::new();
        for i in 0..archive.len() {
            let entry = archive.by_index_data(i)?;
            if entry.is_dir() {
                continue;
            }
            let Ok(name) = entry.name() else { continue };
            let name = name.replace('\\', "/").trim_start_matches('/').to_string();
            lower.entry(name.to_lowercase()).or_insert(i);
            exact.entry(name).or_insert(i);
        }
        Ok(Self { exact, lower })
    }

    fn find(&self, path: &str) -> Option<usize> {
        self.exact
            .get(path)
            .or_else(|| self.lower.get(&path.to_lowercase()))
            .copied()
    }
}

/// An opened archive with its package document parsed.
struct Opened {
    archive: Archive,
    entries: Entries,
    pkg: Package,
}

impl Opened {
    fn open(path: &Path) -> Result<Self, FormatError> {
        let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
        let entries = Entries::new(&archive)?;
        let container = read_xml(&mut archive, &entries, opf::CONTAINER)?
            .ok_or_else(|| FormatError::Corrupt(format!("no {}", opf::CONTAINER)))?;
        let opf_path = opf::rootfile(&container).ok_or_else(|| {
            FormatError::Corrupt("container.xml names no package document".into())
        })?;
        let opf_bytes = read_xml(&mut archive, &entries, &opf_path)?.ok_or_else(|| {
            FormatError::Corrupt(format!("package document {opf_path} is missing"))
        })?;
        let pkg = opf::parse(&opf_bytes, &opf_path);

        if let Some(enc) = read_xml(&mut archive, &entries, opf::ENCRYPTION)? {
            let encrypted = opf::encrypted_paths(&enc);
            if pkg
                .reading_order()
                .iter()
                .any(|(p, _)| encrypted.iter().any(|e| e == p))
            {
                return Err(FormatError::Unsupported(
                    "DRM-protected (encrypted content)".into(),
                ));
            }
        }
        Ok(Self {
            archive,
            entries,
            pkg,
        })
    }

    /// Reading-order documents present in the archive, with their zip index.
    fn sections(&self) -> Result<Vec<(SectionEntry, usize)>, FormatError> {
        let mut out = Vec::new();
        for (path, linear) in self.pkg.reading_order() {
            let Some(index) = self.entries.find(path) else {
                tracing::debug!("epub: spine document {path} is missing");
                continue;
            };
            let size = self.archive.by_index_data(index)?.size();
            out.push((
                SectionEntry {
                    name: path.to_string(),
                    size,
                    linear,
                    title: None,
                },
                index,
            ));
        }
        Ok(out)
    }

    /// The table of contents: the nav document, else the NCX. A broken or
    /// missing one is no reason to refuse the book.
    fn raw_toc(&mut self) -> Vec<RawToc> {
        let nav = self.pkg.nav().map(|i| i.path.clone());
        if let Some(path) = nav
            && let Ok(Some(bytes)) = read_xml(&mut self.archive, &self.entries, &path)
        {
            let toc = toc::parse_nav(&bytes, &path);
            if !toc.is_empty() {
                return toc;
            }
        }
        let ncx = self.pkg.ncx().map(|i| i.path.clone());
        if let Some(path) = ncx
            && let Ok(Some(bytes)) = read_xml(&mut self.archive, &self.entries, &path)
        {
            return toc::parse_ncx(&bytes, &path);
        }
        Vec::new()
    }
}

/// An entry of at most [`MAX_XML_BYTES`], or `None` if there is no such entry.
fn read_xml(
    archive: &mut Archive,
    entries: &Entries,
    path: &str,
) -> Result<Option<Vec<u8>>, FormatError> {
    let Some(index) = entries.find(path) else {
        return Ok(None);
    };
    let entry = archive.by_index(index)?;
    let size = entry.size();
    if size > MAX_XML_BYTES {
        return Err(FormatError::TooLarge {
            name: path.to_string(),
            size,
        });
    }
    read_limited(entry, path, size).map(Some)
}

fn read_index(archive: &mut Archive, index: usize, name: &str) -> Result<Vec<u8>, FormatError> {
    let entry = archive.by_index(index)?;
    let size = entry.size();
    read_limited(entry, name, size)
}

fn map_toc(raw: Vec<RawToc>, sections: &HashMap<String, usize>) -> Vec<TocEntry> {
    raw.into_iter()
        .map(|r| {
            let (section, anchor) = match r.target {
                Some((path, anchor)) => (sections.get(&path).copied(), anchor),
                None => (None, None),
            };
            TocEntry {
                title: r.title,
                section,
                anchor: anchor.filter(|_| section.is_some()),
                children: map_toc(r.children, sections),
            }
        })
        .collect()
}

/// Title each section after the first TOC entry pointing at it.
fn title_sections(toc: &[TocEntry], sections: &mut [SectionEntry]) {
    for entry in toc {
        if let Some(s) = entry.section.and_then(|i| sections.get_mut(i))
            && s.title.is_none()
        {
            s.title = Some(entry.title.clone());
        }
        title_sections(&entry.children, sections);
    }
}

impl Format for Epub {
    fn id(&self) -> &'static str {
        "epub"
    }

    fn reading_mode(&self) -> ReadingMode {
        ReadingMode::Reflowable
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["epub"]
    }

    fn detect(&self, probe: &Probe<'_>) -> bool {
        matches!(probe, Probe::File { ext, head, .. }
            if self.extensions().contains(ext) && head.starts_with(ZIP_MAGIC))
    }

    fn inspect(&self, path: &Path) -> Result<Inspection, FormatError> {
        let opened = Opened::open(path)?;
        let sections = opened.sections()?.into_iter().map(|(s, _)| s).collect();
        Ok(Inspection {
            meta: opened.pkg.meta,
            sections,
            ..Inspection::default()
        })
    }

    fn open(&self, path: &Path) -> Result<Content, FormatError> {
        let mut opened = Opened::open(path)?;
        let (mut sections, zip_indices): (Vec<SectionEntry>, Vec<usize>) =
            opened.sections()?.into_iter().unzip();
        let by_path: HashMap<String, usize> = sections
            .iter()
            .enumerate()
            .map(|(i, s)| (s.name.clone(), i))
            .collect();
        let toc = map_toc(opened.raw_toc(), &by_path);
        title_sections(&toc, &mut sections);
        Ok(Content::Reflowable(Box::new(EpubSource {
            archive: opened.archive,
            entries: opened.entries,
            book: Book { sections, toc },
            zip_indices,
            by_path,
        })))
    }

    /// The declared cover image, else the first image of the first section
    /// (books without cover metadata usually open with one).
    fn cover(&self, path: &Path) -> Result<Option<(Vec<u8>, ImageKind)>, FormatError> {
        let mut opened = Opened::open(path)?;
        let image = |archive: &mut Archive, entries: &Entries, path: &str| {
            let index = entries.find(path)?;
            let bytes = read_index(archive, index, path).ok()?;
            let kind = ImageKind::sniff(&bytes).filter(|k| k.is_supported())?;
            Some((bytes, kind))
        };
        if let Some(cover) = opened.pkg.cover.clone()
            && let Some(found) = image(&mut opened.archive, &opened.entries, &cover)
        {
            return Ok(Some(found));
        }
        let Some((first, index)) = opened.sections()?.into_iter().next() else {
            return Ok(None);
        };
        let bytes = read_index(&mut opened.archive, index, &first.name)?;
        let blocks = xhtml::convert(&bytes, &first.name, &HashMap::new());
        Ok(blocks.iter().find_map(|b| match &b.kind {
            BlockKind::Image { path, .. } => image(&mut opened.archive, &opened.entries, path),
            _ => None,
        }))
    }
}

struct EpubSource {
    archive: Archive,
    entries: Entries,
    book: Book,
    /// Zip entry index of each section.
    zip_indices: Vec<usize>,
    /// Section index by archive path, for links.
    by_path: HashMap<String, usize>,
}

impl EpubSource {
    fn resource_index(&self, path: &str) -> Result<usize, FormatError> {
        self.entries
            .find(path)
            .ok_or_else(|| FormatError::MissingEntry(path.to_string()))
    }
}

impl ReflowSource for EpubSource {
    fn book(&self) -> &Book {
        &self.book
    }

    fn section(&mut self, index: usize) -> Result<Vec<Block>, FormatError> {
        let count = self.zip_indices.len();
        let zip_index = *self
            .zip_indices
            .get(index)
            .ok_or(FormatError::SectionOutOfRange { index, count })?;
        let name = &self.book.sections[index].name;
        let bytes = read_index(&mut self.archive, zip_index, name)?;
        Ok(xhtml::convert(&bytes, name, &self.by_path))
    }

    fn resource(&mut self, path: &str) -> Result<Vec<u8>, FormatError> {
        let index = self.resource_index(path)?;
        read_index(&mut self.archive, index, path)
    }

    fn resource_head(&mut self, path: &str, max: usize) -> Result<Vec<u8>, FormatError> {
        let index = self.resource_index(path)?;
        let mut head = Vec::with_capacity(max);
        self.archive
            .by_index(index)?
            .take(max as u64)
            .read_to_end(&mut head)?;
        Ok(head)
    }
}
