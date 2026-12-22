//! What the picker overlay shows and how it reads input. Pure: no terminal, no herdr.

use unicode_width::UnicodeWidthChar;

use crate::detect::Candidate;
use crate::edit::Placement;

const KEYS: &str = "asdfghjkl";
const HINT: &str = "\x1b[1;30;43m";
const FOUND: &str = "\x1b[4;36m";
const MISSING: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";

/// `n` hints (at most 81): single home-row keys, then two-letter ones whose first key is no single
/// hint, so no hint is the start of another.
pub fn hints(n: usize) -> Vec<String> {
    let keys: Vec<char> = KEYS.chars().collect();
    let k = keys.len();
    let prefixes = (0..=k).find(|p| k - p + p * k >= n).unwrap_or(k);
    let singles = keys[..k - prefixes].iter().map(|c| c.to_string());
    let pairs = keys[k - prefixes..]
        .iter()
        .flat_map(|a| keys.iter().map(move |b| format!("{a}{b}")));
    singles.chain(pairs).take(n).collect()
}

/// Adds a typed key to `typed`. When that completes a hint, returns its index and where to open:
/// a lowercase last key opens a split, an uppercase one a tab. A key that continues no hint starts over.
pub fn type_key(hints: &[String], typed: &mut String, key: char) -> Option<(usize, Placement)> {
    let lower = key.to_ascii_lowercase();
    typed.push(lower);
    if !hints.iter().any(|h| h.starts_with(typed.as_str())) {
        *typed = lower.to_string();
    }
    let how = if key.is_ascii_uppercase() {
        Placement::Tab
    } else {
        Placement::Split
    };
    hints.iter().position(|h| h == typed).map(|i| (i, how))
}

/// A run of cells on the overlay that chooses candidate `index`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub row: usize,
    pub col: usize,
    pub width: usize,
    pub index: usize,
}

/// The captured rows, bottom-aligned in `height` lines joined by `\r\n`, with each candidate
/// styled (dim when it does not exist) and its hint drawn over its first cells. Rows that do not
/// fit are dropped from the top. Returns the text and where each candidate sits on the overlay.
pub fn render(rows: &[String], cands: &[Candidate], hints: &[String], height: usize) -> (String, Vec<Hit>) {
    let skip = rows.len().saturating_sub(height);
    let pad = height.saturating_sub(rows.len());
    let mut hits = Vec::new();
    let mut lines = vec![String::new(); pad];
    for (r, row) in rows.iter().enumerate().skip(skip) {
        // (col, width, style, hint) for every span on this row.
        let mut marks: Vec<(usize, usize, &str, Option<&str>)> = Vec::new();
        for (index, c) in cands.iter().enumerate() {
            for (n, s) in c.spans.iter().enumerate().filter(|(_, s)| s.row == r) {
                let style = if c.exists { FOUND } else { MISSING };
                let hint = hints.get(index).filter(|_| n == 0).map(String::as_str);
                marks.push((s.col, s.width, style, hint));
                hits.push(Hit {
                    row: r - skip + pad,
                    col: s.col,
                    width: s.width,
                    index,
                });
            }
        }
        lines.push(draw_row(row, &marks));
    }
    (lines.join("\r\n"), hits)
}

fn draw_row(row: &str, marks: &[(usize, usize, &str, Option<&str>)]) -> String {
    let mut out = String::new();
    let mut current = "";
    let mut col = 0;
    // Control characters are dropped: they take no cell, and screen text must not drive the terminal.
    for ch in row.chars().filter(|c| !c.is_control()) {
        let w = ch.width().unwrap_or(0);
        let at = col;
        col += w;
        let under_hint = marks.iter().find_map(|&(c, _, _, hint)| {
            let hint = hint?;
            let end = c + hint.chars().count();
            (at >= c && at < end).then_some((c, end, hint))
        });
        if let Some((start, end, hint)) = under_hint {
            if !current.is_empty() {
                out.push_str(RESET);
                current = "";
            }
            if at == start {
                out.push_str(&format!("{HINT}{hint}{RESET}"));
            }
            // A wide character cut by the hint's end leaves its remaining cell blank.
            out.extend(std::iter::repeat_n(' ', col.saturating_sub(end)));
            continue;
        }
        let style = marks
            .iter()
            .find(|&&(c, width, _, _)| at >= c && at < c + width)
            .map_or("", |m| m.2);
        if style != current {
            if !current.is_empty() {
                out.push_str(RESET);
            }
            out.push_str(style);
            current = style;
        }
        out.push(ch);
    }
    if !current.is_empty() {
        out.push_str(RESET);
    }
    out
}

/// The candidate whose cells include (`row`, `col`) on the overlay.
pub fn hit(hits: &[Hit], row: usize, col: usize) -> Option<usize> {
    hits.iter()
        .find(|h| h.row == row && col >= h.col && col < h.col + h.width)
        .map(|h| h.index)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Key(char),
    /// A left-button press, 0-based.
    Click {
        row: usize,
        col: usize,
    },
    Cancel,
    Other,
}

/// The first input in `bytes` and how many bytes it took. Esc alone, `q` and Ctrl+C cancel; an
/// SGR mouse report (`\x1b[<b;x;yM`) of a left press is a click; other sequences are skipped whole.
pub fn parse_input(bytes: &[u8]) -> (Input, usize) {
    match bytes {
        [] => (Input::Other, 0),
        [0x1b, b'[', b'<', rest @ ..] => match rest.iter().position(|b| matches!(b, b'M' | b'm')) {
            Some(end) => (sgr(&rest[..end], rest[end]), 3 + end + 1),
            None => (Input::Other, bytes.len()),
        },
        [0x1b, b'[', rest @ ..] => {
            let end = rest.iter().position(|b| (0x40..=0x7e).contains(b));
            (Input::Other, end.map_or(bytes.len(), |e| 2 + e + 1))
        }
        [0x1b, b'O', _, ..] => (Input::Other, 3),
        [0x1b, ..] | [b'q' | 0x03, ..] => (Input::Cancel, 1),
        [b, ..] => {
            let len = match b {
                0xf0.. => 4,
                0xe0.. => 3,
                0xc0.. => 2,
                _ => 1,
            };
            let ch = bytes
                .get(..len)
                .and_then(|s| std::str::from_utf8(s).ok())
                .and_then(|s| s.chars().next());
            match ch {
                Some(c) if !c.is_control() => (Input::Key(c), len),
                _ => (Input::Other, 1),
            }
        }
    }
}

fn sgr(params: &[u8], last: u8) -> Input {
    let text = String::from_utf8_lossy(params);
    let nums: Vec<usize> = text.split(';').filter_map(|n| n.parse().ok()).collect();
    match nums.as_slice() {
        &[0, x, y] if last == b'M' && x > 0 && y > 0 => Input::Click { row: y - 1, col: x - 1 },
        _ => Input::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::{Span, Target};

    fn cand(path: &str, row: usize, col: usize, width: usize) -> Candidate {
        Candidate {
            target: Target::Path(path.into()),
            spans: vec![Span { row, col, width }],
            exists: true,
            line: None,
            pane: None,
        }
    }

    #[test]
    fn hints_unique_prefix_free() {
        let h = hints(40);
        assert_eq!(h.len(), 40);
        for (i, a) in h.iter().enumerate() {
            assert!(!a.is_empty() && a.chars().all(|c| "asdfghjkl".contains(c)), "{a}");
            for (j, b) in h.iter().enumerate() {
                if i != j {
                    assert!(!b.starts_with(a.as_str()), "{a} is a prefix of {b}");
                }
            }
        }
        assert_eq!(hints(3), ["a", "s", "d"]);
    }

    #[test]
    fn render_places_hint_at_span() {
        let rows = vec!["x /a/b".to_string()];
        let cands = vec![cand("/a/b", 0, 2, 4)];
        let (out, hits) = render(&rows, &cands, &hints(1), 1);
        assert_eq!(
            hits,
            [Hit {
                row: 0,
                col: 2,
                width: 4,
                index: 0
            }]
        );
        let plain = strip(&out);
        assert_eq!(plain, "x aa/b"); // the hint covers the "/"
        assert_eq!(plain.find('a'), Some(2));
    }

    #[test]
    fn hit_uses_cells() {
        let rows = vec!["결과 /a/b".to_string()];
        let cands = vec![cand("/a/b", 0, 5, 4)];
        let (_, hits) = render(&rows, &cands, &hints(1), 1);
        assert_eq!(hit(&hits, 0, 6), Some(0));
        assert_eq!(hit(&hits, 0, 4), None);
    }

    #[test]
    fn render_bottom_aligns() {
        let rows: Vec<String> = ["one", "/a/b", "three"].iter().map(|s| s.to_string()).collect();
        let cands = vec![cand("/a/b", 1, 0, 4)];
        let (out, hits) = render(&rows, &cands, &hints(1), 10);
        assert_eq!(
            hits,
            [Hit {
                row: 8,
                col: 0,
                width: 4,
                index: 0
            }]
        );
        assert_eq!(strip(&out).split("\r\n").count(), 10);
    }

    #[test]
    fn parse_sgr_click() {
        assert_eq!(parse_input(b"\x1b[<0;7;3M"), (Input::Click { row: 2, col: 6 }, 9));
    }

    #[test]
    fn parse_esc_alone() {
        assert_eq!(parse_input(b"\x1b"), (Input::Cancel, 1));
        assert_eq!(parse_input(b"q"), (Input::Cancel, 1));
        assert_eq!(parse_input(b"a"), (Input::Key('a'), 1));
    }

    #[test]
    fn parse_release_ignored() {
        assert_eq!(parse_input(b"\x1b[<0;7;3m"), (Input::Other, 9));
        assert_eq!(parse_input(b"\x1b[<2;7;3M"), (Input::Other, 9));
    }

    /// The text without SGR styles.
    fn strip(s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c == '\x1b' {
                for d in it.by_ref() {
                    if d == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }
    #[test]
    fn upper_hint_is_tab() {
        let h = hints(3);
        let mut typed = String::new();
        assert_eq!(type_key(&h, &mut typed, 's'), Some((1, Placement::Split)));
        typed.clear();
        assert_eq!(type_key(&h, &mut typed, 'S'), Some((1, Placement::Tab)));
        let h = hints(20);
        typed.clear();
        let first = h[19].chars().next().unwrap();
        let last = h[19].chars().nth(1).unwrap().to_ascii_uppercase();
        assert_eq!(type_key(&h, &mut typed, first), None);
        assert_eq!(type_key(&h, &mut typed, last), Some((19, Placement::Tab)));
        typed.clear();
        assert_eq!(type_key(&h, &mut typed, 'Z'), None);
    }
}
