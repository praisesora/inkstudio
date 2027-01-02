//! Interactive DX12 GPU Liquify Engine (`liquify.rs`).
//!
//! Uses a sparse `256×256` `Rg16Float` displacement field `Texture2DArray` (`dx, dy` in doc px)
//! and two WGSL compute shaders:
//! 1. `LIQUIFY_DISPLACE_WGSL`: Updates displacement vectors for all 8 `LiquifyMode`s
//!    (`push`, `push-left`, `push-right`, `expand`, `pinch`, `twirl-cw`, `twirl-ccw`,
//!    `reconstruct`), honoring `size`, `strength`, `hardness`, `usePressure`, and the active
//!    sparse `R8Unorm` selection mask!
//! 2. `LIQUIFY_WARP_TILE_WGSL`: Resamples each target layer's original `Rgba16Float` tiles
//!    through the displacement field with premultiplied 4×4 Catmull-Rom bicubic filtering
//!    into sparse live preview `Rgba16Float` tiles composited in-stack at 120+ FPS, plus
//!    single-submit GPU-to-GPU CoW tile commit across single or multiple layers!

use crate::gpu_texture::EngineTextures;
use crate::document::{Document, LayerId, LayerType};
use crate::memory::{GpuTileKey, GpuTilePool, ScratchBackend};
use crate::selection::GpuSelectionOverlay;
use crate::tiles::{allocate_tile_version, CowTileDelta, RectI32, TileCoord, TileData, TILE_SIZE};
use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;
use std::sync::Arc;

use std::time::Instant;

const INITIAL_TILE_GRID_CAP: usize = 1024;
const LIQUIFY_UNIFORM_STRIDE: u64 = 256;

/// All 8 InkStudio Liquify brush modes matching `src/types/editor.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LiquifyMode {
    #[default]
    Push,
    PushLeft,
    PushRight,
    Expand,
    Pinch,
    TwirlCw,
    TwirlCcw,
    Reconstruct,
}

impl LiquifyMode {
    #[inline]
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Push => 0,
            Self::PushLeft => 1,
            Self::PushRight => 2,
            Self::Expand => 3,
            Self::Pinch => 4,
            Self::TwirlCw => 5,
            Self::TwirlCcw => 6,
            Self::Reconstruct => 7,
        }
    }
}

/// Interactive Liquify tool parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiquifySettings {
    #[serde(default)]
    pub mode: LiquifyMode,
    #[serde(default = "default_liquify_size")]
    pub size: f32,
    #[serde(default = "default_liquify_strength")]
    pub strength: f32,
    #[serde(default = "default_liquify_hardness")]
    pub hardness: f32,
    #[serde(default = "default_true")]
    pub use_pressure: bool,
    #[serde(default)]
    pub multi_layer: bool,
}

fn default_liquify_size() -> f32 {
    120.0
}
fn default_liquify_strength() -> f32 {
    0.5
}
fn default_liquify_hardness() -> f32 {
    0.5
}
fn default_true() -> bool {
    true
}

impl Default for LiquifySettings {
    fn default() -> Self {
        Self {
            mode: LiquifyMode::Push,
            size: default_liquify_size(),
            strength: default_liquify_strength(),
            hardness: default_liquify_hardness(),
            use_pressure: true,
            multi_layer: false,
        }
    }
}

/// A single Liquify stroke step in document pixel coordinates.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiquifyStepParams {
    pub from_x: f32,
    pub from_y: f32,
    pub to_x: f32,
    pub to_y: f32,
    #[serde(default = "default_one")]
    pub pressure: f32,
    pub settings: LiquifySettings,
}

fn default_one() -> f32 {
    1.0
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct DisplaceUniforms {
    /// `[tile_origin_x, tile_origin_y, disp_slot_f, mode_f]`
    tile_info: [f32; 4],
    /// `[from_x, from_y, to_x, to_y]`
    seg: [f32; 4],
    /// `[radius, strength, hardness, pressure]`
    brush: [f32; 4],
    /// `[sel_slot_f (-2=none, -1=default, >=0=tile slot), sel_default_f, doc_w, doc_h]`
    sel_doc: [f32; 4],
    /// `[rate_scale, 0.0, 0.0, 0.0]`
    advect: [f32; 4],
    /// `[min_tx, min_ty, grid_w, grid_h]` — O(1) dense displacement tile-slot grid
    disp_grid: [i32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct WarpUniforms {
    /// `[tile_origin_x, tile_origin_y, disp_slot_f, 0.0]`
    tile_info: [f32; 4],
    /// `[doc_w, doc_h, out_tile_idx_f, write_rgba8_f]`
    doc_out: [f32; 4],
    /// `[min_tx, min_ty, grid_w, grid_h]` — O(1) dense base tile-slot grid
    grid_info: [i32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct MaskWarpUniforms {
    /// `[tile_origin_x, tile_origin_y, disp_slot_f, mask_default_f]`
    tile_info: [f32; 4],
    /// `[doc_w, doc_h, 0.0, 0.0]`
    doc_info: [f32; 4],
    /// `[min_tx, min_ty, grid_w, grid_h]` — O(1) dense base mask tile-slot grid
    grid_info: [i32; 4],
}

/// WGSL fullscreen render shader updating sparse `256×256` `Rg16Float` displacement tiles (`dx, dy`)
/// for all 8 Liquify modes using cross-tile Lagrangian bilinear advection (`disp_new(p) =
/// sample_bilinear(disp_in, p - step) + step`), rate-independent Expand/Pinch/Twirl/Reconstruct,
/// Y-down-correct PushLeft/PushRight, smooth cubic/hardness falloff, and selection mask clipping.
/// Uses `RENDER_ATTACHMENT` on `Rg16Float` (core WebGPU/DX12 spec — zero adapter-specific storage flags!).
pub const LIQUIFY_DISPLACE_WGSL: &str = r#"
struct DisplaceUniforms {
    tile_info: vec4<f32>,
    seg: vec4<f32>,
    brush: vec4<f32>,
    sel_doc: vec4<f32>,
    advect: vec4<f32>,
    disp_grid: vec4<i32>,
};

@group(0) @binding(0) var<uniform> u: DisplaceUniforms;
@group(0) @binding(1) var disp_in_atlas: texture_2d_array<f32>;
@group(0) @binding(2) var sel_mask_atlas: texture_2d_array<f32>;
@group(0) @binding(3) var<storage, read> disp_tile_grid: array<i32>;

fn div_floor_256(v: i32) -> i32 {
    if (v >= 0) { return v / 256; }
    return -(((-v) + 255) / 256);
}

fn find_disp_slot(tx: i32, ty: i32) -> i32 {
    let gx = tx - u.disp_grid.x;
    let gy = ty - u.disp_grid.y;
    if (gx < 0 || gy < 0 || gx >= u.disp_grid.z || gy >= u.disp_grid.w) {
        return -1;
    }
    return disp_tile_grid[u32(gy * u.disp_grid.z + gx)];
}

fn load_disp_at_pixel(ix: i32, iy: i32) -> vec2<f32> {
    let dw = i32(round(u.sel_doc.z));
    let dh = i32(round(u.sel_doc.w));
    if (ix < 0 || iy < 0 || ix >= dw || iy >= dh) {
        return vec2<f32>(0.0);
    }
    let tx = div_floor_256(ix);
    let ty = div_floor_256(iy);
    let s = find_disp_slot(tx, ty);
    if (s < 0) {
        return vec2<f32>(0.0);
    }
    let lx = clamp(ix - tx * 256, 0, 255);
    let ly = clamp(iy - ty * 256, 0, 255);
    return textureLoad(disp_in_atlas, vec2<i32>(lx, ly), s, 0).xy;
}

fn sample_disp_bilinear(doc_pos: vec2<f32>) -> vec2<f32> {
    // Pixel centers live at (ix + 0.5, iy + 0.5), so subtracting 0.5 guarantees zero drift
    // when step == (0, 0) while interpolating smoothly across tile boundaries!
    let tc = doc_pos - vec2<f32>(0.5, 0.5);
    let ix = i32(floor(tc.x));
    let iy = i32(floor(tc.y));
    let fx = clamp(tc.x - f32(ix), 0.0, 1.0);
    let fy = clamp(tc.y - f32(iy), 0.0, 1.0);
    let d00 = load_disp_at_pixel(ix, iy);
    let d10 = load_disp_at_pixel(ix + 1, iy);
    let d01 = load_disp_at_pixel(ix, iy + 1);
    let d11 = load_disp_at_pixel(ix + 1, iy + 1);
    return mix(mix(d00, d10, fx), mix(d01, d11, fx), fy);
}

@vertex
fn vs_liquify_displace(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    var pos = vec2<f32>(-1.0, -1.0);
    if (vid == 1u) {
        pos = vec2<f32>(3.0, -1.0);
    } else if (vid == 2u) {
        pos = vec2<f32>(-1.0, 3.0);
    }
    return vec4<f32>(pos, 0.0, 1.0);
}

@fragment
fn fs_liquify_displace(@builtin(position) frag_pos: vec4<f32>) -> @location(0) vec4<f32> {
    let lp = clamp(vec2<i32>(i32(frag_pos.x), i32(frag_pos.y)), vec2<i32>(0), vec2<i32>(255));
    let slot = i32(round(u.tile_info.z));
    let cur = select(vec2<f32>(0.0), textureLoad(disp_in_atlas, lp, slot, 0).xy, slot >= 0);

    let px = vec2<f32>(u.tile_info.x + f32(lp.x) + 0.5, u.tile_info.y + f32(lp.y) + 0.5);
    let p0 = u.seg.xy;
    let p1 = u.seg.zw;
    let delta = p1 - p0;
    let radius = max(u.brush.x, 1.0);
    let strength = clamp(u.brush.y, 0.01, 1.0);
    let hardness = clamp(u.brush.z, 0.0, 1.0);
    let pressure = clamp(u.brush.w, 0.05, 1.0);
    let rate_scale = clamp(u.advect.x, 0.01, 4.0);

    // Distance to segment [p0, p1] (smooth capsule stroke for fast drags)
    let ab_len2 = dot(delta, delta);
    var t_seg = 1.0;
    if (ab_len2 > 1e-4) {
        t_seg = clamp(dot(px - p0, delta) / ab_len2, 0.0, 1.0);
    }
    let center = p0 + delta * t_seg;
    let rel = px - center;
    let dist = length(rel);
    if (dist >= radius) {
        return vec4<f32>(cur, 0.0, 0.0);
    }

    var sel_a = 1.0;
    let sel_slot = i32(round(u.sel_doc.x));
    if (sel_slot >= 0) {
        sel_a = textureLoad(sel_mask_atlas, lp, sel_slot, 0).r;
    } else if (sel_slot == -1) {
        sel_a = u.sel_doc.y;
    }
    if (sel_a <= 0.001) {
        return vec4<f32>(cur, 0.0, 0.0);
    }

    // Smooth falloff controlled by hardness (0 = soft Gaussian-like dome, 1 = crisp plateau)
    let r_norm = dist / radius;
    let inner = hardness * 0.72;
    let falloff_t = clamp((r_norm - inner) / max(1e-4, 1.0 - inner), 0.0, 1.0);
    let smooth_f = 1.0 - falloff_t * falloff_t * (3.0 - 2.0 * falloff_t);
    let weight = smooth_f * smooth_f * strength * pressure * sel_a;

    let mode = u32(round(u.tile_info.w));
    var next_disp = cur;

    if (mode == 7u) {
        // Reconstruct: rate-independent exponential relaxation back toward original (0, 0)
        let base_decay = clamp(weight * 0.55, 0.0, 0.95);
        let decay = 1.0 - pow(1.0 - base_decay, rate_scale);
        next_disp = cur * (1.0 - decay);
    } else {
        var step_vec = vec2<f32>(0.0);
        if (mode == 0u) {
            // Push: shift pixels along cursor motion vector
            step_vec = delta * (weight * 0.85);
        } else if (mode == 1u) {
            // Push Left (Y-down screen/doc coords): dragging right (+X) shifts pixels UP (-Y)!
            let perp_left = vec2<f32>(delta.y, -delta.x);
            step_vec = perp_left * (weight * 0.75);
        } else if (mode == 2u) {
            // Push Right (Y-down screen/doc coords): dragging right (+X) shifts pixels DOWN (+Y)!
            let perp_right = vec2<f32>(-delta.y, delta.x);
            step_vec = perp_right * (weight * 0.75);
        } else if (mode == 3u) {
            // Expand / Bloat: push pixels radially outward from brush center (rate-independent)
            let dir = select(vec2<f32>(0.0), rel / max(dist, 1e-4), dist > 0.25);
            let mag = radius * 0.14 * weight * (1.0 - r_norm * 0.35) * rate_scale;
            step_vec = dir * mag;
        } else if (mode == 4u) {
            // Pinch / Pucker: pull pixels radially inward toward brush center (rate-independent)
            let dir = select(vec2<f32>(0.0), rel / max(dist, 1e-4), dist > 0.25);
            let mag = radius * 0.14 * weight * (1.0 - r_norm * 0.35) * rate_scale;
            step_vec = -dir * mag;
        } else if (mode == 5u || mode == 6u) {
            // Twirl CW (5) / Twirl CCW (6): exact backward-pull rigid rotation `q = center + R(-ang)*rel`
            // so repeated twirls compose cleanly with zero radial bloat (rate-independent)!
            let sign = select(-1.0, 1.0, mode == 5u);
            let ang = sign * weight * 0.32 * rate_scale;
            let c = cos(ang);
            let s = sin(ang);
            let inv_rot = vec2<f32>(rel.x * c + rel.y * s, -rel.x * s + rel.y * c);
            step_vec = rel - inv_rot;
        }

        // Lagrangian bilinear advection: compose new warp over pre-step displacement field
        // `disp_new(p) = sample_bilinear(disp_in, p - step) + step`
        let prev_disp = sample_disp_bilinear(px - step_vec);
        next_disp = prev_disp + step_vec;
    }

    // Clamp displacement within safe float16 precision bounds
    let max_d = max(u.sel_doc.z, u.sel_doc.w);
    next_disp = clamp(next_disp, vec2<f32>(-max_d), vec2<f32>(max_d));
    return vec4<f32>(next_disp, 0.0, 0.0);
}
"#;

/// WGSL compute shader resampling original `GpuTilePool` `Rgba16Float` tiles through the
/// `RG16Float` displacement field using O(1) dense tile-grid lookup, premultiplied 4×4
/// Catmull-Rom bicubic interpolation, and zero-mean 4×4 Bayer dithering on RGBA8 commit.
pub const LIQUIFY_WARP_TILE_WGSL: &str = r#"
struct WarpUniforms {
    tile_info: vec4<f32>,
    doc_out: vec4<f32>,
    grid_info: vec4<i32>,
};

@group(0) @binding(0) var<uniform> u: WarpUniforms;
@group(0) @binding(1) var base_pool: texture_2d_array<f32>;
@group(0) @binding(2) var disp_atlas: texture_2d_array<f32>;
@group(0) @binding(3) var<storage, read> base_tile_grid: array<i32>;
@group(0) @binding(4) var dst_tile_16f: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var<storage, read_write> out_rgba8_buf: array<u32>;

fn find_base_slot(tx: i32, ty: i32) -> i32 {
    let gx = tx - u.grid_info.x;
    let gy = ty - u.grid_info.y;
    if (gx < 0 || gy < 0 || gx >= u.grid_info.z || gy >= u.grid_info.w) {
        return -1;
    }
    return base_tile_grid[u32(gy * u.grid_info.z + gx)];
}

fn div_floor_256(v: i32) -> i32 {
    if (v >= 0) { return v / 256; }
    return -(((-v) + 255) / 256);
}

fn fetch_base_premul(ix: i32, iy: i32) -> vec4<f32> {
    let dw = i32(round(u.doc_out.x));
    let dh = i32(round(u.doc_out.y));
    if (ix < 0 || iy < 0 || ix >= dw || iy >= dh) {
        return vec4<f32>(0.0);
    }
    let tx = div_floor_256(ix);
    let ty = div_floor_256(iy);
    let slot = find_base_slot(tx, ty);
    if (slot < 0) {
        return vec4<f32>(0.0);
    }
    let lx = clamp(ix - tx * 256, 0, 255);
    let ly = clamp(iy - ty * 256, 0, 255);
    let c = textureLoad(base_pool, vec2<i32>(lx, ly), slot, 0);
    let a = clamp(c.a, 0.0, 1.0);
    return vec4<f32>(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * a, a);
}

fn catmull_rom(x: f32) -> f32 {
    let ax = abs(x);
    if (ax < 1.0) {
        return 1.5 * ax * ax * ax - 2.5 * ax * ax + 1.0;
    } else if (ax < 2.0) {
        return -0.5 * ax * ax * ax + 2.5 * ax * ax - 4.0 * ax + 2.0;
    }
    return 0.0;
}

fn bayer4x4(p: vec2<u32>) -> f32 {
    let x = p.x & 3u;
    let y = p.y & 3u;
    var m = array<f32, 16>(
         0.0,  8.0,  2.0, 10.0,
        12.0,  4.0, 14.0,  6.0,
         3.0, 11.0,  1.0,  9.0,
        15.0,  7.0, 13.0,  5.0,
    );
    // Scale zero-mean Bayer amplitude to 0.72 LSB (max |d| = 0.3375 LSB), leaving >0.16 LSB
    // headroom above worst-case f16 rounding error (0.1245 LSB) so all 256 exact 8-bit flat
    // colors round-trip bit-exactly while fractional gradients still dither smoothly.
    return ((m[y * 4u + x] + 0.5) / 16.0 - 0.5) * 0.72;
}

fn pack_rgba8(c: vec4<f32>, doc_px: vec2<u32>, dither: bool) -> u32 {
    let a_f = clamp(c.a, 0.0, 1.0);
    if (a_f <= 0.0005) {
        return 0u;
    }
    let d = select(0.0, bayer4x4(doc_px), dither);
    let r = u32(clamp(floor(clamp(c.r, 0.0, 1.0) * 255.0 + d + 0.5), 0.0, 255.0));
    let g = u32(clamp(floor(clamp(c.g, 0.0, 1.0) * 255.0 + d + 0.5), 0.0, 255.0));
    let b = u32(clamp(floor(clamp(c.b, 0.0, 1.0) * 255.0 + d + 0.5), 0.0, 255.0));
    let a = select(
        u32(clamp(floor(a_f * 255.0 + d + 0.5), 0.0, 255.0)),
        255u,
        a_f >= 0.9995,
    );
    return r | (g << 8u) | (b << 16u) | (a << 24u);
}

@compute @workgroup_size(16, 16, 1)
fn cs_liquify_warp(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= 256u || gid.y >= 256u) {
        return;
    }
    let lp = vec2<i32>(i32(gid.x), i32(gid.y));
    let d_slot = i32(round(u.tile_info.z));
    let disp = select(vec2<f32>(0.0), textureLoad(disp_atlas, lp, d_slot, 0).xy, d_slot >= 0);

    // Inverse lookup: pixel `p` samples source at `p - disp`
    let src_x = u.tile_info.x + f32(gid.x) - disp.x;
    let src_y = u.tile_info.y + f32(gid.y) - disp.y;

    var out_straight = vec4<f32>(0.0);
    if (abs(disp.x) < 1e-4 && abs(disp.y) < 1e-4) {
        let p = fetch_base_premul(i32(round(src_x)), i32(round(src_y)));
        if (p.a > 1e-4) {
            out_straight = vec4<f32>(clamp(p.rgb / p.a, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(p.a, 0.0, 1.0));
        }
    } else {
        let ix = i32(floor(src_x));
        let iy = i32(floor(src_y));
        let fx = src_x - f32(ix);
        let fy = src_y - f32(iy);

        var wx: array<f32, 4>;
        var wy: array<f32, 4>;
        wx[0] = catmull_rom(fx + 1.0);
        wx[1] = catmull_rom(fx);
        wx[2] = catmull_rom(1.0 - fx);
        wx[3] = catmull_rom(2.0 - fx);
        wy[0] = catmull_rom(fy + 1.0);
        wy[1] = catmull_rom(fy);
        wy[2] = catmull_rom(1.0 - fy);
        wy[3] = catmull_rom(2.0 - fy);

        var acc = vec4<f32>(0.0);
        var wsum = 0.0;
        var min_c = vec4<f32>(10.0);
        var max_c = vec4<f32>(-10.0);

        for (var j: i32 = -1; j <= 2; j = j + 1) {
            let wj = wy[j + 1];
            for (var i: i32 = -1; i <= 2; i = i + 1) {
                let w = wx[i + 1] * wj;
                let s = fetch_base_premul(ix + i, iy + j);
                acc = acc + s * w;
                wsum = wsum + w;
                if (i >= 0 && i <= 1 && j >= 0 && j <= 1) {
                    min_c = min(min_c, s);
                    max_c = max(max_c, s);
                }
            }
        }
        if (abs(wsum) > 1e-5) {
            acc = acc / wsum;
        }
        // Anti-ringing clamp prevents dark/bright Catmull-Rom halos on crisp lineart!
        let clamped = clamp(acc, min_c, max_c);
        let a = clamp(clamped.a, 0.0, 1.0);
        if (a > 0.0005) {
            out_straight = vec4<f32>(clamp(clamped.rgb / a, vec3<f32>(0.0), vec3<f32>(1.0)), a);
        }
    }

    textureStore(dst_tile_16f, lp, out_straight);

    if (u.doc_out.w > 0.5) {
        let tile_idx = u32(max(0.0, round(u.doc_out.z)));
        let flat = tile_idx * 65536u + gid.y * 256u + gid.x;
        let gx = u32(max(0, i32(round(u.tile_info.x)) + i32(gid.x)));
        let gy = u32(max(0, i32(round(u.tile_info.y)) + i32(gid.y)));
        let warped = abs(disp.x) >= 1e-4 || abs(disp.y) >= 1e-4;
        out_rgba8_buf[flat] = pack_rgba8(out_straight, vec2<u32>(gx, gy), warped);
    }
}
"#;

/// WGSL fullscreen render shader resampling sparse `R8Unorm` layer mask tiles through the
/// exact same `RG16Float` displacement field as `LIQUIFY_WARP_TILE_WGSL`, using anti-ringing
/// 4×4 Catmull-Rom bicubic filtering and `mask_default_f` for absent/out-of-bounds tiles.
pub const LIQUIFY_WARP_MASK_WGSL: &str = r#"
struct MaskWarpUniforms {
    tile_info: vec4<f32>,
    doc_info: vec4<f32>,
    grid_info: vec4<i32>,
};

@group(0) @binding(0) var<uniform> u: MaskWarpUniforms;
@group(0) @binding(1) var base_mask_pool: texture_2d_array<f32>;
@group(0) @binding(2) var disp_atlas: texture_2d_array<f32>;
@group(0) @binding(3) var<storage, read> base_mask_grid: array<i32>;

fn find_mask_slot(tx: i32, ty: i32) -> i32 {
    let gx = tx - u.grid_info.x;
    let gy = ty - u.grid_info.y;
    if (gx < 0 || gy < 0 || gx >= u.grid_info.z || gy >= u.grid_info.w) {
        return -1;
    }
    return base_mask_grid[u32(gy * u.grid_info.z + gx)];
}

fn div_floor_256(v: i32) -> i32 {
    if (v >= 0) { return v / 256; }
    return -(((-v) + 255) / 256);
}

fn fetch_base_mask(ix: i32, iy: i32) -> f32 {
    let def_v = clamp(u.tile_info.w, 0.0, 1.0);
    let dw = i32(round(u.doc_info.x));
    let dh = i32(round(u.doc_info.y));
    if (ix < 0 || iy < 0 || ix >= dw || iy >= dh) {
        return def_v;
    }
    let tx = div_floor_256(ix);
    let ty = div_floor_256(iy);
    let slot = find_mask_slot(tx, ty);
    if (slot < 0) {
        return def_v;
    }
    let lx = clamp(ix - tx * 256, 0, 255);
    let ly = clamp(iy - ty * 256, 0, 255);
    return clamp(textureLoad(base_mask_pool, vec2<i32>(lx, ly), slot, 0).r, 0.0, 1.0);
}

fn catmull_rom(x: f32) -> f32 {
    let ax = abs(x);
    if (ax < 1.0) {
        return 1.5 * ax * ax * ax - 2.5 * ax * ax + 1.0;
    } else if (ax < 2.0) {
        return -0.5 * ax * ax * ax + 2.5 * ax * ax - 4.0 * ax + 2.0;
    }
    return 0.0;
}

@vertex
fn vs_liquify_warp_mask(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    var pos = vec2<f32>(-1.0, -1.0);
    if (vid == 1u) {
        pos = vec2<f32>(3.0, -1.0);
    } else if (vid == 2u) {
        pos = vec2<f32>(-1.0, 3.0);
    }
    return vec4<f32>(pos, 0.0, 1.0);
}

@fragment
fn fs_liquify_warp_mask(@builtin(position) frag_pos: vec4<f32>) -> @location(0) vec4<f32> {
    let lp = clamp(vec2<i32>(i32(frag_pos.x), i32(frag_pos.y)), vec2<i32>(0), vec2<i32>(255));
    let d_slot = i32(round(u.tile_info.z));
    let disp = select(vec2<f32>(0.0), textureLoad(disp_atlas, lp, d_slot, 0).xy, d_slot >= 0);

    let src_x = u.tile_info.x + f32(lp.x) - disp.x;
    let src_y = u.tile_info.y + f32(lp.y) - disp.y;

    var out_v = clamp(u.tile_info.w, 0.0, 1.0);
    if (abs(disp.x) < 1e-4 && abs(disp.y) < 1e-4) {
        out_v = fetch_base_mask(i32(round(src_x)), i32(round(src_y)));
    } else {
        let ix = i32(floor(src_x));
        let iy = i32(floor(src_y));
        let fx = src_x - f32(ix);
        let fy = src_y - f32(iy);

        var wx: array<f32, 4>;
        var wy: array<f32, 4>;
        wx[0] = catmull_rom(fx + 1.0);
        wx[1] = catmull_rom(fx);
        wx[2] = catmull_rom(1.0 - fx);
        wx[3] = catmull_rom(2.0 - fx);
        wy[0] = catmull_rom(fy + 1.0);
        wy[1] = catmull_rom(fy);
        wy[2] = catmull_rom(1.0 - fy);
        wy[3] = catmull_rom(2.0 - fy);

        var acc = 0.0;
        var wsum = 0.0;
        var min_v = 10.0;
        var max_v = -10.0;

        for (var j: i32 = -1; j <= 2; j = j + 1) {
            let wj = wy[j + 1];
            for (var i: i32 = -1; i <= 2; i = i + 1) {
                let w = wx[i + 1] * wj;
                let s = fetch_base_mask(ix + i, iy + j);
                acc = acc + s * w;
                wsum = wsum + w;
                if (i >= 0 && i <= 1 && j >= 0 && j <= 1) {
                    min_v = min(min_v, s);
                    max_v = max(max_v, s);
                }
            }
        }
        if (abs(wsum) > 1e-5) {
            acc = acc / wsum;
        }
        out_v = clamp(clamp(acc, min_v, max_v), 0.0, 1.0);
    }

    return vec4<f32>(out_v, 0.0, 0.0, 1.0);
}
"#;

struct LayerWarpState {
    layer_id: LayerId,
    warp_raster: bool,
    warp_mask: bool,
    mask_default_value: u8,
    /// Original immutable `Arc<TileData>` snapshots captured before Liquify began (for CoW Undo).
    before_tiles: HashMap<TileCoord, Option<Arc<TileData>>>,
    /// Sparse `256×256` `Rgba16Float` warped preview tile array.
    warped_tex: wgpu::Texture,
    warped_view: wgpu::TextureView,
    warped_cap: u32,
    coord_to_slot: HashMap<TileCoord, u32>,
    next_slot: u32,
    /// Original immutable `mask_tiles` snapshots captured before Liquify began (for CoW Undo).
    before_mask_tiles: HashMap<TileCoord, Option<Arc<TileData>>>,
    /// Sparse `256×256` `R8Unorm` warped mask preview tile array (lazily allocated when `warp_mask`).
    warped_mask_tex: Option<wgpu::Texture>,
    warped_mask_view: Option<wgpu::TextureView>,
    warped_mask_cap: u32,
    mask_coord_to_slot: HashMap<TileCoord, u32>,
    mask_next_slot: u32,
}

impl LayerWarpState {
    fn new(
        device: &wgpu::Device,
        layer_id: LayerId,
        warp_raster: bool,
        warp_mask: bool,
        mask_default_value: u8,
    ) -> Self {
        let cap = if warp_raster { 32u32 } else { 4u32 };
        let (warped_tex, warped_view) = Self::alloc_rgba16f_array(device, cap);
        Self {
            layer_id,
            warp_raster,
            warp_mask,
            mask_default_value,
            before_tiles: HashMap::new(),
            warped_tex,
            warped_view,
            warped_cap: cap,
            coord_to_slot: HashMap::new(),
            next_slot: 0,
            before_mask_tiles: HashMap::new(),
            warped_mask_tex: None,
            warped_mask_view: None,
            warped_mask_cap: 0,
            mask_coord_to_slot: HashMap::new(),
            mask_next_slot: 0,
        }
    }

    fn alloc_r8_array(device: &wgpu::Device, cap: u32) -> (wgpu::Texture, wgpu::TextureView) {
        let layers = cap.clamp(4, device.limits().max_texture_array_layers.max(4));
        let tex = device.create_engine_texture(&wgpu::TextureDescriptor {
            label: Some("ink-liquify-warped-mask-r8"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(layers),
            ..Default::default()
        });
        (tex, view)
    }

    fn get_or_alloc_mask(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        coord: TileCoord,
    ) -> Option<u32> {
        if let Some(&slot) = self.mask_coord_to_slot.get(&coord) {
            return Some(slot);
        }
        if self.warped_mask_tex.is_none() {
            let cap = 32u32;
            let (tex, view) = Self::alloc_r8_array(device, cap);
            self.warped_mask_tex = Some(tex);
            self.warped_mask_view = Some(view);
            self.warped_mask_cap = cap;
        }
        if self.mask_next_slot >= self.warped_mask_cap {
            let new_cap = self
                .warped_mask_cap
                .saturating_mul(2)
                .min(device.limits().max_texture_array_layers.max(self.warped_mask_cap));
            if new_cap > self.warped_mask_cap {
                let (new_tex, new_view) = Self::alloc_r8_array(device, new_cap);
                if self.mask_next_slot > 0 {
                    if let Some(ref old_tex) = self.warped_mask_tex {
                        let mut enc =
                            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("ink-liquify-warped-mask-grow"),
                            });
                        enc.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: old_tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyTextureInfo {
                                texture: &new_tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::Extent3d {
                                width: TILE_SIZE as u32,
                                height: TILE_SIZE as u32,
                                depth_or_array_layers: self.mask_next_slot,
                            },
                        );
                        queue.submit(Some(enc.finish()));
                    }
                }
                self.warped_mask_tex = Some(new_tex);
                self.warped_mask_view = Some(new_view);
                self.warped_mask_cap = new_cap;
            }
        }
        if self.mask_next_slot >= self.warped_mask_cap {
            return None;
        }
        let slot = self.mask_next_slot;
        self.mask_next_slot += 1;
        self.mask_coord_to_slot.insert(coord, slot);
        Some(slot)
    }

    fn alloc_rgba16f_array(device: &wgpu::Device, cap: u32) -> (wgpu::Texture, wgpu::TextureView) {
        let layers = cap.clamp(4, device.limits().max_texture_array_layers.max(4));
        let tex = device.create_engine_texture(&wgpu::TextureDescriptor {
            label: Some("ink-liquify-warped-rgba16f"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(layers),
            ..Default::default()
        });
        (tex, view)
    }

    /// Returns `None` once the warped atlas is at the device's array-layer limit (the tile is
    /// then left un-warped instead of aliasing — and corrupting — another tile's slot).
    fn get_or_alloc(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        coord: TileCoord,
    ) -> Option<u32> {
        if let Some(&slot) = self.coord_to_slot.get(&coord) {
            return Some(slot);
        }
        if self.next_slot >= self.warped_cap {
            let new_cap = self
                .warped_cap
                .saturating_mul(2)
                .min(device.limits().max_texture_array_layers.max(self.warped_cap));
            if new_cap > self.warped_cap {
                let (new_tex, new_view) = Self::alloc_rgba16f_array(device, new_cap);
                if self.next_slot > 0 {
                    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("ink-liquify-warped-grow"),
                    });
                    enc.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.warped_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &new_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: TILE_SIZE as u32,
                            height: TILE_SIZE as u32,
                            depth_or_array_layers: self.next_slot,
                        },
                    );
                    queue.submit(Some(enc.finish()));
                }
                self.warped_tex = new_tex;
                self.warped_view = new_view;
                self.warped_cap = new_cap;
            }
        }
        if self.next_slot >= self.warped_cap {
            return None;
        }
        let slot = self.next_slot;
        self.next_slot += 1;
        self.coord_to_slot.insert(coord, slot);
        Some(slot)
    }
}

/// Lazily-initialized DX12 GPU resources for interactive Liquify (saves ~28 MB VRAM & 2 shaders at startup!).
struct LiquifyGpu {
    disp_bgl: wgpu::BindGroupLayout,
    disp_pipe: wgpu::RenderPipeline,
    disp_uniform_buf: wgpu::Buffer,
    disp_uniform_cap: usize,
    disp_grid_buf: wgpu::Buffer,
    disp_grid_cap: usize,
    /// Multi-slice scratch array so all tiles in a step read pre-step `disp_atlas_tex` atomically
    /// before copying updated displacement tiles back (zero cross-tile double-advection!).
    disp_scratch_tex: wgpu::Texture,
    disp_scratch_slice_views: Vec<wgpu::TextureView>,
    disp_scratch_cap: u32,
    _dummy_sel_tex: wgpu::Texture,
    dummy_sel_view: wgpu::TextureView,

    warp_bgl: wgpu::BindGroupLayout,
    warp_pipe: wgpu::ComputePipeline,
    warp_uniform_buf: wgpu::Buffer,
    warp_uniform_cap: usize,
    base_grid_buf: wgpu::Buffer,
    base_grid_cap: usize,
    warp_scratch_tex: wgpu::Texture,
    warp_scratch_view: wgpu::TextureView,
    mask_warp_bgl: wgpu::BindGroupLayout,
    mask_warp_pipe: wgpu::RenderPipeline,
    mask_warp_uniform_buf: wgpu::Buffer,
    mask_warp_uniform_cap: usize,
    base_mask_grid_buf: wgpu::Buffer,
    base_mask_grid_cap: usize,
    mask_warp_scratch_tex: wgpu::Texture,
    mask_warp_scratch_view: wgpu::TextureView,
    readback_storage_buf: wgpu::Buffer,
    readback_map_buf: wgpu::Buffer,
    readback_tile_cap: usize,

    // Sparse RG16Float displacement field pool (shared across multi-layer session!)
    disp_atlas_tex: wgpu::Texture,
    disp_atlas_view: wgpu::TextureView,
    disp_atlas_cap: u32,
    zero_disp_tile: Vec<u8>,
}

/// Complete DX12 GPU Interactive Liquify Engine supporting all 8 modes + multi-layer sessions.
pub struct GpuLiquifyEngine {
    gpu: Option<LiquifyGpu>,
    disp_coord_to_slot: HashMap<TileCoord, u32>,
    disp_next_slot: u32,

    // Active session state
    active: bool,
    /// Peers' tiles of these layers wait until the session ends.
    hold: Option<crate::collab::LayerHold>,
    doc_id: String,
    doc_width: u32,
    doc_height: u32,
    layers: Vec<LayerWarpState>,
    last_step_instant: Option<Instant>,
    /// Conservative upper bound on the maximum `|dx|` / `|dy|` displacement (in document pixels)
    /// accumulated anywhere in the active session's displacement field. Used to bound which base
    /// source tiles are reachable from a target tile so Liquify never pins an entire 4K layer.
    max_abs_disp: f32,
    pub total_steps_dispatched: u64,
}

/// Lines of a vector layer are painted again after every edit, which would undo the warp.
fn is_warpable(layer: &crate::document::LayerNode) -> bool {
    let has_lines = layer.meta.layer_type == LayerType::Vector && layer.meta.vector_strokes.is_some();
    layer.meta.layer_type.has_tiles() && !has_lines
}

impl GpuLiquifyEngine {
    pub fn new(_device: &wgpu::Device) -> Self {
        Self {
            gpu: None,
            disp_coord_to_slot: HashMap::new(),
            disp_next_slot: 0,
            active: false,
            hold: None,
            doc_id: String::new(),
            doc_width: 1,
            doc_height: 1,
            layers: Vec::new(),
            last_step_instant: None,
            max_abs_disp: 0.0,
            total_steps_dispatched: 0,
        }
    }

    fn init_gpu(device: &wgpu::Device) -> LiquifyGpu {
        let disp_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-liquify-disp-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<DisplaceUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let disp_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-liquify-disp-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(LIQUIFY_DISPLACE_WGSL)),
        });
        let disp_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-liquify-disp-pl"),
            bind_group_layouts: &[Some(&disp_bgl)],
            immediate_size: 0,
        });
        let disp_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-liquify-disp-pipe"),
            layout: Some(&disp_pl),
            vertex: wgpu::VertexState {
                module: &disp_shader,
                entry_point: Some("vs_liquify_displace"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &disp_shader,
                entry_point: Some("fs_liquify_displace"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rg16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let disp_uniform_cap = 64usize;
        let disp_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-liquify-disp-uniforms-dyn"),
            size: disp_uniform_cap as u64 * LIQUIFY_UNIFORM_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let disp_grid_cap = INITIAL_TILE_GRID_CAP;
        let disp_grid_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-liquify-disp-tile-grid"),
            size: (disp_grid_cap * std::mem::size_of::<i32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let disp_scratch_cap = 16u32;
        let (disp_scratch_tex, disp_scratch_slice_views) =
            Self::alloc_disp_scratch_array(device, disp_scratch_cap);

        let dummy_sel_tex = device.create_engine_texture(&wgpu::TextureDescriptor {
            label: Some("ink-liquify-dummy-sel"),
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

        let warp_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-liquify-warp-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<WarpUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba16Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let warp_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-liquify-warp-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(LIQUIFY_WARP_TILE_WGSL)),
        });
        let warp_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-liquify-warp-pl"),
            bind_group_layouts: &[Some(&warp_bgl)],
            immediate_size: 0,
        });
        let warp_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ink-liquify-warp-pipe"),
            layout: Some(&warp_pl),
            module: &warp_shader,
            entry_point: Some("cs_liquify_warp"),
            compilation_options: Default::default(),
            cache: None,
        });
        let warp_uniform_cap = 64usize;
        let warp_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-liquify-warp-uniforms-dyn"),
            size: warp_uniform_cap as u64 * LIQUIFY_UNIFORM_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let base_grid_cap = INITIAL_TILE_GRID_CAP;
        let base_grid_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-liquify-base-tile-grid"),
            size: (base_grid_cap * std::mem::size_of::<i32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let warp_scratch_tex = device.create_engine_texture(&wgpu::TextureDescriptor {
            label: Some("ink-liquify-warp-scratch-16f"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let warp_scratch_view =
            warp_scratch_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let mask_warp_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-liquify-mask-warp-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<MaskWarpUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let mask_warp_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-liquify-mask-warp-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(LIQUIFY_WARP_MASK_WGSL)),
        });
        let mask_warp_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-liquify-mask-warp-pl"),
            bind_group_layouts: &[Some(&mask_warp_bgl)],
            immediate_size: 0,
        });
        let mask_warp_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-liquify-mask-warp-pipe"),
            layout: Some(&mask_warp_pl),
            vertex: wgpu::VertexState {
                module: &mask_warp_shader,
                entry_point: Some("vs_liquify_warp_mask"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &mask_warp_shader,
                entry_point: Some("fs_liquify_warp_mask"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::RED,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let mask_warp_uniform_cap = 64usize;
        let mask_warp_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-liquify-mask-warp-uniforms-dyn"),
            size: mask_warp_uniform_cap as u64 * LIQUIFY_UNIFORM_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let base_mask_grid_cap = INITIAL_TILE_GRID_CAP;
        let base_mask_grid_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-liquify-base-mask-tile-grid"),
            size: (base_mask_grid_cap * std::mem::size_of::<i32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mask_warp_scratch_tex = device.create_engine_texture(&wgpu::TextureDescriptor {
            label: Some("ink-liquify-mask-warp-scratch-r8"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mask_warp_scratch_view =
            mask_warp_scratch_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let readback_tile_cap = 32usize;
        let rb_bytes = (readback_tile_cap * TILE_SIZE * TILE_SIZE * 4) as u64;
        let readback_storage_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-liquify-rb-storage"),
            size: rb_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback_map_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-liquify-rb-map"),
            size: rb_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let disp_atlas_cap = 32u32;
        let (disp_atlas_tex, disp_atlas_view) = Self::alloc_disp_atlas(device, disp_atlas_cap);

        LiquifyGpu {
            disp_bgl,
            disp_pipe,
            disp_uniform_buf,
            disp_uniform_cap,
            disp_grid_buf,
            disp_grid_cap,
            disp_scratch_tex,
            disp_scratch_slice_views,
            disp_scratch_cap,
            _dummy_sel_tex: dummy_sel_tex,
            dummy_sel_view,
            warp_bgl,
            warp_pipe,
            warp_uniform_buf,
            warp_uniform_cap,
            base_grid_buf,
            base_grid_cap,
            warp_scratch_tex,
            warp_scratch_view,
            mask_warp_bgl,
            mask_warp_pipe,
            mask_warp_uniform_buf,
            mask_warp_uniform_cap,
            base_mask_grid_buf,
            base_mask_grid_cap,
            mask_warp_scratch_tex,
            mask_warp_scratch_view,
            readback_storage_buf,
            readback_map_buf,
            readback_tile_cap,
            disp_atlas_tex,
            disp_atlas_view,
            disp_atlas_cap,
            zero_disp_tile: vec![0u8; TILE_SIZE * TILE_SIZE * 4], // RG16F = 4 bytes/px
        }
    }

    fn alloc_disp_scratch_array(
        device: &wgpu::Device,
        cap: u32,
    ) -> (wgpu::Texture, Vec<wgpu::TextureView>) {
        let layers = cap.clamp(4, device.limits().max_texture_array_layers.max(4));
        let tex = device.create_engine_texture(&wgpu::TextureDescriptor {
            label: Some("ink-liquify-disp-scratch-array"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let views = (0..layers)
            .map(|z| {
                tex.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: z,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        (tex, views)
    }

    fn ensure_disp_scratch_cap(gpu: &mut LiquifyGpu, device: &wgpu::Device, needed: usize) {
        let needed_u32 = (needed as u32).max(1);
        if needed_u32 <= gpu.disp_scratch_cap {
            return;
        }
        // Never exceed the device's array-layer limit (creating such a texture is a validation
        // error / device loss); callers clamp their job count to `disp_scratch_cap` instead.
        let max_layers = device.limits().max_texture_array_layers.max(1);
        let new_cap = needed_u32.next_power_of_two().max(16).min(max_layers);
        if new_cap <= gpu.disp_scratch_cap {
            return;
        }
        let (tex, views) = Self::alloc_disp_scratch_array(device, new_cap);
        gpu.disp_scratch_tex = tex;
        gpu.disp_scratch_slice_views = views;
        gpu.disp_scratch_cap = new_cap;
    }

    /// Builds an O(1) dense `i32` tile-slot grid (`-1` = absent) over the active tile bounding box.
    fn build_dense_tile_grid(entries: &[(TileCoord, i32)]) -> ([i32; 4], Vec<i32>) {
        if entries.is_empty() {
            return ([0, 0, 0, 0], vec![-1i32]);
        }
        let mut min_tx = i32::MAX;
        let mut min_ty = i32::MAX;
        let mut max_tx = i32::MIN;
        let mut max_ty = i32::MIN;
        for &(c, _) in entries {
            min_tx = min_tx.min(c.tx);
            min_ty = min_ty.min(c.ty);
            max_tx = max_tx.max(c.tx);
            max_ty = max_ty.max(c.ty);
        }
        let grid_w = (max_tx - min_tx + 1).max(1);
        let grid_h = (max_ty - min_ty + 1).max(1);
        let len = (grid_w as usize).saturating_mul(grid_h as usize);
        let mut grid = vec![-1i32; len.max(1)];
        for &(c, slot) in entries {
            let gx = (c.tx - min_tx) as usize;
            let gy = (c.ty - min_ty) as usize;
            grid[gy * (grid_w as usize) + gx] = slot;
        }
        ([min_tx, min_ty, grid_w, grid_h], grid)
    }

    /// Collects existing source tile coords within `±pad_tiles` (Chebyshev) of `target`,
    /// capped to `slot_limit` prioritizing the target tile itself and closest rings.
    fn collect_reachable_source_coords<T, S: std::hash::BuildHasher>(
        target: TileCoord,
        source_map: &HashMap<TileCoord, T, S>,
        pad_tiles: i32,
        slot_limit: usize,
    ) -> Vec<TileCoord> {
        let cap = slot_limit.max(1);
        let pad = pad_tiles.max(0);
        let side = (pad as usize).saturating_mul(2).saturating_add(1);
        let box_area = side.saturating_mul(side);
        let mut coords = Vec::new();
        if box_area <= source_map.len() {
            for dy in -pad..=pad {
                for dx in -pad..=pad {
                    let c = TileCoord::new(target.tx + dx, target.ty + dy);
                    if source_map.contains_key(&c) {
                        coords.push(c);
                    }
                }
            }
        } else {
            for &c in source_map.keys() {
                if (c.tx - target.tx).abs() <= pad && (c.ty - target.ty).abs() <= pad {
                    coords.push(c);
                }
            }
        }
        if coords.len() > cap {
            coords.sort_unstable_by_key(|c| {
                let dx = (c.tx - target.tx).abs();
                let dy = (c.ty - target.ty).abs();
                (dx.max(dy), dx + dy, c.ty, c.tx)
            });
            coords.truncate(cap);
        }
        coords
    }

    /// Partitions `targets` into spatial chunks whose reachable source tiles fit strictly within
    /// `slot_limit` (guaranteeing zero pinned-slot eviction during Liquify warp/commit submits).
    /// Returns `(target_indices, deduplicated_source_coords)` per chunk.
    fn plan_source_chunks<T, S: std::hash::BuildHasher>(
        targets: &[TileCoord],
        source_map: &HashMap<TileCoord, T, S>,
        pad_tiles: i32,
        slot_limit: usize,
    ) -> Vec<(Vec<usize>, Vec<TileCoord>)> {
        let cap = slot_limit.max(1);
        let mut chunks: Vec<(Vec<usize>, Vec<TileCoord>)> = Vec::new();
        let mut cur_indices: Vec<usize> = Vec::new();
        let mut cur_sources: HashSet<TileCoord> = HashSet::new();

        for (idx, &t) in targets.iter().enumerate() {
            let t_sources = Self::collect_reachable_source_coords(t, source_map, pad_tiles, cap);
            let added = t_sources
                .iter()
                .filter(|c| !cur_sources.contains(*c))
                .count();
            if !cur_indices.is_empty() && cur_sources.len() + added > cap {
                let mut src_vec: Vec<TileCoord> = cur_sources.drain().collect();
                src_vec.sort_unstable_by_key(|c| (c.ty, c.tx));
                chunks.push((std::mem::take(&mut cur_indices), src_vec));
            }
            cur_indices.push(idx);
            cur_sources.extend(t_sources);
        }

        if !cur_indices.is_empty() {
            let mut src_vec: Vec<TileCoord> = cur_sources.drain().collect();
            src_vec.sort_unstable_by_key(|c| (c.ty, c.tx));
            chunks.push((cur_indices, src_vec));
        }

        chunks
    }

    fn alloc_disp_atlas(device: &wgpu::Device, cap: u32) -> (wgpu::Texture, wgpu::TextureView) {
        let layers = cap.clamp(4, device.limits().max_texture_array_layers.max(4));
        let tex = device.create_engine_texture(&wgpu::TextureDescriptor {
            label: Some("ink-liquify-disp-atlas-rg16f"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(layers),
            ..Default::default()
        });
        (tex, view)
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Returns live warped `Rgba16Float` tile overrides for `layer_id` so `WgpuCompositor`
    /// renders the interactive Liquify preview in-stack at 120+ FPS!
    pub fn layer_override(
        &self,
        layer_id: &str,
    ) -> Option<(&wgpu::TextureView, &HashMap<TileCoord, u32>)> {
        if !self.active {
            return None;
        }
        let l = self.layers.iter().find(|ls| ls.layer_id == layer_id)?;
        if !l.warp_raster || l.coord_to_slot.is_empty() {
            return None;
        }
        Some((&l.warped_view, &l.coord_to_slot))
    }

    /// Returns live warped `R8Unorm` mask tile overrides and step revision for `layer_id`.
    pub fn layer_mask_override(
        &self,
        layer_id: &str,
    ) -> Option<(&wgpu::TextureView, &HashMap<TileCoord, u32>, u64)> {
        if !self.active {
            return None;
        }
        let l = self.layers.iter().find(|ls| ls.layer_id == layer_id)?;
        if !l.warp_mask || l.mask_coord_to_slot.is_empty() {
            return None;
        }
        Some((
            l.warped_mask_view.as_ref()?,
            &l.mask_coord_to_slot,
            self.total_steps_dispatched,
        ))
    }

    pub fn active_layer_ids(&self) -> Vec<&str> {
        self.layers.iter().map(|l| l.layer_id.as_str()).collect()
    }

    fn get_or_alloc_disp_slot(
        gpu: &mut LiquifyGpu,
        disp_coord_to_slot: &mut HashMap<TileCoord, u32>,
        disp_next_slot: &mut u32,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        coord: TileCoord,
    ) -> Option<u32> {
        if let Some(&slot) = disp_coord_to_slot.get(&coord) {
            return Some(slot);
        }
        if *disp_next_slot >= gpu.disp_atlas_cap {
            let new_cap = gpu
                .disp_atlas_cap
                .saturating_mul(2)
                .min(device.limits().max_texture_array_layers.max(gpu.disp_atlas_cap));
            if new_cap > gpu.disp_atlas_cap {
                let (new_tex, new_view) = Self::alloc_disp_atlas(device, new_cap);
                if *disp_next_slot > 0 {
                    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("ink-liquify-disp-grow"),
                    });
                    enc.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &gpu.disp_atlas_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &new_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: TILE_SIZE as u32,
                            height: TILE_SIZE as u32,
                            depth_or_array_layers: *disp_next_slot,
                        },
                    );
                    queue.submit(Some(enc.finish()));
                }
                gpu.disp_atlas_tex = new_tex;
                gpu.disp_atlas_view = new_view;
                gpu.disp_atlas_cap = new_cap;
            }
        }
        if *disp_next_slot >= gpu.disp_atlas_cap {
            // Atlas is at the device's array-layer limit. Aliasing the last slot would make
            // several tiles share (and corrupt) one displacement field: leave this tile out of
            // the warp instead.
            return None;
        }
        let slot = *disp_next_slot;
        *disp_next_slot += 1;
        // Zero-initialize displacement tile `(0.0, 0.0)`
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &gpu.disp_atlas_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: slot },
                aspect: wgpu::TextureAspect::All,
            },
            &gpu.zero_disp_tile,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(TILE_SIZE as u32 * 4),
                rows_per_image: Some(TILE_SIZE as u32),
            },
            wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
        );
        disp_coord_to_slot.insert(coord, slot);
        Some(slot)
    }

    /// Starts a new GPU Liquify session targeting either the active raster layer or all
    /// visible editable raster layers (`multi_layer = true` or explicit `target_layer_ids`).
    pub fn begin_session(
        &mut self,
        device: &wgpu::Device,
        doc: &Document,
        multi_layer: bool,
        explicit_layer_ids: Option<&[String]>,
    ) -> Result<Vec<LayerId>, String> {
        self.begin_session_with_target(device, doc, multi_layer, explicit_layer_ids, false)
    }

    /// Starts a new GPU Liquify session, supporting linked masks, folder inheritance, and direct mask editing (`target_mask`).
    pub fn begin_session_with_target(
        &mut self,
        device: &wgpu::Device,
        doc: &Document,
        multi_layer: bool,
        explicit_layer_ids: Option<&[String]>,
        target_mask: bool,
    ) -> Result<Vec<LayerId>, String> {
        let specs = resolve_liquify_targets(doc, multi_layer, explicit_layer_ids, target_mask)?;

        let target_ids: Vec<LayerId> = specs.iter().map(|s| s.0.clone()).collect();
        self.disp_coord_to_slot.clear();
        self.disp_next_slot = 0;
        self.doc_id = doc.id.clone();
        self.doc_width = doc.dimensions.width.max(1);
        self.doc_height = doc.dimensions.height.max(1);
        self.layers = specs
            .into_iter()
            .map(|(id, warp_raster, warp_mask, mask_default)| {
                LayerWarpState::new(device, id, warp_raster, warp_mask, mask_default)
            })
            .collect();
        self.last_step_instant = None;
        self.max_abs_disp = 0.0;
        self.hold = Some(crate::collab::LayerHold::new(&doc.id, target_ids.clone()));
        self.active = true;
        Ok(target_ids)
    }

    /// Applies one interactive GPU Liquify step in real time (zero CPU pixel readback!).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        selection: Option<&GpuSelectionOverlay>,
        step: LiquifyStepParams,
    ) -> Result<RectI32, String> {
        self.apply_step_with_dt(device, queue, tile_pool, doc, scratch, selection, step, None)
    }

    /// Applies one interactive GPU Liquify step with optional explicit elapsed `dt_ms` for
    /// deterministic rate-independent `Expand`, `Pinch`, `Twirl`, and `Reconstruct` warps.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_step_with_dt(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        selection: Option<&GpuSelectionOverlay>,
        step: LiquifyStepParams,
        dt_ms: Option<f32>,
    ) -> Result<RectI32, String> {
        if !self.active || self.doc_id != doc.id {
            self.begin_session(device, doc, step.settings.multi_layer, None)?;
        }

        let radius = (step.settings.size * 0.5).max(2.0);
        let eff_pressure = if step.settings.use_pressure {
            step.pressure.clamp(0.05, 1.0)
        } else {
            1.0
        };
        let min_x = step.from_x.min(step.to_x) - radius - 4.0;
        let min_y = step.from_y.min(step.to_y) - radius - 4.0;
        let max_x = step.from_x.max(step.to_x) + radius + 4.0;
        let max_y = step.from_y.max(step.to_y) + radius + 4.0;

        let max_tx = (self.doc_width.saturating_sub(1) / TILE_SIZE as u32) as i32;
        let max_ty = (self.doc_height.saturating_sub(1) / TILE_SIZE as u32) as i32;
        let tx0 = (min_x.floor() as i32).div_euclid(TILE_SIZE as i32).max(0);
        let ty0 = (min_y.floor() as i32).div_euclid(TILE_SIZE as i32).max(0);
        let tx1 = (max_x.ceil() as i32).div_euclid(TILE_SIZE as i32).min(max_tx);
        let ty1 = (max_y.ceil() as i32).div_euclid(TILE_SIZE as i32).min(max_ty);
        if tx0 > tx1 || ty0 > ty1 {
            return Ok(RectI32::empty());
        }

        let dist = (step.to_x - step.from_x).hypot(step.to_y - step.from_y);
        let is_rate_mode = matches!(
            step.settings.mode,
            LiquifyMode::Expand
                | LiquifyMode::Pinch
                | LiquifyMode::TwirlCw
                | LiquifyMode::TwirlCcw
                | LiquifyMode::Reconstruct
        );
        let (substeps, sub_rate_scale) = if is_rate_mode {
            // Normalize per-event strength against 60 Hz (16.6667ms) or physical step arc length
            // so 240 Hz tablet packets and 60 Hz mouse moves warp at identical physical speed!
            let total_rate = if let Some(dt) = dt_ms {
                (dt / 16.6667).clamp(0.02, 4.0)
            } else if dist > 0.25 {
                let ref_step = (radius * 0.25).max(4.0);
                (dist / ref_step).clamp(0.02, 4.0)
            } else {
                let elapsed_ms = self
                    .last_step_instant
                    .map(|t| t.elapsed().as_secs_f32() * 1000.0)
                    .unwrap_or(16.6667);
                let eff_dt = if elapsed_ms > 120.0 {
                    16.6667
                } else {
                    elapsed_ms.clamp(1.0, 66.7)
                };
                (eff_dt / 16.6667).clamp(0.06, 4.0)
            };
            // Subdivide large rate steps into <=0.25 increments so 1x60Hz and 4x240Hz compose
            // identically under Lagrangian advection!
            let subs = if total_rate > 0.30 {
                (total_rate / 0.25).ceil().clamp(1.0, 8.0) as usize
            } else {
                1usize
            };
            (subs, total_rate / subs as f32)
        } else {
            let max_sub_dist = (radius * 0.4).max(4.0);
            let subs = if dist > max_sub_dist {
                (dist / max_sub_dist).ceil().clamp(1.0, 8.0) as usize
            } else {
                1usize
            };
            (subs, 1.0f32)
        };
        self.last_step_instant = Some(Instant::now());

        let strength = step.settings.strength.clamp(0.01, 1.0);
        let total_rate = sub_rate_scale * substeps as f32;
        let step_disp_bound = match step.settings.mode {
            LiquifyMode::Push => dist * strength * eff_pressure * 0.85,
            LiquifyMode::PushLeft | LiquifyMode::PushRight => dist * strength * eff_pressure * 0.75,
            LiquifyMode::Expand | LiquifyMode::Pinch => {
                radius * 0.14 * strength * eff_pressure * total_rate
            }
            LiquifyMode::TwirlCw | LiquifyMode::TwirlCcw => {
                radius * 0.32 * strength * eff_pressure * total_rate
            }
            LiquifyMode::Reconstruct => 0.0,
        };
        let max_doc_dim = self.doc_width.max(self.doc_height) as f32;
        self.max_abs_disp = (self.max_abs_disp + step_disp_bound).min(max_doc_dim);
        // Include +2px for the 4×4 Catmull-Rom bicubic kernel so border samples stay seamless.
        let pad_tiles = ((self.max_abs_disp + 2.0) / TILE_SIZE as f32).ceil() as i32;

        let active_sel = selection.filter(|s| s.is_active());
        let sel_default = active_sel.map(|s| s.default_alpha_f32()).unwrap_or(1.0);

        let mut touched_coords = Vec::new();
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                touched_coords.push(TileCoord::new(tx, ty));
            }
        }

        // 1. Pre-allocate all displacement slots, ensure atomic multi-tile scratch capacity,
        //    upload O(1) dense displacement tile-slot grid, and pack ALL substep DisplaceUniforms
        let gpu = self.gpu.get_or_insert_with(|| Self::init_gpu(device));
        let mut disp_jobs: Vec<(TileCoord, u32)> = Vec::with_capacity(touched_coords.len());
        for &coord in &touched_coords {
            if let Some(slot) = Self::get_or_alloc_disp_slot(
                gpu,
                &mut self.disp_coord_to_slot,
                &mut self.disp_next_slot,
                device,
                queue,
                coord,
            ) {
                disp_jobs.push((coord, slot));
            }
        }
        Self::ensure_disp_scratch_cap(gpu, device, disp_jobs.len());
        // One scratch array layer per job: a brush footprint larger than the device's
        // array-layer limit would index past `disp_scratch_slice_views`.
        disp_jobs.truncate(gpu.disp_scratch_cap as usize);
        if disp_jobs.is_empty() {
            return Ok(RectI32::empty());
        }

        let disp_entries: Vec<(TileCoord, i32)> = self
            .disp_coord_to_slot
            .iter()
            .map(|(&c, &s)| (c, s as i32))
            .collect();
        let (disp_grid_info, disp_grid_data) = Self::build_dense_tile_grid(&disp_entries);
        if disp_grid_data.len() > gpu.disp_grid_cap {
            gpu.disp_grid_cap = disp_grid_data.len().next_power_of_two().max(INITIAL_TILE_GRID_CAP);
            gpu.disp_grid_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-liquify-disp-tile-grid"),
                size: (gpu.disp_grid_cap * std::mem::size_of::<i32>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&gpu.disp_grid_buf, 0, bytemuck::cast_slice(&disp_grid_data));

        let total_disp_uniforms = substeps * disp_jobs.len();
        if total_disp_uniforms > gpu.disp_uniform_cap {
            gpu.disp_uniform_cap = total_disp_uniforms.next_power_of_two().max(64);
            gpu.disp_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-liquify-disp-uniforms-dyn"),
                size: gpu.disp_uniform_cap as u64 * LIQUIFY_UNIFORM_STRIDE,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        let stride = LIQUIFY_UNIFORM_STRIDE as usize;
        let mut disp_bytes = vec![0u8; total_disp_uniforms * stride];
        let mut u_idx = 0usize;
        for sub in 0..substeps {
            let t0 = sub as f32 / substeps as f32;
            let t1 = (sub + 1) as f32 / substeps as f32;
            let sx0 = step.from_x + (step.to_x - step.from_x) * t0;
            let sy0 = step.from_y + (step.to_y - step.from_y) * t0;
            let sx1 = step.from_x + (step.to_x - step.from_x) * t1;
            let sy1 = step.from_y + (step.to_y - step.from_y) * t1;
            for &(coord, slot) in &disp_jobs {
                let sel_slot_f = match active_sel {
                    Some(s) => s.tile_slot(&coord).map(|v| v as f32).unwrap_or(-1.0),
                    None => -2.0,
                };
                let u = DisplaceUniforms {
                    tile_info: [
                        (coord.tx * TILE_SIZE as i32) as f32,
                        (coord.ty * TILE_SIZE as i32) as f32,
                        slot as f32,
                        step.settings.mode.as_u32() as f32,
                    ],
                    seg: [sx0, sy0, sx1, sy1],
                    brush: [
                        radius,
                        step.settings.strength.clamp(0.01, 1.0),
                        step.settings.hardness.clamp(0.0, 1.0),
                        eff_pressure,
                    ],
                    sel_doc: [
                        sel_slot_f,
                        sel_default,
                        self.doc_width as f32,
                        self.doc_height as f32,
                    ],
                    advect: [sub_rate_scale, 0.0, 0.0, 0.0],
                    disp_grid: disp_grid_info,
                };
                let src = bytemuck::bytes_of(&u);
                disp_bytes[u_idx * stride..u_idx * stride + src.len()].copy_from_slice(src);
                u_idx += 1;
            }
        }
        queue.write_buffer(&gpu.disp_uniform_buf, 0, &disp_bytes);

        let sel_view = active_sel
            .map(|s| s.atlas_view())
            .unwrap_or(&gpu.dummy_sel_view);
        let disp_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ink-liquify-disp-bg"),
            layout: &gpu.disp_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &gpu.disp_uniform_buf,
                        offset: 0,
                        size: NonZeroU64::new(std::mem::size_of::<DisplaceUniforms>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&gpu.disp_atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(sel_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: gpu.disp_grid_buf.as_entire_binding(),
                },
            ],
        });

        // 2. Encode ALL displacement substeps + Layer 0 warp passes into ONE CommandEncoder + ONE queue.submit!
        //    (Additional layers in multi-layer sessions each batch ALL their tiles into 1 submit.)
        if touched_coords.len() > gpu.warp_uniform_cap {
            gpu.warp_uniform_cap = touched_coords.len().next_power_of_two().max(64);
            gpu.warp_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-liquify-warp-uniforms-dyn"),
                size: gpu.warp_uniform_cap as u64 * LIQUIFY_UNIFORM_STRIDE,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }

        let doc_id = self.doc_id.clone();
        let doc_w = self.doc_width;
        let doc_h = self.doc_height;
        let mut disp_encoded = false;

        let disp_pipe = &gpu.disp_pipe;
        let disp_scratch_tex = &gpu.disp_scratch_tex;
        let disp_scratch_views = &gpu.disp_scratch_slice_views;
        let disp_atlas_tex = &gpu.disp_atlas_tex;

        let encode_disp_passes = |enc: &mut wgpu::CommandEncoder| {
            for sub in 0..substeps {
                // Phase A: Render ALL touched displacement tiles reading pre-substep `disp_atlas_tex`
                for (i, _) in disp_jobs.iter().enumerate() {
                    let dyn_off = ((sub * disp_jobs.len() + i) as u32) * (LIQUIFY_UNIFORM_STRIDE as u32);
                    let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("ink-liquify-disp-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &disp_scratch_views[i],
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    rp.set_pipeline(disp_pipe);
                    rp.set_bind_group(0, &disp_bg, &[dyn_off]);
                    rp.draw(0..3, 0..1);
                }
                // Phase B: Copy all newly advected slices atomically back into `disp_atlas_tex`
                for (i, &(_, slot)) in disp_jobs.iter().enumerate() {
                    enc.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: disp_scratch_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: i as u32,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: disp_atlas_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: slot,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: TILE_SIZE as u32,
                            height: TILE_SIZE as u32,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
        };

        for ls in &mut self.layers {
            let Some(layer_node) = doc.layer(&ls.layer_id) else {
                continue;
            };
            let doc_key = tile_pool.intern_doc(&doc_id);
            let layer_key = tile_pool.intern_layer(&ls.layer_id);

            if ls.warp_raster {
                let pinned_color = tile_pool
                    .capacity()
                    .saturating_sub(tile_pool.unpinned_slot_count())
                    as usize;
                let color_slot_limit = (tile_pool.max_grow_capacity() as usize)
                    .saturating_sub(pinned_color)
                    .max(1);
                let chunks = Self::plan_source_chunks(
                    &touched_coords,
                    &layer_node.grid.tiles,
                    pad_tiles,
                    color_slot_limit,
                );
                for (chunk_target_indices, chunk_sources) in chunks {
                    let mut base_entries: Vec<(TileCoord, i32)> =
                        Vec::with_capacity(chunk_sources.len());
                    let mut pinned_base_slots: Vec<u32> = Vec::with_capacity(chunk_sources.len());
                    tile_pool.reserve_color_capacity(device, queue, chunk_sources.len() as u32);
                    let mut upload_err: Option<String> = None;
                    for &c in &chunk_sources {
                        let Some(tile_arc) = layer_node.grid.tiles.get(&c) else {
                            continue;
                        };
                        let key = GpuTileKey {
                            doc_id: doc_key,
                            layer_id: layer_key,
                            lod: 0,
                            coord: c,
                        };
                        match tile_pool.ensure_tile_uploaded_growable(
                            device, queue, key, tile_arc, scratch,
                        ) {
                            Ok(base_slot) => {
                                tile_pool.pin_slot(base_slot);
                                pinned_base_slots.push(base_slot);
                                base_entries.push((c, base_slot as i32));
                            }
                            Err(e) => {
                                upload_err = Some(e);
                                break;
                            }
                        }
                    }
                    if let Some(e) = upload_err {
                        for s in pinned_base_slots {
                            tile_pool.unpin_slot(s);
                        }
                        return Err(e);
                    }
                    let (base_grid_info, base_grid_data) =
                        Self::build_dense_tile_grid(&base_entries);
                    if base_grid_data.len() > gpu.base_grid_cap {
                        gpu.base_grid_cap = base_grid_data
                            .len()
                            .next_power_of_two()
                            .max(INITIAL_TILE_GRID_CAP);
                        gpu.base_grid_buf = device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("ink-liquify-base-tile-grid"),
                            size: (gpu.base_grid_cap * std::mem::size_of::<i32>()) as u64,
                            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        });
                    }
                    queue.write_buffer(
                        &gpu.base_grid_buf,
                        0,
                        bytemuck::cast_slice(&base_grid_data),
                    );

                    let mut warp_dst_slots: Vec<u32> =
                        Vec::with_capacity(chunk_target_indices.len());
                    let mut warp_bytes = vec![0u8; chunk_target_indices.len() * stride];
                    for &t_idx in &chunk_target_indices {
                        let coord = touched_coords[t_idx];
                        let Some(dst_slot) = ls.get_or_alloc(device, queue, coord) else {
                            continue;
                        };
                        ls.before_tiles
                            .entry(coord)
                            .or_insert_with(|| layer_node.grid.tiles.get(&coord).cloned());
                        let i = warp_dst_slots.len();
                        warp_dst_slots.push(dst_slot);
                        let disp_slot = self
                            .disp_coord_to_slot
                            .get(&coord)
                            .map(|&s| s as f32)
                            .unwrap_or(-1.0);
                        let wu = WarpUniforms {
                            tile_info: [
                                (coord.tx * TILE_SIZE as i32) as f32,
                                (coord.ty * TILE_SIZE as i32) as f32,
                                disp_slot,
                                0.0,
                            ],
                            doc_out: [doc_w as f32, doc_h as f32, 0.0, 0.0],
                            grid_info: base_grid_info,
                        };
                        let src = bytemuck::bytes_of(&wu);
                        warp_bytes[i * stride..i * stride + src.len()].copy_from_slice(src);
                    }
                    if !warp_dst_slots.is_empty() {
                        queue.write_buffer(
                            &gpu.warp_uniform_buf,
                            0,
                            &warp_bytes[..warp_dst_slots.len() * stride],
                        );

                        let warp_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("ink-liquify-warp-bg"),
                            layout: &gpu.warp_bgl,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                        buffer: &gpu.warp_uniform_buf,
                                        offset: 0,
                                        size: NonZeroU64::new(
                                            std::mem::size_of::<WarpUniforms>() as u64,
                                        ),
                                    }),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(
                                        tile_pool.atlas_view(),
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::TextureView(
                                        &gpu.disp_atlas_view,
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: gpu.base_grid_buf.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 4,
                                    resource: wgpu::BindingResource::TextureView(
                                        &gpu.warp_scratch_view,
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 5,
                                    resource: gpu.readback_storage_buf.as_entire_binding(),
                                },
                            ],
                        });

                        let mut enc =
                            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("ink-liquify-step-batch-enc"),
                            });
                        if !disp_encoded {
                            encode_disp_passes(&mut enc);
                            disp_encoded = true;
                        }
                        for (i, &dst_slot) in warp_dst_slots.iter().enumerate() {
                            let dyn_off = (i as u32) * (LIQUIFY_UNIFORM_STRIDE as u32);
                            {
                                let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                                    label: Some("ink-liquify-warp-pass"),
                                    timestamp_writes: None,
                                });
                                cp.set_pipeline(&gpu.warp_pipe);
                                cp.set_bind_group(0, &warp_bg, &[dyn_off]);
                                cp.dispatch_workgroups(16, 16, 1);
                            }
                            enc.copy_texture_to_texture(
                                wgpu::TexelCopyTextureInfo {
                                    texture: &gpu.warp_scratch_tex,
                                    mip_level: 0,
                                    origin: wgpu::Origin3d::ZERO,
                                    aspect: wgpu::TextureAspect::All,
                                },
                                wgpu::TexelCopyTextureInfo {
                                    texture: &ls.warped_tex,
                                    mip_level: 0,
                                    origin: wgpu::Origin3d {
                                        x: 0,
                                        y: 0,
                                        z: dst_slot,
                                    },
                                    aspect: wgpu::TextureAspect::All,
                                },
                                wgpu::Extent3d {
                                    width: TILE_SIZE as u32,
                                    height: TILE_SIZE as u32,
                                    depth_or_array_layers: 1,
                                },
                            );
                        }
                        queue.submit(Some(enc.finish()));
                    }
                    for s in pinned_base_slots {
                        tile_pool.unpin_slot(s);
                    }
                }
            }

            if ls.warp_mask {
                if touched_coords.len() > gpu.mask_warp_uniform_cap {
                    gpu.mask_warp_uniform_cap = touched_coords.len().next_power_of_two().max(64);
                    gpu.mask_warp_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("ink-liquify-mask-warp-uniforms-dyn"),
                        size: gpu.mask_warp_uniform_cap as u64 * LIQUIFY_UNIFORM_STRIDE,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                }

                let mask_slot_limit = tile_pool.unpinned_mask_slots().max(1);
                let chunks = Self::plan_source_chunks(
                    &touched_coords,
                    &layer_node.grid.mask_tiles,
                    pad_tiles,
                    mask_slot_limit,
                );
                let mask_default_f = ls.mask_default_value as f32 / 255.0;

                for (chunk_target_indices, chunk_sources) in chunks {
                    let mut base_mask_entries: Vec<(TileCoord, i32)> =
                        Vec::with_capacity(chunk_sources.len());
                    let mut pinned_mask_slots: Vec<u32> = Vec::with_capacity(chunk_sources.len());
                    tile_pool.reserve_mask_capacity(device, queue, chunk_sources.len() as u32);
                    let mut upload_err: Option<String> = None;
                    for &c in &chunk_sources {
                        let Some(mask_arc) = layer_node.grid.mask_tiles.get(&c) else {
                            continue;
                        };
                        let mkey = GpuTileKey {
                            doc_id: doc_key,
                            layer_id: layer_key,
                            lod: 0,
                            coord: c,
                        };
                        match tile_pool
                            .ensure_mask_uploaded(device, queue, mkey, mask_arc, scratch)
                        {
                            Ok(mslot) => {
                                tile_pool.pin_mask_slot(mslot);
                                pinned_mask_slots.push(mslot);
                                base_mask_entries.push((c, mslot as i32));
                            }
                            Err(e) => {
                                upload_err = Some(e);
                                break;
                            }
                        }
                    }
                    if let Some(e) = upload_err {
                        for s in pinned_mask_slots {
                            tile_pool.unpin_mask_slot(s);
                        }
                        return Err(e);
                    }
                    let (mask_grid_info, mask_grid_data) =
                        Self::build_dense_tile_grid(&base_mask_entries);
                    if mask_grid_data.len() > gpu.base_mask_grid_cap {
                        gpu.base_mask_grid_cap = mask_grid_data
                            .len()
                            .next_power_of_two()
                            .max(INITIAL_TILE_GRID_CAP);
                        gpu.base_mask_grid_buf = device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("ink-liquify-base-mask-tile-grid"),
                            size: (gpu.base_mask_grid_cap * std::mem::size_of::<i32>()) as u64,
                            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        });
                    }
                    queue.write_buffer(
                        &gpu.base_mask_grid_buf,
                        0,
                        bytemuck::cast_slice(&mask_grid_data),
                    );

                    let mut mask_dst_slots: Vec<u32> =
                        Vec::with_capacity(chunk_target_indices.len());
                    let mut mask_warp_bytes = vec![0u8; chunk_target_indices.len() * stride];
                    for &t_idx in &chunk_target_indices {
                        let coord = touched_coords[t_idx];
                        let Some(dst_slot) = ls.get_or_alloc_mask(device, queue, coord) else {
                            continue;
                        };
                        ls.before_mask_tiles
                            .entry(coord)
                            .or_insert_with(|| layer_node.grid.mask_tiles.get(&coord).cloned());
                        let i = mask_dst_slots.len();
                        mask_dst_slots.push(dst_slot);
                        let disp_slot = self
                            .disp_coord_to_slot
                            .get(&coord)
                            .map(|&s| s as f32)
                            .unwrap_or(-1.0);
                        let mwu = MaskWarpUniforms {
                            tile_info: [
                                (coord.tx * TILE_SIZE as i32) as f32,
                                (coord.ty * TILE_SIZE as i32) as f32,
                                disp_slot,
                                mask_default_f,
                            ],
                            doc_info: [doc_w as f32, doc_h as f32, 0.0, 0.0],
                            grid_info: mask_grid_info,
                        };
                        let src = bytemuck::bytes_of(&mwu);
                        mask_warp_bytes[i * stride..i * stride + src.len()].copy_from_slice(src);
                    }
                    if !mask_dst_slots.is_empty() {
                        queue.write_buffer(
                            &gpu.mask_warp_uniform_buf,
                            0,
                            &mask_warp_bytes[..mask_dst_slots.len() * stride],
                        );

                        let mask_warp_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("ink-liquify-mask-warp-bg"),
                            layout: &gpu.mask_warp_bgl,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                        buffer: &gpu.mask_warp_uniform_buf,
                                        offset: 0,
                                        size: NonZeroU64::new(
                                            std::mem::size_of::<MaskWarpUniforms>() as u64,
                                        ),
                                    }),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(
                                        tile_pool.mask_atlas_view(),
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::TextureView(
                                        &gpu.disp_atlas_view,
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: gpu.base_mask_grid_buf.as_entire_binding(),
                                },
                            ],
                        });

                        let mut enc =
                            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("ink-liquify-mask-step-batch-enc"),
                            });
                        if !disp_encoded {
                            encode_disp_passes(&mut enc);
                            disp_encoded = true;
                        }
                        if let Some(ref warped_mask_tex) = ls.warped_mask_tex {
                            for (i, &dst_slot) in mask_dst_slots.iter().enumerate() {
                                let dyn_off = (i as u32) * (LIQUIFY_UNIFORM_STRIDE as u32);
                                {
                                    let mut rp =
                                        enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                                            label: Some("ink-liquify-mask-warp-pass"),
                                            color_attachments: &[Some(
                                                wgpu::RenderPassColorAttachment {
                                                    view: &gpu.mask_warp_scratch_view,
                                                    depth_slice: None,
                                                    resolve_target: None,
                                                    ops: wgpu::Operations {
                                                        load: wgpu::LoadOp::Clear(wgpu::Color {
                                                            r: mask_default_f as f64,
                                                            g: 0.0,
                                                            b: 0.0,
                                                            a: 1.0,
                                                        }),
                                                        store: wgpu::StoreOp::Store,
                                                    },
                                                },
                                            )],
                                            depth_stencil_attachment: None,
                                            timestamp_writes: None,
                                            occlusion_query_set: None,
                                            multiview_mask: None,
                                        });
                                    rp.set_pipeline(&gpu.mask_warp_pipe);
                                    rp.set_bind_group(0, &mask_warp_bg, &[dyn_off]);
                                    rp.draw(0..3, 0..1);
                                }
                                enc.copy_texture_to_texture(
                                    wgpu::TexelCopyTextureInfo {
                                        texture: &gpu.mask_warp_scratch_tex,
                                        mip_level: 0,
                                        origin: wgpu::Origin3d::ZERO,
                                        aspect: wgpu::TextureAspect::All,
                                    },
                                    wgpu::TexelCopyTextureInfo {
                                        texture: warped_mask_tex,
                                        mip_level: 0,
                                        origin: wgpu::Origin3d {
                                            x: 0,
                                            y: 0,
                                            z: dst_slot,
                                        },
                                        aspect: wgpu::TextureAspect::All,
                                    },
                                    wgpu::Extent3d {
                                        width: TILE_SIZE as u32,
                                        height: TILE_SIZE as u32,
                                        depth_or_array_layers: 1,
                                    },
                                );
                            }
                        }
                        queue.submit(Some(enc.finish()));
                    }
                    for s in pinned_mask_slots {
                        tile_pool.unpin_mask_slot(s);
                    }
                }
            }
        }

        if !disp_encoded {
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-liquify-disp-batch-enc"),
            });
            encode_disp_passes(&mut enc);
            queue.submit(Some(enc.finish()));
        }

        self.total_steps_dispatched += 1;
        let dirty = RectI32::new(
            (min_x.floor() as i32).max(0),
            (min_y.floor() as i32).max(0),
            ((max_x.ceil() as i32 - min_x.floor() as i32).max(1)) as u32,
            ((max_y.ceil() as i32 - min_y.floor() as i32).max(1)) as u32,
        )
        .intersect(RectI32::new(0, 0, self.doc_width, self.doc_height));
        Ok(dirty)
    }

    /// Commits all warped Liquify tiles atomically into `Document`'s sparse grids, `GpuTilePool`,
    /// and a single CoW Undo entry across all touched layers!
    pub fn commit_session(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &mut Document,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<(Vec<LayerId>, RectI32), String> {
        if !self.active || self.doc_id != doc.id {
            self.cancel_session();
            return Ok((Vec::new(), RectI32::empty()));
        }

        let mut all_deltas: Vec<CowTileDelta> = Vec::new();
        let mut modified_layers: Vec<LayerId> = Vec::new();
        let mut dirty_union = RectI32::empty();
        let doc_rect = RectI32::new(0, 0, doc.dimensions.width, doc.dimensions.height);

        let pad_tiles = ((self.max_abs_disp + 2.0) / TILE_SIZE as f32).ceil() as i32;
        self.active = false;
        self.hold = None;
        let layers_taken = std::mem::take(&mut self.layers);
        let Some(ref mut gpu) = self.gpu else {
            self.cancel_session();
            return Ok((Vec::new(), RectI32::empty()));
        };
        for ls in layers_taken {
            let mut layer_modified = false;
            let mut coords: Vec<TileCoord> = if ls.warp_raster {
                ls.coord_to_slot.keys().copied().collect()
            } else {
                Vec::new()
            };
            if !coords.is_empty() {
                coords.sort_by_key(|c| (c.ty, c.tx));

                if coords.len() > gpu.readback_tile_cap {
                    let new_cap = coords.len().next_power_of_two().max(32);
                    let bytes = (new_cap * TILE_SIZE * TILE_SIZE * 4) as u64;
                    gpu.readback_storage_buf = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("ink-liquify-rb-storage"),
                        size: bytes,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: false,
                    });
                    gpu.readback_map_buf = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("ink-liquify-rb-map"),
                        size: bytes,
                        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    gpu.readback_tile_cap = new_cap;
                }

                if let Some(layer_node) = doc.layer(&ls.layer_id) {
                    let mono_thresh = layer_node.meta.mono_threshold.unwrap_or(128);
                    let doc_key = tile_pool.intern_doc(&doc.id);
                    let layer_key = tile_pool.intern_layer(&ls.layer_id);
                    let pinned_color = tile_pool
                        .capacity()
                        .saturating_sub(tile_pool.unpinned_slot_count())
                        as usize;
                    let color_slot_limit = (tile_pool.max_grow_capacity() as usize)
                        .saturating_sub(pinned_color)
                        .max(1);
                    let chunks = Self::plan_source_chunks(
                        &coords,
                        &layer_node.grid.tiles,
                        pad_tiles,
                        color_slot_limit,
                    );
                    let total_chunks = chunks.len();
                    let total_bytes = (coords.len() * TILE_SIZE * TILE_SIZE * 4) as u64;
                    let stride = LIQUIFY_UNIFORM_STRIDE as usize;

                    for (chunk_idx, (chunk_target_indices, chunk_sources)) in
                        chunks.into_iter().enumerate()
                    {
                        let mut base_entries: Vec<(TileCoord, i32)> =
                            Vec::with_capacity(chunk_sources.len());
                        let mut pinned_base_slots: Vec<u32> =
                            Vec::with_capacity(chunk_sources.len());
                        tile_pool.reserve_color_capacity(device, queue, chunk_sources.len() as u32);
                        let mut upload_err: Option<String> = None;
                        for &c in &chunk_sources {
                            let Some(tile_arc) = layer_node.grid.tiles.get(&c) else {
                                continue;
                            };
                            let key = GpuTileKey {
                                doc_id: doc_key,
                                layer_id: layer_key,
                                lod: 0,
                                coord: c,
                            };
                            match tile_pool.ensure_tile_uploaded_growable(
                                device, queue, key, tile_arc, scratch,
                            ) {
                                Ok(base_slot) => {
                                    tile_pool.pin_slot(base_slot);
                                    pinned_base_slots.push(base_slot);
                                    base_entries.push((c, base_slot as i32));
                                }
                                Err(e) => {
                                    upload_err = Some(e);
                                    break;
                                }
                            }
                        }
                        if let Some(e) = upload_err {
                            for s in pinned_base_slots {
                                tile_pool.unpin_slot(s);
                            }
                            return Err(e);
                        }
                        let (base_grid_info, base_grid_data) =
                            Self::build_dense_tile_grid(&base_entries);
                        if base_grid_data.len() > gpu.base_grid_cap {
                            gpu.base_grid_cap = base_grid_data
                                .len()
                                .next_power_of_two()
                                .max(INITIAL_TILE_GRID_CAP);
                            gpu.base_grid_buf = device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("ink-liquify-base-tile-grid"),
                                size: (gpu.base_grid_cap * std::mem::size_of::<i32>()) as u64,
                                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                                mapped_at_creation: false,
                            });
                        }
                        queue.write_buffer(
                            &gpu.base_grid_buf,
                            0,
                            bytemuck::cast_slice(&base_grid_data),
                        );

                        if chunk_target_indices.len() > gpu.warp_uniform_cap {
                            gpu.warp_uniform_cap =
                                chunk_target_indices.len().next_power_of_two().max(64);
                            gpu.warp_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("ink-liquify-warp-uniforms-dyn"),
                                size: gpu.warp_uniform_cap as u64 * LIQUIFY_UNIFORM_STRIDE,
                                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                                mapped_at_creation: false,
                            });
                        }

                        let mut warp_bytes = vec![0u8; chunk_target_indices.len() * stride];
                        for (local_i, &global_idx) in chunk_target_indices.iter().enumerate() {
                            let coord = coords[global_idx];
                            let disp_slot = self
                                .disp_coord_to_slot
                                .get(&coord)
                                .map(|&s| s as f32)
                                .unwrap_or(-1.0);
                            let wu = WarpUniforms {
                                tile_info: [
                                    (coord.tx * TILE_SIZE as i32) as f32,
                                    (coord.ty * TILE_SIZE as i32) as f32,
                                    disp_slot,
                                    0.0,
                                ],
                                doc_out: [
                                    self.doc_width as f32,
                                    self.doc_height as f32,
                                    global_idx as f32,
                                    1.0,
                                ],
                                grid_info: base_grid_info,
                            };
                            let src = bytemuck::bytes_of(&wu);
                            warp_bytes[local_i * stride..local_i * stride + src.len()]
                                .copy_from_slice(src);
                        }
                        queue.write_buffer(&gpu.warp_uniform_buf, 0, &warp_bytes);

                        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("ink-liquify-commit-bg"),
                            layout: &gpu.warp_bgl,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                        buffer: &gpu.warp_uniform_buf,
                                        offset: 0,
                                        size: NonZeroU64::new(
                                            std::mem::size_of::<WarpUniforms>() as u64,
                                        ),
                                    }),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(
                                        tile_pool.atlas_view(),
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::TextureView(
                                        &gpu.disp_atlas_view,
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: gpu.base_grid_buf.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 4,
                                    resource: wgpu::BindingResource::TextureView(
                                        &gpu.warp_scratch_view,
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 5,
                                    resource: gpu.readback_storage_buf.as_entire_binding(),
                                },
                            ],
                        });

                        let mut enc =
                            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("ink-liquify-commit-batch-enc"),
                            });
                        for local_i in 0..chunk_target_indices.len() {
                            let dyn_off = (local_i as u32) * (LIQUIFY_UNIFORM_STRIDE as u32);
                            let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                                label: Some("ink-liquify-commit-pass"),
                                timestamp_writes: None,
                            });
                            cp.set_pipeline(&gpu.warp_pipe);
                            cp.set_bind_group(0, &bg, &[dyn_off]);
                            cp.dispatch_workgroups(16, 16, 1);
                        }
                        if chunk_idx + 1 == total_chunks {
                            enc.copy_buffer_to_buffer(
                                &gpu.readback_storage_buf,
                                0,
                                &gpu.readback_map_buf,
                                0,
                                total_bytes,
                            );
                        }
                        queue.submit(Some(enc.finish()));
                        for s in pinned_base_slots {
                            tile_pool.unpin_slot(s);
                        }
                    }

                    let mut committed_tiles = Vec::with_capacity(coords.len());
                    let slice = gpu.readback_map_buf.slice(0..total_bytes);
                    let (tx, rx) = std::sync::mpsc::channel();
                    slice.map_async(wgpu::MapMode::Read, move |res| {
                        let _ = tx.send(res);
                    });
                    if let Err(e) = crate::gpu_sync::wait_for_buffer_map(
                        device,
                        &gpu.readback_map_buf,
                        None,
                        &rx,
                        "Liquify readback",
                    ) {
                        gpu.readback_map_buf.unmap();
                        return Err(e);
                    }

                    let mapped = match slice.get_mapped_range() {
                        Ok(m) => m,
                        Err(e) => {
                            gpu.readback_map_buf.unmap();
                            return Err(format!("Liquify get_mapped_range failed: {e}"));
                        }
                    };
                    let tile_bytes = TILE_SIZE * TILE_SIZE * 4;
                    for (i, &coord) in coords.iter().enumerate() {
                        let bytes = mapped[i * tile_bytes..(i + 1) * tile_bytes].to_vec();
                        let ver = allocate_tile_version();
                        committed_tiles.push((coord, bytes, ver));
                        dirty_union = dirty_union.union(RectI32::new(
                            coord.tx * TILE_SIZE as i32,
                            coord.ty * TILE_SIZE as i32,
                            TILE_SIZE as u32,
                            TILE_SIZE as u32,
                        ));
                    }
                    drop(mapped);
                    gpu.readback_map_buf.unmap();

                    if let Some(layer_mut) = doc.layer_mut(&ls.layer_id) {
                        let (deltas, cleared_coords) = layer_mut.grid.apply_gpu_committed_tiles(
                            &ls.layer_id,
                            committed_tiles,
                            &ls.before_tiles,
                            mono_thresh,
                        );
                        if !deltas.is_empty() {
                            all_deltas.extend(deltas);
                            layer_modified = true;
                        }
                        let doc_key = tile_pool.intern_doc(&doc.id);
                        let layer_key = tile_pool.intern_layer(&ls.layer_id);
                        for cc in cleared_coords {
                            tile_pool.evict_key(&GpuTileKey {
                                doc_id: doc_key,
                                layer_id: layer_key,
                                lod: 0,
                                coord: cc,
                            });
                        }
                    }
                }
            }

            // Readback & commit warped linked/targeted mask tiles directly from `R8Unorm` texture
            if ls.warp_mask && !ls.mask_coord_to_slot.is_empty() {
                if let Some(ref warped_mask_tex) = ls.warped_mask_tex {
                    let mut mcoords: Vec<(TileCoord, u32)> =
                        ls.mask_coord_to_slot.iter().map(|(&c, &s)| (c, s)).collect();
                    mcoords.sort_by_key(|(c, _)| (c.ty, c.tx));
                    let mask_tile_bytes = TILE_SIZE * TILE_SIZE;
                    let total_mask_bytes = (mcoords.len() * mask_tile_bytes) as u64;
                    let needed_rgba_tiles = mcoords.len().div_ceil(4);
                    if needed_rgba_tiles > gpu.readback_tile_cap {
                        let new_cap = needed_rgba_tiles.next_power_of_two().max(32);
                        let bytes = (new_cap * TILE_SIZE * TILE_SIZE * 4) as u64;
                        gpu.readback_storage_buf = device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("ink-liquify-rb-storage"),
                            size: bytes,
                            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                            mapped_at_creation: false,
                        });
                        gpu.readback_map_buf = device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("ink-liquify-rb-map"),
                            size: bytes,
                            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        });
                        gpu.readback_tile_cap = new_cap;
                    }

                    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("ink-liquify-mask-commit-enc"),
                    });
                    for (i, &(_coord, slot)) in mcoords.iter().enumerate() {
                        enc.copy_texture_to_buffer(
                            wgpu::TexelCopyTextureInfo {
                                texture: warped_mask_tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d {
                                    x: 0,
                                    y: 0,
                                    z: slot,
                                },
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyBufferInfo {
                                buffer: &gpu.readback_map_buf,
                                layout: wgpu::TexelCopyBufferLayout {
                                    offset: (i * mask_tile_bytes) as u64,
                                    bytes_per_row: Some(TILE_SIZE as u32),
                                    rows_per_image: Some(TILE_SIZE as u32),
                                },
                            },
                            wgpu::Extent3d {
                                width: TILE_SIZE as u32,
                                height: TILE_SIZE as u32,
                                depth_or_array_layers: 1,
                            },
                        );
                    }
                    queue.submit(Some(enc.finish()));

                    let slice = gpu.readback_map_buf.slice(0..total_mask_bytes);
                    let (tx, rx) = std::sync::mpsc::channel();
                    slice.map_async(wgpu::MapMode::Read, move |res| {
                        let _ = tx.send(res);
                    });
                    if let Err(e) = crate::gpu_sync::wait_for_buffer_map(
                        device,
                        &gpu.readback_map_buf,
                        None,
                        &rx,
                        "Liquify mask readback",
                    ) {
                        gpu.readback_map_buf.unmap();
                        return Err(e);
                    }

                    let mapped = match slice.get_mapped_range() {
                        Ok(m) => m,
                        Err(e) => {
                            gpu.readback_map_buf.unmap();
                            return Err(format!("Liquify mask get_mapped_range failed: {e}"));
                        }
                    };
                    let mut committed_mask_tiles = Vec::with_capacity(mcoords.len());
                    for (i, &(coord, _)) in mcoords.iter().enumerate() {
                        let bytes =
                            mapped[i * mask_tile_bytes..(i + 1) * mask_tile_bytes].to_vec();
                        let ver = allocate_tile_version();
                        committed_mask_tiles.push((coord, bytes, ver));
                        dirty_union = dirty_union.union(RectI32::new(
                            coord.tx * TILE_SIZE as i32,
                            coord.ty * TILE_SIZE as i32,
                            TILE_SIZE as u32,
                            TILE_SIZE as u32,
                        ));
                    }
                    drop(mapped);
                    gpu.readback_map_buf.unmap();

                    if let Some(layer_mut) = doc.layer_mut(&ls.layer_id) {
                        let (mask_deltas, _cleared_mask_coords) =
                            layer_mut.grid.apply_gpu_committed_mask8_tiles(
                                &ls.layer_id,
                                committed_mask_tiles,
                                &ls.before_mask_tiles,
                            );
                        if !mask_deltas.is_empty() {
                            layer_mut.meta.mask_version = Some(layer_mut.grid.mask_version);
                            all_deltas.extend(mask_deltas);
                            layer_modified = true;
                        }
                        let doc_key = tile_pool.intern_doc(&doc.id);
                        let layer_key = tile_pool.intern_layer(&ls.layer_id);
                        for &(coord, _) in &mcoords {
                            tile_pool.evict_mask_key(&GpuTileKey {
                                doc_id: doc_key,
                                layer_id: layer_key,
                                lod: 0,
                                coord,
                            });
                        }
                    }
                }
            }

            if layer_modified {
                modified_layers.push(ls.layer_id);
            }
        }

        if !all_deltas.is_empty() {
            let primary_id = modified_layers
                .first()
                .cloned()
                .or_else(|| doc.active_layer_id.clone())
                .unwrap_or_default();
            let label = if modified_layers.len() > 1 {
                format!("Liquify ({} layers)", modified_layers.len())
            } else {
                "Liquify".to_string()
            };
            doc.record_stroke_deltas(&primary_id, "liquify", &label, all_deltas, None, None);
            doc.dirty_for_render = true;
        }

        self.cancel_session();
        Ok((modified_layers, dirty_union.intersect(doc_rect)))
    }

    pub fn cancel_session(&mut self) {
        self.active = false;
        self.hold = None;
        self.doc_id.clear();
        self.layers.clear();
        self.disp_coord_to_slot.clear();
        self.disp_next_slot = 0;
        self.last_step_instant = None;
        self.max_abs_disp = 0.0;
        self.gpu = None;
    }

    /// Releases lazily-allocated Liquify GPU atlases & readback buffers when no session is active.
    pub fn release_gpu_if_idle(&mut self) {
        if !self.active {
            self.gpu = None;
        }
    }

    pub fn doc_id(&self) -> &str {
        &self.doc_id
    }

    pub fn allocated_vram_bytes(&self) -> u64 {
        let mut total = 0u64;
        if let Some(ref gpu) = self.gpu {
            let disp_tile_bytes = (TILE_SIZE * TILE_SIZE * 4) as u64; // RG16Float
            total = total
                .saturating_add(gpu.disp_atlas_cap as u64 * disp_tile_bytes)
                .saturating_add(gpu.disp_scratch_cap as u64 * disp_tile_bytes)
                .saturating_add((TILE_SIZE * TILE_SIZE * 8) as u64) // warp_scratch Rgba16Float
                .saturating_add(
                    gpu.readback_tile_cap as u64 * (TILE_SIZE * TILE_SIZE * 4) as u64 * 2,
                );
        }
        for ls in &self.layers {
            total = total
                .saturating_add(ls.warped_cap as u64 * (TILE_SIZE * TILE_SIZE * 8) as u64)
                .saturating_add(ls.warped_mask_cap as u64 * (TILE_SIZE * TILE_SIZE) as u64);
        }
        total
    }

    /// Utility to inspect touched displacement tile count (for diagnostics & tests).
    pub fn active_displacement_tile_count(&self) -> usize {
        self.disp_coord_to_slot.len()
    }

    /// Returns set of all layers currently having live warped raster or mask tiles.
    pub fn warped_layer_set(&self) -> HashSet<&str> {
        self.layers
            .iter()
            .filter(|l| !l.coord_to_slot.is_empty() || !l.mask_coord_to_slot.is_empty())
            .map(|l| l.layer_id.as_str())
            .collect()
    }
}

fn push_or_merge_liquify_spec(
    specs: &mut Vec<(LayerId, bool, bool, u8)>,
    layer_id: LayerId,
    warp_raster: bool,
    warp_mask: bool,
    mask_default: u8,
) {
    if let Some(existing) = specs.iter_mut().find(|s| s.0 == layer_id) {
        existing.1 |= warp_raster;
        existing.2 |= warp_mask;
    } else {
        specs.push((layer_id, warp_raster, warp_mask, mask_default));
    }
}

fn collect_folder_liquify_descendants(
    doc: &Document,
    folder_id: &str,
    require_visible: bool,
    specs: &mut Vec<(LayerId, bool, bool, u8)>,
) {
    let mut stack = vec![folder_id.to_string()];
    while let Some(pid) = stack.pop() {
        for child in &doc.layers {
            if child.meta.parent_id.as_deref() != Some(pid.as_str()) {
                continue;
            }
            if doc.is_layer_effectively_locked(&child.meta.id)
                || (require_visible && !doc.is_layer_effectively_visible(&child.meta.id))
            {
                continue;
            }
            if child.meta.layer_type.is_folder_like() {
                if child.grid.has_mask
                    && child.meta.mask_linked.unwrap_or(true)
                    && !child.grid.mask_tiles.is_empty()
                {
                    push_or_merge_liquify_spec(
                        specs,
                        child.meta.id.clone(),
                        false,
                        true,
                        child.grid.mask_default_value,
                    );
                }
                stack.push(child.meta.id.clone());
            } else if is_warpable(child) {
                let warp_mask = child.grid.has_mask
                    && child.meta.mask_linked.unwrap_or(true)
                    && !child.grid.mask_tiles.is_empty();
                push_or_merge_liquify_spec(
                    specs,
                    child.meta.id.clone(),
                    true,
                    warp_mask,
                    child.grid.mask_default_value,
                );
            } else if !child.meta.layer_type.has_tiles()
                && child.grid.has_mask
                && child.meta.mask_linked.unwrap_or(true)
                && !child.grid.mask_tiles.is_empty()
            {
                push_or_merge_liquify_spec(
                    specs,
                    child.meta.id.clone(),
                    false,
                    true,
                    child.grid.mask_default_value,
                );
            }
        }
    }
}

/// Resolves `(layer_id, warp_raster, warp_mask, mask_default)` specs for a Liquify session,
/// honoring folder-group descendant & linked-mask inheritance. A linked mask follows its layer, so
/// vector layers whose lines cannot be warped keep their mask unless it is edited directly.
pub(crate) fn resolve_liquify_targets(
    doc: &Document,
    multi_layer: bool,
    explicit_layer_ids: Option<&[String]>,
    target_mask: bool,
) -> Result<Vec<(LayerId, bool, bool, u8)>, String> {
    let mut specs: Vec<(LayerId, bool, bool, u8)> = Vec::new();
    if target_mask {
        let seed_ids: Vec<String> = match explicit_layer_ids {
            Some(ids) if !ids.is_empty() => ids.to_vec(),
            _ => doc.active_layer_id.iter().cloned().collect(),
        };
        for id in seed_ids {
            let Some(l) = doc.layer(&id) else {
                continue;
            };
            if !l.grid.has_mask
                || l.is_mask_disabled()
                || doc.is_layer_effectively_locked(&l.meta.id)
            {
                continue;
            }
            let linked = l.meta.mask_linked.unwrap_or(true);
            let warp_mask = !l.grid.mask_tiles.is_empty();
            if !linked {
                push_or_merge_liquify_spec(
                    &mut specs,
                    l.meta.id.clone(),
                    false,
                    warp_mask,
                    l.grid.mask_default_value,
                );
            } else if l.meta.layer_type.is_folder_like() {
                push_or_merge_liquify_spec(
                    &mut specs,
                    l.meta.id.clone(),
                    false,
                    warp_mask,
                    l.grid.mask_default_value,
                );
                collect_folder_liquify_descendants(doc, &l.meta.id, true, &mut specs);
            } else {
                push_or_merge_liquify_spec(
                    &mut specs,
                    l.meta.id.clone(),
                    is_warpable(l),
                    warp_mask,
                    l.grid.mask_default_value,
                );
            }
        }
    } else if let Some(ids) = explicit_layer_ids {
        for id in ids {
            let Some(l) = doc.layer(id) else {
                continue;
            };
            if doc.is_layer_effectively_locked(&l.meta.id) {
                continue;
            }
            if l.meta.layer_type.is_folder_like() {
                if l.grid.has_mask
                    && l.meta.mask_linked.unwrap_or(true)
                    && !l.grid.mask_tiles.is_empty()
                {
                    push_or_merge_liquify_spec(
                        &mut specs,
                        l.meta.id.clone(),
                        false,
                        true,
                        l.grid.mask_default_value,
                    );
                }
                collect_folder_liquify_descendants(doc, &l.meta.id, true, &mut specs);
            } else if is_warpable(l) {
                let warp_mask = l.grid.has_mask
                    && l.meta.mask_linked.unwrap_or(true)
                    && !l.grid.mask_tiles.is_empty();
                push_or_merge_liquify_spec(
                    &mut specs,
                    l.meta.id.clone(),
                    true,
                    warp_mask,
                    l.grid.mask_default_value,
                );
            } else if !l.meta.layer_type.has_tiles()
                && l.grid.has_mask
                && l.meta.mask_linked.unwrap_or(true)
                && !l.grid.mask_tiles.is_empty()
            {
                push_or_merge_liquify_spec(
                    &mut specs,
                    l.meta.id.clone(),
                    false,
                    true,
                    l.grid.mask_default_value,
                );
            }
        }
    } else if multi_layer {
        for l in &doc.layers {
            if doc.is_layer_effectively_locked(&l.meta.id)
                || !doc.is_layer_effectively_visible(&l.meta.id)
                || Document::is_background_layer_id(&l.meta.id)
            {
                continue;
            }
            if is_warpable(l) {
                let warp_mask = l.grid.has_mask
                    && l.meta.mask_linked.unwrap_or(true)
                    && !l.grid.mask_tiles.is_empty();
                push_or_merge_liquify_spec(
                    &mut specs,
                    l.meta.id.clone(),
                    true,
                    warp_mask,
                    l.grid.mask_default_value,
                );
            } else if !l.meta.layer_type.has_tiles()
                && l.grid.has_mask
                && l.meta.mask_linked.unwrap_or(true)
                && !l.grid.mask_tiles.is_empty()
            {
                push_or_merge_liquify_spec(
                    &mut specs,
                    l.meta.id.clone(),
                    false,
                    true,
                    l.grid.mask_default_value,
                );
            }
        }
    } else if let Some(active_id) = doc.active_layer_id.as_deref() {
        if let Some(l) = doc.layer(active_id) {
            if !doc.is_layer_effectively_locked(&l.meta.id) {
                if l.meta.layer_type.is_folder_like() {
                    if l.grid.has_mask
                        && l.meta.mask_linked.unwrap_or(true)
                        && !l.grid.mask_tiles.is_empty()
                    {
                        push_or_merge_liquify_spec(
                            &mut specs,
                            l.meta.id.clone(),
                            false,
                            true,
                            l.grid.mask_default_value,
                        );
                    }
                    collect_folder_liquify_descendants(doc, &l.meta.id, true, &mut specs);
                } else if is_warpable(l) {
                    let warp_mask = l.grid.has_mask
                        && l.meta.mask_linked.unwrap_or(true)
                        && !l.grid.mask_tiles.is_empty();
                    push_or_merge_liquify_spec(
                        &mut specs,
                        l.meta.id.clone(),
                        true,
                        warp_mask,
                        l.grid.mask_default_value,
                    );
                }
            }
        }
    }

    if specs.is_empty() {
        return Err(if target_mask {
            "No editable layer mask available for Liquify".to_string()
        } else {
            "No editable raster layer available for Liquify".to_string()
        });
    }
    Ok(specs)
}

#[cfg(test)]
mod folder_mask_liquify_tests {
    use super::*;
    use crate::document::{CanvasColorMode, CanvasDimensions, LayerNode, LayerNodeMeta, LayerType};
    use crate::tiles::{RectI32, SparseLayerGrid, TileFormat};

    fn make_doc_with_masked_folder(linked: bool) -> Document {
        let dims = CanvasDimensions { width: 256, height: 256, dpi: 72 };
        let mut doc = Document::new_blank("doc-liq", "Liq", dims, CanvasColorMode::Color, "#ffffff", 60.0, 10);
        let mut folder_meta = LayerNodeMeta::new_folder("folder-1", "Group");
        folder_meta.has_mask = true;
        folder_meta.mask_enabled = Some(true);
        folder_meta.mask_linked = Some(linked);
        let mut folder_grid = SparseLayerGrid::new(TileFormat::Color32Bit);
        folder_grid.init_mask(255);
        folder_grid
            .write_mask8_rect(&vec![0u8; 16 * 16], RectI32::new(0, 0, 16, 16), None)
            .unwrap();

        let mut child_meta = LayerNodeMeta::new_raster("child-1", "Child");
        child_meta.parent_id = Some("folder-1".to_string());
        let child_grid = SparseLayerGrid::new(TileFormat::Color32Bit);

        let mut adj_meta = LayerNodeMeta::new_raster("adj-1", "Levels");
        adj_meta.layer_type = LayerType::Adjustment;
        adj_meta.parent_id = Some("folder-1".to_string());
        adj_meta.has_mask = true;
        adj_meta.mask_enabled = Some(true);
        adj_meta.mask_linked = Some(true);
        let mut adj_grid = SparseLayerGrid::new(TileFormat::Color32Bit);
        adj_grid.init_mask(255);
        adj_grid
            .write_mask8_rect(&vec![0u8; 8 * 8], RectI32::new(0, 0, 8, 8), None)
            .unwrap();

        doc.layers.insert(0, LayerNode { meta: adj_meta, grid: adj_grid });
        doc.layers.insert(0, LayerNode { meta: child_meta, grid: child_grid });
        doc.layers.insert(0, LayerNode { meta: folder_meta, grid: folder_grid });
        doc.active_layer_id = Some("folder-1".to_string());
        doc
    }

    #[test]
    fn target_mask_on_linked_folder_expands_descendants() {
        let doc = make_doc_with_masked_folder(true);
        let specs = resolve_liquify_targets(&doc, false, Some(&["folder-1".to_string()]), true).unwrap();
        assert!(specs.iter().any(|(id, r, m, _)| id == "folder-1" && !r && *m));
        assert!(specs.iter().any(|(id, r, _, _)| id == "child-1" && *r));
        assert!(specs.iter().any(|(id, r, m, _)| id == "adj-1" && !r && *m));
    }

    #[test]
    fn target_mask_on_unlinked_folder_warps_only_folder_mask() {
        let doc = make_doc_with_masked_folder(false);
        let specs = resolve_liquify_targets(&doc, false, Some(&["folder-1".to_string()]), true).unwrap();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].0, "folder-1");
        assert!(!specs[0].1);
        assert!(specs[0].2);
    }

    #[test]
    fn active_folder_and_multi_layer_include_linked_folder_mask() {
        let doc = make_doc_with_masked_folder(true);
        let cur_specs = resolve_liquify_targets(&doc, false, None, false).unwrap();
        assert!(cur_specs.iter().any(|(id, r, m, _)| id == "folder-1" && !r && *m));
        assert!(cur_specs.iter().any(|(id, r, _, _)| id == "child-1" && *r));

        let multi_specs = resolve_liquify_targets(&doc, true, None, false).unwrap();
        assert!(multi_specs.iter().any(|(id, r, m, _)| id == "folder-1" && !r && *m));
        assert!(multi_specs.iter().any(|(id, r, m, _)| id == "adj-1" && !r && *m));
    }

    #[test]
    fn a_vector_layer_with_lines_keeps_its_linked_mask() {
        let mut doc = make_doc_with_masked_folder(true);
        let child = doc.layers.iter_mut().find(|l| l.meta.id == "child-1").unwrap();
        child.meta.layer_type = LayerType::Vector;
        child.meta.vector_strokes = Some(serde_json::json!([]));
        child.meta.has_mask = true;
        child.meta.mask_linked = Some(true);
        child.grid.init_mask(255);
        child.grid.write_mask8_rect(&[0u8; 64], RectI32::new(0, 0, 8, 8), None).unwrap();

        let ids = |id: &str| [id.to_string()];
        let has_child = |specs: &[(LayerId, bool, bool, u8)]| specs.iter().any(|s| s.0 == "child-1");
        assert!(!has_child(&resolve_liquify_targets(&doc, false, None, false).unwrap()));
        assert!(!has_child(&resolve_liquify_targets(&doc, true, None, false).unwrap()));
        assert!(!has_child(&resolve_liquify_targets(&doc, false, Some(&ids("folder-1")), true).unwrap()));
        assert!(resolve_liquify_targets(&doc, false, Some(&ids("child-1")), false).is_err());
        // Its mask can still be warped on purpose.
        let own = resolve_liquify_targets(&doc, false, Some(&ids("child-1")), true).unwrap();
        assert_eq!(own, vec![("child-1".to_string(), false, true, 255)]);
    }
}
