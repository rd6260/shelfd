mod common;

use shelfd::config::LibraryConfig;
use shelfd::library;

fn lib(name: &str, path: &str) -> LibraryConfig {
    LibraryConfig {
        name: name.into(),
        path: path.into(),
    }
}

#[tokio::test]
async fn migrations_apply_and_pragmas_are_set() {
    let (db, _dir) = common::temp_db().await;
    let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(fk, 1);
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(mode, "wal");
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '\\_%' ESCAPE '\\'
         AND name NOT LIKE 'sqlite%' ORDER BY name",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(
        tables,
        [
            "items",
            "libraries",
            "page_cache",
            "pages",
            "progress",
            "series",
            "series_prefs",
            "users"
        ]
    );
}

#[tokio::test]
async fn reopening_an_existing_database_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.db");
    let db = shelfd::db::connect(&path).await.unwrap();
    library::sync_from_config(&db, &[lib("Manga", "/m")])
        .await
        .unwrap();
    db.close().await;
    let db = shelfd::db::connect(&path).await.unwrap();
    assert_eq!(library::list(&db).await.unwrap().len(), 1);
}

#[tokio::test]
async fn library_sync_adds_moves_removes_and_restores() {
    let (db, _dir) = common::temp_db().await;

    library::sync_from_config(
        &db,
        &[lib("Manga", "/srv/manga"), lib("Comics", "/srv/comics")],
    )
    .await
    .unwrap();
    let libs = library::list(&db).await.unwrap();
    let names: Vec<_> = libs.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Comics", "Manga"]);
    let manga_id = libs[1].id;

    // Moving a library (same name, new path, different case) keeps its id.
    library::sync_from_config(&db, &[lib("MANGA", "/mnt/manga")])
        .await
        .unwrap();
    let libs = library::list(&db).await.unwrap();
    assert_eq!(libs.len(), 1, "Comics should be marked removed");
    assert_eq!(libs[0].id, manga_id);
    assert_eq!(libs[0].name, "MANGA");
    assert_eq!(libs[0].root_path, "/mnt/manga");

    // Re-adding a removed library restores the same row.
    let comics_id: i64 = sqlx::query_scalar("SELECT id FROM libraries WHERE name = 'Comics'")
        .fetch_one(&db)
        .await
        .unwrap();
    library::sync_from_config(
        &db,
        &[lib("MANGA", "/mnt/manga"), lib("comics", "/srv/comics")],
    )
    .await
    .unwrap();
    let libs = library::list(&db).await.unwrap();
    assert_eq!(libs.len(), 2);
    assert!(libs.iter().any(|l| l.id == comics_id));
}

#[tokio::test]
async fn deleting_a_user_cascades_to_progress() {
    let (db, _dir) = common::temp_db().await;
    library::sync_from_config(&db, &[lib("Manga", "/m")])
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, pin_hash, created_at) VALUES (1, 'u', 'h', 0);
         INSERT INTO series (id, library_id, folder_name, name, sort_name, created_at, updated_at)
             VALUES (1, 1, 'S', 'S', 's', 0, 0);
         INSERT INTO items (id, series_id, rel_path, format, reading_mode, size_bytes, mtime,
                            title, kind, sort_key, added_at, updated_at)
             VALUES (1, 1, 'S/a.cbz', 'cbz', 'paged', 1, 1, 'a', 'chapter', 'a', 0, 0);
         INSERT INTO progress (user_id, item_id, page, updated_at) VALUES (1, 1, 3, 0);",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("DELETE FROM users WHERE id = 1")
        .execute(&db)
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM progress")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn check_constraints_reject_bad_values() {
    let (db, _dir) = common::temp_db().await;
    let bad = sqlx::query(
        "INSERT INTO users (username, pin_hash, is_admin, created_at) VALUES ('x', 'h', 2, 0)",
    )
    .execute(&db)
    .await;
    assert!(bad.is_err());
}
