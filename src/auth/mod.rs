//! Authentication: 4-digit PINs hashed with argon2id, HS256 bearer tokens,
//! request extractors and login rate limiting.

pub mod extract;
pub mod limiter;
pub mod token;

use std::sync::LazyLock;

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};

pub use extract::{AdminUser, AuthUser, ClientIp};

use crate::error::{AppError, AppResult};

pub const PIN_LEN: usize = 4;
pub const USERNAME_MAX_LEN: usize = 32;

/// A PIN is exactly four ASCII digits.
pub fn validate_pin(pin: &str) -> AppResult<()> {
    if pin.len() == PIN_LEN && pin.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(AppError::BadRequest(format!(
            "PIN must be exactly {PIN_LEN} digits"
        )))
    }
}

/// Trims and checks a username: 1–32 characters from `A-Z a-z 0-9 _ . -`.
pub fn validate_username(name: &str) -> AppResult<String> {
    let name = name.trim();
    let ok = !name.is_empty()
        && name.len() <= USERNAME_MAX_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if ok {
        Ok(name.to_string())
    } else {
        Err(AppError::BadRequest(format!(
            "username must be 1-{USERNAME_MAX_LEN} characters of letters, digits, '_', '.' or '-'"
        )))
    }
}

/// Hash a PIN with argon2id (default parameters). Runs on the blocking pool.
pub async fn hash_pin(pin: String) -> AppResult<String> {
    tokio::task::spawn_blocking(move || hash_pin_sync(&pin))
        .await
        .map_err(AppError::internal)?
}

fn hash_pin_sync(pin: &str) -> AppResult<String> {
    Argon2::default()
        .hash_password(pin.as_bytes())
        .map(|h| h.to_string())
        .map_err(AppError::internal)
}

/// Hash used when the username does not exist, so a failed login costs the
/// same time either way and does not reveal which usernames exist.
static DUMMY_HASH: LazyLock<String> =
    LazyLock::new(|| hash_pin_sync("0000").expect("argon2 with default params"));

/// Check `pin` against `hash`; with no hash, burns the same time and fails.
pub async fn verify_pin(hash: Option<String>, pin: String) -> bool {
    tokio::task::spawn_blocking(move || {
        let (hash, real) = match &hash {
            Some(h) => (h.as_str(), true),
            None => (DUMMY_HASH.as_str(), false),
        };
        let ok = PasswordHash::new(hash)
            .map(|parsed| {
                Argon2::default()
                    .verify_password(pin.as_bytes(), &parsed)
                    .is_ok()
            })
            .unwrap_or(false);
        ok && real
    })
    .await
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_rules() {
        for ok in ["0000", "1234", "9999"] {
            assert!(validate_pin(ok).is_ok(), "{ok}");
        }
        for bad in ["", "123", "12345", "12a4", " 123", "１２３４"] {
            assert!(validate_pin(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn username_rules() {
        assert_eq!(validate_username("  rohan ").unwrap(), "rohan");
        assert!(validate_username("a.b_c-9").is_ok());
        for bad in ["", "   ", "has space", "émile", "a/b", &"x".repeat(33)] {
            assert!(validate_username(bad).is_err(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn hash_and_verify() {
        let hash = hash_pin("1234".into()).await.unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_pin(Some(hash.clone()), "1234".into()).await);
        assert!(!verify_pin(Some(hash), "4321".into()).await);
        assert!(
            !verify_pin(None, "0000".into()).await,
            "missing user never verifies"
        );
        assert!(!verify_pin(Some("garbage".into()), "1234".into()).await);
    }
}
