//! Read-side queries for browsing: libraries, series, items, with the
//! requesting user's progress inlined. Missing series/items and libraries
//! removed from the config are hidden everywhere.

use serde::Serialize;

use crate::db::Db;
use crate::formats::ItemMeta;
use crate::formats::reflow::{BLOCKS_VERSION, Book, SectionEntry, TocEntry};

#[derive(Debug, Serialize)]
pub struct LibraryDto {
    pub id: i64,
    pub name: String,
    pub series_count: i64,
    pub last_scan_at: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct SeriesSummary {
    pub id: i64,
    pub library_id: i64,
    pub name: String,
    pub item_count: i64,
    /// Items the user has not completed.
    pub unread_count: i64,
    /// A single book (one reflowable item): how far the user is through it,
    /// 0..1 (1 once finished). Absent for anything else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book_percent: Option<f64>,
    /// From the files' metadata; the user's own choice is in the series prefs.
    pub reading_direction: Option<String>,
    pub cover_url: Option<String>,
    pub created_at: i64,
    /// When an item was last added to the series.
    pub last_item_added_at: i64,
}

#[derive(Debug, Serialize)]
pub struct SeriesPage {
    pub total: i64,
    pub offset: i64,
    pub limit: i64,
    pub series: Vec<SeriesSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeriesSort {
    Name,
    /// Newest series first.
    Added,
    /// Series with the newest items first.
    Updated,
}

impl SeriesSort {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "name" => Self::Name,
            "added" => Self::Added,
            "updated" => Self::Updated,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Added => "added",
            Self::Updated => "updated",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ProgressDto {
    pub page: Option<i64>,
    pub locator: Option<serde_json::Value>,
    pub percent: f64,
    pub completed: bool,
    pub updated_at: i64,
}

#[derive(Debug, Serialize)]
pub struct ItemSummary {
    pub id: i64,
    pub title: String,
    pub kind: String,
    pub volume: Option<f64>,
    pub chapter_start: Option<f64>,
    pub chapter_end: Option<f64>,
    pub group_label: Option<String>,
    pub page_count: Option<i64>,
    pub format: String,
    pub reading_mode: String,
    pub cover_url: String,
    pub progress: Option<ProgressDto>,
    pub added_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Serialize)]
pub struct SeriesPrefsDto {
    pub direction: Option<String>,
    pub reader_mode: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SeriesDetail {
    pub id: i64,
    pub library_id: i64,
    pub library_name: String,
    pub name: String,
    pub reading_direction: Option<String>,
    pub prefs: SeriesPrefsDto,
    pub cover_url: Option<String>,
    pub item_count: i64,
    pub unread_count: i64,
    pub items: Vec<ItemSummary>,
}

#[derive(Debug, Serialize)]
pub struct PageDto {
    pub index: i64,
    pub mime: String,
    /// Read from the image header when the item is first opened; `null`
    /// only if the header could not be read.
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Versioned, so it can be cached for a year.
    pub url: String,
}

struct PageRow {
    index: i64,
    mime: String,
    width: Option<i64>,
    height: Option<i64>,
}

/// A section of a reflowable item, in reading order.
#[derive(Debug, Serialize)]
pub struct SectionInfo {
    pub index: usize,
    #[serde(flatten)]
    pub entry: SectionEntry,
    /// Versioned, so it can be cached for a year.
    pub url: String,
}

#[derive(Debug, Serialize)]
pub struct SeriesRef {
    pub id: i64,
    pub name: String,
    pub reading_direction: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ItemDetail {
    #[serde(flatten)]
    pub item: ItemSummary,
    pub series: SeriesRef,
    pub size_bytes: i64,
    pub authors: Vec<String>,
    pub summary: Option<String>,
    pub pages: Vec<PageDto>,
    /// Reflowable items: the reading order (empty for paged items).
    pub sections: Vec<SectionInfo>,
    /// Reflowable items: the table of contents.
    pub toc: Vec<TocEntry>,
    /// Reflowable items: the version of the block format sections are served in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocks_version: Option<u32>,
    pub prev_item_id: Option<i64>,
    pub next_item_id: Option<i64>,
}

impl ItemDetail {
    /// Fill in a reflowable item's structure, read from the file.
    pub fn set_book(&mut self, book: Book, item_version: &str) {
        let v = section_version(item_version);
        let id = self.item.id;
        self.sections = book
            .sections
            .into_iter()
            .enumerate()
            .map(|(index, entry)| SectionInfo {
                url: format!("/api/v1/items/{id}/sections/{index}?v={v}"),
                index,
                entry,
            })
            .collect();
        self.toc = book.toc;
        self.blocks_version = Some(BLOCKS_VERSION);
    }
}

/// Same format as [`super::ItemSource::version`].
fn version(mtime: i64, size: i64) -> String {
    format!("{mtime:x}{size:x}")
}

/// The `?v=` of section URLs: the file version plus the block format
/// version, so either changing gives new URLs.
pub fn section_version(item_version: &str) -> String {
    format!("{item_version}.{BLOCKS_VERSION}")
}

/// URL of a file inside a reflowable item, by its archive path.
pub fn resource_url(item_id: i64, item_version: &str, path: &str) -> String {
    format!(
        "/api/v1/items/{item_id}/resources/{}?v={item_version}",
        encode_path(path)
    )
}

/// Percent-encode a `/`-separated path for use in a URL path.
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn item_cover_url(id: i64, mtime: i64, size: i64) -> String {
    format!("/api/v1/items/{id}/cover?v={}", version(mtime, size))
}

/// The series cover is its first item's cover; the version names that item
/// too, so a different first item gets a different URL.
pub fn series_cover_version(item_id: i64, mtime: i64, size: i64) -> String {
    format!("{item_id}.{}", version(mtime, size))
}

struct ItemRow {
    id: i64,
    series_id: i64,
    title: String,
    kind: String,
    volume: Option<f64>,
    chapter_start: Option<f64>,
    chapter_end: Option<f64>,
    group_label: Option<String>,
    page_count: Option<i64>,
    format: String,
    reading_mode: String,
    size_bytes: i64,
    mtime: i64,
    meta_json: Option<String>,
    added_at: i64,
    updated_at: i64,
    p_page: Option<i64>,
    p_locator: Option<String>,
    p_percent: Option<f64>,
    p_completed: Option<bool>,
    p_updated_at: Option<i64>,
}

impl ItemRow {
    fn summary(&self) -> ItemSummary {
        let progress = match (self.p_percent, self.p_updated_at) {
            (Some(percent), Some(updated_at)) => Some(ProgressDto {
                page: self.p_page,
                locator: self
                    .p_locator
                    .as_deref()
                    .and_then(|l| serde_json::from_str(l).ok()),
                percent,
                completed: self.p_completed.unwrap_or(false),
                updated_at,
            }),
            _ => None,
        };
        ItemSummary {
            id: self.id,
            title: self.title.clone(),
            kind: self.kind.clone(),
            volume: self.volume,
            chapter_start: self.chapter_start,
            chapter_end: self.chapter_end,
            group_label: self.group_label.clone(),
            page_count: self.page_count,
            format: self.format.clone(),
            reading_mode: self.reading_mode.clone(),
            cover_url: item_cover_url(self.id, self.mtime, self.size_bytes),
            progress,
            added_at: self.added_at,
            updated_at: self.updated_at,
        }
    }
}

pub async fn libraries(db: &Db) -> sqlx::Result<Vec<LibraryDto>> {
    sqlx::query_as!(
        LibraryDto,
        r#"SELECT l.id, l.name, l.last_scan_at,
             (SELECT COUNT(*) FROM series s
              WHERE s.library_id = l.id AND s.missing_since IS NULL
                AND EXISTS (SELECT 1 FROM items i
                            WHERE i.series_id = s.id AND i.missing_since IS NULL)
             ) AS "series_count!: i64"
           FROM libraries l WHERE l.removed_at IS NULL ORDER BY l.name"#
    )
    .fetch_all(db)
    .await
}

pub async fn series_page(
    db: &Db,
    user_id: i64,
    library_id: Option<i64>,
    sort: SeriesSort,
    offset: i64,
    limit: i64,
) -> sqlx::Result<SeriesPage> {
    let total = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "n!: i64" FROM series s
           JOIN libraries l ON l.id = s.library_id AND l.removed_at IS NULL
           WHERE s.missing_since IS NULL AND (?1 IS NULL OR s.library_id = ?1)
             AND EXISTS (SELECT 1 FROM items i WHERE i.series_id = s.id AND i.missing_since IS NULL)"#,
        library_id
    )
    .fetch_one(db)
    .await?;

    let sort = sort.as_str();
    let rows = sqlx::query!(
        r#"SELECT s.id AS "id!", s.library_id AS "library_id!", s.name AS "name!",
             s.reading_direction, s.created_at AS "created_at!",
             COUNT(i.id) AS "item_count!: i64",
             SUM(CASE WHEN p.completed = 1 THEN 0 ELSE 1 END) AS "unread_count!: i64",
             SUM(i.reading_mode = 'reflowable') AS "reflowable_count!: i64",
             MAX(CASE WHEN p.completed = 1 THEN 1.0 ELSE COALESCE(p.percent, 0.0) END)
               AS "max_percent!: f64",
             MAX(i.added_at) AS "last_item_added_at!: i64",
             (SELECT c.id || '.' || printf('%x%x', c.mtime, c.size_bytes) FROM items c
              WHERE c.series_id = s.id AND c.missing_since IS NULL
              ORDER BY c.sort_key LIMIT 1) AS "cover_version?: String"
           FROM series s
           JOIN libraries l ON l.id = s.library_id AND l.removed_at IS NULL
           JOIN items i ON i.series_id = s.id AND i.missing_since IS NULL
           LEFT JOIN progress p ON p.item_id = i.id AND p.user_id = ?1
           WHERE s.missing_since IS NULL AND (?2 IS NULL OR s.library_id = ?2)
           GROUP BY s.id
           ORDER BY CASE ?3 WHEN 'added' THEN s.created_at END DESC,
                    CASE ?3 WHEN 'updated' THEN MAX(i.added_at) END DESC,
                    s.sort_name, s.id
           LIMIT ?4 OFFSET ?5"#,
        user_id,
        library_id,
        sort,
        limit,
        offset
    )
    .fetch_all(db)
    .await?;

    let series = rows
        .into_iter()
        .map(|r| SeriesSummary {
            cover_url: r
                .cover_version
                .map(|v| format!("/api/v1/series/{}/cover?v={v}", r.id)),
            id: r.id,
            library_id: r.library_id,
            name: r.name,
            item_count: r.item_count,
            unread_count: r.unread_count,
            book_percent: (r.item_count == 1 && r.reflowable_count == 1).then_some(r.max_percent),
            reading_direction: r.reading_direction,
            created_at: r.created_at,
            last_item_added_at: r.last_item_added_at,
        })
        .collect();
    Ok(SeriesPage {
        total,
        offset,
        limit,
        series,
    })
}

async fn item_rows(db: &Db, user_id: i64, series_id: i64) -> sqlx::Result<Vec<ItemRow>> {
    sqlx::query_as!(
        ItemRow,
        r#"SELECT i.id, i.series_id, i.title, i.kind, i.volume, i.chapter_start, i.chapter_end,
             i.group_label, i.page_count, i.format, i.reading_mode, i.size_bytes, i.mtime,
             i.meta_json, i.added_at, i.updated_at,
             p.page AS "p_page?", p.locator AS "p_locator?", p.percent AS "p_percent?: f64",
             p.completed AS "p_completed?: bool", p.updated_at AS "p_updated_at?"
           FROM items i
           LEFT JOIN progress p ON p.item_id = i.id AND p.user_id = ?
           WHERE i.series_id = ? AND i.missing_since IS NULL
           ORDER BY i.sort_key"#,
        user_id,
        series_id
    )
    .fetch_all(db)
    .await
}

pub async fn series_detail(
    db: &Db,
    user_id: i64,
    series_id: i64,
) -> sqlx::Result<Option<SeriesDetail>> {
    let Some(s) = sqlx::query!(
        r#"SELECT s.id, s.library_id, l.name AS library_name, s.name, s.reading_direction,
             sp.direction AS "pref_direction?", sp.reader_mode AS "pref_reader_mode?"
           FROM series s
           JOIN libraries l ON l.id = s.library_id AND l.removed_at IS NULL
           LEFT JOIN series_prefs sp ON sp.series_id = s.id AND sp.user_id = ?
           WHERE s.id = ? AND s.missing_since IS NULL"#,
        user_id,
        series_id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };

    let rows = item_rows(db, user_id, series_id).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let cover_url = rows.first().map(|r| {
        let v = series_cover_version(r.id, r.mtime, r.size_bytes);
        format!("/api/v1/series/{}/cover?v={v}", s.id)
    });
    let items: Vec<ItemSummary> = rows.iter().map(ItemRow::summary).collect();
    let unread_count = items
        .iter()
        .filter(|i| !i.progress.as_ref().is_some_and(|p| p.completed))
        .count() as i64;
    Ok(Some(SeriesDetail {
        id: s.id,
        library_id: s.library_id,
        library_name: s.library_name,
        name: s.name,
        reading_direction: s.reading_direction,
        prefs: SeriesPrefsDto {
            direction: s.pref_direction,
            reader_mode: s.pref_reader_mode,
        },
        cover_url,
        item_count: items.len() as i64,
        unread_count,
        items,
    }))
}

pub async fn item_detail(db: &Db, user_id: i64, item_id: i64) -> sqlx::Result<Option<ItemDetail>> {
    let Some(series) = sqlx::query_as!(
        SeriesRef,
        r#"SELECT s.id, s.name, s.reading_direction FROM items i
           JOIN series s ON s.id = i.series_id AND s.missing_since IS NULL
           JOIN libraries l ON l.id = s.library_id AND l.removed_at IS NULL
           WHERE i.id = ? AND i.missing_since IS NULL"#,
        item_id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };

    // The siblings give prev/next; a series has at most a few thousand items.
    let rows = item_rows(db, user_id, series.id).await?;
    let Some(pos) = rows.iter().position(|r| r.id == item_id) else {
        return Ok(None);
    };
    let row = &rows[pos];
    debug_assert_eq!(row.series_id, series.id);
    let meta: ItemMeta = row
        .meta_json
        .as_deref()
        .and_then(|m| serde_json::from_str(m).ok())
        .unwrap_or_default();

    let pages = sqlx::query_as!(
        PageRow,
        r#"SELECT idx AS "index!: i64", mime, width, height FROM pages WHERE item_id = ? ORDER BY idx"#,
        item_id
    )
    .fetch_all(db)
    .await?;
    let v = version(row.mtime, row.size_bytes);
    let pages = pages
        .into_iter()
        .map(|p| PageDto {
            url: format!("/api/v1/items/{item_id}/pages/{}?v={v}", p.index),
            index: p.index,
            mime: p.mime,
            width: p.width,
            height: p.height,
        })
        .collect();

    Ok(Some(ItemDetail {
        item: row.summary(),
        size_bytes: row.size_bytes,
        authors: meta.authors,
        summary: meta.summary,
        pages,
        sections: Vec::new(),
        toc: Vec::new(),
        blocks_version: None,
        prev_item_id: pos.checked_sub(1).map(|p| rows[p].id),
        next_item_id: rows.get(pos + 1).map(|r| r.id),
        series,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_urls_are_encoded() {
        assert_eq!(
            resource_url(7, "ab", "OEBPS/Images/fig 1#?.jpg"),
            "/api/v1/items/7/resources/OEBPS/Images/fig%201%23%3F.jpg?v=ab"
        );
        assert_eq!(
            resource_url(7, "ab", "画像/é.png"),
            "/api/v1/items/7/resources/%E7%94%BB%E5%83%8F/%C3%A9.png?v=ab"
        );
    }
}
