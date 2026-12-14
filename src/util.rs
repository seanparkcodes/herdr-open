//! Small shared helpers: errors, paths, private files, subprocesses.

use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn die(msg: impl AsRef<str>) -> ! {
    eprintln!("hopen: {}", msg.as_ref());
    std::process::exit(1)
}

pub fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap_or_else(|| die("HOME is not set")))
}

pub fn var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.is_empty())
}

/// This machine's short hostname (up to the first dot), as `hostname -s` prints it.
pub fn short_hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length; gethostname writes at most that many bytes.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let name = String::from_utf8_lossy(&buf[..end]);
    let short = name.split('.').next().unwrap_or("").trim();
    (!short.is_empty()).then(|| short.to_string())
}

/// A directory only this user can enter.
pub fn private_dir(p: &Path) {
    fs::create_dir_all(p).unwrap_or_else(|e| die(format!("{}: {e}", p.display())));
    let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o700));
}

/// Writes a 0600 file atomically (temp file in the same directory, then rename).
pub fn write_private(path: &Path, data: &[u8]) {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .unwrap_or_else(|e| die(format!("{}: {e}", tmp.display())));
    f.write_all(data)
        .unwrap_or_else(|e| die(format!("{}: {e}", tmp.display())));
    drop(f);
    fs::rename(&tmp, path).unwrap_or_else(|e| die(format!("{}: {e}", path.display())));
}

/// Runs a command, feeding `input` on stdin, and returns (success, stdout).
pub fn run(cmd: &mut Command, input: Option<&[u8]>) -> (bool, Vec<u8>) {
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return (false, Vec::new());
    };
    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = stdin.write_all(data);
    }
    match child.wait_with_output() {
        Ok(out) => (out.status.success(), out.stdout),
        Err(_) => (false, Vec::new()),
    }
}

/// Random lowercase hex from the kernel.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut buf);
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}
