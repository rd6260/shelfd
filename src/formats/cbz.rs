//! CBZ / ZIP archives of page images.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use zip::ZipArchive;
use zip::result::ZipError;

use super::comicinfo::{self, ComicInfo};
use super::sniff::is_junk;
use super::{
    Content, Format, FormatError, ImageKind, Inspection, PageEntry, PagedSource, Probe,
    ReadingMode, finish_pages, read_limited,
};

pub struct Cbz;

const ZIP_MAGIC: &[u8] = b"PK\x03\x04";

type Archive = ZipArchive<BufReader<File>>;

impl From<ZipError> for FormatError {
    fn from(e: ZipError) -> Self {
        match e {
            ZipError::Io(e) => FormatError::Io(e),
            other => FormatError::Corrupt(other.to_string()),
        }
    }
}

fn open_archive(path: &Path) -> Result<Archive, FormatError> {
    Ok(ZipArchive::new(BufReader::new(File::open(path)?))?)
}

/// The archive's contents, from the central directory only (no decompression).
struct Listing {
    /// Pages in reading order, with their zip entry index.
    pages: Vec<(PageEntry, usize)>,
    skipped: Vec<String>,
    comic_info: Option<usize>,
}

fn list(archive: &Archive) -> Result<Listing, FormatError> {
    let mut found = Vec::new();
    let mut comic_info: Option<(usize, bool)> = None; // (index, at archive root)
    for i in 0..archive.len() {
        let entry = archive.by_index_data(i)?;
        if entry.is_dir() {
            continue;
        }
        let Ok(name) = entry.name() else { continue };
        let name = name.replace('\\', "/");
        let name = name.trim_start_matches('/').to_string();
        if is_junk(&name) {
            continue;
        }
        let base = name.rsplit('/').next().unwrap_or(&name);
        if base.eq_ignore_ascii_case(comicinfo::FILE_NAME) {
            let at_root = !name.contains('/');
            if comic_info.is_none_or(|(_, root)| at_root && !root) {
                comic_info = Some((i, at_root));
            }
        } else if let Some(kind) = ImageKind::from_name(&name) {
            found.push((
                PageEntry {
                    name,
                    kind,
                    size: entry.size(),
                },
                i,
            ));
        }
    }
    let (pages, skipped) = finish_pages(found);
    Ok(Listing {
        pages,
        skipped,
        comic_info: comic_info.map(|(i, _)| i),
    })
}

fn read_comic_info(archive: &mut Archive, index: usize) -> Option<ComicInfo> {
    let entry = archive.by_index(index).ok()?;
    if entry.size() > comicinfo::MAX_SIZE {
        return None;
    }
    let size = entry.size();
    let bytes = read_limited(entry, comicinfo::FILE_NAME, size).ok()?;
    ComicInfo::parse(&bytes)
}

impl Format for Cbz {
    fn id(&self) -> &'static str {
        "cbz"
    }

    fn reading_mode(&self) -> ReadingMode {
        ReadingMode::Paged
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["cbz", "zip"]
    }

    fn detect(&self, probe: &Probe<'_>) -> bool {
        matches!(probe, Probe::File { ext, head, .. }
            if self.extensions().contains(ext) && head.starts_with(ZIP_MAGIC))
    }

    fn inspect(&self, path: &Path) -> Result<Inspection, FormatError> {
        let mut archive = open_archive(path)?;
        let listing = list(&archive)?;
        let meta = listing
            .comic_info
            .and_then(|i| read_comic_info(&mut archive, i))
            .map(ComicInfo::into_meta)
            .unwrap_or_default();
        Ok(Inspection {
            meta,
            pages: listing.pages.into_iter().map(|(p, _)| p).collect(),
            skipped: listing.skipped,
            sections: Vec::new(),
        })
    }

    fn open(&self, path: &Path) -> Result<Content, FormatError> {
        let archive = open_archive(path)?;
        let listing = list(&archive)?;
        let (pages, indices) = listing.pages.into_iter().unzip();
        Ok(Content::Paged(Box::new(CbzSource {
            archive,
            pages,
            indices,
        })))
    }
}

struct CbzSource {
    archive: Archive,
    pages: Vec<PageEntry>,
    /// Zip entry index of each page.
    indices: Vec<usize>,
}

impl PagedSource for CbzSource {
    fn pages(&self) -> &[PageEntry] {
        &self.pages
    }

    fn read_page(&mut self, index: usize) -> Result<Vec<u8>, FormatError> {
        let count = self.pages.len();
        let zip_index = *self
            .indices
            .get(index)
            .ok_or(FormatError::PageOutOfRange { index, count })?;
        let entry = self.archive.by_index(zip_index)?;
        let size = entry.size();
        read_limited(entry, &self.pages[index].name, size)
    }

    fn read_page_head(&mut self, index: usize, max: usize) -> Result<Vec<u8>, FormatError> {
        use std::io::Read;
        let count = self.pages.len();
        let zip_index = *self
            .indices
            .get(index)
            .ok_or(FormatError::PageOutOfRange { index, count })?;
        let mut head = Vec::with_capacity(max);
        self.archive
            .by_index(zip_index)?
            .take(max as u64)
            .read_to_end(&mut head)?;
        Ok(head)
    }
}
