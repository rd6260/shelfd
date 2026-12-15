//! A plain folder of page images. Only files directly inside count; the
//! scanner decides what to do with subfolders.

use std::fs;
use std::path::{Path, PathBuf};

use super::comicinfo::{self, ComicInfo};
use super::sniff::is_junk;
use super::{
    Content, Format, FormatError, ImageKind, Inspection, PageEntry, PagedSource, Probe,
    ReadingMode, finish_pages, read_limited,
};

pub struct ImageDir;

struct Listing {
    pages: Vec<PageEntry>,
    skipped: Vec<String>,
    comic_info: Option<PathBuf>,
}

fn list(dir: &Path) -> Result<Listing, FormatError> {
    let mut found = Vec::new();
    let mut comic_info = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue; // not UTF-8
        };
        if is_junk(&name) {
            continue;
        }
        let meta = match fs::metadata(entry.path()) {
            Ok(m) if m.is_file() => m,
            _ => continue, // subfolder, dangling link, ...
        };
        if name.eq_ignore_ascii_case(comicinfo::FILE_NAME) {
            comic_info = Some(entry.path());
        } else if let Some(kind) = ImageKind::from_name(&name) {
            found.push((
                PageEntry {
                    name,
                    kind,
                    size: meta.len(),
                },
                (),
            ));
        }
    }
    let (pages, skipped) = finish_pages(found);
    let pages = pages.into_iter().map(|(p, ())| p).collect();
    Ok(Listing {
        pages,
        skipped,
        comic_info,
    })
}

impl Format for ImageDir {
    fn id(&self) -> &'static str {
        "imgdir"
    }

    fn reading_mode(&self) -> ReadingMode {
        ReadingMode::Paged
    }

    /// A directory with at least one displayable image directly inside.
    fn detect(&self, probe: &Probe<'_>) -> bool {
        let Probe::Dir { path } = probe else {
            return false;
        };
        let Ok(entries) = fs::read_dir(path) else {
            return false;
        };
        entries.flatten().any(|e| {
            let name = e.file_name();
            let Some(name) = name.to_str() else {
                return false;
            };
            !is_junk(name)
                && ImageKind::from_name(name).is_some_and(ImageKind::is_supported)
                && fs::metadata(e.path()).is_ok_and(|m| m.is_file())
        })
    }

    fn inspect(&self, path: &Path) -> Result<Inspection, FormatError> {
        let listing = list(path)?;
        let meta = listing
            .comic_info
            .filter(|p| fs::metadata(p).is_ok_and(|m| m.len() <= comicinfo::MAX_SIZE))
            .and_then(|p| fs::read(p).ok())
            .and_then(|bytes| ComicInfo::parse(&bytes))
            .map(ComicInfo::into_meta)
            .unwrap_or_default();
        Ok(Inspection {
            meta,
            pages: listing.pages,
            skipped: listing.skipped,
            sections: Vec::new(),
        })
    }

    fn open(&self, path: &Path) -> Result<Content, FormatError> {
        let listing = list(path)?;
        Ok(Content::Paged(Box::new(ImageDirSource {
            dir: path.to_path_buf(),
            pages: listing.pages,
        })))
    }
}

struct ImageDirSource {
    dir: PathBuf,
    pages: Vec<PageEntry>,
}

impl PagedSource for ImageDirSource {
    fn pages(&self) -> &[PageEntry] {
        &self.pages
    }

    fn read_page(&mut self, index: usize) -> Result<Vec<u8>, FormatError> {
        let count = self.pages.len();
        let page = self
            .pages
            .get(index)
            .ok_or(FormatError::PageOutOfRange { index, count })?;
        let file = fs::File::open(self.dir.join(&page.name))?;
        let size = file.metadata()?.len();
        read_limited(file, &page.name, size)
    }

    fn read_page_head(&mut self, index: usize, max: usize) -> Result<Vec<u8>, FormatError> {
        use std::io::Read;
        let count = self.pages.len();
        let page = self
            .pages
            .get(index)
            .ok_or(FormatError::PageOutOfRange { index, count })?;
        let mut head = Vec::with_capacity(max);
        fs::File::open(self.dir.join(&page.name))?
            .take(max as u64)
            .read_to_end(&mut head)?;
        Ok(head)
    }
}
