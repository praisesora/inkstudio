//! Phase 1 PoC stroke spacing interpolator for GPU dab rasterization.
//!
//! Converts live `NativeInputSample` points into evenly spaced document-space GPU dabs
//! with pressure-sensitive radius/opacity and sub-pixel continuity across 250+ Hz bursts.

use crate::types::BrushParams;
use bytemuck::{Pod, Zeroable};

/// GPU vertex-instance payload for a single brush dab (`32 bytes`, 16-byte aligned).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct DabInstance {
    pub center_doc: [f32; 2],
    pub radius_doc: f32,
    pub hardness: f32,
    pub color_rgba: [f32; 4],
}

#[derive(Debug, Default)]
pub struct StrokeDabGenerator {
    active: bool,
    last_doc_x: f32,
    last_doc_y: f32,
    last_pressure: f32,
    residual_dist: f32,
    stroke_is_eraser: bool,
}

impl StrokeDabGenerator {
    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub fn stroke_is_eraser(&self) -> bool {
        self.stroke_is_eraser
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.residual_dist = 0.0;
        self.stroke_is_eraser = false;
    }

    #[inline]
    fn eval_radius(params: &BrushParams, pressure: f32) -> f32 {
        let base_size = params.size.clamp(0.5, 2000.0);
        let p = pressure.clamp(0.0, 1.0);
        let diam = if params.use_pressure_size {
            let min_r = params.min_size_ratio.clamp(0.0, 1.0);
            let scaled = base_size * (min_r + (1.0 - min_r) * p);
            if p > 0.005 {
                scaled.max(0.35_f32.min(base_size))
            } else {
                scaled.max(0.15)
            }
        } else {
            base_size
        };
        (diam * 0.5).max(0.25)
    }

    #[inline]
    fn eval_dab_alpha(params: &BrushParams, pressure: f32, spacing_ratio: f32) -> f32 {
        let base_opacity = params.opacity.clamp(0.01, 1.0);
        let p = pressure.clamp(0.0, 1.0);
        let target = if params.use_pressure_opacity {
            base_opacity * (0.1 + 0.9 * p)
        } else {
            base_opacity
        };
        // Flow compensation so tightly spaced dabs accumulate smoothly instead of harsh banding
        let flow_scale = if target >= 0.98 {
            1.0
        } else {
            1.0 - (1.0 - target).powf((spacing_ratio * 2.5).clamp(0.15, 1.0))
        };
        flow_scale.clamp(0.01, 1.0)
    }

    /// Starts a new stroke at `(doc_x, doc_y)` and pushes the initial contact dab.
    pub fn begin(
        &mut self,
        doc_x: f32,
        doc_y: f32,
        pressure: f32,
        inverted_eraser: bool,
        params: &BrushParams,
        out: &mut Vec<DabInstance>,
    ) {
        self.active = true;
        self.last_doc_x = doc_x;
        self.last_doc_y = doc_y;
        self.last_pressure = pressure.clamp(0.0, 1.0);
        self.residual_dist = 0.0;
        self.stroke_is_eraser = params.is_eraser || inverted_eraser;

        let spacing_ratio = params.spacing.clamp(0.03, 1.0);
        let radius = Self::eval_radius(params, self.last_pressure);
        let alpha = Self::eval_dab_alpha(params, self.last_pressure, spacing_ratio);
        out.push(DabInstance {
            center_doc: [doc_x, doc_y],
            radius_doc: radius,
            hardness: params.hardness.clamp(0.0, 1.0),
            color_rgba: [params.color[0], params.color[1], params.color[2], alpha],
        });
    }

    /// Advances the active stroke to `(doc_x, doc_y)` and appends spacing-interpolated dabs.
    pub fn push_move(
        &mut self,
        doc_x: f32,
        doc_y: f32,
        pressure: f32,
        params: &BrushParams,
        out: &mut Vec<DabInstance>,
    ) {
        if !self.active {
            return;
        }
        let p1 = pressure.clamp(0.0, 1.0);
        let dx = doc_x - self.last_doc_x;
        let dy = doc_y - self.last_doc_y;
        let seg_len = dx.hypot(dy);
        if seg_len < 1e-4 {
            self.last_pressure = p1;
            return;
        }

        let spacing_ratio = params.spacing.clamp(0.03, 1.0);
        let hardness = params.hardness.clamp(0.0, 1.0);
        let p0 = self.last_pressure;
        let x0 = self.last_doc_x;
        let y0 = self.last_doc_y;

        let mut dist = self.residual_dist;
        // Safety cap per single move packet to avoid giant stalls on huge teleports
        let mut emitted = 0u32;
        const MAX_DABS_PER_SEGMENT: u32 = 1024;

        while dist <= seg_len && emitted < MAX_DABS_PER_SEGMENT {
            let t = (dist / seg_len).clamp(0.0, 1.0);
            let p = p0 + (p1 - p0) * t;
            let radius = Self::eval_radius(params, p);
            let step = (radius * 2.0 * spacing_ratio).max(0.5);
            if dist > 0.0 || self.residual_dist == 0.0 {
                let cx = x0 + dx * t;
                let cy = y0 + dy * t;
                let alpha = Self::eval_dab_alpha(params, p, spacing_ratio);
                out.push(DabInstance {
                    center_doc: [cx, cy],
                    radius_doc: radius,
                    hardness,
                    color_rgba: [params.color[0], params.color[1], params.color[2], alpha],
                });
                emitted += 1;
            }
            dist += step;
        }

        self.residual_dist = (dist - seg_len).max(0.0);
        self.last_doc_x = doc_x;
        self.last_doc_y = doc_y;
        self.last_pressure = p1;
    }

    pub fn end(&mut self) {
        self.active = false;
        self.residual_dist = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dab_generator_interpolates_smooth_pressure_segment() {
        let mut gen = StrokeDabGenerator::default();
        let params = BrushParams {
            size: 20.0,
            opacity: 1.0,
            hardness: 0.9,
            spacing: 0.1,
            min_size_ratio: 0.2,
            use_pressure_size: true,
            use_pressure_opacity: false,
            color: [0.0, 0.0, 0.0, 1.0],
            is_eraser: false,
        };
        let mut dabs = Vec::new();
        gen.begin(10.0, 10.0, 0.25, false, &params, &mut dabs);
        assert_eq!(dabs.len(), 1);
        assert!(gen.is_active());

        gen.push_move(110.0, 10.0, 1.0, &params, &mut dabs);
        assert!(dabs.len() > 20, "expected dense interpolated dabs, got {}", dabs.len());
        let first_r = dabs.first().unwrap().radius_doc;
        let last_r = dabs.last().unwrap().radius_doc;
        assert!(last_r > first_r, "radius should grow with pressure ({first_r} -> {last_r})");

        gen.end();
        assert!(!gen.is_active());
    }
}
