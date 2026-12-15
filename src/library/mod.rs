//! Libraries (configured root folders), scanning, browsing and serving content.

pub mod browse;
pub mod naming;
pub mod pages;
pub mod reflow;
pub mod scanner;

use serde::Serialize;

use crate::config::LibraryConfig;
use crate::db::{Db, now_ms};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Library {
    pub id: i64,
    pub name: String,
    pub root_path: String,
    pub last_scan_at: Option<i64>,
}

/// Make the `libraries` table match the config. Libraries are matched by name
/// (case-insensitive), so changing a library's path keeps its data. Libraries
/// dropped from the config are marked removed, not deleted, and come back with
/// their data if re-added.
pub async fn sync_from_config(db: &Db, libs: &[LibraryConfig]) -> sqlx::Result<()> {
    let now = now_ms();
    let mut tx = db.begin().await?;
    for lib in libs {
        let path = lib
            .path
            .to_str()
            .expect("library paths are validated as UTF-8");
        sqlx::query!(
            "INSERT INTO libraries (name, root_path) VALUES (?, ?)
             ON CONFLICT (name) DO UPDATE
             SET name = excluded.name, root_path = excluded.root_path, removed_at = NULL",
            lib.name,
            path,
        )
        .execute(&mut *tx)
        .await?;
    }
    let active = sqlx::query!("SELECT id, name FROM libraries WHERE removed_at IS NULL")
        .fetch_all(&mut *tx)
        .await?;
    for row in active {
        if !libs.iter().any(|l| l.name.eq_ignore_ascii_case(&row.name)) {
            sqlx::query!(
                "UPDATE libraries SET removed_at = ? WHERE id = ?",
                now,
                row.id
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await
}

/// Libraries currently in the config, by name.
pub async fn list(db: &Db) -> sqlx::Result<Vec<Library>> {
    sqlx::query_as!(
        Library,
        "SELECT id, name, root_path, last_scan_at FROM libraries
         WHERE removed_at IS NULL ORDER BY name"
    )
    .fetch_all(db)
    .await
}

/// Where an item's content lives and which version of it is current.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemSource {
    pub id: i64,
    pub format: String,
    pub path: std::path::PathBuf,
    pub size: i64,
    pub mtime: i64,
}

impl ItemSource {
    /// Changes whenever the file does: used in cache keys, ETags and `?v=`.
    pub fn version(&self) -> String {
        format!("{:x}{:x}", self.mtime, self.size)
    }
}

/// An item that is present on disk, in a library still in the config.
pub async fn item_source(db: &Db, item_id: i64) -> sqlx::Result<Option<ItemSource>> {
    let row = sqlx::query!(
        "SELECT i.id, i.format, i.rel_path, i.size_bytes, i.mtime, l.root_path
         FROM items i
         JOIN series s ON s.id = i.series_id
         JOIN libraries l ON l.id = s.library_id
         WHERE i.id = ? AND i.missing_since IS NULL AND s.missing_since IS NULL
           AND l.removed_at IS NULL",
        item_id
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| ItemSource {
        id: r.id,
        format: r.format,
        path: std::path::Path::new(&r.root_path).join(&r.rel_path),
        size: r.size_bytes,
        mtime: r.mtime,
    }))
}

/// The first present item of a series in reading order: its cover is the series cover.
pub async fn series_cover_item(db: &Db, series_id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT i.id FROM items i
         JOIN series s ON s.id = i.series_id
         JOIN libraries l ON l.id = s.library_id
         WHERE s.id = ? AND i.missing_since IS NULL AND s.missing_since IS NULL
           AND l.removed_at IS NULL
         ORDER BY i.sort_key LIMIT 1",
        series_id
    )
    .fetch_optional(db)
    .await
}

/// A file's modification time in unix ms, the unit stored in `items.mtime`.
pub fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}
