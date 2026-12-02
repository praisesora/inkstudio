//! Dedicated high-priority engine/render thread with wake-on-input scheduling,
//! zero-IPC ring buffer ingestion, native camera navigation, Phase 4 native stroke &
//! GPU instanced brush engine, sub-millisecond tile commits, and throttled event emission.

use crate::brush::{GpuBrushDab, NativeBrushConfig, RibbonRepeatMode, StrokeDabEmitter};
use crate::camera::{clamp_zoom, viewport_css_to_doc, NativeCameraNavigator};
use crate::clock;
use crate::compositor::{CompositorDisplayConfig, DocBounds, FlattenOptions};
use crate::document::{DocumentManager, ExpressionColor};
use crate::gpu::{GpuRenderer, RenderOutcome};
use crate::hit_test::SharedHitTest;
use crate::memory::{
    GpuPoolStats, InMemoryScratchBackend, MemoryBudgetConfig, ScratchBackend,
};
use crate::natural_paint::{BristleRibbonSimulator, RibbonMeshBuilder, RibbonVertex};
use crate::ring::{create_input_rings, InputConsumers, InputProducers, WakeSignal};
use crate::stroke::{
    polyline_to_bezier_segments, CommittedStrokePoint, CompiledCurveLut, CubicBezierSegment,
    DabInstance, GlobalPressureCurve, NativeStrokePipeline, PerspectiveRulerConfig,
    StraightRulerConfig, StrokeDabGenerator, StrokePipelineConfig, StrokePoint,
};
use crate::tiles::{RectI32, SparseLayerGrid, TileCoord, TileData, TileFormat, TileKind, TILE_SIZE};
use crate::types::{
    BrushParams, CameraState, CursorConfig, EngineCommand, EngineDiagnostics, EngineEvent,
    InteractionPolicy, NativeInputSample, NativeNavEvent, SurfaceTarget, ThumbnailUpdate,
    ViewportRect, WheelNavMode,
};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::RwLock;
use std::collections::HashMap;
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
    retouch_session: Arc<Mutex<crate::tools::RetouchSession>>,
    gpu_pool_stats: Arc<RwLock<GpuPoolStats>>,
    diagnostics: Arc<Mutex<EngineDiagnostics>>,
    running: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl EngineHandle {
    /// Spawns the dedicated DX12 engine thread and returns `(EngineHandle, InputProducers)`.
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

        match init_rx.recv_timeout(Duration::from_secs(30)) {
            Ok(Ok(_diag)) => Ok((
                Self {
                    cmd_tx,
                    event_rx,
                    wake,
                    hit_test,
                    documents,
                    retouch_session: Arc::new(Mutex::new(crate::tools::RetouchSession::default())),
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

    /// Returns the shared interactive Retouch session handle.
    pub fn retouch_session(&self) -> Arc<Mutex<crate::tools::RetouchSession>> {
        Arc::clone(&self.retouch_session)
    }

    // --- Phase 6 Synchronous GPU Command Helpers ---

    pub fn liquify_begin(
        &self,
        multi_layer: bool,
        layer_ids: Option<Vec<String>>,
    ) -> Result<Vec<String>, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::LiquifyBegin {
            multi_layer,
            layer_ids,
            reply: tx,
        });
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|_| "Timed out waiting for LiquifyBegin".to_string())?
    }

    pub fn liquify_step(
        &self,
        step: crate::tools::LiquifyStepParams,
    ) -> Result<RectI32, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::LiquifyStep { step, reply: tx });
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|_| "Timed out waiting for LiquifyStep".to_string())?
    }

    pub fn liquify_commit(&self) -> Result<(Vec<String>, RectI32), String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::LiquifyCommit { reply: tx });
        rx.recv_timeout(Duration::from_secs(20))
            .map_err(|_| "Timed out waiting for LiquifyCommit".to_string())?
    }

    pub fn transform_begin(
        &self,
        mode: crate::tools::TransformMode,
        layer_ids: Option<Vec<String>>,
    ) -> Result<crate::tools::TransformSessionSnapshot, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::TransformBegin {
            mode,
            layer_ids,
            reply: tx,
        });
        rx.recv_timeout(Duration::from_secs(15))
            .map_err(|_| "Timed out waiting for TransformBegin".to_string())?
    }

    pub fn transform_update(
        &self,
        payload: crate::tools::TransformUpdatePayload,
    ) -> Result<crate::tools::TransformSessionSnapshot, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::TransformUpdate { payload, reply: tx });
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|_| "Timed out waiting for TransformUpdate".to_string())?
    }

    pub fn transform_switch_mode(
        &self,
        next_mode: crate::tools::TransformMode,
    ) -> Result<crate::tools::TransformSessionSnapshot, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::TransformSwitchMode {
            next_mode,
            reply: tx,
        });
        rx.recv_timeout(Duration::from_secs(15))
            .map_err(|_| "Timed out waiting for TransformSwitchMode".to_string())?
    }

    pub fn transform_commit(&self) -> Result<crate::tools::TransformCommitResult, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::TransformCommit { reply: tx });
        rx.recv_timeout(Duration::from_secs(20))
            .map_err(|_| "Timed out waiting for TransformCommit".to_string())?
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

    /// Executes headless document-space GPU flattening directly on the running DX12 render
    /// thread using the warm L1 `GpuTilePool` and returns `(width, height, straight_rgba8)`.
    pub fn render_document_flattened(
        &self,
        doc_id: Option<String>,
        options: FlattenOptions,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        if !self.is_running() {
            return Err("Native DX12 engine is not running".to_string());
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::RenderDocumentFlattened {
            doc_id,
            options,
            reply: tx,
        });
        rx.recv_timeout(Duration::from_secs(30))
            .map_err(|_| "Timed out waiting for GPU document flatten".to_string())?
    }

    /// Executes a GPU-accurate single-layer thumbnail render on the running DX12 render thread.
    pub fn render_layer_thumbnail_gpu(
        &self,
        doc_id: Option<String>,
        layer_id: String,
        max_dim: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        if !self.is_running() {
            return Err("Native DX12 engine is not running".to_string());
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::RenderLayerThumbnail {
            doc_id,
            layer_id,
            max_dim,
            reply: tx,
        });
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|_| "Timed out waiting for GPU layer thumbnail".to_string())?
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

/// Active Phase 4 GPU stroke session state owned strictly by the engine thread.
enum ActiveStrokeKind {
    /// Phase 4 instanced stamp / dual-brush / spray / wet-edge / binary ink / eraser.
    Stamp,
    /// Phase 5 continuous UV-mapped ribbon mesh (primary and optional dual-brush ribbon).
    Ribbon {
        primary: RibbonMeshBuilder,
        secondary: Option<RibbonMeshBuilder>,
        secondary_cfg: Option<Box<NativeBrushConfig>>,
        primary_verts: Vec<RibbonVertex>,
        secondary_verts: Vec<RibbonVertex>,
    },
    /// Phase 5 GPU compute multi-bristle natural paint + impasto R16Float heightfield.
    NaturalPaint {
        simulator: BristleRibbonSimulator,
        before_impasto_tiles: HashMap<TileCoord, Option<Arc<TileData>>>,
    },
    /// Phase 5 GPU compute 16×16 SpatialTipMixer color-mixing stamp engine.
    ColorMixingStamp,
}

struct ActiveGpuStroke {
    doc_id: String,
    layer_id: String,
    stroke_seed: u64,
    brush: NativeBrushConfig,
    mono_layer: bool,
    is_mask_stroke: bool,
    is_selection_stroke: bool,
    is_selection_erase: bool,
    kind: ActiveStrokeKind,
    primary_tip_metrics: (usize, f32),
    secondary_tip_metrics: Option<(usize, f32)>,
    primary_emitter: StrokeDabEmitter,
    secondary_emitter: Option<StrokeDabEmitter>,
    /// Lazy Copy-on-Write tile snapshots captured BEFORE the first dab touches `(tx, ty)`.
    before_tiles: HashMap<TileCoord, Option<Arc<TileData>>>,
    /// Lazy Copy-on-Write mask tile snapshots when `is_mask_stroke == true`.
    before_mask_tiles: HashMap<TileCoord, Option<Arc<TileData>>>,
}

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
    display_config: CompositorDisplayConfig,
    camera: CameraState,
    cursor_cfg: CursorConfig,
    brush_params: BrushParams,
    full_brush: NativeBrushConfig,
    mask_mode: bool,
    brush_pressure_lut: Option<CompiledCurveLut>,
    global_pressure_curve: GlobalPressureCurve,
    global_pressure_lut: Option<CompiledCurveLut>,
    straight_ruler: Option<StraightRulerConfig>,
    perspective_ruler: Option<PerspectiveRulerConfig>,
    policy: InteractionPolicy,

    navigator: NativeCameraNavigator,

    // Phase 4 full native stroke & GPU brush state
    stroke_pipeline: NativeStrokePipeline,
    active_gpu_stroke: Option<ActiveGpuStroke>,
    frame_dirty_doc_bounds: Option<DocBounds>,
    last_stroke_end_point: Option<StrokePoint>,
    stroke_id_counter: u64,

    // Legacy fallback for document-less Phase 1 PoC harness only
    legacy_stroke_gen: StrokeDabGenerator,
    legacy_pending_dabs: Vec<DabInstance>,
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
        let default_params = BrushParams::default();
        let full_brush = NativeBrushConfig::from_basic_params(&default_params);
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
            display_config: CompositorDisplayConfig {
                show_checkerboard: config.show_checkerboard,
                matte_color: config.matte_color,
                ..Default::default()
            },
            camera: CameraState::default(),
            cursor_cfg: CursorConfig::default(),
            brush_params: default_params,
            full_brush,
            mask_mode: false,
            brush_pressure_lut: None,
            global_pressure_curve: GlobalPressureCurve::default(),
            global_pressure_lut: None,
            straight_ruler: None,
            perspective_ruler: None,
            policy: InteractionPolicy::default(),
            navigator: NativeCameraNavigator::default(),
            stroke_pipeline: NativeStrokePipeline::new(),
            active_gpu_stroke: None,
            frame_dirty_doc_bounds: None,
            last_stroke_end_point: None,
            stroke_id_counter: 1,
            legacy_stroke_gen: StrokeDabGenerator::default(),
            legacy_pending_dabs: Vec::with_capacity(256),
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

    #[inline]
    fn is_any_stroke_active(&self) -> bool {
        self.active_gpu_stroke.is_some() || self.legacy_stroke_gen.is_active()
    }

    fn cancel_active_stroke(&mut self) {
        self.active_gpu_stroke = None;
        self.stroke_pipeline.reset();
        self.legacy_stroke_gen.reset();
        self.legacy_pending_dabs.clear();
        self.frame_dirty_doc_bounds = None;
        self.renderer.clear_live_stroke();
        self.dirty = true;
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

    /// Captures lazy Copy-on-Write `Arc<TileData>` references for tiles BEFORE the first
    /// dab touches `(tx, ty)` (zero full-layer snapshot scan!).
    fn capture_cow_before_tiles(&self, stroke: &mut ActiveGpuStroke, newly_touched: &[TileCoord]) {
        if newly_touched.is_empty() {
            return;
        }
        let mgr = self.documents.read();
        let Some(doc) = mgr.get_document(&stroke.doc_id) else {
            return;
        };
        let Some(layer) = doc.layer(&stroke.layer_id) else {
            return;
        };
        for &coord in newly_touched {
            if stroke.is_mask_stroke {
                stroke
                    .before_mask_tiles
                    .entry(coord)
                    .or_insert_with(|| layer.grid.mask_tiles.get(&coord).cloned());
            } else {
                stroke
                    .before_tiles
                    .entry(coord)
                    .or_insert_with(|| layer.grid.tiles.get(&coord).cloned());
                if let ActiveStrokeKind::NaturalPaint {
                    ref mut before_impasto_tiles,
                    ..
                } = stroke.kind
                {
                    before_impasto_tiles
                        .entry(coord)
                        .or_insert_with(|| layer.grid.impasto_tiles.get(&coord).cloned());
                }
            }
        }
    }

    fn expand_frame_dirty_doc_aabb(&mut self, bounds: (f32, f32, f32, f32)) {
        let b = DocBounds {
            min_x: bounds.0.floor() as i32,
            min_y: bounds.1.floor() as i32,
            max_x: bounds.2.ceil() as i32,
            max_y: bounds.3.ceil() as i32,
        };
        self.frame_dirty_doc_bounds = Some(match self.frame_dirty_doc_bounds {
            Some(prev) => DocBounds {
                min_x: prev.min_x.min(b.min_x),
                min_y: prev.min_y.min(b.min_y),
                max_x: prev.max_x.max(b.max_x),
                max_y: prev.max_y.max(b.max_y),
            },
            None => b,
        });
    }

    fn sample_segments_to_points(segs: &[CubicBezierSegment], out: &mut Vec<StrokePoint>) {
        for seg in segs {
            let chord = (seg.p3.x - seg.p0.x).hypot(seg.p3.y - seg.p0.y);
            let steps = ((chord / 3.5).ceil() as usize).clamp(2, 16);
            for s in 1..=steps {
                let t = s as f64 / steps as f64;
                let (x, y, _, _) = seg.eval_pos_tangent(t);
                let tf = t as f32;
                out.push(StrokePoint {
                    x,
                    y,
                    pressure: seg.p0.pressure + (seg.p3.pressure - seg.p0.pressure) * tf,
                    width: seg.p0.width + (seg.p3.width - seg.p0.width) * tf,
                    tilt_x: seg.p0.tilt_x + (seg.p3.tilt_x - seg.p0.tilt_x) * tf,
                    tilt_y: seg.p0.tilt_y + (seg.p3.tilt_y - seg.p0.tilt_y) * tf,
                    twist: seg.p0.twist + (seg.p3.twist - seg.p0.twist) * tf,
                    velocity: seg.p0.velocity + (seg.p3.velocity - seg.p0.velocity) * t,
                    timestamp_ms: seg.p0.timestamp_ms
                        + (seg.p3.timestamp_ms - seg.p0.timestamp_ms) * t,
                    is_corner: s == steps && seg.p3.is_corner,
                });
            }
        }
    }

    fn expand_frame_dirty_bounds(&mut self, dabs: &[GpuBrushDab]) {
        for d in dabs {
            self.expand_frame_dirty_doc_aabb(d.doc_bounds());
        }
    }

    /// Starts a Phase 4/5 native GPU stroke on the active editable raster layer (or 8-bit layer mask / selection mask).
    fn begin_native_gpu_stroke(
        &mut self,
        doc_x: f64,
        doc_y: f64,
        sample: NativeInputSample,
    ) {
        let shift_held = (sample.buttons & 0x0100) != 0;
        let alt_held = (sample.buttons & 0x0200) != 0;
        let inverted_eraser = (sample.buttons & 8) != 0;
        let is_selection_stroke = self.policy.active_tool.is_selection_brush_tool();
        let is_selection_erase =
            self.policy.active_tool == crate::types::NativeToolKind::SelectEraser || inverted_eraser;

        let target_info = {
            let mgr = self.documents.read();
            let Some(doc) = mgr.active_document() else {
                let before = self.legacy_pending_dabs.len();
                self.legacy_stroke_gen.begin(
                    doc_x as f32,
                    doc_y as f32,
                    sample.pressure,
                    inverted_eraser,
                    &self.brush_params,
                    &mut self.legacy_pending_dabs,
                );
                self.active_stroke_dabs = (self.legacy_pending_dabs.len() - before) as u64;
                self.dirty = true;
                return;
            };
            let Some(layer_id) = doc.active_layer_id.clone() else {
                return;
            };
            let Some(layer) = doc.layer(&layer_id) else {
                return;
            };
            let is_mask_stroke = !is_selection_stroke && self.mask_mode && layer.grid.has_mask;
            if !is_selection_stroke
                && ((!is_mask_stroke && !layer.meta.layer_type.has_tiles())
                    || layer.meta.locked
                    || !doc.is_layer_effectively_visible(&layer_id))
            {
                return;
            }
            let is_mono = !is_mask_stroke
                && !is_selection_stroke
                && (layer.grid.format == TileFormat::Monochrome1Bit
                    || matches!(layer.meta.expression_color, Some(ExpressionColor::Monochrome)));
            (
                doc.id.clone(),
                layer_id,
                doc.dimensions.width.max(1),
                doc.dimensions.height.max(1),
                is_mono,
                is_mask_stroke,
            )
        };

        let (doc_id, layer_id, doc_w, doc_h, mono_layer, is_mask_stroke) = target_info;

        let mut stroke_brush = self.full_brush.clone();
        if inverted_eraser && !is_selection_stroke {
            stroke_brush.is_eraser = true;
        }
        if is_selection_stroke {
            // Select Pen / Select Eraser paints translucent preview ink and commits alpha onto SparseSelectionMask!
            stroke_brush.fg_color = if is_selection_erase {
                [0.25, 0.55, 1.0]
            } else {
                [0.18, 0.78, 0.45]
            };
            stroke_brush.opacity = 0.55;
            stroke_brush.is_eraser = false;
            stroke_brush.is_transparent_ink = false;
            stroke_brush.is_bg_eraser = false;
            stroke_brush.color_mixing = false;
            stroke_brush.natural_paint = None;
            stroke_brush.impasto = None;
            stroke_brush.render_mode = crate::brush::BrushRenderMode::Stamp;
            stroke_brush.brush_combine_mode = crate::brush::CspBrushCombineMode::Normal;
        } else if is_mask_stroke {
            // Mask mode paints luminance (white = reveal, black/eraser = hide) cleanly via Stamp/Ribbon!
            let lum = if stroke_brush.is_effective_eraser() {
                0.0
            } else {
                (stroke_brush.fg_color[0] * 0.299
                    + stroke_brush.fg_color[1] * 0.587
                    + stroke_brush.fg_color[2] * 0.114)
                    .clamp(0.0, 1.0)
            };
            stroke_brush.fg_color = [lum, lum, lum];
            stroke_brush.is_eraser = false;
            stroke_brush.is_transparent_ink = false;
            stroke_brush.is_bg_eraser = false;
            stroke_brush.color_mixing = false;
            stroke_brush.natural_paint = None;
            stroke_brush.impasto = None;
            stroke_brush.render_mode = crate::brush::BrushRenderMode::Stamp;
            stroke_brush.brush_combine_mode = crate::brush::CspBrushCombineMode::Normal;
        }

        self.stroke_id_counter = self.stroke_id_counter.wrapping_add(1);
        let stroke_seed = self
            .stroke_id_counter
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (sample.timestamp_ms.to_bits());

        let primary_metrics = self.renderer.resolve_brush_tip_metrics(&stroke_brush);
        let primary_emitter = StrokeDabEmitter::new(
            stroke_brush.clone(),
            stroke_seed,
            primary_metrics.0,
            primary_metrics.1,
        );

        let (secondary_metrics, secondary_emitter) =
            if let Some(sec_cfg) = stroke_brush.build_secondary_brush_config() {
                let sm = self.renderer.resolve_brush_tip_metrics(&sec_cfg);
                let se = StrokeDabEmitter::new(
                    sec_cfg,
                    stroke_seed ^ 0xA5A5_5A5A_F0F0_0F0F,
                    sm.0,
                    sm.1,
                );
                (Some(sm), Some(se))
            } else {
                (None, None)
            };

        let grain_offset = primary_emitter.stroke_grain_offset;
        let kind = if !is_mask_stroke && stroke_brush.is_natural_paint_brush() {
            self.renderer.begin_natural_paint_stroke(
                &doc_id,
                &layer_id,
                doc_w,
                doc_h,
                stroke_brush.clone(),
            );
            ActiveStrokeKind::NaturalPaint {
                simulator: BristleRibbonSimulator::new(&stroke_brush, stroke_seed as u32),
                before_impasto_tiles: HashMap::with_capacity(16),
            }
        } else if !is_mask_stroke && stroke_brush.is_color_mixing_stamp_brush() {
            self.renderer.begin_natural_paint_stroke(
                &doc_id,
                &layer_id,
                doc_w,
                doc_h,
                stroke_brush.clone(),
            );
            ActiveStrokeKind::ColorMixingStamp
        } else if stroke_brush.is_ribbon_brush() {
            self.renderer.begin_gpu_stroke(
                doc_w,
                doc_h,
                mono_layer,
                stroke_brush.clone(),
                grain_offset,
            );
            let (tw, th, sub_c) = self.renderer.resolve_ribbon_tip_dims(&stroke_brush);
            let primary = RibbonMeshBuilder::new(tw, th, sub_c, stroke_seed);
            let (secondary, secondary_cfg) =
                if let Some(sec_cfg) = stroke_brush.build_secondary_brush_config() {
                    if sec_cfg.is_ribbon {
                        let (stw, sth, ssub) = self.renderer.resolve_ribbon_tip_dims(&sec_cfg);
                        (
                            Some(RibbonMeshBuilder::new(
                                stw,
                                sth,
                                ssub,
                                stroke_seed ^ 0xA5A5_5A5A_F0F0_0F0F,
                            )),
                            Some(Box::new(sec_cfg)),
                        )
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };
            ActiveStrokeKind::Ribbon {
                primary,
                secondary,
                secondary_cfg,
                primary_verts: Vec::with_capacity(256),
                secondary_verts: Vec::with_capacity(128),
            }
        } else {
            self.renderer.begin_gpu_stroke(
                doc_w,
                doc_h,
                mono_layer,
                stroke_brush.clone(),
                grain_offset,
            );
            self.renderer.set_selection_brush_stroke(is_selection_stroke);
            ActiveStrokeKind::Stamp
        };

        let pipe_cfg = StrokePipelineConfig {
            base_size: stroke_brush.size,
            min_size_factor: stroke_brush.min_size_factor,
            use_pressure: stroke_brush.use_pressure,
            pressure_curve_gamma: stroke_brush.pressure_curve_gamma,
            brush_pressure_lut: self.brush_pressure_lut.clone(),
            global_pressure_curve: self.global_pressure_curve.clone(),
            global_pressure_lut: self.global_pressure_lut.clone(),
            stabilization: stroke_brush.stabilization,
            sharp_corners: stroke_brush.sharp_corners,
            post_correction: stroke_brush.post_correction,
            smoothing: stroke_brush.smoothing,
            enable_flick_taper: stroke_brush.enable_flick_taper,
            zoom: self.camera.zoom.max(0.05) as f64,
            straight_ruler: self.straight_ruler.clone(),
            perspective_ruler: self.perspective_ruler.clone(),
        };

        let shift_anchor = if shift_held {
            self.last_stroke_end_point
        } else {
            None
        };

        let step = self.stroke_pipeline.begin(
            doc_x,
            doc_y,
            sample.pressure,
            sample.tilt_x,
            sample.tilt_y,
            sample.twist,
            sample.timestamp_ms,
            alt_held,
            shift_anchor,
            pipe_cfg,
        );

        let mut active = ActiveGpuStroke {
            doc_id,
            layer_id,
            stroke_seed,
            brush: stroke_brush,
            mono_layer,
            is_mask_stroke,
            is_selection_stroke,
            is_selection_erase,
            kind,
            primary_tip_metrics: primary_metrics,
            secondary_tip_metrics: secondary_metrics,
            primary_emitter,
            secondary_emitter,
            before_tiles: HashMap::with_capacity(32),
            before_mask_tiles: HashMap::with_capacity(16),
        };

        self.active_stroke_dabs = 0;
        self.frame_dirty_doc_bounds = None;

        self.dispatch_stroke_step(&mut active, step.initial_point, &step.sealed_segments);
        self.active_gpu_stroke = Some(active);
        self.dirty = true;
    }

    /// Dispatches stabilized points/segments to the active Phase 4 or Phase 5 GPU brush backend.
    fn dispatch_stroke_step(
        &mut self,
        active: &mut ActiveGpuStroke,
        initial_point: Option<StrokePoint>,
        sealed_segments: &[CubicBezierSegment],
    ) {
        match &mut active.kind {
            ActiveStrokeKind::Stamp => {
                let mut p_dabs = Vec::with_capacity(64);
                let mut s_dabs = Vec::with_capacity(64);
                if let Some(ref pt) = initial_point {
                    active.primary_emitter.emit_initial_point(pt, None, 0.0, &mut p_dabs);
                    if let Some(ref mut se) = active.secondary_emitter {
                        se.emit_initial_point(pt, None, 0.0, &mut s_dabs);
                    }
                }
                for seg in sealed_segments {
                    active.primary_emitter.emit_segment(seg, None, 0.0, &mut p_dabs);
                    if let Some(ref mut se) = active.secondary_emitter {
                        se.emit_segment(seg, None, 0.0, &mut s_dabs);
                    }
                }
                if !p_dabs.is_empty() || !s_dabs.is_empty() {
                    self.active_stroke_dabs += p_dabs.len() as u64;
                    let newly_touched = self.renderer.stamp_gpu_stroke_dabs(&p_dabs, &s_dabs);
                    self.capture_cow_before_tiles(active, &newly_touched);
                    self.expand_frame_dirty_bounds(&p_dabs);
                }
            }
            ActiveStrokeKind::Ribbon {
                primary,
                secondary,
                secondary_cfg,
                primary_verts,
                secondary_verts,
            } => {
                let mut pts = Vec::with_capacity(16);
                if let Some(pt) = initial_point {
                    pts.push(pt);
                }
                Self::sample_segments_to_points(sealed_segments, &mut pts);
                if pts.is_empty() {
                    return;
                }
                let is_once = active.brush.ribbon_repeat_mode == RibbonRepeatMode::Once;
                if !is_once {
                    primary_verts.clear();
                    secondary_verts.clear();
                }
                let bounds = primary.push_points(&pts, &active.brush, primary_verts);
                if let (Some(sec), Some(scfg)) = (secondary.as_mut(), secondary_cfg.as_ref()) {
                    let _ = sec.push_points(&pts, scfg, secondary_verts);
                }
                if !primary_verts.is_empty() || !secondary_verts.is_empty() {
                    self.active_stroke_dabs += (primary_verts.len() / 6) as u64;
                    let newly_touched = self.renderer.stamp_gpu_ribbon_vertices(
                        primary_verts,
                        secondary_verts,
                        is_once,
                    );
                    self.capture_cow_before_tiles(active, &newly_touched);
                    if let Some(b) = bounds {
                        self.expand_frame_dirty_doc_aabb(b);
                    }
                }
            }
            ActiveStrokeKind::NaturalPaint { simulator, .. } => {
                let mut pts = Vec::with_capacity(16);
                if let Some(pt) = initial_point {
                    pts.push(pt);
                }
                Self::sample_segments_to_points(sealed_segments, &mut pts);
                if pts.is_empty() {
                    return;
                }
                let mut caps = Vec::with_capacity(pts.len() * simulator.bristle_count());
                simulator.step_points(&pts, &active.brush, &mut caps);
                if caps.is_empty() {
                    return;
                }
                self.active_stroke_dabs += caps.len() as u64;
                let (newly_touched, bounds) = {
                    let mgr = self.documents.read();
                    let scratch = Arc::clone(mgr.scratch_backend());
                    if let Some(doc) = mgr.get_document(&active.doc_id) {
                        if let Some(layer) = doc.layer(&active.layer_id) {
                            self.renderer.dispatch_natural_paint_capsules(
                                doc,
                                layer,
                                &caps,
                                Some(scratch.as_ref()),
                            )
                        } else {
                            (Vec::new(), None)
                        }
                    } else {
                        (Vec::new(), None)
                    }
                };
                self.capture_cow_before_tiles(active, &newly_touched);
                if let Some(b) = bounds {
                    self.expand_frame_dirty_doc_aabb(b);
                }
            }
            ActiveStrokeKind::ColorMixingStamp => {
                let mut p_dabs = Vec::with_capacity(64);
                if let Some(ref pt) = initial_point {
                    active.primary_emitter.emit_initial_point(pt, None, 0.0, &mut p_dabs);
                }
                for seg in sealed_segments {
                    active.primary_emitter.emit_segment(seg, None, 0.0, &mut p_dabs);
                }
                if p_dabs.is_empty() {
                    return;
                }
                self.active_stroke_dabs += p_dabs.len() as u64;
                let (newly_touched, bounds) = {
                    let mgr = self.documents.read();
                    let scratch = Arc::clone(mgr.scratch_backend());
                    if let Some(doc) = mgr.get_document(&active.doc_id) {
                        if let Some(layer) = doc.layer(&active.layer_id) {
                            self.renderer.dispatch_color_mixing_dabs(
                                doc,
                                layer,
                                &p_dabs,
                                Some(scratch.as_ref()),
                            )
                        } else {
                            (Vec::new(), None)
                        }
                    } else {
                        (Vec::new(), None)
                    }
                };
                self.capture_cow_before_tiles(active, &newly_touched);
                if let Some(b) = bounds {
                    self.expand_frame_dirty_doc_aabb(b);
                }
            }
        }
    }

    fn push_native_gpu_stroke_move(
        &mut self,
        doc_x: f64,
        doc_y: f64,
        sample: NativeInputSample,
    ) {
        if self.active_gpu_stroke.is_none() {
            if self.legacy_stroke_gen.is_active() {
                let before = self.legacy_pending_dabs.len();
                self.legacy_stroke_gen.push_move(
                    doc_x as f32,
                    doc_y as f32,
                    sample.pressure,
                    &self.brush_params,
                    &mut self.legacy_pending_dabs,
                );
                self.active_stroke_dabs += (self.legacy_pending_dabs.len() - before) as u64;
                self.dirty = true;
            }
            return;
        }

        let alt_held = (sample.buttons & 0x0200) != 0;
        let step = self.stroke_pipeline.push_move(
            doc_x,
            doc_y,
            sample.pressure,
            sample.tilt_x,
            sample.tilt_y,
            sample.twist,
            sample.timestamp_ms,
            alt_held,
        );

        if step.sealed_segments.is_empty() {
            self.dirty = true;
            return;
        }

        if let Some(mut active) = self.active_gpu_stroke.take() {
            self.dispatch_stroke_step(&mut active, None, &step.sealed_segments);
            self.active_gpu_stroke = Some(active);
        }
        self.dirty = true;
    }

    /// Pen-up finalization & sub-millisecond GPU-to-GPU tile commit into `GpuTilePool`
    /// + `SparseLayerGrid` + CoW Undo/Redo (raster + impasto `R16F` + mask) + `StrokeCommitted`!
    fn finish_and_commit_gpu_stroke(&mut self, lift_timestamp_ms: f64) {
        let Some(mut active) = self.active_gpu_stroke.take() else {
            if self.legacy_stroke_gen.is_active() {
                self.legacy_stroke_gen.end();
                self.dirty = true;
            }
            return;
        };

        let step = self.stroke_pipeline.end(lift_timestamp_ms);
        let finalized_points = step
            .finalized_points
            .unwrap_or_else(|| self.stroke_pipeline.committed_points().to_vec());

        if let Some(&last_pt) = finalized_points.last() {
            self.last_stroke_end_point = Some(last_pt);
        }

        let exit_vel = finalized_points.last().map(|p| p.velocity).unwrap_or(0.0);
        let is_natural_or_cmix = matches!(
            active.kind,
            ActiveStrokeKind::NaturalPaint { .. } | ActiveStrokeKind::ColorMixingStamp
        );

        if !is_natural_or_cmix
            && matches!(active.kind, ActiveStrokeKind::Stamp)
            && active.brush.requires_finalize_reraster()
            && finalized_points.len() >= 2
        {
            let segs = polyline_to_bezier_segments(&finalized_points, 0.0);
            let total_len: f64 = finalized_points
                .windows(2)
                .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
                .sum();

            let mut p_emitter = StrokeDabEmitter::new(
                active.brush.clone(),
                active.stroke_seed,
                active.primary_tip_metrics.0,
                active.primary_tip_metrics.1,
            );
            let mut s_emitter = active.brush.build_secondary_brush_config().map(|sec_cfg| {
                let sm = active.secondary_tip_metrics.unwrap_or((1, 1.0));
                StrokeDabEmitter::new(
                    sec_cfg,
                    active.stroke_seed ^ 0xA5A5_5A5A_F0F0_0F0F,
                    sm.0,
                    sm.1,
                )
            });

            let (doc_w, doc_h) = self.renderer.doc_size();
            self.renderer.begin_gpu_stroke(
                doc_w,
                doc_h,
                active.mono_layer,
                active.brush.clone(),
                p_emitter.stroke_grain_offset,
            );

            let mut p_dabs = Vec::with_capacity(256);
            let mut s_dabs = Vec::with_capacity(256);
            for seg in &segs {
                p_emitter.emit_segment(seg, Some(total_len), exit_vel, &mut p_dabs);
                if let Some(ref mut se) = s_emitter {
                    se.emit_segment(seg, Some(total_len), exit_vel, &mut s_dabs);
                }
            }
            if !p_dabs.is_empty() || !s_dabs.is_empty() {
                let newly_touched = self.renderer.stamp_gpu_stroke_dabs(&p_dabs, &s_dabs);
                self.capture_cow_before_tiles(&mut active, &newly_touched);
            }
        } else {
            if !step.sealed_segments.is_empty() {
                self.dispatch_stroke_step(&mut active, None, &step.sealed_segments);
            }
            // Flush final ribbon lookahead segment (or full `Once` stretch)
            if let ActiveStrokeKind::Ribbon {
                ref mut primary,
                ref mut secondary,
                ref secondary_cfg,
                ref mut primary_verts,
                ref mut secondary_verts,
            } = active.kind
            {
                let is_once = active.brush.ribbon_repeat_mode == RibbonRepeatMode::Once;
                if !is_once {
                    primary_verts.clear();
                    secondary_verts.clear();
                }
                let _ = primary.finish(&active.brush, primary_verts);
                if let (Some(sec), Some(scfg)) = (secondary.as_mut(), secondary_cfg.as_ref()) {
                    let _ = sec.finish(scfg, secondary_verts);
                }
                if !primary_verts.is_empty() || !secondary_verts.is_empty() {
                    let newly_touched = self.renderer.stamp_gpu_ribbon_vertices(
                        primary_verts,
                        secondary_verts,
                        is_once,
                    );
                    self.capture_cow_before_tiles(&mut active, &newly_touched);
                }
            }
        }

        // Handle Select Pen / Select Eraser strokes directly onto Document::selection!
        if active.is_selection_stroke {
            let alpha_tiles = match self.renderer.readback_stroke_alpha_tiles() {
                Ok(t) => t,
                Err(err) => {
                    eprintln!("[ink-engine] selection brush readback failed: {err}");
                    self.renderer.clear_live_stroke();
                    return;
                }
            };
            self.renderer.clear_live_stroke();
            let sel_snap = {
                let mut mgr = self.documents.write();
                if let Some(doc) = mgr.get_document_mut(&active.doc_id) {
                    let mask = doc.selection.get_or_insert_with(|| {
                        crate::selection::SparseSelectionMask::new_empty(
                            doc.dimensions.width,
                            doc.dimensions.height,
                        )
                    });
                    // Scale alpha back up since preview stroke used opacity 0.55
                    let scaled_tiles: Vec<(TileCoord, Vec<u8>)> = alpha_tiles
                        .into_iter()
                        .map(|(c, mut a)| {
                            for v in &mut a {
                                *v = ((*v as f32 / 0.55).round().clamp(0.0, 255.0)) as u8;
                            }
                            (c, a)
                        })
                        .collect();
                    mask.apply_alpha_tiles(&scaled_tiles, active.is_selection_erase);
                    let snap = mask.snapshot_meta();
                    if mask.is_empty() {
                        doc.selection = None;
                    }
                    doc.dirty_for_render = true;
                    Some(snap)
                } else {
                    None
                }
            };
            self.frame_dirty_doc_bounds = None;
            self.dirty = true;
            if let Some(selection) = sel_snap {
                let _ = self.event_tx.try_send(EngineEvent::SelectionChanged {
                    doc_id: active.doc_id,
                    selection,
                });
            }
            return;
        }

        // Sub-millisecond GPU-to-GPU commit directly into GpuTilePool + SparseLayerGrid + CoW Undo
        let committed_info = {
            let mut mgr = self.documents.write();
            let scratch = Arc::clone(mgr.scratch_backend());
            let Some(doc) = mgr.get_document_mut(&active.doc_id) else {
                self.renderer.clear_live_stroke();
                return;
            };
            let (is_editable, alpha_locked, mono_thresh) = match doc.layer(&active.layer_id) {
                Some(l) => (
                    (active.is_mask_stroke || l.meta.layer_type.has_tiles()) && !l.meta.locked,
                    l.meta.alpha_locked.unwrap_or(false),
                    l.meta.mono_threshold.unwrap_or(128),
                ),
                None => {
                    self.renderer.clear_live_stroke();
                    return;
                }
            };
            if !is_editable {
                self.renderer.clear_live_stroke();
                self.dirty = true;
                return;
            }

            let doc_rect = RectI32::new(0, 0, doc.dimensions.width, doc.dimensions.height);
            let doc_selection_ref = doc.selection.clone();
            let Some(layer) = doc.layer_mut(&active.layer_id) else {
                self.renderer.clear_live_stroke();
                return;
            };

            let (deltas, dirty_rect, mask_changed) = if is_natural_or_cmix {
                let batch = match self.renderer.commit_natural_paint_to_layer() {
                    Ok(b) => b,
                    Err(err) => {
                        eprintln!("[ink-engine] GPU natural paint commit failed: {err}");
                        self.renderer.clear_live_stroke();
                        return;
                    }
                };
                let mut drect = RectI32::empty();
                for &(c, _, _) in &batch.color_tiles {
                    drect = drect.union(RectI32::new(
                        c.tx * TILE_SIZE as i32,
                        c.ty * TILE_SIZE as i32,
                        TILE_SIZE as u32,
                        TILE_SIZE as u32,
                    ));
                }
                let (mut all_deltas, cleared_coords) = layer.grid.apply_gpu_committed_tiles(
                    &active.layer_id,
                    batch.color_tiles,
                    &active.before_tiles,
                    mono_thresh,
                );
                if !batch.impasto_tiles.is_empty() {
                    let before_imp = match &active.kind {
                        ActiveStrokeKind::NaturalPaint {
                            before_impasto_tiles,
                            ..
                        } => before_impasto_tiles,
                        _ => &active.before_tiles,
                    };
                    let (imp_deltas, _) = layer.grid.apply_gpu_committed_impasto_tiles(
                        &active.layer_id,
                        batch.impasto_tiles,
                        before_imp,
                    );
                    all_deltas.extend(imp_deltas);
                    if let Some(light) = active.brush.impasto_layer_light() {
                        layer.meta.impasto_light = Some(light);
                    }
                }
                self.renderer.regenerate_layer_mipmaps(
                    &active.doc_id,
                    &active.layer_id,
                    &mut layer.grid,
                    &cleared_coords,
                );
                self.renderer.clear_live_stroke();
                (all_deltas, drect.intersect(doc_rect), false)
            } else if active.is_mask_stroke {
                // Build a temporary RGBA base grid from existing 8-bit mask tiles so standard GPU commit
                // blends mask stroke cleanly onto existing mask alpha!
                let mut mask_base = SparseLayerGrid::new(TileFormat::Color32Bit);
                let def_v = layer.grid.mask_default_value;
                for (&c, t) in &layer.grid.mask_tiles {
                    if let Ok(rgba) = t.to_rgba8(Some(scratch.as_ref()), false) {
                        mask_base.set_tile(
                            c,
                            Arc::new(TileData::from_raw_auto_compact(
                                TileFormat::Color32Bit,
                                TileKind::Raster,
                                rgba,
                            )),
                        );
                    }
                }
                // Fill unallocated touched tiles with solid mask_default_value so stroke blends cleanly
                for &c in active.before_mask_tiles.keys() {
                    mask_base.tiles.entry(c).or_insert_with(|| {
                        Arc::new(TileData::new_solid(
                            TileFormat::Color32Bit,
                            TileKind::Raster,
                            [def_v, def_v, def_v, 255],
                        ))
                    });
                }
                let mask_tmp_id = format!("{}__mask_tmp", active.layer_id);
                let batch = match self.renderer.commit_gpu_stroke_to_layer(
                    &active.doc_id,
                    &mask_tmp_id,
                    &mask_base,
                    Some(scratch.as_ref()),
                    false,
                    false,
                ) {
                    Ok(b) => b,
                    Err(err) => {
                        eprintln!("[ink-engine] GPU mask stroke commit failed: {err}");
                        self.renderer.clear_live_stroke();
                        return;
                    }
                };
                let (mask_deltas, _) = layer.grid.apply_gpu_committed_mask_tiles(
                    &active.layer_id,
                    batch.tiles,
                    &active.before_mask_tiles,
                );
                layer.meta.mask_version = Some(layer.grid.layer_version);
                self.renderer.invalidate_compositor_cache();
                self.renderer.clear_live_stroke();
                self.pending_doc_sync = true;
                (mask_deltas, batch.dirty_rect, true)
            } else {
                let batch = match self.renderer.commit_gpu_stroke_to_layer_with_selection(
                    &active.doc_id,
                    &active.layer_id,
                    &layer.grid,
                    doc_selection_ref.as_ref(),
                    Some(scratch.as_ref()),
                    alpha_locked,
                    active.mono_layer,
                ) {
                    Ok(b) => b,
                    Err(err) => {
                        eprintln!("[ink-engine] GPU stroke commit failed: {err}");
                        self.renderer.clear_live_stroke();
                        return;
                    }
                };
                let dirty_rect = batch.dirty_rect;
                let (deltas, cleared_coords) = layer.grid.apply_gpu_committed_tiles(
                    &active.layer_id,
                    batch.tiles,
                    &active.before_tiles,
                    mono_thresh,
                );
                self.renderer.regenerate_layer_mipmaps(
                    &active.doc_id,
                    &active.layer_id,
                    &mut layer.grid,
                    &cleared_coords,
                );
                self.renderer.clear_live_stroke();
                (deltas, dirty_rect, false)
            };

            if deltas.is_empty() {
                self.dirty = true;
                return;
            }

            let is_eraser = active.brush.is_effective_eraser();
            let (action_type, label) = if mask_changed {
                ("mask", "Mask Stroke")
            } else if is_eraser {
                ("erase", "Erase")
            } else {
                ("brush", "Brush Stroke")
            };
            let entry_id = doc.record_stroke_deltas(
                &active.layer_id,
                action_type,
                label,
                deltas,
                Some("local".to_string()),
                Some(format!("stroke-{}", active.stroke_seed)),
            );

            let thumb = if mask_changed {
                None
            } else {
                doc.generate_layer_thumbnail_data_url(
                    &active.layer_id,
                    64,
                    64,
                    Some(scratch.as_ref()),
                )
                .ok()
            };
            let mask_thumb = if mask_changed {
                doc.generate_mask_thumbnail_data_url(
                    &active.layer_id,
                    64,
                    64,
                    Some(scratch.as_ref()),
                )
                .ok()
                .flatten()
            } else {
                None
            };
            if let Some(ref url) = thumb {
                if let Some(l) = doc.layer_mut(&active.layer_id) {
                    l.meta.thumbnail_url = Some(url.clone());
                }
            }
            if let Some(ref murl) = mask_thumb {
                if let Some(l) = doc.layer_mut(&active.layer_id) {
                    l.meta.mask_thumbnail_url = Some(murl.clone());
                }
            }

            let hist_snap = doc.history.snapshot();
            *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
            self.dirty = true;
            let _ = mgr.enforce_memory_budget();

            Some((
                active.doc_id,
                active.layer_id,
                entry_id,
                dirty_rect,
                hist_snap,
                thumb,
                mask_thumb,
            ))
        };

        self.frame_dirty_doc_bounds = None;

        if let Some((doc_id, layer_id, entry_id, dirty_rect, history, thumb, mask_thumb)) =
            committed_info
        {
            let committed_pts: Vec<CommittedStrokePoint> = finalized_points
                .into_iter()
                .map(CommittedStrokePoint::from)
                .collect();
            if let Some(eid) = entry_id {
                let _ = self.event_tx.try_send(EngineEvent::StrokeCommitted {
                    doc_id: doc_id.clone(),
                    layer_id: layer_id.clone(),
                    entry_id: eid,
                    dirty_rect,
                    history: history.clone(),
                    points: committed_pts,
                });
            }
            let _ = self.event_tx.try_send(EngineEvent::HistoryChanged {
                doc_id: doc_id.clone(),
                history,
            });
            if thumb.is_some() || mask_thumb.is_some() {
                let _ = self.event_tx.try_send(EngineEvent::ThumbnailsUpdated {
                    doc_id,
                    updates: vec![ThumbnailUpdate {
                        layer_id,
                        thumbnail_url: thumb,
                        mask_thumbnail_url: mask_thumb,
                    }],
                });
            }
        }
    }

    /// Generates ephemeral predicted-head dabs WITHOUT mutating active stroke state or PRNG.
    fn build_ephemeral_predicted_dabs(&self) -> Vec<GpuBrushDab> {
        let Some(ref active) = self.active_gpu_stroke else {
            return Vec::new();
        };
        if !matches!(active.kind, ActiveStrokeKind::Stamp) {
            return Vec::new();
        }
        let pred_segs = self.stroke_pipeline.build_predicted_head();
        if pred_segs.is_empty() {
            return Vec::new();
        }
        let mut temp_emitter = active.primary_emitter.clone();
        let mut out = Vec::with_capacity(32);
        for seg in &pred_segs {
            temp_emitter.emit_segment(seg, None, 0.0, &mut out);
        }
        out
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

            // Smoothly animate GPU marching ants (~30 Hz) ONLY when a selection is active & visible
            let has_active_sel = self.visible
                && self
                    .documents
                    .read()
                    .active_document()
                    .is_some_and(|d| d.selection.as_ref().is_some_and(|s| !s.is_empty()));
            if has_active_sel {
                self.dirty = true;
            }

            if self.dirty && self.visible && self.viewport.width_px > 0 && self.viewport.height_px > 0
            {
                self.render_and_present(now);
            } else if !self.legacy_pending_dabs.is_empty() {
                self.legacy_pending_dabs.clear();
            }

            self.flush_throttled_events(clock::now_ms());

            if has_active_sel && !self.dirty {
                self.wake.wait_timeout(Duration::from_millis(33));
            } else if !self.dirty && !self.pending_camera_emit && !self.pending_camera_commit {
                self.wake.wait_timeout(Duration::from_millis(50));
            } else if !self.dirty {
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
                    self.display_config.show_checkerboard = show_checkerboard;
                    self.cancel_active_stroke();
                    self.renderer.invalidate_compositor_cache();
                    let has_active_doc = self.documents.read().active_document().is_some();
                    if has_active_doc {
                        self.pending_doc_sync = true;
                    } else {
                        self.renderer.set_document_size(width, height);
                    }
                    self.active_stroke_dabs = 0;
                    self.dirty = true;
                }
                EngineCommand::SetShowCheckerboard(show) => {
                    if self.show_checkerboard != show {
                        self.show_checkerboard = show;
                        self.display_config.show_checkerboard = show;
                        self.dirty = true;
                    }
                }
                EngineCommand::SetMatteColor(color) => {
                    if self.matte_color != color {
                        self.matte_color = color;
                        self.display_config.matte_color = color;
                        self.dirty = true;
                    }
                }
                EngineCommand::SetDisplayConfig(cfg) => {
                    if self.display_config != cfg {
                        self.show_checkerboard = cfg.show_checkerboard;
                        self.matte_color = cfg.matte_color;
                        self.display_config = cfg;
                        self.dirty = true;
                    }
                }
                EngineCommand::InvalidateCompositorCache => {
                    self.renderer.invalidate_compositor_cache();
                    self.dirty = true;
                }
                EngineCommand::RenderDocumentFlattened {
                    doc_id,
                    options,
                    reply,
                } => {
                    let res = {
                        let mgr = self.documents.read();
                        let scratch = Arc::clone(mgr.scratch_backend());
                        let doc_opt = match doc_id.as_deref() {
                            Some(id) => mgr.get_document(id),
                            None => mgr.active_document(),
                        };
                        match doc_opt {
                            Some(doc) => self.renderer.render_document_flattened(
                                doc,
                                Some(scratch.as_ref()),
                                &options,
                            ),
                            None => Err("No active document available for GPU flatten".to_string()),
                        }
                    };
                    let _ = reply.send(res);
                }
                EngineCommand::RenderLayerThumbnail {
                    doc_id,
                    layer_id,
                    max_dim,
                    reply,
                } => {
                    let res = {
                        let mgr = self.documents.read();
                        let scratch = Arc::clone(mgr.scratch_backend());
                        let doc_opt = match doc_id.as_deref() {
                            Some(id) => mgr.get_document(id),
                            None => mgr.active_document(),
                        };
                        match doc_opt {
                            Some(doc) => self.renderer.render_layer_thumbnail_gpu(
                                doc,
                                &layer_id,
                                Some(scratch.as_ref()),
                                max_dim,
                            ),
                            None => Err("No active document available for GPU thumbnail".to_string()),
                        }
                    };
                    let _ = reply.send(res);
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
                    self.full_brush = NativeBrushConfig::from_basic_params(&params);
                    self.brush_pressure_lut = None;
                }
                EngineCommand::SetFullBrushConfig(cfg) => {
                    self.brush_pressure_lut = cfg
                        .pressure_curve
                        .as_ref()
                        .filter(|pts| pts.len() >= 2)
                        .map(|pts| CompiledCurveLut::compile(pts));
                    self.full_brush = *cfg;
                }
                EngineCommand::CleanDirtyBrush(preset_key) => {
                    self.renderer.clean_dirty_brush(preset_key.as_deref());
                }
                EngineCommand::SetMaskMode(enabled) => {
                    self.mask_mode = enabled;
                }
                EngineCommand::RenderBrushPreview {
                    brush,
                    width,
                    height,
                    reply,
                } => {
                    let res = self
                        .renderer
                        .render_brush_preview_rgba8(&brush, width, height);
                    let _ = reply.send(res);
                }
                EngineCommand::SetGlobalPressureCurve(curve) => {
                    self.global_pressure_lut = curve.compile_lut();
                    self.global_pressure_curve = curve;
                }
                EngineCommand::SetRulers {
                    straight,
                    perspective,
                } => {
                    self.straight_ruler = straight;
                    self.perspective_ruler = perspective;
                }
                EngineCommand::UploadBrushTexture {
                    hash,
                    kind,
                    is_png,
                    width,
                    height,
                    data,
                } => {
                    if let Err(err) = self
                        .renderer
                        .upload_brush_texture(hash, kind, is_png, width, height, data)
                    {
                        eprintln!("[ink-engine] upload_brush_texture failed: {err}");
                    }
                }
                EngineCommand::SetInteractionPolicy(policy) => {
                    let tool_changed = self.policy.active_tool != policy.active_tool;
                    self.policy = policy;
                    if (!policy.native_stroke_enabled
                        || !policy.active_tool.is_native_stroke_tool()
                        || policy.modal_open)
                        && self.is_any_stroke_active()
                    {
                        self.finish_and_commit_gpu_stroke(clock::now_ms());
                    }
                    if tool_changed || policy.modal_open {
                        self.dirty = true;
                    }
                }
                EngineCommand::SetVisible(vis) => {
                    if self.visible != vis {
                        self.visible = vis;
                        if !vis {
                            if self.is_any_stroke_active() {
                                self.finish_and_commit_gpu_stroke(clock::now_ms());
                            }
                            self.navigator.cancel();
                            self.cursor_local_phys = None;
                        } else {
                            self.dirty = true;
                        }
                    }
                }
                EngineCommand::ClearCanvas => {
                    self.cancel_active_stroke();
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
                EngineCommand::LiquifyBegin {
                    multi_layer,
                    layer_ids,
                    reply,
                } => {
                    let res = {
                        let mgr = self.documents.read();
                        match mgr.active_document() {
                            Some(doc) => self.renderer.liquify_begin(
                                doc,
                                multi_layer,
                                layer_ids.as_deref(),
                            ),
                            None => Err("No active document".to_string()),
                        }
                    };
                    self.dirty = true;
                    let _ = reply.send(res);
                }
                EngineCommand::LiquifyStep { step, reply } => {
                    let res = {
                        let mgr = self.documents.read();
                        let scratch = Arc::clone(mgr.scratch_backend());
                        match mgr.active_document() {
                            Some(doc) => self.renderer.liquify_step(
                                doc,
                                Some(scratch.as_ref()),
                                step,
                            ),
                            None => Err("No active document".to_string()),
                        }
                    };
                    self.dirty = true;
                    let _ = reply.send(res);
                }
                EngineCommand::LiquifyCommit { reply } => {
                    let res = {
                        let mut mgr = self.documents.write();
                        let scratch = Arc::clone(mgr.scratch_backend());
                        match mgr.active_document_mut() {
                            Some(doc) => {
                                let r = self.renderer.liquify_commit(doc, Some(scratch.as_ref()));
                                if r.is_ok() {
                                    self.pending_doc_sync = true;
                                }
                                r
                            }
                            None => Err("No active document".to_string()),
                        }
                    };
                    self.dirty = true;
                    let _ = reply.send(res);
                }
                EngineCommand::LiquifyCancel => {
                    self.renderer.liquify_cancel();
                    self.dirty = true;
                }
                EngineCommand::TransformBegin {
                    mode,
                    layer_ids,
                    reply,
                } => {
                    let res = {
                        let mut mgr = self.documents.write();
                        let scratch = Arc::clone(mgr.scratch_backend());
                        match mgr.active_document_mut() {
                            Some(doc) => {
                                let r = self.renderer.transform_begin(
                                    doc,
                                    mode,
                                    layer_ids.as_deref(),
                                    Some(scratch.as_ref()),
                                );
                                if r.is_ok() {
                                    self.pending_doc_sync = true;
                                }
                                r
                            }
                            None => Err("No active document".to_string()),
                        }
                    };
                    self.dirty = true;
                    let _ = reply.send(res);
                }
                EngineCommand::TransformUpdate { payload, reply } => {
                    let res = self.renderer.transform_update(payload);
                    self.dirty = true;
                    let _ = reply.send(res);
                }
                EngineCommand::TransformSwitchMode { next_mode, reply } => {
                    let res = self.renderer.transform_switch_mode(next_mode);
                    self.dirty = true;
                    let _ = reply.send(res);
                }
                EngineCommand::TransformCommit { reply } => {
                    let res = {
                        let mut mgr = self.documents.write();
                        let scratch = Arc::clone(mgr.scratch_backend());
                        match mgr.active_document_mut() {
                            Some(doc) => {
                                let r = self.renderer.transform_commit(doc, Some(scratch.as_ref()));
                                if r.is_ok() {
                                    self.pending_doc_sync = true;
                                }
                                r
                            }
                            None => Err("No active document".to_string()),
                        }
                    };
                    self.dirty = true;
                    let _ = reply.send(res);
                }
                EngineCommand::TransformCancel => {
                    {
                        let mut mgr = self.documents.write();
                        self.renderer.transform_cancel(mgr.active_document_mut());
                    }
                    self.pending_doc_sync = true;
                    self.dirty = true;
                }
                EngineCommand::SetToolPreviewRgba8 {
                    rect,
                    rgba,
                    opacity,
                    replaced_layer_id,
                } => {
                    self.renderer
                        .set_tool_preview_rgba8(rect, &rgba, opacity, replaced_layer_id);
                    self.dirty = true;
                }
                EngineCommand::ClearToolPreview => {
                    self.renderer.clear_tool_preview();
                    self.dirty = true;
                }
                EngineCommand::RemoteStrokeStart(params) => {
                    self.renderer.remote_stroke_start(params);
                    self.dirty = true;
                }
                EngineCommand::RemoteStrokeChunk {
                    peer_id,
                    stroke_id,
                    points,
                } => {
                    self.renderer
                        .remote_stroke_chunk(&peer_id, &stroke_id, &points);
                    self.dirty = true;
                }
                EngineCommand::RemoteStrokeFinish {
                    peer_id,
                    stroke_id,
                    expected_tiles,
                } => {
                    self.renderer
                        .remote_stroke_finish(&peer_id, &stroke_id, expected_tiles);
                    self.dirty = true;
                }
                EngineCommand::RemoteStrokeDispose { peer_id, stroke_id } => {
                    self.renderer.remote_stroke_dispose(&peer_id, &stroke_id);
                    self.dirty = true;
                }
                EngineCommand::RemotePeerDispose { peer_id } => {
                    self.renderer.remote_peer_dispose(&peer_id);
                    self.dirty = true;
                }
                EngineCommand::RemoteNotifyTileDelta { layer_id } => {
                    self.renderer.remote_notify_tile_delta(&layer_id);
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
            if self.is_any_stroke_active() {
                self.finish_and_commit_gpu_stroke(sample.timestamp_ms);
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

        if self.navigator.is_active() {
            if self.is_any_stroke_active() {
                self.finish_and_commit_gpu_stroke(sample.timestamp_ms);
            }
            return;
        }

        match sample.phase {
            1 => {
                if self
                    .hit_test
                    .should_capture_native_stroke(sample.phys_x, sample.phys_y)
                {
                    self.begin_native_gpu_stroke(doc_x as f64, doc_y as f64, sample);
                }
            }
            2 => {
                if self.is_any_stroke_active() {
                    self.push_native_gpu_stroke_move(doc_x as f64, doc_y as f64, sample);
                }
            }
            3 if self.is_any_stroke_active() => {
                self.finish_and_commit_gpu_stroke(sample.timestamp_ms);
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
                    if self.is_any_stroke_active() {
                        self.finish_and_commit_gpu_stroke(timestamp_ms);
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
                    if timestamp_ms - self.last_tablet_sample_ms < 250.0 {
                        continue;
                    }
                    self.process_tablet_sample(NativeInputSample {
                        phys_x,
                        phys_y,
                        pressure: if phase == 3 { 0.0 } else { 1.0 },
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
        let stroke_active = self.is_any_stroke_active();
        let dabs_are_eraser = self
            .active_gpu_stroke
            .as_ref()
            .map(|s| s.brush.is_effective_eraser())
            .unwrap_or_else(|| self.legacy_stroke_gen.stroke_is_eraser());
        let predicted_dabs = self.build_ephemeral_predicted_dabs();
        let dirty_doc_bounds = self.frame_dirty_doc_bounds.take();

        let outcome = {
            let mgr = self.documents.read();
            let scratch = Arc::clone(mgr.scratch_backend());
            if let Some(doc) = mgr.active_document() {
                self.renderer.render_document_frame_with_brush(
                    doc,
                    Some(scratch.as_ref()),
                    &self.display_config,
                    &self.viewport,
                    &self.camera,
                    &self.legacy_pending_dabs,
                    dabs_are_eraser,
                    stroke_active,
                    &predicted_dabs,
                    dirty_doc_bounds,
                    &self.cursor_cfg,
                    self.cursor_local_phys,
                    cursor_suppressed,
                )
            } else {
                self.renderer.render_frame(
                    &self.viewport,
                    &self.camera,
                    self.show_checkerboard,
                    self.matte_color,
                    &self.legacy_pending_dabs,
                    dabs_are_eraser,
                    &self.cursor_cfg,
                    self.cursor_local_phys,
                    cursor_suppressed,
                )
            }
        };

        match outcome {
            RenderOutcome::Presented => {
                self.legacy_pending_dabs.clear();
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
                self.dirty = false;
            }
            RenderOutcome::NeedsReconfigure => {
                self.renderer.force_reconfigure();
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
                self.cancel_active_stroke();
                self.pending_doc_sync = true;
                self.dirty = true;
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    fn flush_throttled_events(&mut self, now_ms: f64) {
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

        if now_ms - self.last_diag_emit_ms >= 250.0 {
            self.last_diag_emit_ms = now_ms;
            let fps = if now_ms - self.fps_window_start_ms > 600.0 && self.fps_window_frames == 0 {
                0.0
            } else {
                self.measured_fps
            };
            let (sw, sh) = self.renderer.swapchain_size();
            let (dw, dh) = self.renderer.doc_size();
            let pool_stats = self.renderer.gpu_pool_stats();
            let cache_stats = self.renderer.stack_cache_stats();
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
                stack_cache_hits: cache_stats.cache_hits,
                stack_cache_rebuilds: cache_stats.below_rebuilds + cache_stats.above_rebuilds,
            };
            if let Ok(mut g) = self.shared_diag.lock() {
                *g = diag.clone();
            }
            let _ = self.event_tx.try_send(EngineEvent::Diagnostics(diag));
        }
    }
}
