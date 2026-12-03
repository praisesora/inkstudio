//! Full CSP Multi-Sensor & Brush Dynamics Evaluator (`dynamics.rs`).
//!
//! Ports from `src/engine/BrushEngine.ts`:
//! - `compute_csp_tilt_magnitude` (spherical stylus tilt in `[0, 1]`)
//! - `evaluate_csp_sensor` (pressure + tilt + velocity + distance + random, all with curves/inverts)
//! - `compute_tip_stamp_dimensions` (`thickness` + `thicknessVertical` + natural tip aspect)
//! - `compute_elliptical_step_distance` + angular-sweep stepping
//! - `compute_gap_adjusted_alpha` (`adjustDensityByGap`)
//! - All 7 `CspAngleDynamicsMode`s
//! - All 6 `CspSubTipOrder`s & `flipH`/`flipV` (`none`/`random`/`alternate`)
//! - HSV + warm/cool temperature + FG/BG color dynamics (per-stroke & per-dab)
//! - Multi-axis jitter (`count` 1..10, `scatter`, `scatterBothAxes`, `sizeJitter`, `angleJitter`,
//!   `roundnessJitter`, `flowJitter`) & `CspSpraySettings` particle emitter
//! - Outputs packed GPU `GpuBrushDab` instances (80 bytes, 16-byte aligned) ready for
//!   zero-copy upload to DX12 instanced vertex/storage buffers.

use super::config::{
    BrushDynamics, CspAngleDynamicsMode, CspSensorConfig, CspSubTipOrder, CspTipFlipMode,
    NativeBrushConfig,
};
use super::prng::Xoshiro256StarStar;
use crate::stroke::{
    evaluate_csp_taper_factors, ArcLengthResampler, CompiledCurveLut, CubicBezierSegment,
    StrokePoint,
};
use bytemuck::{Pod, Zeroable};

/// Packed GPU instanced brush dab (`80 bytes`, five `vec4<f32>` attributes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuBrushDab {
    /// `[center_x_doc, center_y_doc, half_w_doc, half_h_doc]`
    pub pos_size: [f32; 4],
    /// `[cos_theta, sin_theta, sub_tip_layer_f32, hardness]`
    pub rot_tip: [f32; 4],
    /// `[fg_r, fg_g, fg_b, dab_alpha]` (straight RGB + premult alpha multiplier)
    pub color_rgba: [f32; 4],
    /// `[bg_r, bg_g, bg_b, grain_strength]` (BG color for dual-tone tips + effective per-dab grain)
    pub bg_grain: [f32; 4],
    /// `[flip_x_sign, flip_y_sign, pressure, stroke_angle_rad]`
    pub extra: [f32; 4],
}

impl GpuBrushDab {
    /// Axis-aligned document-space bounding box `(min_x, min_y, max_x, max_y)` including
    /// a small anti-aliasing & filter margin.
    #[inline]
    pub fn doc_bounds(&self) -> (f32, f32, f32, f32) {
        let cx = self.pos_size[0];
        let cy = self.pos_size[1];
        let hw = self.pos_size[2].abs();
        let hh = self.pos_size[3].abs();
        let c = self.rot_tip[0].abs();
        let s = self.rot_tip[1].abs();
        let ex = hw * c + hh * s + 2.0;
        let ey = hw * s + hh * c + 2.0;
        (cx - ex, cy - ey, cx + ex, cy + ey)
    }
}

/// Computes CSP spherical stylus tilt magnitude in `[0.0, 1.0]` from `tilt_x`, `tilt_y` in degrees `[-90, 90]`.
#[inline]
pub fn compute_csp_tilt_magnitude(tilt_x_deg: f32, tilt_y_deg: f32) -> f32 {
    let tx = (tilt_x_deg.clamp(-89.0, 89.0)).to_radians();
    let ty = (tilt_y_deg.clamp(-89.0, 89.0)).to_radians();
    let sx = tx.sin();
    let sy = ty.sin();
    let mag = (sx * sx + sy * sy).sqrt();
    // Normalize smoothly against 75-degree max practical stylus tilt
    (mag / 75.0f32.to_radians().sin()).clamp(0.0, 1.0)
}

/// Computes stylus tilt azimuth angle in radians (`atan2(tilt_y, tilt_x)`).
#[inline]
pub fn compute_tilt_azimuth_rad(tilt_x_deg: f32, tilt_y_deg: f32) -> f32 {
    if tilt_x_deg.abs() < 0.5 && tilt_y_deg.abs() < 0.5 {
        return 0.0;
    }
    tilt_y_deg.atan2(tilt_x_deg)
}

/// Pre-compiled curve LUTs for a [`CspSensorConfig`] so per-dab evaluation is O(1).
#[derive(Debug, Clone, Default)]
pub struct CompiledSensorLuts {
    pub pressure_lut: Option<CompiledCurveLut>,
    pub tilt_lut: Option<CompiledCurveLut>,
    pub velocity_lut: Option<CompiledCurveLut>,
}

impl CompiledSensorLuts {
    pub fn from_sensor(sensor: Option<&CspSensorConfig>) -> Self {
        let Some(s) = sensor else {
            return Self::default();
        };
        Self {
            pressure_lut: s
                .pressure_curve
                .as_ref()
                .filter(|c| c.len() >= 2)
                .map(|c| CompiledCurveLut::compile(c)),
            tilt_lut: s
                .tilt_curve
                .as_ref()
                .filter(|c| c.len() >= 2)
                .map(|c| CompiledCurveLut::compile(c)),
            velocity_lut: s
                .velocity_curve
                .as_ref()
                .filter(|c| c.len() >= 2)
                .map(|c| CompiledCurveLut::compile(c)),
        }
    }
}

/// Evaluates a multi-axis [`CspSensorConfig`] returning a combined multiplier.
///
/// Supports CSP `tilt_min..tilt_max` enlargement ceilings (e.g. `tilt_min: 1.0, tilt_max: 1.5`
/// for pen tilt swell on G-Pen, Real G-Pen, Rough Pen, and Sumi Brush Pen).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_csp_sensor(
    sensor: &CspSensorConfig,
    luts: Option<&CompiledSensorLuts>,
    pressure: f32,
    tilt_mag: f32,
    velocity_doc_per_ms: f32,
    arc_distance_doc: f32,
    rand_01: f32,
) -> f32 {
    evaluate_csp_sensor_channels(
        sensor,
        luts,
        pressure,
        tilt_mag,
        velocity_doc_per_ms,
        arc_distance_doc,
        rand_01,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn evaluate_csp_sensor_channels(
    sensor: &CspSensorConfig,
    luts: Option<&CompiledSensorLuts>,
    pressure: f32,
    tilt_mag: f32,
    velocity_doc_per_ms: f32,
    arc_distance_doc: f32,
    rand_01: f32,
    skip_pressure: bool,
) -> f32 {
    let mut factor = 1.0f32;
    let mut max_cap = 1.0f32;

    if !skip_pressure && sensor.use_pressure {
        let raw = pressure.clamp(0.0, 1.0);
        let mapped = luts
            .and_then(|l| l.pressure_lut.as_ref())
            .map(|lut| lut.evaluate(raw))
            .unwrap_or(raw);
        let lo = sensor.pressure_min.clamp(0.0, 1.0);
        factor *= lo + (1.0 - lo) * mapped;
    }

    if sensor.use_tilt {
        let raw = tilt_mag.clamp(0.0, 1.0);
        let mapped = luts
            .and_then(|l| l.tilt_lut.as_ref())
            .map(|lut| lut.evaluate(raw))
            .unwrap_or(raw);
        let lo = sensor.tilt_min.clamp(0.0, 10.0);
        let hi = if sensor.tilt_max > 0.0 {
            sensor.tilt_max.clamp(lo, 10.0)
        } else {
            1.0f32.max(lo)
        };
        factor *= lo + (hi - lo) * mapped;
        max_cap = max_cap.max(hi);
    }

    if sensor.use_velocity {
        // Normalize velocity (`px/ms`) against CSP ~2.5 px/ms fast gesture reference
        let mut raw = (velocity_doc_per_ms / 2.5).clamp(0.0, 1.0);
        if sensor.velocity_invert {
            raw = 1.0 - raw;
        }
        let mapped = luts
            .and_then(|l| l.velocity_lut.as_ref())
            .map(|lut| lut.evaluate(raw))
            .unwrap_or(raw);
        let lo = sensor.velocity_min.clamp(0.0, 1.0);
        factor *= lo + (1.0 - lo) * mapped;
    }

    if sensor.use_random {
        let lo = sensor.random_min.clamp(0.0, 1.0);
        factor *= lo + (1.0 - lo) * rand_01.clamp(0.0, 1.0);
    }

    if sensor.use_distance {
        let max_d = sensor.distance_max_px.max(1.0);
        let mut raw = (arc_distance_doc / max_d).clamp(0.0, 1.0);
        if sensor.distance_invert {
            raw = 1.0 - raw;
        }
        let lo = sensor.distance_min.clamp(0.0, 1.0);
        factor *= lo + (1.0 - lo) * raw;
    }

    factor.clamp(0.0, max_cap)
}

/// Computes stamp half-extents `(half_w, half_h)` preserving tip natural aspect ratio
/// (`tip_w / tip_h`), CSP `thickness` (0.10..=1.0), and `thickness_vertical`.
#[inline]
pub fn compute_tip_stamp_dimensions(
    diameter: f32,
    thickness: f32,
    thickness_vertical: bool,
    tip_aspect_w_over_h: f32,
) -> (f32, f32) {
    let d = diameter.max(0.25);
    let thick = thickness.clamp(0.10, 1.0);
    let aspect = tip_aspect_w_over_h.clamp(0.05, 20.0);

    let (mut w, mut h) = if aspect >= 1.0 {
        (d, d / aspect)
    } else {
        (d * aspect, d)
    };

    if thickness_vertical {
        w *= thick;
    } else {
        h *= thick;
    }

    ((w * 0.5).max(0.25), (h * 0.5).max(0.25))
}

/// Computes CSP-accurate elliptical step distance projected along the stroke direction so
/// flat/calligraphy/chisel tips step cleanly without scalloping along either axis.
#[inline]
pub fn compute_elliptical_step_distance(
    half_w: f32,
    half_h: f32,
    spacing_ratio: f32,
    stroke_angle_rad: f64,
    tip_angle_rad: f64,
) -> f64 {
    let rel = stroke_angle_rad - tip_angle_rad;
    let c = rel.cos();
    let s = rel.sin();
    let rx = (half_w as f64).max(0.25);
    let ry = (half_h as f64).max(0.25);
    // Support radius of rotated ellipse along stroke tangent
    let proj_radius = ((rx * c).powi(2) + (ry * s).powi(2)).sqrt();
    let eff_diam = proj_radius * 2.0;
    (eff_diam * (spacing_ratio as f64).clamp(0.015, 4.0)).max(0.35)
}

/// Computes CSP `adjustDensityByGap` per-dab alpha compensation.
#[inline]
pub fn compute_gap_adjusted_alpha(
    base_alpha: f32,
    spacing_ratio: f32,
    adjust_by_gap: bool,
) -> f32 {
    let a = base_alpha.clamp(0.0, 1.0);
    if !adjust_by_gap || a >= 0.995 || a <= 0.001 {
        return a;
    }
    // Reference CSP overlap factor calibrated at spacing = 0.25
    let ref_spacing = 0.25f32;
    let ratio = (spacing_ratio.clamp(0.02, 2.0) / ref_spacing).clamp(0.08, 4.0);
    (1.0 - (1.0 - a).powf(ratio)).clamp(0.004, 1.0)
}

/// Resolves horizontal and vertical flip signs (`+1.0` or `-1.0`).
#[inline]
pub fn resolve_tip_flip_signs(
    flip_h: CspTipFlipMode,
    flip_v: CspTipFlipMode,
    dab_index: u32,
    rand_h: f32,
    rand_v: f32,
) -> (f32, f32) {
    let sx = match flip_h {
        CspTipFlipMode::None => 1.0,
        CspTipFlipMode::Random => {
            if rand_h < 0.5 {
                -1.0
            } else {
                1.0
            }
        }
        CspTipFlipMode::Alternate => {
            if dab_index % 2 == 1 {
                -1.0
            } else {
                1.0
            }
        }
    };
    let sy = match flip_v {
        CspTipFlipMode::None => 1.0,
        CspTipFlipMode::Random => {
            if rand_v < 0.5 {
                -1.0
            } else {
                1.0
            }
        }
        CspTipFlipMode::Alternate => {
            if (dab_index / 2) % 2 == 1 {
                -1.0
            } else {
                1.0
            }
        }
    };
    (sx, sy)
}

/// Selects the active sub-tip layer index across all 6 CSP `subTipOrder` modes.
#[inline]
pub fn select_sub_tip_index(
    count: usize,
    order: CspSubTipOrder,
    dab_index: u32,
    last_idx: usize,
    stroke_angle_rad: f64,
    rand_val: f32,
) -> usize {
    if count <= 1 {
        return 0;
    }
    match order {
        CspSubTipOrder::Sequential => (dab_index as usize) % count,
        CspSubTipOrder::Reverse => {
            let i = (dab_index as usize) % count;
            count - 1 - i
        }
        CspSubTipOrder::Random => ((rand_val.clamp(0.0, 0.9999) * count as f32) as usize).min(count - 1),
        CspSubTipOrder::RandomNoRepeat => {
            let raw = ((rand_val.clamp(0.0, 0.9999) * (count - 1) as f32) as usize).min(count - 2);
            if raw >= last_idx {
                (raw + 1) % count
            } else {
                raw
            }
        }
        CspSubTipOrder::Once => (dab_index as usize).min(count - 1),
        CspSubTipOrder::Direction => {
            let norm = (stroke_angle_rad.rem_euclid(std::f64::consts::TAU)
                / std::f64::consts::TAU) as f32;
            ((norm * count as f32) as usize).min(count - 1)
        }
    }
}

/// Resolves dab rotation in radians across all 7 CSP `angleDynamics` modes.
#[allow(clippy::too_many_arguments)]
pub fn resolve_dab_angle_rad(
    base_angle_deg: f32,
    mode: CspAngleDynamicsMode,
    rotation_random_scale: f32,
    angle_jitter: f32,
    stroke_angle_rad: f64,
    initial_angle_rad: f64,
    tilt_x: f32,
    tilt_y: f32,
    twist_deg: f32,
    rand_signed: f32,
) -> f64 {
    let base = (base_angle_deg as f64).to_radians();
    let dyn_rad = match mode {
        CspAngleDynamicsMode::None => 0.0,
        CspAngleDynamicsMode::InitialDirection => initial_angle_rad,
        CspAngleDynamicsMode::Direction => stroke_angle_rad,
        CspAngleDynamicsMode::Tilt => compute_tilt_azimuth_rad(tilt_x, tilt_y) as f64,
        CspAngleDynamicsMode::Twist => (twist_deg as f64).to_radians(),
        CspAngleDynamicsMode::Random => {
            let scale = if rotation_random_scale > 0.001 {
                rotation_random_scale as f64
            } else {
                1.0
            };
            (rand_signed as f64) * std::f64::consts::PI * scale
        }
        CspAngleDynamicsMode::DirectionRandom => {
            let scale = rotation_random_scale.clamp(0.0, 1.0) as f64;
            stroke_angle_rad + (rand_signed as f64) * std::f64::consts::PI * scale
        }
    };
    let jitter_rad = (rand_signed as f64) * std::f64::consts::PI * (angle_jitter.clamp(0.0, 1.0) as f64);
    base + dyn_rad + jitter_rad
}

/// RGB `(0..=1)` -> HSV `(h in 0..=1, s in 0..=1, v in 0..=1)`.
#[inline]
fn rgb_to_hsv(rgb: [f32; 3]) -> [f32; 3] {
    let r = rgb[0].clamp(0.0, 1.0);
    let g = rgb[1].clamp(0.0, 1.0);
    let b = rgb[2].clamp(0.0, 1.0);
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let delta = max_c - min_c;

    let h = if delta < 1e-6 {
        0.0
    } else if max_c == r {
        (((g - b) / delta).rem_euclid(6.0)) / 6.0
    } else if max_c == g {
        (((b - r) / delta) + 2.0) / 6.0
    } else {
        (((r - g) / delta) + 4.0) / 6.0
    };
    let s = if max_c < 1e-6 { 0.0 } else { delta / max_c };
    [h, s, max_c]
}

/// HSV -> RGB `(0..=1)`.
#[inline]
fn hsv_to_rgb(hsv: [f32; 3]) -> [f32; 3] {
    let h = hsv[0].rem_euclid(1.0) * 6.0;
    let s = hsv[1].clamp(0.0, 1.0);
    let v = hsv[2].clamp(0.0, 1.0);
    let i = h.floor() as i32;
    let f = h - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    match i % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Applies InkStudio HSV + warm/cool temperature + FG/BG mixing color dynamics.
#[allow(clippy::too_many_arguments)]
pub fn apply_color_dynamics(
    fg: [f32; 3],
    bg: [f32; 3],
    dyn_cfg: &BrushDynamics,
    r_fg_bg: f32,
    r_hue: f32,
    r_sat: f32,
    r_lum: f32,
    r_temp: f32,
) -> [f32; 3] {
    if !dyn_cfg.color_jitter_enabled {
        return fg;
    }

    // 1. FG/BG blend jitter
    let mut rgb = fg;
    if dyn_cfg.fg_bg_jitter > 0.001 {
        let mix_t = (r_fg_bg.clamp(0.0, 1.0) * dyn_cfg.fg_bg_jitter.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        rgb = [
            rgb[0] + (bg[0] - rgb[0]) * mix_t,
            rgb[1] + (bg[1] - rgb[1]) * mix_t,
            rgb[2] + (bg[2] - rgb[2]) * mix_t,
        ];
    }

    // 2. HSV jitter
    if dyn_cfg.hue_jitter > 0.001
        || dyn_cfg.saturation_jitter > 0.001
        || dyn_cfg.luminance_jitter > 0.001
    {
        let mut hsv = rgb_to_hsv(rgb);
        // hue_jitter can be specified either normalized (0..1) or degrees (0..180)
        let hue_span = if dyn_cfg.hue_jitter > 1.0 {
            (dyn_cfg.hue_jitter / 360.0).clamp(0.0, 0.5)
        } else {
            dyn_cfg.hue_jitter.clamp(0.0, 1.0) * 0.5
        };
        hsv[0] = (hsv[0] + r_hue * hue_span).rem_euclid(1.0);
        hsv[1] = (hsv[1] + r_sat * dyn_cfg.saturation_jitter.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        hsv[2] = (hsv[2] + r_lum * dyn_cfg.luminance_jitter.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        rgb = hsv_to_rgb(hsv);
    }

    // 3. Painterly warm/cool color temperature jitter
    if dyn_cfg.temperature_jitter > 0.001 {
        let shift = r_temp * dyn_cfg.temperature_jitter.clamp(0.0, 1.0) * 0.35;
        rgb[0] = (rgb[0] + shift).clamp(0.0, 1.0);
        rgb[1] = (rgb[1] + shift * 0.2).clamp(0.0, 1.0);
        rgb[2] = (rgb[2] - shift).clamp(0.0, 1.0);
    }

    rgb
}

/// Stateful per-stroke dab emitter generating GPU-ready [`GpuBrushDab`] instances
/// for one brush stream (either primary brush or Dual Brush secondary pass).
#[derive(Debug, Clone)]
pub struct StrokeDabEmitter {
    config: NativeBrushConfig,
    tip_count: usize,
    tip_aspect: f32,
    resampler: ArcLengthResampler,
    rng: Xoshiro256StarStar,
    size_luts: CompiledSensorLuts,
    opacity_luts: CompiledSensorLuts,
    density_luts: CompiledSensorLuts,
    thickness_luts: CompiledSensorLuts,
    interval_luts: CompiledSensorLuts,
    tex_density_luts: CompiledSensorLuts,
    spray_size_luts: CompiledSensorLuts,
    spray_density_luts: CompiledSensorLuts,
    stroke_color: [f32; 3],
    pub stroke_grain_offset: [f32; 2],
    last_tip_idx: usize,
    dab_counter: u32,
}

impl StrokeDabEmitter {
    pub fn new(
        config: NativeBrushConfig,
        stroke_seed: u64,
        tip_count: usize,
        tip_aspect_w_over_h: f32,
    ) -> Self {
        let mut rng = Xoshiro256StarStar::seed_from_u64(stroke_seed);
        let stroke_color = if config.dynamics.color_jitter_enabled && !config.dynamics.color_jitter_per_dab {
            apply_color_dynamics(
                config.fg_color,
                config.bg_color,
                &config.dynamics,
                rng.next_f32(),
                rng.next_signed_f32(),
                rng.next_signed_f32(),
                rng.next_signed_f32(),
                rng.next_signed_f32(),
            )
        } else {
            config.fg_color
        };
        let stroke_grain_offset = [rng.next_f32(), rng.next_f32()];

        let size_luts = CompiledSensorLuts::from_sensor(config.size_sensor.as_ref());
        let opacity_luts = CompiledSensorLuts::from_sensor(config.opacity_sensor.as_ref());
        let density_luts = CompiledSensorLuts::from_sensor(config.density_sensor.as_ref());
        let thickness_luts = CompiledSensorLuts::from_sensor(config.thickness_sensor.as_ref());
        let interval_luts = CompiledSensorLuts::from_sensor(config.interval_sensor.as_ref());
        let tex_density_luts = CompiledSensorLuts::from_sensor(config.texture_density_sensor.as_ref());
        let spray_size_luts = CompiledSensorLuts::from_sensor(
            config.spray.as_ref().and_then(|s| s.size_sensor.as_ref()),
        );
        let spray_density_luts = CompiledSensorLuts::from_sensor(
            config.spray.as_ref().and_then(|s| s.density_sensor.as_ref()),
        );

        Self {
            config,
            tip_count: tip_count.max(1),
            tip_aspect: tip_aspect_w_over_h.clamp(0.05, 20.0),
            resampler: ArcLengthResampler::new(),
            rng,
            size_luts,
            opacity_luts,
            density_luts,
            thickness_luts,
            interval_luts,
            tex_density_luts,
            spray_size_luts,
            spray_density_luts,
            stroke_color,
            stroke_grain_offset,
            last_tip_idx: 0,
            dab_counter: 0,
        }
    }

    pub fn config(&self) -> &NativeBrushConfig {
        &self.config
    }

    /// Emits dab(s) for a single contact point (pointer-down dot before any drag).
    pub fn emit_initial_point(
        &mut self,
        pt: &StrokePoint,
        total_length: Option<f64>,
        exit_vel: f64,
        out: &mut Vec<GpuBrushDab>,
    ) {
        self.emit_at_sample(pt, 0.0, 0.0, total_length, exit_vel, out);
    }

    /// Resamples a sealed cubic Bézier segment and appends GPU dabs to `out`.
    pub fn emit_segment(
        &mut self,
        seg: &CubicBezierSegment,
        total_length: Option<f64>,
        exit_vel: f64,
        out: &mut Vec<GpuBrushDab>,
    ) {
        let config = &self.config;
        let base_spacing = config.spacing.clamp(0.02, 4.0);
        let thickness = config.thickness.clamp(0.10, 1.0);
        let thickness_vert = config.thickness_vertical;
        let tip_aspect = self.tip_aspect;
        let base_angle_deg = config.custom_tip_angle;
        let angle_mode = config.custom_tip_angle_dynamics;
        let interval_sensor = config.interval_sensor.as_ref();
        let interval_luts = &self.interval_luts;
        let use_tilt = config.use_tilt
            || interval_sensor.is_some_and(|s| s.use_tilt)
            || config.size_sensor.as_ref().is_some_and(|s| s.use_tilt);
        let tilt_scale = config.tilt_scale.clamp(0.2, 4.0);
        let current_arc = self.resampler.total_arc_length;

        let samples = self.resampler.resample_segment(seg, |pt, angle_rad| {
            let tilt_mag = if use_tilt {
                compute_csp_tilt_magnitude(pt.tilt_x, pt.tilt_y)
            } else {
                0.0
            };
            let eff_diam = pt.width * (1.0 + tilt_mag * (tilt_scale - 1.0).max(0.0));
            let (hw, hh) = compute_tip_stamp_dimensions(eff_diam, thickness, thickness_vert, tip_aspect);
            let approx_tip_angle = match angle_mode {
                CspAngleDynamicsMode::Direction | CspAngleDynamicsMode::DirectionRandom => {
                    angle_rad + (base_angle_deg as f64).to_radians()
                }
                _ => (base_angle_deg as f64).to_radians(),
            };
            let interval_mult = if let Some(isen) = interval_sensor {
                if isen.is_any_enabled() {
                    evaluate_csp_sensor(
                        isen,
                        Some(interval_luts),
                        pt.pressure,
                        tilt_mag,
                        pt.velocity as f32,
                        current_arc as f32,
                        0.5,
                    )
                    .max(0.15)
                } else {
                    1.0
                }
            } else {
                1.0
            };
            compute_elliptical_step_distance(hw, hh, base_spacing * interval_mult, angle_rad, approx_tip_angle)
        });

        for s in samples {
            self.emit_at_sample(
                &s.point,
                s.angle_rad,
                s.arc_distance,
                total_length,
                exit_vel,
                out,
            );
        }
    }

    /// Evaluates all CSP sensors, taper, jitter, spray, color dynamics, flip, and sub-tip selection
    /// for a single resampled point and appends 1..N [`GpuBrushDab`]s to `out`.
    fn emit_at_sample(
        &mut self,
        pt: &StrokePoint,
        stroke_angle_rad: f64,
        arc_dist: f64,
        total_length: Option<f64>,
        exit_vel: f64,
        out: &mut Vec<GpuBrushDab>,
    ) {
        let any_tilt = self.config.use_tilt
            || self.config.size_sensor.as_ref().is_some_and(|s| s.use_tilt)
            || self.config.opacity_sensor.as_ref().is_some_and(|s| s.use_tilt)
            || self.config.density_sensor.as_ref().is_some_and(|s| s.use_tilt)
            || self.config.thickness_sensor.as_ref().is_some_and(|s| s.use_tilt)
            || self.config.texture_density_sensor.as_ref().is_some_and(|s| s.use_tilt);
        let tilt_mag = if any_tilt {
            compute_csp_tilt_magnitude(pt.tilt_x, pt.tilt_y)
        } else {
            0.0
        };
        let vel = pt.velocity as f32;
        let arc_f = arc_dist as f32;

        // 1. Evaluate CSP Starting/Ending Taper factors
        let taper_factors = self
            .config
            .taper
            .as_ref()
            .map(|t| evaluate_csp_taper_factors(t, arc_dist, total_length, exit_vel))
            .unwrap_or_default();

        // 2. Size sensor + tilt spread + taper (borrowed by reference — ZERO per-dab clone!)
        let mut diameter = pt.width.max(0.2);
        if let Some(ref ss) = self.config.size_sensor {
            let skip_pressure = self.config.use_pressure;
            if ss.is_any_enabled_channels(skip_pressure) {
                let r = self.rng.next_f32();
                let mult = evaluate_csp_sensor_channels(
                    ss,
                    Some(&self.size_luts),
                    pt.pressure,
                    tilt_mag,
                    vel,
                    arc_f,
                    r,
                    skip_pressure,
                );
                diameter *= mult;
            }
        }
        if self.config.use_tilt && tilt_mag > 0.01 {
            let spread = 1.0 + tilt_mag * (self.config.tilt_scale.clamp(0.5, 4.0) - 1.0).max(0.0);
            diameter *= spread;
        }
        diameter = (diameter * taper_factors.size).max(0.25);

        // 3. Thickness + thickness sensor (CSP 0.10 floor)
        let mut thickness = self.config.thickness.clamp(0.10, 1.0);
        if let Some(ref ts) = self.config.thickness_sensor {
            if ts.is_any_enabled() {
                let r = self.rng.next_f32();
                let mult = evaluate_csp_sensor(
                    ts,
                    Some(&self.thickness_luts),
                    pt.pressure,
                    tilt_mag,
                    vel,
                    arc_f,
                    r,
                );
                thickness = (thickness * mult).clamp(0.10, 1.0);
            }
        }

        // 4. Opacity / Flow / Brush Density sensors + gap adjustment + taper
        let mut alpha = self.config.flow.clamp(0.01, 1.0) * self.config.brush_density.clamp(0.01, 1.0);
        if let Some(ref os) = self.config.opacity_sensor {
            if os.is_any_enabled() {
                let r = self.rng.next_f32();
                alpha *= evaluate_csp_sensor(
                    os,
                    Some(&self.opacity_luts),
                    pt.pressure,
                    tilt_mag,
                    vel,
                    arc_f,
                    r,
                );
            }
        }
        if let Some(ref ds) = self.config.density_sensor {
            if ds.is_any_enabled() {
                let r = self.rng.next_f32();
                alpha *= evaluate_csp_sensor(
                    ds,
                    Some(&self.density_luts),
                    pt.pressure,
                    tilt_mag,
                    vel,
                    arc_f,
                    r,
                );
            }
        }
        alpha *= taper_factors.opacity * taper_factors.density;
        alpha = compute_gap_adjusted_alpha(
            alpha,
            self.config.spacing,
            self.config.adjust_density_by_gap,
        );

        // 5. Texture density sensor
        let mut grain_strength = self.config.effective_grain_strength();
        if grain_strength > 0.001 {
            if let Some(ref tds) = self.config.texture_density_sensor {
                if tds.is_any_enabled() {
                    let r = self.rng.next_f32();
                    grain_strength *= evaluate_csp_sensor(
                        tds,
                        Some(&self.tex_density_luts),
                        pt.pressure,
                        tilt_mag,
                        vel,
                        arc_f,
                        r,
                    );
                }
            }
        }

        let initial_angle = if self.resampler.has_initial_angle {
            self.resampler.initial_angle_rad
        } else {
            stroke_angle_rad
        };

        // 6. Spraying Effect mode (borrowed by reference — ZERO per-dab clone!)
        if let Some(ref spray) = self.config.spray {
            if spray.enabled {
                let spray_radius = (diameter * 0.5).max(1.0);
                let mut p_count_f = spray.density.clamp(1.0, 20.0);
                if let Some(ref dsen) = spray.density_sensor {
                    if dsen.is_any_enabled() {
                        let r = self.rng.next_f32();
                        p_count_f *= evaluate_csp_sensor(
                            dsen,
                            Some(&self.spray_density_luts),
                            pt.pressure,
                            tilt_mag,
                            vel,
                            arc_f,
                            r,
                        );
                    }
                }
                let p_count = (p_count_f.round() as usize).clamp(1, 24);
                let mut p_diam = if spray.link_size {
                    (spray.particle_size * (diameter / self.config.size.max(1.0))).max(0.5)
                } else {
                    spray.particle_size.max(0.5)
                };
                if let Some(ref ssen) = spray.size_sensor {
                    if ssen.is_any_enabled() {
                        let r = self.rng.next_f32();
                        p_diam *= evaluate_csp_sensor(
                            ssen,
                            Some(&self.spray_size_luts),
                            pt.pressure,
                            tilt_mag,
                            vel,
                            arc_f,
                            r,
                        );
                    }
                }

                // Deviation biases particles toward center (<0) or rim (>0)
                let dev = spray.deviation.clamp(-1.0, 1.0);
                let radial_exp = if dev >= 0.0 {
                    0.5 * (1.0 - dev * 0.75)
                } else {
                    0.5 + (-dev) * 1.4
                };

                for _ in 0..p_count {
                    let theta = self.rng.next_f32() * std::f32::consts::TAU;
                    let r_frac = self.rng.next_f32().powf(radial_exp);
                    let dist = r_frac * spray_radius;
                    let px = pt.x as f32 + theta.cos() * dist;
                    let py = pt.y as f32 + theta.sin() * dist;

                    let size_j = 1.0 - self.rng.next_f32() * self.config.dynamics.size_jitter.clamp(0.0, 0.95);
                    let d = (p_diam * size_j).max(0.4);
                    let (hw, hh) = compute_tip_stamp_dimensions(
                        d,
                        thickness,
                        self.config.thickness_vertical,
                        self.tip_aspect,
                    );
                    let angle_rad = resolve_dab_angle_rad(
                        spray.direction,
                        spray.direction_dynamics,
                        1.0,
                        self.config.dynamics.angle_jitter,
                        stroke_angle_rad,
                        initial_angle,
                        pt.tilt_x,
                        pt.tilt_y,
                        pt.twist,
                        self.rng.next_signed_f32(),
                    );
                    let sub_idx = select_sub_tip_index(
                        self.tip_count,
                        self.config.sub_tip_order,
                        self.dab_counter,
                        self.last_tip_idx,
                        stroke_angle_rad,
                        self.rng.next_f32(),
                    );
                    self.last_tip_idx = sub_idx;
                    let (fx, fy) = resolve_tip_flip_signs(
                        self.config.flip_h,
                        self.config.flip_v,
                        self.dab_counter,
                        self.rng.next_f32(),
                        self.rng.next_f32(),
                    );
                    let dab_rgb =
                        Self::eval_dab_color_split(&self.config, self.stroke_color, &mut self.rng);
                    let flow_j = 1.0 - self.rng.next_f32() * self.config.dynamics.flow_jitter.clamp(0.0, 0.95);
                    let dab_a = (alpha * flow_j).clamp(0.004, 1.0);
                    self.dab_counter = self.dab_counter.wrapping_add(1);

                    out.push(GpuBrushDab {
                        pos_size: [px, py, hw, hh],
                        rot_tip: [
                            angle_rad.cos() as f32,
                            angle_rad.sin() as f32,
                            sub_idx as f32,
                            self.config.hardness.clamp(0.0, 1.0),
                        ],
                        color_rgba: [dab_rgb[0], dab_rgb[1], dab_rgb[2], dab_a],
                        bg_grain: [
                            self.config.bg_color[0],
                            self.config.bg_color[1],
                            self.config.bg_color[2],
                            grain_strength,
                        ],
                        extra: [fx, fy, pt.pressure, stroke_angle_rad as f32],
                    });
                }
                return;
            }
        }

        // 7. Standard stamp brush + multi-axis jitter (`count` 1..10, scatter, size/angle/roundness/flow jitter)
        let count = self.config.dynamics.count.clamp(1, 10);
        let scatter_amp = self.config.dynamics.scatter.clamp(0.0, 4.0) * diameter;
        let perp_x = -stroke_angle_rad.sin() as f32;
        let perp_y = stroke_angle_rad.cos() as f32;
        let tang_x = stroke_angle_rad.cos() as f32;
        let tang_y = stroke_angle_rad.sin() as f32;

        for _ in 0..count {
            let mut cx = pt.x as f32;
            let mut cy = pt.y as f32;
            if scatter_amp > 0.01 {
                let lat = self.rng.next_signed_f32() * scatter_amp;
                cx += perp_x * lat;
                cy += perp_y * lat;
                if self.config.dynamics.scatter_both_axes {
                    let along = self.rng.next_signed_f32() * scatter_amp;
                    cx += tang_x * along;
                    cy += tang_y * along;
                }
            }

            let size_j = 1.0 - self.rng.next_f32() * self.config.dynamics.size_jitter.clamp(0.0, 0.95);
            let round_j = 1.0 - self.rng.next_f32() * self.config.dynamics.roundness_jitter.clamp(0.0, 0.90);
            let flow_j = 1.0 - self.rng.next_f32() * self.config.dynamics.flow_jitter.clamp(0.0, 0.95);

            let eff_d = (diameter * size_j).max(0.25);
            let eff_thick = (thickness * round_j).clamp(0.10, 1.0);
            let (hw, hh) = compute_tip_stamp_dimensions(
                eff_d,
                eff_thick,
                self.config.thickness_vertical,
                self.tip_aspect,
            );

            let angle_rad = resolve_dab_angle_rad(
                self.config.custom_tip_angle,
                self.config.custom_tip_angle_dynamics,
                self.config.custom_tip_rotation_random_scale,
                self.config.dynamics.angle_jitter,
                stroke_angle_rad,
                initial_angle,
                pt.tilt_x,
                pt.tilt_y,
                pt.twist,
                self.rng.next_signed_f32(),
            );

            let sub_idx = select_sub_tip_index(
                self.tip_count,
                self.config.sub_tip_order,
                self.dab_counter,
                self.last_tip_idx,
                stroke_angle_rad,
                self.rng.next_f32(),
            );
            self.last_tip_idx = sub_idx;

            let (fx, fy) = resolve_tip_flip_signs(
                self.config.flip_h,
                self.config.flip_v,
                self.dab_counter,
                self.rng.next_f32(),
                self.rng.next_f32(),
            );

            let dab_rgb = self.eval_dab_color();
            let dab_a = (alpha * flow_j).clamp(0.004, 1.0);
            self.dab_counter = self.dab_counter.wrapping_add(1);

            out.push(GpuBrushDab {
                pos_size: [cx, cy, hw, hh],
                rot_tip: [
                    angle_rad.cos() as f32,
                    angle_rad.sin() as f32,
                    sub_idx as f32,
                    self.config.hardness.clamp(0.0, 1.0),
                ],
                color_rgba: [dab_rgb[0], dab_rgb[1], dab_rgb[2], dab_a],
                bg_grain: [
                    self.config.bg_color[0],
                    self.config.bg_color[1],
                    self.config.bg_color[2],
                    grain_strength,
                ],
                extra: [fx, fy, pt.pressure, stroke_angle_rad as f32],
            });
        }
    }

    #[inline]
    fn eval_dab_color(&mut self) -> [f32; 3] {
        Self::eval_dab_color_split(&self.config, self.stroke_color, &mut self.rng)
    }

    #[inline]
    fn eval_dab_color_split(
        config: &NativeBrushConfig,
        stroke_color: [f32; 3],
        rng: &mut Xoshiro256StarStar,
    ) -> [f32; 3] {
        if config.dynamics.color_jitter_enabled && config.dynamics.color_jitter_per_dab {
            apply_color_dynamics(
                config.fg_color,
                config.bg_color,
                &config.dynamics,
                rng.next_f32(),
                rng.next_signed_f32(),
                rng.next_signed_f32(),
                rng.next_signed_f32(),
                rng.next_signed_f32(),
            )
        } else {
            stroke_color
        }
    }
}
