//! Dedicated high-priority engine/render thread with wake-on-input scheduling,
//! zero-IPC ring buffer ingestion, native camera navigation, Phase 4 native stroke &
//! GPU instanced brush engine, sub-millisecond tile commits, and throttled event emission.

use crate::brush::dynamics::{merge_overlapping_dabs, DAB_BATCH_PIXELS};
use crate::brush::{
    CspAngleDynamicsMode, CspBlendTipsMode, GpuBrushDab, NativeBrushConfig, RibbonRepeatMode,
    StrokeDabEmitter,
};
use crate::camera::{
    doc_to_viewport_css, sanitize_camera_state, viewport_css_to_doc, NativeCameraNavigator,
};
use crate::clock;
use crate::compositor::{
    calculate_visible_doc_bounds, layer_pose::LayerPlacements, CompositorDisplayConfig, DocBounds,
    FlattenOptions,
};
use crate::document::{CanvasColorMode, DocumentManager, ExpressionColor, LayerNodeMeta};
use crate::gpu::{CursorProOptions, GpuRenderer, RenderOutcome};
use crate::hit_test::SharedHitTest;
use crate::memory::{
    GpuPoolStats, InMemoryScratchBackend, MemoryBudgetConfig, ScratchBackend, TieredMemoryManager,
    ViewportFrustum,
};
use crate::natural_paint::{
    BristleRibbonSimulator, GpuBristleCapsule, RibbonMeshBuilder, RibbonVertex,
};
use crate::ring::{create_input_rings, InputConsumers, InputProducers, WakeSignal};
use crate::stroke::{
    polyline_to_bezier_segments, transform_screen_tilt_twist_to_doc, CommittedStrokePoint,
    CompiledCurveLut, CubicBezierSegment, DabInstance, GlobalPressureCurve, NativeStrokePipeline,
    PerspectiveRulerConfig, ShiftLine, StabilizerMode, StraightRulerConfig, StrokeDabGenerator,
    StrokePipelineConfig, StrokePoint, SymmetryBranch, SymmetryRulerConfig,
};
use crate::tiles::{RectI32, SparseLayerGrid, TileCoord, TileData, TileFormat, TileKind, TILE_SIZE};
use crate::types::{
    BrushParams, CameraState, CursorConfig, CursorRotationSource, CursorShape, EngineCommand,
    EngineDiagnostics, EngineEvent, GpuInitPreferences, InteractionPolicy, ModifierAction,
    NativeInputSample, NativeNavEvent, SurfaceTarget, ThumbnailUpdate, ViewportRect, WheelNavMode,
};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::RwLock;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

mod brush_prep;
mod collab_live;
mod krita_stroke;
mod quick_shape;
mod vector_lines;
pub use vector_lines::{VectorEdit, VectorEditMode, VectorEditResult};
mod cpu_mode;

#[cfg(not(target_os = "linux"))]
const CPU_INITIAL_PRESENT_LABEL: &str = "CPU raster → D3D11";
#[cfg(not(target_os = "linux"))]
const CPU_INITIAL_COMPOSITION_LABEL: &str = "DirectComposition (CPU compatibility renderer)";
#[cfg(target_os = "linux")]
const CPU_INITIAL_PRESENT_LABEL: &str = "CPU raster";
#[cfg(target_os = "linux")]
const CPU_INITIAL_COMPOSITION_LABEL: &str = "Linux (CPU compatibility renderer)";

/// Initial configuration when spawning an `ink-engine` instance.
pub struct EngineConfig {
    pub doc_width: u32,
    pub doc_height: u32,
    pub show_checkerboard: bool,
    pub matte_color: [f32; 4],
    pub memory_budget: MemoryBudgetConfig,
    pub scratch_backend: Option<Arc<dyn ScratchBackend>>,
    pub gpu_preferences: GpuInitPreferences,
    /// Also run the background shader prewarm for headless targets (always on for the
    /// visual target). Lets profilers measure the first stroke as a user would get it.
    pub prewarm_headless: bool,
    /// Largest attached display in physical pixels as the host sees it (0 = unknown: the
    /// engine's own probe is used, DXGI outputs on Windows). Linux hosts pass the GDK monitor
    /// size so 4K displays get the 8-bit compositor targets (`compositor::target_policy`).
    pub largest_display_pixels: u64,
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
            gpu_preferences: GpuInitPreferences::default(),
            prewarm_headless: false,
            largest_display_pixels: 0,
        }
    }
}

/// Lock-free performance & regression telemetry counters exposed on [`EngineHandle`].
#[derive(Debug, Default)]
pub struct EnginePerfCounters {
    /// Total batched GPU brush stamp dispatches (`stamp_gpu_stroke_dabs`, ribbon, natural paint, color mixing).
    pub stamp_dispatches: AtomicU64,
    /// Number of synchronous CPU PNG thumbnails encoded on the DX12 render thread during pen-up (target: 0).
    pub sync_render_thread_thumbnails: AtomicU64,
    /// Number of asynchronous thumbnails finished by the background thumbnail worker thread.
    pub async_thumbnails_completed: AtomicU64,

    // ---- Per-stage frame profiling (cumulative nanoseconds; see `EngineHandle::perf_stages`) ----
    /// Draining tablet rings: stabilizer, spline building and dab emission (excludes pen-up commit).
    pub ns_input: AtomicU64,
    /// Flushing batched dabs: tile binning, GPU stamp encoding and submission.
    pub ns_stroke_flush: AtomicU64,
    /// Waiting to acquire the swapchain backbuffer (VSync / frame-latency wait).
    pub ns_acquire: AtomicU64,
    /// Compositing the document frame and presenting it (CPU encode + submit + present).
    pub ns_render: AtomicU64,
    /// GPU completion wait after present (measured only while `gpu_sync_profiling` is on).
    pub ns_gpu_wait: AtomicU64,
    /// CPU part of `ns_render`: encoding the compositor passes.
    pub ns_composite_encode: AtomicU64,
    /// Pen-up stroke commit into the layer (tile commit, readback, undo snapshot).
    pub ns_commit: AtomicU64,
    /// Commit sub-phase: GPU tile commit + synchronous staging readback.
    pub ns_commit_readback: AtomicU64,
    /// Commit sub-phase: applying committed tiles to the CPU grid + CoW history (doc write lock).
    pub ns_commit_apply: AtomicU64,
    pub ns_commit_mipmaps: AtomicU64,
    /// Slowest single frame (acquire → present [→ GPU idle]).
    pub ns_frame_max: AtomicU64,
    /// Age of the newest pen sample of each frame when the display took the frame, and how many
    /// frames were measured.
    pub ns_input_to_refresh: AtomicU64,
    pub input_to_refresh_frames: AtomicU64,
    /// Frames timed for a refresh (see `frame_pacing`) that missed it.
    pub late_frames: AtomicU64,
    /// Refreshes without a new frame while frames followed each other (Wayland only).
    pub missed_refreshes: AtomicU64,
    /// Draws every frame right after the refresh instead of just before the next one.
    pub no_late_start: AtomicBool,
    /// Stamps every finished stroke again in full instead of only the tiles that changed.
    pub no_partial_restamp: AtomicBool,
    /// Strokes finished by redrawing only the changed tiles.
    pub partial_restamps: AtomicU64,
    pub profiled_frames: AtomicU64,
    pub profiled_commits: AtomicU64,
    /// Frames slower than one 60 Hz refresh (16.7 ms).
    pub frames_over_16ms: AtomicU64,
    /// Index (within the profiled window) of the slowest frame.
    pub max_frame_index: AtomicU64,
    /// When true, the render thread waits for the GPU after every present so `ns_gpu_wait`
    /// captures true GPU frame cost. Profiling only: it removes CPU/GPU overlap.
    pub gpu_sync_profiling: AtomicBool,
}

/// Snapshot of the per-stage frame profiling counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnginePerfStages {
    pub frames: u64,
    pub commits: u64,
    pub frames_over_16ms: u64,
    pub max_frame_index: u64,
    pub ns_input: u64,
    pub ns_stroke_flush: u64,
    pub ns_acquire: u64,
    pub ns_render: u64,
    pub ns_gpu_wait: u64,
    pub ns_composite_encode: u64,
    pub ns_commit: u64,
    pub ns_commit_readback: u64,
    pub ns_commit_apply: u64,
    pub ns_commit_mipmaps: u64,
    pub ns_frame_max: u64,
    pub ns_input_to_refresh: u64,
    pub input_to_refresh_frames: u64,
    pub late_frames: u64,
    pub missed_refreshes: u64,
}

#[inline]
fn add_elapsed_ns(counter: &AtomicU64, since: std::time::Instant) -> u64 {
    let ns = since.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    counter.fetch_add(ns, Ordering::Relaxed);
    ns
}

/// Snapshot of [`EnginePerfCounters`] for diagnostics and headless regression benchmarks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnginePerfSnapshot {
    pub stamp_dispatches: u64,
    pub sync_render_thread_thumbnails: u64,
    pub async_thumbnails_completed: u64,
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
    perf_counters: Arc<EnginePerfCounters>,
    stroke_active: Arc<AtomicBool>,
    has_selection_cache: Arc<AtomicBool>,
    dropped_events: Arc<AtomicU64>,
    #[cfg(test)]
    force_device_lost_test: Arc<std::sync::atomic::AtomicU8>,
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
        // Unbounded channel so lossless critical state events (`StrokeCommitted`, `HistoryChanged`,
        // `SelectionChanged`, `DeviceRecovered`, `ViewportInvalidated`, `ThumbnailsUpdated`) NEVER
        // drop; high-frequency telemetry (`PointerStat`, `Diagnostics`, non-commit `CameraChanged`)
        // is strictly capped at queue length 128 via `send_throttled_event`.
        let (event_tx, event_rx) = crossbeam_channel::unbounded::<EngineEvent>();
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
        let perf_counters = Arc::new(EnginePerfCounters::default());
        let stroke_active = Arc::new(AtomicBool::new(false));
        let has_selection_cache = Arc::new(AtomicBool::new(false));
        let dropped_events = Arc::new(AtomicU64::new(0));
        #[cfg(test)]
        let force_device_lost_test = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let running = Arc::new(AtomicBool::new(true));

        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<EngineDiagnostics, String>>(1);

        let wake_thread = Arc::clone(&wake);
        let hit_test_thread = hit_test.clone();
        let docs_thread = Arc::clone(&documents);
        let pool_stats_thread = Arc::clone(&gpu_pool_stats);
        let diag_thread = Arc::clone(&diagnostics);
        let perf_thread = Arc::clone(&perf_counters);
        let stroke_active_thread = Arc::clone(&stroke_active);
        let has_selection_thread = Arc::clone(&has_selection_cache);
        let dropped_events_thread = Arc::clone(&dropped_events);
        #[cfg(test)]
        let force_device_lost_thread = Arc::clone(&force_device_lost_test);
        let running_thread = Arc::clone(&running);

        let handle = std::thread::Builder::new()
            .name("inkstudio-gpu-engine".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                elevate_render_thread_priority();

                let is_visual_target = target.is_visual();
                let spawn_prewarm = is_visual_target || config.prewarm_headless;
                crate::compositor::target_policy::set_host_display_pixels(
                    config.largest_display_pixels,
                );
                let mut gpu_prefs = config.gpu_preferences;
                // `INK_ENGINE_BACKEND=cpu|warp|gpu` overrides the saved preference (diagnostics).
                gpu_prefs = gpu_prefs.with_env_backend_override();
                config.gpu_preferences = gpu_prefs;
                // Kept for the CPU fallback: `new_with_options` consumes the target.
                let cpu_target = target.clone();
                // A target without a CPU presenter always goes to the GPU: CPU mode there would
                // leave the canvas blank.
                let has_cpu_presenter = target.has_cpu_presenter();
                if !has_cpu_presenter {
                    gpu_prefs.force_cpu_renderer = false;
                    config.gpu_preferences = gpu_prefs;
                }
                let gpu_result: Result<GpuRenderer, String> = if gpu_prefs.force_cpu_renderer {
                    Err("CPU renderer requested (software compatibility mode)".to_string())
                } else {
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        GpuRenderer::new_with_options(
                            target,
                            config.doc_width,
                            config.doc_height,
                            vram_budget,
                            gpu_prefs,
                        )
                    })) {
                        Ok(res) => res,
                        Err(panic_payload) => Err(format!(
                            "DX12 GPU initialization panicked: {}",
                            panic_payload_message(&*panic_payload)
                        )),
                    }
                };
                // A window without a usable hardware DX12 adapter gets the CPU renderer instead
                // of a black canvas. Headless targets (tests, tools) keep reporting the error
                // unless CPU mode was asked for explicitly.
                let (renderer, cpu_backend) = match gpu_result {
                    Ok(r) => (Some(r), None),
                    Err(err)
                        if has_cpu_presenter && (is_visual_target || gpu_prefs.force_cpu_renderer) =>
                    {
                        if !gpu_prefs.force_cpu_renderer {
                            eprintln!("[ink-engine] DX12 unavailable ({err}); using the CPU renderer");
                        }
                        config.gpu_preferences.force_cpu_renderer = true;
                        let backend = crate::cpu::backend::CpuBackend::new(
                            &cpu_target,
                            config.doc_width,
                            config.doc_height,
                            err,
                        );
                        (None, Some(Box::new(backend)))
                    }
                    Err(err) => {
                        running_thread.store(false, Ordering::SeqCst);
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                drop(cpu_target);

                let initial_diag = if let Some(renderer) = renderer.as_ref() {
                    let pool_stats = renderer.gpu_pool_stats();
                    *pool_stats_thread.write() = pool_stats;
                    EngineDiagnostics {
                        ready: true,
                        adapter_name: renderer.adapter_name().to_string(),
                        backend: crate::gpu::GPU_BACKEND_LABEL.to_string(),
                        present_mode: renderer.present_mode_label().to_string(),
                        doc_width: config.doc_width,
                        doc_height: config.doc_height,
                        max_frame_latency: 1,
                        composition_mode: renderer.composition_mode_label().to_string(),
                        gpu_vram_used_bytes: pool_stats.used_bytes,
                        gpu_vram_budget_bytes: pool_stats.capacity_bytes,
                        gpu_tiles_resident: pool_stats.slots_used,
                        gpu_tiles_capacity: pool_stats.slots_capacity,
                        color_atlas_grows: renderer.color_atlas_grows(),
                        color_atlas_evictions: renderer.color_atlas_evictions(),
                        validation_error_count: renderer.validation_error_count(),
                        total_allocated_vram_bytes: renderer.total_allocated_vram_bytes(),
                        ..Default::default()
                    }
                } else {
                    EngineDiagnostics {
                        ready: true,
                        adapter_name: crate::cpu::CPU_ADAPTER_NAME.to_string(),
                        backend: crate::cpu::CPU_BACKEND_LABEL.to_string(),
                        present_mode: CPU_INITIAL_PRESENT_LABEL.to_string(),
                        doc_width: config.doc_width,
                        doc_height: config.doc_height,
                        max_frame_latency: 1,
                        composition_mode: CPU_INITIAL_COMPOSITION_LABEL.to_string(),
                        ..Default::default()
                    }
                };
                if let Ok(mut g) = diag_thread.lock() {
                    *g = initial_diag.clone();
                }
                let _ = event_tx.send(EngineEvent::Diagnostics(initial_diag.clone()));
                let _ = init_tx.send(Ok(initial_diag));

                // Pre-compile deferred shaders sequentially on a low-priority 8 MB-stack thread
                // AFTER splash handoff & initial frame presentation have settled!
                let mut renderer = renderer;
                match renderer.as_mut() {
                    Some(renderer) => {
                        set_render_thread_priority_for_adapter(renderer.is_software_adapter());
                        if spawn_prewarm && !renderer.is_software_adapter() {
                            renderer.spawn_background_prewarm(Arc::clone(&running_thread));
                        }
                    }
                    // The CPU renderer shares its cores with Rayon workers, DWM and input.
                    None => set_render_thread_priority_for_adapter(true),
                }

                let stroke_active_panic_guard = Arc::clone(&stroke_active_thread);
                let running_panic_guard = Arc::clone(&running_thread);
                let crash_event_tx = event_tx.clone();
                let mut state = EngineThreadState::new(
                    renderer,
                    cpu_backend,
                    is_visual_target,
                    config,
                    consumers,
                    cmd_rx,
                    event_tx,
                    wake_thread,
                    hit_test_thread,
                    docs_thread,
                    pool_stats_thread,
                    diag_thread,
                    perf_thread,
                    stroke_active_thread,
                    has_selection_thread,
                    dropped_events_thread,
                    #[cfg(test)]
                    force_device_lost_thread,
                    running_thread,
                );
                if let Err(panic_payload) =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        state.run_loop();
                    }))
                {
                    let panic_msg = panic_payload_message(&*panic_payload);
                    eprintln!("[ink-engine] Render loop panicked (stopping cleanly): {panic_msg}");
                    stroke_active_panic_guard.store(false, Ordering::SeqCst);
                    running_panic_guard.store(false, Ordering::SeqCst);
                    let _ = crash_event_tx.send(EngineEvent::EngineCrashed { message: panic_msg });
                }
            })
            .map_err(|e| format!("Failed to spawn ink-engine thread: {e}"))?;

        match init_rx.recv_timeout(Duration::from_secs(120)) {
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
                    perf_counters,
                    stroke_active,
                    has_selection_cache,
                    dropped_events,
                    #[cfg(test)]
                    force_device_lost_test,
                    running,
                    thread: Mutex::new(Some(handle)),
                },
                producers,
            )),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                running.store(false, Ordering::SeqCst);
                let _ = handle.join();
                Err("Timed out after 120s initializing wgpu DX12 engine thread".to_string())
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                running.store(false, Ordering::SeqCst);
                let _ = handle.join();
                Err("DX12 engine thread exited unexpectedly during initialization".to_string())
            }
        }
    }

    /// Sends a typed command to the engine thread and immediately wakes it.
    /// Single source of truth for synchronous `SharedHitTest` updates (zero duplicate locks!).
    pub fn send_command(&self, cmd: EngineCommand) {
        let cmd = match cmd {
            EngineCommand::SetViewport(vp) => {
                self.hit_test.set_viewport(vp);
                EngineCommand::SetViewport(vp)
            }
            EngineCommand::SetOccludedRects(rects) => {
                self.hit_test.set_occluded_rects(rects);
                EngineCommand::SetOccludedRects(Vec::new())
            }
            EngineCommand::SetVisible(vis) => {
                self.hit_test.set_visible(vis);
                EngineCommand::SetVisible(vis)
            }
            EngineCommand::SetInteractionPolicy(policy) => {
                self.hit_test.set_policy(policy);
                EngineCommand::SetInteractionPolicy(policy)
            }
            other => other,
        };
        let _ = self.cmd_tx.send(cmd);
        self.wake.wake();
    }

    pub fn hit_test(&self) -> SharedHitTest {
        self.hit_test.clone()
    }

    /// Lock-free check indicating whether a native GPU stroke is currently active or committing.
    #[inline]
    pub fn is_stroke_active(&self) -> bool {
        self.stroke_active.load(Ordering::Acquire)
    }

    /// Returns the shared lock-free `stroke_active` atomic flag for background tasks.
    pub fn stroke_active_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stroke_active)
    }

    /// Synchronous engine-thread stroke barrier: flushes (commits when `commit == true`) or
    /// cancels any active native GPU stroke and waits until the DX12 render thread acknowledges
    /// completion. Call BEFORE taking `documents.write()` in `undo`, `redo`, `delete_layer`,
    /// `merge_down`, `merge_folder`, `ingest_dirty_rect`, and collab tile mutations!
    pub fn barrier_flush_active_stroke(&self, commit: bool) {
        if !self.is_running() {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::BarrierFlushOrCancelStroke { commit, reply: tx });
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }

    /// Notifies the cached lock-free selection presence flag after external selection changes.
    #[inline]
    pub fn set_has_selection_hint(&self, has_selection: bool) {
        self.has_selection_cache
            .store(has_selection, Ordering::Release);
    }

    /// Returns total telemetry events shed due to consumer backpressure (reliable events never drop).
    #[inline]
    pub fn dropped_events_count(&self) -> u64 {
        self.dropped_events.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn simulate_device_lost_for_test(&self) {
        self.force_device_lost_test.store(1, Ordering::Release);
        self.wake.wake();
    }

    /// Makes the next render-loop pass panic, as wgpu-core does on a removed D3D12 device.
    #[cfg(test)]
    pub(crate) fn simulate_render_loop_panic_for_test(&self) {
        self.force_device_lost_test.store(2, Ordering::Release);
        self.wake.wake();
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

    /// Changes the lines of a vector layer, see [`VectorEdit`].
    pub fn vector_edit(&self, edit: VectorEdit) -> Result<VectorEditResult, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::VectorEdit { edit, reply: tx });
        rx.recv_timeout(Duration::from_secs(60))
            .map_err(|_| "Timed out waiting for VectorEdit".to_string())?
    }

    pub fn liquify_begin(
        &self,
        multi_layer: bool,
        layer_ids: Option<Vec<String>>,
    ) -> Result<Vec<String>, String> {
        self.liquify_begin_with_target(multi_layer, layer_ids, false)
    }

    pub fn liquify_begin_with_target(
        &self,
        multi_layer: bool,
        layer_ids: Option<Vec<String>>,
        target_mask: bool,
    ) -> Result<Vec<String>, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::LiquifyBegin {
            multi_layer,
            layer_ids,
            target_mask,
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
        self.transform_begin_with_options(mode, layer_ids, false)
    }

    pub fn transform_begin_with_options(
        &self,
        mode: crate::tools::TransformMode,
        layer_ids: Option<Vec<String>>,
        ignore_selection: bool,
    ) -> Result<crate::tools::TransformSessionSnapshot, String> {
        self.transform_begin_full(mode, layer_ids, ignore_selection, false)
    }

    pub fn transform_begin_full(
        &self,
        mode: crate::tools::TransformMode,
        layer_ids: Option<Vec<String>>,
        ignore_selection: bool,
        target_mask: bool,
    ) -> Result<crate::tools::TransformSessionSnapshot, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::TransformBegin {
            mode,
            layer_ids,
            ignore_selection,
            target_mask,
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

    /// Returns a lock-free snapshot of GPU stamp batching & async thumbnail counters.
    pub fn perf_snapshot(&self) -> EnginePerfSnapshot {
        EnginePerfSnapshot {
            stamp_dispatches: self.perf_counters.stamp_dispatches.load(Ordering::Relaxed),
            sync_render_thread_thumbnails: self
                .perf_counters
                .sync_render_thread_thumbnails
                .load(Ordering::Relaxed),
            async_thumbnails_completed: self
                .perf_counters
                .async_thumbnails_completed
                .load(Ordering::Relaxed),
        }
    }

    /// Returns cumulative per-stage frame timings since the last [`Self::reset_perf_stages`].
    pub fn perf_stages(&self) -> EnginePerfStages {
        let c = &self.perf_counters;
        EnginePerfStages {
            frames: c.profiled_frames.load(Ordering::Relaxed),
            commits: c.profiled_commits.load(Ordering::Relaxed),
            frames_over_16ms: c.frames_over_16ms.load(Ordering::Relaxed),
            max_frame_index: c.max_frame_index.load(Ordering::Relaxed),
            ns_input: c.ns_input.load(Ordering::Relaxed),
            ns_stroke_flush: c.ns_stroke_flush.load(Ordering::Relaxed),
            ns_acquire: c.ns_acquire.load(Ordering::Relaxed),
            ns_render: c.ns_render.load(Ordering::Relaxed),
            ns_gpu_wait: c.ns_gpu_wait.load(Ordering::Relaxed),
            ns_composite_encode: c.ns_composite_encode.load(Ordering::Relaxed),
            ns_commit: c.ns_commit.load(Ordering::Relaxed),
            ns_commit_readback: c.ns_commit_readback.load(Ordering::Relaxed),
            ns_commit_apply: c.ns_commit_apply.load(Ordering::Relaxed),
            ns_commit_mipmaps: c.ns_commit_mipmaps.load(Ordering::Relaxed),
            ns_frame_max: c.ns_frame_max.load(Ordering::Relaxed),
            ns_input_to_refresh: c.ns_input_to_refresh.load(Ordering::Relaxed),
            input_to_refresh_frames: c.input_to_refresh_frames.load(Ordering::Relaxed),
            late_frames: c.late_frames.load(Ordering::Relaxed),
            missed_refreshes: c.missed_refreshes.load(Ordering::Relaxed),
        }
    }

    /// Turns the late frame start off or on, to compare pen latency with and without it.
    pub fn set_late_frame_start(&self, enabled: bool) {
        self.perf_counters.no_late_start.store(!enabled, Ordering::Relaxed);
    }

    /// Turns redrawing only the changed tiles at pen-up off or on, to compare both ways.
    pub fn set_partial_restamp(&self, enabled: bool) {
        self.perf_counters.no_partial_restamp.store(!enabled, Ordering::Relaxed);
    }

    /// Strokes finished by redrawing only the tiles that changed at pen-up.
    pub fn partial_restamps(&self) -> u64 {
        self.perf_counters.partial_restamps.load(Ordering::Relaxed)
    }

    pub fn reset_perf_stages(&self) {
        let c = &self.perf_counters;
        for a in [
            &c.profiled_frames,
            &c.profiled_commits,
            &c.frames_over_16ms,
            &c.max_frame_index,
            &c.ns_input,
            &c.ns_stroke_flush,
            &c.ns_acquire,
            &c.ns_render,
            &c.ns_gpu_wait,
            &c.ns_composite_encode,
            &c.ns_commit,
            &c.ns_commit_readback,
            &c.ns_commit_apply,
            &c.ns_commit_mipmaps,
            &c.ns_frame_max,
            &c.ns_input_to_refresh,
            &c.input_to_refresh_frames,
            &c.late_frames,
            &c.missed_refreshes,
        ] {
            a.store(0, Ordering::Relaxed);
        }
    }

    /// Profiling only: makes the render thread wait for GPU completion after each present.
    pub fn set_gpu_sync_profiling(&self, enabled: bool) {
        self.perf_counters
            .gpu_sync_profiling
            .store(enabled, Ordering::Relaxed);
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

    /// Linux: the canvas viewport frame as shown on screen, as `(width, height, bgra8)` with
    /// tightly packed opaque rows. A GPU renderer reads back the next frame it renders, so an
    /// idle canvas is redrawn once for it; the CPU renderer copies its last frame.
    #[cfg(target_os = "linux")]
    pub fn capture_viewport_frame(&self, timeout: Duration) -> Result<(u32, u32, Vec<u8>), String> {
        if !self.is_running() {
            return Err("Native engine is not running".to_string());
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send_command(EngineCommand::CaptureViewportFrame { reply: tx });
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                Err("Timed out waiting for the canvas frame".to_string())
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                Err("The canvas renderer was reset before the frame was captured".to_string())
            }
        }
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

/// Above-normal priority helps a hardware GPU get its command lists on time. On WARP the render
/// thread IS the rasterizer's feeder and its worker threads, DWM and input all need those same
/// cores, so give the CPU back.
#[cfg(target_os = "windows")]
fn set_render_thread_priority_for_adapter(is_software_adapter: bool) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL,
    };
    let priority = if is_software_adapter {
        THREAD_PRIORITY_NORMAL
    } else {
        THREAD_PRIORITY_ABOVE_NORMAL
    };
    unsafe {
        SetThreadPriority(GetCurrentThread(), priority);
    }
}

#[cfg(not(target_os = "windows"))]
fn set_render_thread_priority_for_adapter(_is_software_adapter: bool) {}

/// Wraps an angle in degrees into `(-180, 180]`.
fn normalize_angle_deg(deg: f32) -> f32 {
    let mut a = deg % 360.0;
    if a > 180.0 {
        a -= 360.0;
    }
    if a <= -180.0 {
        a += 360.0;
    }
    a
}

/// Exact unique raster tile coords a stroke commit changed (deltas + tiles that became empty),
/// sorted row-major. Mask / impasto deltas are excluded: they never travel as raster tiles.
/// Tiles a peer changed since this stroke first touched them, in their current state without the
/// stroke.
fn tiles_changed_under_stroke(
    layer: &crate::document::LayerNode,
    stroke: &ActiveGpuStroke,
) -> HashMap<TileCoord, Option<Arc<TileData>>> {
    let grid = &layer.grid;
    let now = |c| match stroke.is_mask_stroke {
        true => grid.mask_without_live_stroke(c),
        false => grid.tile_without_live_stroke(c),
    };
    stroke
        .before_epochs
        .iter()
        .filter(|(c, &seen)| layer.grid.remote_epochs.get(c).copied().unwrap_or(0) != seen)
        .map(|(&c, _)| (c, now(c)))
        .collect()
}

pub(crate) fn stroke_touched_raster_coords(
    deltas: &[crate::tiles::CowTileDelta],
    cleared: &[TileCoord],
) -> Vec<TileCoord> {
    let mut out: Vec<TileCoord> = deltas
        .iter()
        .filter(|d| d.kind == TileKind::Raster)
        .map(|d| d.coord)
        .chain(cleared.iter().copied())
        .collect();
    out.sort_unstable_by_key(|c| (c.ty, c.tx));
    out.dedup();
    out
}

/// Returns true when a non-mask native brush stroke is allowed to commit raw raster pixels onto
/// `layer`'s tiles in `finish_and_commit_gpu_stroke_inner`. Stroke-backed Vector layers
/// (`vector_strokes.is_some()`) are committed by `finish_vector_stroke` before that path runs,
/// while legacy pixel-only Vector layers (`vector_strokes.is_none()`) still commit here.
#[inline]
fn can_paint_layer_pixels(layer: &crate::document::LayerNode) -> bool {
    matches!(
        layer.meta.layer_type,
        crate::document::LayerType::Raster | crate::document::LayerType::Frame
    ) || (layer.meta.layer_type == crate::document::LayerType::Vector
        && layer.meta.vector_strokes.is_none())
}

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
    /// Imported Krita brush, painted on the CPU.
    Krita(krita_stroke::KritaPen),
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
    /// Mirrored / rotated secondary symmetry branches captured at stroke start (empty when off).
    symmetry_branches: Vec<SymmetryBranch>,
    /// Dabs stamped so far, so the pen-up can redraw only what it changes. Kept when
    /// [`Self::keeps_drawn_dabs`] says they describe the drawn pixels exactly.
    drawn_dabs: Vec<GpuBrushDab>,
    /// Same as [`Self::drawn_dabs`] for the second tip of a dual brush.
    drawn_secondary_dabs: Vec<GpuBrushDab>,
    /// How many of the two lists above each frame stamped.
    drawn_batches: Vec<[usize; 2]>,
    /// Lazy Copy-on-Write tile snapshots captured BEFORE the first dab touches `(tx, ty)`.
    before_tiles: HashMap<TileCoord, Option<Arc<TileData>>>,
    /// Lazy Copy-on-Write mask tile snapshots when `is_mask_stroke == true`.
    before_mask_tiles: HashMap<TileCoord, Option<Arc<TileData>>>,
    /// `remote_epochs[coord]` captured together with the first-touch `before_*` snapshot. The
    /// committed deltas record THIS epoch, so a peer tile that lands while the pen is down makes
    /// the tile count as contested for selective undo (instead of being wiped by Ctrl+Z).
    before_epochs: HashMap<TileCoord, u64>,
}

impl ActiveGpuStroke {
    /// A stroke that is not stamped again at pen-up has no use for the list.
    fn keeps_drawn_dabs(&self) -> bool {
        matches!(self.kind, ActiveStrokeKind::Stamp)
            && self.brush.requires_finalize_reraster()
            && self.brush.wash().is_none()
    }

    /// Turns the dabs of one frame into the ones that get stamped: merges those of a heavy Clip
    /// Studio brush and adds the symmetry copies.
    fn shape_batch(&self, primary: &mut Vec<GpuBrushDab>, secondary: &mut Vec<GpuBrushDab>) {
        if self.brush.csp_rules && self.brush.wash().is_none() {
            let budget = DAB_BATCH_PIXELS / (1 + self.symmetry_branches.len()) as f64;
            let builds_up = self.brush.blend_tips_mode == CspBlendTipsMode::Normal;
            merge_overlapping_dabs(primary, budget, builds_up);
            merge_overlapping_dabs(secondary, budget, true);
        }
        EngineThreadState::expand_dabs_for_symmetry(primary, &self.symmetry_branches);
        EngineThreadState::expand_dabs_for_symmetry(secondary, &self.symmetry_branches);
    }

    /// [`Self::shape_batch`] over a whole stroke, split into the frames it was drawn in, so equal
    /// dabs give equal pixels. Dabs that no frame has drawn yet form the last batch.
    fn shape_like_drawn(
        &self,
        primary: &[GpuBrushDab],
        secondary: &[GpuBrushDab],
    ) -> [Vec<GpuBrushDab>; 2] {
        let mut out = [Vec::with_capacity(primary.len()), Vec::with_capacity(secondary.len())];
        let (mut p_rest, mut s_rest) = (primary, secondary);
        for [p_len, s_len] in self.drawn_batches.iter().copied().chain([[usize::MAX; 2]]) {
            let (p, p_next) = p_rest.split_at(p_len.min(p_rest.len()));
            let (s, s_next) = s_rest.split_at(s_len.min(s_rest.len()));
            (p_rest, s_rest) = (p_next, s_next);
            let (mut p, mut s) = (p.to_vec(), s.to_vec());
            self.shape_batch(&mut p, &mut s);
            out[0].append(&mut p);
            out[1].append(&mut s);
        }
        out
    }
}

/// Longest side of layer thumbnails when the app has not asked for larger ones.
pub const DEFAULT_THUMBNAIL_DIM: u32 = 64;
const MAX_THUMBNAIL_DIM: u32 = 512;
static THUMBNAIL_DIM: AtomicU32 = AtomicU32::new(DEFAULT_THUMBNAIL_DIM);

/// Longest side in pixels of the layer and mask thumbnails that are rendered from now on.
pub fn thumbnail_dim() -> u32 {
    THUMBNAIL_DIM.load(Ordering::Relaxed)
}

/// Sets [`thumbnail_dim`], for layer lists that show large previews.
pub fn set_thumbnail_dim(dim: u32) {
    THUMBNAIL_DIM.store(dim.clamp(DEFAULT_THUMBNAIL_DIM, MAX_THUMBNAIL_DIM), Ordering::Relaxed);
}

/// Lightweight metadata-only thumbnail job (ZERO `layer.grid.tiles` HashMap clone on pen-up!).
struct ThumbnailJob {
    doc_id: String,
    layer_id: String,
    doc_w: u32,
    doc_h: u32,
    layer_version: u64,
    is_mask: bool,
}

fn spawn_thumbnail_worker(
    documents: Arc<RwLock<DocumentManager>>,
    event_tx: Sender<EngineEvent>,
    perf_counters: Arc<EnginePerfCounters>,
) -> (Option<Sender<ThumbnailJob>>, Option<JoinHandle<()>>) {
    let (tx, rx) = crossbeam_channel::unbounded::<ThumbnailJob>();
    let worker = std::thread::Builder::new()
        .name("inkstudio-thumbnail-worker".to_string())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                // Coalesce/debounce rapid consecutive pen-ups for the same (doc, layer, is_mask)
                let mut latest: HashMap<(String, String, bool), ThumbnailJob> = HashMap::new();
                latest.insert(
                    (first.doc_id.clone(), first.layer_id.clone(), first.is_mask),
                    first,
                );
                while let Ok(next) = rx.try_recv() {
                    latest.insert(
                        (next.doc_id.clone(), next.layer_id.clone(), next.is_mask),
                        next,
                    );
                }

                for (_, job) in latest {
                    // Snapshot Arc<TileData> refs under a brief off-render-thread read lock ONLY
                    // once per coalesced job (zero HashMap clone on the DX12 render thread!).
                    let snap = {
                        let mgr = documents.read();
                        let scratch = Arc::clone(mgr.scratch_backend());
                        mgr.get_document(&job.doc_id)
                            .and_then(|doc| doc.layer(&job.layer_id))
                            .and_then(|l| {
                                if l.grid.layer_version != job.layer_version {
                                    return None;
                                }
                                let tiles = if job.is_mask {
                                    l.grid.mask_tiles.clone()
                                } else {
                                    l.grid.tiles.clone()
                                };
                                let tint = if job.is_mask {
                                    None
                                } else {
                                    crate::io::compositor_cpu::extract_layer_tint(l)
                                };
                                Some((tiles, l.grid.mask_default_value, tint, scratch))
                            })
                    };
                    let Some((tiles, mask_default_value, tint, scratch)) = snap else {
                        continue;
                    };

                    let thumb_dim = thumbnail_dim();
                    let encoded = if job.is_mask {
                        crate::io::compositor_cpu::render_mask_thumbnail_rgba_from_tiles(
                            &tiles,
                            mask_default_value,
                            job.doc_w,
                            job.doc_h,
                            thumb_dim,
                            thumb_dim,
                            Some(scratch.as_ref()),
                        )
                        .and_then(|(tw, th, rgba)| {
                            crate::io::png_codec::encode_rgba8_to_png(tw, th, &rgba)
                        })
                        .map(|png| crate::io::png_codec::png_bytes_to_data_url(&png))
                        .ok()
                    } else {
                        crate::io::compositor_cpu::render_layer_thumbnail_rgba_from_tiles(
                            &tiles,
                            tint,
                            job.doc_w,
                            job.doc_h,
                            thumb_dim,
                            thumb_dim,
                            Some(scratch.as_ref()),
                        )
                        .and_then(|(tw, th, rgba)| {
                            crate::io::png_codec::encode_rgba8_to_png(tw, th, &rgba)
                        })
                        .map(|png| crate::io::png_codec::png_bytes_to_data_url(&png))
                        .ok()
                    };

                    let Some(url) = encoded else {
                        continue;
                    };

                    // Brief write lock ONLY to store finished URL if layer version hasn't moved on
                    {
                        let mut mgr = documents.write();
                        if let Some(doc) = mgr.get_document_mut(&job.doc_id) {
                            if let Some(l) = doc.layer_mut(&job.layer_id) {
                                if l.grid.layer_version == job.layer_version {
                                    if job.is_mask {
                                        l.meta.mask_thumbnail_url = Some(url.clone());
                                    } else {
                                        l.meta.thumbnail_url = Some(url.clone());
                                    }
                                }
                            }
                        }
                    }

                    perf_counters
                        .async_thumbnails_completed
                        .fetch_add(1, Ordering::Relaxed);

                    let update = if job.is_mask {
                        ThumbnailUpdate {
                            layer_id: job.layer_id,
                            thumbnail_url: None,
                            mask_thumbnail_url: Some(url),
                        }
                    } else {
                        ThumbnailUpdate {
                            layer_id: job.layer_id,
                            thumbnail_url: Some(url),
                            mask_thumbnail_url: None,
                        }
                    };
                    // Lossless reliable state event (unbounded channel)
                    let _ = event_tx.send(EngineEvent::ThumbnailsUpdated {
                        doc_id: job.doc_id,
                        updates: vec![update],
                    });
                }
            }
        })
        .ok();
    match worker {
        Some(handle) => (Some(tx), Some(handle)),
        None => (None, None),
    }
}

/// Spawns the off-render-thread tiered memory budget worker so LZ4 compression and L3 scratch
/// disk arena paging NEVER execute inside `documents.write()` or stall the DX12 render thread.
fn spawn_memory_pager_worker(
    documents: Arc<RwLock<DocumentManager>>,
    stroke_active: Arc<AtomicBool>,
) -> (Option<Sender<()>>, Option<JoinHandle<()>>) {
    let (tx, rx) = crossbeam_channel::bounded::<()>(1);
    let worker = std::thread::Builder::new()
        .name("inkstudio-memory-pager".to_string())
        .spawn(move || {
            const IDLE_LZ4_INTERVAL: Duration = Duration::from_millis(1500);
            const IDLE_LZ4_BATCH_TILES: usize = 128;
            const IDLE_LZ4_MAX_BATCHES_PER_WAKE: usize = 8;

            let run_idle_lz4 = |max_batches: usize| {
                for _ in 0..max_batches {
                    if stroke_active.load(Ordering::Acquire) || !rx.is_empty() {
                        break;
                    }
                    let idle_plan = {
                        let mgr = documents.read();
                        mgr.plan_idle_lz4_demotions(IDLE_LZ4_BATCH_TILES)
                    };
                    let Some(plan) = idle_plan else {
                        break;
                    };
                    match TieredMemoryManager::execute_demotion_plan(plan) {
                        Ok(batch) => {
                            let newly_incompressible =
                                documents.read().finalize_executed_demotions(&batch);
                            if batch.replacements.is_empty() {
                                if newly_incompressible == 0 {
                                    break;
                                }
                                continue;
                            }
                            if !stroke_active.load(Ordering::Acquire) {
                                let mut mgr = documents.write();
                                let _ = mgr.apply_executed_demotions(batch);
                            }
                        }
                        Err(err) => {
                            eprintln!("[ink-engine] idle LZ4 compression failed: {err}");
                            break;
                        }
                    }
                }
            };

            loop {
                let is_idle_tick = match rx.recv_timeout(IDLE_LZ4_INTERVAL) {
                    Ok(()) => {
                        while rx.try_recv().is_ok() {}
                        false
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => true,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                };

                if stroke_active.load(Ordering::Acquire) {
                    continue;
                }

                if is_idle_tick {
                    // Proactive idle L2 LZ4 compression of cold unshared history / hidden /
                    // inactive-tab / excess non-active raw tiles in bounded parallel off-lock
                    // batches (reclaims 8x-12x RAM even well below 80% of a 16-32 GB budget).
                    run_idle_lz4(IDLE_LZ4_MAX_BATCHES_PER_WAKE);
                    continue;
                }

                // Phase 1: Microsecond read-only scan under `documents.read()`
                let plan = {
                    let mgr = documents.read();
                    mgr.plan_memory_budget_demotions()
                };

                // Phase 2: ZERO locks held during LZ4 compression and L3 arena disk I/O!
                let ran_budget_plan = if let Some(plan) = plan {
                    match TieredMemoryManager::execute_demotion_plan(plan) {
                        Ok(batch) => {
                            documents.read().finalize_executed_demotions(&batch);
                            // Phase 3: Microsecond write lock to swap ONLY unmodified Arcs
                            if !batch.replacements.is_empty() && !stroke_active.load(Ordering::Acquire) {
                                let mut mgr = documents.write();
                                let _ = mgr.apply_executed_demotions(batch);
                            }
                        }
                        Err(err) => {
                            eprintln!("[ink-engine] background memory pager failed: {err}");
                        }
                    }
                    true
                } else {
                    false
                };

                // Phase 4: Reclaim dead/orphaned L3 scratch arena blocks off-lock
                let (live_paged, scratch) = {
                    let mgr = documents.read();
                    (mgr.collect_live_paged_keys(), Arc::clone(mgr.scratch_backend()))
                };
                for (session_id, live_keys) in live_paged {
                    let _ = scratch.retain_session_tiles(&session_id, &live_keys);
                }

                // Don't starve cold history LZ4 compression during continuous drawing!
                // When below the 80% hard budget, still compress 2 fast parallel batches (~10 ms)
                // of newly-cold history tiles if the user isn't mid-stroke.
                if !ran_budget_plan && !stroke_active.load(Ordering::Acquire) {
                    run_idle_lz4(2);
                }
            }
        })
        .ok();
    match worker {
        Some(handle) => (Some(tx), Some(handle)),
        None => (None, None),
    }
}

/// Maximum gap between two consecutive rendered frames to count as an active continuous
/// frame interval (gaps >= 150 ms are on-demand idle pauses and must never drag FPS down).
const ACTIVE_FRAME_GAP_THRESHOLD_MS: f64 = 150.0;
/// Time since the last rendered frame after which the HUD enters explicit Idle state.
const IDLE_DISPLAY_TIMEOUT_MS: f64 = 350.0;
/// Hysteresis delay before aggressively trimming baked compositor stacks / bg_cache on idle
/// (keeps caches warm across short 0.5–15s pauses between strokes!).
const IDLE_VRAM_TRIM_HYSTERESIS_MS: f64 = 20_000.0;
/// Post-camera-settle delay before warming the 3-slice compositor stack cache so next pen-down
/// after pan/zoom never hitches.
const CAMERA_SETTLE_WARMUP_DELAY_MS: f64 = 120.0;
/// Soft queue depth cap for lossy/coalesced high-frequency telemetry (reliable events never drop).
const TELEMETRY_QUEUE_SOFT_CAP: usize = 128;
/// Upper cap for reported active display FPS.
const MAX_DISPLAY_FPS: f32 = 240.0;

/// Owns the live `GpuRenderer` while allowing device-lost recovery to drop the old DX12 device,
/// swapchain, atlases, and compositor targets BEFORE constructing the replacement (preventing 2× VRAM spikes).
struct RendererSlot(Option<GpuRenderer>);

impl RendererSlot {
    #[inline]
    fn is_present(&self) -> bool {
        self.0.is_some()
    }
}

impl std::ops::Deref for RendererSlot {
    type Target = GpuRenderer;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.0
            .as_ref()
            .expect("GpuRenderer must be present during active engine loop")
    }
}

impl std::ops::DerefMut for RendererSlot {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
            .as_mut()
            .expect("GpuRenderer must be present during active engine loop")
    }
}

struct EngineThreadState {
    renderer: RendererSlot,
    /// CPU compatibility backend (`crate::cpu`). When `Some`, the renderer slot stays empty and
    /// every frame, stroke and offscreen render runs on the CPU (see `engine/cpu_mode.rs`).
    cpu: Option<Box<crate::cpu::backend::CpuBackend>>,
    is_visual_target: bool,
    gpu_preferences: GpuInitPreferences,
    pending_recovery: Option<(u32, u32, u64, SurfaceTarget)>,
    pending_vram_budget: Option<u64>,
    viewport_commit_pending: bool,
    consumers: InputConsumers,
    cmd_rx: Receiver<EngineCommand>,
    event_tx: Sender<EngineEvent>,
    wake: Arc<WakeSignal>,
    hit_test: SharedHitTest,
    documents: Arc<RwLock<DocumentManager>>,
    shared_pool_stats: Arc<RwLock<GpuPoolStats>>,
    shared_diag: Arc<Mutex<EngineDiagnostics>>,
    perf_counters: Arc<EnginePerfCounters>,
    stroke_active: Arc<AtomicBool>,
    has_selection_cache: Arc<AtomicBool>,
    dropped_events: Arc<AtomicU64>,
    #[cfg(test)]
    force_device_lost_test: Arc<std::sync::atomic::AtomicU8>,
    running: Arc<AtomicBool>,
    thumb_tx: Option<Sender<ThumbnailJob>>,
    thumb_worker: Option<JoinHandle<()>>,
    memory_pager_tx: Option<Sender<()>>,
    memory_pager_worker: Option<JoinHandle<()>>,
    collab_points_enabled: bool,
    /// Live stroke being streamed to collaborators (see `engine/collab_live.rs`).
    collab_live: Option<collab_live::CollabLiveStroke>,
    deferred_readback_cmds: VecDeque<EngineCommand>,
    /// Ephemeral brush tip/paper CPU cache snapshot extracted from `TipTextureCache` ONLY while
    /// a lost DX12 device is being dropped and rebuilt (`None` during normal operation — zero
    /// duplicate RAM vs `TipTextureCache`'s single bounded LRU CPU store!).
    pending_recovery_brush_cache: Option<crate::brush::TipCpuCacheSnapshot>,

    viewport: ViewportRect,
    visible: bool,
    show_checkerboard: bool,
    matte_color: [f32; 4],
    display_config: CompositorDisplayConfig,
    camera: CameraState,
    cursor_cfg: CursorConfig,
    cursor_pro_options: CursorProOptions,
    brush_params: BrushParams,
    full_brush: NativeBrushConfig,
    /// Textures and stroke memory of `full_brush` (see `engine/brush_prep.rs`).
    brush_prep: brush_prep::BrushPrep,
    mask_mode: bool,
    brush_pressure_lut: Option<CompiledCurveLut>,
    global_pressure_curve: GlobalPressureCurve,
    global_pressure_lut: Option<CompiledCurveLut>,
    straight_ruler: Option<StraightRulerConfig>,
    perspective_ruler: Option<PerspectiveRulerConfig>,
    symmetry_ruler: Option<SymmetryRulerConfig>,
    policy: InteractionPolicy,

    // QuickShape (see `engine/quick_shape.rs`)
    quick_shape_enabled: bool,
    quick_shape_counter: u32,
    quick_shape: Option<quick_shape::QuickShapeStroke>,
    quick_shape_style: NativeInputSample,
    quick_shape_replay: Option<quick_shape::QuickShapeReplay>,
    /// Unfinished change of vector lines that is shown on the canvas.
    vector_session: Option<vector_lines::VectorSession>,
    vector_eraser_mode: crate::tools::vector_lines::VectorEraserMode,

    navigator: NativeCameraNavigator,
    stylus_nav_backend: u8,

    // Phase 4 full native stroke & GPU brush state
    stroke_pipeline: NativeStrokePipeline,
    active_gpu_stroke: Option<ActiveGpuStroke>,
    /// Paint of the active stroke when it uses an imported Krita brush.
    krita_stroke: Option<Box<krita_stroke::PortStroke>>,
    frame_dirty_doc_bounds: Option<DocBounds>,
    last_stroke_end_point: Option<StrokePoint>,
    stroke_id_counter: u64,
    /// True strictly while a DXGI swapchain backbuffer is acquired (`acquire_frame_target..present`).
    /// Pen-up commits triggered during post-acquire drain are deferred until right after `present()`.
    inside_acquired_frame: bool,
    pending_post_present_commit_ms: Option<f64>,

    // Per-frame stroke batching scratch buffers (flushed ONCE right before render_and_present,
    // or immediately before pen-up / stroke-cancel so 200-300 Hz packets = 1 GPU submit/frame!)
    pending_stamp_primary_dabs: Vec<GpuBrushDab>,
    pending_stamp_secondary_dabs: Vec<GpuBrushDab>,
    pending_cmix_dabs: Vec<GpuBrushDab>,
    pending_cmix_secondary_dabs: Vec<GpuBrushDab>,
    pending_np_pts: Vec<StrokePoint>,
    pending_np_capsules: Vec<GpuBristleCapsule>,
    pending_ribbon_pts: Vec<StrokePoint>,

    // Legacy fallback for document-less Phase 1 PoC harness only
    legacy_stroke_gen: StrokeDabGenerator,
    legacy_pending_dabs: Vec<DabInstance>,
    merged_samples: Vec<NativeInputSample>,
    stashed_nav_events: VecDeque<NativeNavEvent>,

    cursor_local_phys: Option<(f32, f32)>,
    cursor_over_occluded: bool,
    /// Last uploaded brush-tip cursor silhouette (re-applied after device-loss recovery).
    cursor_shape: Option<Box<CursorShape>>,
    /// Live cursor rotation (canvas-space degrees) for rotating brushes.
    cursor_dyn_angle_deg: f32,
    cursor_dyn_has_angle: bool,
    /// Local-phys anchor of the last direction sample (direction-following cursors).
    cursor_dir_anchor: Option<(f32, f32)>,
    last_tablet_sample_ms: f64,
    last_wintab_sample_ms: f64,
    /// Owning input backend for the currently active stroke: 0=none, 1=wintab, 2=windows-ink, 3=mouse.
    active_stroke_backend: u8,
    /// `(timestamp_ms, phys_x, phys_y)` of an active `MouseDraw` (`backend == 3`) stroke start,
    /// used to cancel a raced 100%-pressure mouse echo if a real stylus `phase == 1` arrives
    /// immediately afterward at the same contact point.
    active_mouse_stroke_start: Option<(f64, f32, f32)>,

    // Throttling, frame pacing & telemetry
    dirty: bool,
    pending_doc_sync: bool,
    pending_camera_emit: bool,
    pending_camera_commit: bool,
    pending_wheel_commit_deadline_ms: Option<f64>,
    camera_settle_warmup_deadline_ms: Option<f64>,
    skipped_retry_after_ms: f64,
    compositor_trimmed_since_last_present: bool,
    deep_idle_trimmed_since_last_present: bool,
    needs_idle_gpu_poll: bool,
    last_camera_emit_ms: f64,
    last_diag_emit_ms: f64,
    last_pointer_stat_ms: f64,
    latest_pointer_doc: Option<(i32, i32)>,
    latest_pointer_pressure: f32,
    pointer_stat_dirty: bool,

    newest_input_timestamp_ms: f64,
    ema_frame_time_ms: f32,
    ema_input_latency_ms: f32,
    frame_pacer: crate::frame_pacing::FramePacer,
    /// Newest pen sample of the frame waiting for its refresh.
    presented_input_ms: f64,
    ema_sync_readback_ms: f32,
    last_present_ms: f64,
    ema_active_frame_interval_ms: f32,
    active_interval_count: u32,
    measured_fps: f32,
    was_idle_diag: bool,
    total_frames: u64,
    active_stroke_dabs: u64,
    device_lost_recoveries: u32,
    consecutive_zero_frame_recoveries: u32,
    last_device_lost_reason: String,
    /// Message of a render-loop panic caught since the last recovery (folded into the reason).
    pending_loss_panic: Option<String>,
    /// Timestamps (ms) of recent render-loop panics, for the panic-storm circuit breaker.
    recent_loop_panics_ms: VecDeque<f64>,
    /// Timestamps (ms) of recent DX12 device-lost recoveries (session-wide WARP fallback guard).
    recent_device_lost_ms: VecDeque<f64>,
    /// Device rebuild attempts that failed in a row (reset by a successful rebuild).
    consecutive_failed_rebuilds: u32,
    /// Set when recovery is hopeless: `run_loop` reports it as `EngineCrashed` and stops, so the
    /// UI shows the recovery banner instead of a silent black canvas or an endless reset loop.
    fatal_stop_reason: Option<String>,
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

impl EngineThreadState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        renderer: Option<GpuRenderer>,
        cpu: Option<Box<crate::cpu::backend::CpuBackend>>,
        is_visual_target: bool,
        config: EngineConfig,
        consumers: InputConsumers,
        cmd_rx: Receiver<EngineCommand>,
        event_tx: Sender<EngineEvent>,
        wake: Arc<WakeSignal>,
        hit_test: SharedHitTest,
        documents: Arc<RwLock<DocumentManager>>,
        shared_pool_stats: Arc<RwLock<GpuPoolStats>>,
        shared_diag: Arc<Mutex<EngineDiagnostics>>,
        perf_counters: Arc<EnginePerfCounters>,
        stroke_active: Arc<AtomicBool>,
        has_selection_cache: Arc<AtomicBool>,
        dropped_events: Arc<AtomicU64>,
        #[cfg(test)] force_device_lost_test: Arc<std::sync::atomic::AtomicU8>,
        running: Arc<AtomicBool>,
    ) -> Self {
        let now = clock::now_ms();
        let default_params = BrushParams::default();
        let full_brush = NativeBrushConfig::from_basic_params(&default_params);
        let (thumb_tx, thumb_worker) = spawn_thumbnail_worker(
            Arc::clone(&documents),
            event_tx.clone(),
            Arc::clone(&perf_counters),
        );
        let (memory_pager_tx, memory_pager_worker) =
            spawn_memory_pager_worker(Arc::clone(&documents), Arc::clone(&stroke_active));
        Self {
            renderer: RendererSlot(renderer),
            cpu,
            is_visual_target,
            gpu_preferences: config.gpu_preferences,
            pending_recovery: None,
            pending_vram_budget: None,
            viewport_commit_pending: false,
            consumers,
            cmd_rx,
            event_tx,
            wake,
            hit_test,
            documents,
            shared_pool_stats,
            shared_diag,
            perf_counters,
            stroke_active,
            has_selection_cache,
            dropped_events,
            #[cfg(test)]
            force_device_lost_test,
            running,
            thumb_tx,
            thumb_worker,
            memory_pager_tx,
            memory_pager_worker,
            collab_points_enabled: false,
            collab_live: None,
            deferred_readback_cmds: VecDeque::new(),
            pending_recovery_brush_cache: None,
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
            cursor_pro_options: CursorProOptions::default(),
            brush_params: default_params,
            full_brush,
            brush_prep: brush_prep::BrushPrep::default(),
            mask_mode: false,
            brush_pressure_lut: None,
            global_pressure_curve: GlobalPressureCurve::default(),
            global_pressure_lut: None,
            straight_ruler: None,
            perspective_ruler: None,
            symmetry_ruler: None,
            policy: InteractionPolicy::default(),
            quick_shape_enabled: false,
            quick_shape_counter: 0,
            quick_shape: None,
            quick_shape_style: NativeInputSample::default(),
            quick_shape_replay: None,
            vector_session: None,
            vector_eraser_mode: Default::default(),
            navigator: NativeCameraNavigator::default(),
            stylus_nav_backend: 0,
            stroke_pipeline: NativeStrokePipeline::new(),
            active_gpu_stroke: None,
            krita_stroke: None,
            frame_dirty_doc_bounds: None,
            last_stroke_end_point: None,
            stroke_id_counter: 1,
            inside_acquired_frame: false,
            pending_post_present_commit_ms: None,
            pending_stamp_primary_dabs: Vec::with_capacity(256),
            pending_stamp_secondary_dabs: Vec::with_capacity(128),
            pending_cmix_dabs: Vec::with_capacity(128),
            pending_cmix_secondary_dabs: Vec::with_capacity(128),
            pending_np_pts: Vec::with_capacity(64),
            pending_np_capsules: Vec::with_capacity(512),
            pending_ribbon_pts: Vec::with_capacity(64),
            legacy_stroke_gen: StrokeDabGenerator::default(),
            legacy_pending_dabs: Vec::with_capacity(256),
            merged_samples: Vec::with_capacity(128),
            stashed_nav_events: VecDeque::with_capacity(16),
            cursor_local_phys: None,
            cursor_over_occluded: false,
            cursor_shape: None,
            cursor_dyn_angle_deg: 0.0,
            cursor_dyn_has_angle: false,
            cursor_dir_anchor: None,
            last_tablet_sample_ms: f64::NEG_INFINITY,
            last_wintab_sample_ms: f64::NEG_INFINITY,
            active_stroke_backend: 0,
            active_mouse_stroke_start: None,
            dirty: false,
            pending_doc_sync: false,
            pending_camera_emit: false,
            pending_camera_commit: false,
            pending_wheel_commit_deadline_ms: None,
            camera_settle_warmup_deadline_ms: None,
            skipped_retry_after_ms: 0.0,
            compositor_trimmed_since_last_present: false,
            deep_idle_trimmed_since_last_present: false,
            needs_idle_gpu_poll: false,
            last_camera_emit_ms: 0.0,
            last_diag_emit_ms: now,
            last_pointer_stat_ms: 0.0,
            latest_pointer_doc: None,
            latest_pointer_pressure: 0.0,
            pointer_stat_dirty: false,
            newest_input_timestamp_ms: 0.0,
            ema_frame_time_ms: 0.0,
            ema_input_latency_ms: 0.0,
            #[cfg(target_os = "linux")]
            frame_pacer: crate::frame_pacing::FramePacer::for_compositor(),
            #[cfg(not(target_os = "linux"))]
            frame_pacer: Default::default(),
            presented_input_ms: 0.0,
            ema_sync_readback_ms: 0.0,
            last_present_ms: 0.0,
            ema_active_frame_interval_ms: 0.0,
            active_interval_count: 0,
            measured_fps: 0.0,
            was_idle_diag: true,
            total_frames: 0,
            active_stroke_dabs: 0,
            device_lost_recoveries: 0,
            consecutive_zero_frame_recoveries: 0,
            last_device_lost_reason: String::new(),
            pending_loss_panic: None,
            recent_loop_panics_ms: VecDeque::new(),
            recent_device_lost_ms: VecDeque::new(),
            consecutive_failed_rebuilds: 0,
            fatal_stop_reason: None,
        }
    }

    #[inline]
    fn is_any_stroke_active(&self) -> bool {
        self.active_gpu_stroke.is_some() || self.legacy_stroke_gen.is_active()
    }

    #[inline]
    fn sync_stroke_active_flag(&self) {
        self.stroke_active
            .store(self.is_any_stroke_active(), Ordering::Release);
    }

    #[inline]
    fn trigger_memory_pager(&self) {
        if let Some(ref tx) = self.memory_pager_tx {
            let _ = tx.try_send(());
        }
    }

    #[inline]
    fn refresh_has_selection_cache(&self) {
        let has_sel = self
            .documents
            .read()
            .active_document()
            .is_some_and(|d| d.selection.as_ref().is_some_and(|s| !s.is_empty()));
        self.has_selection_cache.store(has_sel, Ordering::Release);
    }

    fn clear_pending_stroke_batch(&mut self) {
        self.pending_stamp_primary_dabs.clear();
        self.pending_stamp_secondary_dabs.clear();
        self.pending_cmix_dabs.clear();
        self.pending_cmix_secondary_dabs.clear();
        self.pending_np_pts.clear();
        self.pending_np_capsules.clear();
        self.pending_ribbon_pts.clear();
    }

    fn cancel_active_stroke(&mut self) {
        self.cancel_collab_live_stroke();
        // CPU strokes are written into the layer live: put the original tiles back.
        self.cpu_revert_live_stroke();
        self.active_gpu_stroke = None;
        self.active_stroke_backend = 0;
        self.active_mouse_stroke_start = None;
        self.pending_post_present_commit_ms = None;
        self.clear_pending_stroke_batch();
        self.stroke_pipeline.reset();
        self.legacy_stroke_gen.reset();
        self.legacy_pending_dabs.clear();
        self.frame_dirty_doc_bounds = None;
        if let Some(r) = self.renderer.0.as_mut() {
            r.clear_live_stroke();
            r.set_cursor_tether(None);
        }
        self.stroke_active.store(false, Ordering::Release);
        self.apply_pending_vram_budget_if_idle();
        self.dirty = true;
    }

    fn apply_pending_vram_budget_if_idle(&mut self) {
        if self.is_any_stroke_active() || !self.renderer.is_present() {
            return;
        }
        if let Some(budget_bytes) = self.pending_vram_budget.take() {
            self.renderer.set_vram_budget(budget_bytes);
            *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
            self.pending_doc_sync = true;
            self.dirty = true;
        }
    }

    /// Drains any already-queued continuation/lift samples (`phase != 1`) belonging to the
    /// currently active stroke from the SPSC input rings and pending buffers before a synchronous
    /// commit barrier finalizes the stroke, stopping strictly before any new stroke (`phase == 1`).
    fn drain_active_stroke_tail_samples(&mut self) {
        if !self.is_any_stroke_active() {
            return;
        }
        let owner_backend = self.active_stroke_backend;
        if owner_backend == 3 {
            // Active mouse stroke: drain queued MouseDraw continuation/lift packets from nav ring.
            while let Ok(e) = self.consumers.nav.pop() {
                self.stashed_nav_events.push_back(e);
            }
            while self.is_any_stroke_active() {
                let is_cont = matches!(
                    self.stashed_nav_events.front(),
                    Some(NativeNavEvent::MouseDraw { phase, .. }) if *phase != 1
                );
                if !is_cont {
                    break;
                }
                if let Some(NativeNavEvent::MouseDraw {
                    phys_x,
                    phys_y,
                    phase,
                    shift_held,
                    alt_held,
                    timestamp_ms,
                }) = self.stashed_nav_events.pop_front()
                {
                    let mut buttons: u16 = if phase == 3 { 0 } else { 1 };
                    if shift_held {
                        buttons |= 0x0100;
                    }
                    if alt_held {
                        buttons |= 0x0200;
                    }
                    let _ = self.process_tablet_sample(NativeInputSample {
                        phys_x,
                        phys_y,
                        pressure: if phase == 3 { 0.0 } else { 1.0 },
                        tilt_x: 0.0,
                        tilt_y: 0.0,
                        twist: 0.0,
                        timestamp_ms,
                        buttons,
                        phase,
                        backend: 3,
                    });
                }
            }
        } else {
            while let Ok(s) = self.consumers.wintab.pop() {
                self.merged_samples.push(s);
            }
            while let Ok(s) = self.consumers.winink.pop() {
                self.merged_samples.push(s);
            }
            if self.merged_samples.len() > 1 {
                self.merged_samples.sort_by(|a, b| {
                    a.timestamp_ms
                        .partial_cmp(&b.timestamp_ms)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            let mut samples = std::mem::take(&mut self.merged_samples);
            let mut consumed = 0usize;
            for sample in &samples {
                if !self.is_any_stroke_active() || sample.phase == 1 {
                    break;
                }
                if owner_backend != 0 && sample.backend != owner_backend {
                    consumed += 1;
                    continue;
                }
                let deferred = self.process_tablet_sample(*sample);
                if deferred {
                    break;
                }
                consumed += 1;
            }
            if consumed < samples.len() {
                self.merged_samples.extend_from_slice(&samples[consumed..]);
            }
            samples.clear();
            if self.merged_samples.is_empty() {
                self.merged_samples = samples;
            }
        }
        self.flush_pending_stroke_batch();
    }

    /// Sends lossless critical state-sync events (`StrokeCommitted`, `HistoryChanged`,
    /// `SelectionChanged`, `ViewportInvalidated`, `DeviceRecovered`, `CameraChanged { commit: true }`)
    /// over the unbounded event channel so state updates are NEVER dropped on burst.
    #[inline]
    fn send_reliable_event(&self, evt: EngineEvent) {
        let _ = self.event_tx.send(evt);
    }

    /// Sends high-frequency coalescable telemetry (`PointerStat`, `Diagnostics`, non-commit
    /// `CameraChanged`) ONLY while queue depth is below `TELEMETRY_QUEUE_SOFT_CAP`; counts any
    /// shed telemetry frames in `dropped_events`.
    #[inline]
    fn send_throttled_event(&self, evt: EngineEvent) {
        if self.event_tx.len() < TELEMETRY_QUEUE_SOFT_CAP {
            let _ = self.event_tx.send(evt);
        } else {
            self.dropped_events.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Expands a dab slice in place with mirrored/rotated copies for all secondary symmetry branches.
    fn expand_dabs_for_symmetry(dabs: &mut Vec<GpuBrushDab>, branches: &[SymmetryBranch]) {
        if branches.is_empty() || dabs.is_empty() {
            return;
        }
        let orig_len = dabs.len();
        dabs.reserve(orig_len * branches.len());
        for branch in branches {
            for i in 0..orig_len {
                let transformed = branch.transform_dab(&dabs[i]);
                dabs.push(transformed);
            }
        }
    }

    /// Expands natural-paint bristle capsules in place for all secondary symmetry branches.
    fn expand_capsules_for_symmetry(
        capsules: &mut Vec<GpuBristleCapsule>,
        branches: &[SymmetryBranch],
    ) {
        if branches.is_empty() || capsules.is_empty() {
            return;
        }
        let orig_len = capsules.len();
        capsules.reserve(orig_len * branches.len());
        for branch in branches {
            for i in 0..orig_len {
                let transformed = branch.transform_capsule(&capsules[i]);
                capsules.push(transformed);
            }
        }
    }

    /// Returns ribbon vertices plus mirrored/rotated symmetry branches into `out`.
    fn expand_ribbon_verts_for_symmetry(
        src: &[RibbonVertex],
        branches: &[SymmetryBranch],
    ) -> Vec<RibbonVertex> {
        let mut out = Vec::with_capacity(src.len() * (1 + branches.len()));
        out.extend_from_slice(src);
        for branch in branches {
            branch.transform_ribbon_vertices(src, &mut out);
        }
        out
    }

    fn union_symmetry_bounds(
        mut base: Option<(f32, f32, f32, f32)>,
        branches: &[SymmetryBranch],
    ) -> Option<(f32, f32, f32, f32)> {
        let Some((x0, y0, x1, y1)) = base else {
            return None;
        };
        if branches.is_empty() {
            return base;
        }
        let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
        for branch in branches {
            for &(cx, cy) in &corners {
                let (nx, ny) = branch.transform_point(cx as f64, cy as f64);
                let (nxf, nyf) = (nx as f32, ny as f32);
                if let Some(ref mut b) = base {
                    b.0 = b.0.min(nxf);
                    b.1 = b.1.min(nyf);
                    b.2 = b.2.max(nxf);
                    b.3 = b.3.max(nyf);
                }
            }
        }
        base
    }

    fn sync_viewport_frustum_locked(&self, mgr: &mut DocumentManager) {
        let Some(doc) = mgr.active_document() else {
            mgr.set_viewport_frustum(None);
            return;
        };
        let css_w = self.viewport.css_width();
        let css_h = self.viewport.css_height();
        if css_w <= 0.0 || css_h <= 0.0 {
            mgr.set_viewport_frustum(None);
            return;
        }
        let bounds = calculate_visible_doc_bounds(
            css_w,
            css_h,
            &self.camera,
            doc.dimensions.width,
            doc.dimensions.height,
        );
        mgr.set_viewport_frustum(Some(ViewportFrustum {
            min_x: bounds.min_x,
            min_y: bounds.min_y,
            max_x: bounds.max_x,
            max_y: bounds.max_y,
        }));
    }

    fn sanitize_and_clamp_camera(&self, cam: CameraState) -> CameraState {
        let (doc_w, doc_h) = self.backend_doc_size();
        sanitize_camera_state(
            cam,
            doc_w as f32,
            doc_h as f32,
            self.viewport.css_width(),
            self.viewport.css_height(),
        )
    }

    fn apply_nav_click(&mut self) {
        if self.navigator.apply_click(&mut self.camera) {
            self.camera = self.sanitize_and_clamp_camera(self.camera);
        }
    }

    fn sync_viewport_frustum(&self) {
        let mut mgr = self.documents.write();
        self.sync_viewport_frustum_locked(&mut mgr);
    }

    fn sync_active_document_if_needed(&mut self) {
        if !self.pending_doc_sync {
            return;
        }
        self.pending_doc_sync = false;
        if self.is_cpu_mode() {
            self.cpu_sync_active_document();
            return;
        }
        // Read-only lock + O(resident_slots) stale-key invalidation: NEVER hold documents.write()
        // or upload offscreen tiles across all layers; frustum-culled prepare_document_gpu_resources
        // uploads visible tiles lazily on demand!
        let mgr = self.documents.read();
        if let Some(doc) = mgr.active_document() {
            let has_sel = doc.selection.as_ref().is_some_and(|s| !s.is_empty());
            self.has_selection_cache.store(has_sel, Ordering::Release);
            self.renderer.sync_document_lazy(doc);
            *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
            self.dirty = true;
        } else {
            self.has_selection_cache.store(false, Ordering::Release);
            drop(mgr);
            self.renderer.trim_when_no_active_document();
            let evicted = self.renderer.drain_evicted_brush_texture_hashes();
            if !evicted.is_empty() {
                self.send_reliable_event(EngineEvent::BrushTexturesEvicted(evicted));
            }
            *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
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
            stroke
                .before_epochs
                .entry(coord)
                .or_insert_with(|| layer.grid.remote_epochs.get(&coord).copied().unwrap_or(0));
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

    fn sample_segments_to_points(
        segs: &[CubicBezierSegment],
        brush_size: f32,
        out: &mut Vec<StrokePoint>,
    ) {
        let target_step = (brush_size as f64 * 0.04).clamp(3.5, 24.0);
        for seg in segs {
            let chord = (seg.p3.x - seg.p0.x).hypot(seg.p3.y - seg.p0.y);
            let steps = ((chord / target_step).ceil() as usize).clamp(2, 16);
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

    /// Adaptive curvature-preserving Bezier sampling for `BristleRibbonSimulator` so fast curved
    /// strokes stay silky smooth without polygonal facets while still avoiding redundant over-subdivision.
    fn sample_segments_for_natural_paint(
        segs: &[CubicBezierSegment],
        brush: &NativeBrushConfig,
        out: &mut Vec<StrokePoint>,
    ) {
        // Wide tips turn with the stroke, so their path has to be followed more closely.
        let brush_size = match brush.render_mode {
            crate::brush::BrushRenderMode::OilStamp => brush.size * 0.35,
            _ => brush.size,
        };
        let max_step = (brush_size as f64 * 0.14).clamp(12.0, 96.0);
        let target_step = (brush_size as f64 * 0.16).clamp(3.0, max_step);
        for seg in segs {
            let chord = (seg.p3.x - seg.p0.x).hypot(seg.p3.y - seg.p0.y);
            let steps = ((chord / target_step).ceil() as usize).clamp(2, 24);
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

    /// Transforms screen-space stylus `(tilt_x, tilt_y, twist)` into document space using the
    /// current camera rotation and flip flags (`#7.3`), while guarding zero-twist non-Art-Pen
    /// styluses against spurious rotation on rotated canvases.
    #[inline]
    fn transform_sample_tilt_twist(&self, sample: &NativeInputSample) -> (f32, f32, f32) {
        let brush = self
            .active_gpu_stroke
            .as_ref()
            .map(|s| &s.brush)
            .unwrap_or(&self.full_brush);
        let transform_twist = sample.twist.abs() > 1e-4
            || brush.custom_tip_angle_dynamics == CspAngleDynamicsMode::Twist
            || self.cursor_cfg.rotation_source == CursorRotationSource::Twist;
        transform_screen_tilt_twist_to_doc(
            sample.tilt_x,
            sample.tilt_y,
            sample.twist,
            self.camera.rotation,
            self.camera.flip_x,
            self.camera.flip_y,
            transform_twist,
        )
    }

    /// Starts a Phase 4/5 native GPU stroke on the active editable raster layer (or 8-bit layer mask / selection mask).
    fn begin_native_gpu_stroke(
        &mut self,
        doc_x: f64,
        doc_y: f64,
        sample: NativeInputSample,
        force_temp_eraser: bool,
        straight_line_anchor: bool,
    ) {
        let alt_held = (sample.buttons & 0x0200) != 0;
        let inverted_eraser = (sample.buttons & 8) != 0 || force_temp_eraser;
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
                self.sync_stroke_active_flag();
                self.dirty = true;
                return;
            };
            let active_layer_opt = doc
                .active_layer_id
                .as_deref()
                .and_then(|id| doc.layer(id).map(|l| (id.to_string(), l)));
            let is_mask_stroke = !is_selection_stroke
                && self.mask_mode
                && active_layer_opt
                    .as_ref()
                    .is_some_and(|(_, l)| l.grid.has_mask);
            if is_mask_stroke
                && active_layer_opt
                    .as_ref()
                    .is_some_and(|(_, l)| l.is_mask_disabled())
            {
                return;
            }
            let hidden_by_cel_override = active_layer_opt.as_ref().is_some_and(|(id, _)| {
                // The cel can also be a folder around the layer
                std::iter::successors(Some(id), |id| doc.layer(id)?.meta.parent_id.as_ref())
                    .take(64)
                    .any(|id| self.display_config.cel_visibility_overrides.get(id) == Some(&false))
            });
            let should_auto_create_cel = !is_selection_stroke
                && !is_mask_stroke
                && self.display_config.auto_create_cel_for_frame.is_some()
                && match &active_layer_opt {
                    None => true,
                    Some((id, layer)) => {
                        hidden_by_cel_override
                            || doc.is_layer_effectively_locked(id)
                            || !layer.meta.layer_type.has_tiles()
                            || crate::document::Document::is_background_layer_id(id)
                    }
                };

            if should_auto_create_cel {
                let frame_idx = self.display_config.auto_create_cel_for_frame.unwrap();
                let folder = self.display_config.auto_create_cel_folder.take();
                let doc_id_owned = doc.id.clone();
                let doc_w = doc.dimensions.width.max(1);
                let doc_h = doc.dimensions.height.max(1);
                let color_mode = doc.color_mode;
                let default_tone_freq = doc.default_tone_frequency;
                drop(mgr);

                let ts_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let seq = self.stroke_id_counter.wrapping_add(1);
                let new_layer_id = format!("layer-cel-{}-{ts_ms}-{seq}", frame_idx + 1);
                let mut new_meta = LayerNodeMeta::new_raster(
                    new_layer_id.clone(),
                    format!("Cel Frame {}", frame_idx + 1),
                );
                new_meta.tone_frequency = Some(default_tone_freq);
                new_meta.expression_color = Some(match color_mode {
                    CanvasColorMode::Monochrome => ExpressionColor::Monochrome,
                    CanvasColorMode::Grayscale => ExpressionColor::Gray,
                    CanvasColorMode::Color => ExpressionColor::Color,
                });
                new_meta.mono_threshold = Some(128);
                new_meta.mono_express_black = Some(true);
                new_meta.mono_express_white = Some(true);

                let (added_meta, layer_rulers) = {
                    let mut mgr_w = self.documents.write();
                    let Some(doc_mut) = mgr_w.get_document_mut(&doc_id_owned) else {
                        return;
                    };
                    let meta = doc_mut.add_cel(new_meta, folder.as_ref());
                    if let Some(renderer) = self.renderer.0.as_mut() {
                        renderer.sync_document_lazy(doc_mut);
                    }
                    let layer_rulers = doc_mut
                        .rulers_for_layer(&meta.id, &self.display_config.cel_visibility_overrides);
                    (meta, layer_rulers)
                };
                self.display_config
                    .cel_visibility_overrides
                    .insert(added_meta.id.clone(), true);
                self.display_config.auto_create_cel_for_frame = None;
                self.dirty = true;
                let _ = self.event_tx.send(EngineEvent::AutoCreatedCel {
                    doc_id: doc_id_owned.clone(),
                    frame_index: frame_idx,
                    layer: added_meta.clone(),
                    folder,
                });
                let is_mono = color_mode == CanvasColorMode::Monochrome;
                (doc_id_owned, added_meta.id, doc_w, doc_h, is_mono, false, None, layer_rulers)
            } else {
                let Some((layer_id, layer)) = active_layer_opt else {
                    return;
                };
                let poses = &self.display_config.layer_poses;
                let can_paint_layer = is_mask_stroke || layer.meta.layer_type.has_tiles();
                let blocked_by_pose = LayerPlacements::is_moved(&doc.layers, poses, &layer_id)
                    && !(is_mask_stroke && !layer.meta.mask_linked.unwrap_or(true));
                if !is_selection_stroke
                    && (!can_paint_layer
                        || doc.is_layer_effectively_locked(&layer_id)
                        || hidden_by_cel_override
                        || !doc.is_layer_effectively_visible(&layer_id)
                        || blocked_by_pose)
                {
                    return;
                }
                let is_mono = !is_mask_stroke
                    && !is_selection_stroke
                    && (layer.grid.format == TileFormat::Monochrome1Bit
                        || matches!(layer.meta.expression_color, Some(ExpressionColor::Monochrome)));
                // Relief light the layer already carries (only meaningful once it holds impasto paint).
                let layer_impasto_light = if layer.grid.has_impasto() {
                    layer.meta.impasto_light
                } else {
                    None
                };
                let layer_rulers = doc
                    .rulers_for_layer(&layer_id, &self.display_config.cel_visibility_overrides);
                (
                    doc.id.clone(),
                    layer_id,
                    doc.dimensions.width.max(1),
                    doc.dimensions.height.max(1),
                    is_mono,
                    is_mask_stroke,
                    layer_impasto_light,
                    layer_rulers,
                )
            }
        };

        let (
            doc_id,
            layer_id,
            doc_w,
            doc_h,
            mono_layer,
            is_mask_stroke,
            layer_impasto_light,
            layer_rulers,
        ) = target_info;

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
            stroke_brush.krita = None;
            stroke_brush.procreate = None;
            stroke_brush.mypaint = None;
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

        if is_selection_stroke || is_mask_stroke {
            stroke_brush.perceptual_mixing = false;
        }

        // Impasto relief is lit per layer, not per stroke: keep painting with the light the layer
        // already has so switching brushes never re-lights (re-textures) the existing paint. The
        // live overlay and the commit both read the light from this brush config, so they agree.
        if !is_selection_stroke && !is_mask_stroke {
            if let Some(light) = layer_impasto_light.as_ref() {
                stroke_brush.adopt_layer_impasto_light(light);
            }
        }
        let replay = self.quick_shape_replay.take();
        if replay.is_some() {
            // A shape has the same line all the way round.
            stroke_brush.taper = None;
            stroke_brush.enable_flick_taper = false;
            stroke_brush.post_correction = 0;
        }
        let cpu_mode = self.is_cpu_mode();
        if cpu_mode {
            // Natural paint, colour mixing, ribbons and impasto paint as plain stamps on the CPU.
            crate::cpu::preview::simplify_brush_for_cpu(&mut stroke_brush);
        }

        self.stroke_id_counter = self.stroke_id_counter.wrapping_add(1);
        let stroke_seed = self
            .stroke_id_counter
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (sample.timestamp_ms.to_bits());
        let stroke_seed = replay.as_ref().and_then(|r| r.seed).unwrap_or(stroke_seed);

        // The ruler of a layer is more specific than the one for the whole canvas
        let symmetry = {
            let mgr = self.documents.read();
            let doc = mgr.active_document().filter(|_| !layer_rulers.is_empty());
            doc.and_then(|doc| doc.symmetry_for_layer(&layer_id, &layer_rulers))
        }
        .or(self.symmetry_ruler)
        .filter(SymmetryRulerConfig::is_active);
        let symmetry_branches =
            symmetry.as_ref().map(SymmetryRulerConfig::mirrored_branches).unwrap_or_default();
        // Without its pictures an imported brush paints with its plain round tip.
        let is_krita = (stroke_brush.krita.is_some() || stroke_brush.procreate.is_some() || stroke_brush.mypaint.is_some())
            && self.krita_begin_stroke(
                &doc_id,
                &layer_id,
                doc_w,
                doc_h,
                mono_layer,
                is_mask_stroke,
                &stroke_brush,
                &symmetry_branches,
                stroke_seed,
            );

        let primary_metrics = self.brush_tip_metrics(&stroke_brush);
        let mut primary_emitter = StrokeDabEmitter::new(
            stroke_brush.clone(),
            stroke_seed,
            primary_metrics.0,
            primary_metrics.1,
        );
        primary_emitter.set_viewport_zoom(self.camera.zoom);

        // Dual brush (the secondary tip masks the primary on the GPU) is not painted on the CPU.
        let secondary_cfg = if cpu_mode {
            None
        } else {
            stroke_brush.build_secondary_brush_config()
        };
        let (secondary_metrics, secondary_emitter) =
            if let Some(sec_cfg) = secondary_cfg {
                let sm = self.renderer.resolve_brush_tip_metrics(&sec_cfg);
                let mut se = StrokeDabEmitter::new(
                    sec_cfg,
                    stroke_seed ^ 0xA5A5_5A5A_F0F0_0F0F,
                    sm.0,
                    sm.1,
                );
                se.set_viewport_zoom(self.camera.zoom);
                (Some(sm), Some(se))
            } else {
                (None, None)
            };

        let grain_offset = primary_emitter.stroke_grain_offset;
        let kind = if is_krita {
            ActiveStrokeKind::Krita(krita_stroke::KritaPen::new(sample.timestamp_ms))
        } else if cpu_mode {
            self.cpu_begin_stroke(
                &doc_id,
                &layer_id,
                doc_w,
                doc_h,
                mono_layer,
                is_mask_stroke,
                is_selection_stroke,
                is_selection_erase,
                &stroke_brush,
            );
            ActiveStrokeKind::Stamp
        } else if !is_mask_stroke && stroke_brush.is_natural_paint_brush() {
            self.renderer.begin_natural_paint_stroke(
                &doc_id,
                &layer_id,
                doc_w,
                doc_h,
                stroke_brush.clone(),
            );
            self.renderer
                .set_natural_paint_stroke_rand_offset(grain_offset);
            let mut simulator = BristleRibbonSimulator::new(&stroke_brush, stroke_seed as u32);
            simulator.set_tip_metrics(&stroke_brush, stroke_seed, primary_metrics);
            simulator.set_viewport_zoom(self.camera.zoom);
            ActiveStrokeKind::NaturalPaint {
                simulator,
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
            self.renderer
                .set_natural_paint_stroke_rand_offset(grain_offset);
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
            let mut primary = RibbonMeshBuilder::new(tw, th, sub_c, stroke_seed);
            primary.set_viewport_zoom(self.camera.zoom);
            let (secondary, secondary_cfg) =
                if let Some(sec_cfg) = stroke_brush.build_secondary_brush_config() {
                    if sec_cfg.is_ribbon {
                        let (stw, sth, ssub) = self.renderer.resolve_ribbon_tip_dims(&sec_cfg);
                        let mut sec = RibbonMeshBuilder::new(
                            stw,
                            sth,
                            ssub,
                            stroke_seed ^ 0xA5A5_5A5A_F0F0_0F0F,
                        );
                        sec.set_viewport_zoom(self.camera.zoom);
                        (Some(sec), Some(Box::new(sec_cfg)))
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
            self.renderer
                .set_selection_brush_stroke_mode(is_selection_stroke, is_selection_erase);
            ActiveStrokeKind::Stamp
        };

        let pipe_cfg = StrokePipelineConfig {
            base_size: stroke_brush.size,
            min_size_factor: stroke_brush.min_size_factor,
            use_pressure: stroke_brush.use_pressure,
            pressure_curve_gamma: stroke_brush.pressure_curve_gamma,
            brush_pressure_lut: self.brush_pressure_lut.clone(),
            pressure_smoothing: stroke_brush.pressure_smoothing,
            pressure_input_min: stroke_brush.pressure_input_min,
            pressure_input_max: stroke_brush.pressure_input_max,
            ignore_global_pressure_curve: stroke_brush.ignore_global_pressure_curve,
            global_pressure_curve: self.global_pressure_curve.clone(),
            global_pressure_lut: self.global_pressure_lut.clone(),
            stabilization: stroke_brush.stabilization,
            sharp_corners: stroke_brush.sharp_corners,
            post_correction: stroke_brush.post_correction,
            smoothing: stroke_brush.smoothing,
            enable_flick_taper: stroke_brush.enable_flick_taper,
            natural_pressure_tips: replay.is_none() && stroke_brush.natural_pressure_tips(),
            zoom: self.camera.zoom.max(0.05) as f64,
            straight_ruler: self.straight_ruler.clone().filter(|_| replay.is_none()),
            perspective_ruler: self.perspective_ruler.clone().filter(|_| replay.is_none()),
            layer_rulers: if replay.is_none() { layer_rulers } else { Vec::new() },
        };

        let shift_line = straight_line_anchor.then(|| ShiftLine { from: self.last_stroke_end_point });

        self.stroke_pipeline.set_stabilizer_mode(
            stroke_brush.stabilizer_mode,
            stroke_brush.pull_string_radius,
        );
        let (doc_tilt_x, doc_tilt_y, doc_twist) = self.transform_sample_tilt_twist(&sample);
        let step = self.stroke_pipeline.begin(
            doc_x,
            doc_y,
            sample.pressure,
            doc_tilt_x,
            doc_tilt_y,
            doc_twist,
            sample.timestamp_ms,
            alt_held,
            shift_line,
            pipe_cfg,
        );
        let step = match replay.as_ref() {
            Some(r) => self.stroke_pipeline.replace_with_path(&r.points, &r.corners),
            None => step,
        };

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
            symmetry_branches,
            drawn_dabs: Vec::new(),
            drawn_secondary_dabs: Vec::new(),
            drawn_batches: Vec::new(),
            before_tiles: HashMap::with_capacity(32),
            before_mask_tiles: HashMap::with_capacity(16),
            before_epochs: HashMap::with_capacity(32),
        };

        self.clear_pending_stroke_batch();
        self.active_stroke_dabs = 0;
        self.frame_dirty_doc_bounds = None;

        // Peers get a shape with the commit: streaming every adjustment would flood them.
        if replay.is_none() {
            self.begin_collab_live_stroke(
                &active.doc_id,
                &active.layer_id,
                active.stroke_seed,
                active.brush.size,
                active.is_mask_stroke,
                active.is_selection_stroke,
                symmetry,
                step.initial_point.as_ref(),
                &step.sealed_segments,
            );
        }
        self.accumulate_stroke_step(&mut active, step.initial_point, &step.sealed_segments);
        self.active_gpu_stroke = Some(active);
        self.sync_stroke_active_flag();
        self.dirty = true;
    }

    /// A stroke that ends before its direction picked a ruler is a dot.
    fn draw_held_stroke_start(&mut self, active: &mut ActiveGpuStroke) {
        let step = self.stroke_pipeline.release_held_start();
        self.capture_collab_live_points(step.initial_point.as_ref(), &step.sealed_segments);
        self.accumulate_stroke_step(active, step.initial_point, &step.sealed_segments);
    }

    /// Accumulates stabilized points/segments into per-frame scratch buffers WITHOUT submitting
    /// to the GPU, so 200-300 Hz input packets collapse into ONE batched GPU dispatch per frame!
    fn accumulate_stroke_step(
        &mut self,
        active: &mut ActiveGpuStroke,
        initial_point: Option<StrokePoint>,
        sealed_segments: &[CubicBezierSegment],
    ) {
        match &mut active.kind {
            ActiveStrokeKind::Stamp => {
                if let Some(ref pt) = initial_point {
                    active.primary_emitter.emit_initial_point(
                        pt,
                        None,
                        0.0,
                        &mut self.pending_stamp_primary_dabs,
                    );
                    if let Some(ref mut se) = active.secondary_emitter {
                        se.emit_initial_point(
                            pt,
                            None,
                            0.0,
                            &mut self.pending_stamp_secondary_dabs,
                        );
                    }
                }
                for seg in sealed_segments {
                    active.primary_emitter.emit_segment(
                        seg,
                        None,
                        0.0,
                        &mut self.pending_stamp_primary_dabs,
                    );
                    if let Some(ref mut se) = active.secondary_emitter {
                        se.emit_segment(seg, None, 0.0, &mut self.pending_stamp_secondary_dabs);
                    }
                }
            }
            ActiveStrokeKind::Ribbon { .. } => {
                if let Some(pt) = initial_point {
                    self.pending_ribbon_pts.push(pt);
                }
                Self::sample_segments_to_points(
                    sealed_segments,
                    active.brush.size,
                    &mut self.pending_ribbon_pts,
                );
            }
            ActiveStrokeKind::NaturalPaint { .. } => {
                if let Some(pt) = initial_point {
                    self.pending_np_pts.push(pt);
                }
                Self::sample_segments_for_natural_paint(
                    sealed_segments,
                    &active.brush,
                    &mut self.pending_np_pts,
                );
            }
            ActiveStrokeKind::ColorMixingStamp => {
                if let Some(ref pt) = initial_point {
                    active.primary_emitter.emit_initial_point(
                        pt,
                        None,
                        0.0,
                        &mut self.pending_cmix_dabs,
                    );
                    if let Some(ref mut se) = active.secondary_emitter {
                        se.emit_initial_point(
                            pt,
                            None,
                            0.0,
                            &mut self.pending_cmix_secondary_dabs,
                        );
                    }
                }
                for seg in sealed_segments {
                    active.primary_emitter.emit_segment(
                        seg,
                        None,
                        0.0,
                        &mut self.pending_cmix_dabs,
                    );
                    if let Some(ref mut se) = active.secondary_emitter {
                        se.emit_segment(seg, None, 0.0, &mut self.pending_cmix_secondary_dabs);
                    }
                }
            }
            ActiveStrokeKind::Krita(pen) => pen.push(initial_point, sealed_segments),
        }
    }

    /// Flushes all accumulated per-frame stroke geometry/dabs/capsules for `active` in ONE
    /// batched GPU dispatch! Called once per frame right before `render_and_present()`, or
    /// right before pen-up commit (`finish_ribbon = true`).
    fn flush_pending_stroke_batch_for(
        &mut self,
        active: &mut ActiveGpuStroke,
        finish_ribbon: bool,
    ) {
        if matches!(active.kind, ActiveStrokeKind::Krita(_)) {
            self.krita_flush(active, finish_ribbon);
            return;
        }
        match &mut active.kind {
            ActiveStrokeKind::Krita(_) => {}
            ActiveStrokeKind::Stamp => {
                if finish_ribbon {
                    active.primary_emitter.flush_pending_initial_point(
                        None,
                        0.0,
                        &mut self.pending_stamp_primary_dabs,
                    );
                    if let Some(ref mut se) = active.secondary_emitter {
                        se.flush_pending_initial_point(
                            None,
                            0.0,
                            &mut self.pending_stamp_secondary_dabs,
                        );
                    }
                }
                if self.pending_stamp_primary_dabs.is_empty()
                    && self.pending_stamp_secondary_dabs.is_empty()
                {
                    return;
                }
                if active.keeps_drawn_dabs() {
                    let (p, s) =
                        (&self.pending_stamp_primary_dabs, &self.pending_stamp_secondary_dabs);
                    active.drawn_dabs.extend_from_slice(p);
                    active.drawn_secondary_dabs.extend_from_slice(s);
                    active.drawn_batches.push([p.len(), s.len()]);
                }
                active.shape_batch(
                    &mut self.pending_stamp_primary_dabs,
                    &mut self.pending_stamp_secondary_dabs,
                );
                self.active_stroke_dabs += self.pending_stamp_primary_dabs.len() as u64;
                let mut union_bounds: Option<(f32, f32, f32, f32)> = None;
                for d in self
                    .pending_stamp_primary_dabs
                    .iter()
                    .chain(self.pending_stamp_secondary_dabs.iter())
                {
                    let b = d.doc_bounds();
                    union_bounds = Some(match union_bounds {
                        Some(p) => (p.0.min(b.0), p.1.min(b.1), p.2.max(b.2), p.3.max(b.3)),
                        None => b,
                    });
                }
                let newly_touched = if self.is_cpu_mode() {
                    let dabs = std::mem::take(&mut self.pending_stamp_primary_dabs);
                    let newly = self.cpu_stamp_dabs(&dabs);
                    self.pending_stamp_primary_dabs = dabs;
                    newly
                } else {
                    self.renderer.stamp_gpu_stroke_dabs(
                        &self.pending_stamp_primary_dabs,
                        &self.pending_stamp_secondary_dabs,
                    )
                };
                self.perf_counters
                    .stamp_dispatches
                    .fetch_add(1, Ordering::Relaxed);
                self.pending_stamp_primary_dabs.clear();
                self.pending_stamp_secondary_dabs.clear();
                self.capture_cow_before_tiles(active, &newly_touched);
                self.cpu_set_stroke_bases(active, &newly_touched);
                if let Some(b) = union_bounds {
                    self.expand_frame_dirty_doc_aabb(b);
                }
            }
            ActiveStrokeKind::Ribbon {
                primary,
                secondary,
                secondary_cfg,
                primary_verts,
                secondary_verts,
            } => {
                if self.pending_ribbon_pts.is_empty() && !finish_ribbon {
                    return;
                }
                let is_once = active.brush.ribbon_repeat_mode == RibbonRepeatMode::Once;
                if !is_once {
                    primary_verts.clear();
                    secondary_verts.clear();
                }
                let mut bounds: Option<(f32, f32, f32, f32)> = None;
                let mut merge_bounds = |fb: Option<(f32, f32, f32, f32)>| {
                    if let Some(fb) = fb {
                        bounds = Some(match bounds {
                            Some(p) => (
                                p.0.min(fb.0),
                                p.1.min(fb.1),
                                p.2.max(fb.2),
                                p.3.max(fb.3),
                            ),
                            None => fb,
                        });
                    }
                };
                if !self.pending_ribbon_pts.is_empty() {
                    merge_bounds(primary.push_points(
                        &self.pending_ribbon_pts,
                        &active.brush,
                        primary_verts,
                    ));
                    if let (Some(sec), Some(scfg)) = (secondary.as_mut(), secondary_cfg.as_ref()) {
                        merge_bounds(sec.push_points(
                            &self.pending_ribbon_pts,
                            scfg,
                            secondary_verts,
                        ));
                    }
                    self.pending_ribbon_pts.clear();
                }
                if finish_ribbon {
                    merge_bounds(primary.finish(&active.brush, primary_verts));
                    if let (Some(sec), Some(scfg)) = (secondary.as_mut(), secondary_cfg.as_ref()) {
                        merge_bounds(sec.finish(scfg, secondary_verts));
                    }
                }
                if !primary_verts.is_empty() || !secondary_verts.is_empty() {
                    let newly_touched = if active.symmetry_branches.is_empty() {
                        self.active_stroke_dabs += (primary_verts.len() / 6) as u64;
                        self.renderer.stamp_gpu_ribbon_vertices(
                            primary_verts,
                            secondary_verts,
                            is_once,
                        )
                    } else {
                        let exp_p = Self::expand_ribbon_verts_for_symmetry(
                            primary_verts,
                            &active.symmetry_branches,
                        );
                        let exp_s = Self::expand_ribbon_verts_for_symmetry(
                            secondary_verts,
                            &active.symmetry_branches,
                        );
                        self.active_stroke_dabs += (exp_p.len() / 6) as u64;
                        bounds = Self::union_symmetry_bounds(bounds, &active.symmetry_branches);
                        self.renderer
                            .stamp_gpu_ribbon_vertices(&exp_p, &exp_s, is_once)
                    };
                    self.perf_counters
                        .stamp_dispatches
                        .fetch_add(1, Ordering::Relaxed);
                    self.capture_cow_before_tiles(active, &newly_touched);
                    if let Some(b) = bounds {
                        self.expand_frame_dirty_doc_aabb(b);
                    }
                }
            }
            ActiveStrokeKind::NaturalPaint { simulator, .. } => {
                if self.pending_np_pts.is_empty() && !finish_ribbon {
                    return;
                }
                self.pending_np_capsules.clear();
                if !self.pending_np_pts.is_empty() {
                    simulator.step_points(
                        &self.pending_np_pts,
                        &active.brush,
                        &mut self.pending_np_capsules,
                    );
                    self.pending_np_pts.clear();
                }
                if finish_ribbon {
                    simulator.flush_pending_tap(&active.brush, &mut self.pending_np_capsules);
                }
                if self.pending_np_capsules.is_empty() {
                    return;
                }
                if !active.symmetry_branches.is_empty() {
                    Self::expand_capsules_for_symmetry(
                        &mut self.pending_np_capsules,
                        &active.symmetry_branches,
                    );
                }
                self.active_stroke_dabs += self.pending_np_capsules.len() as u64;
                let (avg_vel_screen, avg_taper) = simulator.take_batch_context();
                self.renderer
                    .brush_engine_mut()
                    .natural_paint
                    .set_pending_bristle_context(avg_vel_screen, avg_taper);
                let (newly_touched, bounds) = {
                    let mgr = self.documents.read();
                    let scratch = Arc::clone(mgr.scratch_backend());
                    if let Some(doc) = mgr.get_document(&active.doc_id) {
                        if let Some(layer) = doc.layer(&active.layer_id) {
                            self.renderer.dispatch_natural_paint_capsules(
                                doc,
                                layer,
                                &self.pending_np_capsules,
                                Some(scratch.as_ref()),
                            )
                        } else {
                            (Vec::new(), None)
                        }
                    } else {
                        (Vec::new(), None)
                    }
                };
                self.perf_counters
                    .stamp_dispatches
                    .fetch_add(1, Ordering::Relaxed);
                self.pending_np_capsules.clear();
                self.capture_cow_before_tiles(active, &newly_touched);
                if let Some(b) = bounds {
                    self.expand_frame_dirty_doc_aabb(b);
                }
            }
            ActiveStrokeKind::ColorMixingStamp => {
                if finish_ribbon {
                    active.primary_emitter.flush_pending_initial_point(
                        None,
                        0.0,
                        &mut self.pending_cmix_dabs,
                    );
                    if let Some(ref mut se) = active.secondary_emitter {
                        se.flush_pending_initial_point(
                            None,
                            0.0,
                            &mut self.pending_cmix_secondary_dabs,
                        );
                    }
                }
                if self.pending_cmix_dabs.is_empty() && self.pending_cmix_secondary_dabs.is_empty() {
                    return;
                }
                if !active.symmetry_branches.is_empty() {
                    Self::expand_dabs_for_symmetry(
                        &mut self.pending_cmix_dabs,
                        &active.symmetry_branches,
                    );
                    Self::expand_dabs_for_symmetry(
                        &mut self.pending_cmix_secondary_dabs,
                        &active.symmetry_branches,
                    );
                }
                self.active_stroke_dabs += self.pending_cmix_dabs.len() as u64;
                let cmix_tel = active.primary_emitter.take_telemetry();
                self.renderer
                    .brush_engine_mut()
                    .natural_paint
                    .set_pending_cmix_telemetry(cmix_tel);
                let (newly_touched, mut bounds) = {
                    let mgr = self.documents.read();
                    let scratch = Arc::clone(mgr.scratch_backend());
                    if let Some(doc) = mgr.get_document(&active.doc_id) {
                        if let Some(layer) = doc.layer(&active.layer_id) {
                            self.renderer.dispatch_color_mixing_dabs_with_secondary(
                                doc,
                                layer,
                                &self.pending_cmix_dabs,
                                &self.pending_cmix_secondary_dabs,
                                Some(scratch.as_ref()),
                            )
                        } else {
                            (Vec::new(), None)
                        }
                    } else {
                        (Vec::new(), None)
                    }
                };
                for d in &self.pending_cmix_secondary_dabs {
                    let b = d.doc_bounds();
                    bounds = Some(match bounds {
                        Some(p) => (p.0.min(b.0), p.1.min(b.1), p.2.max(b.2), p.3.max(b.3)),
                        None => b,
                    });
                }
                self.perf_counters
                    .stamp_dispatches
                    .fetch_add(1, Ordering::Relaxed);
                self.pending_cmix_dabs.clear();
                self.pending_cmix_secondary_dabs.clear();
                self.capture_cow_before_tiles(active, &newly_touched);
                if let Some(b) = bounds {
                    self.expand_frame_dirty_doc_aabb(b);
                }
            }
        }
    }

    fn flush_pending_stroke_batch(&mut self) {
        let t0 = std::time::Instant::now();
        self.flush_pending_stroke_batch_untimed();
        self.tick_collab_live_stroke();
        add_elapsed_ns(&self.perf_counters.ns_stroke_flush, t0);
    }

    fn flush_pending_stroke_batch_untimed(&mut self) {
        if let Some(mut active) = self.active_gpu_stroke.take() {
            self.flush_pending_stroke_batch_for(&mut active, false);
            self.active_gpu_stroke = Some(active);
        }
    }

    fn push_native_gpu_stroke_move(
        &mut self,
        doc_x: f64,
        doc_y: f64,
        sample: NativeInputSample,
    ) {
        if self.quick_shape_move(doc_x, doc_y, sample) {
            return;
        }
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
        let (doc_tilt_x, doc_tilt_y, doc_twist) = self.transform_sample_tilt_twist(&sample);
        let step = self.stroke_pipeline.push_move(
            doc_x,
            doc_y,
            sample.pressure,
            doc_tilt_x,
            doc_tilt_y,
            doc_twist,
            sample.timestamp_ms,
            alt_held,
        );

        if step.initial_point.is_none() && step.sealed_segments.is_empty() {
            self.dirty = true;
            return;
        }

        self.capture_collab_live_points(step.initial_point.as_ref(), &step.sealed_segments);
        if let Some(mut active) = self.active_gpu_stroke.take() {
            self.accumulate_stroke_step(&mut active, step.initial_point, &step.sealed_segments);
            self.active_gpu_stroke = Some(active);
        }
        self.dirty = true;
    }

    /// Pen-up finalization & sub-millisecond GPU-to-GPU tile commit into `GpuTilePool`
    /// + `SparseLayerGrid` + CoW Undo/Redo (raster + impasto `R16F` + mask) + `StrokeCommitted`!
    fn finish_and_commit_gpu_stroke(&mut self, lift_timestamp_ms: f64) {
        let t0 = std::time::Instant::now();
        if !self.finish_vector_stroke(lift_timestamp_ms) {
            self.finish_and_commit_gpu_stroke_inner(lift_timestamp_ms);
        }
        self.sync_stroke_active_flag();
        self.apply_pending_vram_budget_if_idle();
        add_elapsed_ns(&self.perf_counters.ns_commit, t0);
        self.perf_counters
            .profiled_commits
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Pen-up usually changes only the tip of a line: redraws the tiles where `finished` differs
    /// from what is already drawn. Returns them and the number of primary dabs in the stroke, or
    /// `None` when the whole stroke must be stamped again. Takes dabs without symmetry copies.
    fn restamp_changed_tiles(
        &mut self,
        active: &ActiveGpuStroke,
        primary: &[GpuBrushDab],
        secondary: &[GpuBrushDab],
    ) -> Option<(Vec<TileCoord>, usize)> {
        if active.drawn_dabs.is_empty()
            || self.perf_counters.no_partial_restamp.load(Ordering::Relaxed)
        {
            return None;
        }
        let drawn = active.shape_like_drawn(&active.drawn_dabs, &active.drawn_secondary_dabs);
        let finished = active.shape_like_drawn(primary, secondary);
        let redrawn = self.renderer.restamp_changed_stroke_tiles(&drawn, &finished)?;
        self.perf_counters.stamp_dispatches.fetch_add(1, Ordering::Relaxed);
        self.perf_counters.partial_restamps.fetch_add(1, Ordering::Relaxed);
        Some((redrawn, finished[0].len()))
    }

    fn finish_and_commit_gpu_stroke_inner(&mut self, lift_timestamp_ms: f64) {
        if self.is_cpu_mode() || self.krita_stroke.is_some() {
            self.cpu_finish_and_commit_stroke(lift_timestamp_ms);
            return;
        }
        self.active_stroke_backend = 0;
        self.active_mouse_stroke_start = None;
        self.renderer.set_cursor_tether(None);
        let Some(mut active) = self.active_gpu_stroke.take() else {
            if self.legacy_stroke_gen.is_active() {
                self.legacy_stroke_gen.end();
                self.dirty = true;
            }
            return;
        };

        self.draw_held_stroke_start(&mut active);
        let step = self.stroke_pipeline.end(lift_timestamp_ms);
        self.capture_collab_live_points(None, &step.sealed_segments);
        self.flush_collab_live_stroke();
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

        if active.brush.requires_finalize_reraster() && finalized_points.len() >= 2 {
            self.clear_pending_stroke_batch();
            let segs = polyline_to_bezier_segments(&finalized_points, active.brush.spline_tension());
            let total_len: f64 = finalized_points
                .windows(2)
                .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
                .sum();
            let (doc_w, doc_h) = self.renderer.doc_size();
            let grain_offset = active.primary_emitter.stroke_grain_offset;

            match &active.kind {
                ActiveStrokeKind::Krita(_) => {}
                ActiveStrokeKind::Stamp | ActiveStrokeKind::ColorMixingStamp => {
                    let mut p_emitter = StrokeDabEmitter::new(
                        active.brush.clone(),
                        active.stroke_seed,
                        active.primary_tip_metrics.0,
                        active.primary_tip_metrics.1,
                    );
                    p_emitter.set_viewport_zoom(self.camera.zoom);
                    let mut s_emitter = active.brush.build_secondary_brush_config().map(|sec_cfg| {
                        let sm = active.secondary_tip_metrics.unwrap_or((1, 1.0));
                        let mut se = StrokeDabEmitter::new(
                            sec_cfg,
                            active.stroke_seed ^ 0xA5A5_5A5A_F0F0_0F0F,
                            sm.0,
                            sm.1,
                        );
                        se.set_viewport_zoom(self.camera.zoom);
                        se
                    });

                    let mut p_dabs = Vec::with_capacity(256);
                    let mut s_dabs = Vec::with_capacity(256);
                    if let Some(first_pt) = finalized_points.first() {
                        p_emitter.emit_initial_point(
                            first_pt,
                            Some(total_len),
                            exit_vel,
                            &mut p_dabs,
                        );
                        if let Some(ref mut se) = s_emitter {
                            se.emit_initial_point(
                                first_pt,
                                Some(total_len),
                                exit_vel,
                                &mut s_dabs,
                            );
                        }
                    }
                    for seg in &segs {
                        p_emitter.emit_segment(seg, Some(total_len), exit_vel, &mut p_dabs);
                        if let Some(ref mut se) = s_emitter {
                            se.emit_segment(seg, Some(total_len), exit_vel, &mut s_dabs);
                        }
                    }
                    p_emitter.flush_pending_initial_point(Some(total_len), exit_vel, &mut p_dabs);
                    if let Some(ref mut se) = s_emitter {
                        se.flush_pending_initial_point(Some(total_len), exit_vel, &mut s_dabs);
                    }
                    let redrawn = self.restamp_changed_tiles(&active, &p_dabs, &s_dabs);
                    if redrawn.is_none() {
                        Self::expand_dabs_for_symmetry(&mut p_dabs, &active.symmetry_branches);
                        Self::expand_dabs_for_symmetry(&mut s_dabs, &active.symmetry_branches);
                    }

                    if matches!(active.kind, ActiveStrokeKind::ColorMixingStamp) {
                        self.renderer
                            .brush_engine_mut()
                            .natural_paint
                            .prepare_finalize_reraster();
                        self.renderer.begin_natural_paint_stroke(
                            &active.doc_id,
                            &active.layer_id,
                            doc_w,
                            doc_h,
                            active.brush.clone(),
                        );
                        self.renderer
                            .set_natural_paint_stroke_rand_offset(p_emitter.stroke_grain_offset);
                        if !p_dabs.is_empty() || !s_dabs.is_empty() {
                            let cmix_tel = p_emitter.take_telemetry();
                            self.renderer
                                .brush_engine_mut()
                                .natural_paint
                                .set_pending_cmix_telemetry(cmix_tel);
                            let newly_touched = {
                                let mgr = self.documents.read();
                                let scratch = Arc::clone(mgr.scratch_backend());
                                if let Some(doc) = mgr.get_document(&active.doc_id) {
                                    if let Some(layer) = doc.layer(&active.layer_id) {
                                        self.renderer
                                            .dispatch_color_mixing_dabs_with_secondary(
                                                doc,
                                                layer,
                                                &p_dabs,
                                                &s_dabs,
                                                Some(scratch.as_ref()),
                                            )
                                            .0
                                    } else {
                                        Vec::new()
                                    }
                                } else {
                                    Vec::new()
                                }
                            };
                            self.perf_counters
                                .stamp_dispatches
                                .fetch_add(1, Ordering::Relaxed);
                            self.capture_cow_before_tiles(&mut active, &newly_touched);
                        }
                    } else if let Some((redrawn, dab_count)) = redrawn {
                        self.active_stroke_dabs = dab_count as u64;
                        self.capture_cow_before_tiles(&mut active, &redrawn);
                    } else {
                        self.renderer.begin_gpu_stroke(
                            doc_w,
                            doc_h,
                            active.mono_layer,
                            active.brush.clone(),
                            p_emitter.stroke_grain_offset,
                        );
                        self.renderer.set_selection_brush_stroke_mode(
                            active.is_selection_stroke,
                            active.is_selection_erase,
                        );
                        // The re-raster replaces the live dabs (their pending batch was dropped above).
                        self.active_stroke_dabs = p_dabs.len() as u64;
                        if !p_dabs.is_empty() || !s_dabs.is_empty() {
                            let newly_touched =
                                self.renderer.stamp_gpu_stroke_dabs(&p_dabs, &s_dabs);
                            self.perf_counters
                                .stamp_dispatches
                                .fetch_add(1, Ordering::Relaxed);
                            self.capture_cow_before_tiles(&mut active, &newly_touched);
                        }
                    }
                }
                ActiveStrokeKind::Ribbon { .. } => {
                    let mut pts = Vec::with_capacity(finalized_points.len() * 4);
                    if let Some(&first_pt) = finalized_points.first() {
                        pts.push(first_pt);
                    }
                    Self::sample_segments_to_points(&segs, active.brush.size, &mut pts);
                    self.renderer.begin_gpu_stroke(
                        doc_w,
                        doc_h,
                        active.mono_layer,
                        active.brush.clone(),
                        grain_offset,
                    );
                    self.renderer.set_selection_brush_stroke_mode(
                        active.is_selection_stroke,
                        active.is_selection_erase,
                    );
                    let (tw, th, sub_c) = self.renderer.resolve_ribbon_tip_dims(&active.brush);
                    let mut p_builder =
                        RibbonMeshBuilder::new(tw, th, sub_c, active.stroke_seed);
                    p_builder.set_viewport_zoom(self.camera.zoom);
                    let mut p_verts = Vec::with_capacity(pts.len() * 6);
                    let _ = p_builder.push_points_with_taper(
                        &pts,
                        &active.brush,
                        Some(total_len),
                        exit_vel,
                        &mut p_verts,
                    );
                    let _ = p_builder.finish(&active.brush, &mut p_verts);

                    let mut s_verts = Vec::new();
                    if let Some(sec_cfg) = active.brush.build_secondary_brush_config() {
                        if sec_cfg.is_ribbon {
                            let (stw, sth, ssub) = self.renderer.resolve_ribbon_tip_dims(&sec_cfg);
                            let mut s_builder = RibbonMeshBuilder::new(
                                stw,
                                sth,
                                ssub,
                                active.stroke_seed ^ 0xA5A5_5A5A_F0F0_0F0F,
                            );
                            s_builder.set_viewport_zoom(self.camera.zoom);
                            s_verts.reserve(pts.len() * 6);
                            let _ = s_builder.push_points_with_taper(
                                &pts,
                                &sec_cfg,
                                Some(total_len),
                                exit_vel,
                                &mut s_verts,
                            );
                            let _ = s_builder.finish(&sec_cfg, &mut s_verts);
                        }
                    }

                    if !p_verts.is_empty() || !s_verts.is_empty() {
                        let newly_touched = if active.symmetry_branches.is_empty() {
                            self.renderer
                                .stamp_gpu_ribbon_vertices(&p_verts, &s_verts, true)
                        } else {
                            let exp_p = Self::expand_ribbon_verts_for_symmetry(
                                &p_verts,
                                &active.symmetry_branches,
                            );
                            let exp_s = Self::expand_ribbon_verts_for_symmetry(
                                &s_verts,
                                &active.symmetry_branches,
                            );
                            self.renderer.stamp_gpu_ribbon_vertices(&exp_p, &exp_s, true)
                        };
                        self.perf_counters
                            .stamp_dispatches
                            .fetch_add(1, Ordering::Relaxed);
                        self.capture_cow_before_tiles(&mut active, &newly_touched);
                    }
                }
                ActiveStrokeKind::NaturalPaint { .. } => {
                    let mut pts = Vec::with_capacity(finalized_points.len() * 4);
                    if let Some(&first_pt) = finalized_points.first() {
                        pts.push(first_pt);
                    }
                    Self::sample_segments_for_natural_paint(&segs, &active.brush, &mut pts);
                    self.renderer
                        .brush_engine_mut()
                        .natural_paint
                        .prepare_finalize_reraster();
                    self.renderer.begin_natural_paint_stroke(
                        &active.doc_id,
                        &active.layer_id,
                        doc_w,
                        doc_h,
                        active.brush.clone(),
                    );
                    self.renderer
                        .set_natural_paint_stroke_rand_offset(grain_offset);
                    let mut sim =
                        BristleRibbonSimulator::new(&active.brush, active.stroke_seed as u32);
                    sim.set_tip_metrics(
                        &active.brush,
                        active.stroke_seed,
                        active.primary_tip_metrics,
                    );
                    sim.set_viewport_zoom(self.camera.zoom);
                    sim.set_finalize_taper(Some(total_len), exit_vel);
                    let mut capsules = Vec::with_capacity(pts.len() * 8);
                    sim.step_points(&pts, &active.brush, &mut capsules);
                    sim.flush_pending_tap(&active.brush, &mut capsules);
                    if !active.symmetry_branches.is_empty() {
                        Self::expand_capsules_for_symmetry(
                            &mut capsules,
                            &active.symmetry_branches,
                        );
                    }
                    if !capsules.is_empty() {
                        let (avg_vel_screen, avg_taper) = sim.take_batch_context();
                        self.renderer
                            .brush_engine_mut()
                            .natural_paint
                            .set_pending_bristle_context(avg_vel_screen, avg_taper);
                        let newly_touched = {
                            let mgr = self.documents.read();
                            let scratch = Arc::clone(mgr.scratch_backend());
                            if let Some(doc) = mgr.get_document(&active.doc_id) {
                                if let Some(layer) = doc.layer(&active.layer_id) {
                                    self.renderer
                                        .dispatch_natural_paint_capsules(
                                            doc,
                                            layer,
                                            &capsules,
                                            Some(scratch.as_ref()),
                                        )
                                        .0
                                } else {
                                    Vec::new()
                                }
                            } else {
                                Vec::new()
                            }
                        };
                        self.perf_counters
                            .stamp_dispatches
                            .fetch_add(1, Ordering::Relaxed);
                        self.capture_cow_before_tiles(&mut active, &newly_touched);
                    }
                }
            }
        } else {
            if !step.sealed_segments.is_empty() {
                self.accumulate_stroke_step(&mut active, None, &step.sealed_segments);
            }
            // Flush all accumulated move dabs + trailing segments (+ ribbon finish) in ONE dispatch
            self.flush_pending_stroke_batch_for(&mut active, true);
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
                self.has_selection_cache
                    .store(selection.active, Ordering::Release);
                self.send_reliable_event(EngineEvent::SelectionChanged {
                    doc_id: active.doc_id,
                    selection,
                });
            }
            return;
        }

        // Step A: Snapshot minimal read-only metadata / touched base Arc<TileData> refs under a
        // microsecond read lock, then release ALL document locks BEFORE GPU commit + poll!
        enum PreCommitInput {
            NaturalPaint {
                scratch: Arc<dyn ScratchBackend>,
                mono_thresh: u8,
                doc_rect: RectI32,
            },
            Mask {
                scratch: Arc<dyn ScratchBackend>,
                mask_tiles: HashMap<TileCoord, Arc<TileData>>,
                touched_coords: Vec<TileCoord>,
                mask_default_value: u8,
                doc_selection: Option<crate::selection::SparseSelectionMask>,
            },
            Raster {
                scratch: Arc<dyn ScratchBackend>,
                alpha_locked: bool,
                mono_thresh: u8,
                doc_selection: Option<crate::selection::SparseSelectionMask>,
                base_subset: SparseLayerGrid,
            },
        }

        let pre_input = {
            let mgr = self.documents.read();
            let scratch = Arc::clone(mgr.scratch_backend());
            let Some(doc) = mgr.get_document(&active.doc_id) else {
                self.renderer.clear_live_stroke();
                return;
            };
            let Some(layer) = doc.layer(&active.layer_id) else {
                self.renderer.clear_live_stroke();
                return;
            };
            let is_editable = (if active.is_mask_stroke {
                layer.grid.has_mask && !layer.is_mask_disabled()
            } else {
                can_paint_layer_pixels(layer)
            }) && !doc.is_layer_effectively_locked(&active.layer_id);
            if !is_editable {
                self.renderer.clear_live_stroke();
                self.dirty = true;
                return;
            }
            let alpha_locked = layer.meta.alpha_locked.unwrap_or(false);
            let mono_thresh = layer.meta.mono_threshold.unwrap_or(128);
            let doc_rect = RectI32::new(0, 0, doc.dimensions.width, doc.dimensions.height);

            if is_natural_or_cmix {
                PreCommitInput::NaturalPaint {
                    scratch,
                    mono_thresh,
                    doc_rect,
                }
            } else if active.is_mask_stroke {
                // O(touched) snapshot of ONLY mask tiles touched by this stroke (never clone/unpack entire mask grid!)
                let touched_coords = self.renderer.touched_stroke_coords();
                let mut mask_tiles = HashMap::with_capacity(touched_coords.len());
                for &coord in &touched_coords {
                    if let Some(tile_arc) = layer.grid.mask_tiles.get(&coord) {
                        mask_tiles.insert(coord, Arc::clone(tile_arc));
                    }
                }
                PreCommitInput::Mask {
                    scratch,
                    mask_tiles,
                    touched_coords,
                    mask_default_value: layer.grid.mask_default_value,
                    doc_selection: doc.selection.as_ref().map(|s| s.clone_without_floating()),
                }
            } else {
                // O(touched) Arc::clone of ONLY base tiles touched by this stroke (zero pixel copies!)
                let mut base_subset = SparseLayerGrid::new(layer.grid.format);
                for coord in self.renderer.touched_stroke_coords() {
                    if let Some(tile_arc) = layer.grid.tiles.get(&coord) {
                        base_subset.tiles.insert(coord, Arc::clone(tile_arc));
                    }
                }
                PreCommitInput::Raster {
                    scratch,
                    alpha_locked,
                    mono_thresh,
                    doc_selection: doc.selection.as_ref().map(|s| s.clone_without_floating()),
                    base_subset,
                }
            }
        };

        // Execute GPU commit + staging readback completely OUTSIDE documents.write()!
        let readback_start_ms = clock::now_ms();
        let t_readback = std::time::Instant::now();
        enum GpuCommitResult {
            NaturalPaint {
                batch: crate::natural_paint::CommittedNaturalPaintBatch,
                scratch: Arc<dyn ScratchBackend>,
                mono_thresh: u8,
                doc_rect: RectI32,
            },
            Mask {
                batch: crate::brush::CommittedTileBatch,
                scratch: Arc<dyn ScratchBackend>,
                painted_on: HashMap<TileCoord, Arc<TileData>>,
            },
            Raster {
                batch: crate::brush::CommittedTileBatch,
                scratch: Arc<dyn ScratchBackend>,
                mono_thresh: u8,
                painted_on: SparseLayerGrid,
            },
        }

        let gpu_commit = match pre_input {
            PreCommitInput::NaturalPaint {
                scratch,
                mono_thresh,
                doc_rect,
            } => match self.renderer.commit_natural_paint_to_layer() {
                Ok(batch) => GpuCommitResult::NaturalPaint {
                    batch,
                    scratch,
                    mono_thresh,
                    doc_rect,
                },
                Err(err) => {
                    eprintln!("[ink-engine] GPU natural paint commit failed: {err}");
                    self.renderer.clear_live_stroke();
                    return;
                }
            },
            PreCommitInput::Mask {
                scratch,
                mask_tiles,
                touched_coords,
                mask_default_value,
                doc_selection,
            } => {
                // Build temporary RGBA base grid ONLY for mask tiles touched by this stroke off the doc lock
                let mut mask_base = SparseLayerGrid::new(TileFormat::Color32Bit);
                for (&c, t) in &mask_tiles {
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
                for &c in touched_coords
                    .iter()
                    .chain(active.before_mask_tiles.keys())
                {
                    mask_base.tiles.entry(c).or_insert_with(|| {
                        Arc::new(TileData::new_solid(
                            TileFormat::Color32Bit,
                            TileKind::Raster,
                            [mask_default_value, mask_default_value, mask_default_value, 255],
                        ))
                    });
                }
                let mask_tmp_id = format!("{}__mask_tmp", active.layer_id);
                let commit_res = self.renderer.commit_gpu_stroke_to_layer_with_selection(
                    &active.doc_id,
                    &mask_tmp_id,
                    &mask_base,
                    doc_selection.as_ref(),
                    Some(scratch.as_ref()),
                    false,
                    false,
                );
                // Always evict temporary `__mask_tmp` VRAM slots immediately after commit so VRAM never leaks!
                self.renderer
                    .invalidate_layer_tiles(&active.doc_id, &mask_tmp_id);
                match commit_res {
                    Ok(batch) => GpuCommitResult::Mask {
                        batch,
                        scratch,
                        painted_on: mask_tiles,
                    },
                    Err(err) => {
                        eprintln!("[ink-engine] GPU mask stroke commit failed: {err}");
                        self.renderer.clear_live_stroke();
                        return;
                    }
                }
            }
            PreCommitInput::Raster {
                scratch,
                alpha_locked,
                mono_thresh,
                doc_selection,
                base_subset,
            } => match self.renderer.commit_gpu_stroke_to_layer_with_selection(
                &active.doc_id,
                &active.layer_id,
                &base_subset,
                doc_selection.as_ref(),
                Some(scratch.as_ref()),
                alpha_locked,
                active.mono_layer,
            ) {
                Ok(batch) => GpuCommitResult::Raster {
                    batch,
                    scratch,
                    mono_thresh,
                    painted_on: base_subset,
                },
                Err(err) => {
                    eprintln!("[ink-engine] GPU stroke commit failed: {err}");
                    self.renderer.clear_live_stroke();
                    return;
                }
            },
        };
        let readback_elapsed_ms = (clock::now_ms() - readback_start_ms).max(0.0) as f32;
        add_elapsed_ns(&self.perf_counters.ns_commit_readback, t_readback);
        let t_apply = std::time::Instant::now();
        self.ema_sync_readback_ms = if self.ema_sync_readback_ms <= 0.001 {
            readback_elapsed_ms
        } else {
            self.ema_sync_readback_ms * 0.75 + readback_elapsed_ms * 0.25
        };

        // Step B: Tight, microsecond documents.write() lock ONLY for applying committed tiles,
        // recording CoW history deltas, draining dirty LOD coords, and queueing a lightweight
        // metadata-only thumbnail job (ZERO HashMap clone or memory-budget disk I/O under lock!).
        struct PostCommitWork {
            doc_id: String,
            layer_id: String,
            entry_id: Option<String>,
            dirty_rect: RectI32,
            history: crate::history::HistoryStateSnapshot,
            mask_changed: bool,
            dirty_lods: [Vec<TileCoord>; crate::tiles::LOD_LEVELS],
            cleared_coords: Vec<TileCoord>,
            scratch: Arc<dyn ScratchBackend>,
            thumb_job: ThumbnailJob,
            stroke_id: String,
            touched_coords: Vec<TileCoord>,
            collab_capture_id: Option<u64>,
        }

        let post_work: Option<PostCommitWork> = {
            let mut mgr = self.documents.write();
            let Some(doc) = mgr.get_document_mut(&active.doc_id) else {
                self.renderer.clear_live_stroke();
                return;
            };
            let doc_w = doc.dimensions.width;
            let doc_h = doc.dimensions.height;
            let Some(layer) = doc.layer_mut(&active.layer_id) else {
                self.renderer.clear_live_stroke();
                return;
            };

            let (deltas, dirty_rect, mask_changed, cleared_coords, dirty_lods, scratch) =
                match gpu_commit {
                    GpuCommitResult::NaturalPaint {
                        batch,
                        scratch,
                        mono_thresh,
                        doc_rect,
                    } => {
                        let mut drect = RectI32::empty();
                        for &(c, _, _) in &batch.color_tiles {
                            drect = drect.union(RectI32::new(
                                c.tx * TILE_SIZE as i32,
                                c.ty * TILE_SIZE as i32,
                                TILE_SIZE as u32,
                                TILE_SIZE as u32,
                            ));
                        }
                        let moved = tiles_changed_under_stroke(layer, &active);
                        let (mut all_deltas, mut cleared) =
                            layer.grid.apply_gpu_committed_tiles_with_epochs(
                                &active.layer_id,
                                batch.color_tiles,
                                &active.before_tiles,
                                Some(&active.before_epochs),
                                mono_thresh,
                            );
                        // Natural media paint on a copy of the canvas taken at first touch.
                        crate::collab::rebase_finished_stroke(
                            &mut layer.grid,
                            &mut all_deltas,
                            &mut cleared,
                            &moved,
                            |c| active.before_tiles.get(&c).cloned().flatten(),
                            Some(scratch.as_ref()),
                        );
                        if !batch.impasto_tiles.is_empty() {
                            let before_imp = match &active.kind {
                                ActiveStrokeKind::NaturalPaint {
                                    before_impasto_tiles,
                                    ..
                                } => before_impasto_tiles,
                                _ => &active.before_tiles,
                            };
                            let (imp_deltas, _) =
                                layer.grid.apply_gpu_committed_impasto_tiles_with_epochs(
                                    &active.layer_id,
                                    batch.impasto_tiles,
                                    before_imp,
                                    Some(&active.before_epochs),
                                );
                            all_deltas.extend(imp_deltas);
                            if let Some(light) = active.brush.impasto_layer_light() {
                                layer.meta.impasto_light = Some(light);
                            }
                        }
                        let dlods =
                            layer.grid.dirty_lods.each_mut().map(|set| set.drain().collect());
                        (
                            all_deltas,
                            drect.intersect(doc_rect),
                            false,
                            cleared,
                            dlods,
                            scratch,
                        )
                    }
                    GpuCommitResult::Mask {
                        batch,
                        scratch,
                        painted_on,
                    } => {
                        let moved = tiles_changed_under_stroke(layer, &active);
                        let (mut mask_deltas, _) = layer.grid.apply_gpu_committed_mask_tiles_with_epochs(
                            &active.layer_id,
                            batch.tiles,
                            &active.before_mask_tiles,
                            Some(&active.before_epochs),
                        );
                        crate::collab::rebase_finished_mask_stroke(
                            &mut layer.grid,
                            &mut mask_deltas,
                            &moved,
                            |c| painted_on.get(&c).cloned(),
                            Some(scratch.as_ref()),
                        );
                        layer.meta.mask_version = Some(layer.grid.mask_version);
                        (
                            mask_deltas,
                            batch.dirty_rect,
                            true,
                            Vec::new(),
                            crate::tiles::per_lod(),
                            scratch,
                        )
                    }
                    GpuCommitResult::Raster {
                        batch,
                        scratch,
                        mono_thresh,
                        painted_on,
                    } => {
                        let drect = batch.dirty_rect;
                        let moved = tiles_changed_under_stroke(layer, &active);
                        let (mut deltas, mut cleared) =
                            layer.grid.apply_gpu_committed_tiles_with_epochs(
                                &active.layer_id,
                                batch.tiles,
                                &active.before_tiles,
                                Some(&active.before_epochs),
                                mono_thresh,
                            );
                        // The GPU composited onto the tiles as they were at pen-up.
                        crate::collab::rebase_finished_stroke(
                            &mut layer.grid,
                            &mut deltas,
                            &mut cleared,
                            &moved,
                            |c| painted_on.tiles.get(&c).cloned(),
                            Some(scratch.as_ref()),
                        );
                        let dlods =
                            layer.grid.dirty_lods.each_mut().map(|set| set.drain().collect());
                        layer.grid.remove_relief_of_erased_paint(
                            &active.layer_id,
                            &mut deltas,
                            Some(scratch.as_ref()),
                        );
                        (deltas, drect, false, cleared, dlods, scratch)
                    }
                };

            if deltas.is_empty() {
                None
            } else {
                // Metadata-only job: ZERO `layer.grid.tiles` HashMap clone on the DX12 render thread!
                let thumb_job = ThumbnailJob {
                    doc_id: active.doc_id.clone(),
                    layer_id: active.layer_id.clone(),
                    doc_w,
                    doc_h,
                    layer_version: layer.grid.layer_version,
                    is_mask: mask_changed,
                };

                let is_eraser = active.brush.is_effective_eraser();
                let (action_type, label) = if mask_changed {
                    ("mask", "Mask Stroke")
                } else if is_eraser {
                    ("erase", "Erase")
                } else {
                    ("brush", "Brush Stroke")
                };
                let touched_coords = stroke_touched_raster_coords(&deltas, &cleared_coords);
                let stroke_id = format!("stroke-{}", active.stroke_seed);
                let entry_id = doc.record_stroke_deltas(
                    &active.layer_id,
                    action_type,
                    label,
                    deltas,
                    Some("local".to_string()),
                    Some(stroke_id.clone()),
                );
                // Snapshot the committed tiles under this same write lock so the async wire
                // encoder ships exactly this stroke's result, never a later mutation.
                let collab_capture_id = if mask_changed {
                    None
                } else {
                    crate::collab::capture_layer_tiles(doc, &active.layer_id, &touched_coords)
                        .and_then(|cap| crate::collab::store_tile_captures(vec![cap]))
                };
                let history = doc.history.snapshot();
                self.sync_viewport_frustum_locked(&mut mgr);

                Some(PostCommitWork {
                    doc_id: active.doc_id,
                    layer_id: active.layer_id,
                    entry_id,
                    dirty_rect,
                    history,
                    mask_changed,
                    dirty_lods,
                    cleared_coords,
                    scratch,
                    thumb_job,
                    stroke_id,
                    touched_coords,
                    collab_capture_id,
                })
            }
        };

        add_elapsed_ns(&self.perf_counters.ns_commit_apply, t_apply);

        // Step C: Outside documents.write() — batch mipmaps (1 submit!), clear live stroke,
        // wake off-lock background memory pager, dispatch lightweight thumbnail job, and emit
        // lossless reliable state events!
        self.frame_dirty_doc_bounds = None;

        if let Some(work) = post_work {
            if work.mask_changed {
                self.renderer.invalidate_compositor_cache();
                self.pending_doc_sync = true;
            } else {
                let mgr = self.documents.read();
                if let Some(doc) = mgr.get_document(&work.doc_id) {
                    if let Some(layer) = doc.layer(&work.layer_id) {
                        let mono_thresh =
                            crate::memory::layer_mono_mipmap_threshold(layer, doc.color_mode);
                        let active_lod = crate::compositor::select_lod_for_zoom(
                            self.camera.zoom * self.viewport.dpr.max(0.5),
                        );
                        let t_mipmaps = std::time::Instant::now();
                        self.renderer.update_layer_mipmaps_for_active_lod(
                            &work.doc_id,
                            &work.layer_id,
                            &layer.grid,
                            &work.dirty_lods,
                            &work.cleared_coords,
                            active_lod,
                            mono_thresh,
                            Some(work.scratch.as_ref()),
                        );
                        add_elapsed_ns(&self.perf_counters.ns_commit_mipmaps, t_mipmaps);
                    }
                }
            }
            self.renderer.clear_live_stroke();
            *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
            self.dirty = true;

            // Offload L2 LZ4 / L3 scratch disk budget enforcement off the render thread & write lock!
            self.trigger_memory_pager();

            // Offload PNG thumbnail generation to dedicated background worker thread
            if let Some(ref tx) = self.thumb_tx {
                let _ = tx.send(work.thumb_job);
            }

            // Collab only needs the stroke's endpoints (raster pixels sync as tiles). Shipping
            // every finalized point as JSON over IPC on each pen-up was pure overhead.
            let committed_pts: Vec<CommittedStrokePoint> = if self.collab_points_enabled {
                let n = finalized_points.len();
                let mut ends = Vec::with_capacity(n.min(2));
                if let Some(first) = finalized_points.first() {
                    ends.push(CommittedStrokePoint::from(first.clone()));
                }
                if n > 1 {
                    if let Some(last) = finalized_points.last() {
                        ends.push(CommittedStrokePoint::from(last.clone()));
                    }
                }
                ends
            } else {
                Vec::new()
            };
            if let Some(eid) = work.entry_id {
                self.end_collab_live_for_commit(&work.stroke_id);
                self.send_reliable_event(EngineEvent::StrokeCommitted {
                    doc_id: work.doc_id,
                    layer_id: work.layer_id,
                    entry_id: eid,
                    dirty_rect: work.dirty_rect,
                    history: work.history,
                    points: committed_pts,
                    stroke_id: work.stroke_id,
                    is_mask: work.mask_changed,
                    touched_coords: work.touched_coords,
                    collab_capture_id: work.collab_capture_id,
                });
            } else {
                self.send_reliable_event(EngineEvent::HistoryChanged {
                    doc_id: work.doc_id,
                    history: work.history,
                });
            }
        } else {
            self.renderer.clear_live_stroke();
            self.dirty = true;
        }
    }

    /// Generates ephemeral predicted-head dabs WITHOUT mutating active stroke state or PRNG.
    /// Skips brushes whose visual geometry cannot be faithfully approximated by single-dab stamps
    /// (`NaturalPaint`, `Ribbon`, Dual Brush, Wet Edge, Per-Stroke Paper Grain, pure `Smear`),
    /// and passes `now_ms` for stationary-dwell decay so prediction never spears past a stopped pen.
    fn build_ephemeral_predicted_dabs(&self, now_ms: f64) -> Vec<GpuBrushDab> {
        let Some(ref active) = self.active_gpu_stroke else {
            return Vec::new();
        };
        if matches!(
            active.kind,
            ActiveStrokeKind::NaturalPaint { .. }
                | ActiveStrokeKind::Ribbon { .. }
                | ActiveStrokeKind::Krita(_)
        ) {
            return Vec::new();
        }
        let is_cmix = matches!(active.kind, ActiveStrokeKind::ColorMixingStamp);
        if is_cmix && active.brush.mixing_mode == crate::brush::NaturalMixingMode::Smear {
            return Vec::new();
        }
        // Dual brush, wet edge, and per-stroke paper grain apply post-tile effects that raw
        // viewport dabs cannot match -> skip ephemeral prediction to avoid ghost pops.
        if active.secondary_emitter.is_some()
            || active.brush.wet_edge > 0.01
            || active.brush.wash().is_some()
            || (active.brush.effective_grain_strength() > 0.005
                && !active.brush.paper_texture_apply_each_plot)
        {
            return Vec::new();
        }
        let pred_segs = self.stroke_pipeline.build_predicted_head_at(now_ms);
        if pred_segs.is_empty() {
            return Vec::new();
        }
        let mut temp_emitter = active.primary_emitter.clone_for_prediction();
        let mut out = Vec::with_capacity(64);
        for seg in &pred_segs {
            temp_emitter.emit_segment(seg, None, 0.0, &mut out);
            if out.len() >= 256 {
                out.truncate(256);
                break;
            }
        }
        // Keep predicted head lightweight and visually matched on ColorMixingStamp
        if is_cmix {
            let paint_scale = (active.brush.opacity.clamp(0.05, 1.0)
                * active.brush.density_of_paint.clamp(0.15, 1.0)
                * (0.35 + 0.65 * active.brush.amount_of_paint.clamp(0.0, 1.0)))
            .clamp(0.08, 0.92);
            for dab in &mut out {
                dab.color_rgba[3] = (dab.color_rgba[3] * paint_scale).clamp(0.02, 0.92);
            }
        }
        if !active.symmetry_branches.is_empty() {
            Self::expand_dabs_for_symmetry(&mut out, &active.symmetry_branches);
        }
        out
    }

    fn run_loop(&mut self) {
        crate::shader_stall::mark_render_thread();
        while self.running.load(Ordering::Relaxed) {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.run_loop_iteration()
            })) {
                Ok(true) => {}
                Ok(false) => break,
                Err(payload) => {
                    if !self.handle_render_loop_panic(panic_payload_message(&*payload)) {
                        break;
                    }
                }
            }
            if self.fatal_stop_reason.is_some() {
                break;
            }
        }
        if let Some(message) = self.fatal_stop_reason.take() {
            eprintln!("[ink-engine] Render thread stopping: {message}");
            self.stroke_active.store(false, Ordering::SeqCst);
            self.send_reliable_event(EngineEvent::EngineCrashed { message });
        }
        self.stroke_active.store(false, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        self.deferred_readback_cmds.clear();
        // Gracefully drain & stop background worker threads on engine shutdown
        self.thumb_tx.take();
        if let Some(worker) = self.thumb_worker.take() {
            let _ = worker.join();
        }
        self.memory_pager_tx.take();
        if let Some(worker) = self.memory_pager_worker.take() {
            let _ = worker.join();
        }
    }

    /// wgpu-core still `unwrap()`s some internal HAL calls (e.g. `PendingWrites::activate` →
    /// `begin_encoding` fails with `Lost` once D3D12 removes the device), so a device removal can
    /// surface as a panic inside any `queue.write_*` before we ever see a `DeviceLost` outcome.
    /// Treat a caught panic like a device loss and rebuild, instead of letting the engine thread
    /// die and leave a permanently black canvas. Returns `false` to stop when panics keep repeating
    /// (a deterministic logic bug, not a device loss).
    fn handle_render_loop_panic(&mut self, panic_msg: String) -> bool {
        const PANIC_WINDOW_MS: f64 = 60_000.0;
        const MAX_PANICS_PER_WINDOW: usize = 8;

        let now = clock::now_ms();
        self.recent_loop_panics_ms.push_back(now);
        while self
            .recent_loop_panics_ms
            .front()
            .is_some_and(|&t| now - t > PANIC_WINDOW_MS)
        {
            self.recent_loop_panics_ms.pop_front();
        }
        self.inside_acquired_frame = false;
        self.stroke_active.store(false, Ordering::SeqCst);
        if let Some(renderer) = self.renderer.0.as_ref() {
            renderer.mark_device_error(&panic_msg);
        }
        if self.recent_loop_panics_ms.len() > MAX_PANICS_PER_WINDOW {
            eprintln!(
                "[ink-engine] Render loop panicked {} times within 60 s — stopping: {panic_msg}",
                self.recent_loop_panics_ms.len()
            );
            self.fatal_stop_reason = Some(format!(
                "render loop panicked {} times within 60 s: {panic_msg}",
                self.recent_loop_panics_ms.len()
            ));
            return false;
        }
        eprintln!("[ink-engine] Render loop panicked — rebuilding GPU device: {panic_msg}");
        self.pending_post_present_commit_ms = None;
        self.pending_loss_panic = Some(panic_msg);
        self.recover_from_device_lost();
        true
    }

    /// One render-loop pass. Returns `false` when the engine should stop.
    fn run_loop_iteration(&mut self) -> bool {
        {
            #[cfg(test)]
            match self.force_device_lost_test.swap(0, Ordering::AcqRel) {
                1 => {
                    self.recover_from_device_lost();
                    return true;
                }
                2 => panic!("simulated wgpu-core panic on lost device"),
                _ => {}
            }
            let cpu_mode = self.is_cpu_mode();
            if !cpu_mode && !self.renderer.is_present() {
                self.recover_from_device_lost();
                return true;
            }
            // A device error flagged OUTSIDE frame acquisition (e.g. the host reporting its
            // DirectComposition device lost from an idle viewport commit) must not wait for the
            // next dirty frame: recover right away.
            if !cpu_mode
                && !self.inside_acquired_frame
                && self.pending_post_present_commit_ms.is_none()
                && self.renderer.has_device_error()
            {
                self.recover_from_device_lost();
                return true;
            }
            // The host asked for its last composition commit to be retried (transient failure
            // or a throttled loss report): retry without waiting for the next presented frame.
            if !self.inside_acquired_frame && self.pending_post_present_commit_ms.is_none() {
                if let Some(cpu) = self.cpu.as_mut() {
                    if !cpu.presenter.retry_pending_commit() {
                        cpu.presenter.recover_visual();
                        self.viewport_commit_pending = true;
                        self.dirty = true;
                    }
                } else {
                    self.renderer.retry_pending_composition_commit();
                }
            }
            if !self.drain_commands() {
                return false;
            }
            self.sync_active_document_if_needed();
            // Drain nav gestures BEFORE tablet rings so Space+Drag / Middle-Button nav
            // activates and commits any prior stroke before concurrent stylus packets in the same frame.
            if !self.drain_nav_ring() {
                return false;
            }
            if !self.drain_tablet_rings() {
                return false;
            }
            self.flush_pending_stroke_batch();
            self.sync_active_document_if_needed();

            let now = clock::now_ms();

            // Post-camera-settle (~120 ms) stack cache warm-up so pan/zoom stop never hitches on next pen-down
            if let Some(warmup_at) = self.camera_settle_warmup_deadline_ms {
                if now >= warmup_at && !self.navigator.is_active() && !self.is_any_stroke_active() {
                    self.camera_settle_warmup_deadline_ms = None;
                    self.sync_viewport_frustum();
                    self.dirty = true;
                }
            }

            // Animate marching ants at Wave 2A's 18 Hz idle cadence (both GPU and CPU backends)
            // using lock-free cached selection presence (ZERO `documents.read()` per wake!).
            let has_active_sel = self.visible
                && (self.has_selection_cache.load(Ordering::Relaxed)
                    || self
                        .active_gpu_stroke
                        .as_ref()
                        .is_some_and(|s| s.is_selection_stroke));
            let should_redraw_ants = if let Some(cpu) = self.cpu.as_ref() {
                cpu.should_redraw_marching_ants_idle(now)
            } else {
                self.renderer.should_redraw_marching_ants_idle(now)
            };
            if has_active_sel && should_redraw_ants {
                self.dirty = true;
            }

            let can_render =
                self.visible && self.viewport.width_px > 0 && self.viewport.height_px > 0;
            if self.dirty && can_render && now >= self.skipped_retry_after_ms {
                self.render_and_present(now);
            } else if !self.dirty || !can_render {
                if !self.legacy_pending_dabs.is_empty() {
                    self.legacy_pending_dabs.clear();
                }
                // Prevent stale non-rendering hover/out-of-viewport timestamps from polluting
                // the next active stroke frame's input-to-present latency (I2P).
                self.newest_input_timestamp_ms = 0.0;
            }

            self.flush_throttled_events(clock::now_ms());
            self.finish_brush_prep_if_idle();

            // Drain at most ONE deferred offscreen readback (Brush Preview / Navigator / Timelapse)
            // only when no live stroke is in progress so live drawing is never stalled.
            if !self.is_any_stroke_active() {
                if let Some(deferred) = self.deferred_readback_cmds.pop_front() {
                    self.execute_readback_command(deferred);
                }
            }

            let now_after = clock::now_ms();
            let waiting_skipped_backoff = self.dirty && can_render && now_after < self.skipped_retry_after_ms;
            let pending_render = self.dirty && can_render && !waiting_skipped_backoff;
            let has_stashed_inputs =
                !self.merged_samples.is_empty() || !self.stashed_nav_events.is_empty();
            let has_deferred_readback =
                !self.deferred_readback_cmds.is_empty() && !self.is_any_stroke_active();
            if has_deferred_readback || has_stashed_inputs {
                // Immediately continue next iteration without sleeping
            } else if waiting_skipped_backoff {
                let wait_ms = (self.skipped_retry_after_ms - now_after).clamp(1.0, 16.0) as u64;
                self.wake.wait_timeout(Duration::from_millis(wait_ms));
            } else if has_active_sel && !pending_render {
                self.wake.wait_timeout(Duration::from_millis(55));
            } else if !pending_render && self.camera_settle_warmup_deadline_ms.is_some() {
                self.wake.wait_timeout(Duration::from_millis(20));
            } else if !pending_render
                && !self.pending_camera_emit
                && !self.pending_camera_commit
                && self.pending_wheel_commit_deadline_ms.is_none()
            {
                self.wake.wait_timeout(Duration::from_millis(50));
            } else if !pending_render && self.pending_wheel_commit_deadline_ms.is_some() {
                self.wake.wait_timeout(Duration::from_millis(16));
            } else if !pending_render {
                self.wake.wait_timeout(Duration::from_millis(8));
            }
        }
        true
    }

    fn execute_readback_command(&mut self, cmd: EngineCommand) {
        if self.is_cpu_mode() {
            self.cpu_execute_readback_command(cmd);
            return;
        }
        match cmd {
            EngineCommand::RenderDocumentFlattened {
                doc_id,
                options,
                reply,
            } => {
                // Take a microsecond zero-copy Arc<TileData> snapshot under docs.read() and
                // drop the read guard BEFORE GPU flattening & readback!
                let snap_res = {
                    let mgr = self.documents.read();
                    let scratch = Arc::clone(mgr.scratch_backend());
                    let doc_opt = match doc_id.as_deref() {
                        Some(id) => mgr.get_document(id),
                        None => mgr.active_document(),
                    };
                    match doc_opt {
                        Some(doc) => Ok((doc.clone_cow_snapshot_for_tool(), scratch)),
                        None => Err("No active document available for GPU flatten".to_string()),
                    }
                };
                let res = match snap_res {
                    Ok((mut snapshot, scratch)) => snapshot
                        .settle_snapshot_for_saving(Some(scratch.as_ref()))
                        .and_then(|()| {
                            self.renderer.render_document_flattened(
                                &snapshot,
                                Some(scratch.as_ref()),
                                &options,
                            )
                        }),
                    Err(e) => Err(e),
                };
                let _ = reply.send(res);
            }
            EngineCommand::RenderSnapshotFlattened { doc, options, reply } => {
                let res = self.renderer.render_document_flattened(&doc, None, &options);
                let no_active_docs = self.documents.read().active_document().is_none();
                self.renderer.invalidate_document(&doc.id, no_active_docs);
                *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                self.dirty = true;
                let _ = reply.send(res);
            }
            EngineCommand::RenderLayerThumbnail {
                doc_id,
                layer_id,
                max_dim,
                reply,
            } => {
                let snap_res = {
                    let mgr = self.documents.read();
                    let scratch = Arc::clone(mgr.scratch_backend());
                    let doc_opt = match doc_id.as_deref() {
                        Some(id) => mgr.get_document(id),
                        None => mgr.active_document(),
                    };
                    match doc_opt {
                        Some(doc) => Ok((doc.clone_cow_snapshot(), scratch)),
                        None => Err("No active document available for GPU thumbnail".to_string()),
                    }
                };
                let res = match snap_res {
                    Ok((snapshot, scratch)) => self.renderer.render_layer_thumbnail_gpu(
                        &snapshot,
                        &layer_id,
                        Some(scratch.as_ref()),
                        max_dim,
                    ),
                    Err(e) => Err(e),
                };
                let _ = reply.send(res);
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
            EngineCommand::RenderScratchpadPreview {
                brush,
                strokes,
                width,
                height,
                reply,
            } => {
                let res = self.renderer.render_scratchpad_preview_rgba8(
                    &brush,
                    &strokes,
                    width,
                    height,
                    &self.global_pressure_curve,
                    self.global_pressure_lut.as_ref(),
                );
                let _ = reply.send(res);
            }
            _ => {}
        }
    }

    fn drain_commands(&mut self) -> bool {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            // CPU mode handles every renderer-bound command itself; the rest falls through.
            let cmd = if self.is_cpu_mode() {
                match self.cpu_intercept_command(cmd) {
                    Some(cmd) => cmd,
                    None => continue,
                }
            } else {
                cmd
            };
            match cmd {
                EngineCommand::SetViewport(vp) => {
                    if self.viewport != vp {
                        self.viewport = vp;
                        self.viewport_commit_pending = true;
                        let clamped = self.sanitize_and_clamp_camera(self.camera);
                        if clamped != self.camera {
                            self.camera = clamped;
                            self.pending_camera_emit = true;
                            self.pending_camera_commit = true;
                        }
                        self.sync_viewport_frustum();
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
                    let has_active_doc = self.documents.read().active_document().is_some();                    if has_active_doc {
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
                    let hidden: std::collections::HashSet<String> = cfg
                        .cel_visibility_overrides
                        .iter()
                        .filter(|(_, visible)| !**visible)
                        .map(|(id, _)| id.clone())
                        .collect();
                    // Also with an unchanged configuration: the document can be a new one
                    let is_new = (self.documents.read().active_document())
                        .is_some_and(|doc| *doc.hidden_on_canvas != hidden);
                    if is_new {
                        self.documents.write().set_hidden_on_canvas(hidden);
                    }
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
                EngineCommand::InvalidateDocument(doc_id) => {
                    let no_active_docs = self.documents.read().active_document().is_none();
                    self.renderer.invalidate_document(&doc_id, no_active_docs);
                    *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                    if no_active_docs {
                        self.has_selection_cache.store(false, Ordering::Release);
                    }
                    self.dirty = true;
                }
                cmd @ EngineCommand::RenderDocumentFlattened { .. }
                | cmd @ EngineCommand::RenderSnapshotFlattened { .. }
                | cmd @ EngineCommand::RenderLayerThumbnail { .. } => {
                    if self.is_any_stroke_active() {
                        self.deferred_readback_cmds.push_back(cmd);
                    } else {
                        self.execute_readback_command(cmd);
                    }
                }
                EngineCommand::SetCamera(cam) => {
                    // Never allow an in-flight async JS camera echo to snap `self.camera`
                    // backward while the native 120-240 Hz navigator actively owns a gesture.
                    if self.navigator.is_active() {
                        continue;
                    }
                    let sanitized = self.sanitize_and_clamp_camera(cam);
                    if self.camera != sanitized {
                        self.camera = sanitized;
                        self.sync_viewport_frustum();
                        self.camera_settle_warmup_deadline_ms =
                            Some(clock::now_ms() + CAMERA_SETTLE_WARMUP_DELAY_MS);
                        self.dirty = true;
                    }
                }
                EngineCommand::SetCursorConfig(cfg) => {
                    if self.cursor_cfg != cfg {
                        if self.cursor_cfg.rotation_source != cfg.rotation_source {
                            self.reset_cursor_rotation(true);
                        }
                        self.cursor_cfg = cfg;
                        self.dirty = true;
                    }
                }
                EngineCommand::SetCursorShape(shape) => {
                    self.renderer.set_cursor_shape(shape.as_deref());
                    self.cursor_shape = shape;
                    // A new brush tip starts upright; direction re-acquires on the next movement.
                    self.reset_cursor_rotation(true);
                    self.dirty = true;
                }
                EngineCommand::SetBrushParams(params) => {
                    self.brush_params = params;
                    self.full_brush = NativeBrushConfig::from_basic_params(&params);
                    self.brush_pressure_lut = None;
                }
                EngineCommand::SetFullBrushConfig(cfg) => {
                    self.brush_pressure_lut = cfg
                        .effective_pressure_curve()
                        .map(CompiledCurveLut::compile);
                    self.full_brush = *cfg;
                    self.request_brush_prep();
                }
                EngineCommand::CleanDirtyBrush(preset_key) => {
                    self.renderer.clean_dirty_brush(preset_key.as_deref());
                }
                EngineCommand::SetMaskMode(enabled) => {
                    self.mask_mode = enabled;
                }
                cmd @ EngineCommand::RenderBrushPreview { .. }
                | cmd @ EngineCommand::RenderScratchpadPreview { .. } => {
                    if self.is_any_stroke_active() {
                        self.deferred_readback_cmds.push_back(cmd);
                    } else {
                        self.execute_readback_command(cmd);
                    }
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
                EngineCommand::SetQuickShapeEnabled(enabled) => {
                    self.quick_shape_enabled = enabled;
                }
                EngineCommand::QuickShapeApply { id, points } => {
                    self.quick_shape_apply(id, &points);
                }
                EngineCommand::SetSymmetryRuler(cfg) => {
                    self.symmetry_ruler = cfg;
                }
                EngineCommand::SetStabilizerMode {
                    mode,
                    pull_string_radius_px,
                } => {
                    let r = pull_string_radius_px.max(0.0);
                    self.full_brush.stabilizer_mode = mode;
                    self.full_brush.pull_string_radius = r;
                    self.stroke_pipeline.set_stabilizer_mode(mode, r);
                    if mode != StabilizerMode::PullString {
                        self.renderer.set_cursor_tether(None);
                    }
                    self.dirty = true;
                }
                EngineCommand::SetCursorProOptions(opts) => {
                    self.cursor_pro_options = opts;
                    self.renderer.set_cursor_pro_options(opts);
                    self.dirty = true;
                }
                EngineCommand::VectorEdit { edit, reply } => {
                    let _ = reply.send(self.vector_edit(edit));
                }
                EngineCommand::SetVectorEraserMode(mode) => {
                    self.vector_eraser_mode = mode;
                }
                EngineCommand::BarrierFlushOrCancelStroke { commit, reply } => {
                    self.cancel_vector_preview();
                    if commit {
                        self.drain_active_stroke_tail_samples();
                        if let Some(ts) = self.pending_post_present_commit_ms.take() {
                            self.finish_and_commit_gpu_stroke(ts);
                        } else if self.is_any_stroke_active() {
                            self.finish_and_commit_gpu_stroke(clock::now_ms());
                        }
                    } else {
                        self.pending_post_present_commit_ms = None;
                        self.cancel_active_stroke();
                    }
                    self.sync_stroke_active_flag();
                    self.refresh_has_selection_cache();
                    let _ = reply.send(());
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
                    } else {
                        self.invalidate_brush_prep();
                        let evicted = self.renderer.drain_evicted_brush_texture_hashes();
                        if !evicted.is_empty() {
                            self.send_reliable_event(EngineEvent::BrushTexturesEvicted(evicted));
                        }
                    }
                }
                EngineCommand::SetInteractionPolicy(policy) => {
                    let tool_changed = self.policy.active_tool != policy.active_tool;
                    self.policy = policy;
                    // Shift and Alt adjust a held shape, although Alt also picks the eyedropper.
                    let adjusts_shape = self.is_quick_shape_applied() && !policy.modal_open;
                    if (!policy.native_stroke_enabled
                        || !policy.active_tool.is_native_stroke_tool()
                        || policy.modal_open)
                        && !adjusts_shape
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
                            self.stylus_nav_backend = 0;
                            self.cursor_local_phys = None;
                            self.newest_input_timestamp_ms = 0.0;
                            // Commit any staged 0×0 hidden DirectComposition rect on the render
                            // thread (serializing all DComp commits on one thread) and release
                            // transient VRAM immediately while hidden/minimized.
                            self.renderer.commit_surface_viewport_unconditional();
                            self.viewport_commit_pending = false;
                            self.renderer.trim_deep_idle();
                            let evicted = self.renderer.drain_evicted_brush_texture_hashes();
                            if !evicted.is_empty() {
                                self.send_reliable_event(EngineEvent::BrushTexturesEvicted(evicted));
                            }
                            self.compositor_trimmed_since_last_present = true;
                            self.deep_idle_trimmed_since_last_present = true;
                            self.needs_idle_gpu_poll = true;
                            *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                        } else {
                            self.viewport_commit_pending = true;
                            self.dirty = true;
                        }
                    } else if vis {
                        // Ensure any newly staged DirectComposition offset/clip rect is committed
                        // even when `SetVisible(true)` arrives while already visible.
                        self.viewport_commit_pending = true;
                        self.dirty = true;
                    } else {
                        // Even when already hidden, flush any newly staged hidden DComp rect.
                        self.renderer.commit_surface_viewport_unconditional();
                        self.viewport_commit_pending = false;
                    }
                }
                EngineCommand::ClearCanvas => {
                    self.cancel_active_stroke();
                    self.active_stroke_dabs = 0;
                    let cleared_info: Option<(String, crate::history::HistoryStateSnapshot)> = {
                        let mut mgr = self.documents.write();
                        if let Some(doc) = mgr.active_document_mut() {
                            if let Some(aid) = doc.active_layer_id.clone() {
                                if self.mask_mode && doc.layer(&aid).is_some_and(|l| l.grid.has_mask)
                                {
                                    if !doc.layer(&aid).is_some_and(|l| l.is_mask_disabled()) {
                                        if doc.selection.is_some() {
                                            let _ = crate::selection::fill_selection_mask(
                                                doc,
                                                &aid,
                                                0,
                                                1.0,
                                                crate::selection::MaskFillRegion::Inside,
                                                "Clear Selection",
                                                None,
                                            );
                                        } else {
                                            let _ = doc.clear_layer_mask(&aid, true);
                                        }
                                    }
                                } else {
                                    let _ = doc.clear_layer(&aid, true);
                                }
                            }
                            Some((doc.id.clone(), doc.history.snapshot()))
                        } else {
                            None
                        }
                    };
                    if let Some((doc_id, history)) = cleared_info {
                        self.pending_doc_sync = true;
                        self.refresh_has_selection_cache();
                        self.send_reliable_event(EngineEvent::HistoryChanged {
                            doc_id,
                            history,
                        });
                    } else {
                        self.renderer.clear_canvas();
                    }
                    self.dirty = true;
                }
                EngineCommand::SyncActiveDocument => {
                    self.pending_doc_sync = true;
                    self.refresh_has_selection_cache();
                    self.dirty = true;
                }
                EngineCommand::SetVramBudget(budget_bytes) => {
                    if self.is_any_stroke_active() {
                        self.pending_vram_budget = Some(budget_bytes);
                    } else {
                        self.pending_vram_budget = None;
                        self.renderer.set_vram_budget(budget_bytes);
                        *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                        self.pending_doc_sync = true;
                        self.dirty = true;
                    }
                }
                EngineCommand::FlushGpuPool => {
                    self.renderer.flush_gpu_pool();
                    *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                }
                EngineCommand::NotifySurfaceInvalidated => {
                    // Defer swapchain reconfigure until next frame (after any concurrent SetViewport
                    // updates dimensions) so minimize-restore and WM_DPICHANGED never reconfigure twice!
                    self.renderer.schedule_reconfigure();
                    self.viewport_commit_pending = true;
                    self.dirty = true;
                    self.send_reliable_event(EngineEvent::ViewportInvalidated);
                }
                EngineCommand::RequestRepaint => {
                    if self.visible && self.viewport.width_px > 0 && self.viewport.height_px > 0 {
                        self.dirty = true;
                    }
                }
                #[cfg(target_os = "linux")]
                EngineCommand::CaptureViewportFrame { reply } => {
                    if !(self.visible && self.viewport.width_px > 0 && self.viewport.height_px > 0) {
                        let _ = reply.send(Err("The canvas is not visible".to_string()));
                    } else if !self.renderer.is_present() {
                        let _ = reply.send(Err("The canvas renderer is not ready".to_string()));
                    } else {
                        // Rendered (and read back) by the next frame, even on an idle canvas.
                        self.renderer.request_viewport_capture(reply);
                        self.dirty = true;
                    }
                }
                EngineCommand::ResetActiveInteractions => {
                    let mut changed = false;
                    if let Some(ts) = self.pending_post_present_commit_ms.take() {
                        self.finish_and_commit_gpu_stroke(ts);
                        changed = true;
                    } else if self.is_any_stroke_active() {
                        self.finish_and_commit_gpu_stroke(clock::now_ms());
                        changed = true;
                    }
                    self.active_stroke_backend = 0;
                    self.active_mouse_stroke_start = None;
                    self.stylus_nav_backend = 0;
                    if self.navigator.end() {
                        self.pending_camera_emit = true;
                        self.pending_camera_commit = true;
                        changed = true;
                    }
                    self.merged_samples.clear();
                    self.stashed_nav_events.clear();
                    self.reset_cursor_rotation(false);
                    if self.cursor_local_phys.is_some() {
                        self.cursor_local_phys = None;
                        changed = true;
                    }
                    self.newest_input_timestamp_ms = 0.0;
                    self.latest_pointer_doc = None;
                    self.latest_pointer_pressure = 0.0;
                    self.pointer_stat_dirty = true;
                    self.sync_stroke_active_flag();
                    if changed && self.visible && self.viewport.width_px > 0 && self.viewport.height_px > 0 {
                        self.dirty = true;
                    }
                }
                EngineCommand::LiquifyBegin {
                    multi_layer,
                    layer_ids,
                    target_mask,
                    reply,
                } => {
                    let res = {
                        let mgr = self.documents.read();
                        match mgr.active_document() {
                            Some(doc) => self.renderer.liquify_begin_with_target(
                                doc,
                                multi_layer,
                                layer_ids.as_deref(),
                                target_mask,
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
                    ignore_selection,
                    target_mask,
                    reply,
                } => {
                    let res = {
                        let mut mgr = self.documents.write();
                        let scratch = Arc::clone(mgr.scratch_backend());
                        match mgr.active_document_mut() {
                            Some(doc) => {
                                let r = self.renderer.transform_begin_full(
                                    doc,
                                    mode,
                                    layer_ids.as_deref(),
                                    ignore_selection,
                                    target_mask,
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
                    let moved = self.lines_of_transform();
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
                    if res.as_ref().is_ok_and(|r| r.modified) {
                        self.move_lines_with_transform(moved);
                    }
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
                EngineCommand::SetToolPreviewMask8 {
                    rect,
                    mask8,
                    layer_id,
                } => {
                    self.renderer
                        .set_tool_preview_mask8(rect, &mask8, layer_id);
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
                EngineCommand::RemoteStrokeFinish { peer_id, stroke_id } => {
                    self.renderer.remote_stroke_finish(&peer_id, &stroke_id);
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
                EngineCommand::RemoteStrokesHandoff { strokes } => {
                    self.renderer.remote_strokes_handoff(&strokes);
                    self.pending_doc_sync = true;
                    self.dirty = true;
                }
                EngineCommand::RemoteLayerDispose { layer_id } => {
                    self.renderer.remote_layer_dispose(&layer_id);
                    self.dirty = true;
                }
                EngineCommand::RemoteDraftsClear => {
                    self.renderer.remote_drafts_clear_all();
                    self.dirty = true;
                }
                EngineCommand::SetCollabPointsEnabled(enabled) => {
                    self.collab_points_enabled = enabled;
                    if !enabled {
                        // Disconnected: nobody to tell, just stop streaming.
                        self.collab_live = None;
                    }
                }
                EngineCommand::Shutdown => {
                    return false;
                }
            }
        }
        true
    }

    /// Commits the active stroke immediately when outside an acquired DXGI swapchain frame,
    /// OR defers finalize/readback/commit strictly until after `present()` when called during
    /// the post-acquire drain (preventing any swapchain stall on pen-up!).
    fn commit_or_defer_active_stroke(&mut self, lift_timestamp_ms: f64) {
        if self.inside_acquired_frame {
            self.flush_pending_stroke_batch();
            self.pending_post_present_commit_ms = Some(lift_timestamp_ms);
            self.dirty = true;
        } else {
            self.finish_and_commit_gpu_stroke(lift_timestamp_ms);
        }
    }

    fn drain_tablet_rings(&mut self) -> bool {
        self.drain_tablet_rings_inner(true)
    }

    fn drain_tablet_rings_inner(&mut self, allow_commands: bool) -> bool {
        // Profile input processing, excluding any pen-up commit that happens inside the drain.
        let t0 = std::time::Instant::now();
        let commit_before = self.perf_counters.ns_commit.load(Ordering::Relaxed);
        let keep_running = self.drain_tablet_rings_inner_untimed(allow_commands);
        let elapsed = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        let commit_ns = self
            .perf_counters
            .ns_commit
            .load(Ordering::Relaxed)
            .saturating_sub(commit_before);
        self.perf_counters
            .ns_input
            .fetch_add(elapsed.saturating_sub(commit_ns), Ordering::Relaxed);
        keep_running
    }

    fn drain_tablet_rings_inner_untimed(&mut self, allow_commands: bool) -> bool {
        if !allow_commands && (!self.cmd_rx.is_empty() || self.pending_post_present_commit_ms.is_some()) {
            return true;
        }
        while let Ok(s) = self.consumers.wintab.pop() {
            self.merged_samples.push(s);
        }
        while let Ok(s) = self.consumers.winink.pop() {
            self.merged_samples.push(s);
        }
        if self.merged_samples.is_empty() {
            return true;
        }
        // Release/Acquire barrier AFTER popping: any command (e.g. SetFullBrushConfig,
        // SetCamera, SetInteractionPolicy, SyncActiveDocument) sent before these samples were
        // pushed is now guaranteed visible in `cmd_rx`.
        if !self.cmd_rx.is_empty() {
            if !allow_commands {
                // Keep popped samples stashed in `self.merged_samples` for the next iteration
                // right after `drain_commands()` runs (never process ahead of pending commands!).
                return true;
            }
            if !self.drain_commands() {
                self.merged_samples.clear();
                return false;
            }
            self.sync_active_document_if_needed();
        }
        if self.merged_samples.len() > 1 {
            self.merged_samples.sort_by(|a, b| {
                a.timestamp_ms
                    .partial_cmp(&b.timestamp_ms)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }

        let mut samples = std::mem::take(&mut self.merged_samples);
        let mut consumed = 0usize;
        for sample in &samples {
            let deferred_for_replay = self.process_tablet_sample(*sample);
            if deferred_for_replay {
                // Incoming `phase == 1` deferred an active stroke commit until after `present()`;
                // keep this sample at the head of `self.merged_samples` for immediate replay!
                break;
            }
            consumed += 1;
            if self.inside_acquired_frame && self.pending_post_present_commit_ms.is_some() {
                // Pen-up commit was deferred until after `present()`; stash any subsequent
                // samples in this burst (e.g. rapid next stroke) for immediately after commit!
                break;
            }
        }
        if consumed < samples.len() {
            self.merged_samples.extend_from_slice(&samples[consumed..]);
        }
        samples.clear();
        if self.merged_samples.is_empty() {
            self.merged_samples = samples;
        }
        true
    }

    fn set_cursor_dyn_angle(&mut self, angle_deg: f32) {
        self.cursor_dyn_angle_deg = angle_deg;
        self.cursor_dyn_has_angle = true;
        if let Some(renderer) = self.renderer.0.as_mut() {
            renderer.set_cursor_dynamic_angle(angle_deg);
        }
    }

    fn reset_cursor_rotation(&mut self, clear_angle: bool) {
        self.cursor_dir_anchor = None;
        self.cursor_dyn_has_angle = false;
        if clear_angle {
            self.cursor_dyn_angle_deg = 0.0;
            if let Some(renderer) = self.renderer.0.as_mut() {
                renderer.set_cursor_dynamic_angle(0.0);
            }
        }
    }

    /// Rotates the brush-tip cursor like the stroke will: along the drag direction, the pen's
    /// tilt azimuth, or its barrel twist (mirrors the UI's `computeNextDynamicCursorAngleDeg`).
    fn update_cursor_rotation(&mut self, local_phys: (f32, f32), pen: Option<(f32, f32, f32)>) {
        let mut source = self.cursor_cfg.rotation_source;
        let mut direction_offset = 0.0;
        if source == CursorRotationSource::Tilt
            && self.full_brush.dynamics.tilt_follows_direction
            && pen.is_none_or(|(tx, ty, _)| crate::brush::dynamics::is_pen_upright(tx, ty))
        {
            source = CursorRotationSource::Direction;
            // Cancels what the cursor adds to the tilt.
            direction_offset = 90.0 - self.cursor_cfg.orientation_offset_deg;
        }
        match source {
            CursorRotationSource::None => {}
            CursorRotationSource::Twist => {
                if let Some((_, _, twist)) = pen.filter(|p| p.2.is_finite()) {
                    self.set_cursor_dyn_angle(normalize_angle_deg(twist));
                    self.dirty = true;
                }
            }
            CursorRotationSource::Tilt => {
                let (tx, ty, _) = pen.unwrap_or_default();
                if crate::brush::dynamics::is_pen_upright(tx, ty) {
                    // The dabs keep the plain tip angle then: cancel what the cursor adds to it.
                    let neutral = normalize_angle_deg(90.0 - self.cursor_cfg.orientation_offset_deg);
                    if !self.cursor_dyn_has_angle || self.cursor_dyn_angle_deg != neutral {
                        self.set_cursor_dyn_angle(neutral);
                        self.dirty = true;
                    }
                } else {
                    if tx.hypot(ty) > 3.0 {
                        let target = tx.atan2(-ty).to_degrees();
                        let next = if self.cursor_dyn_has_angle {
                            let delta = normalize_angle_deg(target - self.cursor_dyn_angle_deg);
                            normalize_angle_deg(self.cursor_dyn_angle_deg + delta * 0.65)
                        } else {
                            normalize_angle_deg(target)
                        };
                        self.set_cursor_dyn_angle(next);
                        self.dirty = true;
                    }
                }
            }
            CursorRotationSource::Direction => {
                let Some(anchor) = self.cursor_dir_anchor else {
                    self.cursor_dir_anchor = Some(local_phys);
                    return;
                };
                let dpr = self.viewport.safe_dpr().max(0.01);
                let sdx = (local_phys.0 - anchor.0) / dpr;
                let sdy = (local_phys.1 - anchor.1) / dpr;
                let dist_sq = sdx * sdx + sdy * sdy;
                if dist_sq < 9.0 {
                    return;
                }
                let dist = dist_sq.sqrt();
                let rad = (-self.camera.rotation).to_radians();
                let (s, c) = rad.sin_cos();
                let fx = if self.camera.flip_x { -1.0 } else { 1.0 };
                let fy = if self.camera.flip_y { -1.0 } else { 1.0 };
                let cdx = (sdx * c - sdy * s) * fx;
                let cdy = (sdx * s + sdy * c) * fy;
                let target = cdy.atan2(cdx).to_degrees() + direction_offset;
                let next = if self.cursor_dyn_has_angle {
                    let delta = normalize_angle_deg(target - self.cursor_dyn_angle_deg);
                    let blend = (0.35 + dist * 0.03).min(0.85);
                    normalize_angle_deg(self.cursor_dyn_angle_deg + delta * blend)
                } else {
                    normalize_angle_deg(target)
                };
                self.set_cursor_dyn_angle(next);
                self.cursor_dir_anchor = Some(local_phys);
                self.dirty = true;
            }
        }
    }

    /// Processes a single stylus or mouse input sample.
    /// Returns `true` (`deferred_for_replay`) when `inside_acquired_frame` deferred an active
    /// stroke commit before processing a new `phase == 1` sample, signaling the caller to keep
    /// this sample unconsumed so it replays immediately after post-present commit completes.
    fn process_tablet_sample(&mut self, sample: NativeInputSample) -> bool {
        self.wake_brush_prep();
        if sample.backend == 1 || sample.backend == 2 {
            self.last_tablet_sample_ms = sample.timestamp_ms;
            if sample.backend == 1 {
                self.last_wintab_sample_ms = sample.timestamp_ms;
            }
        }
        if sample.phase == 1 {
            // Reset any prior hover timestamp cleanly on pen-down so I2P reflects genuine stroke latency
            self.newest_input_timestamp_ms = sample.timestamp_ms;
        } else if sample.phase != 4 && sample.timestamp_ms > self.newest_input_timestamp_ms {
            self.newest_input_timestamp_ms = sample.timestamp_ms;
        }

        if sample.phase == 4 {
            if self.stylus_nav_backend != 0 && self.stylus_nav_backend == sample.backend {
                self.stylus_nav_backend = 0;
                if self.navigator.end() {
                    self.pending_camera_emit = true;
                    self.pending_camera_commit = true;
                    self.camera_settle_warmup_deadline_ms =
                        Some(clock::now_ms() + CAMERA_SETTLE_WARMUP_DELAY_MS);
                    self.dirty = true;
                }
            }
            if self.is_any_stroke_active()
                && (self.active_stroke_backend == 0 || self.active_stroke_backend == sample.backend)
            {
                self.commit_or_defer_active_stroke(sample.timestamp_ms);
            }
            if !self.is_any_stroke_active() || self.pending_post_present_commit_ms.is_some() {
                if self.cursor_local_phys.is_some() {
                    self.cursor_local_phys = None;
                    self.dirty = true;
                }
                self.newest_input_timestamp_ms = 0.0;
                self.latest_pointer_doc = None;
                self.latest_pointer_pressure = 0.0;
                self.pointer_stat_dirty = true;
            }
            return false;
        }

        let in_unoccluded = self
            .hit_test
            .is_unoccluded_canvas_point(sample.phys_x, sample.phys_y);

        if self.viewport.contains_phys(sample.phys_x, sample.phys_y) {
            let local_phys = self.viewport.phys_to_local_phys(sample.phys_x, sample.phys_y);
            self.cursor_local_phys = Some(local_phys);
            self.cursor_over_occluded = !in_unoccluded;
            // While an active camera navigation gesture (Space+Pan/Rotate/ZoomDrag) owns the
            // stylus, the brush cursor is hidden: do NOT unconditionally mark `self.dirty = true`
            // on stationary 200-300 Hz tablet packets (only actual camera movement in
            // `navigator.update()` should schedule a frame!).
            if !self.navigator.is_active() {
                let (doc_tx, doc_ty, doc_tw) = self.transform_sample_tilt_twist(&sample);
                self.update_cursor_rotation(local_phys, Some((doc_tx, doc_ty, doc_tw)));
                self.dirty = true;
            }
        } else if self.cursor_local_phys.is_some() {
            self.cursor_local_phys = None;
            self.reset_cursor_rotation(false);
            if !self.navigator.is_active() {
                self.dirty = true;
            }
        }

        let (local_css_x, local_css_y) =
            self.viewport.phys_to_local_css(sample.phys_x, sample.phys_y);
        let (doc_w, doc_h) = self.backend_doc_size();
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

        if self.stylus_nav_backend != 0 {
            if sample.phase == 1 {
                // A fresh touch-down means any previous stylus nav gesture missed its lift:
                // cleanly terminate the stale nav lock and fall through so this new stroke
                // evaluates modifiers fresh instead of staying stuck in Hand/Pan!
                self.stylus_nav_backend = 0;
                if self.navigator.end() {
                    self.pending_camera_emit = true;
                    self.pending_camera_commit = true;
                    self.camera_settle_warmup_deadline_ms =
                        Some(clock::now_ms() + CAMERA_SETTLE_WARMUP_DELAY_MS);
                    self.dirty = true;
                }
            } else {
                if sample.backend != self.stylus_nav_backend {
                    return false;
                }
                match sample.phase {
                    2 => {
                        let snap_15_deg = self.policy.modifier_keys.should_snap_rotation_15_deg(
                            (sample.buttons & 0x0400) != 0,
                            (sample.buttons & 0x0800) != 0,
                            (sample.buttons & 0x0200) != 0,
                        );
                        let prev_cam = self.camera;
                        if self.navigator.update(
                            local_css_x,
                            local_css_y,
                            snap_15_deg,
                            &mut self.camera,
                        ) {
                            self.camera = self.sanitize_and_clamp_camera(self.camera);
                            if self.camera != prev_cam {
                                self.dirty = true;
                                self.pending_camera_emit = true;
                            }
                        }
                    }
                    3 | 0 => {
                        self.stylus_nav_backend = 0;
                        self.apply_nav_click();
                        if self.navigator.end() {
                            self.pending_camera_emit = true;
                            self.pending_camera_commit = true;
                            self.camera_settle_warmup_deadline_ms =
                                Some(clock::now_ms() + CAMERA_SETTLE_WARMUP_DELAY_MS);
                            self.dirty = true;
                        }
                    }
                    _ => {}
                }
                return false;
            }
        }

        if self.navigator.is_active() {
            if self.is_any_stroke_active() {
                self.commit_or_defer_active_stroke(sample.timestamp_ms);
            }
            return false;
        }

        let is_stylus = sample.backend == 1 || sample.backend == 2;
        let text_focused = self.hit_test.text_input_focused();
        let shift_held = (sample.buttons & 0x0100) != 0;
        let alt_held = (sample.buttons & 0x0200) != 0;
        let space_held = (sample.buttons & 0x0400) != 0 && !text_focused;
        let ctrl_held = (sample.buttons & 0x0800) != 0;
        let barrel1_held = is_stylus && (sample.buttons & 2) != 0;
        let barrel2_held = is_stylus && (sample.buttons & 4) != 0;
        let any_barrel_held = barrel1_held || barrel2_held;

        let mk = self.policy.modifier_keys;
        let barrel_action = if barrel2_held {
            mk.stylus_button2
        } else if barrel1_held {
            mk.stylus_button1
        } else {
            ModifierAction::None
        };
        let kbd_action = if text_focused {
            ModifierAction::None
        } else {
            mk.resolve_keyboard_chord(space_held, ctrl_held, shift_held, alt_held)
        };
        let effective_action = if any_barrel_held {
            barrel_action
        } else {
            kbd_action
        };

        match sample.phase {
            1 => {
                // Native 120-240 Hz stylus navigation for configured Space/Chord/Barrel Pan/Rotate/ZoomDrag
                if is_stylus {
                    if let Some(gesture) = effective_action.to_nav_gesture() {
                        if self
                            .hit_test
                            .should_capture_native_nav(sample.phys_x, sample.phys_y)
                        {
                            if self.is_any_stroke_active() {
                                self.commit_or_defer_active_stroke(sample.timestamp_ms);
                                if self.inside_acquired_frame {
                                    return true;
                                }
                            }
                            self.navigator.begin(
                                gesture,
                                local_css_x,
                                local_css_y,
                                self.viewport.css_width(),
                                self.viewport.css_height(),
                                &self.camera,
                                alt_held && (space_held || any_barrel_held),
                            );
                            self.stylus_nav_backend = sample.backend;
                            self.dirty = true;
                        }
                        return false;
                    }
                }

                // Suppress stylus stroke start when a barrel button is mapped to a blocking action
                // (e.g. Eyedropper/Pan), while allowing `None` (unmapped) and `TempEraser` to draw!
                if any_barrel_held && barrel_action.blocks_native_stroke() {
                    return false;
                }

                // Suppress stylus/mouse stroke start synchronously when a blocking modifier action
                // is active (including bare `Alt` Eyedropper by default, `Ctrl+Alt`/`Shift+Alt`
                // brush resize, QuickPalette, or any user-remapped blocking chord) so ZERO stray
                // dot ever paints before frontend IPC completes!
                if effective_action.blocks_native_stroke() {
                    return false;
                }

                // Never let a stray mouse or touch down interrupt an active stylus stroke
                if (sample.backend == 3 || sample.backend == 4)
                    && self.is_any_stroke_active()
                    && (self.active_stroke_backend == 1 || self.active_stroke_backend == 2)
                {
                    return false;
                }
                if self
                    .hit_test
                    .should_capture_native_stroke(sample.phys_x, sample.phys_y)
                {
                    // If a real stylus `phase == 1` arrives right after a raced `MouseDraw` or touch
                    // echo (< 50 ms & within 32 px), cancel that blob cleanly instead of committing
                    // it onto the layer before starting the pressure-sensitive stylus stroke.
                    if self.is_any_stroke_active() {
                        let is_raced_non_stylus_echo = is_stylus
                            && (self.active_stroke_backend == 3 || self.active_stroke_backend == 4)
                            && self.active_mouse_stroke_start.is_some_and(|(mt, mx, my)| {
                                (sample.timestamp_ms - mt).abs() <= 50.0
                                    && (sample.phys_x - mx).hypot(sample.phys_y - my) <= 32.0
                            });
                        if is_raced_non_stylus_echo {
                            self.pending_post_present_commit_ms = None;
                            self.cancel_active_stroke();
                        } else {
                            self.commit_or_defer_active_stroke(sample.timestamp_ms);
                            if self.inside_acquired_frame {
                                return true;
                            }
                        }
                    }
                    let force_temp_eraser = effective_action == ModifierAction::TempEraser;
                    let straight_line_anchor =
                        effective_action == ModifierAction::StraightLine
                            || (shift_held && mk.shift == ModifierAction::StraightLine);
                    self.begin_native_gpu_stroke(
                        doc_x as f64,
                        doc_y as f64,
                        sample,
                        force_temp_eraser,
                        straight_line_anchor,
                    );
                    if !straight_line_anchor {
                        self.quick_shape_begin(doc_x as f64, doc_y as f64, sample);
                    }
                    self.active_stroke_backend = if self.is_any_stroke_active() {
                        sample.backend
                    } else {
                        0
                    };
                    self.active_mouse_stroke_start =
                        if self.active_stroke_backend == 3 || self.active_stroke_backend == 4 {
                            Some((sample.timestamp_ms, sample.phys_x, sample.phys_y))
                        } else {
                            None
                        };
                }
            }
            2 => {
                if any_barrel_held && barrel_action.blocks_native_stroke() {
                    return false;
                }
                if self.is_any_stroke_active()
                    && (self.active_stroke_backend == 0
                        || self.active_stroke_backend == sample.backend)
                {
                    self.push_native_gpu_stroke_move(doc_x as f64, doc_y as f64, sample);
                }
            }
            3 => {
                if self.is_any_stroke_active()
                    && (self.active_stroke_backend == 0
                        || self.active_stroke_backend == sample.backend)
                {
                    self.commit_or_defer_active_stroke(sample.timestamp_ms);
                }
                // Clear hovering GPU brush cursor when a finger lifts off the touchscreen so no
                // floating brush outline remains stuck at the lift point.
                if sample.backend == 4 && self.cursor_local_phys.is_some() {
                    self.cursor_local_phys = None;
                    self.latest_pointer_doc = None;
                    self.latest_pointer_pressure = 0.0;
                    self.pointer_stat_dirty = true;
                    self.dirty = true;
                }
            }
            _ => {}
        }
        false
    }

    fn drain_nav_ring(&mut self) -> bool {
        self.drain_nav_ring_inner(true)
    }

    fn drain_nav_ring_inner(&mut self, allow_commands: bool) -> bool {
        loop {
            if !allow_commands && self.pending_post_present_commit_ms.is_some() {
                break;
            }
            let evt = if let Some(stashed) = self.stashed_nav_events.pop_front() {
                stashed
            } else if let Ok(e) = self.consumers.nav.pop() {
                e
            } else {
                break;
            };
            if !self.cmd_rx.is_empty() {
                if !allow_commands {
                    self.stashed_nav_events.push_front(evt);
                    break;
                }
                if !self.drain_commands() {
                    return false;
                }
                self.sync_active_document_if_needed();
            }
            match evt {
                NativeNavEvent::Hover {
                    phys_x,
                    phys_y,
                    timestamp_ms,
                } => {
                    if self.active_stroke_backend == 1
                        || self.active_stroke_backend == 2
                        || self.active_stroke_backend == 4
                        || timestamp_ms - self.last_tablet_sample_ms < 25.0
                    {
                        continue;
                    }
                    let in_vp = self.viewport.contains_phys(phys_x, phys_y);
                    let in_unoccluded = self.hit_test.is_unoccluded_canvas_point(phys_x, phys_y);
                    if in_vp {
                        if !self.is_any_stroke_active()
                            && timestamp_ms > self.newest_input_timestamp_ms
                        {
                            self.newest_input_timestamp_ms = timestamp_ms;
                        }
                        let local_phys = self.viewport.phys_to_local_phys(phys_x, phys_y);
                        self.cursor_local_phys = Some(local_phys);
                        self.cursor_over_occluded = !in_unoccluded;
                        self.update_cursor_rotation(local_phys, None);
                        let (lx, ly) = self.viewport.phys_to_local_css(phys_x, phys_y);
                        let (doc_w, doc_h) = self.backend_doc_size();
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
                    self.newest_input_timestamp_ms = 0.0;
                    self.reset_cursor_rotation(false);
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
                    zoom_out_on_click,
                    timestamp_ms,
                } => {
                    if timestamp_ms > self.newest_input_timestamp_ms {
                        self.newest_input_timestamp_ms = timestamp_ms;
                    }
                    if self.is_any_stroke_active() {
                        self.commit_or_defer_active_stroke(timestamp_ms);
                        if self.inside_acquired_frame {
                            self.stashed_nav_events.push_front(evt);
                            break;
                        }
                    }
                    let (lx, ly) = self.viewport.phys_to_local_css(phys_x, phys_y);
                    self.stylus_nav_backend = 0;
                    self.camera_settle_warmup_deadline_ms = None;
                    self.navigator.begin(
                        gesture,
                        lx,
                        ly,
                        self.viewport.css_width(),
                        self.viewport.css_height(),
                        &self.camera,
                        zoom_out_on_click,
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
                    let prev_cam = self.camera;
                    if self.navigator.update(
                        lx,
                        ly,
                        snap_15_deg,
                        &mut self.camera,
                    ) {
                        self.camera = self.sanitize_and_clamp_camera(self.camera);
                        if self.camera != prev_cam {
                            self.dirty = true;
                            self.pending_camera_emit = true;
                        }
                    }
                }
                NativeNavEvent::GestureEnd { timestamp_ms } => {
                    if timestamp_ms > self.newest_input_timestamp_ms {
                        self.newest_input_timestamp_ms = timestamp_ms;
                    }
                    self.stylus_nav_backend = 0;
                    self.apply_nav_click();
                    if self.navigator.end() {
                        self.pending_camera_emit = true;
                        self.pending_camera_commit = true;
                        self.camera_settle_warmup_deadline_ms =
                            Some(clock::now_ms() + CAMERA_SETTLE_WARMUP_DELAY_MS);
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
                    // Commit any active stroke cleanly before camera zoom/scroll moves the canvas.
                    if self.is_any_stroke_active() {
                        self.commit_or_defer_active_stroke(timestamp_ms);
                        if self.inside_acquired_frame {
                            self.stashed_nav_events.push_front(evt);
                            break;
                        }
                    }
                    let (lx, ly) = self.viewport.phys_to_local_css(phys_x, phys_y);
                    let prev_cam = self.camera;
                    let changed = if self.policy.wheel_mode == WheelNavMode::Scroll && !ctrl_held {
                        NativeCameraNavigator::apply_wheel_scroll(
                            delta_x,
                            delta_y,
                            shift_held,
                            &mut self.camera,
                        )
                    } else {
                        NativeCameraNavigator::apply_wheel_zoom(lx, ly, delta_y, &mut self.camera)
                    };
                    if changed {
                        self.camera = self.sanitize_and_clamp_camera(self.camera);
                        if self.camera != prev_cam {
                            let now_w = clock::now_ms();
                            self.dirty = true;
                            self.pending_camera_emit = true;
                            // Debounce React state commit (~120ms after last wheel tick) & warm stack cache
                            self.pending_wheel_commit_deadline_ms = Some(now_w + 120.0);
                            self.camera_settle_warmup_deadline_ms =
                                Some(now_w + CAMERA_SETTLE_WARMUP_DELAY_MS);
                        }
                    }
                }
                NativeNavEvent::MouseDraw {
                    phys_x,
                    phys_y,
                    phase,
                    shift_held,
                    alt_held,
                    timestamp_ms,
                } => {
                    // Never allow mouse events to interfere with an actively painting stylus stroke.
                    // OS-synthesized pen-mouse echoes are filtered upstream via `MI_WP_SIGNATURE`
                    // + `is_stylus_in_contact()`, allowing instant 0ms Pen -> Mouse handoff on lift!
                    if self.active_stroke_backend == 1
                        || self.active_stroke_backend == 2
                        || self.active_stroke_backend == 4
                    {
                        continue;
                    }
                    let mut buttons: u16 = if phase == 3 { 0 } else { 1 };
                    if shift_held {
                        buttons |= 0x0100;
                    }
                    if alt_held {
                        buttons |= 0x0200;
                    }
                    let deferred_for_replay = self.process_tablet_sample(NativeInputSample {
                        phys_x,
                        phys_y,
                        pressure: if phase == 3 { 0.0 } else { 1.0 },
                        tilt_x: 0.0,
                        tilt_y: 0.0,
                        twist: 0.0,
                        timestamp_ms,
                        buttons,
                        phase,
                        backend: 3,
                    });
                    if deferred_for_replay {
                        self.stashed_nav_events.push_front(evt);
                        break;
                    }
                }
            }
        }
        true
    }

    /// Called with the swapchain buffer in hand: waits so the input drain that follows reads the
    /// pen as late as the display allows. Returns whether the frame closely follows another one.
    fn start_frame_late(&mut self, blocked_ms: f64) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(follows_frame) = self.start_frame_after_shown() {
            return follows_frame;
        }
        let follows_frame = crate::frame_pacing::blocked(blocked_ms);
        let Some(renderer) = self.renderer.0.as_ref() else { return follows_frame };
        if renderer.is_software_adapter() {
            return follows_frame;
        }
        let now = clock::now_ms();
        let input_ms = std::mem::take(&mut self.presented_input_ms);
        // The buffer came free because the display took the previous frame.
        if blocked_ms > 0.5 && input_ms > 0.0 && now > input_ms {
            let c = &self.perf_counters;
            c.ns_input_to_refresh.fetch_add(((now - input_ms) * 1e6) as u64, Ordering::Relaxed);
            c.input_to_refresh_frames.fetch_add(1, Ordering::Relaxed);
        }
        if self.perf_counters.no_late_start.load(Ordering::Relaxed) {
            return follows_frame;
        }
        let late_before = self.frame_pacer.late_frames();
        let delay_ms = self.frame_pacer.delay_ms(now, blocked_ms, renderer.last_refresh());
        self.perf_counters
            .late_frames
            .fetch_add(self.frame_pacer.late_frames() - late_before, Ordering::Relaxed);
        if delay_ms > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(delay_ms / 1000.0));
        }
        follows_frame
    }

    /// [`Self::start_frame_late`] on a Wayland swapchain, which never blocks: first waits until
    /// the previous frame is on screen, so frames do not queue up. `None` when the compositor does
    /// not report shown frames.
    #[cfg(target_os = "linux")]
    fn start_frame_after_shown(&mut self) -> Option<bool> {
        let renderer = self.renderer.0.as_mut()?;
        let clock = renderer.presentation_mut()?;
        clock.note_input(std::mem::take(&mut self.presented_input_ms));
        let late_start = !self.perf_counters.no_late_start.load(Ordering::Relaxed);
        let reports = if late_start {
            // Frames that need more than a refresh keep overlapping, or the frame rate would halve.
            clock.wait_for_shown(usize::from(!self.frame_pacer.fits_one_refresh()))
        } else {
            clock.poll()
        };
        if let Err(e) = reports {
            eprintln!("[ink-engine] frames are no longer started late: {e}");
            renderer.drop_presentation();
            return None;
        }
        let c = &self.perf_counters;
        let shown = clock.take_stats();
        c.ns_input_to_refresh.fetch_add((shown.input_age_ms * 1e6) as u64, Ordering::Relaxed);
        c.input_to_refresh_frames.fetch_add(shown.input_frames, Ordering::Relaxed);
        c.missed_refreshes.fetch_add(shown.missed_refreshes, Ordering::Relaxed);
        if !late_start {
            return Some(false);
        }
        let now = clock::now_ms();
        let follows_frame = clock.follows_shown_frame(now);
        let late_before = self.frame_pacer.late_frames();
        let delay_ms = self.frame_pacer.delay_after_shown_ms(now, follows_frame, clock.last_shown());
        c.late_frames.fetch_add(self.frame_pacer.late_frames() - late_before, Ordering::Relaxed);
        if delay_ms > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(delay_ms / 1000.0));
        }
        Some(follows_frame)
    }

    /// Measures how long the frame just presented took on the CPU and GPU. The wait costs nothing
    /// when the next frame cannot start before the refresh anyway; overlapping frames are
    /// measured less often because it holds them up.
    fn measure_frame_cost(&mut self, follows_frame: bool, frame_start_ms: f64) {
        if !self.frame_pacer.wants_cost(follows_frame) {
            return;
        }
        if let Some(renderer) = self.renderer.0.as_ref() {
            renderer.wait_last_frame(Duration::from_millis(20));
            self.frame_pacer.note_cost(clock::now_ms() - frame_start_ms);
        }
    }

    fn render_and_present(&mut self, _frame_start_ms: f64) {
        if self.is_cpu_mode() {
            self.cpu_render_and_present();
            return;
        }
        let t_acquire = std::time::Instant::now();
        // Phase 7 Input-to-Photon optimization: acquire the DXGI swapchain surface texture
        // (waiting on the waitable frame latency object / VSync) BEFORE performing the final
        // non-blocking drain of pending nav/tablet rings + flushing stroke dabs so samples
        // arriving during VSync wait are rendered in the VERY NEXT scanout (-8..16.6 ms latency)!
        let acquired = match self.renderer.acquire_frame_target(&self.viewport) {
            Ok(frame) => frame,
            Err(outcome) => {
                match outcome {
                    RenderOutcome::Skipped => {
                        let (sw, sh) = self.renderer.swapchain_size();
                        if self.viewport.width_px == 0
                            || self.viewport.height_px == 0
                            || sw == 0
                            || sh == 0
                        {
                            self.dirty = false;
                            self.newest_input_timestamp_ms = 0.0;
                        } else {
                            // SurfaceError::Timeout / Occluded: NEVER permanently drop a dirty
                            // frame! Keep `self.dirty = true` with a short 8ms retry backoff.
                            self.skipped_retry_after_ms = clock::now_ms() + 8.0;
                        }
                    }
                    RenderOutcome::NeedsReconfigure => {
                        if !self.renderer.force_reconfigure() {
                            if self.renderer.has_device_error() {
                                self.pending_post_present_commit_ms = None;
                                self.recover_from_device_lost();
                            } else {
                                self.dirty = false;
                            }
                        }
                    }
                    RenderOutcome::DeviceLost => {
                        self.recover_from_device_lost();
                    }
                    RenderOutcome::Presented => {}
                }
                return;
            }
        };

        let blocked_ms = add_elapsed_ns(&self.perf_counters.ns_acquire, t_acquire) as f64 / 1e6;
        let follows_frame = self.start_frame_late(blocked_ms);

        // Measure pure CPU+GPU frame render time starting right after VSync acquire
        let frame_start_ms = clock::now_ms();

        // Guard: NEVER run `finish_and_commit_gpu_stroke` while holding an acquired swapchain
        // texture! Pen-up events arriving in the post-acquire drain defer commit to right after
        // `present()`, guaranteeing zero swapchain-held readback or budget stalls.
        self.inside_acquired_frame = true;

        // Final non-blocking post-acquire drain (safe: skips cmd_rx so swapchain cannot reconfigure)
        if self.cmd_rx.is_empty() {
            let _ = self.drain_nav_ring_inner(false);
            let _ = self.drain_tablet_rings_inner(false);
            self.flush_pending_stroke_batch();
            self.sync_active_document_if_needed();
        }
        if self.krita_stroke.is_some() {
            self.cpu_apply_live_stroke_tiles();
        }

        let is_navigating = self.navigator.is_active();
        if let Some(renderer) = self.renderer.0.as_mut() {
            renderer.set_camera_navigating(is_navigating);
        }
        let cursor_suppressed =
            self.cursor_over_occluded || is_navigating || self.policy.modal_open;
        let stroke_active = self.is_any_stroke_active();
        let is_mask_stroke = self
            .active_gpu_stroke
            .as_ref()
            .is_some_and(|s| s.is_mask_stroke);
        let dabs_are_eraser = self
            .active_gpu_stroke
            .as_ref()
            .map(|s| s.brush.is_effective_eraser())
            .unwrap_or_else(|| self.legacy_stroke_gen.stroke_is_eraser());
        // Suppress ephemeral prediction & pull-string tether once pen-up is already queued for
        // post-present commit so lifted tips never overshoot by 1 frame.
        let predicted_dabs = if self.pending_post_present_commit_ms.is_some() {
            Vec::new()
        } else {
            self.build_ephemeral_predicted_dabs(frame_start_ms)
        };
        let dirty_doc_bounds = self.frame_dirty_doc_bounds.take();

        // Wire Wave 2A's Pull-String ("Lazy Mouse") cursor tether line during active PullString strokes!
        if self.active_gpu_stroke.is_some()
            && self.pending_post_present_commit_ms.is_none()
            && !self.stroke_pipeline.is_start_held()
            && self.stroke_pipeline.stabilizer().mode() == StabilizerMode::PullString
        {
            let (doc_w, doc_h) = self.renderer.doc_size();
            let (ax_doc, ay_doc) = self.stroke_pipeline.stabilizer().last_output();
            let (ax_css, ay_css) = doc_to_viewport_css(
                ax_doc as f32,
                ay_doc as f32,
                doc_w as f32,
                doc_h as f32,
                &self.camera,
            );
            let dpr = self.viewport.safe_dpr();
            self.renderer
                .set_cursor_tether(Some((ax_css * dpr, ay_css * dpr)));
        } else {
            self.renderer.set_cursor_tether(None);
        }

        // Arm atomic post-present DComp commit BEFORE rendering so `queue.present()` and
        // `IDCompositionDevice::Commit()` execute back-to-back with zero blank frames and zero
        // duplicate commits.
        if self.viewport_commit_pending {
            self.renderer.mark_viewport_commit_pending();
        }

        // WARP rasterizes every compositor pixel on the CPU: cap it at 0.75x so the canvas stays
        // interactive on the PCs that end up there.
        const SOFTWARE_MAX_RENDER_SCALE: f32 = 0.75;
        let software_display;
        let display_for_frame = if self.renderer.is_software_adapter()
            && !(self.display_config.render_scale <= SOFTWARE_MAX_RENDER_SCALE)
        {
            software_display = CompositorDisplayConfig {
                render_scale: SOFTWARE_MAX_RENDER_SCALE,
                ..self.display_config.clone()
            };
            &software_display
        } else {
            &self.display_config
        };

        let t_render = std::time::Instant::now();
        let outcome = {
            let mgr = self.documents.read();
            let scratch = Arc::clone(mgr.scratch_backend());
            if let Some(doc) = mgr.active_document() {
                self.renderer.render_document_frame_into_acquired(
                    acquired,
                    doc,
                    Some(scratch.as_ref()),
                    display_for_frame,
                    &self.viewport,
                    &self.camera,
                    &self.legacy_pending_dabs,
                    dabs_are_eraser,
                    stroke_active,
                    is_mask_stroke,
                    &predicted_dabs,
                    dirty_doc_bounds,
                    &self.cursor_cfg,
                    self.cursor_local_phys,
                    cursor_suppressed,
                )
            } else {
                self.renderer.render_frame_into_acquired(
                    acquired,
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

        // Swapchain backbuffer has now been presented & released!
        self.inside_acquired_frame = false;
        // A capture rendered offscreen left this frame unpresented: draw it on screen next.
        #[cfg(target_os = "linux")]
        if self.renderer.is_present() && self.renderer.take_viewport_capture_redraw() {
            self.dirty = true;
        }
        add_elapsed_ns(&self.perf_counters.ns_render, t_render);
        if let Some(renderer) = self.renderer.0.as_ref() {
            self.perf_counters
                .ns_composite_encode
                .fetch_add(renderer.last_composite_encode_ns, Ordering::Relaxed);
        }
        if self.perf_counters.gpu_sync_profiling.load(Ordering::Relaxed) {
            if let Some(renderer) = self.renderer.0.as_ref() {
                let t_gpu = std::time::Instant::now();
                let _ = crate::gpu_sync::wait_idle(renderer.device());
                add_elapsed_ns(&self.perf_counters.ns_gpu_wait, t_gpu);
            }
        }
        let frame_ns = t_acquire.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        let frame_index = self
            .perf_counters
            .profiled_frames
            .fetch_add(1, Ordering::Relaxed);
        if frame_ns > self.perf_counters.ns_frame_max.load(Ordering::Relaxed) {
            self.perf_counters.ns_frame_max.store(frame_ns, Ordering::Relaxed);
            self.perf_counters
                .max_frame_index
                .store(frame_index, Ordering::Relaxed);
        }
        if frame_ns > 16_700_000 {
            self.perf_counters
                .frames_over_16ms
                .fetch_add(1, Ordering::Relaxed);
        }

        match outcome {
            RenderOutcome::Presented => {
                // `gpu.rs` already flushed any pending DComp commit atomically right after
                // `self.queue.present(frame)`.
                self.viewport_commit_pending = false;
                self.legacy_pending_dabs.clear();
                self.dirty = false;
                self.skipped_retry_after_ms = 0.0;
                self.compositor_trimmed_since_last_present = false;
                self.deep_idle_trimmed_since_last_present = false;
                self.needs_idle_gpu_poll = true;

                let after_ms = clock::now_ms();
                if self.has_selection_cache.load(Ordering::Relaxed)
                    || self
                        .active_gpu_stroke
                        .as_ref()
                        .is_some_and(|s| s.is_selection_stroke)
                {
                    self.renderer.mark_marching_ants_rendered(after_ms);
                }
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
                    self.presented_input_ms = self.newest_input_timestamp_ms;
                    self.newest_input_timestamp_ms = 0.0;
                }
                self.measure_frame_cost(follows_frame, frame_start_ms);

                self.total_frames = self.total_frames.saturating_add(1);

                // Track active frame intervals (< 150 ms apart) so on-demand idle sleeps never
                // divide 1–2 dirty frames by prior idle time and falsely report "3 FPS"!
                let throughput_fps =
                    (1000.0 / self.ema_frame_time_ms.max(0.5)).min(MAX_DISPLAY_FPS);
                if self.last_present_ms > 0.0 {
                    let dt_ms = after_ms - self.last_present_ms;
                    if dt_ms > 0.1 && dt_ms < ACTIVE_FRAME_GAP_THRESHOLD_MS {
                        self.ema_active_frame_interval_ms = if self.active_interval_count == 0 {
                            dt_ms as f32
                        } else {
                            self.ema_active_frame_interval_ms * 0.75 + (dt_ms as f32) * 0.25
                        };
                        self.active_interval_count = self.active_interval_count.saturating_add(1);

                        if self.active_interval_count >= 2 {
                            let cadence_fps = (1000.0
                                / self.ema_active_frame_interval_ms.max(0.5))
                            .min(MAX_DISPLAY_FPS);
                            // If frame render time itself is fast (< 16 ms) and intervals are sparse
                            // purely due to slow on-demand input arrival, report active throughput.
                            self.measured_fps =
                                if self.ema_frame_time_ms < 16.0 && cadence_fps < 30.0 {
                                    throughput_fps
                                } else {
                                    cadence_fps
                                };
                        } else {
                            // First 1-2 frames after an idle gap: derive cleanly from throughput
                            self.measured_fps = throughput_fps;
                        }
                    } else {
                        // Prior idle gap >= 150 ms: reset active interval tracker & use throughput
                        self.active_interval_count = 0;
                        self.ema_active_frame_interval_ms = 0.0;
                        self.measured_fps = throughput_fps;
                    }
                } else {
                    self.active_interval_count = 0;
                    self.ema_active_frame_interval_ms = 0.0;
                    self.measured_fps = throughput_fps;
                }
                self.last_present_ms = after_ms;
                self.consecutive_zero_frame_recoveries = 0;

                // Keep shared_diag numeric counters fresh in-place (zero allocation, ~15ns)
                // so handle.diagnostics() reflects rendered frames immediately without IPC spam.
                let (sw, sh) = self.renderer.swapchain_size();
                let (dw, dh) = self.renderer.doc_size();
                let color_grows = self.renderer.color_atlas_grows();
                let color_evictions = self.renderer.color_atlas_evictions();
                let val_errs = self.renderer.validation_error_count();
                let total_vram = self.renderer.total_allocated_vram_bytes();
                let dropped = self.dropped_events.load(Ordering::Relaxed);
                if let Ok(mut g) = self.shared_diag.lock() {
                    g.ready = true;
                    g.fps = self.measured_fps;
                    g.frame_time_ms = self.ema_frame_time_ms;
                    g.input_to_present_ms = self.ema_input_latency_ms;
                    g.swapchain_width = sw;
                    g.swapchain_height = sh;
                    g.doc_width = dw;
                    g.doc_height = dh;
                    g.active_stroke_dabs = self.active_stroke_dabs;
                    g.total_frames_rendered = self.total_frames;
                    g.is_idle = false;
                    g.color_atlas_grows = color_grows;
                    g.color_atlas_evictions = color_evictions;
                    g.validation_error_count = val_errs;
                    g.total_allocated_vram_bytes = total_vram;
                    g.sync_readback_ms = self.ema_sync_readback_ms;
                    g.dropped_events = dropped;
                }
            }
            RenderOutcome::Skipped => {
                let (sw, sh) = self.renderer.swapchain_size();
                if self.viewport.width_px == 0
                    || self.viewport.height_px == 0
                    || sw == 0
                    || sh == 0
                {
                    self.dirty = false;
                    self.newest_input_timestamp_ms = 0.0;
                } else {
                    self.skipped_retry_after_ms = clock::now_ms() + 8.0;
                }
            }
            RenderOutcome::NeedsReconfigure => {
                if !self.renderer.force_reconfigure() {
                    if self.renderer.has_device_error() {
                        self.pending_post_present_commit_ms = None;
                        self.recover_from_device_lost();
                        return;
                    }
                    // Surface is not configured yet (e.g. awaiting initial physical viewport);
                    // clear dirty so the render loop doesn't busy-spin until SetViewport arrives.
                    self.dirty = false;
                }
            }
            RenderOutcome::DeviceLost => {
                self.pending_post_present_commit_ms = None;
                self.recover_from_device_lost();
                return;
            }
        }

        // Execute any deferred pen-up stroke commit STRICTLY AFTER `present()` has completed!
        if let Some(commit_ts) = self.pending_post_present_commit_ms.take() {
            self.finish_and_commit_gpu_stroke(commit_ts);
        }
    }

    fn recover_from_device_lost(&mut self) {
        if self.is_cpu_mode() {
            // No GPU device to rebuild: restart the CPU frame from scratch.
            if let Some(panic_msg) = self.pending_loss_panic.as_ref() {
                self.last_device_lost_reason = format!("render loop panic: {panic_msg} (CPU renderer)");
                if let Ok(mut g) = self.shared_diag.lock() {
                    g.last_device_lost_reason = self.last_device_lost_reason.clone();
                }
            }
            self.cpu_recover_after_fault();
            self.device_lost_recoveries = self.device_lost_recoveries.saturating_add(1);
            if let Ok(mut g) = self.shared_diag.lock() {
                g.device_lost_recoveries = self.device_lost_recoveries;
            }
            self.send_reliable_event(EngineEvent::DeviceRecovered);
            return;
        }
        // Extract recovery parameters and DROP the old GpuRenderer FIRST so DX12 joins its
        // prewarm thread and frees the old device, swapchain, tile pool, and compositor targets
        // BEFORE validating DirectComposition and constructing the replacement (eliminating 2×
        // peak VRAM spikes during recovery!).
        let mut lost_on_software = self.gpu_preferences.force_software_adapter;
        let (doc_w, doc_h, mut vram_budget, mut target) = if let Some(mut old) = self.renderer.0.take() {
            lost_on_software |= old.is_software_adapter();
            let (dw, dh) = old.doc_size();
            let vb = old.vram_budget_bytes();
            let tgt = old.surface_target_for_recovery();
            let brush_snap = old.take_brush_texture_cpu_cache();
            if !brush_snap.is_empty() {
                self.pending_recovery_brush_cache = Some(brush_snap);
            }
            // Ask the dying device why it stopped; prefix a caught render-loop panic if any.
            let device_reason = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                old.device_lost_diagnosis()
            }))
            .unwrap_or_else(|_| "device-lost diagnosis panicked".to_string());
            let base = match self.pending_loss_panic.take() {
                Some(panic_msg) => format!("render loop panic: {panic_msg}; {device_reason}"),
                None => device_reason,
            };
            self.last_device_lost_reason = format!(
                "{base} (adapter='{}', frames_presented={})",
                old.adapter_name(),
                self.total_frames
            );
            if let Ok(mut g) = self.shared_diag.lock() {
                g.last_device_lost_reason = self.last_device_lost_reason.clone();
            }
            eprintln!("[ink-engine] device lost: {}", self.last_device_lost_reason);
            drop(old);
            (dw, dh, vb, tgt)
        } else if let Some(params) = self.pending_recovery.take() {
            params
        } else {
            return;
        };

        // Validate / recreate the DirectComposition visual AFTER the old wgpu::Surface & DXGI
        // swapchain have been dropped, so DWM resets / TDRs never bind to a dead visual!
        target.recover_visual();

        let now = clock::now_ms();
        // A DWM / DirectComposition reset is not a GPU fault: never let it push the session
        // towards a halved VRAM budget or the WARP software fallback.
        let composition_only_loss = self
            .last_device_lost_reason
            .contains("DirectComposition device lost");
        if !composition_only_loss {
            self.recent_device_lost_ms.push_back(now);
        }
        while self
            .recent_device_lost_ms
            .front()
            .is_some_and(|&t| now - t > 60_000.0)
        {
            self.recent_device_lost_ms.pop_front();
        }

        // Halve VRAM budget on OOM or repeated device loss within 60s so memory-starved GPUs
        // stabilize instead of OOM-looping at the same budget.
        let reason_lower = self.last_device_lost_reason.to_ascii_lowercase();
        let is_oom_loss = reason_lower.contains("outofmemory")
            || reason_lower.contains("out of memory")
            || reason_lower.contains("8007000e");
        if (is_oom_loss || self.recent_device_lost_ms.len() >= 2)
            && vram_budget > 64 * 1024 * 1024
        {
            vram_budget = (vram_budget / 2).max(64 * 1024 * 1024);
            eprintln!(
                "[ink-engine] Reducing VRAM budget to {} MiB for device-lost recovery",
                vram_budget / (1024 * 1024)
            );
        }

        // Circuit breakers: a DX12 device that fails before its first frame twice, is lost twice
        // within 60 s, or cannot be rebuilt (see `note_failed_rebuild`) is not coming back this
        // session. Move to the CPU compatibility renderer instead of WARP — WARP is far slower
        // and kept losing the device on the PCs that ended up there (issue #8 looped 4 times
        // and then died inside wgpu-core).
        let mut cpu_switch_reason: Option<String> = None;
        if self.gpu_preferences.force_cpu_renderer {
            cpu_switch_reason = Some(format!(
                "DX12 device could not be recreated after {} attempts",
                self.consecutive_failed_rebuilds
            ));
        } else if composition_only_loss {
            // DWM / DirectComposition resets say nothing about the DX12 adapter's health.
        } else if self.total_frames == 0 {
            self.consecutive_zero_frame_recoveries =
                self.consecutive_zero_frame_recoveries.saturating_add(1);
            if self.consecutive_zero_frame_recoveries >= 2 {
                cpu_switch_reason = Some(format!(
                    "hardware DX12 failed {} times before the first frame",
                    self.consecutive_zero_frame_recoveries
                ));
            }
        } else if self.recent_device_lost_ms.len() >= 2 {
            cpu_switch_reason = Some(format!(
                "{} DX12 device lost {} times within 60 s",
                if lost_on_software { "WARP" } else { "hardware" },
                self.recent_device_lost_ms.len()
            ));
        }
        if let Some(reason) = cpu_switch_reason.filter(|_| target.has_cpu_presenter()) {
            let reason = format!("{reason}; last loss: {}", self.last_device_lost_reason);
            self.switch_to_cpu_backend(target, doc_w, doc_h, reason);
            return;
        }

        let target_retry = target.clone();
        let rebuild_prefs = self.gpu_preferences;
        let rebuild_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            GpuRenderer::new_with_options(target, doc_w, doc_h, vram_budget, rebuild_prefs)
        }));
        match rebuild_res {
            Ok(Ok(fresh)) => {
                self.consecutive_failed_rebuilds = 0;
                self.frame_pacer.reset();
                set_render_thread_priority_for_adapter(fresh.is_software_adapter());
                self.renderer.0 = Some(fresh);
                // These calls upload textures through the new queue. If that device is already
                // gone, wgpu-core can panic; treat that as another loss instead of killing the thread.
                let setup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if self.viewport.width_px > 0 && self.viewport.height_px > 0 {
                        self.renderer
                            .resize_surface(self.viewport.width_px, self.viewport.height_px);
                    }
                    // Background shader prewarm compiles every deferred pipeline (15+ s of CPU
                    // on WARP) while the same cores are rasterizing: compile on demand there.
                    self.invalidate_brush_prep();
                    if self.is_visual_target && !self.renderer.is_software_adapter() {
                        self.renderer.spawn_background_prewarm(Arc::clone(&self.running));
                    }
                    if let Some(shape) = self.cursor_shape.as_deref() {
                        self.renderer.set_cursor_shape(Some(shape));
                    }
                    self.renderer.set_cursor_dynamic_angle(self.cursor_dyn_angle_deg);
                    self.renderer.set_cursor_pro_options(self.cursor_pro_options);

                    // Restore custom brush tips & paper textures moved out of the old
                    // TipTextureCache (zero duplicate RAM during normal operation!).
                    if let Some(brush_snap) = self.pending_recovery_brush_cache.take() {
                        self.renderer.restore_brush_texture_cpu_cache(brush_snap);
                    }
                }));
                if let Err(payload) = setup {
                    let msg = panic_payload_message(&*payload);
                    eprintln!("[ink-engine] post-recovery setup panicked: {msg}");
                    self.renderer.mark_device_error(&format!("post-recovery setup panicked: {msg}"));
                    self.pending_loss_panic = Some(msg);
                    return;
                }

                *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                self.device_lost_recoveries = self.device_lost_recoveries.saturating_add(1);
                if let Ok(mut g) = self.shared_diag.lock() {
                    g.device_lost_recoveries = self.device_lost_recoveries;
                    g.adapter_name = self.renderer.adapter_name().to_string();
                    g.composition_mode = self.renderer.composition_mode_label().to_string();
                }
                self.cancel_active_stroke();
                self.pending_doc_sync = true;
                self.viewport_commit_pending = true;
                self.dirty = true;
                // Lossless state notification so frontend clears uploaded texture hash caches
                // and refreshes any GPU-backed UI previews cleanly.
                self.send_reliable_event(EngineEvent::DeviceRecovered);
            }
            Ok(Err(err)) => {
                eprintln!("[ink-engine] device-lost rebuild failed: {err}");
                self.note_failed_rebuild(&err);
                self.pending_recovery = Some((doc_w, doc_h, vram_budget, target_retry));
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(payload) => {
                let msg = panic_payload_message(&*payload);
                eprintln!("[ink-engine] device-lost rebuild panicked: {msg}");
                self.note_failed_rebuild(&format!("rebuild panicked: {msg}"));
                self.pending_recovery = Some((doc_w, doc_h, vram_budget, target_retry));
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    /// After repeated failed device rebuilds, the next recovery pass moves to the CPU renderer
    /// (`recover_from_device_lost` checks `force_cpu_renderer`). The stop is a last guard that
    /// is only reachable if that switch itself keeps failing.
    fn note_failed_rebuild(&mut self, err: &str) {
        const REBUILDS_BEFORE_CPU: u32 = 5;
        const REBUILDS_BEFORE_STOP: u32 = 10;
        self.consecutive_failed_rebuilds = self.consecutive_failed_rebuilds.saturating_add(1);
        if self.consecutive_failed_rebuilds >= REBUILDS_BEFORE_STOP {
            self.fatal_stop_reason = Some(format!(
                "could not recreate the DX12 device after {} attempts: {err}",
                self.consecutive_failed_rebuilds
            ));
        } else if self.consecutive_failed_rebuilds >= REBUILDS_BEFORE_CPU
            && !self.gpu_preferences.force_cpu_renderer
        {
            eprintln!(
                "[ink-engine] DX12 rebuild failed {} times — switching to the CPU renderer",
                self.consecutive_failed_rebuilds
            );
            self.gpu_preferences.force_cpu_renderer = true;
        }
    }

    fn flush_throttled_events(&mut self, now_ms: f64) {
        self.quick_shape_tick(now_ms);
        if let Some(deadline_ms) = self.pending_wheel_commit_deadline_ms {
            if now_ms >= deadline_ms {
                self.pending_wheel_commit_deadline_ms = None;
                self.pending_camera_emit = true;
                self.pending_camera_commit = true;
            }
        }

        if self.pending_camera_emit
            && (self.pending_camera_commit || now_ms - self.last_camera_emit_ms >= 16.0)
        {
            let commit = self.pending_camera_commit;
            self.pending_camera_emit = false;
            self.pending_camera_commit = false;
            self.last_camera_emit_ms = now_ms;
            let evt = EngineEvent::CameraChanged {
                camera: self.camera,
                commit,
            };
            if commit {
                self.sync_viewport_frustum();
                self.send_reliable_event(evt);
            } else {
                self.send_throttled_event(evt);
            }
        }

        // ~60 Hz: this stream also drives the collaborative remote cursor, which interpolates
        // between samples; 30 Hz made peers' cursors visibly step and lag behind the brush.
        if self.pointer_stat_dirty && now_ms - self.last_pointer_stat_ms >= 16.0 {
            self.pointer_stat_dirty = false;
            self.last_pointer_stat_ms = now_ms;
            let (doc_x, doc_y) = match self.latest_pointer_doc {
                Some((x, y)) => (Some(x), Some(y)),
                None => (None, None),
            };
            self.send_throttled_event(EngineEvent::PointerStat {
                doc_x,
                doc_y,
                pressure: self.latest_pointer_pressure,
            });
        }

        let idle_elapsed_ms = if self.last_present_ms > 0.0 {
            (now_ms - self.last_present_ms).max(0.0)
        } else {
            0.0
        };
        let is_idle = self.total_frames == 0
            || (self.last_present_ms > 0.0 && idle_elapsed_ms >= IDLE_DISPLAY_TIMEOUT_MS);
        let idle_changed = is_idle != self.was_idle_diag;

        // Tier 1 (350 ms idle + >= 90% VRAM): trim transient brush/compositor caches without
        // evicting warm document tiles. Tier 2 (20 s deep idle): ALSO compact an oversized
        // GpuTilePool (> 128 MiB) back to baseline so idle UMA/RAM footprint stays minimal.
        if !self.is_cpu_mode()
            && self.total_frames > 0
            && !self.is_any_stroke_active()
            && !self.navigator.is_active()
        {
            // Stroke pool pages survive pen lifts (the next stroke reuses them) and go back to
            // the driver once nobody has drawn for `STROKE_POOL_IDLE_TTL`.
            if self.renderer.release_idle_stroke_pools() {
                *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                self.needs_idle_gpu_poll = true;
            }
            if !self.deep_idle_trimmed_since_last_present
                && idle_elapsed_ms >= IDLE_VRAM_TRIM_HYSTERESIS_MS
            {
                self.renderer.trim_deep_idle();
                self.note_brush_memory_trimmed();
                let evicted = self.renderer.drain_evicted_brush_texture_hashes();
                if !evicted.is_empty() {
                    self.send_reliable_event(EngineEvent::BrushTexturesEvicted(evicted));
                }
                *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                self.compositor_trimmed_since_last_present = true;
                self.deep_idle_trimmed_since_last_present = true;
                self.needs_idle_gpu_poll = true;
            } else if !self.compositor_trimmed_since_last_present && is_idle {
                let pool_stats = self.renderer.gpu_pool_stats();
                let vram_high = pool_stats.capacity_bytes > 0
                    && pool_stats.used_bytes.saturating_mul(10)
                        >= pool_stats.capacity_bytes.saturating_mul(9);
                if vram_high {
                    self.renderer.trim_compositor_on_idle();
                    self.note_brush_memory_trimmed();
                    let evicted = self.renderer.drain_evicted_brush_texture_hashes();
                    if !evicted.is_empty() {
                        self.send_reliable_event(EngineEvent::BrushTexturesEvicted(evicted));
                    }
                    *self.shared_pool_stats.write() = self.renderer.gpu_pool_stats();
                    self.compositor_trimmed_since_last_present = true;
                    self.needs_idle_gpu_poll = true;
                }
            }
        }

        // Reclaim completed GPU submissions & dropped textures while idle so OS private bytes
        // drop promptly after strokes/renders without stalling active drawing frames!
        if !self.is_cpu_mode()
            && self.needs_idle_gpu_poll
            && !self.dirty
            && !self.is_any_stroke_active()
            && !self.navigator.is_active()
            && idle_elapsed_ms >= 200.0
        {
            if self.renderer.poll_reclaim_idle() {
                self.needs_idle_gpu_poll = false;
            }
        }

        let should_emit_diag = now_ms - self.last_diag_emit_ms >= 250.0
            || (idle_changed && now_ms - self.last_diag_emit_ms >= 50.0);

        if should_emit_diag && self.is_cpu_mode() {
            self.last_diag_emit_ms = now_ms;
            self.was_idle_diag = is_idle;
            let diag = self.cpu_diagnostics(is_idle);
            if let Ok(mut g) = self.shared_diag.lock() {
                *g = diag.clone();
            }
            self.send_throttled_event(EngineEvent::Diagnostics(diag));
        } else if should_emit_diag {
            self.last_diag_emit_ms = now_ms;
            self.was_idle_diag = is_idle;
            let fps = if self.total_frames == 0 {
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
                backend: crate::gpu::GPU_BACKEND_LABEL.to_string(),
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
                is_idle,
                color_atlas_grows: self.renderer.color_atlas_grows(),
                color_atlas_evictions: self.renderer.color_atlas_evictions(),
                validation_error_count: self.renderer.validation_error_count(),
                total_allocated_vram_bytes: self.renderer.total_allocated_vram_bytes(),
                sync_readback_ms: self.ema_sync_readback_ms,
                dropped_events: self.dropped_events.load(Ordering::Relaxed),
                last_device_lost_reason: self.last_device_lost_reason.clone(),
            };
            if let Ok(mut g) = self.shared_diag.lock() {
                *g = diag.clone();
            }
            self.send_throttled_event(EngineEvent::Diagnostics(diag));
        }
    }
}
