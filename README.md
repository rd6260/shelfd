# shelfd

Self-hosted reading server for a personal manga, comic and ebook library.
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
shelfd --print-config          # the commented demo config
```

On first run a commented demo config is written to the config path. Add one
`[[library]]` block per root folder (each direct child folder is a series, and so is each book file directly in it) and restart.

Every setting can be overridden with `SHELFD_*` environment variables, see the demo config.
Data lives in `storage.data_dir` (default `~/.local/share/shelfd`): the SQLite
database `shelfd.db`, the token signing key `jwt.key` and `cache/thumbs/` (cover thumbnails).
Pages are never extracted: they are read straight from the archive on demand.

## Running as a service

Build on the machine that runs it (the binary links only to the system libc; SQLite is
compiled in). The Makefile does every step below; run it as your own user, it calls sudo
when it needs to:

```sh
make install              # build, install, create the user, config and service, start it
make update               # rebuild from this checkout, reinstall, restart
make uninstall            # remove service and binary; keeps config and data
make uninstall PURGE=1    # also delete /etc/shelfd, /var/lib/shelfd and the user
```

After `make install` on a new machine, add your `[[library]]` blocks with
`sudoedit /etc/shelfd/config.toml` and `sudo systemctl restart shelfd`. The same steps by hand:

```sh
cargo build --release
sudo install -m755 target/release/shelfd /usr/local/bin/shelfd
sudo useradd --system --no-create-home --shell /usr/sbin/nologin shelfd

sudo install -d /etc/shelfd
shelfd --print-config | sudo tee /etc/shelfd/config.toml >/dev/null
sudoedit /etc/shelfd/config.toml          # add your [[library]] blocks

sudo install -m644 deploy/shelfd.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now shelfd
journalctl -u shelfd -f
```

- Data goes to `/var/lib/shelfd` (created by systemd, private to the `shelfd` user).
- The service sees the whole filesystem read-only, so the `shelfd` user only needs **read**
  access to your library folders, e.g. `sudo setfacl -R -m u:shelfd:rX /srv/manga` plus
  `-d -m u:shelfd:rX` for files added later, or a shared group. Libraries under `/home`
  work (`ProtectHome=read-only`); if none live there, set `ProtectHome=yes`.
- After changing the config: `sudo systemctl restart shelfd`.
- To update: `make update` (rebuild, `install` the binary again, restart). Migrations run on startup.
- Backup: `/var/lib/shelfd/shelfd.db` (with the service stopped, or
  `sqlite3 shelfd.db ".backup copy.db"` while running) and `jwt.key`. Without `jwt.key`
  everyone just logs in again. `cache/` can be deleted at any time.

The app talks plain HTTP, so expose the port only on your LAN or tailnet
(e.g. `host = "100.x.y.z"`, the machine's Tailscale address, to listen on the tailnet only).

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

Items can sit at any depth inside a series folder. A file directly in a library root is a
series of its own, named after the book's title (from its metadata, else the file name):
handy for standalone books, e.g. `Books/Atonement.epub`. For books in a series, use a folder
as for comics: `Books/Mistborn/Mistborn 1.epub`. Volume, chapter (also ranges like `Ch 001-007`) and specials are read from file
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
- **EPUB** (2 and 3): reflowable. Title, authors, description, series and series index
  (Calibre's `calibre:series`/`series_index`, or EPUB 3 `belongs-to-collection`; the index
  counts as the volume) and `page-progression-direction` come from the OPF; the file name
  still wins for numbering. The table of contents comes from the nav document, else the NCX.
  The cover is the declared cover image, else the first image of the first section.
  DRM-protected books are reported as errors; obfuscated fonts are fine.
- Not yet: CBR/RAR, PDF, MOBI/AZW3.

### How EPUBs are served

The app does not get HTML: each section (spine document) is converted to a flat list of
simple blocks that the app lays out with its own fonts and theme. Structure and emphasis are
kept, the book's stylesheets are not (only inline `style` bold/italic/underline/strike,
alignment and `display:none` are read).

```json
{"index": 1, "blocks_version": 1, "blocks": [
  {"type": "heading", "level": 1, "spans": [{"text": "Chapter One"}], "ids": ["ch1"]},
  {"type": "paragraph", "spans": [
    {"text": "It was a "}, {"text": "dark", "italic": true}, {"text": " night."},
    {"text": "1", "sup": true, "link": {"section": 3, "anchor": "n1"}}]},
  {"type": "image", "url": "/api/v1/items/7/resources/OEBPS/Images/fig.jpg?v=...",
   "width": 40, "height": 30, "alt": "A figure"}
]}
```

- `type`: `paragraph`, `heading` (`level` 1-6), `list_item` (`marker` like `•` or `3.`),
  `preformatted` (whitespace significant), `image`, `rule`.
- Optional on any block: `quote` (blockquote depth), `indent` (list depth), `align`
  (`center`/`right`), `ids` (element ids at or inside the block, for links and the TOC).
- Spans: `text` (`\n` is a line break) with optional `bold`, `italic`, `underline`, `strike`,
  `code`, `sup`, `sub`, and `link`: `{section, anchor?}` inside the book or `{url}` outside.
- Ruby annotations (`<rt>`), scripts, SVG text and remote images are dropped; SVG/AVIF/JXL
  images are left out. Images are served only if they are an image type the app can show.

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
| `GET /series` | user | `?library_id=&q=&sort=name\|added\|updated\|read&offset=&limit=` (`q` searches names and authors, up to 200 characters) (limit 1-500, default 100; `read` is your most recently read first, then the rest by name); `{total, offset, limit, series: [...]}` with item/unread counts, cover URL, `authors` (up to 3, from the files' metadata), `last_read_at`, and for a single-book series `book_percent` (0-1) |
| `GET /series/{id}` | user | series, its `authors` and `summary`, your reader prefs, and its items in reading order with your progress |
| `GET /reading` | user | `?library_id=&limit=` (1-50, default 10); `{continue_reading, up_next}`, each `[{series: {id, library_id, name, authors, cover_url}, item, last_read_at}]`, one per series, most recently read first. A series lands in `continue_reading` when the item you touched last is unfinished (that item), in `up_next` when it was finished (the first unread item after the furthest one read); finished series are left out |
| `GET /items/{id}` | user | item detail: pages with `width`/`height` (read once, on first open) and `url`, progress, authors, `prev_item_id`/`next_item_id`. Reflowable items (`reading_mode: "reflowable"`, `page_count: null`) list `sections` (`{index, title?, linear, size_bytes, url}`), a nested `toc` (`{title, section?, anchor?, children?}`) and `blocks_version` instead of pages |
| `GET /items/{id}/pages/{n}` | user | page image, read straight from the archive; use the `url` listed in item detail (versioned, cacheable for a year). 409 if the file changed since the last scan (a rescan is started) |
| `GET /items/{id}/sections/{n}` | user | reflowable items: section `n` as blocks (see above); use the `url` in item detail (versioned, also by `blocks_version`). 409 as for pages |
| `GET /items/{id}/resources/{path}` | user | an image inside a book, by archive path; image blocks list the URL (versioned) |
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

Reflowable items send `{locator, percent, completed?, updated_at, device?}` instead of
`page`: `locator` is any JSON the client chooses and is stored as is; `percent` (0-1) is the
client's (a whole-book figure can weight sections by `size_bytes`). The suggested locator is
`{"section": n, "block": b, "offset": c, "blocks_version": v}`, `offset` counting characters
into the block's concatenated span text. Block indexes only hold within one `blocks_version`;
fall back to the section start (or `percent`) when it differs.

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
