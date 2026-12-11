//! X11 / fallback tier: the web view is moved into a `GtkOverlay` above a `GtkDrawingArea`.
//! The engine hands finished frames to [`OverlaySink`] on the render thread; the sink copies
//! the changed rows into a persistent cairo `Rgb24` buffer and asks the GTK main loop to
//! repaint only that area (`queue_draw_area`). No child X11 window is ever created.
//!
//! Engine frames are `0xAARRGGBB` words in little-endian memory (B, G, R, A bytes) on both
//! the GPU readback (`Bgra8Unorm`) and CPU paths, which is exactly cairo's `Rgb24`, so rows
//! are copied as is.

use super::geometry::{self, LogicalRect};
use gtk::cairo;
use gtk::glib;
use gtk::prelude::*;
use ink_engine::{ExternalFrame, ExternalFrameSink, FrameDirtyRect, ViewportRect};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Canvas background behind and around the frame (`#161616`, the app's matte).
pub const MATTE_RGB: (f64, f64, f64) = (0x16 as f64 / 255.0, 0x16 as f64 / 255.0, 0x16 as f64 / 255.0);

/// The last frame, in cairo `Rgb24` layout (stride `width * 4`).
#[derive(Default)]
pub struct FrameStore {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// Area changed since the main loop last repainted (`None` = nothing).
    pub pending: Option<FrameDirtyRect>,
}

impl FrameStore {
    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }

    /// Copies a frame in and returns the changed area. A size change (or the first frame)
    /// replaces the whole buffer.
    pub fn ingest(&mut self, frame: &ExternalFrame<'_>) -> Option<FrameDirtyRect> {
        let (w, h) = (frame.width, frame.height);
        if w == 0 || h == 0 || frame.stride < w as usize * 4 {
            return None;
        }
        let needed = frame.stride * (h as usize - 1) + w as usize * 4;
        if frame.bytes.len() < needed {
            return None;
        }
        let whole = FrameDirtyRect { x: 0, y: 0, width: w, height: h };
        let resized = self.width != w || self.height != h;
        if resized {
            self.width = w;
            self.height = h;
            self.data = vec![0; w as usize * h as usize * 4];
        }
        let rect = if resized { whole } else { frame.dirty.and_then(|d| d.clipped(w, h)).unwrap_or(whole) };
        if rect.width == 0 || rect.height == 0 {
            return None;
        }
        let dst_stride = self.stride();
        let row_bytes = rect.width as usize * 4;
        for row in rect.y..rect.y + rect.height {
            let src = row as usize * frame.stride + rect.x as usize * 4;
            let dst = row as usize * dst_stride + rect.x as usize * 4;
            self.data[dst..dst + row_bytes].copy_from_slice(&frame.bytes[src..src + row_bytes]);
        }
        self.pending = Some(match self.pending {
            Some(p) => p.union(rect),
            None => rect,
        });
        Some(rect)
    }
}

/// Render-thread side: receives frames and wakes the GTK main loop once per batch.
pub struct OverlaySink {
    store: Arc<Mutex<FrameStore>>,
    redraw_queued: Arc<AtomicBool>,
    detached: AtomicBool,
}

impl OverlaySink {
    pub fn new(store: Arc<Mutex<FrameStore>>, redraw_queued: Arc<AtomicBool>) -> Self {
        Self { store, redraw_queued, detached: AtomicBool::new(false) }
    }

    /// Stops repaint requests (shutdown). Frames still in flight are dropped.
    pub fn detach(&self) {
        self.detached.store(true, Ordering::Release);
    }
}

impl ExternalFrameSink for OverlaySink {
    fn present(&self, frame: &ExternalFrame<'_>) {
        if self.detached.load(Ordering::Acquire) {
            return;
        }
        let changed = match self.store.lock() {
            Ok(mut store) => store.ingest(frame).is_some(),
            Err(_) => false,
        };
        if changed && !self.redraw_queued.swap(true, Ordering::AcqRel) {
            glib::MainContext::default().invoke(|| {
                OVERLAY.with(|o| {
                    if let Some(ui) = o.borrow().as_ref() {
                        ui.flush_pending_redraw();
                    }
                });
            });
        }
    }
}

/// Main-thread side.
pub struct OverlayUi {
    pub area: gtk::DrawingArea,
    /// Read by [`OverlayUi::uninstall`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub overlay: gtk::Overlay,
    store: Arc<Mutex<FrameStore>>,
    redraw_queued: Arc<AtomicBool>,
    state: Arc<Mutex<OverlayView>>,
}

/// Where the frame is drawn and whether it is shown.
#[derive(Debug, Clone, Copy, Default)]
pub struct OverlayView {
    pub viewport: ViewportRect,
    pub visible: bool,
    pub scale: i32,
}

thread_local! {
    pub static OVERLAY: RefCell<Option<OverlayUi>> = const { RefCell::new(None) };
}

impl OverlayUi {
    /// Moves `webview` (packed in `container` by wry) into an overlay above a drawing area,
    /// at the same place in the container. Main thread only.
    pub fn install(container: &gtk::Box, webview: &gtk::Widget) -> Result<(Arc<Mutex<FrameStore>>, Arc<AtomicBool>), String> {
        let position = container
            .children()
            .iter()
            .position(|c| c == webview)
            .ok_or_else(|| "web view is not a child of the window box".to_string())?;
        let overlay = gtk::Overlay::new();
        let area = gtk::DrawingArea::new();
        // Paint-only: never takes focus, clicks or keyboard input from the web view above.
        area.set_sensitive(false);
        area.set_can_focus(false);
        area.set_hexpand(true);
        area.set_vexpand(true);
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);

        // Hold our own reference while the web view is between parents.
        let keep = webview.clone();
        container.remove(&keep);
        overlay.add(&area);
        overlay.add_overlay(&keep);
        container.pack_start(&overlay, true, true, 0);
        container.reorder_child(&overlay, position as i32);
        overlay.show_all();

        let store = Arc::new(Mutex::new(FrameStore::default()));
        let redraw_queued = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(OverlayView { scale: area.scale_factor(), ..Default::default() }));

        {
            let store = Arc::clone(&store);
            let state = Arc::clone(&state);
            area.connect_draw(move |_area, cr| {
                draw_frame(cr, &store, &state);
                glib::Propagation::Stop
            });
        }

        OVERLAY.with(|o| {
            *o.borrow_mut() = Some(OverlayUi {
                area,
                overlay,
                store: Arc::clone(&store),
                redraw_queued: Arc::clone(&redraw_queued),
                state,
            });
        });
        Ok((store, redraw_queued))
    }

    fn flush_pending_redraw(&self) {
        self.redraw_queued.store(false, Ordering::Release);
        let pending = self.store.lock().ok().and_then(|mut s| s.pending.take().map(|p| (p, s.width, s.height)));
        let Some((dirty, w, h)) = pending else {
            return;
        };
        let view = self.state.lock().map(|s| *s).unwrap_or_default();
        if !view.visible {
            return;
        }
        let r = geometry::dirty_to_logical(Some(dirty), w, h, view.viewport.x_px, view.viewport.y_px, view.scale);
        if !r.is_empty() {
            self.area.queue_draw_area(r.x, r.y, r.width, r.height);
        }
    }

    /// Updates where the frame goes and whether it shows; repaints the old and new areas.
    pub fn set_view(&self, viewport: ViewportRect, visible: bool) {
        let scale = self.area.scale_factor();
        let old = match self.state.lock() {
            Ok(mut s) => {
                let old = *s;
                *s = OverlayView { viewport, visible, scale };
                old
            }
            Err(_) => return,
        };
        let rect_of = |v: &OverlayView| -> LogicalRect {
            geometry::physical_to_logical(
                i64::from(v.viewport.x_px),
                i64::from(v.viewport.y_px),
                i64::from(v.viewport.width_px),
                i64::from(v.viewport.height_px),
                v.scale,
            )
        };
        for r in [rect_of(&old), rect_of(&OverlayView { viewport, visible, scale })] {
            if !r.is_empty() {
                self.area.queue_draw_area(r.x, r.y, r.width, r.height);
            }
        }
    }

    /// A copy of the frame as it is shown (time-lapse capture); `None` while the canvas is
    /// hidden or no frame arrived yet.
    pub fn shown_frame(&self) -> Option<super::capture::CanvasLayer> {
        let view = self.state.lock().map(|s| *s).ok()?;
        if !view.visible {
            return None;
        }
        let store = self.store.lock().ok()?;
        if store.width == 0 || store.height == 0 || store.data.is_empty() {
            return None;
        }
        Some(super::capture::CanvasLayer {
            bgrx: store.data.clone(),
            width: store.width,
            height: store.height,
            stride: store.stride(),
            viewport: view.viewport,
            scale: view.scale,
        })
    }

    /// Puts the web view back where wry had it (tests; at exit the window just closes).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn uninstall(self) {
        let webview = self.overlay.children().into_iter().find(|c| c != self.area.upcast_ref::<gtk::Widget>());
        if let (Some(webview), Some(parent)) = (webview, self.overlay.parent()) {
            if let Ok(container) = parent.downcast::<gtk::Box>() {
                let position = container.children().iter().position(|c| c == self.overlay.upcast_ref::<gtk::Widget>());
                self.overlay.remove(&webview);
                container.remove(&self.overlay);
                container.pack_start(&webview, true, true, 0);
                if let Some(p) = position {
                    container.reorder_child(&webview, p as i32);
                }
            }
        }
    }
}

fn draw_frame(cr: &cairo::Context, store: &Mutex<FrameStore>, state: &Mutex<OverlayView>) {
    cr.set_source_rgb(MATTE_RGB.0, MATTE_RGB.1, MATTE_RGB.2);
    let _ = cr.paint();
    let view = state.lock().map(|s| *s).unwrap_or_default();
    if !view.visible {
        return;
    }
    let Ok(mut frame) = store.lock() else {
        return;
    };
    if frame.width == 0 || frame.height == 0 || frame.data.is_empty() {
        return;
    }
    let (w, h, stride) = (frame.width as i32, frame.height as i32, frame.stride() as i32);
    let scale = f64::from(geometry::sanitize_scale(view.scale));
    // SAFETY: `frame.data` is `stride * height` bytes and stays locked (alive, unmoved)
    // until the surface is finished below; cairo never keeps the pointer past `finish`.
    let surface = unsafe {
        cairo::ImageSurface::create_for_data_unsafe(frame.data.as_mut_ptr(), cairo::Format::Rgb24, w, h, stride)
    };
    let Ok(surface) = surface else {
        return;
    };
    surface.set_device_scale(scale, scale);
    let x = f64::from(view.viewport.x_px) / scale;
    let y = f64::from(view.viewport.y_px) / scale;
    let _ = cr.save();
    cr.rectangle(x, y, f64::from(w) / scale, f64::from(h) / scale);
    cr.clip();
    if cr.set_source_surface(&surface, x, y).is_ok() {
        let _ = cr.paint();
    }
    let _ = cr.restore();
    // Drop the pattern's reference before the buffer is unlocked.
    cr.set_source_rgb(0.0, 0.0, 0.0);
    surface.finish();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the GTK main context until `done` holds. Never "until empty": a shown window on
    /// X keeps the frame clock and the X connection busy, so the queue may never drain.
    fn pump_until(ctx: &glib::MainContext, what: &str, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "main loop never got to: {what}");
            if !ctx.iteration(false) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }

    fn frame_bytes(w: u32, h: u32, stride: usize, fill: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut v = vec![0xEEu8; stride * h as usize];
        for y in 0..h {
            for x in 0..w {
                let o = y as usize * stride + x as usize * 4;
                v[o..o + 4].copy_from_slice(&fill(x, y));
            }
        }
        v
    }

    #[test]
    fn store_takes_whole_frames_on_resize_and_only_dirty_rows_after() {
        let mut store = FrameStore::default();
        // GPU readback rows are padded to 256 bytes.
        let bytes = frame_bytes(10, 4, 256, |_, _| [1, 2, 3, 255]);
        let f = ExternalFrame { bytes: &bytes, stride: 256, width: 10, height: 4, dirty: Some(FrameDirtyRect { x: 1, y: 1, width: 1, height: 1 }) };
        assert_eq!(store.ingest(&f), Some(FrameDirtyRect { x: 0, y: 0, width: 10, height: 4 }), "first frame is whole");
        assert_eq!(store.stride(), 40);
        assert!(store.data.chunks(4).all(|p| p == [1, 2, 3, 255]), "padding is not copied");

        let bytes2 = frame_bytes(10, 4, 40, |x, y| if (2..5).contains(&x) && y == 3 { [9, 9, 9, 255] } else { [7, 7, 7, 255] });
        let f2 = ExternalFrame { bytes: &bytes2, stride: 40, width: 10, height: 4, dirty: Some(FrameDirtyRect { x: 2, y: 3, width: 3, height: 5 }) };
        assert_eq!(store.ingest(&f2), Some(FrameDirtyRect { x: 2, y: 3, width: 3, height: 1 }), "clipped to the frame");
        let px = |x: usize, y: usize| &store.data[y * 40 + x * 4..y * 40 + x * 4 + 4];
        assert_eq!(px(2, 3), [9, 9, 9, 255]);
        assert_eq!(px(1, 3), [1, 2, 3, 255], "outside the dirty rect stays");
        assert_eq!(store.pending, Some(FrameDirtyRect { x: 0, y: 0, width: 10, height: 4 }), "pending areas union");

        store.pending = None;
        let f3 = ExternalFrame { dirty: None, ..f2 };
        assert_eq!(store.ingest(&f3), Some(FrameDirtyRect { x: 0, y: 0, width: 10, height: 4 }), "no rect = whole frame");
    }

    #[test]
    fn store_rejects_short_or_empty_frames() {
        let mut store = FrameStore::default();
        let bytes = vec![0u8; 10];
        assert_eq!(store.ingest(&ExternalFrame { bytes: &bytes, stride: 16, width: 4, height: 4, dirty: None }), None);
        assert_eq!(store.ingest(&ExternalFrame { bytes: &bytes, stride: 0, width: 0, height: 4, dirty: None }), None);
        assert_eq!(store.width, 0);
    }

    #[test]
    fn rgb24_matches_engine_bgra_byte_order() {
        // 0xAARRGGBB little-endian = B, G, R, A; cairo Rgb24 reads a native-endian u32 with
        // red in bits 16..24.
        let word: u32 = 0xFF_12_34_56;
        let bytes = word.to_le_bytes();
        assert_eq!(bytes, [0x56, 0x34, 0x12, 0xFF]);
        assert_eq!((u32::from_ne_bytes(bytes) >> 16) & 0xFF, 0x12);
    }

    /// Runs under `xvfb-run` on CI: the sink path paints the frame into the drawing area.
    #[test]
    #[ignore = "needs an X display (CI runs it under Xvfb)"]
    fn overlay_paints_sink_frames_into_the_drawing_area() {
        gtk::init().expect("gtk init (DISPLAY)");
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let web_stand_in = gtk::Label::new(None);
        container.pack_start(&web_stand_in, true, true, 0);
        window.add(&container);
        window.set_default_size(64, 48);
        let (store, queued) = OverlayUi::install(&container, web_stand_in.upcast_ref()).expect("install");
        window.show_all();
        OVERLAY.with(|o| {
            o.borrow().as_ref().unwrap().set_view(
                ViewportRect { x_px: 8, y_px: 4, width_px: 16, height_px: 8, dpr: 1.0 },
                true,
            )
        });
        let sink = OverlaySink::new(Arc::clone(&store), Arc::clone(&queued));
        let bytes = frame_bytes(16, 8, 64, |_, _| [0, 0, 255, 255]); // red
        // This thread owns the GTK main context, so `invoke` runs the repaint request at once
        // (from the render thread it is queued instead); either way it must take the
        // pending area and clear the flag.
        sink.present(&ExternalFrame { bytes: &bytes, stride: 64, width: 16, height: 8, dirty: None });
        let ctx = glib::MainContext::default();
        pump_until(&ctx, "the first repaint", || !queued.load(Ordering::Acquire));
        assert_eq!(store.lock().unwrap().pending, None, "the changed area went to queue_draw_area");
        // One guard: locking the store twice in one statement would deadlock this thread.
        let size = store.lock().map(|s| (s.width, s.height)).unwrap();
        assert_eq!(size, (16, 8));

        // From another thread (the render thread) the request waits for the main loop.
        let render_sink = OverlaySink::new(Arc::clone(&store), Arc::clone(&queued));
        let (sent, presented) = std::sync::mpsc::channel();
        let render = std::thread::spawn(move || {
            let bytes2 = frame_bytes(16, 8, 64, |_, _| [0, 0, 255, 255]);
            render_sink.present(&ExternalFrame {
                bytes: &bytes2,
                stride: 64,
                width: 16,
                height: 8,
                dirty: Some(FrameDirtyRect { x: 2, y: 2, width: 4, height: 4 }),
            });
            let _ = sent.send(());
        });
        presented
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("present from the render thread never blocks on the main loop");
        render.join().unwrap();
        assert!(queued.load(Ordering::Acquire), "queued until the main loop runs");
        assert_eq!(store.lock().unwrap().pending, Some(FrameDirtyRect { x: 2, y: 2, width: 4, height: 4 }));
        pump_until(&ctx, "the render-thread repaint", || !queued.load(Ordering::Acquire));
        assert_eq!(store.lock().unwrap().pending, None);

        // Paint the drawing area into an image and check the frame landed at the viewport.
        let mut target = cairo::ImageSurface::create(cairo::Format::Rgb24, 64, 48).unwrap();
        {
            let cr = cairo::Context::new(&target).unwrap();
            OVERLAY.with(|o| {
                let o = o.borrow();
                let ui = o.as_ref().unwrap();
                draw_frame(&cr, &ui.store, &ui.state);
            });
        }
        target.flush();
        let stride = target.stride() as usize;
        let data = target.data().unwrap();
        let px = |x: usize, y: usize| [data[y * stride + x * 4], data[y * stride + x * 4 + 1], data[y * stride + x * 4 + 2]];
        assert_eq!(px(10, 6), [0, 0, 255], "frame pixel");
        assert_eq!(px(2, 2), [0x16, 0x16, 0x16], "matte outside the frame");
        drop(data);

        OVERLAY.with(|o| o.borrow_mut().take()).unwrap().uninstall();
        assert!(container.children().iter().any(|c| c == web_stand_in.upcast_ref::<gtk::Widget>()));
        unsafe { window.destroy() };
    }
}
