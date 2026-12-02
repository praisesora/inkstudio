//! Dedicated high-priority engine/render thread with wake-on-input scheduling,
//! zero-IPC ring buffer ingestion, native camera navigation, and throttled event emission.

use crate::camera::{clamp_zoom, viewport_css_to_doc, NativeCameraNavigator};
use crate::clock;
use crate::document::DocumentManager;
use crate::gpu::{GpuRenderer, RenderOutcome};
use crate::hit_test::SharedHitTest;
use crate::memory::{
    GpuPoolStats, InMemoryScratchBackend, MemoryBudgetConfig, ScratchBackend,
};
use crate::ring::{create_input_rings, InputConsumers, InputProducers, WakeSignal};
use crate::stroke::{DabInstance, StrokeDabGenerator};
use crate::tiles::{RectI32, TileKind};
use crate::types::{
    BrushParams, CameraState, CursorConfig, EngineCommand, EngineDiagnostics, EngineEvent,
    InteractionPolicy, NativeInputSample, NativeNavEvent, SurfaceTarget, ThumbnailUpdate,
    ViewportRect, WheelNavMode,
};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Initial configuration when spawning an `ink-engine` instance.
pub struct EngineConfig {
    pub doc_width: u32,
    pub doc_height: u32,
    pub show_checkerboard: bool,
    pub matte_color: [f32; 4],
    pub memory_budget: MemoryBudgetConfig,
    pub scratch_backend: Option<Arc<dyn ScratchBackend>>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            doc_width: 1920,
            doc_height: 1080,
            show_checkerboard: true,
            matte_color: [0.086, 0.086, 0.086, 1.0], // #161616 default Graphite Atelier matte
            memory_budget: MemoryBudgetConfig::default(),
            scratch_backend: None,
        }
    }
}

/// Thread-safe handle to a running `ink-engine` instance.
///
/// The host sends control commands via [`send_command`], shares [`hit_test`] directly with
/// native input hooks, mutates documents via [`documents`], and consumes throttled
/// [`EngineEvent`]s via [`events`].
pub struct EngineHandle {
    cmd_tx: Sender<EngineCommand>,
    event_rx: Receiver<EngineEvent>,
    wake: Arc<WakeSignal>,
    hit_test: SharedHitTest,
    documents: Arc<RwLock<DocumentManager>>,
    gpu_pool_stats: Arc<RwLock<GpuPoolStats>>,
    diagnostics: Arc<Mutex<EngineDiagnostics>>,
    running: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl EngineHandle {
    /// Spawns the dedicated DX12 engine thread and returns `(EngineHandle, InputProducers)`.
    ///
    /// `InputProducers` carries three wait-free SPSC `rtrb` producers (`wintab`, `winink`, `nav`)
    /// so each OS input thread pushes samples directly into `ink-engine` with zero locks and zero IPC.
    pub fn spawn(
        target: SurfaceTarget,
        mut config: EngineConfig,
    ) -> Result<(Self, InputProducers), String> {
        let wake = WakeSignal::new();
        let (producers, consumers) = create_input_rings(&wake);
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<EngineCommand>();
        let (event_tx, event_rx) = crossbeam_channel::bounded::<EngineEvent>(128);
        let hit_test = SharedHitTest::new();
        let scratch: Arc<dyn ScratchBackend> = config
            .scratch_backend
            .take()
            .unwrap_or_else(|| Arc::new(InMemoryScratchBackend::new()));
        let vram_budget = config.memory_budget.vram_budget_bytes;
        let documents = Arc::new(RwLock::new(DocumentManager::new(
            config.memory_budget,
            scratch,
        )));
        let gpu_pool_stats = Arc::new(RwLock::new(GpuPoolStats::default()));
        let diagnostics = Arc::new(Mutex::new(EngineDiagnostics {
            doc_width: config.doc_width,
            doc_height: config.doc_height,
            gpu_vram_budget_bytes: vram_budget,
            ..Default::default()
        }));
        let running = Arc::new(AtomicBool::new(true));

        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<EngineDiagnostics, String>>(1);

        let wake_thread = Arc::clone(&wake);
        let hit_test_thread = hit_test.clone();
        let docs_thread = Arc::clone(&documents);
        let pool_stats_thread = Arc::clone(&gpu_pool_stats);
        let diag_thread = Arc::clone(&diagnostics);
        let running_thread = Arc::clone(&running);

        let handle = std::thread::Builder::new()
            .name("inkstudio-gpu-engine".to_string())
            .spawn(move || {
                elevate_render_thread_priority();

                let renderer = match GpuRenderer::new_with_vram(
                    target,
                    config.doc_width,
                    config.doc_height,
                    vram_budget,
                ) {
                    Ok(r) => r,
                    Err(err) => {
                        running_thread.store(false, Ordering::SeqCst);
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                let pool_stats = renderer.gpu_pool_stats();
                *pool_stats_thread.write() = pool_stats;

                let initial_diag = EngineDiagnostics {
                    ready: true,
                    adapter_name: renderer.adapter_name().to_string(),
                    backend: "DX12".to_string(),
                    present_mode: renderer.present_mode_label().to_string(),
                    doc_width: config.doc_width,
                    doc_height: config.doc_height,
                    max_frame_latency: 1,
                    composition_mode: renderer.composition_mode_label().to_string(),
                    gpu_vram_used_bytes: pool_stats.used_bytes,
                    gpu_vram_budget_bytes: pool_stats.capacity_bytes,
                    gpu_tiles_resident: pool_stats.slots_used,
                    gpu_tiles_capacity: pool_stats.slots_capacity,
                    ..Default::default()
                };
                if let Ok(mut g) = diag_thread.lock() {
                    *g = initial_diag.clone();
                }
                let _ = event_tx.try_send(EngineEvent::Diagnostics(initial_diag.clone()));
                let _ = init_tx.send(Ok(initial_diag));

                let mut state = EngineThreadState::new(
                    renderer,
                    config,
                    consumers,
                    cmd_rx,
                    event_tx,
                    wake_thread,
                    hit_test_thread,
                    docs_thread,
                    pool_stats_thread,
                    diag_thread,
                    running_thread,
                );
                state.run_loop();
            })
            .map_err(|e| format!("Failed to spawn ink-engine thread: {e}"))?;

        match init_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(_diag)) => Ok((
                Self {
                    cmd_tx,
                    event_rx,
                    wake,
                    hit_test,
                    documents,
                    gpu_pool_stats,
                    diagnostics,
                    running,
                    thread: Mutex::new(Some(handle)),
                },
                producers,
            )),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                running.store(false, Ordering::SeqCst);
                let _ = handle.join();
                Err("Timed out initializing wgpu DX12 engine thread".to_string())
            }
        }
    }

    /// Sends a typed command to the engine thread and immediately wakes it.
    pub fn send_command(&self, cmd: EngineCommand) {
        // Mirror hit-test state synchronously so input hooks observe viewport/occlusion updates
        // immediately without waiting for the render thread to dequeue the command channel.
        match &cmd {
            EngineCommand::SetViewport(vp) => self.hit_test.set_viewport(*vp),
            EngineCommand::SetOccludedRects(rects) => self.hit_test.set_occluded_rects(rects.clone()),
            EngineCommand::SetVisible(vis) => self.hit_test.set_visible(*vis),
            EngineCommand::SetInteractionPolicy(policy) => self.hit_test.set_policy(*policy),
            _ => {}
        }
        let _ = self.cmd_tx.send(cmd);
        self.wake.wake();
    }

    pub fn hit_test(&self) -> SharedHitTest {
        self.hit_test.clone()
    }

    /// Returns a shared thread-safe handle to the multi-tab Rust [`DocumentManager`].
    pub fn documents(&self) -> Arc<RwLock<DocumentManager>> {
        Arc::clone(&self.documents)
    }

    /// Returns the latest L1 GPU VRAM tile atlas telemetry snapshot.
    pub fn gpu_pool_stats(&self) -> GpuPoolStats {
        *self.gpu_pool_stats.read()
    }

    pub fn events(&self) -> &Receiver<EngineEvent> {
        &self.event_rx
    }

    pub fn diagnostics(&self) -> EngineDiagnostics {
        self.diagnostics
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Gracefully stops and joins the engine thread so the `wgpu::Surface` is dropped
    /// strictly BEFORE the host tears down its DirectComposition visual tree.
    pub fn shutdown(&self) {
        self.running.store(false, Ordering::SeqCst);
        let _ = self.cmd_tx.send(EngineCommand::Shutdown);
        self.wake.wake();
        if let Ok(mut guard) = self.thread.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(target_os = "windows")]
fn elevate_render_thread_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

#[cfg(not(target_os = "windows"))]
fn elevate_render_thread_priority() {}

struct EngineThreadState {
    renderer: GpuRenderer,
    consumers: InputConsumers,
    cmd_rx: Receiver<EngineCommand>,
    event_tx: Sender<EngineEvent>,
    wake: Arc<WakeSignal>,
    hit_test: SharedHitTest,
    documents: Arc<RwLock<DocumentManager>>,
    shared_pool_stats: Arc<RwLock<GpuPoolStats>>,
    shared_diag: Arc<Mutex<EngineDiagnostics>>,
    running: Arc<AtomicBool>,

    viewport: ViewportRect,
    visible: bool,
    show_checkerboard: bool,
    matte_color: [f32; 4],
    camera: CameraState,
    cursor_cfg: CursorConfig,
    brush_params: BrushParams,
    policy: InteractionPolicy,

    navigator: NativeCameraNavigator,
    stroke_gen: StrokeDabGenerator,
    pending_dabs: Vec<DabInstance>,
    stroke_accum_dabs: Vec<DabInstance>,
    stroke_accum_eraser: bool,
    merged_samples: Vec<NativeInputSample>,

    cursor_local_phys: Option<(f32, f32)>,
    cursor_over_occluded: bool,
    last_tablet_sample_ms: f64,

    // Throttling & telemetry
    dirty: bool,
    pending_doc_sync: bool,
    pending_camera_emit: bool,
    pending_camera_commit: bool,
    last_camera_emit_ms: f64,
    last_diag_emit_ms: f64,
    last_pointer_stat_ms: f64,
    latest_pointer_doc: Option<(i32, i32)>,
    latest_pointer_pressure: f32,
    pointer_stat_dirty: bool,

    newest_input_timestamp_ms: f64,
    ema_frame_time_ms: f32,
    ema_input_latency_ms: f32,
    fps_window_start_ms: f64,
    fps_window_frames: u32,
    measured_fps: f32,
    total_frames: u64,
    active_stroke_dabs: u64,
    device_lost_recoveries: u32,
}

impl EngineThreadState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        renderer: GpuRenderer,
        config: EngineConfig,
        consumers: InputConsumers,
        cmd_rx: Receiver<EngineCommand>,
        event_tx: Sender<EngineEvent>,
        wake: Arc<WakeSignal>,
        hit_test: SharedHitTest,
        documents: Arc<RwLock<DocumentManager>>,
        shared_pool_stats: Arc<RwLock<GpuPoolStats>>,
        shared_diag: Arc<Mutex<EngineDiagnostics>>,
        running: Arc<AtomicBool>,
    ) -> Self {
        let now = clock::now_ms();
        Self {
            renderer,
            consumers,
            cmd_rx,
            event_tx,
            wake,
            hit_test,
            documents,
            shared_pool_stats,
            shared_diag,
            running,
            viewport: ViewportRect::default(),
            visible: false,
            show_checkerboard: config.show_checkerboard,
            matte_color: config.matte_color,
            camera: CameraState::default(),
            cursor_cfg: CursorConfig::default(),
            brush_params: BrushParams::default(),
            policy: InteractionPolicy::default(),
            navigator: NativeCameraNavigator::default(),
            stroke_gen: StrokeDabGenerator::default(),
            pending_dabs: Vec::with_capacity(256),
            stroke_accum_dabs: Vec::with_capacity(512),
            stroke_accum_eraser: false,
            merged_samples: Vec::with_capacity(128),
            cursor_local_phys: None,
            cursor_over_occluded: false,
            last_tablet_sample_ms: 0.0,
            dirty: false,
            pending_doc_sync: false,
            pending_camera_emit: false,
            pending_camera_commit: false,
            last_camera_emit_ms: 0.0,
            last_diag_emit_ms: now,
            last_pointer_stat_ms: 0.0,
            latest_pointer_doc: None,
            latest_pointer_pressure: 0.0,
            pointer_stat_dirty: false,
            newest_input_timestamp_ms: 0.0,
            ema_frame_time_ms: 0.0,
            ema_input_latency_ms: 0.0,
            fps_window_start_ms: now,
            fps_window_frames: 0,
            measured_fps: 0.0,
            total_frames: 0,
            active_stroke_dabs: 0,
            device_lost_recoveries: 0,
        }
    }

    fn sync_active_document_if_needed(&mut self) {
        if !self.pending_doc_sync {
            return;
        }
        self.pending_doc_sync = false;
        let mut mgr = self.documents.write();
        let scratch = Arc::clone(mgr.scratch_backend());
        if let Some(doc) = mgr.active_document_mut() {
            if let Err(err) = self.renderer.sync_document(doc, Some(scratch.as_ref())) {
                eprintln!("[ink-engine] sync_document failed: {err}");
            }
            *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
            self.dirty = true;
        }
    }

    /// Commits accumulated live GPU brush dabs directly into the active editable layer's
    /// sparse tile store + CoW Undo/Redo stack, then syncs the composited result back to GPU.
    fn commit_active_stroke(&mut self) {
        if self.stroke_accum_dabs.is_empty() {
            return;
        }
        let dabs = std::mem::take(&mut self.stroke_accum_dabs);
        let is_eraser = self.stroke_accum_eraser;

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for d in &dabs {
            let ext = d.radius_doc.max(0.5) + 2.0;
            min_x = min_x.min(d.center_doc[0] - ext);
            min_y = min_y.min(d.center_doc[1] - ext);
            max_x = max_x.max(d.center_doc[0] + ext);
            max_y = max_y.max(d.center_doc[1] + ext);
        }

        let committed_info = {
            let mut mgr = self.documents.write();
            let scratch = Arc::clone(mgr.scratch_backend());
            let Some(doc) = mgr.active_document_mut() else {
                return;
            };
            let doc_w = doc.dimensions.width as i32;
            let doc_h = doc.dimensions.height as i32;
            let x0 = (min_x.floor() as i32).clamp(0, doc_w);
            let y0 = (min_y.floor() as i32).clamp(0, doc_h);
            let x1 = (max_x.ceil() as i32).clamp(0, doc_w);
            let y1 = (max_y.ceil() as i32).clamp(0, doc_h);
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            let rw = (x1 - x0) as u32;
            let rh = (y1 - y0) as u32;
            let rect = RectI32::new(x0, y0, rw, rh);

            let Some(layer_id) = doc.active_layer_id.clone() else {
                return;
            };
            let (is_editable, alpha_locked, mono_thresh) = match doc.layer(&layer_id) {
                Some(l) => (
                    l.meta.layer_type.has_tiles() && !l.meta.locked,
                    l.meta.alpha_locked.unwrap_or(false),
                    l.meta.mono_threshold.unwrap_or(128),
                ),
                None => return,
            };
            if !is_editable {
                // Re-sync GPU texture to clear preview dabs drawn over a locked/non-raster layer
                self.pending_doc_sync = true;
                return;
            }

            let Some(layer) = doc.layer_mut(&layer_id) else {
                return;
            };
            let before_snap = layer.grid.snapshot_all_cow(TileKind::Raster);
            let Ok(mut buf) = layer.grid.read_rgba8_rect(rect, false, Some(scratch.as_ref()))
            else {
                return;
            };

            rasterize_dabs_into_rgba8(&mut buf, x0, y0, rw, rh, &dabs, is_eraser, alpha_locked);
            if layer
                .grid
                .write_rgba8_rect(&buf, rect, mono_thresh, Some(scratch.as_ref()))
                .is_err()
            {
                return;
            }

            let deltas = layer
                .grid
                .diff_from_full_snapshot(&layer_id, TileKind::Raster, &before_snap);
            if deltas.is_empty() {
                self.pending_doc_sync = true;
                return;
            }

            let (action_type, label) = if is_eraser {
                ("erase", "Erase")
            } else {
                ("brush", "Brush Stroke")
            };
            let entry_id = doc.record_stroke_deltas(
                &layer_id,
                action_type,
                label,
                deltas,
                Some("local".to_string()),
                None,
            );

            let thumb = doc
                .generate_layer_thumbnail_data_url(&layer_id, 64, 64, Some(scratch.as_ref()))
                .ok();
            if let Some(ref url) = thumb {
                if let Some(l) = doc.layer_mut(&layer_id) {
                    l.meta.thumbnail_url = Some(url.clone());
                }
            }

            let doc_id = doc.id.clone();
            let hist_snap = doc.history.snapshot();

            // Sync straight into DX12 texture & L1 tile pool
            if let Err(err) = self.renderer.sync_document(doc, Some(scratch.as_ref())) {
                eprintln!("[ink-engine] post-stroke sync_document failed: {err}");
            }
            *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
            self.dirty = true;

            // Enforce RAM budget opportunistically after stroke commits
            let _ = mgr.enforce_memory_budget();

            Some((doc_id, layer_id, entry_id, hist_snap, thumb))
        };

        if let Some((doc_id, layer_id, entry_id, history, thumb)) = committed_info {
            if let Some(eid) = entry_id {
                let _ = self.event_tx.try_send(EngineEvent::StrokeCommitted {
                    doc_id: doc_id.clone(),
                    layer_id: layer_id.clone(),
                    entry_id: eid,
                });
            }
            let _ = self.event_tx.try_send(EngineEvent::HistoryChanged {
                doc_id: doc_id.clone(),
                history,
            });
            if thumb.is_some() {
                let _ = self.event_tx.try_send(EngineEvent::ThumbnailsUpdated {
                    doc_id,
                    updates: vec![ThumbnailUpdate {
                        layer_id,
                        thumbnail_url: thumb,
                        mask_thumbnail_url: None,
                    }],
                });
            }
        }
    }

    fn run_loop(&mut self) {
        while self.running.load(Ordering::Relaxed) {
            if !self.drain_commands() {
                break;
            }
            self.sync_active_document_if_needed();
            self.drain_tablet_rings();
            self.drain_nav_ring();
            self.sync_active_document_if_needed();

            let now = clock::now_ms();

            if self.dirty && self.visible && self.viewport.width_px > 0 && self.viewport.height_px > 0
            {
                self.render_and_present(now);
            } else if !self.pending_dabs.is_empty() {
                // Avoid unbounded dab growth if minimized/hidden
                self.pending_dabs.clear();
            }

            self.flush_throttled_events(clock::now_ms());

            // Sleep immediately when idle (0% GPU/CPU usage); wake instantly on any input or command.
            if !self.dirty && !self.pending_camera_emit && !self.pending_camera_commit {
                self.wake.wait_timeout(Duration::from_millis(50));
            } else if !self.dirty {
                // Pending throttled camera sync commit: wake shortly to flush
                self.wake.wait_timeout(Duration::from_millis(8));
            }
        }
        self.running.store(false, Ordering::SeqCst);
    }

    fn drain_commands(&mut self) -> bool {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                EngineCommand::SetViewport(vp) => {
                    if self.viewport != vp {
                        self.viewport = vp;
                        self.dirty = true;
                    }
                }
                EngineCommand::SetOccludedRects(_) => {
                    // Already updated in SharedHitTest synchronously; re-evaluate hover cursor occlusion
                    if let Some((lx, ly)) = self.cursor_local_phys {
                        let px = lx + self.viewport.x_px as f32;
                        let py = ly + self.viewport.y_px as f32;
                        let occluded = !self.hit_test.is_unoccluded_canvas_point(px, py);
                        if occluded != self.cursor_over_occluded {
                            self.cursor_over_occluded = occluded;
                            self.dirty = true;
                        }
                    }
                }
                EngineCommand::SetDocumentSize {
                    width,
                    height,
                    show_checkerboard,
                } => {
                    self.show_checkerboard = show_checkerboard;
                    let has_active_doc = self.documents.read().active_document().is_some();
                    if has_active_doc {
                        self.pending_doc_sync = true;
                    } else {
                        self.renderer.set_document_size(width, height);
                    }
                    self.stroke_gen.reset();
                    self.pending_dabs.clear();
                    self.stroke_accum_dabs.clear();
                    self.active_stroke_dabs = 0;
                    self.dirty = true;
                }
                EngineCommand::SetShowCheckerboard(show) => {
                    if self.show_checkerboard != show {
                        self.show_checkerboard = show;
                        self.dirty = true;
                    }
                }
                EngineCommand::SetMatteColor(color) => {
                    if self.matte_color != color {
                        self.matte_color = color;
                        self.dirty = true;
                    }
                }
                EngineCommand::SetCamera(cam) => {
                    let sanitized = CameraState {
                        zoom: clamp_zoom(cam.zoom),
                        ..cam
                    };
                    if self.camera != sanitized {
                        self.camera = sanitized;
                        self.dirty = true;
                    }
                }
                EngineCommand::SetCursorConfig(cfg) => {
                    if self.cursor_cfg != cfg {
                        self.cursor_cfg = cfg;
                        self.dirty = true;
                    }
                }
                EngineCommand::SetBrushParams(params) => {
                    self.brush_params = params;
                }
                EngineCommand::SetInteractionPolicy(policy) => {
                    let tool_changed = self.policy.active_tool != policy.active_tool;
                    self.policy = policy;
                    if (!policy.native_stroke_enabled
                        || !policy.active_tool.is_native_stroke_tool()
                        || policy.modal_open)
                        && self.stroke_gen.is_active()
                    {
                        self.stroke_gen.end();
                    }
                    if tool_changed || policy.modal_open {
                        self.dirty = true;
                    }
                }
                EngineCommand::SetVisible(vis) => {
                    if self.visible != vis {
                        self.visible = vis;
                        if !vis {
                            self.stroke_gen.end();
                            self.navigator.cancel();
                            self.cursor_local_phys = None;
                        } else {
                            self.dirty = true;
                        }
                    }
                }
                EngineCommand::ClearCanvas => {
                    self.stroke_gen.reset();
                    self.pending_dabs.clear();
                    self.stroke_accum_dabs.clear();
                    self.active_stroke_dabs = 0;
                    let cleared_doc = {
                        let mut mgr = self.documents.write();
                        if let Some(doc) = mgr.active_document_mut() {
                            if let Some(aid) = doc.active_layer_id.clone() {
                                let _ = doc.clear_layer(&aid, true);
                            }
                            true
                        } else {
                            false
                        }
                    };
                    if cleared_doc {
                        self.pending_doc_sync = true;
                    } else {
                        self.renderer.clear_canvas();
                    }
                    self.dirty = true;
                }
                EngineCommand::SyncActiveDocument => {
                    self.pending_doc_sync = true;
                    self.dirty = true;
                }
                EngineCommand::SetVramBudget(budget_bytes) => {
                    self.renderer.set_vram_budget(budget_bytes);
                    *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                    self.pending_doc_sync = true;
                }
                EngineCommand::FlushGpuPool => {
                    self.renderer.flush_gpu_pool();
                    *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                }
                EngineCommand::NotifySurfaceInvalidated => {
                    self.renderer.force_reconfigure();
                    self.dirty = true;
                }
                EngineCommand::Shutdown => {
                    return false;
                }
            }
        }
        true
    }

    fn drain_tablet_rings(&mut self) {
        self.merged_samples.clear();
        while let Ok(s) = self.consumers.wintab.pop() {
            self.merged_samples.push(s);
        }
        while let Ok(s) = self.consumers.winink.pop() {
            self.merged_samples.push(s);
        }
        if self.merged_samples.is_empty() {
            return;
        }
        if self.merged_samples.len() > 1 {
            self.merged_samples.sort_by(|a, b| {
                a.timestamp_ms
                    .partial_cmp(&b.timestamp_ms)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }

        let samples = std::mem::take(&mut self.merged_samples);
        for sample in &samples {
            self.process_tablet_sample(*sample);
        }
        self.merged_samples = samples;
    }

    fn process_tablet_sample(&mut self, sample: NativeInputSample) {
        self.last_tablet_sample_ms = sample.timestamp_ms;
        if sample.timestamp_ms > self.newest_input_timestamp_ms {
            self.newest_input_timestamp_ms = sample.timestamp_ms;
        }

        if sample.phase == 4 {
            // Stylus left proximity
            if self.stroke_gen.is_active() {
                self.stroke_gen.end();
            }
            if self.cursor_local_phys.is_some() {
                self.cursor_local_phys = None;
                self.dirty = true;
            }
            self.latest_pointer_doc = None;
            self.latest_pointer_pressure = 0.0;
            self.pointer_stat_dirty = true;
            return;
        }

        let in_unoccluded = self
            .hit_test
            .is_unoccluded_canvas_point(sample.phys_x, sample.phys_y);

        // Update native GPU brush cursor ring position from live physical coordinates
        if self.viewport.contains_phys(sample.phys_x, sample.phys_y) {
            let local_phys = self.viewport.phys_to_local_phys(sample.phys_x, sample.phys_y);
            self.cursor_local_phys = Some(local_phys);
            self.cursor_over_occluded = !in_unoccluded;
            self.dirty = true;
        } else if self.cursor_local_phys.is_some() {
            self.cursor_local_phys = None;
            self.dirty = true;
        }

        let (local_css_x, local_css_y) =
            self.viewport.phys_to_local_css(sample.phys_x, sample.phys_y);
        let (doc_w, doc_h) = self.renderer.doc_size();
        let (doc_x, doc_y) = viewport_css_to_doc(
            local_css_x,
            local_css_y,
            doc_w as f32,
            doc_h as f32,
            &self.camera,
        );

        self.latest_pointer_doc = Some((doc_x.round() as i32, doc_y.round() as i32));
        self.latest_pointer_pressure = sample.pressure;
        self.pointer_stat_dirty = true;

        // Do not paint while a native camera navigation drag is active
        if self.navigator.is_active() {
            if self.stroke_gen.is_active() {
                self.stroke_gen.end();
            }
            return;
        }

        match sample.phase {
            1 => {
                // Pen down: only start native GPU stroke if unoccluded + native stroke tool active
                if self
                    .hit_test
                    .should_capture_native_stroke(sample.phys_x, sample.phys_y)
                {
                    let inverted_eraser = (sample.buttons & 8) != 0;
                    self.active_stroke_dabs = 0;
                    self.stroke_accum_dabs.clear();
                    let before = self.pending_dabs.len();
                    self.stroke_gen.begin(
                        doc_x,
                        doc_y,
                        sample.pressure,
                        inverted_eraser,
                        &self.brush_params,
                        &mut self.pending_dabs,
                    );
                    self.stroke_accum_eraser = self.stroke_gen.stroke_is_eraser();
                    self.stroke_accum_dabs
                        .extend_from_slice(&self.pending_dabs[before..]);
                    self.active_stroke_dabs += (self.pending_dabs.len() - before) as u64;
                    self.dirty = true;
                }
            }
            2 => {
                // Pen drag: continue active stroke even if pen moves past canvas edges (CSP-style)
                if self.stroke_gen.is_active() {
                    let before = self.pending_dabs.len();
                    self.stroke_gen.push_move(
                        doc_x,
                        doc_y,
                        sample.pressure,
                        &self.brush_params,
                        &mut self.pending_dabs,
                    );
                    self.stroke_accum_dabs
                        .extend_from_slice(&self.pending_dabs[before..]);
                    self.active_stroke_dabs += (self.pending_dabs.len() - before) as u64;
                    self.dirty = true;
                }
            }
            3 if self.stroke_gen.is_active() => {
                // Pen up: commit stroke into active layer SparseLayerGrid + CoW Undo/Redo
                self.stroke_gen.end();
                self.commit_active_stroke();
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn drain_nav_ring(&mut self) {
        while let Ok(evt) = self.consumers.nav.pop() {
            match evt {
                NativeNavEvent::Hover {
                    phys_x,
                    phys_y,
                    timestamp_ms,
                } => {
                    // Defer cursor updates to active stylus packets if a stylus was just active (< 120ms)
                    if timestamp_ms - self.last_tablet_sample_ms < 120.0 {
                        continue;
                    }
                    if timestamp_ms > self.newest_input_timestamp_ms {
                        self.newest_input_timestamp_ms = timestamp_ms;
                    }
                    let in_vp = self.viewport.contains_phys(phys_x, phys_y);
                    let in_unoccluded = self.hit_test.is_unoccluded_canvas_point(phys_x, phys_y);
                    if in_vp {
                        let local_phys = self.viewport.phys_to_local_phys(phys_x, phys_y);
                        self.cursor_local_phys = Some(local_phys);
                        self.cursor_over_occluded = !in_unoccluded;
                        let (lx, ly) = self.viewport.phys_to_local_css(phys_x, phys_y);
                        let (doc_w, doc_h) = self.renderer.doc_size();
                        let (dx, dy) =
                            viewport_css_to_doc(lx, ly, doc_w as f32, doc_h as f32, &self.camera);
                        self.latest_pointer_doc = Some((dx.round() as i32, dy.round() as i32));
                        self.latest_pointer_pressure = 0.0;
                        self.pointer_stat_dirty = true;
                        self.dirty = true;
                    } else if self.cursor_local_phys.is_some() {
                        self.cursor_local_phys = None;
                        self.latest_pointer_doc = None;
                        self.pointer_stat_dirty = true;
                        self.dirty = true;
                    }
                }
                NativeNavEvent::HoverLeave => {
                    if self.cursor_local_phys.is_some() {
                        self.cursor_local_phys = None;
                        self.latest_pointer_doc = None;
                        self.pointer_stat_dirty = true;
                        self.dirty = true;
                    }
                }
                NativeNavEvent::GestureStart {
                    gesture,
                    phys_x,
                    phys_y,
                    timestamp_ms,
                } => {
                    if timestamp_ms > self.newest_input_timestamp_ms {
                        self.newest_input_timestamp_ms = timestamp_ms;
                    }
                    if self.stroke_gen.is_active() {
                        self.stroke_gen.end();
                    }
                    let (lx, ly) = self.viewport.phys_to_local_css(phys_x, phys_y);
                    self.navigator.begin(
                        gesture,
                        lx,
                        ly,
                        self.viewport.css_width(),
                        self.viewport.css_height(),
                        &self.camera,
                    );
                    self.dirty = true;
                }
                NativeNavEvent::GestureMove {
                    phys_x,
                    phys_y,
                    snap_15_deg,
                    timestamp_ms,
                } => {
                    if timestamp_ms > self.newest_input_timestamp_ms {
                        self.newest_input_timestamp_ms = timestamp_ms;
                    }
                    let (lx, ly) = self.viewport.phys_to_local_css(phys_x, phys_y);
                    if self.navigator.update(
                        lx,
                        ly,
                        snap_15_deg,
                        self.policy.is_webtoon_mode,
                        &mut self.camera,
                    ) {
                        self.dirty = true;
                        self.pending_camera_emit = true;
                    }
                }
                NativeNavEvent::GestureEnd { timestamp_ms } => {
                    if timestamp_ms > self.newest_input_timestamp_ms {
                        self.newest_input_timestamp_ms = timestamp_ms;
                    }
                    if self.navigator.end() {
                        self.pending_camera_emit = true;
                        self.pending_camera_commit = true;
                        self.dirty = true;
                    }
                }
                NativeNavEvent::Wheel {
                    phys_x,
                    phys_y,
                    delta_x,
                    delta_y,
                    ctrl_held,
                    shift_held,
                    timestamp_ms,
                } => {
                    if timestamp_ms > self.newest_input_timestamp_ms {
                        self.newest_input_timestamp_ms = timestamp_ms;
                    }
                    let (lx, ly) = self.viewport.phys_to_local_css(phys_x, phys_y);
                    let changed = if (self.policy.wheel_mode == WheelNavMode::Scroll
                        || self.policy.is_webtoon_mode)
                        && !ctrl_held
                    {
                        NativeCameraNavigator::apply_wheel_scroll(
                            delta_x,
                            delta_y,
                            shift_held,
                            self.policy.is_webtoon_mode,
                            &mut self.camera,
                        )
                    } else {
                        NativeCameraNavigator::apply_wheel_zoom(lx, ly, delta_y, &mut self.camera)
                    };
                    if changed {
                        self.dirty = true;
                        self.pending_camera_emit = true;
                        self.pending_camera_commit = true;
                    }
                }
                NativeNavEvent::MouseDraw {
                    phys_x,
                    phys_y,
                    phase,
                    timestamp_ms,
                } => {
                    // Suppress synthetic WinTab mouse messages while stylus was just active
                    if timestamp_ms - self.last_tablet_sample_ms < 250.0 {
                        continue;
                    }
                    self.process_tablet_sample(NativeInputSample {
                        phys_x,
                        phys_y,
                        pressure: if phase == 3 { 0.0 } else { 0.75 },
                        tilt_x: 0.0,
                        tilt_y: 0.0,
                        twist: 0.0,
                        timestamp_ms,
                        buttons: if phase == 3 { 0 } else { 1 },
                        phase,
                        backend: 3,
                    });
                }
            }
        }
    }

    fn render_and_present(&mut self, frame_start_ms: f64) {
        let cursor_suppressed =
            self.cursor_over_occluded || self.navigator.is_active() || self.policy.modal_open;
        let dabs_are_eraser = self.stroke_gen.stroke_is_eraser();

        let outcome = self.renderer.render_frame(
            &self.viewport,
            &self.camera,
            self.show_checkerboard,
            self.matte_color,
            &self.pending_dabs,
            dabs_are_eraser,
            &self.cursor_cfg,
            self.cursor_local_phys,
            cursor_suppressed,
        );

        match outcome {
            RenderOutcome::Presented => {
                self.pending_dabs.clear();
                self.dirty = false;

                let after_ms = clock::now_ms();
                let frame_ms = (after_ms - frame_start_ms).max(0.01) as f32;
                self.ema_frame_time_ms = if self.ema_frame_time_ms <= 0.001 {
                    frame_ms
                } else {
                    self.ema_frame_time_ms * 0.8 + frame_ms * 0.2
                };

                if self.newest_input_timestamp_ms > 0.0 {
                    let lat = (after_ms - self.newest_input_timestamp_ms) as f32;
                    if (0.0..500.0).contains(&lat) {
                        self.ema_input_latency_ms = if self.ema_input_latency_ms <= 0.001 {
                            lat
                        } else {
                            self.ema_input_latency_ms * 0.75 + lat * 0.25
                        };
                    }
                    self.newest_input_timestamp_ms = 0.0;
                }

                self.total_frames = self.total_frames.saturating_add(1);
                self.fps_window_frames = self.fps_window_frames.saturating_add(1);
                let window_elapsed = after_ms - self.fps_window_start_ms;
                if window_elapsed >= 250.0 {
                    self.measured_fps =
                        (self.fps_window_frames as f64 / (window_elapsed / 1000.0)) as f32;
                    self.fps_window_frames = 0;
                    self.fps_window_start_ms = after_ms;
                }
            }
            RenderOutcome::Skipped => {
                // Window occluded or minimized — keep pending dabs if any or yield briefly
                self.dirty = false;
            }
            RenderOutcome::NeedsReconfigure => {
                self.renderer.force_reconfigure();
                // Keep dirty=true so next loop iteration renders immediately
            }
            RenderOutcome::DeviceLost => {
                self.recover_from_device_lost();
            }
        }
    }

    fn recover_from_device_lost(&mut self) {
        let (doc_w, doc_h) = self.renderer.doc_size();
        let vram_budget = self.renderer.vram_budget_bytes();
        let target = self.renderer.surface_target_for_recovery();
        match GpuRenderer::new_with_vram(target, doc_w, doc_h, vram_budget) {
            Ok(mut fresh) => {
                if self.viewport.width_px > 0 && self.viewport.height_px > 0 {
                    fresh.resize_surface(self.viewport.width_px, self.viewport.height_px);
                }
                self.renderer = fresh;
                *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                self.device_lost_recoveries = self.device_lost_recoveries.saturating_add(1);
                // Re-upload full document state from Rust CPU/LZ4/Scratch truth after TDR
                self.pending_doc_sync = true;
                self.dirty = true;
            }
            Err(_) => {
                // Back off briefly if GPU driver is still resetting (TDR)
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    fn flush_throttled_events(&mut self, now_ms: f64) {
        // 1. Throttled camera sync (~60 Hz during active pan/zoom/rotate, immediate on commit)
        if self.pending_camera_emit
            && (self.pending_camera_commit || now_ms - self.last_camera_emit_ms >= 16.0)
        {
            let commit = self.pending_camera_commit;
            self.pending_camera_emit = false;
            self.pending_camera_commit = false;
            self.last_camera_emit_ms = now_ms;
            let _ = self.event_tx.try_send(EngineEvent::CameraChanged {
                camera: self.camera,
                commit,
            });
        }

        // 2. Throttled StatusBar pointer coordinate/pressure (~30 Hz)
        if self.pointer_stat_dirty && now_ms - self.last_pointer_stat_ms >= 33.0 {
            self.pointer_stat_dirty = false;
            self.last_pointer_stat_ms = now_ms;
            let (doc_x, doc_y) = match self.latest_pointer_doc {
                Some((x, y)) => (Some(x), Some(y)),
                None => (None, None),
            };
            let _ = self.event_tx.try_send(EngineEvent::PointerStat {
                doc_x,
                doc_y,
                pressure: self.latest_pointer_pressure,
            });
        }

        // 3. Throttled GPU diagnostics (~4 Hz)
        if now_ms - self.last_diag_emit_ms >= 250.0 {
            self.last_diag_emit_ms = now_ms;
            // Decay displayed FPS to 0 if no frames rendered in the last 600ms (idle wake-on-input)
            let fps = if now_ms - self.fps_window_start_ms > 600.0 && self.fps_window_frames == 0 {
                0.0
            } else {
                self.measured_fps
            };
            let (sw, sh) = self.renderer.swapchain_size();
            let (dw, dh) = self.renderer.doc_size();
            let pool_stats = self.renderer.gpu_pool_stats();
            *self.shared_pool_stats.write() = pool_stats;
            let diag = EngineDiagnostics {
                ready: true,
                adapter_name: self.renderer.adapter_name().to_string(),
                backend: "DX12".to_string(),
                present_mode: self.renderer.present_mode_label().to_string(),
                fps,
                frame_time_ms: self.ema_frame_time_ms,
                input_to_present_ms: self.ema_input_latency_ms,
                swapchain_width: sw,
                swapchain_height: sh,
                doc_width: dw,
                doc_height: dh,
                active_stroke_dabs: self.active_stroke_dabs,
                total_frames_rendered: self.total_frames,
                device_lost_recoveries: self.device_lost_recoveries,
                max_frame_latency: 1,
                composition_mode: self.renderer.composition_mode_label().to_string(),
                gpu_vram_used_bytes: pool_stats.used_bytes,
                gpu_vram_budget_bytes: pool_stats.capacity_bytes,
                gpu_tiles_resident: pool_stats.slots_used,
                gpu_tiles_capacity: pool_stats.slots_capacity,
            };
            if let Ok(mut g) = self.shared_diag.lock() {
                *g = diag.clone();
            }
            let _ = self.event_tx.try_send(EngineEvent::Diagnostics(diag));
        }
    }
}

/// CPU fallback rasterizer matching `DAB_SHADER_WGSL` so Phase 2 native DX12 strokes commit
/// cleanly onto the active layer's `SparseLayerGrid` + CoW Undo/Redo history without baking
/// underlying layers into the active layer.
#[allow(clippy::too_many_arguments)]
fn rasterize_dabs_into_rgba8(
    buf: &mut [u8],
    rect_x: i32,
    rect_y: i32,
    rect_w: u32,
    rect_h: u32,
    dabs: &[DabInstance],
    is_eraser: bool,
    alpha_locked: bool,
) {
    let rw = rect_w as i32;
    let rh = rect_h as i32;
    for d in dabs {
        let r = d.radius_doc.max(0.35);
        let h = d.hardness.clamp(0.0, 1.0);
        let inner_r = r * h * 0.96;
        let aa_edge = (r - inner_r).max(0.75);
        let edge0 = (r - aa_edge).max(0.0);
        let edge1 = r + 0.5;
        let span = (edge1 - edge0).max(1e-5);

        let cx = d.center_doc[0];
        let cy = d.center_doc[1];
        let sr = d.color_rgba[0].clamp(0.0, 1.0);
        let sg = d.color_rgba[1].clamp(0.0, 1.0);
        let sb = d.color_rgba[2].clamp(0.0, 1.0);
        let sa_base = d.color_rgba[3].clamp(0.0, 1.0);

        let min_px = ((cx - r - 1.0).floor() as i32 - rect_x).clamp(0, rw);
        let max_px = ((cx + r + 1.5).ceil() as i32 - rect_x).clamp(0, rw);
        let min_py = ((cy - r - 1.0).floor() as i32 - rect_y).clamp(0, rh);
        let max_py = ((cy + r + 1.5).ceil() as i32 - rect_y).clamp(0, rh);

        for ly in min_py..max_py {
            let dy = (rect_y + ly) as f32 + 0.5 - cy;
            let row_off = (ly as usize) * (rect_w as usize);
            for lx in min_px..max_px {
                let dx = (rect_x + lx) as f32 + 0.5 - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist > r + 1.0 {
                    continue;
                }
                let t = ((dist - edge0) / span).clamp(0.0, 1.0);
                let falloff = 1.0 - (t * t * (3.0 - 2.0 * t));
                let sa = (sa_base * falloff).clamp(0.0, 1.0);
                if sa < 0.002 {
                    continue;
                }
                let idx = (row_off + lx as usize) * 4;
                if is_eraser {
                    if alpha_locked {
                        continue;
                    }
                    let da = buf[idx + 3] as f32 / 255.0;
                    let na = (da * (1.0 - sa)).clamp(0.0, 1.0);
                    buf[idx + 3] = (na * 255.0 + 0.5) as u8;
                    if buf[idx + 3] == 0 {
                        buf[idx] = 0;
                        buf[idx + 1] = 0;
                        buf[idx + 2] = 0;
                    }
                } else {
                    let da = buf[idx + 3] as f32 / 255.0;
                    if alpha_locked && da <= 0.001 {
                        continue;
                    }
                    let dr = buf[idx] as f32 / 255.0;
                    let dg = buf[idx + 1] as f32 / 255.0;
                    let db = buf[idx + 2] as f32 / 255.0;
                    if alpha_locked {
                        let out_r = sr * sa + dr * (1.0 - sa);
                        let out_g = sg * sa + dg * (1.0 - sa);
                        let out_b = sb * sa + db * (1.0 - sa);
                        buf[idx] = (out_r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        buf[idx + 1] = (out_g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        buf[idx + 2] = (out_b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    } else {
                        let out_a = sa + da * (1.0 - sa);
                        if out_a <= 1e-5 {
                            continue;
                        }
                        let inv = 1.0 / out_a;
                        let out_r = (sr * sa + dr * da * (1.0 - sa)) * inv;
                        let out_g = (sg * sa + dg * da * (1.0 - sa)) * inv;
                        let out_b = (sb * sa + db * da * (1.0 - sa)) * inv;
                        buf[idx] = (out_r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        buf[idx + 1] = (out_g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        buf[idx + 2] = (out_b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        buf[idx + 3] = (out_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    }
}
