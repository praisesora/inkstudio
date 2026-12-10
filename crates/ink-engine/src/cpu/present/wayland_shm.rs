//! Shows CPU-rendered frames on the host's Wayland canvas surface through `wl_shm` buffers.
//!
//! The host (WebKitGTK window) owns the `wl_display` connection and its default event queue,
//! which the GTK main loop dispatches. This presenter attaches to the same display as a *guest*
//! (`Backend::from_foreign_display`), which gives it a private `wl_event_queue`: buffer
//! `release` and `frame` callbacks land there and are read only by this presenter, never by
//! dispatching the default queue.
//!
//! Frames are `0xAARRGGBB` `u32`s, i.e. `XRGB8888` bytes on little-endian, so a present copies
//! only the rows of the changed rectangle (no channel swap) into one of a few shared-memory
//! buffers, then `attach` + `damage_buffer` + `frame` + `commit`. Each buffer remembers the area
//! it missed while the others were shown, so a buffer is brought up to date with one copy.
//!
//! The canvas surface is never given a NULL buffer: hiding the canvas is the host's job (it
//! stops cutting the window open), so the surface keeps a valid buffer at all times.

use super::{PresentResult, PxRect};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_callback, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

/// Longest wait for the compositor's frame callback before presenting anyway. Compositors stop
/// sending frame callbacks for hidden windows; the render thread must never block on them.
const FRAME_CALLBACK_WAIT: Duration = Duration::from_millis(40);
/// Longest wait for a released buffer before adding one more.
const BUFFER_RELEASE_WAIT: Duration = Duration::from_millis(20);
/// Buffers per size: double buffering plus one spare while the compositor holds two.
const MAX_BUFFERS: usize = 3;

/// Copies the `rect` rows of a `width`-pixel frame into `dst` (rows of `dst_stride` bytes).
/// `src` pixels are `0xAARRGGBB`, stored as little-endian bytes `B, G, R, A` = `XRGB8888`.
pub(crate) fn copy_rect_rows(src: &[u32], width: u32, rect: PxRect, dst: &mut [u8], dst_stride: usize) {
    if rect.is_empty() {
        return;
    }
    let w = width as usize;
    let x0 = rect.x0 as usize;
    let x1 = (rect.x1 as usize).min(w);
    if x1 <= x0 {
        return;
    }
    let src_bytes: &[u8] = bytemuck::cast_slice(src);
    for y in rect.y0 as usize..rect.y1 as usize {
        let s = (y * w + x0) * 4;
        let e = (y * w + x1) * 4;
        let d = y * dst_stride + x0 * 4;
        if e > src_bytes.len() || d + (e - s) > dst.len() {
            break;
        }
        dst[d..d + (e - s)].copy_from_slice(&src_bytes[s..e]);
    }
}

/// Clips `dirty` to a `width × height` frame.
fn clip(dirty: PxRect, width: u32, height: u32) -> PxRect {
    PxRect::new(
        dirty.x0.min(width),
        dirty.y0.min(height),
        dirty.x1.min(width),
        dirty.y1.min(height),
    )
}

/// Damage bookkeeping of the buffer ring, kept apart from Wayland so it can be unit tested.
#[derive(Debug, Default)]
pub(crate) struct DamageRing {
    /// Area each buffer still has to copy before it matches the newest frame.
    stale: Vec<Option<PxRect>>,
}

impl DamageRing {
    pub(crate) fn add_buffer(&mut self, width: u32, height: u32) {
        self.stale.push(Some(PxRect::full(width, height)));
    }

    pub(crate) fn clear(&mut self) {
        self.stale.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.stale.len()
    }

    /// Area to copy into buffer `slot` for a frame whose own change is `dirty`; marks `slot`
    /// current and every other buffer stale by `dirty`.
    pub(crate) fn take_for_present(&mut self, slot: usize, dirty: PxRect) -> PxRect {
        let copy = match self.stale[slot].take() {
            Some(stale) => stale.union(dirty),
            None => dirty,
        };
        for (i, other) in self.stale.iter_mut().enumerate() {
            if i != slot && !dirty.is_empty() {
                *other = PxRect::union_opt(*other, Some(dirty));
            }
        }
        copy
    }
}

/// One anonymous shared-memory file mapped into the process.
pub(crate) struct ShmFile {
    fd: OwnedFd,
    ptr: *mut u8,
    len: usize,
}

// The mapping is owned exclusively by the presenter (render thread).
unsafe impl Send for ShmFile {}

impl ShmFile {
    pub(crate) fn new(len: usize) -> Result<Self, String> {
        if len == 0 {
            return Err("zero-sized shm buffer".to_string());
        }
        // SAFETY: plain syscalls; every result is checked and the fd is owned below.
        unsafe {
            let raw = libc::memfd_create(c"ink-canvas-shm".as_ptr(), libc::MFD_CLOEXEC);
            if raw < 0 {
                return Err(format!("memfd_create failed: {}", std::io::Error::last_os_error()));
            }
            let fd = OwnedFd::from_raw_fd(raw);
            if libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) != 0 {
                return Err(format!("ftruncate failed: {}", std::io::Error::last_os_error()));
            }
            let ptr = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            );
            if ptr == libc::MAP_FAILED {
                return Err(format!("mmap failed: {}", std::io::Error::last_os_error()));
            }
            Ok(Self { fd, ptr: ptr as *mut u8, len })
        }
    }

    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `ptr..ptr+len` is a live private mapping for the lifetime of `self`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for ShmFile {
    fn drop(&mut self) {
        // SAFETY: unmaps the mapping created in `new`.
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
    }
}

struct Slot {
    shm: ShmFile,
    buffer: wl_buffer::WlBuffer,
}

/// Dispatch state of the presenter's private queue.
#[derive(Default)]
struct QueueState {
    /// Indexed by slot: true while the compositor still reads the buffer.
    busy: Vec<bool>,
    /// The last frame callback has not fired yet.
    frame_pending: bool,
}

struct Connected {
    conn: Connection,
    queue: EventQueue<QueueState>,
    qh: QueueHandle<QueueState>,
    state: QueueState,
    shm: wl_shm::WlShm,
    surface: wl_surface::WlSurface,
    slots: Vec<Slot>,
    damage: DamageRing,
    width: u32,
    height: u32,
}

/// CPU presenter for `SurfaceTarget::RawWindow` (Wayland canvas subsurface).
pub struct WaylandShmPresenter {
    handles: crate::types::LinuxRawSurfaceHandles,
    on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    inner: Option<Connected>,
}

impl WaylandShmPresenter {
    pub fn new(
        handles: crate::types::LinuxRawSurfaceHandles,
        on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    ) -> Self {
        Self {
            handles,
            on_resize,
            inner: None,
        }
    }

    fn connect(&self) -> Result<Connected, String> {
        if self.handles.wl_display == 0 || self.handles.wl_surface == 0 {
            return Err("null Wayland handles".to_string());
        }
        // SAFETY: the host keeps the display alive until the engine thread is joined
        // (SurfaceTarget::RawWindow contract). A guest backend never closes it.
        let backend = unsafe { Backend::from_foreign_display(self.handles.wl_display as *mut _) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<QueueState>(&conn)
            .map_err(|e| format!("wl_registry init failed: {e}"))?;
        let qh = queue.handle();
        let shm: wl_shm::WlShm = globals
            .bind(&qh, 1..=1, ())
            .map_err(|e| format!("wl_shm unavailable: {e}"))?;
        // SAFETY: `wl_surface` is a live proxy of the same display (contract above).
        let surface_id = unsafe {
            ObjectId::from_ptr(wl_surface::WlSurface::interface(), self.handles.wl_surface as *mut _)
        }
        .map_err(|_| "canvas pointer is not a wl_surface".to_string())?;
        let surface = wl_surface::WlSurface::from_id(&conn, surface_id)
            .map_err(|_| "canvas wl_surface is not alive".to_string())?;
        Ok(Connected {
            conn,
            queue,
            qh,
            state: QueueState::default(),
            shm,
            surface,
            slots: Vec::new(),
            damage: DamageRing::default(),
            width: 0,
            height: 0,
        })
    }

    pub fn present(&mut self, pixels: &[u32], width: u32, height: u32, dirty: Option<PxRect>) -> PresentResult {
        if width == 0 || height == 0 || pixels.len() < (width as usize) * (height as usize) {
            return PresentResult::Skipped;
        }
        if self.inner.is_none() {
            match self.connect() {
                Ok(c) => self.inner = Some(c),
                Err(e) => return PresentResult::DeviceLost(format!("Wayland shm presenter: {e}")),
            }
        }
        let on_resize = Arc::clone(&self.on_resize);
        let inner = self.inner.as_mut().expect("connected");
        match inner.present(pixels, width, height, dirty, on_resize.as_ref()) {
            Ok(res) => res,
            Err(e) => {
                // A broken connection is rebuilt on the next frame.
                self.inner = None;
                PresentResult::DeviceLost(format!("Wayland shm presenter: {e}"))
            }
        }
    }

    /// True until the first frame was shown (the first present needs the whole frame).
    pub fn needs_full_frame(&self) -> bool {
        self.inner.as_ref().is_none_or(|c| c.slots.is_empty())
    }
}

impl Connected {
    fn present(
        &mut self,
        pixels: &[u32],
        width: u32,
        height: u32,
        dirty: Option<PxRect>,
        on_resize: &(dyn Fn(u32, u32) + Send + Sync),
    ) -> Result<PresentResult, String> {
        let resized = self.width != width || self.height != height;
        if resized {
            self.drop_slots();
            self.width = width;
            self.height = height;
        }
        let dirty = match dirty {
            Some(r) => clip(r, width, height),
            None if resized || self.slots.is_empty() => PxRect::full(width, height),
            None => return Ok(PresentResult::Skipped),
        };
        if dirty.is_empty() && !resized && !self.slots.is_empty() {
            return Ok(PresentResult::Skipped);
        }

        self.pump_events(Duration::ZERO)?;
        // Pace to the compositor like vsync, but never wait for a hidden window for long.
        if self.state.frame_pending {
            let deadline = Instant::now() + FRAME_CALLBACK_WAIT;
            while self.state.frame_pending && Instant::now() < deadline {
                self.pump_events(deadline.saturating_duration_since(Instant::now()))?;
            }
        }
        let slot = self.free_slot()?;

        let stride = width as usize * 4;
        let copy = self.damage.take_for_present(slot, dirty);
        copy_rect_rows(pixels, width, copy, self.slots[slot].shm.bytes_mut(), stride);

        // Stage the logical size (wp_viewport) for this very commit. Called on every
        // present: the host only sends a request when the size or the scale changed.
        on_resize(width, height);
        self.surface.attach(Some(&self.slots[slot].buffer), 0, 0);
        let damage = if resized { PxRect::full(width, height) } else { dirty };
        if self.surface.version() >= 4 {
            self.surface.damage_buffer(
                damage.x0 as i32,
                damage.y0 as i32,
                damage.width() as i32,
                damage.height() as i32,
            );
        } else {
            // Before wl_surface v4 damage is in surface coordinates; the host never scales the
            // buffer (it uses wp_viewport), so damage the whole surface to stay correct.
            self.surface.damage(0, 0, i32::MAX, i32::MAX);
        }
        self.surface.frame(&self.qh, ());
        self.state.frame_pending = true;
        self.state.busy[slot] = true;
        self.surface.commit();
        self.conn.flush().map_err(|e| format!("flush failed: {e}"))?;
        Ok(PresentResult::Presented)
    }

    /// A buffer the compositor has released, waiting briefly and then growing the ring.
    fn free_slot(&mut self) -> Result<usize, String> {
        if let Some(i) = self.state.busy.iter().position(|b| !b) {
            return Ok(i);
        }
        if self.slots.len() < 2 {
            return self.add_slot();
        }
        let deadline = Instant::now() + BUFFER_RELEASE_WAIT;
        while Instant::now() < deadline {
            self.pump_events(deadline.saturating_duration_since(Instant::now()))?;
            if let Some(i) = self.state.busy.iter().position(|b| !b) {
                return Ok(i);
            }
        }
        if self.slots.len() < MAX_BUFFERS {
            return self.add_slot();
        }
        // Every buffer is still held: reuse the oldest. Its pixels may be on screen this
        // instant, which costs at most one torn frame instead of a stalled render thread.
        Ok(0)
    }

    fn add_slot(&mut self) -> Result<usize, String> {
        let stride = self.width as usize * 4;
        let len = stride * self.height as usize;
        let shm = ShmFile::new(len)?;
        let pool = self.shm.create_pool(shm.fd.as_fd(), len as i32, &self.qh, ());
        let index = self.slots.len();
        let buffer = pool.create_buffer(
            0,
            self.width as i32,
            self.height as i32,
            stride as i32,
            wl_shm::Format::Xrgb8888,
            &self.qh,
            index,
        );
        // Buffers keep the memory; the pool object itself is no longer needed.
        pool.destroy();
        self.slots.push(Slot { shm, buffer });
        self.state.busy.push(false);
        self.damage.add_buffer(self.width, self.height);
        Ok(index)
    }

    fn drop_slots(&mut self) {
        for slot in self.slots.drain(..) {
            slot.buffer.destroy();
        }
        self.state.busy.clear();
        self.damage.clear();
    }

    /// Reads and dispatches events of the private queue, waiting up to `timeout` for the socket.
    fn pump_events(&mut self, timeout: Duration) -> Result<(), String> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| format!("dispatch failed: {e}"))?;
        self.conn.flush().map_err(|e| format!("flush failed: {e}"))?;
        if let Some(guard) = self.queue.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
            // SAFETY: one valid pollfd.
            let ready = unsafe { libc::poll(&mut pfd, 1, ms) };
            if ready > 0 && (pfd.revents & libc::POLLIN) != 0 {
                // Other readers (the GTK main loop) may have read the socket meanwhile; a
                // WouldBlock read just means our events are already queued.
                let _ = guard.read();
            }
            // Dropping an unused guard cancels the read.
        }
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| format!("dispatch failed: {e}"))?;
        Ok(())
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        self.drop_slots();
        let _ = self.conn.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for QueueState {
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

impl Dispatch<wl_shm::WlShm, ()> for QueueState {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for QueueState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for QueueState {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(b) = state.busy.get_mut(*slot) {
                *b = false;
            }
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for QueueState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_pending = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_rect_rows_copies_only_the_dirty_rows_as_xrgb_bytes() {
        let (w, h) = (4u32, 3u32);
        let src: Vec<u32> = (0..w * h).map(|i| 0xFF00_0000 | i).collect();
        let stride = 4 * 4 + 8; // padded rows
        let mut dst = vec![0xAAu8; stride * h as usize];
        copy_rect_rows(&src, w, PxRect::new(1, 1, 3, 2), &mut dst, stride);
        // Row 1, pixels 1..3 = indices 5, 6 → B,G,R,A little-endian.
        assert_eq!(&dst[stride + 4..stride + 8], &[5, 0, 0, 0xFF]);
        assert_eq!(&dst[stride + 8..stride + 12], &[6, 0, 0, 0xFF]);
        // Untouched outside the rect.
        assert_eq!(&dst[0..stride], &vec![0xAAu8; stride][..]);
        assert_eq!(&dst[stride..stride + 4], &[0xAA; 4]);
        assert_eq!(&dst[stride + 12..stride + 16], &[0xAA; 4]);
        assert!(dst[2 * stride..].iter().all(|&b| b == 0xAA));
    }

    #[test]
    fn copy_rect_rows_ignores_empty_and_out_of_range_rects() {
        let src = vec![0xFF11_2233u32; 4];
        let mut dst = vec![0u8; 16];
        copy_rect_rows(&src, 2, PxRect::new(1, 1, 1, 2), &mut dst, 8);
        copy_rect_rows(&src, 2, PxRect::new(0, 5, 2, 9), &mut dst, 8);
        assert!(dst.iter().all(|&b| b == 0));
    }

    #[test]
    fn damage_ring_brings_each_buffer_up_to_date_with_one_copy() {
        let mut ring = DamageRing::default();
        ring.add_buffer(100, 50);
        ring.add_buffer(100, 50);
        // A new buffer always gets the whole frame first.
        assert_eq!(ring.take_for_present(0, PxRect::new(10, 10, 20, 20)), PxRect::full(100, 50));
        assert_eq!(ring.take_for_present(1, PxRect::new(30, 30, 40, 40)), PxRect::full(100, 50));
        // Buffer 0 missed the change shown in buffer 1: copy both areas.
        assert_eq!(
            ring.take_for_present(0, PxRect::new(0, 0, 5, 5)),
            PxRect::new(0, 0, 40, 40)
        );
        // Buffer 1 missed only buffer 0's last change.
        assert_eq!(ring.take_for_present(1, PxRect::new(50, 0, 60, 5)), PxRect::new(0, 0, 60, 5));
        assert_eq!(ring.len(), 2);
        ring.clear();
        assert_eq!(ring.len(), 0);
    }

    #[test]
    fn shm_file_is_writable_shared_memory() {
        let mut f = ShmFile::new(4096).expect("memfd");
        f.bytes_mut()[4095] = 7;
        assert_eq!(f.bytes_mut()[4095], 7);
        assert!(ShmFile::new(0).is_err());
    }

    #[test]
    fn presenter_without_handles_reports_device_lost_instead_of_crashing() {
        let mut p = WaylandShmPresenter::new(
            crate::types::LinuxRawSurfaceHandles { wl_display: 0, wl_surface: 0 },
            Arc::new(|_, _| {}),
        );
        assert!(p.needs_full_frame());
        let px = vec![0xFF00_0000u32; 4];
        assert!(matches!(p.present(&px, 2, 2, None), PresentResult::DeviceLost(_)));
        assert_eq!(p.present(&px, 0, 0, None), PresentResult::Skipped);
    }

    /// Runs under `weston --backend=headless` on CI (`WAYLAND_DISPLAY` set): real
    /// attach/damage/commit cycles on a surface of another connection, a resize, and no
    /// protocol error (which would fail the final roundtrip).
    #[test]
    #[ignore = "needs a Wayland compositor (CI runs it under headless Weston)"]
    fn presents_and_resizes_on_a_real_compositor_without_protocol_errors() {
        use wayland_client::protocol::wl_compositor;
        use wayland_client::Connection;
        use std::sync::Mutex;

        #[derive(Default)]
        struct Host;
        impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Host {
            fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
        }
        wayland_client::delegate_noop!(Host: wl_compositor::WlCompositor);
        wayland_client::delegate_noop!(Host: ignore wl_surface::WlSurface);

        let conn = Connection::connect_to_env().expect("no Wayland display");
        let (globals, mut queue) = registry_queue_init::<Host>(&conn).unwrap();
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=4, ()).unwrap();
        let surface = compositor.create_surface(&qh, ());
        conn.flush().unwrap();

        let sizes = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&sizes);
        let mut p = WaylandShmPresenter::new(
            crate::types::LinuxRawSurfaceHandles {
                wl_display: conn.backend().display_ptr() as usize,
                wl_surface: surface.id().as_ptr() as usize,
            },
            Arc::new(move |w, h| seen.lock().unwrap().push((w, h))),
        );
        let px = vec![0xFF20_4060u32; 64 * 32];
        assert_eq!(p.present(&px, 64, 32, None), PresentResult::Presented);
        for i in 0..4 {
            assert_eq!(p.present(&px, 64, 32, Some(PxRect::new(i, i, i + 8, i + 8))), PresentResult::Presented);
        }
        let px2 = vec![0xFF00_0000u32; 80 * 40];
        assert_eq!(p.present(&px2, 80, 40, None), PresentResult::Presented);
        let mut seen_sizes = sizes.lock().unwrap().clone();
        assert_eq!(seen_sizes.len(), 6, "the host is offered the size before every commit");
        seen_sizes.dedup();
        assert_eq!(seen_sizes, [(64, 32), (80, 40)]);
        drop(p);
        queue.roundtrip(&mut Host).expect("no protocol error");
        surface.destroy();
        queue.roundtrip(&mut Host).expect("clean teardown");
    }
}
