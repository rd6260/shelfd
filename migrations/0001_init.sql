-- shelfd initial schema. All timestamps are unix epoch milliseconds.

CREATE TABLE users (
    id            INTEGER PRIMARY KEY,
    username      TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    pin_hash      TEXT    NOT NULL,                 -- argon2id of the 4-digit PIN
    is_admin      INTEGER NOT NULL DEFAULT 0 CHECK (is_admin IN (0, 1)),
    token_version INTEGER NOT NULL DEFAULT 0,       -- bump to revoke all of a user's tokens
    created_at    INTEGER NOT NULL
) STRICT;

-- Mirrors the [[library]] blocks in the config, keyed by name so a library
-- can move to a new root path without losing its series, items or progress.
CREATE TABLE libraries (
    id           INTEGER PRIMARY KEY,
    name         TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    root_path    TEXT    NOT NULL,
    last_scan_at INTEGER,
    removed_at   INTEGER                            -- no longer in config: hidden, data kept
) STRICT;

-- One series per direct child folder of a library root.
CREATE TABLE series (
    id                INTEGER PRIMARY KEY,
    library_id        INTEGER NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
    folder_name       TEXT    NOT NULL,             -- identity within the library
    name              TEXT    NOT NULL,             -- display name
    sort_name         TEXT    NOT NULL,             -- lowercased, digit runs zero-padded
    reading_direction TEXT    CHECK (reading_direction IN ('ltr', 'rtl')),  -- from metadata
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    missing_since     INTEGER,                      -- folder gone; kept so progress survives
    UNIQUE (library_id, folder_name)
) STRICT;

CREATE INDEX series_library_sort ON series (library_id, sort_name);

-- A readable unit: an archive file or a folder of images, anywhere inside a series folder.
CREATE TABLE items (
    id            INTEGER PRIMARY KEY,
    series_id     INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    rel_path      TEXT    NOT NULL,                 -- relative to the library root
    format        TEXT    NOT NULL,                 -- 'cbz' | 'imgdir' | later 'epub', 'pdf', ...
    reading_mode  TEXT    NOT NULL CHECK (reading_mode IN ('paged', 'reflowable')),
    size_bytes    INTEGER NOT NULL,                 -- change detection: path + size + mtime
    mtime         INTEGER NOT NULL,
    title         TEXT    NOT NULL,
    kind          TEXT    NOT NULL CHECK (kind IN ('chapter', 'volume', 'special', 'other')),
    volume        REAL,
    chapter_start REAL,
    chapter_end   REAL,                             -- set for ranges like "Ch 001-007"
    group_label   TEXT,                             -- containing subfolder, e.g. "Volume 001"
    sort_key      TEXT    NOT NULL,                 -- reading order within the series
    page_count    INTEGER,                          -- paged mode; NULL if not known yet
    meta_json     TEXT,                             -- format-specific extras (ComicInfo, ...)
    added_at      INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    missing_since INTEGER,
    UNIQUE (series_id, rel_path)
) STRICT;

CREATE INDEX items_series_sort ON items (series_id, sort_key);

-- Page index for paged items. Filled at scan time; width/height filled on extraction.
CREATE TABLE pages (
    item_id    INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    idx        INTEGER NOT NULL,                    -- 0-based reading order
    entry_name TEXT    NOT NULL,                    -- path inside the archive / file name
    mime       TEXT    NOT NULL,
    size_bytes INTEGER,
    width      INTEGER,
    height     INTEGER,
    PRIMARY KEY (item_id, idx)
) STRICT, WITHOUT ROWID;

-- Items whose pages are extracted on disk; evicted least-recently-opened first.
CREATE TABLE page_cache (
    item_id        INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
    bytes          INTEGER NOT NULL,
    source_size    INTEGER NOT NULL,                -- stale if the source file changed
    source_mtime   INTEGER NOT NULL,
    extracted_at   INTEGER NOT NULL,
    last_access_at INTEGER NOT NULL
) STRICT;

CREATE INDEX page_cache_lru ON page_cache (last_access_at);

-- Reading progress per user and item. Last write wins on updated_at (client clock).
CREATE TABLE progress (
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    item_id    INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    page       INTEGER,                             -- paged mode, 0-based
    locator    TEXT,                                -- reflowable mode (future): JSON locator
    percent    REAL    NOT NULL DEFAULT 0 CHECK (percent BETWEEN 0 AND 1),
    completed  INTEGER NOT NULL DEFAULT 0 CHECK (completed IN (0, 1)),
    updated_at INTEGER NOT NULL,
    device     TEXT,
    PRIMARY KEY (user_id, item_id)
) STRICT;

CREATE INDEX progress_user_updated ON progress (user_id, updated_at);

-- Per-user reader settings for a series, synced across devices.
CREATE TABLE series_prefs (
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    series_id   INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
    direction   TEXT    CHECK (direction IN ('ltr', 'rtl')),
    reader_mode TEXT    CHECK (reader_mode IN ('paged', 'webtoon')),
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (user_id, series_id)
) STRICT;
