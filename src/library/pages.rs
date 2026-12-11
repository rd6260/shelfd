//! Serving pages straight from the source (no extraction): an archive's index
//! is read once and kept open in a small pool, after which each page is one
//! seek + read. Page sizes are read from image headers on first use.

use std::io::Cursor;
use std::sync::{Arc, Mutex};

use image::ImageReader;

use super::{ItemSource, mtime_ms};
use crate::formats::{Content, FormatError, PagedSource, Registry};

/// Open sources kept around (each holds a file descriptor).
pub const POOL_SIZE: usize = 16;
/// Bytes read from the start of a page to find its dimensions; JPEGs with
/// large EXIF/ICC blocks fall back to a full read.
const HEAD_BYTES: usize = 64 * 1024;

pub type SharedSource = Arc<Mutex<Box<dyn PagedSource>>>;

#[derive(Debug)]
pub enum PageError {
    Format(FormatError),
    /// The file on disk is not the version that was scanned.
    Stale,
    UnknownFormat(String),
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Format(e) => write!(f, "{e}"),
            Self::Stale => write!(f, "file changed on disk since the last scan"),
            Self::UnknownFormat(id) => write!(f, "unknown format {id}"),
        }
    }
}

impl From<FormatError> for PageError {
    fn from(e: FormatError) -> Self {
        Self::Format(e)
    }
}

/// Most-recently-used first. Tiny, so a Vec is the right data structure.
#[derive(Default)]
pub struct SourcePool {
    open: Mutex<Vec<((i64, String), SharedSource)>>,
}

impl SourcePool {
    /// The open source for this version of the item. Blocking: call from
    /// the blocking pool.
    pub fn get(&self, registry: &Registry, item: &ItemSource) -> Result<SharedSource, PageError> {
        check_fresh(item)?;
        let key = (item.id, item.version());
        {
            let mut open = self.open.lock().unwrap();
            if let Some(pos) = open.iter().position(|(k, _)| *k == key) {
                let entry = open.remove(pos);
                let src = entry.1.clone();
                open.insert(0, entry);
                return Ok(src);
            }
        }
        // Open outside the lock: reading an archive index can take a while.
        let format = registry
            .by_id(&item.format)
            .ok_or_else(|| PageError::UnknownFormat(item.format.clone()))?;
        let Content::Paged(src) = format.open(&item.path)?;
        let src: SharedSource = Arc::new(Mutex::new(src));

        let mut open = self.open.lock().unwrap();
        if let Some((_, existing)) = open.iter().find(|(k, _)| *k == key) {
            return Ok(existing.clone()); // another request opened it meanwhile
        }
        open.retain(|((id, _), _)| *id != item.id); // older versions
        open.insert(0, (key, src.clone()));
        open.truncate(POOL_SIZE);
        Ok(src)
    }

    pub fn len(&self) -> usize {
        self.open.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Forget an item's open source (e.g. after it was found stale).
    pub fn evict(&self, item_id: i64) {
        self.open
            .lock()
            .unwrap()
            .retain(|((id, _), _)| *id != item_id);
    }
}

/// Archives are checked against the scanned size and mtime: reading a
/// rewritten archive through an old index would return garbage. (Image
/// folders read each page file fresh, and pages are matched by name.)
fn check_fresh(item: &ItemSource) -> Result<(), PageError> {
    let meta = std::fs::metadata(&item.path).map_err(|e| PageError::Format(e.into()))?;
    if meta.is_file() && (meta.len() as i64 != item.size || mtime_ms(&meta) != item.mtime) {
        return Err(PageError::Stale);
    }
    Ok(())
}

/// The page's bytes, checking the source still has `expected_name` at `index`.
pub fn read_page(
    pool: &SourcePool,
    registry: &Registry,
    item: &ItemSource,
    index: usize,
    expected_name: &str,
) -> Result<Vec<u8>, PageError> {
    let src = pool.get(registry, item)?;
    let mut src = src.lock().unwrap();
    match src.pages().get(index) {
        Some(p) if p.name == expected_name => Ok(src.read_page(index)?),
        Some(_) => {
            drop(src);
            pool.evict(item.id);
            Err(PageError::Stale)
        }
        None => Err(FormatError::PageOutOfRange {
            index,
            count: src.pages().len(),
        }
        .into()),
    }
}

/// `(index, width, height)` for every page whose header can be read.
pub fn read_dimensions(
    pool: &SourcePool,
    registry: &Registry,
    item: &ItemSource,
) -> Result<Vec<(usize, u32, u32)>, PageError> {
    let src = pool.get(registry, item)?;
    let mut src = src.lock().unwrap();
    let mut out = Vec::with_capacity(src.pages().len());
    for index in 0..src.pages().len() {
        let dims = src
            .read_page_head(index, HEAD_BYTES)
            .ok()
            .and_then(|head| dimensions(&head))
            .or_else(|| src.read_page(index).ok().and_then(|full| dimensions(&full)));
        match dims {
            Some((w, h)) => out.push((index, w, h)),
            None => tracing::warn!("{}: cannot read size of page {index}", item.path.display()),
        }
    }
    Ok(out)
}

/// Dimensions from an image header (which may be truncated).
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// `(entry_name, mime)` of a page as recorded by the last scan.
pub async fn page_entry(
    db: &crate::db::Db,
    item_id: i64,
    index: i64,
) -> sqlx::Result<Option<(String, String)>> {
    let row = sqlx::query!(
        "SELECT entry_name, mime FROM pages WHERE item_id = ? AND idx = ?",
        item_id,
        index
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| (r.entry_name, r.mime)))
}

/// Record page sizes for an item if any are unknown. Failures are logged:
/// the item stays readable, just without sizes.
pub async fn ensure_dimensions(
    db: &crate::db::Db,
    pool: &Arc<SourcePool>,
    registry: &Arc<Registry>,
    item: &ItemSource,
) -> sqlx::Result<()> {
    let unknown = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "n!: i64" FROM pages WHERE item_id = ? AND width IS NULL"#,
        item.id
    )
    .fetch_one(db)
    .await?;
    if unknown == 0 {
        return Ok(());
    }
    let (pool, registry, src) = (pool.clone(), registry.clone(), item.clone());
    let dims =
        match tokio::task::spawn_blocking(move || read_dimensions(&pool, &registry, &src)).await {
            Ok(Ok(dims)) => dims,
            Ok(Err(e)) => {
                tracing::warn!("page sizes for item {}: {e}", item.id);
                return Ok(());
            }
            Err(e) => {
                tracing::warn!("page sizes for item {}: panicked: {e}", item.id);
                return Ok(());
            }
        };
    let mut tx = db.begin().await?;
    for (index, w, h) in dims {
        let (index, w, h) = (index as i64, i64::from(w), i64::from(h));
        sqlx::query!(
            "UPDATE pages SET width = ?, height = ? WHERE item_id = ? AND idx = ?",
            w,
            h,
            item.id,
            index
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}
