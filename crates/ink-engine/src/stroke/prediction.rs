//! Native Speculative Stroke Head Prediction (`prediction.rs`).
//!
//! Strictly ephemeral: builds transient predicted cubic Bézier segments from:
//! 1. The unsealed trailing spline bridge (`provisional_tail`),
//! 2. Smooth stabilizer catch-up toward the latest raw stylus coordinate, and
//! 3. Bounded velocity lookahead (`~10–14 ms`) along the instantaneous stroke tangent.
//!
//! Never mutates committed knots, stabilizer history, or document dirty bounds.
//! Rendered natively inside the `wgpu` compositor frame so `#ink-predicted-canvas`
//! can be completely deleted from the DOM!

use super::spline::{generate_provisional_segment, CubicBezierSegment, SplineGenerator};
use super::stabilizer::{InputStabilizer, StabilizerMode};
use super::StrokePoint;

/// Configuration for speculative stroke head prediction.
#[derive(Debug, Clone, Copy)]
pub struct PredictionConfig {
    /// Lookahead horizon in milliseconds (default `12.0` ms, ~1 frame at 80–120 Hz).
    pub lookahead_ms: f64,
    /// Maximum velocity lookahead extension in screen pixels (prevents overshoot on turns).
    pub max_lookahead_screen_px: f64,
    /// Maximum catch-up bridge length in screen pixels.
    pub max_catchup_screen_px: f64,
}

impl Default for PredictionConfig {
    fn default() -> Self {
        Self {
            lookahead_ms: 12.0,
            max_lookahead_screen_px: 28.0,
            max_catchup_screen_px: 64.0,
        }
    }
}

/// Strictly ephemeral predicted tip geometry built from read-only references to
/// `SplineGenerator` and `InputStabilizer`, evaluated at the stabilizer's latest timestamp.
pub fn build_predicted_segments(
    spline: &SplineGenerator,
    stabilizer: &InputStabilizer,
    zoom: f64,
    config: PredictionConfig,
) -> Vec<CubicBezierSegment> {
    build_predicted_segments_at(
        spline,
        stabilizer,
        zoom,
        stabilizer.last_timestamp_ms(),
        config,
    )
}

/// Strictly ephemeral predicted tip geometry evaluated at wall-clock `now_ms`, applying:
/// - Curved cascade catch-up bridge `(s2, s1)` (skipped in Pull-String mode so string doesn't snap),
/// - Stationary dwell decay `exp(-dwell_ms / 12.0)` so paused strokes retract cleanly instead of
///   leaving a floating spear,
/// - Curvature damping `1 / (1 + (angular_rate * lookahead_ms * 3.5)^2)` and high-stabilization
///   lookahead attenuation so tight loops and heavy stabilization never overshoot.
pub fn build_predicted_segments_at(
    spline: &SplineGenerator,
    stabilizer: &InputStabilizer,
    zoom: f64,
    now_ms: f64,
    config: PredictionConfig,
) -> Vec<CubicBezierSegment> {
    let knots = spline.knots();
    if knots.is_empty() {
        return Vec::new();
    }

    let safe_zoom = zoom.clamp(0.05, 64.0);
    let mut out = spline.provisional_tail();

    let last_knot = *knots.last().unwrap();
    let prev_knot = if knots.len() >= 2 && !last_knot.is_corner {
        Some(knots[knots.len() - 2])
    } else {
        None
    };

    let dwell_ms = (now_ms - stabilizer.last_motion_timestamp_ms()).max(0.0);
    let dwell_decay = (-dwell_ms / 12.0).exp();

    let mut head_anchor = last_knot;
    let mut head_prev = prev_knot;
    let min_bridge_doc = (0.6 / safe_zoom).max(0.2);

    // 1. Curved stabilizer catch-up segment toward raw stylus tip (WeightedEma mode only)
    if stabilizer.mode() != StabilizerMode::PullString && dwell_decay > 0.08 {
        let (raw_x, raw_y) = stabilizer.last_raw();
        let dx_raw = raw_x - last_knot.x;
        let dy_raw = raw_y - last_knot.y;
        let dist_raw = dx_raw.hypot(dy_raw);

        if dist_raw > min_bridge_doc {
            let max_bridge_doc = (config.max_catchup_screen_px / safe_zoom) * dwell_decay;
            let clamped_dist = dist_raw.min(max_bridge_doc);
            if clamped_dist > min_bridge_doc {
                let scale = clamped_dist / dist_raw;
                let end_x = last_knot.x + dx_raw * scale;
                let end_y = last_knot.y + dy_raw * scale;
                let raw_p = stabilizer.last_raw_pressure();
                let catchup_p = last_knot.pressure + (raw_p - last_knot.pressure) * (scale as f32);
                let width_ratio = if last_knot.pressure > 1e-3 {
                    (catchup_p / last_knot.pressure).clamp(0.25, 1.75)
                } else {
                    1.0
                };
                let catchup_pt = StrokePoint {
                    x: end_x,
                    y: end_y,
                    pressure: catchup_p.clamp(0.0, 1.0),
                    width: (last_knot.width * width_ratio).max(0.25),
                    is_corner: false,
                    ..last_knot
                };
                // Use cascade interior control points (s2, s1) when they lie cleanly between
                // last_knot and raw_tip to preserve C1 curvature instead of drawing a straight chord.
                let ((s2x, s2y), (s1x, s1y)) = stabilizer.cascade_control_points();
                let c1x = last_knot.x + (s2x - last_knot.x) * scale;
                let c1y = last_knot.y + (s2y - last_knot.y) * scale;
                let c2x = last_knot.x + (s1x - last_knot.x) * scale;
                let c2y = last_knot.y + (s1y - last_knot.y) * scale;
                let cascade_span = (c1x - last_knot.x).hypot(c1y - last_knot.y)
                    + (c2x - c1x).hypot(c2y - c1y);
                if cascade_span > min_bridge_doc * 0.5 && cascade_span < clamped_dist * 1.6 {
                    out.push(CubicBezierSegment {
                        p0: head_anchor,
                        cp1x: c1x,
                        cp1y: c1y,
                        cp2x: c2x,
                        cp2y: c2y,
                        p3: catchup_pt,
                    });
                } else {
                    out.push(generate_provisional_segment(head_prev, head_anchor, catchup_pt));
                }
                head_prev = Some(head_anchor);
                head_anchor = catchup_pt;
            }
        }
    }

    // 2. Bounded velocity lookahead (~12ms), attenuated by dwell, curvature, and stabilization level
    let vel = stabilizer.velocity_doc_per_ms();
    let (tx, ty, has_tangent) = stabilizer.tangent();
    let screen_vel = vel * safe_zoom;
    if has_tangent && screen_vel > 0.25 && config.lookahead_ms > 0.0 && dwell_decay > 0.08 {
        let ang_rate = stabilizer.angular_rate_rad_per_ms();
        let turn_term = ang_rate * config.lookahead_ms * 3.5;
        let curvature_damp = 1.0 / (1.0 + turn_term * turn_term);
        let stab_level = (stabilizer.stabilization_level() as f64).clamp(0.0, 50.0);
        let stab_damp = 1.0 / (1.0 + stab_level * 0.06);
        let eff_look_ms = config.lookahead_ms * dwell_decay * curvature_damp * stab_damp;
        let look_doc = (vel * eff_look_ms)
            .min((config.max_lookahead_screen_px / safe_zoom) * dwell_decay * curvature_damp);
        if look_doc > min_bridge_doc {
            let look_pt = StrokePoint {
                x: head_anchor.x + tx * look_doc,
                y: head_anchor.y + ty * look_doc,
                is_corner: false,
                ..head_anchor
            };
            out.push(generate_provisional_segment(head_prev, head_anchor, look_pt));
        }
    }

    out
}
