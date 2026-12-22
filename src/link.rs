//! Link parsing: `file://` URLs to local paths, and `path:line:col` suffix stripping.

use std::path::{Path, PathBuf};

/// Local path of a `file://` URL. Only an empty host or `localhost` is accepted.
pub fn file_url_path(url: &str) -> Result<PathBuf, String> {
    let (scheme, rest) = url.split_once(':').ok_or_else(|| format!("not a file URL: {url}"))?;
    if !scheme.eq_ignore_ascii_case("file") {
        return Err(format!("not a file URL: {url}"));
    }
    let rest = rest
        .strip_prefix("//")
        .ok_or_else(|| format!("file URL has no authority: {url}"))?;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (host, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return Err(format!("file URL names another host: {host}"));
    }
    if !path.starts_with('/') {
        return Err(format!("file URL path is not absolute: {url}"));
    }
    percent_decode(path).map(PathBuf::from)
}

fn percent_decode(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s
                .get(i + 1..i + 3)
                .ok_or_else(|| format!("bad percent escape in {s}"))?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| format!("bad percent escape in {s}"))?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("path is not valid UTF-8: {s}"))
}

/// `path` itself if it exists, else `path` without a trailing `:N` or `:N:M` and its line `N`,
/// else `path` unchanged.
pub fn split_location(path: &Path, exists: &dyn Fn(&Path) -> bool) -> (PathBuf, Option<u32>) {
    let unchanged = (path.to_path_buf(), None);
    let Some(s) = path.to_str().filter(|_| !exists(path)) else {
        return unchanged;
    };
    let mut parts = Vec::new();
    let mut end = s.len();
    for _ in 0..2 {
        match s[..end].rsplit_once(':') {
            Some((head, num)) if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) => {
                parts.push(num);
                end = head.len();
            }
            _ => break,
        }
    }
    // `path:N:M` gives `[M, N]`, `path:N` gives `[N]`: the line is the last number found.
    match parts.last() {
        Some(line) => (PathBuf::from(&s[..end]), line.parse().ok()),
        None => unchanged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_host() {
        assert_eq!(file_url_path("file:///tmp/a.jpg").unwrap(), PathBuf::from("/tmp/a.jpg"));
    }
    #[test]
    fn localhost_host() {
        assert_eq!(
            file_url_path("file://localhost/tmp/a").unwrap(),
            PathBuf::from("/tmp/a")
        );
    }
    #[test]
    fn other_host_refused() {
        assert!(file_url_path("file://server/tmp/a").unwrap_err().contains("server"));
    }
    #[test]
    fn decodes_percent_utf8() {
        assert_eq!(
            file_url_path("file:///tmp/%EC%8A%A4%ED%81%AC%EB%A6%B0%20%31.png").unwrap(),
            PathBuf::from("/tmp/스크린 1.png")
        );
    }
    #[test]
    fn drops_fragment_and_query() {
        assert_eq!(
            file_url_path("file:///tmp/a.md#L3").unwrap(),
            PathBuf::from("/tmp/a.md")
        );
        assert_eq!(
            file_url_path("file:///tmp/a.md?x=1#L3").unwrap(),
            PathBuf::from("/tmp/a.md")
        );
    }
    #[test]
    fn not_file_scheme() {
        assert!(file_url_path("https://example.com/a").is_err());
    }
    #[test]
    fn relative_and_bad_utf8_refused() {
        assert!(file_url_path("file:relative/a").is_err());
        assert!(file_url_path("file:///tmp/%FF").is_err());
    }
    #[test]
    fn split_location_returns_line() {
        let exists = |p: &Path| p == Path::new("/tmp/a.rs");
        assert_eq!(
            split_location(Path::new("/tmp/a.rs:12:3"), &exists),
            (PathBuf::from("/tmp/a.rs"), Some(12))
        );
        assert_eq!(
            split_location(Path::new("/tmp/a.rs:12"), &exists),
            (PathBuf::from("/tmp/a.rs"), Some(12))
        );
        assert_eq!(
            split_location(Path::new("/tmp/a.rs"), &exists),
            (PathBuf::from("/tmp/a.rs"), None)
        );
        let real = |p: &Path| p == Path::new("/tmp/b:1");
        assert_eq!(
            split_location(Path::new("/tmp/b:1"), &real),
            (PathBuf::from("/tmp/b:1"), None)
        );
    }
}
