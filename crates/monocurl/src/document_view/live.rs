//! the document view's side of the live bridge: publishes its state to the hub and carries out
//! requests aimed at it

use std::{sync::Arc, time::Duration};

use executor::time::Timestamp;
use exporter::{ExportKind as SceneExportKind, ExportRequest, ImageExportTimestamp};
use live_protocol::{
    rpc::RpcError,
    types::{
        CaptureParams, CaptureResult, Diagnostic, DiagnosticSource, DocumentKind, DocumentSnapshot,
        DocumentSummary, Playback, PlaybackStatus, Position, Range, Severity, SlideSummary,
        SyncState, TranscriptEntry,
    },
};
use renderer::RenderSize;
use sha2::{Digest, Sha256};

use super::*;
use crate::{
    live::LiveHub,
    services::ExecutionStatus,
    state::{diagnostics::DiagnosticType, textual_state::TextualState},
};

/// coalesces bursts of state changes (a keystroke touches several entities) into one publish
const PUBLISH_DELAY: Duration = Duration::from_millis(30);

#[derive(Default)]
pub(super) struct LivePublisher {
    publish_pending: bool,
    content_generation: Option<u64>,
    text_version: Option<usize>,
    content_hash: String,
    diagnostics: Vec<Diagnostic>,
    transcript_sections: Vec<usize>,
    transcript: Vec<TranscriptEntry>,
}

fn position(state: &TextualState, offset: usize) -> Position {
    let offset = offset.min(state.len());
    let loc = state.offset8_to_loc8(offset);
    let line_start = offset - loc.col;
    Position {
        line: loc.row,
        character: state.offset8_to_offset16(offset) - state.offset8_to_offset16(line_start),
        offset,
    }
}

fn range(state: &TextualState, span: &std::ops::Range<usize>) -> Range {
    Range {
        start: position(state, span.start),
        end: position(state, span.end.max(span.start)),
    }
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl DocumentView {
    pub(super) fn observe_for_live(&self, cx: &mut Context<Self>) {
        if !LiveHub::is_running(cx) {
            return;
        }
        cx.observe(&self.state.textual_state, |dv, _, cx| {
            dv.schedule_live_publish(cx)
        })
        .detach();
        cx.observe(&self.state.execution_state, |dv, _, cx| {
            dv.schedule_live_publish(cx)
        })
        .detach();
        cx.observe(&self.dirty, |dv, _, cx| dv.schedule_live_publish(cx))
            .detach();
    }

    fn schedule_live_publish(&mut self, cx: &mut Context<Self>) {
        if self.live.publish_pending {
            return;
        }
        self.live.publish_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PUBLISH_DELAY).await;
            this.update(cx, |dv, cx| {
                dv.live.publish_pending = false;
                dv.publish_live(cx);
            })
            .ok();
        })
        .detach();
    }

    fn publish_live(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = LiveHub::hub(cx) else {
            return;
        };

        let textual = self.state.textual_state.read(cx);
        let version = textual.version();

        let text = (self.live.text_version != Some(version)).then(|| {
            let text = textual.read(0..textual.len());
            self.live.content_hash = sha256_hex(&text);
            self.live.text_version = Some(version);
            text
        });

        if self.live.content_generation != Some(textual.content_generation()) {
            self.live.content_generation = Some(textual.content_generation());
            self.live.diagnostics = textual
                .diagnostics()
                .diagnostics_list()
                .iter()
                .map(|diagnostic| Diagnostic {
                    severity: match diagnostic.dtype {
                        DiagnosticType::CompileTimeWarning => Severity::Warning,
                        _ => Severity::Error,
                    },
                    source: if diagnostic.is_runtime() {
                        DiagnosticSource::Runtime
                    } else {
                        DiagnosticSource::Compile
                    },
                    range: range(textual, &diagnostic.span),
                    title: diagnostic.title.clone(),
                    message: diagnostic.message.clone(),
                    hint: diagnostic.hint.clone(),
                })
                .collect();

            let sections = textual.transcript().sections();
            let identity: Vec<usize> = sections
                .iter()
                .map(|section| Arc::as_ptr(section) as usize)
                .collect();
            if identity != self.live.transcript_sections {
                self.live.transcript_sections = identity;
                self.live.transcript = sections
                    .iter()
                    .flat_map(|section| section.entries.iter())
                    .map(|entry| TranscriptEntry {
                        text: entry.text().to_string(),
                        range: entry.is_root.then(|| range(textual, &entry.span)),
                        slide: entry.root_slide_index,
                    })
                    .collect();
            }
        }

        let execution = self.state.execution_state.read(cx);
        // an error stops execution short of the target, which is as far as it will get
        let stopped = matches!(
            execution.status,
            ExecutionStatus::RuntimeError | ExecutionStatus::CompileError
        );
        let settled = textual.runtime_version() == Some(version)
            && !execution.executor_loading
            && (stopped || execution.current_timestamp == execution.target_timestamp);
        let timestamp = execution.current_timestamp;
        let playback = Playback {
            status: match execution.status {
                ExecutionStatus::Playing => PlaybackStatus::Playing,
                ExecutionStatus::Paused => PlaybackStatus::Paused,
                ExecutionStatus::RuntimeError => PlaybackStatus::RuntimeError,
                ExecutionStatus::CompileError => PlaybackStatus::CompileError,
            },
            slide: timestamp.slide,
            time: timestamp.time.is_finite().then_some(timestamp.time),
            slide_count: execution.slide_count,
            slides: execution
                .slide_names
                .iter()
                .enumerate()
                .map(|(i, name)| SlideSummary {
                    index: i + 1,
                    name: name.clone(),
                    duration: execution.slide_durations.get(i).copied().flatten(),
                })
                .collect(),
            loading: execution.executor_loading,
        };

        let snapshot = DocumentSnapshot {
            document: DocumentSummary {
                path: self.path.clone(),
                kind: DocumentKind::from_path(&self.path),
                active: false,
                dirty: *self.dirty.read(cx),
            },
            sync: SyncState {
                text_version: version,
                content_hash: self.live.content_hash.clone(),
                settled,
            },
            diagnostics: self.live.diagnostics.clone(),
            transcript: self.live.transcript.clone(),
            playback,
            text: None,
        };
        hub.publish(cx.entity_id(), snapshot, text);
    }

    // commands publish before replying, so a client that asks for the state next (or waits for
    // it to settle) never sees the state from before its own command

    pub(crate) fn live_set_text(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.set_text_from_live_client(text, window, cx);
        });
        self.publish_live(cx);
    }

    pub(crate) fn live_seek(&mut self, slide: usize, time: Option<f64>, cx: &mut Context<Self>) {
        let target = match time {
            Some(time) => Timestamp::new(slide, time.max(0.0)),
            None => Timestamp::at_end_of_slide(slide),
        };
        self.services
            .update(cx, |services, cx| services.seek_to(target, cx));
        self.publish_live(cx);
    }

    pub(crate) fn live_set_playing(&mut self, playing: bool, cx: &mut Context<Self>) {
        if self.state.execution_state.read(cx).is_playing() != playing {
            self.services
                .update(cx, |services, _| services.toggle_play());
        }
        self.publish_live(cx);
    }

    /// renders a still from the live buffer on a worker thread; `reply` gets the outcome
    pub(crate) fn live_capture(
        &self,
        params: CaptureParams,
        reply: impl FnOnce(Result<CaptureResult, RpcError>) + Send + 'static,
        cx: &App,
    ) {
        let current = self.state.execution_state.read(cx).current_timestamp;
        let timestamp = match (params.slide, params.time) {
            (None, None) => current,
            (slide, Some(time)) => Timestamp::new(slide.unwrap_or(current.slide), time.max(0.0)),
            (Some(slide), None) => Timestamp::at_end_of_slide(slide),
        };
        let width = params.width.unwrap_or(1280).clamp(16, 7680) & !1;
        let height = params.height.unwrap_or(720).clamp(16, 4320) & !1;
        let output = params.output.unwrap_or_else(|| {
            let stem = self
                .path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "scene".into());
            std::env::temp_dir().join(format!(
                "monocurl-capture-{stem}-{}.png",
                std::process::id()
            ))
        });

        let request = ExportRequest {
            root_text: self.current_document_text(cx),
            root_path: self.path.clone(),
            open_documents: self.live_open_document_texts(cx),
            output_path: output,
            kind: SceneExportKind::Image {
                timestamp: ImageExportTimestamp::Exact(timestamp),
            },
            settings: ExportSettings {
                render_size: RenderSize { width, height },
                fps: DEFAULT_VIDEO_FPS,
            },
        };

        std::thread::spawn(move || {
            let result = exporter::export_scene(request, Arc::new(AtomicBool::new(false)), |_| {})
                .map(|outcome| CaptureResult {
                    output: outcome.output_path,
                    width,
                    height,
                    transcript: outcome
                        .transcript
                        .iter()
                        .map(|entry| TranscriptEntry {
                            text: entry.text().to_string(),
                            range: None,
                            slide: entry.root_slide_index,
                        })
                        .collect(),
                })
                .map_err(|error| RpcError::new(RpcError::FAILED, format!("{error:#}")));
            reply(result);
        });
    }
}
