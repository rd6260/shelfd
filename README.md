# shelfd

Self-hosted reading server for a personal manga/comic (and later ebook) library.
Companion app: **Shelf** (separate repo).

## Build

```sh
cargo build --release          # binary at target/release/shelfd
cargo test
```

Builds need no database: SQL queries are checked at compile time against the
committed `.sqlx/` metadata. After changing a migration or a `query!` macro, regenerate it:

```sh
cargo install sqlx-cli --no-default-features --features sqlite   # once
./scripts/sqlx-prepare.sh
```

Migrations live in `migrations/` and are embedded in the binary; they run on startup.

## Run

```sh
shelfd                         # uses $SHELFD_CONFIG or ~/.config/shelfd/config.toml
shelfd --config /etc/shelfd/config.toml
```

On first run a commented demo config is written to the config path. Add one
`[[library]]` block per root folder (each direct child folder is a series) and restart.

Every setting can be overridden with `SHELFD_*` environment variables, see the demo config.
Data lives in `storage.data_dir` (default `~/.local/share/shelfd`): the SQLite
database `shelfd.db` and `cache/` (thumbnails, extracted pages).

## API

JSON under `/api/v1`. `GET /api/v1/health` returns `{"status":"ok","version":"..."}`.
