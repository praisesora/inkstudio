//! Multi-Bristle Continuous Ribbon & Hybrid Trajectory Physics (`bristle_ribbon.rs`).
//!
//! Native Rust port of `src/engine/BristleRibbonEngine.ts`:
//! - All 7 physical ferrule profiles (`round`, `flat`, `filbert`, `fan`, `rake`, `knife`, `custom`)
//! - 4..64 independent bristle strands with clumping, stiffness spring lag, length, irregularity,
//!   pressure/tilt splay (`bristleSplaySensor`), staggered start delay, and pressure lift-off
//! - Parallel-transported local frame `(tangent, normal)` with reversal-safe axis damping
//!   (no pinwheel artifacts on 180° hairpin reversals!) + curvature inner-clamp
//! - Cohesive 5-band under-bed capsules so broad oil/acrylic strokes look solid and painterly
//!   while fine outer bristles break up organically on dry-brush/low-pressure passes
//! - Hybrid mode (`BrushRenderMode::BristleHybrid`) emitting both continuous strands and
//!   tip-modulated stamp capsules for textured bristle brushes.

use crate::brush::{
    evaluate_csp_sensor, BristleProfilePreset, BristleSettings, BrushRenderMode,
    CompiledSensorLuts, NativeBrushConfig,
};
use crate::natural_paint::pigment::{MAX_BRISTLES, UNDERBED_BANDS, UNDERBED_SLOT_BASE};
use crate::stroke::StrokePoint;
use bytemuck::{Pod, Zeroable};

/// GPU-ready bristle capsule segment (`64` bytes, 16-byte aligned) passed directly into
/// `BRISTLE_PICKUP_UPDATE_WGSL` and `NATURAL_PAINT_RASTER_WGSL`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuBristleCapsule {
    /// `[x0, y0, x1, y1]` — segment start/end in document pixel space.
    pub p0_p1: [f32; 4],
    /// `[r0, r1, pressure, opacity]`
    pub geom: [f32; 4],
    /// `[bristle_idx_f, edge_weight, groove_scale, flags_f]`
    /// flags bit 0 (1.0): is_underbed, bit 1 (2.0): is_hybrid_stamp, bit 2 (4.0): is_knife
    pub strand: [f32; 4],
    /// `[stroke_dist, ds_step, tilt_mag, tangent_angle]`
    pub motion: [f32; 4],
}

impl GpuBristleCapsule {
    /// Document-space AABB `(min_x, min_y, max_x, max_y)` padded by radius + 3px.
    #[inline]
    pub fn doc_bounds(&self) -> (f32, f32, f32, f32) {
        let r = self.geom[0].max(self.geom[1]).max(1.0) + 3.0;
        let min_x = self.p0_p1[0].min(self.p0_p1[2]) - r;
        let min_y = self.p0_p1[1].min(self.p0_p1[3]) - r;
        let max_x = self.p0_p1[0].max(self.p0_p1[2]) + r;
        let max_y = self.p0_p1[1].max(self.p0_p1[3]) + r;
        (min_x, min_y, max_x, max_y)
    }
}

/// Deterministic fast hash in `[0..1)` for repeatable bristle layout.
#[inline]
fn hash_u32_f32(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x27D4_EB2D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 13;
    (x as f32) / 4_294_967_296.0
}

#[derive(Debug, Clone)]
struct BristleStrand {
    index: usize,
    /// Normalized lateral position across ferrule `[-1..+1]`.
    lateral_u: f32,
    /// Normalized longitudinal offset along ferrule `[-1..+1]` (round/filbert depth).
    longitudinal_v: f32,
    /// Clump cluster target lateral position `[-1..+1]`.
    clump_center_u: f32,
    /// Relative radius multiplier.
    width_factor: f32,
    /// Relative length factor (longer bristles drag slightly behind and touch down earlier).
    length_factor: f32,
    /// Outer edge ridge mounding weight (`0..=1`, highest near `|u| -> 1`).
    edge_weight: f32,
    /// Minimum pressure required to stay in contact (outer short bristles lift off first!).
    lift_off_pressure: f32,
    /// Staggered touchdown distance in pixels (scaled by brush radius).
    start_delay_factor: f32,
    /// Individual spring stiffness multiplier.
    stiffness_factor: f32,
    /// Groove crown height weight (`0.5..=1.25`).
    groove_scale: f32,

    // Dynamic world-space tip state
    cur_x: f32,
    cur_y: f32,
    prev_x: f32,
    prev_y: f32,
    prev_radius: f32,
    initialized: bool,
}

#[derive(Debug, Clone)]
struct UnderbedBand {
    lateral_u: f32,
    bristle_idx: usize,
    prev_x: f32,
    prev_y: f32,
    prev_radius: f32,
    initialized: bool,
}

/// Stateful multi-bristle trajectory physics simulator per active stroke.
pub struct BristleRibbonSimulator {
    profile: BristleProfilePreset,
    render_mode: BrushRenderMode,
    settings: BristleSettings,
    strands: Vec<BristleStrand>,
    underbed: Vec<UnderbedBand>,

    // Pre-compiled sensor LUTs (compiled ONCE on stroke start — zero per-frame rebuild!)
    size_luts: CompiledSensorLuts,
    op_luts: CompiledSensorLuts,
    splay_luts: CompiledSensorLuts,

    // Parallel-transported stroke frame
    has_frame: bool,
    last_x: f32,
    last_y: f32,
    last_pressure: f32,
    tangent_x: f32,
    tangent_y: f32,
    normal_x: f32,
    normal_y: f32,
    stroke_distance: f32,
    fixed_angle_rad: f32,
    follow_direction: bool,
    hybrid_accum_dist: f32,
}

impl BristleRibbonSimulator {
    /// Initializes a deterministic bristle bundle matching `config.bristle` and `config.render_mode`.
    pub fn new(config: &NativeBrushConfig, stroke_seed: u32) -> Self {
        let bs = config.bristle.unwrap_or_default();
        let count = (bs.count as usize).clamp(4, MAX_BRISTLES);
        let clumping = bs.clumping.clamp(0.0, 1.0);
        let irregularity = bs.irregularity.clamp(0.0, 1.0);
        let edge_ridge = bs.edge_ridge.clamp(0.0, 1.0);

        let clump_groups = ((count as f32 * (1.0 - clumping * 0.68)).round() as usize).clamp(2, count);
        let mut strands = Vec::with_capacity(count);

        for i in 0..count {
            let t = if count > 1 {
                (i as f32) / (count - 1) as f32
            } else {
                0.5
            };
            let base_u = t * 2.0 - 1.0; // -1..+1
            let r1 = hash_u32_f32(stroke_seed ^ (i as u32).wrapping_mul(1664525).wrapping_add(1013904223));
            let r2 = hash_u32_f32(stroke_seed ^ (i as u32).wrapping_mul(22695477).wrapping_add(1));
            let r3 = hash_u32_f32(stroke_seed ^ (i as u32).wrapping_mul(1103515245).wrapping_add(12345));
            let r4 = hash_u32_f32(stroke_seed ^ (i as u32).wrapping_mul(636413622).wrapping_add(97));

            // Profile-shaped cross-section layout
            let (mut lat_u, lon_v, mut width_f, mut len_f, lift_p) = match bs.profile {
                BristleProfilePreset::Round => {
                    // Concentric Vogel-spiral round tuft
                    let ring = ((i as f32 + 0.5) / count as f32).sqrt();
                    let theta = (i as f32) * 2.399_963_2 + r1 * 0.35;
                    let u = ring * theta.cos();
                    let v = ring * theta.sin();
                    let wf = 0.85 + 0.35 * (1.0 - ring * 0.5);
                    let lf = 1.0 - ring * 0.25;
                    let lp = ring * 0.32;
                    (u, v, wf, lf, lp)
                }
                BristleProfilePreset::Flat => {
                    // Chisel-edge rectangular ferrule — uniform length, crisp outer corners
                    let u = base_u + (r1 - 0.5) * (0.14 * irregularity);
                    let v = (r2 - 0.5) * 0.24;
                    let wf = 1.05 + (r3 - 0.5) * 0.25 * irregularity;
                    let lf = 0.95 + (r4 - 0.5) * 0.12 * irregularity;
                    let lp = base_u.abs() * 0.18;
                    (u, v, wf, lf, lp)
                }
                BristleProfilePreset::Filbert => {
                    // Oval dome tip — longest in center, tapered soft oval edges
                    let u = base_u + (r1 - 0.5) * (0.16 * irregularity);
                    let dome = (1.0 - (base_u * base_u).min(0.95)).sqrt();
                    let v = (r2 - 0.5) * 0.42 * dome;
                    let wf = 0.85 + 0.38 * dome;
                    let lf = 0.72 + 0.34 * dome;
                    let lp = (1.0 - dome) * 0.42;
                    (u, v, wf, lf, lp)
                }
                BristleProfilePreset::Fan => {
                    // Wide splayed arc of slender separated wisps
                    let u = base_u * 1.15 + (r1 - 0.5) * (0.20 * irregularity);
                    let arc = -0.35 * base_u * base_u;
                    let wf = 0.58 + 0.28 * r3;
                    let lf = 0.85 + 0.25 * (1.0 - base_u.abs());
                    let lp = 0.08 + base_u.abs() * 0.35;
                    (u, arc, wf, lf, lp)
                }
                BristleProfilePreset::Rake => {
                    // Deliberately spaced teeth (discrete comb grooves)
                    let teeth = (count / 3).clamp(4, 14);
                    let tooth_idx = i % teeth;
                    let tooth_u = (tooth_idx as f32 / (teeth - 1).max(1) as f32) * 2.0 - 1.0;
                    let u = tooth_u + (r1 - 0.5) * (0.04 + 0.05 * irregularity);
                    let v = (r2 - 0.5) * 0.15;
                    let wf = 0.62 + 0.18 * r3;
                    let lf = 0.95 + (r4 - 0.5) * 0.1;
                    let lp = 0.05 + r2 * 0.12;
                    (u, v, wf, lf, lp)
                }
                BristleProfilePreset::Knife => {
                    // Palette knife — crisp metallic straight blade with strong paint edge ridges
                    let u = base_u;
                    let v = 0.0;
                    let wf = 1.35;
                    let lf = 1.0;
                    let lp = 0.0;
                    (u, v, wf, lf, lp)
                }
                BristleProfilePreset::Custom => {
                    let u = base_u + (r1 - 0.5) * (0.28 * irregularity);
                    let v = (r2 - 0.5) * 0.55;
                    let wf = 0.8 + 0.4 * r3;
                    let lf = 0.8 + 0.3 * r4;
                    let lp = base_u.abs() * 0.28;
                    (u, v, wf, lf, lp)
                }
            };

            let group_id = (i * clump_groups) / count.max(1);
            let clump_center_u = if clump_groups > 1 {
                (group_id as f32 / (clump_groups - 1) as f32) * 2.0 - 1.0
            } else {
                0.0
            };
            // Pull strands toward their clump center proportionally to `clumping`
            if bs.profile != BristleProfilePreset::Knife && bs.profile != BristleProfilePreset::Rake
            {
                lat_u = lat_u + (clump_center_u - lat_u) * (clumping * 0.55);
            }
            lat_u = lat_u.clamp(-1.18, 1.18);

            // Edge ridge weight peaks sharply near |u| ~ 0.85..1.0
            let abs_u = lat_u.abs().min(1.0);
            let edge_w = (abs_u * abs_u * abs_u) * edge_ridge;
            width_f = (width_f * (1.0 + (r3 - 0.5) * 0.35 * irregularity)).clamp(0.35, 1.85);
            len_f = (len_f * bs.length.clamp(0.25, 2.0)).clamp(0.25, 2.2);

            let groove_scale = match bs.profile {
                BristleProfilePreset::Knife => 0.35 + edge_w * 1.45,
                BristleProfilePreset::Rake => 1.28,
                _ => (0.68 + 0.48 * r4 + edge_w * 0.55).clamp(0.4, 1.5),
            };

            strands.push(BristleStrand {
                index: i,
                lateral_u: lat_u,
                longitudinal_v: lon_v,
                clump_center_u,
                width_factor: width_f,
                length_factor: len_f,
                edge_weight: edge_w,
                lift_off_pressure: lift_p,
                start_delay_factor: if bs.profile == BristleProfilePreset::Knife {
                    0.0
                } else {
                    abs_u * 0.14 * irregularity + r2 * 0.08 * irregularity
                },
                stiffness_factor: (0.82 + 0.36 * r1).clamp(0.5, 1.3),
                groove_scale,
                cur_x: 0.0,
                cur_y: 0.0,
                prev_x: 0.0,
                prev_y: 0.0,
                prev_radius: 1.0,
                initialized: false,
            });
        }

        // 5-band cohesive under-bed spans [-0.72, -0.36, 0.0, +0.36, +0.72] across ferrule
        // with dedicated reservoir slots (`64..69`) so they NEVER collide with real bristles `0..64`!
        // (skipped for Rake & Fan which should expose discrete bristle gaps!)
        let mut underbed = Vec::new();
        if !matches!(
            bs.profile,
            BristleProfilePreset::Rake | BristleProfilePreset::Fan
        ) {
            for b in 0..UNDERBED_BANDS {
                let u = (b as f32 / (UNDERBED_BANDS.saturating_sub(1).max(1) as f32)) * 1.44 - 0.72;
                underbed.push(UnderbedBand {
                    lateral_u: u,
                    bristle_idx: UNDERBED_SLOT_BASE + b,
                    prev_x: 0.0,
                    prev_y: 0.0,
                    prev_radius: 1.0,
                    initialized: false,
                });
            }
        }

        let follow_direction = matches!(
            config.custom_tip_angle_dynamics,
            crate::brush::CspAngleDynamicsMode::Direction
                | crate::brush::CspAngleDynamicsMode::InitialDirection
                | crate::brush::CspAngleDynamicsMode::Tilt
        ) || bs.profile != BristleProfilePreset::Round;

        let size_luts = CompiledSensorLuts::from_sensor(config.size_sensor.as_ref());
        let op_luts = CompiledSensorLuts::from_sensor(config.opacity_sensor.as_ref());
        let splay_luts = CompiledSensorLuts::from_sensor(config.bristle_splay_sensor.as_ref());

        Self {
            profile: bs.profile,
            render_mode: config.render_mode,
            settings: bs,
            strands,
            underbed,
            size_luts,
            op_luts,
            splay_luts,
            has_frame: false,
            last_x: 0.0,
            last_y: 0.0,
            last_pressure: 0.5,
            tangent_x: 1.0,
            tangent_y: 0.0,
            normal_x: 0.0,
            normal_y: 1.0,
            stroke_distance: 0.0,
            fixed_angle_rad: config.custom_tip_angle.to_radians(),
            follow_direction,
            hybrid_accum_dist: 0.0,
        }
    }

    /// Number of independent bristle strands in this bundle (`4..=64`).
    #[inline]
    pub fn bristle_count(&self) -> usize {
        self.strands.len()
    }

    /// Steps the multi-bristle physical simulation across a slice of stabilized stroke points
    /// and emits continuous GPU capsules (`GpuBristleCapsule`) ready for compute pickup + raster.
    pub fn step_points(
        &mut self,
        points: &[StrokePoint],
        config: &NativeBrushConfig,
        out_capsules: &mut Vec<GpuBristleCapsule>,
    ) {
        for &pt in points {
            self.step_single_point(pt, config, out_capsules);
        }
    }

    fn step_single_point(
        &mut self,
        pt: StrokePoint,
        config: &NativeBrushConfig,
        out_capsules: &mut Vec<GpuBristleCapsule>,
    ) {
        let px = pt.x as f32;
        let py = pt.y as f32;
        if !px.is_finite() || !py.is_finite() {
            return;
        }
        let raw_pressure = if pt.pressure.is_finite() {
            pt.pressure
        } else {
            0.5
        };
        let pressure = if config.use_pressure {
            raw_pressure.clamp(0.02, 1.0)
        } else {
            1.0
        };
        let raw_tilt = (pt.tilt_x * pt.tilt_x + pt.tilt_y * pt.tilt_y).sqrt() / 90.0;
        let tilt_mag = if raw_tilt.is_finite() {
            raw_tilt.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw_vel = pt.velocity as f32;
        let velocity = if raw_vel.is_finite() {
            raw_vel.clamp(0.0, 10.0)
        } else {
            0.0
        };

        // Evaluate effective brush radius using CSP size sensor + min_size_factor
        let size_factor = if let Some(ref s) = config.size_sensor {
            evaluate_csp_sensor(
                s,
                Some(&self.size_luts),
                pressure,
                tilt_mag,
                velocity,
                self.stroke_distance,
                0.5,
            )
            .clamp(config.min_size_factor.max(0.05), 4.0)
        } else if config.use_pressure {
            let min_f = config.min_size_factor.clamp(0.05, 1.0);
            min_f + (1.0 - min_f) * pressure
        } else {
            1.0
        };

        // Evaluate dynamic splay expansion from pressure, tilt, and optional bristleSplaySensor
        let splay_sensor_val = config
            .bristle_splay_sensor
            .as_ref()
            .map(|s| {
                evaluate_csp_sensor(
                    s,
                    Some(&self.splay_luts),
                    pressure,
                    tilt_mag,
                    velocity,
                    self.stroke_distance,
                    0.5,
                )
            })
            .unwrap_or(pressure);
        let splay_expand =
            1.0 + self.settings.splay * (0.45 * splay_sensor_val + 0.35 * tilt_mag);

        let raw_radius = config.size * 0.5 * size_factor * splay_expand;
        let brush_radius = if raw_radius.is_finite() {
            raw_radius.clamp(0.75, 1024.0)
        } else {
            1.0
        };
        let thickness_ratio = config.thickness.clamp(0.15, 1.0);

        // Opacity / density modulation
        let op_factor = if let Some(ref s) = config.opacity_sensor {
            evaluate_csp_sensor(
                s,
                Some(&self.op_luts),
                pressure,
                tilt_mag,
                velocity,
                self.stroke_distance,
                0.5,
            )
        } else {
            1.0
        };
        let eff_opacity = (config.opacity * config.flow * op_factor).clamp(0.01, 1.0);

        if !self.has_frame {
            self.has_frame = true;
            self.last_x = px;
            self.last_y = py;
            self.last_pressure = pressure;
            let a = self.fixed_angle_rad;
            self.tangent_x = a.cos();
            self.tangent_y = a.sin();
            self.normal_x = -self.tangent_y;
            self.normal_y = self.tangent_x;
            self.init_positions(px, py, brush_radius, thickness_ratio);
            // Emit initial touchdown dabs so single-tap dots paint cleanly!
            self.emit_touchdown(
                px,
                py,
                brush_radius,
                pressure,
                eff_opacity,
                tilt_mag,
                out_capsules,
            );
            return;
        }

        let dx = px - self.last_x;
        let dy = py - self.last_y;
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < 0.35 {
            return;
        }

        // Subdivide large jumps into smooth physical substeps without double-subdividing
        // already-sampled Bezier segments (keeps capsule counts ~150-400/frame instead of 3,000!).
        let max_step = (brush_radius * 0.28).clamp(3.5, 16.0);
        let steps = ((dist / max_step).ceil() as usize).clamp(1, 16);
        let prev_x = self.last_x;
        let prev_y = self.last_y;
        let prev_p = self.last_pressure;

        for s in 1..=steps {
            let frac = s as f32 / steps as f32;
            let sx = prev_x + dx * frac;
            let sy = prev_y + dy * frac;
            let sp = prev_p + (pressure - prev_p) * frac;
            let step_dx = dx / steps as f32;
            let step_dy = dy / steps as f32;
            let step_len = dist / steps as f32;
            self.stroke_distance += step_len;

            // Parallel-transported tangent update with reversal-safe axis damping
            if self.follow_direction && step_len > 1e-4 {
                let dir_x = step_dx / step_len;
                let dir_y = step_dy / step_len;
                let dot = self.tangent_x * dir_x + self.tangent_y * dir_y;
                // If user sharply reverses direction (dot < -0.35), keep the ferrule axis aligned
                // smoothly rather than spinning 180° in place (prevents pinwheel artifacts!)
                let target_x = if dot < -0.35 { -dir_x } else { dir_x };
                let target_y = if dot < -0.35 { -dir_y } else { dir_y };
                let turn_rate = (step_len / (brush_radius * 0.45).max(3.0)).clamp(0.08, 0.62);
                let nx = self.tangent_x + (target_x - self.tangent_x) * turn_rate;
                let ny = self.tangent_y + (target_y - self.tangent_y) * turn_rate;
                let nlen = (nx * nx + ny * ny).sqrt().max(1e-5);
                self.tangent_x = nx / nlen;
                self.tangent_y = ny / nlen;

                // Apply custom_tip_angle offset
                let ca = self.fixed_angle_rad.cos();
                let sa = self.fixed_angle_rad.sin();
                let rot_tx = self.tangent_x * ca - self.tangent_y * sa;
                let rot_ty = self.tangent_x * sa + self.tangent_y * ca;
                self.normal_x = -rot_ty;
                self.normal_y = rot_tx;
            }

            let tangent_angle = self.tangent_y.atan2(self.tangent_x);
            let is_knife = self.profile == BristleProfilePreset::Knife;
            let max_strand_r = (brush_radius * 0.48).max(0.75);
            let base_strand_r = ((brush_radius * 1.95) / (self.strands.len() as f32).max(4.0))
                .clamp(0.75, max_strand_r);

            // 1. Emit cohesive 5-band under-bed first (provides smooth painterly paint body)
            let underbed_r = (brush_radius * 0.44).clamp(1.2, 512.0);
            for band in &mut self.underbed {
                let lat_off = band.lateral_u * brush_radius;
                let bx = sx + self.normal_x * lat_off;
                let by = sy + self.normal_y * lat_off;
                if band.initialized {
                    let bdx = bx - band.prev_x;
                    let bdy = by - band.prev_y;
                    let blen = (bdx * bdx + bdy * bdy).sqrt();
                    if blen >= 0.25 {
                        out_capsules.push(GpuBristleCapsule {
                            p0_p1: [band.prev_x, band.prev_y, bx, by],
                            geom: [
                                band.prev_radius,
                                underbed_r,
                                sp,
                                (eff_opacity * 0.72).clamp(0.02, 1.0),
                            ],
                            strand: [
                                band.bristle_idx as f32,
                                band.lateral_u.abs(),
                                0.45,
                                1.0, // bit 0: is_underbed
                            ],
                            motion: [self.stroke_distance, blen, tilt_mag, tangent_angle],
                        });
                        band.prev_x = bx;
                        band.prev_y = by;
                        band.prev_radius = underbed_r;
                    }
                } else {
                    band.prev_x = bx;
                    band.prev_y = by;
                    band.prev_radius = underbed_r;
                    band.initialized = true;
                }
            }

            // 2. Step each physical bristle strand with stiffness spring lag & pressure lift-off
            let stiffness = self.settings.stiffness.clamp(0.05, 1.0);
            let clumping = self.settings.clumping.clamp(0.0, 1.0);

            for st in &mut self.strands {
                // Staggered touchdown & low-pressure outer bristle lift-off
                let delay_px = st.start_delay_factor * brush_radius;
                if self.stroke_distance < delay_px {
                    continue;
                }
                if sp < st.lift_off_pressure * 0.85 {
                    st.initialized = false;
                    continue;
                }
                let contact_ramp = if st.lift_off_pressure > 0.01 {
                    ((sp - st.lift_off_pressure * 0.85) / 0.22).clamp(0.15, 1.0)
                } else {
                    1.0
                };

                // Target ferrule anchor point (clumping dynamically tightens under low pressure)
                let dyn_clump = clumping * (1.0 - sp * 0.35);
                let eff_u = st.lateral_u + (st.clump_center_u - st.lateral_u) * (dyn_clump * 0.28);
                let target_x = sx
                    + self.normal_x * (eff_u * brush_radius)
                    + self.tangent_x * (st.longitudinal_v * brush_radius * thickness_ratio);
                let target_y = sy
                    + self.normal_y * (eff_u * brush_radius)
                    + self.tangent_y * (st.longitudinal_v * brush_radius * thickness_ratio);

                // Spring stiffness integration toward target anchor (longer bristles lag more!)
                let follow = (stiffness * st.stiffness_factor / st.length_factor.max(0.4))
                    .clamp(0.18, 0.98);
                if st.initialized {
                    st.cur_x += (target_x - st.cur_x) * follow;
                    st.cur_y += (target_y - st.cur_y) * follow;
                } else {
                    st.cur_x = target_x;
                    st.cur_y = target_y;
                    st.prev_x = target_x;
                    st.prev_y = target_y;
                    st.prev_radius = (base_strand_r * st.width_factor).max(0.65);
                    st.initialized = true;
                    continue;
                }

                // Curvature inner-clamp: keep strand within 1.35× brush_radius of spine center
                let rel_x = st.cur_x - sx;
                let rel_y = st.cur_y - sy;
                let max_reach = brush_radius * 1.35;
                let reach2 = rel_x * rel_x + rel_y * rel_y;
                if reach2 > max_reach * max_reach {
                    let inv = max_reach / reach2.sqrt();
                    st.cur_x = sx + rel_x * inv;
                    st.cur_y = sy + rel_y * inv;
                }

                let sdx = st.cur_x - st.prev_x;
                let sdy = st.cur_y - st.prev_y;
                let slen = (sdx * sdx + sdy * sdy).sqrt();
                if slen < 0.2 {
                    continue;
                }

                let cur_r = (base_strand_r * st.width_factor * (0.7 + 0.35 * contact_ramp))
                    .clamp(0.65, brush_radius * 0.65);
                let flags = if is_knife { 4.0 } else { 0.0 };

                out_capsules.push(GpuBristleCapsule {
                    p0_p1: [st.prev_x, st.prev_y, st.cur_x, st.cur_y],
                    geom: [
                        st.prev_radius,
                        cur_r,
                        sp,
                        (eff_opacity * contact_ramp).clamp(0.02, 1.0),
                    ],
                    strand: [st.index as f32, st.edge_weight, st.groove_scale, flags],
                    motion: [self.stroke_distance, slen, tilt_mag, tangent_angle],
                });

                st.prev_x = st.cur_x;
                st.prev_y = st.cur_y;
                st.prev_radius = cur_r;
            }

            // 3. BristleHybrid mode: emit textured stamp-modulated hybrid capsules along spine
            if self.render_mode == BrushRenderMode::BristleHybrid {
                self.hybrid_accum_dist += step_len;
                let hybrid_spacing = (brush_radius * 2.0 * config.spacing.clamp(0.06, 0.5)).max(2.0);
                if self.hybrid_accum_dist >= hybrid_spacing {
                    self.hybrid_accum_dist = 0.0;
                    let mid_idx = (self.strands.len() / 2) as f32;
                    out_capsules.push(GpuBristleCapsule {
                        p0_p1: [sx, sy, sx + self.tangent_x * 0.5, sy + self.tangent_y * 0.5],
                        geom: [brush_radius, brush_radius, sp, eff_opacity * 0.65],
                        strand: [mid_idx, 0.25, 0.85, 2.0], // bit 1: is_hybrid_stamp
                        motion: [self.stroke_distance, hybrid_spacing, tilt_mag, tangent_angle],
                    });
                }
            }
        }

        self.last_x = px;
        self.last_y = py;
        self.last_pressure = pressure;
    }

    fn init_positions(&mut self, cx: f32, cy: f32, brush_radius: f32, thickness_ratio: f32) {
        for band in &mut self.underbed {
            let x = cx + self.normal_x * (band.lateral_u * brush_radius);
            let y = cy + self.normal_y * (band.lateral_u * brush_radius);
            band.prev_x = x;
            band.prev_y = y;
            band.prev_radius = (brush_radius * 0.44).clamp(1.2, 512.0);
            band.initialized = true;
        }
        let max_base_r = (brush_radius * 0.48).max(0.75);
        let base_r = ((brush_radius * 1.95) / (self.strands.len() as f32).max(4.0))
            .clamp(0.75, max_base_r);
        for st in &mut self.strands {
            let x = cx
                + self.normal_x * (st.lateral_u * brush_radius)
                + self.tangent_x * (st.longitudinal_v * brush_radius * thickness_ratio);
            let y = cy
                + self.normal_y * (st.lateral_u * brush_radius)
                + self.tangent_y * (st.longitudinal_v * brush_radius * thickness_ratio);
            st.cur_x = x;
            st.cur_y = y;
            st.prev_x = x;
            st.prev_y = y;
            st.prev_radius = (base_r * st.width_factor).max(0.65);
            st.initialized = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_touchdown(
        &self,
        cx: f32,
        cy: f32,
        brush_radius: f32,
        pressure: f32,
        eff_opacity: f32,
        tilt_mag: f32,
        out_capsules: &mut Vec<GpuBristleCapsule>,
    ) {
        let tangent_angle = self.tangent_y.atan2(self.tangent_x);
        let is_knife = self.profile == BristleProfilePreset::Knife;
        for st in &self.strands {
            if pressure < st.lift_off_pressure * 0.85 {
                continue;
            }
            out_capsules.push(GpuBristleCapsule {
                p0_p1: [
                    st.cur_x,
                    st.cur_y,
                    st.cur_x + self.tangent_x * 0.4,
                    st.cur_y + self.tangent_y * 0.4,
                ],
                geom: [st.prev_radius, st.prev_radius, pressure, eff_opacity * 0.85],
                strand: [
                    st.index as f32,
                    st.edge_weight,
                    st.groove_scale,
                    if is_knife { 4.0 } else { 0.0 },
                ],
                motion: [0.0, 0.5, tilt_mag, tangent_angle],
            });
        }
        if self.render_mode == BrushRenderMode::BristleHybrid {
            let mid_idx = (self.strands.len() / 2) as f32;
            out_capsules.push(GpuBristleCapsule {
                p0_p1: [cx, cy, cx + self.tangent_x * 0.5, cy + self.tangent_y * 0.5],
                geom: [brush_radius, brush_radius, pressure, eff_opacity * 0.65],
                strand: [mid_idx, 0.25, 0.85, 2.0],
                motion: [0.0, 0.5, tilt_mag, tangent_angle],
            });
        }
    }
}
