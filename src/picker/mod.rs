//! The hotkey picker: `_pick` captures the focused tab's panes, `_picker` covers the tab and chooses.

mod screen;
mod view;

use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::detect::{self, Candidate, Env, Span, Target};
use crate::dispatch::Request;
use crate::edit::Placement;
use crate::{dispatch, herdr, relay, util};

/// `_pick`: captures every visible pane of the focused tab, finds their paths and URLs, and opens
/// the picker over the whole tab. Capture happens here: the picker cannot read the panes it covers.
pub fn pick() {
    let context: Option<Value> = util::var("HERDR_PLUGIN_CONTEXT_JSON").and_then(|s| serde_json::from_str(&s).ok());
    let Some(focused) = context.as_ref().and_then(|c| c["focused_pane_id"].as_str()) else {
        return herdr::notify("hopen", "no focused pane to pick from");
    };
    let Some((area, panes)) = herdr::json(&["pane", "layout", "--pane", focused])
        .as_ref()
        .and_then(screen::layout)
    else {
        return herdr::notify("hopen", "could not read the tab's layout");
    };
    let home = util::home();
    let mut shown = Vec::new();
    let mut cands = Vec::new();
    for (pane, at) in &panes {
        let info = herdr::json(&["pane", "get", pane]);
        let info = info.as_ref().map(|v| &v["result"]["pane"]);
        let Some(rows) = read_rows(pane, at.height) else {
            continue;
        };
        let cwd = info
            .and_then(|p| p["cwd"].as_str())
            .map_or_else(|| home.clone(), PathBuf::from);
        let env = Env {
            cwd: &cwd,
            home: &home,
            exists: &|p: &Path| p.exists(),
        };
        for mut c in detect::find(&rows, &env) {
            screen::place(&mut c, pane, *at, area);
            cands.push(c);
        }
        shown.push((*at, rows));
    }
    if shown.is_empty() {
        return herdr::notify("hopen", "could not read the panes");
    }
    if cands.is_empty() {
        return herdr::notify("hopen", "no paths or URLs on screen");
    }
    cands.sort_by_key(|c| (c.spans[0].row, c.spans[0].col));
    let rows = screen::compose(area, &shown);

    let dir = state_dir();
    if !dir.exists() {
        util::private_dir(&dir);
    }
    let file = dir.join(format!("pick-{}.json", util::random_hex(8)));
    util::write_private(&file, encode(&rows, &cands).to_string().as_bytes());
    let mut env_arg = OsString::from("HOPEN_PICK=");
    env_arg.push(&file);
    // Zoomed, so it covers the whole tab; an overlay would cover only the focused pane.
    let (opened, _) = util::run(
        Command::new(herdr::bin())
            .args(["plugin", "pane", "open", "--plugin", herdr::PLUGIN_ID])
            .args([
                "--entrypoint",
                "picker",
                "--placement",
                "zoomed",
                "--target-pane",
                focused,
            ])
            .args(["--focus", "--env"])
            .arg(env_arg),
        None,
    );
    if !opened {
        let _ = fs::remove_file(&file);
        herdr::notify("hopen", "could not open the picker");
    }
}

/// The last `height` visible rows of a pane, padded to `height`.
fn read_rows(pane: &str, height: usize) -> Option<Vec<String>> {
    let (ok, out) = util::run(
        Command::new(herdr::bin()).args(["pane", "read", pane, "--source", "visible", "--format", "text"]),
        None,
    );
    if !ok {
        return None;
    }
    let mut rows: Vec<String> = String::from_utf8_lossy(&out).lines().map(String::from).collect();
    rows.drain(..rows.len().saturating_sub(height));
    rows.resize(height, String::new());
    Some(rows)
}

/// `_picker`: the overlay. Reads the capture `_pick` left, lets the person choose, then opens it.
/// A failure is a notification: the overlay closes when this exits, so nobody would read stderr.
pub fn picker() {
    if let Err(e) = run_picker() {
        herdr::notify("hopen", &e);
    }
}

fn run_picker() -> Result<(), String> {
    let given = util::var("HOPEN_PICK").ok_or("HOPEN_PICK is not set")?;
    let file = checked_file(&state_dir(), Path::new(&given))
        .ok_or_else(|| format!("refusing a pick file outside the state directory: {given}"))?;
    let text = fs::read_to_string(&file);
    let _ = fs::remove_file(&file);
    let state = text.ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let (rows, mut cands) = state.as_ref().and_then(decode).ok_or("unreadable pick file")?;
    if let Some((i, how)) = choose(&rows, &cands)? {
        let c = cands.swap_remove(i);
        let req = Request {
            line: c.line,
            how,
            origin: c.pane,
        };
        dispatch::open_target(c.target, req);
    }
    Ok(())
}

fn state_dir() -> PathBuf {
    util::var("HERDR_PLUGIN_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(relay::cache_root)
}

/// `given` when it names a regular `pick-*.json` file directly inside `dir`, by its real path.
fn checked_file(dir: &Path, given: &Path) -> Option<PathBuf> {
    let name = given.file_name()?.to_str()?;
    if !(name.starts_with("pick-") && name.ends_with(".json")) {
        return None;
    }
    if !fs::symlink_metadata(given).ok()?.is_file() {
        return None;
    }
    let parent = fs::canonicalize(given.parent()?).ok()?;
    (parent == fs::canonicalize(dir).ok()?).then(|| parent.join(name))
}

/// The pick file: the captured tab and the candidates on it, each with the pane it was found in.
fn encode(rows: &[String], cands: &[Candidate]) -> Value {
    let cands: Vec<Value> = cands
        .iter()
        .map(|c| {
            let spans: Vec<Value> = c.spans.iter().map(|s| json!([s.row, s.col, s.width])).collect();
            let mut v = json!({ "spans": spans, "exists": c.exists, "line": c.line, "pane": c.pane });
            match &c.target {
                Target::Path(p) => v["path"] = json!(p.to_string_lossy()),
                Target::Url(u) => v["url"] = json!(u),
            }
            v
        })
        .collect();
    json!({ "rows": rows, "candidates": cands })
}

fn decode(v: &Value) -> Option<(Vec<String>, Vec<Candidate>)> {
    let rows = v["rows"]
        .as_array()?
        .iter()
        .map(|r| r.as_str().map(String::from))
        .collect::<Option<Vec<_>>>()?;
    let cands = v["candidates"]
        .as_array()?
        .iter()
        .map(|c| {
            let target = match (c["path"].as_str(), c["url"].as_str()) {
                (Some(p), None) => Target::Path(p.into()),
                (None, Some(u)) => Target::Url(u.into()),
                _ => return None,
            };
            let spans = c["spans"]
                .as_array()?
                .iter()
                .map(|s| match s.as_array()?.as_slice() {
                    [r, c, w] => Some(Span {
                        row: r.as_u64()? as usize,
                        col: c.as_u64()? as usize,
                        width: w.as_u64()? as usize,
                    }),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Some(Candidate {
                target,
                spans,
                exists: c["exists"].as_bool()?,
                line: c["line"].as_u64().and_then(|n| u32::try_from(n).ok()),
                pane: c["pane"].as_str().map(String::from),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some((rows, cands))
}

/// Raw mode on the alternate screen with mouse reporting; dropping it restores the terminal.
struct Term {
    saved: libc::termios,
}

impl Term {
    fn raw() -> Option<Term> {
        // SAFETY: tcgetattr/cfmakeraw/tcsetattr only write to the termios value passed in.
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(0, &mut t) } != 0 {
            return None;
        }
        let saved = t;
        unsafe { libc::cfmakeraw(&mut t) };
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) };
        // Alternate screen, hidden cursor, no autowrap (a long row is cut, not wrapped), SGR mouse.
        print!("\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[?1000;1006h");
        let _ = std::io::stdout().flush();
        Some(Term { saved })
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        print!("\x1b[?1000;1006l\x1b[?7h\x1b[?25h\x1b[?1049l");
        let _ = std::io::stdout().flush();
        // SAFETY: restores the attributes read in `raw`.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &self.saved) };
    }
}

fn height() -> usize {
    // SAFETY: TIOCGWINSZ writes a winsize into the value passed in.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_row > 0 {
        ws.ws_row as usize
    } else {
        24
    }
}

/// Shows the overlay until a hint is typed in full (its index and placement) or a candidate is
/// clicked (its index; the placement is left to the config), or the person cancels (None). Err
/// when there is no terminal to show it on. The terminal is restored before this returns.
fn choose(rows: &[String], cands: &[Candidate]) -> Result<Option<(usize, Option<Placement>)>, String> {
    let _term = Term::raw().ok_or("the picker has no terminal to draw on")?;
    let hints = view::hints(cands.len());
    let mut typed = String::new();
    let mut buf = [0u8; 64];
    loop {
        let body = height().saturating_sub(1).max(1);
        let (text, hits) = view::render(rows, cands, &hints, body);
        print!(
            "\x1b[H\x1b[2J{text}\r\n\x1b[7m hopen  {} targets · key or click · Shift+key: new tab · q cancels \x1b[0m",
            cands.len()
        );
        let _ = std::io::stdout().flush();
        let n = std::io::stdin().read(&mut buf).unwrap_or(0);
        if n == 0 {
            return Ok(None);
        }
        let mut at = 0;
        while at < n {
            let (input, used) = view::parse_input(&buf[at..n]);
            at += used.max(1);
            match input {
                view::Input::Cancel => return Ok(None),
                view::Input::Click { row, col } => {
                    if let Some(i) = view::hit(&hits, row, col) {
                        return Ok(Some((i, None)));
                    }
                }
                view::Input::Key(c) => {
                    if let Some((i, how)) = view::type_key(&hints, &mut typed, c) {
                        return Ok(Some((i, Some(how))));
                    }
                }
                view::Input::Other => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopen-picker-{}", util::random_hex(8)));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn state_round_trips() {
        let rows = vec!["결과 /home/u/a b".to_string(), String::new()];
        let cands = vec![
            Candidate {
                target: Target::Path("/home/u/a b".into()),
                spans: vec![
                    Span {
                        row: 0,
                        col: 5,
                        width: 9,
                    },
                    Span {
                        row: 1,
                        col: 0,
                        width: 2,
                    },
                ],
                exists: false,
                line: Some(7),
                pane: Some("w1:p1".into()),
            },
            Candidate {
                target: Target::Url("https://example.com/x".into()),
                spans: vec![Span {
                    row: 1,
                    col: 3,
                    width: 21,
                }],
                exists: true,
                line: None,
                pane: Some("w1:p2".into()),
            },
        ];
        let text = encode(&rows, &cands).to_string();
        let back = decode(&serde_json::from_str(&text).unwrap()).unwrap();
        assert_eq!(back, (rows, cands));
    }

    #[test]
    fn pick_file_must_be_inside_state_dir() {
        let dir = tmp();
        let other = tmp();
        let good = dir.join("pick-1.json");
        fs::write(&good, "{}").unwrap();
        fs::write(other.join("pick-2.json"), "{}").unwrap();
        fs::write(dir.join("secret.json"), "{}").unwrap();
        std::os::unix::fs::symlink(other.join("pick-2.json"), dir.join("pick-3.json")).unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/pick-4.json"), "{}").unwrap();

        assert_eq!(checked_file(&dir, &good), Some(fs::canonicalize(&good).unwrap()));
        assert_eq!(checked_file(&dir, &other.join("pick-2.json")), None);
        assert_eq!(checked_file(&dir, &dir.join("secret.json")), None);
        assert_eq!(checked_file(&dir, &dir.join("pick-3.json")), None);
        assert_eq!(checked_file(&dir, &dir.join("sub/pick-4.json")), None);
        assert_eq!(
            checked_file(&dir, &dir.join("sub/../pick-1.json")),
            Some(fs::canonicalize(&good).unwrap())
        );
        assert_eq!(checked_file(&dir, &dir.join("pick-missing.json")), None);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&other);
    }
}
