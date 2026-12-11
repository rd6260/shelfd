//! Shared helpers for integration tests.
#![allow(dead_code)]

pub mod fixtures;

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shelfd::auth::token::TokenKeys;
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

pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub json: Value,
    pub bytes: Vec<u8>,
}

pub struct TestApp {
    pub router: Router,
    pub state: AppState,
    pub dir: TempDir,
}

pub const ADMIN: &str = "admin";
pub const ADMIN_PIN: &str = "1234";

impl TestApp {
    pub async fn new() -> Self {
        Self::with_libraries(Vec::new()).await
    }

    /// A new app with these `(name, root)` libraries configured and synced.
    pub async fn with_libraries(libs: Vec<(&str, std::path::PathBuf)>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::parse("").unwrap();
        cfg.storage.data_dir = Some(dir.path().join("data"));
        cfg.libraries = libs
            .into_iter()
            .map(|(name, path)| shelfd::config::LibraryConfig {
                name: name.into(),
                path,
            })
            .collect();
        cfg.finalize(&|_| None).unwrap();
        std::fs::create_dir_all(cfg.data_dir()).unwrap();
        let db = shelfd::db::connect(&cfg.data_dir().join(shelfd::db::DB_FILE))
            .await
            .unwrap();
        shelfd::library::sync_from_config(&db, &cfg.libraries)
            .await
            .unwrap();
        let tokens = TokenKeys::load_or_create(cfg.data_dir()).unwrap();
        let state = AppState::new(cfg, db, tokens);
        let router = shelfd::api::router(state.clone());
        Self { router, state, dir }
    }

    /// Run a full scan now and return its report.
    pub async fn scan(&self) -> shelfd::library::scanner::ScanReport {
        self.state
            .scans
            .run(&self.state.db, &self.state.registry)
            .await
            .expect("no scan running")
    }

    /// A new app whose admin account is already set up. Returns the admin token.
    pub async fn with_admin() -> (Self, String) {
        let app = Self::new().await;
        let res = app
            .post(
                "/api/v1/auth/setup",
                None,
                json!({"username": ADMIN, "pin": ADMIN_PIN}),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.json);
        let token = res.json["token"].as_str().unwrap().to_string();
        (app, token)
    }

    /// Send a request from `ip` (127.0.0.1 if `None`).
    pub async fn request_from(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
        ip: Option<&str>,
    ) -> Response {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let mut req = req.body(body).unwrap();
        let addr: SocketAddr = format!("{}:5000", ip.unwrap_or("127.0.0.1"))
            .parse()
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
        self.send(req).await
    }

    /// Send a fully built request.
    pub async fn send(&self, req: Request<Body>) -> Response {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Response {
            status,
            headers,
            json,
            bytes,
        }
    }

    /// GET with a bearer token and extra headers.
    pub async fn get_with(&self, uri: &str, token: &str, headers: &[(&str, &str)]) -> Response {
        let mut req = Request::get(uri).header("authorization", format!("Bearer {token}"));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        self.send(req.body(Body::empty()).unwrap()).await
    }

    /// Set up the admin account on an app made with [`Self::with_libraries`].
    pub async fn setup_admin(&self) -> String {
        let res = self
            .post(
                "/api/v1/auth/setup",
                None,
                json!({"username": ADMIN, "pin": ADMIN_PIN}),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.json);
        res.json["token"].as_str().unwrap().to_string()
    }

    pub async fn request(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Response {
        self.request_from(method, uri, token, body, None).await
    }

    pub async fn get(&self, uri: &str, token: Option<&str>) -> Response {
        self.request(Method::GET, uri, token, None).await
    }

    pub async fn post(&self, uri: &str, token: Option<&str>, body: Value) -> Response {
        self.request(Method::POST, uri, token, Some(body)).await
    }

    pub async fn put(&self, uri: &str, token: Option<&str>, body: Value) -> Response {
        self.request(Method::PUT, uri, token, Some(body)).await
    }

    pub async fn delete(&self, uri: &str, token: Option<&str>) -> Response {
        self.request(Method::DELETE, uri, token, None).await
    }

    pub async fn get_json(&self, uri: &str) -> (StatusCode, Value) {
        let r = self.get(uri, None).await;
        (r.status, r.json)
    }

    /// Log in and return the token, asserting success.
    pub async fn login(&self, username: &str, pin: &str) -> String {
        let res = self
            .post(
                "/api/v1/auth/login",
                None,
                json!({"username": username, "pin": pin}),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "login {username}: {}", res.json);
        res.json["token"].as_str().unwrap().to_string()
    }
}
