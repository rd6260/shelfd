//! Configuration: a single TOML file plus `SHELFD_*` environment overrides.
//!
//! Resolution order for the config file path:
//! `--config <path>` > `$SHELFD_CONFIG` > `$XDG_CONFIG_HOME/shelfd/config.toml`
//! (falling back to `~/.config/shelfd/config.toml`).
//!
//! If the file does not exist, a commented demo config is written there.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;

pub const DEFAULT_PORT: u16 = 8420;

/// The demo config written on first run. Must always parse into a valid [`Config`].
pub const DEMO_CONFIG: &str = r#"# shelfd configuration
#
# Every value can be overridden with an environment variable:
#   SHELFD_HOST, SHELFD_PORT, SHELFD_DATA_DIR,
#   SHELFD_SCAN_INTERVAL_MINUTES, SHELFD_SCAN_ON_STARTUP,
#   SHELFD_LIBRARIES   ("Name=/path;Other=/other/path", replaces all [[library]] entries)

[server]
host = "0.0.0.0"
port = 8420

[storage]
# Holds the database and the thumbnail cache.
# Defaults to $XDG_DATA_HOME/shelfd (~/.local/share/shelfd) when unset.
# data_dir = "/var/lib/shelfd"

[scan]
# Rescan all libraries every N minutes. 0 disables periodic scans.
interval_minutes = 60
on_startup = true

# One [[library]] block per root folder. Each direct child folder is a series;
# a book file directly in the root is a series of its own.
#
# [[library]]
# name = "Manga"
# path = "/srv/media/Manga"
#
# [[library]]
# name = "Comics"
# path = "/srv/media/Comics"
"#;

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub scan: ScanConfig,
    #[serde(default, rename = "library")]
    pub libraries: Vec<LibraryConfig>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".into(),
            port: DEFAULT_PORT,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct StorageConfig {
    /// Resolved to a concrete path by [`Config::finalize`].
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct ScanConfig {
    pub interval_minutes: u64,
    pub on_startup: bool,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            interval_minutes: 60,
            on_startup: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LibraryConfig {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug)]
pub enum ConfigError {
    Io(PathBuf, std::io::Error),
    /// The config is missing and the demo config could not be written there
    /// (e.g. /etc under a read-only systemd sandbox).
    CannotCreate(PathBuf, std::io::Error),
    Parse(PathBuf, toml::de::Error),
    Env(String),
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Self::CannotCreate(p, e) => write!(
                f,
                "no config at {0} and cannot create one ({e}); write it with: \
                 shelfd --print-config > {0}",
                p.display()
            ),
            Self::Parse(p, e) => write!(f, "invalid config {}: {e}", p.display()),
            Self::Env(msg) => write!(f, "invalid environment override: {msg}"),
            Self::Invalid(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Result of [`load`]: the config plus whether a demo file was just written.
pub struct Loaded {
    pub config: Config,
    pub path: PathBuf,
    pub created: bool,
}

/// Load the config from `path`, writing the demo config first if it is missing,
/// then apply environment overrides and validate.
pub fn load(path: &Path, env: impl Fn(&str) -> Option<String>) -> Result<Loaded, ConfigError> {
    let created = if path.exists() {
        false
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ConfigError::CannotCreate(path.into(), e))?;
        }
        std::fs::write(path, DEMO_CONFIG).map_err(|e| ConfigError::CannotCreate(path.into(), e))?;
        true
    };
    let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Io(path.into(), e))?;
    let mut config = Config::parse(&text).map_err(|e| ConfigError::Parse(path.into(), e))?;
    config.apply_env(&env)?;
    config.finalize(&env)?;
    Ok(Loaded {
        config,
        path: path.into(),
        created,
    })
}

/// Where to look for the config file when `--config` is not given.
pub fn default_config_path(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(p) = env("SHELFD_CONFIG").filter(|s| !s.is_empty()) {
        return p.into();
    }
    xdg_dir(&env, "XDG_CONFIG_HOME", ".config")
        .join("shelfd")
        .join("config.toml")
}

fn xdg_dir(env: &impl Fn(&str) -> Option<String>, var: &str, fallback: &str) -> PathBuf {
    match env(var).filter(|s| !s.is_empty()) {
        Some(p) => p.into(),
        None => PathBuf::from(env("HOME").unwrap_or_else(|| ".".into())).join(fallback),
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// Apply `SHELFD_*` overrides on top of the file values.
    pub fn apply_env(&mut self, env: &impl Fn(&str) -> Option<String>) -> Result<(), ConfigError> {
        fn parsed<T: std::str::FromStr>(key: &str, v: &str) -> Result<T, ConfigError> {
            v.trim()
                .parse()
                .map_err(|_| ConfigError::Env(format!("{key}={v:?}")))
        }
        if let Some(v) = env("SHELFD_HOST") {
            self.server.host = v;
        }
        if let Some(v) = env("SHELFD_PORT") {
            self.server.port = parsed("SHELFD_PORT", &v)?;
        }
        if let Some(v) = env("SHELFD_DATA_DIR") {
            self.storage.data_dir = Some(v.into());
        }
        if let Some(v) = env("SHELFD_SCAN_INTERVAL_MINUTES") {
            self.scan.interval_minutes = parsed("SHELFD_SCAN_INTERVAL_MINUTES", &v)?;
        }
        if let Some(v) = env("SHELFD_SCAN_ON_STARTUP") {
            self.scan.on_startup = parsed("SHELFD_SCAN_ON_STARTUP", &v)?;
        }
        if let Some(v) = env("SHELFD_LIBRARIES") {
            self.libraries = parse_libraries_env(&v)?;
        }
        Ok(())
    }

    /// Fill in derived defaults and validate.
    pub fn finalize(&mut self, env: &impl Fn(&str) -> Option<String>) -> Result<(), ConfigError> {
        if self.storage.data_dir.is_none() {
            self.storage.data_dir =
                Some(xdg_dir(env, "XDG_DATA_HOME", ".local/share").join("shelfd"));
        }
        self.validate()
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |m: String| Err(ConfigError::Invalid(m));
        if self.server.port == 0 {
            return invalid("server.port must be non-zero".into());
        }
        if self.server.host.trim().is_empty() {
            return invalid("server.host must not be empty".into());
        }
        if let Some(d) = &self.storage.data_dir
            && !d.is_absolute()
        {
            return invalid(format!(
                "storage.data_dir must be absolute: {}",
                d.display()
            ));
        }
        for (i, lib) in self.libraries.iter().enumerate() {
            if lib.name.trim().is_empty() {
                return invalid(format!("library #{} has an empty name", i + 1));
            }
            if !lib.path.is_absolute() {
                return invalid(format!(
                    "library {:?}: path must be absolute: {}",
                    lib.name,
                    lib.path.display()
                ));
            }
            if lib.path.to_str().is_none() {
                return invalid(format!(
                    "library {:?}: path must be valid UTF-8: {}",
                    lib.name,
                    lib.path.display()
                ));
            }
            for other in &self.libraries[..i] {
                if other.name.eq_ignore_ascii_case(&lib.name) {
                    return invalid(format!("duplicate library name {:?}", lib.name));
                }
                if other.path == lib.path {
                    return invalid(format!("duplicate library path {}", lib.path.display()));
                }
            }
        }
        Ok(())
    }

    pub fn data_dir(&self) -> &Path {
        self.storage.data_dir.as_deref().expect("config finalized")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.data_dir().join("cache")
    }
}

/// `"Manga=/srv/manga;Comics=/srv/comics"`. A bare path takes its folder name as the name.
fn parse_libraries_env(v: &str) -> Result<Vec<LibraryConfig>, ConfigError> {
    v.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|entry| {
            let (name, path) = match entry.split_once('=') {
                Some((n, p)) => (n.trim().to_string(), PathBuf::from(p.trim())),
                None => {
                    let path = PathBuf::from(entry);
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .ok_or_else(|| {
                            ConfigError::Env(format!("SHELFD_LIBRARIES entry {entry:?}"))
                        })?;
                    (name, path)
                }
            };
            Ok(LibraryConfig { name, path })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn demo_config_parses_to_defaults() {
        let cfg = Config::parse(DEMO_CONFIG).unwrap();
        assert_eq!(cfg.server, ServerConfig::default());
        assert_eq!(cfg.storage, StorageConfig::default());
        assert_eq!(cfg.scan, ScanConfig::default());
        assert!(cfg.libraries.is_empty());
    }

    #[test]
    fn empty_file_uses_defaults() {
        let mut cfg = Config::parse("").unwrap();
        cfg.finalize(&env_of(&[("HOME", "/home/u")])).unwrap();
        assert_eq!(cfg.server.port, DEFAULT_PORT);
        assert_eq!(cfg.data_dir(), Path::new("/home/u/.local/share/shelfd"));
        assert_eq!(
            cfg.cache_dir(),
            Path::new("/home/u/.local/share/shelfd/cache")
        );
    }

    #[test]
    fn parses_multiple_libraries() {
        let cfg = Config::parse(
            r#"
            [[library]]
            name = "Manga"
            path = "/srv/manga"
            [[library]]
            name = "Comics"
            path = "/srv/comics"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.libraries.len(), 2);
        assert_eq!(cfg.libraries[1].name, "Comics");
        assert_eq!(cfg.libraries[1].path, Path::new("/srv/comics"));
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(Config::parse("[server]\nprot = 1\n").is_err());
        // A removed setting is an error too, rather than silently ignored.
        assert!(Config::parse("[storage]\npage_cache_max_gb = 10\n").is_err());
    }

    #[test]
    fn env_overrides_file_values() {
        let mut cfg = Config::parse("[server]\nport = 1000\n").unwrap();
        let env = env_of(&[
            ("SHELFD_PORT", "9000"),
            ("SHELFD_HOST", "127.0.0.1"),
            ("SHELFD_DATA_DIR", "/var/lib/shelfd"),
            ("SHELFD_SCAN_INTERVAL_MINUTES", "0"),
            ("SHELFD_SCAN_ON_STARTUP", "false"),
            ("SHELFD_LIBRARIES", "Manga=/srv/manga; /srv/Comics ;"),
        ]);
        cfg.apply_env(&env).unwrap();
        cfg.finalize(&env).unwrap();
        assert_eq!(cfg.server.port, 9000);
        assert_eq!(cfg.server.host, "127.0.0.1");
        assert_eq!(cfg.data_dir(), Path::new("/var/lib/shelfd"));
        assert_eq!(cfg.scan.interval_minutes, 0);
        assert!(!cfg.scan.on_startup);
        assert_eq!(
            cfg.libraries,
            vec![
                LibraryConfig {
                    name: "Manga".into(),
                    path: "/srv/manga".into()
                },
                LibraryConfig {
                    name: "Comics".into(),
                    path: "/srv/Comics".into()
                },
            ]
        );
    }

    #[test]
    fn bad_env_value_is_an_error() {
        let mut cfg = Config::parse("").unwrap();
        assert!(matches!(
            cfg.apply_env(&env_of(&[("SHELFD_PORT", "abc")])),
            Err(ConfigError::Env(_))
        ));
    }

    #[test]
    fn validation_errors() {
        let env = env_of(&[("HOME", "/h")]);
        for bad in [
            "[server]\nport = 0\n",
            "[storage]\ndata_dir = \"relative\"\n",
            "[[library]]\nname = \"A\"\npath = \"rel/path\"\n",
            "[[library]]\nname = \" \"\npath = \"/a\"\n",
            "[[library]]\nname = \"A\"\npath = \"/a\"\n[[library]]\nname = \"a\"\npath = \"/b\"\n",
            "[[library]]\nname = \"A\"\npath = \"/a\"\n[[library]]\nname = \"B\"\npath = \"/a\"\n",
        ] {
            let mut cfg = Config::parse(bad).unwrap();
            assert!(cfg.finalize(&env).is_err(), "should reject: {bad}");
        }
    }

    #[test]
    fn default_path_resolution() {
        assert_eq!(
            default_config_path(env_of(&[("SHELFD_CONFIG", "/etc/shelfd/config.toml")])),
            Path::new("/etc/shelfd/config.toml")
        );
        assert_eq!(
            default_config_path(env_of(&[("XDG_CONFIG_HOME", "/x")])),
            Path::new("/x/shelfd/config.toml")
        );
        assert_eq!(
            default_config_path(env_of(&[("HOME", "/home/u")])),
            Path::new("/home/u/.config/shelfd/config.toml")
        );
    }

    #[test]
    fn load_writes_demo_config_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");
        let env = env_of(&[("HOME", "/h")]);
        let loaded = load(&path, &env).unwrap();
        assert!(loaded.created);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEMO_CONFIG);
        // Second load reads the existing file and does not rewrite it.
        std::fs::write(&path, "[server]\nport = 1234\n").unwrap();
        let loaded = load(&path, &env).unwrap();
        assert!(!loaded.created);
        assert_eq!(loaded.config.server.port, 1234);
    }

    #[test]
    fn missing_config_in_unwritable_dir_says_how_to_create_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let path = dir.path().join("config.toml");
        let result = load(&path, env_of(&[("HOME", "/h")]));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        if std::fs::exists(&path).unwrap() {
            return; // running as root: permissions don't apply
        }
        let msg = result
            .err()
            .expect("cannot write the demo config")
            .to_string();
        assert!(msg.contains("shelfd --print-config >"), "{msg}");
    }
}
