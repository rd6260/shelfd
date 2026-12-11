//! Natural ordering: `2.jpg` < `10.jpg`, case-insensitive.

use std::cmp::Ordering;

enum Chunk<'a> {
    Digits(&'a str),
    Text(&'a str),
}

fn chunks(s: &str) -> impl Iterator<Item = Chunk<'_>> {
    let mut rest = s;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let is_digit = first.is_ascii_digit();
        let end = rest
            .find(|c: char| c.is_ascii_digit() != is_digit)
            .unwrap_or(rest.len());
        let (chunk, tail) = rest.split_at(end);
        rest = tail;
        Some(if is_digit {
            Chunk::Digits(chunk)
        } else {
            Chunk::Text(chunk)
        })
    })
}

fn cmp_digits(a: &str, b: &str) -> Ordering {
    let (ta, tb) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb))
}

fn cmp_text(a: &str, b: &str) -> Ordering {
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

/// Compare two strings naturally: runs of ASCII digits compare as numbers,
/// everything else case-insensitively. Ties fall back to a plain comparison,
/// so the order is total and deterministic.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ca = chunks(a);
    let mut cb = chunks(b);
    let mut tie = Ordering::Equal;
    loop {
        let ord = match (ca.next(), cb.next()) {
            (None, None) => return tie.then_with(|| a.cmp(b)),
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(Chunk::Digits(x)), Some(Chunk::Digits(y))) => {
                let o = cmp_digits(x, y);
                if o == Ordering::Equal && tie == Ordering::Equal {
                    tie = x.len().cmp(&y.len()); // "1" before "01"
                }
                o
            }
            (Some(Chunk::Text(x)), Some(Chunk::Text(y))) => cmp_text(x, y),
            (Some(Chunk::Digits(_)), Some(Chunk::Text(_))) => Ordering::Less,
            (Some(Chunk::Text(_)), Some(Chunk::Digits(_))) => Ordering::Greater,
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
}

/// Natural comparison of `/`-separated paths, component by component, so a
/// folder's contents sort together (`a/2` < `a/10` < `a b/1`).
pub fn natural_path_cmp(a: &str, b: &str) -> Ordering {
    let mut pa = a.split('/');
    let mut pb = b.split('/');
    loop {
        match (pa.next(), pb.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => match natural_cmp(x, y) {
                Ordering::Equal => {}
                o => return o,
            },
        }
    }
}

/// A key whose plain byte order approximates [`natural_cmp`], for sorting in
/// SQL: lowercased, with every digit run zero-padded to 10 digits.
pub fn sort_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for chunk in chunks(s) {
        match chunk {
            Chunk::Digits(d) => {
                let d = d.trim_start_matches('0');
                for _ in d.len()..10 {
                    out.push('0');
                }
                out.push_str(d);
            }
            Chunk::Text(t) => out.extend(t.chars().flat_map(char::to_lowercase)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(mut v: Vec<&str>, f: fn(&str, &str) -> Ordering) -> Vec<&str> {
        v.sort_by(|a, b| f(a, b));
        v
    }

    #[test]
    fn numbers_compare_numerically() {
        assert_eq!(
            sorted(
                vec!["10.jpg", "2.jpg", "1.jpg", "100.jpg", "20.jpg"],
                natural_cmp
            ),
            ["1.jpg", "2.jpg", "10.jpg", "20.jpg", "100.jpg"]
        );
        assert_eq!(
            sorted(
                vec!["page10", "Page2", "page1b", "page1a", "page1"],
                natural_cmp
            ),
            ["page1", "page1a", "page1b", "Page2", "page10"]
        );
    }

    #[test]
    fn leading_zeros_and_ties_are_deterministic() {
        assert_eq!(natural_cmp("007", "7"), Ordering::Greater);
        assert_eq!(natural_cmp("7", "007"), Ordering::Less);
        assert_eq!(
            natural_cmp("01a", "1b"),
            Ordering::Less,
            "numbers equal, text decides"
        );
        assert_eq!(natural_cmp("A.jpg", "a.jpg"), Ordering::Less);
        assert_eq!(natural_cmp("x", "x"), Ordering::Equal);
        // Very long digit runs don't overflow.
        assert_eq!(
            natural_cmp("99999999999999999999999", "100000000000000000000000"),
            Ordering::Less
        );
    }

    #[test]
    fn digits_before_letters() {
        assert_eq!(
            sorted(vec!["b", "a", "1", "_"], natural_cmp),
            ["1", "_", "a", "b"]
        );
    }

    #[test]
    fn paths_sort_by_component() {
        assert_eq!(
            sorted(
                vec!["ch 1 extra/1.jpg", "ch 1/10.jpg", "ch 1/2.jpg", "cover.jpg"],
                natural_path_cmp
            ),
            ["ch 1/2.jpg", "ch 1/10.jpg", "ch 1 extra/1.jpg", "cover.jpg"]
        );
    }

    #[test]
    fn sort_key_orders_like_natural() {
        let mut v = vec!["Vol 10", "vol 2", "Vol 1", "Akira", "100 Bullets"];
        v.sort_by_key(|s| sort_key(s));
        assert_eq!(v, ["100 Bullets", "Akira", "Vol 1", "vol 2", "Vol 10"]);
        assert_eq!(sort_key("One Piece 007"), "one piece 0000000007");
    }
}
