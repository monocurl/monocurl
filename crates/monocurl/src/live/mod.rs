//! the live bridge server: lets editors, language servers, agents and scripts follow and drive
//! this app over a local socket. protocol types live in the `live_protocol` crate; the spec is
//! `docs/live-protocol.md`.
//!
//! - `hub.rs`: thread-safe mirror of every open document plus the connected clients
//! - `server.rs`: tcp listener and per-connection request handling (plain threads)
//! - `commands.rs`: requests that must run on the gpui thread (open, seek, set text, capture)
//! - `document_view/live.rs`: how a document view publishes its state into the hub

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui::{App, Entity, Global};

use crate::state::window_state::{ActiveScreen, WindowState};

mod commands;
mod hub;
mod server;

use commands::AppCommand;
pub(crate) use commands::run_command_loop;
use hub::Hub;

pub(crate) struct LiveHub {
    hub: Arc<Hub>,
    /// taken by the window, which carries out the commands
    commands: Mutex<Option<UnboundedReceiver<AppCommand>>>,
    discovery_file: PathBuf,
}

impl Global for LiveHub {}

impl LiveHub {
    /// starts listening unless `MONOCURL_LIVE=0`; failures only disable the bridge
    pub fn init(version: &str, cx: &mut App) {
        if std::env::var(live_protocol::discovery::ENV_DISABLE).is_ok_and(|value| value == "0") {
            log::info!(
                "live bridge disabled by {}",
                live_protocol::discovery::ENV_DISABLE
            );
            return;
        }

        let hub = Arc::new(Hub::default());
        let (command_tx, command_rx) = unbounded();
        match server::start(hub.clone(), command_tx, version) {
            Ok(discovery_file) => {
                cx.set_global(LiveHub {
                    hub,
                    commands: Mutex::new(Some(command_rx)),
                    discovery_file,
                });
                cx.on_app_quit(|cx| {
                    if let Some(live) = cx.try_global::<LiveHub>() {
                        let _ = std::fs::remove_file(&live.discovery_file);
                    }
                    async {}
                })
                .detach();
            }
            Err(error) => log::warn!("live bridge unavailable: {error:#}"),
        }
    }

    pub fn is_running(cx: &App) -> bool {
        cx.has_global::<LiveHub>()
    }

    pub(crate) fn hub(cx: &App) -> Option<Arc<Hub>> {
        cx.try_global::<LiveHub>().map(|live| live.hub.clone())
    }

    fn take_commands(cx: &App) -> Option<UnboundedReceiver<AppCommand>> {
        cx.try_global::<LiveHub>()
            .and_then(|live| live.commands.lock().ok()?.take())
    }
}

/// mirrors the open tabs into the hub. the window calls it whenever its state changes;
/// commands call it directly so a reply never races ahead of the tab list
pub(crate) fn publish_open_documents(state: &Entity<WindowState>, cx: &App) {
    let Some(hub) = LiveHub::hub(cx) else {
        return;
    };
    let state = state.read(cx);
    let active = match &state.screen {
        ActiveScreen::Document(doc) => Some(doc.path.clone()),
        ActiveScreen::Home => None,
    };
    hub.set_open_documents(
        state
            .open_documents()
            .map(|doc| {
                (
                    doc.view.entity_id(),
                    doc.path.clone(),
                    active.as_ref() == Some(&doc.path),
                )
            })
            .collect(),
    );
}

/// absolute and symlink-free where possible, so the same file always compares equal
pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}
