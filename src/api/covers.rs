//! Cover thumbnails for items and series.
//!
//! Responses carry an ETag (honouring `If-None-Match`). A URL with `?v=` set to
//! the item's current version (as listed by the API) is cached for a year,
//! since a new version gets a new URL; without it clients revalidate.

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::ApiPath;
use super::caching::{etag_matches, set_cache_headers};
use crate::auth::AuthUser;
use crate::cache::thumbs::ThumbError;
use crate::error::{AppError, AppResult};
use crate::library::{self, ItemSource, browse};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct VersionQuery {
    v: Option<String>,
}

pub async fn item_cover(
    _: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    Query(q): Query<VersionQuery>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let item = library::item_source(&state.db, id)
        .await?
        .ok_or_else(|| AppError::not_found("no such item"))?;
    let current = item.version();
    cover_response(&state, &item, q.v.as_deref(), &current, &headers).await
}

pub async fn series_cover(
    _: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    Query(q): Query<VersionQuery>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let item_id = library::series_cover_item(&state.db, id)
        .await?
        .ok_or_else(|| AppError::not_found("no such series, or it has no items"))?;
    let item = library::item_source(&state.db, item_id)
        .await?
        .ok_or_else(|| AppError::not_found("no such series"))?;
    let current = browse::series_cover_version(item.id, item.mtime, item.size);
    cover_response(&state, &item, q.v.as_deref(), &current, &headers).await
}

async fn cover_response(
    state: &AppState,
    item: &ItemSource,
    requested_version: Option<&str>,
    current_version: &str,
    headers: &HeaderMap,
) -> AppResult<Response> {
    let etag = format!("\"c{}-{}\"", item.id, item.version());
    let mut res = if etag_matches(headers, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let path = state
            .thumbs
            .get(&state.registry, item)
            .await
            .map_err(|e| match e {
                ThumbError::NoCover => AppError::not_found("this item has no cover image"),
                e => {
                    tracing::warn!("cover for item {} ({}): {e}", item.id, item.path.display());
                    AppError::not_found("cover unavailable")
                }
            })?;
        let bytes = tokio::fs::read(&path).await.map_err(AppError::internal)?;
        let mut res = Response::new(Body::from(bytes));
        res.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        res
    };
    set_cache_headers(&mut res, &etag, requested_version == Some(current_version));
    Ok(res)
}
