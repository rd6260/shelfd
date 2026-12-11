mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::http::StatusCode;
use common::TestApp;
use common::fixtures::{jpeg, jpeg_with_big_header, png, write_zip, write_zip_deflated};
use serde_json::Value;

struct Fixture {
    app: TestApp,
    token: String,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

async fn fixture(build: impl FnOnce(&Path)) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Manga");
    fs::create_dir_all(&root).unwrap();
    build(&root);
    let app = TestApp::with_libraries(vec![("Manga", root.clone())]).await;
    app.scan().await;
    let token = app.setup_admin().await;
    Fixture {
        app,
        token,
        root,
        _dir: dir,
    }
}

impl Fixture {
    async fn get(&self, uri: &str) -> common::Response {
        self.app.get_with(uri, &self.token, &[]).await
    }

    async fn item(&self, rel_like: &str) -> i64 {
        sqlx::query_scalar("SELECT id FROM items WHERE rel_path LIKE ?")
            .bind(rel_like)
            .fetch_one(&self.app.state.db)
            .await
            .unwrap()
    }

    async fn detail(&self, id: i64) -> Value {
        let res = self.get(&format!("/api/v1/items/{id}")).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.json);
        res.json
    }
}

fn mkdirs(p: PathBuf) -> PathBuf {
    fs::create_dir_all(&p).unwrap();
    p
}

#[tokio::test]
async fn pages_are_served_byte_exact_from_any_source() {
    let (a, b) = (png(30, 40, 1), jpeg(50, 20, 2));
    let (c, d) = (png(7, 9, 3), jpeg(8, 6, 4));
    let disguised = png(5, 5, 5);
    let (a2, b2, c2, d2, dis) = (
        a.clone(),
        b.clone(),
        c.clone(),
        d.clone(),
        disguised.clone(),
    );
    let f = fixture(move |root| {
        let s = mkdirs(root.join("S"));
        write_zip(
            &s.join("Stored.cbz"),
            &[("1.png", &a2), ("2.jpg", &b2), ("3.jpg", &dis)],
        );
        write_zip_deflated(&s.join("Deflated.cbz"), &[("1.png", &c2), ("2.jpg", &d2)]);
        let dir = mkdirs(s.join("Folder"));
        fs::write(dir.join("01.png"), &c2).unwrap();
        fs::write(dir.join("02.jpg"), &d2).unwrap();
    })
    .await;

    for (rel, expected) in [
        (
            "%Stored.cbz",
            vec![
                (&a, "image/png"),
                (&b, "image/jpeg"),
                (&disguised, "image/png"),
            ],
        ),
        ("%Deflated.cbz", vec![(&c, "image/png"), (&d, "image/jpeg")]),
        ("%/Folder", vec![(&c, "image/png"), (&d, "image/jpeg")]),
    ] {
        let id = f.item(rel).await;
        for (n, (bytes, mime)) in expected.iter().enumerate() {
            let res = f.get(&format!("/api/v1/items/{id}/pages/{n}")).await;
            assert_eq!(res.status, StatusCode::OK, "{rel} page {n}: {}", res.json);
            assert_eq!(&res.bytes, *bytes, "{rel} page {n}");
            assert_eq!(
                res.headers["content-type"], *mime,
                "{rel} page {n} (sniffed, not by name)"
            );
        }
    }
}

#[tokio::test]
async fn item_detail_records_page_sizes_and_versioned_urls() {
    let f = fixture(|root| {
        let s = mkdirs(root.join("S"));
        write_zip(
            &s.join("Ch 1.cbz"),
            &[
                ("1.png", &png(30, 40, 1)),
                ("2.jpg", &jpeg_with_big_header(64, 32)),
                ("3.png", b"broken"),
            ],
        );
    })
    .await;
    let id = f.item("%Ch 1.cbz").await;
    let it = f.detail(id).await;
    let pages = it["pages"].as_array().unwrap();
    let sizes: Vec<_> = pages
        .iter()
        .map(|p| (p["width"].as_i64(), p["height"].as_i64()))
        .collect();
    assert_eq!(
        sizes,
        [(Some(30), Some(40)), (Some(64), Some(32)), (None, None)]
    );

    // Stored, so a second open does no work and sees the same.
    let stored: Vec<(Option<i64>, Option<i64>)> =
        sqlx::query_as("SELECT width, height FROM pages WHERE item_id = ? ORDER BY idx")
            .bind(id)
            .fetch_all(&f.app.state.db)
            .await
            .unwrap();
    assert_eq!(
        stored,
        [(Some(30), Some(40)), (Some(64), Some(32)), (None, None)]
    );

    // Page URLs carry the version: cacheable for a year.
    let url = pages[0]["url"].as_str().unwrap();
    assert!(
        url.starts_with(&format!("/api/v1/items/{id}/pages/0?v=")),
        "{url}"
    );
    let res = f.get(url).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(
        res.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    let etag = res.headers["etag"].to_str().unwrap().to_string();

    let plain = f.get(&format!("/api/v1/items/{id}/pages/0")).await;
    assert_eq!(plain.headers["cache-control"], "private, no-cache");
    let res = f
        .app
        .get_with(
            &format!("/api/v1/items/{id}/pages/0"),
            &f.token,
            &[("if-none-match", &etag)],
        )
        .await;
    assert_eq!(res.status, StatusCode::NOT_MODIFIED);
    assert!(res.bytes.is_empty());

    // A broken page: listed, but reading it fails cleanly (not a panic).
    let res = f.get(&format!("/api/v1/items/{id}/pages/2")).await;
    assert_eq!(res.status, StatusCode::OK, "bytes are served as stored");
    assert_eq!(res.bytes, b"broken");
}

#[tokio::test]
async fn errors_and_auth() {
    let f = fixture(|root| {
        let s = mkdirs(root.join("S"));
        write_zip(&s.join("Ch 1.cbz"), &[("1.png", &png(3, 3, 1))]);
    })
    .await;
    let id = f.item("%Ch 1.cbz").await;
    for (uri, status) in [
        (format!("/api/v1/items/{id}/pages/1"), StatusCode::NOT_FOUND),
        (
            format!("/api/v1/items/{id}/pages/-1"),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("/api/v1/items/{id}/pages/x"),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/v1/items/9999/pages/0".to_string(),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let res = f.get(&uri).await;
        assert_eq!(res.status, status, "{uri}");
        assert!(
            res.json["error"]["code"].is_string(),
            "{uri}: JSON error body"
        );
    }
    let res = f
        .app
        .get(&format!("/api/v1/items/{id}/pages/0"), None)
        .await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
}

async fn wait_for_scan(f: &Fixture) {
    for _ in 0..200 {
        if !f.app.state.scans.status().running {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("scan did not finish");
}

#[tokio::test]
async fn a_file_changed_since_the_scan_is_detected_and_healed() {
    let f = fixture(|root| {
        let s = mkdirs(root.join("S"));
        write_zip(
            &s.join("Ch 1.cbz"),
            &[("1.png", &png(3, 3, 1)), ("2.png", &png(3, 3, 2))],
        );
    })
    .await;
    let id = f.item("%Ch 1.cbz").await;
    assert_eq!(
        f.get(&format!("/api/v1/items/{id}/pages/0")).await.status,
        StatusCode::OK
    );

    // Rewritten in place, no rescan yet: the open index is stale.
    let new_first = png(9, 9, 7);
    write_zip(&f.root.join("S/Ch 1.cbz"), &[("a.png", &new_first)]);
    let res = f.get(&format!("/api/v1/items/{id}/pages/0")).await;
    assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.json);
    assert_eq!(res.json["error"]["code"], "conflict");

    // That request started a rescan, which records the new version.
    wait_for_scan(&f).await;
    let it = f.detail(id).await;
    assert_eq!(it["page_count"], 1);
    let res = f.get(it["pages"][0]["url"].as_str().unwrap()).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.bytes, new_first);
}

#[tokio::test]
async fn a_renamed_page_in_an_image_folder_is_detected() {
    let f = fixture(|root| {
        let dir = mkdirs(root.join("S/Ch 1"));
        fs::write(dir.join("1.png"), png(3, 3, 1)).unwrap();
        fs::write(dir.join("2.png"), png(3, 3, 2)).unwrap();
    })
    .await;
    let id = f.item("S/Ch 1").await;
    fs::rename(f.root.join("S/Ch 1/1.png"), f.root.join("S/Ch 1/0.png")).unwrap();
    // Page 1 is still 2.png: served correctly.
    let res = f.get(&format!("/api/v1/items/{id}/pages/1")).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.bytes, png(3, 3, 2));
    // Page 0 was 1.png, which no longer exists under that name.
    let res = f.get(&format!("/api/v1/items/{id}/pages/0")).await;
    assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.json);
    wait_for_scan(&f).await;
    let it = f.detail(id).await;
    let res = f.get(it["pages"][0]["url"].as_str().unwrap()).await;
    assert_eq!(res.bytes, png(3, 3, 1), "after the rescan, 0.png is page 0");
}

#[tokio::test]
async fn open_sources_are_pooled_and_bounded() {
    let f = fixture(|root| {
        let s = mkdirs(root.join("S"));
        for i in 0..20 {
            write_zip(
                &s.join(format!("Ch {i}.cbz")),
                &[("1.png", &png(2, 2, i as u8))],
            );
        }
    })
    .await;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM items")
        .fetch_all(&f.app.state.db)
        .await
        .unwrap();
    for id in &ids {
        assert_eq!(
            f.get(&format!("/api/v1/items/{id}/pages/0")).await.status,
            StatusCode::OK
        );
    }
    assert_eq!(f.app.state.sources.len(), shelfd::library::pages::POOL_SIZE);
}

#[tokio::test]
async fn concurrent_page_reads_of_one_item() {
    let pages: Vec<Vec<u8>> = (0..12).map(|i| png(10 + i, 10, i as u8)).collect();
    let p2 = pages.clone();
    let f = fixture(move |root| {
        let s = mkdirs(root.join("S"));
        let names: Vec<String> = (0..12).map(|i| format!("{i:02}.png")).collect();
        let entries: Vec<(&str, &[u8])> = names
            .iter()
            .zip(&p2)
            .map(|(n, d)| (n.as_str(), d.as_slice()))
            .collect();
        write_zip(&s.join("Big.cbz"), &entries);
    })
    .await;
    let id = f.item("%Big.cbz").await;
    let mut set = tokio::task::JoinSet::new();
    for n in 0..12 {
        let router = f.app.router.clone();
        let token = f.token.clone();
        set.spawn(async move {
            use http_body_util::BodyExt;
            use tower::ServiceExt;
            let req = axum::http::Request::get(format!("/api/v1/items/{id}/pages/{n}"))
                .header("authorization", format!("Bearer {token}"))
                .body(axum::body::Body::empty())
                .unwrap();
            let res = router.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            (
                n,
                res.into_body().collect().await.unwrap().to_bytes().to_vec(),
            )
        });
    }
    for (n, bytes) in set.join_all().await {
        assert_eq!(bytes, pages[n], "page {n}");
    }
}
