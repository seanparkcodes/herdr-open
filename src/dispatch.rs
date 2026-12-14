//! One entry for every trigger (Ctrl+click, the picker, `hopen open`): open the target on the
//! machine that clicked, here or relayed. Problems become herdr notifications.

use crate::detect::Target;
use crate::route::{self, Client, Route};
use crate::{herdr, open, relay};

/// Opens `target` where the click came from. Returns whether it opened or was handed off; a
/// failure has already been shown as a notification.
pub fn open_target(target: Target) -> bool {
    let result = match where_to_open() {
        Route::Here => open::perform(&open::classify(&target)),
        Route::Relay(m) => {
            // The picker overlay stays up until this returns; this line keeps it from looking stuck.
            let name = match &target {
                Target::Path(p) => p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned(),
                Target::Url(u) => u.clone(),
            };
            eprintln!("hopen: sending {name} to {}…", m.label);
            relay::send(&target, &m)
        }
        Route::Unknown { addr } => Err(format!(
            "clicked from {addr}, which is not a saved machine here; add it with herdr machine add"
        )),
    };
    if let Err(e) = &result {
        herdr::notify("hopen", e);
    }
    result.is_ok()
}

/// Reads the idle time and the saved machines only when they can change the answer: matching
/// machines costs `ssh -G` and DNS lookups, so it waits until a remote client is known to have clicked.
fn where_to_open() -> Route {
    let clients = route::attached_clients();
    if !clients.iter().any(|c| matches!(c, Client::Remote { .. })) {
        return Route::Here;
    }
    let idle = if clients.iter().any(|c| matches!(c, Client::Local { .. })) {
        let idle = route::local_idle_s();
        if route::decide(&clients, idle, &[]) == Route::Here {
            return Route::Here;
        }
        idle
    } else {
        None
    };
    route::decide(&clients, idle, &route::saved_machines())
}
