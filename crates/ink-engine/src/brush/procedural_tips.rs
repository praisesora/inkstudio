//! Native Rust procedural brush tip & seamless 512×512 surface heightfield generators.
//!
//! Ports the mathematical primitives (`sfc32`, periodic bilinear noise grids, Worley
//! cellular dome fields, smoothstep) and built-in brush tips & paper/canvas textures from
//! `src/utils/proceduralBrushTips.ts` and `src/utils/proProceduralBrushTips.ts`.

#[inline]
fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = clamp01((x - edge0) / (edge1 - edge0).max(1e-6));
    t * t * (3.0 - 2.0 * t)
}

/// Deterministic `sfc32` PRNG matching `createPrng` in `proceduralBrushTips.ts`.
#[derive(Debug, Clone)]
pub struct Sfc32 {
    a: u32,
    b: u32,
    c: u32,
    d: u32,
}

impl Sfc32 {
    pub fn new(seed: u32) -> Self {
        let mut rng = Self {
            a: seed,
            b: 0x9E37_79B9,
            c: 0x243F_6A88,
            d: 0xB7E1_5162,
        };
        for _ in 0..12 {
            rng.next_f32();
        }
        rng
    }

    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let t = self.a.wrapping_add(self.b).wrapping_add(self.d);
        self.d = self.d.wrapping_add(1);
        self.a = self.b ^ (self.b >> 9);
        self.b = self.c.wrapping_add(self.c << 3);
        self.c = self.c.rotate_left(21).wrapping_add(t);
        t
    }

    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        self.next_u32() as f32 / 4_294_967_296.0
    }
}

fn make_periodic_grid(grid_size: usize, rng: &mut Sfc32) -> Vec<f32> {
    let mut g = vec![0.0f32; grid_size * grid_size];
    for v in &mut g {
        *v = rng.next_f32();
    }
    g
}

#[inline]
fn sample_periodic(grid: &[f32], grid_size: usize, x: f32, y: f32) -> f32 {
    let gs = grid_size as f32;
    let gx = x.rem_euclid(gs);
    let gy = y.rem_euclid(gs);
    let x0 = gx.floor() as usize % grid_size;
    let y0 = gy.floor() as usize % grid_size;
    let x1 = (x0 + 1) % grid_size;
    let y1 = (y0 + 1) % grid_size;
    let fx = gx - gx.floor();
    let fy = gy - gy.floor();
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);

    let v00 = grid[y0 * grid_size + x0];
    let v10 = grid[y0 * grid_size + x1];
    let v01 = grid[y1 * grid_size + x0];
    let v11 = grid[y1 * grid_size + x1];
    let a = v00 + (v10 - v00) * ux;
    let b = v01 + (v11 - v01) * ux;
    a + (b - a) * uy
}

/// Periodic Worley cellular dome field for authentic mineral chalk / charcoal / cold-press peaks.
fn make_cellular_dome_field(
    out_size: usize,
    cells: usize,
    rng: &mut Sfc32,
    dome_power: f32,
) -> Vec<f32> {
    let mut fx = vec![0.0f32; cells * cells];
    let mut fy = vec![0.0f32; cells * cells];
    for i in 0..(cells * cells) {
        fx[i] = 0.15 + rng.next_f32() * 0.70;
        fy[i] = 0.15 + rng.next_f32() * 0.70;
    }

    let mut out = vec![0.0f32; out_size * out_size];
    let inv = cells as f32 / out_size as f32;
    for y in 0..out_size {
        let cy_f = y as f32 * inv;
        let cy_i = cy_f.floor() as isize;
        for x in 0..out_size {
            let cx_f = x as f32 * inv;
            let cx_i = cx_f.floor() as isize;
            let mut min_d2 = 10.0f32;
            for oy in -1..=1 {
                let ny = (cy_i + oy).rem_euclid(cells as isize) as usize;
                for ox in -1..=1 {
                    let nx = (cx_i + ox).rem_euclid(cells as isize) as usize;
                    let idx = ny * cells + nx;
                    let px = (cx_i + ox) as f32 + fx[idx];
                    let py = (cy_i + oy) as f32 + fy[idx];
                    let dx = px - cx_f;
                    let dy = py - cy_f;
                    let d2 = dx * dx + dy * dy;
                    if d2 < min_d2 {
                        min_d2 = d2;
                    }
                }
            }
            let d = min_d2.sqrt();
            let dome = clamp01(1.0 - d * 1.18).powf(dome_power);
            out[y * out_size + x] = dome;
        }
    }
    out
}

#[inline]
fn write_alpha_pixel(rgba: &mut [u8], off: usize, alpha: f32) {
    let a = (clamp01(alpha) * 255.0 + 0.5) as u8;
    rgba[off] = 255;
    rgba[off + 1] = 255;
    rgba[off + 2] = 255;
    rgba[off + 3] = a;
}

#[inline]
fn write_gray_height_pixel(rgba: &mut [u8], off: usize, height: f32) {
    let g = (clamp01(height) * 255.0 + 0.5) as u8;
    rgba[off] = g;
    rgba[off + 1] = g;
    rgba[off + 2] = g;
    rgba[off + 3] = 255;
}

// =============================================================================
// 1. SEAMLESS 512×512 SURFACE & PAPER HEIGHTFIELDS
// =============================================================================

/// Generates any of InkStudio's 7 built-in seamless `SurfaceTextureId` heightfields
/// or 6 procedural paper textures natively in Rust as a 512×512 RGBA8 grayscale tile.
pub fn generate_builtin_paper_texture(id: &str) -> Option<(u32, u32, Vec<u8>)> {
    let size = 512usize;
    let mut rgba = vec![0u8; size * size * 4];
    match id {
        "default" | "cold-press-default" => {
            let mut rng = Sfc32::new(0xC01D_94E5);
            let n_coarse = make_periodic_grid(16, &mut rng);
            let n_med = make_periodic_grid(48, &mut rng);
            let n_fine = make_periodic_grid(128, &mut rng);
            for y in 0..size {
                let row = y * size * 4;
                for x in 0..size {
                    let c = sample_periodic(&n_coarse, 16, x as f32 / 32.0, y as f32 / 32.0);
                    let m = sample_periodic(&n_med, 48, x as f32 / (512.0 / 48.0), y as f32 / (512.0 / 48.0));
                    let f = sample_periodic(&n_fine, 128, x as f32 / 4.0, y as f32 / 4.0);
                    let h = clamp01(c * 0.45 + m * 0.35 + f * 0.20);
                    write_gray_height_pixel(&mut rgba, row + x * 4, h);
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "linen-canvas" | "canvas-weave" => {
            let mut rng = Sfc32::new(0x11AE_CA45);
            let n_slub = make_periodic_grid(32, &mut rng);
            let n_micro = make_periodic_grid(128, &mut rng);
            let tau = std::f32::consts::TAU;
            let threads = 32.0f32;
            for y in 0..size {
                let v = y as f32 / size as f32;
                let row = y * size * 4;
                for x in 0..size {
                    let u = x as f32 / size as f32;
                    let warp_phase = u * threads * tau;
                    let weft_phase = v * threads * tau;
                    let slub_x = sample_periodic(&n_slub, 32, u * 32.0, v * 8.0) - 0.5;
                    let slub_y = sample_periodic(&n_slub, 32, u * 8.0, v * 32.0) - 0.5;
                    let warp = 0.5 + 0.5 * (warp_phase + slub_x * 0.45).sin();
                    let weft = 0.5 + 0.5 * (weft_phase + slub_y * 0.45).sin();
                    // Over-under plain weave alternation
                    let checker = ((u * threads).floor() as i32 + (v * threads).floor() as i32) & 1;
                    let weave = if checker == 0 {
                        warp * 0.72 + weft * 0.28
                    } else {
                        weft * 0.72 + warp * 0.28
                    };
                    let micro = sample_periodic(&n_micro, 128, u * 128.0, v * 128.0);
                    let h = clamp01(weave * 0.82 + micro * 0.18);
                    write_gray_height_pixel(&mut rgba, row + x * 4, h);
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "coarse-burlap" => {
            let mut rng = Sfc32::new(0xB041_AF02);
            let n_slub = make_periodic_grid(24, &mut rng);
            let n_fiber = make_periodic_grid(96, &mut rng);
            let tau = std::f32::consts::TAU;
            let threads = 16.0f32;
            for y in 0..size {
                let v = y as f32 / size as f32;
                let row = y * size * 4;
                for x in 0..size {
                    let u = x as f32 / size as f32;
                    let sx = sample_periodic(&n_slub, 24, u * 24.0, v * 6.0) - 0.5;
                    let sy = sample_periodic(&n_slub, 24, u * 6.0, v * 24.0) - 0.5;
                    let warp = (0.5 + 0.5 * (u * threads * tau + sx * 0.8).sin()).powf(0.75);
                    let weft = (0.5 + 0.5 * (v * threads * tau + sy * 0.8).sin()).powf(0.75);
                    let checker = ((u * threads).floor() as i32 + (v * threads).floor() as i32) & 1;
                    let weave = if checker == 0 {
                        warp.max(weft * 0.6)
                    } else {
                        weft.max(warp * 0.6)
                    };
                    let pocket = smoothstep(0.15, 0.52, warp.max(weft));
                    let fiber = sample_periodic(&n_fiber, 96, u * 96.0, v * 96.0);
                    let h = clamp01((weave * 0.78 + fiber * 0.22) * (0.25 + 0.75 * pocket));
                    write_gray_height_pixel(&mut rgba, row + x * 4, h);
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "fine-cotton" | "fine-paper" => {
            let mut rng = Sfc32::new(0xF1AE_C077);
            let n_low = make_periodic_grid(24, &mut rng);
            let n_med = make_periodic_grid(64, &mut rng);
            let n_hi = make_periodic_grid(128, &mut rng);
            for y in 0..size {
                let v = y as f32 / size as f32;
                let row = y * size * 4;
                for x in 0..size {
                    let u = x as f32 / size as f32;
                    let lo = sample_periodic(&n_low, 24, u * 24.0, v * 24.0);
                    let md = sample_periodic(&n_med, 64, u * 64.0, v * 64.0);
                    let hi = sample_periodic(&n_hi, 128, u * 128.0, v * 128.0);
                    let h = clamp01(0.32 + lo * 0.22 + md * 0.26 + hi * 0.20);
                    write_gray_height_pixel(&mut rgba, row + x * 4, h);
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "cold-press-watercolor" => {
            let mut rng = Sfc32::new(0xCA1D_F4E5);
            let domes = make_cellular_dome_field(size, 36, &mut rng, 1.15);
            let n_med = make_periodic_grid(48, &mut rng);
            let n_fine = make_periodic_grid(128, &mut rng);
            for y in 0..size {
                let v = y as f32 / size as f32;
                let row = y * size * 4;
                for x in 0..size {
                    let u = x as f32 / size as f32;
                    let d = domes[y * size + x];
                    let m = sample_periodic(&n_med, 48, u * 48.0, v * 48.0);
                    let f = sample_periodic(&n_fine, 128, u * 128.0, v * 128.0);
                    let h = clamp01(d * 0.56 + m * 0.28 + f * 0.16);
                    write_gray_height_pixel(&mut rgba, row + x * 4, h);
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "rough-pastel" | "charcoal-paper" | "painterly-chalk-grain" => {
            let mut rng = Sfc32::new(0x9A57_E104);
            let domes = make_cellular_dome_field(size, 52, &mut rng, 1.35);
            let n_rib = make_periodic_grid(32, &mut rng);
            let n_tooth = make_periodic_grid(128, &mut rng);
            let tau = std::f32::consts::TAU;
            for y in 0..size {
                let v = y as f32 / size as f32;
                let row = y * size * 4;
                for x in 0..size {
                    let u = x as f32 / size as f32;
                    let d = domes[y * size + x];
                    let laid = 0.5 + 0.5 * (v * 40.0 * tau).sin();
                    let r = sample_periodic(&n_rib, 32, u * 32.0, v * 32.0);
                    let t = sample_periodic(&n_tooth, 128, u * 128.0, v * 128.0);
                    let h = clamp01(d * 0.44 + laid * 0.22 + r * 0.16 + t * 0.18);
                    write_gray_height_pixel(&mut rgba, row + x * 4, h);
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "gesso-board" | "sketch-paper" => {
            let mut rng = Sfc32::new(0x6E55_0B0A);
            let n_brush = make_periodic_grid(24, &mut rng);
            let n_fine = make_periodic_grid(96, &mut rng);
            for y in 0..size {
                let v = y as f32 / size as f32;
                let row = y * size * 4;
                for x in 0..size {
                    let u = x as f32 / size as f32;
                    // Subtle anisotropic gesso brush streaks + mineral tooth
                    let streak_h = sample_periodic(&n_brush, 24, u * 8.0, v * 24.0);
                    let streak_v = sample_periodic(&n_brush, 24, u * 24.0, v * 8.0);
                    let fine = sample_periodic(&n_fine, 96, u * 96.0, v * 96.0);
                    let h = clamp01(0.24 + streak_h * 0.28 + streak_v * 0.22 + fine * 0.26);
                    write_gray_height_pixel(&mut rgba, row + x * 4, h);
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "stipple-grain" | "noise-grain" => {
            let mut rng = Sfc32::new(0x5719_91E7);
            let n_med = make_periodic_grid(64, &mut rng);
            let n_hi = make_periodic_grid(128, &mut rng);
            for y in 0..size {
                let v = y as f32 / size as f32;
                let row = y * size * 4;
                for x in 0..size {
                    let u = x as f32 / size as f32;
                    let m = sample_periodic(&n_med, 64, u * 64.0, v * 64.0);
                    let hi = sample_periodic(&n_hi, 128, u * 128.0, v * 128.0);
                    let speckle = rng.next_f32();
                    let h = clamp01(m * 0.28 + hi * 0.34 + speckle * 0.38);
                    write_gray_height_pixel(&mut rgba, row + x * 4, h);
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        _ => None,
    }
}

// =============================================================================
// 2. BUILT-IN PROCEDURAL BRUSH TIPS (256×256 RGBA8)
// =============================================================================

/// Generates a built-in procedural brush tip natively in Rust when referenced by
/// canonical key (e.g., `"tip:real-g-pen"`, `"tip:pencil-hb-2b"`, `"pro:sumi-fude-brush"`,
/// `"tip:mineral-grain-dual"`, etc.). Returns `(width, height, rgba8)`.
pub fn generate_builtin_tip(key: &str) -> Option<(u32, u32, Vec<u8>)> {
    let size = 256usize;
    let mut rgba = vec![0u8; size * size * 4];
    let half = size as f32 * 0.5;

    match key {
        "tip:real-g-pen" | "tip:real-g-pen-csp-v2" => {
            let mut rng = Sfc32::new(0x9E41_69E0);
            let n_med = make_periodic_grid(32, &mut rng);
            let n_fine = make_periodic_grid(64, &mut rng);
            let r_base = size as f32 * 0.44;
            for y in 0..size {
                let dy = y as f32 - half + 0.5;
                let row = y * size * 4;
                for x in 0..size {
                    let dx = x as f32 - half + 0.5;
                    let r = dx.hypot(dy) / r_base;
                    if r >= 1.08 {
                        continue;
                    }
                    let wob = (sample_periodic(&n_med, 32, x as f32 * 0.16, y as f32 * 0.16) - 0.5) * 0.08
                        + (sample_periodic(&n_fine, 64, x as f32 * 0.38, y as f32 * 0.38) - 0.5) * 0.05;
                    let a = 1.0 - smoothstep(0.84 + wob, 1.0 + wob, r);
                    if a > 0.004 {
                        write_alpha_pixel(&mut rgba, row + x * 4, a);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "tip:calligraphy" => {
            let rx = size as f32 * 0.46;
            let ry = size as f32 * 0.13;
            for y in 0..size {
                let dy = (y as f32 - half + 0.5) / ry;
                let row = y * size * 4;
                for x in 0..size {
                    let dx = (x as f32 - half + 0.5) / rx;
                    let d = (dx.abs().powf(3.0) + dy.abs().powf(3.0)).powf(1.0 / 3.0);
                    if d < 1.02 {
                        let a = 1.0 - smoothstep(0.88, 1.0, d);
                        write_alpha_pixel(&mut rgba, row + x * 4, a);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "tip:mechanical-pencil" | "tip:pencil-hb-2b" | "tip:pencil-6b-8b" => {
            let seed = match key {
                "tip:mechanical-pencil" => 0x51A0_0001,
                "tip:pencil-hb-2b" => 0x51A0_0002,
                _ => 0x51A0_0003,
            };
            let softness = if key == "tip:pencil-6b-8b" { 0.42 } else { 0.72 };
            let mut rng = Sfc32::new(seed);
            let domes = make_cellular_dome_field(size, 28, &mut rng, 1.25);
            let n_fine = make_periodic_grid(64, &mut rng);
            let rx = size as f32 * 0.44;
            let ry = size as f32 * if key == "tip:pencil-6b-8b" { 0.34 } else { 0.42 };
            for y in 0..size {
                let dy = (y as f32 - half + 0.5) / ry;
                let row = y * size * 4;
                for x in 0..size {
                    let dx = (x as f32 - half + 0.5) / rx;
                    let r = dx.hypot(dy);
                    if r >= 1.0 {
                        continue;
                    }
                    let env = 1.0 - smoothstep(softness, 1.0, r);
                    let grain = domes[y * size + x] * 0.65
                        + sample_periodic(&n_fine, 64, x as f32 * 0.4, y as f32 * 0.4) * 0.35;
                    let a = clamp01(env * (0.42 + 0.78 * grain));
                    if a > 0.004 {
                        write_alpha_pixel(&mut rgba, row + x * 4, a);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "tip:charcoal-pencil" | "tip:standard-chalk" | "pro:vine-charcoal-256" => {
            let mut rng = Sfc32::new(0xC4A0_C0A1);
            let domes = make_cellular_dome_field(size, 20, &mut rng, 1.3);
            let n_med = make_periodic_grid(32, &mut rng);
            let n_fine = make_periodic_grid(64, &mut rng);
            let rx = size as f32 * 0.45;
            let ry = size as f32 * 0.38;
            for y in 0..size {
                let dy = (y as f32 - half + 0.5) / ry;
                let row = y * size * 4;
                for x in 0..size {
                    let dx = (x as f32 - half + 0.5) / rx;
                    let r = dx.hypot(dy);
                    if r >= 1.05 {
                        continue;
                    }
                    let warp = (sample_periodic(&n_med, 32, x as f32 * 0.14, y as f32 * 0.14) - 0.5) * 0.24;
                    let env = 1.0 - smoothstep(0.35 + warp, 0.98 + warp, r);
                    let tooth = domes[y * size + x] * 0.68
                        + sample_periodic(&n_fine, 64, x as f32 * 0.32, y as f32 * 0.32) * 0.32;
                    let a = clamp01(env * smoothstep(0.16, 0.72, tooth + (1.0 - r) * 0.32));
                    if a > 0.004 {
                        write_alpha_pixel(&mut rgba, row + x * 4, a);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "tip:mineral-grain-dual" | "tip:mineral-grain-dual-256" | "pro:smoke-dual-mask-256" => {
            let mut rng = Sfc32::new(0xD0A1_64A1);
            let domes = make_cellular_dome_field(size, 18, &mut rng, 1.15);
            let n_fine = make_periodic_grid(64, &mut rng);
            let r_max = size as f32 * 0.48;
            for y in 0..size {
                let dy = (y as f32 - half + 0.5) / r_max;
                let row = y * size * 4;
                for x in 0..size {
                    let dx = (x as f32 - half + 0.5) / r_max;
                    let r = dx.hypot(dy);
                    if r >= 1.0 {
                        continue;
                    }
                    let env = 1.0 - smoothstep(0.28, 1.0, r);
                    let d = domes[y * size + x];
                    let f = sample_periodic(&n_fine, 64, x as f32 * 0.25, y as f32 * 0.25);
                    let a = clamp01(env * (0.28 + 0.72 * (d * 0.65 + f * 0.35)));
                    if a > 0.004 {
                        write_alpha_pixel(&mut rgba, row + x * 4, a);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "pro:sumi-fude-brush" | "pro:sumi-fude-brush-256" => {
            let mut rng = Sfc32::new(0x0002_1B02);
            let n_med = make_periodic_grid(32, &mut rng);
            let n_fine = make_periodic_grid(64, &mut rng);
            let rx = size as f32 * 0.46;
            let ry = size as f32 * 0.39;
            let num_strands = 18usize;
            let mut s_y = [0.0f32; 18];
            let mut s_w = [0.0f32; 18];
            let mut s_reach = [0.0f32; 18];
            for i in 0..num_strands {
                let u = ((i as f32 + 0.5) / num_strands as f32) * 2.0 - 1.0;
                s_y[i] = u * 0.92 + (rng.next_f32() - 0.5) * 0.06;
                s_w[i] = 0.065 + rng.next_f32() * 0.06;
                s_reach[i] = 0.78 + rng.next_f32() * 0.24;
            }
            for y in 0..size {
                let ny_base = (y as f32 - half + 0.5) / ry;
                let row = y * size * 4;
                for x in 0..size {
                    let nx = (x as f32 - half + 0.5) / rx;
                    if !(-1.04..=1.02).contains(&nx) {
                        continue;
                    }
                    let profile_half_h = if nx >= 0.0 {
                        (1.0 - nx).max(0.0).powf(0.72) * (0.96 + 0.14 * (1.0 - nx))
                    } else {
                        (1.0 - ((nx + 0.15) / 0.92).powi(2)).max(0.0).sqrt() * 1.04
                    };
                    if profile_half_h <= 0.01 {
                        continue;
                    }
                    let abs_ny = (ny_base / profile_half_h).abs();
                    if abs_ny >= 1.08 {
                        continue;
                    }
                    let warp = (sample_periodic(&n_med, 32, x as f32 * 0.12, y as f32 * 0.22) - 0.5) * 0.09;
                    let env = 1.0 - smoothstep(0.84 + warp, 1.01 + warp, abs_ny);
                    let mut alpha = env;
                    if nx < -0.18 {
                        let heel = smoothstep(-0.18, -0.88, nx);
                        let mut strand = 0.0f32;
                        let mut reach = 0.85f32;
                        for i in 0..num_strands {
                            let d = (ny_base - s_y[i]).abs() / s_w[i];
                            if d < 1.0 {
                                let v = 1.0 - d * d;
                                if v > strand {
                                    strand = v;
                                    reach = s_reach[i];
                                }
                            }
                        }
                        let heel_cut = 1.0 - smoothstep(reach * 0.75, reach * 1.02, -nx);
                        let fine = sample_periodic(&n_fine, 64, x as f32 * 0.22, y as f32 * 0.54);
                        let split = smoothstep(0.14 + heel * 0.26, 0.56, strand * 0.75 + fine * 0.25);
                        alpha = env * (1.0 - heel * 0.85 + heel * 0.85 * split * heel_cut);
                    }
                    if alpha > 0.004 {
                        write_alpha_pixel(&mut rgba, row + x * 4, alpha);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "pro:soft-tapered-liner" | "pro:soft-tapered-liner-256" => {
            let mut rng = Sfc32::new(0x0002_1A01);
            let n_fine = make_periodic_grid(64, &mut rng);
            let rx = size as f32 * 0.45;
            let ry = size as f32 * 0.42;
            for y in 0..size {
                let dy = y as f32 - half + 0.5;
                let row = y * size * 4;
                for x in 0..size {
                    let dx = x as f32 - half + 0.5;
                    let nx = dx / rx;
                    let taper = 1.0 - nx.max(0.0) * 0.14;
                    let ny = dy / (ry * taper);
                    let r = nx.hypot(ny);
                    if r >= 1.0 {
                        continue;
                    }
                    let mut a = 1.0 - smoothstep(0.74, 0.995, r);
                    if r > 0.68 {
                        let rim = smoothstep(0.68, 0.98, r);
                        let tooth = sample_periodic(&n_fine, 64, x as f32 * 0.36, y as f32 * 0.36);
                        a *= 1.0 - rim * 0.14 * (1.0 - tooth);
                    }
                    if a > 0.004 {
                        write_alpha_pixel(&mut rgba, row + x * 4, a);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "pro:watercolor-wash" | "pro:watercolor-wash-256" | "tip:atmospheric-grain-256" => {
            let mut rng = Sfc32::new(0x7A7E_2C01);
            let n_med = make_periodic_grid(24, &mut rng);
            let n_fine = make_periodic_grid(64, &mut rng);
            let r_max = size as f32 * 0.46;
            for y in 0..size {
                let dy = (y as f32 - half + 0.5) / r_max;
                let row = y * size * 4;
                for x in 0..size {
                    let dx = (x as f32 - half + 0.5) / r_max;
                    let r = dx.hypot(dy);
                    if r >= 1.04 {
                        continue;
                    }
                    let cloud = sample_periodic(&n_med, 24, x as f32 * 0.12, y as f32 * 0.12);
                    let fine = sample_periodic(&n_fine, 64, x as f32 * 0.28, y as f32 * 0.28);
                    let warp = (cloud - 0.5) * 0.26;
                    let a = (1.0 - smoothstep(0.25 + warp, 0.98 + warp, r)) * (0.62 + 0.38 * fine);
                    if a > 0.004 {
                        write_alpha_pixel(&mut rgba, row + x * 4, a);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        "pro:luminous-bloom" | "pro:luminous-bloom-256" => {
            let r_max = size as f32 * 0.48;
            for y in 0..size {
                let dy = (y as f32 - half + 0.5) / r_max;
                let row = y * size * 4;
                for x in 0..size {
                    let dx = (x as f32 - half + 0.5) / r_max;
                    let r = dx.hypot(dy);
                    if r >= 1.0 {
                        continue;
                    }
                    let a = (1.0 - r).powf(2.4);
                    if a > 0.004 {
                        write_alpha_pixel(&mut rgba, row + x * 4, a);
                    }
                }
            }
            Some((size as u32, size as u32, rgba))
        }
        _ => None,
    }
}
