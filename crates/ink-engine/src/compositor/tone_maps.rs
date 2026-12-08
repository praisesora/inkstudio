//! Equalized 1-bit screentone threshold maps.
//!
//! Every non-analytic screentone (the 24 Clip Studio Paint dot types, noise/sand tones,
//! paper textures and user-imported textures) is rendered by one rule:
//!
//! `ink = threshold(x, y) < density`
//!
//! where `threshold` is a periodic `R8` map whose values are *rank-equalized* (uniformly
//! distributed in `(0, 1)`). Equalization makes the inked area fraction equal the requested
//! density for any shape or texture, so a 40% heart tone covers exactly as much paper as a 40%
//! circle tone, and a 40% paper-grain tone matches both.
//!
//! - **Cell maps** (`cell:<shape>`, 256×256) tile the rational halftone lattice. Their raw value is
//!   the *gauge* of the dot shape (the smallest scale at which the scaled shape covers a texel,
//!   taken over the cell and its 8 neighbours), so dots grow as uniformly scaled copies of the
//!   shape and merge into their neighbours at high density, like CSP.
//! - **Texture maps** (`noise:<factor>`, `paper:<id>`, `tone:<id>`, `user:<hash>`) tile document
//!   space directly (optionally scaled/rotated) and give paper-grain / sand / photo-texture tones.
//!
//! Dots can also be *roughened* by a texture: the shader mixes the two uniform thresholds and maps
//! the mix back to a uniform distribution with the exact CDF of a sum of two uniforms
//! ([`sum_uniform_cdf`]), so roughening never changes the tone's density.

use crate::brush::procedural_tips::{cached_builtin_paper_mip_pyramid_r8, canonical_paper_id};
use crate::document::{LayerNodeMeta, ToneDotShape};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

/// Side length of every dot-shape cell map.
pub const CELL_MAP_SIZE: usize = 256;
/// Side length of procedural noise / built-in tone texture maps.
pub const NOISE_MAP_SIZE: usize = 512;
/// Largest side kept for user-imported textures.
pub const MAX_USER_TEXTURE_DIM: u32 = 2048;
/// Upper bound on user textures kept registered in one process.
const MAX_USER_TEXTURES: usize = 64;
/// Total raw byte budget across all registered user tone textures (64 MiB).
const MAX_USER_TEXTURES_BYTES: usize = 64 * 1024 * 1024;
/// Upper bound on cached generated maps.
const MAX_CACHED_MAPS: usize = 48;
/// Total byte budget across all cached generated threshold maps (32 MiB).
const MAX_CACHED_MAP_BYTES: usize = 32 * 1024 * 1024;

/// Shader map mode (`tone_flags2.x`).
pub const TONE_MODE_ANALYTIC: u32 = 0;
pub const TONE_MODE_CELL: u32 = 1;
pub const TONE_MODE_TEXTURE: u32 = 2;
pub const TONE_MODE_CELL_TEXTURE: u32 = 3;

/// A periodic, rank-equalized threshold map. `data[i] = floor(rank_i * 256 / N)`, so the
/// threshold of a texel is `(data + 0.5) / 256` and values are uniformly distributed.
#[derive(Debug)]
pub struct ToneMap {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl ToneMap {
    #[inline]
    fn texel(&self, x: i64, y: i64) -> f32 {
        let w = self.width as i64;
        let h = self.height as i64;
        let xi = x.rem_euclid(w) as usize;
        let yi = y.rem_euclid(h) as usize;
        self.data[yi * self.width as usize + xi] as f32
    }

    /// Bilinear periodic sample in raw `0..=255` units at texel-space position `(tx, ty)`
    /// (texel centers at `+0.5`). Mirrors `tone_sample_map` in the WGSL.
    pub fn sample_bilinear(&self, tx: f32, ty: f32) -> f32 {
        let px = tx - 0.5;
        let py = ty - 0.5;
        let x0 = px.floor();
        let y0 = py.floor();
        let fx = px - x0;
        let fy = py - y0;
        let (xi, yi) = (x0 as i64, y0 as i64);
        let a = self.texel(xi, yi);
        let b = self.texel(xi + 1, yi);
        let c = self.texel(xi, yi + 1);
        let d = self.texel(xi + 1, yi + 1);
        let top = a + (b - a) * fx;
        let bot = c + (d - c) * fx;
        top + (bot - top) * fy
    }
}

/// Uniform threshold in `(0, 1)` from a raw `0..=255` map sample.
#[inline]
pub fn raw_to_threshold(raw: f32) -> f32 {
    (raw + 0.5) / 256.0
}

/// CDF of `X = a·U1 + b·U2` for independent uniforms on `[0,1]` with `a + b = 1`.
/// Maps a weighted mix of two uniform thresholds back to a uniform threshold.
pub fn sum_uniform_cdf(x: f32, a: f32, b: f32) -> f32 {
    let lo = a.min(b);
    let hi = a.max(b).max(1e-4);
    if lo < 1e-4 {
        return (x / hi).clamp(0.0, 1.0);
    }
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let two_ab = 2.0 * a * b;
    if x < lo {
        x * x / two_ab
    } else if x < hi {
        (x - lo * 0.5) / hi
    } else {
        let y = 1.0 - x;
        1.0 - y * y / two_ab
    }
}

// =============================================================================
// Hashing & rank equalization
// =============================================================================

#[inline]
fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

#[inline]
fn hash_unit(x: u32, seed: u32) -> f32 {
    (hash_u32(x ^ seed.wrapping_mul(0x9E37_79B9)) >> 8) as f32 / 16_777_216.0
}

/// Rank-equalizes raw values into a uniform `u8` threshold map. Ties are broken by a hash so
/// symmetric shapes grow without directional bias.
fn equalize(raw: &[f32], seed: u32) -> Vec<u8> {
    let n = raw.len();
    let mut keyed: Vec<(f32, u32, u32)> = raw
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let v = if v.is_finite() { v } else { f32::MAX };
            (v, hash_u32(i as u32 ^ seed), i as u32)
        })
        .collect();
    keyed.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut out = vec![0u8; n];
    for (rank, &(_, _, i)) in keyed.iter().enumerate() {
        out[i as usize] = ((rank as u64 * 256) / n as u64).min(255) as u8;
    }
    out
}

// =============================================================================
// Dot shape geometry (unit cell [-0.5, 0.5]², x right, y down)
// =============================================================================

#[inline]
fn in_circle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> bool {
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

#[inline]
fn in_ellipse(x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32, rot: f32) -> bool {
    let (s, c) = rot.sin_cos();
    let dx = x - cx;
    let dy = y - cy;
    let lx = dx * c + dy * s;
    let ly = -dx * s + dy * c;
    (lx / rx).powi(2) + (ly / ry).powi(2) <= 1.0
}

#[inline]
fn in_capsule(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32, r: f32) -> bool {
    let (abx, aby) = (bx - ax, by - ay);
    let (apx, apy) = (x - ax, y - ay);
    let len2 = (abx * abx + aby * aby).max(1e-9);
    let t = ((apx * abx + apy * aby) / len2).clamp(0.0, 1.0);
    let dx = apx - abx * t;
    let dy = apy - aby * t;
    dx * dx + dy * dy <= r * r
}

fn in_polygon(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[inline]
fn in_radial(x: f32, y: f32, radius: impl Fn(f32) -> f32) -> bool {
    let r = (x * x + y * y).sqrt();
    // Angle measured clockwise from "up" (screen y is down).
    let theta = x.atan2(-y);
    r <= radius(theta)
}

fn star_polygon(points: usize, outer: f32, inner: f32, twist: f32) -> Vec<(f32, f32)> {
    let mut v = Vec::with_capacity(points * 2);
    for i in 0..points * 2 {
        let r = if i % 2 == 0 { outer } else { inner };
        let extra = if i % 2 == 0 { 0.0 } else { twist };
        let a = -PI * 0.5 + i as f32 * PI / points as f32 + extra;
        v.push((r * a.cos(), r * a.sin()));
    }
    v
}

static STAR_POLY: LazyLock<Vec<(f32, f32)>> = LazyLock::new(|| star_polygon(5, 0.5, 0.2, 0.0));
static NINJA_POLY: LazyLock<Vec<(f32, f32)>> =
    LazyLock::new(|| star_polygon(4, 0.5, 0.15, 0.28));
const GEM_POLY: [(f32, f32); 5] = [
    (-0.46, -0.14),
    (-0.26, -0.36),
    (0.26, -0.36),
    (0.46, -0.14),
    (0.0, 0.44),
];

/// Classic implicit heart; `(hx, hy)` with y pointing up.
#[inline]
fn heart_implicit(hx: f32, hy: f32) -> bool {
    let a = hx * hx + hy * hy - 1.0;
    a * a * a - hx * hx * hy * hy * hy <= 0.0
}

fn cherry_inside(x: f32, y: f32, stem: f32, berry: f32) -> bool {
    let apex = (0.04, -0.38);
    in_circle(x, y, -0.19, 0.24, berry)
        || in_circle(x, y, 0.18, 0.28, berry)
        || in_capsule(x, y, -0.17, 0.24 - berry * 0.8, apex.0, apex.1, stem)
        || in_capsule(x, y, 0.16, 0.28 - berry * 0.8, apex.0, apex.1, stem)
        || in_ellipse(x, y, 0.19, -0.37, 0.13, 0.05, -0.3)
}

fn clover_round_inside(x: f32, y: f32) -> bool {
    if in_circle(x, y, 0.0, 0.0, 0.09) || in_capsule(x, y, 0.0, 0.0, 0.12, 0.46, 0.028) {
        return true;
    }
    for k in 0..4 {
        let a = PI * 0.25 + k as f32 * PI * 0.5;
        let (dx, dy) = (a.cos(), a.sin());
        let (px, py) = (-dy, dx);
        let c = 0.21;
        if in_circle(x, y, dx * c + px * 0.075, dy * c + py * 0.075, 0.115)
            || in_circle(x, y, dx * c - px * 0.075, dy * c - py * 0.075, 0.115)
        {
            return true;
        }
    }
    false
}

fn clover_thin_inside(x: f32, y: f32) -> bool {
    if in_circle(x, y, 0.0, 0.0, 0.07) || in_capsule(x, y, 0.0, 0.0, 0.1, 0.46, 0.022) {
        return true;
    }
    for k in 0..4 {
        let a = PI * 0.25 + k as f32 * PI * 0.5;
        if in_ellipse(x, y, a.cos() * 0.23, a.sin() * 0.23, 0.21, 0.075, a) {
            return true;
        }
    }
    false
}

fn carrot_inside(x: f32, y: f32) -> bool {
    // Tapered root
    if (-0.12..=0.48).contains(&y) {
        let t = (y + 0.12) / 0.6;
        let half_w = 0.17 * (1.0 - t).max(0.0).powf(0.85);
        if x.abs() <= half_w {
            return true;
        }
    }
    in_ellipse(x, y, 0.0, -0.12, 0.17, 0.06, 0.0)
        || in_ellipse(x, y, 0.0, -0.32, 0.05, 0.16, 0.0)
        || in_ellipse(x, y, -0.11, -0.28, 0.045, 0.14, -0.45)
        || in_ellipse(x, y, 0.11, -0.28, 0.045, 0.14, 0.45)
}

/// Membership test of the unit-size dot shape. Returns `None` for shapes rendered without a
/// generic gauge (analytic / closed form / texture).
fn shape_inside(shape: ToneDotShape, x: f32, y: f32) -> bool {
    match shape {
        ToneDotShape::Star => in_polygon(x, y, &STAR_POLY),
        ToneDotShape::NinjaStar => in_polygon(x, y, &NINJA_POLY),
        ToneDotShape::Gem => in_polygon(x, y, &GEM_POLY),
        ToneDotShape::Asterisk => {
            let r = 0.075;
            let l = 0.46;
            (0..3).any(|k| {
                let a = -PI * 0.5 + k as f32 * PI / 3.0;
                let (dx, dy) = (a.cos() * l, a.sin() * l);
                in_capsule(x, y, -dx, -dy, dx, dy, r)
            })
        }
        ToneDotShape::SugarPlum => in_radial(x, y, |t| {
            let bump = 0.5 + 0.5 * (10.0 * t).cos();
            0.32 + 0.13 * bump * bump
        }),
        ToneDotShape::FlowerRound | ToneDotShape::FlowerMid | ToneDotShape::FlowerThin => {
            let k = match shape {
                ToneDotShape::FlowerRound => 0.45,
                ToneDotShape::FlowerMid => 1.3,
                _ => 3.5,
            };
            in_radial(x, y, move |t| 0.1 + 0.4 * (2.5 * t).cos().abs().powf(k))
        }
        ToneDotShape::CloverRound => clover_round_inside(x, y),
        ToneDotShape::CloverThin => clover_thin_inside(x, y),
        ToneDotShape::CherryRound => cherry_inside(x, y, 0.045, 0.17),
        ToneDotShape::CherryMid => cherry_inside(x, y, 0.03, 0.15),
        ToneDotShape::CherryThin => cherry_inside(x, y, 0.017, 0.13),
        ToneDotShape::Carrot => carrot_inside(x, y),
        ToneDotShape::Heart => heart_implicit(x * 2.6, -y * 2.6 + 0.2),
        ToneDotShape::Spades => {
            heart_implicit(x * 2.6, (y + 0.06) * 2.6)
                || in_polygon(x, y, &[(0.0, 0.08), (-0.15, 0.47), (0.15, 0.47)])
        }
        ToneDotShape::Clubs => {
            in_circle(x, y, 0.0, -0.21, 0.165)
                || in_circle(x, y, -0.2, 0.07, 0.165)
                || in_circle(x, y, 0.2, 0.07, 0.165)
                || in_circle(x, y, 0.0, 0.0, 0.09)
                || in_polygon(x, y, &[(0.0, 0.0), (-0.13, 0.47), (0.13, 0.47)])
        }
        _ => false,
    }
}

/// Closed-form spot value for the simple CSP shapes (smaller = inked earlier).
fn closed_form_spot(shape: ToneDotShape, u: f32, v: f32) -> Option<f32> {
    Some(match shape {
        ToneDotShape::Circle => (u * u + v * v).sqrt(),
        ToneDotShape::Euclidean => -((TAU * u).cos() + (TAU * v).cos()),
        ToneDotShape::Line => u.abs(),
        ToneDotShape::Diamond => u.abs() + v.abs(),
        ToneDotShape::Square => u.abs().max(v.abs()),
        // CSP "Cross": crossed lines (grid) that thicken with density.
        ToneDotShape::Cross => u.abs().min(v.abs()),
        // Elliptical dots that chain along the screen direction.
        ToneDotShape::Ellipse => ((u / 0.5).powi(2) + (v / 0.31).powi(2)).sqrt(),
        _ => return None,
    })
}

/// Smallest scale `s` with the point inside `s · shape` (∞ if never within `S_MAX`).
fn shape_gauge(shape: ToneDotShape, qx: f32, qy: f32) -> f32 {
    const STEPS: usize = 48;
    const S_MAX: f32 = 2.4;
    let mut prev = 0.0f32;
    for k in 1..=STEPS {
        let s = S_MAX * k as f32 / STEPS as f32;
        if shape_inside(shape, qx / s, qy / s) {
            let (mut lo, mut hi) = (prev, s);
            for _ in 0..8 {
                let mid = 0.5 * (lo + hi);
                if mid > 0.0 && shape_inside(shape, qx / mid, qy / mid) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return hi;
        }
        prev = s;
    }
    f32::INFINITY
}

fn shape_max_radius(shape: ToneDotShape) -> f32 {
    let n = 96;
    let mut max_r = 0.05f32;
    for iy in 0..n {
        for ix in 0..n {
            let x = -0.75 + 1.5 * (ix as f32 + 0.5) / n as f32;
            let y = -0.75 + 1.5 * (iy as f32 + 0.5) / n as f32;
            if shape_inside(shape, x, y) {
                max_r = max_r.max((x * x + y * y).sqrt());
            }
        }
    }
    max_r + 0.03
}

fn generate_cell_map(shape: ToneDotShape) -> ToneMap {
    let n = CELL_MAP_SIZE;
    let mut raw = vec![0.0f32; n * n];
    if closed_form_spot(shape, 0.0, 0.0).is_some() {
        for iy in 0..n {
            let v = (iy as f32 + 0.5) / n as f32 - 0.5;
            for ix in 0..n {
                let u = (ix as f32 + 0.5) / n as f32 - 0.5;
                raw[iy * n + ix] = closed_form_spot(shape, u, v).unwrap_or(0.0);
            }
        }
    } else {
        let r_max = shape_max_radius(shape);
        let mut centers: Vec<(f32, f32)> = Vec::with_capacity(9);
        for cy in -1..=1 {
            for cx in -1..=1 {
                centers.push((cx as f32, cy as f32));
            }
        }
        use rayon::prelude::*;
        raw.par_chunks_mut(n).enumerate().for_each(|(iy, row)| {
            let v = (iy as f32 + 0.5) / n as f32 - 0.5;
            for (ix, out) in row.iter_mut().enumerate() {
                let u = (ix as f32 + 0.5) / n as f32 - 0.5;
                let mut best = f32::INFINITY;
                for &(cx, cy) in &centers {
                    let qx = u - cx;
                    let qy = v - cy;
                    let lower = (qx * qx + qy * qy).sqrt() / r_max;
                    if lower >= best {
                        continue;
                    }
                    best = best.min(shape_gauge(shape, qx, qy));
                }
                *out = if best.is_finite() {
                    best
                } else {
                    // Never covered by any grown copy: fill last, nearest-to-centre first.
                    100.0 + (u * u + v * v).sqrt()
                };
            }
        });
    }
    ToneMap {
        width: n as u32,
        height: n as u32,
        data: equalize(&raw, 0xC311 ^ shape as u32),
    }
}

// =============================================================================
// Texture maps (noise, built-in papers, procedural tone textures, user textures)
// =============================================================================

fn gaussian_blur_periodic(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    if sigma < 0.3 {
        return src.to_vec();
    }
    let radius = (sigma * 3.0).ceil() as isize;
    let kernel: Vec<f32> = (-radius..=radius)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum: f32 = kernel.iter().sum();
    let kernel: Vec<f32> = kernel.iter().map(|k| k / sum).collect();
    let mut tmp = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (ki, k) in kernel.iter().enumerate() {
                let sx = (x as isize + ki as isize - radius).rem_euclid(w as isize) as usize;
                acc += src[y * w + sx] * k;
            }
            tmp[y * w + x] = acc;
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (ki, k) in kernel.iter().enumerate() {
                let sy = (y as isize + ki as isize - radius).rem_euclid(h as isize) as usize;
                acc += tmp[sy * w + x] * k;
            }
            out[y * w + x] = acc;
        }
    }
    out
}

/// Sand / noise tone: white noise clumped by a gaussian whose width grows with `factor`.
fn generate_noise_map(factor_q: u32) -> ToneMap {
    let n = NOISE_MAP_SIZE;
    let white: Vec<f32> = (0..n * n).map(|i| hash_unit(i as u32, 0x5A4D)).collect();
    let f = factor_q as f32 / 100.0;
    let sigma = 0.25 + 3.2 * f.powf(1.4);
    let blurred = gaussian_blur_periodic(&white, n, n, sigma);
    // Keep a touch of fine grain so even clumpy noise has crisp edges.
    let raw: Vec<f32> = blurred
        .iter()
        .zip(white.iter())
        .map(|(b, w)| b + (w - 0.5) * 0.02 * (1.0 - f))
        .collect();
    ToneMap {
        width: n as u32,
        height: n as u32,
        data: equalize(&raw, 0x0153 ^ factor_q),
    }
}

/// Periodic Worley `F2 - F1` pebble / leather grain field (`cells` per side).
fn worley_pebble(n: usize, cells: usize, seed: u32) -> Vec<f32> {
    let mut pts = vec![(0.0f32, 0.0f32); cells * cells];
    for cy in 0..cells {
        for cx in 0..cells {
            let i = (cy * cells + cx) as u32;
            pts[cy * cells + cx] = (
                cx as f32 + 0.1 + 0.8 * hash_unit(i * 2, seed),
                cy as f32 + 0.1 + 0.8 * hash_unit(i * 2 + 1, seed),
            );
        }
    }
    let scale = cells as f32 / n as f32;
    let mut out = vec![0.0f32; n * n];
    for y in 0..n {
        for x in 0..n {
            let gx = (x as f32 + 0.5) * scale;
            let gy = (y as f32 + 0.5) * scale;
            let bx = gx.floor() as isize;
            let by = gy.floor() as isize;
            let (mut d1, mut d2) = (9.0f32, 9.0f32);
            for oy in -1..=1 {
                for ox in -1..=1 {
                    let cx = bx + ox;
                    let cy = by + oy;
                    let wx = cx.rem_euclid(cells as isize) as usize;
                    let wy = cy.rem_euclid(cells as isize) as usize;
                    let (px, py) = pts[wy * cells + wx];
                    let px = px + (cx - wx as isize) as f32;
                    let py = py + (cy - wy as isize) as f32;
                    let d = (gx - px).powi(2) + (gy - py).powi(2);
                    if d < d1 {
                        d2 = d1;
                        d1 = d;
                    } else if d < d2 {
                        d2 = d;
                    }
                }
            }
            // Low inside pebble domes, high in the crevices between them.
            out[y * n + x] = -(d2.sqrt() - d1.sqrt());
        }
    }
    out
}

fn generate_builtin_tone_texture(id: &str) -> Option<ToneMap> {
    let n = NOISE_MAP_SIZE;
    let raw: Vec<f32> = match id {
        // Leather / pebbled grain (like the reference "cig" tone).
        "pebble" => {
            let big = worley_pebble(n, 72, 0x1EA7);
            let grain: Vec<f32> = (0..n * n).map(|i| hash_unit(i as u32, 0x77)).collect();
            big.iter().zip(grain.iter()).map(|(b, g)| b + 0.05 * g).collect()
        }
        "coarse-pebble" => {
            let big = worley_pebble(n, 36, 0x2EB1);
            let grain: Vec<f32> = (0..n * n).map(|i| hash_unit(i as u32, 0x78)).collect();
            big.iter().zip(grain.iter()).map(|(b, g)| b + 0.08 * g).collect()
        }
        // Multi-octave paper fibre grain.
        "grain" => {
            let white: Vec<f32> = (0..n * n).map(|i| hash_unit(i as u32, 0x6A11)).collect();
            let b1 = gaussian_blur_periodic(&white, n, n, 0.8);
            let b2 = gaussian_blur_periodic(&white, n, n, 3.0);
            b1.iter().zip(b2.iter()).map(|(a, b)| a + 1.6 * b).collect()
        }
        // Fine ragged print grain: roughens dot edges like ink on rough paper.
        "rough" => {
            let white: Vec<f32> = (0..n * n).map(|i| hash_unit(i as u32, 0x9F0B)).collect();
            let b1 = gaussian_blur_periodic(&white, n, n, 0.7);
            let b2 = gaussian_blur_periodic(&white, n, n, 1.8);
            b1.iter().zip(b2.iter()).map(|(a, b)| a + 1.2 * b).collect()
        }
        // Soft cloudy mottling.
        "cloud" => {
            let white: Vec<f32> = (0..n * n).map(|i| hash_unit(i as u32, 0xC10D)).collect();
            let b1 = gaussian_blur_periodic(&white, n, n, 2.0);
            let b2 = gaussian_blur_periodic(&white, n, n, 9.0);
            b1.iter().zip(b2.iter()).map(|(a, b)| 0.25 * a + 4.0 * b).collect()
        }
        _ => return None,
    };
    Some(ToneMap {
        width: n as u32,
        height: n as u32,
        data: equalize(&raw, 0xB117),
    })
}

fn generate_paper_tone_map(paper_id: &str) -> Option<ToneMap> {
    let mips = cached_builtin_paper_mip_pyramid_r8(paper_id)?;
    let (w, h, ref r8) = mips[0];
    let raw: Vec<f32> = r8.iter().map(|&v| v as f32).collect();
    // Paper height fields carry broad unevenness that would threshold into blotches; keep the tooth.
    let flat = flatten_texture(&raw, w, h, PAPER_FLATTEN_RADIUS);
    Some(ToneMap {
        width: w,
        height: h,
        data: equalize(&flat, 0x9A9E),
    })
}

const PAPER_FLATTEN_RADIUS: u32 = 10;

/// Periodic box blur (two passes ≈ triangle filter) of a `w × h` field.
fn blur_periodic(src: &[f32], w: u32, h: u32, r: u32) -> Vec<f32> {
    let (wu, hu) = (w as usize, h as usize);
    let r = (r as usize).min(wu.min(hu).saturating_sub(1) / 2).max(1);
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut a = src.to_vec();
    let mut b = vec![0f32; a.len()];
    for _ in 0..2 {
        // Horizontal.
        for y in 0..hu {
            let row = &a[y * wu..(y + 1) * wu];
            let mut acc: f32 = (0..=2 * r).map(|k| row[(k + wu - r) % wu]).sum();
            for x in 0..wu {
                b[y * wu + x] = acc * norm;
                acc += row[(x + r + 1) % wu] - row[(x + wu - r) % wu];
            }
        }
        // Vertical.
        for x in 0..wu {
            let mut acc: f32 = (0..=2 * r).map(|k| b[((k + hu - r) % hu) * wu + x]).sum();
            for y in 0..hu {
                a[y * wu + x] = acc * norm;
                acc += b[((y + r + 1) % hu) * wu + x] - b[((y + hu - r) % hu) * wu + x];
            }
        }
    }
    a
}

/// Local contrast normalisation: removes uneven lighting / large blotches and evens out contrast
/// (e.g. the cross-faded seam band) while keeping grain finer than `radius` texels.
fn flatten_texture(src: &[f32], w: u32, h: u32, radius: u32) -> Vec<f32> {
    if w < 4 || h < 4 {
        return src.to_vec();
    }
    let mean = blur_periodic(src, w, h, radius);
    let dev: Vec<f32> = src.iter().zip(&mean).map(|(v, m)| (v - m) * (v - m)).collect();
    let var = blur_periodic(&dev, w, h, radius.saturating_mul(2));
    src.iter()
        .zip(&mean)
        .zip(&var)
        .map(|((v, m), s2)| (v - m) / (s2.max(0.0).sqrt() + 2.0))
        .collect()
}

/// Flattened texture back to 8-bit (z-scores mapped around mid gray).
fn flatten_gray_u8(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let radius = (w.min(h) / 24).clamp(6, 32);
    let f: Vec<f32> = src.iter().map(|&v| v as f32).collect();
    flatten_texture(&f, w, h, radius)
        .into_iter()
        .map(|z| (128.0 + z * 42.0).round().clamp(0.0, 255.0) as u8)
        .collect()
}

/// A user-imported grayscale texture (already downscaled / made seamless).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToneTextureSource {
    pub name: String,
    pub width: u32,
    pub height: u32,
    #[serde(skip)]
    pub gray: Vec<u8>,
}

static USER_TEXTURES: LazyLock<RwLock<HashMap<String, (Arc<ToneTextureSource>, AtomicU64)>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static USER_TEX_CLOCK: AtomicU64 = AtomicU64::new(1);
static MAP_CACHE: LazyLock<RwLock<HashMap<String, (Arc<ToneMap>, AtomicU64)>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static MAP_CLOCK: AtomicU64 = AtomicU64::new(1);
static REGISTRY_GENERATION: AtomicU64 = AtomicU64::new(1);

fn evict_user_textures_lru(
    reg: &mut HashMap<String, (Arc<ToneTextureSource>, AtomicU64)>,
    incoming_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
) -> Vec<String> {
    let mut evicted = Vec::new();
    let mut total_bytes: usize = reg.values().map(|(s, _)| s.gray.len()).sum();
    while !reg.is_empty()
        && (reg.len() >= max_entries || total_bytes.saturating_add(incoming_bytes) > max_bytes)
    {
        let Some(oldest) = reg
            .iter()
            .min_by_key(|(_, (_, ts))| ts.load(Ordering::Relaxed))
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        if let Some((removed, _)) = reg.remove(&oldest) {
            total_bytes = total_bytes.saturating_sub(removed.gray.len());
            evicted.push(oldest);
        }
    }
    evicted
}

fn evict_map_cache_lru(
    cache: &mut HashMap<String, (Arc<ToneMap>, AtomicU64)>,
    incoming_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
) {
    let mut total_bytes: usize = cache.values().map(|(m, _)| m.data.len()).sum();
    while !cache.is_empty()
        && (cache.len() >= max_entries || total_bytes.saturating_add(incoming_bytes) > max_bytes)
    {
        // Prefer evicting non-`cell:` maps first (dot cell maps are small 64 KiB and costly to
        // raymarch); fall back to the oldest entry overall so the budget is always enforced.
        let oldest = cache
            .iter()
            .filter(|(k, _)| !k.starts_with("cell:"))
            .min_by_key(|(_, (_, ts))| ts.load(Ordering::Relaxed))
            .or_else(|| {
                cache
                    .iter()
                    .min_by_key(|(_, (_, ts))| ts.load(Ordering::Relaxed))
            })
            .map(|(k, _)| k.clone());
        let Some(oldest) = oldest else {
            break;
        };
        if let Some((removed, _)) = cache.remove(&oldest) {
            total_bytes = total_bytes.saturating_sub(removed.data.len());
        }
    }
}

/// Bumped whenever a user texture is registered, so composite caches re-render layers that
/// were drawn with a fallback before their texture arrived.
pub fn registry_generation() -> u64 {
    REGISTRY_GENERATION.load(Ordering::Relaxed)
}

/// Bilinear downscale of an 8-bit gray image.
fn resize_gray(src: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (nw * nh) as usize];
    // Box-filter average for clean downscales.
    let sx = w as f32 / nw as f32;
    let sy = h as f32 / nh as f32;
    for y in 0..nh {
        let y0 = (y as f32 * sy) as u32;
        let y1 = (((y + 1) as f32 * sy) as u32).clamp(y0 + 1, h);
        for x in 0..nw {
            let x0 = (x as f32 * sx) as u32;
            let x1 = (((x + 1) as f32 * sx) as u32).clamp(x0 + 1, w);
            let mut acc = 0u32;
            let mut cnt = 0u32;
            for yy in y0..y1 {
                let row = (yy * w) as usize;
                for xx in x0..x1 {
                    acc += src[row + xx as usize] as u32;
                    cnt += 1;
                }
            }
            out[(y * nw + x) as usize] = (acc / cnt.max(1)) as u8;
        }
    }
    out
}

/// Makes a non-tiling image tile seamlessly by cross-fading it with its half-offset copy near the
/// borders (the half-offset copy is continuous across the wrap seam).
fn make_seamless(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (wu, hu) = (w as usize, h as usize);
    let mut out = vec![0u8; wu * hu];
    for y in 0..hu {
        let ty = (y as f32 + 0.5) / hu as f32;
        let ey = (ty.min(1.0 - ty) * 2.0).clamp(0.0, 1.0); // 0 at border, 1 at centre
        for x in 0..wu {
            let tx = (x as f32 + 0.5) / wu as f32;
            let ex = (tx.min(1.0 - tx) * 2.0).clamp(0.0, 1.0);
            let edge = ex.min(ey);
            // Smooth weight: original in the middle, shifted copy at the borders.
            let wgt = (edge * 2.2).clamp(0.0, 1.0);
            let wgt = wgt * wgt * (3.0 - 2.0 * wgt);
            let a = src[y * wu + x] as f32;
            let b = src[((y + hu / 2) % hu) * wu + (x + wu / 2) % wu] as f32;
            out[y * wu + x] = (b + (a - b) * wgt).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Registers (or replaces) a user texture under `id` (`user:<hash>`).
/// `gray` is one byte per pixel (`width * height`). Large images are downscaled to
/// [`MAX_USER_TEXTURE_DIM`]; `seamless` cross-fades the borders so the texture tiles; `flatten`
/// removes uneven lighting / broad blotches (scans, photos) so only the grain drives the tone.
pub fn register_user_tone_texture(
    id: &str,
    name: &str,
    width: u32,
    height: u32,
    gray: Vec<u8>,
    seamless: bool,
    flatten: bool,
) -> Result<(), String> {
    let id = id.trim();
    if !id.starts_with("user:") || id.len() < 6 {
        return Err("tone texture id must look like `user:<hash>`".to_string());
    }
    if width == 0 || height == 0 || gray.len() != (width as usize) * (height as usize) {
        return Err(format!(
            "tone texture `{id}`: expected {}x{} gray bytes, got {}",
            width,
            height,
            gray.len()
        ));
    }
    let (mut w, mut h, mut data) = (width, height, gray);
    let max_dim = w.max(h);
    if max_dim > MAX_USER_TEXTURE_DIM {
        let k = MAX_USER_TEXTURE_DIM as f32 / max_dim as f32;
        let nw = ((w as f32 * k).round() as u32).max(1);
        let nh = ((h as f32 * k).round() as u32).max(1);
        data = resize_gray(&data, w, h, nw, nh);
        w = nw;
        h = nh;
    }
    if seamless && w >= 8 && h >= 8 {
        data = make_seamless(&data, w, h);
    }
    if flatten && w >= 16 && h >= 16 {
        data = flatten_gray_u8(&data, w, h);
    }
    let _ = insert_user_tone_texture_tracked(
        id,
        ToneTextureSource {
            name: name.chars().take(120).collect(),
            width: w,
            height: h,
            gray: data,
        },
    );
    Ok(())
}

/// Same as [`register_user_tone_texture`], returning any LRU-evicted `user:*` texture IDs so
/// cross-boundary JS caches (`registeredToneTextureIds`) can stay in sync and re-upload on demand.
pub fn register_user_tone_texture_tracked(
    id: &str,
    name: &str,
    width: u32,
    height: u32,
    gray: Vec<u8>,
    seamless: bool,
    flatten: bool,
) -> Result<Vec<String>, String> {
    if !id.starts_with("user:") || id.len() > 96 {
        return Err("User tone texture id must start with 'user:'".to_string());
    }
    if width == 0 || height == 0 {
        return Err("Tone texture must have non-zero dimensions".to_string());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "Tone texture dimensions overflow".to_string())?;
    if gray.len() != expected {
        return Err(format!(
            "Tone texture byte count {} does not match {}x{}",
            gray.len(),
            width,
            height
        ));
    }
    let mut w = width;
    let mut h = height;
    let mut data = gray;
    let max_dim = w.max(h);
    if max_dim > MAX_USER_TEXTURE_DIM {
        let k = MAX_USER_TEXTURE_DIM as f32 / max_dim as f32;
        let nw = ((w as f32 * k).round() as u32).max(1);
        let nh = ((h as f32 * k).round() as u32).max(1);
        data = resize_gray(&data, w, h, nw, nh);
        w = nw;
        h = nh;
    }
    if seamless && w >= 8 && h >= 8 {
        data = make_seamless(&data, w, h);
    }
    if flatten && w >= 16 && h >= 16 {
        data = flatten_gray_u8(&data, w, h);
    }
    Ok(insert_user_tone_texture_tracked(
        id,
        ToneTextureSource {
            name: name.chars().take(120).collect(),
            width: w,
            height: h,
            gray: data,
        },
    ))
}

/// Inserts an already-processed source (e.g. restored from a `.ink` file) without reprocessing.
pub fn insert_user_tone_texture(id: &str, src: ToneTextureSource) {
    let _ = insert_user_tone_texture_tracked(id, src);
}

fn insert_user_tone_texture_tracked(id: &str, src: ToneTextureSource) -> Vec<String> {
    if src.width == 0 || src.height == 0 || src.gray.len() != (src.width * src.height) as usize {
        return Vec::new();
    }
    let tick = USER_TEX_CLOCK.fetch_add(1, Ordering::Relaxed);
    let evicted_keys = {
        let mut reg = USER_TEXTURES.write();
        if let Some((existing, ts)) = reg.get(id) {
            if existing.width == src.width
                && existing.height == src.height
                && existing.gray == src.gray
            {
                ts.store(tick, Ordering::Relaxed);
                return Vec::new();
            }
        }
        reg.remove(id);
        let evicted = evict_user_textures_lru(
            &mut reg,
            src.gray.len(),
            MAX_USER_TEXTURES,
            MAX_USER_TEXTURES_BYTES,
        );
        reg.insert(id.to_string(), (Arc::new(src), AtomicU64::new(tick)));
        evicted
    };
    {
        let mut cache = MAP_CACHE.write();
        cache.remove(id);
        for evicted_id in &evicted_keys {
            cache.remove(evicted_id);
        }
    }
    REGISTRY_GENERATION.fetch_add(1, Ordering::Relaxed);
    evicted_keys
}

#[cfg(test)]
pub(crate) fn remove_user_tone_texture_for_test(id: &str) {
    USER_TEXTURES.write().remove(id);
    MAP_CACHE.write().remove(id);
}

/// Returns the registered source of a user texture (for `.ink` embedding) and refreshes its LRU recency.
pub fn user_tone_texture(id: &str) -> Option<Arc<ToneTextureSource>> {
    let reg = USER_TEXTURES.read();
    let (src, ts) = reg.get(id)?;
    ts.store(
        USER_TEX_CLOCK.fetch_add(1, Ordering::Relaxed),
        Ordering::Relaxed,
    );
    Some(Arc::clone(src))
}

/// Whether a texture key can currently be resolved to a map.
pub fn texture_key_available(key: &str) -> bool {
    if key.starts_with("user:") {
        let reg = USER_TEXTURES.read();
        if let Some((_, ts)) = reg.get(key) {
            ts.store(
                USER_TEX_CLOCK.fetch_add(1, Ordering::Relaxed),
                Ordering::Relaxed,
            );
            return true;
        }
        return false;
    }
    if let Some(p) = key.strip_prefix("paper:") {
        return canonical_paper_id(p).is_some();
    }
    if let Some(t) = key.strip_prefix("tone:") {
        return matches!(t, "pebble" | "coarse-pebble" | "grain" | "rough" | "cloud");
    }
    key.starts_with("noise:") || key.starts_with("cell:")
}

fn shape_slug(shape: ToneDotShape) -> &'static str {
    match shape {
        ToneDotShape::Circle => "circle",
        ToneDotShape::Euclidean => "euclidean",
        ToneDotShape::Line => "line",
        ToneDotShape::Diamond => "diamond",
        ToneDotShape::Square => "square",
        ToneDotShape::Cross => "cross",
        ToneDotShape::Ellipse => "ellipse",
        ToneDotShape::Noise => "noise",
        ToneDotShape::SugarPlum => "sugar-plum",
        ToneDotShape::Asterisk => "asterisk",
        ToneDotShape::Star => "star",
        ToneDotShape::Carrot => "carrot",
        ToneDotShape::CherryRound => "cherry-round",
        ToneDotShape::CherryMid => "cherry-mid",
        ToneDotShape::CherryThin => "cherry-thin",
        ToneDotShape::FlowerRound => "flower-round",
        ToneDotShape::FlowerMid => "flower-mid",
        ToneDotShape::FlowerThin => "flower-thin",
        ToneDotShape::CloverRound => "clover-round",
        ToneDotShape::CloverThin => "clover-thin",
        ToneDotShape::NinjaStar => "ninja-star",
        ToneDotShape::Gem => "gem",
        ToneDotShape::Heart => "heart",
        ToneDotShape::Clubs => "clubs",
        ToneDotShape::Spades => "spades",
        ToneDotShape::Texture => "texture",
    }
}

fn shape_from_slug(slug: &str) -> Option<ToneDotShape> {
    serde_json::from_value(serde_json::Value::String(slug.to_string())).ok()
}

fn generate_map_for_key(key: &str) -> Option<ToneMap> {
    if let Some(slug) = key.strip_prefix("cell:") {
        let shape = shape_from_slug(slug)?;
        if matches!(shape, ToneDotShape::Noise | ToneDotShape::Texture) {
            return None;
        }
        return Some(generate_cell_map(shape));
    }
    if let Some(q) = key.strip_prefix("noise:") {
        let q: u32 = q.parse().ok()?;
        return Some(generate_noise_map(q.min(100)));
    }
    if let Some(p) = key.strip_prefix("paper:") {
        return generate_paper_tone_map(p);
    }
    if let Some(t) = key.strip_prefix("tone:") {
        return generate_builtin_tone_texture(t);
    }
    if key.starts_with("user:") {
        let src = user_tone_texture(key)?;
        let raw: Vec<f32> = src.gray.iter().map(|&g| g as f32).collect();
        return Some(ToneMap {
            width: src.width,
            height: src.height,
            data: equalize(&raw, 0x05E5),
        });
    }
    None
}

/// Process-wide cached threshold map for a key (`cell:*`, `noise:*`, `paper:*`, `tone:*`, `user:*`).
pub fn tone_map(key: &str) -> Option<Arc<ToneMap>> {
    let tick = MAP_CLOCK.fetch_add(1, Ordering::Relaxed);
    {
        let cache = MAP_CACHE.read();
        if let Some((hit, ts)) = cache.get(key) {
            ts.store(tick, Ordering::Relaxed);
            return Some(Arc::clone(hit));
        }
    }
    let map = Arc::new(generate_map_for_key(key)?);
    let mut cache = MAP_CACHE.write();
    if let Some((hit, ts)) = cache.get(key) {
        ts.store(tick, Ordering::Relaxed);
        return Some(Arc::clone(hit));
    }
    evict_map_cache_lru(
        &mut cache,
        map.data.len(),
        MAX_CACHED_MAPS,
        MAX_CACHED_MAP_BYTES,
    );
    let entry = cache
        .entry(key.to_string())
        .or_insert_with(|| (Arc::clone(&map), AtomicU64::new(tick)));
    Some(Arc::clone(&entry.0))
}

// =============================================================================
// Per-layer resolution (shared by the GPU compositor and the CPU reference)
// =============================================================================

/// Fully resolved screentone parameters of one layer.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTone {
    /// `TONE_MODE_*`.
    pub mode: u32,
    /// Analytic shape code (`0..=3`) for `TONE_MODE_ANALYTIC`.
    pub analytic_code: u32,
    pub cell_key: Option<String>,
    pub texture_key: Option<String>,
    /// Document pixels per texture texel.
    pub texel_px: f32,
    /// Texture weight in `[0, 1]` for `TONE_MODE_CELL_TEXTURE`.
    pub mix: f32,
    pub invert: bool,
    pub offset: [f32; 2],
    pub reflect_opacity: bool,
}

/// Quantized noise factor key (`noise:<0..=100 step 5>`).
pub fn noise_key(factor: f32) -> String {
    let q = ((factor.clamp(0.0, 100.0) / 5.0).round() * 5.0) as u32;
    format!("noise:{q}")
}

/// Plain parameters of a tone, independent of `LayerNodeMeta` (used by swatch previews).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToneParams {
    #[serde(default)]
    pub dot_shape: ToneDotShape,
    #[serde(default = "default_frequency")]
    pub frequency: f32,
    #[serde(default = "default_angle")]
    pub angle: f32,
    #[serde(default)]
    pub noise_size: Option<f32>,
    #[serde(default)]
    pub noise_factor: Option<f32>,
    #[serde(default)]
    pub offset_x: Option<f32>,
    #[serde(default)]
    pub offset_y: Option<f32>,
    #[serde(default)]
    pub texture_id: Option<String>,
    #[serde(default)]
    pub texture_scale: Option<f32>,
    #[serde(default)]
    pub texture_mix: Option<f32>,
    #[serde(default)]
    pub texture_invert: Option<bool>,
}

fn default_frequency() -> f32 {
    60.0
}
fn default_angle() -> f32 {
    45.0
}

impl ToneParams {
    pub fn from_meta(m: &LayerNodeMeta) -> Self {
        Self {
            dot_shape: m.tone_dot_shape.unwrap_or_default(),
            frequency: m.tone_frequency.unwrap_or(60.0),
            angle: m.tone_angle.unwrap_or(45.0),
            noise_size: m.tone_noise_size,
            noise_factor: m.tone_noise_factor,
            offset_x: m.tone_offset_x,
            offset_y: m.tone_offset_y,
            texture_id: m.tone_texture_id.clone(),
            texture_scale: m.tone_texture_scale,
            texture_mix: m.tone_texture_mix,
            texture_invert: m.tone_texture_invert,
        }
    }

    pub fn resolve(&self) -> ResolvedTone {
        let shape = self.dot_shape;
        let offset = [
            self.offset_x.unwrap_or(0.0).clamp(-100_000.0, 100_000.0),
            self.offset_y.unwrap_or(0.0).clamp(-100_000.0, 100_000.0),
        ];
        let invert = self.texture_invert.unwrap_or(false);
        let tex_scale = (self.texture_scale.unwrap_or(100.0).clamp(10.0, 800.0)) / 100.0;
        let tex_id = self
            .texture_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut out = ResolvedTone {
            mode: TONE_MODE_ANALYTIC,
            analytic_code: 0,
            cell_key: None,
            texture_key: None,
            texel_px: 1.0,
            mix: 0.0,
            invert,
            offset,
            reflect_opacity: true,
        };
        match shape {
            ToneDotShape::Noise => {
                out.mode = TONE_MODE_TEXTURE;
                out.texture_key = Some(noise_key(self.noise_factor.unwrap_or(30.0)));
                out.texel_px = self.noise_size.unwrap_or(2.0).clamp(0.5, 32.0);
                out.invert = false;
            }
            ToneDotShape::Texture => {
                out.mode = TONE_MODE_TEXTURE;
                let key = tex_id
                    .filter(|k| texture_key_available(k))
                    .unwrap_or_else(|| "tone:pebble".to_string());
                out.texture_key = Some(key);
                out.texel_px = tex_scale;
            }
            _ => {
                let mix = (self.texture_mix.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
                let tex_key = tex_id.filter(|k| texture_key_available(k));
                if mix > 0.001 && tex_key.is_some() {
                    out.mode = TONE_MODE_CELL_TEXTURE;
                    out.cell_key = Some(format!("cell:{}", shape_slug(shape)));
                    out.texture_key = tex_key;
                    out.texel_px = tex_scale;
                    out.mix = mix;
                } else if let Some(code) = shape.analytic_code() {
                    out.mode = TONE_MODE_ANALYTIC;
                    out.analytic_code = code;
                } else {
                    out.mode = TONE_MODE_CELL;
                    out.cell_key = Some(format!("cell:{}", shape_slug(shape)));
                }
            }
        }
        out
    }
}

/// Hashes the extended screentone parameters (plus whether the texture is resolvable yet) for
/// composite-cache signatures.
pub fn hash_tone_extras<H: std::hash::Hasher>(m: &LayerNodeMeta, h: &mut H) {
    use std::hash::Hash;
    let r = resolve_layer_tone(m);
    r.mode.hash(h);
    r.analytic_code.hash(h);
    r.cell_key.hash(h);
    r.texture_key.hash(h);
    r.texel_px.to_bits().hash(h);
    r.mix.to_bits().hash(h);
    r.invert.hash(h);
    r.offset[0].to_bits().hash(h);
    r.offset[1].to_bits().hash(h);
    r.reflect_opacity.hash(h);
    if let Some(k) = r.texture_key.as_deref() {
        texture_key_available(k).hash(h);
    }
}

/// Resolves the screentone of a layer.
pub fn resolve_layer_tone(meta: &LayerNodeMeta) -> ResolvedTone {
    let mut r = ToneParams::from_meta(meta).resolve();
    r.reflect_opacity = meta.tone_reflect_opacity.unwrap_or(true);
    r
}

// =============================================================================
// CPU reference evaluator (swatch previews & tests). Mirrors `SCREENTONE_WGSL`.
// =============================================================================

/// Rational-lattice basis `(a, b, denom)` identical to the shader / TS engine.
pub fn rational_basis(cell_size: f32, angle_rad: f32) -> (f32, f32, f32) {
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let safe = cell_size.max(2.0);
    let mut a = (safe * cos_a + 0.5).floor();
    let mut b = (safe * sin_a + 0.5).floor();
    if a * a + b * b < 4.0 {
        let fb = (safe + 0.5).floor().max(2.0);
        if cos_a.abs() >= sin_a.abs() {
            a = if cos_a >= 0.0 { fb } else { -fb };
            b = 0.0;
        } else {
            a = 0.0;
            b = if sin_a >= 0.0 { fb } else { -fb };
        }
    }
    (a, b, a * a + b * b)
}

#[inline]
fn glsl_mod(x: f32, y: f32) -> f32 {
    x - y * (x / y).floor()
}

/// CPU screentone evaluator with resolved maps.
pub struct ToneEvaluator {
    pub resolved: ResolvedTone,
    a: f32,
    b: f32,
    denom: f32,
    angle_rad: f32,
    cell: Option<Arc<ToneMap>>,
    texture: Option<Arc<ToneMap>>,
}

impl ToneEvaluator {
    pub fn new(params: &ToneParams, dpi: f32) -> Self {
        let resolved = params.resolve();
        let cell_size = (dpi.max(1.0) / params.frequency.max(1.0)).max(3.5);
        let angle_rad = params.angle.to_radians();
        let (a, b, denom) = rational_basis(cell_size, angle_rad);
        let cell = resolved.cell_key.as_deref().and_then(tone_map);
        let texture = resolved.texture_key.as_deref().and_then(tone_map);
        Self {
            resolved,
            a,
            b,
            denom,
            angle_rad,
            cell,
            texture,
        }
    }

    /// 1-bit ink decision at integer document pixel `(x, y)` for `density` in `[0, 1]`.
    pub fn ink(&self, x: i64, y: i64, density: f32) -> bool {
        if density <= 0.001 {
            return false;
        }
        if density >= 0.999 {
            return true;
        }
        let r = &self.resolved;
        let px = (x as f32 + r.offset[0].floor()) as f32;
        let py = (y as f32 + r.offset[1].floor()) as f32;
        let cell_uv = || {
            let xr = px * self.a - py * self.b;
            let yr = px * self.b + py * self.a;
            (
                glsl_mod(xr, self.denom) / self.denom - 0.5,
                glsl_mod(yr, self.denom) / self.denom - 0.5,
            )
        };
        let tex_threshold = || -> f32 {
            let Some(tex) = &self.texture else {
                return 0.5;
            };
            let (s, c) = self.angle_rad.sin_cos();
            let cx = px + 0.5;
            let cy = py + 0.5;
            let rx = (cx * c + cy * s) / r.texel_px;
            let ry = (-cx * s + cy * c) / r.texel_px;
            let t = raw_to_threshold(tex.sample_bilinear(rx, ry));
            if r.invert {
                1.0 - t
            } else {
                t
            }
        };
        let cell_threshold = |u: f32, v: f32| -> f32 {
            match &self.cell {
                Some(m) => raw_to_threshold(m.sample_bilinear(
                    (u + 0.5) * m.width as f32,
                    (v + 0.5) * m.height as f32,
                )),
                None => 0.5,
            }
        };
        match r.mode {
            TONE_MODE_TEXTURE => tex_threshold() < density,
            TONE_MODE_CELL => {
                let (u, v) = cell_uv();
                cell_threshold(u, v) < density
            }
            TONE_MODE_CELL_TEXTURE => {
                let (u, v) = cell_uv();
                let td = cell_threshold(u, v);
                let tt = tex_threshold();
                let a = 1.0 - r.mix;
                let b = r.mix;
                sum_uniform_cdf(a * td + b * tt, a, b) < density
            }
            _ => {
                let (u, v) = cell_uv();
                analytic_ink(r.analytic_code, u, v, density)
            }
        }
    }
}

fn analytic_ink(code: u32, u: f32, v: f32, density: f32) -> bool {
    match code {
        2 => (1.0 - 2.0 * u.abs()) >= (1.0 - density),
        3 => {
            let t = if density <= 0.5 {
                1.0 - (0.5 * density).sqrt()
            } else {
                (0.5 * (1.0 - density)).sqrt()
            };
            (1.0 - (u.abs() + v.abs())) >= t
        }
        1 => {
            let spot = 0.5 + 0.25 * ((TAU * u).cos() + (TAU * v).cos());
            let eu = if density <= 0.5 {
                2.0 * density
            } else {
                2.0 * (1.0 - density)
            };
            let off = std::f32::consts::FRAC_PI_4 * eu
                - (std::f32::consts::FRAC_PI_4 - 0.5) * eu * eu;
            let t = if density <= 0.5 { 1.0 - off } else { off };
            spot >= t
        }
        _ => {
            let r = if density <= std::f32::consts::FRAC_PI_4 {
                (density * std::f32::consts::FRAC_1_PI).sqrt()
            } else {
                std::f32::consts::FRAC_1_SQRT_2
                    - (std::f32::consts::FRAC_1_SQRT_2 - 0.5)
                        * ((1.0 - density) / (1.0 - std::f32::consts::FRAC_PI_4))
                            .max(0.0)
                            .powf(0.43)
            };
            u * u + v * v <= r * r + 1e-6
        }
    }
}

/// Swatch request for UI previews (rendered on the CPU with the exact shader rules).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToneSwatchRequest {
    #[serde(flatten)]
    pub params: ToneParams,
    pub width: u32,
    pub height: u32,
    /// Flat density in `[0, 1]`; ignored when `gradient` is set.
    #[serde(default = "default_swatch_density")]
    pub density: f32,
    /// Render a left-to-right 0% → 100% density ramp instead of a flat density.
    #[serde(default)]
    pub gradient: bool,
    #[serde(default = "default_swatch_dpi")]
    pub dpi: f32,
    /// Display scale: each swatch pixel covers `1 / zoom` document pixels (nearest sampling).
    #[serde(default = "default_swatch_zoom")]
    pub zoom: f32,
}

fn default_swatch_density() -> f32 {
    0.4
}
fn default_swatch_dpi() -> f32 {
    600.0
}
fn default_swatch_zoom() -> f32 {
    1.0
}

/// Renders a straight-alpha RGBA8 swatch (black ink on transparent) for UI previews.
pub fn render_tone_swatch_rgba8(req: &ToneSwatchRequest) -> Vec<u8> {
    let w = req.width.clamp(1, 1024);
    let h = req.height.clamp(1, 1024);
    let eval = ToneEvaluator::new(&req.params, req.dpi);
    let zoom = req.zoom.clamp(0.05, 16.0);
    let mut out = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let density = if req.gradient {
                (x as f32 + 0.5) / w as f32
            } else {
                req.density
            };
            let dx = ((x as f32 + 0.5) / zoom).floor() as i64;
            let dy = ((y as f32 + 0.5) / zoom).floor() as i64;
            if eval.ink(dx, dy, density.clamp(0.0, 1.0)) {
                out[((y * w + x) * 4 + 3) as usize] = 255;
            }
        }
    }
    out
}

/// All dot shapes in CSP's menu order (plus InkStudio's Euclidean and texture types).
pub const ALL_TONE_SHAPES: [ToneDotShape; 26] = [
    ToneDotShape::Circle,
    ToneDotShape::Square,
    ToneDotShape::Diamond,
    ToneDotShape::Line,
    ToneDotShape::Cross,
    ToneDotShape::Ellipse,
    ToneDotShape::Noise,
    ToneDotShape::SugarPlum,
    ToneDotShape::Asterisk,
    ToneDotShape::Star,
    ToneDotShape::Carrot,
    ToneDotShape::CherryRound,
    ToneDotShape::CherryMid,
    ToneDotShape::CherryThin,
    ToneDotShape::FlowerRound,
    ToneDotShape::FlowerMid,
    ToneDotShape::FlowerThin,
    ToneDotShape::CloverRound,
    ToneDotShape::CloverThin,
    ToneDotShape::NinjaStar,
    ToneDotShape::Gem,
    ToneDotShape::Heart,
    ToneDotShape::Clubs,
    ToneDotShape::Spades,
    ToneDotShape::Euclidean,
    ToneDotShape::Texture,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn coverage(params: &ToneParams, density: f32) -> f32 {
        let eval = ToneEvaluator::new(params, 600.0);
        let n = 240i64;
        let mut ink = 0usize;
        for y in 0..n {
            for x in 0..n {
                if eval.ink(x, y, density) {
                    ink += 1;
                }
            }
        }
        ink as f32 / (n * n) as f32
    }

    /// Writes a contact sheet of 0→100 % gradients for visual review:
    /// `TONE_SHEET_OUT=path.png cargo test -p ink-engine --lib tone_contact_sheet -- --ignored`
    #[test]
    #[ignore]
    fn tone_contact_sheet() {
        let Ok(out) = std::env::var("TONE_SHEET_OUT") else {
            return;
        };
        let base = ToneParams {
            dot_shape: ToneDotShape::Circle,
            frequency: 30.0,
            angle: 45.0,
            noise_size: None,
            noise_factor: None,
            offset_x: None,
            offset_y: None,
            texture_id: None,
            texture_scale: None,
            texture_mix: None,
            texture_invert: None,
        };
        let mut rows: Vec<ToneParams> = ALL_TONE_SHAPES
            .iter()
            .filter(|_| std::env::var("TONE_SHEET_TEXTURES_ONLY").is_err())
            .copied()
            .collect::<Vec<_>>()
            .iter()
            .map(|&s| ToneParams { dot_shape: s, ..base.clone() })
            .collect();
        for (tex, scale) in [
            ("tone:pebble", 100.0),
            ("tone:coarse-pebble", 100.0),
            ("tone:grain", 100.0),
            ("tone:cloud", 100.0),
            ("paper:default", 100.0),
            ("paper:cold-press-watercolor", 100.0),
            ("paper:linen-canvas", 100.0),
            ("paper:rough-pastel", 200.0),
        ] {
            rows.push(ToneParams {
                dot_shape: ToneDotShape::Texture,
                texture_id: Some(tex.into()),
                texture_scale: Some(scale),
                ..base.clone()
            });
        }
        for (tex, mix, scale) in [
            ("tone:rough", 50.0, 100.0),
            ("tone:rough", 80.0, 100.0),
            ("paper:default", 50.0, 35.0),
            ("tone:pebble", 70.0, 100.0),
            ("paper:rough-pastel", 85.0, 50.0),
        ] {
            rows.push(ToneParams {
                texture_id: Some(tex.into()),
                texture_mix: Some(mix),
                texture_scale: Some(scale),
                ..base.clone()
            });
        }
        let (w, h, gap) = (600u32, 56u32, 4u32);
        let sheet_h = rows.len() as u32 * (h + gap);
        let mut sheet = vec![255u8; (w * sheet_h * 4) as usize];
        for (i, params) in rows.iter().enumerate() {
            let swatch = render_tone_swatch_rgba8(&ToneSwatchRequest {
                params: params.clone(),
                width: w,
                height: h,
                density: 0.0,
                gradient: true,
                dpi: 600.0,
                zoom: 1.0,
            });
            let y0 = i as u32 * (h + gap);
            for y in 0..h {
                for x in 0..w {
                    let a = swatch[((y * w + x) * 4 + 3) as usize];
                    if a > 0 {
                        let o = (((y0 + y) * w + x) * 4) as usize;
                        sheet[o..o + 3].copy_from_slice(&[0, 0, 0]);
                    }
                }
            }
        }
        let png = crate::io::png_codec::encode_rgba8_to_png(w, sheet_h, &sheet).unwrap();
        std::fs::write(out, png).unwrap();
    }

    #[test]
    fn every_shape_matches_requested_density() {
        for &shape in ALL_TONE_SHAPES.iter() {
            let params = ToneParams {
                dot_shape: shape,
                frequency: 30.0,
                angle: 45.0,
                noise_size: None,
                noise_factor: None,
                offset_x: None,
                offset_y: None,
                texture_id: Some("tone:pebble".into()),
                texture_scale: None,
                texture_mix: None,
                texture_invert: None,
            };
            for &d in &[0.1f32, 0.4, 0.75] {
                let c = coverage(&params, d);
                assert!(
                    (c - d).abs() < 0.06,
                    "{shape:?} at {d}: coverage {c}"
                );
            }
        }
    }

    #[test]
    fn texture_roughened_dots_keep_density() {
        let params = ToneParams {
            dot_shape: ToneDotShape::Circle,
            frequency: 40.0,
            angle: 45.0,
            noise_size: None,
            noise_factor: None,
            offset_x: None,
            offset_y: None,
            texture_id: Some("tone:grain".into()),
            texture_scale: Some(100.0),
            texture_mix: Some(35.0),
            texture_invert: None,
        };
        assert_eq!(params.resolve().mode, TONE_MODE_CELL_TEXTURE);
        for &d in &[0.2f32, 0.5] {
            let c = coverage(&params, d);
            assert!((c - d).abs() < 0.05, "roughened coverage {c} at {d}");
        }
    }

    #[test]
    fn sum_uniform_cdf_is_uniform_at_bounds() {
        for &m in &[0.0f32, 0.2, 0.5, 0.8, 1.0] {
            let (a, b) = (1.0 - m, m);
            assert!(sum_uniform_cdf(0.0, a, b) <= 1e-6);
            assert!((sum_uniform_cdf(1.0, a, b) - 1.0).abs() <= 1e-6);
            assert!((sum_uniform_cdf(0.5, a, b) - 0.5).abs() <= 1e-4);
        }
    }

    #[test]
    fn user_texture_registration_roundtrip() {
        let w = 64u32;
        let h = 48u32;
        let gray: Vec<u8> = (0..w * h).map(|i| (i * 7 % 251) as u8).collect();
        register_user_tone_texture("user:test-roundtrip", "Test", w, h, gray, true, true).unwrap();
        assert!(texture_key_available("user:test-roundtrip"));
        let map = tone_map("user:test-roundtrip").unwrap();
        assert_eq!((map.width, map.height), (w, h));
        assert!(register_user_tone_texture("bad", "x", 1, 1, vec![0], false, false).is_err());
    }

    #[test]
    fn ink_files_embed_and_restore_user_tone_textures() {
        use crate::document::{CanvasColorMode, CanvasDimensions, Document};
        use crate::io::ink_format::{parse_ink_document, serialize_ink_document};

        let id = "user:ink-embed-test";
        let (w, h) = (40u32, 24u32);
        let gray: Vec<u8> = (0..w * h).map(|i| (i * 13 % 256) as u8).collect();
        register_user_tone_texture(id, "Leather scan", w, h, gray, false, false).unwrap();
        let original = user_tone_texture(id).unwrap();

        let mut doc = Document::new_blank(
            "doc-tone-embed",
            "Tone",
            CanvasDimensions { width: 64, height: 64, dpi: 600 },
            CanvasColorMode::Color,
            "#ffffff",
            60.0,
            10,
        );
        let mut meta = LayerNodeMeta::new_raster("tone", "Tone");
        meta.tone_enabled = Some(true);
        meta.tone_dot_shape = Some(ToneDotShape::Texture);
        meta.tone_texture_id = Some(id.into());
        doc.add_layer(meta, Some(0), true, false);

        let saved = serialize_ink_document(&doc, 6, None).unwrap();
        remove_user_tone_texture_for_test(id);
        assert!(!texture_key_available(id));

        let reopened = parse_ink_document(&saved.bytes, "doc-tone-embed-2", "Tone", 10).unwrap();
        let restored = user_tone_texture(id).expect("texture restored from .ink");
        assert_eq!(restored.name, "Leather scan");
        assert_eq!((restored.width, restored.height), (w, h));
        assert_eq!(restored.gray, original.gray);
        let layer = reopened.layers.iter().find(|l| l.meta.id == "tone").unwrap();
        assert_eq!(layer.meta.tone_texture_id.as_deref(), Some(id));
        assert_eq!(layer.meta.tone_dot_shape, Some(ToneDotShape::Texture));
    }

    #[test]
    fn user_textures_and_map_cache_enforce_lru_count_and_byte_bounds() {
        let mut reg: HashMap<String, (Arc<ToneTextureSource>, AtomicU64)> = HashMap::new();
        let make_src = |n: usize| {
            Arc::new(ToneTextureSource {
                name: format!("t{n}"),
                width: 4,
                height: 4,
                gray: vec![n as u8; 16],
            })
        };
        reg.insert("user:a".into(), (make_src(1), AtomicU64::new(10)));
        reg.insert("user:b".into(), (make_src(2), AtomicU64::new(20)));
        reg.insert("user:c".into(), (make_src(3), AtomicU64::new(30)));
        // Touch `user:a` so `user:b` becomes the LRU entry.
        reg["user:a"].1.store(40, Ordering::Relaxed);

        let evicted = evict_user_textures_lru(&mut reg, 16, 3, 64);
        assert_eq!(evicted, vec!["user:b".to_string()]);
        assert!(reg.contains_key("user:a"));
        assert!(reg.contains_key("user:c"));

        // Byte cap forces eviction of oldest remaining entry (`user:c` at tick 30).
        let evicted2 = evict_user_textures_lru(&mut reg, 32, 8, 48);
        assert_eq!(evicted2, vec!["user:c".to_string()]);
        assert!(reg.contains_key("user:a"));

        // Map cache prefers evicting non-`cell:` entries first, then falls back to `cell:`.
        let mut maps: HashMap<String, (Arc<ToneMap>, AtomicU64)> = HashMap::new();
        let make_map = |bytes: usize| {
            Arc::new(ToneMap {
                width: bytes as u32,
                height: 1,
                data: vec![0u8; bytes],
            })
        };
        maps.insert("cell:heart".into(), (make_map(16), AtomicU64::new(1)));
        maps.insert("noise:30".into(), (make_map(32), AtomicU64::new(5)));
        maps.insert("tone:pebble".into(), (make_map(32), AtomicU64::new(10)));

        evict_map_cache_lru(&mut maps, 32, 3, 96);
        assert!(maps.contains_key("cell:heart"), "cell map preserved over older noise map");
        assert!(!maps.contains_key("noise:30"));

        // When only `cell:` entries remain, byte cap still evicts oldest `cell:` entry strictly.
        maps.remove("tone:pebble");
        maps.insert("cell:star".into(), (make_map(16), AtomicU64::new(2)));
        evict_map_cache_lru(&mut maps, 24, 4, 40);
        assert!(!maps.contains_key("cell:heart"));
        assert!(maps.contains_key("cell:star"));
    }
}
