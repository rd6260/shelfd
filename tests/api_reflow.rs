//! EPUB over the API: item detail with sections and TOC, section blocks,
//! book images, covers and reflowable reading progress.

mod common;

use std::fs;
use std::path::PathBuf;

use axum::http::StatusCode;
use common::TestApp;
use common::fixtures::{SampleEpub, png, write_sample_epub, write_zip};
use serde_json::{Value, json};

struct Fixture {
    app: TestApp,
    token: String,
    root: PathBuf,
    sample: SampleEpub,
    book: i64,
    comic: i64,
    _dir: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Books");
    let series = root.join("Test Series");
    fs::create_dir_all(&series).unwrap();
    let sample = write_sample_epub(&series.join("Test Series - Vol 02.epub"));
    write_zip(&series.join("Artbook.cbz"), &[("1.png", &png(4, 4, 1))]);
    let app = TestApp::with_libraries(vec![("Books", root.clone())]).await;
    let report = app.scan().await;
    assert_eq!(report.error_count, 0, "{:?}", report.errors);
    let token = app.setup_admin().await;
    let id = |format: &'static str| {
        let db = app.state.db.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT id FROM items WHERE format = ?")
                .bind(format)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };
    let (book, comic) = (id("epub").await, id("cbz").await);
    Fixture {
        app,
        token,
        root,
        sample,
        book,
        comic,
        _dir: dir,
    }
}

impl Fixture {
    async fn get(&self, uri: &str) -> common::Response {
        self.app.get_with(uri, &self.token, &[]).await
    }

    async fn get_ok(&self, uri: &str) -> common::Response {
        let res = self.get(uri).await;
        assert_eq!(res.status, StatusCode::OK, "{uri}: {}", res.json);
        res
    }

    async fn detail(&self) -> Value {
        self.get_ok(&format!("/api/v1/items/{}", self.book))
            .await
            .json
    }

    async fn put_progress(&self, body: Value) -> common::Response {
        self.app
            .put(
                &format!("/api/v1/items/{}/progress", self.book),
                Some(&self.token),
                body,
            )
            .await
    }
}

#[tokio::test]
async fn item_detail_lists_sections_and_toc() {
    let f = fixture().await;
    let d = f.detail().await;
    assert_eq!(d["format"], "epub");
    assert_eq!(d["reading_mode"], "reflowable");
    assert_eq!(d["page_count"], Value::Null);
    assert_eq!(d["title"], "The Test Book");
    assert_eq!(d["kind"], "volume");
    assert_eq!(d["volume"], 2.0);
    assert_eq!(d["authors"], json!(["Ann Author"]));
    assert_eq!(d["summary"], "A book & its tests.");
    assert_eq!(d["pages"], json!([]));
    assert_eq!(d["blocks_version"], 1);

    let sections = d["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 4);
    let summary: Vec<(i64, bool, Option<&str>)> = sections
        .iter()
        .map(|s| {
            (
                s["index"].as_i64().unwrap(),
                s["linear"].as_bool().unwrap(),
                s["title"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (0, true, None),
            (1, true, Some("Chapter One")),
            (2, true, Some("Chapter Two")),
            (3, false, None),
        ]
    );
    assert!(
        sections
            .iter()
            .all(|s| s["size_bytes"].as_u64().unwrap() > 0)
    );
    let url = sections[1]["url"].as_str().unwrap();
    assert!(
        url.starts_with(&format!("/api/v1/items/{}/sections/1?v=", f.book)),
        "{url}"
    );
    assert!(url.ends_with(".1"), "names the block version: {url}");
    assert!(
        sections[0].get("name").is_none(),
        "archive paths stay internal"
    );

    assert_eq!(
        d["toc"],
        json!([
            {"title": "Chapter One", "section": 1},
            {"title": "Chapter Two", "section": 2, "anchor": "start", "children": [
                {"title": "Part B", "section": 2, "anchor": "b"}
            ]}
        ])
    );

    // Paged items have no sections.
    let comic = f.get_ok(&format!("/api/v1/items/{}", f.comic)).await.json;
    assert_eq!(comic["sections"], json!([]));
    assert_eq!(comic["toc"], json!([]));
    assert!(comic.get("blocks_version").is_none());
}

#[tokio::test]
async fn sections_are_blocks_with_image_urls() {
    let f = fixture().await;
    let d = f.detail().await;
    let url = d["sections"][1]["url"].as_str().unwrap().to_string();

    let res = f.get_ok(&url).await;
    assert_eq!(
        res.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    let s = res.json;
    assert_eq!(
        (s["index"].clone(), s["blocks_version"].clone()),
        (json!(1), json!(1))
    );
    let blocks = s["blocks"].as_array().unwrap();
    assert_eq!(
        blocks[0],
        json!({"type": "heading", "level": 1, "spans": [{"text": "Chapter One"}]})
    );
    assert_eq!(
        blocks[1],
        json!({"type": "paragraph", "spans": [
            {"text": "It was a "},
            {"text": "dark", "italic": true},
            {"text": " night."},
            {"text": "1", "sup": true, "link": {"section": 3, "anchor": "n1"}},
        ]})
    );
    let image = &blocks[2];
    assert_eq!(image["type"], "image");
    assert_eq!(
        (image["width"].clone(), image["height"].clone()),
        (json!(40), json!(30))
    );
    assert_eq!(image["alt"], "A figure");
    let image_url = image["url"].as_str().unwrap();
    assert!(
        image_url.starts_with(&format!(
            "/api/v1/items/{}/resources/OEBPS/Images/fig%201.jpg?v=",
            f.book
        )),
        "{image_url}"
    );
    assert!(image.get("path").is_none());

    // The ETag revalidates; an unversioned URL must revalidate.
    let etag = res.headers["etag"].to_str().unwrap().to_string();
    let res = f
        .app
        .get_with(&url, &f.token, &[("if-none-match", &etag)])
        .await;
    assert_eq!(res.status, StatusCode::NOT_MODIFIED);
    let unversioned = url.split('?').next().unwrap();
    let res = f.get_ok(unversioned).await;
    assert_eq!(res.headers["cache-control"], "private, no-cache");

    // Anchors land on the blocks that carry them.
    let ch2 = f
        .get_ok(d["sections"][2]["url"].as_str().unwrap())
        .await
        .json;
    assert_eq!(ch2["blocks"][0]["ids"], json!(["start"]));
    assert_eq!(ch2["blocks"][2]["ids"], json!(["b"]));

    let missing = format!("/api/v1/items/{}/sections/4", f.book);
    assert_eq!(f.get(&missing).await.status, StatusCode::NOT_FOUND);
    let wrong_mode = format!("/api/v1/items/{}/sections/0", f.comic);
    assert_eq!(f.get(&wrong_mode).await.status, StatusCode::NOT_FOUND);
    let no_pages = format!("/api/v1/items/{}/pages/0", f.book);
    assert_eq!(f.get(&no_pages).await.status, StatusCode::NOT_FOUND);
    let res = f.app.get(&url, None).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn book_images_are_served_and_nothing_else() {
    let f = fixture().await;
    let section = f
        .get_ok(&format!("/api/v1/items/{}/sections/1", f.book))
        .await;
    let url = section.json["blocks"][2]["url"]
        .as_str()
        .unwrap()
        .to_string();

    let res = f.get_ok(&url).await;
    assert_eq!(res.bytes, f.sample.figure);
    assert_eq!(res.headers["content-type"], "image/jpeg");
    assert_eq!(
        res.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    let etag = res.headers["etag"].to_str().unwrap().to_string();
    let res = f
        .app
        .get_with(&url, &f.token, &[("if-none-match", &etag)])
        .await;
    assert_eq!(res.status, StatusCode::NOT_MODIFIED);

    let base = format!("/api/v1/items/{}/resources", f.book);
    for path in [
        "OEBPS/style.css",          // not an image
        "OEBPS/Text/ch1.xhtml",     // not an image
        "OEBPS/Images/missing.png", // not in the book
        "../../../etc/passwd",      // names inside the archive only
    ] {
        let res = f.get(&format!("{base}/{path}")).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{path}: {}", res.json);
    }
    let res = f
        .get(&format!("/api/v1/items/{}/resources/1.png", f.comic))
        .await;
    assert_eq!(
        res.status,
        StatusCode::NOT_FOUND,
        "paged items have no resources"
    );
}

#[tokio::test]
async fn covers_come_from_the_book() {
    let f = fixture().await;
    let d = f.detail().await;
    let res = f.get_ok(d["cover_url"].as_str().unwrap()).await;
    assert_eq!(res.headers["content-type"], "image/jpeg");
    let thumb = image::load_from_memory(&res.bytes).unwrap();
    assert_eq!(
        (thumb.width(), thumb.height()),
        (60, 90),
        "the 60x90 cover image"
    );
}

#[tokio::test]
async fn a_changed_file_is_rescanned() {
    let f = fixture().await;
    let d = f.detail().await;
    let url = d["sections"][1]["url"].as_str().unwrap().to_string();
    f.get_ok(&url).await; // opens the book

    let path = f.root.join("Test Series/Test Series - Vol 02.epub");
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"trailing junk changes the size");
    fs::write(&path, bytes).unwrap();
    let res = f.get(&url).await;
    assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.json);
}

#[tokio::test]
async fn reflowable_progress_takes_a_locator_and_percent() {
    let f = fixture().await;
    let locator = json!({"section": 2, "block": 1, "offset": 3});
    let res = f
        .put_progress(
            json!({"locator": locator, "percent": 0.6, "updated_at": 1000, "device": "phone"}),
        )
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.json);
    assert_eq!(res.json["applied"], true);
    let p = &res.json["progress"];
    assert_eq!(p["locator"], locator);
    assert_eq!(
        (p["percent"].clone(), p["completed"].clone()),
        (json!(0.6), json!(false))
    );
    assert_eq!(p["page"], Value::Null);

    let series = f.get_ok("/api/v1/series").await.json["series"][0]["id"].clone();
    let detail = f.get_ok(&format!("/api/v1/series/{series}")).await.json;
    let item = detail["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == f.book)
        .unwrap();
    assert_eq!(item["progress"]["locator"], locator);

    for bad in [
        json!({"percent": 0.5, "updated_at": 2000}),
        json!({"locator": locator, "percent": 1.5, "updated_at": 2000}),
    ] {
        let res = f.put_progress(bad.clone()).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{bad}: {}", res.json);
    }

    let res = f
        .put_progress(
            json!({"locator": locator, "percent": 0.9, "completed": true, "updated_at": 3000}),
        )
        .await;
    assert_eq!(res.json["progress"]["percent"], 1.0);
    assert_eq!(res.json["progress"]["completed"], true);
}

#[tokio::test]
async fn a_single_book_series_reports_how_far_through_it_the_user_is() {
    let f = fixture().await;
    // A loose book in the root is a series of its own; "Test Series" holds a
    // book and a comic, so it has no book percent.
    write_sample_epub(&f.root.join("Standalone.epub"));
    f.app.scan().await;
    let book_percent = || async {
        let page = f.get("/api/v1/series").await;
        assert_eq!(page.status, StatusCode::OK);
        let series = page.json["series"].as_array().unwrap().clone();
        let of = |name: &str| {
            series
                .iter()
                .find(|s| s["name"] == name)
                .unwrap_or_else(|| panic!("{name} listed"))
                .get("book_percent")
                .cloned()
        };
        (of("The Test Book"), of("Test Series"))
    };
    assert_eq!(book_percent().await, (Some(json!(0.0)), None));

    let standalone: i64 =
        sqlx::query_scalar("SELECT id FROM items WHERE rel_path = 'Standalone.epub'")
            .fetch_one(&f.app.state.db)
            .await
            .unwrap();
    let put = |body: Value| {
        let uri = format!("/api/v1/items/{standalone}/progress");
        let app = &f.app;
        let token = f.token.clone();
        async move { app.put(&uri, Some(&token), body).await }
    };
    let locator = json!({"section": 1, "block": 3, "offset": 0, "blocks_version": 1});
    let res = put(json!({"locator": locator, "percent": 0.4, "updated_at": 1000})).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.json);
    assert_eq!(book_percent().await, (Some(json!(0.4)), None));

    let res =
        put(json!({"locator": locator, "percent": 0.4, "completed": true, "updated_at": 2000}))
            .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.json);
    assert_eq!(book_percent().await, (Some(json!(1.0)), None));
}
