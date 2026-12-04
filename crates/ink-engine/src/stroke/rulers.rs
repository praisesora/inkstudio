//! Native Straight Ruler & Perspective Ruler Snapping in Rust.
//!
//! Exact ports of:
//! - `src/utils/straightRulerMath.ts` (`StraightRulerSnapSession`)
//! - `src/utils/perspectiveSnapping.ts` & `src/utils/perspectiveMath.ts` (`PerspectiveSnapSession`)

use serde::{Deserialize, Serialize};

/// Straight ruler configuration synced from React (`StraightRulerConfig`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StraightRulerConfig {
    pub enabled: bool,
    pub visible: bool,
    pub snap_enabled: bool,
    /// Center X in document pixels.
    pub x: f64,
    /// Center Y in document pixels.
    pub y: f64,
    /// Angle in degrees.
    pub angle: f64,
    /// Length in document pixels.
    #[serde(default = "default_ruler_length")]
    pub length: f64,
    #[serde(default)]
    pub locked: bool,
}

fn default_ruler_length() -> f64 {
    600.0
}

impl StraightRulerConfig {
    #[inline]
    pub fn direction(&self) -> (f64, f64) {
        let rad = self.angle.to_radians();
        (rad.cos(), rad.sin())
    }

    #[inline]
    pub fn normal(&self) -> (f64, f64) {
        let (dx, dy) = self.direction();
        (-dy, dx)
    }

    #[inline]
    pub fn signed_distance_to_line(&self, px: f64, py: f64) -> f64 {
        let (nx, ny) = self.normal();
        (px - self.x) * nx + (py - self.y) * ny
    }

    #[inline]
    pub fn project_onto_line(&self, px: f64, py: f64) -> (f64, f64) {
        let (dx, dy) = self.direction();
        let t = (px - self.x) * dx + (py - self.y) * dy;
        (self.x + dx * t, self.y + dy * t)
    }
}

/// Active per-stroke Straight Ruler snapping session (`straightRulerMath.ts`).
#[derive(Debug, Clone)]
pub struct StraightRulerSnapSession {
    anchor_x: f64,
    anchor_y: f64,
    dir_x: f64,
    dir_y: f64,
    pub snapped_to_edge: bool,
    pub active: bool,
}

impl StraightRulerSnapSession {
    /// Starts a straight-ruler snap session at pointer-down `(start_x, start_y)`.
    ///
    /// Matches `StraightRulerSnapSession` in `straightRulerMath.ts`:
    /// - If within `26.0 / zoom` doc px of the ruler edge, locks directly onto the ruler line.
    /// - Otherwise draws a parallel guideline passing through `(start_x, start_y)`.
    pub fn begin(
        ruler: &StraightRulerConfig,
        start_x: f64,
        start_y: f64,
        zoom: f64,
        alt_override: bool,
    ) -> Self {
        if !ruler.enabled || !ruler.visible || !ruler.snap_enabled || alt_override {
            return Self {
                anchor_x: start_x,
                anchor_y: start_y,
                dir_x: 1.0,
                dir_y: 0.0,
                snapped_to_edge: false,
                active: false,
            };
        }

        let (dir_x, dir_y) = ruler.direction();
        let edge_threshold = 26.0 / zoom.clamp(0.05, 64.0);
        let dist = ruler.signed_distance_to_line(start_x, start_y).abs();
        if dist <= edge_threshold {
            let (px, py) = ruler.project_onto_line(start_x, start_y);
            Self {
                anchor_x: px,
                anchor_y: py,
                dir_x,
                dir_y,
                snapped_to_edge: true,
                active: true,
            }
        } else {
            Self {
                anchor_x: start_x,
                anchor_y: start_y,
                dir_x,
                dir_y,
                snapped_to_edge: false,
                active: true,
            }
        }
    }

    #[inline]
    pub fn snap(&self, x: f64, y: f64, alt_override: bool) -> (f64, f64) {
        if !self.active || alt_override {
            return (x, y);
        }
        let t = (x - self.anchor_x) * self.dir_x + (y - self.anchor_y) * self.dir_y;
        (self.anchor_x + self.dir_x * t, self.anchor_y + self.dir_y * t)
    }
}

/// Perspective ruler vanishing point.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VanishingPoint {
    pub id: String,
    pub x: f64,
    pub y: f64,
    #[serde(default = "default_vp_enabled")]
    pub enabled: bool,
}

fn default_vp_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PerspectiveMode {
    #[serde(rename = "1-point")]
    OnePoint,
    #[serde(rename = "2-point")]
    TwoPoint,
    #[serde(rename = "3-point")]
    ThreePoint,
}

/// Perspective ruler configuration synced from React (`PerspectiveRuler`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerspectiveRulerConfig {
    pub enabled: bool,
    pub visible: bool,
    pub snap_enabled: bool,
    pub mode: PerspectiveMode,
    #[serde(default)]
    pub horizon_angle: f64,
    #[serde(default)]
    pub vanishing_points: Vec<VanishingPoint>,
}

/// Locked perspective axis ray passing through the stroke's starting point.
#[derive(Debug, Clone, Copy)]
pub struct LockedPerspectiveAxis {
    pub dir_x: f64,
    pub dir_y: f64,
    pub axis_index: usize,
}

/// Active per-stroke Perspective Ruler snapping session (`perspectiveSnapping.ts`).
#[derive(Debug, Clone)]
pub struct PerspectiveSnapSession {
    active: bool,
    start_x: f64,
    start_y: f64,
    candidate_axes: Vec<(f64, f64)>,
    locked_axis: Option<LockedPerspectiveAxis>,
    lock_threshold_doc: f64,
}

impl PerspectiveSnapSession {
    /// Initializes candidate snapping rays passing through `(start_x, start_y)`.
    ///
    /// Matches `PerspectiveSnapSession` (`perspectiveSnapping.ts` & `perspectiveMath.ts`):
    /// - 1-point: ray to VP0 + horizontal along horizon + vertical perpendicular to horizon.
    /// - 2-point: rays to VP0 & VP1 + vertical perpendicular to horizon.
    /// - 3-point: rays to VP0, VP1, & VP2.
    /// - Lock threshold: `4.0` doc px, selecting candidate maximizing `|dot(move_dir, axis_dir)|`.
    pub fn begin(
        ruler: &PerspectiveRulerConfig,
        start_x: f64,
        start_y: f64,
        alt_override: bool,
    ) -> Self {
        Self::begin_with_zoom(ruler, start_x, start_y, 1.0, alt_override)
    }

    /// Zoom-invariant perspective ruler lock threshold (~6 screen px scaled by `1 / zoom`).
    pub fn begin_with_zoom(
        ruler: &PerspectiveRulerConfig,
        start_x: f64,
        start_y: f64,
        zoom: f64,
        alt_override: bool,
    ) -> Self {
        let lock_threshold_doc = (6.0 / zoom.clamp(0.05, 64.0)).clamp(1.0, 24.0);
        if !ruler.enabled || !ruler.visible || !ruler.snap_enabled || alt_override {
            return Self {
                active: false,
                start_x,
                start_y,
                candidate_axes: Vec::new(),
                locked_axis: None,
                lock_threshold_doc,
            };
        }

        let mut axes: Vec<(f64, f64)> = Vec::with_capacity(4);
        let h_rad = ruler.horizon_angle.to_radians();
        let h_dir = (h_rad.cos(), h_rad.sin());
        let v_dir = (-h_rad.sin(), h_rad.cos());

        let max_vps = match ruler.mode {
            PerspectiveMode::OnePoint => 1,
            PerspectiveMode::TwoPoint => 2,
            PerspectiveMode::ThreePoint => 3,
        };

        for vp in ruler.vanishing_points.iter().take(max_vps) {
            if !vp.enabled {
                continue;
            }
            let dx = vp.x - start_x;
            let dy = vp.y - start_y;
            let len = dx.hypot(dy);
            if len > 1e-4 {
                axes.push((dx / len, dy / len));
            }
        }

        match ruler.mode {
            PerspectiveMode::OnePoint => {
                axes.push(h_dir);
                axes.push(v_dir);
            }
            PerspectiveMode::TwoPoint => {
                axes.push(v_dir);
            }
            PerspectiveMode::ThreePoint => {
                // If fewer than 3 VPs are active, still provide vertical fallback if empty
                if axes.is_empty() {
                    axes.push(v_dir);
                }
            }
        }

        Self {
            active: !axes.is_empty(),
            start_x,
            start_y,
            candidate_axes: axes,
            locked_axis: None,
            lock_threshold_doc,
        }
    }

    pub fn locked_axis(&self) -> Option<LockedPerspectiveAxis> {
        self.locked_axis
    }

    /// Snaps `(x, y)` onto the best-aligned perspective ray once the pointer has moved
    /// past the `4.0` doc px lock threshold.
    pub fn snap(&mut self, x: f64, y: f64, alt_override: bool) -> (f64, f64) {
        if !self.active || alt_override {
            return (x, y);
        }

        let dx = x - self.start_x;
        let dy = y - self.start_y;
        let dist = dx.hypot(dy);

        if self.locked_axis.is_none() {
            if dist < self.lock_threshold_doc {
                // Hold gently at start point until directional intent exceeds 4 doc px
                return (self.start_x, self.start_y);
            }
            let ux = dx / dist;
            let uy = dy / dist;
            let mut best_idx = 0usize;
            let mut best_abs_dot = -1.0f64;
            for (i, &(ax, ay)) in self.candidate_axes.iter().enumerate() {
                let d = (ux * ax + uy * ay).abs();
                if d > best_abs_dot {
                    best_abs_dot = d;
                    best_idx = i;
                }
            }
            let (dir_x, dir_y) = self.candidate_axes[best_idx];
            self.locked_axis = Some(LockedPerspectiveAxis {
                dir_x,
                dir_y,
                axis_index: best_idx,
            });
        }

        if let Some(axis) = self.locked_axis {
            let t = dx * axis.dir_x + dy * axis.dir_y;
            (self.start_x + axis.dir_x * t, self.start_y + axis.dir_y * t)
        } else {
            (x, y)
        }
    }
}

/// Combined per-stroke ruler snapping session (Straight Ruler takes priority over Perspective
/// Ruler when both are active, matching `pointerDownHandler.ts`).
#[derive(Debug, Clone)]
pub enum ActiveRulerSession {
    None,
    Straight(StraightRulerSnapSession),
    Perspective(PerspectiveSnapSession),
}

impl ActiveRulerSession {
    pub fn begin(
        straight: Option<&StraightRulerConfig>,
        perspective: Option<&PerspectiveRulerConfig>,
        start_x: f64,
        start_y: f64,
        zoom: f64,
        alt_override: bool,
    ) -> Self {
        if let Some(sr) = straight {
            let sess = StraightRulerSnapSession::begin(sr, start_x, start_y, zoom, alt_override);
            if sess.active {
                return Self::Straight(sess);
            }
        }
        if let Some(pr) = perspective {
            let sess = PerspectiveSnapSession::begin_with_zoom(pr, start_x, start_y, zoom, alt_override);
            if sess.active {
                return Self::Perspective(sess);
            }
        }
        Self::None
    }

    #[inline]
    pub fn snap(&mut self, x: f64, y: f64, alt_override: bool) -> (f64, f64) {
        match self {
            Self::None => (x, y),
            Self::Straight(s) => s.snap(x, y, alt_override),
            Self::Perspective(p) => p.snap(x, y, alt_override),
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Symmetry / Mirror / Radial / Kaleidoscope ruler mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SymmetryMode {
    #[default]
    Off,
    /// Mirror across the vertical axis through `(center_x, center_y)` (rotated by `angle_deg`).
    Vertical,
    /// Mirror across the horizontal axis through `(center_x, center_y)` (rotated by `angle_deg`).
    Horizontal,
    /// Four-way vertical + horizontal + 180° quadrant symmetry.
    Quadrant,
    /// N-fold rotational symmetry (`2..=16` sectors).
    Radial,
    /// 2N-fold dihedral kaleidoscope symmetry (`2..=16` rotational sectors + mirror reflections).
    Kaleidoscope,
}

/// Document-space symmetry ruler configuration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SymmetryRulerConfig {
    pub enabled: bool,
    pub visible: bool,
    pub mode: SymmetryMode,
    /// Center X in document pixels.
    pub center_x: f64,
    /// Center Y in document pixels.
    pub center_y: f64,
    /// Axis rotation angle in degrees (clockwise in document Y-down coordinates).
    pub angle_deg: f64,
    /// Sector count for `Radial` and `Kaleidoscope` modes (clamped to `2..=16`).
    pub radial_count: u32,
}

impl Default for SymmetryRulerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            visible: true,
            mode: SymmetryMode::Off,
            center_x: 0.0,
            center_y: 0.0,
            angle_deg: 0.0,
            radial_count: 6,
        }
    }
}

/// A single 2D orthogonal affine symmetry branch (rotation or reflection) centered at `(cx, cy)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SymmetryBranch {
    pub cx: f64,
    pub cy: f64,
    /// Linear 2x2 orthogonal matrix `[[m00, m01], [m10, m11]]`.
    pub m00: f64,
    pub m01: f64,
    pub m10: f64,
    pub m11: f64,
    /// Pure rotation angle (when `!is_reflection`) or `2 * mirror_axis_angle` (when `is_reflection`).
    pub angle_param_rad: f64,
    pub is_reflection: bool,
}

/// Transformed point + directional/tilt attributes produced by a [`SymmetryBranch`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformedSymmetryPoint {
    pub x: f64,
    pub y: f64,
    pub angle_rad: f64,
    pub flip_x: bool,
    pub tilt_x: f32,
    pub tilt_y: f32,
}

impl SymmetryBranch {
    #[inline]
    pub fn identity(cx: f64, cy: f64) -> Self {
        Self {
            cx,
            cy,
            m00: 1.0,
            m01: 0.0,
            m10: 0.0,
            m11: 1.0,
            angle_param_rad: 0.0,
            is_reflection: false,
        }
    }

    #[inline]
    pub fn rotation(cx: f64, cy: f64, theta_rad: f64) -> Self {
        let (s, c) = theta_rad.sin_cos();
        Self {
            cx,
            cy,
            m00: c,
            m01: -s,
            m10: s,
            m11: c,
            angle_param_rad: theta_rad,
            is_reflection: false,
        }
    }

    /// Reflection across the line passing through `(cx, cy)` at angle `axis_angle_rad`.
    #[inline]
    pub fn reflection(cx: f64, cy: f64, axis_angle_rad: f64) -> Self {
        let two_psi = 2.0 * axis_angle_rad;
        let (s, c) = two_psi.sin_cos();
        Self {
            cx,
            cy,
            m00: c,
            m01: s,
            m10: s,
            m11: -c,
            angle_param_rad: two_psi,
            is_reflection: true,
        }
    }

    #[inline]
    pub fn transform_point(&self, x: f64, y: f64) -> (f64, f64) {
        let dx = x - self.cx;
        let dy = y - self.cy;
        (
            self.cx + self.m00 * dx + self.m01 * dy,
            self.cy + self.m10 * dx + self.m11 * dy,
        )
    }

    #[inline]
    pub fn transform_vec(&self, vx: f64, vy: f64) -> (f64, f64) {
        (
            self.m00 * vx + self.m01 * vy,
            self.m10 * vx + self.m11 * vy,
        )
    }

    /// Transforms an oriented stroke/dab sample `(x, y, angle_rad, flip_x, tilt_x, tilt_y)`.
    #[inline]
    pub fn transform_sample(
        &self,
        x: f64,
        y: f64,
        angle_rad: f64,
        flip_x: bool,
        tilt_x: f32,
        tilt_y: f32,
    ) -> TransformedSymmetryPoint {
        let (nx, ny) = self.transform_point(x, y);
        let (ntx, nty) = self.transform_vec(tilt_x as f64, tilt_y as f64);
        let (new_angle, new_flip_x) = if self.is_reflection {
            // Reflecting local axes across `psi`: rotate by `(2*psi - angle + PI)` and toggle `flip_x`.
            (self.angle_param_rad - angle_rad + std::f64::consts::PI, !flip_x)
        } else {
            (angle_rad + self.angle_param_rad, flip_x)
        };
        TransformedSymmetryPoint {
            x: nx,
            y: ny,
            angle_rad: new_angle,
            flip_x: new_flip_x,
            tilt_x: ntx as f32,
            tilt_y: nty as f32,
        }
    }

    /// Transforms a `GpuBrushDab` (position, rotation, flip_x sign, and stroke tangent angle).
    #[inline]
    pub fn transform_dab(&self, dab: &crate::brush::GpuBrushDab) -> crate::brush::GpuBrushDab {
        let mut out = *dab;
        let (nx, ny) = self.transform_point(dab.pos_size[0] as f64, dab.pos_size[1] as f64);
        out.pos_size[0] = nx as f32;
        out.pos_size[1] = ny as f32;

        let theta = (dab.rot_tip[1] as f64).atan2(dab.rot_tip[0] as f64);
        let (new_theta, flip_mul) = if self.is_reflection {
            (self.angle_param_rad - theta + std::f64::consts::PI, -1.0f32)
        } else {
            (theta + self.angle_param_rad, 1.0f32)
        };
        let (s, c) = new_theta.sin_cos();
        out.rot_tip[0] = c as f32;
        out.rot_tip[1] = s as f32;
        out.extra[0] *= flip_mul;

        let stroke_ang = dab.extra[3] as f64;
        let new_stroke_ang = if self.is_reflection {
            self.angle_param_rad - stroke_ang
        } else {
            stroke_ang + self.angle_param_rad
        };
        out.extra[3] = new_stroke_ang as f32;
        out
    }

    /// Transforms a `GpuBristleCapsule` (endpoints, tangent angle, and mirrored ferrule `across_v`).
    #[inline]
    pub fn transform_capsule(
        &self,
        cap: &crate::natural_paint::GpuBristleCapsule,
    ) -> crate::natural_paint::GpuBristleCapsule {
        let mut out = *cap;
        let (x0, y0) = self.transform_point(cap.p0_p1[0] as f64, cap.p0_p1[1] as f64);
        let (x1, y1) = self.transform_point(cap.p0_p1[2] as f64, cap.p0_p1[3] as f64);
        out.p0_p1 = [x0 as f32, y0 as f32, x1 as f32, y1 as f32];

        let tangent = cap.motion[3] as f64;
        out.motion[3] = if self.is_reflection {
            (self.angle_param_rad - tangent) as f32
        } else {
            (tangent + self.angle_param_rad) as f32
        };
        if self.is_reflection {
            out.strand[1] = -out.strand[1];
        }
        out
    }

    /// Transforms a triangle list of `RibbonVertex`es into `out`, reversing triangle winding
    /// on reflections so face orientation stays consistent.
    pub fn transform_ribbon_vertices(
        &self,
        src: &[crate::natural_paint::RibbonVertex],
        out: &mut Vec<crate::natural_paint::RibbonVertex>,
    ) {
        out.reserve(src.len());
        if self.is_reflection {
            for tri in src.as_chunks::<3>().0 {
                let mut v0 = tri[0];
                let mut v1 = tri[1];
                let mut v2 = tri[2];
                let (x0, y0) = self.transform_point(v0.doc_pos[0] as f64, v0.doc_pos[1] as f64);
                let (x1, y1) = self.transform_point(v1.doc_pos[0] as f64, v1.doc_pos[1] as f64);
                let (x2, y2) = self.transform_point(v2.doc_pos[0] as f64, v2.doc_pos[1] as f64);
                v0.doc_pos = [x0 as f32, y0 as f32];
                v1.doc_pos = [x1 as f32, y1 as f32];
                v2.doc_pos = [x2 as f32, y2 as f32];
                out.push(v0);
                out.push(v2);
                out.push(v1);
            }
        } else {
            for v in src {
                let mut tv = *v;
                let (x, y) = self.transform_point(v.doc_pos[0] as f64, v.doc_pos[1] as f64);
                tv.doc_pos = [x as f32, y as f32];
                out.push(tv);
            }
        }
    }
}

impl SymmetryRulerConfig {
    #[inline]
    pub fn is_active(&self) -> bool {
        self.enabled && self.mode != SymmetryMode::Off
    }

    /// Returns all active symmetry branches, ALWAYS starting with the identity branch at index `0`.
    pub fn branches(&self) -> Vec<SymmetryBranch> {
        let cx = self.center_x;
        let cy = self.center_y;
        let id = SymmetryBranch::identity(cx, cy);
        if !self.is_active() {
            return vec![id];
        }
        let phi = self.angle_deg.to_radians();
        let vert_axis = phi + std::f64::consts::FRAC_PI_2;
        match self.mode {
            SymmetryMode::Off => vec![id],
            SymmetryMode::Vertical => vec![id, SymmetryBranch::reflection(cx, cy, vert_axis)],
            SymmetryMode::Horizontal => vec![id, SymmetryBranch::reflection(cx, cy, phi)],
            SymmetryMode::Quadrant => vec![
                id,
                SymmetryBranch::reflection(cx, cy, vert_axis),
                SymmetryBranch::reflection(cx, cy, phi),
                SymmetryBranch::rotation(cx, cy, std::f64::consts::PI),
            ],
            SymmetryMode::Radial => {
                let n = self.radial_count.clamp(2, 16);
                let step = std::f64::consts::TAU / (n as f64);
                let mut out = Vec::with_capacity(n as usize);
                out.push(id);
                for k in 1..n {
                    out.push(SymmetryBranch::rotation(cx, cy, (k as f64) * step));
                }
                out
            }
            SymmetryMode::Kaleidoscope => {
                let n = self.radial_count.clamp(2, 16);
                let rot_step = std::f64::consts::TAU / (n as f64);
                let mirror_step = std::f64::consts::PI / (n as f64);
                let mut out = Vec::with_capacity((n * 2) as usize);
                out.push(id);
                for k in 1..n {
                    out.push(SymmetryBranch::rotation(cx, cy, (k as f64) * rot_step));
                }
                for k in 0..n {
                    out.push(SymmetryBranch::reflection(
                        cx,
                        cy,
                        vert_axis + (k as f64) * mirror_step,
                    ));
                }
                out
            }
        }
    }

    /// Returns only the secondary mirrored/rotated branches (excluding index 0 identity).
    pub fn mirrored_branches(&self) -> Vec<SymmetryBranch> {
        let mut all = self.branches();
        if !all.is_empty() {
            all.remove(0);
        }
        all
    }
}
