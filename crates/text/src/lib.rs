mod backend;
mod cache;
mod config;
mod document;
mod number;
mod render;
mod svg;
#[cfg(not(target_arch = "wasm32"))]
mod system;
#[cfg(not(target_arch = "wasm32"))]
mod tectonic;
mod types;
#[cfg(not(target_arch = "wasm32"))]
mod typst_backend;

pub use cache::clean_stale_file_cache;
pub use config::{
    backend_config, discover_system_backend, set_backend_config, system_backend_status,
};
pub use document::SpanMarker;
pub use number::{
    format_number, render_number, render_number_string_with_quality,
    render_number_with_font_and_quality, render_number_with_quality,
};
pub use render::{
    ensure_system_fonts, render_latex, render_latex_with_preamble,
    render_latex_with_preamble_and_quality, render_latex_with_quality, render_svg,
    render_svg_with_quality, render_svg_with_quality_and_resources_dir, render_tex,
    render_tex_marked, render_tex_marked_with_quality, render_tex_with_quality, render_text,
    render_text_with_font, render_text_with_font_and_quality, render_text_with_quality,
    render_typst, render_typst_with_quality, warm_system_fonts,
};
pub use types::{
    LatexBackendConfig, RenderQuality, RenderedOutput, SystemBackendConfig, SystemBackendStatus,
    SystemToolPaths, TypstFonts,
};
