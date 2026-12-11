//! Libraries (configured root folders) and, later, scanning.

pub mod naming;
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
