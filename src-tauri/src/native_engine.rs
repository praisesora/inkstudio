//! Tauri desktop host integration for `ink-engine` on Windows 10/11.
//!
//! Responsibilities:
//! - Initializes [`DCompHost`] on the top-level `main` HWND (`topmost = false`) and configures
//!   WebView2's transparent background (`COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 }`).
//! - Spawns `ink-engine`'s dedicated DX12 render thread targeting `canvas_visual`.
//! - Attaches the lock-free `rtrb` SPSC tablet rings directly to `tablet_input.rs`.
//! - Installs a `main_hwnd` Win32 lifecycle subclass (`WM_SIZE`, `WM_DPICHANGED`,
//!   `WM_DISPLAYCHANGE`, `WM_DESTROY`) for minimize/restore and DPI invalidation.
//! - Runs a lightweight, high-priority `WH_MOUSE_LL` hook thread (`inkstudio-native-mouse`)
//!   that pushes mouse hover, wheel zoom/scroll, middle-click pan, Space+drag pan/rotate/zoom,
//!   and mouse PoC draw events directly into `ink-engine`'s lock-free `nav` SPSC ring
//!   (zero JS/IPC round-trips during camera navigation and hover cursor tracking).
//! - Bridges throttled `EngineEvent`s (`CameraChanged`, `Diagnostics`, `PointerStat`) back
//!   to React via Tauri app events.
//! - Guarantees strict ordered shutdown: detach input hooks -> join `ink-engine` (drops
//!   `wgpu::Surface` & DXGI swapchain) -> clear & drop `DCompHost`.

use ink_engine::{
    BrushParams, CameraState, CursorConfig, EngineCommand, EngineDiagnostics, GpuPoolStats,
    HistoryStateSnapshot, InteractionPolicy, ThumbnailUpdate, UiRect, ViewportRect,
};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeCameraEventPayload {
    pub pan_x: f32,
    pub pan_y: f32,
    pub zoom: f32,
    pub rotation: f32,
    pub flip_x: bool,
    pub flip_y: bool,
    pub commit: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativePointerStatPayload {
    pub doc_x: Option<i32>,
    pub doc_y: Option<i32>,
    pub pressure: f32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeHistoryEventPayload {
    pub doc_id: String,
    pub history: HistoryStateSnapshot,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeThumbnailsEventPayload {
    pub doc_id: String,
    pub updates: Vec<ThumbnailUpdate>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeStrokeCommittedEventPayload {
    pub doc_id: String,
    pub layer_id: String,
    pub entry_id: String,
}

pub const EVENT_CAMERA: &str = "native-engine://camera";
pub const EVENT_DIAGNOSTICS: &str = "native-engine://diagnostics";
pub const EVENT_POINTER_STAT: &str = "native-engine://pointer-stat";
pub const EVENT_HISTORY: &str = "native-engine://history";
pub const EVENT_THUMBNAILS: &str = "native-engine://thumbnails";
pub const EVENT_STROKE_COMMITTED: &str = "native-engine://stroke-committed";

#[cfg(target_os = "windows")]
mod win_host {
    use super::*;
    use crate::dcomp_host::DCompHost;
    use crate::tablet_input;
    use ink_engine::{
        EngineConfig, EngineEvent, EngineHandle, NativeNavEvent, NativeNavGesture, NavRingProducer,
        SharedHitTest, SurfaceTarget, WheelNavMode,
    };
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::{mpsc, Arc, LazyLock, Mutex};
    use std::thread::JoinHandle;
    use tauri::Emitter;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_SHIFT, VK_SPACE,
    };
    use windows_sys::Win32::UI::Shell::{
        DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetAncestor, GetForegroundWindow, GetMessageW,
        PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
        WindowFromPoint, GA_ROOT, HHOOK, MSG, MSLLHOOKSTRUCT, SIZE_MINIMIZED, WH_MOUSE_LL,
        WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
        WM_SIZE,
    };

    const LIFECYCLE_SUBCLASS_ID: usize = 0x494E_4B45; // "INKE"
    const MI_WP_SIGNATURE: usize = 0xFF51_5700;
    const MI_WP_MASK: usize = 0xFFFF_FF00;
    const WHEEL_DELTA_NORM: f32 = 100.0 / 120.0;

    struct NativeEngineRuntime {
        dcomp: Arc<DCompHost>,
        engine: EngineHandle,
        hit_test: SharedHitTest,
        main_hwnd: isize,
        composition_mode: String,
        event_thread: Option<JoinHandle<()>>,
        mouse_hook_thread: Option<JoinHandle<()>>,
        last_viewport: ViewportRect,
        ui_visible: bool,
    }

    static RUNTIME: LazyLock<Mutex<Option<NativeEngineRuntime>>> =
        LazyLock::new(|| Mutex::new(None));
    static ENGINE_ACTIVE: AtomicBool = AtomicBool::new(false);
    static MAIN_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
    static WINDOW_MINIMIZED: AtomicBool = AtomicBool::new(false);
    static MOUSE_HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static MOUSE_HOOK_RUNNING: AtomicBool = AtomicBool::new(false);

    // Non-blocking handles mirrored for the dedicated WH_MOUSE_LL hook thread
    static HOOK_HIT_TEST: LazyLock<Mutex<Option<SharedHitTest>>> =
        LazyLock::new(|| Mutex::new(None));

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ActiveNavButton {
        None,
        Middle,
        LeftSpaceNav,
    }

    struct MouseHookLocal {
        nav_tx: Option<NavRingProducer>,
        hit_test: Option<SharedHitTest>,
        nav_button: ActiveNavButton,
        mouse_drawing: bool,
        was_hovering_canvas: bool,
    }

    thread_local! {
        static MOUSE_HOOK_LOCAL: RefCell<MouseHookLocal> = const {
            RefCell::new(MouseHookLocal {
                nav_tx: None,
                hit_test: None,
                nav_button: ActiveNavButton::None,
                mouse_drawing: false,
                was_hovering_canvas: false,
            })
        };
    }

    #[inline]
    fn is_vk_pressed(vk: u16) -> bool {
        unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
    }

    #[inline]
    fn is_main_window_foreground(main_hwnd: HWND) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return false;
            }
            fg == main_hwnd || GetAncestor(fg, GA_ROOT) == main_hwnd
        }
    }

    #[inline]
    fn is_point_over_main_window(main_hwnd: HWND, screen_pt: POINT) -> bool {
        unsafe {
            let w = WindowFromPoint(screen_pt);
            if w.is_null() {
                return false;
            }
            w == main_hwnd || GetAncestor(w, GA_ROOT) == main_hwnd
        }
    }

    #[inline]
    fn screen_to_client_phys(main_hwnd: HWND, screen_pt: POINT) -> (f32, f32) {
        unsafe {
            let mut pt = screen_pt;
            ScreenToClient(main_hwnd, &mut pt);
            (pt.x as f32, pt.y as f32)
        }
    }

    #[inline]
    fn is_pen_or_touch_synthesized(extra_info: usize, now_ms: f64) -> bool {
        if (extra_info & MI_WP_MASK) == MI_WP_SIGNATURE {
            return true;
        }
        let last_stylus = tablet_input::last_stylus_activity_ms();
        last_stylus > 0.0 && (now_ms - last_stylus) < 120.0
    }

    /// Low-level mouse hook callback running on dedicated high-priority `inkstudio-native-mouse`
    /// thread. Strictly non-blocking (`try_read` + wait-free SPSC `rtrb` push) and returns in
    /// nanoseconds. NEVER swallows `WM_MOUSEMOVE` so the OS cursor stays smooth.
    unsafe extern "system" fn ll_mouse_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code < 0 || !ENGINE_ACTIVE.load(Ordering::Relaxed) {
            return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
        }

        let main_raw = MAIN_HWND_RAW.load(Ordering::Relaxed);
        if main_raw == 0 || WINDOW_MINIMIZED.load(Ordering::Relaxed) {
            return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
        }
        let main_hwnd = main_raw as HWND;
        let ms = &*(l_param as *const MSLLHOOKSTRUCT);
        let msg = w_param as u32;

        let consume = std::panic::catch_unwind(|| -> bool {
            MOUSE_HOOK_LOCAL.with(|cell| {
                let mut st_ref = cell.borrow_mut();
                let MouseHookLocal {
                    nav_tx,
                    hit_test,
                    nav_button,
                    mouse_drawing,
                    was_hovering_canvas,
                } = &mut *st_ref;
                let (Some(nav_tx), Some(hit_test)) = (nav_tx.as_mut(), hit_test.as_ref()) else {
                    return false;
                };

                let now_ms = ink_engine::clock::now_ms();
                let (px, py) = screen_to_client_phys(main_hwnd, ms.pt);

                match msg {
                    WM_MOUSEMOVE => {
                        if *nav_button != ActiveNavButton::None {
                            nav_tx.push(NativeNavEvent::GestureMove {
                                phys_x: px,
                                phys_y: py,
                                snap_15_deg: is_vk_pressed(VK_SHIFT),
                                timestamp_ms: now_ms,
                            });
                            return false;
                        }
                        if *mouse_drawing {
                            nav_tx.push(NativeNavEvent::MouseDraw {
                                phys_x: px,
                                phys_y: py,
                                phase: 2,
                                timestamp_ms: now_ms,
                            });
                            return false;
                        }

                        // Hover tracking for 120–240 Hz GPU brush cursor (skip pen-synthesized
                        // mouse moves while WinTab / Windows Ink is already feeding sub-pixel pen hover).
                        if is_pen_or_touch_synthesized(ms.dwExtraInfo, now_ms) {
                            return false;
                        }
                        let over_unoccluded = is_main_window_foreground(main_hwnd)
                            && is_point_over_main_window(main_hwnd, ms.pt)
                            && hit_test.try_is_unoccluded_canvas_point(px, py);
                        if over_unoccluded {
                            *was_hovering_canvas = true;
                            nav_tx.push(NativeNavEvent::Hover {
                                phys_x: px,
                                phys_y: py,
                                timestamp_ms: now_ms,
                            });
                        } else if *was_hovering_canvas {
                            *was_hovering_canvas = false;
                            nav_tx.push(NativeNavEvent::HoverLeave);
                        }
                        false
                    }
                    WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                        if !is_main_window_foreground(main_hwnd)
                            || !is_point_over_main_window(main_hwnd, ms.pt)
                        {
                            return false;
                        }
                        if hit_test.try_wheel_mode() == WheelNavMode::BrushSize {
                            // Let React handle brush-size wheel stepping
                            return false;
                        }
                        if !hit_test.try_should_capture_native_nav(px, py) {
                            return false;
                        }
                        let raw_delta = ((ms.mouseData >> 16) as u16) as i16 as f32;
                        if raw_delta == 0.0 {
                            return false;
                        }
                        let (delta_x, delta_y) = if msg == WM_MOUSEWHEEL {
                            (0.0, -raw_delta * WHEEL_DELTA_NORM)
                        } else {
                            (raw_delta * WHEEL_DELTA_NORM, 0.0)
                        };
                        nav_tx.push(NativeNavEvent::Wheel {
                            phys_x: px,
                            phys_y: py,
                            delta_x,
                            delta_y,
                            ctrl_held: is_vk_pressed(VK_CONTROL),
                            shift_held: is_vk_pressed(VK_SHIFT),
                            timestamp_ms: now_ms,
                        });
                        true
                    }
                    WM_MBUTTONDOWN => {
                        if !is_main_window_foreground(main_hwnd)
                            || !is_point_over_main_window(main_hwnd, ms.pt)
                        {
                            return false;
                        }
                        if !hit_test.try_should_capture_native_nav(px, py) {
                            return false;
                        }
                        let gesture = if is_vk_pressed(VK_SHIFT) {
                            NativeNavGesture::Rotate
                        } else if is_vk_pressed(VK_CONTROL) {
                            NativeNavGesture::ZoomDrag
                        } else {
                            NativeNavGesture::Pan
                        };
                        *nav_button = ActiveNavButton::Middle;
                        nav_tx.push(NativeNavEvent::GestureStart {
                            gesture,
                            phys_x: px,
                            phys_y: py,
                            timestamp_ms: now_ms,
                        });
                        true
                    }
                    WM_MBUTTONUP => {
                        if *nav_button == ActiveNavButton::Middle {
                            *nav_button = ActiveNavButton::None;
                            nav_tx.push(NativeNavEvent::GestureEnd {
                                timestamp_ms: now_ms,
                            });
                            return true;
                        }
                        false
                    }
                    WM_LBUTTONDOWN => {
                        if !is_main_window_foreground(main_hwnd)
                            || !is_point_over_main_window(main_hwnd, ms.pt)
                        {
                            return false;
                        }
                        // Space + Left Drag -> native Pan / Shift+Rotate / Ctrl+ZoomDrag
                        if is_vk_pressed(VK_SPACE)
                            && !hit_test.try_text_input_focused()
                            && hit_test.try_should_capture_native_nav(px, py)
                        {
                            let gesture = if is_vk_pressed(VK_CONTROL) {
                                NativeNavGesture::ZoomDrag
                            } else if is_vk_pressed(VK_SHIFT) {
                                NativeNavGesture::Rotate
                            } else {
                                NativeNavGesture::Pan
                            };
                            *nav_button = ActiveNavButton::LeftSpaceNav;
                            nav_tx.push(NativeNavEvent::GestureStart {
                                gesture,
                                phys_x: px,
                                phys_y: py,
                                timestamp_ms: now_ms,
                            });
                            return true;
                        }

                        // Mouse PoC stroke on unoccluded canvas (skip pen-synthesized clicks so
                        // WinTab/Windows Ink remains sole owner of stylus strokes).
                        if !is_pen_or_touch_synthesized(ms.dwExtraInfo, now_ms)
                            && hit_test.try_should_capture_native_stroke(px, py)
                        {
                            *mouse_drawing = true;
                            nav_tx.push(NativeNavEvent::MouseDraw {
                                phys_x: px,
                                phys_y: py,
                                phase: 1,
                                timestamp_ms: now_ms,
                            });
                            // Do NOT swallow WM_LBUTTONDOWN here so DOM focus/blur & non-modal
                            // menu dismissal keep working normally; React skips JS brush stroke
                            // dispatch when native canvas owns Brush/Eraser.
                        }
                        false
                    }
                    WM_LBUTTONUP => {
                        if *nav_button == ActiveNavButton::LeftSpaceNav {
                            *nav_button = ActiveNavButton::None;
                            nav_tx.push(NativeNavEvent::GestureEnd {
                                timestamp_ms: now_ms,
                            });
                            return true;
                        } else if *mouse_drawing {
                            *mouse_drawing = false;
                            nav_tx.push(NativeNavEvent::MouseDraw {
                                phys_x: px,
                                phys_y: py,
                                phase: 3,
                                timestamp_ms: now_ms,
                            });
                        }
                        false
                    }
                    _ => false,
                }
            })
        })
        .unwrap_or(false);

        if consume {
            1
        } else {
            CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    fn spawn_mouse_hook_thread(
        nav_tx: NavRingProducer,
        hit_test: SharedHitTest,
    ) -> Result<JoinHandle<()>, String> {
        if let Ok(mut guard) = HOOK_HIT_TEST.lock() {
            *guard = Some(hit_test.clone());
        }
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let handle = std::thread::Builder::new()
            .name("inkstudio-native-mouse".to_string())
            .spawn(move || unsafe {
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                let tid = GetCurrentThreadId();
                MOUSE_HOOK_THREAD_ID.store(tid, Ordering::SeqCst);

                MOUSE_HOOK_LOCAL.with(|cell| {
                    let mut st = cell.borrow_mut();
                    st.nav_tx = Some(nav_tx);
                    st.hit_test = Some(hit_test);
                    st.nav_button = ActiveNavButton::None;
                    st.mouse_drawing = false;
                    st.was_hovering_canvas = false;
                });

                let hook: HHOOK =
                    SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), std::ptr::null_mut(), 0);
                if hook.is_null() {
                    MOUSE_HOOK_THREAD_ID.store(0, Ordering::SeqCst);
                    let _ = ready_tx.send(Err("Failed to install WH_MOUSE_LL hook".to_string()));
                    return;
                }

                MOUSE_HOOK_RUNNING.store(true, Ordering::SeqCst);
                let _ = ready_tx.send(Ok(()));

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                UnhookWindowsHookEx(hook);
                MOUSE_HOOK_RUNNING.store(false, Ordering::SeqCst);
                MOUSE_HOOK_THREAD_ID.store(0, Ordering::SeqCst);
                MOUSE_HOOK_LOCAL.with(|cell| {
                    let mut st = cell.borrow_mut();
                    st.nav_tx = None;
                    st.hit_test = None;
                    st.nav_button = ActiveNavButton::None;
                    st.mouse_drawing = false;
                    st.was_hovering_canvas = false;
                });
            })
            .map_err(|e| format!("Failed to spawn native mouse hook thread: {e}"))?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(handle),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err("Native mouse hook thread initialization timed out".to_string())
            }
        }
    }

    fn stop_mouse_hook_thread(handle: Option<JoinHandle<()>>) {
        let tid = MOUSE_HOOK_THREAD_ID.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        if let Some(h) = handle {
            let _ = h.join();
        }
        if let Ok(mut guard) = HOOK_HIT_TEST.lock() {
            *guard = None;
        }
    }

    /// Top-level `main_hwnd` Win32 lifecycle subclass: handles minimize/restore (`WM_SIZE`),
    /// monitor DPI change (`WM_DPICHANGED`), display mode change (`WM_DISPLAYCHANGE`),
    /// and window teardown (`WM_DESTROY`).
    unsafe extern "system" fn lifecycle_subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uid_subclass: usize,
        _dw_ref_data: usize,
    ) -> LRESULT {
        let _ = std::panic::catch_unwind(|| match msg {
            WM_SIZE => {
                let minimized = wparam == SIZE_MINIMIZED as usize;
                let prev = WINDOW_MINIMIZED.swap(minimized, Ordering::SeqCst);
                if let Ok(guard) = RUNTIME.try_lock() {
                    if let Some(rt) = guard.as_ref() {
                        if minimized && !prev {
                            rt.engine.send_command(EngineCommand::SetVisible(false));
                            let _ = rt.dcomp.set_canvas_viewport(0, 0, 0, 0, false);
                        } else if !minimized && prev {
                            let vp = rt.last_viewport;
                            let vis = rt.ui_visible && vp.width_px > 0 && vp.height_px > 0;
                            let _ = rt.dcomp.set_canvas_viewport(
                                vp.x_px,
                                vp.y_px,
                                vp.width_px,
                                vp.height_px,
                                vis,
                            );
                            rt.engine.send_command(EngineCommand::SetVisible(vis));
                            rt.engine
                                .send_command(EngineCommand::NotifySurfaceInvalidated);
                        } else if !minimized {
                            rt.engine
                                .send_command(EngineCommand::NotifySurfaceInvalidated);
                        }
                    }
                }
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE => {
                if let Ok(guard) = RUNTIME.try_lock() {
                    if let Some(rt) = guard.as_ref() {
                        rt.engine
                            .send_command(EngineCommand::NotifySurfaceInvalidated);
                    }
                }
            }
            WM_DESTROY => {
                RemoveWindowSubclass(hwnd, Some(lifecycle_subclass_proc), uid_subclass);
            }
            _ => {}
        });

        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    pub fn init_for_main_window(
        app_handle: tauri::AppHandle,
        main_window: &tauri::WebviewWindow,
    ) -> Result<(), String> {
        let hwnd = main_window
            .hwnd()
            .map_err(|e| format!("Failed to acquire main window HWND: {e}"))?;
        let main_hwnd_raw = hwnd.0 as isize;
        MAIN_HWND_RAW.store(main_hwnd_raw, Ordering::SeqCst);

        let dcomp = Arc::new(DCompHost::new(main_hwnd_raw)?);
        let dcomp_for_webview = Arc::clone(&dcomp);
        let composition_mode_cell = Arc::new(Mutex::new("DirectComposition (Underlay)".to_string()));
        let mode_clone = Arc::clone(&composition_mode_cell);

        // Configure WebView2 transparent background + disable browser accelerator keys on UI thread
        main_window
            .with_webview(move |webview| {
                use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
                use windows_core::Interface;

                let controller = webview.controller();
                let mode = dcomp_for_webview.configure_webview2_controller(&controller);
                if let Ok(mut g) = mode_clone.lock() {
                    *g = mode;
                }

                unsafe {
                    if let Ok(core) = controller.CoreWebView2() {
                        if let Ok(settings) = core.Settings() {
                            if let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>() {
                                let _ = settings3.SetAreBrowserAcceleratorKeysEnabled(false);
                            }
                        }
                    }
                }
            })
            .map_err(|e| format!("with_webview setup failed: {e}"))?;

        let composition_mode = composition_mode_cell
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "DirectComposition (Underlay)".to_string());

        let visual_raw = dcomp.canvas_visual_raw()?;
        let dcomp_commit = Arc::clone(&dcomp);
        let target = unsafe {
            SurfaceTarget::from_composition_visual(
                visual_raw,
                Arc::new(move || {
                    dcomp_commit.commit();
                }),
            )
        };

        let engine_cfg = EngineConfig {
            scratch_backend: Some(Arc::new(crate::native_docs::TauriScratchDiskBackend)),
            ..EngineConfig::default()
        };
        let (engine, producers) = EngineHandle::spawn(target, engine_cfg)?;
        crate::native_docs::attach_engine_documents(engine.documents());
        let hit_test = engine.hit_test();

        // Wire lock-free SPSC WinTab & Windows Ink rings directly into `tablet_input.rs`
        tablet_input::attach_engine_rings(producers.wintab, producers.winink, hit_test.clone());
        tablet_input::start_native_only_if_idle(main_hwnd_raw);

        // Spawn dedicated high-priority WH_MOUSE_LL zero-IPC nav & hover hook thread
        let mouse_hook_thread = match spawn_mouse_hook_thread(producers.nav, hit_test.clone()) {
            Ok(h) => Some(h),
            Err(err) => {
                eprintln!("[native_engine] WH_MOUSE_LL hook unavailable: {err}");
                None
            }
        };

        // Install main_hwnd Win32 lifecycle subclass on main UI thread
        let subclass_hwnd = main_hwnd_raw;
        let _ = main_window.run_on_main_thread(move || unsafe {
            let _ = SetWindowSubclass(
                subclass_hwnd as HWND,
                Some(lifecycle_subclass_proc),
                LIFECYCLE_SUBCLASS_ID,
                0,
            );
        });

        // Bridge throttled EngineEvents back to React
        let event_rx = engine.events().clone();
        let mode_for_events = composition_mode.clone();
        let event_thread = std::thread::Builder::new()
            .name("inkstudio-engine-events".to_string())
            .spawn(move || {
                while let Ok(evt) = event_rx.recv() {
                    match evt {
                        EngineEvent::CameraChanged { camera, commit } => {
                            let _ = app_handle.emit(
                                EVENT_CAMERA,
                                NativeCameraEventPayload {
                                    pan_x: camera.pan_x,
                                    pan_y: camera.pan_y,
                                    zoom: camera.zoom,
                                    rotation: camera.rotation,
                                    flip_x: camera.flip_x,
                                    flip_y: camera.flip_y,
                                    commit,
                                },
                            );
                        }
                        EngineEvent::Diagnostics(mut diag) => {
                            diag.composition_mode = mode_for_events.clone();
                            let _ = app_handle.emit(EVENT_DIAGNOSTICS, diag);
                        }
                        EngineEvent::PointerStat {
                            doc_x,
                            doc_y,
                            pressure,
                        } => {
                            let _ = app_handle.emit(
                                EVENT_POINTER_STAT,
                                NativePointerStatPayload {
                                    doc_x,
                                    doc_y,
                                    pressure,
                                },
                            );
                        }
                        EngineEvent::HistoryChanged { doc_id, history } => {
                            let _ = app_handle.emit(
                                EVENT_HISTORY,
                                NativeHistoryEventPayload { doc_id, history },
                            );
                        }
                        EngineEvent::ThumbnailsUpdated { doc_id, updates } => {
                            let _ = app_handle.emit(
                                EVENT_THUMBNAILS,
                                NativeThumbnailsEventPayload { doc_id, updates },
                            );
                        }
                        EngineEvent::StrokeCommitted {
                            doc_id,
                            layer_id,
                            entry_id,
                        } => {
                            let _ = app_handle.emit(
                                EVENT_STROKE_COMMITTED,
                                NativeStrokeCommittedEventPayload {
                                    doc_id,
                                    layer_id,
                                    entry_id,
                                },
                            );
                        }
                    }
                }
            })
            .ok();

        if let Ok(mut guard) = RUNTIME.lock() {
            *guard = Some(NativeEngineRuntime {
                dcomp,
                engine,
                hit_test,
                main_hwnd: main_hwnd_raw,
                composition_mode,
                event_thread,
                mouse_hook_thread,
                last_viewport: ViewportRect::default(),
                ui_visible: false,
            });
        }
        ENGINE_ACTIVE.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn shutdown() {
        ENGINE_ACTIVE.store(false, Ordering::SeqCst);
        crate::native_docs::detach_engine_documents();
        tablet_input::detach_engine_rings();

        let runtime = RUNTIME.lock().ok().and_then(|mut g| g.take());
        let Some(mut rt) = runtime else {
            return;
        };

        // 1. Stop WH_MOUSE_LL hook thread first so no more nav events are produced
        stop_mouse_hook_thread(rt.mouse_hook_thread.take());

        // 2. Remove main_hwnd lifecycle subclass
        if rt.main_hwnd != 0 {
            unsafe {
                let _ = RemoveWindowSubclass(
                    rt.main_hwnd as HWND,
                    Some(lifecycle_subclass_proc),
                    LIFECYCLE_SUBCLASS_ID,
                );
            }
        }

        // 3. STRICT ORDER: Shut down and join ink-engine thread FIRST (drops wgpu::Surface &
        //    DXGI swapchain) BEFORE detaching and dropping DirectComposition visuals/device.
        rt.engine.shutdown();

        if let Some(ev_thread) = rt.event_thread.take() {
            let _ = ev_thread.join();
        }

        // 4. Detach visual content and drop DCompHost
        rt.dcomp.clear_content();
        drop(rt.dcomp);
        MAIN_HWND_RAW.store(0, Ordering::SeqCst);
    }

    pub fn is_active() -> bool {
        ENGINE_ACTIVE.load(Ordering::Acquire)
    }

    pub fn set_viewport(viewport: ViewportRect, visible: bool) -> Result<(), String> {
        let mut guard = RUNTIME
            .lock()
            .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
        let Some(rt) = guard.as_mut() else {
            return Ok(());
        };
        rt.last_viewport = viewport;
        rt.ui_visible = visible;
        let effective_visible =
            visible && !WINDOW_MINIMIZED.load(Ordering::Acquire) && viewport.width_px > 0 && viewport.height_px > 0;
        rt.dcomp.set_canvas_viewport(
            viewport.x_px,
            viewport.y_px,
            viewport.width_px,
            viewport.height_px,
            effective_visible,
        )?;
        rt.hit_test.set_viewport(viewport);
        rt.hit_test.set_visible(effective_visible);
        rt.engine.send_command(EngineCommand::SetViewport(viewport));
        rt.engine
            .send_command(EngineCommand::SetVisible(effective_visible));
        Ok(())
    }

    pub fn set_occluded_rects(rects: Vec<UiRect>) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.hit_test.set_occluded_rects(rects.clone());
                rt.engine
                    .send_command(EngineCommand::SetOccludedRects(rects));
            }
        }
    }

    pub fn set_document(width: u32, height: u32, show_checkerboard: bool) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SetDocumentSize {
                    width,
                    height,
                    show_checkerboard,
                });
            }
        }
    }

    pub fn set_appearance(matte_rgba: [f32; 4], show_checkerboard: bool) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetMatteColor(matte_rgba));
                rt.engine
                    .send_command(EngineCommand::SetShowCheckerboard(show_checkerboard));
            }
        }
    }

    pub fn set_camera(camera: CameraState) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SetCamera(camera));
            }
        }
    }

    pub fn set_cursor(config: CursorConfig) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetCursorConfig(config));
            }
        }
    }

    pub fn set_brush(params: BrushParams) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetBrushParams(params));
            }
        }
    }

    pub fn set_policy(policy: InteractionPolicy) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.hit_test.set_policy(policy);
                rt.engine
                    .send_command(EngineCommand::SetInteractionPolicy(policy));
            }
        }
    }

    pub fn clear_canvas() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::ClearCanvas);
            }
        }
    }

    pub fn sync_active_document() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SyncActiveDocument);
            }
        }
    }

    pub fn set_vram_budget(budget_bytes: u64) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetVramBudget(budget_bytes));
            }
        }
    }

    pub fn flush_gpu_pool() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::FlushGpuPool);
            }
        }
    }

    pub fn gpu_pool_stats() -> GpuPoolStats {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                return rt.engine.gpu_pool_stats();
            }
        }
        GpuPoolStats::default()
    }

    pub fn get_diagnostics() -> EngineDiagnostics {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                let mut diag = rt.engine.diagnostics();
                diag.composition_mode = rt.composition_mode.clone();
                return diag;
            }
        }
        EngineDiagnostics::default()
    }
}

#[cfg(not(target_os = "windows"))]
mod win_host {
    use super::*;
    pub fn init_for_main_window(
        _app_handle: tauri::AppHandle,
        _main_window: &tauri::WebviewWindow,
    ) -> Result<(), String> {
        Ok(())
    }
    pub fn shutdown() {}
    pub fn is_active() -> bool {
        false
    }
    pub fn set_viewport(_viewport: ViewportRect, _visible: bool) -> Result<(), String> {
        Ok(())
    }
    pub fn set_occluded_rects(_rects: Vec<UiRect>) {}
    pub fn set_document(_width: u32, _height: u32, _show_checkerboard: bool) {}
    pub fn set_appearance(_matte_rgba: [f32; 4], _show_checkerboard: bool) {}
    pub fn set_camera(_camera: CameraState) {}
    pub fn set_cursor(_config: CursorConfig) {}
    pub fn set_brush(_params: BrushParams) {}
    pub fn set_policy(_policy: InteractionPolicy) {}
    pub fn clear_canvas() {}
    pub fn sync_active_document() {}
    pub fn set_vram_budget(_budget_bytes: u64) {}
    pub fn flush_gpu_pool() {}
    pub fn gpu_pool_stats() -> GpuPoolStats {
        GpuPoolStats::default()
    }
    pub fn get_diagnostics() -> EngineDiagnostics {
        EngineDiagnostics::default()
    }
}

pub use win_host::{
    clear_canvas, flush_gpu_pool, get_diagnostics, gpu_pool_stats, init_for_main_window,
    is_active, set_appearance, set_brush, set_camera, set_cursor, set_document,
    set_occluded_rects, set_policy, set_viewport, set_vram_budget, shutdown, sync_active_document,
};
