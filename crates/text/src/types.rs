use std::{collections::HashMap, path::PathBuf, sync::Arc};

use geo::mesh::Mesh;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum LatexBackendConfig {
    Bundled,
    System(SystemBackendConfig),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SystemBackendConfig {
    pub latex: PathBuf,
    pub dvisvgm: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemToolPaths {
    pub latex: Option<PathBuf>,
    pub dvisvgm: Option<PathBuf>,
}

impl SystemToolPaths {
    pub fn into_config(self) -> Option<SystemBackendConfig> {
        Some(SystemBackendConfig {
            latex: self.latex?,
            dvisvgm: self.dvisvgm?,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SystemBackendStatus {
    pub latex: bool,
    pub dvisvgm: bool,
}

impl SystemBackendStatus {
    pub fn is_available(self) -> bool {
        self.latex && self.dvisvgm
    }
}

/// Font families for a Typst document. `None` keeps the Typst default.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TypstFonts<'a> {
    pub text: Option<&'a str>,
    pub math: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RenderQuality {
    Normal,
    High,
}

#[derive(Clone, Debug)]
pub struct RenderedOutput {
    pub meshes: Vec<Arc<Mesh>>,
    pub span_mesh_indices: HashMap<String, Vec<usize>>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum BackendKind {
    Text,
    Tex,
    Latex,
    // Only constructed on native builds; on wasm the Typst entrypoints bail out
    // before touching the cache.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Typst,
}

impl BackendKind {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Tex => "tex",
            Self::Latex => "latex",
            Self::Typst => "typst",
        }
    }
}
