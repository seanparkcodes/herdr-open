//! hopen: open file paths and URLs from agent output, also from remote machines.

mod detect;
mod dispatch;
mod edit;
mod herdr;
mod link;
mod open;
mod picker;
mod relay;
mod route;
mod util;

use detect::Target;
use dispatch::Request;

const HELP: &str = "hopen: open file paths and URLs from agent output, also from remote machines

usage:
  hopen open <path|url>   open a path, file:// URL or http(s) URL on the machine you sit at
  hopen help              show this help

herdr plugin entry points (run by herdr, not by hand): _link, _pick, _picker, _editor, _inbox";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => println!("{HELP}"),
        Some("open") => match args.get(1) {
            Some(arg) => cmd_open(arg),
            None => util::die("usage: hopen open <path|url>"),
        },
        Some("_inbox") => relay::receive(),
        // Internal, not in the help: relays straight to `<label>` over `<ssh-target>` (guards, manual checks).
        Some("_send") => match &args[1..] {
            [label, target, arg] => cmd_send(label, target, arg),
            _ => util::die("usage: hopen _send <label> <ssh-target> <path|url>"),
        },
        Some("_pick") => picker::pick(),
        Some("_picker") => picker::picker(),
        Some("_link") => cmd_link(),
        Some("_editor") => edit::editor_main(),
        Some(other) => util::die(format!("unknown command {other:?}; try `hopen help`")),
    }
}

/// `http(s)` URLs become `Url`; a `file://` URL is read like a Ctrl+click; anything else is a path
/// (`~` expanded, relative to the current directory). A path's `:N` is returned as its line.
fn parse_target(arg: &str) -> Result<(Target, Option<u32>), String> {
    if arg.starts_with("http://") || arg.starts_with("https://") {
        return Ok((Target::Url(arg.to_string()), None));
    }
    let located = |p: &std::path::Path| {
        let (path, line) = link::split_location(p, &|p| p.exists());
        (Target::Path(path), line)
    };
    if arg.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://")) {
        return Ok(located(&link::file_url_path(arg)?));
    }
    let path = match arg.strip_prefix("~/") {
        Some(rest) => util::home().join(rest),
        None if arg == "~" => util::home(),
        None => std::path::PathBuf::from(arg),
    };
    std::path::absolute(&path)
        .map(|p| located(&p))
        .map_err(|e| format!("{arg}: {e}"))
}

/// Exits 1 when the target could not be opened (the reason is already a notification), so scripts see it.
/// Inside a herdr pane a text file opens in an editor beside that pane, as a click would.
fn cmd_open(arg: &str) {
    let (target, line) = parse_target(arg).unwrap_or_else(|e| util::die(e));
    let req = Request {
        line,
        how: None,
        origin: util::var("HERDR_PANE_ID"),
    };
    if !dispatch::open_target(target, req) {
        std::process::exit(1);
    }
}

/// `_link`: the `file://` URL herdr passes for a Ctrl+click, in the pane the click focused.
/// Problems are notifications; exits 0.
fn cmd_link() {
    let path = util::var("HERDR_PLUGIN_CLICKED_URL")
        .ok_or_else(|| "HERDR_PLUGIN_CLICKED_URL is not set".to_string())
        .and_then(|url| link::file_url_path(&url));
    match path {
        Ok(p) => {
            let (path, line) = link::split_location(&p, &|p| p.exists());
            let origin = util::var("HERDR_PLUGIN_CONTEXT_JSON")
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|c| c["focused_pane_id"].as_str().map(String::from));
            let req = Request {
                line,
                how: None,
                origin,
            };
            dispatch::open_target(Target::Path(path), req);
        }
        Err(e) => herdr::notify("hopen", &e),
    }
}

fn cmd_send(label: &str, target: &str, arg: &str) {
    let to = route::Machine {
        label: label.to_string(),
        target: target.to_string(),
        addrs: Vec::new(),
    };
    let (what, _) = parse_target(arg).unwrap_or_else(|e| util::die(e));
    if let Err(e) = relay::send(&what, &to) {
        util::die(e);
    }
}
