//! Text files open in an editor inside herdr, next to the pane they were clicked in.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{herdr, util};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Split,
    Tab,
}

/// Text that people look at rather than edit: these keep opening in their default app.
const VIEW: &[&str] = &["html", "htm", "svg", "pdf"];

/// A regular file whose first 8 KiB hold no NUL and read as UTF-8. A character may be cut only by
/// the 8 KiB limit, not by the end of the file.
pub fn is_text(path: &Path) -> bool {
    let viewed = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIEW.contains(&e.to_ascii_lowercase().as_str()));
    if viewed || !fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let mut head = Vec::with_capacity(8192);
    let Ok(f) = fs::File::open(path) else { return false };
    if f.take(8192).read_to_end(&mut head).is_err() || head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(&head) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && head.len() == 8192,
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

/// Where this machine opens editors, from `config.json` in the plugin's config directory.
pub fn configured() -> Placement {
    let Some(dir) = util::var("HERDR_PLUGIN_CONFIG_DIR") else {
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
}
