mod common;

use std::fs;

use axum::http::{Method, StatusCode};
use common::TestApp;
use common::fixtures::{png, write_zip};
use serde_json::{Value, json};
use shelfd::db::now_ms;

struct Fixture {
    app: TestApp,
    token: String,
    series: i64,
    /// Items in reading order: Ch 1 (5 pages), Ch 2 (3 pages), Ch 3 (1 page).
    items: Vec<i64>,
    _dir: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Manga");
    let s = root.join("Series");
    fs::create_dir_all(&s).unwrap();
    for (n, pages) in [(1, 5u8), (2, 3), (3, 1)] {
        let imgs: Vec<(String, Vec<u8>)> = (0..pages)
            .map(|i| (format!("{i}.png"), png(2, 2, i)))
            .collect();
        let entries: Vec<(&str, &[u8])> = imgs
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_slice()))
            .collect();
        write_zip(&s.join(format!("Ch {n}.cbz")), &entries);
    }
    let app = TestApp::with_libraries(vec![("Manga", root)]).await;
    app.scan().await;
    let token = app.setup_admin().await;
    let series: i64 = sqlx::query_scalar("SELECT id FROM series")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let items = sqlx::query_scalar("SELECT id FROM items ORDER BY sort_key")
        .fetch_all(&app.state.db)
        .await
        .unwrap();
    Fixture {
        app,
        token,
        series,
        items,
        _dir: dir,
    }
}

impl Fixture {
    async fn put(&self, item: i64, body: Value) -> common::Response {
        self.app
            .put(
                &format!("/api/v1/items/{item}/progress"),
                Some(&self.token),
                body,
            )
            .await
    }

    async fn put_ok(&self, item: i64, body: Value) -> Value {
        let res = self.put(item, body).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.json);
        res.json
    }

    async fn get(&self, uri: &str) -> Value {
        let res = self.app.get(uri, Some(&self.token)).await;
        assert_eq!(res.status, StatusCode::OK, "{uri}: {}", res.json);
        res.json
    }

    async fn progress(&self, item: i64) -> Value {
        self.get(&format!("/api/v1/items/{item}/progress")).await["progress"].clone()
    }
}

#[tokio::test]
async fn put_and_get_with_derived_percent_and_completion() {
    let f = fixture().await;
    let ch1 = f.items[0];
    assert_eq!(f.progress(ch1).await, Value::Null, "never opened");

    let r = f
        .put_ok(
            ch1,
            json!({"page": 1, "updated_at": 1000, "device": "pixel"}),
        )
        .await;
    assert_eq!(r["applied"], true);
    assert_eq!(r["progress"]["page"], 1);
    assert_eq!(r["progress"]["percent"], 0.4); // page 2 of 5
    assert_eq!(r["progress"]["completed"], false);
    assert_eq!(r["progress"]["device"], "pixel");
    assert_eq!(f.progress(ch1).await, r["progress"]);

    // Reaching the last page completes the item...
    let r = f.put_ok(ch1, json!({"page": 4, "updated_at": 2000})).await;
    assert_eq!(
        (
            r["progress"]["percent"].as_f64(),
            r["progress"]["completed"].as_bool()
        ),
        (Some(1.0), Some(true))
    );
    // ...unless the client says otherwise; and an explicit completion counts as 100%.
    let r = f
        .put_ok(
            ch1,
            json!({"page": 4, "completed": false, "updated_at": 3000}),
        )
        .await;
    assert_eq!(r["progress"]["completed"], false);
    let r = f
        .put_ok(
            f.items[1],
            json!({"page": 0, "completed": true, "updated_at": 3000}),
        )
        .await;
    assert_eq!(r["progress"]["percent"], 1.0);

    // Visible in the series view.
    let s = f.get(&format!("/api/v1/series/{}", f.series)).await;
    assert_eq!(s["items"][0]["progress"]["page"], 4);
    assert_eq!(s["unread_count"], 2);
}

#[tokio::test]
async fn last_write_wins() {
    let f = fixture().await;
    let ch1 = f.items[0];
    f.put_ok(
        ch1,
        json!({"page": 3, "updated_at": 1000, "device": "phone"}),
    )
    .await;

    // An older write (e.g. a tablet syncing late) is not applied.
    let r = f
        .put_ok(
            ch1,
            json!({"page": 1, "updated_at": 900, "device": "tablet"}),
        )
        .await;
    assert_eq!(r["applied"], false);
    assert_eq!(r["progress"]["page"], 3, "the server's copy is returned");
    assert_eq!(r["progress"]["device"], "phone");

    // Same timestamp: not applied either (retries are idempotent).
    let r = f.put_ok(ch1, json!({"page": 2, "updated_at": 1000})).await;
    assert_eq!(
        (r["applied"].as_bool(), r["progress"]["page"].as_i64()),
        (Some(false), Some(3))
    );

    let r = f.put_ok(ch1, json!({"page": 2, "updated_at": 1001})).await;
    assert_eq!(
        (r["applied"].as_bool(), r["progress"]["page"].as_i64()),
        (Some(true), Some(2))
    );
}

#[tokio::test]
async fn future_timestamps_are_clamped() {
    let f = fixture().await;
    let ch1 = f.items[0];
    let far_future = now_ms() + 24 * 60 * 60 * 1000;
    let r = f
        .put_ok(ch1, json!({"page": 3, "updated_at": far_future}))
        .await;
    let stored = r["progress"]["updated_at"].as_i64().unwrap();
    assert!(stored <= now_ms(), "clamped to server time");
    // So a correct clock a moment later still wins.
    let r = f
        .put_ok(ch1, json!({"page": 4, "updated_at": now_ms() + 1000}))
        .await;
    assert_eq!(r["applied"], true);
    // Small skew (within 5 minutes) is kept as-is.
    let soon = now_ms() + 60_000;
    let r = f.put_ok(ch1, json!({"page": 2, "updated_at": soon})).await;
    assert_eq!(r["progress"]["updated_at"], soon);
}

#[tokio::test]
async fn concurrent_writes_keep_the_newest() {
    let f = fixture().await;
    let ch1 = f.items[0];
    let mut set = tokio::task::JoinSet::new();
    for t in 1..=20i64 {
        let router = f.app.router.clone();
        let token = f.token.clone();
        set.spawn(async move {
            use tower::ServiceExt;
            let body = json!({"page": t % 5, "updated_at": 1000 + t});
            let req = axum::http::Request::put(format!("/api/v1/items/{ch1}/progress"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            assert_eq!(router.oneshot(req).await.unwrap().status(), StatusCode::OK);
        });
    }
    set.join_all().await;
    let p = f.progress(ch1).await;
    assert_eq!(
        (p["updated_at"].as_i64(), p["page"].as_i64()),
        (Some(1020), Some(0))
    );
}

#[tokio::test]
async fn validation_and_auth() {
    let f = fixture().await;
    let ch1 = f.items[0];
    for body in [
        json!({"page": -1, "updated_at": 1000}),
        json!({"page": 5, "updated_at": 1000}),
        json!({"updated_at": 1000}),
        json!({"page": 1, "updated_at": 0}),
        json!({"page": 1}),
        json!({"page": 1, "updated_at": 1000, "device": "x".repeat(65)}),
        json!({"page": 1, "updated_at": 1000, "bogus": true}),
    ] {
        let res = f.put(ch1, body.clone()).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(res.json["error"]["code"], "bad_request", "{body}");
    }
    assert_eq!(f.progress(ch1).await, Value::Null, "nothing stored");

    let res = f.put(9999, json!({"page": 0, "updated_at": 1000})).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    let res = f
        .app
        .get("/api/v1/items/9999/progress", Some(&f.token))
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    for (method, uri) in [
        (Method::GET, format!("/api/v1/items/{ch1}/progress")),
        (Method::DELETE, format!("/api/v1/items/{ch1}/progress")),
        (Method::GET, "/api/v1/progress".into()),
        (Method::POST, format!("/api/v1/series/{}/read", f.series)),
        (Method::GET, format!("/api/v1/series/{}/prefs", f.series)),
    ] {
        let res = f.app.request(method.clone(), &uri, None, None).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test]
async fn reset_marks_unread_and_beats_late_writes() {
    let f = fixture().await;
    let ch1 = f.items[0];
    // Within the allowed skew, so stored as-is.
    let t = now_ms() + 60_000;
    f.put_ok(ch1, json!({"page": 4, "updated_at": t})).await;

    let res = f
        .app
        .request(
            Method::DELETE,
            &format!("/api/v1/items/{ch1}/progress"),
            Some(&f.token),
            None,
        )
        .await;
    assert_eq!(res.status, StatusCode::OK);
    let p = &res.json["progress"];
    assert_eq!(
        (
            p["page"].clone(),
            p["percent"].as_f64(),
            p["completed"].as_bool()
        ),
        (Value::Null, Some(0.0), Some(false))
    );
    assert!(
        p["updated_at"].as_i64().unwrap() > t,
        "newer than the stored write"
    );

    // A device that read before the reset syncs late: the reset stays.
    let r = f.put_ok(ch1, json!({"page": 2, "updated_at": t})).await;
    assert_eq!(r["applied"], false);
    let s = f.get(&format!("/api/v1/series/{}", f.series)).await;
    assert_eq!(s["unread_count"], 3);
}

#[tokio::test]
async fn sync_since() {
    let f = fixture().await;
    f.put_ok(f.items[0], json!({"page": 1, "updated_at": 1000}))
        .await;
    f.put_ok(f.items[1], json!({"page": 2, "updated_at": 2000}))
        .await;

    let all = f.get("/api/v1/progress").await;
    let ids: Vec<_> = all["progress"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["item_id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [f.items[0], f.items[1]]);
    let cursor = all["cursor"].as_i64().unwrap();

    // Nothing new since the cursor.
    let none = f.get(&format!("/api/v1/progress?since={cursor}")).await;
    assert_eq!(none["progress"], json!([]));
    assert_eq!(none["cursor"], cursor, "unchanged when nothing is new");

    // A change after it is returned, and only that.
    f.put_ok(f.items[0], json!({"page": 2, "updated_at": 3000}))
        .await;
    let later = f.get(&format!("/api/v1/progress?since={cursor}")).await;
    assert_eq!(later["progress"].as_array().unwrap().len(), 1);
    assert_eq!(later["progress"][0]["item_id"], f.items[0]);
    assert!(later["cursor"].as_i64().unwrap() > cursor);

    // A rejected (older) write is not a change.
    let c2 = later["cursor"].as_i64().unwrap();
    f.put_ok(f.items[0], json!({"page": 0, "updated_at": 10}))
        .await;
    assert_eq!(
        f.get(&format!("/api/v1/progress?since={c2}")).await["progress"],
        json!([])
    );
    let res = f
        .app
        .get("/api/v1/progress?since=abc", Some(&f.token))
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    // Progress is per user.
    f.app
        .post(
            "/api/v1/admin/users",
            Some(&f.token),
            json!({"username": "kid", "pin": "5555"}),
        )
        .await;
    let kid = f.app.login("kid", "5555").await;
    let theirs = f.app.get("/api/v1/progress", Some(&kid)).await.json;
    assert_eq!(theirs["progress"], json!([]));
    let r = f
        .app
        .put(
            &format!("/api/v1/items/{}/progress", f.items[0]),
            Some(&kid),
            json!({"page": 3, "updated_at": 500}),
        )
        .await;
    assert_eq!(
        r.json["applied"], true,
        "older than the admin's write, but a different user"
    );
    assert_eq!(f.progress(f.items[0]).await["page"], 2, "admin's untouched");
}

#[tokio::test]
async fn mark_series_read_and_unread() {
    let f = fixture().await;
    f.put_ok(f.items[2], json!({"page": 0, "updated_at": 1000}))
        .await; // Ch 3: already completed

    let res = f
        .app
        .post(
            &format!("/api/v1/series/{}/read", f.series),
            Some(&f.token),
            json!({}),
        )
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.json);
    assert_eq!(res.json["updated"], 2, "the completed one is left alone");
    let s = f.get(&format!("/api/v1/series/{}", f.series)).await;
    assert_eq!(s["unread_count"], 0);
    assert_eq!(s["items"][0]["progress"]["page"], 4, "on the last page");
    assert_eq!(s["items"][2]["progress"]["updated_at"], 1000, "untouched");
    let list = f.get("/api/v1/series").await;
    assert_eq!(list["series"][0]["unread_count"], 0);

    let res = f
        .app
        .post(
            &format!("/api/v1/series/{}/unread", f.series),
            Some(&f.token),
            json!({}),
        )
        .await;
    assert_eq!(res.json["updated"], 3);
    let s = f.get(&format!("/api/v1/series/{}", f.series)).await;
    assert_eq!(s["unread_count"], 3);
    assert_eq!(s["items"][0]["progress"]["page"], Value::Null);
    // Again: nothing left to reset.
    let res = f
        .app
        .post(
            &format!("/api/v1/series/{}/unread", f.series),
            Some(&f.token),
            json!({}),
        )
        .await;
    assert_eq!(res.json["updated"], 0);

    let res = f
        .app
        .post("/api/v1/series/9999/read", Some(&f.token), json!({}))
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn series_prefs() {
    let f = fixture().await;
    let uri = format!("/api/v1/series/{}/prefs", f.series);
    assert_eq!(
        f.get(&uri).await,
        json!({"direction": null, "reader_mode": null})
    );

    let res = f
        .app
        .put(
            &uri,
            Some(&f.token),
            json!({"direction": "ltr", "reader_mode": "webtoon"}),
        )
        .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(
        res.json,
        json!({"direction": "ltr", "reader_mode": "webtoon"})
    );
    let s = f.get(&format!("/api/v1/series/{}", f.series)).await;
    assert_eq!(
        s["prefs"],
        json!({"direction": "ltr", "reader_mode": "webtoon"})
    );

    // Back to defaults.
    let res = f
        .app
        .put(
            &uri,
            Some(&f.token),
            json!({"direction": null, "reader_mode": null}),
        )
        .await;
    assert_eq!(res.json, json!({"direction": null, "reader_mode": null}));

    for body in [
        json!({"direction": "up"}),
        json!({"reader_mode": "scroll"}),
        json!({"zoom": 2}),
    ] {
        let res = f.app.put(&uri, Some(&f.token), body.clone()).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    }
    let res = f
        .app
        .put("/api/v1/series/9999/prefs", Some(&f.token), json!({}))
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);

    // Per user.
    f.app
        .put(
            &uri,
            Some(&f.token),
            json!({"direction": "rtl", "reader_mode": null}),
        )
        .await;
    f.app
        .post(
            "/api/v1/admin/users",
            Some(&f.token),
            json!({"username": "kid", "pin": "5555"}),
        )
        .await;
    let kid = f.app.login("kid", "5555").await;
    assert_eq!(
        f.app.get(&uri, Some(&kid)).await.json["direction"],
        Value::Null
    );
}

/// Regression: syncing filtered on the client's reading time, so a device
/// uploading old offline reading after another device synced was never seen.
#[tokio::test]
async fn late_upload_of_old_reading_reaches_other_devices() {
    let f = fixture().await;
    let ch2 = f.items[1];
    let ten = now_ms() - 2 * 60 * 60 * 1000; // read on the tablet, offline, 2h ago

    // The phone syncs now.
    let cursor = f.get("/api/v1/progress").await["cursor"].as_i64().unwrap();

    // The tablet comes online and uploads its old reading: newer than what the
    // server has for that item (nothing), so applied.
    let r = f
        .put_ok(
            ch2,
            json!({"page": 1, "updated_at": ten, "device": "tablet"}),
        )
        .await;
    assert_eq!(r["applied"], true);

    // The phone's next sync sees it, though its reading time predates the sync.
    let next = f.get(&format!("/api/v1/progress?since={cursor}")).await;
    assert_eq!(next["progress"].as_array().unwrap().len(), 1, "{next}");
    assert_eq!(next["progress"][0]["item_id"], ch2);
    assert_eq!(next["progress"][0]["updated_at"], ten);
}

#[tokio::test]
async fn resets_and_series_marks_are_synced_changes() {
    let f = fixture().await;
    f.put_ok(f.items[0], json!({"page": 2, "updated_at": 1000}))
        .await;
    let c = f.get("/api/v1/progress").await["cursor"].as_i64().unwrap();

    f.app
        .request(
            Method::DELETE,
            &format!("/api/v1/items/{}/progress", f.items[0]),
            Some(&f.token),
            None,
        )
        .await;
    let r = f.get(&format!("/api/v1/progress?since={c}")).await;
    assert_eq!(r["progress"].as_array().unwrap().len(), 1);
    let c = r["cursor"].as_i64().unwrap();

    f.app
        .post(
            &format!("/api/v1/series/{}/read", f.series),
            Some(&f.token),
            json!({}),
        )
        .await;
    let r = f.get(&format!("/api/v1/progress?since={c}")).await;
    assert_eq!(r["progress"].as_array().unwrap().len(), 3, "{r}");
    let c = r["cursor"].as_i64().unwrap();

    f.app
        .post(
            &format!("/api/v1/series/{}/unread", f.series),
            Some(&f.token),
            json!({}),
        )
        .await;
    let r = f.get(&format!("/api/v1/progress?since={c}")).await;
    assert_eq!(r["progress"].as_array().unwrap().len(), 3, "{r}");
    assert!(
        r["progress"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["completed"] == false)
    );
}
