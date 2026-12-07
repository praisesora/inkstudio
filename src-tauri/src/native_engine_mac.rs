//! macOS host for `ink-engine`: a layer-hosting NSView with a CAMetalLayer placed directly
//! below the WKWebView (the macOS stand-in for the Windows DirectComposition underlay), plus
//! an NSEvent local monitor that feeds mouse and tablet (pressure/tilt) input into the
//! engine's lock-free rings (the stand-in for the WH_MOUSE_LL hook and WinTab/Windows Ink).

use super::*;
use ink_engine::{
    EngineConfig, EngineHandle, NativeInputSample, NativeNavEvent, NativeNavGesture,
    NavRingProducer, SharedHitTest, SurfaceTarget, TabletRingProducer, WheelNavMode,
};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventSubtype, NSEventType, NSView, NSWindow,
    NSWindowOrderingMode,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CAMetalLayer, CATransaction};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;
use tauri::Emitter;

struct NativeEngineRuntime {
    engine: Arc<EngineHandle>,
    composition_mode: String,
    event_thread: Option<JoinHandle<()>>,
    app_handle: tauri::AppHandle,
    last_viewport: ViewportRect,
    ui_visible: bool,
}

static RUNTIME: LazyLock<Mutex<Option<NativeEngineRuntime>>> = LazyLock::new(|| Mutex::new(None));
static ENGINE_ACTIVE: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static STROKE_ACTIVE_FLAG: LazyLock<parking_lot::RwLock<Option<Arc<AtomicBool>>>> =
    LazyLock::new(|| parking_lot::RwLock::new(None));

// AppKit objects live on the main thread only; we keep them as raw retained pointers.
static CANVAS_VIEW: AtomicUsize = AtomicUsize::new(0);
static MAIN_NS_WINDOW: AtomicUsize = AtomicUsize::new(0);

struct MacInput {
    nav: NavRingProducer,
    pen: TabletRingProducer,
    hit_test: SharedHitTest,
    drawing: Option<bool>, // Some(is_pen) while a native stroke is owned
    hovering: bool,
    space_down: bool,
    navigating: bool, // a Pan/Rotate/ZoomDrag gesture is active
}
static INPUT: LazyLock<parking_lot::Mutex<Option<MacInput>>> =
    LazyLock::new(|| parking_lot::Mutex::new(None));
static EVENT_MONITOR: AtomicUsize = AtomicUsize::new(0);

fn fail_init(app_handle: &tauri::AppHandle, err: String) -> Result<(), String> {
    record_init_error(&err);
    mark_init_finished();
    let _ = app_handle.emit(EVENT_READY, get_status());
    Err(err)
}

pub fn init_for_main_window<F>(
    app_handle: tauri::AppHandle,
    main_window: &tauri::WebviewWindow,
    gpu_preferences: GpuInitPreferences,
    on_complete: F,
) -> Result<(), String>
where
    F: FnOnce(bool) + Send + 'static,
{
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    clear_init_error();
    let init_started = std::time::Instant::now();
    reset_engine_log(&format!(
        "=== InkStudio v{} Native Metal Engine Log ===",
        env!("CARGO_PKG_VERSION")
    ));

    let Some(mtm) = MainThreadMarker::new() else {
        return fail_init(&app_handle, "Metal host must be created on the main thread".into());
    };
    let ns_window_ptr = match main_window.ns_window() {
        Ok(p) if !p.is_null() => p,
        Ok(_) => return fail_init(&app_handle, "Null NSWindow".into()),
        Err(e) => return fail_init(&app_handle, format!("Failed to get NSWindow: {e}")),
    };
    // SAFETY: Tauri returns the live NSWindow of the main window; we are on the main thread.
    let ns_window: &NSWindow = unsafe { &*(ns_window_ptr as *const NSWindow) };
    let Some(content_view) = ns_window.contentView() else {
        return fail_init(&app_handle, "Main window has no content view".into());
    };

    // Layer-hosting view: set the layer before `wantsLayer` so AppKit never replaces it.
    let layer = CAMetalLayer::new();
    layer.setOpaque(true);
    layer.setContentsScale(ns_window.backingScaleFactor());
    let canvas_view = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0)),
    );
    canvas_view.setLayer(Some(&layer));
    canvas_view.setWantsLayer(true);
    canvas_view.setHidden(true);
    // Below every existing subview, i.e. under the transparent WKWebView.
    content_view.addSubview_positioned_relativeTo(&canvas_view, NSWindowOrderingMode::Below, None);

    CANVAS_VIEW.store(Retained::into_raw(canvas_view) as usize, Ordering::SeqCst);
    MAIN_NS_WINDOW.store(ns_window_ptr as usize, Ordering::SeqCst);
    let layer_raw = Retained::into_raw(layer) as usize; // kept alive for the process lifetime
    log_engine_line("CAMetalLayer canvas view inserted below the WKWebView");

    let app_for_thread = app_handle.clone();
    let spawn_res = std::thread::Builder::new()
        .name("inkstudio-engine-init".to_string())
        .spawn(move || {
            let app_handle = app_for_thread;
            let target = unsafe {
                SurfaceTarget::from_composition_visual(layer_raw as *mut std::ffi::c_void, Arc::new(|| {}))
            };
            let engine_cfg = EngineConfig {
                scratch_backend: Some(Arc::new(crate::native_docs::TauriScratchDiskBackend)),
                gpu_preferences,
                ..EngineConfig::default()
            };
            let (engine, producers) = match EngineHandle::spawn(target, engine_cfg) {
                Ok(pair) => pair,
                Err(err) => {
                    record_init_error(&err);
                    mark_init_finished();
                    let _ = app_handle.emit(EVENT_READY, get_status());
                    on_complete(false);
                    return;
                }
            };
            if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                engine.shutdown();
                mark_init_finished();
                on_complete(false);
                return;
            }

            let diag = engine.diagnostics();
            log_engine_line(&format!(
                "Metal engine ready in {:.1} ms (adapter='{}', present_mode='{}')",
                init_started.elapsed().as_secs_f64() * 1000.0,
                diag.adapter_name,
                diag.present_mode,
            ));
            let composition_mode = "CAMetalLayer (Underlay)".to_string();

            *STROKE_ACTIVE_FLAG.write() = Some(engine.stroke_active_flag());
            crate::native_docs::attach_engine_documents(engine.documents());
            *INPUT.lock() = Some(MacInput {
                nav: producers.nav,
                pen: producers.winink,
                hit_test: engine.hit_test(),
                drawing: None,
                hovering: false,
                space_down: false,
                navigating: false,
            });
            let _ = app_handle.run_on_main_thread(install_event_monitor);

            let event_rx = engine.events().clone();
            let app_for_events = app_handle.clone();
            let mode_for_events = composition_mode.clone();
            let event_thread = std::thread::Builder::new()
                .name("inkstudio-engine-events".to_string())
                .spawn(move || {
                    while let Ok(evt) = event_rx.recv() {
                        emit_engine_event(&app_for_events, evt, &mode_for_events);
                    }
                })
                .ok();

            if let Ok(mut guard) = RUNTIME.lock() {
                *guard = Some(NativeEngineRuntime {
                    engine: Arc::new(engine),
                    composition_mode,
                    event_thread,
                    app_handle: app_handle.clone(),
                    last_viewport: ViewportRect::default(),
                    ui_visible: false,
                });
            }
            ENGINE_ACTIVE.store(true, Ordering::SeqCst);
            mark_init_finished();
            let _ = app_handle.emit(EVENT_READY, get_status());
            on_complete(true);
        });
    if let Err(e) = spawn_res {
        return fail_init(&app_handle, format!("Failed to spawn native engine init thread: {e}"));
    }
    Ok(())
}

pub fn shutdown() {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
    ENGINE_ACTIVE.store(false, Ordering::SeqCst);
    mark_init_finished();
    *STROKE_ACTIVE_FLAG.write() = None;
    crate::native_docs::detach_engine_documents();
    *INPUT.lock() = None;
    let monitor = EVENT_MONITOR.swap(0, Ordering::SeqCst);
    if monitor != 0 {
        // SAFETY: pointer came from `Retained::into_raw` in `install_event_monitor`.
        let monitor = unsafe { Retained::from_raw(monitor as *mut AnyObject) };
        if let Some(monitor) = monitor {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
    let runtime = RUNTIME.lock().ok().and_then(|mut g| g.take());
    if let Some(mut rt) = runtime {
        rt.engine.shutdown();
        if let Some(t) = rt.event_thread.take() {
            let _ = t.join();
        }
    }
}

pub fn is_active() -> bool {
    ENGINE_ACTIVE.load(Ordering::Acquire)
}

pub fn is_stroke_active() -> bool {
    STROKE_ACTIVE_FLAG
        .read()
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Acquire))
}

pub fn barrier_flush_active_stroke(commit: bool) {
    let engine = RUNTIME
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|rt| Arc::clone(&rt.engine)));
    if let Some(engine) = engine {
        engine.barrier_flush_active_stroke(commit);
    }
}

/// Moves the canvas view to the viewport. `vp` is in physical pixels from the content
/// view's top-left; AppKit views use points from the bottom-left.
fn apply_view_frame(app: &tauri::AppHandle, vp: ViewportRect, visible: bool) {
    let _ = app.run_on_main_thread(move || {
        let view_ptr = CANVAS_VIEW.load(Ordering::SeqCst);
        let win_ptr = MAIN_NS_WINDOW.load(Ordering::SeqCst);
        if view_ptr == 0 || win_ptr == 0 {
            return;
        }
        // SAFETY: both objects are retained for the process lifetime; we are on the main thread.
        let view: &NSView = unsafe { &*(view_ptr as *const NSView) };
        let window: &NSWindow = unsafe { &*(win_ptr as *const NSWindow) };
        let Some(parent) = (unsafe { view.superview() }) else { return };
        let scale = window.backingScaleFactor();
        let h_parent = parent.bounds().size.height;
        let (w, h) = (vp.width_px as f64 / scale, vp.height_px as f64 / scale);
        let x = vp.x_px as f64 / scale;
        let y_top = vp.y_px as f64 / scale;
        let y = if parent.isFlipped() { y_top } else { h_parent - y_top - h };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        view.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)));
        if let Some(layer) = view.layer() {
            layer.setContentsScale(scale);
        }
        view.setHidden(!(visible && w > 0.0 && h > 0.0));
        CATransaction::commit();
    });
}

pub fn set_viewport(viewport: ViewportRect, visible: bool) -> Result<(), String> {
    let (engine, app) = {
        let mut guard = RUNTIME
            .lock()
            .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
        let Some(rt) = guard.as_mut() else {
            return Ok(());
        };
        if rt.last_viewport == viewport && rt.ui_visible == visible {
            return Ok(());
        }
        rt.last_viewport = viewport;
        rt.ui_visible = visible;
        (Arc::clone(&rt.engine), rt.app_handle.clone())
    };
    let visible = visible && viewport.width_px > 0 && viewport.height_px > 0;
    apply_view_frame(&app, viewport, visible);
    engine.send_command(EngineCommand::SetViewport(viewport));
    engine.send_command(EngineCommand::SetVisible(visible));
    Ok(())
}

pub fn notify_window_shown() {
    let snapshot = RUNTIME.lock().ok().and_then(|g| {
        g.as_ref()
            .map(|rt| (Arc::clone(&rt.engine), rt.app_handle.clone(), rt.last_viewport, rt.ui_visible))
    });
    let Some((engine, app, vp, ui_visible)) = snapshot else {
        return;
    };
    let visible = ui_visible && vp.width_px > 0 && vp.height_px > 0;
    apply_view_frame(&app, vp, visible);
    engine.send_command(EngineCommand::SetViewport(vp));
    engine.send_command(EngineCommand::SetVisible(visible));
    engine.send_command(EngineCommand::NotifySurfaceInvalidated);
}

fn install_event_monitor() {
    let mask = NSEventMask::LeftMouseDown
        | NSEventMask::LeftMouseDragged
        | NSEventMask::LeftMouseUp
        | NSEventMask::MouseMoved
        | NSEventMask::MouseExited
        | NSEventMask::TabletPoint
        | NSEventMask::OtherMouseDown
        | NSEventMask::OtherMouseDragged
        | NSEventMask::OtherMouseUp
        | NSEventMask::ScrollWheel
        | NSEventMask::Magnify
        | NSEventMask::KeyDown
        | NSEventMask::KeyUp;
    let block = block2::RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit hands us a valid event for the duration of the callback.
        let ev = unsafe { event.as_ref() };
        let consumed =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle_event(ev))).unwrap_or(false);
        // Like the Windows hook: swallow only canvas navigation so the webview doesn't also scroll/zoom.
        if consumed { std::ptr::null_mut() } else { event.as_ptr() }
    });
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
    if let Some(m) = monitor {
        EVENT_MONITOR.store(Retained::into_raw(m) as usize, Ordering::SeqCst);
    }
}

/// Converts an event location to physical pixels from the content view's top-left.
fn event_phys(ev: &NSEvent) -> Option<(f32, f32)> {
    let win_ptr = MAIN_NS_WINDOW.load(Ordering::Relaxed);
    if win_ptr == 0 {
        return None;
    }
    let window: &NSWindow = unsafe { &*(win_ptr as *const NSWindow) };
    let same_window = ev
        .window(MainThreadMarker::new()?)
        .is_some_and(|w| std::ptr::eq(&*w, window));
    if !same_window {
        return None;
    }
    let content = window.contentView()?;
    let p = content.convertPoint_fromView(ev.locationInWindow(), None);
    let b = content.bounds();
    let y_top = if content.isFlipped() { p.y } else { b.size.height - p.y };
    let s = window.backingScaleFactor();
    Some(((p.x * s) as f32, (y_top * s) as f32))
}

const KEY_SPACE: u16 = 49;
const WHEEL_LINE_UNITS: f64 = 100.0; // one wheel notch, matching Windows' normalized 120 -> 100

fn end_stroke(input: &mut MacInput, x: f32, y: f32, now: f64) {
    if input.drawing.take() == Some(false) {
        input.nav.push(NativeNavEvent::MouseDraw {
            phys_x: x,
            phys_y: y,
            phase: 3,
            shift_held: false,
            alt_held: false,
            timestamp_ms: now,
        });
    }
}

/// Handles one AppKit event; returns `true` when it was canvas navigation the webview must not see.
fn handle_event(ev: &NSEvent) -> bool {
    if !ENGINE_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let mut guard = INPUT.lock();
    let Some(input) = guard.as_mut() else { return false };
    let ty = ev.r#type();
    if ty == NSEventType::KeyDown || ty == NSEventType::KeyUp {
        if ev.keyCode() == KEY_SPACE {
            input.space_down = ty == NSEventType::KeyDown;
        }
        return false;
    }
    if ty == NSEventType::MouseExited {
        if input.hovering {
            input.hovering = false;
            input.nav.push(NativeNavEvent::HoverLeave);
        }
        return false;
    }
    let Some((x, y)) = event_phys(ev) else { return false };
    let now = ink_engine::clock::now_ms();
    let flags = ev.modifierFlags();
    let shift = flags.contains(NSEventModifierFlags::Shift);
    let alt = flags.contains(NSEventModifierFlags::Option);
    // The app labels Ctrl shortcuts as Cmd on macOS, so Cmd acts as Ctrl here too.
    let ctrl = flags.contains(NSEventModifierFlags::Command) || flags.contains(NSEventModifierFlags::Control);
    let is_pen = ty == NSEventType::TabletPoint || ev.subtype() == NSEventSubtype::TabletPoint;

    // --- Wheel zoom/scroll and trackpad pinch ---
    if ty == NSEventType::ScrollWheel || ty == NSEventType::Magnify {
        if !input.hit_test.try_should_capture_native_nav(x, y) {
            return false;
        }
        let (delta_x, delta_y, ctrl_held) = if ty == NSEventType::Magnify {
            // Inverts the engine's `exp(-delta * 0.0018)` so a pinch scales zoom by (1 + magnification).
            let m = ev.magnification().max(-0.9);
            (0.0, (-(1.0 + m).ln() / 0.0018) as f32, true)
        } else {
            if input.hit_test.try_wheel_mode() == WheelNavMode::BrushSize {
                return false; // React steps the brush size
            }
            let k = if ev.hasPreciseScrollingDeltas() { 1.0 } else { WHEEL_LINE_UNITS };
            (
                (-ev.scrollingDeltaX() * k) as f32,
                (-ev.scrollingDeltaY() * k) as f32,
                ctrl,
            )
        };
        end_stroke(input, x, y, now);
        input.nav.push(NativeNavEvent::Wheel {
            phys_x: x,
            phys_y: y,
            delta_x,
            delta_y,
            ctrl_held,
            shift_held: shift,
            timestamp_ms: now,
        });
        return true;
    }

    // --- Pan / Rotate / ZoomDrag gestures (middle drag, or modifier + left drag) ---
    let is_middle = matches!(
        ty,
        NSEventType::OtherMouseDown | NSEventType::OtherMouseDragged | NSEventType::OtherMouseUp
    );
    if is_middle && ev.buttonNumber() != 2 {
        return false;
    }
    if input.navigating {
        match ty {
            NSEventType::LeftMouseDragged | NSEventType::OtherMouseDragged => {
                input.nav.push(NativeNavEvent::GestureMove {
                    phys_x: x,
                    phys_y: y,
                    snap_15_deg: alt || ctrl,
                    timestamp_ms: now,
                });
                return true;
            }
            NSEventType::LeftMouseUp | NSEventType::OtherMouseUp => {
                input.navigating = false;
                input.nav.push(NativeNavEvent::GestureEnd { timestamp_ms: now });
                return true;
            }
            _ => {}
        }
    }
    let gesture_start = |input: &mut MacInput, gesture: NativeNavGesture| {
        end_stroke(input, x, y, now);
        input.navigating = true;
        input.hovering = false;
        input.nav.push(NativeNavEvent::GestureStart { gesture, phys_x: x, phys_y: y, timestamp_ms: now });
    };
    if ty == NSEventType::OtherMouseDown {
        let Some(base) = input.hit_test.try_modifier_keys().middle_click.to_nav_gesture() else {
            return false; // middle click remapped away from navigation
        };
        if !input.hit_test.try_should_capture_native_nav(x, y) {
            return false;
        }
        let gesture = if shift {
            NativeNavGesture::Rotate
        } else if ctrl {
            NativeNavGesture::ZoomDrag
        } else {
            base
        };
        gesture_start(input, gesture);
        return true;
    }
    if is_middle {
        return false;
    }

    let phase: u8 = match ty {
        NSEventType::LeftMouseDown => 1,
        NSEventType::LeftMouseDragged => 2,
        NSEventType::LeftMouseUp => 3,
        NSEventType::TabletPoint if input.drawing.is_some() => 2,
        _ => 0,
    };

    if phase == 1 {
        let kbd_action = if input.hit_test.try_text_input_focused() {
            ModifierAction::None
        } else {
            input
                .hit_test
                .try_modifier_keys()
                .resolve_keyboard_chord(input.space_down, ctrl, shift, alt)
        };
        if let Some(gesture) = kbd_action.to_nav_gesture() {
            if input.hit_test.try_should_capture_native_nav(x, y) {
                gesture_start(input, gesture);
                return true;
            }
        }
        if kbd_action.blocks_native_stroke() || !input.hit_test.try_should_capture_native_stroke(x, y) {
            return false;
        }
        input.drawing = Some(is_pen);
        input.hovering = false;
    } else if phase == 2 || phase == 3 {
        if input.drawing.is_none() {
            return false;
        }
    } else {
        let over = input.hit_test.try_is_unoccluded_canvas_point(x, y);
        if over {
            input.hovering = true;
            input.nav.push(NativeNavEvent::Hover { phys_x: x, phys_y: y, timestamp_ms: now });
        } else if input.hovering {
            input.hovering = false;
            input.nav.push(NativeNavEvent::HoverLeave);
        }
        return false;
    }

    if input.drawing == Some(true) {
        let tilt = ev.tilt(); // -1..1 per axis
        let mut buttons = crate::tablet_input::decode_webview_pen_buttons(phase, false);
        if shift {
            buttons |= 0x0100;
        }
        if alt {
            buttons |= 0x0200;
        }
        input.pen.push(NativeInputSample {
            phys_x: x,
            phys_y: y,
            pressure: if phase == 3 { 0.0 } else { ev.pressure().clamp(0.006, 1.0) },
            tilt_x: (tilt.x * 90.0) as f32,
            tilt_y: (tilt.y * 90.0) as f32,
            twist: 0.0,
            timestamp_ms: now,
            buttons,
            phase,
            backend: 2,
        });
    } else {
        input.nav.push(NativeNavEvent::MouseDraw {
            phys_x: x,
            phys_y: y,
            phase,
            shift_held: shift,
            alt_held: alt,
            timestamp_ms: now,
        });
    }
    if phase == 3 {
        input.drawing = None;
    }
    false
}

include!("native_engine_ops.rs");
