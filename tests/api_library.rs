mod common;

use std::fs;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use common::TestApp;
use common::fixtures::{comic_info, jpeg, png, write_zip};
use serde_json::Value;
use shelfd::config::LibraryConfig;

fn cbz(path: &Path, pages: u8, extra: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let imgs: Vec<(String, Vec<u8>)> = (1..=pages)
        .map(|i| (format!("{i:02}.png"), png(4, 6, i)))
        .collect();
    let mut entries: Vec<(&str, &[u8])> = imgs
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    entries.extend_from_slice(extra);
    write_zip(path, &entries);
}

struct Fixture {
    app: TestApp,
    token: String,
    user_id: i64,
    manga: PathBuf,
    _dir: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let manga = dir.path().join("Manga");
    let comics = dir.path().join("Comics");
    let op = manga.join("One Piece");
    cbz(&op.join("Volume 001/One Piece - Ch 001.cbz"), 3, &[]);
    cbz(&op.join("Volume 001/One Piece - Ch 002.cbz"), 4, &[]);
    cbz(&op.join("Volume 002/One Piece - Ch 008.cbz"), 2, &[]);
    let info = comic_info(
        "<Writer>Eiichiro Oda</Writer><Summary>Bonus</Summary><Manga>YesAndRightToLeft</Manga>",
    );
    cbz(
        &op.join("Specials/One Piece - Special 001.cbz"),
        1,
        &[("ComicInfo.xml", &info)],
    );
    cbz(&manga.join("Akira/Akira - Vol 1.cbz"), 2, &[]);
    cbz(&manga.join("Akira/Akira - Vol 2.cbz"), 2, &[]);
    fs::create_dir_all(manga.join("berserk/Ch 001")).unwrap();
    for i in 1..=3 {
        fs::write(manga.join(format!("berserk/Ch 001/{i}.jpg")), jpeg(4, 6, i)).unwrap();
    }
    cbz(&comics.join("Saga/Saga 001.cbz"), 2, &[]);

    let app =
        TestApp::with_libraries(vec![("Manga", manga.clone()), ("Comics", comics.clone())]).await;
    app.scan().await;
    let token = app.setup_admin().await;
    let user_id = app.get("/api/v1/auth/me", Some(&token)).await.json["id"]
        .as_i64()
        .unwrap();
    Fixture {
        app,
        token,
        user_id,
        manga,
        _dir: dir,
    }
}

impl Fixture {
    async fn get(&self, uri: &str) -> common::Response {
        self.app.get(uri, Some(&self.token)).await
    }

    async fn ok(&self, uri: &str) -> Value {
        let res = self.get(uri).await;
        assert_eq!(res.status, StatusCode::OK, "{uri}: {}", res.json);
        res.json
    }

    async fn id_of(&self, sql: &'static str, bind: &str) -> i64 {
        sqlx::query_scalar(sql)
            .bind(bind)
            .fetch_one(&self.app.state.db)
            .await
            .unwrap()
    }

    async fn item(&self, rel_like: &str) -> i64 {
        self.id_of("SELECT id FROM items WHERE rel_path LIKE ?", rel_like)
            .await
    }

    async fn series(&self, name: &str) -> i64 {
        self.id_of("SELECT id FROM series WHERE name = ?", name)
            .await
    }

    async fn set_progress(&self, item: i64, page: i64, percent: f64, completed: bool) {
        sqlx::query("INSERT INTO progress (user_id, item_id, page, percent, completed, updated_at) VALUES (?, ?, ?, ?, ?, 1000)")
            .bind(self.user_id)
            .bind(item)
            .bind(page)
            .bind(percent)
            .bind(completed)
            .execute(&self.app.state.db)
            .await
            .unwrap();
    }
}

fn names(page: &Value) -> Vec<&str> {
    page["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn libraries_list() {
    let f = fixture().await;
    let libs = f.ok("/api/v1/libraries").await;
    let libs = libs.as_array().unwrap();
    assert_eq!(libs.len(), 2);
    assert_eq!(libs[0]["name"], "Comics");
    assert_eq!(libs[0]["series_count"], 1);
    assert_eq!(libs[1]["name"], "Manga");
    assert_eq!(libs[1]["series_count"], 3);
    assert!(libs[1]["last_scan_at"].as_i64().is_some());
    assert!(
        libs[1].get("root_path").is_none(),
        "filesystem paths are not exposed"
    );

    // A library dropped from the config disappears, with its series.
    let manga = LibraryConfig {
        name: "Manga".into(),
        path: f.manga.clone(),
    };
    shelfd::library::sync_from_config(&f.app.state.db, &[manga])
        .await
        .unwrap();
    let libs = f.ok("/api/v1/libraries").await;
    assert_eq!(libs.as_array().unwrap().len(), 1);
    assert_eq!(
        names(&f.ok("/api/v1/series").await),
        ["Akira", "berserk", "One Piece"]
    );
}

#[tokio::test]
async fn series_list_sorting_paging_and_filtering() {
    let f = fixture().await;
    let all = f.ok("/api/v1/series").await;
    assert_eq!(
        names(&all),
        ["Akira", "berserk", "One Piece", "Saga"],
        "natural, case-insensitive"
    );
    assert_eq!(
        (
            all["total"].as_i64(),
            all["offset"].as_i64(),
            all["limit"].as_i64()
        ),
        (Some(4), Some(0), Some(100))
    );

    let page = f.ok("/api/v1/series?offset=1&limit=2").await;
    assert_eq!(names(&page), ["berserk", "One Piece"]);
    assert_eq!(page["total"], 4);

    let manga_id = f
        .id_of("SELECT id FROM libraries WHERE name = ?", "Manga")
        .await;
    let only = f.ok(&format!("/api/v1/series?library_id={manga_id}")).await;
    assert_eq!(names(&only), ["Akira", "berserk", "One Piece"]);
    assert_eq!(only["total"], 3);

    // Make creation and item times distinct to test the other sorts.
    let db = &f.app.state.db;
    for (name, created) in [("Akira", 1), ("berserk", 4), ("One Piece", 2), ("Saga", 3)] {
        sqlx::query("UPDATE series SET created_at = ? WHERE name = ?")
            .bind(created)
            .bind(name)
            .execute(db)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE items SET added_at = 10")
        .execute(db)
        .await
        .unwrap();
    let akira_v2 = f.item("%Akira - Vol 2.cbz").await;
    sqlx::query("UPDATE items SET added_at = 99 WHERE id = ?")
        .bind(akira_v2)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(
        names(&f.ok("/api/v1/series?sort=added").await),
        ["berserk", "Saga", "One Piece", "Akira"]
    );
    assert_eq!(
        names(&f.ok("/api/v1/series?sort=updated").await)[0],
        "Akira"
    );
}

#[tokio::test]
async fn series_list_counts_and_covers() {
    let f = fixture().await;
    let ch1 = f.item("%Ch 001.cbz").await;
    let ch2 = f.item("%Ch 002.cbz").await;
    f.set_progress(ch1, 2, 1.0, true).await;
    f.set_progress(ch2, 1, 0.5, false).await;

    let all = f.ok("/api/v1/series").await;
    let op = &all["series"][2];
    assert_eq!(op["name"], "One Piece");
    assert_eq!(
        (op["item_count"].as_i64(), op["unread_count"].as_i64()),
        (Some(4), Some(3))
    );
    assert_eq!(op["reading_direction"], "rtl");
    assert_eq!(all["series"][0]["reading_direction"], Value::Null);

    // The listed cover URL is the current version: cacheable for a year.
    let url = op["cover_url"].as_str().unwrap();
    let res = f.get(url).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(
        res.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
}

#[tokio::test]
async fn series_detail_lists_items_in_reading_order_with_progress() {
    let f = fixture().await;
    let ch1 = f.item("%Ch 001.cbz").await;
    f.set_progress(ch1, 2, 1.0, true).await;
    let id = f.series("One Piece").await;
    let s = f.ok(&format!("/api/v1/series/{id}")).await;

    assert_eq!(s["name"], "One Piece");
    assert_eq!(s["library_name"], "Manga");
    assert_eq!(s["prefs"]["direction"], Value::Null);
    assert_eq!(
        (s["item_count"].as_i64(), s["unread_count"].as_i64()),
        (Some(4), Some(3))
    );
    let items = s["items"].as_array().unwrap();
    let titles: Vec<_> = items.iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Ch 001", "Ch 002", "Ch 008", "Special 001"]);
    assert_eq!(items[0]["kind"], "chapter");
    assert_eq!(items[0]["volume"], 1.0);
    assert_eq!(items[0]["group_label"], "Volume 001");
    assert_eq!(items[0]["page_count"], 3);
    assert_eq!(items[0]["reading_mode"], "paged");
    assert_eq!(items[0]["progress"]["page"], 2);
    assert_eq!(items[0]["progress"]["completed"], true);
    assert_eq!(items[1]["progress"], Value::Null);
    assert_eq!(items[3]["kind"], "special");

    let res = f.get(items[0]["cover_url"].as_str().unwrap()).await;
    assert_eq!(
        res.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    let res = f.get(s["cover_url"].as_str().unwrap()).await;
    assert_eq!(
        res.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );

    // Progress is per user: another user sees none.
    f.app
        .post(
            "/api/v1/admin/users",
            Some(&f.token),
            serde_json::json!({"username": "kid", "pin": "5555"}),
        )
        .await;
    let kid = f.app.login("kid", "5555").await;
    let s = f
        .app
        .get(&format!("/api/v1/series/{id}"), Some(&kid))
        .await
        .json;
    assert_eq!(s["items"][0]["progress"], Value::Null);
    assert_eq!(s["unread_count"], 4);
}

#[tokio::test]
async fn item_detail_has_pages_neighbours_and_metadata() {
    let f = fixture().await;
    let (ch1, ch2, ch8) = (
        f.item("%Ch 001.cbz").await,
        f.item("%Ch 002.cbz").await,
        f.item("%Ch 008.cbz").await,
    );
    let it = f.ok(&format!("/api/v1/items/{ch2}")).await;
    assert_eq!(it["id"], ch2);
    assert_eq!(it["title"], "Ch 002");
    assert_eq!(it["series"]["name"], "One Piece");
    assert_eq!(it["series"]["reading_direction"], "rtl");
    assert_eq!(
        (it["prev_item_id"].as_i64(), it["next_item_id"].as_i64()),
        (Some(ch1), Some(ch8))
    );
    let pages = it["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 4);
    assert_eq!(pages[0]["index"], 0);
    assert_eq!(pages[0]["mime"], "image/png");
    assert_eq!(
        (pages[0]["width"].as_i64(), pages[0]["height"].as_i64()),
        (Some(4), Some(6))
    );
    assert!(it["size_bytes"].as_i64().unwrap() > 0);

    let first = f.ok(&format!("/api/v1/items/{ch1}")).await;
    assert_eq!(first["prev_item_id"], Value::Null);
    let special = f.item("%Special 001.cbz").await;
    let sp = f.ok(&format!("/api/v1/items/{special}")).await;
    assert_eq!(sp["next_item_id"], Value::Null);
    assert_eq!(sp["authors"], serde_json::json!(["Eiichiro Oda"]));
    assert_eq!(sp["summary"], "Bonus");

    let berserk = f.item("berserk/Ch 001").await;
    let b = f.ok(&format!("/api/v1/items/{berserk}")).await;
    assert_eq!(
        (b["format"].as_str(), b["page_count"].as_i64()),
        (Some("imgdir"), Some(3))
    );
    assert_eq!(b["pages"][0]["mime"], "image/jpeg");
}

#[tokio::test]
async fn missing_things_are_hidden() {
    let f = fixture().await;
    let v1 = f.item("%Akira - Vol 1.cbz").await;
    let v2 = f.item("%Akira - Vol 2.cbz").await;
    let akira = f.series("Akira").await;

    fs::remove_file(f.manga.join("Akira/Akira - Vol 2.cbz")).unwrap();
    f.app.scan().await;
    let s = f.ok(&format!("/api/v1/series/{akira}")).await;
    assert_eq!(s["item_count"], 1);
    assert_eq!(
        f.get(&format!("/api/v1/items/{v2}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.ok(&format!("/api/v1/items/{v1}")).await["next_item_id"],
        Value::Null
    );

    fs::remove_dir_all(f.manga.join("Akira")).unwrap();
    f.app.scan().await;
    assert_eq!(
        names(&f.ok("/api/v1/series").await),
        ["berserk", "One Piece", "Saga"]
    );
    assert_eq!(f.ok("/api/v1/series").await["total"], 3);
    assert_eq!(
        f.get(&format!("/api/v1/series/{akira}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.get(&format!("/api/v1/items/{v1}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.get(&format!("/api/v1/series/{akira}/cover")).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn bad_requests_and_auth() {
    let f = fixture().await;
    for uri in [
        "/api/v1/series?sort=bogus",
        "/api/v1/series?limit=0",
        "/api/v1/series?limit=501",
        "/api/v1/series?offset=-1",
        "/api/v1/series?library_id=abc",
        "/api/v1/series/abc",
        "/api/v1/items/abc",
    ] {
        let res = f.get(uri).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(res.json["error"]["code"], "bad_request", "{uri}");
    }
    assert_eq!(
        f.get("/api/v1/series/9999").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        f.get("/api/v1/items/9999").await.status,
        StatusCode::NOT_FOUND
    );
    for uri in [
        "/api/v1/libraries",
        "/api/v1/series",
        "/api/v1/series/1",
        "/api/v1/items/1",
    ] {
        assert_eq!(
            f.app.get(uri, None).await.status,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
}
