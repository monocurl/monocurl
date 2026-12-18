//! tcp listener on 127.0.0.1. each connection gets a reader thread (requests) and a writer
//! thread (responses and notifications share one ordered queue); requests that block (waits
//! and app commands) run on their own short-lived thread so the connection stays responsive

use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Sender},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use futures::channel::mpsc::UnboundedSender;
use live_protocol::{
    PROTOCOL_VERSION,
    discovery::{self, Instance},
    rpc::{Message, RpcError},
    types::{
        CaptureParams, DocumentGetParams, DocumentOpenParams, DocumentsResult, InitializeParams,
        InitializeResult, PathParams, SeekParams, SetTextParams, SubscribeParams, methods,
    },
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    commands::{AppCommand, AppCommandKind},
    hub::Hub,
};

const DEFAULT_WAIT: Duration = Duration::from_secs(15);
const MAX_WAIT: Duration = Duration::from_secs(300);
/// a command the gpui thread never answers (window gone) must not hang a client forever
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

struct Shared {
    hub: Arc<Hub>,
    commands: UnboundedSender<AppCommand>,
    token: String,
    version: String,
}

/// binds, writes the discovery file and spawns the accept loop
pub(super) fn start(
    hub: Arc<Hub>,
    commands: UnboundedSender<AppCommand>,
    version: &str,
) -> Result<PathBuf> {
    let port = std::env::var(discovery::ENV_PORT)
        .ok()
        .and_then(|port| port.parse::<u16>().ok())
        .unwrap_or(0);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .with_context(|| format!("binding 127.0.0.1:{port}"))?;
    let port = listener.local_addr()?.port();

    let token = discovery::generate_token();
    let instance = Instance {
        protocol_version: PROTOCOL_VERSION,
        pid: std::process::id(),
        port,
        token: token.clone(),
        app_version: version.to_string(),
        started_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    };
    let discovery_file = discovery::publish(&instance)?;
    log::info!(
        "live bridge listening on 127.0.0.1:{port} ({})",
        discovery_file.display()
    );

    let shared = Arc::new(Shared {
        hub,
        commands,
        token,
        version: version.to_string(),
    });
    std::thread::Builder::new()
        .name("live-accept".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = shared.clone();
                let _ = std::thread::Builder::new()
                    .name("live-conn".into())
                    .spawn(move || serve(stream, shared));
            }
        })?;
    Ok(discovery_file)
}

fn serve(stream: TcpStream, shared: Arc<Shared>) {
    stream.set_nodelay(true).ok();
    let Ok(mut write_half) = stream.try_clone() else {
        return;
    };
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in rx {
            if write_half.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
        let _ = write_half.shutdown(std::net::Shutdown::Both);
    });

    let mut connection = Connection {
        shared,
        tx: tx.clone(),
        client: None,
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        if !connection.handle_line(&line) {
            break;
        }
    }
    if let Some(id) = connection.client {
        connection.shared.hub.remove_client(id);
    }
}

struct Connection {
    shared: Arc<Shared>,
    tx: Sender<String>,
    /// set once `initialize` succeeds
    client: Option<u64>,
}

fn params<T: DeserializeOwned>(value: Option<Value>) -> Result<T, RpcError> {
    serde_json::from_value(value.unwrap_or(Value::Object(Default::default())))
        .map_err(RpcError::invalid_params)
}

fn to_value(value: impl serde::Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError::new(RpcError::INTERNAL_ERROR, e.to_string()))
}

impl Connection {
    fn respond(&self, id: Value, result: Result<Value, RpcError>) {
        let _ = self.tx.send(Message::response(id, result).to_line());
    }

    /// returns false when the connection should close
    fn handle_line(&mut self, line: &str) -> bool {
        let message: Message = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => {
                self.respond(
                    Value::Null,
                    Err(RpcError::new(RpcError::PARSE_ERROR, error.to_string())),
                );
                return true;
            }
        };
        let Some(method) = message.method else {
            // responses from the client are not expected; ignore them
            return true;
        };
        // notifications (no id) are accepted and ignored; nothing in v1 needs them
        let Some(id) = message.id else {
            return true;
        };

        if method == methods::INITIALIZE {
            let result = self.initialize(message.params);
            let authorized = result.is_ok();
            self.respond(id, result);
            return authorized;
        }
        let Some(client) = self.client else {
            self.respond(
                id,
                Err(RpcError::new(
                    RpcError::UNAUTHORIZED,
                    "call initialize with the token from the discovery file first",
                )),
            );
            return true;
        };

        match method.as_str() {
            methods::SUBSCRIBE => {
                let result = params::<SubscribeParams>(message.params).map(|params| {
                    // respond before the replayed state so clients see the ack first
                    self.respond(id.clone(), Ok(Value::Object(Default::default())));
                    self.shared.hub.subscribe(client, params);
                });
                if let Err(error) = result {
                    self.respond(id, Err(error));
                }
            }
            methods::DOCUMENTS_LIST => {
                let documents = self.shared.hub.lock().summaries();
                self.respond(id, to_value(DocumentsResult { documents }));
            }
            methods::DOCUMENT_GET => match params::<DocumentGetParams>(message.params) {
                Ok(params) if params.wait => {
                    let shared = self.shared.clone();
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let result = document_get(&shared.hub, params);
                        let _ = tx.send(Message::response(id, result).to_line());
                    });
                }
                Ok(params) => self.respond(id, document_get(&self.shared.hub, params)),
                Err(error) => self.respond(id, Err(error)),
            },
            methods::DOCUMENT_OPEN => self.command(id, message.params, |p: DocumentOpenParams| {
                AppCommandKind::Open {
                    path: p.path,
                    focus: p.focus.unwrap_or(true),
                }
            }),
            methods::DOCUMENT_CLOSE => self.command(id, message.params, |p: PathParams| {
                AppCommandKind::Close { path: p.path }
            }),
            methods::DOCUMENT_SET_TEXT => self.command(id, message.params, |p: SetTextParams| {
                AppCommandKind::SetText {
                    path: p.path,
                    text: p.text,
                }
            }),
            methods::PLAYBACK_SEEK => {
                self.command(id, message.params, |p: SeekParams| AppCommandKind::Seek {
                    path: p.path,
                    slide: p.slide,
                    time: p.time,
                })
            }
            methods::PLAYBACK_PLAY => self.command(id, message.params, |p: PathParams| {
                AppCommandKind::SetPlaying {
                    path: p.path,
                    playing: true,
                }
            }),
            methods::PLAYBACK_PAUSE => self.command(id, message.params, |p: PathParams| {
                AppCommandKind::SetPlaying {
                    path: p.path,
                    playing: false,
                }
            }),
            methods::VIEWPORT_CAPTURE => self.command(
                id,
                message.params,
                AppCommandKind::Capture as fn(CaptureParams) -> _,
            ),
            _ => self.respond(
                id,
                Err(RpcError::new(
                    RpcError::METHOD_NOT_FOUND,
                    format!("unknown method {method}"),
                )),
            ),
        }
        true
    }

    fn initialize(&mut self, raw: Option<Value>) -> Result<Value, RpcError> {
        let params: InitializeParams = params(raw)?;
        if params.token != self.shared.token {
            return Err(RpcError::new(RpcError::UNAUTHORIZED, "wrong token"));
        }
        if self.client.is_none() {
            log::info!("live client connected: {}", params.client.name);
            self.client = Some(self.shared.hub.add_client(self.tx.clone()));
        }
        to_value(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            app_version: self.shared.version.clone(),
            pid: std::process::id(),
        })
    }

    /// forwards a request to the gpui thread and answers when it replies
    fn command<P: DeserializeOwned>(
        &self,
        id: Value,
        raw: Option<Value>,
        make: impl FnOnce(P) -> AppCommandKind,
    ) {
        let kind = match params::<P>(raw) {
            Ok(params) => make(params),
            Err(error) => return self.respond(id, Err(error)),
        };
        let (reply, reply_rx) = mpsc::channel();
        if self
            .shared
            .commands
            .unbounded_send(AppCommand { kind, reply })
            .is_err()
        {
            return self.respond(
                id,
                Err(RpcError::new(
                    RpcError::FAILED,
                    "the app window is not running",
                )),
            );
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = reply_rx
                .recv_timeout(COMMAND_TIMEOUT)
                .unwrap_or_else(|_| Err(RpcError::new(RpcError::FAILED, "the app did not answer")));
            let _ = tx.send(Message::response(id, result).to_line());
        });
    }
}

fn file_hash(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(
        Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

fn document_get(hub: &Hub, params: DocumentGetParams) -> Result<Value, RpcError> {
    if params.wait {
        let match_disk = params.match_disk.unwrap_or(true);
        let timeout = params
            .timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_WAIT)
            .min(MAX_WAIT);
        let mut disk_hash: Option<String> = None;
        let mut last_disk_check = std::time::Instant::now() - Duration::from_secs(1);
        let ready = hub.wait_until(timeout, |state| {
            let Some(doc) = state.document(&params.path) else {
                // not open: nothing to wait for
                return true;
            };
            let Some(snapshot) = &doc.snapshot else {
                return false;
            };
            if !snapshot.sync.settled {
                return false;
            }
            if !match_disk {
                return true;
            }
            if last_disk_check.elapsed() >= Duration::from_millis(100) || disk_hash.is_none() {
                disk_hash = file_hash(&doc.summary.path);
                last_disk_check = std::time::Instant::now();
            }
            disk_hash
                .as_ref()
                .is_none_or(|hash| *hash == snapshot.sync.content_hash)
        });
        if !ready {
            return Err(RpcError::new(
                RpcError::TIMEOUT,
                format!(
                    "{} did not settle within {} ms",
                    params.path.display(),
                    timeout.as_millis()
                ),
            ));
        }
    }

    let state = hub.lock();
    let doc = state
        .document(&params.path)
        .ok_or_else(|| RpcError::not_open(&params.path))?;
    let Some(snapshot) = &doc.snapshot else {
        return Err(RpcError::new(
            RpcError::FAILED,
            format!("{} is still loading", params.path.display()),
        ));
    };
    let mut snapshot = snapshot.clone();
    snapshot.document = doc.summary.clone();
    if params.include_text {
        snapshot.text = Some(doc.text.clone());
    }
    to_value(snapshot)
}
