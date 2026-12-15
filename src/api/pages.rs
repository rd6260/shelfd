//! Page images, read straight from the source.

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::caching::{etag_matches, set_cache_headers};
use super::{ApiPath, ApiQuery};
use crate::auth::AuthUser;
use crate::error::{AppError, AppResult};
use crate::formats::{FormatError, ImageKind};
use crate::library::{self, pages};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct VersionQuery {
    v: Option<String>,
}

pub async fn page(
    _: AuthUser,
    State(state): State<AppState>,
    ApiPath((id, index)): ApiPath<(i64, i64)>,
    ApiQuery(q): ApiQuery<VersionQuery>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let item = library::item_source(&state.db, id)
        .await?
        .ok_or_else(|| AppError::not_found("no such item"))?;
    let (entry_name, mime) = pages::page_entry(&state.db, id, index)
        .await?
        .ok_or_else(|| AppError::not_found("no such page"))?;

    let version = item.version();
    let etag = format!("\"p{id}-{version}-{index}\"");
    let versioned = q.v.as_deref() == Some(version.as_str());
    if etag_matches(&headers, &etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        set_cache_headers(&mut res, &etag, versioned);
        return Ok(res);
    }

    let (pool, registry, src) = (state.sources.clone(), state.registry.clone(), item.clone());
    let read = tokio::task::spawn_blocking(move || {
        pages::read_page(&pool, &registry, &src, index as usize, &entry_name)
    })
    .await
    .map_err(AppError::internal)?;

    let bytes = match read {
        Ok(bytes) => bytes,
        Err(pages::SourceError::Stale) => {
            // Heal on our own: the next scan records the new version.
            state.scans.start(state.db.clone(), state.registry.clone());
            return Err(AppError::Conflict(
                "the file changed on disk; a rescan has been started, reload the item".into(),
            ));
        }
        Err(pages::SourceError::Format(FormatError::PageOutOfRange { .. })) => {
            return Err(AppError::not_found("no such page"));
        }
        Err(pages::SourceError::Format(FormatError::Io(e)))
            if e.kind() == std::io::ErrorKind::NotFound =>
        {
            state.scans.start(state.db.clone(), state.registry.clone());
            return Err(AppError::not_found(
                "the file is missing; a rescan has been started",
            ));
        }
        Err(e) => {
            tracing::warn!("item {id} page {index} ({}): {e}", item.path.display());
            return Err(AppError::Internal(format!("reading page: {e}")));
        }
    };

    let content_type = match ImageKind::sniff(&bytes) {
        Some(kind) => HeaderValue::from_static(kind.mime()),
        None => HeaderValue::from_str(&mime).map_err(AppError::internal)?,
    };
    let mut res = Response::new(Body::from(bytes));
    res.headers_mut().insert(header::CONTENT_TYPE, content_type);
    set_cache_headers(&mut res, &etag, versioned);
    Ok(res)
}
