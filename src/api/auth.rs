use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};

use super::ApiJson;
use crate::auth::{self, AuthUser, ClientIp};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::users::{self, AuthRow, User};

#[derive(Deserialize)]
pub struct Credentials {
    pub username: String,
    pub pin: String,
}

#[derive(Serialize)]
pub struct Session {
    pub token: String,
    /// Unix ms.
    pub expires_at: i64,
    pub user: User,
}

#[derive(Serialize)]
pub struct Me {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
}

fn session(state: &AppState, user: User, token_version: i64) -> Json<Session> {
    let issued = state.tokens.issue(user.id, token_version);
    Json(Session {
        token: issued.token,
        expires_at: issued.expires_at,
        user,
    })
}

fn invalid_credentials() -> AppError {
    AppError::Unauthorized("invalid username or PIN".into())
}

/// Create the first account, as admin. Only allowed while there are no users.
pub async fn setup(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<Credentials>,
) -> AppResult<Json<Session>> {
    let username = auth::validate_username(&body.username)?;
    auth::validate_pin(&body.pin)?;
    let hash = auth::hash_pin(body.pin).await?;
    let user = users::create_first_admin(&state.db, &username, &hash)
        .await?
        .ok_or_else(|| AppError::Conflict("server is already set up".into()))?;
    tracing::info!("created admin account {:?}", user.username);
    Ok(session(&state, user, 0))
}

pub async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(body): ApiJson<Credentials>,
) -> AppResult<Json<Session>> {
    let username = body.username.trim();
    state
        .limiter
        .check(username, ip)
        .map_err(AppError::RateLimited)?;

    let row = users::auth_by_username(&state.db, username).await?;
    let ok = auth::validate_pin(&body.pin).is_ok()
        && auth::verify_pin(row.as_ref().map(|r| r.pin_hash.clone()), body.pin).await;
    match row {
        Some(row) if ok => {
            state.limiter.record_success(username);
            let version = row.token_version;
            Ok(session(&state, row.into(), version))
        }
        _ => {
            state.limiter.record_failure(username, ip);
            let from = ip.map_or_else(|| "unknown".into(), |ip| ip.to_string());
            tracing::warn!("failed login for {username:?} from {from}");
            Err(invalid_credentials())
        }
    }
}

pub async fn me(user: AuthUser) -> Json<Me> {
    Json(Me {
        id: user.id,
        username: user.username,
        is_admin: user.is_admin,
    })
}

#[derive(Deserialize)]
pub struct ChangePin {
    pub current_pin: String,
    pub new_pin: String,
}

/// Change your own PIN. Revokes all your tokens and returns a fresh session
/// for the calling device.
pub async fn change_pin(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
    ApiJson(body): ApiJson<ChangePin>,
) -> AppResult<Json<Session>> {
    auth::validate_pin(&body.new_pin)?;
    state
        .limiter
        .check(&user.username, ip)
        .map_err(AppError::RateLimited)?;
    let row = users::auth_by_id(&state.db, user.id)
        .await?
        .ok_or_else(invalid_credentials)?;
    if !auth::verify_pin(Some(row.pin_hash.clone()), body.current_pin).await {
        state.limiter.record_failure(&user.username, ip);
        return Err(AppError::Unauthorized("current PIN is wrong".into()));
    }
    state.limiter.record_success(&user.username);
    let hash = auth::hash_pin(body.new_pin).await?;
    let version = users::set_pin(&state.db, user.id, &hash)
        .await?
        .ok_or_else(invalid_credentials)?;
    let row = AuthRow {
        token_version: version,
        ..row
    };
    Ok(session(&state, row.into(), version))
}
