use std::sync::Arc;

use crate::auth::limiter::LoginLimiter;
use crate::auth::token::TokenKeys;
use crate::config::Config;
use crate::db::Db;
use crate::formats::Registry;
use crate::library::scanner::ScanManager;

/// Shared application state handed to every handler.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Db,
    pub tokens: Arc<TokenKeys>,
    pub limiter: Arc<LoginLimiter>,
    pub registry: Arc<Registry>,
    pub scans: Arc<ScanManager>,
}

impl AppState {
    pub fn new(config: Config, db: Db, tokens: TokenKeys) -> Self {
        Self {
            config: Arc::new(config),
            db,
            tokens: Arc::new(tokens),
            limiter: Arc::default(),
            registry: Arc::default(),
            scans: Arc::default(),
        }
    }
}
