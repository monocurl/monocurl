use std::{
    cell::Cell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use exporter::{DEFAULT_VIDEO_FPS, EXPORT_CANCELLED_MESSAGE, ExportSettings};
use gpui::*;
use structs::rope::{Attribute, Rope, TextAggregate};

use crate::{
    actions::{
        CloseActiveDocument, EpsilonBackward, EpsilonForward, ExportImage, ExportSlidesAsVideos,
        ExportVideo, NextSlide, OpenFind, PlayOrShowPauseHint, PrevSlide, Redo, SaveActiveDocument,
        SaveActiveDocumentCustomPath, SceneEnd, SceneStart, SyncViewportCamera, ToggleHeadlessMode,
        ToggleParamsPanel, TogglePlaying, TogglePresentationMode, ToggleTimelineConsole, Undo,
        UnfocusEditor, ZoomIn, ZoomOut,
    },
    components::split_pane::Split,
    editor::editor_view::Editor,
    navbar_view::Navbar,
    services::{PlaybackMode, ServiceManager},
    state::{
        document_state::DocumentState,
        textual_state::LexData,
        user_settings::UserSettings,
        window_state::{ActiveScreen, DocumentWorkspaceState, WindowState},
    },
    theme::{FontSet, ThemeSettings},
    timeline::timeline_view::Timeline,
    viewport::viewport_view::Viewport,
};

mod actions;
mod export;
mod live;
mod presentation;
mod render;

use presentation::ControlsWindow;

const AUTO_HEADLESS_WINDOW_WIDTH: f32 = 720.0;

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("secondary-s", SaveActiveDocument, None),
        KeyBinding::new("secondary-shift-s", SaveActiveDocumentCustomPath, None),
        KeyBinding::new("secondary-shift-h", ToggleHeadlessMode, None),
        KeyBinding::new("secondary-w", CloseActiveDocument, None),
        KeyBinding::new("secondary-z", Undo, None),
        KeyBinding::new("secondary-shift-z", Redo, None),
        KeyBinding::new("secondary-p", TogglePresentationMode, None),
        KeyBinding::new("secondary-t", ToggleParamsPanel, Some("presenter")),
        KeyBinding::new("secondary-k", ToggleTimelineConsole, None),
        KeyBinding::new("secondary-l", SyncViewportCamera, None),
        KeyBinding::new("escape", TogglePresentationMode, Some("presenter")),
        KeyBinding::new("escape", UnfocusEditor, Some("!presenter")),
        KeyBinding::new("left", PrevSlide, None),
        KeyBinding::new("secondary-left", PrevSlide, None),
        KeyBinding::new("right", NextSlide, None),
        KeyBinding::new("secondary-right", NextSlide, None),
        KeyBinding::new("space", PlayOrShowPauseHint, Some("!editor")),
        KeyBinding::new("secondary-alt-p", PlayOrShowPauseHint, None),
        KeyBinding::new("shift-space", TogglePlaying, Some("!editor")),
        KeyBinding::new("secondary-shift-space,", TogglePlaying, None),
        KeyBinding::new(",", PrevSlide, Some("!editor")),
        KeyBinding::new("secondary-,", PrevSlide, None),
        KeyBinding::new(".", NextSlide, Some("!editor")),
        KeyBinding::new("secondary-.", NextSlide, None),
        KeyBinding::new("<", SceneStart, Some("!editor")),
        KeyBinding::new("secondary-<", SceneStart, None),
        KeyBinding::new(">", SceneEnd, Some("!editor")),
        KeyBinding::new("secondary->", SceneEnd, None),
        KeyBinding::new(";", EpsilonBackward, Some("!editor")),
        KeyBinding::new("secondary-;", EpsilonBackward, None),
        KeyBinding::new("'", EpsilonForward, Some("!editor")),
        KeyBinding::new("secondary-'", EpsilonForward, None),
        KeyBinding::new("secondary-=", ZoomIn, None),
        KeyBinding::new("secondary--", ZoomOut, None),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([KeyBinding::new("secondary-y", Redo, None)]);
}

#[derive(Clone, Debug)]
pub struct OpenDocument {
    pub path: PathBuf,
    pub view: Entity<DocumentView>,
    pub workspace: DocumentWorkspaceState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestedExport {
    Image,
    Video,
    SlideVideos,
}

impl RequestedExport {
    fn action_label(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::Video => "Video",
            Self::SlideVideos => "Slides as Videos",
        }
    }

    fn progress_title(self) -> &'static str {
        match self {
            Self::Image => "Exporting Image",
            Self::Video => "Exporting Video",
            Self::SlideVideos => "Exporting Slides as Videos",
        }
    }

    fn success_title(self) -> &'static str {
        match self {
            Self::Image => "Image Export Complete",
            Self::Video => "Video Export Complete",
            Self::SlideVideos => "Slide Video Export Complete",
        }
    }

    fn failure_title(self) -> &'static str {
        match self {
            Self::Image => "Image Export Failed",
            Self::Video => "Video Export Failed",
            Self::SlideVideos => "Slide Video Export Failed",
        }
    }

    fn canceled_title(self) -> &'static str {
        match self {
            Self::Image => "Image Export Canceled",
            Self::Video => "Video Export Canceled",
            Self::SlideVideos => "Slide Video Export Canceled",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Image => "png",
            Self::Video | Self::SlideVideos => "mp4",
        }
    }

    fn open_label(self) -> &'static str {
        match self {
            Self::Image => "Open Image",
            Self::Video => "Open Video",
            Self::SlideVideos => "Open Folder",
        }
    }

    fn uses_video_settings(self) -> bool {
        matches!(self, Self::Video | Self::SlideVideos)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExportResolutionPreset {
    Small,
    Medium,
    Large,
}

impl ExportResolutionPreset {
    const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];

    const fn label(self) -> &'static str {
        match self {
            Self::Small => "Small",
            Self::Medium => "Medium",
            Self::Large => "Large",
        }
    }

    const fn short_edge(self) -> u32 {
        match self {
            Self::Small => 720,
            Self::Medium => 1080,
            Self::Large => 2160,
        }
    }

    fn render_size(self, aspect_ratio: f32) -> renderer::RenderSize {
        let short_edge = self.short_edge();
        let aspect_ratio = if aspect_ratio.is_finite() {
            aspect_ratio.max(0.1)
        } else {
            16.0 / 9.0
        };

        if aspect_ratio >= 1.0 {
            renderer::RenderSize::new(even_dimension(short_edge as f32 * aspect_ratio), short_edge)
        } else {
            renderer::RenderSize::new(short_edge, even_dimension(short_edge as f32 / aspect_ratio))
        }
    }
}

fn even_dimension(value: f32) -> u32 {
    let rounded = value.round().max(2.0) as u32;
    rounded + (rounded % 2)
}

#[derive(Clone, Debug)]
struct ExportSettingsModalState {
    kind: RequestedExport,
    output_path: PathBuf,
    aspect_ratio: f32,
    resolution: ExportResolutionPreset,
    fps: u32,
    number_slides: bool,
}

impl ExportSettingsModalState {
    fn settings(&self) -> ExportSettings {
        ExportSettings {
            render_size: self.resolution.render_size(self.aspect_ratio),
            fps: self.fps,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ExportOverlayState {
    kind: Option<RequestedExport>,
    running: bool,
    cancel_requested: bool,
    message: String,
    completed: usize,
    total: usize,
    error: Option<String>,
    output_path: Option<PathBuf>,
}

impl ExportOverlayState {
    fn start(kind: RequestedExport) -> Self {
        Self {
            kind: Some(kind),
            running: true,
            cancel_requested: false,
            message: format!("Starting {} export", kind.action_label().to_lowercase()),
            completed: 0,
            total: 0,
            error: None,
            output_path: None,
        }
    }

    fn visible(&self) -> bool {
        self.kind.is_some()
    }

    fn progress_ratio(&self) -> f32 {
        if self.total == 0 {
            0.35
        } else {
            (self.completed as f32 / self.total as f32).clamp(0.0, 1.0)
        }
    }

    fn succeeded(&self) -> bool {
        !self.running && self.error.is_none() && self.output_path.is_some()
    }

    fn cancelled(&self) -> bool {
        !self.running && self.error.as_deref() == Some(EXPORT_CANCELLED_MESSAGE)
    }
}

pub struct DocumentView {
    path: PathBuf,

    was_fullscreen_before_presenting: bool,
    is_presenting: bool,
    presentation_window: Option<AnyWindowHandle>,
    is_headless: bool,
    main_split: Rc<Cell<f32>>,
    viewport_timeline_split: Rc<Cell<f32>>,
    controls_window: Option<WindowHandle<ControlsWindow>>,

    state: DocumentState,
    services: Entity<ServiceManager>,
    dirty: Entity<bool>,
    live: live::LivePublisher,
    window_state: WeakEntity<WindowState>,

    navbar: Entity<Navbar>,
    editor: Entity<Editor>,
    viewport: Entity<Viewport>,
    timeline: Entity<Timeline>,

    export_overlay: ExportOverlayState,
    export_settings_modal: Option<ExportSettingsModalState>,
    export_cancel_flag: Option<Arc<AtomicBool>>,
    export_poll_task: Option<Task<()>>,

    focus_handle: FocusHandle,
}

impl DocumentView {
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn is_presenting(&self) -> bool {
        self.is_presenting
    }
}
