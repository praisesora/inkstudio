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

## 6. Phase 2 Handoff Notes (Sparse Tile Engine & Multi-Layer GPU Compositor)

Phase 1 deliberately keeps a single RGBA8 test texture inside `crates/ink-engine/src/gpu.rs` so input-to-photon latency and DirectComposition visual layering could be validated end-to-end first. Phase 2 builds directly on this foundation:

1. **Sparse Tile Pyramid & VRAM Pool (`crates/ink-engine/src/tiles.rs`):**
   - Replace `GpuRenderer`'s single `canvas_tex` with a 256×256 sparse tile atlas (`wgpu::Texture` 2D array + LRU resident page table) matching InkStudio's existing `SparseTileGrid` semantics, with mipmapped/cached composite chunks for zoomed-out canvases.
2. **Multi-Layer Stack & Blend Mode Compositor (`crates/ink-engine/src/compositor.rs`):**
   - Add typed `EngineCommand`s for layer CRUD/reordering/visibility/opacity/blend-modes/clipping/masks/folders/screentone/monochrome expression color, porting the WGSL equivalents of `src/utils/compositor/shaders/coreShaders.ts` into `crates/ink-engine`.
   - Port document load/import (`.ink`, `.psd`, `.clip`) to upload initial raster tiles directly over binary IPC (`tauri::ipc::Request` raw bytes) into `ink-engine` without routing pixel arrays through JS canvas memory.
3. **Undo/Redo Tile Snapshots & Scratch Disk Integration:**
   - Capture dirty tile diffs on stroke end inside `ink-engine` and compress directly with `lz4_flex` into `src-tauri/src/scratch_disk.rs` and `recovery.rs` WAL entries in-process.
4. **Full Brush Engine Port (Phase 3):**
   - Expand `crates/ink-engine/src/stroke.rs` from the Phase 1 radial dab PoC to full custom tip textures, sub-tips, dual brush, tilt/twist dynamics, watercolor/natural paint mixing, ribbon tips, stabilizer/prediction, and ruler/symmetry snapping.
