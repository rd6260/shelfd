//! Admin-only user management. (No app UI in Phase 1; `shelfctl` later.)

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::{ApiJson, ApiPath};
use crate::auth::{self, AdminUser};
use crate::error::{AppError, AppResult};
use crate::library::scanner::ScanStatus;
use crate::state::AppState;
use crate::users::{self, CreateError, User};

pub async fn list_users(_: AdminUser, State(state): State<AppState>) -> AppResult<Json<Vec<User>>> {
    Ok(Json(users::list(&state.db).await?))
}

#[derive(Deserialize)]
pub struct NewUser {
    pub username: String,
    pub pin: String,
    #[serde(default)]
    pub is_admin: bool,
}

pub async fn create_user(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    ApiJson(body): ApiJson<NewUser>,
) -> AppResult<(StatusCode, Json<User>)> {
    let username = auth::validate_username(&body.username)?;
    auth::validate_pin(&body.pin)?;
    let hash = auth::hash_pin(body.pin).await?;
    let user = users::create(&state.db, &username, &hash, body.is_admin)
        .await
        .map_err(|e| match e {
            CreateError::UsernameTaken => AppError::Conflict("username is taken".into()),
            CreateError::Db(e) => e.into(),
        })?;
    tracing::info!(
        "{:?} created user {:?} (admin: {})",
        admin.username,
        user.username,
        user.is_admin
    );
    Ok((StatusCode::CREATED, Json(user)))
}

/// Deleting yourself is refused, which also guarantees an admin always remains.
pub async fn delete_user(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<StatusCode> {
    if id == admin.id {
        return Err(AppError::BadRequest(
            "you cannot delete your own account".into(),
        ));
    }
    if !users::delete(&state.db, id).await? {
        return Err(AppError::not_found("no such user"));
    }
    tracing::info!("{:?} deleted user #{id}", admin.username);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct SetPin {
    pub pin: String,
}

/// Reset a user's PIN. Signs that user out everywhere.
pub async fn set_user_pin(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<SetPin>,
) -> AppResult<StatusCode> {
    auth::validate_pin(&body.pin)?;
    let hash = auth::hash_pin(body.pin).await?;
    if users::set_pin(&state.db, id, &hash).await?.is_none() {
        return Err(AppError::not_found("no such user"));
    }
    tracing::info!("{:?} reset the PIN of user #{id}", admin.username);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub struct ScanStarted {
    /// False if a scan was already running (that one continues).
    pub started: bool,
    pub status: ScanStatus,
}

/// Start a library rescan in the background; poll `GET /admin/scan` for the result.
pub async fn start_scan(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
) -> (StatusCode, Json<ScanStarted>) {
    let started = state.scans.start(state.db.clone(), state.registry.clone());
    if started {
        tracing::info!("{:?} started a library scan", admin.username);
    }
    let status = state.scans.status();
    (StatusCode::ACCEPTED, Json(ScanStarted { started, status }))
}

pub async fn scan_status(_: AdminUser, State(state): State<AppState>) -> Json<ScanStatus> {
    Json(state.scans.status())
}
