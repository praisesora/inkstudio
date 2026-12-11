//! Wave 2B verification suite covering:
//! 1. Bare Alt eyedropper suppression, remapped modifiers, stylus barrel button suppression &
//!    synchronous `TempEraser`, mouse Alt ruler override, and instant Pen -> Mouse handoff.
//! 2. Synchronous engine-thread stroke barrier (`barrier_flush_active_stroke`) before `undo` /
//!    `delete_layer` (both commit and cancel modes).
//! 3. Full DX12 device-lost recovery: re-uploads cached custom brush tips & paper textures and
//!    emits lossless `EngineEvent::DeviceRecovered`.
//! 4. Reliable lossless state events (`StrokeCommitted`) never drop under heavy telemetry floods.
//! 5. Wait-free double-buffered `SharedHitTest` multi-threaded stress test (0 false drops).
//! 6. 3-phase off-lock memory budget enforcement + single-file `FileScratchBackend` arena GC.
//! 7. Sparse full-feature `merge_down` & `merge_folder` on an 8192×8192 document (clipping,
//!    masks, layer color tint, adjustment layers, impasto heightfields + `impasto_light` + Undo).
//! 8. Streaming `.ink` save (`write_ink_document_to_file`), sparse `mask_tiles/`, stripped
//!    base64 thumbnails in `manifest.json`, atomic overwrite, and legacy dense `masks/` load compat.
//! 9. Native Symmetry Rulers (`Vertical`, `Quadrant`, `Radial(6)`) + Pull-String tether &
//!    `CursorProOptions` plumbing on headless DX12.

use crate::brush::{BrushTextureKind, NativeBrushConfig};
use crate::clock;
use crate::document::{
    CanvasColorMode, CanvasDimensions, Document, DocumentManager, ImpastoLayerLight, LayerNode,
    LayerNodeMeta, LayerType,
};
use crate::engine::{EngineConfig, EngineHandle};
use crate::hit_test::SharedHitTest;
use crate::io::{parse_ink_document, write_ink_document_to_file};
use crate::memory::{
    FileScratchBackend, MemoryBudgetConfig, ScratchBackend, TieredMemoryManager,
};
use crate::ring::InputProducers;
use crate::stroke::{StabilizerMode, StraightRulerConfig, SymmetryMode, SymmetryRulerConfig};
use crate::tiles::{
    RectI32, TileCoord, TileData, TileFormat, TileKind, BYTES_32BIT, BYTES_R16F, TILE_PIXELS,
};
use crate::types::{
    CameraState, CursorProConfig, EngineCommand, EngineEvent, InteractionPolicy, ModifierAction,
    ModifierKeyBindings, NativeInputSample, NativeNavEvent, NativeToolKind, SurfaceTarget, UiRect,
    ViewportRect,
};
use half::f16;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn spawn_test_engine(doc_w: u32, doc_h: u32) -> Option<(EngineHandle, InputProducers)> {
    let pair = match EngineHandle::spawn(
        SurfaceTarget::Headless {
            width: doc_w,
            height: doc_h,
        },
        EngineConfig {
            doc_width: doc_w,
            doc_height: doc_h,
            ..Default::default()
        },
    ) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("Skipping headless DX12 test (no adapter): {err}");
            return None;
        }
    };

    let (handle, _producers) = &pair;
    {
        let docs = handle.documents();
        let mut mgr = docs.write();
        mgr.create_document(
            "wave2b-doc",
            "Wave 2B Test Doc",
            CanvasDimensions {
                width: doc_w,
                height: doc_h,
                dpi: 300,
            },
            CanvasColorMode::Color,
            "#ffffff",
            60.0,
        );
    }
    handle.send_command(EngineCommand::SyncActiveDocument);
    handle.send_command(EngineCommand::SetVisible(true));
    handle.send_command(EngineCommand::SetViewport(ViewportRect {
        x_px: 0,
        y_px: 0,
        width_px: doc_w,
        height_px: doc_h,
        dpr: 1.0,
    }));
    handle.send_command(EngineCommand::SetCamera(CameraState {
        pan_x: doc_w as f32 * 0.5,
        pan_y: doc_h as f32 * 0.5,
        zoom: 1.0,
        rotation: 0.0,
        flip_x: false,
        flip_y: false,
    }));
    handle.send_command(EngineCommand::SetFullBrushConfig(Box::new(
        NativeBrushConfig {
            fg_color: [0.95, 0.1, 0.1],
            size: 24.0,
            hardness: 1.0,
            spacing: 0.15,
            stabilization: 0.0,
            smoothing: false,
            post_correction: 0,
            ..Default::default()
        },
    )));
    std::thread::sleep(Duration::from_millis(60));
    Some(pair)
}

fn wait_for_stroke_commit(handle: &EngineHandle, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for ev in handle.events().try_iter() {
            if matches!(ev, EngineEvent::StrokeCommitted { .. }) {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    false
}

fn read_active_layer_pixel(handle: &EngineHandle, x: i32, y: i32) -> [u8; 4] {
    let docs = handle.documents();
    let mgr = docs.read();
    let doc = mgr.active_document().expect("active doc");
    let layer = doc.active_layer().expect("active layer");
    let rgba = layer
        .grid
        .read_rgba8_rect(RectI32::new(x, y, 1, 1), false, None)
        .expect("read_rgba8_rect");
    [rgba[0], rgba[1], rgba[2], rgba[3]]
}

#[test]
fn test_wave2b_bare_alt_suppresses_stylus_and_remapped_modifiers_work() {
    let _guard = crate::lock_dx12_test();
    let Some((handle, mut producers)) = spawn_test_engine(512, 512) else {
        return;
    };

    // 1. Bare Alt (0x0200) with default policy (alt = Eyedropper) MUST suppress stylus painting
    let t0 = clock::now_ms();
    for (i, phase) in [(0, 1u8), (1, 2), (2, 2), (3, 3)] {
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 120.0 + i as f32 * 10.0,
            phys_y: 120.0,
            pressure: if phase == 3 { 0.0 } else { 0.85 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t0 + i as f64 * 4.0,
            buttons: if phase == 3 { 0x0200 } else { 1 | 0x0200 },
            phase,
            backend: 1,
        }));
    }
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !wait_for_stroke_commit(&handle, Duration::from_millis(40)),
        "Bare Alt stylus touch with Eyedropper policy must NEVER commit a stroke"
    );
    assert_eq!(
        read_active_layer_pixel(&handle, 130, 120)[3],
        0,
        "Bare Alt must leave zero stray dot on canvas"
    );

    // 2. Stylus barrel button (buttons & 2) with default RightClick policy MUST NOT paint
    let t1 = t0 + 40.0;
    for (i, phase) in [(0, 1u8), (1, 2), (2, 3)] {
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 120.0 + i as f32 * 10.0,
            phys_y: 180.0,
            pressure: if phase == 3 { 0.0 } else { 0.85 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t1 + i as f64 * 4.0,
            buttons: if phase == 3 { 2 } else { 1 | 2 },
            phase,
            backend: 1,
        }));
    }
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        read_active_layer_pixel(&handle, 125, 180)[3],
        0,
        "Stylus barrel button with RightClick policy must never paint"
    );

    // 3. Paint a normal red stroke across y = 260
    let t2 = t1 + 40.0;
    for i in 0..=8 {
        let phase = if i == 0 {
            1
        } else if i == 8 {
            3
        } else {
            2
        };
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 100.0 + i as f32 * 20.0,
            phys_y: 260.0,
            pressure: if phase == 3 { 0.0 } else { 0.9 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t2 + i as f64 * 4.0,
            buttons: if phase == 3 { 0 } else { 1 },
            phase,
            backend: 1,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "Normal stylus stroke must commit"
    );
    assert!(
        read_active_layer_pixel(&handle, 180, 260)[3] > 200,
        "Normal stroke must deposit opaque pigment at (180, 260)"
    );

    // 4. Remap stylus barrel button 1 -> TempEraser and erase right across (180, 260) synchronously!
    let mut eraser_policy = InteractionPolicy::default();
    eraser_policy.modifier_keys.stylus_button1 = ModifierAction::TempEraser;
    handle.send_command(EngineCommand::SetInteractionPolicy(eraser_policy));
    std::thread::sleep(Duration::from_millis(40));

    let t3 = t2 + 80.0;
    for i in 0..=6 {
        let phase = if i == 0 {
            1
        } else if i == 6 {
            3
        } else {
            2
        };
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 180.0,
            phys_y: 220.0 + i as f32 * 15.0,
            pressure: if phase == 3 { 0.0 } else { 1.0 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t3 + i as f64 * 4.0,
            buttons: if phase == 3 { 2 } else { 1 | 2 },
            phase,
            backend: 1,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "TempEraser barrel stroke must commit"
    );
    assert!(
        read_active_layer_pixel(&handle, 180, 260)[3] < 40,
        "Synchronous TempEraser via barrel button must erase painted pixels at (180, 260)"
    );

    // 4b. Unmapped barrel button (ModifierAction::None) MUST NOT block normal painting!
    let mut unbound_barrel_policy = InteractionPolicy::default();
    unbound_barrel_policy.modifier_keys.stylus_button1 = ModifierAction::None;
    unbound_barrel_policy.modifier_keys.stylus_button2 = ModifierAction::None;
    handle.send_command(EngineCommand::SetInteractionPolicy(unbound_barrel_policy));
    std::thread::sleep(Duration::from_millis(40));

    let t3b = t3 + 80.0;
    for i in 0..=4 {
        let phase = if i == 0 {
            1
        } else if i == 4 {
            3
        } else {
            2
        };
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 240.0 + i as f32 * 10.0,
            phys_y: 180.0,
            pressure: if phase == 3 { 0.0 } else { 0.9 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t3b + i as f64 * 4.0,
            buttons: if phase == 3 { 4 } else { 1 | 4 },
            phase,
            backend: 1,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "Unbound barrel action (ModifierAction::None) must allow normal stroke commit"
    );
    assert!(
        read_active_layer_pixel(&handle, 260, 180)[3] > 200,
        "Unbound barrel action must deposit opaque pigment at (260, 180)"
    );

    // 5. Instant Pen -> Mouse handoff (5 ms after pen-up, well inside old 150ms lockout!)
    //    Also test MouseDraw with `alt_held: true` overriding an active StraightRuler when Alt
    //    is unbound from Eyedropper (`ModifierAction::None`).
    let mut alt_override_policy = InteractionPolicy::default();
    alt_override_policy.modifier_keys.alt = ModifierAction::None;
    handle.send_command(EngineCommand::SetInteractionPolicy(alt_override_policy));
    handle.send_command(EngineCommand::SetRulers {
        straight: Some(StraightRulerConfig {
            enabled: true,
            visible: true,
            x: 256.0,
            y: 400.0,
            angle: 0.0, // horizontal line at y = 400
            length: 400.0,
            snap_enabled: true,
            locked: false,
        }),
        perspective: None,
    });
    std::thread::sleep(Duration::from_millis(40));

    let t_mouse = t3 + 29.0; // only 5 ms after last stylus sample (t3 + 24.0)
    for i in 0..=6 {
        let phase = if i == 0 {
            1
        } else if i == 6 {
            3
        } else {
            2
        };
        assert!(producers.nav.push(NativeNavEvent::MouseDraw {
            phys_x: 320.0 + i as f32 * 10.0,
            phys_y: 340.0 + i as f32 * 10.0, // diagonal AWAY from y=400 straight ruler!
            phase,
            shift_held: false,
            alt_held: true, // Alt overrides ruler -> paints at (350, 370), NOT snapped to y=400!
            timestamp_ms: t_mouse + i as f64 * 8.0,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "Mouse stroke 5ms after stylus lift must commit immediately without 150ms lockout"
    );
    assert!(
        read_active_layer_pixel(&handle, 350, 370)[3] > 180,
        "MouseDraw alt_held=true must bypass StraightRuler snap and paint at (350, 370)"
    );

    handle.shutdown();
}

#[test]
fn test_wave2b_stroke_barrier_flushes_active_stroke_before_undo_and_delete() {
    let _guard = crate::lock_dx12_test();
    let Some((handle, mut producers)) = spawn_test_engine(512, 512) else {
        return;
    };

    // Start a stylus stroke WITHOUT sending phase == 3 (simulates mid-stroke Ctrl+Z!)
    let t0 = clock::now_ms();
    assert!(producers.wintab.push(NativeInputSample {
        phys_x: 160.0,
        phys_y: 256.0,
        pressure: 0.9,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        timestamp_ms: t0,
        buttons: 1,
        phase: 1,
        backend: 1,
    }));
    for step in 1..=6 {
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 160.0 + step as f32 * 25.0,
            phys_y: 256.0,
            pressure: 0.9,
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t0 + step as f64 * 4.0,
            buttons: 1,
            phase: 2,
            backend: 1,
        }));
    }

    // Wait until engine loop reports stroke is actively in flight
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !handle.is_stroke_active() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(handle.is_stroke_active(), "Stroke must be active in flight");

    // 1. Synchronous commit barrier before Undo
    handle.barrier_flush_active_stroke(true);
    assert!(
        !handle.is_stroke_active(),
        "Stroke must no longer be active after barrier_flush_active_stroke(true)"
    );
    assert!(
        read_active_layer_pixel(&handle, 235, 256)[3] > 180,
        "Commit barrier must flush in-flight pixels to CPU tiles before returning"
    );

    // Undo immediately after barrier -> restores completely clean canvas with zero corruption
    {
        let docs = handle.documents();
        let mut mgr = docs.write();
        let doc = mgr.active_document_mut().unwrap();
        let change = doc.undo();
        assert!(
            !change.changed_layer_ids.is_empty(),
            "Committed stroke must be undoable"
        );
    }
    assert_eq!(
        read_active_layer_pixel(&handle, 235, 256)[3],
        0,
        "Undo after stroke barrier must cleanly restore blank canvas"
    );

    // 2. Synchronous cancel barrier (commit = false) discards in-flight stroke cleanly
    let t1 = t0 + 100.0;
    assert!(producers.wintab.push(NativeInputSample {
        phys_x: 200.0,
        phys_y: 120.0,
        pressure: 0.9,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        timestamp_ms: t1,
        buttons: 1,
        phase: 1,
        backend: 1,
    }));
    assert!(producers.wintab.push(NativeInputSample {
        phys_x: 280.0,
        phys_y: 120.0,
        pressure: 0.9,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        timestamp_ms: t1 + 4.0,
        buttons: 1,
        phase: 2,
        backend: 1,
    }));
    let deadline2 = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline2 && !handle.is_stroke_active() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(handle.is_stroke_active());

    handle.barrier_flush_active_stroke(false);
    assert!(!handle.is_stroke_active());
    assert_eq!(
        read_active_layer_pixel(&handle, 240, 120)[3],
        0,
        "Cancel barrier must discard in-flight stroke without committing pixels"
    );

    handle.shutdown();
}

#[test]
fn test_wave2b_device_lost_recovery_reuploads_custom_tip_and_emits_event() {
    let _guard = crate::lock_dx12_test();
    let Some((handle, mut producers)) = spawn_test_engine(512, 512) else {
        return;
    };

    // Upload a custom opaque 32x32 square tip texture + a 32x32 paper texture
    let tip_rgba = vec![255u8; 32 * 32 * 4];
    let paper_rgba = vec![200u8; 32 * 32 * 4];
    handle.send_command(EngineCommand::UploadBrushTexture {
        hash: "wave2b-custom-tip".to_string(),
        kind: BrushTextureKind::Tip,
        is_png: false,
        width: 32,
        height: 32,
        data: tip_rgba,
    });
    handle.send_command(EngineCommand::UploadBrushTexture {
        hash: "wave2b-custom-paper".to_string(),
        kind: BrushTextureKind::Paper,
        is_png: false,
        width: 32,
        height: 32,
        data: paper_rgba,
    });
    handle.send_command(EngineCommand::SetCursorProOptions(
        CursorProConfig {
            show_center_dot: true,
            show_crosshair: true,
            show_direction_tick: Some(true),
            center_dot_min_radius_css: 4.0,
        }
        .into(),
    ));
    handle.send_command(EngineCommand::SetFullBrushConfig(Box::new(
        NativeBrushConfig {
            fg_color: [0.1, 0.2, 0.95],
            size: 32.0,
            hardness: 1.0,
            spacing: 0.2,
            tip_key: Some("wave2b-custom-tip".to_string()),
            paper_texture_key: Some("wave2b-custom-paper".to_string()),
            grain: 0.25,
            stabilization: 0.0,
            smoothing: false,
            post_correction: 0,
            ..Default::default()
        },
    )));
    std::thread::sleep(Duration::from_millis(80));

    // Drain prior events, then trigger synthetic DX12 device-lost recovery!
    for _ in handle.events().try_iter() {}
    handle.simulate_device_lost_for_test();
    handle.send_command(EngineCommand::NotifySurfaceInvalidated);

    let mut saw_recovered = false;
    // Recreating a full DX12 GpuRenderer (compiling all WGSL pipelines in debug mode) can take 8-15s.
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && !saw_recovered {
        for ev in handle.events().try_iter() {
            if matches!(ev, EngineEvent::DeviceRecovered) {
                saw_recovered = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        saw_recovered,
        "Engine must emit lossless EngineEvent::DeviceRecovered after GPU recovery"
    );
    assert!(
        handle.diagnostics().device_lost_recoveries >= 1,
        "diagnostics.device_lost_recoveries must increment on recovery"
    );

    // Paint a stroke AFTER device-lost recovery using the custom uploaded tip without re-uploading from caller!
    let t = clock::now_ms();
    for i in 0..=6 {
        let phase = if i == 0 {
            1
        } else if i == 6 {
            3
        } else {
            2
        };
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 160.0 + i as f32 * 25.0,
            phys_y: 256.0,
            pressure: if phase == 3 { 0.0 } else { 0.9 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t + i as f64 * 4.0,
            buttons: if phase == 3 { 0 } else { 1 },
            phase,
            backend: 1,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "Stroke using cached custom tip must commit cleanly after device-lost recovery"
    );
    let px = read_active_layer_pixel(&handle, 235, 256);
    assert!(
        px[3] > 180 && px[2] > 150,
        "Custom tip must render blue pigment after device recovery, got {:?}",
        px
    );

    handle.shutdown();
}

/// wgpu-core `unwrap()`s internal HAL errors (e.g. `PendingWrites::activate` on a removed D3D12
/// device), so a WARP/driver device removal can arrive as a panic. The engine must rebuild the
/// device and keep running instead of letting the render thread die (permanent black canvas).
#[test]
fn test_wave2b_render_loop_panic_recovers_instead_of_killing_engine() {
    let _guard = crate::lock_dx12_test();
    let Some((handle, _producers)) = spawn_test_engine(256, 256) else {
        return;
    };
    for _ in handle.events().try_iter() {}

    handle.simulate_render_loop_panic_for_test();

    let mut saw_recovered = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && !saw_recovered {
        saw_recovered = handle
            .events()
            .try_iter()
            .any(|ev| matches!(ev, EngineEvent::DeviceRecovered));
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(saw_recovered, "Render-loop panic must trigger device recovery");
    assert!(handle.is_running(), "Engine thread must survive a render-loop panic");
    let diag = handle.diagnostics();
    assert!(diag.device_lost_recoveries >= 1);
    assert!(
        diag.last_device_lost_reason.contains("simulated wgpu-core panic"),
        "Recovery reason must record the panic, got '{}'",
        diag.last_device_lost_reason
    );

    handle.shutdown();
}

#[test]
fn test_wave2b_reliable_events_never_drop_under_telemetry_flood() {
    let _guard = crate::lock_dx12_test();
    let Some((handle, mut producers)) = spawn_test_engine(512, 512) else {
        return;
    };

    // Drain startup events
    for _ in handle.events().try_iter() {}

    // Flood 200 camera updates (emitting throttled CameraChanged events) without draining receiver
    let t0 = clock::now_ms();
    for i in 0..200 {
        let _ = producers.nav.push(NativeNavEvent::Wheel {
            phys_x: 256.0,
            phys_y: 256.0,
            delta_x: 0.0,
            delta_y: if i % 2 == 0 { 0.1 } else { -0.1 },
            ctrl_held: true,
            shift_held: false,
            timestamp_ms: t0 + i as f64 * 1.0,
        });
    }
    // Wait briefly so engine processes the telemetry burst while queue is un-drained
    std::thread::sleep(Duration::from_millis(80));

    // Now paint & commit a stroke while queue is saturated with telemetry!
    let t1 = t0 + 300.0;
    for i in 0..=4 {
        let phase = if i == 0 {
            1
        } else if i == 4 {
            3
        } else {
            2
        };
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 200.0 + i as f32 * 20.0,
            phys_y: 256.0,
            pressure: if phase == 3 { 0.0 } else { 0.9 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t1 + i as f64 * 4.0,
            buttons: if phase == 3 { 0 } else { 1 },
            phase,
            backend: 1,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "Reliable StrokeCommitted event MUST NEVER be dropped even under heavy telemetry flood"
    );

    handle.shutdown();
}

#[test]
fn test_wave2b_lock_free_hit_test_zero_false_drops_under_concurrent_writes() {
    let ht = SharedHitTest::new();
    ht.set_visible(true);
    ht.set_viewport(ViewportRect {
        x_px: 100,
        y_px: 50,
        width_px: 1000,
        height_px: 800,
        dpr: 1.0,
    });
    ht.set_policy(InteractionPolicy {
        active_tool: NativeToolKind::Brush,
        native_stroke_enabled: true,
        ..Default::default()
    });
    ht.set_occluded_rects(vec![UiRect {
        x: 105.0,
        y: 60.0,
        width: 50.0,
        height: 200.0,
    }]);

    let done = Arc::new(AtomicBool::new(false));
    let live_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut readers = Vec::new();
    for _ in 0..4 {
        let ht_r = ht.clone();
        let done_r = Arc::clone(&done);
        let live_reads_r = Arc::clone(&live_reads);
        readers.push(std::thread::spawn(move || {
            let mut reads = 0usize;
            while !done_r.load(Ordering::Relaxed) {
                // Point (600, 400) is always strictly inside canvas and never occluded
                assert!(
                    ht_r.try_should_capture_native_stroke(600.0, 400.0),
                    "Lock-free SharedHitTest must NEVER falsely drop a stroke start under concurrent writes"
                );
                // Point (120, 120) is always covered by the occluder
                assert!(!ht_r.try_should_capture_native_stroke(120.0, 120.0));
                reads += 1;
                live_reads_r.fetch_add(1, Ordering::Relaxed);
            }
            reads
        }));
    }

    // Mutate occluded_rects & policy thousands of times concurrently. On a busy machine (CI runs
    // test binaries side by side on few cores) the 4 000 writes can finish before the readers are
    // even scheduled, so keep writing until the readers have overlapped them (10 s cap).
    let write_start = std::time::Instant::now();
    let mut i = 0u32;
    while i < 4_000
        || (live_reads.load(Ordering::Relaxed) <= 1000
            && write_start.elapsed() < Duration::from_secs(10))
    {
        i += 1;
        ht.set_occluded_rects(vec![UiRect {
            x: 105.0,
            y: 60.0,
            width: 50.0 + (i % 10) as f32,
            height: 200.0,
        }]);
        if i % 4 == 0 {
            let kb = ModifierKeyBindings {
                alt: if i % 8 == 0 {
                    ModifierAction::Eyedropper
                } else {
                    ModifierAction::TempEraser
                },
                ..Default::default()
            };
            ht.set_policy(InteractionPolicy {
                active_tool: NativeToolKind::Brush,
                native_stroke_enabled: true,
                modifier_keys: kb,
                ..Default::default()
            });
        }
    }
    done.store(true, Ordering::Release);
    let total_reads: usize = readers.into_iter().map(|h| h.join().unwrap()).sum();
    assert!(total_reads > 1000, "expected heavy concurrent read coverage");
}

#[test]
fn test_wave2b_off_lock_memory_budget_demotion_and_single_file_arena_gc() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "inkstudio_wave2b_arena_{}_{}",
        std::process::id(),
        clock::now_ms() as u64
    ));
    let scratch = Arc::new(FileScratchBackend::new(tmp_dir.clone(), true));
    let mut mgr = DocumentManager::new(
        MemoryBudgetConfig {
            ram_budget_bytes: 64 * 1024, // Very tight 64 KB budget to force L2 + L3 demotions
            vram_budget_bytes: 64 * 1024 * 1024,
            max_history_steps: 20,
            offload_inactive_tabs: true,
        },
        scratch.clone(),
    );

    let doc_id = "arena-doc";
    mgr.create_document(
        doc_id,
        "Arena Test",
        CanvasDimensions {
            width: 1024,
            height: 1024,
            dpi: 300,
        },
        CanvasColorMode::Color,
        "#00000000",
        60.0,
    );
    let layer_id = mgr.active_document().unwrap().layers[0].meta.id.clone();

    // Populate 4 non-uniform raster tiles (each 256 KB raw -> 1 MB total, well over 64 KB budget)
    let mut expected_tiles = Vec::new();
    {
        let doc = mgr.active_document_mut().unwrap();
        let layer = doc.layer_mut(&layer_id).unwrap();
        for tx in 0..4 {
            let mut raw = vec![0u8; BYTES_32BIT];
            for (i, b) in raw.iter_mut().enumerate() {
                *b = ((i * 13 + tx as usize * 37) & 0xFF) as u8;
            }
            expected_tiles.push((TileCoord::new(tx, 0), raw.clone()));
            layer.grid.set_tile(
                TileCoord::new(tx, 0),
                Arc::new(TileData::from_raw(
                    TileFormat::Color32Bit,
                    TileKind::Raster,
                    raw,
                )),
            );
        }
    }

    // Phase 1: plan demotions (quick read lock)
    let plan = mgr
        .plan_memory_budget_demotions()
        .expect("Tight RAM budget must produce off-lock demotion candidates");

    // Mutate tile (0, 0) between Plan and Apply to prove version-checked swap never clobbers edits!
    let modified_raw = vec![42u8; BYTES_32BIT];
    {
        let doc = mgr.active_document_mut().unwrap();
        let layer = doc.layer_mut(&layer_id).unwrap();
        layer.grid.set_tile(
            TileCoord::new(0, 0),
            Arc::new(TileData::from_raw(
                TileFormat::Color32Bit,
                TileKind::Raster,
                modified_raw.clone(),
            )),
        );
    }

    // Phase 2: execute LZ4 / disk writes OFF-LOCK
    let executed = TieredMemoryManager::execute_demotion_plan(plan)
        .expect("execute_demotion_plan failed");

    // Phase 3: apply unchanged versions under brief write lock
    let (lz4_count, disk_count, _freed) = mgr.apply_executed_demotions(executed);
    assert!(
        lz4_count + disk_count >= 2,
        "Unchanged tiles must be demoted cleanly, got lz4={lz4_count} disk={disk_count}"
    );

    // Verify modified tile (0, 0) preserved its newer bytes untouched AND demoted tiles read back losslessly!
    {
        let doc = mgr.active_document().unwrap();
        let layer = doc.layer(&layer_id).unwrap();
        let read0 = layer
            .grid
            .get_tile(TileCoord::new(0, 0))
            .unwrap()
            .materialize_raw(Some(scratch.as_ref()))
            .unwrap();
        assert_eq!(
            read0, modified_raw,
            "Tile mutated during off-lock compression must NEVER be overwritten by stale demotion"
        );
        for (coord, expected) in &expected_tiles[1..] {
            let actual = layer
                .grid
                .get_tile(*coord)
                .unwrap()
                .materialize_raw(Some(scratch.as_ref()))
                .unwrap();
            assert_eq!(
                &actual, expected,
                "Demoted tile {:?} must materialize identically",
                coord
            );
        }
    }

    // Verify FileScratchBackend uses a SINGLE `arena.bin` per session (zero per-version file leaks!)
    let session_dir = tmp_dir.join(doc_id);
    if session_dir.exists() {
        let file_names: Vec<String> = std::fs::read_dir(&session_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            file_names.len() <= 1 && file_names.iter().all(|n| n == "arena.bin"),
            "Scratch disk must store all versioned tiles in ONE arena.bin (zero per-version file leaks), got {:?}",
            file_names
        );
    }

    // Clean up temp dir
    let _ = scratch.clear_session(doc_id);
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_wave2b_sparse_merge_down_and_merge_folder_preserve_all_features() {
    // Use an 8192x8192 document (256 MB if dense RGBA8!) to prove merges stay 100% sparse!
    let dims = CanvasDimensions {
        width: 8192,
        height: 8192,
        dpi: 300,
    };

    // --- Part A: Sparse merge_down with clipping mask + layer tint + mask + impasto heightfield ---
    let mut base_node = LayerNode::new(
        LayerNodeMeta::new_raster("base", "Base"),
        TileFormat::Color32Bit,
    );
    // Paint opaque dark gray square at (10..50, 10..50) on base layer
    let base_rect = RectI32::new(10, 10, 40, 40);
    let mut base_px = vec![0u8; 40 * 40 * 4];
    for p in base_px.as_chunks_mut::<4>().0 {
        *p = [60, 60, 60, 255];
    }
    base_node
        .grid
        .write_rgba8_rect(&base_px, base_rect, 128, None)
        .unwrap();

    let mut top_meta = LayerNodeMeta::new_raster("top", "Top Clipped Impasto");
    top_meta.clipped = Some(true);
    top_meta.layer_color_enabled = Some(true);
    top_meta.layer_color = Some("#00ff00".to_string()); // black -> green tint
    top_meta.layer_sub_color = Some("#00ff00".to_string());
    top_meta.has_mask = true;
    top_meta.mask_enabled = Some(true);
    top_meta.impasto_light = Some(ImpastoLayerLight {
        enabled: true,
        depth: 0.9,
        gloss: 0.6,
        ..Default::default()
    });
    let mut top_node = LayerNode::new(top_meta, TileFormat::Color32Bit);
    // Paint black rectangle covering (0..80, 0..80) — overlaps base (10..50) AND extends outside (50..80)!
    let top_rect = RectI32::new(0, 0, 80, 80);
    let mut top_px = vec![0u8; 80 * 80 * 4];
    for p in top_px.as_chunks_mut::<4>().0 {
        *p = [0, 0, 0, 255];
    }
    top_node
        .grid
        .write_rgba8_rect(&top_px, top_rect, 128, None)
        .unwrap();
    // Layer mask hides left half (x < 30), reveals right half (x >= 30)
    top_node.grid.init_mask(255);
    top_node
        .grid
        .write_mask8_rect(&vec![0u8; 30 * 80], RectI32::new(0, 0, 30, 80), None)
        .unwrap();
    // Impasto R16Float height = 0.75 on tile (0, 0)
    let mut imp_raw = vec![0u8; BYTES_R16F];
    let h_bits = f16::from_f32(0.75).to_le_bytes();
    for i in 0..TILE_PIXELS {
        imp_raw[i * 2] = h_bits[0];
        imp_raw[i * 2 + 1] = h_bits[1];
    }
    top_node.grid.set_impasto_tile(
        TileCoord::new(0, 0),
        Arc::new(TileData::from_raw(
            TileFormat::Height16Float,
            TileKind::ImpastoHeight,
            imp_raw,
        )),
    );

    let mut doc = Document::from_layers(
        "sparse-merge-doc",
        "Sparse Merge",
        dims,
        CanvasColorMode::Color,
        vec![top_node, base_node], // top-to-bottom order
        Some("top".to_string()),
        20,
    );

    let (dst_id, _src_id) = doc.merge_down("top", None).expect("merge_down failed");
    assert_eq!(dst_id, "base");
    assert_eq!(doc.layers.len(), 1);
    let merged = doc.layer("base").unwrap();

    // 1. Inside base AND unmasked (40, 25): tinted green from layer_color_enabled!
    let px_in = merged
        .grid
        .read_rgba8_rect(RectI32::new(40, 25, 1, 1), false, None)
        .unwrap();
    assert!(
        px_in[1] > 240 && px_in[0] < 15 && px_in[3] == 255,
        "Expected tinted green inside base & mask, got {:?}",
        px_in
    );
    // 2. Inside base BUT masked out (15, 25): original base gray [60, 60, 60, 255]!
    let px_masked = merged
        .grid
        .read_rgba8_rect(RectI32::new(15, 25, 1, 1), false, None)
        .unwrap();
    assert_eq!(
        px_masked,
        vec![60, 60, 60, 255],
        "Masked-out region must remain original base color"
    );
    // 3. Outside base (65, 25): clipped to 0 alpha!
    let px_out = merged
        .grid
        .read_rgba8_rect(RectI32::new(65, 25, 1, 1), false, None)
        .unwrap();
    assert_eq!(
        px_out[3], 0,
        "Clipped top layer must NOT bleed outside base alpha at (65, 25)"
    );
    // 4. Impasto heightfield & impasto_light carried onto merged layer (and masked out where mask=0!)
    assert!(
        merged.meta.impasto_light.is_some(),
        "impasto_light must carry over on merge_down"
    );
    let imp_tile = merged
        .grid
        .get_impasto_tile(TileCoord::new(0, 0))
        .expect("merged impasto tile must exist")
        .materialize_raw(None)
        .unwrap();
    let idx_in = (25 * 256 + 40) * 2;
    let h_in = f16::from_le_bytes([imp_tile[idx_in], imp_tile[idx_in + 1]]).to_f32();
    assert!(
        (h_in - 0.75).abs() < 0.02,
        "Expected impasto height ~0.75 at (40,25), got {h_in}"
    );
    let idx_out = (25 * 256 + 65) * 2;
    let h_out = f16::from_le_bytes([imp_tile[idx_out], imp_tile[idx_out + 1]]).to_f32();
    assert!(
        h_out < 0.01,
        "Clipped-out region must have 0 impasto height, got {h_out}"
    );
    // 5. Undo restores BOTH layers and clears destination impasto heightfield cleanly!
    let undo_merge = doc.undo();
    assert!(undo_merge.layers_changed);
    assert_eq!(doc.layers.len(), 2);
    assert!(
        doc.layer("base").unwrap().grid.impasto_tiles.is_empty(),
        "Undo must restore base layer's empty impasto_tiles"
    );

    // --- Part B: Sparse merge_folder with Adjustment Layer (Levels invert/boost) + Clipped Child ---
    let folder_meta = LayerNodeMeta::new_folder("folder-1", "Character Folder");
    let mut adj_meta = LayerNodeMeta::new_raster("adj-1", "Curves Invert");
    adj_meta.layer_type = LayerType::Adjustment;
    adj_meta.parent_id = Some("folder-1".to_string());
    adj_meta.adjustment_data = Some(serde_json::json!({
        "type": "curves",
        "curves": {
            "rgb": [[0, 255], [255, 0]]
        }
    }));

    let mut fbase_meta = LayerNodeMeta::new_raster("fbase", "Folder Base");
    fbase_meta.parent_id = Some("folder-1".to_string());
    let mut fbase = LayerNode::new(fbase_meta, TileFormat::Color32Bit);
    // Paint red [240, 20, 10, 255] at tile (20, 20) (far corner of 8192x8192!)
    let far_rect = RectI32::new(20 * 256 + 10, 20 * 256 + 10, 16, 16);
    let mut red_px = vec![0u8; 16 * 16 * 4];
    for p in red_px.as_chunks_mut::<4>().0 {
        *p = [240, 20, 10, 255];
    }
    fbase.grid.write_rgba8_rect(&red_px, far_rect, 128, None).unwrap();

    let mut fdoc = Document::from_layers(
        "sparse-folder-doc",
        "Folder Merge",
        dims,
        CanvasColorMode::Color,
        vec![
            LayerNode::new(folder_meta, TileFormat::Color32Bit),
            LayerNode::new(adj_meta, TileFormat::Color32Bit),
            fbase,
        ],
        Some("folder-1".to_string()),
        20,
    );

    let merged_meta = fdoc
        .merge_folder("folder-1", "merged-folder", None)
        .expect("merge_folder failed");
    assert_eq!(merged_meta.id, "merged-folder");
    assert_eq!(fdoc.layers.len(), 1);
    let mnode = fdoc.layer("merged-folder").unwrap();
    assert_eq!(
        mnode.grid.tiles.len(),
        1,
        "Sparse merge_folder on 8192x8192 canvas must only allocate populated tiles (1 tile, not 1024!)"
    );
    let inv_px = mnode
        .grid
        .read_rgba8_rect(
            RectI32::new(20 * 256 + 12, 20 * 256 + 12, 1, 1),
            false,
            None,
        )
        .unwrap();
    // Inverted [240, 20, 10, 255] -> [15, 235, 245, 255]
    assert!(
        inv_px[0] <= 20 && inv_px[1] >= 230 && inv_px[2] >= 240 && inv_px[3] == 255,
        "Adjustment layer Curves invert must evaluate inside merge_folder, got {:?}",
        inv_px
    );
    let undo_folder = fdoc.undo();
    assert!(undo_folder.layers_changed);
    assert_eq!(fdoc.layers.len(), 3);
}

#[test]
fn test_wave2b_streaming_ink_save_sparse_masks_stripped_thumbs_and_legacy_compat() {
    let mut meta = LayerNodeMeta::new_raster("layer-1", "Hero Ink");
    meta.thumbnail_url = Some("data:image/png;base64,FAKE_BLOAT_THUMBNAIL_PAYLOAD".to_string());
    meta.mask_thumbnail_url = Some("data:image/png;base64,FAKE_BLOAT_MASK_THUMB".to_string());
    let mut node = LayerNode::new(meta, TileFormat::Color32Bit);

    // Paint raster pixels in tile (0, 0)
    let mut px = vec![0u8; 16 * 16 * 4];
    for p in px.as_chunks_mut::<4>().0 {
        *p = [30, 140, 220, 255];
    }
    node.grid
        .write_rgba8_rect(&px, RectI32::new(8, 8, 16, 16), 128, None)
        .unwrap();

    // Attach sparse mask with default_value = 0 (hide all) and paint ONE tile at (1, 0)
    node.grid.init_mask(0);
    node.meta.has_mask = true;
    node.grid
        .write_mask8_rect(&[180u8; 10 * 10], RectI32::new(260, 10, 10, 10), None)
        .unwrap();

    let doc = Document::from_layers(
        "stream-ink-doc",
        "Streaming Test",
        CanvasDimensions {
            width: 1024,
            height: 1024,
            dpi: 300,
        },
        CanvasColorMode::Color,
        vec![node],
        Some("layer-1".to_string()),
        20,
    );

    let tmp_path = std::env::temp_dir().join(format!(
        "inkstudio_wave2b_stream_{}_{}.ink",
        std::process::id(),
        clock::now_ms() as u64
    ));

    // Stream directly to disk twice (verifying both fresh write and Windows atomic overwrite!)
    let r1 = write_ink_document_to_file(&doc, &tmp_path, 1, None).expect("initial stream save");
    assert!(r1.bytes_written > 0);
    assert_eq!(r1.mask_count, 1);
    let r2 = write_ink_document_to_file(&doc, &tmp_path, 1, None).expect("atomic overwrite save");
    assert!(r2.bytes_written > 0);

    let raw_zip = std::fs::read(&tmp_path).expect("read streamed .ink file");
    let _ = std::fs::remove_file(&tmp_path);

    // Inspect ZIP filenames and manifest.json directly:
    let zip_ascii = String::from_utf8_lossy(&raw_zip);
    assert!(
        zip_ascii.contains("mask_tiles/layer-1/1_0.bin"),
        "Streamed .ink archive must store sparse mask tiles under mask_tiles/"
    );
    assert!(
        !zip_ascii.contains("masks/layer-1.bin"),
        "Streamed .ink archive must NOT write dense full-canvas masks/*.bin"
    );
    assert!(
        !zip_ascii.contains("FAKE_BLOAT_THUMBNAIL_PAYLOAD"),
        "manifest.json must strip base64 thumbnail_url bloat"
    );

    // Reload via parse_ink_document and verify pixel + sparse mask + regenerated thumbnails!
    let reloaded = parse_ink_document(&raw_zip, "reloaded", "Streaming Test", 20)
        .expect("parse_ink_document failed");
    assert_eq!(reloaded.layers.len(), 1);
    let rlayer = &reloaded.layers[0];
    assert_eq!(
        rlayer
            .grid
            .read_rgba8_rect(RectI32::new(12, 12, 1, 1), false, None)
            .unwrap(),
        vec![30, 140, 220, 255]
    );
    assert!(rlayer.grid.has_mask);
    assert_eq!(rlayer.grid.mask_default_value, 0);
    assert_eq!(
        rlayer
            .grid
            .read_mask8_rect(RectI32::new(265, 15, 1, 1), None)
            .unwrap(),
        vec![180]
    );
    assert_eq!(
        rlayer
            .grid
            .read_mask8_rect(RectI32::new(10, 10, 1, 1), None)
            .unwrap(),
        vec![0]
    );
    assert!(
        rlayer.meta.thumbnail_url.is_some() && rlayer.meta.mask_thumbnail_url.is_some(),
        "parse_ink_document must regenerate 64x64 layer & mask thumbnails on load"
    );

    // Verify backward compatibility with legacy dense `masks/{safeKey}.bin` archives!
    let legacy_zip = build_legacy_dense_mask_ink_zip(64, 64, 145);
    let legacy_doc = parse_ink_document(&legacy_zip, "legacy", "Legacy", 20)
        .expect("legacy dense mask .ink must still load cleanly");
    assert!(legacy_doc.layers[0].grid.has_mask);
    assert_eq!(
        legacy_doc.layers[0]
            .grid
            .read_mask8_rect(RectI32::new(10, 10, 1, 1), None)
            .unwrap(),
        vec![145]
    );
}

fn build_legacy_dense_mask_ink_zip(w: u32, h: u32, mask_val: u8) -> Vec<u8> {
    let manifest = serde_json::json!({
        "format": "ink-v2",
        "app": "Ink Studio",
        "version": "2.0",
        "tileSize": 256,
        "name": "Legacy Dense Mask",
        "dimensions": { "width": w, "height": h, "dpi": 300 },
        "colorMode": "color",
        "layers": [LayerNodeMeta::new_raster("L1", "Legacy Layer")],
        "layerFormats": { "L1": "color-32bit" },
        "layerTileKeys": { "L1": "L1" },
        "masksMeta": { "L1": { "width": w, "height": h, "format": "alpha-8bit" } }
    });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let mut mask_record = Vec::with_capacity(8 + (w * h) as usize);
    mask_record.extend_from_slice(&w.to_le_bytes());
    mask_record.extend_from_slice(&h.to_le_bytes());
    mask_record.resize(8 + (w * h) as usize, mask_val);

    // Build minimal stored ZIP archive containing manifest.json + legacy masks/L1.bin
    let entries = [
        ("manifest.json", manifest_bytes.as_slice()),
        ("masks/L1.bin", mask_record.as_slice()),
    ];
    let mut out = Vec::new();
    let mut cds = Vec::new();
    for (name, data) in entries {
        let off = out.len() as u32;
        let crc = crc32fast::hash(data);
        let len = data.len() as u32;
        let nlen = name.len() as u16;
        out.write_all(&0x0403_4B50u32.to_le_bytes()).unwrap();
        out.write_all(&20u16.to_le_bytes()).unwrap();
        out.write_all(&0x0800u16.to_le_bytes()).unwrap();
        out.write_all(&0u16.to_le_bytes()).unwrap();
        out.write_all(&0u32.to_le_bytes()).unwrap();
        out.write_all(&crc.to_le_bytes()).unwrap();
        out.write_all(&len.to_le_bytes()).unwrap();
        out.write_all(&len.to_le_bytes()).unwrap();
        out.write_all(&nlen.to_le_bytes()).unwrap();
        out.write_all(&0u16.to_le_bytes()).unwrap();
        out.write_all(name.as_bytes()).unwrap();
        out.write_all(data).unwrap();
        cds.push((off, crc, len, name));
    }
    let cd_off = out.len() as u32;
    for (off, crc, len, name) in &cds {
        let nlen = name.len() as u16;
        out.write_all(&0x0201_4B50u32.to_le_bytes()).unwrap();
        out.write_all(&20u16.to_le_bytes()).unwrap();
        out.write_all(&20u16.to_le_bytes()).unwrap();
        out.write_all(&0x0800u16.to_le_bytes()).unwrap();
        out.write_all(&0u16.to_le_bytes()).unwrap();
        out.write_all(&0u32.to_le_bytes()).unwrap();
        out.write_all(&crc.to_le_bytes()).unwrap();
        out.write_all(&len.to_le_bytes()).unwrap();
        out.write_all(&len.to_le_bytes()).unwrap();
        out.write_all(&nlen.to_le_bytes()).unwrap();
        out.write_all(&[0u8; 12]).unwrap();
        out.write_all(&off.to_le_bytes()).unwrap();
        out.write_all(name.as_bytes()).unwrap();
    }
    let cd_size = (out.len() as u32) - cd_off;
    let cnt = cds.len() as u16;
    out.write_all(&0x0605_4B50u32.to_le_bytes()).unwrap();
    out.write_all(&0u32.to_le_bytes()).unwrap();
    out.write_all(&cnt.to_le_bytes()).unwrap();
    out.write_all(&cnt.to_le_bytes()).unwrap();
    out.write_all(&cd_size.to_le_bytes()).unwrap();
    out.write_all(&cd_off.to_le_bytes()).unwrap();
    out.write_all(&0u16.to_le_bytes()).unwrap();
    out
}

#[test]
fn test_wave2b_native_symmetry_rulers_and_pull_string_tether_dx12() {
    let _guard = crate::lock_dx12_test();
    let Some((handle, mut producers)) = spawn_test_engine(512, 512) else {
        return;
    };

    // 1. Quadrant symmetry centered at (256, 256): paint ONE stroke in top-left quadrant (156, 156)
    handle.send_command(EngineCommand::SetSymmetryRuler(Some(SymmetryRulerConfig {
        enabled: true,
        visible: true,
        mode: SymmetryMode::Quadrant,
        center_x: 256.0,
        center_y: 256.0,
        angle_deg: 0.0,
        radial_count: 6,
    })));
    std::thread::sleep(Duration::from_millis(40));

    let t0 = clock::now_ms();
    for i in 0..=4 {
        let phase = if i == 0 {
            1
        } else if i == 4 {
            3
        } else {
            2
        };
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 150.0 + i as f32 * 3.0,
            phys_y: 156.0,
            pressure: if phase == 3 { 0.0 } else { 0.9 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t0 + i as f64 * 4.0,
            buttons: if phase == 3 { 0 } else { 1 },
            phase,
            backend: 1,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "Quadrant symmetry stroke must commit"
    );

    // Check all 4 symmetric quadrants around (256, 256): (156,156), (356,156), (156,356), (356,356)
    for (qx, qy) in [(156, 156), (356, 156), (156, 356), (356, 356)] {
        let px = read_active_layer_pixel(&handle, qx, qy);
        assert!(
            px[3] > 180,
            "Quadrant symmetry must deposit pigment at ({qx}, {qy}), got {:?}",
            px
        );
    }

    // 2. Radial(6) symmetry + Pull-String stabilizer mode + CursorProOptions end-to-end
    handle.send_command(EngineCommand::ClearCanvas);
    handle.send_command(EngineCommand::SetSymmetryRuler(Some(SymmetryRulerConfig {
        enabled: true,
        visible: true,
        mode: SymmetryMode::Radial,
        center_x: 256.0,
        center_y: 256.0,
        angle_deg: 0.0,
        radial_count: 6,
    })));
    handle.send_command(EngineCommand::SetStabilizerMode {
        mode: StabilizerMode::PullString,
        pull_string_radius_px: 18.0,
    });
    handle.send_command(EngineCommand::SetCursorProOptions(
        CursorProConfig::default().into(),
    ));
    std::thread::sleep(Duration::from_millis(50));

    // Paint along radial arm at (356, 256) (distance = 100 px at angle 0°); pull-string lags 18 px
    let t1 = t0 + 100.0;
    for i in 0..=8 {
        let phase = if i == 0 {
            1
        } else if i == 8 {
            3
        } else {
            2
        };
        assert!(producers.wintab.push(NativeInputSample {
            phys_x: 356.0 + i as f32 * 5.0,
            phys_y: 256.0,
            pressure: if phase == 3 { 0.0 } else { 0.9 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t1 + i as f64 * 4.0,
            buttons: if phase == 3 { 0 } else { 1 },
            phase,
            backend: 1,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "Radial(6) + PullString stroke must commit cleanly"
    );

    // Verify all 6 rotational arms received pigment. Sample mid-stroke (radius 110; pull-string
    // ends this short arm near radius 117): the default pressure brush starts with a pointed
    // tip, so the touchdown pixel itself is only partly covered.
    for k in 0..6 {
        let ang = (k as f32) * std::f32::consts::TAU / 6.0;
        let rx = (256.0 + 110.0 * ang.cos()).round() as i32;
        let ry = (256.0 + 110.0 * ang.sin()).round() as i32;
        let px = read_active_layer_pixel(&handle, rx, ry);
        assert!(
            px[3] > 150,
            "Radial(6) arm {k} at ({rx}, {ry}) must have symmetric paint, got {:?}",
            px
        );
    }

    let diag = handle.diagnostics();
    assert_eq!(
        diag.validation_error_count, 0,
        "DX12 GPU must report zero validation errors"
    );

    handle.shutdown();
}

#[test]
fn test_wave2b_clipped_merge_source_atop_preserves_semitransparent_alpha_and_pure_color() {
    let dims = CanvasDimensions {
        width: 512,
        height: 512,
        dpi: 300,
    };

    // --- Part A: merge_down with semi-transparent base (alpha = 128) + opaque clipped red ---
    let mut base = LayerNode::new(
        LayerNodeMeta::new_raster("base", "Semi-Transparent Base"),
        TileFormat::Color32Bit,
    );
    let mut base_px = vec![0u8; 32 * 32 * 4];
    for p in base_px.as_chunks_mut::<4>().0 {
        *p = [60, 60, 60, 128];
    }
    base.grid
        .write_rgba8_rect(&base_px, RectI32::new(16, 16, 32, 32), 128, None)
        .unwrap();

    let mut clip_meta = LayerNodeMeta::new_raster("clip", "Opaque Clipped Red");
    clip_meta.clipped = Some(true);
    let mut clip = LayerNode::new(clip_meta, TileFormat::Color32Bit);
    let mut clip_px = vec![0u8; 64 * 64 * 4];
    for p in clip_px.as_chunks_mut::<4>().0 {
        *p = [255, 0, 0, 255];
    }
    clip.grid
        .write_rgba8_rect(&clip_px, RectI32::new(0, 0, 64, 64), 128, None)
        .unwrap();

    let mut doc = Document::from_layers(
        "atop-merge-down",
        "Atop Merge Down",
        dims,
        CanvasColorMode::Color,
        vec![clip.clone_cow("clip", "Opaque Clipped Red"), base.clone_cow("base", "Semi-Transparent Base")],
        Some("clip".to_string()),
        10,
    );
    doc.merge_down("clip", None).expect("merge_down failed");
    let merged_down = doc.layer("base").unwrap();
    let px_inside = merged_down
        .grid
        .read_rgba8_rect(RectI32::new(24, 24, 1, 1), false, None)
        .unwrap();
    assert_eq!(
        px_inside,
        vec![255, 0, 0, 128],
        "Clipped merge_down must use true source-atop (alpha=128 unchanged, pure [255,0,0] RGB)"
    );
    let px_outside = merged_down
        .grid
        .read_rgba8_rect(RectI32::new(4, 4, 1, 1), false, None)
        .unwrap();
    assert_eq!(px_outside[3], 0, "Outside base must remain fully transparent");

    // --- Part B: merge_folder with semi-transparent base (alpha = 128) + opaque clipped red ---
    let folder = LayerNode::new(
        LayerNodeMeta::new_folder("f1", "Clipped Folder"),
        TileFormat::Color32Bit,
    );
    let mut fbase = base;
    fbase.meta.parent_id = Some("f1".to_string());
    let mut fclip = clip;
    fclip.meta.parent_id = Some("f1".to_string());

    let mut fdoc = Document::from_layers(
        "atop-merge-folder",
        "Atop Merge Folder",
        dims,
        CanvasColorMode::Color,
        vec![folder, fclip, fbase],
        Some("f1".to_string()),
        10,
    );
    fdoc.merge_folder("f1", "merged", None)
        .expect("merge_folder failed");
    let merged_folder = fdoc.layer("merged").unwrap();
    let fpx_inside = merged_folder
        .grid
        .read_rgba8_rect(RectI32::new(24, 24, 1, 1), false, None)
        .unwrap();
    assert_eq!(
        fpx_inside,
        vec![255, 0, 0, 128],
        "Clipped merge_folder must use true source-atop (alpha=128 unchanged, pure [255,0,0] RGB)"
    );
    let fpx_outside = merged_folder
        .grid
        .read_rgba8_rect(RectI32::new(4, 4, 1, 1), false, None)
        .unwrap();
    assert_eq!(fpx_outside[3], 0, "Outside folder base must remain fully transparent");
}

#[test]
fn test_wave2b_scratch_arena_truncates_crashed_session_dead_prefix() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "inkstudio_wave2b_crashed_arena_{}_{}",
        std::process::id(),
        clock::now_ms() as u64
    ));
    let session = "reused-session";
    let session_dir = tmp_dir.join(session);
    std::fs::create_dir_all(&session_dir).unwrap();
    let arena_path = session_dir.join("arena.bin");

    // Simulate a 128 KB leftover arena.bin from a crashed run
    std::fs::write(&arena_path, vec![0xABu8; 128 * 1024]).unwrap();
    assert_eq!(std::fs::metadata(&arena_path).unwrap().len(), 128 * 1024);

    let backend = FileScratchBackend::new(tmp_dir.clone(), false);
    let payload = vec![0x55u8; 1024];
    backend
        .write_tiles(
            session,
            vec![crate::memory::ScratchTileWrite {
                layer_key: "L1".to_string(),
                tx: 0,
                ty: 0,
                version: 7,
                data: payload.clone(),
            }],
        )
        .expect("write_tiles must succeed");

    // arena.bin MUST have truncated the 128 KB dead prefix to 0 before writing the 1 KB tile!
    let final_len = std::fs::metadata(&arena_path).unwrap().len();
    assert!(
        final_len < 4096,
        "Leftover crashed arena.bin dead prefix must be truncated on reuse, got {final_len} bytes"
    );
    let read_back = backend
        .read_tile_versioned(session, "L1", 0, 0, 7)
        .expect("read_tile_versioned must match");
    assert_eq!(read_back, payload);

    let _ = backend.clear_session(session);
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_wave2b_fresh_stylus_down_breaks_stale_stylus_nav_lock() {
    let Some((handle, mut producers)) = spawn_test_engine(512, 512) else {
        return;
    };

    // 1. Start a Space + Stylus Pan gesture (phase=1 + phase=2) and intentionally DROP its phase=3 lift
    //    (simulating a lost proximity / Alt-Tab lift that previously left `stylus_nav_backend` stuck).
    let t0 = clock::now_ms();
    assert!(producers.wintab.push(NativeInputSample {
        phys_x: 200.0,
        phys_y: 200.0,
        pressure: 0.5,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        timestamp_ms: t0,
        buttons: 1 | 0x0400, // tip + Space
        phase: 1,
        backend: 1,
    }));
    assert!(producers.wintab.push(NativeInputSample {
        phys_x: 220.0,
        phys_y: 200.0,
        pressure: 0.5,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        timestamp_ms: t0 + 4.0,
        buttons: 1 | 0x0400,
        phase: 2,
        backend: 1,
    }));
    std::thread::sleep(Duration::from_millis(60));
    // Reset camera back to centered so we can predict exact painted document coordinates
    handle.send_command(EngineCommand::SetCamera(CameraState {
        pan_x: 256.0,
        pan_y: 256.0,
        zoom: 1.0,
        rotation: 0.0,
        flip_x: false,
        flip_y: false,
    }));
    std::thread::sleep(Duration::from_millis(40));

    // 2. Now perform a fresh normal stylus stroke (NO Space, NO barrel button) on the WinInk backend (backend=2)
    //    AND verify it breaks out of the stale `stylus_nav_backend = 1` pan lock and paints pigment!
    let t1 = t0 + 120.0;
    for i in 0..=6 {
        let phase = if i == 0 {
            1
        } else if i == 6 {
            3
        } else {
            2
        };
        assert!(producers.winink.push(NativeInputSample {
            phys_x: 160.0 + i as f32 * 20.0,
            phys_y: 256.0,
            pressure: if phase == 3 { 0.0 } else { 0.9 },
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            timestamp_ms: t1 + i as f64 * 4.0,
            buttons: if phase == 3 { 0 } else { 1 },
            phase,
            backend: 2,
        }));
    }
    assert!(
        wait_for_stroke_commit(&handle, Duration::from_secs(3)),
        "Fresh stylus phase=1 must break stale stylus_nav_backend pan lock and commit stroke"
    );
    assert!(
        read_active_layer_pixel(&handle, 220, 256)[3] > 200,
        "Fresh stylus stroke after stale nav lock must deposit opaque pigment at (220, 256)"
    );

    handle.shutdown();
}
