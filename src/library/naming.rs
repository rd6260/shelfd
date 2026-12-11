//! Item naming: kind, volume, chapter range, title and reading order, from
//! the item's path inside its series folder, with ComicInfo as a fallback.
//!
//! Numbers come from the file name first, then enclosing folders (for the
//! volume), then ComicInfo (only when the file name has no numbers at all).
//! Recognised forms, case-insensitive, `_` treated as a space:
//!
//! - volume:  `Volume 1`, `Vol 01`, `Vol.1`, `v01`
//! - chapter: `Chapter 1`, `Ch 001`, `Ch.10.5`, `c001`, `#12`, ranges `Ch 001-007`
//! - special: `Special`, `Extra`, `Omake`, `Oneshot` in the name or a folder
//! - a single bare number (`One Piece 045`) counts as a chapter
//!
//! Bracketed tags like `(2003)`, `[Group]` are ignored, and a leading series
//! name (`One Piece - `) is stripped from the title.

use serde::Serialize;

use crate::formats::ItemMeta;
use crate::formats::natsort;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Chapter,
    Volume,
    Special,
    Other,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chapter => "chapter",
            Self::Volume => "volume",
            Self::Special => "special",
            Self::Other => "other",
        }
    }

    /// Reading-order group: main story, then specials, then unnumbered items.
    fn rank(self) -> u8 {
        match self {
            Self::Chapter | Self::Volume => 0,
            Self::Special => 1,
            Self::Other => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemName {
    pub kind: ItemKind,
    pub volume: Option<f64>,
    pub chapter_start: Option<f64>,
    /// Only for ranges like `Ch 001-007`.
    pub chapter_end: Option<f64>,
    pub title: String,
    /// The folder directly containing the item, if not the series folder.
    pub group_label: Option<String>,
    /// Byte-ordered key giving the reading order within a series.
    pub sort_key: String,
}

/// Name an item. `rel_path` is relative to the series folder and
/// `/`-separated; `is_file` says whether its last component has an extension
/// to drop (image folders don't: `Ch 010.5` is a folder name, not `Ch 010`).
pub fn resolve(series: &str, rel_path: &str, is_file: bool, meta: &ItemMeta) -> ItemName {
    let mut parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
    let last = parts.pop().unwrap_or(rel_path);
    let stem = if is_file {
        last.rsplit_once('.').map_or(last, |(s, _)| s)
    } else {
        last
    };

    let display = strip_series(&clean(stem), series);
    let file = parse_numbers(&display.to_lowercase());

    let mut folder_volume = None;
    let mut folder_special = false;
    for folder in parts.iter().rev() {
        let folder = strip_series(&clean(folder), series).to_lowercase();
        if folder_volume.is_none() {
            folder_volume = find_marker(folder.as_bytes(), VOLUME_MARKERS).map(|(v, _)| v);
        }
        folder_special |= has_special_word(folder.as_bytes());
    }

    let file_has_numbers = file.volume.is_some() || file.chapter.is_some();
    let fallback = |v: Option<f64>| if file_has_numbers { None } else { v };
    let volume = file.volume.or(folder_volume).or(fallback(meta.volume));
    let (chapter_start, chapter_end) = match file.chapter {
        Some((start, end)) => (Some(start), end),
        None => (fallback(meta.number), None),
    };

    let kind = if file.special || folder_special {
        ItemKind::Special
    } else if chapter_start.is_some() {
        ItemKind::Chapter
    } else if volume.is_some() {
        ItemKind::Volume
    } else {
        ItemKind::Other
    };

    let title = meta
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .or_else(|| (!display.is_empty()).then_some(display))
        .unwrap_or_else(|| stem.to_string());

    let sort_key = format!(
        "{}|{}|{}|{}",
        kind.rank(),
        volume.map_or_else(|| format!("1{}", pad(0.0)), |v| format!("0{}", pad(v))),
        chapter_start.map_or_else(|| format!("0{}", pad(0.0)), |c| format!("1{}", pad(c))),
        natsort::sort_key(rel_path),
    );

    ItemName {
        kind,
        volume,
        chapter_start,
        chapter_end,
        title,
        group_label: parts.last().map(|s| s.to_string()),
        sort_key,
    }
}

/// Fixed-width, byte-sortable form of a non-negative number (4 decimals).
fn pad(x: f64) -> String {
    format!("{:014}", (x.max(0.0) * 10_000.0).round() as u64)
}

/// `_` → space, bracketed tags removed, whitespace collapsed.
fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut close: Option<char> = None;
    for c in s.chars() {
        match (close, c) {
            (None, '(') => close = Some(')'),
            (None, '[') => close = Some(']'),
            (None, '{') => close = Some('}'),
            (Some(end), c) if c == end => close = None,
            (Some(_), _) => {}
            (None, '_') => out.push(' '),
            (None, c) => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Drop a leading series name and the separator after it.
fn strip_series(name: &str, series: &str) -> String {
    let series = clean(series);
    let rest = match name.get(..series.len()) {
        Some(prefix) if !series.is_empty() && prefix.to_lowercase() == series.to_lowercase() => {
            &name[series.len()..]
        }
        _ => name,
    };
    // Only strip when the series name is a whole word ("One Piece" not "One Pieces").
    if rest.len() != name.len() && rest.starts_with(|c: char| c.is_alphanumeric()) {
        return name.to_string();
    }
    rest.trim_start_matches(|c: char| c.is_whitespace() || "-–—:.,".contains(c))
        .trim()
        .to_string()
}

/// `(marker, separators allowed between marker and number)`.
const VOLUME_MARKERS: &[(&str, bool)] = &[("volume", true), ("vol", true), ("v", false)];
const CHAPTER_MARKERS: &[(&str, bool)] = &[
    ("chapter", true),
    ("chap", true),
    ("ch", true),
    ("c", false),
    ("#", true),
];
const SPECIAL_WORDS: &[&str] = &[
    "specials", "special", "extras", "extra", "omake", "oneshot", "one-shot", "one shot",
];

#[derive(Debug, Default, PartialEq)]
struct Numbers {
    volume: Option<f64>,
    chapter: Option<(f64, Option<f64>)>,
    special: bool,
}

/// Parse a cleaned, lowercased name.
fn parse_numbers(s: &str) -> Numbers {
    let b = s.as_bytes();
    let volume = find_marker(b, VOLUME_MARKERS).map(|(v, _)| v);
    let mut chapter = find_marker(b, CHAPTER_MARKERS);
    let special = has_special_word(b);
    if special && chapter.is_none() {
        chapter = number_after_special(b);
    }
    if volume.is_none() && chapter.is_none() {
        chapter = sole_number(b);
    }
    Numbers {
        volume,
        chapter,
        special,
    }
}

fn is_letter(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

/// The first `marker NUMBER[-NUMBER]` where the marker starts a word (it may
/// follow a digit, as in `v01c003`).
fn find_marker(s: &[u8], markers: &[(&str, bool)]) -> Option<(f64, Option<f64>)> {
    for i in 0..s.len() {
        if i > 0 && is_letter(s[i - 1]) {
            continue;
        }
        for (marker, separators) in markers {
            if !s[i..].starts_with(marker.as_bytes()) {
                continue;
            }
            let mut j = i + marker.len();
            if *separators {
                while j < s.len() && matches!(s[j], b' ' | b'.' | b'-') {
                    j += 1;
                }
            }
            if let Some((n, end)) = parse_number(s, j) {
                return Some((n, parse_range_end(s, end, n)));
            }
        }
    }
    None
}

/// `digits[.digits]` at `i`; returns the value and the index after it.
fn parse_number(s: &[u8], i: usize) -> Option<(f64, usize)> {
    let mut j = i;
    while j < s.len() && s[j].is_ascii_digit() {
        j += 1;
    }
    if j == i {
        return None;
    }
    if j + 1 < s.len() && s[j] == b'.' && s[j + 1].is_ascii_digit() {
        j += 1;
        while j < s.len() && s[j].is_ascii_digit() {
            j += 1;
        }
    }
    let n = std::str::from_utf8(&s[i..j]).ok()?.parse().ok()?;
    Some((n, j))
}

/// `-007` / ` ~ 7` after a number, if it is a plain number greater than `start`.
fn parse_range_end(s: &[u8], mut i: usize, start: f64) -> Option<f64> {
    while i < s.len() && s[i] == b' ' {
        i += 1;
    }
    if i >= s.len() || !matches!(s[i], b'-' | b'~') {
        return None;
    }
    i += 1;
    while i < s.len() && s[i] == b' ' {
        i += 1;
    }
    let (end, after) = parse_number(s, i)?;
    // "Ch 001 - 2nd Part" is a title, not a range.
    let followed_by_letter = after < s.len() && is_letter(s[after]);
    (end > start && !followed_by_letter).then_some(end)
}

fn special_word_at(s: &[u8], i: usize) -> Option<usize> {
    if i > 0 && s[i - 1].is_ascii_alphanumeric() {
        return None;
    }
    SPECIAL_WORDS.iter().find_map(|w| {
        let end = i + w.len();
        let whole = s[i..].starts_with(w.as_bytes()) && (end >= s.len() || !is_letter(s[end]));
        whole.then_some(end)
    })
}

fn has_special_word(s: &[u8]) -> bool {
    (0..s.len()).any(|i| special_word_at(s, i).is_some())
}

/// `Special 001` → 1.
fn number_after_special(s: &[u8]) -> Option<(f64, Option<f64>)> {
    (0..s.len()).find_map(|i| {
        let mut j = special_word_at(s, i)?;
        while j < s.len() && matches!(s[j], b' ' | b'.' | b'-' | b'#') {
            j += 1;
        }
        parse_number(s, j).map(|(n, _)| (n, None))
    })
}

/// The only number in the name (optionally a range), not part of a word.
fn sole_number(s: &[u8]) -> Option<(f64, Option<f64>)> {
    let start = s.iter().position(u8::is_ascii_digit)?;
    if start > 0 && is_letter(s[start - 1]) {
        return None;
    }
    let (n, end) = parse_number(s, start)?;
    let range = parse_range_end(s, end, n);
    let rest_from = match range {
        // Skip past the range's end number.
        Some(_) => {
            let mut j = end;
            while j < s.len() && !s[j].is_ascii_digit() {
                j += 1;
            }
            parse_number(s, j).map_or(s.len(), |(_, e)| e)
        }
        None => end,
    };
    if end < s.len() && is_letter(s[end]) {
        return None; // "2nd", "10th"
    }
    if s[rest_from..].iter().any(u8::is_ascii_digit) {
        return None; // several numbers: ambiguous
    }
    Some((n, range))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(rel: &str) -> ItemName {
        resolve("One Piece", rel, true, &ItemMeta::default())
    }

    #[track_caller]
    fn check(rel: &str, kind: ItemKind, vol: Option<f64>, ch: Option<f64>, ch_end: Option<f64>) {
        let n = name(rel);
        assert_eq!(
            (n.kind, n.volume, n.chapter_start, n.chapter_end),
            (kind, vol, ch, ch_end),
            "{rel}"
        );
    }

    use ItemKind::*;

    #[test]
    fn brief_examples() {
        check(
            "Volume 001/One Piece - Ch 001.cbz",
            Chapter,
            Some(1.0),
            Some(1.0),
            None,
        );
        check(
            "Volume 001/One Piece - Ch 003.cbz",
            Chapter,
            Some(1.0),
            Some(3.0),
            None,
        );
        check(
            "Volume 002/One Piece - Ch 008.cbz",
            Chapter,
            Some(2.0),
            Some(8.0),
            None,
        );
        check(
            "Specials/One Piece - Special 001.cbz",
            Special,
            None,
            Some(1.0),
            None,
        );
        check(
            "One Piece - Chapter 001.cbz",
            Chapter,
            None,
            Some(1.0),
            None,
        );
        check(
            "One Piece - Vol 01 Ch 001.cbz",
            Chapter,
            Some(1.0),
            Some(1.0),
            None,
        );
        check("One Piece - Vol 01.cbz", Volume, Some(1.0), None, None);
        check(
            "One Piece - Vol 01 Ch 001-007.cbz",
            Chapter,
            Some(1.0),
            Some(1.0),
            Some(7.0),
        );
    }

    #[test]
    fn other_common_forms() {
        check(
            "One Piece v01 (2003) (Digital) [Group].cbz",
            Volume,
            Some(1.0),
            None,
            None,
        );
        check("One_Piece_c010.5.cbz", Chapter, None, Some(10.5), None);
        check("One Piece #12.cbz", Chapter, None, Some(12.0), None);
        check("v01c003.cbz", Chapter, Some(1.0), Some(3.0), None);
        check("Vol.4 Ch.30.cbz", Chapter, Some(4.0), Some(30.0), None);
        check("VOLUME 3.cbz", Volume, Some(3.0), None, None);
        check("One Piece 045.cbz", Chapter, None, Some(45.0), None);
        check("001-003.cbz", Chapter, None, Some(1.0), Some(3.0));
        check("Ch 010-011.cbz", Chapter, None, Some(10.0), Some(11.0));
        check("Ch 001 - Romance Dawn.cbz", Chapter, None, Some(1.0), None);
        check("Ch 001 - 2nd Part.cbz", Chapter, None, Some(1.0), None);
        check("Ch 005 - 003.cbz", Chapter, None, Some(5.0), None); // not a rising range
    }

    #[test]
    fn specials_and_unnumbered() {
        check("One Piece - Omake.cbz", Special, None, None, None);
        check("Ch 5 Extra.cbz", Special, None, Some(5.0), None);
        check("One Piece - Oneshot.cbz", Special, None, None, None);
        check("Extras/Art.cbz", Special, None, None, None);
        check("Cover Gallery.cbz", Other, None, None, None);
        check("Artbook 2 Part 3.cbz", Other, None, None, None); // ambiguous numbers
        check("10th Anniversary.cbz", Other, None, None, None);
        // Markers inside words are not markers.
        check("Chainsaw Man.cbz", Other, None, None, None);
        check("Volleyball.cbz", Other, None, None, None);
        check("Extraordinary 3.cbz", Chapter, None, Some(3.0), None);
    }

    #[test]
    fn folder_volumes() {
        check(
            "One Piece Vol. 4/Chapter 30.cbz",
            Chapter,
            Some(4.0),
            Some(30.0),
            None,
        );
        check(
            "Volume 2/Volume 3 Ch 1.cbz",
            Chapter,
            Some(3.0),
            Some(1.0),
            None,
        ); // file wins
        check(
            "Volume 1/Specials/Special 2.cbz",
            Special,
            Some(1.0),
            Some(2.0),
            None,
        );
        check("Arc 1/Ch 7.cbz", Chapter, None, Some(7.0), None);
        // An image folder: no extension to strip.
        let n = resolve(
            "One Piece",
            "Volume 003/Ch 010.5",
            false,
            &ItemMeta::default(),
        );
        assert_eq!((n.volume, n.chapter_start), (Some(3.0), Some(10.5)));
        assert_eq!(n.title, "Ch 010.5");
    }

    #[test]
    fn titles_and_groups() {
        let n = name("Volume 001/One Piece - Ch 001.cbz");
        assert_eq!(n.title, "Ch 001");
        assert_eq!(n.group_label.as_deref(), Some("Volume 001"));
        assert_eq!(name("One Piece - Vol 01.cbz").group_label, None);
        assert_eq!(name("One Piece v01 (2003) [Group].cbz").title, "v01");
        assert_eq!(name("one_piece_-_ch_002.cbz").title, "ch 002");
        // Only a whole-word series prefix is stripped.
        assert_eq!(name("One Pieces 3.cbz").title, "One Pieces 3");
        // Nothing left after stripping: keep the stem.
        assert_eq!(name("One Piece.cbz").title, "One Piece");
    }

    #[test]
    fn comic_info_fills_gaps_only() {
        let meta = ItemMeta {
            title: Some("Romance Dawn".into()),
            volume: Some(1.0),
            number: Some(3.0),
            ..Default::default()
        };
        let n = resolve("One Piece", "Romance.cbz", true, &meta);
        assert_eq!(
            (n.kind, n.volume, n.chapter_start),
            (Chapter, Some(1.0), Some(3.0))
        );
        assert_eq!(n.title, "Romance Dawn");

        // The file name has numbers: ComicInfo numbers are not mixed in.
        let n = resolve("One Piece", "One Piece - Vol 01.cbz", true, &meta);
        assert_eq!(
            (n.kind, n.volume, n.chapter_start),
            (Volume, Some(1.0), None)
        );
        let n = resolve("One Piece", "Ch 9.cbz", true, &meta);
        assert_eq!((n.volume, n.chapter_start), (None, Some(9.0)));

        // A blank ComicInfo title is ignored.
        let blank = ItemMeta {
            title: Some("  ".into()),
            ..Default::default()
        };
        assert_eq!(resolve("One Piece", "Ch 9.cbz", true, &blank).title, "Ch 9");
    }

    #[test]
    fn reading_order() {
        let mut rels = vec![
            "Specials/One Piece - Special 001.cbz",
            "One Piece - Ch 008.cbz",
            "Volume 002/One Piece - Ch 009.cbz",
            "Cover Gallery.cbz",
            "Volume 001/One Piece - Ch 002.cbz",
            "One Piece - Ch 010.5.cbz",
            "Volume 001/One Piece - Ch 001.cbz",
            "One Piece - Vol 01.cbz",
            "One Piece - Ch 010.cbz",
            "Volume 001/One Piece - Ch 010.cbz",
        ];
        rels.sort_by_key(|r| name(r).sort_key);
        assert_eq!(
            rels,
            [
                "One Piece - Vol 01.cbz",
                "Volume 001/One Piece - Ch 001.cbz",
                "Volume 001/One Piece - Ch 002.cbz",
                "Volume 001/One Piece - Ch 010.cbz",
                "Volume 002/One Piece - Ch 009.cbz",
                "One Piece - Ch 008.cbz",
                "One Piece - Ch 010.cbz",
                "One Piece - Ch 010.5.cbz",
                "Specials/One Piece - Special 001.cbz",
                "Cover Gallery.cbz",
            ]
        );
    }

    #[test]
    fn helpers() {
        assert_eq!(clean("One_Piece  v01 (2003) [Grp] {x}"), "One Piece v01");
        assert_eq!(clean("unclosed (tag"), "unclosed");
        assert_eq!(pad(10.5), "00000000105000");
        assert!(pad(2.0) < pad(10.0));
    }
}
