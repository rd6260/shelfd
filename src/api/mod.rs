//! HTTP API, versioned under `/api/v1`.

use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

use crate::error::AppError;
use crate::state::AppState;

pub fn router(state: AppState) -> Router {
    let v1 = Router::new().route("/health", get(health));
    Router::new()
        .nest("/api/v1", v1)
        .fallback(|| async { AppError::not_found("no such route") })
        .with_state(state)
}

#[derive(Serialize)]
pub struct Health {
    pub status: &'static str,
    pub version: &'static str,
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}
