//! Text files open in an editor inside herdr, next to the pane they were clicked in.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{herdr, relay, util};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Split,
    Tab,
}

/// Text that people look at rather than edit: these keep opening in their default app.
const VIEW: &[&str] = &["html", "htm", "svg", "pdf"];

/// How much of a file decides whether it is text.
const WINDOW: usize = 8192;

/// A regular file whose first 8 KiB hold no NUL and read as UTF-8. The bytes just past the window
/// are read too, so a character the window cuts is checked whole rather than taken on trust.
pub fn is_text(path: &Path) -> bool {
    let viewed = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIEW.contains(&e.to_ascii_lowercase().as_str()));
    if viewed || !fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    // A UTF-8 character is at most 4 bytes, so 3 more bytes complete any character the window cuts.
    let mut head = Vec::with_capacity(WINDOW + 3);
    let Ok(f) = fs::File::open(path) else { return false };
    if f.take(WINDOW as u64 + 3).read_to_end(&mut head).is_err() || head[..head.len().min(WINDOW)].contains(&0) {
        return false;
    }
    match std::str::from_utf8(&head) {
        Ok(_) => true,
        // Valid through the window: whatever follows it, even a character the read cut, does not count.
        Err(e) => e.valid_up_to() >= WINDOW && (e.error_len().is_some() || head.len() == WINDOW + 3),
    }
}

pub fn parse_config(text: &str) -> Result<Placement, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("config.json: {e}"))?;
    match v.get("open_in").map(|o| o.as_str()) {
        None => Ok(Placement::Split),
        Some(Some("split")) => Ok(Placement::Split),
        Some(Some("tab")) => Ok(Placement::Tab),
        Some(other) => Err(format!(
            "config.json: open_in is {}, expected \"split\" or \"tab\"; using split",
            other.map_or_else(|| v["open_in"].to_string(), |s| format!("{s:?}"))
        )),
    }
}

/// Where this machine opens editors, from `config.json` in the plugin's config directory. herdr
/// names that directory to plugin actions only; `hopen open` in a shell asks herdr for it.
pub fn configured() -> Placement {
    let dir = util::var("HERDR_PLUGIN_CONFIG_DIR").or_else(|| {
        let (ok, out) = util::run(
            Command::new(herdr::bin()).args(["plugin", "config-dir", herdr::PLUGIN_ID]),
            None,
        );
        let dir = String::from_utf8_lossy(&out).trim().to_string();
        (ok && !dir.is_empty()).then_some(dir)
    });
    let Some(dir) = dir else {
        return Placement::Split;
    };
    let Ok(text) = fs::read_to_string(PathBuf::from(dir).join("config.json")) else {
        return Placement::Split;
    };
    parse_config(&text).unwrap_or_else(|e| {
        herdr::notify("hopen", &e);
        Placement::Split
    })
}

/// The pane a click came from: the editor opens beside it, in its workspace and directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub pane: String,
    pub workspace: String,
    pub cwd: PathBuf,
}

pub fn origin(pane: &str) -> Option<Origin> {
    let v = herdr::json(&["pane", "get", pane])?;
    let p = &v["result"]["pane"];
    Some(Origin {
        pane: pane.to_string(),
        workspace: p["workspace_id"].as_str()?.to_string(),
        cwd: p["cwd"].as_str().map_or_else(util::home, PathBuf::from),
    })
}

/// Opens the plugin pane `editor` on `path`, beside `at` or in a new tab of its workspace.
pub fn open(path: &Path, line: Option<u32>, how: Placement, at: &Origin) -> Result<(), String> {
    let mut cmd = Command::new(herdr::bin());
    cmd.args([
        "plugin",
        "pane",
        "open",
        "--plugin",
        herdr::PLUGIN_ID,
        "--entrypoint",
        "editor",
    ]);
    match how {
        Placement::Split => cmd.args([
            "--placement",
            "split",
            "--target-pane",
            &at.pane,
            "--direction",
            "right",
        ]),
        Placement::Tab => cmd.args(["--placement", "tab", "--workspace", &at.workspace]),
    };
    let mut file = OsString::from("HOPEN_FILE=");
    file.push(path);
    cmd.arg("--cwd").arg(&at.cwd).args(["--focus", "--env"]).arg(file);
    if let Some(n) = line {
        cmd.args(["--env", &format!("HOPEN_LINE={n}")]);
    }
    match util::run(&mut cmd, None) {
        (true, _) => Ok(()),
        (false, _) => Err(format!("could not open an editor pane for {}", path.display())),
    }
}

/// Editors that take `+N` to start at line N.
const LINE_FLAG: &[&str] = &["vi", "vim", "nvim", "nano", "emacs", "micro", "kak"];

/// What follows the editor command: `+N` when the editor understands it, then the path.
fn editor_args(editor: &str, line: Option<u32>, path: &Path) -> Vec<OsString> {
    let name = editor
        .split_whitespace()
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("");
    let mut args = Vec::new();
    if let Some(n) = line.filter(|_| LINE_FLAG.contains(&name)) {
        args.push(OsString::from(format!("+{n}")));
    }
    args.push(path.as_os_str().to_owned());
    args
}

/// The login shell's `$VISUAL`, `$EDITOR` and `$PATH`: they usually live in `~/.zshrc`, which the
/// herdr server did not read. The shell writes them to a file, so its own startup output is ignored.
/// It runs in a session of its own: an interactive shell would otherwise take the pane's terminal,
/// and a shell killed at the time limit would keep it, stopping the editor that runs next.
fn shell_env() -> Option<(String, String, String)> {
    let shell = util::var("SHELL")?;
    let out = relay::cache_root().join(format!("editor-{}.txt", util::random_hex(8)));
    util::private_dir(out.parent()?);
    let mut child = Command::new(shell);
    child
        // A login shell, as a terminal pane starts one: PATH is often set in ~/.zprofile.
        .args([
            "-lic",
            r#"printf '%s\n%s\n%s\n' "$VISUAL" "$EDITOR" "$PATH" > "$HOPEN_OUT""#,
        ])
        .env("HOPEN_OUT", &out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid only changes this child's session; it is async-signal-safe.
    unsafe {
        child.pre_exec(|| {
            (libc::setsid() != -1)
                .then_some(())
                .ok_or_else(std::io::Error::last_os_error)
        })
    };
    let mut child = child.spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > deadline {
            // The session leader's group holds whatever the rc file started.
            if let Ok(pid) = i32::try_from(child.id()) {
                // SAFETY: signals only the process group setsid made for this child.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = fs::read_to_string(&out).ok();
    let _ = fs::remove_file(&out);
    let mut lines = text?.lines().map(String::from).collect::<Vec<_>>().into_iter();
    Some((lines.next()?, lines.next()?, lines.next()?))
}

/// `_editor`: the plugin pane. Runs the person's editor on `HOPEN_FILE`; the pane closes when it exits.
pub fn editor_main() {
    let Some(file) = std::env::var_os("HOPEN_FILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    else {
        return hold("HOPEN_FILE is not an absolute path");
    };
    let line = util::var("HOPEN_LINE").and_then(|n| n.parse().ok());
    let (visual, editor, path) = shell_env().unwrap_or_default();
    let chosen = [
        visual,
        editor,
        util::var("VISUAL").unwrap_or_default(),
        util::var("EDITOR").unwrap_or_default(),
    ]
    .into_iter()
    .find(|e| !e.trim().is_empty())
    .unwrap_or_else(|| "vim".to_string());
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", r#"exec $HOPEN_EDITOR "$@""#, "sh"])
        .args(editor_args(&chosen, line, &file))
        .env("HOPEN_EDITOR", &chosen);
    if !path.is_empty() {
        cmd.env("PATH", path);
    }
    match cmd.status() {
        // sh reports a missing or unrunnable editor as 127 or 126; the pane would vanish unread.
        Ok(s) if matches!(s.code(), Some(126 | 127)) => hold(&format!("could not run the editor {chosen:?}")),
        Ok(_) => {}
        Err(e) => hold(&format!("/bin/sh: {e}")),
    }
}

/// Shows a problem in the pane and waits for Enter, so it is read before the pane closes.
fn hold(msg: &str) {
    herdr::notify("hopen", msg);
    eprintln!("hopen: {msg}\npress Enter to close");
    let _ = std::io::stdin().read(&mut [0u8; 1]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::random_hex;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopen-edit-{}", random_hex(8)));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn file(name: &str, body: &[u8]) -> PathBuf {
        let p = tmp().join(name);
        fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn utf8_text_is_text() {
        assert!(is_text(&file("a.md", "# 제목\n본문\n".as_bytes())));
    }
    #[test]
    fn empty_is_text() {
        assert!(is_text(&file("empty.txt", b"")));
    }
    #[test]
    fn nul_is_not_text() {
        assert!(!is_text(&file("a.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")));
    }
    #[test]
    fn latin1_is_not_text() {
        assert!(!is_text(&file("a.txt", b"caf\xe9\n")));
    }
    #[test]
    fn latin1_at_end_of_file_is_not_text() {
        assert!(!is_text(&file("b.txt", b"caf\xe9")));
    }
    #[test]
    fn latin1_at_the_window_edge_is_not_text() {
        // `é` is the window's last byte and ASCII follows it: a Latin-1 file, not a cut character.
        let mut body = vec![b'a'; 8191];
        body.extend_from_slice(b"\xe9bc\n");
        assert!(!is_text(&file("edge.txt", &body)));
    }
    #[test]
    fn latin1_ending_a_file_of_window_size_is_not_text() {
        let mut body = vec![b'a'; 8191];
        body.push(0xe9);
        assert!(!is_text(&file("exact.txt", &body)));
    }
    #[test]
    fn utf8_cut_by_the_window_in_a_longer_file_is_text() {
        let mut body = vec![b'a'; 8190];
        body.extend_from_slice("한국어 문서\n".repeat(10).as_bytes());
        assert!(is_text(&file("cut.md", &body)));
    }
    #[test]
    fn cut_utf8_at_8k_is_text() {
        let mut body = vec![b'a'; 8191];
        body.extend_from_slice("한".as_bytes());
        assert!(is_text(&file("long.log", &body)));
    }
    #[test]
    fn view_extensions_are_not_text() {
        for name in ["a.HTML", "b.svg", "c.pdf", "d.htm"] {
            assert!(!is_text(&file(name, b"<p>text</p>\n")), "{name}");
        }
    }
    #[test]
    fn directory_is_not_text() {
        assert!(!is_text(&tmp()));
    }
    #[test]
    fn config_values() {
        assert_eq!(parse_config(r#"{"open_in":"split"}"#), Ok(Placement::Split));
        assert_eq!(parse_config(r#"{"open_in":"tab"}"#), Ok(Placement::Tab));
        assert_eq!(parse_config("{}"), Ok(Placement::Split));
        assert!(parse_config(r#"{"open_in":"window"}"#).unwrap_err().contains("window"));
        assert!(parse_config("not json").is_err());
    }
    #[test]
    fn editor_args_line_for_vim() {
        let p = Path::new("/w/a.md");
        assert_eq!(editor_args("nvim", Some(12), p), ["+12", "/w/a.md"]);
        assert_eq!(editor_args("vim", None, p), ["/w/a.md"]);
    }
    #[test]
    fn editor_args_no_line_for_code() {
        assert_eq!(editor_args("code -w", Some(12), Path::new("/w/a.md")), ["/w/a.md"]);
    }
    #[test]
    fn editor_args_path_with_dir_prefix() {
        let args = editor_args("/opt/homebrew/bin/vim -p", Some(3), Path::new("/w/a.md"));
        assert_eq!(args, ["+3", "/w/a.md"]);
    }
}
