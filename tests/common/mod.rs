//! Shared helpers for integration tests.
#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use shelfd::config::Config;
use shelfd::state::AppState;
use tempfile::TempDir;
use tower::ServiceExt;

/// A fresh, migrated database in its own temp dir.
pub async fn temp_db() -> (shelfd::db::Db, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let db = shelfd::db::connect(&dir.path().join("test.db"))
        .await
        .unwrap();
    (db, dir)
}

pub struct TestApp {
    pub router: Router,
    pub state: AppState,
    pub dir: TempDir,
}

impl TestApp {
    pub async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::parse("").unwrap();
        cfg.storage.data_dir = Some(dir.path().join("data"));
        cfg.finalize(&|_| None).unwrap();
        std::fs::create_dir_all(cfg.data_dir()).unwrap();
        let db = shelfd::db::connect(&cfg.data_dir().join(shelfd::db::DB_FILE))
            .await
            .unwrap();
        let state = AppState::new(cfg, db);
        let router = shelfd::api::router(state.clone());
        Self { router, state, dir }
    }

    pub async fn get_json(&self, uri: &str) -> (StatusCode, serde_json::Value) {
        let req = Request::get(uri).body(Body::empty()).unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }
}
