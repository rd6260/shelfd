//! HTTP API, versioned under `/api/v1`.

mod admin;
mod auth;
mod caching;
mod covers;
mod library;
mod pages;
mod progress;
mod reflow;

use axum::extract::{FromRequest, FromRequestParts, Path, Request, State};
use axum::http::request::Parts;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::users;

pub fn router(state: AppState) -> Router {
    let v1 = Router::new()
        .route("/health", get(health))
        .route("/auth/setup", post(auth::setup))
        .route("/auth/login", post(auth::login))
        .route("/auth/me", get(auth::me))
        .route("/auth/pin", put(auth::change_pin))
        .route(
            "/admin/users",
            get(admin::list_users).post(admin::create_user),
        )
        .route("/admin/users/{id}", delete(admin::delete_user))
        .route("/admin/users/{id}/pin", put(admin::set_user_pin))
        .route(
            "/admin/scan",
            get(admin::scan_status).post(admin::start_scan),
        )
        .route("/libraries", get(library::libraries))
        .route("/series", get(library::series_list))
        .route("/series/{id}", get(library::series_detail))
        .route("/reading", get(library::reading))
        .route("/items/{id}", get(library::item_detail))
        .route("/items/{id}/pages/{n}", get(pages::page))
        .route("/items/{id}/sections/{n}", get(reflow::section))
        .route("/items/{id}/resources/{*path}", get(reflow::resource))
        .route(
            "/items/{id}/progress",
            get(progress::get_progress)
                .put(progress::put_progress)
                .delete(progress::reset_progress),
        )
        .route("/progress", get(progress::progress_since))
        .route("/series/{id}/read", post(progress::mark_series_read))
        .route("/series/{id}/unread", post(progress::mark_series_unread))
        .route(
            "/series/{id}/prefs",
            get(progress::get_prefs).put(progress::put_prefs),
        )
        .route("/series/{id}/cover", get(covers::series_cover))
        .route("/items/{id}/cover", get(covers::item_cover));
    Router::new()
        .nest("/api/v1", v1)
        .fallback(|| async { AppError::not_found("no such route") })
        .with_state(state)
}

#[derive(Serialize)]
pub struct Health {
    pub status: &'static str,
    pub version: &'static str,
    /// True until the first (admin) account is created via `POST /auth/setup`.
    pub needs_setup: bool,
}

async fn health(State(state): State<AppState>) -> AppResult<Json<Health>> {
    Ok(Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        needs_setup: !users::any_exist(&state.db).await?,
    }))
}

/// `Json` whose rejections use the API's JSON error format.
pub struct ApiJson<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for ApiJson<T> {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, AppError> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(v)| ApiJson(v))
            .map_err(|e| AppError::BadRequest(e.body_text()))
    }
}

/// `Path` whose rejections use the API's JSON error format.
pub struct ApiPath<T>(pub T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for ApiPath<T> {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        Path::<T>::from_request_parts(parts, state)
            .await
            .map(|Path(v)| ApiPath(v))
            .map_err(|e| AppError::BadRequest(e.body_text()))
    }
}

/// `Query` whose rejections use the API's JSON error format.
pub struct ApiQuery<T>(pub T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        axum::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(v)| ApiQuery(v))
            .map_err(|e| AppError::BadRequest(e.body_text()))
    }
}
