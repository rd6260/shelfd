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

## Formats

- **CBZ / ZIP**: pages are the images inside, in natural order by path (`2.jpg` before `10.jpg`).
- **Image folders**: a folder with images directly inside is one item.
- `ComicInfo.xml` (in the archive root or the folder) supplies title, series, volume, number,
  writers and reading direction (`<Manga>YesAndRightToLeft</Manga>` means RTL).
- Page images: JPEG, PNG, WebP, GIF, BMP. AVIF and JPEG XL pages are skipped (the app cannot
  display them). Hidden files, `__MACOSX/` and non-image entries are ignored.
- Not yet: CBR/RAR, EPUB, PDF.

## API

JSON under `/api/v1`. Errors look like `{"error": {"code": "not_found", "message": "..."}}`.
Authenticated routes take `Authorization: Bearer <token>`.

| Route | Auth | |
|---|---|---|
| `GET /health` | none | `{status, version, needs_setup}` |
| `POST /auth/setup` | none | `{username, pin}` creates the first account as admin; only while no users exist |
| `POST /auth/login` | none | `{username, pin}` returns `{token, expires_at, user}` |
| `GET /auth/me` | user | |
| `PUT /auth/pin` | user | `{current_pin, new_pin}` revokes all your tokens, returns a fresh session |
| `GET /admin/users` | admin | |
| `POST /admin/users` | admin | `{username, pin, is_admin?}` |
| `DELETE /admin/users/{id}` | admin | not yourself |
| `PUT /admin/users/{id}/pin` | admin | `{pin}` signs that user out everywhere |

PINs are exactly 4 digits, stored as argon2id hashes. Tokens are HS256, valid 90 days,
signed with a random key generated into `<data_dir>/jwt.key`. Failed logins are throttled:
5 failures lock a username for 1 minute, doubling per further 5 up to 1 hour; one client IP
gets 30 failures per 15 minutes. The counters are in memory and reset on restart.
