use std::{cell::RefCell, collections::HashMap, sync::Arc};

use executor::executor::TextRenderQuality;
use executor::{error::ExecutorError, executor::Executor, kernel::BatchInput, value::Value};
use geo::{
    mesh::{
        DEFAULT_DOT_RADIUS, Dot, Lin, Mesh, PixelTexture, Shared, TextureSource, Tri, Uniforms,
    },
    mesh_build::{BoundaryEdges, SurfaceVertex},
    simd::{Float2, Float3, Float4},
};
use stdlib_macros::stdlib_func;

use super::helpers::*;
use super::tessellation::{polygon_surface, rect_surface, tessellate_planar_loops};

const MAX_POLYGON_POINTS: usize = 1 << 13;

/// tags telling the result cache's natives apart
pub(super) const CACHE_TAG_SHADER: u64 = 1;
pub(super) const CACHE_TAG_EXPLICIT: u64 = 2;
pub(super) const CACHE_TAG_PARAMETRIC: u64 = 3;
pub(super) const CACHE_TAG_EXPLICIT2D: u64 = 4;
pub(super) const CACHE_TAG_POINT_MAP: u64 = 5;
pub(super) const CACHE_TAG_COLOR_MAP: u64 = 6;
const MAX_CURVE_SAMPLES: usize = 1 << 14;
const MAX_GRID_CELLS: usize = 1 << 16;
const MAX_SURFACE_TRIANGLES: usize = 1 << 17;
const DEFAULT_ARROW_PATH_SAMPLES: usize = 64;
const MAX_ARROW_HEAD_RADIUS: f32 = 0.065;
const ARROW_HEAD_RADIUS_OVER_LENGTH: f32 = 0.4;
const ARROW_STEM_RADIUS_OVER_HEAD_RADIUS: f32 = 0.33;
const ARROW_HEAD_WIDTH_OVER_RADIUS: f32 = 1.2;
const ARROW_HEAD_DEPTH_OVER_RADIUS: f32 = 2.1;
const ARROW_MAX_STEM_RADIUS_OVER_LENGTH: f32 = 0.045;
const ARROW_MAX_HEAD_HALF_WIDTH_OVER_LENGTH: f32 = 0.22;
const ARROW_MAX_HEAD_DEPTH_OVER_LENGTH: f32 = 0.35;

#[derive(Clone, Copy)]
pub(super) struct VectorLikeStyle {
    pub(super) max_head_radius: f32,
    pub(super) head_radius_over_length: f32,
    pub(super) stem_radius_over_head_radius: f32,
    pub(super) head_width_over_radius: f32,
    pub(super) head_depth_over_radius: f32,
    pub(super) max_stem_radius_over_length: f32,
    pub(super) max_head_half_width_over_length: f32,
    pub(super) max_head_depth_over_length: f32,
    /// user multiplier on the final arrowhead length (along the shaft). `1.0` =
    /// default geometry.
    pub(super) head_len_scale: f32,
    /// user multiplier on the final arrowhead half-width. `1.0` = default.
    pub(super) head_width_scale: f32,
    /// also draw an arrowhead at the tail (mirrored). `false` = single head.
    pub(super) double_headed: bool,
}

const DEFAULT_VECTOR_LIKE_STYLE: VectorLikeStyle = VectorLikeStyle {
    max_head_radius: MAX_ARROW_HEAD_RADIUS,
    head_radius_over_length: ARROW_HEAD_RADIUS_OVER_LENGTH,
    stem_radius_over_head_radius: ARROW_STEM_RADIUS_OVER_HEAD_RADIUS,
    head_width_over_radius: ARROW_HEAD_WIDTH_OVER_RADIUS,
    head_depth_over_radius: ARROW_HEAD_DEPTH_OVER_RADIUS,
    max_stem_radius_over_length: ARROW_MAX_STEM_RADIUS_OVER_LENGTH,
    max_head_half_width_over_length: ARROW_MAX_HEAD_HALF_WIDTH_OVER_LENGTH,
    max_head_depth_over_length: ARROW_MAX_HEAD_DEPTH_OVER_LENGTH,
    head_len_scale: 1.0,
    head_width_scale: 1.0,
    double_headed: false,
};

fn mesh_limit_error(kind: &str, actual: usize, limit: usize) -> ExecutorError {
    ExecutorError::invalid_invocation(format!("{kind} is too large ({actual}, limit {limit})"))
}

fn ensure_limit(kind: &str, actual: usize, limit: usize) -> Result<(), ExecutorError> {
    if actual > limit {
        Err(mesh_limit_error(kind, actual, limit))
    } else {
        Ok(())
    }
}

fn checked_product(kind: &str, a: usize, b: usize, limit: usize) -> Result<usize, ExecutorError> {
    let total = a
        .checked_mul(b)
        .ok_or_else(|| mesh_limit_error(kind, usize::MAX, limit))?;
    ensure_limit(kind, total, limit)?;
    Ok(total)
}

fn ensure_surface_triangles(kind: &str, tris: usize) -> Result<(), ExecutorError> {
    ensure_limit(kind, tris, MAX_SURFACE_TRIANGLES)
}

fn closed_polyline(points: &[Float3], normal: Float3) -> Vec<geo::mesh::Lin> {
    let mut out = Vec::with_capacity(points.len());
    push_closed_polyline(&mut out, points, normal);
    out
}

fn open_polyline(points: &[Float3], normal: Float3) -> Vec<geo::mesh::Lin> {
    let mut out = Vec::with_capacity(points.len().saturating_sub(1));
    push_open_polyline(&mut out, points, normal);
    out
}

fn triangle_mesh(p: Float3, q: Float3, r: Float3, normal: Float3) -> Value {
    let mut lins = closed_polyline(&[p, q, r], normal);
    let mut tri = default_tri(p, q, r);
    tri.ab = mesh_ref(0);
    tri.bc = mesh_ref(1);
    tri.ca = mesh_ref(2);
    for lin in &mut lins {
        lin.inv = mesh_ref(0);
    }
    mesh_from_parts(vec![], lins, vec![tri])
}

fn mesh_ref(idx: usize) -> i32 {
    super::helpers::mesh_ref(idx)
}

fn mesh_list_value(meshes: Vec<std::sync::Arc<geo::mesh::Mesh>>) -> Value {
    list_value(meshes.into_iter().map(Value::Mesh))
}

#[cfg(not(target_arch = "wasm32"))]
fn svg_source_string(
    executor: &Executor,
    stack_idx: usize,
    source: &str,
) -> Result<(String, Option<std::path::PathBuf>), ExecutorError> {
    let path = resolve_file_path(executor, stack_idx, source)?;
    let resources_dir = path.parent().map(|path| path.to_path_buf());
    let source = std::fs::read_to_string(&path).map_err(|error| {
        ExecutorError::invalid_invocation(format!(
            "failed to read SVG file `{}`: {error}",
            path.display()
        ))
    })?;
    Ok((source, resources_dir))
}

fn read_text_scale(
    executor: &Executor,
    stack_idx: usize,
    index: i32,
    name: &'static str,
) -> Result<f32, ExecutorError> {
    let scale = crate::read_float(executor, stack_idx, index, name)? as f32;
    if !scale.is_finite() || scale <= 0.0 {
        return Err(ExecutorError::InvalidArgument {
            arg: name,
            message: "must be a positive finite number",
        });
    }
    Ok(scale)
}

fn read_optional_decimal_places(
    executor: &Executor,
    stack_idx: usize,
    index: i32,
    name: &'static str,
) -> Result<Option<usize>, ExecutorError> {
    match executor
        .state
        .stack(stack_idx)
        .read_at(index)
        .clone()
        .elide_lvalue()
    {
        Value::Nil => Ok(None),
        Value::Integer(value) if value >= 0 => Ok(Some(value as usize)),
        Value::Float(value) if value.fract() == 0.0 && value >= 0.0 => Ok(Some(value as usize)),
        Value::Integer(_) | Value::Float(_) => Err(ExecutorError::InvalidArgument {
            arg: name,
            message: "must be nil or a non-negative integer",
        }),
        other => Err(ExecutorError::type_error_for(
            "nil / non-negative int",
            other.type_name(),
            name,
        )),
    }
}

fn read_optional_string(
    executor: &Executor,
    stack_idx: usize,
    index: i32,
    name: &'static str,
) -> Result<Option<String>, ExecutorError> {
    match executor
        .state
        .stack(stack_idx)
        .read_at(index)
        .clone()
        .elide_cached_wrappers_rec()
    {
        Value::Nil => Ok(None),
        Value::String(value) => Ok(Some(value.to_string())),
        other => Err(ExecutorError::type_error_for(
            "nil / string",
            other.type_name(),
            name,
        )),
    }
}

fn read_nonnegative_float(
    executor: &Executor,
    stack_idx: usize,
    index: i32,
    name: &'static str,
) -> Result<f32, ExecutorError> {
    let value = crate::read_float(executor, stack_idx, index, name)? as f32;
    if !value.is_finite() || value < 0.0 {
        return Err(ExecutorError::InvalidArgument {
            arg: name,
            message: "must be a non-negative finite number",
        });
    }
    Ok(value)
}

fn text_render_quality(executor: &Executor) -> text::RenderQuality {
    match executor.text_render_quality() {
        TextRenderQuality::Normal => text::RenderQuality::Normal,
        TextRenderQuality::High => text::RenderQuality::High,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn font_source_string(
    executor: &Executor,
    stack_idx: usize,
    font: &str,
) -> Result<String, ExecutorError> {
    if font_looks_like_path(font) {
        return resolve_file_path(executor, stack_idx, font).map(|path| path.display().to_string());
    }

    Ok(font.to_owned())
}

#[cfg(target_arch = "wasm32")]
fn font_source_string(
    _executor: &Executor,
    _stack_idx: usize,
    font: &str,
) -> Result<String, ExecutorError> {
    Ok(font.to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn font_looks_like_path(font: &str) -> bool {
    let path = std::path::Path::new(font);
    path.is_absolute()
        || font.contains('/')
        || font.contains('\\')
        || path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "ttf" | "otf" | "ttc" | "otc"
                )
            })
}

fn normalize_or(vec: Float3, fallback: Float3) -> Float3 {
    if vec.len_sq() > 1e-8 {
        vec.normalize()
    } else {
        fallback
    }
}

fn resolve_arrow_plane_normal(tangent: Float3, normal: Float3) -> Float3 {
    let normal = normalize_or(normal, Float3::Z);
    if normal.cross(tangent).len_sq() > 1e-8 {
        return normal;
    }

    let helper = if tangent.z.abs() < 0.9 {
        Float3::Z
    } else {
        Float3::X
    };
    normalize_or(helper.cross(tangent), Float3::Y)
}

fn path_arc_point(start: Float3, t: f32, end: Float3, path_arc: Float3) -> Float3 {
    if path_arc.len_sq() <= 1e-12 {
        return start.lerp(end, t);
    }

    let delta = end - start;
    if delta.len_sq() <= 1e-12 {
        return start.lerp(end, t);
    }

    let cross = path_arc.cross(delta);
    let cross_len = cross.len();
    if cross_len <= 1e-6 {
        return start.lerp(end, t);
    }

    let alpha = path_arc.len();
    let tan_half = (alpha / 2.0).tan();
    if !alpha.is_finite() || alpha.abs() <= 1e-6 || !tan_half.is_finite() || tan_half.abs() <= 1e-6
    {
        return start.lerp(end, t);
    }

    let pivot = (start + end) / 2.0 + cross * (delta.len() / (2.0 * tan_half * cross_len));
    let radius_vec = start - pivot;
    let radius = radius_vec.len();
    if radius <= 1e-6 {
        return start.lerp(end, t);
    }

    let a_prime = radius_vec / radius;
    let a_prime_norm = path_arc.cross(a_prime);
    let a_prime_norm_len = a_prime_norm.len();
    if a_prime_norm_len <= 1e-6 {
        return start.lerp(end, t);
    }

    let theta = t * alpha;
    pivot
        + a_prime * (theta.cos() * radius)
        + (a_prime_norm / a_prime_norm_len) * (theta.sin() * radius)
}

fn orient_contour_to_normal(contour: &mut [Float3], normal: Float3) {
    let mut area_normal = Float3::ZERO;
    for i in 0..contour.len() {
        area_normal += contour[i].cross(contour[(i + 1) % contour.len()]);
    }
    if area_normal.dot(normal) < 0.0 {
        contour.reverse();
    }
}

/// Default arrow geometry with user multipliers on the arrowhead length and
/// width, and an optional tail arrowhead. `1.0`/`1.0`/`false` reproduces the
/// default style exactly.
pub(super) fn vector_like_mesh_with_tip(
    tail: Float3,
    delta: Float3,
    normal: Float3,
    path_arc: f64,
    tip_len_scale: f32,
    tip_width_scale: f32,
    double_headed: bool,
) -> Result<Value, ExecutorError> {
    let style = VectorLikeStyle {
        head_len_scale: tip_len_scale.max(0.0),
        head_width_scale: tip_width_scale.max(0.0),
        double_headed,
        ..DEFAULT_VECTOR_LIKE_STYLE
    };
    vector_like_mesh_with_style(tail, delta, normal, path_arc, style)
}

pub(super) fn vector_like_mesh_with_style(
    tail: Float3,
    delta: Float3,
    normal: Float3,
    path_arc: f64,
    style: VectorLikeStyle,
) -> Result<Value, ExecutorError> {
    let len = delta.len();
    if len <= 1e-6 {
        return Ok(mesh_from_parts(
            vec![default_dot(tail, normalize_or(normal, Float3::Z))],
            vec![],
            vec![],
        ));
    }

    let tangent = delta / len;
    let normal = resolve_arrow_plane_normal(tangent, normal);
    let path_arc = path_arc as f32;
    let alpha = path_arc.abs();
    let samples = if alpha <= 1e-6 {
        2
    } else {
        DEFAULT_ARROW_PATH_SAMPLES
    };
    ensure_limit("arrow samples", samples, MAX_CURVE_SAMPLES)?;

    let head_radius = (len * style.head_radius_over_length).min(style.max_head_radius);
    let stem_radius = (head_radius * style.stem_radius_over_head_radius)
        .min(len * style.max_stem_radius_over_length);
    let head_half_width = ((head_radius * style.head_width_over_radius)
        .min(len * style.max_head_half_width_over_length)
        * style.head_width_scale)
        .min(len * 0.45);
    let head_depth = ((head_radius * style.head_depth_over_radius)
        .min(len * style.max_head_depth_over_length)
        * style.head_len_scale)
        .min(len * 0.9);
    let sinc = if alpha <= 1e-6 {
        1.0
    } else {
        (alpha / 2.0).sin() / (alpha / 2.0)
    };
    let modded_length = if sinc.abs() <= 1e-6 { len } else { len / sinc };
    let shaft_end = if modded_length <= 1e-6 {
        0.0
    } else {
        ((modded_length - head_depth).max(0.0) / modded_length).clamp(0.0, 1.0)
    };
    // with a tail head, the shaft also stops short at the start
    let shaft_start = if style.double_headed && modded_length > 1e-6 {
        (head_depth / modded_length).clamp(0.0, 1.0).min(shaft_end)
    } else {
        0.0
    };

    let start = tail;
    let end = tail + delta;
    let path_arc_vec = normal * path_arc;
    let mut centers = Vec::with_capacity(samples);
    for i in 0..samples {
        let t = i as f32 / (samples - 1) as f32;
        centers.push(path_arc_point(
            start,
            shaft_start + t * (shaft_end - shaft_start),
            end,
            path_arc_vec,
        ));
    }

    let mut offsets = Vec::with_capacity(samples);
    for i in 0..samples {
        let prev = centers[i.saturating_sub(1)];
        let next = centers[(i + 1).min(samples - 1)];
        let seg = normalize_or(next - prev, tangent);
        offsets.push(normal.cross(seg).normalize() * stem_radius);
    }

    let tip_dir = normalize_or(end - centers[samples - 1], tangent);
    let side_dir = normalize_or(offsets[samples - 1], normal.cross(tip_dir));
    let mut contour = Vec::with_capacity(samples * 2 + 6);
    for (center, offset) in centers.iter().zip(offsets.iter()) {
        contour.push(*center + *offset);
    }
    contour.push(centers[samples - 1] + side_dir * head_half_width);
    contour.push(end);
    contour.push(centers[samples - 1] - side_dir * head_half_width);
    for (center, offset) in centers.iter().zip(offsets.iter()).rev() {
        contour.push(*center - *offset);
    }
    if style.double_headed {
        let tail_dir = normalize_or(start - centers[0], -tangent);
        let tail_side = normalize_or(offsets[0], normal.cross(tail_dir));
        contour.push(centers[0] - tail_side * head_half_width);
        contour.push(start);
        contour.push(centers[0] + tail_side * head_half_width);
    }
    orient_contour_to_normal(&mut contour, normal);

    let (lins, tris) = tessellate_planar_loops(&[contour], normal)?;
    Ok(mesh_from_parts(vec![], lins, tris))
}

#[cfg(test)]
fn fan_tris(points: &[Float3], boundary_lins: &mut [geo::mesh::Lin]) -> Vec<geo::mesh::Tri> {
    let mut out = Vec::new();
    if points.len() >= 3 {
        for i in 1..points.len() - 1 {
            let mut tri = default_tri(points[0], points[i], points[i + 1]);
            tri.ab = if i == 1 { mesh_ref(0) } else { (i - 2) as i32 };
            tri.bc = mesh_ref(i);
            tri.ca = if i + 1 == points.len() - 1 {
                mesh_ref(points.len() - 1)
            } else {
                i as i32
            };
            out.push(tri);
        }

        if !boundary_lins.is_empty() {
            boundary_lins[0].inv = mesh_ref(0);
            for (i, line) in boundary_lins
                .iter_mut()
                .enumerate()
                .take(points.len() - 1)
                .skip(1)
            {
                line.inv = mesh_ref(i - 1);
            }
            boundary_lins[points.len() - 1].inv = mesh_ref(points.len() - 3);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use executor::value::Value;
    use geo::simd::Float3;

    use super::{
        ARROW_MAX_HEAD_HALF_WIDTH_OVER_LENGTH, DEFAULT_VECTOR_LIKE_STYLE, closed_polyline,
        fan_tris, mesh_ref, open_polyline, triangle_mesh, vector_like_mesh_with_style,
    };

    fn mesh_y_radius(mesh: &geo::mesh::Mesh) -> f32 {
        let tri_positions = mesh
            .tris
            .iter()
            .flat_map(|tri| [tri.a.pos, tri.b.pos, tri.c.pos]);
        let lin_positions = mesh.lins.iter().flat_map(|lin| [lin.a.pos, lin.b.pos]);
        tri_positions
            .chain(lin_positions)
            .map(|pos| pos.y.abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn closed_polyline_sets_reciprocal_links() {
        let lines = closed_polyline(&[Float3::X, Float3::Y, Float3::Z, Float3::ZERO], Float3::Z);
        for (i, line) in lines.iter().enumerate() {
            assert_eq!(lines[line.prev as usize].next, i as i32);
            assert_eq!(lines[line.next as usize].prev, i as i32);
        }
    }

    #[test]
    fn open_polyline_sets_endpoints_to_negative_one() {
        let lines = open_polyline(&[Float3::X, Float3::Y, Float3::Z], Float3::Z);
        assert_eq!(lines[0].prev, -1);
        assert_eq!(lines[0].next, 1);
        assert_eq!(lines[1].prev, 0);
        assert_eq!(lines[1].next, -1);
    }

    #[test]
    fn fan_tris_sets_boundary_and_neighbor_refs() {
        let points = [Float3::ZERO, Float3::X, Float3::Y, Float3::Z];
        let mut lines = closed_polyline(&points, Float3::Z);
        let tris = fan_tris(&points, &mut lines);

        assert_eq!(tris.len(), 2);
        assert_eq!(tris[0].ab, mesh_ref(0));
        assert_eq!(tris[0].bc, mesh_ref(1));
        assert_eq!(tris[0].ca, 1);
        assert_eq!(tris[1].ab, 0);
        assert_eq!(tris[1].bc, mesh_ref(2));
        assert_eq!(tris[1].ca, mesh_ref(3));
        assert_eq!(lines[0].inv, mesh_ref(0));
        assert_eq!(lines[1].inv, mesh_ref(0));
        assert_eq!(lines[2].inv, mesh_ref(1));
        assert_eq!(lines[3].inv, mesh_ref(1));
    }

    #[test]
    fn triangle_mesh_sets_closed_boundary_links() {
        let Value::Mesh(mesh) = triangle_mesh(Float3::ZERO, Float3::X, Float3::Y, Float3::Z) else {
            panic!("expected mesh");
        };

        assert_eq!(mesh.lins.len(), 3);
        for (i, line) in mesh.lins.iter().enumerate() {
            assert_eq!(mesh.lins[line.prev as usize].next, i as i32);
            assert_eq!(mesh.lins[line.next as usize].prev, i as i32);
            assert_eq!(line.inv, mesh_ref(0));
        }
    }

    #[test]
    fn vector_like_mesh_builds_connected_arrow_surface() {
        let Value::Mesh(mesh) = vector_like_mesh_with_style(
            Float3::ZERO,
            Float3::new(1.0, 0.0, 0.0),
            Float3::Z,
            0.0,
            DEFAULT_VECTOR_LIKE_STYLE,
        )
        .unwrap() else {
            panic!("expected mesh");
        };

        assert!(mesh.has_consistent_topology());
        assert_eq!(mesh.dots.len(), 0);
        assert!(mesh.lins.len() >= 6);
        assert!(mesh.tris.len() >= 4);
    }

    #[test]
    fn vector_like_mesh_supports_curved_arrow_paths() {
        let Value::Mesh(mesh) = vector_like_mesh_with_style(
            Float3::ZERO,
            Float3::new(1.0, 0.0, 0.0),
            Float3::Z,
            0.8,
            DEFAULT_VECTOR_LIKE_STYLE,
        )
        .unwrap() else {
            panic!("expected mesh");
        };

        assert!(mesh.has_consistent_topology());
        assert!(mesh.lins.len() > 16);
        assert!(mesh.tris.len() > 16);
    }

    #[test]
    fn vector_like_mesh_scales_down_for_short_arrows() {
        let Value::Mesh(mesh) = vector_like_mesh_with_style(
            Float3::ZERO,
            Float3::new(0.05, 0.0, 0.0),
            Float3::Z,
            0.0,
            DEFAULT_VECTOR_LIKE_STYLE,
        )
        .unwrap() else {
            panic!("expected mesh");
        };

        assert!(mesh.has_consistent_topology());
        assert!(
            mesh_y_radius(&mesh) <= 0.05 * ARROW_MAX_HEAD_HALF_WIDTH_OVER_LENGTH + 1e-5,
            "short arrows should stay visually narrow"
        );
    }
}

#[stdlib_func]
pub fn mk_dot(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let point = read_float3(executor, stack_idx, -1, "point")?;
    Ok(mesh_from_parts_with_dot_radius(
        vec![default_dot(point, Float3::Z)],
        vec![],
        vec![],
        DEFAULT_DOT_RADIUS,
    ))
}

/// the finished arrays of a template shape at one size: a scene builds the
/// same small circle hundreds of times per frame, and since a mesh's arrays
/// are shared until edited, the second construction costs three reference
/// counts instead of writing and normalising the shape again
#[derive(Clone, PartialEq, Eq, Hash)]
enum TemplateKey {
    Polygon { samples: usize, radius: u32 },
    Rect { width: u32, height: u32 },
}

type TemplateParts = (Shared<Dot>, Shared<Lin>, Shared<Tri>);

/// templates are kept by size, not count: a swarm of circles with hundreds of
/// distinct radii must fit, or every frame rebuilds them all
const TEMPLATE_CACHE_BYTES: usize = 32 << 20;

struct Template {
    parts: TemplateParts,
    // pinned on reuse, so a shape built once per frame pays no bounds walk
    bounds_pinned: bool,
}

#[derive(Default)]
struct TemplateCache {
    templates: HashMap<TemplateKey, Template>,
    bytes: usize,
}

impl TemplateCache {
    fn insert(&mut self, key: TemplateKey, parts: TemplateParts) {
        let (dots, lins, tris) = &parts;
        let bytes = dots.len() * size_of::<Dot>()
            + lins.len() * size_of::<Lin>()
            + tris.len() * size_of::<Tri>();
        if self.bytes + bytes > TEMPLATE_CACHE_BYTES {
            self.templates.clear();
            self.bytes = 0;
        }
        self.bytes += bytes;
        self.templates.insert(
            key,
            Template {
                parts,
                bounds_pinned: false,
            },
        );
    }
}

thread_local! {
    static TEMPLATES: RefCell<TemplateCache> = RefCell::default();
}

fn template_mesh(
    key: TemplateKey,
    build: impl FnOnce() -> Result<(Vec<Lin>, Vec<Tri>), ExecutorError>,
) -> Result<Value, ExecutorError> {
    let cached = TEMPLATES.with(|templates| {
        let mut templates = templates.borrow_mut();
        let template = templates.templates.get_mut(&key)?;
        if !template.bounds_pinned {
            pin_template_bounds(&template.parts);
            template.bounds_pinned = true;
        }
        Some(template.parts.clone())
    });
    let (dots, lins, tris) = match cached {
        Some(parts) => parts,
        None => {
            let (lins, tris) = build()?;
            let Value::Mesh(mesh) = mesh_from_parts(vec![], lins, tris) else {
                unreachable!("mesh_from_parts builds a mesh");
            };
            let parts = (mesh.dots.clone(), mesh.lins.clone(), mesh.tris.clone());
            TEMPLATES.with(|templates| templates.borrow_mut().insert(key, parts));
            return Ok(Value::Mesh(mesh));
        }
    };
    let mesh = Mesh {
        dots,
        lins,
        tris,
        uniform: Uniforms {
            dot_radius: 0.0,
            ..Uniforms::default()
        },
        tag: vec![],
        version: Mesh::fresh_version(),
    };
    Ok(Value::Mesh(Arc::new(mesh)))
}

#[stdlib_func]
pub fn mk_circle(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let radius = crate::read_float(executor, stack_idx, -2, "radius")? as f32;
    let samples = read_int(executor, stack_idx, -1, "samples")?.max(3) as usize;
    ensure_limit("circle samples", samples, MAX_POLYGON_POINTS)?;
    template_mesh(
        TemplateKey::Polygon {
            samples,
            radius: radius.to_bits(),
        },
        || polygon_surface(radius, samples),
    )
}

#[stdlib_func]
pub fn mk_annulus(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let center = Float3::ZERO;
    let inner = crate::read_float(executor, stack_idx, -2, "inner")? as f32;
    let outer = crate::read_float(executor, stack_idx, -1, "outer")? as f32;
    let samples = 64usize;
    let (x, y, normal) = polygon_basis(Float3::Z);
    let inner_pts: Vec<_> = (0..samples)
        .map(|i| {
            let theta = std::f32::consts::TAU * i as f32 / samples as f32;
            center + x * (inner * theta.cos()) + y * (inner * theta.sin())
        })
        .collect();
    let outer_pts: Vec<_> = (0..samples)
        .map(|i| {
            let theta = std::f32::consts::TAU * i as f32 / samples as f32;
            center + x * (outer * theta.cos()) + y * (outer * theta.sin())
        })
        .collect();
    let mut inner_pts = inner_pts;
    inner_pts.reverse();
    let (lins, tris) = tessellate_planar_loops(&[outer_pts, inner_pts], normal)?;
    Ok(mesh_from_parts(vec![], lins, tris))
}

#[stdlib_func]
pub fn mk_square(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let width = crate::read_float(executor, stack_idx, -1, "width")? as f32;
    template_mesh(
        TemplateKey::Rect {
            width: width.to_bits(),
            height: width.to_bits(),
        },
        || rect_surface(width, width),
    )
}

#[stdlib_func]
pub fn mk_rect(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let width = crate::read_float(executor, stack_idx, -2, "width")? as f32;
    let height = crate::read_float(executor, stack_idx, -1, "height")? as f32;
    template_mesh(
        TemplateKey::Rect {
            width: width.to_bits(),
            height: height.to_bits(),
        },
        || rect_surface(width, height),
    )
}

#[stdlib_func]
pub fn mk_regular_polygon(
    executor: &mut Executor,
    stack_idx: usize,
) -> Result<Value, ExecutorError> {
    let n = read_int(executor, stack_idx, -2, "n")?.max(3) as usize;
    ensure_limit("regular polygon sides", n, MAX_POLYGON_POINTS)?;
    let radius = crate::read_float(executor, stack_idx, -1, "circumradius")? as f32;
    template_mesh(
        TemplateKey::Polygon {
            samples: n,
            radius: radius.to_bits(),
        },
        || polygon_surface(radius, n),
    )
}

#[stdlib_func]
pub fn mk_polygon(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let vertices = read_float3_list(executor, stack_idx, -2, "vertices")?;
    ensure_limit("polygon vertices", vertices.len(), MAX_POLYGON_POINTS)?;
    let normal = read_float3(executor, stack_idx, -1, "normal_hint")?;
    let (lins, tris) = tessellate_planar_loops(&[vertices], normal)?;
    Ok(mesh_from_parts(vec![], lins, tris))
}

#[stdlib_func]
pub fn mk_polyline(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let vertices = read_float3_list(executor, stack_idx, -2, "vertices")?;
    ensure_limit("polyline vertices", vertices.len(), MAX_CURVE_SAMPLES)?;
    let normal = read_float3(executor, stack_idx, -1, "normal_hint")?;
    Ok(mesh_from_parts(
        vec![],
        open_polyline(&vertices, normal),
        vec![],
    ))
}

#[stdlib_func]
pub fn mk_line(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let start = read_float3(executor, stack_idx, -3, "start")?;
    let end = read_float3(executor, stack_idx, -2, "end")?;
    let normal = read_float3(executor, stack_idx, -1, "normal")?;
    Ok(mesh_from_parts(
        vec![],
        vec![default_lin(start, end, normal)],
        vec![],
    ))
}

#[stdlib_func]
pub fn mk_arrow(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let start = read_float3(executor, stack_idx, -7, "start")?;
    let end = read_float3(executor, stack_idx, -6, "end")?;
    let normal = read_float3(executor, stack_idx, -5, "normal")?;
    let path_arc = crate::read_float(executor, stack_idx, -4, "path_arc")?;
    let tip_len = read_nonnegative_float(executor, stack_idx, -3, "tip_length")?;
    let tip_width = read_nonnegative_float(executor, stack_idx, -2, "tip_width")?;
    let double_headed = read_flag(executor, stack_idx, -1, "double_headed")?;
    vector_like_mesh_with_tip(
        start,
        end - start,
        normal,
        path_arc,
        tip_len,
        tip_width,
        double_headed,
    )
}

#[stdlib_func]
pub fn mk_arc(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let center = Float3::ZERO;
    let radius = crate::read_float(executor, stack_idx, -3, "radius")? as f32;
    let theta0 = crate::read_float(executor, stack_idx, -2, "theta0")? as f32;
    let theta1 = crate::read_float(executor, stack_idx, -1, "theta1")? as f32;
    let (x, y, normal) = polygon_basis(Float3::Z);
    let steps = (((theta1 - theta0).abs() / std::f32::consts::TAU) * 64.0).ceil() as usize + 2;
    ensure_limit("arc samples", steps, MAX_CURVE_SAMPLES)?;
    let points: Vec<_> = (0..steps)
        .map(|i| {
            let t = i as f32 / (steps - 1) as f32;
            let theta = theta0 + (theta1 - theta0) * t;
            center + x * (radius * theta.cos()) + y * (radius * theta.sin())
        })
        .collect();
    Ok(mesh_from_parts(
        vec![],
        open_polyline(&points, normal),
        vec![],
    ))
}

#[stdlib_func]
pub fn mk_capsule(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let start_center = read_float3(executor, stack_idx, -5, "start_center")?;
    let end_center = read_float3(executor, stack_idx, -4, "end_center")?;
    let start_radius = crate::read_float(executor, stack_idx, -3, "start_radius")? as f32;
    let end_radius = crate::read_float(executor, stack_idx, -2, "end_radius")? as f32;
    let normal = read_float3(executor, stack_idx, -1, "normal")?;
    let axis_delta = end_center - start_center;
    let axis = if axis_delta.len_sq() > 1e-8 {
        axis_delta.normalize()
    } else if normal.len_sq() > 1e-8 {
        let normal = normal.normalize();
        let alt = if normal.x.abs() < 0.9 {
            Float3::X
        } else {
            Float3::Y
        };
        alt.cross(normal).normalize()
    } else {
        Float3::X
    };
    let side_raw = normal.cross(axis);
    let side = if side_raw.len_sq() > 1e-8 {
        side_raw.normalize()
    } else {
        // normal ∥ axis; pick any perpendicular
        let alt = if axis.x.abs() < 0.9 {
            Float3::X
        } else {
            Float3::Y
        };
        alt.cross(axis).normalize()
    };
    let steps = 16usize;
    let mut points = Vec::with_capacity((steps + 1) * 2);
    for i in 0..=steps {
        let theta = std::f32::consts::PI * (0.5 + i as f32 / steps as f32);
        points.push(
            start_center
                + axis * (start_radius * theta.cos())
                + side * (start_radius * theta.sin()),
        );
    }
    for i in 0..=steps {
        let theta = std::f32::consts::PI * (1.5 + i as f32 / steps as f32);
        points.push(
            end_center + axis * (end_radius * theta.cos()) + side * (end_radius * theta.sin()),
        );
    }
    let (lins, tris) = tessellate_planar_loops(&[points], normal)?;
    Ok(mesh_from_parts(vec![], lins, tris))
}

#[stdlib_func]
pub fn mk_triangle(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let p = read_float3(executor, stack_idx, -4, "p")?;
    let q = read_float3(executor, stack_idx, -3, "q")?;
    let r = read_float3(executor, stack_idx, -2, "r")?;
    let normal = read_float3(executor, stack_idx, -1, "normal_hint")?;
    Ok(triangle_mesh(p, q, r, normal))
}

#[stdlib_func]
pub fn mk_sphere(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let center = Float3::ZERO;
    let radius = crate::read_float(executor, stack_idx, -2, "radius")? as f32;
    let depth = read_int(executor, stack_idx, -1, "sample_depth")?.max(0) as usize;
    let lat_steps = (8usize << depth).max(8);
    let lon_steps = (lat_steps * 2).max(16);
    let sphere_tris = 2 * lon_steps * lat_steps.saturating_sub(1);
    ensure_surface_triangles("sphere triangles", sphere_tris)?;
    let top = center + Float3::new(0.0, radius, 0.0);
    let bottom = center + Float3::new(0.0, -radius, 0.0);
    let mut vertices = vec![SurfaceVertex {
        pos: top,
        col: Float4::new(0.0, 0.0, 0.0, 1.0),
        uv: Float2::ZERO,
    }];
    for i in 1..lat_steps {
        let phi = std::f32::consts::PI * i as f32 / lat_steps as f32;
        for j in 0..lon_steps {
            let theta = std::f32::consts::TAU * j as f32 / lon_steps as f32;
            vertices.push(SurfaceVertex {
                pos: center
                    + Float3::new(
                        radius * phi.sin() * theta.cos(),
                        radius * phi.cos(),
                        radius * phi.sin() * theta.sin(),
                    ),
                col: Float4::new(0.0, 0.0, 0.0, 1.0),
                uv: Float2::ZERO,
            });
        }
    }
    let bottom_idx = vertices.len();
    vertices.push(SurfaceVertex {
        pos: bottom,
        col: Float4::new(0.0, 0.0, 0.0, 1.0),
        uv: Float2::ZERO,
    });

    let ring = |lat: usize, lon: usize| 1 + (lat - 1) * lon_steps + lon % lon_steps;
    let mut faces = Vec::with_capacity(lat_steps * lon_steps * 2);
    for j in 0..lon_steps {
        faces.push([0, ring(1, j), ring(1, j + 1)]);
    }
    for i in 1..lat_steps - 1 {
        for j in 0..lon_steps {
            let p00 = ring(i, j);
            let p01 = ring(i, j + 1);
            let p10 = ring(i + 1, j);
            let p11 = ring(i + 1, j + 1);
            faces.push([p00, p10, p11]);
            faces.push([p00, p11, p01]);
        }
    }
    for j in 0..lon_steps {
        faces.push([
            ring(lat_steps - 1, j),
            bottom_idx,
            ring(lat_steps - 1, j + 1),
        ]);
    }

    let (lins, tris) = build_indexed_surface(&vertices, &faces, &BoundaryEdges::default());
    Ok(mesh_from_parts(vec![], lins, tris))
}

#[stdlib_func]
pub fn mk_rect_prism(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let center = Float3::ZERO;
    let dims = read_float3(executor, stack_idx, -1, "dimensions")?;
    let hx = dims.x / 2.0;
    let hy = dims.y / 2.0;
    let hz = dims.z / 2.0;
    let pts = [
        center + Float3::new(-hx, -hy, -hz),
        center + Float3::new(hx, -hy, -hz),
        center + Float3::new(hx, hy, -hz),
        center + Float3::new(-hx, hy, -hz),
        center + Float3::new(-hx, -hy, hz),
        center + Float3::new(hx, -hy, hz),
        center + Float3::new(hx, hy, hz),
        center + Float3::new(-hx, hy, hz),
    ];
    let faces = [
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [1, 2, 6],
        [1, 6, 5],
        [2, 3, 7],
        [2, 7, 6],
        [3, 0, 4],
        [3, 4, 7],
    ];
    let tris = build_indexed_tris(&pts, &faces);
    Ok(mesh_from_parts(vec![], vec![], tris))
}

#[stdlib_func]
pub fn mk_cylinder(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let center = Float3::ZERO;
    let radius = crate::read_float(executor, stack_idx, -4, "radius")? as f32;
    let height = crate::read_float(executor, stack_idx, -3, "height")? as f32;
    let direction = read_float3(executor, stack_idx, -2, "direction")?;
    let samples = read_int(executor, stack_idx, -1, "sample_count")?.max(3) as usize;
    ensure_limit("cylinder samples", samples, MAX_POLYGON_POINTS)?;
    ensure_surface_triangles("cylinder triangles", samples.saturating_mul(4))?;
    let axis = if direction.len_sq() <= 1e-12 {
        Float3::Y
    } else {
        direction.normalize()
    };
    let (x, z, _) = polygon_basis(axis);
    let half = axis * (height / 2.0);
    let top_center = center + half;
    let bottom_center = center - half;
    let top: Vec<_> = (0..samples)
        .map(|i| {
            let theta = std::f32::consts::TAU * i as f32 / samples as f32;
            top_center + x * (radius * theta.cos()) + z * (radius * theta.sin())
        })
        .collect();
    let bottom: Vec<_> = (0..samples)
        .map(|i| {
            let theta = std::f32::consts::TAU * i as f32 / samples as f32;
            bottom_center + x * (radius * theta.cos()) + z * (radius * theta.sin())
        })
        .collect();

    let mut vertices = Vec::with_capacity(samples * 2 + 2);
    vertices.extend(bottom.iter().copied());
    vertices.extend(top.iter().copied());
    let top_center_idx = vertices.len();
    vertices.push(top_center);
    let bottom_center_idx = vertices.len();
    vertices.push(bottom_center);

    let mut faces = Vec::with_capacity(samples * 4);
    for i in 0..samples {
        let next = (i + 1) % samples;
        faces.push([i, next, samples + next]);
        faces.push([i, samples + next, samples + i]);
        faces.push([top_center_idx, samples + i, samples + next]);
        faces.push([bottom_center_idx, next, i]);
    }

    let tris = build_indexed_tris(&vertices, &faces);
    Ok(mesh_from_parts(vec![], vec![], tris))
}

#[stdlib_func]
pub fn mk_cone(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let apex = read_float3(executor, stack_idx, -4, "apex")?;
    let base = read_float3(executor, stack_idx, -3, "base")?;
    let radius = crate::read_float(executor, stack_idx, -2, "radius")? as f32;
    let samples = read_int(executor, stack_idx, -1, "sample_count")?.max(3) as usize;
    ensure_limit("cone samples", samples, MAX_POLYGON_POINTS)?;
    ensure_surface_triangles("cone triangles", samples.saturating_mul(2))?;
    let axis = (apex - base).normalize();
    let (x, y, _) = polygon_basis(axis);
    let ring: Vec<_> = (0..samples)
        .map(|i| {
            let theta = std::f32::consts::TAU * i as f32 / samples as f32;
            base + x * (radius * theta.cos()) + y * (radius * theta.sin())
        })
        .collect();

    let mut vertices = ring.clone();
    let apex_idx = vertices.len();
    vertices.push(apex);
    let base_idx = vertices.len();
    vertices.push(base);

    let mut faces = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let next = (i + 1) % samples;
        faces.push([i, next, apex_idx]);
        faces.push([base_idx, next, i]);
    }
    let surface_vertices: Vec<_> = vertices
        .into_iter()
        .map(|pos| SurfaceVertex {
            pos,
            col: Float4::new(0.0, 0.0, 0.0, 1.0),
            uv: Float2::ZERO,
        })
        .collect();
    let (lins, tris) = build_indexed_surface(&surface_vertices, &faces, &BoundaryEdges::default());
    Ok(mesh_from_parts(vec![], lins, tris))
}

#[stdlib_func]
pub fn mk_torus(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let major = crate::read_float(executor, stack_idx, -4, "major_radius")? as f32;
    let minor = crate::read_float(executor, stack_idx, -3, "minor_radius")? as f32;
    let major_samples = read_int(executor, stack_idx, -2, "major_samples")?.max(3) as usize;
    let minor_samples = read_int(executor, stack_idx, -1, "minor_samples")?.max(3) as usize;
    ensure_limit("torus major samples", major_samples, MAX_POLYGON_POINTS)?;
    ensure_limit("torus minor samples", minor_samples, MAX_POLYGON_POINTS)?;
    let torus_quads = checked_product("torus cells", major_samples, minor_samples, MAX_GRID_CELLS)?;
    ensure_surface_triangles("torus triangles", torus_quads.saturating_mul(2))?;
    let (x, y, n) = polygon_basis(Float3::Z);
    let mut vertices = Vec::with_capacity(major_samples * minor_samples);

    let point = |u: usize, v: usize| {
        let theta = std::f32::consts::TAU * u as f32 / major_samples as f32;
        let phi = std::f32::consts::TAU * v as f32 / minor_samples as f32;
        let ring_center = x * (major * theta.cos()) + y * (major * theta.sin());
        let ring_normal = (x * theta.cos() + y * theta.sin()).normalize();
        ring_center + ring_normal * (minor * phi.cos()) + n * (minor * phi.sin())
    };

    for u in 0..major_samples {
        for v in 0..minor_samples {
            vertices.push(point(u, v));
        }
    }

    let index = |u: usize, v: usize| u * minor_samples + v;
    let mut faces = Vec::with_capacity(major_samples * minor_samples * 2);
    for u in 0..major_samples {
        let un = (u + 1) % major_samples;
        for v in 0..minor_samples {
            let vn = (v + 1) % minor_samples;
            faces.push([index(u, v), index(un, v), index(un, vn)]);
            faces.push([index(u, v), index(un, vn), index(u, vn)]);
        }
    }

    let surface_vertices: Vec<_> = vertices
        .into_iter()
        .map(|pos| SurfaceVertex {
            pos,
            col: Float4::new(0.0, 0.0, 0.0, 1.0),
            uv: Float2::ZERO,
        })
        .collect();
    let (lins, tris) = build_indexed_surface(&surface_vertices, &faces, &BoundaryEdges::default());
    Ok(mesh_from_parts(vec![], lins, tris))
}

#[stdlib_func]
pub fn mk_plane(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let dist = crate::read_float(executor, stack_idx, -3, "dist")? as f32;
    let width = crate::read_float(executor, stack_idx, -2, "width")? as f32;
    let height = crate::read_float(executor, stack_idx, -1, "height")? as f32;
    let (_, _, n) = polygon_basis(Float3::Z);
    let center = n * dist;
    let (x, y, _) = polygon_basis(n);
    let corners = vec![
        center - x * (width / 2.0) - y * (height / 2.0),
        center + x * (width / 2.0) - y * (height / 2.0),
        center + x * (width / 2.0) + y * (height / 2.0),
        center - x * (width / 2.0) + y * (height / 2.0),
    ];
    let (lins, tris) = tessellate_planar_loops(&[corners], n)?;
    Ok(mesh_from_parts(vec![], lins, tris))
}

#[stdlib_func]
pub fn mk_bezier(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let control_points = read_float3_list(executor, stack_idx, -1, "control_points")?;
    if control_points.len() < 2 {
        return Ok(mesh_from_parts(vec![], vec![], vec![]));
    }
    let samples = 64usize;
    let mut points = Vec::with_capacity(samples);
    for i in 0..samples {
        let t = i as f32 / (samples - 1) as f32;
        let mut layer = control_points.clone();
        while layer.len() > 1 {
            layer = layer.windows(2).map(|w| w[0].lerp(w[1], t)).collect();
        }
        points.push(layer[0]);
    }
    let normal = if control_points.len() >= 3 {
        let a = control_points[1] - control_points[0];
        let b = control_points[2] - control_points[1];
        let cross = a.cross(b);
        if cross.len_sq() > 1e-6 {
            cross.normalize()
        } else {
            Float3::Z
        }
    } else {
        Float3::Z
    };
    Ok(mesh_from_parts(
        vec![],
        open_polyline(&points, normal),
        vec![],
    ))
}

#[stdlib_func]
pub fn mk_vector(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let tail = read_float3(executor, stack_idx, -6, "tail")?;
    let delta = read_float3(executor, stack_idx, -5, "delta")?;
    let normal = read_float3(executor, stack_idx, -4, "normal")?;
    let tip_len = read_nonnegative_float(executor, stack_idx, -3, "tip_length")?;
    let tip_width = read_nonnegative_float(executor, stack_idx, -2, "tip_width")?;
    let double_headed = read_flag(executor, stack_idx, -1, "double_headed")?;
    vector_like_mesh_with_tip(tail, delta, normal, 0.0, tip_len, tip_width, double_headed)
}

#[stdlib_func]
pub fn mk_half_vector(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let tail = read_float3(executor, stack_idx, -3, "tail")?;
    let delta = read_float3(executor, stack_idx, -2, "delta")?;
    let normal = read_float3(executor, stack_idx, -1, "normal")?;
    Ok(mesh_from_parts(
        vec![],
        vec![default_lin(tail, tail + delta, normal)],
        vec![],
    ))
}

#[cfg(target_arch = "wasm32")]
#[stdlib_func]
pub fn mk_image(_executor: &mut Executor, _stack_idx: usize) -> Result<Value, ExecutorError> {
    Err(ExecutorError::invalid_invocation(
        "Image(...) is not supported in the WebAssembly runtime yet",
    ))
}

#[cfg(not(target_arch = "wasm32"))]
#[stdlib_func]
pub async fn mk_image(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let image = read_string(executor, stack_idx, -4, "name").await?;
    let image = resolve_file_path(executor, stack_idx, &image)?;
    let center = read_float3(executor, stack_idx, -3, "center")?;
    let width = crate::read_float(executor, stack_idx, -2, "width")? as f32;
    let height = crate::read_float(executor, stack_idx, -1, "height")? as f32;
    let normal = Float3::Z;
    let (x, y, _) = polygon_basis(normal);
    let corners = [
        center - x * (width / 2.0) - y * (height / 2.0),
        center + x * (width / 2.0) - y * (height / 2.0),
        center + x * (width / 2.0) + y * (height / 2.0),
        center - x * (width / 2.0) + y * (height / 2.0),
    ];
    let (lins, tris) = tessellate_planar_loops(&[corners.to_vec()], normal)?;
    let mut mesh = match mesh_from_parts(vec![], lins, tris) {
        Value::Mesh(mesh) => (*mesh).clone(),
        _ => unreachable!(),
    };
    set_triangle_uv_rect(&mut mesh, corners[0], corners[2], x, y);
    for tri in &mut mesh.tris {
        tri.a.uv.y = 1.0 - tri.a.uv.y;
        tri.b.uv.y = 1.0 - tri.b.uv.y;
        tri.c.uv.y = 1.0 - tri.c.uv.y;
        tri.a.col = Float4::ONE;
        tri.b.col = Float4::ONE;
        tri.c.col = Float4::ONE;
    }
    mesh.uniform.img = Some(TextureSource::File(image));
    Ok(Value::Mesh(std::sync::Arc::new(mesh)))
}

/// pixels a shader may produce per mesh; enough for a full-frame texture and
/// small enough that a typo in the resolution cannot exhaust memory
const MAX_SHADER_PIXELS: usize = 1 << 23;

#[stdlib_func]
pub async fn mk_shader(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let color_at = executor
        .state
        .stack(stack_idx)
        .read_at(-6)
        .clone()
        .elide_lvalue();
    let x_min = crate::read_float(executor, stack_idx, -5, "x_min")? as f32;
    let x_max = crate::read_float(executor, stack_idx, -4, "x_max")? as f32;
    let y_min = crate::read_float(executor, stack_idx, -3, "y_min")? as f32;
    let y_max = crate::read_float(executor, stack_idx, -2, "y_max")? as f32;
    let resolution = read_int(executor, stack_idx, -1, "resolution")?;
    if resolution < 1 {
        return Err(ExecutorError::InvalidArgument {
            arg: "resolution",
            message: "shader resolution must be at least 1 pixel",
        });
    }
    let width = (x_max - x_min).abs();
    let height = (y_max - y_min).abs();
    if !(width > 0.0 && height > 0.0) || !width.is_finite() || !height.is_finite() {
        return Err(ExecutorError::InvalidArgument {
            arg: "x_min_max",
            message: "shader domain must have positive width and height",
        });
    }
    // the resolution counts pixels along the longer edge; the other edge
    // follows the domain's aspect so pixels stay square
    let (columns, rows) = if width >= height {
        let columns = resolution as usize;
        (
            columns,
            ((columns as f32 * height / width).round() as usize).max(1),
        )
    } else {
        let rows = resolution as usize;
        (
            ((rows as f32 * width / height).round() as usize).max(1),
            rows,
        )
    };
    ensure_limit(
        "shader pixels",
        columns.saturating_mul(rows),
        MAX_SHADER_PIXELS,
    )?;

    let cache_key = super::result_cache::key(executor, stack_idx, 6, CACHE_TAG_SHADER);
    let texture = match cache_key.as_ref().and_then(super::result_cache::get) {
        Some(super::result_cache::Cached::Texture(texture)) => texture,
        _ => {
            let texture = std::sync::Arc::new(
                shade(
                    executor, &color_at, x_min, y_max, width, height, columns, rows,
                )
                .await?,
            );
            if let Some(key) = cache_key {
                super::result_cache::insert(
                    key,
                    super::result_cache::Cached::Texture(std::sync::Arc::clone(&texture)),
                );
            }
            texture
        }
    };

    let center = Float3::new((x_min + x_max) / 2.0, (y_min + y_max) / 2.0, 0.0);
    let normal = Float3::Z;
    let (x, y, _) = polygon_basis(normal);
    let corners = [
        center - x * (width / 2.0) - y * (height / 2.0),
        center + x * (width / 2.0) - y * (height / 2.0),
        center + x * (width / 2.0) + y * (height / 2.0),
        center - x * (width / 2.0) + y * (height / 2.0),
    ];
    let (lins, tris) = tessellate_planar_loops(&[corners.to_vec()], normal)?;
    let mut mesh = match mesh_from_parts(vec![], lins, tris) {
        Value::Mesh(mesh) => (*mesh).clone(),
        _ => unreachable!(),
    };
    set_triangle_uv_rect(&mut mesh, corners[0], corners[2], x, y);
    for tri in &mut mesh.tris {
        tri.a.uv.y = 1.0 - tri.a.uv.y;
        tri.b.uv.y = 1.0 - tri.b.uv.y;
        tri.c.uv.y = 1.0 - tri.c.uv.y;
        tri.a.col = Float4::ONE;
        tri.b.col = Float4::ONE;
        tri.c.col = Float4::ONE;
    }
    // the outline of a picture is not part of the picture; triangle edges that
    // named its lines become plain boundary edges
    mesh.lins.clear();
    for tri in &mut mesh.tris {
        for edge in [&mut tri.ab, &mut tri.bc, &mut tri.ca] {
            if *edge < 0 {
                *edge = -1;
            }
        }
    }
    mesh.uniform.img = Some(TextureSource::Pixels(texture));
    Ok(Value::Mesh(std::sync::Arc::new(mesh)))
}

/// sample `color_at` at every pixel centre of the domain; rows run top to
/// bottom, as in an image file, so the same UV flip as `Image` applies
#[allow(clippy::too_many_arguments)]
async fn shade(
    executor: &mut Executor,
    color_at: &Value,
    x_min: f32,
    y_max: f32,
    width: f32,
    height: f32,
    columns: usize,
    rows: usize,
) -> Result<PixelTexture, ExecutorError> {
    let mut args = Vec::with_capacity(2 * columns * rows);
    for row in 0..rows {
        let y = y_max - height * (row as f32 + 0.5) / rows as f32;
        for column in 0..columns {
            let x = x_min + width * (column as f32 + 0.5) / columns as f32;
            args.extend([x as f64, y as f64]);
        }
    }
    let colors = invoke_callable_many_flat(
        executor,
        color_at,
        BatchInput::Floats {
            values: &args,
            arity: 2,
        },
        "color_at",
        |value| float4_from_value(value, "color_at"),
    )
    .await?;
    let mut rgba = Vec::with_capacity(colors.len() * 4);
    for color in colors {
        for channel in [color.x, color.y, color.z, color.w] {
            rgba.push((channel.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    Ok(PixelTexture::new(columns as u32, rows as u32, rgba))
}

#[cfg(target_arch = "wasm32")]
#[stdlib_func]
pub fn mk_svg(_executor: &mut Executor, _stack_idx: usize) -> Result<Value, ExecutorError> {
    Err(ExecutorError::invalid_invocation(
        "Svg(...) is not supported in the WebAssembly runtime yet",
    ))
}

#[cfg(not(target_arch = "wasm32"))]
#[stdlib_func]
pub async fn mk_svg(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let filename = read_string(executor, stack_idx, -2, "filename").await?;
    let (svg, resources_dir) = svg_source_string(executor, stack_idx, &filename)?;
    let scale = read_text_scale(executor, stack_idx, -1, "scale")?;
    let meshes = text::render_svg_with_quality_and_resources_dir(
        &svg,
        scale,
        text_render_quality(executor),
        resources_dir,
    )
    .map_err(|error| ExecutorError::invalid_invocation(format!("svg render failed: {error:#}")))?;
    Ok(mesh_list_value(meshes))
}

#[stdlib_func]
pub async fn mk_text(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let text = read_string(executor, stack_idx, -3, "text").await?;
    let scale = read_text_scale(executor, stack_idx, -2, "scale")?;
    let font = read_optional_string(executor, stack_idx, -1, "font")?;
    let quality = text_render_quality(executor);
    let meshes = match font {
        Some(font) => {
            let font = font_source_string(executor, stack_idx, &font)?;
            text::render_text_with_font_and_quality(&text, scale, &font, quality)
        }
        None => text::render_text_with_quality(&text, scale, quality),
    }
    .map_err(|error| ExecutorError::invalid_invocation(format!("text render failed: {error:#}")))?;
    Ok(mesh_list_value(meshes))
}

#[stdlib_func]
pub async fn mk_tex(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let tex = read_string(executor, stack_idx, -2, "tex").await?;
    let scale = read_text_scale(executor, stack_idx, -1, "scale")?;
    let meshes = text::render_tex_with_quality(&tex, scale, text_render_quality(executor))
        .map_err(|error| {
            ExecutorError::invalid_invocation(format!("tex render failed: {error:#}"))
        })?;
    Ok(mesh_list_value(meshes))
}

#[cfg(target_arch = "wasm32")]
#[stdlib_func]
pub fn mk_typst(_executor: &mut Executor, _stack_idx: usize) -> Result<Value, ExecutorError> {
    Err(ExecutorError::invalid_invocation(
        "Typst(...) is not supported in the WebAssembly runtime yet",
    ))
}

#[cfg(not(target_arch = "wasm32"))]
#[stdlib_func]
pub async fn mk_typst(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let markup = read_string(executor, stack_idx, -4, "content").await?;
    let scale = read_text_scale(executor, stack_idx, -3, "scale")?;
    let text_font = read_optional_string(executor, stack_idx, -2, "text_font")?;
    let math_font = read_optional_string(executor, stack_idx, -1, "math_font")?;
    let fonts = text::TypstFonts {
        text: text_font.as_deref(),
        math: math_font.as_deref(),
    };
    let meshes =
        text::render_typst_with_quality(&markup, scale, fonts, text_render_quality(executor))
            .map_err(|error| {
                ExecutorError::invalid_invocation(format!("typst render failed: {error:#}"))
            })?;
    Ok(mesh_list_value(meshes))
}

#[stdlib_func]
pub async fn mk_latex(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let latex = read_string(executor, stack_idx, -3, "latex").await?;
    let scale = read_text_scale(executor, stack_idx, -2, "scale")?;
    let additional_preamble = read_string(executor, stack_idx, -1, "additional_preamble").await?;
    let meshes = text::render_latex_with_preamble_and_quality(
        &latex,
        &additional_preamble,
        scale,
        text_render_quality(executor),
    )
    .map_err(|error| {
        ExecutorError::invalid_invocation(format!("latex render failed: {error:#}"))
    })?;
    Ok(mesh_list_value(meshes))
}

#[stdlib_func]
pub async fn mk_measure(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    const MEASURE_EXTRUSION: f32 = 0.05;

    let tree = read_mesh_tree_arg(executor, stack_idx, -3, "target").await?;
    let direction = read_float3(executor, stack_idx, -2, "dir")?;
    let buffer = read_nonnegative_float(executor, stack_idx, -1, "buffer")?;
    if direction.len_sq() <= 1e-12 {
        return Err(ExecutorError::InvalidArgument {
            arg: "dir",
            message: "must be non-zero",
        });
    }

    let direction = direction.normalize();
    let normal = if direction.cross(Float3::Z).len_sq() > 1e-6 {
        Float3::Z
    } else {
        Float3::Y
    };
    let right = normal.cross(direction).normalize();
    let left = -right;

    let cutoff = extremal_point(&tree, direction)
        .ok_or(ExecutorError::InvalidArgument {
            arg: "target",
            message: "mesh tree must contain at least one vertex",
        })?
        .dot(direction);
    let right_d = extremal_point(&tree, right)
        .unwrap_or(Float3::ZERO)
        .dot(right);
    let left_d = extremal_point(&tree, left)
        .unwrap_or(Float3::ZERO)
        .dot(left);

    let forward_delta = direction * (cutoff + buffer - MEASURE_EXTRUSION);
    let pivot_delta = direction * (cutoff + buffer);
    let back_delta = direction * (cutoff + buffer + MEASURE_EXTRUSION);

    let right_ortho = right * right_d;
    let left_ortho = left * left_d;

    let right_pivot = pivot_delta + right_ortho;
    let right_forward = forward_delta + right_ortho;
    let right_back = back_delta + right_ortho;
    let left_pivot = pivot_delta + left_ortho;
    let left_forward = forward_delta + left_ortho;
    let left_back = back_delta + left_ortho;

    let points = [
        right_back,
        right_forward,
        right_pivot,
        left_pivot,
        left_forward,
        left_back,
        left_pivot,
        right_pivot,
        right_back,
    ];
    let lins = open_polyline(&points, normal);

    Ok(mesh_from_parts(vec![], lins, vec![]))
}

#[stdlib_func]
pub async fn mk_label(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let target = read_mesh_tree_arg(executor, stack_idx, -6, "target").await?;
    let str = read_string(executor, stack_idx, -5, "str").await?;
    let scale = read_text_scale(executor, stack_idx, -4, "scale")?;
    let dir = read_float3(executor, stack_idx, -3, "dir")?;
    let buffer = read_nonnegative_float(executor, stack_idx, -2, "buffer")?;
    let font = read_optional_string(executor, stack_idx, -1, "font")?;
    if dir.len_sq() <= 1e-12 {
        return Err(ExecutorError::InvalidArgument {
            arg: "dir",
            message: "must be non-zero",
        });
    }

    let quality = text_render_quality(executor);
    let meshes = match font {
        Some(font) => {
            let font = font_source_string(executor, stack_idx, &font)?;
            text::render_text_with_font_and_quality(&str, scale, &font, quality)
        }
        None => text::render_text_with_quality(&str, scale, quality),
    }
    .map_err(|error| {
        ExecutorError::invalid_invocation(format!("label render failed: {error:#}"))
    })?;
    let mut label = MeshTree::List(meshes.into_iter().map(MeshTree::Mesh).collect());
    if label.iter().next().is_none() {
        return Ok(label.into_value());
    }

    let dir = dir.normalize();
    let target_center = tree_center(&target).ok_or(ExecutorError::InvalidArgument {
        arg: "target",
        message: "mesh tree must contain at least one vertex",
    })?;
    let label_center = tree_center(&label).unwrap_or(Float3::ZERO);
    let label_face = extremal_point(&label, -dir)
        .unwrap_or(label_center)
        .dot(dir);
    let target_face = extremal_point(&target, dir)
        .unwrap_or(target_center)
        .dot(dir);
    let orth = (target_center - label_center) - dir * (target_center - label_center).dot(dir);
    let delta = dir * (target_face - label_face + buffer) + orth;

    label.for_each_mut(&mut |mesh| transform_mesh_positions(mesh, |point| point + delta));
    Ok(label.into_value())
}

#[stdlib_func]
pub fn mk_number(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let value = crate::read_float(executor, stack_idx, -4, "value")?;
    let decimal_places = read_optional_decimal_places(executor, stack_idx, -3, "decimal_places")?;
    let include_sign = read_flag(executor, stack_idx, -2, "include_sign")?;
    let font = read_optional_string(executor, stack_idx, -1, "font")?;
    let quality = text_render_quality(executor);
    let meshes = match font {
        Some(font) => {
            let font = font_source_string(executor, stack_idx, &font)?;
            text::render_number_with_font_and_quality(
                value,
                decimal_places,
                include_sign,
                1.0,
                &font,
                quality,
            )
        }
        None => text::render_number_with_quality(value, decimal_places, include_sign, 1.0, quality),
    }
    .map_err(|error| {
        ExecutorError::invalid_invocation(format!("number render failed: {error:#}"))
    })?;
    Ok(mesh_list_value(meshes))
}

#[stdlib_func]
pub async fn mk_stack(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let mut items = read_mesh_tree_list_arg(executor, stack_idx, -3, "meshes").await?;
    let dir = read_float3(executor, stack_idx, -2, "dir")?.normalize();
    let align_dir = read_float3(executor, stack_idx, -1, "align_dir");
    let align_dir = align_dir.unwrap_or(Float3::ZERO);
    let mut cursor = 0.0f32;
    for (i, item) in items.iter_mut().enumerate() {
        let center = tree_center(item).unwrap_or(Float3::ZERO);
        let backward = extremal_point(item, -dir).unwrap_or(center).dot(dir);
        let forward = extremal_point(item, dir).unwrap_or(center).dot(dir);
        let align = if align_dir.len_sq() > 0.0 {
            extremal_point(item, align_dir)
                .unwrap_or(center)
                .dot(align_dir)
        } else {
            0.0
        };
        let target = if i == 0 {
            -backward
        } else {
            cursor - backward + 0.1
        };
        let align_shift = if align_dir.len_sq() > 0.0 {
            align_dir.normalize() * -align
        } else {
            Float3::ZERO
        };
        let delta = dir * target + align_shift;
        item.for_each_mut(&mut |mesh| transform_mesh_positions(mesh, |p| p + delta));
        cursor = target + forward;
    }
    Ok(list_value(items.into_iter().map(MeshTree::into_value)))
}

#[stdlib_func]
pub async fn mk_grid(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    let rows = read_mesh_tree_list_arg(executor, stack_idx, -1, "mesh_array").await?;
    Ok(list_value(rows.into_iter().map(MeshTree::into_value)))
}

#[stdlib_func]
pub async fn mk_table(executor: &mut Executor, stack_idx: usize) -> Result<Value, ExecutorError> {
    mk_grid(executor, stack_idx).await
}

#[stdlib_func]
pub async fn mk_bounding_box(
    executor: &mut Executor,
    stack_idx: usize,
) -> Result<Value, ExecutorError> {
    let tree = read_mesh_tree_arg(executor, stack_idx, -2, "target").await?;
    let buffer = crate::read_float(executor, stack_idx, -1, "buffer")? as f32;
    let (min, max) = bounds_of(&tree).ok_or(ExecutorError::InvalidArgument {
        arg: "target",
        message: "mesh tree must contain at least one vertex",
    })?;
    let center = (min + max) / 2.0;
    let size = max - min + Float3::splat(buffer * 2.0);
    let corners = vec![
        Float3::new(center.x - size.x / 2.0, center.y - size.y / 2.0, center.z),
        Float3::new(center.x + size.x / 2.0, center.y - size.y / 2.0, center.z),
        Float3::new(center.x + size.x / 2.0, center.y + size.y / 2.0, center.z),
        Float3::new(center.x - size.x / 2.0, center.y + size.y / 2.0, center.z),
    ];
    Ok(mesh_from_parts(
        vec![],
        closed_polyline(&corners, Float3::Z),
        vec![],
    ))
}
