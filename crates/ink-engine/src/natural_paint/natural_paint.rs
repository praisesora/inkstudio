//! GPU Compute Natural Paint, Multi-Bristle Dynamics, Dry-Brush, Granulation, Impasto &
//! Standard CSP Color-Mixing Stamp Engine (`natural_paint.rs`).
//!
//! Executes 100% on DX12 via `wgpu` Compute Shaders + `RGBA16F` / `R16F` sparse tile pools:
//! - Pass 1 (`cs_update_bristle_load`): Zero-readback GPU canvas pickup (active layer +
//!   optional `mixGroundColor` ground layers) into persistent 64-bristle `BrushLoadBuffer`
//!   honoring `autoClean: true/false`, all 4 `NaturalMixingMode`s (`blend`, `running_color`,
//!   `smear`, `impasto_mix`), Kubelka-Munk / OKLab mixing, depletion, and lateral bleed.
//! - Pass 2 (`cs_raster_natural_paint`): Per-tile `256×256` compute rasterizer for continuous
//!   bristle capsules + 5-band under-bed + hybrid stamp tips, 512×512 seamless surface
//!   heightfields (all 4 `GrainMappingMode`s + dual grain), `dryBrush` peak skipping with
//!   `penetrationCurve`, watercolor `granulation`, GPU `useBlur`/`blurStrength`, and simultaneous
//!   3D impasto `R16Float` heightfield accumulation (`depth`, `bristleRelief`, `edgeRidge`).
//! - Pass 3 (`cs_color_mix_pickup` + `cs_color_mix_stamp`): Zero-readback GPU 16×16 oriented
//!   `SpatialTipMixer` for non-bristle CSP `colorMixing` / blender / blur brushes.

use crate::brush::{
    evaluate_csp_sensor, CompiledSensorLuts, GpuBrushDab, GpuPaperTexture, GpuTipArray,
    NativeBrushConfig, NaturalMixingMode, NaturalPaintSettings,
};
use crate::document::{Document, LayerNode};
use crate::memory::{GpuTilePool, ScratchBackend};
use crate::natural_paint::bristle_ribbon::GpuBristleCapsule;
use crate::natural_paint::impasto::{CommittedNaturalPaintBatch, NaturalPaintTilePools};
use crate::natural_paint::pigment::{
    DirtyBrushGpuBank, GpuBristleSlot, MAX_BRISTLES, PIGMENT_WGSL, SPATIAL_TIP_GRID,
};
use crate::tiles::{TileCoord, TILE_SIZE};
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

const MAX_LOOKUP_TILES: usize = 256;

/// GPU tile lookup entry mapping `(tx, ty) -> pool_slot` for O(1) multi-tile GPU pickup.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct TileLookupEntry {
    tx: i32,
    ty: i32,
    slot: i32,
    _pad: i32,
}

/// Output of `cs_update_bristle_load` consumed by `cs_raster_natural_paint` (`96` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct GpuResolvedCapsule {
    p0_p1: [f32; 4],
    geom: [f32; 4],
    strand: [f32; 4],
    motion: [f32; 4],
    /// `[r, g, b, deposit_alpha]` resolved on GPU after canvas pickup + KM mixing.
    resolved_rgba: [f32; 4],
    /// `[wetness, load, pigment_strength, blur_strength]`
    resolved_state: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct PickupUniforms {
    /// `[fg_r, fg_g, fg_b, pigment_strength]`
    fg_pigment: [f32; 4],
    /// `[amount_of_paint, density_of_paint, color_stretch, wetness]`
    paint0: [f32; 4],
    /// `[depletion_rate, viscosity, charge_per_pressure, clumping]`
    paint1: [f32; 4],
    /// `[mixing_mode_u, spatial_mixing_u, mix_ground_u, capsule_count_u]`
    counts0: [u32; 4],
    /// `[tile_lookup_count_u, bristle_count_u, use_blur_u, perceptual_u]`
    counts1: [u32; 4],
    /// `[blur_strength, brush_size, auto_clean_u_f, 0.0]`
    extra: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct RasterTileUniforms {
    /// `[tile_origin_x, tile_origin_y, tile_slot_f, capsule_count_f]`
    tile_info: [f32; 4],
    /// `[dry_brush, granulation, penetration_curve, grain_strength]`
    surface0: [f32; 4],
    /// `[paper_scale, paper_rot_rad, dual_grain_depth, brush_size]`
    surface1: [f32; 4],
    /// `[impasto_depth, bristle_relief, edge_ridge, hardness]`
    impasto0: [f32; 4],
    /// `[grain_mode_u, impasto_enabled_u, alpha_lock_u, mixing_mode_u]`
    flags0: [u32; 4],
    /// `[has_surface_tex_u, has_dual_surface_u, has_tip_tex_u, use_blur_u]`
    flags1: [u32; 4],
    /// `[blur_strength, pigment_strength, anti_alias_f, opacity_cap]`
    extra: [f32; 4],
    /// `[sel_slot_f (-2=none, -1=default, >=0=tile slot), sel_default_f, 0.0, 0.0]`
    sel_info: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct GpuColorMixStamp {
    /// `[x, y, rx, ry]`
    pos_rad: [f32; 4],
    /// `[angle_rad, opacity, pressure, hardness]`
    geom: [f32; 4],
    /// `[fg_r, fg_g, fg_b, amount_of_paint]`
    fg_amount: [f32; 4],
    /// `[density_of_paint, color_stretch, blur_strength, sub_tip_slice_f]`
    mix_params: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ColorMixPickupUniforms {
    /// `[stamp_x, stamp_y, rx, ry]`
    stamp_pos: [f32; 4],
    /// `[angle_rad, amount_of_paint, density_of_paint, color_stretch]`
    params0: [f32; 4],
    /// `[fg_r, fg_g, fg_b, pigment_strength]`
    fg_pigment: [f32; 4],
    /// `[wetness, blur_strength, pressure, brush_opacity]`
    params1: [f32; 4],
    /// `[mixing_mode_u, mix_ground_u, tile_lookup_count_u, use_blur_u]`
    flags0: [u32; 4],
    /// `[perceptual_u, has_tip_tex_u, sub_tip_slice_u, 0]`
    flags1: [u32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ColorMixTileUniforms {
    /// `[tile_origin_x, tile_origin_y, tile_slot_f, alpha_lock_f]`
    tile_info: [f32; 4],
    /// `[stamp_x, stamp_y, rx, ry]`
    stamp_pos: [f32; 4],
    /// `[angle_rad, hardness, opacity, density_of_paint]`
    geom: [f32; 4],
    /// `[pigment_strength, blur_strength, grain_strength, paper_scale]`
    fx0: [f32; 4],
    /// `[paper_rot_rad, sub_tip_slice_f, anti_alias_f, is_smear_f]`
    fx1: [f32; 4],
    /// `[has_tip_tex_u, has_paper_tex_u, use_blur_u, mixing_mode_u]`
    flags: [u32; 4],
    /// `[sel_slot_f (-2=none, -1=default, >=0=tile slot), sel_default_f, 0.0, 0.0]`
    sel_info: [f32; 4],
}

fn build_bristle_pickup_wgsl() -> String {
    format!(
        r#"
{PIGMENT_WGSL}

struct TileLookupEntry {{
    tx: i32,
    ty: i32,
    slot: i32,
    _pad: i32,
}};

struct BristleSlot {{
    color_load: vec4<f32>,
    dirty_wet: vec4<f32>,
    state_carry: vec4<f32>,
    fg_meta: vec4<f32>,
}};

struct RawCapsule {{
    p0_p1: vec4<f32>,
    geom: vec4<f32>,
    strand: vec4<f32>,
    motion: vec4<f32>,
}};

struct ResolvedCapsule {{
    p0_p1: vec4<f32>,
    geom: vec4<f32>,
    strand: vec4<f32>,
    motion: vec4<f32>,
    resolved_rgba: vec4<f32>,
    resolved_state: vec4<f32>,
}};

struct PickupUniforms {{
    fg_pigment: vec4<f32>,
    paint0: vec4<f32>,
    paint1: vec4<f32>,
    counts0: vec4<u32>,
    counts1: vec4<u32>,
    extra: vec4<f32>,
}};

@group(0) @binding(0) var<uniform> u: PickupUniforms;
@group(0) @binding(1) var color_pool: texture_2d_array<f32>;
@group(0) @binding(2) var ground_pool: texture_2d_array<f32>;
@group(0) @binding(3) var<storage, read> tile_lookup: array<TileLookupEntry>;
@group(0) @binding(4) var<storage, read> capsules_in: array<RawCapsule>;
@group(0) @binding(5) var<storage, read_write> bristle_load: array<BristleSlot>;
@group(0) @binding(6) var<storage, read_write> capsules_out: array<ResolvedCapsule>;

fn find_tile_slot(tx: i32, ty: i32) -> i32 {{
    let n = u.counts1.x;
    for (var i: u32 = 0u; i < n; i = i + 1u) {{
        let e = tile_lookup[i];
        if (e.tx == tx && e.ty == ty) {{
            return e.slot;
        }}
    }}
    return -1;
}}

fn div_floor_256(v: i32) -> i32 {{
    if (v >= 0) {{ return v / 256; }}
    return -(((-v) + 255) / 256);
}}

fn sample_canvas_doc(px: f32, py: f32) -> vec4<f32> {{
    let ix = i32(floor(px));
    let iy = i32(floor(py));
    let tx = div_floor_256(ix);
    let ty = div_floor_256(iy);
    let slot = find_tile_slot(tx, ty);
    if (slot < 0) {{
        return vec4<f32>(0.0);
    }}
    let lx = clamp(ix - tx * 256, 0, 255);
    let ly = clamp(iy - ty * 256, 0, 255);
    let active_px = textureLoad(color_pool, vec2<i32>(lx, ly), slot, 0);
    if (u.counts0.z == 0u) {{
        return active_px;
    }}
    let ground = textureLoad(ground_pool, vec2<i32>(lx, ly), slot, 0);
    let sa = clamp(active_px.a, 0.0, 1.0);
    let ga = clamp(ground.a, 0.0, 1.0);
    let out_a = sa + ga * (1.0 - sa);
    if (out_a <= 1e-5) {{
        return vec4<f32>(0.0);
    }}
    let rgb = (active_px.rgb * sa + ground.rgb * ga * (1.0 - sa)) / out_a;
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), out_a);
}}

fn sample_canvas_footprint(x: f32, y: f32, radius: f32) -> vec4<f32> {{
    let off = clamp(radius * 0.45, 0.5, 6.0);
    let c0 = sample_canvas_doc(x, y);
    let c1 = sample_canvas_doc(x + off, y);
    let c2 = sample_canvas_doc(x - off, y);
    let c3 = sample_canvas_doc(x, y + off);
    let c4 = sample_canvas_doc(x, y - off);
    let sum_a = c0.a * 2.0 + c1.a + c2.a + c3.a + c4.a;
    if (sum_a <= 1e-4) {{
        return vec4<f32>(0.0);
    }}
    let rgb = (c0.rgb * c0.a * 2.0 + c1.rgb * c1.a + c2.rgb * c2.a + c3.rgb * c3.a + c4.rgb * c4.a) / sum_a;
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(sum_a / 6.0, 0.0, 1.0));
}}

fn mix_paint_color(c1: vec3<f32>, c2: vec3<f32>, t: f32) -> vec3<f32> {{
    let p_str = clamp(u.fg_pigment.w, 0.0, 1.0);
    if (p_str > 0.01) {{
        return mix_pigments_srgb(c1, c2, t, p_str);
    }}
    if (u.counts1.w != 0u) {{
        return mix_oklab_srgb(c1, c2, t);
    }}
    return lin_to_srgb(mix(srgb_to_lin(c1), srgb_to_lin(c2), clamp(t, 0.0, 1.0)));
}}

@compute @workgroup_size(64, 1, 1)
fn cs_update_bristle_load(@builtin(global_invocation_id) gid: vec3<u32>) {{
    let tid = gid.x;
    let is_spatial = (u.counts0.y != 0u);
    if (!is_spatial && tid != 0u) {{
        return;
    }}
    if (tid >= 64u) {{
        return;
    }}

    let cap_count = u.counts0.w;
    let mode = u.counts0.x;
    let amount = clamp(u.paint0.x, 0.0, 1.0);
    let density = clamp(u.paint0.y, 0.0, 1.0);
    let stretch = clamp(u.paint0.z, 0.0, 1.0);
    let wetness = clamp(u.paint0.w, 0.0, 1.0);
    let depletion = clamp(u.paint1.x, 0.0, 1.0);
    let viscosity = clamp(u.paint1.y, 0.0, 1.0);
    let charge_p = clamp(u.paint1.z, 0.0, 1.0);
    let fg = u.fg_pigment.xyz;

    var slot = bristle_load[tid];

    for (var i: u32 = 0u; i < cap_count; i = i + 1u) {{
        let cap = capsules_in[i];
        let b_idx = u32(clamp(cap.strand.x + 0.5, 0.0, 63.0));
        if (is_spatial && b_idx != tid) {{
            continue;
        }}

        let pressure = clamp(cap.geom.z, 0.02, 1.0);
        let ds = max(cap.motion.y, 0.25);
        let r = max(cap.geom.x, cap.geom.y);
        let canvas = sample_canvas_footprint(cap.p0_p1.x, cap.p0_p1.y, r);

        var cur_rgb = slot.color_load.rgb;
        var cur_load = clamp(slot.color_load.w, 0.0, 1.0);
        var carry_a = clamp(slot.state_carry.x, 0.0, 1.0);
        var has_canvas = slot.state_carry.y;

        // Pickup strength scaled by mixing mode, step distance, wetness, pressure, and canvas alpha.
        // Simultaneously feed fresh paint from the loaded belly according to amount_of_paint * cur_load
        // (except in pure Smear mode) so long strokes over wet ground converge to a rich physical mix
        // instead of decaying 100% into the canvas color.
        let step_scale = clamp(ds / 18.0, 0.14, 1.0);
        if (canvas.a > 0.015) {{
            var pickup_rate = 0.0;
            if (mode == 2u) {{
                // Smear: strong immediate canvas pickup, zero fresh fg
                pickup_rate = clamp(0.45 + wetness * 0.45 + (1.0 - stretch) * 0.25, 0.2, 0.92);
                if (has_canvas < 0.5) {{
                    cur_rgb = canvas.rgb;
                    has_canvas = 1.0;
                }} else {{
                    cur_rgb = mix_paint_color(cur_rgb, canvas.rgb, pickup_rate * canvas.a * step_scale);
                }}
                carry_a = max(carry_a, canvas.a * (0.65 + 0.35 * stretch));
            }} else if (mode == 1u) {{
                // Running Color: fluid high-pickup wet bleeding
                pickup_rate = clamp((wetness * 0.65 + (1.0 - amount) * 0.45) * (0.45 + 0.55 * pressure), 0.1, 0.88);
                cur_rgb = mix_paint_color(cur_rgb, canvas.rgb, pickup_rate * canvas.a * step_scale * 0.82);
                carry_a = max(carry_a, canvas.a * (0.5 + 0.45 * stretch));
                has_canvas = 1.0;
            }} else if (mode == 3u) {{
                // Impasto Mix: viscous heavy-body oil swirl
                pickup_rate = clamp((wetness * 0.52 + (1.0 - amount) * 0.38) * (1.0 - viscosity * 0.28) * (0.4 + 0.6 * pressure), 0.08, 0.82);
                cur_rgb = mix_paint_color(cur_rgb, canvas.rgb, pickup_rate * canvas.a * step_scale * 0.80);
                carry_a = max(carry_a, canvas.a * (0.55 + 0.4 * stretch));
                has_canvas = 1.0;
            }} else {{
                // Blend: balanced painterly mixing
                pickup_rate = clamp((wetness * 0.48 + (1.0 - amount) * 0.42) * (0.45 + 0.55 * pressure), 0.05, 0.80);
                cur_rgb = mix_paint_color(cur_rgb, canvas.rgb, pickup_rate * canvas.a * step_scale * 0.80);
                carry_a = max(carry_a, canvas.a * (0.45 + 0.45 * stretch));
                has_canvas = 1.0;
            }}
            // Fresh pigment recharge from the loaded brush belly during wet mixing
            if (mode != 2u && cur_load > 0.02 && amount > 0.01) {{
                let fg_feed = clamp(amount * cur_load * step_scale * 0.88, 0.0, 0.55);
                cur_rgb = mix_paint_color(cur_rgb, fg, fg_feed);
            }}
        }} else {{
            // Over empty canvas: carry decays smoothly according to color_stretch
            let decay = clamp(ds / max(18.0 + stretch * 180.0, 12.0), 0.005, 0.35);
            carry_a = max(0.0, carry_a * (1.0 - decay));
            // Loaded brushes slowly pull back toward fresh fg paint along empty strokes if amount is high
            if (mode != 2u && cur_load > 0.08 && amount > 0.2) {{
                let recharge = clamp(amount * cur_load * step_scale * 0.06, 0.0, 0.08);
                cur_rgb = mix_paint_color(cur_rgb, fg, recharge);
            }}
        }}

        // Paint load depletion along stroke distance (reduced by chargePerPressure when pressing hard!)
        let dep_step = ds * depletion * 0.0018 * (1.0 - charge_p * pressure * 0.45);
        cur_load = max(0.0, cur_load - dep_step);

        // Compute effective deposit opacity for this capsule
        var dep_a = cap.geom.w * density;
        if (mode == 2u) {{
            // Smear deposits only carried canvas pigment!
            dep_a = dep_a * clamp(carry_a * (0.55 + 0.45 * stretch), 0.0, 1.0);
        }} else {{
            let load_vis = clamp(0.12 + cur_load * 0.88 + carry_a * 0.42, 0.0, 1.0);
            dep_a = dep_a * load_vis * clamp(0.25 + amount * 0.75 + carry_a * 0.45, 0.0, 1.0);
        }}

        slot.color_load = vec4<f32>(cur_rgb, cur_load);
        slot.dirty_wet = vec4<f32>(cur_rgb, wetness);
        slot.state_carry = vec4<f32>(carry_a, has_canvas, fg.r, fg.g);
        slot.fg_meta.x = fg.b;
        slot.fg_meta.w = 1.0;

        var out_cap: ResolvedCapsule;
        out_cap.p0_p1 = cap.p0_p1;
        out_cap.geom = cap.geom;
        out_cap.strand = cap.strand;
        out_cap.motion = cap.motion;
        out_cap.resolved_rgba = vec4<f32>(cur_rgb, clamp(dep_a, 0.0, 1.0));
        out_cap.resolved_state = vec4<f32>(wetness, cur_load, u.fg_pigment.w, u.extra.x);
        capsules_out[i] = out_cap;
    }}

    bristle_load[tid] = slot;
}}
"#
    )
}

fn build_natural_paint_raster_wgsl() -> String {
    format!(
        r#"
{PIGMENT_WGSL}

struct ResolvedCapsule {{
    p0_p1: vec4<f32>,
    geom: vec4<f32>,
    strand: vec4<f32>,
    motion: vec4<f32>,
    resolved_rgba: vec4<f32>,
    resolved_state: vec4<f32>,
}};

struct RasterTileUniforms {{
    tile_info: vec4<f32>,
    surface0: vec4<f32>,
    surface1: vec4<f32>,
    impasto0: vec4<f32>,
    flags0: vec4<u32>,
    flags1: vec4<u32>,
    extra: vec4<f32>,
    sel_info: vec4<f32>,
}};

@group(0) @binding(0) var<uniform> u: RasterTileUniforms;
@group(0) @binding(1) var color_pool: texture_2d_array<f32>;
@group(0) @binding(2) var height_pool: texture_2d_array<f32>;
@group(0) @binding(3) var surface_tex: texture_2d<f32>;
@group(0) @binding(4) var dual_surface_tex: texture_2d<f32>;
@group(0) @binding(5) var tip_array: texture_2d_array<f32>;
@group(0) @binding(6) var<storage, read> capsules: array<ResolvedCapsule>;
@group(0) @binding(7) var dst_color: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var dst_height: texture_storage_2d<r32float, write>;
@group(0) @binding(9) var sel_mask_atlas: texture_2d_array<f32>;

fn sample_surface_height(doc_px: vec2<f32>, stroke_dist: f32, tangent_ang: f32) -> f32 {{
    if (u.flags1.x == 0u) {{
        return 0.5;
    }}
    let dims = vec2<f32>(textureDimensions(surface_tex, 0));
    let scale = max(u.surface1.x, 0.05);
    let rot = u.surface1.y;
    let mode = u.flags0.x;

    var p = doc_px;
    if (mode == 1u) {{
        // StrokeAligned: rotate world coordinates into stroke tangent frame
        let ca = cos(-tangent_ang);
        let sa = sin(-tangent_ang);
        p = vec2<f32>(doc_px.x * ca - doc_px.y * sa, doc_px.x * sa + doc_px.y * ca);
    }} else if (mode == 2u) {{
        // BrushScale: scale paper tooth inversely with brush size
        let bs = clamp(u.surface1.w / 48.0, 0.35, 3.5);
        p = doc_px / bs;
    }} else if (mode == 3u) {{
        // OrganicDrift: gentle drift along stroke length to eliminate repetitive tiling
        p = doc_px + vec2<f32>(stroke_dist * 0.13, stroke_dist * 0.07);
    }}

    let c = cos(rot);
    let s = sin(rot);
    let rp = vec2<f32>(p.x * c - p.y * s, p.x * s + p.y * c) / scale;
    let uv = fract(rp / max(dims, vec2<f32>(1.0)));
    let tc = vec2<i32>(clamp(uv * dims, vec2<f32>(0.0), dims - vec2<f32>(1.0)));
    var h = textureLoad(surface_tex, tc, 0).r;

    if (u.flags1.y != 0u && u.surface1.z > 0.005) {{
        let d2 = vec2<f32>(textureDimensions(dual_surface_tex, 0));
        let uv2 = fract((rp * 1.73) / max(d2, vec2<f32>(1.0)));
        let tc2 = vec2<i32>(clamp(uv2 * d2, vec2<f32>(0.0), d2 - vec2<f32>(1.0)));
        let h2 = textureLoad(dual_surface_tex, tc2, 0).r;
        h = mix(h, h2, clamp(u.surface1.z, 0.0, 1.0));
    }}
    return clamp(h, 0.0, 1.0);
}}

@compute @workgroup_size(16, 16, 1)
fn cs_raster_natural_paint(@builtin(global_invocation_id) gid: vec3<u32>) {{
    if (gid.x >= 256u || gid.y >= 256u) {{
        return;
    }}
    let lp = vec2<i32>(i32(gid.x), i32(gid.y));
    let slot = i32(u.tile_info.z + 0.5);
    var cur_col = textureLoad(color_pool, lp, slot, 0);
    var cur_h = max(textureLoad(height_pool, lp, slot, 0).r, 0.0);

    let cap_count = u32(u.tile_info.w + 0.5);
    var sel_a = 1.0;
    let sel_slot = i32(round(u.sel_info.x));
    if (sel_slot >= 0) {{
        sel_a = textureLoad(sel_mask_atlas, lp, sel_slot, 0).r;
    }} else if (sel_slot == -1) {{
        sel_a = u.sel_info.y;
    }}
    if (cap_count == 0u || sel_a <= 0.001) {{
        textureStore(dst_color, lp, cur_col);
        textureStore(dst_height, lp, vec4<f32>(cur_h, 0.0, 0.0, 0.0));
        return;
    }}

    let doc_pos = vec2<f32>(u.tile_info.x + f32(gid.x) + 0.5, u.tile_info.y + f32(gid.y) + 0.5);
    let dry_brush = clamp(u.surface0.x, 0.0, 1.0);
    let granulation = clamp(u.surface0.y, 0.0, 1.0);
    let pen_curve = clamp(u.surface0.z, 0.25, 3.0);
    let grain_strength = clamp(u.surface0.w, 0.0, 1.0);

    let impasto_enabled = (u.flags0.y != 0u);
    let impasto_depth = clamp(u.impasto0.x, 0.0, 2.5);
    let bristle_relief = clamp(u.impasto0.y, 0.0, 1.5);
    let edge_ridge = clamp(u.impasto0.z, 0.0, 1.5);
    let hardness = clamp(u.impasto0.w, 0.0, 1.0);
    let alpha_lock = (u.flags0.z != 0u);
    let base_alpha_lock = cur_col.a;
    let use_blur = (u.flags1.w != 0u) && (u.extra.x > 0.01);
    let blur_str = clamp(u.extra.x, 0.0, 1.0);
    let pigment_str = clamp(u.extra.y, 0.0, 1.0);

    // Precompute 3x3 blurred neighborhood once if CSP useBlur is active
    var blur_col = cur_col;
    if (use_blur) {{
        var sum_rgb = vec3<f32>(0.0);
        var sum_a = 0.0;
        for (var oy: i32 = -1; oy <= 1; oy = oy + 1) {{
            for (var ox: i32 = -1; ox <= 1; ox = ox + 1) {{
                let sp = clamp(lp + vec2<i32>(ox * 2, oy * 2), vec2<i32>(0), vec2<i32>(255));
                let c = textureLoad(color_pool, sp, slot, 0);
                sum_rgb = sum_rgb + c.rgb * c.a;
                sum_a = sum_a + c.a;
            }}
        }}
        if (sum_a > 1e-4) {{
            blur_col = vec4<f32>(sum_rgb / sum_a, sum_a / 9.0);
        }}
    }}

    for (var i: u32 = 0u; i < cap_count; i = i + 1u) {{
        let cap = capsules[i];
        let a = cap.p0_p1.xy;
        let b = cap.p0_p1.zw;
        let r_max = max(cap.geom.x, cap.geom.y) + 1.5;

        // Fast AABB reject per capsule
        if (doc_pos.x < min(a.x, b.x) - r_max || doc_pos.x > max(a.x, b.x) + r_max ||
            doc_pos.y < min(a.y, b.y) - r_max || doc_pos.y > max(a.y, b.y) + r_max) {{
            continue;
        }}

        let ab = b - a;
        let ab2 = dot(ab, ab);
        var t = 0.0;
        if (ab2 > 1e-5) {{
            t = clamp(dot(doc_pos - a, ab) / ab2, 0.0, 1.0);
        }}
        let closest = a + ab * t;
        let d = length(doc_pos - closest);
        let r = max(mix(cap.geom.x, cap.geom.y, t), 0.5);
        if (d >= r) {{
            continue;
        }}

        let lat = d / r; // 0 at strand core, 1 at outer edge
        let soft_edge = mix(0.55, 0.14, hardness);
        var cov = 1.0 - smoothstep(max(0.0, 1.0 - soft_edge), 1.0, lat);

        let flags_bits = u32(cap.strand.w + 0.5);
        let is_underbed = ((flags_bits & 1u) != 0u);
        let is_hybrid = ((flags_bits & 2u) != 0u);
        let is_knife = ((flags_bits & 4u) != 0u);

        // BristleHybrid mode: modulate hybrid stamp capsule by brush tip texture
        if (is_hybrid && u.flags1.z != 0u) {{
            let ang = cap.motion.w;
            let ca = cos(-ang);
            let sa = sin(-ang);
            let rel = (doc_pos - a) / max(r, 1.0);
            let rot_rel = vec2<f32>(rel.x * ca - rel.y * sa, rel.x * sa + rel.y * ca);
            let tip_uv = rot_rel * 0.5 + vec2<f32>(0.5);
            if (tip_uv.x < 0.0 || tip_uv.x > 1.0 || tip_uv.y < 0.0 || tip_uv.y > 1.0) {{
                continue;
            }}
            let tdims = vec2<f32>(textureDimensions(tip_array, 0));
            let tcoord = vec2<i32>(clamp(tip_uv * tdims, vec2<f32>(0.0), tdims - vec2<f32>(1.0)));
            let tip_a = textureLoad(tip_array, tcoord, 0, 0).a;
            cov = cov * tip_a;
        }}

        if (cov <= 1e-4) {{
            continue;
        }}

        // Surface heightfield evaluation for dry-brush valley skipping, paper grain & granulation
        let pressure = clamp(cap.geom.z, 0.02, 1.0);
        let load = clamp(cap.resolved_state.y, 0.0, 1.0);
        var surf_h = 0.5;
        if (dry_brush > 0.005 || granulation > 0.005 || grain_strength > 0.005) {{
            surf_h = sample_surface_height(doc_pos, cap.motion.x, cap.motion.w);
        }}

        if (dry_brush > 0.005) {{
            // High pressure + heavy load penetrates deeper into valleys; light/dry brush catches peaks only!
            let penetration = clamp(pow(pressure, pen_curve) * (0.30 + 0.70 * load), 0.0, 1.0);
            let valley_thr = clamp(dry_brush * (1.0 - penetration * 0.72), 0.0, 0.96);
            let contact = smoothstep(valley_thr - 0.08, valley_thr + 0.14, surf_h);
            cov = cov * contact;
            if (cov <= 1e-4) {{
                continue;
            }}
        }}

        if (grain_strength > 0.005) {{
            let tooth = mix(1.0, clamp(0.18 + surf_h * 0.95, 0.0, 1.0), grain_strength);
            cov = cov * tooth;
        }}
        cov = cov * sel_a;

        var paint_rgb = cap.resolved_rgba.rgb;
        var dep_a = clamp(cap.resolved_rgba.a * cov, 0.0, 1.0);

        if (granulation > 0.005) {{
            // Watercolor pigment settles & concentrates inside paper valleys (low surf_h)
            let valley = 1.0 - surf_h;
            let gran_boost = clamp(1.0 + granulation * (valley * 1.55 - 0.42), 0.22, 1.85);
            dep_a = clamp(dep_a * gran_boost, 0.0, 1.0);
            // Slight flocculation darkening in deepest pockets
            paint_rgb = clamp(paint_rgb * (1.0 - granulation * valley * 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
        }}

        // Optional GPU blur mixing pass (CSP useBlur)
        if (use_blur && dep_a > 1e-4) {{
            let bf = clamp(blur_str * cov * 0.55, 0.0, 0.85);
            cur_col = mix(cur_col, blur_col, bf);
        }}

        if (dep_a > 1e-4) {{
            let next_col = composite_pigment_over(cur_col, vec4<f32>(paint_rgb, dep_a), pigment_str);
            if (alpha_lock) {{
                cur_col = vec4<f32>(next_col.rgb, base_alpha_lock);
            }} else {{
                cur_col = next_col;
            }}
        }}

        // Persistent 3D Impasto Heightfield Accumulation in the EXACT same compute pass!
        if (impasto_enabled && impasto_depth > 0.005) {{
            let edge_w = cap.strand.y;
            let groove_s = cap.strand.z;
            // Macro arched cross-section across brush width (tallest at center, sloped flanks) + crisp bristle grooves + outer bead
            let macro_arch = clamp(1.0 - edge_w * edge_w * 0.82, 0.14, 1.0);
            let crown = (1.0 - lat * lat) * (0.55 + 0.45 * bristle_relief * groove_s);
            let trough = smoothstep(0.55, 0.92, lat) * (1.0 - smoothstep(0.92, 1.0, lat)) * bristle_relief * 0.22;
            let ridge_bump = edge_w * edge_ridge * smoothstep(0.35, 0.88, lat) * 0.35;
            let knife_flat = select(1.0, 0.65 + ridge_bump * 1.4, is_knife);
            let underbed_scale = select(1.0, 0.55, is_underbed);
            let target_h = max(
                0.0,
                (crown * macro_arch - trough * 0.55 + ridge_bump)
                    * knife_flat
                    * impasto_depth
                    * 2.4
                    * (0.30 + 0.70 * load)
                    * (0.45 + 0.55 * pressure),
            );

            let mode = u.flags0.w;
            if (mode == 2u) {{
                // Smear plows & slightly softens existing wet impasto ridges
                cur_h = mix(cur_h, max(cur_h * 0.88, target_h * 0.55), cov * 0.45);
            }} else {{
                let max_h = 3.0 * impasto_depth;
                let blend_h = clamp(cov * underbed_scale * 0.42, 0.0, 0.72);
                // Smoothly sculpt toward the arched target height (preserving sloped flanks without mesa clipping)
                let sculpted = mix(cur_h, max(cur_h, target_h), blend_h);
                cur_h = clamp(sculpted + target_h * cov * underbed_scale * 0.025, 0.0, max_h);
            }}
        }}
    }}

    if (u.extra.z < 0.5) {{
        cur_col.a = select(0.0, 1.0, cur_col.a >= 0.5);
    }}
    textureStore(dst_color, lp, cur_col);
    textureStore(dst_height, lp, vec4<f32>(cur_h, 0.0, 0.0, 0.0));
}}
"#
    )
}

fn build_color_mix_pickup_wgsl() -> String {
    format!(
        r#"
{PIGMENT_WGSL}

struct TileLookupEntry {{
    tx: i32,
    ty: i32,
    slot: i32,
    _pad: i32,
}};

struct SpatialTipCell {{
    rgba: vec4<f32>,
    state: vec4<f32>,
}};

struct ColorMixPickupUniforms {{
    stamp_pos: vec4<f32>,
    params0: vec4<f32>,
    fg_pigment: vec4<f32>,
    params1: vec4<f32>,
    flags0: vec4<u32>,
    flags1: vec4<u32>,
}};

@group(0) @binding(0) var<uniform> u: ColorMixPickupUniforms;
@group(0) @binding(1) var color_pool: texture_2d_array<f32>;
@group(0) @binding(2) var ground_pool: texture_2d_array<f32>;
@group(0) @binding(3) var<storage, read> tile_lookup: array<TileLookupEntry>;
@group(0) @binding(4) var<storage, read_write> tip_cells: array<SpatialTipCell>;

fn find_tile_slot(tx: i32, ty: i32) -> i32 {{
    let n = u.flags0.z;
    for (var i: u32 = 0u; i < n; i = i + 1u) {{
        let e = tile_lookup[i];
        if (e.tx == tx && e.ty == ty) {{
            return e.slot;
        }}
    }}
    return -1;
}}

fn div_floor_256(v: i32) -> i32 {{
    if (v >= 0) {{ return v / 256; }}
    return -(((-v) + 255) / 256);
}}

fn sample_canvas_doc(px: f32, py: f32) -> vec4<f32> {{
    let ix = i32(floor(px));
    let iy = i32(floor(py));
    let tx = div_floor_256(ix);
    let ty = div_floor_256(iy);
    let slot = find_tile_slot(tx, ty);
    if (slot < 0) {{
        return vec4<f32>(0.0);
    }}
    let lx = clamp(ix - tx * 256, 0, 255);
    let ly = clamp(iy - ty * 256, 0, 255);
    let active_px = textureLoad(color_pool, vec2<i32>(lx, ly), slot, 0);
    if (u.flags0.y == 0u) {{
        return active_px;
    }}
    let ground = textureLoad(ground_pool, vec2<i32>(lx, ly), slot, 0);
    let sa = clamp(active_px.a, 0.0, 1.0);
    let ga = clamp(ground.a, 0.0, 1.0);
    let out_a = sa + ga * (1.0 - sa);
    if (out_a <= 1e-5) {{
        return vec4<f32>(0.0);
    }}
    let rgb = (active_px.rgb * sa + ground.rgb * ga * (1.0 - sa)) / out_a;
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), out_a);
}}

@compute @workgroup_size(16, 16, 1)
fn cs_color_mix_pickup(@builtin(global_invocation_id) gid: vec3<u32>) {{
    if (gid.x >= 16u || gid.y >= 16u) {{
        return;
    }}
    let idx = gid.y * 16u + gid.x;
    let u_norm = (f32(gid.x) + 0.5) / 16.0 * 2.0 - 1.0;
    let v_norm = (f32(gid.y) + 0.5) / 16.0 * 2.0 - 1.0;

    let ang = u.params0.x;
    let ca = cos(ang);
    let sa = sin(ang);
    let lx = u_norm * u.stamp_pos.z;
    let ly = v_norm * u.stamp_pos.w;
    let wx = u.stamp_pos.x + lx * ca - ly * sa;
    let wy = u.stamp_pos.y + lx * sa + ly * ca;

    let canvas = sample_canvas_doc(wx, wy);
    let mode = u.flags0.x;
    let amount = clamp(u.params0.y, 0.0, 1.0);
    let stretch = clamp(u.params0.w, 0.0, 1.0);
    let fg = u.fg_pigment.xyz;
    let p_str = clamp(u.fg_pigment.w, 0.0, 1.0);
    let wetness = clamp(u.params1.x, 0.0, 1.0);
    let pressure = clamp(u.params1.z, 0.02, 1.0);

    var cell = tip_cells[idx];
    var cur_rgb = cell.rgba.rgb;
    var cur_a = cell.rgba.a;
    var has_p = cell.state.x;

    if (canvas.a > 0.015) {{
        let pick = select(
            clamp((1.0 - amount) * 0.55 + wetness * 0.35, 0.08, 0.85),
            clamp(0.55 + (1.0 - stretch) * 0.35, 0.25, 0.92),
            mode == 2u
        );
        if (has_p < 0.5 && mode == 2u) {{
            cur_rgb = canvas.rgb;
        }} else if (p_str > 0.01) {{
            cur_rgb = mix_pigments_srgb(cur_rgb, canvas.rgb, pick * canvas.a, p_str);
        }} else if (u.flags1.x != 0u) {{
            cur_rgb = mix_oklab_srgb(cur_rgb, canvas.rgb, pick * canvas.a);
        }} else {{
            cur_rgb = lin_to_srgb(mix(srgb_to_lin(cur_rgb), srgb_to_lin(canvas.rgb), pick * canvas.a));
        }}
        cur_a = max(cur_a, canvas.a * (0.45 + 0.55 * stretch));
        has_p = 1.0;
    }} else {{
        cur_a = cur_a * clamp(0.6 + 0.38 * stretch, 0.0, 0.98);
    }}

    // Blend in fresh foreground paint according to amountOfPaint (zero for pure Smear!)
    if (mode != 2u && amount > 0.005) {{
        let fresh_w = clamp(amount * (0.28 + 0.45 * pressure), 0.0, 0.95);
        if (p_str > 0.01) {{
            cur_rgb = mix_pigments_srgb(cur_rgb, fg, fresh_w, p_str);
        }} else if (u.flags1.x != 0u) {{
            cur_rgb = mix_oklab_srgb(cur_rgb, fg, fresh_w);
        }} else {{
            cur_rgb = lin_to_srgb(mix(srgb_to_lin(cur_rgb), srgb_to_lin(fg), fresh_w));
        }}
        cur_a = max(cur_a, amount);
    }}

    cell.rgba = vec4<f32>(cur_rgb, clamp(cur_a, 0.0, 1.0));
    cell.state.x = has_p;
    tip_cells[idx] = cell;
}}
"#
    )
}

fn build_color_mix_stamp_wgsl() -> String {
    format!(
        r#"
{PIGMENT_WGSL}

struct SpatialTipCell {{
    rgba: vec4<f32>,
    state: vec4<f32>,
}};

struct ColorMixTileUniforms {{
    tile_info: vec4<f32>,
    stamp_pos: vec4<f32>,
    geom: vec4<f32>,
    fx0: vec4<f32>,
    fx1: vec4<f32>,
    flags: vec4<u32>,
    sel_info: vec4<f32>,
}};

@group(0) @binding(0) var<uniform> u: ColorMixTileUniforms;
@group(0) @binding(1) var color_pool: texture_2d_array<f32>;
@group(0) @binding(2) var tip_array: texture_2d_array<f32>;
@group(0) @binding(3) var paper_tex: texture_2d<f32>;
@group(0) @binding(4) var<storage, read> tip_cells: array<SpatialTipCell>;
@group(0) @binding(5) var dst_color: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var sel_mask_atlas: texture_2d_array<f32>;

fn sample_tip_grid_bilinear(uv: vec2<f32>) -> vec4<f32> {{
    let gx = clamp(uv.x * 16.0 - 0.5, 0.0, 15.0);
    let gy = clamp(uv.y * 16.0 - 0.5, 0.0, 15.0);
    let x0 = u32(floor(gx));
    let y0 = u32(floor(gy));
    let x1 = min(x0 + 1u, 15u);
    let y1 = min(y0 + 1u, 15u);
    let fx = gx - f32(x0);
    let fy = gy - f32(y0);
    let c00 = tip_cells[y0 * 16u + x0].rgba;
    let c10 = tip_cells[y0 * 16u + x1].rgba;
    let c01 = tip_cells[y1 * 16u + x0].rgba;
    let c11 = tip_cells[y1 * 16u + x1].rgba;
    let a = mix(c00, c10, fx);
    let b = mix(c01, c11, fx);
    return mix(a, b, fy);
}}

@compute @workgroup_size(16, 16, 1)
fn cs_color_mix_stamp(@builtin(global_invocation_id) gid: vec3<u32>) {{
    if (gid.x >= 256u || gid.y >= 256u) {{
        return;
    }}
    let lp = vec2<i32>(i32(gid.x), i32(gid.y));
    let slot = i32(u.tile_info.z + 0.5);
    var cur_col = textureLoad(color_pool, lp, slot, 0);

    var sel_a = 1.0;
    let sel_slot = i32(round(u.sel_info.x));
    if (sel_slot >= 0) {{
        sel_a = textureLoad(sel_mask_atlas, lp, sel_slot, 0).r;
    }} else if (sel_slot == -1) {{
        sel_a = u.sel_info.y;
    }}
    if (sel_a <= 0.001) {{
        textureStore(dst_color, lp, cur_col);
        return;
    }}

    let doc_pos = vec2<f32>(u.tile_info.x + f32(gid.x) + 0.5, u.tile_info.y + f32(gid.y) + 0.5);
    let rel = doc_pos - u.stamp_pos.xy;
    let ang = u.geom.x;
    let ca = cos(-ang);
    let sa = sin(-ang);
    let local = vec2<f32>(rel.x * ca - rel.y * sa, rel.x * sa + rel.y * ca);
    let norm = vec2<f32>(local.x / max(u.stamp_pos.z, 0.5), local.y / max(u.stamp_pos.w, 0.5));
    let dist = length(norm);
    if (dist >= 1.0) {{
        textureStore(dst_color, lp, cur_col);
        return;
    }}

    let tip_uv = norm * 0.5 + vec2<f32>(0.5);
    var mask_a = 1.0;
    if (u.flags.x != 0u) {{
        let tdims = vec2<f32>(textureDimensions(tip_array, 0));
        let tc = vec2<i32>(clamp(tip_uv * tdims, vec2<f32>(0.0), tdims - vec2<f32>(1.0)));
        mask_a = textureLoad(tip_array, tc, i32(u.fx1.y + 0.5), 0).a;
    }} else {{
        let hardness = clamp(u.geom.y, 0.0, 1.0);
        let inner = hardness * 0.88;
        mask_a = 1.0 - smoothstep(inner, 1.0, dist);
    }}

    if (u.flags.y != 0u && u.fx0.z > 0.005) {{
        let pdims = vec2<f32>(textureDimensions(paper_tex, 0));
        let sc = max(u.fx0.w, 0.05);
        let rc = cos(u.fx1.x);
        let rs = sin(u.fx1.x);
        let rp = vec2<f32>(doc_pos.x * rc - doc_pos.y * rs, doc_pos.x * rs + doc_pos.y * rc) / sc;
        let puv = fract(rp / max(pdims, vec2<f32>(1.0)));
        let ptc = vec2<i32>(clamp(puv * pdims, vec2<f32>(0.0), pdims - vec2<f32>(1.0)));
        let g = textureLoad(paper_tex, ptc, 0).r;
        mask_a = mask_a * mix(1.0, g, clamp(u.fx0.z, 0.0, 1.0));
    }}

    mask_a = mask_a * sel_a;
    if (mask_a <= 1e-4) {{
        textureStore(dst_color, lp, cur_col);
        return;
    }}

    // Optional CSP useBlur local kernel softening
    if (u.flags.z != 0u && u.fx0.y > 0.01) {{
        let rad = i32(clamp(1.0 + u.fx0.y * 3.0, 1.0, 4.0));
        var s_rgb = vec3<f32>(0.0);
        var s_a = 0.0;
        for (var oy: i32 = -1; oy <= 1; oy = oy + 1) {{
            for (var ox: i32 = -1; ox <= 1; ox = ox + 1) {{
                let sp = clamp(lp + vec2<i32>(ox * rad, oy * rad), vec2<i32>(0), vec2<i32>(255));
                let c = textureLoad(color_pool, sp, slot, 0);
                s_rgb = s_rgb + c.rgb * c.a;
                s_a = s_a + c.a;
            }}
        }}
        if (s_a > 1e-4) {{
            let blurred = vec4<f32>(s_rgb / s_a, s_a / 9.0);
            let bf = clamp(u.fx0.y * mask_a * u.geom.z * 0.65, 0.0, 0.88);
            cur_col = mix(cur_col, blurred, bf);
        }}
    }}

    let mixed = sample_tip_grid_bilinear(tip_uv);
    let dep_a = clamp(mask_a * u.geom.z * u.geom.w * mixed.a, 0.0, 1.0);
    if (dep_a > 1e-4) {{
        let alpha_lock = (u.tile_info.w > 0.5);
        let old_a = cur_col.a;
        let next = composite_pigment_over(cur_col, vec4<f32>(mixed.rgb, dep_a), clamp(u.fx0.x, 0.0, 1.0));
        cur_col = select(next, vec4<f32>(next.rgb, old_a), alpha_lock);
    }}

    textureStore(dst_color, lp, cur_col);
}}
"#
    )
}

/// Complete GPU Compute Natural Paint & Color Mixing Engine (`GpuNaturalPaintEngine`).
pub struct GpuNaturalPaintEngine {
    pub pools: NaturalPaintTilePools,
    pub dirty_bank: DirtyBrushGpuBank,

    // Pass 1: Bristle GPU pickup & load update
    pickup_bgl: wgpu::BindGroupLayout,
    pickup_pipe: wgpu::ComputePipeline,
    pickup_uniform_buf: wgpu::Buffer,
    tile_lookup_buf: wgpu::Buffer,
    caps_in_buf: wgpu::Buffer,
    caps_in_cap: usize,
    caps_out_buf: wgpu::Buffer,
    caps_out_cap: usize,

    // Pass 2: Natural paint multi-bristle capsule + impasto compute rasterizer
    raster_bgl: wgpu::BindGroupLayout,
    raster_pipe: wgpu::ComputePipeline,
    raster_uniform_buf: wgpu::Buffer,

    // Pass 3: Standard CSP Color-Mixing 16×16 SpatialTipMixer pickup + stamp compute
    cmix_pickup_bgl: wgpu::BindGroupLayout,
    cmix_pickup_pipe: wgpu::ComputePipeline,
    cmix_pickup_uniform_buf: wgpu::Buffer,
    cmix_stamp_bgl: wgpu::BindGroupLayout,
    cmix_stamp_pipe: wgpu::ComputePipeline,
    cmix_stamp_uniform_buf: wgpu::Buffer,
    _dummy_sel_tex: wgpu::Texture,
    dummy_sel_view: wgpu::TextureView,

    // Active stroke metadata
    active_preset_key: String,
    active_doc_id: String,
    active_layer_id: String,
    active: bool,
    active_has_impasto: bool,
    pub total_compute_dispatches: u64,
}

impl GpuNaturalPaintEngine {
    pub fn new(device: &wgpu::Device) -> Self {
        let pools = NaturalPaintTilePools::new(device, 64);
        let dirty_bank = DirtyBrushGpuBank::new();

        // 1. Bristle pickup compute pipeline
        let pickup_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-np-pickup-bgl"),
            entries: &[
                uniform_compute_entry(0),
                tex_array_compute_entry(1),
                tex_array_compute_entry(2),
                storage_compute_entry(3, true),
                storage_compute_entry(4, true),
                storage_compute_entry(5, false),
                storage_compute_entry(6, false),
            ],
        });
        let pickup_src = build_bristle_pickup_wgsl();
        let pickup_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-np-pickup-wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(pickup_src)),
        });
        let pickup_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-np-pickup-pl"),
            bind_group_layouts: &[Some(&pickup_bgl)],
            immediate_size: 0,
        });
        let pickup_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ink-np-pickup-pipe"),
            layout: Some(&pickup_pl),
            module: &pickup_shader,
            entry_point: Some("cs_update_bristle_load"),
            compilation_options: Default::default(),
            cache: None,
        });

        let pickup_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-pickup-uniforms"),
            size: std::mem::size_of::<PickupUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tile_lookup_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-tile-lookup"),
            size: (MAX_LOOKUP_TILES * std::mem::size_of::<TileLookupEntry>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let init_caps = 1024usize;
        let caps_in_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-caps-in"),
            size: (init_caps * std::mem::size_of::<GpuBristleCapsule>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let caps_out_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-caps-out"),
            size: (init_caps * std::mem::size_of::<GpuResolvedCapsule>()) as u64,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        // 2. Natural paint capsule + impasto compute rasterizer
        let raster_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-np-raster-bgl"),
            entries: &[
                uniform_compute_entry(0),
                tex_array_compute_entry(1),
                tex_array_compute_entry(2),
                tex_2d_compute_entry(3),
                tex_2d_compute_entry(4),
                tex_array_compute_entry(5),
                storage_compute_entry(6, true),
                storage_tex_compute_entry(7, wgpu::TextureFormat::Rgba16Float),
                storage_tex_compute_entry(8, wgpu::TextureFormat::R32Float),
                tex_array_compute_entry(9),
            ],
        });
        let raster_src = build_natural_paint_raster_wgsl();
        let raster_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-np-raster-wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(raster_src)),
        });
        let raster_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-np-raster-pl"),
            bind_group_layouts: &[Some(&raster_bgl)],
            immediate_size: 0,
        });
        let raster_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ink-np-raster-pipe"),
            layout: Some(&raster_pl),
            module: &raster_shader,
            entry_point: Some("cs_raster_natural_paint"),
            compilation_options: Default::default(),
            cache: None,
        });
        let raster_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-raster-uniforms"),
            size: std::mem::size_of::<RasterTileUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // 3. Standard CSP Color-Mixing 16×16 SpatialTipMixer compute pipelines
        let cmix_pickup_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-np-cmix-pickup-bgl"),
            entries: &[
                uniform_compute_entry(0),
                tex_array_compute_entry(1),
                tex_array_compute_entry(2),
                storage_compute_entry(3, true),
                storage_compute_entry(4, false),
            ],
        });
        let cmix_pickup_src = build_color_mix_pickup_wgsl();
        let cmix_pickup_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-np-cmix-pickup-wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(cmix_pickup_src)),
        });
        let cmix_pickup_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-np-cmix-pickup-pl"),
            bind_group_layouts: &[Some(&cmix_pickup_bgl)],
            immediate_size: 0,
        });
        let cmix_pickup_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ink-np-cmix-pickup-pipe"),
            layout: Some(&cmix_pickup_pl),
            module: &cmix_pickup_shader,
            entry_point: Some("cs_color_mix_pickup"),
            compilation_options: Default::default(),
            cache: None,
        });
        let cmix_pickup_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-cmix-pickup-uniforms"),
            size: std::mem::size_of::<ColorMixPickupUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let cmix_stamp_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-np-cmix-stamp-bgl"),
            entries: &[
                uniform_compute_entry(0),
                tex_array_compute_entry(1),
                tex_array_compute_entry(2),
                tex_2d_compute_entry(3),
                storage_compute_entry(4, true),
                storage_tex_compute_entry(5, wgpu::TextureFormat::Rgba16Float),
                tex_array_compute_entry(6),
            ],
        });
        let cmix_stamp_src = build_color_mix_stamp_wgsl();
        let cmix_stamp_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-np-cmix-stamp-wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(cmix_stamp_src)),
        });
        let cmix_stamp_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-np-cmix-stamp-pl"),
            bind_group_layouts: &[Some(&cmix_stamp_bgl)],
            immediate_size: 0,
        });
        let cmix_stamp_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ink-np-cmix-stamp-pipe"),
            layout: Some(&cmix_stamp_pl),
            module: &cmix_stamp_shader,
            entry_point: Some("cs_color_mix_stamp"),
            compilation_options: Default::default(),
            cache: None,
        });
        let cmix_stamp_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-cmix-stamp-uniforms"),
            size: std::mem::size_of::<ColorMixTileUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dummy_sel_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ink-np-dummy-sel-r8-array"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let dummy_sel_view = dummy_sel_tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(1),
            ..Default::default()
        });

        Self {
            pools,
            dirty_bank,
            pickup_bgl,
            pickup_pipe,
            pickup_uniform_buf,
            tile_lookup_buf,
            caps_in_buf,
            caps_in_cap: init_caps,
            caps_out_buf,
            caps_out_cap: init_caps,
            raster_bgl,
            raster_pipe,
            raster_uniform_buf,
            cmix_pickup_bgl,
            cmix_pickup_pipe,
            cmix_pickup_uniform_buf,
            cmix_stamp_bgl,
            cmix_stamp_pipe,
            cmix_stamp_uniform_buf,
            _dummy_sel_tex: dummy_sel_tex,
            dummy_sel_view,
            active_preset_key: String::new(),
            active_doc_id: String::new(),
            active_layer_id: String::new(),
            active: false,
            active_has_impasto: false,
            total_compute_dispatches: 0,
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub fn has_live_impasto(&self) -> bool {
        self.active && self.active_has_impasto && !self.pools.coord_to_slot.is_empty()
    }

    /// Begins a new GPU Natural Paint / Color Mixing stroke, acquiring (or preserving when
    /// `autoClean == false`) the persistent GPU `BrushLoadBuffer` for this preset!
    pub fn begin_stroke(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        doc_id: &str,
        layer_id: &str,
        config: &NativeBrushConfig,
    ) {
        self.pools.reset_for_stroke();
        self.active = true;
        self.active_doc_id = doc_id.to_string();
        self.active_layer_id = layer_id.to_string();
        self.active_has_impasto = config.impasto.is_some_and(|i| i.enabled && i.depth > 0.001);

        let preset_key = config
            .preset_key
            .clone()
            .unwrap_or_else(|| "default-natural-paint".to_string());
        self.active_preset_key = preset_key.clone();

        let np = config.natural_paint.unwrap_or_default();
        let paint_load = if np.enabled {
            np.paint_load
        } else {
            config.amount_of_paint
        };
        let wetness = if np.enabled {
            np.wetness
        } else {
            (1.0 - config.amount_of_paint * 0.5).clamp(0.15, 0.95)
        };
        let auto_clean = if np.enabled { np.auto_clean } else { true };

        if config.is_natural_paint_brush() {
            let _ = self.dirty_bank.acquire_bristle_buffer(
                device,
                queue,
                &preset_key,
                config.fg_color,
                paint_load,
                wetness,
                auto_clean,
            );
        } else {
            let _ = self.dirty_bank.acquire_tip_mixer_buffer(
                device,
                queue,
                &preset_key,
                config.fg_color,
                paint_load,
                wetness,
                auto_clean,
            );
        }
    }

    /// Cancels an active stroke without committing to the layer.
    pub fn cancel_stroke(&mut self) {
        self.active = false;
        self.active_has_impasto = false;
        self.pools.reset_for_stroke();
    }

    /// Dispatches GPU zero-readback canvas pickup + multi-bristle capsule rasterization +
    /// simultaneous `R16Float` impasto heightfield accumulation for a batch of [`GpuBristleCapsule`]s!
    ///
    /// Returns the newly dirtied document-space AABB `(min_x, min_y, max_x, max_y)` for tight scissor updates.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_bristle_capsules(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        active_layer: &LayerNode,
        config: &NativeBrushConfig,
        capsules: &[GpuBristleCapsule],
        surface_tex: Option<&GpuPaperTexture>,
        dual_surface_tex: Option<&GpuPaperTexture>,
        tip_arr: Option<&GpuTipArray>,
        dummy_paper_view: &wgpu::TextureView,
        dummy_tip_view: &wgpu::TextureView,
        scratch: Option<&dyn ScratchBackend>,
        selection: Option<&crate::selection::GpuSelectionOverlay>,
    ) -> Option<(f32, f32, f32, f32)> {
        if !self.active || capsules.is_empty() {
            return None;
        }

        // 1. Collect all touched 256×256 tiles & compute dirty AABB
        let mut touched_tiles: HashSet<TileCoord> = HashSet::new();
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        for cap in capsules {
            let (x0, y0, x1, y1) = cap.doc_bounds();
            min_x = min_x.min(x0);
            min_y = min_y.min(y0);
            max_x = max_x.max(x1);
            max_y = max_y.max(y1);

            let tx0 = (x0.floor() as i32).div_euclid(TILE_SIZE as i32);
            let ty0 = (y0.floor() as i32).div_euclid(TILE_SIZE as i32);
            let tx1 = (x1.ceil() as i32).div_euclid(TILE_SIZE as i32);
            let ty1 = (y1.ceil() as i32).div_euclid(TILE_SIZE as i32);
            for ty in ty0..=ty1 {
                for tx in tx0..=tx1 {
                    touched_tiles.insert(TileCoord::new(tx, ty));
                }
            }
        }
        if touched_tiles.is_empty() {
            return None;
        }

        // 2. Lazily initialize every newly touched tile purely on GPU (ZERO CPU readPixels!)
        for &coord in &touched_tiles {
            self.pools.ensure_tile_initialized(
                device,
                queue,
                tile_pool,
                doc,
                active_layer,
                coord,
                config.mix_ground_color,
                scratch,
            );
        }

        // 3. Upload active tile lookup table for O(1) GPU pickup sampling
        let mut lookup: Vec<TileLookupEntry> = Vec::with_capacity(self.pools.coord_to_slot.len().min(MAX_LOOKUP_TILES));
        for (&coord, &slot) in self.pools.coord_to_slot.iter().take(MAX_LOOKUP_TILES) {
            lookup.push(TileLookupEntry {
                tx: coord.tx,
                ty: coord.ty,
                slot: slot as i32,
                _pad: 0,
            });
        }
        queue.write_buffer(&self.tile_lookup_buf, 0, bytemuck::cast_slice(&lookup));

        // 4. Grow & upload capsule buffers if needed
        if capsules.len() > self.caps_in_cap {
            self.caps_in_cap = capsules.len().next_power_of_two();
            self.caps_in_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-np-caps-in"),
                size: (self.caps_in_cap * std::mem::size_of::<GpuBristleCapsule>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if capsules.len() > self.caps_out_cap {
            self.caps_out_cap = capsules.len().next_power_of_two();
            self.caps_out_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-np-caps-out"),
                size: (self.caps_out_cap * std::mem::size_of::<GpuResolvedCapsule>()) as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&self.caps_in_buf, 0, bytemuck::cast_slice(capsules));

        // Evaluate CSP paint sensors using batch average pressure/tilt
        let avg_p = capsules.iter().map(|c| c.geom[2]).sum::<f32>() / capsules.len() as f32;
        let avg_tilt = capsules.iter().map(|c| c.motion[2]).sum::<f32>() / capsules.len() as f32;
        let avg_dist = capsules.last().map(|c| c.motion[0]).unwrap_or(0.0);
        let eff_amount = config
            .amount_of_paint_sensor
            .as_ref()
            .map(|s| {
                let luts = CompiledSensorLuts::from_sensor(Some(s));
                config.amount_of_paint
                    * evaluate_csp_sensor(s, Some(&luts), avg_p, avg_tilt, 0.0, avg_dist, 0.5)
            })
            .unwrap_or(config.amount_of_paint)
            .clamp(0.0, 1.0);
        let eff_density = config
            .density_of_paint_sensor
            .as_ref()
            .map(|s| {
                let luts = CompiledSensorLuts::from_sensor(Some(s));
                config.density_of_paint
                    * evaluate_csp_sensor(s, Some(&luts), avg_p, avg_tilt, 0.0, avg_dist, 0.5)
            })
            .unwrap_or(config.density_of_paint)
            .clamp(0.01, 1.0);
        let eff_stretch = config
            .color_stretch_sensor
            .as_ref()
            .map(|s| {
                let luts = CompiledSensorLuts::from_sensor(Some(s));
                config.color_stretch
                    * evaluate_csp_sensor(s, Some(&luts), avg_p, avg_tilt, 0.0, avg_dist, 0.5)
            })
            .unwrap_or(config.color_stretch)
            .clamp(0.0, 1.0);

        let np = config.natural_paint.unwrap_or(NaturalPaintSettings {
            enabled: true,
            ..Default::default()
        });
        let bs = config.bristle.unwrap_or_default();
        let imp = config.impasto.unwrap_or_default();
        let impasto_enabled = imp.enabled && imp.depth > 0.001;
        if impasto_enabled {
            self.pools.impasto_dirty = true;
        }

        let eff_paint_load_mod = config
            .paint_load_sensor
            .as_ref()
            .map(|s| {
                let luts = CompiledSensorLuts::from_sensor(Some(s));
                evaluate_csp_sensor(s, Some(&luts), avg_p, avg_tilt, 0.0, avg_dist, 0.5)
            })
            .unwrap_or(1.0);
        let eff_dry_brush = config
            .grain_penetration_sensor
            .as_ref()
            .map(|s| {
                let luts = CompiledSensorLuts::from_sensor(Some(s));
                let pen = evaluate_csp_sensor(s, Some(&luts), avg_p, avg_tilt, 0.0, avg_dist, 0.5);
                (np.dry_brush * (1.25 - 0.5 * pen)).clamp(0.0, 1.0)
            })
            .unwrap_or(np.dry_brush);

        let pigment_str = config.effective_pigment_strength();
        let pickup_u = PickupUniforms {
            fg_pigment: [
                config.fg_color[0],
                config.fg_color[1],
                config.fg_color[2],
                pigment_str,
            ],
            paint0: [eff_amount, eff_density, eff_stretch, np.wetness.clamp(0.0, 1.0)],
            paint1: [
                (np.depletion_rate / eff_paint_load_mod.max(0.25)).clamp(0.0, 1.0),
                np.viscosity.clamp(0.0, 1.0),
                np.charge_per_pressure.clamp(0.0, 1.0),
                bs.clumping.clamp(0.0, 1.0),
            ],
            counts0: [
                config.mixing_mode.as_u32(),
                u32::from(np.spatial_mixing),
                u32::from(config.mix_ground_color),
                capsules.len() as u32,
            ],
            counts1: [
                lookup.len() as u32,
                bs.count.clamp(4, MAX_BRISTLES as u32),
                u32::from(config.use_blur),
                u32::from(config.perceptual_mixing),
            ],
            extra: [
                if config.use_blur {
                    config.blur_strength.clamp(0.0, 1.0)
                } else {
                    0.0
                },
                config.size,
                if np.auto_clean { 1.0 } else { 0.0 },
                0.0,
            ],
        };
        queue.write_buffer(&self.pickup_uniform_buf, 0, bytemuck::bytes_of(&pickup_u));

        // 5. Acquire persistent GPU bristle buffer and dispatch Pass 1 (Pickup + Mixing)
        let (bristle_buf, _) = self.dirty_bank.acquire_bristle_buffer(
            device,
            queue,
            &self.active_preset_key,
            config.fg_color,
            np.paint_load,
            np.wetness,
            false, // never wipe mid-stroke!
        );

        let pickup_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ink-np-pickup-bg"),
            layout: &self.pickup_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.pickup_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.pools.color_array_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.pools.ground_array_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.tile_lookup_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.caps_in_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: bristle_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.caps_out_buf.as_entire_binding(),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-np-pickup-and-raster-enc"),
        });
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("ink-np-pickup-pass"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.pickup_pipe);
            cpass.set_bind_group(0, &pickup_bg, &[]);
            cpass.dispatch_workgroups(1, 1, 1); // 64 threads = all 64 bristle reservoirs in parallel!
        }
        queue.submit(Some(encoder.finish()));
        self.total_compute_dispatches += 1;

        // 6. Dispatch Pass 2 per touched 256×256 tile (Color + Simultaneous R16F Impasto Heightfield!)
        let (surf_view, has_surf) = match surface_tex {
            Some(s) => (&s.view, 1u32),
            None => (dummy_paper_view, 0u32),
        };
        let (dual_surf_view, has_dual_surf) = match dual_surface_tex {
            Some(s) if config.dual_grain_depth > 0.005 => (&s.view, 1u32),
            _ => (dummy_paper_view, 0u32),
        };
        let (tip_view, has_tip) = match tip_arr {
            Some(t) => (&t.view, 1u32),
            None => (dummy_tip_view, 0u32),
        };
        let grain_mode_u = config.grain_mapping_mode.as_u32();
        let alpha_lock = active_layer.meta.alpha_locked.unwrap_or(false);
        let active_sel = selection.filter(|s| s.is_active());
        let sel_atlas_view = active_sel
            .map(|s| s.atlas_view())
            .unwrap_or(&self.dummy_sel_view);
        let sel_default_f = active_sel.map(|s| s.default_alpha_f32()).unwrap_or(1.0);

        for coord in touched_tiles {
            let Some(&slot) = self.pools.coord_to_slot.get(&coord) else {
                continue;
            };
            let sel_slot_f = match active_sel {
                Some(s) => s.tile_slot(&coord).map(|v| v as f32).unwrap_or(-1.0),
                None => -2.0,
            };
            let raster_u = RasterTileUniforms {
                tile_info: [
                    (coord.tx * TILE_SIZE as i32) as f32,
                    (coord.ty * TILE_SIZE as i32) as f32,
                    slot as f32,
                    capsules.len() as f32,
                ],
                surface0: [
                    eff_dry_brush,
                    np.granulation.clamp(0.0, 1.0),
                    np.penetration_curve.clamp(0.25, 3.0),
                    config.effective_grain_strength(),
                ],
                surface1: [
                    config.paper_texture_scale.max(0.05),
                    config.paper_texture_rotate.to_radians(),
                    config.dual_grain_depth.clamp(0.0, 1.0),
                    config.size.max(1.0),
                ],
                impasto0: [
                    imp.depth.clamp(0.0, 2.5),
                    imp.bristle_relief.clamp(0.0, 1.5),
                    bs.edge_ridge.clamp(0.0, 1.5),
                    config.hardness.clamp(0.0, 1.0),
                ],
                flags0: [
                    grain_mode_u,
                    u32::from(impasto_enabled),
                    u32::from(alpha_lock),
                    config.mixing_mode.as_u32(),
                ],
                flags1: [
                    has_surf,
                    has_dual_surf,
                    has_tip,
                    u32::from(config.use_blur),
                ],
                extra: [
                    if config.use_blur {
                        config.blur_strength.clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
                    pigment_str,
                    config.anti_alias as f32,
                    config.opacity.clamp(0.01, 1.0),
                ],
                sel_info: [sel_slot_f, sel_default_f, 0.0, 0.0],
            };
            queue.write_buffer(&self.raster_uniform_buf, 0, bytemuck::bytes_of(&raster_u));

            let raster_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ink-np-raster-bg"),
                layout: &self.raster_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.raster_uniform_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&self.pools.color_array_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.pools.height_array_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(surf_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(dual_surf_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(tip_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: self.caps_out_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::TextureView(
                            &self.pools.color_scratch_view,
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: wgpu::BindingResource::TextureView(
                            &self.pools.height_scratch_r32f_view,
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 9,
                        resource: wgpu::BindingResource::TextureView(sel_atlas_view),
                    },
                ],
            });

            let mut tile_enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-np-tile-raster-enc"),
            });
            {
                let mut cpass = tile_enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("ink-np-tile-raster-pass"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.raster_pipe);
                cpass.set_bind_group(0, &raster_bg, &[]);
                cpass.dispatch_workgroups(16, 16, 1);
            }
            self.pools
                .flush_scratch_to_slot(device, &mut tile_enc, slot, impasto_enabled);
            queue.submit(Some(tile_enc.finish()));
            self.total_compute_dispatches += 1;
        }

        Some((min_x, min_y, max_x, max_y))
    }

    /// Dispatches zero-readback GPU 16×16 `SpatialTipMixer` pickup + stamp deposition for
    /// non-bristle CSP `colorMixing` / watercolor / oil-blender / blur brushes!
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_color_mixing_dabs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        active_layer: &LayerNode,
        config: &NativeBrushConfig,
        dabs: &[GpuBrushDab],
        tip_arr: Option<&GpuTipArray>,
        paper_tex: Option<&GpuPaperTexture>,
        dummy_tip_view: &wgpu::TextureView,
        dummy_paper_view: &wgpu::TextureView,
        scratch: Option<&dyn ScratchBackend>,
        selection: Option<&crate::selection::GpuSelectionOverlay>,
    ) -> Option<(f32, f32, f32, f32)> {
        if !self.active || dabs.is_empty() {
            return None;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        let (tip_view, has_tip) = match tip_arr {
            Some(t) => (&t.view, 1u32),
            None => (dummy_tip_view, 0u32),
        };
        let (paper_view, has_paper) = match paper_tex {
            Some(p) if config.effective_grain_strength() > 0.005 => (&p.view, 1u32),
            _ => (dummy_paper_view, 0u32),
        };
        let alpha_lock = active_layer.meta.alpha_locked.unwrap_or(false);
        let active_sel = selection.filter(|s| s.is_active());
        let sel_atlas_view = active_sel
            .map(|s| s.atlas_view())
            .unwrap_or(&self.dummy_sel_view);
        let sel_default_f = active_sel.map(|s| s.default_alpha_f32()).unwrap_or(1.0);
        let pigment_str = config.effective_pigment_strength();
        let wetness = config
            .natural_paint
            .map(|n| n.wetness)
            .unwrap_or((1.0 - config.amount_of_paint * 0.5).clamp(0.2, 0.95));

        for dab in dabs {
            let (x0, y0, x1, y1) = dab.doc_bounds();
            min_x = min_x.min(x0);
            min_y = min_y.min(y0);
            max_x = max_x.max(x1);
            max_y = max_y.max(y1);

            let tx0 = (x0.floor() as i32).div_euclid(TILE_SIZE as i32);
            let ty0 = (y0.floor() as i32).div_euclid(TILE_SIZE as i32);
            let tx1 = (x1.ceil() as i32).div_euclid(TILE_SIZE as i32);
            let ty1 = (y1.ceil() as i32).div_euclid(TILE_SIZE as i32);

            let mut dab_tiles = Vec::new();
            for ty in ty0..=ty1 {
                for tx in tx0..=tx1 {
                    let coord = TileCoord::new(tx, ty);
                    let slot = self.pools.ensure_tile_initialized(
                        device,
                        queue,
                        tile_pool,
                        doc,
                        active_layer,
                        coord,
                        config.mix_ground_color,
                        scratch,
                    );
                    dab_tiles.push((coord, slot));
                }
            }
            if dab_tiles.is_empty() {
                continue;
            }

            let lookup: Vec<TileLookupEntry> = dab_tiles
                .iter()
                .map(|&(coord, slot)| TileLookupEntry {
                    tx: coord.tx,
                    ty: coord.ty,
                    slot: slot as i32,
                    _pad: 0,
                })
                .collect();
            queue.write_buffer(&self.tile_lookup_buf, 0, bytemuck::cast_slice(&lookup));

            let pressure = dab.extra[2].clamp(0.05, 1.0);
            let angle_rad = dab.rot_tip[1].atan2(dab.rot_tip[0]);
            let eff_amount = config
                .amount_of_paint_sensor
                .as_ref()
                .map(|s| {
                    let luts = CompiledSensorLuts::from_sensor(Some(s));
                    config.amount_of_paint
                        * evaluate_csp_sensor(s, Some(&luts), pressure, 0.0, 0.0, 0.0, 0.5)
                })
                .unwrap_or(config.amount_of_paint)
                .clamp(0.0, 1.0);
            let eff_density = config
                .density_of_paint_sensor
                .as_ref()
                .map(|s| {
                    let luts = CompiledSensorLuts::from_sensor(Some(s));
                    config.density_of_paint
                        * evaluate_csp_sensor(s, Some(&luts), pressure, 0.0, 0.0, 0.0, 0.5)
                })
                .unwrap_or(config.density_of_paint)
                .clamp(0.01, 1.0);
            let eff_stretch = config
                .color_stretch_sensor
                .as_ref()
                .map(|s| {
                    let luts = CompiledSensorLuts::from_sensor(Some(s));
                    config.color_stretch
                        * evaluate_csp_sensor(s, Some(&luts), pressure, 0.0, 0.0, 0.0, 0.5)
                })
                .unwrap_or(config.color_stretch)
                .clamp(0.0, 1.0);

            let pick_u = ColorMixPickupUniforms {
                stamp_pos: [
                    dab.pos_size[0],
                    dab.pos_size[1],
                    dab.pos_size[2].max(0.5),
                    dab.pos_size[3].max(0.5),
                ],
                params0: [angle_rad, eff_amount, eff_density, eff_stretch],
                fg_pigment: [
                    dab.color_rgba[0],
                    dab.color_rgba[1],
                    dab.color_rgba[2],
                    pigment_str,
                ],
                params1: [
                    wetness,
                    if config.use_blur {
                        config.blur_strength.clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
                    pressure,
                    dab.color_rgba[3].clamp(0.01, 1.0),
                ],
                flags0: [
                    config.mixing_mode.as_u32(),
                    u32::from(config.mix_ground_color),
                    lookup.len() as u32,
                    u32::from(config.use_blur),
                ],
                flags1: [
                    u32::from(config.perceptual_mixing),
                    has_tip,
                    dab.rot_tip[2].max(0.0) as u32,
                    0,
                ],
            };
            queue.write_buffer(&self.cmix_pickup_uniform_buf, 0, bytemuck::bytes_of(&pick_u));

            let (tip_buf, _) = self.dirty_bank.acquire_tip_mixer_buffer(
                device,
                queue,
                &self.active_preset_key,
                config.fg_color,
                eff_amount,
                wetness,
                false,
            );

            let pick_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ink-np-cmix-pickup-bg"),
                layout: &self.cmix_pickup_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.cmix_pickup_uniform_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&self.pools.color_array_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.pools.ground_array_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.tile_lookup_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: tip_buf.as_entire_binding(),
                    },
                ],
            });

            let mut pick_enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-np-cmix-pickup-enc"),
            });
            {
                let mut cpass = pick_enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("ink-np-cmix-pickup-pass"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.cmix_pickup_pipe);
                cpass.set_bind_group(0, &pick_bg, &[]);
                cpass.dispatch_workgroups(1, 1, 1); // 16×16 spatial tip cells!
            }
            queue.submit(Some(pick_enc.finish()));
            self.total_compute_dispatches += 1;

            for &(coord, slot) in &dab_tiles {
                let sel_slot_f = match active_sel {
                    Some(s) => s.tile_slot(&coord).map(|v| v as f32).unwrap_or(-1.0),
                    None => -2.0,
                };
                let stamp_u = ColorMixTileUniforms {
                    tile_info: [
                        (coord.tx * TILE_SIZE as i32) as f32,
                        (coord.ty * TILE_SIZE as i32) as f32,
                        slot as f32,
                        if alpha_lock { 1.0 } else { 0.0 },
                    ],
                    stamp_pos: [
                        dab.pos_size[0],
                        dab.pos_size[1],
                        dab.pos_size[2].max(0.5),
                        dab.pos_size[3].max(0.5),
                    ],
                    geom: [
                        angle_rad,
                        dab.rot_tip[3].clamp(0.0, 1.0),
                        dab.color_rgba[3].clamp(0.01, 1.0),
                        eff_density,
                    ],
                    fx0: [
                        pigment_str,
                        if config.use_blur {
                            config.blur_strength.clamp(0.0, 1.0)
                        } else {
                            0.0
                        },
                        config.effective_grain_strength(),
                        config.paper_texture_scale.max(0.05),
                    ],
                    fx1: [
                        config.paper_texture_rotate.to_radians(),
                        dab.rot_tip[2],
                        config.anti_alias as f32,
                        if config.mixing_mode == NaturalMixingMode::Smear {
                            1.0
                        } else {
                            0.0
                        },
                    ],
                    flags: [
                        has_tip,
                        has_paper,
                        u32::from(config.use_blur),
                        config.mixing_mode.as_u32(),
                    ],
                    sel_info: [sel_slot_f, sel_default_f, 0.0, 0.0],
                };
                queue.write_buffer(&self.cmix_stamp_uniform_buf, 0, bytemuck::bytes_of(&stamp_u));

                let stamp_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("ink-np-cmix-stamp-bg"),
                    layout: &self.cmix_stamp_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.cmix_stamp_uniform_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pools.color_array_view,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(tip_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(paper_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: tip_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::TextureView(
                                &self.pools.color_scratch_view,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(sel_atlas_view),
                        },
                    ],
                });

                let mut st_enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-np-cmix-stamp-enc"),
                });
                {
                    let mut cpass = st_enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("ink-np-cmix-stamp-pass"),
                        timestamp_writes: None,
                    });
                    cpass.set_pipeline(&self.cmix_stamp_pipe);
                    cpass.set_bind_group(0, &stamp_bg, &[]);
                    cpass.dispatch_workgroups(16, 16, 1);
                }
                self.pools
                    .flush_scratch_to_slot(device, &mut st_enc, slot, false);
                queue.submit(Some(st_enc.finish()));
                self.total_compute_dispatches += 1;
            }
        }

        if min_x.is_finite() {
            Some((min_x, min_y, max_x, max_y))
        } else {
            None
        }
    }

    /// Commits all touched GPU color & `R16Float` impasto tiles into `GpuTilePool` and returns
    /// CoW-ready tiles for `SparseLayerGrid` + Undo/Redo!
    pub fn commit_stroke(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
    ) -> Result<CommittedNaturalPaintBatch, String> {
        self.active = false;
        self.active_has_impasto = false;
        let doc_id = self.active_doc_id.clone();
        let layer_id = self.active_layer_id.clone();
        self.pools
            .commit_to_layer_pool(device, queue, tile_pool, &doc_id, &layer_id)
    }

    /// Returns `(color_array_view, coord_to_slot)` for live viewport overlay projection!
    #[inline]
    pub fn active_color_atlas(&self) -> (&wgpu::TextureView, &HashMap<TileCoord, u32>) {
        (&self.pools.color_array_view, &self.pools.coord_to_slot)
    }

    /// Returns `(height_array_view, coord_to_slot)` for live 120 FPS impasto relief lighting!
    #[inline]
    pub fn active_impasto_atlas(&self) -> (&wgpu::TextureView, &HashMap<TileCoord, u32>) {
        (&self.pools.height_array_view, &self.pools.coord_to_slot)
    }

    /// Explicitly cleans one preset's or all presets' persistent dirty GPU brush reservoirs.
    pub fn clean_dirty_brush(&mut self, preset_key: Option<&str>) {
        self.dirty_bank.clean(preset_key);
    }

    /// Test helper: reads back the 64 GPU bristle slots for `preset_key`.
    pub fn readback_bristle_slots(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        preset_key: &str,
    ) -> Option<Vec<GpuBristleSlot>> {
        self.dirty_bank
            .readback_bristle_slots(device, queue, preset_key)
    }
}

fn uniform_compute_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn storage_compute_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn tex_2d_compute_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn tex_array_compute_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

fn storage_tex_compute_entry(
    binding: u32,
    format: wgpu::TextureFormat,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

/// Suppresses unused import warning when `SPATIAL_TIP_GRID` / `GpuColorMixStamp` are exported for tests.
#[allow(dead_code)]
const _ASSERT_SPATIAL_GRID_SIZE: usize = SPATIAL_TIP_GRID;
#[allow(dead_code)]
type _AssertStampPod = GpuColorMixStamp;
