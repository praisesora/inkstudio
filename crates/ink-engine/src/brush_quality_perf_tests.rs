//! Brush engine quality regression tests + GPU stamping micro-benchmarks.
//!
//! The benchmark is `#[ignore]`d; run it explicitly with
//! `cargo test -p ink-engine --release brush_perf_bench -- --ignored --nocapture`.
//!
//! Simulates a long, pressure-varying 120-frame stroke and reports wall time per frame
//! (CPU emit + bin + encode + GPU completion) for the hardware-instanced Normal path and the
//! programmable compute path (per-dab Opacity ceiling / Darken), at several brush sizes.

use crate::brush::{CspBlendTipsMode, CspSensorConfig, NativeBrushConfig, StrokeDabEmitter};
use crate::document::{CanvasColorMode, CanvasDimensions, Document};
use crate::gpu::GpuRenderer;
use crate::stroke::{polyline_to_bezier_segments, StrokePoint};
use crate::types::SurfaceTarget;
use std::collections::HashMap;
use std::time::Instant;

const DOC_W: u32 = 4096;
const DOC_H: u32 = 4096;
const FRAMES: usize = 120;

fn make_renderer() -> Option<GpuRenderer> {
    GpuRenderer::new(
        SurfaceTarget::Headless {
            width: 256,
            height: 256,
        },
        DOC_W,
        DOC_H,
    )
    .ok()
}

fn stroke_points(size: f32) -> Vec<StrokePoint> {
    // Sweeping S-curve across the canvas with 4 px input spacing (≈ 240 Hz pen at speed).
    let n = 900;
    (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1) as f64;
            let x = 200.0 + t * 3600.0;
            let y = 2048.0 + (t * std::f64::consts::TAU * 2.0).sin() * 1400.0;
            let pressure = (0.55 + 0.4 * (t * 37.0).sin()) as f32;
            StrokePoint {
                x,
                y,
                pressure,
                width: size * pressure,
                tilt_x: 0.0,
                tilt_y: 0.0,
                twist: 0.0,
                velocity: 1.5,
                timestamp_ms: i as f64 * 4.0,
                is_corner: false,
            }
        })
        .collect()
}

/// Returns `(avg_ms_per_frame, total_dabs)`.
fn run_stroke(renderer: &mut GpuRenderer, brush: &NativeBrushConfig) -> (f64, usize) {
    let pts = stroke_points(brush.size);
    let segs = polyline_to_bezier_segments(&pts, 0.0);
    let mut emitter = StrokeDabEmitter::new(brush.clone(), 7, 1, 1.0);
    renderer.begin_gpu_stroke(DOC_W, DOC_H, false, brush.clone(), [0.0, 0.0]);
    let per_frame = segs.len().div_ceil(FRAMES);
    let mut dabs = Vec::new();
    let mut total_dabs = 0usize;
    let t0 = Instant::now();
    emitter.emit_initial_point(&pts[0], None, 0.0, &mut dabs);
    for chunk in segs.chunks(per_frame) {
        for seg in chunk {
            emitter.emit_segment(seg, None, 0.0, &mut dabs);
        }
        total_dabs += dabs.len();
        let _ = renderer.stamp_gpu_stroke_dabs(&dabs, &[]);
        dabs.clear();
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    }
    let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
    renderer.brush_engine_mut().clear_stroke();
    (elapsed / FRAMES as f64, total_dabs)
}

#[test]
#[ignore]
fn brush_perf_bench_stamp_paths() {
    let Some(mut renderer) = make_renderer() else {
        eprintln!("Skipping brush perf bench (no DX12 adapter)");
        return;
    };
    let pressure_opacity = CspSensorConfig {
        use_pressure: true,
        pressure_min: 0.2,
        ..Default::default()
    };
    for &size in &[6.0f32, 40.0, 160.0] {
        let normal = NativeBrushConfig {
            size,
            spacing: 0.08,
            hardness: 0.6,
            flow: 0.5,
            ..Default::default()
        };
        let opacity_cap = NativeBrushConfig {
            opacity_sensor: Some(pressure_opacity.clone()),
            ..normal.clone()
        };
        let darken = NativeBrushConfig {
            blend_tips_mode: CspBlendTipsMode::Darken,
            ..normal.clone()
        };
        for (label, brush) in [
            ("hw-normal", &normal),
            ("compute-opacity-cap", &opacity_cap),
            ("compute-darken", &darken),
        ] {
            // Warm-up (pipeline compile, pool growth), then best of 3.
            let _ = run_stroke(&mut renderer, brush);
            let mut best = f64::MAX;
            let mut dabs = 0;
            for _ in 0..3 {
                let (ms, d) = run_stroke(&mut renderer, brush);
                best = best.min(ms);
                dabs = d;
            }
            println!(
                "[brush-bench] size={size:>5} {label:<20} {best:>8.3} ms/frame  ({dabs} dabs over {FRAMES} frames)"
            );
        }
    }
}

const Q_DOC: u32 = 512;

fn make_quality_doc(id: &str) -> Document {
    let mut doc = Document::new_blank(
        id,
        id,
        CanvasDimensions {
            width: Q_DOC,
            height: Q_DOC,
            dpi: 300,
        },
        CanvasColorMode::Color,
        "transparent",
        60.0,
        50,
    );
    doc.layers
        .retain(|l| !Document::is_background_layer_id(&l.meta.id));
    if doc.layers.is_empty() {
        let _ = doc.add_layer(
            crate::document::LayerNodeMeta::new_raster("layer-1", "Layer 1"),
            None,
            true,
            false,
        );
    }
    let lid = doc.layers[0].meta.id.clone();
    doc.active_layer_id = Some(lid);
    doc
}

/// Draws a slanted hairline with `size` px diameter and returns per-column alpha sums
/// (ink per unit length) across the stroke's interior.
fn hairline_column_ink(renderer: &mut GpuRenderer, size: f32, compute_path: bool) -> Vec<f64> {
    let brush = NativeBrushConfig {
        size,
        hardness: 1.0,
        flow: 1.0,
        spacing: 0.1,
        adjust_density_by_gap: false,
        // A per-dab opacity ceiling routes the stroke through the compute rasterizer.
        opacity_sensor: compute_path.then(|| CspSensorConfig {
            use_pressure: true,
            pressure_min: 0.9,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mk = |x: f64, y: f64| StrokePoint {
        x,
        y,
        pressure: 1.0,
        width: size,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        velocity: 1.0,
        timestamp_ms: x,
        is_corner: false,
    };
    // Shallow slope so the line drifts slowly across pixel rows (worst case for beading).
    let pts = [mk(20.0, 200.3), mk(490.0, 223.9)];
    let segs = polyline_to_bezier_segments(&pts, 0.0);
    let mut em = StrokeDabEmitter::new(brush.clone(), 3, 1, 1.0);
    let mut dabs = Vec::new();
    em.emit_initial_point(&pts[0], None, 0.0, &mut dabs);
    for seg in &segs {
        em.emit_segment(seg, None, 0.0, &mut dabs);
    }
    let mut doc = make_quality_doc("hairline");
    let lid = doc.active_layer_id.clone().unwrap();
    renderer.begin_gpu_stroke(Q_DOC, Q_DOC, false, brush, [0.0, 0.0]);
    let _ = renderer.stamp_gpu_stroke_dabs(&dabs, &[]);
    let batch = renderer
        .commit_gpu_stroke_to_layer(&doc.id, &lid, &doc.layer(&lid).unwrap().grid, None, false, false)
        .expect("commit hairline");
    let _ = doc
        .layer_mut(&lid)
        .unwrap()
        .grid
        .apply_gpu_committed_tiles(&lid, batch.tiles, &HashMap::new(), 128);
    let grid = &doc.layer(&lid).unwrap().grid;
    (60..460)
        .map(|x| {
            (190..235)
                .map(|y| grid.get_pixel_rgba8(x, y, None)[3] as f64 / 255.0)
                .sum::<f64>()
        })
        .collect()
}

fn coefficient_of_variation(v: &[f64]) -> f64 {
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    let var = v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / v.len() as f64;
    var.sqrt() / mean.max(1e-9)
}

/// Sub-pixel hairlines must lay down even ink along their length on both rasterizers (no
/// beading / dotted sparkle when dabs land at different sub-pixel phases).
#[test]
fn test_subpixel_hairline_ink_is_uniform_on_both_rasterizers() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_renderer() else {
        eprintln!("Skipping hairline quality test (no DX12 adapter)");
        return;
    };
    for &size in &[0.5f32, 0.9, 1.3] {
        for compute in [false, true] {
            let ink = hairline_column_ink(&mut renderer, size, compute);
            let cv = coefficient_of_variation(&ink);
            let mean = ink.iter().sum::<f64>() / ink.len() as f64;
            println!("[hairline] size={size} compute={compute} mean_ink={mean:.3} cv={cv:.4}");
            assert!(mean > 0.05, "hairline size={size} vanished (mean ink {mean})");
            assert!(
                cv < 0.08,
                "hairline size={size} compute={compute} has uneven ink along its length (cv={cv:.4})"
            );
        }
    }
}

/// Since the L1 atlas is RGBA8, the commit writes the same dithered bytes into the atlas that
/// it hands to the CPU grid: after a commit (including a second stroke blended over the first)
/// every resident atlas slot must equal its CPU tile bit for bit.
#[test]
fn test_committed_atlas_slots_match_cpu_tiles_bit_exact() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_renderer() else {
        eprintln!("Skipping atlas/CPU commit parity test (no DX12 adapter)");
        return;
    };
    let mut doc = make_quality_doc("atlas-parity");
    let lid = doc.active_layer_id.clone().unwrap();
    let doc_id = doc.id.clone();
    let mk = |x: f64, y: f64, p: f32, size: f32| StrokePoint {
        x,
        y,
        pressure: p,
        width: size,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        velocity: 1.0,
        timestamp_ms: x,
        is_corner: false,
    };
    let strokes = [
        ([0.82f32, 0.31, 0.12], [mk(30.0, 60.0, 0.4, 180.0), mk(470.0, 420.0, 1.0, 180.0)]),
        ([0.05f32, 0.18, 0.66], [mk(40.0, 430.0, 1.0, 140.0), mk(480.0, 90.0, 0.5, 140.0)]),
    ];
    for (stroke_idx, (rgb, pts)) in strokes.iter().enumerate() {
        let brush = NativeBrushConfig {
            size: pts[0].width,
            hardness: 0.2,
            flow: 0.35,
            spacing: 0.08,
            fg_color: *rgb,
            ..Default::default()
        };
        let segs = polyline_to_bezier_segments(pts, 0.0);
        let mut em = StrokeDabEmitter::new(brush.clone(), 7 + stroke_idx as u64, 1, 1.0);
        let mut dabs = Vec::new();
        em.emit_initial_point(&pts[0], None, 0.0, &mut dabs);
        for seg in &segs {
            em.emit_segment(seg, None, 0.0, &mut dabs);
        }
        renderer.begin_gpu_stroke(Q_DOC, Q_DOC, false, brush, [0.0, 0.0]);
        let _ = renderer.stamp_gpu_stroke_dabs(&dabs, &[]);
        let batch = renderer
            .commit_gpu_stroke_to_layer(&doc_id, &lid, &doc.layer(&lid).unwrap().grid, None, false, false)
            .expect("commit parity stroke");
        assert!(!batch.tiles.is_empty(), "stroke {stroke_idx} must touch tiles");
        let mut partial_alpha_px = 0usize;
        for (coord, cpu_rgba8, ver) in &batch.tiles {
            let key = renderer.tile_pool_mut().make_key(&doc_id, &lid, 0, *coord);
            let slot = renderer
                .tile_pool_mut()
                .get_slot_if_version(&key, *ver)
                .unwrap_or_else(|| panic!("committed tile {coord:?} must be resident"));
            let gpu = renderer
                .tile_pool()
                .readback_slot_rgba8(renderer.device(), renderer.queue(), slot)
                .expect("atlas slot readback");
            assert!(
                gpu == *cpu_rgba8,
                "stroke {stroke_idx}: atlas slot for {coord:?} differs from the CPU tile"
            );
            partial_alpha_px += cpu_rgba8.chunks_exact(4).filter(|p| p[3] > 0 && p[3] < 255).count();
        }
        assert!(partial_alpha_px > 10_000, "soft stroke must produce many fractional-alpha pixels");
        let _ = doc
            .layer_mut(&lid)
            .unwrap()
            .grid
            .apply_gpu_committed_tiles(&lid, batch.tiles, &HashMap::new(), 128);
    }
}

/// A stroke covering a whole 4096² canvas touches 256 tiles, more than the first three stroke
/// pool pages hold (32 + 64 + 128): the pool must add pages mid-stroke (no copy, no wait) and
/// neither rasterizer nor the commit may lose a tile that lives on a later page.
#[test]
fn test_paged_stroke_pool_spans_pages_without_losing_tiles() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_renderer() else {
        eprintln!("Skipping paged stroke pool test (no DX12 adapter)");
        return;
    };
    let mk = |x: f64, y: f64, t: f64| StrokePoint {
        x,
        y,
        pressure: 1.0,
        width: 420.0,
        tilt_x: 0.0,
        tilt_y: 0.0,
        twist: 0.0,
        velocity: 1.0,
        timestamp_ms: t,
        is_corner: false,
    };
    // Serpentine rows 190 px apart with a 420 px hard brush: every pixel of the canvas is inked.
    let mut pts = Vec::new();
    let mut t = 0.0;
    for row in 0..23 {
        let y = 40.0 + row as f64 * 190.0;
        let xs: Vec<f64> = (0..=16).map(|i| i as f64 * 256.0).collect();
        let iter: Box<dyn Iterator<Item = &f64>> = if row % 2 == 0 {
            Box::new(xs.iter())
        } else {
            Box::new(xs.iter().rev())
        };
        for &x in iter {
            pts.push(mk(x, y, t));
            t += 4.0;
        }
    }
    for compute_path in [false, true] {
        let mut doc = Document::new_blank(
            "paged-pool",
            "paged-pool",
            CanvasDimensions {
                width: DOC_W,
                height: DOC_H,
                dpi: 300,
            },
            CanvasColorMode::Color,
            "transparent",
            60.0,
            50,
        );
        doc.layers
            .retain(|l| !Document::is_background_layer_id(&l.meta.id));
        if doc.layers.is_empty() {
            let _ = doc.add_layer(
                crate::document::LayerNodeMeta::new_raster("layer-1", "Layer 1"),
                None,
                true,
                false,
            );
        }
        let lid = doc.layers[0].meta.id.clone();
        let brush = NativeBrushConfig {
            size: 420.0,
            hardness: 1.0,
            flow: 1.0,
            spacing: 0.1,
            opacity_sensor: compute_path.then(|| CspSensorConfig {
                use_pressure: true,
                pressure_min: 0.9,
                ..Default::default()
            }),
            ..Default::default()
        };
        let segs = polyline_to_bezier_segments(&pts, 0.0);
        let mut em = StrokeDabEmitter::new(brush.clone(), 11, 1, 1.0);
        let mut dabs = Vec::new();
        em.emit_initial_point(&pts[0], None, 0.0, &mut dabs);
        for seg in &segs {
            em.emit_segment(seg, None, 0.0, &mut dabs);
        }
        renderer.begin_gpu_stroke(DOC_W, DOC_H, false, brush, [0.0, 0.0]);
        // Feed the stroke in frame-sized chunks so the pool grows page by page mid-stroke.
        for chunk in dabs.chunks(64) {
            let _ = renderer.stamp_gpu_stroke_dabs(chunk, &[]);
        }
        let touched = renderer.touched_stroke_coords().len();
        assert_eq!(touched, 256, "compute={compute_path}: every canvas tile must be touched");
        let batch = renderer
            .commit_gpu_stroke_to_layer(&doc.id, &lid, &doc.layer(&lid).unwrap().grid, None, false, false)
            .expect("commit paged stroke");
        assert_eq!(batch.tiles.len(), 256, "compute={compute_path}: all 256 tiles must commit");
        for (coord, bytes, _) in &batch.tiles {
            let center_alpha = if bytes.len() == 4 {
                bytes[3]
            } else {
                bytes[(128 * 256 + 128) * 4 + 3]
            };
            assert!(
                center_alpha > 200,
                "compute={compute_path}: tile {coord:?} lost its ink (alpha {center_alpha})"
            );
        }
        renderer.clear_live_stroke();
    }

    // Pen lift keeps the grown pages for the next stroke...
    let page_bytes = |slots: u64| slots * crate::brush::stroke_pages::STROKE_SLOT_BYTES;
    let held = renderer.stroke_pools_vram_bytes();
    assert!(held >= page_bytes(256), "pages must survive the pen lift, held {held} B");
    assert!(!renderer.release_idle_stroke_pools(), "nothing is released before the idle TTL");
    // ...and hands them back once the pools have been idle for the TTL (first page stays).
    renderer.age_stroke_pools_for_test(
        crate::brush::sparse_stroke::STROKE_POOL_IDLE_TTL + std::time::Duration::from_secs(1),
    );
    assert!(renderer.release_idle_stroke_pools(), "idle pages must be released after the TTL");
    let after = renderer.stroke_pools_vram_bytes();
    assert!(
        after + page_bytes(200) <= held,
        "idle release must free the grown pages: {held} B -> {after} B"
    );
}
