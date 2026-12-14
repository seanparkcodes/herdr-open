//! herdr integration: the herdr binary, JSON queries and notifications.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

use crate::util::{run, var};

pub const PLUGIN_ID: &str = "agent.hopen";

pub fn bin() -> PathBuf {
    var("HERDR_BIN_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("herdr"))
}

pub fn json(args: &[&str]) -> Option<Value> {
    let (ok, out) = run(Command::new(bin()).args(args), None);
    if !ok {
        return None;
    }
    serde_json::from_slice(&out).ok()
}

/// Shows a herdr notification; outside herdr (or when herdr fails) prints to stderr instead.
pub fn notify(title: &str, body: &str) {
    let (ok, _) = run(
        Command::new(bin()).args(["notification", "show", title, "--body", body]),
        None,
    );
    if !ok {
        eprintln!("hopen: {title}: {body}");
    }
}
