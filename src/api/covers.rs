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
    let cache_control = if requested_version == Some(current_version) {
        "private, max-age=31536000, immutable"
    } else {
        "private, no-cache"
    };
    let not_modified = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
    let mut res = if not_modified {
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
    let h = res.headers_mut();
    h.insert(
        header::ETAG,
        HeaderValue::from_str(&etag).map_err(AppError::internal)?,
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    Ok(res)
}
