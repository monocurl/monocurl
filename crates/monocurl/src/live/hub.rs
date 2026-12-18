//! thread-safe mirror of what every open document looks like, plus the connected clients.
//! the gpui side writes it (`publish.rs`), connection threads read it and get notified

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, MutexGuard, mpsc::Sender},
    time::{Duration, Instant},
};

use gpui::EntityId;
use live_protocol::{
    rpc::Message,
    types::{
        DiagnosticsChanged, DocumentSnapshot, DocumentSummary, DocumentsResult, PlaybackChanged,
        SubscribeParams, Topic, TranscriptChanged, notifications,
    },
};

use super::normalize_path;

pub(crate) struct DocumentEntry {
    pub key: EntityId,
    /// canonical form of `summary.path`, what requests are matched against
    pub canonical: PathBuf,
    pub summary: DocumentSummary,
    /// `None` until the document view first publishes
    pub snapshot: Option<DocumentSnapshot>,
    pub text: String,
}

struct ClientEntry {
    tx: Sender<String>,
    subscription: Option<SubscribeParams>,
}

impl ClientEntry {
    fn wants(&self, topic: Topic, path: Option<&Path>) -> bool {
        let Some(subscription) = &self.subscription else {
            return false;
        };
        let topic_ok = subscription
            .topics
            .as_ref()
            .is_none_or(|topics| topics.contains(&topic));
        let path_ok = match (path, &subscription.paths) {
            (Some(path), Some(paths)) => paths.iter().any(|wanted| wanted == path),
            _ => true,
        };
        topic_ok && path_ok
    }

    fn send(&self, message: &Message) {
        let _ = self.tx.send(message.to_line());
    }
}

#[derive(Default)]
pub(crate) struct HubState {
    pub documents: Vec<DocumentEntry>,
    clients: HashMap<u64, ClientEntry>,
    next_client: u64,
    last_playback_sent: HashMap<EntityId, Instant>,
}

/// playhead time alone changes every frame while playing; subscribers hear about it at most
/// this often
const PLAYBACK_TIME_INTERVAL: Duration = Duration::from_millis(200);

impl HubState {
    pub fn document(&self, path: &Path) -> Option<&DocumentEntry> {
        let canonical = normalize_path(path);
        self.documents.iter().find(|doc| doc.canonical == canonical)
    }

    pub fn summaries(&self) -> Vec<DocumentSummary> {
        self.documents
            .iter()
            .map(|doc| doc.summary.clone())
            .collect()
    }

    fn broadcast(&self, topic: Topic, path: Option<&Path>, message: &Message) {
        for client in self.clients.values() {
            if client.wants(topic, path) {
                client.send(message);
            }
        }
    }

    fn broadcast_documents(&self) {
        let message = Message::notification(
            notifications::DOCUMENTS,
            DocumentsResult {
                documents: self.summaries(),
            },
        );
        self.broadcast(Topic::Documents, None, &message);
    }

    /// messages describing one document's current state for the given topic
    fn document_message(snapshot: &DocumentSnapshot, topic: Topic) -> Option<Message> {
        let path = snapshot.document.path.clone();
        Some(match topic {
            Topic::Documents => return None,
            Topic::Diagnostics => Message::notification(
                notifications::DIAGNOSTICS,
                DiagnosticsChanged {
                    path,
                    sync: snapshot.sync.clone(),
                    diagnostics: snapshot.diagnostics.clone(),
                },
            ),
            Topic::Transcript => Message::notification(
                notifications::TRANSCRIPT,
                TranscriptChanged {
                    path,
                    sync: snapshot.sync.clone(),
                    transcript: snapshot.transcript.clone(),
                },
            ),
            Topic::Playback => Message::notification(
                notifications::PLAYBACK,
                PlaybackChanged {
                    path,
                    playback: snapshot.playback.clone(),
                },
            ),
        })
    }
}

#[derive(Default)]
pub(crate) struct Hub {
    state: Mutex<HubState>,
    changed: Condvar,
}

impl Hub {
    pub fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn add_client(&self, tx: Sender<String>) -> u64 {
        let mut state = self.lock();
        let id = state.next_client;
        state.next_client += 1;
        state.clients.insert(
            id,
            ClientEntry {
                tx,
                subscription: None,
            },
        );
        id
    }

    pub fn remove_client(&self, id: u64) {
        self.lock().clients.remove(&id);
    }

    /// records the subscription and replays the current state of everything it covers, so a
    /// client never misses state that existed before it subscribed
    pub fn subscribe(&self, id: u64, mut params: SubscribeParams) {
        if let Some(paths) = &mut params.paths {
            paths
                .iter_mut()
                .for_each(|path| *path = normalize_path(path));
        }
        let mut state = self.lock();
        let Some(client) = state.clients.get_mut(&id) else {
            return;
        };
        client.subscription = Some(params);
        let client = &state.clients[&id];

        if client.wants(Topic::Documents, None) {
            client.send(&Message::notification(
                notifications::DOCUMENTS,
                DocumentsResult {
                    documents: state.summaries(),
                },
            ));
        }
        for doc in &state.documents {
            let Some(snapshot) = &doc.snapshot else {
                continue;
            };
            for topic in Topic::ALL {
                if client.wants(topic, Some(&doc.canonical))
                    && let Some(message) = HubState::document_message(snapshot, topic)
                {
                    client.send(&message);
                }
            }
        }
    }

    /// the open tabs, in order, with which one is active
    pub fn set_open_documents(&self, open: Vec<(EntityId, PathBuf, bool)>) {
        let mut state = self.lock();
        let old_summaries = state.summaries();
        let mut previous: HashMap<EntityId, DocumentEntry> = state
            .documents
            .drain(..)
            .map(|doc| (doc.key, doc))
            .collect();

        state.documents = open
            .into_iter()
            .map(|(key, path, active)| {
                let mut entry = previous.remove(&key).unwrap_or_else(|| DocumentEntry {
                    key,
                    canonical: normalize_path(&path),
                    summary: DocumentSummary {
                        kind: live_protocol::types::DocumentKind::from_path(&path),
                        path: path.clone(),
                        active,
                        dirty: false,
                    },
                    snapshot: None,
                    text: String::new(),
                });
                if entry.summary.path != path {
                    entry.canonical = normalize_path(&path);
                    entry.summary.path = path;
                }
                entry.summary.active = active;
                entry
            })
            .collect();
        for key in previous.keys() {
            state.last_playback_sent.remove(key);
        }

        if state.summaries() != old_summaries {
            state.broadcast_documents();
        }
        drop(state);
        self.changed.notify_all();
    }

    /// stores a document's fresh snapshot and notifies subscribers of the parts that changed
    pub fn publish(&self, key: EntityId, mut snapshot: DocumentSnapshot, text: Option<String>) {
        let mut state = self.lock();
        let Some(index) = state.documents.iter().position(|doc| doc.key == key) else {
            return;
        };

        // the window owns path and active; the document view owns the rest
        let doc = &state.documents[index];
        snapshot.document.path = doc.summary.path.clone();
        snapshot.document.active = doc.summary.active;
        let canonical = doc.canonical.clone();
        let previous = doc.snapshot.clone();

        let documents_changed = doc.summary != snapshot.document;
        let mut changed_topics = Vec::new();
        match &previous {
            None => changed_topics.extend([Topic::Diagnostics, Topic::Transcript, Topic::Playback]),
            Some(previous) => {
                let sync_changed = previous.sync != snapshot.sync;
                if sync_changed || previous.diagnostics != snapshot.diagnostics {
                    changed_topics.push(Topic::Diagnostics);
                }
                if sync_changed || previous.transcript != snapshot.transcript {
                    changed_topics.push(Topic::Transcript);
                }
                if previous.playback != snapshot.playback {
                    let only_time = {
                        let mut a = previous.playback.clone();
                        a.time = snapshot.playback.time;
                        a == snapshot.playback
                    };
                    let recently_sent = state
                        .last_playback_sent
                        .get(&key)
                        .is_some_and(|at| at.elapsed() < PLAYBACK_TIME_INTERVAL);
                    if !(only_time && recently_sent) {
                        changed_topics.push(Topic::Playback);
                    }
                }
            }
        }

        let skipped_playback = previous
            .as_ref()
            .is_some_and(|previous| previous.playback != snapshot.playback)
            && !changed_topics.contains(&Topic::Playback);

        {
            let doc = &mut state.documents[index];
            doc.summary = snapshot.document.clone();
            if let Some(text) = text {
                doc.text = text;
            }
            let mut stored = snapshot;
            if skipped_playback && let Some(previous) = &previous {
                // keep the last sent playhead so the next frame is compared against what
                // subscribers actually saw
                stored.playback = previous.playback.clone();
            }
            doc.snapshot = Some(stored);
        }

        if changed_topics.contains(&Topic::Playback) {
            state.last_playback_sent.insert(key, Instant::now());
        }
        let doc_snapshot = state.documents[index].snapshot.clone().unwrap();
        for topic in changed_topics {
            if let Some(message) = HubState::document_message(&doc_snapshot, topic) {
                state.broadcast(topic, Some(&canonical), &message);
            }
        }
        if documents_changed {
            state.broadcast_documents();
        }
        drop(state);
        self.changed.notify_all();
    }

    /// blocks until `ready` holds or the timeout passes; returns whether it held
    pub fn wait_until(&self, timeout: Duration, mut ready: impl FnMut(&HubState) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        loop {
            if ready(&state) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            // wake periodically too: the disk can change without the hub hearing about it
            let wait = (deadline - now).min(Duration::from_millis(250));
            state = self
                .changed
                .wait_timeout(state, wait)
                .unwrap_or_else(|poison| poison.into_inner())
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use live_protocol::types::{
        Diagnostic, DiagnosticSource, DocumentKind, Playback, PlaybackStatus, Range, Severity,
        SyncState,
    };
    use serde_json::Value;

    use super::*;

    const PATH: &str = "/nonexistent/live-hub-test/scene.mcs";

    fn key() -> EntityId {
        EntityId::from(1u64 << 32 | 1)
    }

    fn snapshot(version: usize, diagnostics: usize, time: Option<f64>) -> DocumentSnapshot {
        DocumentSnapshot {
            document: DocumentSummary {
                path: PATH.into(),
                kind: DocumentKind::Scene,
                active: false,
                dirty: false,
            },
            sync: SyncState {
                text_version: version,
                content_hash: format!("hash{version}"),
                settled: true,
            },
            diagnostics: (0..diagnostics)
                .map(|i| Diagnostic {
                    severity: Severity::Error,
                    source: DiagnosticSource::Compile,
                    range: Range::default(),
                    title: "Compile Error".into(),
                    message: format!("error {i}"),
                    hint: None,
                })
                .collect(),
            transcript: Vec::new(),
            playback: Playback {
                status: PlaybackStatus::Playing,
                slide: 1,
                time,
                slide_count: 1,
                slides: Vec::new(),
                loading: false,
            },
            text: None,
        }
    }

    fn methods(rx: &mpsc::Receiver<String>) -> Vec<String> {
        rx.try_iter()
            .map(|line| {
                let value: Value = serde_json::from_str(&line).unwrap();
                value["method"].as_str().unwrap().to_string()
            })
            .collect()
    }

    fn hub_with_document() -> Hub {
        let hub = Hub::default();
        hub.set_open_documents(vec![(key(), PATH.into(), true)]);
        hub
    }

    #[test]
    fn subscribing_replays_current_state() {
        let hub = hub_with_document();
        hub.publish(key(), snapshot(1, 1, None), Some("text".into()));

        let (tx, rx) = mpsc::channel();
        let client = hub.add_client(tx);
        assert!(methods(&rx).is_empty(), "nothing before subscribing");
        hub.subscribe(client, SubscribeParams::default());
        assert_eq!(
            methods(&rx),
            [
                notifications::DOCUMENTS,
                notifications::DIAGNOSTICS,
                notifications::TRANSCRIPT,
                notifications::PLAYBACK
            ]
        );
    }

    #[test]
    fn only_changed_topics_are_sent() {
        let hub = hub_with_document();
        hub.publish(key(), snapshot(1, 1, None), None);
        let (tx, rx) = mpsc::channel();
        let client = hub.add_client(tx);
        hub.subscribe(
            client,
            SubscribeParams {
                topics: Some(vec![Topic::Diagnostics, Topic::Transcript]),
                paths: Some(vec![PATH.into()]),
            },
        );
        methods(&rx);

        hub.publish(key(), snapshot(1, 1, None), None);
        assert!(methods(&rx).is_empty(), "identical snapshot sends nothing");

        hub.publish(key(), snapshot(1, 2, None), None);
        assert_eq!(methods(&rx), [notifications::DIAGNOSTICS]);

        // a new text version changes sync, which both topics carry
        hub.publish(key(), snapshot(2, 2, None), None);
        assert_eq!(
            methods(&rx),
            [notifications::DIAGNOSTICS, notifications::TRANSCRIPT]
        );
    }

    #[test]
    fn path_filters_exclude_other_documents() {
        let hub = hub_with_document();
        let (tx, rx) = mpsc::channel();
        let client = hub.add_client(tx);
        hub.subscribe(
            client,
            SubscribeParams {
                topics: Some(vec![Topic::Diagnostics]),
                paths: Some(vec!["/somewhere/else.mcs".into()]),
            },
        );
        hub.publish(key(), snapshot(1, 1, None), None);
        assert!(methods(&rx).is_empty());
    }

    #[test]
    fn playhead_time_is_throttled_but_status_changes_are_not() {
        let hub = hub_with_document();
        let (tx, rx) = mpsc::channel();
        let client = hub.add_client(tx);
        hub.subscribe(
            client,
            SubscribeParams {
                topics: Some(vec![Topic::Playback]),
                paths: None,
            },
        );
        hub.publish(key(), snapshot(1, 0, Some(0.0)), None);
        assert_eq!(methods(&rx), [notifications::PLAYBACK]);

        hub.publish(key(), snapshot(1, 0, Some(0.016)), None);
        assert!(
            methods(&rx).is_empty(),
            "time-only change right after a send"
        );

        let mut paused = snapshot(1, 0, Some(0.032));
        paused.playback.status = PlaybackStatus::Paused;
        hub.publish(key(), paused, None);
        assert_eq!(methods(&rx), [notifications::PLAYBACK]);
    }

    #[test]
    fn closing_a_tab_announces_the_new_document_list() {
        let hub = hub_with_document();
        let (tx, rx) = mpsc::channel();
        let client = hub.add_client(tx);
        hub.subscribe(client, SubscribeParams::default());
        methods(&rx);

        hub.set_open_documents(Vec::new());
        assert_eq!(methods(&rx), [notifications::DOCUMENTS]);
        assert!(hub.lock().document(std::path::Path::new(PATH)).is_none());
    }
}
