//! Browsing: libraries, series, items.

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use super::pages::source_error;
use super::{ApiPath, ApiQuery};
use crate::auth::AuthUser;
use crate::error::{AppError, AppResult};
use crate::formats::ReadingMode;
use crate::library::browse::{
    self, ItemDetail, LibraryDto, Reading, SeriesDetail, SeriesPage, SeriesSort,
};
use crate::library::{self, pages, reflow};
use crate::state::AppState;

pub const DEFAULT_LIMIT: i64 = 100;
pub const MAX_LIMIT: i64 = 500;

pub async fn libraries(
    _: AuthUser,
    State(state): State<AppState>,
) -> AppResult<Json<Vec<LibraryDto>>> {
    Ok(Json(browse::libraries(&state.db).await?))
}

#[derive(Deserialize)]
pub struct SeriesQuery {
    library_id: Option<i64>,
    /// Search: series names and authors containing this.
    q: Option<String>,
    sort: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
}

pub async fn series_list(
    user: AuthUser,
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<SeriesQuery>,
) -> AppResult<Json<SeriesPage>> {
    let sort = match q.sort.as_deref() {
        None => SeriesSort::Name,
        Some(s) => SeriesSort::parse(s).ok_or_else(|| {
            AppError::BadRequest("sort must be one of: name, added, updated, read".into())
        })?,
    };
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
    if offset < 0 {
        return Err(AppError::BadRequest("offset must be >= 0".into()));
    }
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(AppError::BadRequest(format!(
            "limit must be between 1 and {MAX_LIMIT}"
        )));
    }
    if q.q.as_ref().is_some_and(|s| s.chars().count() > 200) {
        return Err(AppError::BadRequest(
            "q must be at most 200 characters".into(),
        ));
    }
    let page = browse::series_page(
        &state.db,
        user.id,
        q.library_id,
        q.q.as_deref(),
        sort,
        offset,
        limit,
    )
    .await?;
    Ok(Json(page))
}

#[derive(Deserialize)]
pub struct ReadingQuery {
    library_id: Option<i64>,
    limit: Option<usize>,
}

pub const MAX_READING_LIMIT: usize = 50;

/// Continue reading and up next, for a home screen.
pub async fn reading(
    user: AuthUser,
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<ReadingQuery>,
) -> AppResult<Json<Reading>> {
    let limit = q.limit.unwrap_or(10);
    if !(1..=MAX_READING_LIMIT).contains(&limit) {
        return Err(AppError::BadRequest(format!(
            "limit must be between 1 and {MAX_READING_LIMIT}"
        )));
    }
    Ok(Json(
        browse::reading(&state.db, user.id, q.library_id, limit).await?,
    ))
}

pub async fn series_detail(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<SeriesDetail>> {
    browse::series_detail(&state.db, user.id, id)
        .await?
        .map(Json)
        .ok_or_else(|| AppError::not_found("no such series"))
}

/// Item detail. The first time an item is opened its page sizes are read
/// (image headers only) and stored, so clients can lay out pages up front.
/// For reflowable items the reading order and table of contents are read
/// from the file (kept open for the section requests that follow).
pub async fn item_detail(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<ItemDetail>> {
    let source = library::item_source(&state.db, id).await?;
    if let Some(item) = &source {
        pages::ensure_dimensions(&state.db, &state.sources, &state.registry, item).await?;
    }
    let mut detail = browse::item_detail(&state.db, user.id, id)
        .await?
        .ok_or_else(|| AppError::not_found("no such item"))?;
    if detail.item.reading_mode == ReadingMode::Reflowable.as_str()
        && let Some(item) = source
    {
        let (pool, registry, src) = (state.sources.clone(), state.registry.clone(), item.clone());
        let book = tokio::task::spawn_blocking(move || reflow::book(&pool, &registry, &src))
            .await
            .map_err(AppError::internal)?
            .map_err(|e| source_error(&state, &item, "item", e))?;
        detail.set_book(book, &item.version());
    }
    Ok(Json(detail))
}
