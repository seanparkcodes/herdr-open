//! Decides which machine a click came from: the attached herdr clients, this machine's input
//! idle time and the saved machines.

use std::net::{IpAddr, ToSocketAddrs};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::herdr;
use crate::util::run;

/// A herdr client attached to this server; `age_s` is seconds since its process started.
#[derive(Debug, Clone, PartialEq)]
pub enum Client {
    Local { age_s: u64 },
    Remote { addr: String, age_s: u64 },
}

/// A saved, enabled machine and every address its SSH target resolves to.
#[derive(Debug, Clone, PartialEq)]
pub struct Machine {
    pub label: String,
    pub target: String,
    pub addrs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    Here,
    Relay(Machine),
    Unknown { addr: String },
}

/// Under this many idle seconds, input on this machine made the click.
const LOCAL_ACTIVE_S: f64 = 2.0;

pub fn decide(clients: &[Client], idle_s: Option<f64>, machines: &[Machine]) -> Route {
    let newest_remote = clients
        .iter()
        .filter_map(|c| match c {
            Client::Remote { addr, age_s } => Some((addr, *age_s)),
            Client::Local { .. } => None,
        })
        .min_by_key(|(_, age)| *age);
    let Some((addr, _)) = newest_remote else {
        return Route::Here;
    };
    let has_local = clients.iter().any(|c| matches!(c, Client::Local { .. }));
    if has_local && idle_s.is_none_or(|s| s < LOCAL_ACTIVE_S) {
        return Route::Here;
    }
    match machines.iter().find(|m| m.addrs.iter().any(|a| same_addr(a, addr))) {
        Some(m) => Route::Relay(m.clone()),
        None => Route::Unknown { addr: addr.clone() },
    }
}

/// Compares two addresses as IPs when both parse (ignoring zone ids and IPv4-mapped form), else as text.
fn same_addr(a: &str, b: &str) -> bool {
    fn ip(s: &str) -> Option<IpAddr> {
        s.split('%').next()?.parse::<IpAddr>().ok().map(|i| i.to_canonical())
    }
    match (ip(a), ip(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// Parses ps `etime` (`[[dd-]hh:]mm:ss`) into seconds.
fn parse_etime(s: &str) -> Option<u64> {
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, s),
    };
    let mut secs = 0;
    for part in rest.split(':') {
        secs = secs * 60 + part.parse::<u64>().ok()?;
    }
    Some(days * 86400 + secs)
}

struct PsLine<'a> {
    pid: u64,
    age_s: u64,
    tty: &'a str,
    args: Vec<&'a str>,
}

/// Parses one `ps -o pid=,etime=,tty=,command=` line.
fn parse_ps_line(line: &str) -> Option<PsLine<'_>> {
    let mut it = line.split_whitespace();
    let pid = it.next()?.parse().ok()?;
    let age_s = parse_etime(it.next()?)?;
    let tty = it.next()?;
    Some(PsLine {
        pid,
        age_s,
        tty,
        args: it.collect(),
    })
}

enum Kind {
    Bridge,
    LocalTui,
}

/// Whether a command line is a herdr remote-client bridge or an interactive local herdr client.
fn classify(l: &PsLine) -> Option<Kind> {
    let prog = l.args.first()?;
    if prog.rsplit('/').next() != Some("herdr") {
        return None;
    }
    let rest = &l.args[1..];
    if rest.first() == Some(&"remote-client-bridge") {
        return Some(Kind::Bridge);
    }
    if l.tty == "?" || l.tty == "??" {
        return None;
    }
    // A bare word is a subcommand, unless it is the value of the flag before it.
    let mut prev_flag = false;
    for a in rest {
        if a.starts_with('-') {
            prev_flag = !a.contains('=');
        } else if prev_flag {
            prev_flag = false;
        } else {
            return None;
        }
    }
    Some(Kind::LocalTui)
}

/// The first field of an `SSH_CONNECTION` value: the client's address.
fn ssh_client_addr(v: &str) -> Option<String> {
    v.split_whitespace().next().map(String::from)
}

pub fn attached_clients() -> Vec<Client> {
    let uid = unsafe { libc::getuid() }.to_string();
    let (ok, out) = run(
        Command::new("ps").args(["-U", &uid, "-o", "pid=,etime=,tty=,command="]),
        None,
    );
    if !ok {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out);
    text.lines()
        .filter_map(|line| {
            let l = parse_ps_line(line)?;
            match classify(&l)? {
                Kind::Bridge => {
                    let addr = ssh_client_addr(&process_env_var(l.pid, "SSH_CONNECTION")?)?;
                    Some(Client::Remote { addr, age_s: l.age_s })
                }
                Kind::LocalTui => Some(Client::Local { age_s: l.age_s }),
            }
        })
        .collect()
}

/// The value of an environment variable of another process of this user.
fn process_env_var(pid: u64, name: &str) -> Option<String> {
    if cfg!(target_os = "linux") {
        let env = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        let prefix = format!("{name}=");
        return env
            .split(|&b| b == 0)
            .find_map(|kv| std::str::from_utf8(kv).ok()?.strip_prefix(&prefix).map(String::from));
    }
    let (ok, out) = run(
        Command::new("ps").args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()]),
        None,
    );
    if !ok {
        return None;
    }
    env_from_ps_line(&String::from_utf8_lossy(&out), name)
}

/// Finds `NAME=value` in a `ps -E` command line; the value ends before the next `UPPER_CASE=`.
fn env_from_ps_line(line: &str, name: &str) -> Option<String> {
    let marker = format!(" {name}=");
    let start = line.find(&marker)? + marker.len();
    let rest = &line[start..];
    let end = rest
        .match_indices(' ')
        .find(|(i, _)| {
            rest[i + 1..].split_once('=').is_some_and(|(k, _)| {
                !k.is_empty()
                    && k.chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            })
        })
        .map(|(i, _)| i)
        .unwrap_or(rest.trim_end().len());
    Some(rest[..end].to_string())
}

/// Seconds since the last keyboard or mouse input on this machine (macOS only).
pub fn local_idle_s() -> Option<f64> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let (ok, out) = run(Command::new("ioreg").args(["-c", "IOHIDSystem"]), None);
    if !ok {
        return None;
    }
    parse_hid_idle(&String::from_utf8_lossy(&out))
}

fn parse_hid_idle(text: &str) -> Option<f64> {
    let rest = text.split("\"HIDIdleTime\" =").nth(1)?;
    let ns: u64 = rest.split_whitespace().next()?.parse().ok()?;
    Some(ns as f64 / 1e9)
}

/// The `hostname` value of `ssh -G` output.
fn parse_ssh_hostname(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix("hostname ").map(|h| h.trim().to_string()))
}

/// How long all name lookups together may take before late answers are dropped.
const RESOLVE_DEADLINE: Duration = Duration::from_secs(2);

/// The addresses known without resolving, and whether the host still needs a DNS lookup.
fn base_addrs(host: &str) -> (Vec<String>, bool) {
    (vec![host.to_string()], host.parse::<IpAddr>().is_err())
}

pub fn saved_machines() -> Vec<Machine> {
    let Some(list) = herdr::json(&["machine", "list", "--json"]) else {
        return Vec::new();
    };
    let Some(items) = list.as_array() else {
        return Vec::new();
    };
    let mut machines = Vec::new();
    let (tx, rx) = mpsc::channel::<(usize, Vec<String>)>();
    let mut pending = 0;
    for m in items.iter().filter(|m| m["enabled"].as_bool() == Some(true)) {
        let Some(target) = m["target"].as_str().map(String::from) else {
            continue;
        };
        let label = m["label"].as_str().unwrap_or(&target).to_string();
        let (ok, out) = run(Command::new("ssh").args(["-G", "--", &target]), None);
        let host = if ok {
            parse_ssh_hostname(&String::from_utf8_lossy(&out))
        } else {
            None
        };
        let host = host.unwrap_or_else(|| target.clone());
        let (addrs, resolve) = base_addrs(&host);
        if resolve {
            let (tx, idx) = (tx.clone(), machines.len());
            std::thread::spawn(move || {
                let ips = (host.as_str(), 22)
                    .to_socket_addrs()
                    .map(|r| r.map(|a| a.ip().to_string()).collect())
                    .unwrap_or_default();
                let _ = tx.send((idx, ips));
            });
            pending += 1;
        }
        machines.push(Machine { label, target, addrs });
    }
    drop(tx);
    let deadline = Instant::now() + RESOLVE_DEADLINE;
    while pending > 0 {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok((idx, ips)) = rx.recv_timeout(left) else {
            break;
        };
        pending -= 1;
        for ip in ips {
            if !machines[idx].addrs.contains(&ip) {
                machines[idx].addrs.push(ip);
            }
        }
    }
    machines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(addr: &str, age_s: u64) -> Client {
        Client::Remote {
            addr: addr.into(),
            age_s,
        }
    }
    fn machine(label: &str, addr: &str) -> Machine {
        Machine {
            label: label.into(),
            target: label.into(),
            addrs: vec![addr.into()],
        }
    }

    #[test]
    fn no_clients_is_here() {
        assert_eq!(decide(&[], None, &[]), Route::Here);
    }

    #[test]
    fn only_local_is_here() {
        assert_eq!(decide(&[Client::Local { age_s: 9 }], Some(30.0), &[]), Route::Here);
    }

    #[test]
    fn only_remote_relays() {
        let m = machine("laptop", "100.64.0.2");
        assert_eq!(
            decide(&[remote("100.64.0.2", 5)], None, std::slice::from_ref(&m)),
            Route::Relay(m)
        );
    }

    #[test]
    fn local_recent_input_wins() {
        let c = [Client::Local { age_s: 9 }, remote("100.64.0.2", 5)];
        assert_eq!(decide(&c, Some(0.5), &[machine("laptop", "100.64.0.2")]), Route::Here);
    }

    #[test]
    fn local_idle_relays() {
        let m = machine("laptop", "100.64.0.2");
        let c = [Client::Local { age_s: 9 }, remote("100.64.0.2", 5)];
        assert_eq!(decide(&c, Some(30.0), std::slice::from_ref(&m)), Route::Relay(m));
    }

    #[test]
    fn linux_local_wins() {
        let c = [Client::Local { age_s: 9 }, remote("100.64.0.2", 5)];
        assert_eq!(decide(&c, None, &[machine("laptop", "100.64.0.2")]), Route::Here);
    }

    #[test]
    fn newest_remote_chosen() {
        let a = machine("old", "100.64.0.2");
        let b = machine("new", "100.64.0.3");
        let c = [remote("100.64.0.2", 100), remote("100.64.0.3", 5)];
        assert_eq!(decide(&c, None, &[a, b.clone()]), Route::Relay(b));
    }

    #[test]
    fn unknown_address_is_reported() {
        let r = decide(&[remote("100.64.0.9", 1)], None, &[machine("laptop", "100.64.0.2")]);
        assert_eq!(
            r,
            Route::Unknown {
                addr: "100.64.0.9".into()
            }
        );
    }

    #[test]
    fn etime_parses() {
        assert_eq!(parse_etime("05:02"), Some(302));
        assert_eq!(parse_etime("1-02:03:04"), Some(93784));
        assert_eq!(parse_etime("x"), None);
    }

    fn kind(line: &str) -> Option<Kind> {
        classify(&parse_ps_line(line)?)
    }

    #[test]
    fn ps_lines_classify() {
        assert!(matches!(
            kind(" 12 05:02 ??  /x/herdr remote-client-bridge --idle-timeout-v1"),
            Some(Kind::Bridge)
        ));
        assert!(matches!(kind(" 13 01:00 ttys003 /x/herdr"), Some(Kind::LocalTui)));
        assert!(matches!(
            kind(" 13 01:00 ttys003 herdr --session s1"),
            Some(Kind::LocalTui)
        ));
        assert!(kind(" 14 01:00 ?? /x/herdr server").is_none());
        assert!(kind(" 14 01:00 ttys004 /x/herdr machine list").is_none());
        assert!(kind(" 15 01:00 ttys004 /bin/zsh -l").is_none());
        assert!(kind(" 16 01:00 ?? /x/herdr").is_none());
    }

    #[test]
    fn ps_env_and_ioreg_and_ssh_parse() {
        let line = "herdr remote-client-bridge HOME=/h SSH_CONNECTION=100.64.0.2 5000 100.64.0.1 22 TERM=x";
        let v = env_from_ps_line(line, "SSH_CONNECTION").unwrap();
        assert_eq!(ssh_client_addr(&v).as_deref(), Some("100.64.0.2"));
        assert_eq!(parse_hid_idle("  | |   \"HIDIdleTime\" = 2500000000\n"), Some(2.5));
        assert_eq!(
            parse_ssh_hostname("user x\nhostname 100.64.0.2\nport 22\n").as_deref(),
            Some("100.64.0.2")
        );
    }

    #[test]
    fn ip_hostname_needs_no_resolution() {
        assert_eq!(base_addrs("100.64.0.2"), (vec!["100.64.0.2".to_string()], false));
        assert_eq!(base_addrs("server.example"), (vec!["server.example".to_string()], true));
    }

    #[test]
    fn addresses_compare_as_ips() {
        assert!(same_addr("::ffff:100.64.0.2", "100.64.0.2"));
        assert!(same_addr("fe80::1%en0", "fe80::1"));
        assert!(!same_addr("100.64.0.2", "100.64.0.3"));
        assert!(same_addr("server", "server"));
        let m = machine("laptop", "100.64.0.2");
        assert_eq!(
            decide(&[remote("::ffff:100.64.0.2", 1)], None, std::slice::from_ref(&m)),
            Route::Relay(m)
        );
    }
}
