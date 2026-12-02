# InkStudio Hybrid Native Rust + `wgpu` (DX12) Engine Migration

> **Target Platform:** Windows 10/11 Desktop Only (`wgpu` DX12 + DirectComposition + transparent WebView2 UI)  
> **Status:** Phase 2 of 6 (Document & Tile Memory Single Source of Truth in Rust) Complete

---

## 1. Architecture & Crate / Module Layout

InkStudio is structured as a Cargo workspace with a strictly decoupled GPU engine crate (`crates/ink-engine`) hosted beneath the transparent WebView2 UI in `src-tauri`:

```text
inkstudio/
├── Cargo.toml                                    # Cargo workspace root (members: crates/ink-engine, src-tauri)
├── crates/
│   └── ink-engine/                               # Pure Rust DX12 engine — ZERO tauri/wry/tao/WebView deps
│       ├── Cargo.toml                            # wgpu 30 (dx12/wgsl), rtrb, crossbeam-channel, pollster, bytemuck, windows-sys (QPC/thread)
│       └── src/
│           ├── lib.rs                            # Public engine API + headless DX12 vertical-slice integration test
│           ├── clock.rs                          # Shared Windows QPC monotonic millisecond clock (matches tablet_input.rs)
│           ├── types.rs                          # ViewportRect, UiRect, CameraState, CursorConfig, BrushParams, InteractionPolicy,
│           │                                     # NativeInputSample, NativeNavEvent, EngineCommand, EngineEvent, EngineDiagnostics, SurfaceTarget
│           ├── camera.rs                         # Exact 2D affine camera math matching formatArtboardTransform + NativeCameraNavigator
│           ├── hit_test.rs                       # Thread-safe physical-pixel viewport & UI occlusion mask (blocking + try_* non-blocking)
│           ├── ring.rs                           # Dedicated wait-free SPSC rtrb rings (wintab, winink, nav) + WakeSignal
│           ├── shaders.rs                        # WGSL shaders: artboard compositor, instanced GPU dab rasterizer, analytic SDF GPU cursor
│           ├── stroke.rs                         # Pressure-sensitive spacing-interpolated dab generator + eraser support
│           ├── gpu.rs                            # DX12 wgpu renderer (CreateSwapChainForComposition, waitable latency=1, device-lost recovery)
│           └── engine.rs                         # Dedicated above-normal priority render thread, chronological ring drain, EMA latency telemetry
├── src-tauri/
│   ├── tauri.conf.json                           # main window: decorations: false, transparent: true
│   └── src/
│       ├── dcomp_host.rs                         # Windows DirectComposition visual tree host + live DX12 composition swapchain test
│       ├── native_engine.rs                      # Tauri host lifecycle, WM_SIZE/DPI subclass, WH_MOUSE_LL zero-IPC nav/hover hook, event pump
│       ├── tablet_input.rs                       # Direct WinTab & Windows Ink SPSC ring push + zero-IPC Channel suppression on native strokes
│       └── lib.rs                                # WEBVIEW2_DEFAULT_BACKGROUND_COLOR=0, startup init, 11 native_engine_* commands, ordered exit
└── src/
    ├── index.css                                 # :root[data-native-canvas="true"] RGBA(0,0,0,0) viewport cutout + opaque chrome seam sealing
    ├── utils/nativeEngineBridge.ts               # Typed Tauri IPC + event client (no-op in non-Tauri / Vitest environments)
    ├── hooks/useNativeEngineViewport.ts          # ResizeObserver/DPR/interfaceScale viewport sync, UI occlusion observer, bidirectional camera sync
    └── components/
        ├── CanvasArea.tsx                        # Mounts native engine hook, hides legacy WebGL2 canvas when native DX12 is active
        ├── FloatingBrushPill.tsx                 # Tagged with data-native-occluder="true"
        ├── AnimationTimeline.tsx                 # Tagged with data-native-occluder="true"
        └── canvasArea/
            ├── useCompositorViewport.ts          # Keeps DOM artboard overlay transform synced; bypasses WebGL2 renders when DX12 is active
            ├── useCanvasEffects.ts               # Suppresses DOM brush outline ring for native-handled tools so GPU SDF cursor is sole cursor
            ├── useCanvasPointerHandlers.ts       # Skips JS brush/eraser stroke dispatch when native DX12 owns strokes
            └── CanvasViewportHud.tsx             # Native DX12 Perf HUD pill (GPU adapter, FPS, frame time, input-to-present latency, Clear button)
```

### Hard Decoupling Invariant
`crates/ink-engine` has **zero dependencies** on `tauri`, `wry`, `tao`, or `webview2-com`. It accepts only:
- `SurfaceTarget::CompositionVisual { visual_ptr, on_configured }` (or `SurfaceTarget::Headless { width, height }` for automated GPU testing),
- Lock-free SPSC `rtrb` input ring producers (`InputProducers { wintab, winink, nav }`), and
- Typed `EngineCommand` control messages.

A future pure-Rust UI shell can host `crates/ink-engine` directly with no modifications to the engine crate.

---

## 2. Windows DirectComposition + WebView2 COM Integration & Lifecycle Invariants

### Visual Tree Layering (Single Top-Level HWND, Zero Canvas Child HWND)
On Windows, `wry` (`0.57.x`/`0.58.x`) hosts WebView2 via a child container HWND (`WRY_WEBVIEW`) inside the top-level `main_hwnd` using a windowed `ICoreWebView2Controller`. When `"transparent": true` is enabled on `main` in `src-tauri/tauri.conf.json`:
1. `tao` activates DWM transparency (`DwmEnableBlurBehindWindow` with an empty region) on `main_hwnd`.
2. `src-tauri/src/lib.rs` sets `WEBVIEW2_DEFAULT_BACKGROUND_COLOR=0` before WebView2 boots, and `DCompHost::configure_webview2_controller` calls `ICoreWebView2Controller2::SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 })` so the transparent cutout never flashes white.
3. `DCompHost::new(main_hwnd)` creates an `IDCompositionDevice` via `DCompositionCreateDevice2(None)` and binds an `IDCompositionTarget` via **`device.CreateTargetForHwnd(main_hwnd, false)`** (`topmost = false`):
   - `topmost = false` places our DirectComposition visual tree (`root_visual -> canvas_visual`) strictly **beneath** `WRY_WEBVIEW` and Chromium's own compositor visual tree in DWM.
   - No opaque child HWND is created for the canvas. WebView2 dropdown menus, tooltips, floating dock panels, modals, `FloatingBrushPill`, and `QuickBrushPanel` composite seamlessly above the DX12 canvas with zero clipping.
   - Future-proofing: `configure_webview2_controller` also probes `controller.cast::<ICoreWebView2CompositionController>()` and, if a future `wry` switches to visual-hosting mode, attaches a top `webview_visual` above `canvas_visual` via `AddVisual(&webview_visual, true, Some(&canvas_visual))` + `SetRootVisualTarget(&webview_visual)`.

### `wgpu` DX12 Composition Swapchain Details
Inside `crates/ink-engine/src/gpu.rs`:
- **Backend:** Explicitly `wgpu::Backends::DX12`, `Dx12SwapchainKind::DxgiFromVisual`, `Dx12UseFrameLatencyWaitableObject::Wait`.
- **Surface Creation:** `instance.create_surface_unsafe(SurfaceTargetUnsafe::CompositionVisual { visual })`. `wgpu-hal` borrows and `AddRef`s the `IDCompositionVisual` pointer (`from_raw_borrowed` + `to_owned`) and releases it cleanly when `wgpu::Surface` drops.
- **Swapchain Configuration:**
  - Calls `IDXGIFactory2::CreateSwapChainForComposition` with `DXGI_SWAP_EFFECT_FLIP_DISCARD`, `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`, and `SetMaximumFrameLatency(1)` (`desired_maximum_frame_latency: 1`).
  - **Present Mode:** Prefers `PresentMode::Mailbox` when advertised by the adapter, falling back to `PresentMode::Fifo`.
  - **Alpha Mode:** Explicitly selects `CompositeAlphaMode::Opaque` (`DXGI_ALPHA_MODE_IGNORE`) or `CompositeAlphaMode::PreMultiplied` (`DXGI_ALPHA_MODE_PREMULTIPLIED`) — never `Auto`/`Inherit` (`DXGI_ALPHA_MODE_UNSPECIFIED`), which `CreateSwapChainForComposition` rejects with `DXGI_ERROR_INVALID_CALL`.
  - **Mandatory Commit Hook:** `wgpu-hal` calls `IDCompositionVisual::SetContent(&swap_chain1)` inside `surface.configure(...)` but does **not** call `IDCompositionDevice::Commit()`. `ink-engine` invokes the host's `on_configured` callback immediately after every `surface.configure(...)` so `DCompHost::commit()` commits the swapchain binding to DWM.
- **Viewport Positioning & Clipping:** `DCompHost::set_canvas_viewport(x_px, y_px, width_px, height_px, visible)` applies `SetOffsetX2`, `SetOffsetY2`, `SetClip2` (`0..width_px`, `0..height_px`, or `0..0` when hidden), and `Commit()`.

### Lifecycle, Recovery & Ordered Teardown Invariants
- **`WM_SIZE` (`SIZE_MINIMIZED` / restore):** `lifecycle_subclass_proc` on `main_hwnd` immediately pauses rendering (`SetVisible(false)` + empty DirectComposition clip) when minimized and restores viewport visibility + sends `NotifySurfaceInvalidated` on restore.
- **`WM_DPICHANGED` / `WM_DISPLAYCHANGE`:** Sends `NotifySurfaceInvalidated` to reconfigure the swapchain cleanly; React simultaneously observes `window.devicePixelRatio` via `matchMedia` and pushes updated physical bounds.
- **Device-Lost / Swapchain Outdated Recovery:** `GpuRenderer::render_frame` handles `SurfaceError::Outdated | Lost` by reconfiguring the swapchain, and `SurfaceError::Timeout | OutOfMemory | Other` by tracking device-lost recoveries and rebuilding the DX12 device + pipelines + canvas texture cleanly if needed.
- **Strict Shutdown Order (`native_engine::shutdown` in `RunEvent::Exit`):**
  1. Mark engine inactive and detach `tablet_input` ring producers (`tablet_input::detach_engine_rings()`).
  2. Stop `inkstudio-native-mouse` (`WH_MOUSE_LL`) hook thread (`PostThreadMessageW(WM_QUIT)` + `join`).
  3. Remove `main_hwnd` lifecycle subclass (`RemoveWindowSubclass`).
  4. Call **`EngineHandle::shutdown()`** and join `"inkstudio-gpu-engine"` — guarantees `wgpu::Surface` and the DXGI composition swapchain drop **strictly before** DirectComposition teardown.
  5. Join the event bridge thread, call `DCompHost::clear_content()` (`SetContent(None)` + `Commit()`), and drop `DCompHost`.
- **Lock Hierarchy:** `RUNTIME` -> `DCompHost::inner`. `on_configured` only locks `DCompHost::inner`, and `shutdown()` releases `RUNTIME` before joining the GPU thread, eliminating AB-BA deadlocks.

---

## 3. Zero-IPC Hot Paths & Coordinate System Parity

### Lock-Free SPSC Input Routing (Zero JSON, Zero Tauri IPC During Strokes/Nav)
Three dedicated wait-free `rtrb` SPSC rings feed `ink-engine` and wake the render thread immediately via `WakeSignal`:
1. **`wintab` ring (`inkstudio-wintab` thread -> `ink-engine`):** `tablet_input.rs` maps WinTab packets to sub-pixel physical client coordinates `(phys_x, phys_y)` and pushes `NativeInputSample` batches directly into `rtrb`. When a pen-down lands inside the unoccluded canvas viewport for a native-handled tool (`Brush`/`Eraser`), `native_stroke_owned` suppresses Tauri Channel serialization completely for the entire stroke and unoccluded hover.
2. **`winink` ring (UI thread `ink_subclass_proc` -> `ink-engine`):** Same direct `rtrb` batch push + Channel suppression for Windows Ink `WM_POINTER*` history bursts.
3. **`nav` ring (`inkstudio-native-mouse` `WH_MOUSE_LL` thread -> `ink-engine`):** Non-blocking (`try_read` on `SharedHitTest` + wait-free `rtrb` push) delivery of mouse hover (120–240 Hz GPU cursor), mouse wheel zoom/scroll, middle-mouse pan/rotate/zoom, Space+Left-drag pan/rotate/zoom, and mouse PoC drawing (automatically suppressing pen/touch-synthesized mouse events via `MI_WP_SIGNATURE` and recent stylus timestamp). `WM_MOUSEMOVE` is never swallowed so the OS cursor never stalls.

### Physical Pixel Coordinate Invariance (DPI + `interfaceScale`)
- Native input coordinates (`WinTab`, `Windows Ink`, `WH_MOUSE_LL`) arrive as **physical client pixels** relative to `main_hwnd` (`ScreenToClient` without dividing by DPI).
- React sends viewport cutout bounds and UI occlusion rects as `DOMRect * window.devicePixelRatio`. Because WebView2 scales `window.devicePixelRatio = os_dpi_scale * native_webview_zoom`, physical pixel coordinates remain pixel-exact across all Windows DPI settings (100%–200%+) and InkStudio `interfaceScale` levels (60%–200%).
- `ink-engine` converts physical pixels to zoomed viewport-local CSS pixels via `(phys - viewport_origin) / dpr`, matching `formatArtboardTransform` (`src/components/canvasArea/types.ts`) and `CanvasArtboardOverlays` pixel-for-pixel.

---

## 4. React <-> Rust IPC Surface (Control & Telemetry Only)

All IPC calls are strictly **off the hot stroke/navigation path** (fired only on layout changes, tool/setting edits, document opens, or throttled background sync):

### Commands (`invoke` from React -> Rust)
| Command | Purpose |
| :--- | :--- |
| `native_engine_is_active()` | Returns `true` if Windows DirectComposition + DX12 engine initialized cleanly. |
| `native_engine_set_viewport(xPx, yPx, widthPx, heightPx, dpr, visible)` | Updates physical cutout bounds, DirectComposition offset/clip, and swapchain size. |
| `native_engine_set_occluded_rects(rects)` | Replaces physical-pixel UI occlusion rects (modals, popovers, menus, `FloatingBrushPill`, floating dock windows, `QuickBrushPanel`, `AnimationTimeline`, perf HUD). |
| `native_engine_set_document(width, height, showCheckerboard)` | Resizes/recreates the GPU document canvas surface. |
| `native_engine_set_appearance(matteRgba, showCheckerboard)` | Syncs `--ui-canvas-matte` theme color and checkerboard grid toggle. |
| `native_engine_set_camera(camera)` | Applies programmatic UI camera updates (Fit-to-Screen, Navigator, Flip H/V, Reset Rotation). |
| `native_engine_set_cursor(config)` | Updates GPU SDF brush outline cursor size, shape, aspect/thickness, tip angle, and visibility. |
| `native_engine_set_brush(params)` | Updates Phase 1 PoC GPU dab brush size, opacity, hardness, spacing, pressure toggles, color, and eraser mode. |
| `native_engine_set_policy(policy)` | Syncs active tool classification, wheel mode, Webtoon mode, text-input focus, workspace splitter drag lock, and modal guard. |
| `native_engine_clear_canvas()` | Clears the Phase 1 PoC GPU canvas texture to transparent. |
| `native_engine_get_diagnostics()` | Returns latest `EngineDiagnostics` snapshot on demand. |

### Throttled Events (Rust -> React)
| Event | Cadence | Purpose |
| :--- | :--- | :--- |
| `native-engine://camera` | ~60 Hz during native nav + final `commit: true` | Keeps `useCanvasNavigation.ts` & `CanvasArtboardOverlays` pixel-aligned with native Rust pan/zoom/rotate. |
| `native-engine://diagnostics` | ~4 Hz | Drives the minimal Native DX12 Perf HUD (`adapterName`, `fps`, `frameTimeMs`, `inputToPresentMs`, `presentMode`). |
| `native-engine://pointer-stat` | ~30 Hz | Dispatches `canvas-pointer-stat` so `StatusBar` coordinates & live pressure readout stay active during zero-IPC strokes. |

---

## 5. Phase 1 Completion Checklist

- [x] Cargo workspace root created with strictly decoupled `crates/ink-engine` (zero Tauri/wry/WebView deps).
- [x] Windows DirectComposition single-HWND visual tree (`CreateTargetForHwnd(main_hwnd, false)`) layering DX12 `CreateSwapChainForComposition` (`SetMaximumFrameLatency(1)`, `PresentMode::Mailbox` preferred else `Fifo`) beneath transparent WebView2 (`COREWEBVIEW2_COLOR = 0`).
- [x] Transparent WebView2 viewport cutout across `flat`, `hairline`, `islands`, and Focus Mode with zero seam leakage and full UI occlusion rect reporting.
- [x] Direct lock-free `rtrb` SPSC ring routing from `src-tauri/src/tablet_input.rs` (WinTab + Windows Ink) and `WH_MOUSE_LL` directly into `ink-engine` (zero IPC during active strokes and camera nav).
- [x] Native 120–240 Hz GPU camera navigation (pan/zoom `0.01..32.0`/rotate/flip) matching `formatArtboardTransform` pixel-for-pixel + throttled sync back to React.
- [x] Analytic SDF dual-tone GPU brush outline cursor ring + minimal GPU dab test brush + minimal DX12 Perf HUD with live GPU adapter, FPS, frame time, input-to-present latency, and Clear button.
- [x] Verified live DirectComposition + DX12 swapchain presentation test, workspace Rust tests, Clippy, TypeScript/Vite build, and Vitest suite.

---

## 6. Phase 2: Document & Tile Memory Single Source of Truth in Rust

Phase 2 eliminates dual JS/Rust raster storage on Windows desktop. `crates/ink-engine` is now the **single source of truth** for all document pixel grids, non-destructive 8-bit layer masks, multi-tab sessions, tiered GPU/RAM/Scratch memory, Copy-on-Write undo/redo history, and binary `.ink` / `.clip` / `.psd` / `.psb` / WAL crash recovery / timelapse I/O. React receives only compact JSON metadata (`DocumentMetaSnapshot`, `HistoryStateSnapshot`, `MemoryStats`) and small 64×64 PNG data-URL thumbnails — never full-resolution layer buffers.

### Phase 2 Crate & File Additions

```text
crates/ink-engine/src/
├── tiles/
│   ├── mod.rs                # TILE_SIZE = 256, TileFormat (Monochrome1Bit / Grayscale8Bit / Color32Bit / Rgba16Float),
│   │                         # TileCoord, RectI32, TileKind (Raster / Mask), atomic tile version IDs
│   ├── format.rs             # Fast SIMD-friendly 1-bit / 8-bit / 32-bit / 16f conversions, U8->F16 LUT,
│   │                         # 4×4 Bayer ordered dithering (Rgba16Float -> RGBA8 at I/O boundaries)
│   ├── tile_data.rs          # TileStorage (SolidColor zero-alloc / Raw / Lz4Ram / ScratchDisk), CoW Arc<TileData> helpers
│   └── grid.rs               # SparseLayerGrid (raster tiles + non-destructive 8-bit mask_tiles + solid fill + auto-pruning)
├── memory/
│   ├── mod.rs                # MemoryBudgetConfig, MemoryStats, EvictionReport
│   ├── scratch.rs            # Pure-Rust ScratchBackend trait + InMemoryScratchBackend + FileScratchBackend
│   ├── tiered.rs             # LRU tiered eviction coordinator (L1 VRAM <-> L2 lz4_flex RAM <-> L3 Scratch Disk)
│   └── gpu_pool.rs           # wgpu DX12 GpuTilePool (Rgba16Float + R8Unorm Texture2DArray pools, LRU eviction,
│                             # MIPMAP_COMPUTE_WGSL compute shader regenerating dirty LOD 1..3 tiles on GPU)
├── document/
│   ├── mod.rs                # Re-exports for DocumentManager, Document, LayerNode, LayerNodeMeta, snapshots
│   ├── types.rs              # Full InkStudio layer metadata parity (BlendMode, ExpressionColor, screentone, layer color,
│   │                         # mask flags, adjustments, styles, comic frames, text/balloon/vector metadata)
│   ├── doc.rs                # Layer CRUD, O(1) CoW duplicate, reorder/reparent, merge down, merge folder, mask CRUD/apply,
│   │                         # atomic canvas resize/crop, raw dirty-rect ingestion, CoW undo/redo & selective collab undo
│   └── manager.rs            # Multi-tab DocumentManager keyed by DocumentId (instant tab switch + inactive-tab offloading)
├── history/
│   └── mod.rs                # CoW HistoryStack (Arc<TileData> deltas, 800ms slider coalesce_key, resize/tree snapshots,
│                             # collaborative selective undo/redo tombstones with peer_id / stroke_id / undone)
├── io/
│   ├── mod.rs                # I/O re-exports
│   ├── png_codec.rs          # Zero-dependency pure-Rust PNG encoder/decoder + 64×64 layer/mask thumbnail generator
│   ├── compositor_cpu.rs     # Parallel Rayon multi-layer CPU compositor (blend modes, masks, clipping, folders, downscale)
│   ├── ink_format.rs         # Direct parallel Rayon `.ink` v2 ZIP serializer & parser (tile/mask/preview/manifest parity)
│   └── wal.rs                # Direct `INKG v1` checkpoint + `TD v1` WAL encoder/replayer (wire-compatible with recovery.rs)
└── phase2_tests.rs           # Comprehensive Phase 2 Rust unit + headless DX12 GPU verification suite

src-tauri/src/
├── scratch_disk.rs           # Unified in-process sync helpers (init/write/read/clear_sync) sharing SCRATCH_IO_LOCK + registry
├── doc_wire.rs               # Factored ParsedDocumentAssembled struct shared by clip_parser, psd_parser, and native_docs
├── clip_parser.rs            # Added parse_clip_assembled for zero-copy hydration into ink-engine (skips INKD encode/IPC)
├── psd_parser.rs             # Added parse_psd_assembled for zero-copy hydration into ink-engine (skips INKD encode/IPC)
├── native_docs.rs            # TauriScratchDiskBackend (zero-IPC), zero-copy .clip/.psd/.psb/.ink open/save,
│                             # all layer/mask/history/memory/thumbnail/timelapse/recovery handlers + integration tests
└── native_engine.rs          # Injects TauriScratchDiskBackend, exposes shared DocumentManager, pumps Phase 2 events

src/utils/nativeEngineBridge.ts  # Full typed Phase 2 TS facade (documents, layers, masks, binary dirty-rect ingest,
                                 # CoW history, memory budgets, thumbnails, timelapse, recovery, event listeners)
```

### Key Architectural Guarantees
1. **Sparse Virtual Tiles & Zero-Allocation Fast Paths:**
   - Every layer stores both `tiles: HashMap<TileCoord, Arc<TileData>>` and `mask_tiles: HashMap<TileCoord, Arc<TileData>>` at `TILE_SIZE = 256`.
   - Supported formats: `Monochrome1Bit` (8 KB), `Grayscale8Bit` (64 KB), `Color32Bit` (256 KB), and internal `Rgba16Float` (512 KB GPU working format with exact lossless `u8 <-> f16` round-trip plus 4×4 Bayer ordered dithering at 8-bit I/O boundaries).
   - Uniform tiles (e.g., white Paper fill on a 6071×8598 manga canvas, or newly added opaque masks) stay `TileStorage::SolidColor` (**0 bytes heap allocated**), promoting to `Raw` only on mutated tiles and auto-pruning fully transparent tiles.
2. **Tiered L1 ↔ L2 ↔ L3 Memory Pipeline + GPU Compute Mipmaps:**
   - **L1 (DX12 GPU VRAM):** `GpuTilePool` maintains `Rgba16Float` raster and `R8Unorm` mask `wgpu::Texture2DArray` slot pools bounded by the VRAM budget preset (`low=128 MB`, `medium=256 MB`, `high=512 MB`, `ultra=1024 MB`) with LRU eviction. Dirty LOD 1..3 tiles regenerate asynchronously on the GPU via `MIPMAP_COMPUTE_WGSL`.
   - **L2 (CPU RAM):** Cold tiles compress in-memory with `lz4_flex` (`TileStorage::Lz4Ram`).
   - **L3 (Scratch Disk):** When RAM exceeds budget (or tabs go inactive), `TauriScratchDiskBackend` pages cold compressed tiles directly in-process into `src-tauri/src/scratch_disk.rs` (zero Tauri IPC).
   - **Device-Lost Resilience:** After DX12 TDR recovery, `GpuRenderer::sync_document` re-hydrates GPU VRAM directly from Rust's CPU/LZ4/Scratch source of truth with zero data loss.
3. **Copy-on-Write (`Arc<TileData>`) Undo/Redo & Collaborative Selective Undo:**
   - Layer duplication (`duplicate_layer`), history tile deltas (`CowTileDelta`), and full-document resize/crop snapshots clone only `Arc` pointers (`O(1)` for untouched tiles); mutations copy only dirty tiles via `Arc::make_mut`.
   - Slider drags (e.g., opacity) coalesce within an 800 ms window via `coalesce_key`.
   - Collaborative selective undo/redo marks individual `(peer_id, stroke_id)` entries with tombstones (`undone = true`) and protects tiles later modified by other peers (`conflict_protected`).
   - Native DX12 strokes stamp at 240 Hz straight into the live display texture and commit dabs onto the active `SparseLayerGrid` + CoW `HistoryStack` on pen-up, emitting `native-engine://stroke-committed`, `native-engine://history`, and `native-engine://thumbnails`.
4. **Zero-Copy Open, Save, Recovery, Thumbnails & Timelapse:**
   - Opening `.clip`, `.csp`, `.lip`, `.psd`, `.psb`, or `.ink` parses directly in Rust (`parse_clip_assembled` / `parse_psd_assembled` / `parse_ink_document`), hydrates tiles into `DocumentManager`, generates 64×64 PNG thumbnails in parallel with Rayon, syncs the DX12 GPU renderer, and returns only compact metadata to React.
   - Saving `.ink` reads straight from Rust tiles with Rayon parallel deflate compression and atomic file writes (via `save_dialog::write_file_atomic`).
   - Crash recovery checkpoints (`native_engine_recovery_checkpoint`) and restores (`native_engine_recovery_restore`) call `recovery.rs` in-process using the exact `INKG v1` / `TD v1` wire format.
   - Artwork timelapse captures (`native_engine_capture_timelapse_frame`) downscale-composite directly in Rust and write PNG frames in-process via `timelapse.rs`.

### Phase 2 Tauri Commands & Events

| Group | Commands (`invoke` from React → Rust) |
| :--- | :--- |
| **Documents & Zero-Copy I/O** | `native_engine_create_document`, `native_engine_open_file`, `native_engine_open_file_bytes`, `native_engine_save_ink`, `native_engine_save_ink_with_dialog`, `native_engine_switch_document`, `native_engine_close_document`, `native_engine_get_document_state`, `native_engine_resize_canvas` |
| **Layer Tree, Masks & Dirty-Rect Ingest** | `native_engine_add_layer`, `native_engine_delete_layer`, `native_engine_duplicate_layer`, `native_engine_reorder_layers`, `native_engine_update_layer`, `native_engine_sync_layers`, `native_engine_clear_layer`, `native_engine_merge_down`, `native_engine_merge_folder`, `native_engine_add_mask`, `native_engine_remove_mask`, `native_engine_ingest_dirty_rect` (raw binary body + `x-doc-id` / `x-layer-id` / `x-rect-*` headers) |
| **CoW Undo/Redo & Collab Selective Undo** | `native_engine_undo`, `native_engine_redo`, `native_engine_jump_history`, `native_engine_selective_undo`, `native_engine_selective_redo`, `native_engine_push_history_meta`, `native_engine_get_history`, `native_engine_reset_history` |
| **Memory, Thumbnails, Timelapse & Recovery** | `native_engine_get_memory_stats`, `native_engine_set_memory_budget`, `native_engine_purge_memory`, `native_engine_request_thumbnails`, `native_engine_capture_timelapse_frame`, `native_engine_recovery_checkpoint`, `native_engine_recovery_restore` |

| New Phase 2 Events (Rust → React) | Purpose |
| :--- | :--- |
| `native-engine://history` | Pushes compact `HistoryStateSnapshot` (`items: HistoryItemMeta[]`, `currentIndex`, `canUndo`, `canRedo`) after native strokes or history commands. |
| `native-engine://thumbnails` | Streams async 64×64 PNG data-URL layer & mask thumbnail updates to `useLayerManager.ts`. |
| `native-engine://stroke-committed` | Notifies React on pen-up commit with dirty tile count, document ID, and layer ID (triggers timelapse & recovery hooks). |

### Deleted / Retired Legacy JS & IPC Plumbing
- **Deleted Tauri commands** in `src-tauri/src/lib.rs`: removed `save_undo_tile_cache`, `load_undo_tile_cache`, `clear_undo_tile_cache`, and `MAX_UNDO_CACHE_BYTES`.
- **Removed JS undo-cache disk IPC** in `src/utils/undoCache.ts`: eliminated all `invoke('save_undo_tile_cache' / 'load_undo_tile_cache' / 'clear_undo_tile_cache')` round-trips.
- **Bypassed JS pixel hydration & history duplication** on Windows desktop (`isNativeCanvasActive()`):
  - `DocumentLifecycleManager.tsx`: opens `.ink`/`.clip`/`.csp`/`.lip`/`.psd`/`.psb`, saves `.ink`, switches/closes tabs, resizes canvases, restores crash recovery, and syncs memory budgets/purges directly via `nativeEngineBridge.ts` without allocating JS `SparseTileGrid` pixel buffers.
  - `useLayerDocumentOps.ts`, `useLayerCrud.ts`, `useLayerPropertiesAndMasks.ts`, `useLayerManager.ts`: deterministic blank layer IDs (`layer-1-{docId}`, `layer-bg-{docId}`), zero JS white-tile fill on new canvas, zero JS mask canvas allocation on native mask creation, and full Rust layer/mask/merge/duplicate synchronization.
  - `useDrawingHistory.ts`: delegates undo, redo, jump-to-index, selective collab undo/redo, clear, and reset directly to Rust CoW history; skips JS `TileDelta` capture and JS `UndoCacheManager` writes when native is active.
  - `vectorLayerRenderer.ts`, `recoveryService.ts`, `timelapseEngine.ts`: text/balloon commits push tight RGBA8 dirty-rects via binary `native_engine_ingest_dirty_rect`; recovery checkpoints and artwork timelapse frames run directly in-process in Rust.

### Phase 2 Verification Summary
- **`cargo test --workspace`:** 97 passed, 0 failed (`ink-engine`: 16 passed including sparse solid tiles, 1/8/32/16f conversions + 4×4 Bayer dithering, non-destructive masks, CoW `Arc` sharing + coalescing + resize undo, collab selective undo tombstones, LRU → L2 LZ4 → L3 scratch disk round-trip, headless DX12 `GpuTilePool` LRU + `MIPMAP_COMPUTE_WGSL` GPU readback, `.ink` + WAL + PNG timelapse; `src-tauri`: 81 passed including `TauriScratchDiskBackend` in-process round-trip and zero-copy `.psd` & `.clip` → `ink-engine` → `.ink` round-trips).
- **`cargo clippy -p ink-engine --all-targets -- -D warnings`:** 0 errors, 0 warnings (`cargo clippy --workspace --all-targets` passes with 0 warnings in all Phase 2 files).
- **`npm run build` (`tsc && vite build`):** 0 errors.
- **`npm run test` (Vitest):** 126 test files / 1,074 tests passing.

---

## 7. Phase 3 Handoff Notes (GPU Tiled Compositor & Native Brush Engine)

With Rust now owning the complete multi-layer sparse tile document store, `GpuTilePool` (`Rgba16Float` + `R8Unorm` `Texture2DArray` + LOD 0..3 compute mipmaps), and CoW undo/redo, Phase 3 replaces the Phase 2 CPU-assisted composite upload (`sync_document`) and PoC dab rasterizer with pure GPU-native rendering and painting:

1. **Direct GPU Tiled Multi-Layer Compositor (`crates/ink-engine/src/compositor/`):**
   - Render the visible viewport directly from `GpuTilePool`'s `Rgba16Float` raster and `R8Unorm` mask `Texture2DArray` slots (choosing LOD 0..3 from camera zoom) via a tiled WGSL render/compute pass — eliminating `composite_document_full_rgba` CPU readback/upload on `sync_document`.
   - Port all 28 InkStudio/CSP blend modes, clipping-mask chains, isolated folder groups (`PassThrough` vs explicit blend), screentone halftone shaders (`tone_frequency`, `tone_angle`, `tone_dot_shape`), layer color tint (`layer_color` / `layer_sub_color`), adjustment layers, and layer styles to `Rgba16Float` WGSL.
2. **Native GPU Brush Engine (`crates/ink-engine/src/brush/`):**
   - Replace the Phase 1/2 radial dab PoC with full custom brush tips, sub-tips, dual brush, tilt/azimuth/barrel rotation, wet-edge watercolor, natural paint pigment mixing / impasto, ribbon tips, stabilizer/prediction, and ruler/symmetry snapping writing directly into `Rgba16Float` working tiles in `GpuTilePool` (with dirty tile sync back to `SparseLayerGrid` + CoW `HistoryStack` on stroke commit).
3. **Full Native Tool & Filter Parity (Phases 4–5):**
   - Move selection/marching-ants masks, flood fill, transform/mesh/liquify previews, and vector/comic-frame GPU rendering directly onto the Rust document store.
