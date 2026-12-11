//! Pure mapping rules for the Linux GDK3 input path (no GTK types), so they are unit-tested
//! on every OS: axis conversion, button/modifier bits, timestamps, scroll and pinch.

use crate::tablet_input::PacketCadenceEstimator;

/// `NativeInputSample::buttons` modifier bits (high byte), as on Windows.
pub const MOD_SHIFT: u16 = 0x0100;
pub const MOD_ALT: u16 = 0x0200;
pub const MOD_SPACE: u16 = 0x0400;
pub const MOD_CTRL: u16 = 0x0800;

/// Windows maps one wheel notch (120) to 100 units; GDK reports one notch as 1.0.
pub const WHEEL_UNITS_PER_NOTCH: f32 = 100.0;
/// GDK3 smooth-scroll units from touchpads are libinput pixels / 10.
pub const TOUCHPAD_PX_PER_UNIT: f64 = 10.0;
/// No smooth-scroll event for this long ends a touchpad pan (a stop event usually comes first).
pub const TOUCHPAD_PAN_IDLE_MS: u32 = 150;
/// `apply_wheel_zoom` zooms by `exp(-delta_y * 0.0018)`.
const WHEEL_ZOOM_GAIN: f64 = 0.0018;
const WHEEL_DELTA_LIMIT: f64 = 2000.0;

/// What a GDK device (plus its tool, on tablets) is, reduced to what routing needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Pen,
    Eraser,
    Mouse,
    Touchpad,
    Touchscreen,
    /// Keyboard, tablet pad and anything unknown: left to WebKit.
    Other,
}

/// Device source as GDK names it (`gdk::InputSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Mouse,
    Pen,
    Eraser,
    Cursor,
    Keyboard,
    Touchscreen,
    Touchpad,
    Trackpoint,
    TabletPad,
    Unknown,
}

/// Tablet tool type as GDK names it (`gdk::DeviceToolType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Eraser,
    Brush,
    Pencil,
    Airbrush,
    Mouse,
    Lens,
    Unknown,
}

/// The tool type wins when GDK knows it (Wayland reports the eraser end as a tool of the same
/// device); otherwise the device source decides. A puck (mouse/lens tool) acts as a mouse.
pub fn classify(source: Source, tool: Option<Tool>) -> DeviceKind {
    match tool {
        Some(Tool::Eraser) => return DeviceKind::Eraser,
        Some(Tool::Pen | Tool::Brush | Tool::Pencil | Tool::Airbrush) => return DeviceKind::Pen,
        Some(Tool::Mouse | Tool::Lens) => return DeviceKind::Mouse,
        Some(Tool::Unknown) | None => {}
    }
    match source {
        Source::Pen => DeviceKind::Pen,
        Source::Eraser => DeviceKind::Eraser,
        Source::Mouse | Source::Cursor | Source::Trackpoint => DeviceKind::Mouse,
        Source::Touchpad => DeviceKind::Touchpad,
        Source::Touchscreen => DeviceKind::Touchscreen,
        Source::Keyboard | Source::TabletPad | Source::Unknown => DeviceKind::Other,
    }
}

fn finite(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite())
}

/// GDK pressure is normalized to `0..=1`. A pen without a pressure axis draws at full pressure.
pub fn pressure(axis: Option<f64>, tip_down: bool) -> f32 {
    if !tip_down {
        return 0.0;
    }
    match finite(axis) {
        Some(p) => p.clamp(0.0, 1.0) as f32,
        None => 1.0,
    }
}

/// GDK tilt is normalized to `-1..=1` (Wayland divides the protocol's degrees by 90).
pub fn tilt_deg(axis: Option<f64>) -> f32 {
    finite(axis).map_or(0.0, |t| (t * 90.0).clamp(-90.0, 90.0) as f32)
}

/// GDK rotation is normalized to `0..=1`.
pub fn twist_deg(axis: Option<f64>) -> f32 {
    finite(axis).map_or(0.0, |r| (r * 360.0).rem_euclid(360.0) as f32)
}

pub fn modifier_bits(shift: bool, alt: bool, space: bool, ctrl: bool) -> u16 {
    let mut bits = 0;
    if shift {
        bits |= MOD_SHIFT;
    }
    if alt {
        bits |= MOD_ALT;
    }
    if space {
        bits |= MOD_SPACE;
    }
    if ctrl {
        bits |= MOD_CTRL;
    }
    bits
}

/// bit 0 = tip, 1 = barrel 1 (GDK button 2), 2 = barrel 2 (button 3), 3 = eraser; then mods.
pub fn stylus_buttons(tip: bool, eraser: bool, barrel1: bool, barrel2: bool, mods: u16) -> u16 {
    let mut bits = mods & 0xFF00;
    if tip {
        bits |= 1;
    }
    if barrel1 {
        bits |= 2;
    }
    if barrel2 {
        bits |= 4;
    }
    if eraser {
        bits |= 8;
    }
    bits
}

/// Maps GDK event times (`u32` ms, any epoch, wraps after ~49 days) onto
/// `ink_engine::clock::now_ms()`.
///
/// GDK3 hands out motion events in a burst once per frame, so stamping each with the time of
/// handling would give a whole burst one timestamp. Instead the device time keeps the spacing
/// and an offset ties it to the engine clock: the smallest `now - device_time` seen, which is
/// the burst's newest event, relaxed a little per event so a drifting clock is followed.
/// Synthetic events (`time == 0`) and jumps over `MAX_GAP_MS` re-anchor on the clock; ties
/// advance by the measured packet cadence. Output is strictly increasing.
#[derive(Debug, Clone, Default)]
pub struct EventClock {
    anchored: bool,
    last_ev: u32,
    /// Device time of the last event, unwrapped to `f64`.
    ext_ms: f64,
    offset_ms: f64,
    last_out_ms: f64,
    cadence: PacketCadenceEstimator,
}

impl EventClock {
    pub const MAX_GAP_MS: i64 = 500;
    const OFFSET_RELAX_MS: f64 = 0.02;

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn tie_step(&self) -> f64 {
        self.cadence.median_ms().clamp(0.25, 20.0)
    }

    pub fn stamp(&mut self, ev_time: u32, now_ms: f64) -> f64 {
        if ev_time == 0 {
            // GDK_CURRENT_TIME: no device time, keep the cadence after a recent event.
            let ts = if self.last_out_ms > 0.0 && now_ms - self.last_out_ms < Self::MAX_GAP_MS as f64 {
                (self.last_out_ms + self.tie_step()).min(now_ms)
            } else {
                now_ms
            };
            return self.emit(ts);
        }
        let dt = i64::from(ev_time.wrapping_sub(self.last_ev) as i32);
        if !self.anchored || !(0..=Self::MAX_GAP_MS).contains(&dt) {
            self.anchored = true;
            self.last_ev = ev_time;
            self.ext_ms = f64::from(ev_time);
            self.offset_ms = now_ms - self.ext_ms;
            return self.emit(now_ms);
        }
        if dt > 0 {
            self.cadence.record_interval(dt as f64);
        }
        self.last_ev = ev_time;
        self.ext_ms += dt as f64;
        self.offset_ms = (self.offset_ms + Self::OFFSET_RELAX_MS).min(now_ms - self.ext_ms);
        let ts = self.ext_ms + self.offset_ms;
        self.emit(ts)
    }

    fn emit(&mut self, ts: f64) -> f64 {
        let ts = if ts <= self.last_out_ms { self.last_out_ms + self.tie_step().min(1.0) } else { ts };
        self.last_out_ms = ts;
        ts
    }
}

/// Discrete wheel step or smooth delta (GDK units) to the engine's `Wheel` delta.
pub fn wheel_delta(gdk_delta: f64) -> f32 {
    if gdk_delta.is_finite() {
        (gdk_delta as f32) * WHEEL_UNITS_PER_NOTCH
    } else {
        0.0
    }
}

/// Smooth-scroll units from a touchpad to physical pixels the content should move.
pub fn touchpad_pan_px(gdk_delta: f64, scale: i32) -> f64 {
    if gdk_delta.is_finite() {
        gdk_delta * TOUCHPAD_PX_PER_UNIT * f64::from(scale.max(1))
    } else {
        0.0
    }
}

/// Pinch scale change `prev -> next` as the `Wheel` delta that `apply_wheel_zoom` turns back
/// into exactly that zoom ratio. `None` when nothing changed or the input is unusable.
pub fn pinch_wheel_delta(prev_scale: f64, next_scale: f64) -> Option<f32> {
    if !prev_scale.is_finite() || !next_scale.is_finite() || prev_scale <= 0.0 || next_scale <= 0.0 {
        return None;
    }
    let delta = -(next_scale / prev_scale).ln() / WHEEL_ZOOM_GAIN;
    if delta.abs() < 1e-3 {
        return None;
    }
    Some(delta.clamp(-WHEEL_DELTA_LIMIT, WHEEL_DELTA_LIMIT) as f32)
}

/// Window border edge for frameless resize dragging (`decorations: false` on Linux/Wayland).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowResizeEdge {
    NorthWest,
    North,
    NorthEast,
    West,
    East,
    SouthWest,
    South,
    SouthEast,
}

/// Hit-tests a toplevel-local `(x, y)` press against the window's resize border.
/// Uses a tighter top-edge / top-right corner hit strip (`<= 4px`) so the custom header's
/// Minimize / Maximize / Close buttons (which sit 6px from the top and 8px from the right)
/// remain 100% clickable at every UI scale (including 125%–200%).
pub fn hit_test_resize_edge(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    edge_px: f64,
    corner_px: f64,
) -> Option<WindowResizeEdge> {
    if !x.is_finite() || !y.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    if x < 0.0 || y < 0.0 || x > width || y > height {
        return None;
    }
    let edge = edge_px.max(1.0);
    let corner = corner_px.max(edge);
    let top_edge = edge.min(4.0);
    let ne_corner = edge.min(4.0);

    let on_left = x < edge;
    let on_right = x >= width - edge;
    let on_top = y < top_edge;
    let on_bottom = y >= height - edge;

    if on_top && x < corner {
        return Some(WindowResizeEdge::NorthWest);
    }
    if on_top && x >= width - ne_corner {
        return Some(WindowResizeEdge::NorthEast);
    }
    if on_bottom && x < corner {
        return Some(WindowResizeEdge::SouthWest);
    }
    if on_bottom && x >= width - corner {
        return Some(WindowResizeEdge::SouthEast);
    }
    if on_left && y < corner {
        return Some(WindowResizeEdge::NorthWest);
    }
    if on_left && y >= height - corner {
        return Some(WindowResizeEdge::SouthWest);
    }
    if on_right && y < ne_corner {
        return Some(WindowResizeEdge::NorthEast);
    }
    if on_right && y >= height - corner {
        return Some(WindowResizeEdge::SouthEast);
    }
    if on_top {
        return Some(WindowResizeEdge::North);
    }
    if on_bottom {
        return Some(WindowResizeEdge::South);
    }
    if on_left {
        return Some(WindowResizeEdge::West);
    }
    if on_right {
        return Some(WindowResizeEdge::East);
    }
    None
}

/// Logical GDK widget coordinates to the physical pixels the frontend measures the canvas in.
pub fn to_phys(x: f64, y: f64, scale: i32) -> (f32, f32) {
    let s = f64::from(scale.max(1));
    ((x * s) as f32, (y * s) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_prefers_tool_then_source() {
        assert_eq!(classify(Source::Pen, Some(Tool::Eraser)), DeviceKind::Eraser);
        assert_eq!(classify(Source::Pen, Some(Tool::Pencil)), DeviceKind::Pen);
        assert_eq!(classify(Source::Pen, Some(Tool::Lens)), DeviceKind::Mouse);
        assert_eq!(classify(Source::Eraser, None), DeviceKind::Eraser);
        assert_eq!(classify(Source::Pen, Some(Tool::Unknown)), DeviceKind::Pen);
        assert_eq!(classify(Source::Trackpoint, None), DeviceKind::Mouse);
        assert_eq!(classify(Source::Touchpad, None), DeviceKind::Touchpad);
        assert_eq!(classify(Source::Touchscreen, None), DeviceKind::Touchscreen);
        assert_eq!(classify(Source::TabletPad, None), DeviceKind::Other);
    }

    #[test]
    fn axes_map_to_engine_domains() {
        assert_eq!(pressure(Some(0.4), true), 0.4);
        assert_eq!(pressure(Some(1.7), true), 1.0);
        assert_eq!(pressure(Some(0.4), false), 0.0);
        assert_eq!(pressure(None, true), 1.0);
        assert_eq!(pressure(Some(f64::NAN), true), 1.0);
        assert_eq!(tilt_deg(Some(0.5)), 45.0);
        assert_eq!(tilt_deg(Some(-1.4)), -90.0);
        assert_eq!(tilt_deg(None), 0.0);
        assert_eq!(twist_deg(Some(0.25)), 90.0);
        assert_eq!(twist_deg(Some(1.0)), 0.0);
        assert_eq!(twist_deg(Some(-0.25)), 270.0);
    }

    #[test]
    fn buttons_and_modifiers_match_the_windows_layout() {
        let mods = modifier_bits(true, false, true, true);
        assert_eq!(mods, MOD_SHIFT | MOD_SPACE | MOD_CTRL);
        assert_eq!(stylus_buttons(true, false, false, false, 0), 1);
        assert_eq!(stylus_buttons(true, true, false, false, 0), 1 | 8);
        assert_eq!(stylus_buttons(false, false, true, true, MOD_ALT), 2 | 4 | MOD_ALT);
        // Low bits of `mods` never leak into the button bits.
        assert_eq!(stylus_buttons(false, false, false, false, 0x00FF), 0);
    }

    #[test]
    fn clock_keeps_burst_spacing_from_device_time() {
        let mut c = EventClock::default();
        // First event anchors on the clock.
        assert_eq!(c.stamp(10_000, 500.0), 500.0);
        // A frame later four events arrive together, 2 ms apart in device time.
        let out: Vec<f64> = [10_010, 10_012, 10_014, 10_016].iter().map(|&t| c.stamp(t, 517.0)).collect();
        for w in out.windows(2) {
            assert!((w[1] - w[0] - 2.0).abs() < 0.1, "{out:?}");
        }
        assert!(out[3] <= 517.0 + 1e-6);
    }

    #[test]
    fn clock_survives_u32_wrap() {
        let mut c = EventClock::default();
        let a = c.stamp(u32::MAX - 1, 100.0);
        let b = c.stamp(2, 104.0); // 4 ms later across the wrap
        assert!((b - a - 4.0).abs() < 0.1, "{a} {b}");
    }

    #[test]
    fn clock_reanchors_on_synthetic_and_large_jumps() {
        let mut c = EventClock::default();
        c.stamp(1_000, 50.0);
        c.stamp(1_004, 54.0);
        // GDK_CURRENT_TIME right after: one cadence step, never in the future.
        let synth = c.stamp(0, 56.0);
        assert!(synth > 54.0 && synth <= 56.0, "{synth}");
        // A jump of more than 500 ms in device time re-anchors on now.
        assert_eq!(c.stamp(9_000, 900.0), 900.0);
        // Device time going backwards re-anchors too, still strictly increasing.
        let back = c.stamp(8_000, 900.5);
        assert!(back > 900.0, "{back}");
    }

    #[test]
    fn clock_ties_advance_and_stay_monotonic() {
        let mut c = EventClock::default();
        let mut last = c.stamp(5_000, 10.0);
        for t in [5_002, 5_002, 5_002, 5_004] {
            let ts = c.stamp(t, 20.0);
            assert!(ts > last, "{ts} <= {last}");
            last = ts;
        }
    }

    #[test]
    fn wheel_and_touchpad_units() {
        assert_eq!(wheel_delta(-1.0), -100.0);
        assert_eq!(wheel_delta(0.5), 50.0);
        assert_eq!(wheel_delta(f64::INFINITY), 0.0);
        assert_eq!(touchpad_pan_px(1.5, 2), 30.0);
        assert_eq!(touchpad_pan_px(1.0, 0), 10.0);
    }

    #[test]
    fn pinch_delta_inverts_wheel_zoom() {
        for (prev, next) in [(1.0, 1.1), (1.2, 1.0), (0.8, 0.5), (1.0, 3.0)] {
            let d = pinch_wheel_delta(prev, next).unwrap() as f64;
            let factor = (-d * WHEEL_ZOOM_GAIN).exp();
            assert!((factor - next / prev).abs() < 1e-4, "{prev}->{next}: {factor}");
        }
        assert_eq!(pinch_wheel_delta(1.0, 1.0), None);
        assert_eq!(pinch_wheel_delta(0.0, 1.0), None);
        assert_eq!(pinch_wheel_delta(1.0, f64::NAN), None);
        assert_eq!(pinch_wheel_delta(1.0, 1e9), Some(-2000.0));
    }

    #[test]
    fn phys_coordinates_use_the_gdk_scale() {
        assert_eq!(to_phys(10.5, 20.0, 2), (21.0, 40.0));
        assert_eq!(to_phys(3.0, 4.0, 0), (3.0, 4.0));
    }

    #[test]
    fn frameless_resize_edge_hits_borders_without_blocking_top_right_window_controls() {
        use WindowResizeEdge::*;
        let (w, h) = (1280.0, 800.0);
        // Edges & corners
        assert_eq!(hit_test_resize_edge(1.0, 1.0, w, h, 5.0, 10.0), Some(NorthWest));
        assert_eq!(hit_test_resize_edge(500.0, 2.0, w, h, 5.0, 10.0), Some(North));
        assert_eq!(hit_test_resize_edge(1278.0, 2.0, w, h, 5.0, 10.0), Some(NorthEast));
        assert_eq!(hit_test_resize_edge(2.0, 400.0, w, h, 5.0, 10.0), Some(West));
        assert_eq!(hit_test_resize_edge(1278.0, 400.0, w, h, 5.0, 10.0), Some(East));
        assert_eq!(hit_test_resize_edge(4.0, 798.0, w, h, 5.0, 10.0), Some(SouthWest));
        assert_eq!(hit_test_resize_edge(500.0, 798.0, w, h, 5.0, 10.0), Some(South));
        assert_eq!(hit_test_resize_edge(1274.0, 796.0, w, h, 5.0, 10.0), Some(SouthEast));
        // Close button area (6px from top, 8px from right) must NEVER trigger resize drag
        assert_eq!(hit_test_resize_edge(1272.0, 6.0, w, h, 5.0, 10.0), None);
        assert_eq!(hit_test_resize_edge(1265.0, 8.0, w, h, 5.0, 10.0), None);
        assert_eq!(hit_test_resize_edge(640.0, 400.0, w, h, 5.0, 10.0), None);
        assert_eq!(hit_test_resize_edge(-1.0, 5.0, w, h, 5.0, 10.0), None);
    }
}
