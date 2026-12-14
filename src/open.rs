//! Opens or reveals a path or URL on this machine. Executables are revealed, never run.

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::detect::Target;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Open(PathBuf),
    Reveal(PathBuf),
    Browse(String),
    Missing(PathBuf),
}

pub fn classify(target: &Target) -> Action {
    match target {
        Target::Url(u) => Action::Browse(u.clone()),
        Target::Path(given) => {
            // Resolve symlinks and a trailing slash first: every check and the launch use the real path.
            let Ok(p) = &fs::canonicalize(given) else {
                return Action::Missing(given.clone());
            };
            let Ok(meta) = fs::metadata(p) else {
                return Action::Missing(given.clone());
            };
            let is_app = meta.is_dir() && p.extension().is_some_and(|e| e == "app");
            let runnable = meta.is_file() && (meta.permissions().mode() & 0o111 != 0 || starts_with_shebang(p));
            // Bundles such as `.prefPane`, `.saver` and `.workflow` are directories.
            if is_app || runnable || runs_when_opened(p) {
                Action::Reveal(p.clone())
            } else {
                Action::Open(p.clone())
            }
        }
    }
}

/// Extensions whose default app runs code or changes the system without an exec bit or `#!`:
/// macOS Terminal scripts, Java archives, Finder and web locations, Automator workflows,
/// installers, preference panes, screen savers and profiles; Linux desktop entries and AppImages.
/// One list for both platforms.
const RUNS_WHEN_OPENED: &[&str] = &[
    "terminal",
    "command",
    "tool",
    "jar",
    "fileloc",
    "inetloc",
    "workflow",
    "pkg",
    "mpkg",
    "prefpane",
    "saver",
    "mobileconfig",
    "desktop",
    "appimage",
];

fn runs_when_opened(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| RUNS_WHEN_OPENED.contains(&e.to_ascii_lowercase().as_str()))
}

fn starts_with_shebang(p: &Path) -> bool {
    let mut head = [0u8; 2];
    fs::File::open(p)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok_and(|()| &head == b"#!")
}

pub fn perform(action: &Action) -> Result<(), String> {
    // An opener must never see an argument that could parse as an option.
    match action {
        Action::Open(p) | Action::Reveal(p) if !p.is_absolute() => {
            return Err(format!("refusing a relative path: {}", p.display()));
        }
        Action::Browse(u) if !(u.starts_with("http://") || u.starts_with("https://")) => {
            return Err(format!("refusing a non-http url: {u}"));
        }
        _ => {}
    }
    match action {
        Action::Open(p) => launch(&[p.as_os_str()]),
        Action::Browse(u) => launch(&[u.as_ref()]),
        Action::Reveal(p) if cfg!(target_os = "macos") => launch(&["-R".as_ref(), p.as_os_str()]),
        Action::Reveal(p) => launch(&[p.parent().unwrap_or(Path::new("/")).as_os_str()]),
        Action::Missing(p) => Err(format!("not found: {}", p.display())),
    }
}

fn launch(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    match Command::new(opener).args(args).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{opener} exited with {s}")),
        Err(e) => Err(format!("{opener}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::random_hex;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopen-open-{}", random_hex(8)));
        fs::create_dir_all(&d).unwrap();
        fs::canonicalize(d).unwrap() // /var is a symlink on macOS; classify reports real paths
    }

    fn file(dir: &Path, name: &str, body: &str, mode: u32) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, body).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
        p
    }

    fn classify_path(p: &Path) -> Action {
        classify(&Target::Path(p.to_path_buf()))
    }

    #[test]
    fn plain_file_opens() {
        let d = tmp();
        let p = file(&d, "a.txt", "hello", 0o644);
        assert_eq!(classify_path(&p), Action::Open(p));
    }

    #[test]
    fn directory_opens() {
        let d = tmp();
        assert_eq!(classify_path(&d), Action::Open(d.clone()));
    }

    #[test]
    fn exec_bit_reveals() {
        let d = tmp();
        let p = file(&d, "tool", "binary", 0o755);
        assert_eq!(classify_path(&p), Action::Reveal(p));
    }

    #[test]
    fn shebang_reveals() {
        let d = tmp();
        let p = file(&d, "run.sh", "#!/bin/sh\necho hi\n", 0o644);
        assert_eq!(classify_path(&p), Action::Reveal(p));
    }

    #[test]
    fn app_bundle_reveals() {
        let d = tmp();
        let p = d.join("X.app");
        fs::create_dir(&p).unwrap();
        assert_eq!(classify_path(&p), Action::Reveal(p));
    }

    #[test]
    fn files_that_run_when_opened_reveal() {
        let d = tmp();
        for name in [
            "a.command",
            "b.TERMINAL",
            "c.jar",
            "d.inetloc",
            "e.pkg",
            "f.prefPane",
            "g.desktop",
            "h.AppImage",
        ] {
            let p = file(&d, name, "data", 0o644);
            assert_eq!(classify_path(&p), Action::Reveal(p), "{name}");
        }
    }

    #[test]
    fn bundle_directory_that_runs_when_opened_reveals() {
        let d = tmp();
        let p = d.join("X.prefPane");
        fs::create_dir(&p).unwrap();
        assert_eq!(classify_path(&p), Action::Reveal(p));
    }

    #[test]
    fn symlink_to_file_that_runs_when_opened_reveals() {
        let d = tmp();
        let target = file(&d, "x.command", "echo hi", 0o644);
        let link = d.join("notes.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(classify_path(&link), Action::Reveal(target));
    }

    #[test]
    fn missing_is_missing() {
        let p = tmp().join("nope");
        assert_eq!(classify_path(&p), Action::Missing(p));
    }

    #[test]
    fn symlink_to_app_bundle_reveals() {
        let d = tmp();
        let app = d.join("Y.app");
        fs::create_dir(&app).unwrap();
        let link = d.join("x");
        std::os::unix::fs::symlink(&app, &link).unwrap();
        let real = fs::canonicalize(&app).unwrap();
        assert_eq!(classify_path(&link), Action::Reveal(real));
    }

    #[test]
    fn symlink_to_executable_reveals() {
        let d = tmp();
        let exe = file(&d, "tool", "binary", 0o755);
        let link = d.join("doc.txt");
        std::os::unix::fs::symlink(&exe, &link).unwrap();
        assert_eq!(classify_path(&link), Action::Reveal(fs::canonicalize(&exe).unwrap()));
    }

    #[test]
    fn directory_with_exec_bits_opens() {
        let d = tmp();
        let sub = d.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(classify_path(&sub), Action::Open(fs::canonicalize(&sub).unwrap()));
    }

    #[test]
    fn app_bundle_with_trailing_slash_reveals() {
        let d = tmp();
        fs::create_dir(d.join("X.app")).unwrap();
        let slashed = PathBuf::from(format!("{}/X.app/", d.display()));
        assert_eq!(
            classify_path(&slashed),
            Action::Reveal(fs::canonicalize(d.join("X.app")).unwrap())
        );
    }

    #[test]
    fn perform_refuses_relative_paths_and_non_http_urls() {
        assert!(perform(&Action::Open("-x".into())).is_err());
        assert!(perform(&Action::Reveal("-R".into())).is_err());
        assert!(perform(&Action::Browse("-x".into())).is_err());
    }

    #[test]
    fn url_browses() {
        let u = "https://example.com/x".to_string();
        assert_eq!(classify(&Target::Url(u.clone())), Action::Browse(u));
    }
}
