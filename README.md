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
database `shelfd.db`, the token signing key `jwt.key` and `cache/thumbs/` (cover thumbnails).
Pages are never extracted: they are read straight from the archive on demand.

## Library layout

```
Manga/                         <- a [[library]] path
├── One Piece/                 <- every direct child folder is a series
│   ├── Volume 001/
│   │   ├── One Piece - Ch 001.cbz
│   │   └── One Piece - Ch 002.cbz
│   ├── One Piece - Vol 03.cbz
│   └── Specials/
│       └── One Piece - Special 001.cbz
└── Berserk/
    └── Ch 001/                <- a folder of images is one item
        ├── 1.jpg
        └── 2.jpg
```

Items can sit at any depth inside a series folder. Files directly in a library root are
skipped. Volume, chapter (also ranges like `Ch 001-007`) and specials are read from file
and folder names (`Vol 01`, `v01`, `Ch 001`, `c001`, `#12`, `Special`, `Extra`, ...), then
from `ComicInfo.xml`. Items are ordered by volume, then chapter; chapters without a volume
come after the volumes, then specials, then anything unnumbered.

Scans run on startup and every `scan.interval_minutes`. Changes are detected by path, size
and modification time. Files that disappear are marked missing (reading progress is kept)
and restored if they come back.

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
| `GET /libraries` | user | `[{id, name, series_count, last_scan_at}]` |
| `GET /series` | user | `?library_id=&sort=name\|added\|updated&offset=&limit=` (limit 1-500, default 100); `{total, offset, limit, series: [...]}` with item/unread counts and cover URL |
| `GET /series/{id}` | user | series, your reader prefs, and its items in reading order with your progress |
| `GET /items/{id}` | user | item detail: pages with `width`/`height` (read once, on first open) and `url`, progress, authors, `prev_item_id`/`next_item_id` |
| `GET /items/{id}/pages/{n}` | user | page image, read straight from the archive; use the `url` listed in item detail (versioned, cacheable for a year). 409 if the file changed since the last scan (a rescan is started) |
| `GET /items/{id}/cover` | user | JPEG thumbnail (480 px wide); ETag, `?v=<version>` makes it cacheable for a year |
| `GET /series/{id}/cover` | user | cover of the series' first item in reading order |
| `GET /items/{id}/progress` | user | `{progress}`, `null` if never opened |
| `PUT /items/{id}/progress` | user | `{page, completed?, updated_at, device?}`; see below. Returns `{applied, progress}` |
| `DELETE /items/{id}/progress` | user | mark unread (writes a reset, see below) |
| `GET /progress?since=<cursor>` | user | `{cursor, progress: [...]}`: everything the server stored after `cursor` (omit for all), in order |
| `POST /series/{id}/read` | user | mark every item read; `{updated}` |
| `POST /series/{id}/unread` | user | mark every item unread; `{updated}` |
| `GET /series/{id}/prefs` | user | `{direction, reader_mode}`, each `null` for the default |
| `PUT /series/{id}/prefs` | user | set them: `direction` `ltr`/`rtl`/`null`, `reader_mode` `paged`/`webtoon`/`null` |
| `POST /admin/scan` | admin | start a rescan in the background (202) |
| `GET /admin/scan` | admin | `{running, started_at, finished_at, last_report}` |

### Reading progress

Progress is per user and item. `page` is 0-based; the server derives `percent`, and an item
counts as completed on its last page unless the client sends `completed: false`.

Writes are **last-write-wins on the client's `updated_at`** (unix ms, the time the page was
turned, not the time of the upload). A write not newer than the stored one is not applied:
the response has `applied: false` and the server's copy, so a device that was offline catches
up instead of overwriting newer reading done elsewhere. Timestamps more than 5 minutes in the
future are clamped to server time, so a device with a wrong clock can't win every conflict.
Marking unread stores a reset stamped now rather than deleting, so a late upload of an older
position doesn't bring it back.

To sync, a client keeps the `cursor` of its last `GET /progress` and passes it as the next
`since`. The cursor counts changes on the server, not reading time, so a device uploading
reading it did offline hours ago still reaches every other device on their next sync.

### Auth

PINs are exactly 4 digits, stored as argon2id hashes. Tokens are HS256, valid 90 days,
signed with a random key generated into `<data_dir>/jwt.key`. Failed logins are throttled:
5 failures lock a username for 1 minute, doubling per further 5 up to 1 hour; one client IP
gets 30 failures per 15 minutes. The counters are in memory and reset on restart.
