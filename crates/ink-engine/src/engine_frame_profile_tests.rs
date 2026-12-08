//! End-to-end live-stroke frame profiler (`#[ignore]`d). Run explicitly with
//! `cargo test -p ink-engine --release engine_frame_profile -- --ignored --nocapture --test-threads=1`.
//!
//! Spawns the real engine thread on a headless surface, loads a multi-layer 4K document,
//! feeds real-time 240 Hz pen input for a 2 s stroke per brush, and reports where each frame's
//! time goes (input processing, stamping, swapchain acquire, compositing+present, GPU, commit).
//!
//! Like the app, it runs the background shader prewarm and gives it `INK_PROF_PRE_SLEEP_MS`
//! (default 3000) before the first stroke; the warm-up stroke of each brush is reported too, so
//! shader-compile stalls on pen-down show up. `INK_PROF_NO_PREWARM=1` measures fully cold strokes.

use crate::brush::{CspSensorConfig, NativeBrushConfig};
use crate::clock;
use crate::document::{BlendMode, CanvasColorMode, CanvasDimensions, Document, LayerNodeMeta};
use crate::engine::{EngineConfig, EngineHandle, EnginePerfStages};
use crate::ring::InputProducers;
use crate::tiles::RectI32;
use crate::types::{
    CameraState, EngineCommand, EngineEvent, NativeInputSample, SurfaceTarget, ViewportRect,
};
use std::time::{Duration, Instant};

const DOC_W: u32 = 3840;
const DOC_H: u32 = 2160;
fn env_u32(key: &str, default: u32) -> u32 {
    std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}
fn view_w() -> u32 {
    env_u32("INK_PROF_VIEW_W", 2560)
}
fn view_h() -> u32 {
    env_u32("INK_PROF_VIEW_H", 1440)
}
fn layer_count() -> usize {
    env_u32("INK_PROF_LAYERS", 12) as usize
}
fn only_first_brush() -> bool {
    std::env::var("INK_PROF_QUICK").is_ok()
}

fn build_document() -> Document {
    let mut doc = Document::new_blank(
        "profile-doc",
        "profile-doc",
        CanvasDimensions {
            width: DOC_W,
            height: DOC_H,
            dpi: 300,
        },
        CanvasColorMode::Color,
        "white",
        60.0,
        50,
    );
    // Painted layers with partial, non-solid coverage (defeats solid-tile dedup) and a mix of
    // blend modes so the compositor does real work under the live stroke.
    for i in 0..layer_count() {
        let mut meta = LayerNodeMeta::new_raster(format!("layer-{i}"), format!("Layer {i}"));
        meta.blend_mode = match i % 4 {
            1 => BlendMode::Multiply,
            2 => BlendMode::Screen,
            3 => BlendMode::Overlay,
            _ => BlendMode::Normal,
        };
        meta.opacity = 0.85;
        let meta = doc.add_layer(meta, None, true, false);
        let (rx, ry, rw, rh) = (
            (i as i32 * 211) % 1600,
            (i as i32 * 137) % 900,
            2200u32,
            1200u32,
        );
        let mut px = vec![0u8; (rw * rh * 4) as usize];
        for y in 0..rh {
            for x in 0..rw {
                let o = ((y * rw + x) * 4) as usize;
                let n = (x.wrapping_mul(2_654_435_761).wrapping_add(y.wrapping_mul(40_503)) >> 13) as u8;
                px[o] = (x / 9) as u8 ^ n;
                px[o + 1] = (y / 5) as u8;
                px[o + 2] = (i as u8).wrapping_mul(37) ^ (n >> 2);
                px[o + 3] = 120 + (n >> 2);
            }
        }
        let layer = doc.layer_mut(&meta.id).expect("profile layer");
        let _ = layer.grid.write_rgba8_rect(
            &px,
            RectI32 {
                x: rx,
                y: ry,
                width: rw,
                height: rh,
            },
            0,
            None,
        );
    }
    doc
}

fn spawn_engine() -> Option<(EngineHandle, InputProducers)> {
    let (handle, producers) = EngineHandle::spawn(
        SurfaceTarget::Headless {
            width: view_w(),
            height: view_h(),
        },
        EngineConfig {
            doc_width: DOC_W,
            doc_height: DOC_H,
            // `INK_PROF_WARP=1` profiles the CPU-only WARP adapter that very low-end PCs without
            // a working DX12 GPU driver fall back to.
            gpu_preferences: crate::types::GpuInitPreferences {
                force_software_adapter: std::env::var("INK_PROF_WARP").is_ok(),
                ..Default::default()
            },
            prewarm_headless: std::env::var_os("INK_PROF_NO_PREWARM").is_none(),
            ..Default::default()
        },
    )
    .ok()?;
    {
        let docs = handle.documents();
        let mut mgr = docs.write();
        mgr.insert_and_activate(build_document());
    }
    handle.send_command(EngineCommand::SetVisible(true));
    handle.send_command(EngineCommand::SetViewport(ViewportRect {
        x_px: 0,
        y_px: 0,
        width_px: view_w(),
        height_px: view_h(),
        dpr: 1.0,
    }));
    handle.send_command(EngineCommand::SetCamera(CameraState {
        pan_x: view_w() as f32 * 0.5,
        pan_y: view_h() as f32 * 0.5,
        zoom: 0.62,
        rotation: 0.0,
        flip_x: false,
        flip_y: false,
    }));
    handle.send_command(EngineCommand::SyncActiveDocument);
    std::thread::sleep(Duration::from_millis(u64::from(env_u32("INK_PROF_PRE_SLEEP_MS", 3000))));
    for _ in handle.events().try_iter() {}
    Some((handle, producers))
}

fn sample(t_ms: f64, x: f32, y: f32, pressure: f32, phase: u8) -> NativeInputSample {
    NativeInputSample {
        phys_x: x,
        phys_y: y,
        pressure,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        timestamp_ms: t_ms,
        buttons: if phase == 3 { 0 } else { 1 },
        phase,
        backend: 1,
    }
}

/// Plays one 2 s stroke at 240 Hz (delivered in 2-sample packets every ~8.3 ms, like WinTab).
fn play_stroke(handle: &EngineHandle, producers: &mut InputProducers) -> bool {
    // `INK_PROF_SAMPLES=4800` plays a 20 s stroke to check per-frame cost stays flat over long strokes.
    let samples_env = env_u32("INK_PROF_SAMPLES", 480).max(4) as usize;
    #[allow(non_snake_case)]
    let SAMPLES: usize = samples_env;
    let start = Instant::now();
    let t0 = clock::now_ms();
    let pos = |i: usize| {
        let t = i as f32 / (SAMPLES - 1) as f32;
        let (vw, vh) = (view_w() as f32, view_h() as f32);
        let x = vw * (0.12 + t * 0.76);
        let y = vh * 0.5 + (t * std::f32::consts::TAU * 1.5).sin() * vh * 0.32;
        let p = 0.35 + 0.55 * (t * 19.0).sin().abs();
        (x, y, p)
    };
    let (x0, y0, p0) = pos(0);
    producers.wintab.push_batch(&[sample(t0, x0, y0, p0, 1)]);
    let mut i = 1;
    while i < SAMPLES {
        let due = Duration::from_micros((i as u64) * 4167);
        while start.elapsed() < due {
            std::hint::spin_loop();
        }
        let mut batch = Vec::with_capacity(2);
        for k in i..(i + 2).min(SAMPLES) {
            let (x, y, p) = pos(k);
            batch.push(sample(t0 + k as f64 * 4.167, x, y, p, 2));
        }
        producers.wintab.push_batch(&batch);
        i += 2;
    }
    let (x, y, _) = pos(SAMPLES - 1);
    producers
        .wintab
        .push_batch(&[sample(t0 + SAMPLES as f64 * 4.167, x, y, 0.0, 3)]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        for ev in handle.events().try_iter() {
            if matches!(ev, EngineEvent::StrokeCommitted { .. }) {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn report(label: &str, s: &EnginePerfStages, i2p_ms: f32) {
    let f = s.frames.max(1) as f64;
    let ms = |ns: u64| ns as f64 / 1e6;
    println!(
        "[frame-profile] {label:<34} frames={:>4}  per-frame ms: input={:.3} stamp={:.3} acquire={:.3} \
         composite+present={:.3} (cpu-encode={:.3}) gpu={:.3}  | max frame={:.2} ms (#{}) >16.7ms={}  commit={:.2} ms          (readback={:.2} apply={:.2})  i2p={:.1} ms",
        s.frames,
        ms(s.ns_input) / f,
        ms(s.ns_stroke_flush) / f,
        ms(s.ns_acquire) / f,
        ms(s.ns_render) / f,
        ms(s.ns_composite_encode) / f,
        ms(s.ns_gpu_wait) / f,
        ms(s.ns_frame_max),
        s.max_frame_index,
        s.frames_over_16ms,
        ms(s.ns_commit) / s.commits.max(1) as f64,
        ms(s.ns_commit_readback) / s.commits.max(1) as f64,
        ms(s.ns_commit_apply) / s.commits.max(1) as f64,
        i2p_ms,
    );
}

#[test]
#[ignore]
fn engine_frame_profile_live_strokes() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some((handle, mut producers)) = spawn_engine() else {
        eprintln!("Skipping frame profile (no DX12 adapter)");
        return;
    };
    println!(
        "[frame-profile] adapter={} doc={DOC_W}x{DOC_H} layers={} viewport={}x{}",
        handle.diagnostics().adapter_name,
        layer_count(),
        view_w(),
        view_h()
    );

    let base = NativeBrushConfig {
        fg_color: [0.08, 0.1, 0.2],
        stabilization: 0.0,
        smoothing: false,
        post_correction: 0,
        ..Default::default()
    };
    let brushes: Vec<(&str, NativeBrushConfig)> = vec![
        (
            "hard pen 12px",
            NativeBrushConfig {
                size: 12.0,
                hardness: 0.95,
                spacing: 0.1,
                ..base.clone()
            },
        ),
        (
            "pencil 8px pressure-opacity",
            NativeBrushConfig {
                size: 8.0,
                hardness: 0.8,
                spacing: 0.08,
                opacity_sensor: Some(CspSensorConfig {
                    use_pressure: true,
                    pressure_min: 0.15,
                    ..Default::default()
                }),
                ..base.clone()
            },
        ),
        (
            "soft airbrush 400px",
            NativeBrushConfig {
                size: 400.0,
                hardness: 0.0,
                flow: 0.08,
                spacing: 0.06,
                ..base.clone()
            },
        ),
        (
            "watercolor wet-edge 140px",
            NativeBrushConfig {
                size: 140.0,
                hardness: 0.4,
                flow: 0.35,
                spacing: 0.1,
                wet_edge: 0.6,
                ..base.clone()
            },
        ),
    ];

    let brushes = if only_first_brush() { brushes[..1].to_vec() } else { brushes };
    let sync_modes: &[bool] = if only_first_brush() { &[false] } else { &[false, true] };
    for &gpu_sync in sync_modes {
        handle.set_gpu_sync_profiling(gpu_sync);
        for (name, brush) in &brushes {
            handle.send_command(EngineCommand::SetFullBrushConfig(Box::new(brush.clone())));
            std::thread::sleep(Duration::from_millis(50));
            // Warm-up stroke (pipelines, pools), then the measured stroke.
            handle.reset_perf_stages();
            let warm_ok = play_stroke(&handle, &mut producers);
            std::thread::sleep(Duration::from_millis(50));
            let label = format!(
                "{name} (warm-up{}{})",
                if gpu_sync { ", gpu-sync" } else { "" },
                if warm_ok { "" } else { ", no commit" }
            );
            let d = handle.diagnostics();
            report(&label, &handle.perf_stages(), d.input_to_present_ms);
            if std::env::var("INK_PROF_SHOW_WARMUP").is_ok() {
                println!(
                    "[frame-profile]   tiles resident={}/{} vram={:.0}/{:.0} MB cache hits={} rebuilds={} pool={:?}",
                    d.gpu_tiles_resident,
                    d.gpu_tiles_capacity,
                    d.gpu_vram_used_bytes as f64 / 1048576.0,
                    d.gpu_vram_budget_bytes as f64 / 1048576.0,
                    d.stack_cache_hits,
                    d.stack_cache_rebuilds,
                    handle.gpu_pool_stats()
                );
            }
            std::thread::sleep(Duration::from_millis(100));
            handle.reset_perf_stages();
            let ok = play_stroke(&handle, &mut producers);
            std::thread::sleep(Duration::from_millis(50));
            let stages = handle.perf_stages();
            let label = format!("{name}{}", if gpu_sync { " [gpu-sync]" } else { "" });
            if !ok {
                println!("[frame-profile] {label}: stroke did not commit within 10 s");
            }
            report(&label, &stages, handle.diagnostics().input_to_present_ms);
        }
    }
    handle.set_gpu_sync_profiling(false);
}
