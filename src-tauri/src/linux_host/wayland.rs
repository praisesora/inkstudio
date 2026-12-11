//! Wayland tier: the canvas is its own `wl_surface`, placed as a desync subsurface below the
//! GTK toplevel. The toplevel (WebKitGTK) is transparent where the canvas shows through.
//!
//! Threading and lifetime rules:
//! - Every request here is sent from the GTK main thread on a guest connection with its own
//!   event queue (`Backend::from_foreign_display`); GTK keeps the default queue. The only
//!   exception is `wp_viewport.set_destination`, staged by the render thread right before it
//!   presents a buffer of a new size (requests are thread-safe in libwayland).
//! - The canvas `wl_surface`, its `wp_viewport` and the Vulkan swapchain (or `wl_shm`
//!   buffers) on it live for the whole session. GTK destroys the toplevel `wl_surface` on
//!   hide and creates a new one on show, so only the `wl_subsurface` role is destroyed on
//!   unmap and created again on map against the new parent.
//! - Nothing ever attaches a NULL buffer to the canvas surface: it is owned by the
//!   swapchain, and a NULL attach breaks the WSI state. Hiding the canvas is done by the
//!   toplevel painting itself opaque over it.

use super::geometry;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry::WlRegistry,
    wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Default)]
pub struct CanvasQueueState;

impl Dispatch<WlRegistry, GlobalListContents> for CanvasQueueState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(CanvasQueueState: WlCompositor);
wayland_client::delegate_noop!(CanvasQueueState: WlSubcompositor);
wayland_client::delegate_noop!(CanvasQueueState: WlSubsurface);
wayland_client::delegate_noop!(CanvasQueueState: WlRegion);
wayland_client::delegate_noop!(CanvasQueueState: WpViewporter);
wayland_client::delegate_noop!(CanvasQueueState: WpViewport);
wayland_client::delegate_noop!(CanvasQueueState: ignore WlSurface);

/// Which protocols the compositor offers (decides the tier).
#[derive(Debug, Clone, Copy, Default)]
pub struct WaylandCaps {
    pub subcompositor: bool,
    pub viewporter: bool,
}

/// The session-long canvas surface and its (re-creatable) subsurface role.
pub struct WaylandCanvas {
    conn: Connection,
    queue: EventQueue<CanvasQueueState>,
    state: CanvasQueueState,
    subcompositor: WlSubcompositor,
    surface: WlSurface,
    viewport: WpViewport,
    subsurface: Option<WlSubsurface>,
    parent_ptr: usize,
    position: Option<(i32, i32)>,
    /// GDK scale of the toplevel, shared with the host (which updates it on the GTK main
    /// thread the moment GTK changes it), read by the render thread for `set_destination`.
    scale: Arc<AtomicI32>,
    /// Last destination sent, so the per-present callback only talks to the compositor
    /// when the logical size actually changes.
    last_destination: Arc<DestinationCache>,
}

/// The last `wp_viewport` destination sent, packed in one atomic (render thread and GTK
/// main thread may both offer sizes).
#[derive(Debug)]
pub struct DestinationCache(AtomicU64);

impl Default for DestinationCache {
    fn default() -> Self {
        Self(AtomicU64::new(u64::MAX))
    }
}

impl DestinationCache {
    /// Records `d`; true when it differs from the last one (i.e. it must be sent).
    pub fn update(&self, d: (i32, i32)) -> bool {
        let packed = (u64::from(d.0 as u32) << 32) | u64::from(d.1 as u32);
        self.0.swap(packed, Ordering::AcqRel) != packed
    }

    /// Returns the last presented logical `(width, height)`, or `None` if nothing has been
    /// presented yet (or the cache was invalidated after a parent rebind).
    pub fn get(&self) -> Option<(i32, i32)> {
        let packed = self.0.load(Ordering::Acquire);
        if packed == u64::MAX {
            return None;
        }
        let w = (packed >> 32) as u32 as i32;
        let h = (packed & 0xFFFF_FFFF) as u32 as i32;
        if w > 0 && h > 0 { Some((w, h)) } else { None }
    }

    /// Forces the next present to re-issue `wp_viewport.set_destination`.
    pub fn clear(&self) {
        self.0.store(u64::MAX, Ordering::Release);
    }
}

fn connection_for(wl_display: usize) -> Connection {
    // SAFETY: `wl_display` is GDK's display, alive for the whole process. A guest backend
    // never closes or dispatches the default queue.
    let backend = unsafe { Backend::from_foreign_display(wl_display as *mut _) };
    Connection::from_backend(backend)
}

/// Probes the compositor's globals without creating anything.
pub fn probe_caps(wl_display: usize) -> WaylandCaps {
    if wl_display == 0 {
        return WaylandCaps::default();
    }
    let conn = connection_for(wl_display);
    let Ok((globals, _queue)) = registry_queue_init::<CanvasQueueState>(&conn) else {
        return WaylandCaps::default();
    };
    let names: Vec<String> = globals.contents().with_list(|l| l.iter().map(|g| g.interface.clone()).collect());
    WaylandCaps {
        subcompositor: names.iter().any(|n| n == "wl_subcompositor"),
        viewporter: names.iter().any(|n| n == "wp_viewporter"),
    }
}

impl WaylandCanvas {
    /// Creates the canvas surface (empty input region, so pointer input always reaches the
    /// web view above it) and its viewport. Main thread only.
    pub fn new(wl_display: usize, scale: Arc<AtomicI32>) -> Result<Self, String> {
        if wl_display == 0 {
            return Err("GDK has no wl_display".to_string());
        }
        let conn = connection_for(wl_display);
        let (globals, queue) = registry_queue_init::<CanvasQueueState>(&conn)
            .map_err(|e| format!("wl_registry init failed: {e}"))?;
        let qh = queue.handle();
        let compositor: WlCompositor = globals
            .bind(&qh, 1..=4, ())
            .map_err(|e| format!("wl_compositor unavailable: {e}"))?;
        let subcompositor: WlSubcompositor = globals
            .bind(&qh, 1..=1, ())
            .map_err(|e| format!("wl_subcompositor unavailable: {e}"))?;
        let viewporter: WpViewporter = globals
            .bind(&qh, 1..=1, ())
            .map_err(|e| format!("wp_viewporter unavailable: {e}"))?;
        let surface = compositor.create_surface(&qh, ());
        let empty = compositor.create_region(&qh, ());
        surface.set_input_region(Some(&empty));
        empty.destroy();
        let viewport = viewporter.get_viewport(&surface, &qh, ());
        // Nothing is committed until the renderer attaches its first buffer.
        conn.flush().map_err(|e| format!("wl flush failed: {e}"))?;
        Ok(Self {
            conn,
            queue,
            state: CanvasQueueState,
            subcompositor,
            surface,
            viewport,
            subsurface: None,
            parent_ptr: 0,
            position: None,
            scale,
            last_destination: Arc::new(DestinationCache::default()),
        })
    }

    /// `wl_surface*` of the canvas, for `SurfaceTarget::RawWindow`.
    pub fn surface_ptr(&self) -> usize {
        self.surface.id().as_ptr() as usize
    }

    pub fn set_scale(&self, scale: i32) {
        self.scale.store(geometry::sanitize_scale(scale), Ordering::Release);
    }

    /// Last logical `(width, height)` presented on this canvas surface, if any.
    pub fn last_destination_size(&self) -> Option<(i32, i32)> {
        self.last_destination.get()
    }

    /// Invalidates the cached destination so the next present re-sends `set_destination`.
    pub fn invalidate_destination(&self) {
        self.last_destination.clear();
    }

    /// Render-thread callback, called with the buffer size right before every commit of
    /// the canvas: stages the logical destination size for that very commit, so a new
    /// buffer size or a new monitor scale is right from the first frame. A no-op when the
    /// logical size did not change. Never 0 (fatal `bad_value`), see
    /// [`geometry::viewport_destination`]. `on_changed` notifies the host when the logical
    /// destination updates so the toplevel cutout can open to the newly presented size.
    pub fn resize_callback(&self, on_changed: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn(u32, u32) + Send + Sync> {
        let viewport = self.viewport.clone();
        let scale = Arc::clone(&self.scale);
        let last = Arc::clone(&self.last_destination);
        let conn = self.conn.clone();
        Arc::new(move |w, h| {
            let (dw, dh) = geometry::viewport_destination(w, h, scale.load(Ordering::Acquire));
            let (dw, dh) = (dw.max(1), dh.max(1));
            if last.update((dw, dh)) {
                viewport.set_destination(dw, dh);
                let _ = conn.flush();
                on_changed();
            }
        })
    }

    pub fn has_role(&self) -> bool {
        self.subsurface.is_some()
    }

    /// Gives the canvas its subsurface role under `parent` (the toplevel `wl_surface*` GDK
    /// just created on map). A different parent pointer recreates the role; the same one is a
    /// no-op. Main thread only.
    pub fn bind_parent(&mut self, parent_ptr: usize) -> Result<bool, String> {
        if parent_ptr == 0 {
            return Err("toplevel has no wl_surface yet".to_string());
        }
        if self.subsurface.is_some() && self.parent_ptr == parent_ptr {
            return Ok(false);
        }
        self.unbind_parent();
        // SAFETY: GDK's live toplevel surface on the same display; used only as a request
        // argument, never dispatched here.
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), parent_ptr as *mut _) }
            .map_err(|_| "toplevel pointer is not a wl_surface".to_string())?;
        let parent = WlSurface::from_id(&self.conn, id)
            .map_err(|_| "toplevel wl_surface is not alive".to_string())?;
        let qh = self.queue.handle();
        let sub = self.subcompositor.get_subsurface(&self.surface, &parent, &qh, ());
        sub.place_below(&parent);
        sub.set_desync();
        if let Some((x, y)) = self.position {
            sub.set_position(x, y);
        }
        self.subsurface = Some(sub);
        self.parent_ptr = parent_ptr;
        self.conn.flush().map_err(|e| format!("wl flush failed: {e}"))?;
        Ok(true)
    }

    /// Drops the subsurface role (toplevel unmapped). The surface, its buffers and the
    /// swapchain stay. Main thread only.
    pub fn unbind_parent(&mut self) {
        if let Some(sub) = self.subsurface.take() {
            sub.destroy();
            let _ = self.conn.flush();
        }
        self.parent_ptr = 0;
    }

    /// Moves the canvas to logical `(x, y)` of the toplevel surface. Subsurface position is
    /// parent state: it applies on the toplevel's next commit (the caller queues a redraw).
    pub fn set_position(&mut self, x: i32, y: i32) -> bool {
        if self.position == Some((x, y)) {
            return false;
        }
        self.position = Some((x, y));
        if let Some(sub) = &self.subsurface {
            sub.set_position(x, y);
            let _ = self.conn.flush();
        }
        true
    }

    /// Handles queued events of the guest queue (surface enter/leave). GTK reads the socket.
    pub fn dispatch_pending(&mut self) {
        let _ = self.queue.dispatch_pending(&mut self.state);
    }

    /// Destroys every object. Call only after the render thread is joined (the swapchain on
    /// this surface must be gone first).
    pub fn destroy(mut self) {
        self.unbind_parent();
        self.viewport.destroy();
        self.surface.destroy();
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_cache_sends_only_changes() {
        let c = DestinationCache::default();
        assert_eq!(c.get(), None);
        assert!(c.update((1, 1)), "first value is always sent");
        assert_eq!(c.get(), Some((1, 1)));
        assert!(!c.update((1, 1)));
        assert!(c.update((961, 541)));
        assert_eq!(c.get(), Some((961, 541)));
        assert!(!c.update((961, 541)));
        assert!(c.update((1921, 1081)), "1x monitor after 2x: same buffer, new size");
        assert!(c.update((i32::MAX, 1)));
        assert!(!c.update((i32::MAX, 1)));
        c.clear();
        assert_eq!(c.get(), None);
        assert!(c.update((i32::MAX, 1)), "re-sent after clear");
    }

    /// Runs under `weston --backend=headless` on CI (`WAYLAND_DISPLAY` set): the canvas
    /// keeps its surface across role destroy/recreate, and parents can change.
    #[test]
    #[ignore = "needs a Wayland compositor (CI runs it under headless Weston)"]
    fn subsurface_role_is_recreated_on_a_new_parent_without_touching_the_canvas_surface() {
        // `WAYLAND_DISPLAY` connection standing in for GDK's; it outlives every guest.
        let host = Connection::connect_to_env().expect("no Wayland display");
        let display = host.backend().display_ptr() as usize;
        let caps = probe_caps(display);
        assert!(caps.subcompositor && caps.viewporter, "{caps:?}");

        let scale = Arc::new(AtomicI32::new(2));
        let mut canvas = WaylandCanvas::new(display, Arc::clone(&scale)).expect("canvas");
        let canvas_ptr = canvas.surface_ptr();
        assert_ne!(canvas_ptr, 0);

        // Two parents on another connection stand in for GTK's toplevel before and after a
        // hide/show cycle.
        let conn = connection_for(display);
        let (globals, mut queue) = registry_queue_init::<CanvasQueueState>(&conn).unwrap();
        let qh = queue.handle();
        let compositor: WlCompositor = globals.bind(&qh, 1..=4, ()).unwrap();
        let parent_a = compositor.create_surface(&qh, ());
        let parent_b = compositor.create_surface(&qh, ());

        assert!(canvas.bind_parent(parent_a.id().as_ptr() as usize).unwrap());
        assert!(!canvas.bind_parent(parent_a.id().as_ptr() as usize).unwrap(), "same parent is a no-op");
        assert!(canvas.set_position(10, 20));
        assert!(!canvas.set_position(10, 20));
        canvas.unbind_parent();
        assert!(!canvas.has_role());
        parent_a.destroy();
        assert!(canvas.bind_parent(parent_b.id().as_ptr() as usize).unwrap());
        assert!(canvas.has_role());
        assert_eq!(canvas.surface_ptr(), canvas_ptr, "the canvas surface lives on");

        // Destination sizes are clamped and never fatal, even for a 0×0 buffer.
        let resize = canvas.resize_callback(Arc::new(|| {}));
        resize(0, 0);
        resize(1921, 1081);
        resize(1921, 1081); // cached: no request
        canvas.set_scale(1); // window moved to a 1x monitor
        assert_eq!(scale.load(Ordering::Acquire), 1, "the host and the canvas share the scale");
        resize(1921, 1081); // same buffer, new destination
        canvas.dispatch_pending();
        // A roundtrip proves the compositor accepted every request (a protocol error
        // would fail it).
        queue.roundtrip(&mut CanvasQueueState).expect("no protocol error");
        canvas.destroy();
        parent_b.destroy();
        queue.roundtrip(&mut CanvasQueueState).expect("clean teardown");
    }
}
