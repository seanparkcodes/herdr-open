//! Relaying a path or URL to another machine over ssh, and the receiving side (`_inbox`).

use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::detect::Target;
use crate::route::Machine;
use crate::{herdr, open, util};

pub const MAX_FILE: u64 = 200 << 20;
pub const MAX_DIR: u64 = 50 << 20;
pub const MAX_FILES: u64 = 1000;

const PRUNE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A request not opened within this time is dropped: opening it later would surprise the person.
const STALE_AFTER: Duration = Duration::from_secs(120);

/// The only shell text that runs on the other machine. `$1` is the sanitized source hostname and
/// `$2` is `tar` or `url`; the path travels only inside the tar stream and the request line.
/// `tar -m` stamps extracted files with the arrival time, so `prune` keeps fresh copies of old files.
const REMOTE: &str = r#"exec sh -c 'set -eu; r="${XDG_CACHE_HOME:-$HOME/.cache}/hopen"; umask 077; mkdir -p "$r/inbox" "$r/files/$1"; IFS= read -r q; if [ "$2" = tar ]; then tar -xmf - -C "$r/files/$1"; fi; t="$r/inbox/.$$.tmp"; printf "%s\n" "$q" > "$t"; mv "$t" "$r/inbox/$(date +%s)-$$.json"' hopen"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Relative to the cache root.
    Path(String),
    Url(String),
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1 << 20) as f64)
}

pub fn check_size(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_dir() {
        return match meta.len() {
            n if n > MAX_FILE => Err(format!(
                "{} is {}, over the {} limit for a file; not copied",
                path.display(),
                mb(n),
                mb(MAX_FILE)
            )),
            _ => Ok(()),
        };
    }
    // Counting goes on past the limit so the message can give the size, but stops at ten times it:
    // a click on a huge tree must not walk all of it.
    let (mut bytes, mut files) = (0u64, 0u64);
    let mut stack = vec![path.to_path_buf()];
    let mut capped = false;
    'walk: while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
                continue;
            }
            files += 1;
            bytes += meta.len();
            if files > 10 * MAX_FILES || bytes > 10 * MAX_DIR {
                capped = true;
                break 'walk;
            }
        }
    }
    if files <= MAX_FILES && bytes <= MAX_DIR {
        return Ok(());
    }
    Err(format!(
        "{} has {}{files} files and {}, over the {MAX_FILES} files or {} limit for a directory; not copied",
        path.display(),
        if capped { "at least " } else { "" },
        mb(bytes),
        mb(MAX_DIR)
    ))
}

/// The short hostname reduced to `[A-Za-z0-9.-]` without leading dots, so it is one safe path part.
fn source_host() -> String {
    let raw = util::short_hostname().unwrap_or_default();
    let kept: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .collect();
    match kept.trim_start_matches('.') {
        "" => "remote".to_string(),
        h => h.to_string(),
    }
}

/// Reads a child's pipe to the end on a thread, so a chatty child never blocks on a full pipe.
fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    })
}

/// The last few lines of a child's stderr, for an error message.
fn tail(stderr: JoinHandle<Vec<u8>>) -> String {
    let text = String::from_utf8_lossy(&stderr.join().unwrap_or_default()).into_owned();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(3)..].join("; ")
}

fn finish(mut child: Child, stderr: JoinHandle<Vec<u8>>, what: &str) -> Result<(), String> {
    let status = child.wait().map_err(|e| format!("{what}: {e}"))?;
    let tail = tail(stderr);
    if status.success() {
        return Ok(());
    }
    if tail.is_empty() {
        Err(format!("{what} failed ({status})"))
    } else {
        Err(format!("{what} failed: {tail}"))
    }
}

pub fn send(target: &Target, to: &Machine) -> Result<(), String> {
    let host = source_host();
    let (request, rel) = match target {
        Target::Url(u) => (serde_json::json!({ "url": u }), None),
        Target::Path(p) => {
            let real = fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()))?;
            check_size(&real)?;
            let rel = real
                .strip_prefix("/")
                .ok()
                .and_then(Path::to_str)
                .filter(|r| !r.is_empty())
                .ok_or_else(|| format!("{}: cannot relay this path", real.display()))?
                .to_string();
            (serde_json::json!({ "path": format!("files/{host}/{rel}") }), Some(rel))
        }
    };
    let mode = if rel.is_some() { "tar" } else { "url" };

    let mut ssh = Command::new("ssh")
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        // A peer that drops off mid-copy ends the session in about 15 s instead of hanging.
        .args(["-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3"])
        .args(["--", &to.target])
        .arg(format!("{REMOTE} {host} {mode}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;
    let ssh_err = drain(ssh.stderr.take());
    let mut stdin = ssh.stdin.take().expect("ssh stdin is piped");
    let wrote = stdin.write_all(format!("{request}\n").as_bytes());

    let tar = match (&rel, &wrote) {
        (Some(rel), Ok(())) => Some(spawn_tar(rel, &mut stdin)),
        _ => None,
    };
    drop(stdin);
    let ssh_result = finish(ssh, ssh_err, &format!("copy to {}", to.label));
    if let Some(Err(e)) = tar.transpose()? {
        return Err(match ssh_result {
            Err(s) => format!("{s}; {e}"),
            Ok(()) => e,
        });
    }
    ssh_result?;

    let mut invoke = Command::new(herdr::bin())
        .args(["--machine", &to.label, "plugin", "action", "invoke", "open-inbox"])
        .args(["--plugin", herdr::PLUGIN_ID])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("herdr: {e}"))?;
    let invoke_err = drain(invoke.stderr.take());
    finish(invoke, invoke_err, "herdr").map_err(|e| {
        format!(
            "copied to {} but could not open it there; hopen may not be installed on {} ({e})",
            to.label, to.label
        )
    })
}

/// Streams `tar -C / -cf - -- <rel>` into `sink`. The outer `Err` is a spawn failure; the inner
/// result is tar's own exit (a broken pipe because ssh gave up shows there and in ssh's error).
fn spawn_tar(rel: &str, sink: &mut impl Write) -> Result<Result<(), String>, String> {
    let mut tar = Command::new("tar")
        .args(["-C", "/", "-cf", "-", "--", rel])
        .env("COPYFILE_DISABLE", "1") // macOS: no AppleDouble `._*` entries
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("tar: {e}"))?;
    let tar_err = drain(tar.stderr.take());
    let mut out = tar.stdout.take().expect("tar stdout is piped");
    let copied = std::io::copy(&mut out, sink);
    drop(out); // if ssh went away, tar sees a broken pipe and exits instead of blocking
    let exited = finish(tar, tar_err, "tar");
    Ok(exited.and(copied.map(drop).map_err(|e| format!("streaming to ssh: {e}"))))
}

pub fn cache_root() -> PathBuf {
    util::var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| util::home().join(".cache"))
        .join("hopen")
}

fn parse(text: &str) -> Option<Request> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    match (
        v.get("path").and_then(Value::as_str),
        v.get("url").and_then(Value::as_str),
    ) {
        (Some(p), None) => Some(Request::Path(p.to_string())),
        (None, Some(u)) => Some(Request::Url(u.to_string())),
        _ => None,
    }
}

/// Whether a request named `<epoch>-<pid>.json` was written more than `STALE_AFTER` ago. A name
/// without a readable time counts as stale.
fn is_stale_request(name: &str, now: SystemTime) -> bool {
    let written = name
        .split_once('-')
        .and_then(|(t, _)| t.parse::<u64>().ok())
        .map(|t| SystemTime::UNIX_EPOCH + Duration::from_secs(t));
    written.is_none_or(|w| now.duration_since(w).is_ok_and(|age| age > STALE_AFTER))
}

/// Claims every fresh `inbox/*.json`, oldest first, by renaming it; a request another run renamed
/// first is skipped. Each claimed file is read and deleted. Unreadable requests are dropped, and
/// so are stale ones, unopened, together with leftover `*.taking` and `.*.tmp` files.
pub fn take(root: &Path) -> Vec<Request> {
    let inbox = root.join("inbox");
    let now = SystemTime::now();
    let mut names = Vec::new();
    for entry in fs::read_dir(&inbox).into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.ends_with(".json") && !name.starts_with('.') {
            names.push(name);
        } else if (name.ends_with(".taking") || (name.starts_with('.') && name.ends_with(".tmp")))
            && entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|m| now.duration_since(m).is_ok_and(|age| age > STALE_AFTER))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    names.sort();
    let mut out = Vec::new();
    for name in names {
        if is_stale_request(&name, now) {
            let _ = fs::remove_file(inbox.join(&name));
            continue;
        }
        let claimed = inbox.join(format!("{name}.taking"));
        if fs::rename(inbox.join(&name), &claimed).is_err() {
            continue;
        }
        let text = fs::read_to_string(&claimed);
        let _ = fs::remove_file(&claimed);
        match text.ok().as_deref().and_then(parse) {
            Some(req) => out.push(req),
            None => herdr::notify("hopen", &format!("ignored an unreadable request {name}")),
        }
    }
    out
}

pub fn resolve(root: &Path, req: &Request) -> Result<Target, String> {
    match req {
        Request::Url(u) if u.starts_with("http://") || u.starts_with("https://") => Ok(Target::Url(u.clone())),
        Request::Url(u) => Err(format!("refusing a non-http url: {u}")),
        Request::Path(p) => {
            let rel = Path::new(p);
            let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
            if !plain || !rel.starts_with("files") || rel.components().count() < 2 {
                return Err(format!("refusing a path outside the cache: {p}"));
            }
            let full = root.join(rel);
            // A symlink planted inside the cache must not lead out of it either.
            if let (Ok(real), Ok(files)) = (fs::canonicalize(&full), fs::canonicalize(root.join("files")))
                && !real.starts_with(&files)
            {
                return Err(format!("refusing a path outside the cache: {p}"));
            }
            Ok(Target::Path(full))
        }
    }
}

/// Removes files under `files/` last modified longer than `max_age` ago, then empty directories.
pub fn prune(root: &Path, max_age: Duration) {
    let Some(cutoff) = SystemTime::now().checked_sub(max_age) else {
        return;
    };
    prune_dir(&root.join("files"), cutoff);
}

/// Returns whether `dir` is empty afterwards.
fn prune_dir(dir: &Path, cutoff: SystemTime) -> bool {
    let Ok(entries) = fs::read_dir(dir) else { return false };
    let mut empty = true;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            empty = false;
            continue;
        };
        let gone = if meta.is_dir() {
            prune_dir(&path, cutoff) && fs::remove_dir(&path).is_ok()
        } else {
            meta.modified().is_ok_and(|m| m < cutoff) && fs::remove_file(&path).is_ok()
        };
        empty &= gone;
    }
    empty
}

/// `_inbox`: opens every waiting request, then drops old copies. Problems become notifications.
pub fn receive() {
    let root = cache_root();
    for req in take(&root) {
        let result = resolve(&root, &req).and_then(|t| open::perform(&open::classify(&t)));
        if let Err(e) = result {
            herdr::notify("hopen", &e);
        }
    }
    prune(&root, PRUNE_AFTER);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::random_hex;
    use std::collections::HashSet;
    use std::fs::File;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopen-relay-{}", random_hex(8)));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn epoch() -> u64 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn size_limits() {
        let d = tmp();
        let big = d.join("big.bin");
        File::create(&big).unwrap().set_len(201 << 20).unwrap();
        let err = check_size(&big).unwrap_err();
        assert!(err.contains("201.0 MB") && err.contains("big.bin"), "{err}");

        let many = d.join("many");
        fs::create_dir(&many).unwrap();
        for i in 0..1001 {
            File::create(many.join(i.to_string())).unwrap();
        }
        assert!(check_size(&many).unwrap_err().contains("many"));

        let small = d.join("small");
        fs::create_dir_all(small.join("sub")).unwrap();
        fs::write(small.join("sub/a"), "hi").unwrap();
        assert_eq!(check_size(&small), Ok(()));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn resolve_refuses_escape() {
        let root = Path::new("/r");
        for bad in ["../x", "/etc/passwd", "files/h/../../x", "inbox/x", "files", ""] {
            assert!(resolve(root, &Request::Path(bad.into())).is_err(), "{bad}");
        }
        assert_eq!(
            resolve(root, &Request::Path("files/h/tmp/a".into())),
            Ok(Target::Path(PathBuf::from("/r/files/h/tmp/a")))
        );
        assert!(resolve(root, &Request::Url("file:///etc/passwd".into())).is_err());
        assert!(resolve(root, &Request::Url("https://example.com".into())).is_ok());
    }

    #[test]
    fn resolve_refuses_symlink_out_of_cache() {
        let root = tmp();
        fs::create_dir_all(root.join("files/h")).unwrap();
        std::os::unix::fs::symlink("/etc", root.join("files/h/out")).unwrap();
        assert!(resolve(&root, &Request::Path("files/h/out/passwd".into())).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn take_claims_each_request_once() {
        let root = tmp();
        fs::create_dir_all(root.join("inbox")).unwrap();
        let now = epoch();
        for i in 0..20 {
            let line = format!("{{\"url\":\"https://example.com/{i}\"}}\n");
            fs::write(root.join(format!("inbox/{now}-{i}.json")), line).unwrap();
        }
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let r = root.clone();
                std::thread::spawn(move || take(&r))
            })
            .collect();
        let all: Vec<Request> = workers.into_iter().flat_map(|w| w.join().unwrap()).collect();
        let unique: HashSet<_> = all.iter().map(|r| format!("{r:?}")).collect();
        assert_eq!((all.len(), unique.len()), (20, 20));
        assert_eq!(fs::read_dir(root.join("inbox")).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn take_is_oldest_first() {
        let root = tmp();
        fs::create_dir_all(root.join("inbox")).unwrap();
        let now = epoch();
        fs::write(
            root.join(format!("inbox/{now}-2.json")),
            r#"{"url":"https://example.com/b"}"#,
        )
        .unwrap();
        fs::write(
            root.join(format!("inbox/{}-1.json", now - 1)),
            r#"{"url":"https://example.com/a"}"#,
        )
        .unwrap();
        assert_eq!(
            take(&root),
            vec![
                Request::Url("https://example.com/a".into()),
                Request::Url("https://example.com/b".into())
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn take_drops_stale_requests_and_leftovers_unopened() {
        let root = tmp();
        let inbox = root.join("inbox");
        fs::create_dir_all(&inbox).unwrap();
        let now = epoch();
        fs::write(
            inbox.join(format!("{}-1.json", now - 121)),
            r#"{"url":"https://example.com/old"}"#,
        )
        .unwrap();
        fs::write(inbox.join("garbage.json"), r#"{"url":"https://example.com/odd"}"#).unwrap();
        fs::write(
            inbox.join(format!("{now}-2.json")),
            r#"{"url":"https://example.com/new"}"#,
        )
        .unwrap();
        let old = SystemTime::now() - Duration::from_secs(121);
        for name in ["1-1.json.taking", ".7.tmp"] {
            File::create(inbox.join(name)).unwrap().set_modified(old).unwrap();
        }
        fs::write(inbox.join(".8.tmp"), "being written").unwrap();
        assert_eq!(take(&root), vec![Request::Url("https://example.com/new".into())]);
        let left: Vec<_> = fs::read_dir(&inbox)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, vec![".8.tmp".to_string()]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dir_limit_message_gives_the_size() {
        let d = tmp();
        let many = d.join("many");
        fs::create_dir(&many).unwrap();
        for i in 0..1001 {
            File::create(many.join(i.to_string())).unwrap();
        }
        let err = check_size(&many).unwrap_err();
        assert!(err.contains("1001 files") && err.contains("0.0 MB"), "{err}");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn prune_removes_old_only() {
        let root = tmp();
        let old_dir = root.join("files/h/old");
        let new_dir = root.join("files/h/new");
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir_all(&new_dir).unwrap();
        let old = File::create(old_dir.join("a")).unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(8 * 24 * 3600))
            .unwrap();
        fs::write(new_dir.join("b"), "x").unwrap();
        prune(&root, PRUNE_AFTER);
        assert!(!old_dir.exists());
        assert!(new_dir.join("b").exists());
        assert!(root.join("files").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn source_host_is_one_safe_part() {
        let h = source_host();
        assert!(!h.is_empty() && !h.starts_with('.'));
        assert!(h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'));
    }
}
