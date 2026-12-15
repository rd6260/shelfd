//! Library scanning.
//!
//! 1. Walk each library root (blocking I/O on the blocking pool). Every
//!    direct child folder of a root is a series; inside it, at any depth, a
//!    supported file is an item, and a folder holding only images is an item.
//!    A supported file directly in a root is a series of its own, named after
//!    the item's title (a book without a folder).
//! 2. Compare with the database by path + size + mtime, one transaction per
//!    series. Only new or changed items are inspected (zip index, ComicInfo,
//!    EPUB package document).
//! 3. Items and series no longer on disk are marked missing, never deleted,
//!    so reading progress survives an unmounted drive or a moved folder.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::{Library, mtime_ms, naming};
use crate::db::{Db, now_ms};
use crate::formats::sniff::is_junk;
use crate::formats::{FormatError, ImageKind, Inspection, ReadingMode, Registry, natsort};

/// Book formats we recognise but cannot read yet: counted in the report.
const UNSUPPORTED_EXTS: &[&str] = &["cbr", "rar", "cb7", "7z", "cbt", "pdf", "mobi", "azw3"];
const MAX_REPORTED_ERRORS: usize = 100;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanReport {
    pub libraries: usize,
    pub series_added: usize,
    pub series_missing: usize,
    pub items_added: usize,
    pub items_updated: usize,
    pub items_unchanged: usize,
    pub items_missing: usize,
    pub items_restored: usize,
    /// Count of recognised-but-unsupported files by extension.
    pub unsupported: BTreeMap<String, usize>,
    pub error_count: usize,
    /// The first errors, for display.
    pub errors: Vec<String>,
    pub duration_ms: i64,
}

impl ScanReport {
    fn error(&mut self, msg: String) {
        tracing::warn!("scan: {msg}");
        self.error_count += 1;
        if self.errors.len() < MAX_REPORTED_ERRORS {
            self.errors.push(msg);
        }
    }
}

// ---------------------------------------------------------------- walking

#[derive(Debug, Clone)]
struct FoundItem {
    /// Relative to the library root, `/`-separated.
    rel_path: String,
    format: &'static str,
    is_file: bool,
    size: i64,
    mtime: i64,
}

#[derive(Debug)]
struct FoundSeries {
    /// The folder's name, or for a [`FoundSeries::loose`] file the file's.
    folder_name: String,
    items: Vec<FoundItem>,
    /// A file directly in the library root: a one-item series named after
    /// the item, not the file.
    loose: bool,
}

struct Entry {
    name: String,
    path: PathBuf,
    meta: fs::Metadata,
}

fn ext_of(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

struct Walker<'a> {
    registry: &'a Registry,
    report: ScanReport,
    /// Canonical directories already walked: guards against symlink loops.
    visited: HashSet<PathBuf>,
}

impl Walker<'_> {
    /// `None` if the root cannot be read: nothing must then be marked missing.
    fn walk_library(&mut self, root: &Path) -> Option<Vec<FoundSeries>> {
        let entries = match self.list_dir(root, "") {
            Ok(e) => e,
            Err(e) => {
                self.report
                    .error(format!("library root {} unreadable: {e}", root.display()));
                return None;
            }
        };
        if let Ok(canon) = root.canonicalize() {
            self.visited.insert(canon);
        }
        let mut found = Vec::new();
        for entry in entries {
            if entry.meta.is_dir() {
                if !self.first_visit(&entry.path) {
                    continue;
                }
                let items = self.walk_container(&entry.path, &entry.name);
                if !items.is_empty() {
                    found.push(FoundSeries {
                        folder_name: entry.name,
                        items,
                        loose: false,
                    });
                }
            } else if let Some(item) = self.file_item(&entry, "") {
                found.push(FoundSeries {
                    folder_name: entry.name,
                    items: vec![item],
                    loose: true,
                });
            }
        }
        Some(found)
    }

    fn first_visit(&mut self, dir: &Path) -> bool {
        match dir.canonicalize() {
            Ok(canon) => self.visited.insert(canon),
            Err(e) => {
                self.report.error(format!("{}: {e}", dir.display()));
                false
            }
        }
    }

    /// The item a file in `rel` is, if a format reads it; unsupported book
    /// formats are counted.
    fn file_item(&mut self, entry: &Entry, rel: &str) -> Option<FoundItem> {
        match self.registry.detect_file(&entry.path) {
            Ok(Some(format)) => Some(FoundItem {
                rel_path: join(rel, &entry.name),
                format: format.id(),
                is_file: true,
                size: entry.meta.len() as i64,
                mtime: mtime_ms(&entry.meta),
            }),
            Ok(None) => {
                let ext = ext_of(&entry.name);
                if UNSUPPORTED_EXTS.contains(&ext.as_str()) {
                    *self.report.unsupported.entry(ext).or_default() += 1;
                }
                None
            }
            Err(e) => {
                self.report
                    .error(format!("{}: {e}", join(rel, &entry.name)));
                None
            }
        }
    }

    /// Non-junk, UTF-8-named entries of `dir`, following symlinks.
    fn list_dir(&mut self, dir: &Path, rel: &str) -> std::io::Result<Vec<Entry>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                self.report.error(format!(
                    "{}: name is not valid UTF-8",
                    entry.path().display()
                ));
                continue;
            };
            if is_junk(&name) {
                continue;
            }
            match fs::metadata(entry.path()) {
                Ok(meta) => out.push(Entry {
                    name,
                    path: entry.path(),
                    meta,
                }),
                Err(e) => self.report.error(format!("{}: {e}", join(rel, &name))),
            }
        }
        Ok(out)
    }

    /// Items inside `dir` (a series folder or a folder within one). A folder
    /// with images but no subfolders or archives is itself one item.
    fn walk_container(&mut self, dir: &Path, rel: &str) -> Vec<FoundItem> {
        let entries = match self.list_dir(dir, rel) {
            Ok(e) => e,
            Err(e) => {
                self.report.error(format!("{rel}: {e}"));
                return Vec::new();
            }
        };

        let mut items = Vec::new();
        let mut subdirs = Vec::new();
        let mut loose_images = 0usize;
        for entry in &entries {
            if entry.meta.is_dir() {
                subdirs.push(entry);
            } else if let Some(item) = self.file_item(entry, rel) {
                items.push(item);
            } else if ImageKind::from_name(&entry.name).is_some() {
                loose_images += 1;
            }
        }

        if subdirs.is_empty() && items.is_empty() && loose_images > 0 {
            if let Some(format) = self.registry.detect_dir(dir) {
                return vec![image_dir_item(dir, rel, format.id(), &entries)];
            }
        } else if loose_images > 0 {
            tracing::debug!(
                "scan: {rel}: ignoring {loose_images} loose images next to other items"
            );
        }

        for sub in subdirs {
            if self.first_visit(&sub.path) {
                items.extend(self.walk_container(&sub.path, &join(rel, &sub.name)));
            }
        }
        items
    }
}

/// An image folder changes when any image in it does: size is the total of
/// its files, mtime the newest of the folder and its files.
fn image_dir_item(dir: &Path, rel: &str, format: &'static str, entries: &[Entry]) -> FoundItem {
    let files = entries.iter().filter(|e| e.meta.is_file());
    let size = files.clone().map(|e| e.meta.len() as i64).sum();
    let dir_mtime = fs::metadata(dir).map(|m| mtime_ms(&m)).unwrap_or(0);
    let mtime = files.map(|e| mtime_ms(&e.meta)).fold(dir_mtime, i64::max);
    FoundItem {
        rel_path: rel.to_string(),
        format,
        is_file: false,
        size,
        mtime,
    }
}

fn join(rel: &str, name: &str) -> String {
    if rel.is_empty() {
        name.to_string()
    } else {
        format!("{rel}/{name}")
    }
}

// ---------------------------------------------------------------- database sync

struct ExistingItem {
    id: i64,
    format: String,
    size: i64,
    mtime: i64,
    missing: bool,
}

/// Scan every active library and report what changed.
pub async fn scan_all(db: &Db, registry: &Arc<Registry>) -> ScanReport {
    let started = Instant::now();
    let mut report = ScanReport::default();
    let libraries = match super::list(db).await {
        Ok(l) => l,
        Err(e) => {
            report.error(format!("database: {e}"));
            return report;
        }
    };
    for lib in &libraries {
        report.libraries += 1;
        report = scan_library(db, registry, lib, report).await;
    }
    report.duration_ms = started.elapsed().as_millis() as i64;
    report
}

async fn scan_library(
    db: &Db,
    registry: &Arc<Registry>,
    lib: &Library,
    report: ScanReport,
) -> ScanReport {
    let root = PathBuf::from(&lib.root_path);
    let reg = registry.clone();
    let walked = tokio::task::spawn_blocking(move || {
        let mut walker = Walker {
            registry: &reg,
            report,
            visited: HashSet::new(),
        };
        let found = walker.walk_library(&root);
        (found, walker.report)
    })
    .await;
    let (found, mut report) = match walked {
        Ok(r) => r,
        Err(e) => {
            let mut report = ScanReport::default();
            report.error(format!("library {:?}: walk panicked: {e}", lib.name));
            return report;
        }
    };
    let Some(found) = found else { return report };
    if let Err(e) = sync_library(db, registry, lib, found, &mut report).await {
        report.error(format!("library {:?}: database: {e}", lib.name));
    }
    report
}

async fn sync_library(
    db: &Db,
    registry: &Arc<Registry>,
    lib: &Library,
    found: Vec<FoundSeries>,
    report: &mut ScanReport,
) -> sqlx::Result<()> {
    let now = now_ms();
    let existing: HashMap<String, (i64, bool)> = sqlx::query!(
        "SELECT id, folder_name, missing_since FROM series WHERE library_id = ?",
        lib.id
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|r| (r.folder_name, (r.id, r.missing_since.is_some())))
    .collect();

    let mut seen = HashSet::new();
    for series in found {
        seen.insert(series.folder_name.clone());
        let known = existing.get(&series.folder_name).copied();
        sync_series(db, registry, lib, known, series, report).await?;
    }

    for (folder, (id, missing)) in &existing {
        if !missing && !seen.contains(folder) {
            sqlx::query!("UPDATE series SET missing_since = ? WHERE id = ?", now, id)
                .execute(db)
                .await?;
            report.series_missing += 1;
        }
    }
    sqlx::query!(
        "UPDATE libraries SET last_scan_at = ? WHERE id = ?",
        now,
        lib.id
    )
    .execute(db)
    .await?;
    Ok(())
}

async fn sync_series(
    db: &Db,
    registry: &Arc<Registry>,
    lib: &Library,
    known: Option<(i64, bool)>,
    series: FoundSeries,
    report: &mut ScanReport,
) -> sqlx::Result<()> {
    let now = now_ms();
    let folder = &series.folder_name;
    let loose = series.loose;
    let series_id = match known {
        Some((id, missing)) => {
            if missing {
                sqlx::query!(
                    "UPDATE series SET missing_since = NULL, updated_at = ? WHERE id = ?",
                    now,
                    id
                )
                .execute(db)
                .await?;
            }
            id
        }
        None => {
            // A loose file is renamed after its item's title below.
            let name = if loose {
                folder
                    .rsplit_once('.')
                    .map_or(folder.as_str(), |(stem, _)| stem)
            } else {
                folder.as_str()
            };
            let sort_name = natsort::sort_key(name);
            let id = sqlx::query_scalar!(
                "INSERT INTO series (library_id, folder_name, name, sort_name, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?) RETURNING id AS \"id!\"",
                lib.id,
                folder,
                name,
                sort_name,
                now,
                now
            )
            .fetch_one(db)
            .await?;
            report.series_added += 1;
            id
        }
    };

    let existing: HashMap<String, ExistingItem> = sqlx::query!(
        "SELECT id, rel_path, format, size_bytes, mtime, missing_since FROM items WHERE series_id = ?",
        series_id
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|r| {
        let item = ExistingItem {
            id: r.id,
            format: r.format,
            size: r.size_bytes,
            mtime: r.mtime,
            missing: r.missing_since.is_some(),
        };
        (r.rel_path, item)
    })
    .collect();

    let mut seen = HashSet::new();
    let mut to_inspect = Vec::new();
    let mut restored = Vec::new();
    for item in series.items {
        seen.insert(item.rel_path.clone());
        match existing.get(&item.rel_path) {
            Some(e) if e.format == item.format && e.size == item.size && e.mtime == item.mtime => {
                if e.missing {
                    restored.push(e.id);
                } else {
                    report.items_unchanged += 1;
                }
            }
            _ => to_inspect.push(item),
        }
    }

    let reg = registry.clone();
    let root_rel_items = to_inspect.clone();
    let library_root = lib.root_path.clone();
    let inspected: Vec<(FoundItem, Result<Inspection, FormatError>)> =
        tokio::task::spawn_blocking(move || {
            let root = PathBuf::from(library_root);
            root_rel_items
                .into_iter()
                .map(|item| {
                    let format = reg
                        .by_id(item.format)
                        .expect("format came from this registry");
                    let result = format.inspect(&root.join(&item.rel_path));
                    (item, result)
                })
                .collect()
        })
        .await
        .unwrap_or_else(|e| {
            report.error(format!("{folder}: inspection panicked: {e}"));
            Vec::new()
        });

    let mut tx = db.begin().await?;
    for id in restored {
        sqlx::query!("UPDATE items SET missing_since = NULL WHERE id = ?", id)
            .execute(&mut *tx)
            .await?;
        report.items_restored += 1;
    }

    let mut direction = None;
    for (item, result) in inspected {
        let mode = registry
            .by_id(item.format)
            .map_or(ReadingMode::Paged, |f| f.reading_mode());
        let ins = match result {
            Ok(ins) if ins.is_empty() => {
                let what = match mode {
                    ReadingMode::Paged => "pages",
                    ReadingMode::Reflowable => "sections",
                };
                report.error(format!("{}: no readable {what}", item.rel_path));
                continue;
            }
            Ok(ins) => ins,
            Err(e) => {
                report.error(format!("{}: {e}", item.rel_path));
                continue;
            }
        };
        if !ins.skipped.is_empty() {
            tracing::warn!(
                "scan: {}: skipped {} pages the app cannot display (AVIF/JPEG XL)",
                item.rel_path,
                ins.skipped.len()
            );
        }
        direction = direction.or(ins.meta.direction);

        let in_series = item
            .rel_path
            .strip_prefix(folder.as_str())
            .and_then(|r| r.strip_prefix('/'))
            .unwrap_or(&item.rel_path);
        let name = naming::resolve(folder, in_series, item.is_file, &ins.meta);
        let kind = name.kind.as_str();
        let page_count = (mode == ReadingMode::Paged).then_some(ins.pages.len() as i64);
        let mode = mode.as_str();
        let meta_json = (!ins.meta.is_empty())
            .then(|| serde_json::to_string(&ins.meta).ok())
            .flatten();

        let item_id = sqlx::query_scalar!(
            "INSERT INTO items (series_id, rel_path, format, reading_mode, size_bytes, mtime,
                                title, kind, volume, chapter_start, chapter_end, group_label,
                                sort_key, page_count, meta_json, added_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (series_id, rel_path) DO UPDATE SET
                format = excluded.format, reading_mode = excluded.reading_mode,
                size_bytes = excluded.size_bytes, mtime = excluded.mtime,
                title = excluded.title, kind = excluded.kind, volume = excluded.volume,
                chapter_start = excluded.chapter_start, chapter_end = excluded.chapter_end,
                group_label = excluded.group_label, sort_key = excluded.sort_key,
                page_count = excluded.page_count, meta_json = excluded.meta_json,
                updated_at = excluded.updated_at, missing_since = NULL
             RETURNING id AS \"id!\"",
            series_id,
            item.rel_path,
            item.format,
            mode,
            item.size,
            item.mtime,
            name.title,
            kind,
            name.volume,
            name.chapter_start,
            name.chapter_end,
            name.group_label,
            name.sort_key,
            page_count,
            meta_json,
            now,
            now
        )
        .fetch_one(&mut *tx)
        .await?;

        if loose {
            let sort_name = natsort::sort_key(&name.title);
            sqlx::query!(
                "UPDATE series SET name = ?, sort_name = ?, updated_at = ? WHERE id = ?",
                name.title,
                sort_name,
                now,
                series_id
            )
            .execute(&mut *tx)
            .await?;
        }

        if existing.contains_key(&item.rel_path) {
            report.items_updated += 1;
        } else {
            report.items_added += 1;
        }

        // Replace the page index (and with it any recorded page sizes).
        sqlx::query!("DELETE FROM pages WHERE item_id = ?", item_id)
            .execute(&mut *tx)
            .await?;
        for (idx, page) in ins.pages.iter().enumerate() {
            let idx = idx as i64;
            let mime = page.kind.mime();
            let size = page.size as i64;
            sqlx::query!(
                "INSERT INTO pages (item_id, idx, entry_name, mime, size_bytes) VALUES (?, ?, ?, ?, ?)",
                item_id,
                idx,
                page.name,
                mime,
                size
            )
            .execute(&mut *tx)
            .await?;
        }
    }

    for (rel, e) in &existing {
        if !e.missing && !seen.contains(rel) {
            sqlx::query!("UPDATE items SET missing_since = ? WHERE id = ?", now, e.id)
                .execute(&mut *tx)
                .await?;
            report.items_missing += 1;
        }
    }

    if let Some(d) = direction {
        let d = d.as_str();
        sqlx::query!(
            "UPDATE series SET reading_direction = ? WHERE id = ?",
            d,
            series_id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

// ---------------------------------------------------------------- scheduling

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanStatus {
    pub running: bool,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub last_report: Option<ScanReport>,
}

/// Runs at most one scan at a time and remembers the last result.
#[derive(Default)]
pub struct ScanManager {
    lock: Arc<AsyncMutex<()>>,
    status: Mutex<ScanStatus>,
}

impl ScanManager {
    pub fn status(&self) -> ScanStatus {
        self.status.lock().unwrap().clone()
    }

    /// Scan now and wait for it. `None` if a scan is already running.
    pub async fn run(&self, db: &Db, registry: &Arc<Registry>) -> Option<ScanReport> {
        let guard = self.lock.clone().try_lock_owned().ok()?;
        Some(self.run_locked(guard, db, registry).await)
    }

    /// Start a scan in the background. `false` if one is already running.
    pub fn start(self: &Arc<Self>, db: Db, registry: Arc<Registry>) -> bool {
        let Ok(guard) = self.lock.clone().try_lock_owned() else {
            return false;
        };
        // Mark running before returning, so a status read right after sees it.
        self.mark_started();
        let this = self.clone();
        tokio::spawn(async move { this.run_locked(guard, &db, &registry).await });
        true
    }

    fn mark_started(&self) {
        let mut s = self.status.lock().unwrap();
        s.running = true;
        s.started_at = Some(now_ms());
    }

    async fn run_locked(
        &self,
        _guard: OwnedMutexGuard<()>,
        db: &Db,
        registry: &Arc<Registry>,
    ) -> ScanReport {
        self.mark_started();
        tracing::info!("scan started");
        let report = scan_all(db, registry).await;
        tracing::info!(
            "scan finished in {} ms: {} series added, {} items added, {} updated, {} unchanged, \
             {} missing, {} restored, {} errors",
            report.duration_ms,
            report.series_added,
            report.items_added,
            report.items_updated,
            report.items_unchanged,
            report.items_missing,
            report.items_restored,
            report.error_count
        );
        if !report.unsupported.is_empty() {
            tracing::info!(
                "scan: unsupported files (not read yet): {:?}",
                report.unsupported
            );
        }
        let mut s = self.status.lock().unwrap();
        s.running = false;
        s.finished_at = Some(now_ms());
        s.last_report = Some(report.clone());
        report
    }

    /// Scan on startup (if asked) and then every `interval` (if non-zero).
    pub fn spawn_periodic(
        self: &Arc<Self>,
        db: Db,
        registry: Arc<Registry>,
        on_startup: bool,
        interval: Duration,
    ) {
        let this = self.clone();
        tokio::spawn(async move {
            if on_startup {
                this.run(&db, &registry).await;
            }
            if interval.is_zero() {
                return;
            }
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await; // the first tick is immediate
            loop {
                ticker.tick().await;
                if this.run(&db, &registry).await.is_none() {
                    tracing::debug!("periodic scan skipped: a scan is already running");
                }
            }
        });
    }
}
