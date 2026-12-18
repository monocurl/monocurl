//! requests that change the app run on the gpui thread: connection threads send an
//! `AppCommand` and block on its reply

use std::{path::PathBuf, sync::mpsc};

use futures::StreamExt;
use gpui::{AsyncWindowContext, Entity, WeakEntity, Window};
use live_protocol::{
    rpc::RpcError,
    types::{CaptureParams, CaptureResult, DocumentKind, DocumentSummary},
};
use serde_json::Value;

use super::{LiveHub, normalize_path};
use crate::{
    document_view::OpenDocument,
    state::window_state::{ActiveScreen, WindowState},
    window::MonocurlWindow,
};

pub(crate) type Reply = mpsc::Sender<Result<Value, RpcError>>;

pub(crate) enum AppCommandKind {
    Open {
        path: PathBuf,
        focus: bool,
    },
    Close {
        path: PathBuf,
    },
    SetText {
        path: PathBuf,
        text: String,
    },
    Seek {
        path: PathBuf,
        slide: usize,
        time: Option<f64>,
    },
    SetPlaying {
        path: PathBuf,
        playing: bool,
    },
    Capture(CaptureParams),
}

pub(crate) struct AppCommand {
    pub kind: AppCommandKind,
    pub reply: Reply,
}

fn find_document(state: &WindowState, path: &std::path::Path) -> Option<OpenDocument> {
    let wanted = normalize_path(path);
    state
        .open_documents()
        .find(|doc| normalize_path(&doc.path) == wanted)
        .cloned()
}

fn ok(value: impl serde::Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(value)
        .map_err(|error| RpcError::new(RpcError::INTERNAL_ERROR, error.to_string()))
}

/// mirrors the open tabs into the hub and carries out live commands until the window closes
pub(crate) async fn run_command_loop(
    window_state: Entity<WindowState>,
    this: WeakEntity<MonocurlWindow>,
    cx: &mut AsyncWindowContext,
) {
    let Some(mut commands) = cx.update(|_, cx| LiveHub::take_commands(cx)).ok().flatten() else {
        return;
    };

    while let Some(command) = commands.next().await {
        if this.upgrade().is_none() {
            break;
        }
        let window_state = window_state.clone();
        let reply = command.reply.clone();
        let handled = cx.update(|window, cx| execute(command, &window_state, window, cx));
        if handled.is_err() {
            let _ = reply.send(Err(RpcError::new(
                RpcError::FAILED,
                "the window is closing",
            )));
            break;
        }
    }
}

fn execute(
    command: AppCommand,
    window_state: &Entity<WindowState>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let AppCommand { kind, reply } = command;
    let not_open = |path: &std::path::Path| Err(RpcError::not_open(path));

    let result = match kind {
        AppCommandKind::Open { path, focus } => open(path, focus, window_state, window, cx),
        AppCommandKind::Close { path } => match find_document(window_state.read(cx), &path) {
            Some(doc) => {
                window_state.update(cx, |state, cx| state.close_tab(&doc.path, cx, window));
                ok(Value::Object(Default::default()))
            }
            None => not_open(&path),
        },
        AppCommandKind::SetText { path, text } => match find_document(window_state.read(cx), &path)
        {
            Some(doc) => {
                doc.view
                    .update(cx, |view, cx| view.live_set_text(text, window, cx));
                ok(Value::Object(Default::default()))
            }
            None => not_open(&path),
        },
        AppCommandKind::Seek { path, slide, time } => {
            match find_document(window_state.read(cx), &path) {
                Some(doc) => {
                    doc.view
                        .update(cx, |view, cx| view.live_seek(slide, time, cx));
                    ok(Value::Object(Default::default()))
                }
                None => not_open(&path),
            }
        }
        AppCommandKind::SetPlaying { path, playing } => {
            match find_document(window_state.read(cx), &path) {
                Some(doc) => {
                    doc.view
                        .update(cx, |view, cx| view.live_set_playing(playing, cx));
                    ok(Value::Object(Default::default()))
                }
                None => not_open(&path),
            }
        }
        AppCommandKind::Capture(params) => match find_document(window_state.read(cx), &params.path)
        {
            Some(doc) => {
                let reply = reply.clone();
                doc.view.read(cx).live_capture(
                    params,
                    move |result: Result<CaptureResult, RpcError>| {
                        let _ = reply.send(result.and_then(ok));
                    },
                    cx,
                );
                return;
            }
            None => not_open(&params.path),
        },
    };
    super::publish_open_documents(window_state, cx);
    let _ = reply.send(result);
}

fn open(
    path: PathBuf,
    focus: bool,
    window_state: &Entity<WindowState>,
    window: &mut Window,
    cx: &mut gpui::App,
) -> Result<Value, RpcError> {
    let path = std::path::absolute(&path).unwrap_or(path);
    if !path.is_file() {
        return Err(RpcError::new(
            RpcError::FAILED,
            format!("{} is not a file", path.display()),
        ));
    }

    let existing = find_document(window_state.read(cx), &path);
    let app_path = existing
        .as_ref()
        .map_or(path.clone(), |doc| doc.path.clone());
    if existing.is_none() {
        window_state
            .update(cx, |state, _| state.import(app_path.clone()))
            .map_err(|error| RpcError::new(RpcError::FAILED, error))?;
    }

    let entity = window_state.clone();
    window_state.update(cx, |state, cx| {
        if focus {
            state.navigate_to(app_path.clone(), entity, window, cx);
        } else {
            state.open_in_background(app_path.clone(), entity, window, cx);
        }
        cx.notify();
    });

    let active = matches!(
        &window_state.read(cx).screen,
        ActiveScreen::Document(doc) if doc.path == app_path
    );
    ok(DocumentSummary {
        kind: DocumentKind::from_path(&app_path),
        path: app_path,
        active,
        dirty: false,
    })
}
