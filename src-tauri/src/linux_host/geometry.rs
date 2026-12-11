//! Pure geometry and policy of the Linux compositing host (no GTK, no Wayland): converting the
//! frontend's physical-pixel viewport into GTK/Wayland logical coordinates, the window region
//! that must stay opaque, and which compositing tier to use.

#[cfg(target_os = "linux")]
use ink_engine::FrameDirtyRect;
use ink_engine::ViewportRect;

/// A rectangle in GTK logical (scale-independent) pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogicalRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl LogicalRect {
    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

fn div_floor(v: i64, scale: i64) -> i64 {
    v.div_euclid(scale)
}

fn div_ceil(v: i64, scale: i64) -> i64 {
    -((-v).div_euclid(scale))
}

/// GDK scale factors are positive integers; anything else is treated as 1.
pub fn sanitize_scale(scale: i32) -> i32 {
    scale.max(1)
}

/// Logical rect covering a physical-pixel rect at integer `scale` (origin rounded down, far
/// edge rounded up, so the logical rect always covers every physical pixel).
pub fn physical_to_logical(x_px: i64, y_px: i64, w_px: i64, h_px: i64, scale: i32) -> LogicalRect {
    let s = i64::from(sanitize_scale(scale));
    let x0 = div_floor(x_px, s);
    let y0 = div_floor(y_px, s);
    let x1 = div_ceil(x_px + w_px.max(0), s);
    let y1 = div_ceil(y_px + h_px.max(0), s);
    LogicalRect {
        x: x0 as i32,
        y: y0 as i32,
        width: (x1 - x0) as i32,
        height: (y1 - y0) as i32,
    }
}

/// Logical rect of the canvas viewport relative to the web view, offset by the web view's
/// position inside the toplevel window (`offset`, logical pixels).
pub fn viewport_in_window(vp: &ViewportRect, scale: i32, offset: (i32, i32)) -> LogicalRect {
    let r = physical_to_logical(
        i64::from(vp.x_px),
        i64::from(vp.y_px),
        i64::from(vp.width_px),
        i64::from(vp.height_px),
        scale,
    );
    LogicalRect {
        x: r.x + offset.0,
        y: r.y + offset.1,
        ..r
    }
}

/// `wp_viewport.set_destination` size for a `w_px × h_px` buffer. The protocol rejects 0 (and
/// any value <= 0 other than the -1 "unset" pair) with a fatal `bad_value` error that would
/// disconnect the whole window, so both sides are at least 1.
pub fn viewport_destination(w_px: u32, h_px: u32, scale: i32) -> (i32, i32) {
    let s = i64::from(sanitize_scale(scale));
    let w = div_ceil(i64::from(w_px), s).clamp(1, i64::from(i32::MAX)) as i32;
    let h = div_ceil(i64::from(h_px), s).clamp(1, i64::from(i32::MAX)) as i32;
    (w, h)
}

/// Clips the viewport to the web view's physical size. Returns the clipped viewport and
/// whether anything is left. An unknown web view size (`0 × 0`) leaves the viewport as is.
pub fn clamp_viewport_to_view(vp: ViewportRect, view_w_px: u32, view_h_px: u32) -> (ViewportRect, bool) {
    if view_w_px == 0 || view_h_px == 0 {
        let non_empty = vp.width_px > 0 && vp.height_px > 0;
        return (vp, non_empty);
    }
    let x0 = vp.x_px.clamp(0, view_w_px as i32);
    let y0 = vp.y_px.clamp(0, view_h_px as i32);
    let x1 = (i64::from(vp.x_px) + i64::from(vp.width_px)).clamp(0, i64::from(view_w_px)) as i32;
    let y1 = (i64::from(vp.y_px) + i64::from(vp.height_px)).clamp(0, i64::from(view_h_px)) as i32;
    let w = (x1 - x0).max(0) as u32;
    let h = (y1 - y0).max(0) as u32;
    (
        ViewportRect {
            x_px: x0,
            y_px: y0,
            width_px: w,
            height_px: h,
            dpr: vp.dpr,
        },
        w > 0 && h > 0,
    )
}

/// Clamps a logical canvas cutout to the logical size of the buffer currently presented on
/// the canvas subsurface. Before the first frame is presented (`None`), returns `None` so
/// the toplevel stays opaque matte instead of punching a hole to the desktop wallpaper.
/// During UI drags/resizes before the engine presents a larger buffer, only the portion
/// already covered by the subsurface is cleared.
pub fn clamp_cutout_to_presented(
    cutout: LogicalRect,
    presented: Option<(i32, i32)>,
) -> Option<LogicalRect> {
    if cutout.is_empty() {
        return None;
    }
    let (pw, ph) = presented?;
    let w = cutout.width.min(pw);
    let h = cutout.height.min(ph);
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(LogicalRect {
        x: cutout.x,
        y: cutout.y,
        width: w,
        height: h,
    })
}

/// Rectangles of a `win_w × win_h` window that stay opaque: everything except the canvas
/// cutout (the window minus `cutout`, at most four bands). With no cutout the whole window is
/// opaque, which also hides the canvas subsurface underneath.
pub fn opaque_bands(win_w: i32, win_h: i32, cutout: Option<LogicalRect>) -> Vec<LogicalRect> {
    let full = LogicalRect { x: 0, y: 0, width: win_w.max(0), height: win_h.max(0) };
    if full.is_empty() {
        return Vec::new();
    }
    let Some(c) = cutout else {
        return vec![full];
    };
    let cx0 = c.x.clamp(0, win_w);
    let cy0 = c.y.clamp(0, win_h);
    let cx1 = (c.x + c.width).clamp(0, win_w);
    let cy1 = (c.y + c.height).clamp(0, win_h);
    if cx1 <= cx0 || cy1 <= cy0 {
        return vec![full];
    }
    let mut bands = Vec::with_capacity(4);
    let mut push = |x: i32, y: i32, w: i32, h: i32| {
        if w > 0 && h > 0 {
            bands.push(LogicalRect { x, y, width: w, height: h });
        }
    };
    push(0, 0, win_w, cy0); // above
    push(0, cy1, win_w, win_h - cy1); // below
    push(0, cy0, cx0, cy1 - cy0); // left
    push(cx1, cy0, win_w - cx1, cy1 - cy0); // right
    bands
}

/// Logical area of the drawing area to repaint for a frame change (`dirty` in frame pixels,
/// `None` = whole frame) of a frame drawn at viewport origin `(vp_x_px, vp_y_px)`.
#[cfg(target_os = "linux")]
pub fn dirty_to_logical(
    dirty: Option<FrameDirtyRect>,
    frame_w: u32,
    frame_h: u32,
    vp_x_px: i32,
    vp_y_px: i32,
    scale: i32,
) -> LogicalRect {
    let d = dirty.unwrap_or(FrameDirtyRect { x: 0, y: 0, width: frame_w, height: frame_h });
    physical_to_logical(
        i64::from(vp_x_px) + i64::from(d.x),
        i64::from(vp_y_px) + i64::from(d.y),
        i64::from(d.width),
        i64::from(d.height),
        scale,
    )
}

/// Largest monitor in physical pixels from `(logical width, logical height, scale)` triples.
pub fn largest_monitor_pixels(monitors: &[(i32, i32, i32)]) -> u64 {
    monitors
        .iter()
        .map(|&(w, h, s)| {
            let s = i64::from(sanitize_scale(s));
            let w = i64::from(w.max(0)) * s;
            let h = i64::from(h.max(0)) * s;
            (w * h) as u64
        })
        .max()
        .unwrap_or(0)
}

/// How the canvas is composited under the WebKitGTK view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositionTier {
    /// Wayland: own `wl_surface` placed below the window as a desync subsurface.
    WaylandSubsurface,
    /// X11 and fallback: `GtkOverlay` with a `GtkDrawingArea` under the transparent web view.
    GtkOverlay,
}

/// Picks the tier. `INK_LINUX_COMPOSITION=overlay|subsurface` overrides the automatic choice
/// (debugging); a forced subsurface still needs a Wayland display with the protocols.
pub fn choose_tier(
    is_wayland: bool,
    has_subcompositor: bool,
    has_viewporter: bool,
    env_override: Option<&str>,
) -> CompositionTier {
    let can_subsurface = is_wayland && has_subcompositor && has_viewporter;
    match env_override.map(|v| v.trim().to_ascii_lowercase()) {
        Some(v) if v == "overlay" || v == "x11" => CompositionTier::GtkOverlay,
        _ if can_subsurface => CompositionTier::WaylandSubsurface,
        _ => CompositionTier::GtkOverlay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp(x: i32, y: i32, w: u32, h: u32) -> ViewportRect {
        ViewportRect { x_px: x, y_px: y, width_px: w, height_px: h, dpr: 1.0 }
    }

    #[test]
    fn physical_to_logical_covers_every_physical_pixel() {
        assert_eq!(physical_to_logical(10, 20, 300, 200, 1), LogicalRect { x: 10, y: 20, width: 300, height: 200 });
        assert_eq!(physical_to_logical(10, 20, 300, 200, 2), LogicalRect { x: 5, y: 10, width: 150, height: 100 });
        // Odd physical edges round outwards: x 11..312 -> 5..156, y 21..222 -> 10..111.
        assert_eq!(physical_to_logical(11, 21, 301, 201, 2), LogicalRect { x: 5, y: 10, width: 151, height: 101 });
        assert_eq!(physical_to_logical(11, 21, 302, 202, 2), LogicalRect { x: 5, y: 10, width: 152, height: 102 });
        assert_eq!(physical_to_logical(-3, -1, 4, 2, 2), LogicalRect { x: -2, y: -1, width: 3, height: 2 });
        // Invalid scale behaves like 1.
        assert_eq!(physical_to_logical(4, 4, 4, 4, 0), LogicalRect { x: 4, y: 4, width: 4, height: 4 });
    }

    #[test]
    fn viewport_in_window_adds_the_web_view_offset() {
        let r = viewport_in_window(&vp(100, 60, 800, 600), 2, (3, 7));
        assert_eq!(r, LogicalRect { x: 53, y: 37, width: 400, height: 300 });
    }

    #[test]
    fn viewport_destination_is_never_zero_or_negative() {
        assert_eq!(viewport_destination(1920, 1080, 1), (1920, 1080));
        assert_eq!(viewport_destination(1921, 1081, 2), (961, 541));
        assert_eq!(viewport_destination(0, 0, 1), (1, 1));
        assert_eq!(viewport_destination(1, 1, 2), (1, 1));
        assert_eq!(viewport_destination(0, 5, -4), (1, 5));
        assert_eq!(viewport_destination(u32::MAX, u32::MAX, 1), (i32::MAX, i32::MAX));
    }

    #[test]
    fn clamp_viewport_to_view_clips_and_reports_emptiness() {
        let (c, ok) = clamp_viewport_to_view(vp(-10, 5, 100, 100), 50, 60);
        assert!(ok);
        assert_eq!((c.x_px, c.y_px, c.width_px, c.height_px), (0, 5, 50, 55));
        let (_, ok) = clamp_viewport_to_view(vp(60, 0, 10, 10), 50, 60);
        assert!(!ok);
        // Unknown view size: unchanged.
        let (c, ok) = clamp_viewport_to_view(vp(-10, 5, 100, 100), 0, 0);
        assert!(ok);
        assert_eq!(c.x_px, -10);
        let (_, ok) = clamp_viewport_to_view(vp(0, 0, 0, 10), 0, 0);
        assert!(!ok);
    }

    #[test]
    fn clamp_cutout_never_exposes_area_past_presented_subsurface() {
        let cut = LogicalRect { x: 100, y: 40, width: 800, height: 600 };
        assert_eq!(clamp_cutout_to_presented(cut, None), None, "no frame yet -> stay opaque");
        assert_eq!(clamp_cutout_to_presented(cut, Some((0, 600))), None);
        // Subsurface smaller than expanded cutout (mid-drag): clamp to subsurface size.
        assert_eq!(
            clamp_cutout_to_presented(cut, Some((500, 600))),
            Some(LogicalRect { x: 100, y: 40, width: 500, height: 600 })
        );
        // Subsurface larger than shrunk cutout: keep cutout size.
        assert_eq!(
            clamp_cutout_to_presented(cut, Some((1000, 700))),
            Some(cut)
        );
        assert_eq!(
            clamp_cutout_to_presented(LogicalRect { x: 0, y: 0, width: 0, height: 100 }, Some((800, 600))),
            None
        );
    }

    #[test]
    fn opaque_bands_cover_the_window_minus_the_cutout() {
        let cut = LogicalRect { x: 10, y: 20, width: 30, height: 40 };
        let bands = opaque_bands(100, 80, Some(cut));
        assert_eq!(bands.len(), 4);
        let area: i32 = bands.iter().map(|b| b.width * b.height).sum();
        assert_eq!(area, 100 * 80 - 30 * 40);
        for b in &bands {
            let overlaps = b.x < cut.x + cut.width && cut.x < b.x + b.width && b.y < cut.y + cut.height && cut.y < b.y + b.height;
            assert!(!overlaps, "{b:?} overlaps the cutout");
        }
        // Hidden canvas: the whole window is opaque.
        assert_eq!(opaque_bands(100, 80, None), vec![LogicalRect { x: 0, y: 0, width: 100, height: 80 }]);
        // A cutout outside the window, or an empty window.
        assert_eq!(opaque_bands(100, 80, Some(LogicalRect { x: 200, y: 0, width: 5, height: 5 })).len(), 1);
        assert!(opaque_bands(0, 80, Some(cut)).is_empty());
        // A cutout filling the window leaves nothing opaque.
        assert!(opaque_bands(100, 80, Some(LogicalRect { x: 0, y: 0, width: 100, height: 80 })).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dirty_rects_map_to_logical_repaint_areas() {
        let d = Some(FrameDirtyRect { x: 3, y: 4, width: 10, height: 6 });
        assert_eq!(dirty_to_logical(d, 100, 100, 20, 40, 2), LogicalRect { x: 11, y: 22, width: 6, height: 3 });
        assert_eq!(dirty_to_logical(None, 100, 50, 0, 0, 1), LogicalRect { x: 0, y: 0, width: 100, height: 50 });
    }

    #[test]
    fn largest_monitor_uses_physical_pixels() {
        assert_eq!(largest_monitor_pixels(&[]), 0);
        // A 4K panel at 200% reports 1920×1080 logical.
        assert_eq!(largest_monitor_pixels(&[(1920, 1080, 1), (1920, 1080, 2)]), 3840 * 2160);
        assert_eq!(largest_monitor_pixels(&[(-5, 10, 1)]), 0);
    }

    #[test]
    fn tier_choice_prefers_the_subsurface_only_with_every_protocol() {
        use CompositionTier::*;
        assert_eq!(choose_tier(true, true, true, None), WaylandSubsurface);
        assert_eq!(choose_tier(true, true, false, None), GtkOverlay);
        assert_eq!(choose_tier(true, false, true, None), GtkOverlay);
        assert_eq!(choose_tier(false, true, true, None), GtkOverlay);
        assert_eq!(choose_tier(true, true, true, Some(" Overlay ")), GtkOverlay);
        assert_eq!(choose_tier(true, true, true, Some("subsurface")), WaylandSubsurface);
        // Forcing the subsurface cannot conjure the protocols.
        assert_eq!(choose_tier(false, false, false, Some("subsurface")), GtkOverlay);
    }
}
