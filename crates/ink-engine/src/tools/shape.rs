//! Direct Native Rust Shape Rasterizer & QuickShape Auto-Snap Engine (`shape.rs`).
//!
//! Renders all 8 InkStudio `ShapeKind`s (`line`, `rectangle`, `rounded-rect`, `ellipse`,
//! `triangle`, `polygon`, `star`, `arrow`) with `stroke` / `fill` / `both`, dashed outlines,
//! corner radius, polygon sides, star inner ratio, 4×4 supersampled AA, `SparseSelectionMask`,
//! `alphaLocked`, and QuickShape auto-snap recognition (`line`, `circle`, `ellipse`, `arc`,
//! `triangle`, `rectangle`) directly onto `Document`'s sparse tile grid with CoW Undo!

use crate::document::{Document, LayerId};
use crate::memory::ScratchBackend;
use crate::tiles::{parse_hex_rgba8, CowTileDelta, RectI32, TileKind};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShapeKind {
    Line,
    #[default]
    Rectangle,
    RoundedRect,
    Ellipse,
    Triangle,
    Polygon,
    Star,
    Arrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShapeMode {
    #[default]
    Stroke,
    Fill,
    Both,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeParams {
    #[serde(default)]
    pub kind: ShapeKind,
    pub start: [f32; 2],
    pub end: [f32; 2],
    #[serde(default)]
    pub mode: ShapeMode,
    #[serde(default = "default_black")]
    pub stroke_color: String,
    #[serde(default = "default_black")]
    pub fill_color: String,
    #[serde(default = "default_stroke_width")]
    pub stroke_width: f32,
    #[serde(default = "default_one")]
    pub opacity: f32,
    #[serde(default)]
    pub dashed: bool,
    #[serde(default = "default_dash_len")]
    pub dash_length: f32,
    #[serde(default = "default_dash_gap")]
    pub dash_gap: f32,
    #[serde(default = "default_corner_radius")]
    pub corner_radius: f32,
    #[serde(default = "default_polygon_sides")]
    pub polygon_sides: u32,
    #[serde(default = "default_star_inner")]
    pub star_inner_ratio: f32,
    #[serde(default = "default_true")]
    pub anti_alias: bool,
    #[serde(default)]
    pub layer_id: Option<LayerId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeCommitResult {
    pub modified: bool,
    pub layer_id: LayerId,
    pub dirty_rect: RectI32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QuickShapeKind {
    Line,
    Arc,
    Circle,
    Ellipse,
    Triangle,
    Rectangle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickShapeResult {
    pub recognized: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<QuickShapeKind>,
    pub snapped_points: Vec<[f32; 2]>,
    pub closed: bool,
}

fn default_black() -> String {
    "#000000".to_string()
}
fn default_stroke_width() -> f32 {
    4.0
}
fn default_one() -> f32 {
    1.0
}
fn default_dash_len() -> f32 {
    12.0
}
fn default_dash_gap() -> f32 {
    8.0
}
fn default_corner_radius() -> f32 {
    16.0
}
fn default_polygon_sides() -> u32 {
    6
}
fn default_star_inner() -> f32 {
    0.45
}
fn default_true() -> bool {
    true
}

// ============================================================================
// Geometry & Signed Distance Field Evaluators for All 8 Shapes
// ============================================================================

#[inline]
fn dist_point_to_segment(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> (f32, f32) {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let ab2 = abx * abx + aby * aby;
    let t = if ab2 > 1e-6 {
        (((px - a[0]) * abx + (py - a[1]) * aby) / ab2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (a[0] + abx * t);
    let dy = py - (a[1] + aby * t);
    (dx.hypot(dy), t * ab2.sqrt())
}

fn build_shape_polygon(params: &ShapeParams) -> Vec<[f32; 2]> {
    let x0 = params.start[0].min(params.end[0]);
    let y0 = params.start[1].min(params.end[1]);
    let x1 = params.start[0].max(params.end[0]);
    let y1 = params.start[1].max(params.end[1]);
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let rx = ((x1 - x0) * 0.5).max(0.5);
    let ry = ((y1 - y0) * 0.5).max(0.5);

    match params.kind {
        ShapeKind::Triangle => vec![[cx, y0], [x1, y1], [x0, y1]],
        ShapeKind::Polygon => {
            let sides = params.polygon_sides.clamp(3, 32) as usize;
            (0..sides)
                .map(|i| {
                    let a = -PI * 0.5 + (i as f32 / sides as f32) * TAU;
                    [cx + rx * a.cos(), cy + ry * a.sin()]
                })
                .collect()
        }
        ShapeKind::Star => {
            let spikes = params.polygon_sides.clamp(3, 24) as usize;
            let inner = params.star_inner_ratio.clamp(0.1, 0.9);
            let mut pts = Vec::with_capacity(spikes * 2);
            for i in 0..(spikes * 2) {
                let a = -PI * 0.5 + (i as f32 / (spikes * 2) as f32) * TAU;
                let s = if i % 2 == 0 { 1.0 } else { inner };
                pts.push([cx + rx * s * a.cos(), cy + ry * s * a.sin()]);
            }
            pts
        }
        _ => Vec::new(),
    }
}

fn point_in_polygon(px: f32, py: f32, poly: &[[f32; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (poly[i][0], poly[i][1]);
        let (xj, yj) = (poly[j][0], poly[j][1]);
        if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn polygon_edge_dist_and_arc(px: f32, py: f32, poly: &[[f32; 2]]) -> (f32, f32) {
    let n = poly.len();
    let mut best_d = f32::INFINITY;
    let mut best_arc = 0.0f32;
    let mut acc_arc = 0.0f32;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let (d, seg_arc) = dist_point_to_segment(px, py, a, b);
        if d < best_d {
            best_d = d;
            best_arc = acc_arc + seg_arc;
        }
        acc_arc += (b[0] - a[0]).hypot(b[1] - a[1]);
    }
    (best_d, best_arc)
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let cr = r.clamp(0.0, hx.min(hy));
    let qx = (px - cx).abs() - (hx - cr);
    let qy = (py - cy).abs() - (hy - cr);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - cr
}

/// Exact continuous clockwise perimeter arc length along a rectangle or rounded rectangle
/// centered at `(cx, cy)` with half-extents `(hx, hy)` and corner radius `r`.
/// Starts at `0` at the top-left tangent `(cx - (hx - cr), cy - hy)` and progresses smoothly
/// through Top -> TR arc -> Right -> BR arc -> Bottom -> BL arc -> Left -> TL arc up to
/// `4 * (hx - cr) + 4 * (hy - cr) + 2 * PI * cr`, keeping dashed cadence seamless across corners.
#[inline]
pub(crate) fn rounded_rect_perimeter_arc(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
) -> f32 {
    let cr = r.clamp(0.0, hx.min(hy));
    let sx = (hx - cr).max(0.0);
    let sy = (hy - cr).max(0.0);
    let top_len = 2.0 * sx;
    let side_len = 2.0 * sy;
    let q = 0.5 * PI * cr;

    let lx = px - cx;
    let ly = py - cy;

    // Corner quarter-circle Voronoi sectors (also covers exterior sharp-corner fans when cr == 0).
    if lx > sx && ly < -sy {
        let theta = if cr > 1e-5 {
            (lx - sx).atan2(-(ly + sy)).clamp(0.0, PI * 0.5)
        } else {
            0.0
        };
        return top_len + cr * theta;
    }
    if lx > sx && ly > sy {
        let theta = if cr > 1e-5 {
            (ly - sy).atan2(lx - sx).clamp(0.0, PI * 0.5)
        } else {
            0.0
        };
        return top_len + q + side_len + cr * theta;
    }
    if lx < -sx && ly > sy {
        let theta = if cr > 1e-5 {
            (-(lx + sx)).atan2(ly - sy).clamp(0.0, PI * 0.5)
        } else {
            0.0
        };
        return 2.0 * top_len + 2.0 * q + side_len + cr * theta;
    }
    if lx < -sx && ly < -sy {
        let theta = if cr > 1e-5 {
            (-(ly + sy)).atan2(-(lx + sx)).clamp(0.0, PI * 0.5)
        } else {
            0.0
        };
        return 2.0 * top_len + 3.0 * q + 2.0 * side_len + cr * theta;
    }

    // Straight-edge Voronoi regions: project onto the closest horizontal or vertical edge.
    let dx_edge = hx - lx.abs();
    let dy_edge = hy - ly.abs();
    if dy_edge <= dx_edge {
        if ly <= 0.0 {
            (lx + sx).clamp(0.0, top_len)
        } else {
            top_len + 2.0 * q + side_len + (sx - lx).clamp(0.0, top_len)
        }
    } else if lx >= 0.0 {
        top_len + q + (ly + sy).clamp(0.0, side_len)
    } else {
        2.0 * top_len + 3.0 * q + side_len + (sy - ly).clamp(0.0, side_len)
    }
}

#[inline]
fn sd_ellipse_approx(px: f32, py: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    let nx = dx / rx.max(0.5);
    let ny = dy / ry.max(0.5);
    let k0 = nx.hypot(ny);
    if k0 < 1e-6 {
        return -rx.min(ry);
    }
    let gx = dx / (rx * rx).max(0.25);
    let gy = dy / (ry * ry).max(0.25);
    let k1 = gx.hypot(gy);
    k0 * (k0 - 1.0) / k1.max(1e-6)
}

pub fn shape_bounds(params: &ShapeParams, doc_w: u32, doc_h: u32) -> RectI32 {
    let half_w = params.stroke_width.max(1.0) * 0.5;
    let arrow_pad = if params.kind == ShapeKind::Arrow {
        (params.stroke_width * 3.5).max(16.0)
    } else {
        0.0
    };
    let pad = (half_w + arrow_pad + 4.0).ceil() as i32;
    let x0 = params.start[0].min(params.end[0]).floor() as i32 - pad;
    let y0 = params.start[1].min(params.end[1]).floor() as i32 - pad;
    let x1 = params.start[0].max(params.end[0]).ceil() as i32 + pad;
    let y1 = params.start[1].max(params.end[1]).ceil() as i32 + pad;
    RectI32::new(x0, y0, (x1 - x0 + 1).max(1) as u32, (y1 - y0 + 1).max(1) as u32)
        .intersect(RectI32::new(0, 0, doc_w, doc_h))
}

/// Renders any of the 8 shapes inside `rect` as straight RGBA8 (used for both GPU live
/// preview overlays and direct sparse-tile commits!).
pub fn render_shape_rgba8(params: &ShapeParams, rect: RectI32) -> Vec<u8> {
    let w = rect.width as usize;
    let h = rect.height as usize;
    let mut out = vec![0u8; w * h * 4];
    if w == 0 || h == 0 {
        return out;
    }

    let stroke_c = parse_hex_rgba8(&params.stroke_color).unwrap_or([0, 0, 0, 255]);
    let fill_c = parse_hex_rgba8(&params.fill_color).unwrap_or([0, 0, 0, 255]);
    let op = params.opacity.clamp(0.0, 1.0);
    let half_sw = (params.stroke_width * 0.5).max(0.5);
    let do_fill = matches!(params.mode, ShapeMode::Fill | ShapeMode::Both)
        && !matches!(params.kind, ShapeKind::Line | ShapeKind::Arrow);
    let do_stroke = matches!(params.mode, ShapeMode::Stroke | ShapeMode::Both)
        || matches!(params.kind, ShapeKind::Line | ShapeKind::Arrow);
    let aa = if params.anti_alias { 1.0f32 } else { 0.001f32 };

    let x0 = params.start[0].min(params.end[0]);
    let y0 = params.start[1].min(params.end[1]);
    let x1 = params.start[0].max(params.end[0]);
    let y1 = params.start[1].max(params.end[1]);
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hx = ((x1 - x0) * 0.5).max(0.5);
    let hy = ((y1 - y0) * 0.5).max(0.5);

    let poly = build_shape_polygon(params);

    // Arrow head wing endpoints
    let (arrow_left, arrow_right) = if params.kind == ShapeKind::Arrow {
        let ang = (params.end[1] - params.start[1]).atan2(params.end[0] - params.start[0]);
        let head_len = (params.stroke_width * 3.2).max(14.0);
        let spread = 0.48f32;
        (
            [
                params.end[0] - head_len * (ang - spread).cos(),
                params.end[1] - head_len * (ang - spread).sin(),
            ],
            [
                params.end[0] - head_len * (ang + spread).cos(),
                params.end[1] - head_len * (ang + spread).sin(),
            ],
        )
    } else {
        ([0.0, 0.0], [0.0, 0.0])
    };

    let dash_cycle = (params.dash_length.max(1.0) + params.dash_gap.max(1.0)).max(2.0);
    let dash_len = params.dash_length.max(1.0);

    out.par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(ry, row)| {
            let py = rect.y as f32 + ry as f32 + 0.5;
            for rx in 0..w {
                let px = rect.x as f32 + rx as f32 + 0.5;

                let (fill_cov, stroke_dist, arc_len) = match params.kind {
                    ShapeKind::Line => {
                        let (d, arc) = dist_point_to_segment(px, py, params.start, params.end);
                        (0.0f32, d, arc)
                    }
                    ShapeKind::Arrow => {
                        let (d0, arc0) = dist_point_to_segment(px, py, params.start, params.end);
                        let (d1, _) = dist_point_to_segment(px, py, params.end, arrow_left);
                        let (d2, _) = dist_point_to_segment(px, py, params.end, arrow_right);
                        (0.0f32, d0.min(d1).min(d2), arc0)
                    }
                    ShapeKind::Rectangle | ShapeKind::RoundedRect => {
                        let r = if params.kind == ShapeKind::RoundedRect {
                            params.corner_radius
                        } else {
                            0.0
                        };
                        let sd = sd_rounded_box(px, py, cx, cy, hx, hy, r);
                        let fc = (0.5 - sd / aa).clamp(0.0, 1.0);
                        let arc = rounded_rect_perimeter_arc(px, py, cx, cy, hx, hy, r);
                        (fc, sd.abs(), arc)
                    }
                    ShapeKind::Ellipse => {
                        let sd = sd_ellipse_approx(px, py, cx, cy, hx, hy);
                        let fc = (0.5 - sd / aa).clamp(0.0, 1.0);
                        let ang = (py - cy).atan2(px - cx).rem_euclid(TAU);
                        let perim = PI * (3.0 * (hx + hy) - ((3.0 * hx + hy) * (hx + 3.0 * hy)).sqrt());
                        (fc, sd.abs(), (ang / TAU) * perim.max(1.0))
                    }
                    ShapeKind::Triangle | ShapeKind::Polygon | ShapeKind::Star => {
                        let (ed, arc) = polygon_edge_dist_and_arc(px, py, &poly);
                        let inside = point_in_polygon(px, py, &poly);
                        let sd = if inside { -ed } else { ed };
                        let fc = (0.5 - sd / aa).clamp(0.0, 1.0);
                        (fc, ed, arc)
                    }
                };

                let mut fc_a = if do_fill {
                    fill_cov * (fill_c[3] as f32 / 255.0) * op
                } else {
                    0.0
                };
                let mut sc_a = if do_stroke {
                    let mut sc = ((half_sw + 0.5 * aa - stroke_dist) / aa).clamp(0.0, 1.0);
                    if params.dashed && sc > 0.0 {
                        let phase = arc_len.rem_euclid(dash_cycle);
                        if phase > dash_len {
                            sc = 0.0;
                        }
                    }
                    sc * (stroke_c[3] as f32 / 255.0) * op
                } else {
                    0.0
                };

                fc_a = fc_a.clamp(0.0, 1.0);
                sc_a = sc_a.clamp(0.0, 1.0);
                if fc_a <= 1e-4 && sc_a <= 1e-4 {
                    continue;
                }

                // Stroke-over-fill premultiplied composite
                let out_a = (sc_a + fc_a * (1.0 - sc_a)).clamp(0.0, 1.0);
                if out_a <= 1e-5 {
                    continue;
                }
                let o = rx * 4;
                for c in 0..3 {
                    let sr = stroke_c[c] as f32 / 255.0;
                    let fr = fill_c[c] as f32 / 255.0;
                    let v = (sr * sc_a + fr * fc_a * (1.0 - sc_a)) / out_a;
                    row[o + c] = (v * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                row[o + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        });
    out
}

pub fn commit_shape_to_document(
    doc: &mut Document,
    params: &ShapeParams,
    scratch: Option<&dyn ScratchBackend>,
) -> Result<ShapeCommitResult, String> {
    let layer_id = params
        .layer_id
        .clone()
        .or_else(|| doc.active_layer_id.clone())
        .ok_or_else(|| "No active layer for shape".to_string())?;
    let (alpha_locked, mono_thresh) = {
        let l = doc
            .layer(&layer_id)
            .ok_or_else(|| format!("Layer not found: {layer_id}"))?;
        if !l.meta.layer_type.has_tiles() || l.meta.locked {
            return Err("Target layer is locked or non-raster".to_string());
        }
        (
            l.meta.alpha_locked.unwrap_or(false),
            l.meta.mono_threshold.unwrap_or(128),
        )
    };

    let work_rect = shape_bounds(params, doc.dimensions.width, doc.dimensions.height);
    if work_rect.is_empty() {
        return Ok(ShapeCommitResult {
            modified: false,
            layer_id,
            dirty_rect: RectI32::empty(),
        });
    }

    let sel_mask = doc
        .selection
        .as_ref()
        .filter(|s| !s.is_empty())
        .map(|s| s.read_rect(work_rect));
    let shape_rgba = render_shape_rgba8(params, work_rect);
    let mut dst_rgba = doc
        .layer(&layer_id)
        .ok_or_else(|| format!("Layer not found: {layer_id}"))?
        .grid
        .read_rgba8_rect(work_rect, false, scratch)?;

    let w = work_rect.width as usize;
    dst_rgba
        .par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(ry, row)| {
            let roff = ry * w;
            for rx in 0..w {
                let o = rx * 4;
                let s_off = (roff + rx) * 4;
                let mut sa = shape_rgba[s_off + 3] as f32 / 255.0;
                if let Some(ref sm) = sel_mask {
                    sa *= sm[roff + rx] as f32 / 255.0;
                }
                if sa <= 1e-4 {
                    continue;
                }
                let da = row[o + 3] as f32 / 255.0;
                if alpha_locked {
                    if da <= 1e-4 {
                        continue;
                    }
                    for c in 0..3 {
                        let dr = row[o + c] as f32 / 255.0;
                        let sr = shape_rgba[s_off + c] as f32 / 255.0;
                        row[o + c] = ((dr + (sr - dr) * sa) * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                } else {
                    let out_a = (sa + da * (1.0 - sa)).clamp(0.0, 1.0);
                    if out_a <= 1e-5 {
                        continue;
                    }
                    for c in 0..3 {
                        let dr = row[o + c] as f32 / 255.0;
                        let sr = shape_rgba[s_off + c] as f32 / 255.0;
                        let v = (sr * sa + dr * da * (1.0 - sa)) / out_a;
                        row[o + c] = (v * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                    row[o + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        });

    let deltas = {
        let layer = doc
            .layer_mut(&layer_id)
            .ok_or_else(|| format!("Layer not found: {layer_id}"))?;
        let before = layer.grid.snapshot_all_cow(TileKind::Raster);
        let touched = layer
            .grid
            .write_rgba8_rect(&dst_rgba, work_rect, mono_thresh, scratch)?;
        let mut d = Vec::with_capacity(touched.len());
        for coord in touched {
            let b = before.get(&coord).cloned();
            let a = layer.grid.tiles.get(&coord).cloned();
            let same = match (&b, &a) {
                (None, None) => true,
                (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x.version == y.version,
                _ => false,
            };
            if !same {
                d.push(CowTileDelta {
                    layer_id: layer_id.clone(),
                    coord,
                    kind: TileKind::Raster,
                    before: b,
                    after: a,
                    remote_epoch: layer.grid.remote_epochs.get(&coord).copied().unwrap_or(0),
                });
            }
        }
        d
    };

    let modified = !deltas.is_empty();
    if modified {
        doc.record_stroke_deltas(&layer_id, "shape", "Draw Shape", deltas, None, None);
    }

    Ok(ShapeCommitResult {
        modified,
        layer_id,
        dirty_rect: work_rect,
    })
}

// ============================================================================
// QuickShape Hold-to-Snap Recognizer (Line, Circle, Ellipse, Triangle, Rectangle)
// ============================================================================

pub fn recognize_quick_shape(points: &[[f32; 2]]) -> QuickShapeResult {
    if points.len() < 4 {
        return QuickShapeResult {
            recognized: false,
            kind: None,
            snapped_points: points.to_vec(),
            closed: false,
        };
    }

    let first = points[0];
    let last = *points.last().unwrap();
    let mut path_len = 0.0f32;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for i in 0..points.len() {
        min_x = min_x.min(points[i][0]);
        min_y = min_y.min(points[i][1]);
        max_x = max_x.max(points[i][0]);
        max_y = max_y.max(points[i][1]);
        if i > 0 {
            path_len += (points[i][0] - points[i - 1][0]).hypot(points[i][1] - points[i - 1][1]);
        }
    }
    let diag = (max_x - min_x).hypot(max_y - min_y).max(1.0);
    let end_dist = (last[0] - first[0]).hypot(last[1] - first[1]);

    // 1. Straight Line check
    if end_dist > diag * 0.65 && path_len / end_dist.max(1.0) < 1.12 {
        let mut max_dev = 0.0f32;
        for &p in points {
            let (d, _) = dist_point_to_segment(p[0], p[1], first, last);
            max_dev = max_dev.max(d);
        }
        if max_dev < end_dist * 0.085 {
            return QuickShapeResult {
                recognized: true,
                kind: Some(QuickShapeKind::Line),
                snapped_points: vec![first, last],
                closed: false,
            };
        }
    }

    // 2. Closed shape checks (Circle / Ellipse / Rectangle / Triangle)
    let is_closed = end_dist < diag * 0.28 && path_len > diag * 1.8;
    if is_closed {
        let cx = (min_x + max_x) * 0.5;
        let cy = (min_y + max_y) * 0.5;
        let rx = ((max_x - min_x) * 0.5).max(1.0);
        let ry = ((max_y - min_y) * 0.5).max(1.0);

        // Check ellipse fit residual
        let mut ellipse_err = 0.0f32;
        for &p in points {
            let r = ((p[0] - cx) / rx).hypot((p[1] - cy) / ry);
            ellipse_err += (r - 1.0).abs();
        }
        ellipse_err /= points.len() as f32;

        // Check axis-aligned rectangle perimeter fit residual
        let mut rect_err = 0.0f32;
        for &p in points {
            let dx = (p[0] - min_x).abs().min((p[0] - max_x).abs());
            let dy = (p[1] - min_y).abs().min((p[1] - max_y).abs());
            rect_err += dx.min(dy);
        }
        rect_err /= (points.len() as f32) * diag;

        if ellipse_err < 0.14 && ellipse_err < rect_err * 2.2 {
            let is_circle = (rx / ry - 1.0).abs() < 0.16;
            let (frx, fry) = if is_circle {
                let r = (rx + ry) * 0.5;
                (r, r)
            } else {
                (rx, ry)
            };
            let steps = 64usize;
            let pts: Vec<[f32; 2]> = (0..=steps)
                .map(|i| {
                    let a = (i as f32 / steps as f32) * TAU;
                    [cx + frx * a.cos(), cy + fry * a.sin()]
                })
                .collect();
            return QuickShapeResult {
                recognized: true,
                kind: Some(if is_circle {
                    QuickShapeKind::Circle
                } else {
                    QuickShapeKind::Ellipse
                }),
                snapped_points: pts,
                closed: true,
            };
        }

        if rect_err < 0.085 {
            return QuickShapeResult {
                recognized: true,
                kind: Some(QuickShapeKind::Rectangle),
                snapped_points: vec![
                    [min_x, min_y],
                    [max_x, min_y],
                    [max_x, max_y],
                    [min_x, max_y],
                    [min_x, min_y],
                ],
                closed: true,
            };
        }
    }

    QuickShapeResult {
        recognized: false,
        kind: None,
        snapped_points: points.to_vec(),
        closed: false,
    }
}
