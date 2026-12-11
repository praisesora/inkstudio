//! Time-lapse "app window" capture on Linux, with no ScreenCast portal prompt on Wayland or
//! X11: the web view is snapshotted with a transparent background (WebKit), and that UI is
//! composited with cairo over the canvas frame at its viewport rectangle.
//!
//! Canvas frame source by tier:
//! - GTK overlay (X11 / fallback): the last frame the overlay already holds (`FrameStore`).
//! - Wayland subsurface: `EngineHandle::capture_viewport_frame` (a GPU readback of the next
//!   frame, or a copy of the CPU renderer's frame).

use super::geometry::{sanitize_scale, CompositionTier};
use super::overlay::{self, MATTE_RGB};
use super::{on_main_thread, HOST, RUNTIME, WINDOW_SCALE};
use gtk::cairo;
use ink_engine::ViewportRect;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How long a Wayland canvas readback may take before the capture gives up.
const CANVAS_FRAME_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the WebKit snapshot (and the composite on the main thread) may take.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);

/// A canvas frame to paint under the UI: `bgrx` rows (`stride` bytes each) in physical
/// pixels, placed at `viewport` (physical pixels of the web view) at GDK scale `scale`.
pub struct CanvasLayer {
    pub bgrx: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub viewport: ViewportRect,
    pub scale: i32,
}

/// Paints the matte, then the canvas frame at its viewport, then `ui` (premultiplied
/// `ARgb32` from WebKit) with cairo's OVER, so half-transparent UI keeps no dark fringe.
/// Returns tightly packed opaque BGRA at the UI snapshot's pixel size.
pub fn composite_ui_over_canvas(ui: &cairo::ImageSurface, canvas: Option<&mut CanvasLayer>) -> Result<(u32, u32, Vec<u8>), String> {
    let (w, h) = (ui.width(), ui.height());
    if w <= 0 || h <= 0 {
        return Err("The interface snapshot is empty".to_string());
    }
    let (dsx, dsy) = ui.device_scale();
    let mut target = cairo::ImageSurface::create(cairo::Format::Rgb24, w, h).map_err(|e| format!("cairo surface: {e}"))?;
    // Draw in the snapshot's logical units, like the overlay's draw handler.
    target.set_device_scale(dsx, dsy);
    {
        let cr = cairo::Context::new(&target).map_err(|e| format!("cairo context: {e}"))?;
        cr.set_source_rgb(MATTE_RGB.0, MATTE_RGB.1, MATTE_RGB.2);
        cr.paint().map_err(|e| format!("cairo paint: {e}"))?;
        if let Some(layer) = canvas {
            paint_canvas(&cr, layer)?;
        }
        cr.set_source_surface(ui, 0.0, 0.0).map_err(|e| format!("cairo source: {e}"))?;
        cr.paint().map_err(|e| format!("cairo paint: {e}"))?;
    }
    target.flush();
    let stride = target.stride() as usize;
    let data = target.data().map_err(|e| format!("cairo data: {e}"))?;
    let row = w as usize * 4;
    let mut out = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        out.extend_from_slice(&data[y * stride..y * stride + row]);
    }
    // `Rgb24` leaves the top byte undefined: make every pixel opaque.
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    Ok((w as u32, h as u32, out))
}

fn paint_canvas(cr: &cairo::Context, layer: &mut CanvasLayer) -> Result<(), String> {
    let (w, h) = (layer.width as i32, layer.height as i32);
    if w <= 0 || h <= 0 || layer.stride < layer.width as usize * 4 || layer.bgrx.len() < layer.stride * layer.height as usize {
        return Ok(());
    }
    let scale = f64::from(sanitize_scale(layer.scale));
    let stride = layer.stride as i32;
    // SAFETY: `bgrx` is `stride * height` bytes, borrowed mutably for this call, and the
    // surface is finished before returning, so cairo never keeps the pointer.
    let surface = unsafe { cairo::ImageSurface::create_for_data_unsafe(layer.bgrx.as_mut_ptr(), cairo::Format::Rgb24, w, h, stride) }
        .map_err(|e| format!("cairo canvas surface: {e}"))?;
    surface.set_device_scale(scale, scale);
    let x = f64::from(layer.viewport.x_px) / scale;
    let y = f64::from(layer.viewport.y_px) / scale;
    let res = (|| -> Result<(), cairo::Error> {
        cr.save()?;
        cr.rectangle(x, y, f64::from(w) / scale, f64::from(h) / scale);
        cr.clip();
        cr.set_source_surface(&surface, x, y)?;
        cr.paint()?;
        cr.restore()
    })();
    // Drop the pattern's reference before the buffer goes away.
    cr.set_source_rgb(0.0, 0.0, 0.0);
    surface.finish();
    res.map_err(|e| format!("cairo canvas paint: {e}"))
}

/// Captures the main window (UI over canvas) as `(width, height, bgra)`. Blocks: call it on
/// a worker thread, never the GTK main thread.
pub fn capture_app_window() -> Result<(u32, u32, Vec<u8>), String> {
    let runtime = RUNTIME.lock().ok().and_then(|g| {
        g.as_ref()
            .map(|rt| (std::sync::Arc::clone(&rt.engine), rt.sink.is_some(), rt.last_effective_viewport, rt.last_effective_visible))
    });
    // Wayland: read the canvas back here, off the main thread (the engine may need it).
    let wayland_frame = match runtime {
        Some((engine, false, viewport, true)) => {
            let (width, height, bgra) = engine.capture_viewport_frame(CANVAS_FRAME_TIMEOUT)?;
            Some(CanvasLayer {
                bgrx: bgra,
                width,
                height,
                stride: width as usize * 4,
                viewport,
                scale: WINDOW_SCALE.load(Ordering::Acquire),
            })
        }
        _ => None,
    };
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(u32, u32, Vec<u8>), String>>(1);
    on_main_thread(move || snapshot_and_composite(wayland_frame, tx));
    rx.recv_timeout(SNAPSHOT_TIMEOUT)
        .map_err(|_| "Timed out waiting for the window snapshot".to_string())?
}

/// Main thread: starts the WebKit snapshot; its callback composites and answers `tx`.
fn snapshot_and_composite(wayland_frame: Option<CanvasLayer>, tx: std::sync::mpsc::SyncSender<Result<(u32, u32, Vec<u8>), String>>) {
    use gtk::prelude::*;
    use webkit2gtk::{SnapshotOptions, SnapshotRegion, WebViewExt};
    let host = HOST.with(|h| h.borrow().as_ref().map(|host| (host.webview.clone(), host.tier)));
    let Some((widget, tier)) = host else {
        let _ = tx.send(Err("The main window is not ready".to_string()));
        return;
    };
    let Ok(webview) = widget.downcast::<webkit2gtk::WebView>() else {
        let _ = tx.send(Err("The main window has no web view".to_string()));
        return;
    };
    webview.snapshot(
        SnapshotRegion::Visible,
        SnapshotOptions::TRANSPARENT_BACKGROUND,
        None::<&gtk::gio::Cancellable>,
        move |res| {
            let out = res
                .map_err(|e| format!("WebKit snapshot failed: {e}"))
                .and_then(|surface| {
                    cairo::ImageSurface::try_from(surface).map_err(|_| "WebKit snapshot is not an image surface".to_string())
                })
                .and_then(|ui| {
                    let mut canvas = match tier {
                        CompositionTier::GtkOverlay => overlay_canvas_layer(),
                        CompositionTier::WaylandSubsurface => wayland_frame,
                    };
                    composite_ui_over_canvas(&ui, canvas.as_mut())
                });
            let _ = tx.send(out);
        },
    );
}

/// X11 / fallback: a copy of the frame the overlay shows, where it shows it. Main thread.
fn overlay_canvas_layer() -> Option<CanvasLayer> {
    overlay::OVERLAY.with(|o| o.borrow().as_ref().and_then(|ui| ui.shown_frame()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(bgra: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * w + x) * 4) as usize;
        [bgra[o], bgra[o + 1], bgra[o + 2], bgra[o + 3]]
    }

    fn ui_surface(w: i32, h: i32, premultiplied_bgra: [u8; 4]) -> cairo::ImageSurface {
        let mut s = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).unwrap();
        let stride = s.stride() as usize;
        {
            let mut d = s.data().unwrap();
            for y in 0..h as usize {
                for x in 0..w as usize {
                    d[y * stride + x * 4..y * stride + x * 4 + 4].copy_from_slice(&premultiplied_bgra);
                }
            }
        }
        s.mark_dirty();
        s
    }

    fn red_canvas(w: u32, h: u32, x_px: i32, y_px: i32) -> CanvasLayer {
        CanvasLayer {
            bgrx: [0u8, 0, 255, 255].repeat((w * h) as usize),
            width: w,
            height: h,
            stride: w as usize * 4,
            viewport: ViewportRect { x_px, y_px, width_px: w, height_px: h, dpr: 1.0 },
            scale: 1,
        }
    }

    #[test]
    fn half_transparent_ui_blends_over_the_canvas_without_a_dark_fringe() {
        // White at 50% alpha, premultiplied: (128, 128, 128, 128).
        let ui = ui_surface(4, 2, [128, 128, 128, 128]);
        let mut canvas = red_canvas(2, 2, 2, 0);
        let (w, h, out) = composite_ui_over_canvas(&ui, Some(&mut canvas)).unwrap();
        assert_eq!((w, h, out.len()), (4, 2, 32));
        // Over the red canvas: pink (255, ~128, ~128), never darker than either source.
        let [b, g, r, a] = pixel(&out, w, 3, 1);
        assert_eq!((r, a), (255, 255));
        assert!((126..=130).contains(&g) && (126..=130).contains(&b), "{:?}", (b, g, r));
        // Over the matte (0x16): halfway to white.
        let [b, g, r, _] = pixel(&out, w, 0, 0);
        let mid = 0x16 + (255 - 0x16) / 2;
        for c in [b, g, r] {
            assert!((mid - 2..=mid + 2).contains(&(c as i32)), "{c}");
        }
    }

    #[test]
    fn transparent_ui_shows_the_canvas_at_its_viewport_and_opaque_ui_covers_it() {
        let ui = ui_surface(4, 2, [0, 0, 0, 0]);
        let mut canvas = red_canvas(2, 2, 2, 0);
        let (w, _, out) = composite_ui_over_canvas(&ui, Some(&mut canvas)).unwrap();
        assert_eq!(pixel(&out, w, 2, 0), [0, 0, 255, 255], "canvas at x = 2");
        assert_eq!(pixel(&out, w, 1, 0), [0x16, 0x16, 0x16, 255], "matte left of it");

        let opaque_blue = ui_surface(4, 2, [255, 0, 0, 255]);
        let mut canvas = red_canvas(2, 2, 2, 0);
        let (w, _, out) = composite_ui_over_canvas(&opaque_blue, Some(&mut canvas)).unwrap();
        assert_eq!(pixel(&out, w, 3, 1), [255, 0, 0, 255]);
        // No canvas at all (hidden): UI over the matte.
        let (_, _, out) = composite_ui_over_canvas(&ui, None).unwrap();
        assert_eq!(pixel(&out, 4, 3, 1), [0x16, 0x16, 0x16, 255]);
    }

    #[test]
    fn hidpi_snapshot_places_the_physical_canvas_frame_in_logical_units() {
        // A 2x snapshot (4x2 px = 2x1 logical) and a 2x canvas frame at physical x = 2.
        let ui = ui_surface(4, 2, [0, 0, 0, 0]);
        ui.set_device_scale(2.0, 2.0);
        let mut canvas = red_canvas(2, 2, 2, 0);
        canvas.scale = 2;
        let (w, h, out) = composite_ui_over_canvas(&ui, Some(&mut canvas)).unwrap();
        assert_eq!((w, h), (4, 2), "output keeps the snapshot's pixel size");
        assert_eq!(pixel(&out, w, 2, 1), [0, 0, 255, 255]);
        assert_eq!(pixel(&out, w, 1, 1), [0x16, 0x16, 0x16, 255]);
    }
}
