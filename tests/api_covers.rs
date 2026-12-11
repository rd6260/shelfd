mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use axum::http::StatusCode;
use common::TestApp;
use common::fixtures::{comic_info, png, write_zip};

async fn item_id(app: &TestApp, rel_like: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM items WHERE rel_path LIKE ?")
        .bind(rel_like)
        .fetch_one(&app.state.db)
        .await
        .unwrap()
}

fn thumb_files(app: &TestApp) -> Vec<String> {
    let dir = app.state.config.cache_dir().join("thumbs");
    let mut out = Vec::new();
    for shard in fs::read_dir(dir).into_iter().flatten().flatten() {
        for f in fs::read_dir(shard.path()).unwrap().flatten() {
            out.push(f.file_name().to_string_lossy().into_owned());
        }
    }
    out.sort();
    out
}

fn dims(jpeg: &[u8]) -> (u32, u32) {
    let img = image::load_from_memory(jpeg).unwrap();
    (img.width(), img.height())
}

async fn setup(root: &Path) -> (TestApp, String) {
    let app = TestApp::with_libraries(vec![("Manga", root.to_path_buf())]).await;
    app.scan().await;
    let token = app.setup_admin().await;
    (app, token)
}

#[tokio::test]
async fn item_cover_is_generated_cached_and_revalidated() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Manga");
    let path = root.join("Series/Ch 1.cbz");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_zip(
        &path,
        &[("1.png", &png(1000, 1500, 1)), ("2.png", &png(10, 10, 2))],
    );
    let (app, token) = setup(&root).await;
    let id = item_id(&app, "%Ch 1.cbz").await;
    let uri = format!("/api/v1/items/{id}/cover");

    let res = app.get_with(&uri, &token, &[]).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.headers["content-type"], "image/jpeg");
    assert_eq!(res.headers["cache-control"], "private, no-cache");
    assert_eq!(dims(&res.bytes), (480, 720));
    let etag = res.headers["etag"].to_str().unwrap().to_string();
    assert_eq!(thumb_files(&app).len(), 1);

    // Revalidation: unchanged → 304 with no body.
    let res = app
        .get_with(&uri, &token, &[("if-none-match", &etag)])
        .await;
    assert_eq!(res.status, StatusCode::NOT_MODIFIED);
    assert!(res.bytes.is_empty());
    assert_eq!(res.headers["etag"], etag.as_str());

    // Versioned URL → cacheable forever.
    let version = etag
        .trim_matches('"')
        .split_once('-')
        .unwrap()
        .1
        .to_string();
    let res = app
        .get_with(&format!("{uri}?v={version}"), &token, &[])
        .await;
    assert_eq!(
        res.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    let res = app.get_with(&format!("{uri}?v=stale"), &token, &[]).await;
    assert_eq!(res.headers["cache-control"], "private, no-cache");

    // The file changes: new version, new thumbnail, old one removed.
    write_zip(&path, &[("1.png", &png(600, 300, 9))]);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(30))
        .unwrap();
    app.scan().await;
    let res = app
        .get_with(&uri, &token, &[("if-none-match", &etag)])
        .await;
    assert_eq!(res.status, StatusCode::OK, "old etag no longer matches");
    assert_ne!(res.headers["etag"], etag.as_str());
    assert_eq!(dims(&res.bytes), (480, 240));
    assert_eq!(thumb_files(&app).len(), 1, "old version cleaned up");
}

#[tokio::test]
async fn front_cover_from_comic_info_is_used() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Manga");
    let path = root.join("Series/Vol 1.cbz");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_zip(
        &path,
        &[
            (
                "ComicInfo.xml",
                &comic_info(r#"<Pages><Page Image="1" Type="FrontCover"/></Pages>"#),
            ),
            ("1.png", &png(100, 50, 1)),
            ("2.png", &png(50, 100, 2)),
        ],
    );
    let (app, token) = setup(&root).await;
    let id = item_id(&app, "%Vol 1.cbz").await;
    let res = app
        .get_with(&format!("/api/v1/items/{id}/cover"), &token, &[])
        .await;
    assert_eq!(dims(&res.bytes), (50, 100));
}

#[tokio::test]
async fn series_cover_is_first_item_in_reading_order() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Manga");
    let s = root.join("One Piece");
    fs::create_dir_all(s.join("Volume 002")).unwrap();
    fs::create_dir_all(s.join("Volume 001")).unwrap();
    write_zip(
        &s.join("Volume 002/Ch 9.cbz"),
        &[("1.png", &png(300, 100, 1))],
    );
    write_zip(
        &s.join("Volume 001/Ch 1.cbz"),
        &[("1.png", &png(100, 150, 2))],
    );
    let (app, token) = setup(&root).await;

    let series_id: i64 = sqlx::query_scalar("SELECT id FROM series")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let first = item_id(&app, "%Ch 1.cbz").await;
    let series = app
        .get_with(&format!("/api/v1/series/{series_id}/cover"), &token, &[])
        .await;
    let item = app
        .get_with(&format!("/api/v1/items/{first}/cover"), &token, &[])
        .await;
    assert_eq!(series.status, StatusCode::OK);
    assert_eq!(series.bytes, item.bytes);
    assert_eq!(series.headers["etag"], item.headers["etag"]);
    assert_eq!(dims(&series.bytes), (100, 150));
}

#[tokio::test]
async fn errors() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Manga");
    let s = root.join("Series");
    fs::create_dir_all(&s).unwrap();
    // A page with a .png name but undecodable content.
    write_zip(&s.join("Bad.cbz"), &[("1.png", b"definitely not a png")]);
    let (app, token) = setup(&root).await;
    let bad = item_id(&app, "%Bad.cbz").await;

    let res = app
        .get_with(&format!("/api/v1/items/{bad}/cover"), &token, &[])
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(res.json["error"]["message"], "cover unavailable");

    let res = app.get_with("/api/v1/items/9999/cover", &token, &[]).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    let res = app.get_with("/api/v1/series/9999/cover", &token, &[]).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    let res = app.get_with("/api/v1/items/abc/cover", &token, &[]).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    let res = app.get(&format!("/api/v1/items/{bad}/cover"), None).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);

    // Missing items have no cover.
    fs::remove_file(s.join("Bad.cbz")).unwrap();
    write_zip(&s.join("Good.cbz"), &[("1.png", &png(10, 10, 1))]);
    app.scan().await;
    let res = app
        .get_with(&format!("/api/v1/items/{bad}/cover"), &token, &[])
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(res.json["error"]["message"], "no such item");
}

#[tokio::test]
async fn concurrent_requests_generate_once() {
    let lib = tempfile::tempdir().unwrap();
    let root = lib.path().join("Manga");
    let path = root.join("Series/Ch 1.cbz");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_zip(&path, &[("1.png", &png(2000, 3000, 1))]);
    let (app, token) = setup(&root).await;
    let id = item_id(&app, "%Ch 1.cbz").await;
    let uri = format!("/api/v1/items/{id}/cover");

    let results = futures_join(&app, &uri, &token, 8).await;
    let first = &results[0];
    assert!(
        results.iter().all(|r| r == first),
        "all responses identical"
    );
    assert_eq!(thumb_files(&app).len(), 1);
    // No temp files left behind.
    assert!(thumb_files(&app).iter().all(|f| !f.ends_with(".tmp")));
}

async fn futures_join(app: &TestApp, uri: &str, token: &str, n: usize) -> Vec<Vec<u8>> {
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..n {
        let router = app.router.clone();
        let req = axum::http::Request::get(uri)
            .header("authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        set.spawn(async move {
            use http_body_util::BodyExt;
            use tower::ServiceExt;
            let res = router.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            res.into_body().collect().await.unwrap().to_bytes().to_vec()
        });
    }
    set.join_all().await
}
