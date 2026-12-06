//! Native Stroke Head Rendering (`prediction.rs`).
//!
//! Strictly ephemeral: renders the unsealed trailing spline segment (`provisional_tail`)
//! directly inside the `wgpu` compositor frame without mutating committed knots, stabilizer
//! history, or document dirty bounds.
//!
//! By default (`PredictionConfig::default()`), speculative velocity lookahead and raw-cursor
//! catch-up bridging are disabled (`0.0`) so the visible stroke NEVER overshoots past the
//! cursor, never wiggles with unstabilized raw digitizer noise, and never retracts like jelly
//! on turns or stops. Callers that explicitly opt in via non-zero `PredictionConfig` retain
//! dwell-decayed catch-up and curvature-damped lookahead.

use super::spline::{generate_provisional_segment, CubicBezierSegment, SplineGenerator};
use super::stabilizer::{InputStabilizer, StabilizerMode};
use super::StrokePoint;

/// Configuration for ephemeral stroke head prediction.
#[derive(Debug, Clone, Copy)]
pub struct PredictionConfig {
    /// Speculative velocity lookahead horizon in milliseconds (default `0.0` = disabled so the
    /// brush never slides past the cursor).
    pub lookahead_ms: f64,
    /// Maximum velocity lookahead extension in screen pixels (default `0.0` = disabled).
    pub max_lookahead_screen_px: f64,
    /// Maximum raw-cursor catch-up bridge length in screen pixels (default `0.0` = disabled so
    /// unstabilized raw jitter never flashes ahead of the stabilized tip).
    pub max_catchup_screen_px: f64,
}

impl Default for PredictionConfig {
    fn default() -> Self {
        Self {
            lookahead_ms: 0.0,
            max_lookahead_screen_px: 0.0,
            max_catchup_screen_px: 0.0,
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

    // 1. Optional curved stabilizer catch-up segment toward raw stylus tip (opt-in only)
    if config.max_catchup_screen_px > 0.0
        && stabilizer.mode() != StabilizerMode::PullString
        && dwell_decay > 0.08
    {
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

    // 2. Optional bounded velocity lookahead (opt-in only), attenuated by dwell, curvature, and stabilization level
    let vel = stabilizer.velocity_doc_per_ms();
    let (tx, ty, has_tangent) = stabilizer.tangent();
    let screen_vel = vel * safe_zoom;
    if has_tangent
        && screen_vel > 0.25
        && config.lookahead_ms > 0.0
        && config.max_lookahead_screen_px > 0.0
        && dwell_decay > 0.08
    {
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
