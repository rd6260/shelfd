use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use shelfd::config;
use shelfd::state::AppState;
use tracing_subscriber::EnvFilter;

const USAGE: &str = "\
shelfd: self-hosted manga and ebook reading server

Usage: shelfd [--config <path>]
       shelfd --print-config

Options:
  -c, --config <path>  Config file (default: $SHELFD_CONFIG, then
                       $XDG_CONFIG_HOME/shelfd/config.toml). Created if missing.
      --print-config   Print the commented demo config and exit
  -h, --help           Show this help
  -V, --version        Show the version

Logging is controlled with RUST_LOG (default: info).";

fn main() -> ExitCode {
    let config_path = match parse_args(std::env::args().skip(1)) {
        Ok(Some(p)) => p,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    // Colours only on a terminal; under journald (which sets JOURNAL_STREAM)
    // no timestamps either, since the journal records its own.
    let fmt = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_ansi(std::io::stdout().is_terminal());
    if std::env::var_os("JOURNAL_STREAM").is_some() {
        fmt.without_time().init();
    } else {
        fmt.init();
    }

    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    match runtime.block_on(run(config_path)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Returns the config path to use, or `None` if the process should exit (help/version).
fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<PathBuf>, String> {
    let mut config_path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--print-config" => {
                print!("{}", config::DEMO_CONFIG);
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("shelfd {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "-c" | "--config" => {
                let v = args.next().ok_or("--config needs a path")?;
                config_path = Some(PathBuf::from(v));
            }
            other => match other.strip_prefix("--config=") {
                Some(v) => config_path = Some(PathBuf::from(v)),
                None => return Err(format!("unknown argument {other:?}")),
            },
        }
    }
    let env = |k: &str| std::env::var(k).ok();
    Ok(Some(
        config_path.unwrap_or_else(|| config::default_config_path(env)),
    ))
}

async fn run(config_path: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let loaded = config::load(&config_path, |k| std::env::var(k).ok())?;
    if loaded.created {
        tracing::info!("wrote demo config to {}", loaded.path.display());
    } else {
        tracing::info!("using config {}", loaded.path.display());
    }
    let cfg = loaded.config;

    std::fs::create_dir_all(cfg.cache_dir())
        .map_err(|e| format!("creating {}: {e}", cfg.cache_dir().display()))?;
    tracing::info!("data dir {}", cfg.data_dir().display());

    let db_path = cfg.data_dir().join(shelfd::db::DB_FILE);
    let db = shelfd::db::connect(&db_path)
        .await
        .map_err(|e| format!("opening database {}: {e}", db_path.display()))?;
    shelfd::library::sync_from_config(&db, &cfg.libraries).await?;
    let tokens = shelfd::auth::token::TokenKeys::load_or_create(cfg.data_dir())
        .map_err(|e| format!("token signing key: {e}"))?;
    if !shelfd::users::any_exist(&db).await? {
        tracing::info!("no accounts yet: create the admin account from the Shelf app");
    }

    if cfg.libraries.is_empty() {
        tracing::warn!(
            "no libraries configured: add a [[library]] block to {}",
            loaded.path.display()
        );
    }
    for lib in &cfg.libraries {
        if lib.path.is_dir() {
            tracing::info!("library {:?} at {}", lib.name, lib.path.display());
        } else {
            tracing::warn!(
                "library {:?}: {} is not a directory",
                lib.name,
                lib.path.display()
            );
        }
    }

    let addr = format!("{}:{}", cfg.server.host, cfg.server.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("binding {addr}: {e}"))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);

    let interval = std::time::Duration::from_secs(cfg.scan.interval_minutes * 60);
    let on_startup = cfg.scan.on_startup;
    let state = AppState::new(cfg, db, tokens);
    state.scans.spawn_periodic(
        state.db.clone(),
        state.registry.clone(),
        on_startup,
        interval,
    );
    let app = shelfd::api::router(state);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    tracing::info!("shut down");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}
