//! HS256 bearer tokens. The signing secret lives in `<data_dir>/jwt.key`,
//! generated on first run, so the config file holds no secrets.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

use crate::db::now_ms;

pub const TOKEN_TTL: Duration = Duration::from_secs(90 * 24 * 60 * 60);
pub const KEY_FILE: &str = "jwt.key";
const SECRET_LEN: usize = 64;

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    /// User id.
    sub: String,
    /// Must equal `users.token_version`; bumping it revokes all of a user's tokens.
    ver: i64,
    iat: i64,
    exp: i64,
}

pub struct TokenKeys {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
}

/// A freshly issued token and its expiry (unix ms).
pub struct Issued {
    pub token: String,
    pub expires_at: i64,
}

impl TokenKeys {
    pub fn from_secret(secret: &[u8]) -> Self {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_required_spec_claims(&["exp", "sub"]);
        Self {
            encoding: EncodingKey::from_secret(secret).expect("non-empty secret"),
            decoding: DecodingKey::from_secret(secret).expect("non-empty secret"),
            validation,
        }
    }

    /// Read `<data_dir>/jwt.key`, creating it (mode 0600) with a random secret if missing.
    pub fn load_or_create(data_dir: &Path) -> std::io::Result<Self> {
        let path = data_dir.join(KEY_FILE);
        let invalid = |msg: &str| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{}: {msg}", path.display()),
            )
        };
        let secret = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let secret = hex_decode(text.trim()).ok_or_else(|| invalid("not hex"))?;
                if secret.len() < 32 {
                    return Err(invalid("secret shorter than 32 bytes"));
                }
                secret
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut secret = vec![0u8; SECRET_LEN];
                getrandom::fill(&mut secret).map_err(std::io::Error::other)?;
                write_private(&path, format!("{}\n", hex_encode(&secret)).as_bytes())?;
                tracing::info!("generated token signing key {}", path.display());
                secret
            }
            Err(e) => return Err(e),
        };
        Ok(Self::from_secret(&secret))
    }

    pub fn issue(&self, user_id: i64, token_version: i64) -> Issued {
        self.issue_at(user_id, token_version, now_ms())
    }

    fn issue_at(&self, user_id: i64, token_version: i64, now_ms: i64) -> Issued {
        let iat = now_ms / 1000;
        let exp = iat + TOKEN_TTL.as_secs() as i64;
        let claims = Claims {
            sub: user_id.to_string(),
            ver: token_version,
            iat,
            exp,
        };
        let token = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)
            .expect("HS256 encoding cannot fail");
        Issued {
            token,
            expires_at: exp * 1000,
        }
    }

    /// Returns `(user_id, token_version)` for a valid, unexpired token.
    pub fn verify(&self, token: &str) -> Option<(i64, i64)> {
        let data = jsonwebtoken::decode::<Claims>(token, &self.decoding, &self.validation).ok()?;
        Some((data.claims.sub.parse().ok()?, data.claims.ver))
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let keys = TokenKeys::from_secret(&[7; 32]);
        let issued = keys.issue(42, 3);
        assert_eq!(keys.verify(&issued.token), Some((42, 3)));
        let ttl_ms = issued.expires_at - now_ms();
        assert!((TOKEN_TTL.as_millis() as i64 - ttl_ms).abs() < 5_000);
    }

    #[test]
    fn rejects_other_secret_tampering_and_expiry() {
        let keys = TokenKeys::from_secret(&[7; 32]);
        let other = TokenKeys::from_secret(&[8; 32]);
        let token = keys.issue(1, 0).token;
        assert_eq!(other.verify(&token), None);
        assert_eq!(keys.verify(&format!("{token}x")), None);
        assert_eq!(keys.verify("not.a.token"), None);

        let long_ago = now_ms() - TOKEN_TTL.as_millis() as i64 - 10 * 60 * 1000;
        let expired = keys.issue_at(1, 0, long_ago).token;
        assert_eq!(keys.verify(&expired), None);
    }

    #[test]
    fn key_file_is_created_private_and_reused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let a = TokenKeys::load_or_create(dir.path()).unwrap();
        let path = dir.path().join(KEY_FILE);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let b = TokenKeys::load_or_create(dir.path()).unwrap();
        assert_eq!(b.verify(&a.issue(5, 1).token), Some((5, 1)));
    }

    #[test]
    fn bad_key_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(KEY_FILE), "zz").unwrap();
        assert!(TokenKeys::load_or_create(dir.path()).is_err());
        std::fs::write(dir.path().join(KEY_FILE), "abcd").unwrap();
        assert!(TokenKeys::load_or_create(dir.path()).is_err(), "too short");
    }

    #[test]
    fn hex() {
        assert_eq!(hex_encode(&[0, 15, 255]), "000fff");
        assert_eq!(hex_decode("000fff"), Some(vec![0, 15, 255]));
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(hex_decode("zz"), None);
    }
}
