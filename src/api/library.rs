//! Browsing: libraries, series, items.

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use super::{ApiPath, ApiQuery};
use crate::auth::AuthUser;
use crate::error::{AppError, AppResult};
use crate::library::browse::{self, ItemDetail, LibraryDto, SeriesDetail, SeriesPage, SeriesSort};
use crate::library::{self, pages};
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
            AppError::BadRequest("sort must be one of: name, added, updated".into())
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
    let page = browse::series_page(&state.db, user.id, q.library_id, sort, offset, limit).await?;
    Ok(Json(page))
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
pub async fn item_detail(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<ItemDetail>> {
    if let Some(item) = library::item_source(&state.db, id).await? {
        pages::ensure_dimensions(&state.db, &state.sources, &state.registry, &item).await?;
    }
    browse::item_detail(&state.db, user.id, id)
        .await?
        .map(Json)
        .ok_or_else(|| AppError::not_found("no such item"))
}
