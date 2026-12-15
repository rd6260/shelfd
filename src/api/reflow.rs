//! Reflowable items (EPUB): sections as blocks, and the images they show.
//!
//! Both are immutable for a given file version, like pages: URLs listed by
//! the API carry `?v=` and may be cached for a year. Section URLs also name
//! the block format version, so a server upgrade that changes the conversion
//! gets new URLs.

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use super::caching::{etag_matches, set_cache_headers};
use super::pages::source_error;
use super::{ApiPath, ApiQuery};
use crate::auth::AuthUser;
use crate::error::{AppError, AppResult};
use crate::formats::ImageKind;
use crate::formats::reflow::{BLOCKS_VERSION, Block, BlockKind};
use crate::library::{self, ItemSource, browse, reflow};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct VersionQuery {
    v: Option<String>,
}

#[derive(Serialize)]
pub struct SectionDto {
    pub index: usize,
    /// Changes when the conversion does: block indexes in saved reading
    /// positions are only comparable within one version.
    pub blocks_version: u32,
    pub blocks: Vec<Block>,
}

async fn present_item(state: &AppState, id: i64) -> AppResult<ItemSource> {
    library::item_source(&state.db, id)
        .await?
        .ok_or_else(|| AppError::not_found("no such item"))
}

fn not_modified(etag: &str, versioned: bool) -> Response {
    let mut res = StatusCode::NOT_MODIFIED.into_response();
    set_cache_headers(&mut res, etag, versioned);
    res
}

pub async fn section(
    _: AuthUser,
    State(state): State<AppState>,
    ApiPath((id, index)): ApiPath<(i64, usize)>,
    ApiQuery(q): ApiQuery<VersionQuery>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let item = present_item(&state, id).await?;
    let version = browse::section_version(&item.version());
    let etag = format!("\"s{id}-{version}-{index}\"");
    let versioned = q.v.as_deref() == Some(version.as_str());
    if etag_matches(&headers, &etag) {
        return Ok(not_modified(&etag, versioned));
    }

    let (pool, registry, src) = (state.sources.clone(), state.registry.clone(), item.clone());
    let mut blocks =
        tokio::task::spawn_blocking(move || reflow::section(&pool, &registry, &src, index))
            .await
            .map_err(AppError::internal)?
            .map_err(|e| source_error(&state, &item, &format!("section {index}"), e))?;

    let item_version = item.version();
    for block in &mut blocks {
        if let BlockKind::Image { path, url, .. } = &mut block.kind {
            *url = Some(browse::resource_url(id, &item_version, path));
        }
    }
    let mut res = Json(SectionDto {
        index,
        blocks_version: BLOCKS_VERSION,
        blocks,
    })
    .into_response();
    set_cache_headers(&mut res, &etag, versioned);
    Ok(res)
}

/// An image inside the book, by its path in the archive. Only images the
/// app can display are served.
pub async fn resource(
    _: AuthUser,
    State(state): State<AppState>,
    ApiPath((id, path)): ApiPath<(i64, String)>,
    ApiQuery(q): ApiQuery<VersionQuery>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let item = present_item(&state, id).await?;
    let version = item.version();
    let etag = format!("\"r{id}-{version}-{:016x}\"", fnv1a(path.as_bytes()));
    let versioned = q.v.as_deref() == Some(version.as_str());
    if etag_matches(&headers, &etag) {
        return Ok(not_modified(&etag, versioned));
    }

    let (pool, registry, src, p) = (
        state.sources.clone(),
        state.registry.clone(),
        item.clone(),
        path.clone(),
    );
    let bytes = tokio::task::spawn_blocking(move || reflow::resource(&pool, &registry, &src, &p))
        .await
        .map_err(AppError::internal)?
        .map_err(|e| source_error(&state, &item, "resource", e))?;
    let kind = ImageKind::sniff(&bytes)
        .filter(|k| k.is_supported())
        .ok_or_else(|| AppError::not_found("no such image"))?;

    let mut res = Response::new(Body::from(bytes));
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(kind.mime()));
    set_cache_headers(&mut res, &etag, versioned);
    Ok(res)
}

/// FNV-1a: a stable hash, so a resource's ETag survives restarts.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}
