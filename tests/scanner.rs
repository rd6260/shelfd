mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use axum::http::StatusCode;
use common::TestApp;
use common::fixtures::{comic_info, jpeg, png, write_epub, write_sample_epub, write_zip, xhtml};
use serde_json::json;
use sqlx::Row;

fn cbz(path: &Path, pages: u8) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let imgs: Vec<(String, Vec<u8>)> = (1..=pages)
        .map(|i| (format!("{i:03}.png"), png(2, 3, i)))
        .collect();
    let entries: Vec<(&str, &[u8])> = imgs
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    write_zip(path, &entries);
}

fn image_folder(dir: &Path, pages: u8) {
    fs::create_dir_all(dir).unwrap();
    for i in 1..=pages {
        fs::write(dir.join(format!("{i}.jpg")), jpeg(2, 3, i)).unwrap();
    }
}

fn set_mtime(path: &Path, secs_ago: u64) {
    let t = SystemTime::now() - Duration::from_secs(secs_ago);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

/// The layouts from the brief, plus awkward cases.
fn build_library(root: &Path) {
    let op = root.join("One Piece");
    cbz(&op.join("Volume 001/One Piece - Ch 001.cbz"), 3);
    cbz(&op.join("Volume 001/One Piece - Ch 002.cbz"), 2);
    cbz(&op.join("Volume 002/One Piece - Ch 008.cbz"), 2);
    cbz(&op.join("Specials/One Piece - Special 001.cbz"), 1);
    cbz(&op.join("One Piece - Vol 03.cbz"), 4);
    cbz(&op.join("One Piece - Vol 03 Ch 020-025.cbz"), 2);

    // Chapters as image folders.
    image_folder(&root.join("Berserk/Ch 001"), 3);
    image_folder(&root.join("Berserk/Ch 002"), 2);

    // A series folder that is itself one image folder.
    image_folder(&root.join("Oneshot Story"), 2);

    // Loose images next to archives are not an item.
    let mixed = root.join("Mixed/Volume 1");
    cbz(&mixed.join("ch1.cbz"), 1);
    fs::write(mixed.join("cover.jpg"), jpeg(2, 2, 1)).unwrap();

    // Unsupported, corrupt and junk files.
    let other = root.join("Other");
    cbz(&other.join("Good.cbz"), 1);
    fs::write(other.join("broken.epub"), b"PK\x03\x04 not a real epub").unwrap();
    fs::write(other.join("old.cbr"), b"Rar!\x1a\x07\x00").unwrap();
    fs::write(other.join("broken.cbz"), b"PK\x03\x04 not a real zip").unwrap();
    fs::write(other.join("notes.txt"), b"hello").unwrap();
    write_zip(&other.join("empty.cbz"), &[("readme.txt", b"no images")]);
    cbz(&other.join("__MACOSX/._Good.cbz"), 1);
    cbz(&other.join(".hidden/x.cbz"), 1);

    // Not series: empty folder, hidden folder.
    fs::create_dir_all(root.join("Empty")).unwrap();
    cbz(&root.join(".trash/Some/x.cbz"), 1);

    // A file directly in the root is a series of its own.
    cbz(&root.join("loose.cbz"), 1);
}

async fn setup() -> (TestApp, tempfile::TempDir, PathBuf) {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Manga");
    fs::create_dir_all(&root).unwrap();
    build_library(&root);
    let app = TestApp::with_libraries(vec![("Manga", root.clone())]).await;
    (app, lib, root)
}

async fn series_names(app: &TestApp) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM series WHERE missing_since IS NULL ORDER BY sort_name")
        .fetch_all(&app.state.db)
        .await
        .unwrap()
}

/// `(rel_path, kind, volume, chapter_start, chapter_end, page_count)` in reading order.
async fn items(
    app: &TestApp,
    series: &str,
) -> Vec<(String, String, Option<f64>, Option<f64>, Option<f64>, i64)> {
    sqlx::query(
        "SELECT i.rel_path, i.kind, i.volume, i.chapter_start, i.chapter_end, i.page_count
         FROM items i JOIN series s ON s.id = i.series_id
         WHERE s.name = ? AND i.missing_since IS NULL ORDER BY i.sort_key",
    )
    .bind(series)
    .fetch_all(&app.state.db)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5)))
    .collect()
}

#[tokio::test]
async fn first_scan_finds_series_and_items() {
    let (app, _lib, _root) = setup().await;
    let report = app.scan().await;

    assert_eq!(
        series_names(&app).await,
        [
            "Berserk",
            "loose",
            "Mixed",
            "One Piece",
            "Oneshot Story",
            "Other"
        ]
    );
    assert_eq!(report.series_added, 6);
    assert_eq!(report.items_added, 12);
    assert_eq!(report.unsupported.get("epub"), None, "EPUB is supported");
    assert_eq!(report.unsupported.get("cbr"), Some(&1));
    // broken.cbz, broken.epub and empty.cbz.
    assert_eq!(report.error_count, 3, "{:?}", report.errors);
    assert!(report.errors.iter().any(|e| e.contains("broken.cbz")));
    assert!(report.errors.iter().any(|e| e.contains("broken.epub")));
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("empty.cbz") && e.contains("no readable pages"))
    );

    let op = items(&app, "One Piece").await;
    let summary: Vec<_> = op
        .iter()
        .map(|i| (i.0.as_str(), i.1.as_str(), i.2, i.3, i.4, i.5))
        .collect();
    assert_eq!(
        summary,
        [
            (
                "One Piece/Volume 001/One Piece - Ch 001.cbz",
                "chapter",
                Some(1.0),
                Some(1.0),
                None,
                3
            ),
            (
                "One Piece/Volume 001/One Piece - Ch 002.cbz",
                "chapter",
                Some(1.0),
                Some(2.0),
                None,
                2
            ),
            (
                "One Piece/Volume 002/One Piece - Ch 008.cbz",
                "chapter",
                Some(2.0),
                Some(8.0),
                None,
                2
            ),
            (
                "One Piece/One Piece - Vol 03.cbz",
                "volume",
                Some(3.0),
                None,
                None,
                4
            ),
            (
                "One Piece/One Piece - Vol 03 Ch 020-025.cbz",
                "chapter",
                Some(3.0),
                Some(20.0),
                Some(25.0),
                2
            ),
            (
                "One Piece/Specials/One Piece - Special 001.cbz",
                "special",
                None,
                Some(1.0),
                None,
                1
            ),
        ]
    );

    let berserk = items(&app, "Berserk").await;
    assert_eq!(berserk.len(), 2);
    assert_eq!(
        (berserk[0].0.as_str(), berserk[0].3, berserk[0].5),
        ("Berserk/Ch 001", Some(1.0), 3)
    );

    let oneshot = items(&app, "Oneshot Story").await;
    assert_eq!(oneshot.len(), 1);
    assert_eq!((oneshot[0].0.as_str(), oneshot[0].5), ("Oneshot Story", 2));

    let mixed = items(&app, "Mixed").await;
    assert_eq!(
        mixed.iter().map(|i| i.0.as_str()).collect::<Vec<_>>(),
        ["Mixed/Volume 1/ch1.cbz"]
    );

    let other = items(&app, "Other").await;
    assert_eq!(
        other.iter().map(|i| i.0.as_str()).collect::<Vec<_>>(),
        ["Other/Good.cbz"]
    );

    // Page index stored in order with mime types.
    let pages: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT p.idx, p.entry_name, p.mime FROM pages p JOIN items i ON i.id = p.item_id
         WHERE i.rel_path = 'Berserk/Ch 001' ORDER BY p.idx",
    )
    .fetch_all(&app.state.db)
    .await
    .unwrap();
    assert_eq!(
        pages,
        [
            (0, "1.jpg".into(), "image/jpeg".into()),
            (1, "2.jpg".into(), "image/jpeg".into()),
            (2, "3.jpg".into(), "image/jpeg".into())
        ]
    );

    let last_scan: Option<i64> = sqlx::query_scalar("SELECT last_scan_at FROM libraries")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert!(last_scan.is_some());
}

#[tokio::test]
async fn rescan_without_changes_is_a_no_op() {
    let (app, _lib, _root) = setup().await;
    app.scan().await;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM items ORDER BY id")
        .fetch_all(&app.state.db)
        .await
        .unwrap();

    let report = app.scan().await;
    assert_eq!(
        (
            report.series_added,
            report.items_added,
            report.items_updated,
            report.items_missing
        ),
        (0, 0, 0, 0)
    );
    assert_eq!(report.items_unchanged, 12);
    let again: Vec<i64> = sqlx::query_scalar("SELECT id FROM items ORDER BY id")
        .fetch_all(&app.state.db)
        .await
        .unwrap();
    assert_eq!(ids, again);
}

#[tokio::test]
async fn changed_files_are_reinspected() {
    let (app, _lib, root) = setup().await;
    app.scan().await;
    let path = root.join("One Piece/Volume 001/One Piece - Ch 002.cbz");
    let id: i64 = sqlx::query_scalar("SELECT id FROM items WHERE rel_path LIKE '%Ch 002.cbz'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    // Pretend page sizes were recorded before the change.
    sqlx::query("UPDATE pages SET width = 2, height = 3 WHERE item_id = ?")
        .bind(id)
        .execute(&app.state.db)
        .await
        .unwrap();

    cbz(&path, 5);
    set_mtime(&path, 10);
    // A page added to an image folder changes it too.
    fs::write(root.join("Berserk/Ch 002/3.jpg"), jpeg(2, 3, 9)).unwrap();

    let report = app.scan().await;
    assert_eq!(report.items_updated, 2, "{report:?}");
    assert_eq!(report.items_added, 0);

    let (same_id, count): (i64, i64) =
        sqlx::query_as("SELECT id, page_count FROM items WHERE rel_path LIKE '%Ch 002.cbz'")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!((same_id, count), (id, 5), "same row, new page count");
    let pages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages WHERE item_id = ?")
        .bind(id)
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(pages, 5);
    let sized: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM pages WHERE item_id = ? AND width IS NOT NULL")
            .bind(id)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(sized, 0, "stale page sizes dropped");
    assert_eq!(items(&app, "Berserk").await[1].5, 3);
}

#[tokio::test]
async fn removed_files_go_missing_and_come_back_with_the_same_id() {
    let (app, lib, root) = setup().await;
    app.scan().await;
    let ch1 = root.join("One Piece/Volume 001/One Piece - Ch 001.cbz");
    let id: i64 = sqlx::query_scalar("SELECT id FROM items WHERE rel_path LIKE '%Ch 001.cbz'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    // Move a file away and remove a whole series.
    let parked = lib.path().join("parked.cbz");
    fs::rename(&ch1, &parked).unwrap();
    let berserk = root.join("Berserk");
    let parked_dir = lib.path().join("Berserk");
    fs::rename(&berserk, &parked_dir).unwrap();

    let report = app.scan().await;
    assert_eq!(
        (report.items_missing, report.series_missing),
        (1, 1),
        "{report:?}"
    );
    assert_eq!(items(&app, "One Piece").await.len(), 5);
    assert!(!series_names(&app).await.contains(&"Berserk".to_string()));

    fs::rename(&parked, &ch1).unwrap();
    fs::rename(&parked_dir, &berserk).unwrap();
    let report = app.scan().await;
    assert_eq!(report.items_restored, 1, "{report:?}");
    assert_eq!(report.series_added, 0, "Berserk restored, not re-added");
    let back: i64 = sqlx::query_scalar(
        "SELECT id FROM items WHERE rel_path LIKE '%Ch 001.cbz' AND missing_since IS NULL",
    )
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(back, id);
    assert!(series_names(&app).await.contains(&"Berserk".to_string()));
}

#[tokio::test]
async fn unreadable_root_marks_nothing_missing() {
    let (app, lib, root) = setup().await;
    app.scan().await;
    // Simulate an unmounted drive: the root disappears.
    fs::rename(&root, lib.path().join("elsewhere")).unwrap();
    let report = app.scan().await;
    assert_eq!(report.error_count, 1);
    assert_eq!((report.items_missing, report.series_missing), (0, 0));
    assert_eq!(series_names(&app).await.len(), 6);
}

#[tokio::test]
async fn comic_info_direction_and_metadata_are_stored() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Manga");
    let path = root.join("Vagabond/Vagabond - Vol 01.cbz");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_zip(
        &path,
        &[
            (
                "ComicInfo.xml",
                &comic_info(
                    "<Title>Book One</Title><Writer>Inoue</Writer><Manga>YesAndRightToLeft</Manga>",
                ),
            ),
            ("1.png", &png(2, 2, 1)),
        ],
    );
    let app = TestApp::with_libraries(vec![("Manga", root)]).await;
    app.scan().await;
    let (dir,): (Option<String>,) = sqlx::query_as("SELECT reading_direction FROM series")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(dir.as_deref(), Some("rtl"));
    let (title, meta): (String, String) = sqlx::query_as("SELECT title, meta_json FROM items")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(title, "Book One");
    let meta: serde_json::Value = serde_json::from_str(&meta).unwrap();
    assert_eq!(meta["authors"], json!(["Inoue"]));
    assert_eq!(meta["direction"], "rtl");
}

#[tokio::test]
async fn symlink_loops_terminate() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Manga");
    cbz(&root.join("Loop/Ch 1.cbz"), 1);
    std::os::unix::fs::symlink(root.join("Loop"), root.join("Loop/again")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("Loop/up")).unwrap();
    let app = TestApp::with_libraries(vec![("Manga", root)]).await;
    let report = app.scan().await;
    assert_eq!(report.items_added, 1, "{report:?}");
}

#[tokio::test]
async fn scan_endpoints_are_admin_only_and_report_results() {
    let (app, _lib, _root) = setup().await;
    let admin = app
        .post(
            "/api/v1/auth/setup",
            None,
            json!({"username": "admin", "pin": "1234"}),
        )
        .await
        .json["token"]
        .as_str()
        .unwrap()
        .to_string();
    app.post(
        "/api/v1/admin/users",
        Some(&admin),
        json!({"username": "kid", "pin": "5555"}),
    )
    .await;
    let kid = app.login("kid", "5555").await;

    assert_eq!(
        app.post("/api/v1/admin/scan", Some(&kid), json!({}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/v1/admin/scan", None).await.status,
        StatusCode::UNAUTHORIZED
    );

    let res = app
        .post("/api/v1/admin/scan", Some(&admin), json!({}))
        .await;
    assert_eq!(res.status, StatusCode::ACCEPTED);
    assert_eq!(res.json["started"], true);
    assert_eq!(res.json["status"]["running"], true);

    let mut status = json!(null);
    for _ in 0..200 {
        status = app.get("/api/v1/admin/scan", Some(&admin)).await.json;
        if status["running"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status["running"], false, "scan did not finish");
    assert_eq!(status["last_report"]["items_added"], 12);
    assert!(status["finished_at"].as_i64().unwrap() >= status["started_at"].as_i64().unwrap());
}

#[tokio::test]
async fn epubs_are_reflowable_items_named_from_their_metadata() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Novels");
    let series = root.join("Test Series");
    fs::create_dir_all(&series).unwrap();
    write_sample_epub(&series.join("book.epub")); // series index 2 in its metadata
    write_sample_epub(&series.join("Test Series - Vol 01.epub")); // the file name wins
    write_epub(
        &series.join("empty.epub"),
        &[("OEBPS/content.opf", b"<package><spine/></package>")],
    );
    let app = TestApp::with_libraries(vec![("Novels", root.clone())]).await;
    let report = app.scan().await;
    assert_eq!(report.items_added, 2, "{:?}", report.errors);
    assert_eq!(report.error_count, 1);
    assert!(
        report.errors[0].contains("empty.epub")
            && report.errors[0].contains("no readable sections")
    );

    type Row = (
        String,
        String,
        String,
        String,
        Option<f64>,
        Option<i64>,
        String,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT rel_path, format, reading_mode, kind, volume, page_count, title
         FROM items ORDER BY sort_key",
    )
    .fetch_all(&app.state.db)
    .await
    .unwrap();
    let mode = ("epub".to_string(), "reflowable".to_string());
    assert_eq!(rows.len(), 2);
    for (rel, format, reading_mode, kind, volume, pages, title) in &rows {
        assert_eq!((format, reading_mode), (&mode.0, &mode.1), "{rel}");
        assert_eq!(kind, "volume", "{rel}");
        assert_eq!(*pages, None, "{rel}: reflowable items have no page count");
        assert_eq!(title, "The Test Book", "{rel}");
        let expected = if rel.ends_with("Vol 01.epub") {
            1.0
        } else {
            2.0
        };
        assert_eq!(*volume, Some(expected), "{rel}");
    }
    assert!(rows[0].0.ends_with("Vol 01.epub"), "volume 1 reads first");

    let pages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(pages, 0);
}

#[tokio::test]
async fn loose_books_in_a_library_root_are_series_named_after_their_title() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Books");
    fs::create_dir_all(root.join("Mistborn")).unwrap();
    let file = root.join("The Test Book (z-lib.org).epub");
    write_sample_epub(&file);
    write_sample_epub(&root.join("Mistborn/Mistborn 1.epub")); // a series folder still works
    // No title in the package document: the file name is used.
    write_epub(
        &root.join("Untitled Notes.epub"),
        &[
            (
                "OEBPS/content.opf",
                br#"<package><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#,
            ),
            ("OEBPS/c.xhtml", &xhtml("<p>Hello.</p>")),
        ],
    );
    fs::write(root.join("Scanned.pdf"), b"%PDF-1.4").unwrap();

    let app = TestApp::with_libraries(vec![("Books", root.clone())]).await;
    let report = app.scan().await;
    assert_eq!(
        (report.series_added, report.items_added, report.error_count),
        (3, 3, 0),
        "{:?}",
        report.errors
    );
    assert_eq!(report.unsupported.get("pdf"), Some(&1));
    assert_eq!(
        series_names(&app).await,
        ["Mistborn", "The Test Book", "Untitled Notes"]
    );
    let (rel, title): (String, String) = sqlx::query_as(
        "SELECT i.rel_path, i.title FROM items i JOIN series s ON s.id = i.series_id
         WHERE s.folder_name = 'The Test Book (z-lib.org).epub'",
    )
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(
        (rel.as_str(), title.as_str()),
        ("The Test Book (z-lib.org).epub", "The Test Book")
    );

    // Listed like any series, and readable.
    let token = app.setup_admin().await;
    let page = app.get("/api/v1/series", Some(&token)).await;
    assert_eq!(page.status, StatusCode::OK);
    let id = page.json["series"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "The Test Book")
        .map(|s| s["id"].as_i64().unwrap())
        .expect("listed");
    let detail = app.get(&format!("/api/v1/series/{id}"), Some(&token)).await;
    assert_eq!(detail.json["items"].as_array().unwrap().len(), 1);

    // Unchanged on a rescan; gone (progress kept) when the file is removed, and back.
    let report = app.scan().await;
    assert_eq!((report.series_added, report.items_unchanged), (0, 3));
    let parked = lib.path().join("parked.epub");
    fs::rename(&file, &parked).unwrap();
    let report = app.scan().await;
    assert_eq!(report.series_missing, 1, "{report:?}");
    assert!(
        !series_names(&app)
            .await
            .contains(&"The Test Book".to_string())
    );
    fs::rename(&parked, &file).unwrap();
    let report = app.scan().await;
    assert_eq!(
        (report.series_added, report.items_unchanged),
        (0, 3),
        "{report:?}"
    );
    assert!(
        series_names(&app)
            .await
            .contains(&"The Test Book".to_string())
    );
}
