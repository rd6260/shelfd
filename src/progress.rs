//! Reading progress (per user, per item) and per-series reader preferences.
//!
//! Progress is last-write-wins on the client's `updated_at`: a write older
//! than (or as old as) the stored one is not applied, and the caller gets the
//! stored copy back to catch up. The comparison happens inside one SQLite
//! upsert, so concurrent writers cannot both win. Clearing progress writes a
//! reset row (not a delete), so an older write from another device cannot
//! resurrect it.

use serde::{Deserialize, Serialize};

use crate::db::{Db, now_ms};
use crate::error::{AppError, AppResult};

/// Client timestamps further ahead than this are clamped to server time, so
/// a device with a wrong clock cannot win every future conflict.
pub const MAX_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;
pub const DEVICE_MAX_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Progress {
    pub item_id: i64,
    /// 0-based page for paged items; `null` when not started (or reset).
    pub page: Option<i64>,
    /// Reflowable items (EPUB, later): an opaque client locator.
    pub locator: Option<serde_json::Value>,
    /// 0..1.
    pub percent: f64,
    pub completed: bool,
    pub updated_at: i64,
    pub device: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgressInput {
    pub page: Option<i64>,
    pub locator: Option<serde_json::Value>,
    /// Only for reflowable items; paged items derive it from `page`.
    pub percent: Option<f64>,
    /// Defaults to "on the last page" for paged items.
    pub completed: Option<bool>,
    /// Client time of the change, unix ms.
    pub updated_at: i64,
    pub device: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PutResult {
    /// False if the server already had a newer (or equally new) write.
    pub applied: bool,
    pub progress: Progress,
}

struct Row {
    item_id: i64,
    page: Option<i64>,
    locator: Option<String>,
    percent: f64,
    completed: bool,
    updated_at: i64,
    device: Option<String>,
}

impl From<Row> for Progress {
    fn from(r: Row) -> Self {
        Progress {
            item_id: r.item_id,
            page: r.page,
            locator: r
                .locator
                .as_deref()
                .and_then(|l| serde_json::from_str(l).ok()),
            percent: r.percent,
            completed: r.completed,
            updated_at: r.updated_at,
            device: r.device,
        }
    }
}

/// What progress validation needs to know about an item.
struct ItemInfo {
    page_count: Option<i64>,
    reading_mode: String,
}

async fn item_info(db: &Db, item_id: i64) -> AppResult<ItemInfo> {
    sqlx::query_as!(
        ItemInfo,
        "SELECT i.page_count, i.reading_mode FROM items i
         JOIN series s ON s.id = i.series_id AND s.missing_since IS NULL
         JOIN libraries l ON l.id = s.library_id AND l.removed_at IS NULL
         WHERE i.id = ? AND i.missing_since IS NULL",
        item_id
    )
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::not_found("no such item"))
}

pub async fn get(db: &Db, user_id: i64, item_id: i64) -> AppResult<Option<Progress>> {
    item_info(db, item_id).await?;
    Ok(sqlx::query_as!(
        Row,
        r#"SELECT item_id, page, locator, percent, completed AS "completed: bool", updated_at, device
           FROM progress WHERE user_id = ? AND item_id = ?"#,
        user_id,
        item_id
    )
    .fetch_optional(db)
    .await?
    .map(Progress::from))
}

fn clamp_timestamp(updated_at: i64) -> AppResult<i64> {
    if updated_at <= 0 {
        return Err(AppError::BadRequest(
            "updated_at must be a positive unix ms timestamp".into(),
        ));
    }
    let now = now_ms();
    Ok(if updated_at > now + MAX_CLOCK_SKEW_MS {
        now
    } else {
        updated_at
    })
}

pub async fn put(
    db: &Db,
    user_id: i64,
    item_id: i64,
    input: ProgressInput,
) -> AppResult<PutResult> {
    let info = item_info(db, item_id).await?;
    let updated_at = clamp_timestamp(input.updated_at)?;
    let device = match input.device.as_deref().map(str::trim) {
        Some(d) if d.chars().count() > DEVICE_MAX_LEN => {
            return Err(AppError::BadRequest(format!(
                "device must be at most {DEVICE_MAX_LEN} characters"
            )));
        }
        Some("") | None => None,
        Some(d) => Some(d.to_string()),
    };

    let (page, locator, percent, completed) = if info.reading_mode == "paged" {
        let count = info.page_count.unwrap_or(0);
        let page = input
            .page
            .ok_or_else(|| AppError::BadRequest("page is required for paged items".into()))?;
        if !(0..count).contains(&page) {
            return Err(AppError::BadRequest(format!(
                "page must be between 0 and {}",
                count - 1
            )));
        }
        let completed = input.completed.unwrap_or(page == count - 1);
        let percent = if completed {
            1.0
        } else {
            (page + 1) as f64 / count as f64
        };
        (Some(page), None, percent, completed)
    } else {
        let locator = input.locator.ok_or_else(|| {
            AppError::BadRequest("locator is required for reflowable items".into())
        })?;
        let percent = input.percent.unwrap_or(0.0);
        if !(0.0..=1.0).contains(&percent) {
            return Err(AppError::BadRequest(
                "percent must be between 0 and 1".into(),
            ));
        }
        let completed = input.completed.unwrap_or(false);
        (
            None,
            Some(locator.to_string()),
            if completed { 1.0 } else { percent },
            completed,
        )
    };

    let applied = sqlx::query!(
        "INSERT INTO progress
            (user_id, item_id, page, locator, percent, completed, updated_at, device, sync_seq)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, (SELECT COALESCE(MAX(sync_seq), 0) + 1 FROM progress))
         ON CONFLICT (user_id, item_id) DO UPDATE SET
            page = excluded.page, locator = excluded.locator, percent = excluded.percent,
            completed = excluded.completed, updated_at = excluded.updated_at,
            device = excluded.device, sync_seq = excluded.sync_seq
         WHERE excluded.updated_at > progress.updated_at",
        user_id,
        item_id,
        page,
        locator,
        percent,
        completed,
        updated_at,
        device
    )
    .execute(db)
    .await?
    .rows_affected()
        > 0;

    let progress = get(db, user_id, item_id)
        .await?
        .expect("row exists after upsert");
    Ok(PutResult { applied, progress })
}

/// Mark an item unread: a reset row stamped now (or just after the stored
/// write, if that is in the future), so it wins over anything older.
pub async fn reset(db: &Db, user_id: i64, item_id: i64) -> AppResult<Progress> {
    item_info(db, item_id).await?;
    let now = now_ms();
    sqlx::query!(
        "INSERT INTO progress
            (user_id, item_id, page, locator, percent, completed, updated_at, device, sync_seq)
         VALUES (?1, ?2, NULL, NULL, 0, 0, ?3, NULL, (SELECT COALESCE(MAX(sync_seq), 0) + 1 FROM progress))
         ON CONFLICT (user_id, item_id) DO UPDATE SET
            page = NULL, locator = NULL, percent = 0, completed = 0, device = NULL,
            updated_at = MAX(?3, progress.updated_at + 1), sync_seq = excluded.sync_seq",
        user_id,
        item_id,
        now
    )
    .execute(db)
    .await?;
    Ok(get(db, user_id, item_id)
        .await?
        .expect("row exists after upsert"))
}

#[derive(Debug, Serialize)]
pub struct ProgressSince {
    /// Opaque: pass as the next `since` to get only what changed after this.
    pub cursor: i64,
    pub progress: Vec<Progress>,
}

/// Every progress row of the user changed on the server after `cursor`, in
/// the order the server applied them. "Changed" means when the server
/// stored it, not the client's `updated_at`: a late upload of old reading
/// is still a change other devices must see.
pub async fn since(db: &Db, user_id: i64, cursor: i64) -> AppResult<ProgressSince> {
    let rows = sqlx::query!(
        r#"SELECT item_id, page, locator, percent, completed AS "completed: bool", updated_at,
                  device, sync_seq
           FROM progress WHERE user_id = ? AND sync_seq > ? ORDER BY sync_seq, item_id"#,
        user_id,
        cursor
    )
    .fetch_all(db)
    .await?;
    let next = rows.iter().map(|r| r.sync_seq).max().unwrap_or(cursor);
    let progress = rows
        .into_iter()
        .map(|r| {
            Progress::from(Row {
                item_id: r.item_id,
                page: r.page,
                locator: r.locator,
                percent: r.percent,
                completed: r.completed,
                updated_at: r.updated_at,
                device: r.device,
            })
        })
        .collect();
    Ok(ProgressSince {
        cursor: next,
        progress,
    })
}

async fn ensure_series(db: &Db, series_id: i64) -> AppResult<()> {
    sqlx::query_scalar!(
        "SELECT s.id FROM series s
         JOIN libraries l ON l.id = s.library_id AND l.removed_at IS NULL
         WHERE s.id = ? AND s.missing_since IS NULL",
        series_id
    )
    .fetch_optional(db)
    .await?
    .map(|_| ())
    .ok_or_else(|| AppError::not_found("no such series"))
}

/// Mark every present item of a series read (last page, completed) or
/// unread (reset). Stamped now, so it wins over older writes; returns how
/// many items changed.
pub async fn mark_series(db: &Db, user_id: i64, series_id: i64, read: bool) -> AppResult<u64> {
    ensure_series(db, series_id).await?;
    let now = now_ms();
    let result = if read {
        sqlx::query!(
            "INSERT INTO progress
                (user_id, item_id, page, locator, percent, completed, updated_at, device, sync_seq)
             SELECT ?1, i.id, CASE WHEN i.reading_mode = 'paged' THEN MAX(COALESCE(i.page_count, 1) - 1, 0) END,
                    NULL, 1, 1, ?3, NULL, (SELECT COALESCE(MAX(sync_seq), 0) + 1 FROM progress)
             FROM items i WHERE i.series_id = ?2 AND i.missing_since IS NULL
             ON CONFLICT (user_id, item_id) DO UPDATE SET
                page = excluded.page, locator = NULL, percent = 1, completed = 1,
                updated_at = excluded.updated_at, device = NULL, sync_seq = excluded.sync_seq
             WHERE progress.completed = 0 AND excluded.updated_at > progress.updated_at",
            user_id,
            series_id,
            now
        )
        .execute(db)
        .await?
    } else {
        sqlx::query!(
            "UPDATE progress SET page = NULL, locator = NULL, percent = 0, completed = 0,
                device = NULL, updated_at = MAX(?3, updated_at + 1), sync_seq = (SELECT COALESCE(MAX(sync_seq), 0) + 1 FROM progress)
             WHERE user_id = ?1 AND (page IS NOT NULL OR locator IS NOT NULL OR percent > 0 OR completed = 1)
               AND item_id IN (SELECT id FROM items WHERE series_id = ?2 AND missing_since IS NULL)",
            user_id,
            series_id,
            now
        )
        .execute(db)
        .await?
    };
    Ok(result.rows_affected())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesPrefs {
    /// `ltr` / `rtl`; `null` = the series' metadata, then the app default.
    pub direction: Option<String>,
    /// `paged` / `webtoon`; `null` = the app default.
    pub reader_mode: Option<String>,
}

pub async fn get_prefs(db: &Db, user_id: i64, series_id: i64) -> AppResult<SeriesPrefs> {
    ensure_series(db, series_id).await?;
    Ok(sqlx::query_as!(
        SeriesPrefs,
        "SELECT direction, reader_mode FROM series_prefs WHERE user_id = ? AND series_id = ?",
        user_id,
        series_id
    )
    .fetch_optional(db)
    .await?
    .unwrap_or(SeriesPrefs {
        direction: None,
        reader_mode: None,
    }))
}

pub async fn put_prefs(
    db: &Db,
    user_id: i64,
    series_id: i64,
    prefs: SeriesPrefs,
) -> AppResult<SeriesPrefs> {
    ensure_series(db, series_id).await?;
    if prefs
        .direction
        .as_deref()
        .is_some_and(|d| !matches!(d, "ltr" | "rtl"))
    {
        return Err(AppError::BadRequest(
            "direction must be ltr, rtl or null".into(),
        ));
    }
    if prefs
        .reader_mode
        .as_deref()
        .is_some_and(|m| !matches!(m, "paged" | "webtoon"))
    {
        return Err(AppError::BadRequest(
            "reader_mode must be paged, webtoon or null".into(),
        ));
    }
    let now = now_ms();
    sqlx::query!(
        "INSERT INTO series_prefs (user_id, series_id, direction, reader_mode, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (user_id, series_id) DO UPDATE SET
            direction = excluded.direction, reader_mode = excluded.reader_mode,
            updated_at = excluded.updated_at",
        user_id,
        series_id,
        prefs.direction,
        prefs.reader_mode,
        now
    )
    .execute(db)
    .await?;
    get_prefs(db, user_id, series_id).await
}
