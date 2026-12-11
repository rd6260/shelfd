//! User accounts.

use serde::Serialize;

use crate::db::{Db, now_ms};

#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    pub created_at: i64,
}

/// What authentication needs: the user plus credentials state.
#[derive(Debug, Clone)]
pub struct AuthRow {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    pub pin_hash: String,
    pub token_version: i64,
    pub created_at: i64,
}

impl From<AuthRow> for User {
    fn from(r: AuthRow) -> Self {
        User {
            id: r.id,
            username: r.username,
            is_admin: r.is_admin,
            created_at: r.created_at,
        }
    }
}

#[derive(Debug)]
pub enum CreateError {
    UsernameTaken,
    Db(sqlx::Error),
}

impl From<sqlx::Error> for CreateError {
    fn from(e: sqlx::Error) -> Self {
        match e.as_database_error() {
            Some(d) if d.is_unique_violation() => Self::UsernameTaken,
            _ => Self::Db(e),
        }
    }
}

pub async fn any_exist(db: &Db) -> sqlx::Result<bool> {
    let row = sqlx::query!(r#"SELECT EXISTS (SELECT 1 FROM users) AS "any: bool""#)
        .fetch_one(db)
        .await?;
    Ok(row.any)
}

/// Create the first user as admin. `None` if any user already exists; the
/// check and insert are one statement, so concurrent calls cannot both win.
pub async fn create_first_admin(
    db: &Db,
    username: &str,
    pin_hash: &str,
) -> sqlx::Result<Option<User>> {
    let now = now_ms();
    let id = sqlx::query_scalar!(
        "INSERT INTO users (username, pin_hash, is_admin, created_at)
         SELECT ?, ?, 1, ? WHERE NOT EXISTS (SELECT 1 FROM users)
         RETURNING id",
        username,
        pin_hash,
        now,
    )
    .fetch_optional(db)
    .await?;
    Ok(id.map(|id| User {
        id,
        username: username.into(),
        is_admin: true,
        created_at: now,
    }))
}

pub async fn create(
    db: &Db,
    username: &str,
    pin_hash: &str,
    is_admin: bool,
) -> Result<User, CreateError> {
    let now = now_ms();
    let id = sqlx::query_scalar!(
        "INSERT INTO users (username, pin_hash, is_admin, created_at) VALUES (?, ?, ?, ?) RETURNING id",
        username,
        pin_hash,
        is_admin,
        now,
    )
    .fetch_one(db)
    .await?;
    Ok(User {
        id,
        username: username.into(),
        is_admin,
        created_at: now,
    })
}

pub async fn list(db: &Db) -> sqlx::Result<Vec<User>> {
    sqlx::query_as!(
        User,
        r#"SELECT id, username, is_admin AS "is_admin: bool", created_at
           FROM users ORDER BY username"#
    )
    .fetch_all(db)
    .await
}

pub async fn auth_by_id(db: &Db, id: i64) -> sqlx::Result<Option<AuthRow>> {
    sqlx::query_as!(
        AuthRow,
        r#"SELECT id, username, is_admin AS "is_admin: bool", pin_hash, token_version, created_at
           FROM users WHERE id = ?"#,
        id
    )
    .fetch_optional(db)
    .await
}

pub async fn auth_by_username(db: &Db, username: &str) -> sqlx::Result<Option<AuthRow>> {
    sqlx::query_as!(
        AuthRow,
        r#"SELECT id, username, is_admin AS "is_admin: bool", pin_hash, token_version, created_at
           FROM users WHERE username = ?"#,
        username
    )
    .fetch_optional(db)
    .await
}

/// Set a new PIN hash and revoke every existing token. Returns the new token
/// version, or `None` if the user does not exist.
pub async fn set_pin(db: &Db, id: i64, pin_hash: &str) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "UPDATE users SET pin_hash = ?, token_version = token_version + 1 WHERE id = ?
         RETURNING token_version",
        pin_hash,
        id
    )
    .fetch_optional(db)
    .await
}

/// Returns whether a user was deleted. Their progress and preferences cascade.
pub async fn delete(db: &Db, id: i64) -> sqlx::Result<bool> {
    let res = sqlx::query!("DELETE FROM users WHERE id = ?", id)
        .execute(db)
        .await?;
    Ok(res.rows_affected() > 0)
}
