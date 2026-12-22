//! Finding file paths and URLs on a captured terminal screen, with their cell positions.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Path(PathBuf),
    Url(String),
}

/// A run of terminal cells on one row, 0-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub row: usize,
    pub col: usize,
    pub width: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub target: Target,
    pub spans: Vec<Span>,
    pub exists: bool,
    /// The `:N` the path was written with, if it named a line.
    pub line: Option<u32>,
    /// The pane it was found in, once the picker knows.
    pub pane: Option<String>,
}

pub struct Env<'a> {
    pub cwd: &'a Path,
    pub home: &'a Path,
    pub exists: &'a dyn Fn(&Path) -> bool,
}

/// Every candidate on the screen, ordered by its first span; the same target twice gives two candidates.
pub fn find(rows: &[String], env: &Env) -> Vec<Candidate> {
    let tokens: Vec<Vec<Token>> = rows.iter().enumerate().map(|(r, line)| tokenize(r, line)).collect();
    let mut out = Vec::new();
    let mut skip_first = false;
    for (r, row) in tokens.iter().enumerate() {
        let skip = std::mem::take(&mut skip_first);
        for (i, tok) in row.iter().enumerate().skip(usize::from(skip)) {
            // The last token ends at the row's last non-space cell, so it may continue on the next row.
            if i + 1 == row.len()
                && let Some(joined) = tokens
                    .get(r + 1)
                    .and_then(|t| t.first())
                    .and_then(|n| join_wrapped(tok, n, env))
            {
                out.push(joined);
                skip_first = true;
                continue;
            }
            out.extend(classify(tok, env));
        }
    }
    out.sort_by_key(|c| (c.spans[0].row, c.spans[0].col));
    out
}

const WRAPPERS: &str = "\"'`()[]<>";
const TRAILING: &str = ".,;:!?";

/// Korean particles and endings written straight after a word. Needed only where the file system
/// cannot tell them from a name: after a URL, or after a path's final `/`.
const PARTICLES: &str =
    "은 는 이 가 을 를 의 에 에서 에는 에서는 에도 로 으로 로는 와 과 도 만 까지 부터 입니다 이며 이고";

#[derive(Debug, Clone, Copy)]
struct Cell {
    ch: char,
    row: usize,
    col: usize,
    width: usize,
}

struct Token {
    cells: Vec<Cell>,
    /// A whitespace-delimited word: wrappers and punctuation are stripped, and it may join a wrapped line.
    bare: bool,
    /// Cells a Markdown link covers on screen, when they differ from the target's cells.
    shown: Option<Vec<Cell>>,
}

fn tokenize(row: usize, line: &str) -> Vec<Token> {
    let mut col = 0;
    let cells: Vec<Cell> = line
        .chars()
        .map(|ch| {
            let width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            col += width;
            Cell {
                ch,
                row,
                col: col - width,
                width,
            }
        })
        .collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < cells.len() {
        if cells[i].ch.is_whitespace() {
            i += 1;
        } else if let Some((tok, end)) = markdown_link(&cells, i).or_else(|| quoted(&cells, i)) {
            tokens.push(tok);
            i = end;
        } else {
            let end = cells[i..]
                .iter()
                .position(|c| c.ch.is_whitespace())
                .map_or(cells.len(), |n| i + n);
            tokens.push(Token {
                cells: cells[i..end].to_vec(),
                bare: true,
                shown: None,
            });
            i = end;
        }
    }
    tokens
}

/// `[label](target)` starting at `i`: the target's cells, shown as the whole link.
fn markdown_link(cells: &[Cell], i: usize) -> Option<(Token, usize)> {
    if cells[i].ch != '[' {
        return None;
    }
    let close = i + cells[i..].iter().position(|c| c.ch == ']')?;
    if cells.get(close + 1)?.ch != '(' {
        return None;
    }
    let open = close + 1;
    let end = open + cells[open..].iter().position(|c| c.ch == ')')?;
    if end == open + 1 {
        return None;
    }
    let tok = Token {
        cells: cells[open + 1..end].to_vec(),
        bare: false,
        shown: Some(cells[i..=end].to_vec()),
    };
    Some((tok, end + 1))
}

/// A quoted path or URL starting at `i`, which may contain spaces.
fn quoted(cells: &[Cell], i: usize) -> Option<(Token, usize)> {
    let q = cells[i].ch;
    if !"\"'`".contains(q) {
        return None;
    }
    let end = i + 1 + cells[i + 1..].iter().position(|c| c.ch == q)?;
    let inner = &cells[i + 1..end];
    let text = text_of(inner);
    let looks_like = ["/", "~/", "./", "../", "http://", "https://"]
        .iter()
        .any(|p| text.starts_with(p));
    looks_like.then(|| {
        (
            Token {
                cells: inner.to_vec(),
                bare: false,
                shown: None,
            },
            end + 1,
        )
    })
}

/// `tok` joined with the first token of the next row, when only the joined path exists.
fn join_wrapped(tok: &Token, next: &Token, env: &Env) -> Option<Candidate> {
    if !tok.bare || !next.bare || read(strip(&tok.cells), None, env).is_some_and(|c| c.exists) {
        return None;
    }
    let cells = [tok.cells.as_slice(), next.cells.as_slice()].concat();
    let joined = classify(
        &Token {
            cells,
            bare: true,
            shown: None,
        },
        env,
    )?;
    // A path that lies in one row alone did not wrap, and must not use up the other row's token.
    (joined.exists && joined.spans.len() == 2 && matches!(joined.target, Target::Path(_))).then_some(joined)
}

/// A word is read as it stands; when that names nothing that exists, without the text around it.
fn classify(tok: &Token, env: &Env) -> Option<Candidate> {
    if !tok.bare {
        return read(&tok.cells, tok.shown.as_deref(), env);
    }
    let whole = read(strip(&tok.cells), None, env);
    if whole.as_ref().is_some_and(|c| c.exists) {
        return whole;
    }
    inner_readings(strip(&tok.cells))
        .into_iter()
        .find_map(|cells| read(cells, None, env).filter(|c| c.exists))
        .or(whole)
}

/// Shorter readings of a word, longest first: without `**` around it, without a Korean label
/// before it (`경로:/a`), and without Korean text after it (`/a.png를`). An ASCII label stays,
/// because `server:/a` names a file on another machine.
fn inner_readings(word: &[Cell]) -> Vec<&[Cell]> {
    if word.is_empty() {
        return Vec::new();
    }
    let trim = |s| strip(if word[0].ch == '*' { trim_stars(s) } else { s });
    let unmarked = &word[word.iter().take_while(|c| c.ch == '*').count()..];
    let label_end = unmarked.windows(2).position(|w| is_hangul(w[0].ch) && w[1].ch == ':');
    let after_label = label_end.map(|i| &unmarked[i + 2..]);
    let mut out = Vec::new();
    for start in std::iter::once(unmarked).chain(after_label) {
        let s = trim(start);
        out.push(s);
        for end in (1..s.len()).rev().take_while(|&i| is_hangul(s[i].ch)) {
            // `/docs/새파일` is a missing file, not `/docs/`.
            if s[end - 1].ch != '/' || is_particle(&s[end..]) {
                out.push(trim(&s[..end]));
            }
        }
    }
    out
}

fn trim_stars(cells: &[Cell]) -> &[Cell] {
    let end = cells.iter().rposition(|c| c.ch != '*').map_or(0, |i| i + 1);
    &cells[..end]
}

fn is_hangul(ch: char) -> bool {
    ('가'..='힣').contains(&ch)
}

fn is_particle(cells: &[Cell]) -> bool {
    PARTICLES.split(' ').any(|p| p == text_of(cells))
}

/// The path or URL that exactly these cells spell.
fn read(cells: &[Cell], shown: Option<&[Cell]>, env: &Env) -> Option<Candidate> {
    let text = text_of(cells);
    let spans = spans_of(shown.unwrap_or(cells));
    if is_url(&text) {
        return Some(Candidate {
            target: Target::Url(text),
            spans,
            exists: true,
            line: None,
            pane: None,
        });
    }
    let (path, bare_relative) = if text.starts_with('/') && !text.trim_matches('/').is_empty() {
        (PathBuf::from(&text), false)
    } else if let Some(rest) = text.strip_prefix("~/") {
        (env.home.join(rest), false)
    } else if text.starts_with("./") || text.starts_with("../") {
        (env.cwd.join(&text), false)
    } else if text.contains('/') && !text.starts_with('/') {
        (env.cwd.join(&text), true)
    } else {
        return None;
    };
    // `components` drops `.` segments, so `./a` under `/w` becomes `/w/a`.
    let (path, line) = crate::link::split_location(&path.components().collect::<PathBuf>(), env.exists);
    let exists = (env.exists)(&path);
    (exists || !bare_relative).then_some(Candidate {
        target: Target::Path(path),
        spans,
        exists,
        line,
        pane: None,
    })
}

/// Drops leading wrappers and trailing wrappers or punctuation; a URL keeps a `)` that closes a
/// `(` in it and loses a Korean particle after it.
fn strip(cells: &[Cell]) -> &[Cell] {
    let start = cells
        .iter()
        .position(|c| !WRAPPERS.contains(c.ch))
        .unwrap_or(cells.len());
    let mut s = trim_end(&cells[start..]);
    if is_url(&text_of(s)) {
        let end = s.iter().rposition(|c| !is_hangul(c.ch)).map_or(0, |i| i + 1);
        let before = s[end - 1].ch;
        if (before.is_ascii_alphanumeric() || before == '/' || WRAPPERS.contains(before)) && is_particle(&s[end..]) {
            s = trim_end(&s[..end]);
        }
    }
    s
}

fn trim_end(mut s: &[Cell]) -> &[Cell] {
    let url = is_url(&text_of(s));
    while let Some(last) = s.last() {
        let drop = match last.ch {
            ')' if url => count(s, ')') > count(s, '('),
            ch => TRAILING.contains(ch) || WRAPPERS.contains(ch),
        };
        if !drop {
            break;
        }
        s = &s[..s.len() - 1];
    }
    s
}

fn count(cells: &[Cell], ch: char) -> usize {
    cells.iter().filter(|c| c.ch == ch).count()
}

fn is_url(text: &str) -> bool {
    ["http://", "https://"]
        .iter()
        .any(|p| text.strip_prefix(p).is_some_and(|rest| !rest.is_empty()))
}

fn text_of(cells: &[Cell]) -> String {
    cells.iter().map(|c| c.ch).collect()
}

/// One span per row the cells touch.
fn spans_of(cells: &[Cell]) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    for c in cells {
        match spans.last_mut() {
            Some(s) if s.row == c.row => s.width = c.col + c.width - s.col,
            _ => spans.push(Span {
                row: c.row,
                col: c.col,
                width: c.width,
            }),
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/u";
    const FILES: &[&str] = &[
        "/home/u/a.jpg",
        "/home/u/b.png",
        "/home/u/스크린샷 1.png",
        "/home/u/p/src/main.rs",
        "/home/u/very/long/dir/name.png",
        "/home/u/docs",
        "/home/u/보고서",
        "/home/u/보고서의",
        "/home/u/보고서최종.png",
    ];

    fn run_in(cwd: &str, rows: &[&str]) -> Vec<Candidate> {
        let exists = |p: &Path| FILES.iter().any(|f| Path::new(f) == p);
        let env = Env {
            cwd: Path::new(cwd),
            home: Path::new(HOME),
            exists: &exists,
        };
        find(&rows.iter().map(|r| r.to_string()).collect::<Vec<_>>(), &env)
    }
    fn run(rows: &[&str]) -> Vec<Candidate> {
        run_in(HOME, rows)
    }
    fn path(p: &str) -> Target {
        Target::Path(PathBuf::from(p))
    }
    fn span(row: usize, col: usize, width: usize) -> Span {
        Span { row, col, width }
    }

    #[test]
    fn absolute_and_tilde() {
        let c = run(&["saved /home/u/a.jpg and ~/b.png."]);
        let targets: Vec<_> = c.iter().map(|c| c.target.clone()).collect();
        assert_eq!(targets, [path("/home/u/a.jpg"), path("/home/u/b.png")]);
        assert_eq!(c[0].spans, [span(0, 6, 13)]);
        assert_eq!(c[1].spans, [span(0, 24, 7)]);
        assert!(c.iter().all(|c| c.exists));
    }
    #[test]
    fn span_cols_count_wide_chars() {
        let c = run(&["결과: /home/u/a.jpg"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].spans, [span(0, 6, 13)]);
    }
    #[test]
    fn quoted_path_with_space() {
        let c = run(&["open '/home/u/스크린샷 1.png' now"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, path("/home/u/스크린샷 1.png"));
        assert!(c[0].exists);
    }
    #[test]
    fn markdown_link() {
        let c = run(&["[a.jpg](/home/u/a.jpg)"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, path("/home/u/a.jpg"));
        assert_eq!(c[0].spans, [span(0, 0, 22)]);
    }
    #[test]
    fn url() {
        let c = run(&["see https://example.com/x)."]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, Target::Url("https://example.com/x".into()));
    }
    #[test]
    fn line_col_dropped() {
        let c = run_in("/home/u/p", &["src/main.rs:12:3"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, path("/home/u/p/src/main.rs"));
        assert_eq!(c[0].line, Some(12));
        assert!(c[0].exists);
    }
    #[test]
    fn bare_relative_missing_ignored() {
        assert!(run(&["a/b is not here"]).is_empty());
    }
    #[test]
    fn missing_absolute_marked() {
        let c = run(&["/home/u/gone.png"]);
        assert_eq!(c.len(), 1);
        assert!(!c[0].exists);
    }
    #[test]
    fn wrapped_path_joined() {
        let c = run(&["  out: /home/u/very/long/dir/na", "  me.png"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, path("/home/u/very/long/dir/name.png"));
        assert_eq!(c[0].spans, [span(0, 7, 24), span(1, 2, 6)]);
    }
    #[test]
    fn korean_particle_after_path_dropped() {
        for (row, want, at) in [
            ("/home/u/a.jpg를 저장", "/home/u/a.jpg", span(0, 0, 13)),
            ("(/home/u/a.jpg)에 저장", "/home/u/a.jpg", span(0, 1, 13)),
            ("p/src/main.rs를 수정", "/home/u/p/src/main.rs", span(0, 0, 13)),
            ("`p/src/main.rs`에서는", "/home/u/p/src/main.rs", span(0, 1, 13)),
            ("p/src/main.rs:12입니다.", "/home/u/p/src/main.rs", span(0, 0, 16)),
            ("/home/u/보고서를 저장", "/home/u/보고서", span(0, 0, 14)),
            ("/home/u/docs/에 저장", "/home/u/docs", span(0, 0, 13)),
        ] {
            let c = run(&[row]);
            assert_eq!(c.len(), 1, "{row}");
            assert_eq!(c[0].target, path(want), "{row}");
            assert!(c[0].exists, "{row}");
            assert_eq!(c[0].spans, [at], "{row}");
        }
    }
    #[test]
    fn existing_korean_name_kept_whole() {
        let c = run(&["/home/u/보고서를 /home/u/보고서의"]);
        assert_eq!(c[0].target, path("/home/u/보고서"));
        assert_eq!(c[1].target, path("/home/u/보고서의"));
    }
    #[test]
    fn missing_korean_name_is_not_its_directory() {
        let c = run(&["/home/u/docs/새파일"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, path("/home/u/docs/새파일"));
        assert!(!c[0].exists);
    }
    #[test]
    fn korean_label_before_path_dropped() {
        let c = run(&["경로:/home/u/a.jpg"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, path("/home/u/a.jpg"));
        assert_eq!(c[0].spans, [span(0, 5, 13)]);
    }
    #[test]
    fn remote_copy_address_is_not_a_local_path() {
        assert!(run(&["server:/home/u/a.jpg"]).is_empty());
    }
    #[test]
    fn bold_markers_dropped() {
        for row in ["**/home/u/a.jpg**", "**/home/u/a.jpg**를"] {
            let c = run(&[row]);
            assert_eq!(c.len(), 1, "{row}");
            assert_eq!(c[0].target, path("/home/u/a.jpg"), "{row}");
            assert_eq!(c[0].spans, [span(0, 2, 13)], "{row}");
        }
    }
    #[test]
    fn korean_particle_after_url_dropped() {
        for (row, want) in [
            ("https://example.com/x를 확인", "https://example.com/x"),
            ("(https://example.com/x)에서", "https://example.com/x"),
            ("https://example.com/wiki/한국어", "https://example.com/wiki/한국어"),
            ("https://example.com/?q=가", "https://example.com/?q=가"),
        ] {
            let c = run(&[row]);
            assert_eq!(c.len(), 1, "{row}");
            assert_eq!(c[0].target, Target::Url(want.into()), "{row}");
        }
    }
    #[test]
    fn wrapped_path_with_particle_joined() {
        let c = run(&["  /home/u/very/long/dir/na", "  me.png를 저장"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, path("/home/u/very/long/dir/name.png"));
        assert_eq!(c[0].spans, [span(0, 2, 24), span(1, 2, 6)]);
    }
    #[test]
    fn wrapped_korean_name_wins_over_its_shorter_start() {
        let c = run(&["  /home/u/보고서최", "  종.png"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, path("/home/u/보고서최종.png"));
    }
    #[test]
    fn particle_at_line_end_keeps_the_next_line() {
        let c = run(&["/home/u/a.jpg를", "/home/u/b.png를"]);
        let targets: Vec<_> = c.iter().map(|c| c.target.clone()).collect();
        assert_eq!(targets, [path("/home/u/a.jpg"), path("/home/u/b.png")]);
    }
    #[test]
    fn words_of_only_punctuation_ignored() {
        assert!(run(&["() ** ... * 를 경로: **경로:** :"]).is_empty());
    }
}
