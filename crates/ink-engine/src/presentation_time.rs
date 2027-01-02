//! When the frames of the Wayland canvas reached the screen (`wp_presentation`).
//!
//! On Windows the swapchain itself blocks until the display took the previous frame. A Vulkan
//! swapchain on Wayland hands out the next buffer at once, so frames pile up in its queue and
//! every one of them adds a refresh between the pen and the line. [`PresentationClock`] asks the
//! compositor to report each frame, so the render thread can hold the next one back until the
//! previous one is on screen and knows when the next refresh is due.
//!
//! Like `cpu::present::wayland_shm` it is a guest on the host's `wl_display` with a private event
//! queue; only the render thread uses it.

use crate::frame_pacing::RefreshSample;
use std::collections::VecDeque;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};
use wayland_backend::client::{Backend, ObjectId, WaylandError};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};

/// Longest wait for earlier frames to be shown. Compositors report nothing for hidden windows;
/// the render thread must never block on them.
const SHOWN_WAIT: Duration = Duration::from_millis(60);
/// A frame shown at most this many refreshes ago is followed closely by the next one.
const FOLLOWS_WITHIN_REFRESHES: f64 = 1.5;

/// What the reports said about the frames shown since the last look.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct ShownStats {
    /// Summed age of the newest pen sample of each frame when it was shown.
    pub input_age_ms: f64,
    /// Frames with a pen sample.
    pub input_frames: u64,
    /// Refreshes without a new frame in between frames that closely follow each other.
    pub missed_refreshes: u64,
}

/// Longer gaps than this are pauses, not missed refreshes.
const MAX_GAP_REFRESHES: u32 = 6;

#[derive(Debug)]
struct PendingFrame {
    id: u32,
    /// Newest pen sample drawn in the frame, 0 when there is none.
    input_ms: f64,
}

/// Dispatch state of the private queue, kept apart from Wayland so it can be unit tested.
#[derive(Debug)]
struct FrameLog {
    clock_id: libc::clockid_t,
    next_id: u32,
    /// Presented frames the compositor has not reported yet, oldest first.
    pending: VecDeque<PendingFrame>,
    last_shown: Option<RefreshSample>,
    /// Time between two refreshes, 0 while unknown (e.g. variable refresh rate).
    refresh_ms: f64,
    /// A wait ran out (hidden window): no more waiting until a frame is shown again.
    stalled: bool,
    stats: ShownStats,
}

impl Default for FrameLog {
    fn default() -> Self {
        Self {
            clock_id: libc::CLOCK_MONOTONIC,
            next_id: 0,
            pending: VecDeque::new(),
            last_shown: None,
            refresh_ms: 0.0,
            stalled: false,
            stats: ShownStats::default(),
        }
    }
}

impl FrameLog {
    fn push(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = id.wrapping_add(1);
        self.pending.push_back(PendingFrame { id, input_ms: 0.0 });
        id
    }

    fn take(&mut self, id: u32) -> Option<PendingFrame> {
        let at = self.pending.iter().position(|f| f.id == id)?;
        self.pending.remove(at)
    }

    fn shown(&mut self, id: u32, at_ms: f64, refresh_ms: f64) {
        self.stalled = false;
        if let Some(at) = self.pending.iter().position(|f| f.id == id) {
            // Older frames cannot be on their way any more, even if their report got lost.
            self.pending.drain(..at);
        }
        if let Some(frame) = self.take(id) {
            if frame.input_ms > 0.0 && at_ms > frame.input_ms {
                self.stats.input_age_ms += at_ms - frame.input_ms;
                self.stats.input_frames += 1;
            }
        }
        self.refresh_ms = refresh_ms;
        // The compositor's own refresh counter may be missing (always 0), so count them here.
        self.last_shown = (refresh_ms > 0.0).then(|| RefreshSample {
            at_ms,
            count: self.last_shown.map_or(0, |prev| {
                let refreshes = ((at_ms - prev.at_ms) / refresh_ms).round().max(0.0) as u32;
                if (2..=MAX_GAP_REFRESHES).contains(&refreshes) {
                    self.stats.missed_refreshes += u64::from(refreshes - 1);
                }
                prev.count.wrapping_add(refreshes)
            }),
        });
    }

    fn follows_shown_frame(&self, now_ms: f64) -> bool {
        self.last_shown
            .is_some_and(|s| now_ms - s.at_ms < self.refresh_ms * FOLLOWS_WITHIN_REFRESHES)
    }
}

/// Time of `clock` in milliseconds.
fn read_clock_ms(clock: libc::clockid_t) -> Option<f64> {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: writes one timespec.
    let ok = unsafe { libc::clock_gettime(clock, &mut t) } == 0;
    ok.then(|| t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6)
}

pub(crate) struct PresentationClock {
    conn: Connection,
    queue: EventQueue<FrameLog>,
    presentation: wp_presentation::WpPresentation,
    surface: wl_surface::WlSurface,
    log: FrameLog,
}

impl PresentationClock {
    /// `Err` when the compositor does not offer `wp_presentation`.
    pub(crate) fn new(handles: crate::types::LinuxRawSurfaceHandles) -> Result<Self, String> {
        if handles.wl_display == 0 || handles.wl_surface == 0 {
            return Err("null Wayland handles".to_string());
        }
        // SAFETY: the host keeps the display alive until the engine thread is joined
        // (SurfaceTarget::RawWindow contract). A guest backend never closes it.
        let backend = unsafe { Backend::from_foreign_display(handles.wl_display as *mut _) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) =
            registry_queue_init::<FrameLog>(&conn).map_err(|e| format!("wl_registry init failed: {e}"))?;
        // The clock id arrives on this queue before the first feedback does.
        let presentation: wp_presentation::WpPresentation = globals
            .bind(&queue.handle(), 1..=1, ())
            .map_err(|e| format!("wp_presentation unavailable: {e}"))?;
        // SAFETY: `wl_surface` is a live proxy of the same display (contract above).
        let surface_id =
            unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), handles.wl_surface as *mut _) }
                .map_err(|_| "canvas pointer is not a wl_surface".to_string())?;
        let surface = wl_surface::WlSurface::from_id(&conn, surface_id)
            .map_err(|_| "canvas wl_surface is not alive".to_string())?;
        Ok(Self { conn, queue, presentation, surface, log: FrameLog::default() })
    }

    /// Asks for a report of the next commit. Call right before `queue.present()`.
    pub(crate) fn track_next_frame(&mut self) {
        let id = self.log.push();
        self.presentation.feedback(&self.surface, &self.queue.handle(), id);
    }

    /// Newest pen sample drawn in the frame presented last.
    pub(crate) fn note_input(&mut self, input_ms: f64) {
        if let Some(frame) = self.log.pending.back_mut() {
            frame.input_ms = input_ms;
        }
    }

    /// Takes in the reports that have arrived, without waiting.
    pub(crate) fn poll(&mut self) -> Result<(), String> {
        self.pump_events(Duration::ZERO)
    }

    /// Waits until at most `allowed` earlier frames are still on their way to the screen.
    pub(crate) fn wait_for_shown(&mut self, allowed: usize) -> Result<(), String> {
        self.poll()?;
        let deadline = Instant::now() + SHOWN_WAIT;
        while self.log.pending.len() > allowed && !self.log.stalled {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.log.stalled = true;
            } else {
                self.pump_events(left)?;
            }
        }
        Ok(())
    }

    /// Newest refresh that showed a frame. `None` while the refresh rate is unknown.
    pub(crate) fn last_shown(&self) -> Option<RefreshSample> {
        self.log.last_shown
    }

    /// Whether the previous frame has only just been shown.
    pub(crate) fn follows_shown_frame(&self, now_ms: f64) -> bool {
        self.log.follows_shown_frame(now_ms)
    }

    /// The frames shown since the last call.
    pub(crate) fn take_stats(&mut self) -> ShownStats {
        std::mem::take(&mut self.log.stats)
    }

    /// Reads and dispatches events of the private queue, waiting up to `timeout` for the socket.
    fn pump_events(&mut self, timeout: Duration) -> Result<(), String> {
        let dispatched =
            self.queue.dispatch_pending(&mut self.log).map_err(|e| format!("dispatch failed: {e}"))?;
        if dispatched > 0 {
            return Ok(());
        }
        match self.conn.flush() {
            // The socket is full for the moment; the next flush sends the rest.
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            sent => sent.map_err(|e| format!("flush failed: {e}"))?,
        }
        if let Some(guard) = self.queue.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
            // SAFETY: one valid pollfd.
            let ready = unsafe { libc::poll(&mut pfd, 1, ms) };
            if ready > 0 && (pfd.revents & libc::POLLIN) != 0 {
                // Another reader (the GTK main loop) may have been faster; our events are then
                // already queued.
                let _ = guard.read();
            } else if ready > 0 {
                return Err("the Wayland connection is gone".to_string());
            }
            // Dropping an unused guard cancels the read.
        }
        self.queue.dispatch_pending(&mut self.log).map_err(|e| format!("dispatch failed: {e}"))?;
        Ok(())
    }
}

impl Drop for PresentationClock {
    fn drop(&mut self) {
        self.presentation.destroy();
        let _ = self.conn.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for FrameLog {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_presentation::WpPresentation, ()> for FrameLog {
    fn event(
        log: &mut Self,
        _: &wp_presentation::WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            log.clock_id = clk_id as libc::clockid_t;
        }
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, u32> for FrameLog {
    fn event(
        log: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wp_presentation_feedback::Event;
        match event {
            Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, refresh, .. } => {
                let secs = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let at = secs as f64 * 1e3 + f64::from(tv_nsec) / 1e6;
                match read_clock_ms(log.clock_id) {
                    // Through its age, so any clock the compositor uses maps to `now_ms`.
                    Some(now) => log.shown(*id, crate::clock::now_ms() - (now - at), f64::from(refresh) / 1e6),
                    None => drop(log.take(*id)),
                }
            }
            Event::Discarded => drop(log.take(*id)),
            _ => {}
        }
    }
}

/// A plain window with a canvas subsurface below it, laid out like the app's.
#[cfg(test)]
pub(crate) mod test_window {
    use crate::cpu::present::{PresentResult, WaylandShmPresenter};
    use crate::types::LinuxRawSurfaceHandles;
    use std::sync::Arc;
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{wl_compositor, wl_registry, wl_subcompositor, wl_subsurface, wl_surface};
    use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

    #[derive(Default)]
    struct Host {
        configured: bool,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Host {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Host {
        fn event(
            _: &mut Self,
            base: &xdg_wm_base::XdgWmBase,
            event: xdg_wm_base::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_wm_base::Event::Ping { serial } = event {
                base.pong(serial);
            }
        }
    }
    impl Dispatch<xdg_surface::XdgSurface, ()> for Host {
        fn event(
            host: &mut Self,
            surface: &xdg_surface::XdgSurface,
            event: xdg_surface::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_surface::Event::Configure { serial } = event {
                surface.ack_configure(serial);
                host.configured = true;
            }
        }
    }
    delegate_noop!(Host: wl_compositor::WlCompositor);
    delegate_noop!(Host: wl_subcompositor::WlSubcompositor);
    delegate_noop!(Host: wl_subsurface::WlSubsurface);
    delegate_noop!(Host: ignore wl_surface::WlSurface);
    delegate_noop!(Host: ignore xdg_toplevel::XdgToplevel);

    pub(crate) struct TestWindow {
        // Dropped before the connection it is a guest of.
        _window_pixels: WaylandShmPresenter,
        canvas: wl_surface::WlSurface,
        queue: EventQueue<Host>,
        conn: Connection,
        host: Host,
    }

    impl TestWindow {
        /// `None` without a Wayland display.
        pub(crate) fn open(width: u32, height: u32) -> Option<Self> {
            let conn = Connection::connect_to_env().ok()?;
            let (globals, mut queue) = registry_queue_init::<Host>(&conn).unwrap();
            let qh = queue.handle();
            let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 4..=4, ()).unwrap();
            let subcompositor: wl_subcompositor::WlSubcompositor = globals.bind(&qh, 1..=1, ()).unwrap();
            let wm_base: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).unwrap();
            let window = compositor.create_surface(&qh, ());
            let xdg = wm_base.get_xdg_surface(&window, &qh, ());
            let toplevel = xdg.get_toplevel(&qh, ());
            toplevel.set_title("ink-engine test".to_string());
            window.commit();
            let mut host = Host::default();
            while !host.configured {
                queue.blocking_dispatch(&mut host).unwrap();
            }
            let canvas = compositor.create_surface(&qh, ());
            let role = subcompositor.get_subsurface(&canvas, &window, &qh, ());
            // Above the window here: its pixels are opaque, the app's web view is not.
            role.set_desync();
            let mut pixels = WaylandShmPresenter::new(Self::handles_of(&conn, &window), Arc::new(|_, _| {}));
            let black = vec![0xFF00_0000u32; (width * height) as usize];
            assert_eq!(pixels.present(&black, width, height, None), PresentResult::Presented);
            queue.roundtrip(&mut host).unwrap();
            Some(Self { _window_pixels: pixels, canvas, queue, conn, host })
        }

        fn handles_of(conn: &Connection, surface: &wl_surface::WlSurface) -> LinuxRawSurfaceHandles {
            LinuxRawSurfaceHandles {
                wl_display: conn.backend().display_ptr() as usize,
                wl_surface: surface.id().as_ptr() as usize,
            }
        }

        pub(crate) fn canvas(&self) -> LinuxRawSurfaceHandles {
            Self::handles_of(&self.conn, &self.canvas)
        }

        /// Answers the compositor; fails on a protocol error.
        pub(crate) fn roundtrip(&mut self) {
            self.queue.roundtrip(&mut self.host).expect("no protocol error");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P60: f64 = 1000.0 / 60.0;

    #[test]
    fn reports_resolve_their_own_frame() {
        let mut log = FrameLog::default();
        let (a, b, c) = (log.push(), log.push(), log.push());
        for (frame, input) in log.pending.iter_mut().zip([90.0, 95.0, 0.0]) {
            frame.input_ms = input;
        }
        log.take(a); // discarded
        assert!(log.last_shown.is_none());
        log.shown(b, 100.0, P60);
        assert_eq!((log.stats.input_age_ms, log.stats.input_frames), (5.0, 1), "a discarded frame is not measured");
        log.shown(c, 100.0 + P60, P60);
        assert_eq!(log.stats.input_frames, 1, "nor is one without pen input");
        assert!(log.pending.is_empty());
    }

    #[test]
    fn a_lost_report_does_not_hold_back_later_frames() {
        let mut log = FrameLog::default();
        let (_lost, b, _c) = (log.push(), log.push(), log.push());
        log.stalled = true;
        log.shown(b, 100.0, P60);
        assert!(!log.stalled);
        assert_eq!(log.pending.len(), 1, "only the frame after the one shown is still on its way");
    }

    #[test]
    fn refreshes_are_counted_from_the_times() {
        let mut log = FrameLog::default();
        log.shown(0, 1000.0, P60);
        let first = log.last_shown.unwrap().count;
        log.shown(1, 1000.0 + P60 * 3.0 + 0.3, P60);
        assert_eq!(log.last_shown.unwrap().count.wrapping_sub(first), 3);
        assert_eq!(log.stats.missed_refreshes, 2);
        log.shown(3, 1000.0 + P60 * 60.0, P60);
        assert_eq!(log.stats.missed_refreshes, 2, "a pause is no miss");
        log.shown(2, 2100.0, 0.0);
        assert!(log.last_shown.is_none(), "unknown refresh rate");
        assert!(!log.follows_shown_frame(2101.0));
    }

    #[test]
    fn only_a_recent_frame_is_followed() {
        let mut log = FrameLog::default();
        assert!(!log.follows_shown_frame(0.0));
        log.shown(0, 1000.0, P60);
        assert!(log.follows_shown_frame(1010.0));
        assert!(!log.follows_shown_frame(1040.0));
    }

    /// Runs under `weston --backend=headless` on CI (`WAYLAND_DISPLAY` set).
    #[test]
    #[ignore = "needs a Wayland compositor (CI runs it under headless Weston)"]
    fn a_real_compositor_reports_every_frame() {
        use crate::cpu::present::WaylandShmPresenter;
        let mut window = test_window::TestWindow::open(64, 32).expect("no Wayland display");
        let mut clock = PresentationClock::new(window.canvas()).expect("wp_presentation");
        let mut canvas = WaylandShmPresenter::new(window.canvas(), std::sync::Arc::new(|_, _| {}));
        for i in 0..5u32 {
            let before = crate::clock::now_ms();
            clock.track_next_frame();
            clock.note_input(before);
            canvas.present(&vec![0xFF00_0000 | i; 64 * 32], 64, 32, Some(crate::cpu::viewport::PxRect::full(64, 32)));
            // A loaded CI machine may need more than one wait.
            for _ in 0..40 {
                clock.log.stalled = false;
                clock.wait_for_shown(0).unwrap();
            }
            assert!(clock.log.pending.is_empty(), "frame {i} was not reported");
            if let Some(shown) = clock.last_shown() {
                let age = crate::clock::now_ms() - shown.at_ms;
                assert!((-50.0..1000.0).contains(&age), "the compositor's clock maps to ours: {age}");
            }
        }
        drop(canvas);
        drop(clock);
        window.roundtrip();
    }
}
