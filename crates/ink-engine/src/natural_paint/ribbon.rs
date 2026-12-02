//! Continuous UV-Mapped Ribbon Mesh Engine (`ribbon.rs`).
//!
//! Direct native Rust + `wgpu` port of `src/engine/RibbonBrushEngine.ts`:
//! - Continuous UV-mapped ribbon quads along stabilized spline spines with seamless tiling
//! - Exact CSP `angle - 90°` orientation convention & aspect-preserving `tilePeriod`/`ribbonWidth`
//! - Miter clamping (`1.45`) + automatic bevel corner fan subdivision (`> 0.22 rad`)
//! - Anti-bowtie inner-edge clamping so tight 90°/150°/180° hairpin turns never invert triangles
//! - Exact integer tile-U boundary splitting so each tile picks its own `subTip` (`Sequential`,
//!   `Random`, `Reverse`, `RandomNoRepeat`, `Initial`, `Cyclic`) & `flipH`/`flipV` signs cleanly
//! - Supports `RibbonRepeatMode::{Repeat, Reverse, Once}`, `isColorTip`, `isDualToneTip`,
//!   all 9 `CspPaperTextureMode` paper grain blends, AA `0..=3`, and Dual Brush ribbons!

use crate::brush::{
    apply_color_dynamics, evaluate_csp_sensor, resolve_tip_flip_signs, select_sub_tip_index,
    CompiledSensorLuts, CspPaperTextureMode, GpuPaperTexture, GpuTipArray, NativeBrushConfig,
    RibbonRepeatMode, Xoshiro256StarStar,
};
use crate::stroke::StrokePoint;
use crate::tiles::{TileCoord, TILE_SIZE};
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;
use std::collections::HashSet;
use std::f32::consts::PI;

pub const MAX_MITER_RATIO: f32 = 1.45;
pub const BEVEL_ANGLE_THRESHOLD_RAD: f32 = 0.22;

/// Single vertex of a continuous UV-mapped ribbon triangle (`48` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct RibbonVertex {
    /// Document pixel coordinates `(x, y)`.
    pub doc_pos: [f32; 2],
    /// Local UV `(u, v)` in `[0..1, 0..1]` for the tile segment (already flipped & repeated).
    pub uv: [f32; 2],
    /// Straight sRGB foreground color + effective opacity `[r, g, b, a]`.
    pub fg_alpha: [f32; 4],
    /// `[sub_tip_slice_f, bg_r, bg_g, bg_b]`
    pub sub_bg: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct RibbonTileUniforms {
    /// `[tile_origin_x, tile_origin_y, tile_span, anti_alias_f]`
    tile_rect: [f32; 4],
    /// `[is_color_tip, is_dual_tone_tip, has_tip_tex, has_paper_tex]`
    flags: [u32; 4],
    /// `[paper_density, paper_mode_u, paper_scale, paper_rot_rad]`
    paper0: [f32; 4],
    /// `[paper_offset_x, paper_offset_y, paper_brightness, paper_contrast]`
    paper1: [f32; 4],
    /// `[paper_invert, emphasize_density, tip_tex_w, tip_tex_h]`
    paper2: [f32; 4],
}

/// WGSL continuous ribbon triangle renderer writing premultiplied `Rgba16Float` directly into
/// sparse `256×256` stroke tiles.
pub const RIBBON_MESH_WGSL: &str = r#"
struct RibbonTileUniforms {
    tile_rect: vec4<f32>,
    flags: vec4<u32>,
    paper0: vec4<f32>,
    paper1: vec4<f32>,
    paper2: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: RibbonTileUniforms;
@group(0) @binding(1) var tip_array: texture_2d_array<f32>;
@group(0) @binding(2) var paper_tex: texture_2d<f32>;
@group(0) @binding(3) var lin_sampler: sampler;
@group(0) @binding(4) var paper_sampler: sampler;

struct VertIn {
    @location(0) doc_pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) fg_alpha: vec4<f32>,
    @location(3) sub_bg: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) doc_pos: vec2<f32>,
    @location(2) fg_alpha: vec4<f32>,
    @location(3) sub_bg: vec4<f32>,
};

@vertex
fn vs_main(v: VertIn) -> VsOut {
    let local = (v.doc_pos - u.tile_rect.xy) / max(u.tile_rect.z, 1.0);
    let ndc = vec2<f32>(local.x * 2.0 - 1.0, 1.0 - local.y * 2.0);
    var out: VsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = v.uv;
    out.doc_pos = v.doc_pos;
    out.fg_alpha = v.fg_alpha;
    out.sub_bg = v.sub_bg;
    return out;
}

fn eval_paper_grain(doc_pos: vec2<f32>, base_alpha: f32) -> f32 {
    if (u.flags.w == 0u || u.paper0.x <= 1e-4) {
        return base_alpha;
    }
    let scale = max(u.paper0.z, 0.05);
    let rot = u.paper0.w;
    let c = cos(rot);
    let s = sin(rot);
    let shifted = doc_pos - vec2<f32>(u.paper1.x, u.paper1.y);
    let rx = (shifted.x * c - shifted.y * s) / (512.0 * scale);
    let ry = (shifted.x * s + shifted.y * c) / (512.0 * scale);
    let p_uv = fract(vec2<f32>(rx, ry));
    var g = textureSampleLevel(paper_tex, paper_sampler, p_uv, 0.0).r;
    if (u.paper2.x > 0.5) {
        g = 1.0 - g;
    }
    let contrast = clamp(1.0 + u.paper1.w, 0.1, 3.0);
    g = clamp((g - 0.5) * contrast + 0.5 + u.paper1.z, 0.0, 1.0);

    let density = clamp(u.paper0.x, 0.0, 1.0);
    let mode = u32(u.paper0.y + 0.5);
    var out_a = base_alpha;
    if (mode == 0u) {
        // Multiply
        out_a = base_alpha * mix(1.0, g, density);
    } else if (mode == 1u) {
        // Subtract (CSP default paper tooth)
        out_a = clamp(base_alpha - (1.0 - g) * density, 0.0, 1.0);
    } else if (mode == 2u) {
        // Compare
        out_a = select(0.0, base_alpha, base_alpha >= (1.0 - g) * density);
    } else if (mode == 3u) {
        // LinearBurn
        out_a = clamp(base_alpha + g * density - density, 0.0, 1.0);
    } else if (mode == 4u) {
        // Height
        let thr = 1.0 - base_alpha;
        out_a = clamp((g - thr) * (1.0 + density * 2.0) + base_alpha * (1.0 - density), 0.0, 1.0);
    } else if (mode == 5u) {
        // Outline
        let edge = 1.0 - abs(g - 0.5) * 2.0;
        out_a = base_alpha * mix(1.0, edge, density);
    } else if (mode == 6u) {
        // Overlay
        let ov = select(1.0 - 2.0 * (1.0 - base_alpha) * (1.0 - g), 2.0 * base_alpha * g, base_alpha < 0.5);
        out_a = mix(base_alpha, ov, density);
    } else if (mode == 7u) {
        // ColorDodge
        let cd = clamp(base_alpha / max(1.0 - g * 0.92, 0.08), 0.0, 1.0);
        out_a = mix(base_alpha, cd, density);
    } else {
        // ColorBurn
        let cb = clamp(1.0 - (1.0 - base_alpha) / max(g, 0.08), 0.0, 1.0);
        out_a = mix(base_alpha, cb, density);
    }
    return clamp(out_a, 0.0, 1.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    var out_rgb = in.fg_alpha.rgb;
    var mask_a = 1.0;

    if (u.flags.z != 0u) {
        let slice = i32(in.sub_bg.x + 0.5);
        let tex = textureSampleLevel(tip_array, lin_sampler, uv, slice, 0.0);
        if (u.flags.x != 0u) {
            // Full-color tip image (`isColorTip`)
            let inv_a = 1.0 / max(tex.a, 1e-5);
            out_rgb = clamp(tex.rgb * inv_a, vec3<f32>(0.0), vec3<f32>(1.0));
            mask_a = tex.a;
        } else if (u.flags.y != 0u) {
            // Dual-tone tip (`isDualToneTip`: dark luminance -> fg, bright luminance -> bg)
            let inv_a = 1.0 / max(tex.a, 1e-5);
            let straight = clamp(tex.rgb * inv_a, vec3<f32>(0.0), vec3<f32>(1.0));
            let lum = dot(straight, vec3<f32>(0.299, 0.587, 0.114));
            out_rgb = mix(in.fg_alpha.rgb, in.sub_bg.yzw, lum);
            mask_a = tex.a;
        } else {
            // Alpha mask tip
            mask_a = tex.a;
        }
    } else {
        // Analytical soft-edge ribbon strip when no custom tip texture is bound
        let edge_dist = abs(uv.y - 0.5) * 2.0;
        mask_a = 1.0 - smoothstep(0.82, 1.0, edge_dist);
    }

    var final_a = clamp(mask_a * in.fg_alpha.a, 0.0, 1.0);
    final_a = eval_paper_grain(in.doc_pos, final_a);

    // Binary 1-bit manga ink threshold when anti_alias == 0
    if (u.tile_rect.w < 0.5) {
        final_a = select(0.0, 1.0, final_a >= 0.5);
    }
    if (final_a <= 1e-4) {
        discard;
    }
    return vec4<f32>(out_rgb * final_a, final_a);
}
"#;

/// Computed ribbon geometry metrics matching `RibbonBrushEngine.ts` (`angle - 90°` convention).
#[derive(Debug, Clone, Copy)]
pub struct RibbonMetrics {
    pub ribbon_width: f32,
    pub tile_period: f32,
    pub swap_uv_axes: bool,
}

/// Computes aspect-preserving ribbon width and UV tile repeat period from brush size,
/// tip aspect ratio `(tip_w, tip_h)`, `thickness`, `thickness_vertical`, and `custom_tip_angle`.
pub fn compute_ribbon_metrics(
    brush_size: f32,
    thickness: f32,
    thickness_vertical: bool,
    custom_tip_angle_deg: f32,
    tip_w: u32,
    tip_h: u32,
) -> RibbonMetrics {
    let tw = (tip_w.max(1)) as f32;
    let th = (tip_h.max(1)) as f32;
    let base_aspect = tw / th;

    // CSP convention: tip angle 0° means vertical tip axis along stroke normal;
    // `angle - 90°` aligns tip U along stroke tangent when angle is 90° (or 270°).
    let norm_angle = custom_tip_angle_deg.rem_euclid(360.0);
    let rotated_90 =
        ((norm_angle - 90.0).abs() < 45.0) || ((norm_angle - 270.0).abs() < 45.0);

    let eff_thick = thickness.clamp(0.05, 1.0);
    let (mut w_px, mut l_px) = if rotated_90 {
        // Tip X runs along stroke length, tip Y runs across ribbon width
        let width = brush_size;
        let period = (brush_size * base_aspect).max(2.0);
        (width, period)
    } else {
        // Tip Y runs along stroke length, tip X runs across ribbon width
        let width = brush_size;
        let period = (brush_size / base_aspect).max(2.0);
        (width, period)
    };

    if thickness_vertical {
        l_px = (l_px * eff_thick).max(2.0);
    } else {
        w_px = (w_px * eff_thick).max(1.0);
    }

    RibbonMetrics {
        ribbon_width: w_px,
        tile_period: l_px,
        swap_uv_axes: !rotated_90,
    }
}

#[derive(Debug, Clone, Copy)]
struct SpineNode {
    x: f32,
    y: f32,
    half_width: f32,
    opacity: f32,
    fg_rgb: [f32; 3],
    arc_len: f32,
    u_coord: f32,
}

/// Stateful incremental continuous ribbon mesh builder with exact integer-tile splitting,
/// bevel corner subdivision, and anti-bowtie guard.
pub struct RibbonMeshBuilder {
    nodes: Vec<SpineNode>,
    emitted_seg_count: usize,
    tip_w: u32,
    tip_h: u32,
    sub_tip_count: usize,
    last_sub_tip: usize,
    rng: Xoshiro256StarStar,
    total_arc_len: f32,
    accum_u: f32,
    tile_meta_cache: Vec<(usize, bool, bool)>, // (sub_tip_idx, flip_h, flip_v) per integer tile index
}

impl RibbonMeshBuilder {
    pub fn new(tip_w: u32, tip_h: u32, sub_tip_count: usize, seed: u64) -> Self {
        Self {
            nodes: Vec::with_capacity(256),
            emitted_seg_count: 0,
            tip_w: tip_w.max(1),
            tip_h: tip_h.max(1),
            sub_tip_count: sub_tip_count.max(1),
            last_sub_tip: 0,
            rng: Xoshiro256StarStar::seed_from_u64(seed),
            total_arc_len: 0.0,
            accum_u: 0.0,
            tile_meta_cache: Vec::new(),
        }
    }

    /// Appends stabilized spine points and returns newly triangulated [`RibbonVertex`] triangles
    /// plus the touched document AABB. For `RibbonRepeatMode::Once`, call `finish` on finalize.
    pub fn push_points(
        &mut self,
        points: &[StrokePoint],
        config: &NativeBrushConfig,
        out_verts: &mut Vec<RibbonVertex>,
    ) -> Option<(f32, f32, f32, f32)> {
        if points.is_empty() {
            return None;
        }
        let metrics_unit = compute_ribbon_metrics(
            1.0,
            config.thickness,
            config.thickness_vertical,
            config.custom_tip_angle,
            self.tip_w,
            self.tip_h,
        );
        let size_luts = CompiledSensorLuts::from_sensor(config.size_sensor.as_ref());
        let op_luts = CompiledSensorLuts::from_sensor(config.opacity_sensor.as_ref());

        for &pt in points {
            let px = pt.x as f32;
            let py = pt.y as f32;
            let pressure = if config.use_pressure {
                pt.pressure.clamp(0.02, 1.0)
            } else {
                1.0
            };
            let tilt_mag =
                ((pt.tilt_x * pt.tilt_x + pt.tilt_y * pt.tilt_y).sqrt() / 90.0).clamp(0.0, 1.0);
            let vel = (pt.velocity as f32).clamp(0.0, 10.0);

            let size_f = if let Some(ref s) = config.size_sensor {
                evaluate_csp_sensor(
                    s,
                    Some(&size_luts),
                    pressure,
                    tilt_mag,
                    vel,
                    self.total_arc_len,
                    self.rng.next_f32(),
                )
                .clamp(config.min_size_factor.max(0.04), 1.5)
            } else if config.use_pressure {
                let min_f = config.min_size_factor.clamp(0.04, 1.0);
                min_f + (1.0 - min_f) * pressure
            } else {
                1.0
            };

            let op_f = if let Some(ref s) = config.opacity_sensor {
                evaluate_csp_sensor(
                    s,
                    Some(&op_luts),
                    pressure,
                    tilt_mag,
                    vel,
                    self.total_arc_len,
                    self.rng.next_f32(),
                )
            } else {
                1.0
            };
            let brush_size = (config.size * size_f).clamp(1.0, 2000.0);
            let half_w = (brush_size * metrics_unit.ribbon_width * 0.5).max(0.5);
            let period = (brush_size * metrics_unit.tile_period).max(2.0);
            let eff_opacity = (config.opacity * config.flow * op_f).clamp(0.01, 1.0);

            let fg_rgb = apply_color_dynamics(
                config.fg_color,
                config.bg_color,
                &config.dynamics,
                self.rng.next_f32(),
                self.rng.next_signed_f32(),
                self.rng.next_signed_f32(),
                self.rng.next_signed_f32(),
                self.rng.next_signed_f32(),
            );

            if let Some(last) = self.nodes.last() {
                let dx = px - last.x;
                let dy = py - last.y;
                let d = (dx * dx + dy * dy).sqrt();
                if d < 0.4 {
                    continue;
                }
                self.total_arc_len += d;
                // Keep UV aspect ratio locked locally even as pressure changes brush width!
                let avg_period = ((last.half_width * 2.0 / metrics_unit.ribbon_width.max(0.05))
                    * metrics_unit.tile_period
                    + period)
                    * 0.5;
                self.accum_u += d / avg_period.max(2.0);
            }

            self.nodes.push(SpineNode {
                x: px,
                y: py,
                half_width: half_w,
                opacity: eff_opacity,
                fg_rgb,
                arc_len: self.total_arc_len,
                u_coord: self.accum_u,
            });
        }

        // For Repeat & Reverse modes we can incrementally emit finalized segments up to `len - 1`
        // (leaving 1 lookahead segment so miter joints stay exact as the next point arrives!).
        if self.nodes.len() < 2 {
            return None;
        }
        let target_seg_end = if config.ribbon_repeat_mode == RibbonRepeatMode::Once {
            // Once mode stretches U from 0..1 across full stroke; emit live preview from 0
            out_verts.clear();
            self.emitted_seg_count = 0;
            self.nodes.len() - 1
        } else if self.nodes.len() >= 3 {
            self.nodes.len() - 2
        } else {
            0
        };

        if target_seg_end <= self.emitted_seg_count {
            return None;
        }

        let start_vert = out_verts.len();
        self.triangulate_range(
            self.emitted_seg_count,
            target_seg_end,
            config,
            metrics_unit.swap_uv_axes,
            out_verts,
        );
        self.emitted_seg_count = target_seg_end;
        compute_verts_bounds(&out_verts[start_vert..])
    }

    /// Flushes the final lookahead segment on pointer-up (or full stretch for `Once`).
    pub fn finish(
        &mut self,
        config: &NativeBrushConfig,
        out_verts: &mut Vec<RibbonVertex>,
    ) -> Option<(f32, f32, f32, f32)> {
        if self.nodes.len() < 2 {
            return None;
        }
        let metrics_unit = compute_ribbon_metrics(
            1.0,
            config.thickness,
            config.thickness_vertical,
            config.custom_tip_angle,
            self.tip_w,
            self.tip_h,
        );
        if config.ribbon_repeat_mode == RibbonRepeatMode::Once {
            out_verts.clear();
            self.emitted_seg_count = 0;
        }
        let seg_end = self.nodes.len() - 1;
        if seg_end <= self.emitted_seg_count {
            return None;
        }
        let start_vert = out_verts.len();
        self.triangulate_range(
            self.emitted_seg_count,
            seg_end,
            config,
            metrics_unit.swap_uv_axes,
            out_verts,
        );
        self.emitted_seg_count = seg_end;
        compute_verts_bounds(&out_verts[start_vert..])
    }

    fn tile_meta_for(&mut self, tile_idx: usize, config: &NativeBrushConfig) -> (usize, bool, bool) {
        while self.tile_meta_cache.len() <= tile_idx {
            let idx = self.tile_meta_cache.len();
            let sub = select_sub_tip_index(
                self.sub_tip_count,
                config.sub_tip_order,
                idx as u32,
                self.last_sub_tip,
                0.0,
                self.rng.next_f32(),
            );
            self.last_sub_tip = sub;
            let (fh, fv) = resolve_tip_flip_signs(
                config.flip_h,
                config.flip_v,
                idx as u32,
                self.rng.next_f32(),
                self.rng.next_f32(),
            );
            self.tile_meta_cache.push((sub, fh < 0.0, fv < 0.0));
        }
        self.tile_meta_cache[tile_idx]
    }

    #[allow(clippy::type_complexity)]
    fn compute_node_edges(
        nodes: &[SpineNode],
        dirs: &[(f32, f32)],
        idx: usize,
        seg_dir: (f32, f32),
    ) -> ((f32, f32), (f32, f32), bool, (f32, f32)) {
        let n = nodes.len();
        let node = nodes[idx];
        let norm = (-seg_dir.1, seg_dir.0);
        if idx == 0 || idx + 1 >= n {
            let left = (node.x + norm.0 * node.half_width, node.y + norm.1 * node.half_width);
            let right = (node.x - norm.0 * node.half_width, node.y - norm.1 * node.half_width);
            return (left, right, false, norm);
        }
        let d0 = dirs[idx - 1];
        let d1 = dirs[idx];
        let n0 = (-d0.1, d0.0);
        let n1 = (-d1.1, d1.0);
        let dot = (d0.0 * d1.0 + d0.1 * d1.1).clamp(-1.0, 1.0);
        let turn_angle = dot.acos();

        if turn_angle > BEVEL_ANGLE_THRESHOLD_RAD || dot < -0.5 {
            let left = (node.x + norm.0 * node.half_width, node.y + norm.1 * node.half_width);
            let right = (node.x - norm.0 * node.half_width, node.y - norm.1 * node.half_width);
            return (left, right, true, norm);
        }

        let mx = n0.0 + n1.0;
        let my = n0.1 + n1.1;
        let mlen = (mx * mx + my * my).sqrt();
        if mlen < 1e-4 {
            let left = (node.x + norm.0 * node.half_width, node.y + norm.1 * node.half_width);
            let right = (node.x - norm.0 * node.half_width, node.y - norm.1 * node.half_width);
            return (left, right, true, norm);
        }
        let miter_dir = (mx / mlen, my / mlen);
        let cos_half = (miter_dir.0 * n0.0 + miter_dir.1 * n0.1).max(0.25);
        let miter_len = (node.half_width / cos_half).min(node.half_width * MAX_MITER_RATIO);
        let left = (node.x + miter_dir.0 * miter_len, node.y + miter_dir.1 * miter_len);
        let right = (node.x - miter_dir.0 * miter_len, node.y - miter_dir.1 * miter_len);
        (left, right, false, miter_dir)
    }

    fn triangulate_range(
        &mut self,
        seg_start: usize,
        seg_end: usize,
        config: &NativeBrushConfig,
        swap_uv: bool,
        out_verts: &mut Vec<RibbonVertex>,
    ) {
        let n = self.nodes.len();
        if n < 2 || seg_start >= seg_end {
            return;
        }
        let total_arc = self.total_arc_len.max(1e-4);

        let mut dirs: Vec<(f32, f32)> = Vec::with_capacity(n - 1);
        for i in 0..(n - 1) {
            let dx = self.nodes[i + 1].x - self.nodes[i].x;
            let dy = self.nodes[i + 1].y - self.nodes[i].y;
            let len = (dx * dx + dy * dy).sqrt().max(1e-5);
            dirs.push((dx / len, dy / len));
        }

        for seg in seg_start..seg_end {
            let a = self.nodes[seg];
            let b = self.nodes[seg + 1];
            let d = dirs[seg];
            let (mut l0, mut r0, _bev0, _) = Self::compute_node_edges(&self.nodes, &dirs, seg, d);
            let (mut l1, mut r1, bev1, _) =
                Self::compute_node_edges(&self.nodes, &dirs, seg + 1, d);

            // Anti-bowtie winding guard: if left or right edge crosses backward along segment tangent,
            // clamp the offending inner corner cleanly to prevent self-intersecting bowtie quads!
            let seg_dx = b.x - a.x;
            let seg_dy = b.y - a.y;
            let l_dot = (l1.0 - l0.0) * seg_dx + (l1.1 - l0.1) * seg_dy;
            if l_dot < 0.0 {
                let mid = ((l0.0 + l1.0) * 0.5, (l0.1 + l1.1) * 0.5);
                l0 = mid;
                l1 = mid;
            }
            let r_dot = (r1.0 - r0.0) * seg_dx + (r1.1 - r0.1) * seg_dy;
            if r_dot < 0.0 {
                let mid = ((r0.0 + r1.0) * 0.5, (r0.1 + r1.1) * 0.5);
                r0 = mid;
                r1 = mid;
            }

            // Compute raw U span for this segment
            let (u0_raw, u1_raw) = if config.ribbon_repeat_mode == RibbonRepeatMode::Once {
                (a.arc_len / total_arc, b.arc_len / total_arc)
            } else {
                (a.u_coord, b.u_coord)
            };

            // Split cleanly across integer tile-U boundaries so multi-subTip & flip transitions
            // happen at exact UV 0/1 seams with zero stretching!
            let u_span = (u1_raw - u0_raw).max(1e-6);
            let mut split_ts: Vec<f32> = Vec::with_capacity(4);
            split_ts.push(0.0);
            if config.ribbon_repeat_mode != RibbonRepeatMode::Once {
                let first_int = u0_raw.floor() as i32 + 1;
                let last_int = u1_raw.floor() as i32;
                for k in first_int..=last_int {
                    let t = ((k as f32 - u0_raw) / u_span).clamp(0.0, 1.0);
                    if t > 1e-4 && t < 1.0 - 1e-4 {
                        split_ts.push(t);
                    }
                }
            }
            split_ts.push(1.0);

            for win in split_ts.windows(2) {
                let t0 = win[0];
                let t1 = win[1];
                if t1 - t0 <= 1e-5 {
                    continue;
                }
                let ua = u0_raw + u_span * t0;
                let ub = u0_raw + u_span * t1;
                let tile_idx = (ua + 1e-5).floor().max(0.0) as usize;
                let (sub_tip, flip_h, flip_v) = self.tile_meta_for(tile_idx, config);

                let mut lu0 = (ua - tile_idx as f32).clamp(0.0, 1.0);
                let mut lu1 = (ub - tile_idx as f32).clamp(0.0, 1.0);
                if lu1 < lu0 {
                    lu1 = 1.0;
                }

                // Ping-pong reverse every odd tile when RibbonRepeatMode::Reverse
                if config.ribbon_repeat_mode == RibbonRepeatMode::Reverse && (tile_idx & 1) == 1 {
                    lu0 = 1.0 - lu0;
                    lu1 = 1.0 - lu1;
                }
                if flip_h {
                    lu0 = 1.0 - lu0;
                    lu1 = 1.0 - lu1;
                }
                let (v_left, v_right) = if flip_v { (1.0, 0.0) } else { (0.0, 1.0) };

                let pl0 = lerp2(l0, l1, t0);
                let pr0 = lerp2(r0, r1, t0);
                let pl1 = lerp2(l0, l1, t1);
                let pr1 = lerp2(r0, r1, t1);

                let c0 = lerp_rgba(
                    [a.fg_rgb[0], a.fg_rgb[1], a.fg_rgb[2], a.opacity],
                    [b.fg_rgb[0], b.fg_rgb[1], b.fg_rgb[2], b.opacity],
                    t0,
                );
                let c1 = lerp_rgba(
                    [a.fg_rgb[0], a.fg_rgb[1], a.fg_rgb[2], a.opacity],
                    [b.fg_rgb[0], b.fg_rgb[1], b.fg_rgb[2], b.opacity],
                    t1,
                );
                let sub_bg = [
                    sub_tip as f32,
                    config.bg_color[0],
                    config.bg_color[1],
                    config.bg_color[2],
                ];

                let uv_l0 = if swap_uv { [v_left, lu0] } else { [lu0, v_left] };
                let uv_r0 = if swap_uv { [v_right, lu0] } else { [lu0, v_right] };
                let uv_l1 = if swap_uv { [v_left, lu1] } else { [lu1, v_left] };
                let uv_r1 = if swap_uv { [v_right, lu1] } else { [lu1, v_right] };

                push_quad(
                    out_verts,
                    RibbonVertex { doc_pos: [pl0.0, pl0.1], uv: uv_l0, fg_alpha: c0, sub_bg },
                    RibbonVertex { doc_pos: [pr0.0, pr0.1], uv: uv_r0, fg_alpha: c0, sub_bg },
                    RibbonVertex { doc_pos: [pl1.0, pl1.1], uv: uv_l1, fg_alpha: c1, sub_bg },
                    RibbonVertex { doc_pos: [pr1.0, pr1.1], uv: uv_r1, fg_alpha: c1, sub_bg },
                );
            }

            // Emit bevel fan bridge on sharp corners (`seg + 1` joining `dirs[seg]` -> `dirs[seg + 1]`)
            if bev1 && seg + 1 < dirs.len() {
                let d0 = dirs[seg];
                let d1 = dirs[seg + 1];
                let cross = d0.0 * d1.1 - d0.1 * d1.0;
                if cross.abs() > 1e-4 {
                    let n0 = (-d0.1, d0.0);
                    let n1 = (-d1.1, d1.0);
                    // Outer corner is on left if turning right (cross > 0), else on right
                    let outer_sign = if cross > 0.0 { 1.0 } else { -1.0 };
                    let a0 = (n0.1 * outer_sign).atan2(n0.0 * outer_sign);
                    let a1 = (n1.1 * outer_sign).atan2(n1.0 * outer_sign);
                    let mut delta = a1 - a0;
                    while delta > PI {
                        delta -= 2.0 * PI;
                    }
                    while delta < -PI {
                        delta += 2.0 * PI;
                    }
                    let steps = ((delta.abs() / BEVEL_ANGLE_THRESHOLD_RAD).ceil() as usize).clamp(1, 8);
                    let tile_idx = (u1_raw + 1e-5).floor().max(0.0) as usize;
                    let (sub_tip, flip_h, flip_v) = self.tile_meta_for(tile_idx, config);
                    let mut u_corner = (u1_raw - tile_idx as f32).clamp(0.0, 1.0);
                    if config.ribbon_repeat_mode == RibbonRepeatMode::Reverse && (tile_idx & 1) == 1 {
                        u_corner = 1.0 - u_corner;
                    }
                    if flip_h {
                        u_corner = 1.0 - u_corner;
                    }
                    let v_outer = if (outer_sign > 0.0) ^ flip_v { 0.0 } else { 1.0 };
                    let v_center = 0.5;
                    let uv_c = if swap_uv { [v_center, u_corner] } else { [u_corner, v_center] };
                    let uv_o = if swap_uv { [v_outer, u_corner] } else { [u_corner, v_outer] };
                    let col = [b.fg_rgb[0], b.fg_rgb[1], b.fg_rgb[2], b.opacity];
                    let sub_bg = [
                        sub_tip as f32,
                        config.bg_color[0],
                        config.bg_color[1],
                        config.bg_color[2],
                    ];
                    let center_v = RibbonVertex {
                        doc_pos: [b.x, b.y],
                        uv: uv_c,
                        fg_alpha: col,
                        sub_bg,
                    };
                    for k in 0..steps {
                        let ang_a = a0 + delta * (k as f32 / steps as f32);
                        let ang_b = a0 + delta * ((k + 1) as f32 / steps as f32);
                        let pa = [b.x + ang_a.cos() * b.half_width, b.y + ang_a.sin() * b.half_width];
                        let pb = [b.x + ang_b.cos() * b.half_width, b.y + ang_b.sin() * b.half_width];
                        out_verts.push(center_v);
                        out_verts.push(RibbonVertex {
                            doc_pos: pa,
                            uv: uv_o,
                            fg_alpha: col,
                            sub_bg,
                        });
                        out_verts.push(RibbonVertex {
                            doc_pos: pb,
                            uv: uv_o,
                            fg_alpha: col,
                            sub_bg,
                        });
                    }
                }
            }
        }
    }
}

#[inline]
fn lerp2(a: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

#[inline]
fn lerp_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

#[inline]
fn push_quad(
    out: &mut Vec<RibbonVertex>,
    l0: RibbonVertex,
    r0: RibbonVertex,
    l1: RibbonVertex,
    r1: RibbonVertex,
) {
    out.push(l0);
    out.push(r0);
    out.push(l1);
    out.push(r0);
    out.push(r1);
    out.push(l1);
}

fn compute_verts_bounds(verts: &[RibbonVertex]) -> Option<(f32, f32, f32, f32)> {
    if verts.is_empty() {
        return None;
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for v in verts {
        min_x = min_x.min(v.doc_pos[0]);
        min_y = min_y.min(v.doc_pos[1]);
        max_x = max_x.max(v.doc_pos[0]);
        max_y = max_y.max(v.doc_pos[1]);
    }
    Some((min_x - 2.0, min_y - 2.0, max_x + 2.0, max_y + 2.0))
}

/// Computes the set of `256×256` [`TileCoord`]s overlapped by `verts` triangles.
pub fn collect_ribbon_touched_tiles(verts: &[RibbonVertex]) -> HashSet<TileCoord> {
    let mut touched = HashSet::new();
    for tri in verts.as_chunks::<3>().0 {
        let min_x = tri[0].doc_pos[0].min(tri[1].doc_pos[0]).min(tri[2].doc_pos[0]) - 1.0;
        let min_y = tri[0].doc_pos[1].min(tri[1].doc_pos[1]).min(tri[2].doc_pos[1]) - 1.0;
        let max_x = tri[0].doc_pos[0].max(tri[1].doc_pos[0]).max(tri[2].doc_pos[0]) + 1.0;
        let max_y = tri[0].doc_pos[1].max(tri[1].doc_pos[1]).max(tri[2].doc_pos[1]) + 1.0;
        let tx0 = (min_x.floor() as i32).div_euclid(TILE_SIZE as i32);
        let ty0 = (min_y.floor() as i32).div_euclid(TILE_SIZE as i32);
        let tx1 = (max_x.ceil() as i32).div_euclid(TILE_SIZE as i32);
        let ty1 = (max_y.ceil() as i32).div_euclid(TILE_SIZE as i32);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                touched.insert(TileCoord::new(tx, ty));
            }
        }
    }
    touched
}

/// Compiled `wgpu` render pipeline rendering [`RibbonVertex`] meshes directly into sparse
/// `256×256` `Rgba16Float` stroke tiles (supporting both primary ribbons and Dual Brush ribbons!).
pub struct GpuRibbonPipeline {
    bgl: wgpu::BindGroupLayout,
    pipeline_alpha_over: wgpu::RenderPipeline,
    pipeline_max: wgpu::RenderPipeline,
    linear_sampler: wgpu::Sampler,
    repeat_sampler: wgpu::Sampler,
    uniform_buf: wgpu::Buffer,
    vert_buf: wgpu::Buffer,
    vert_capacity: usize,
}

impl GpuRibbonPipeline {
    pub fn new(device: &wgpu::Device) -> Self {
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-ribbon-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-ribbon-mesh-wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(RIBBON_MESH_WGSL)),
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-ribbon-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });

        let vert_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<RibbonVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 8,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 16,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 32,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        };

        let make_pipe = |label: &str, blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[Some(vert_layout.clone())],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba16Float,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let pipeline_alpha_over = make_pipe(
            "ink-ribbon-alpha-over",
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let pipeline_max = make_pipe(
            "ink-ribbon-max",
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Max,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Max,
                },
            },
        );

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ink-ribbon-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let repeat_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ink-ribbon-repeat-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-ribbon-uniforms"),
            size: std::mem::size_of::<RibbonTileUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let vert_capacity = 4096usize;
        let vert_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-ribbon-verts"),
            size: (vert_capacity * std::mem::size_of::<RibbonVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            bgl,
            pipeline_alpha_over,
            pipeline_max,
            linear_sampler,
            repeat_sampler,
            uniform_buf,
            vert_buf,
            vert_capacity,
        }
    }

    /// Renders `verts` into a single `256×256` `Rgba16Float` target tile view at `coord`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_into_tile(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_view: &wgpu::TextureView,
        coord: TileCoord,
        verts: &[RibbonVertex],
        config: &NativeBrushConfig,
        tip_arr: Option<&GpuTipArray>,
        dummy_tip_view: &wgpu::TextureView,
        paper_tex: Option<&GpuPaperTexture>,
        dummy_paper_view: &wgpu::TextureView,
        clear_first: bool,
        use_max_blend: bool,
    ) {
        if verts.is_empty() {
            return;
        }
        if verts.len() > self.vert_capacity {
            self.vert_capacity = verts.len().next_power_of_two();
            self.vert_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-ribbon-verts"),
                size: (self.vert_capacity * std::mem::size_of::<RibbonVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&self.vert_buf, 0, bytemuck::cast_slice(verts));

        let paper_mode_u = match config.paper_texture_mode {
            CspPaperTextureMode::Multiply => 0.0,
            CspPaperTextureMode::Subtract => 1.0,
            CspPaperTextureMode::Compare => 2.0,
            CspPaperTextureMode::LinearBurn => 3.0,
            CspPaperTextureMode::Height => 4.0,
            CspPaperTextureMode::Outline => 5.0,
            CspPaperTextureMode::Overlay => 6.0,
            CspPaperTextureMode::Normal => 7.0,
            CspPaperTextureMode::ColorBurn => 8.0,
        };
        let (tip_view, has_tip, tip_w, tip_h) = match tip_arr {
            Some(t) => (&t.view, 1u32, t.width as f32, t.height as f32),
            None => (dummy_tip_view, 0u32, 64.0, 64.0),
        };
        let (paper_view, has_paper) = match paper_tex {
            Some(p) if config.effective_grain_strength() > 1e-4 => (&p.view, 1u32),
            _ => (dummy_paper_view, 0u32),
        };

        let uniforms = RibbonTileUniforms {
            tile_rect: [
                (coord.tx * TILE_SIZE as i32) as f32,
                (coord.ty * TILE_SIZE as i32) as f32,
                TILE_SIZE as f32,
                config.anti_alias as f32,
            ],
            flags: [
                u32::from(config.is_color_tip),
                u32::from(config.is_dual_tone_tip),
                has_tip,
                has_paper,
            ],
            paper0: [
                config.effective_grain_strength(),
                paper_mode_u,
                config.paper_texture_scale.max(0.05),
                config.paper_texture_rotate.to_radians(),
            ],
            paper1: [
                config.paper_texture_offset_x,
                config.paper_texture_offset_y,
                config.paper_texture_brightness,
                config.paper_texture_contrast,
            ],
            paper2: [
                if config.paper_texture_invert { 1.0 } else { 0.0 },
                if config.emphasize_density { 1.0 } else { 0.0 },
                tip_w,
                tip_h,
            ],
        };
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ink-ribbon-bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(tip_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(paper_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.repeat_sampler),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-ribbon-tile-enc"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ink-ribbon-tile-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if clear_first {
                            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(if use_max_blend {
                &self.pipeline_max
            } else {
                &self.pipeline_alpha_over
            });
            pass.set_bind_group(0, &bg, &[]);
            pass.set_vertex_buffer(0, self.vert_buf.slice(0..std::mem::size_of_val(verts) as u64));
            pass.draw(0..verts.len() as u32, 0..1);
        }
        queue.submit(Some(encoder.finish()));
    }
}
