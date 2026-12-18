//! payloads exchanged over the live bridge. field names are camelCase on the wire;
//! see `docs/live-protocol.md` for the prose spec

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// a position in a document. `line` is zero based; `character` counts utf-16 code units
/// from the start of the line (the lsp default); `offset` is the utf-8 byte offset from the
/// start of the document
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    pub line: usize,
    pub character: usize,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DocumentKind {
    Scene,
    Library,
}

impl DocumentKind {
    pub fn from_path(path: &std::path::Path) -> Self {
        match path.extension().and_then(|ext| ext.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("mcl") => Self::Library,
            _ => Self::Scene,
        }
    }
}

/// one open tab in the app
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentSummary {
    pub path: PathBuf,
    pub kind: DocumentKind,
    /// the tab currently shown in the window
    pub active: bool,
    /// the app's buffer differs from the file on disk
    pub dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiagnosticSource {
    /// parse and compile errors and warnings, produced on every edit
    Compile,
    /// errors raised while executing the scene up to the current timestamp
    Runtime,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub severity: Severity,
    pub source: DiagnosticSource,
    pub range: Range,
    pub title: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// one `print` output line
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptEntry {
    pub text: String,
    /// source range of the `print` when it is in this document; `None` for prints inside
    /// imported libraries
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
    /// the slide the print ran in (0 is the code before the first slide); `None` for prints
    /// inside imported libraries
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackStatus {
    Playing,
    Paused,
    RuntimeError,
    CompileError,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideSummary {
    /// the slide's number as used by `Playback::slide` and `playback/seek` (1 for the first)
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// seconds; `None` until the slide has been executed to its end
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
}

/// where the app's playhead is. slide 0 is the code before the first `slide`; user slides are
/// numbered from 1 to `slide_count`
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    pub status: PlaybackStatus,
    pub slide: usize,
    /// seconds into `slide`; `None` means the end of the slide
    pub time: Option<f64>,
    pub slide_count: usize,
    pub slides: Vec<SlideSummary>,
    /// the executor is still catching up to a seek or an edit
    pub loading: bool,
}

/// how far the app's background services have got with the current buffer
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    /// increments on every edit to the app's buffer
    pub text_version: usize,
    /// sha-256 (hex) of the app's buffer, to tell whether it matches a file or editor buffer
    pub content_hash: String,
    /// diagnostics and transcript reflect `text_version` and execution is not catching up
    pub settled: bool,
}

/// everything known about one document
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentSnapshot {
    pub document: DocumentSummary,
    pub sync: SyncState,
    pub diagnostics: Vec<Diagnostic>,
    pub transcript: Vec<TranscriptEntry>,
    pub playback: Playback,
    /// the buffer, only when asked for with `includeText`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// subscription topics; each maps to one notification method
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Topic {
    Documents,
    Diagnostics,
    Transcript,
    Playback,
}

impl Topic {
    pub const ALL: [Topic; 4] = [
        Topic::Documents,
        Topic::Diagnostics,
        Topic::Transcript,
        Topic::Playback,
    ];

    pub fn notification_method(self) -> &'static str {
        match self {
            Topic::Documents => notifications::DOCUMENTS,
            Topic::Diagnostics => notifications::DIAGNOSTICS,
            Topic::Transcript => notifications::TRANSCRIPT,
            Topic::Playback => notifications::PLAYBACK,
        }
    }
}

pub mod methods {
    pub const INITIALIZE: &str = "initialize";
    pub const SUBSCRIBE: &str = "subscribe";
    pub const DOCUMENTS_LIST: &str = "documents/list";
    pub const DOCUMENT_GET: &str = "document/get";
    pub const DOCUMENT_OPEN: &str = "document/open";
    pub const DOCUMENT_CLOSE: &str = "document/close";
    pub const DOCUMENT_SET_TEXT: &str = "document/setText";
    pub const PLAYBACK_SEEK: &str = "playback/seek";
    pub const PLAYBACK_PLAY: &str = "playback/play";
    pub const PLAYBACK_PAUSE: &str = "playback/pause";
    pub const VIEWPORT_CAPTURE: &str = "viewport/capture";
}

pub mod notifications {
    pub const DOCUMENTS: &str = "documents/changed";
    pub const DIAGNOSTICS: &str = "diagnostics/changed";
    pub const TRANSCRIPT: &str = "transcript/changed";
    pub const PLAYBACK: &str = "playback/changed";
}

// request params and results

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub token: String,
    pub client: ClientInfo,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol_version: u32,
    pub app_version: String,
    pub pid: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeParams {
    /// defaults to every topic
    #[serde(default)]
    pub topics: Option<Vec<Topic>>,
    /// only documents at these paths; defaults to every open document
    #[serde(default)]
    pub paths: Option<Vec<PathBuf>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentsResult {
    pub documents: Vec<DocumentSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathParams {
    pub path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentGetParams {
    pub path: PathBuf,
    #[serde(default)]
    pub include_text: bool,
    /// wait until `sync.settled` (and, with `match_disk`, until the buffer equals the file)
    #[serde(default)]
    pub wait: bool,
    /// with `wait`, also wait for the app to pick up the file on disk. defaults to `wait`
    #[serde(default)]
    pub match_disk: Option<bool>,
    /// defaults to 15 seconds
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentOpenParams {
    pub path: PathBuf,
    /// switch the window to this tab; defaults to true
    #[serde(default)]
    pub focus: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTextParams {
    pub path: PathBuf,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeekParams {
    pub path: PathBuf,
    pub slide: usize,
    /// seconds into the slide; omitted or null seeks to the end of the slide
    #[serde(default)]
    pub time: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureParams {
    pub path: PathBuf,
    /// defaults to the app's current playhead (both or neither)
    #[serde(default)]
    pub slide: Option<usize>,
    #[serde(default)]
    pub time: Option<f64>,
    /// defaults to 1280x720
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// where to write the png; defaults to a file in the system temp directory
    #[serde(default)]
    pub output: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureResult {
    pub output: PathBuf,
    pub width: u32,
    pub height: u32,
    pub transcript: Vec<TranscriptEntry>,
}

// notification payloads

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsChanged {
    pub path: PathBuf,
    pub sync: SyncState,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptChanged {
    pub path: PathBuf,
    pub sync: SyncState,
    pub transcript: Vec<TranscriptEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackChanged {
    pub path: PathBuf,
    pub playback: Playback,
}
