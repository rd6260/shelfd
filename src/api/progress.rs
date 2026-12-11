//! Reading progress and per-series reader preferences.

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};

use super::{ApiJson, ApiPath, ApiQuery};
use crate::auth::AuthUser;
use crate::error::AppResult;
use crate::progress::{self, Progress, ProgressInput, ProgressSince, PutResult, SeriesPrefs};
use crate::state::AppState;

#[derive(Serialize)]
pub struct ProgressOf {
    /// `null` if the item was never opened.
    pub progress: Option<Progress>,
}

pub async fn get_progress(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<ProgressOf>> {
    Ok(Json(ProgressOf {
        progress: progress::get(&state.db, user.id, id).await?,
    }))
}

pub async fn put_progress(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(input): ApiJson<ProgressInput>,
) -> AppResult<Json<PutResult>> {
    Ok(Json(progress::put(&state.db, user.id, id, input).await?))
}

pub async fn reset_progress(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<ProgressOf>> {
    let p = progress::reset(&state.db, user.id, id).await?;
    Ok(Json(ProgressOf { progress: Some(p) }))
}

#[derive(Deserialize)]
pub struct SinceQuery {
    #[serde(default)]
    since: i64,
}

pub async fn progress_since(
    user: AuthUser,
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<SinceQuery>,
) -> AppResult<Json<ProgressSince>> {
    Ok(Json(progress::since(&state.db, user.id, q.since).await?))
}

#[derive(Serialize)]
pub struct Marked {
    /// Items whose progress changed.
    pub updated: u64,
}

pub async fn mark_series_read(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<Marked>> {
    let updated = progress::mark_series(&state.db, user.id, id, true).await?;
    Ok(Json(Marked { updated }))
}

pub async fn mark_series_unread(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<Marked>> {
    let updated = progress::mark_series(&state.db, user.id, id, false).await?;
    Ok(Json(Marked { updated }))
}

pub async fn get_prefs(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<SeriesPrefs>> {
    Ok(Json(progress::get_prefs(&state.db, user.id, id).await?))
}

pub async fn put_prefs(
    user: AuthUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(prefs): ApiJson<SeriesPrefs>,
) -> AppResult<Json<SeriesPrefs>> {
    Ok(Json(
        progress::put_prefs(&state.db, user.id, id, prefs).await?,
    ))
}
