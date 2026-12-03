//! Natural Paint built-in preset rendering tests.
//!
//! Builds every built-in Natural Paint preset exactly as `buildNativeBrushConfigPayload`
//! (`src/utils/nativeEngineBridge.ts`) serializes the definitions in `src/utils/presetBrushes.ts`,
//! drives them with tablet-like strokes (touchdown / lift-off pressure ramps, dense samples,
//! multi-batch dispatch like the live engine) and verifies coverage, relief and pigment mixing.
//!
//! `test_np_visual_preset_scenes` (ignored) writes reference renders to `INK_VISUAL_OUT`
//! (default `target/natural_paint_renders`) for visual inspection.

use super::{make_doc, make_headless_renderer};
use crate::brush::NativeBrushConfig;
use crate::compositor::FlattenOptions;
use crate::document::Document;
use crate::gpu::GpuRenderer;
use crate::natural_paint::BristleRibbonSimulator;
use crate::stroke::StrokePoint;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Built-in Natural Paint preset ids (must match `presetBrushes.ts`).
pub(super) const NATURAL_PAINT_PRESET_IDS: [&str; 13] = [
    "impasto-bristle-oil",
    "wet-mixing-filbert",
    "dry-bristle-rake",
    "heavy-body-acrylic",
    "palette-knife-impasto",
    "velvet-gouache",
    "granulating-watercolor",
    "oil-bristle-blender",
    "pastel-stick-canvas",
    "wide-hog-flat-oil",
    "splayed-fan-foliage",
    "sumi-ink-wash-natural",
    "matte-casein-tempera",
];

#[allow(clippy::too_many_arguments)]
fn preset_json(
    id: &str,
    size: f32,
    min_size: f32,
    flow: f32,
    opacity: f32,
    hardness: f32,
    spacing: f32,
    tilt_scale: f32,
    render_mode: &str,
    bristle: Value,
    mixing_mode: &str,
    amount: f32,
    density: f32,
    stretch: f32,
    natural: Value,
    impasto: Value,
    surface: &str,
    grain: f32,
    paper_mode: &str,
    paper_scale: f32,
    paper_contrast: f32,
) -> Value {
    json!({
        "size": size,
        "minSizeFactor": min_size,
        "flow": flow,
        "opacity": opacity,
        "hardness": hardness,
        "antiAlias": 2,
        "spacing": spacing,
        "usePressure": true,
        "useTilt": true,
        "tiltScale": tilt_scale,
        "presetKey": id,
        "renderMode": render_mode,
        "bristle": bristle,
        "colorMixing": true,
        "perceptualMixing": true,
        "mixingMode": mixing_mode,
        "amountOfPaint": amount,
        "densityOfPaint": density,
        "colorStretch": stretch,
        "naturalPaint": natural,
        "impasto": impasto,
        "surfaceTextureId": surface,
        "grainMappingMode": "canvas-locked",
        "grain": grain,
        "textureDensity": grain,
        "paperTextureMode": paper_mode,
        "paperTextureScale": paper_scale,
        "paperTextureContrast": paper_contrast,
    })
}

fn bristle(profile: &str, count: u32, clump: f32, stiff: f32, len: f32, splay: f32, irr: f32, ridge: f32) -> Value {
    json!({
        "profile": profile, "count": count, "clumping": clump, "stiffness": stiff,
        "length": len, "splay": splay, "irregularity": irr, "edgeRidge": ridge,
    })
}

#[allow(clippy::too_many_arguments)]
fn natural(pig: f32, load: f32, depl: f32, wet: f32, visc: f32, charge: f32, dry: f32, gran: f32) -> Value {
    json!({
        "enabled": true, "spatialMixing": true, "pigmentMixingStrength": pig, "paintLoad": load,
        "depletionRate": depl, "wetness": wet, "viscosity": visc, "autoClean": true,
        "chargePerPressure": charge, "dryBrush": dry, "granulation": gran, "penetrationCurve": 1.0,
    })
}

fn impasto(enabled: bool, depth: f32, relief: f32, gloss: f32, contrast: f32, az: f32, el: f32) -> Value {
    json!({
        "enabled": enabled, "depth": depth, "bristleRelief": relief, "gloss": gloss,
        "reliefContrast": contrast, "lightAzimuth": az, "lightElevation": el,
    })
}

/// Native config for a built-in Natural Paint preset (mirrors `presetBrushes.ts` 1:1).
pub(super) fn natural_preset(id: &str, fg: [f32; 3]) -> NativeBrushConfig {
    let mut v = match id {
        "impasto-bristle-oil" => preset_json(
            id, 46.0, 0.35, 0.94, 1.0, 0.88, 0.05, 1.15, "bristle-ribbon",
            bristle("filbert", 24, 0.56, 0.64, 1.0, 0.34, 0.44, 0.32),
            "impasto_mix", 0.88, 0.96, 0.74,
            natural(0.9, 0.88, 0.2, 0.54, 0.68, 0.52, 0.32, 0.0),
            impasto(true, 0.86, 0.90, 0.50, 0.72, 225.0, 32.0),
            "linen-canvas", 0.46, "compare", 0.85, 24.0,
        ),
        "wet-mixing-filbert" => preset_json(
            id, 54.0, 0.38, 0.94, 1.0, 0.86, 0.045, 1.25, "bristle-ribbon",
            bristle("filbert", 32, 0.36, 0.56, 1.15, 0.38, 0.3, 0.22),
            "running_color", 0.76, 0.94, 0.85,
            natural(0.95, 0.76, 0.14, 0.82, 0.4, 0.48, 0.24, 0.0),
            impasto(true, 0.66, 0.72, 0.56, 0.60, 225.0, 34.0),
            "linen-canvas", 0.36, "compare", 0.85, 20.0,
        ),
        "dry-bristle-rake" => preset_json(
            id, 48.0, 0.42, 0.94, 1.0, 0.94, 0.05, 1.2, "bristle-ribbon",
            bristle("rake", 34, 0.58, 0.84, 0.95, 0.28, 0.52, 0.14),
            "blend", 0.9, 0.97, 0.72,
            natural(0.86, 0.9, 0.26, 0.42, 0.68, 0.5, 0.34, 0.0),
            impasto(true, 0.58, 0.86, 0.34, 0.64, 225.0, 36.0),
            "linen-canvas", 0.38, "compare", 0.85, 26.0,
        ),
        "heavy-body-acrylic" => preset_json(
            id, 42.0, 0.32, 0.95, 1.0, 0.92, 0.05, 1.1, "bristle-ribbon",
            bristle("flat", 30, 0.38, 0.76, 0.9, 0.25, 0.3, 0.28),
            "blend", 0.9, 0.96, 0.58,
            natural(0.85, 0.9, 0.18, 0.45, 0.62, 0.45, 0.24, 0.0),
            impasto(true, 0.62, 0.64, 0.34, 0.58, 225.0, 36.0),
            "fine-cotton", 0.32, "compare", 0.85, 18.0,
        ),
        "palette-knife-impasto" => preset_json(
            id, 56.0, 0.45, 0.96, 1.0, 0.98, 0.045, 1.35, "bristle-ribbon",
            bristle("knife", 16, 0.05, 0.96, 0.65, 0.15, 0.18, 0.92),
            "impasto_mix", 0.85, 0.98, 0.76,
            natural(0.9, 0.85, 0.36, 0.68, 0.78, 0.58, 0.44, 0.0),
            impasto(true, 0.92, 0.32, 0.68, 0.82, 225.0, 30.0),
            "coarse-burlap", 0.44, "compare", 0.85, 26.0,
        ),
        // (palette knife also sets sharpCorners: true; applied below)
        "velvet-gouache" => preset_json(
            id, 38.0, 0.28, 0.94, 1.0, 0.86, 0.05, 1.0, "bristle-ribbon",
            bristle("filbert", 34, 0.18, 0.48, 1.05, 0.32, 0.2, 0.08),
            "blend", 0.88, 0.96, 0.55,
            natural(0.88, 0.88, 0.14, 0.55, 0.35, 0.38, 0.18, 0.0),
            impasto(true, 0.16, 0.22, 0.04, 0.25, 225.0, 42.0),
            "gesso-board", 0.28, "multiply", 0.9, 16.0,
        ),
        "granulating-watercolor" => {
            let mut v = preset_json(
                id, 44.0, 0.22, 0.58, 0.72, 0.65, 0.055, 1.35, "bristle-ribbon",
                bristle("round", 28, 0.14, 0.32, 1.35, 0.52, 0.22, 0.05),
                "blend", 0.72, 0.65, 0.65,
                natural(0.92, 0.72, 0.12, 0.68, 0.15, 0.45, 0.14, 0.76),
                impasto(false, 0.0, 0.0, 0.0, 0.0, 225.0, 42.0),
                "cold-press-watercolor", 0.56, "multiply", 0.95, 24.0,
            );
            v["wetEdge"] = json!(0.58);
            v["wetEdgeRadius"] = json!(3.0);
            v
        }
        "oil-bristle-blender" => preset_json(
            id, 52.0, 0.35, 0.9, 1.0, 0.75, 0.05, 1.2, "bristle-ribbon",
            bristle("fan", 32, 0.34, 0.62, 1.15, 0.42, 0.35, 0.14),
            "smear", 0.0, 0.92, 0.85,
            natural(0.92, 0.0, 0.0, 0.92, 0.45, 0.35, 0.22, 0.0),
            impasto(true, 0.45, 0.68, 0.32, 0.48, 225.0, 36.0),
            "linen-canvas", 0.3, "compare", 0.85, 0.0,
        ),
        "pastel-stick-canvas" => preset_json(
            id, 32.0, 0.4, 0.92, 1.0, 0.88, 0.055, 1.85, "bristle-hybrid",
            bristle("flat", 26, 0.22, 0.88, 0.7, 0.55, 0.48, 0.15),
            "blend", 0.85, 0.92, 0.48,
            natural(0.86, 0.85, 0.26, 0.4, 0.74, 0.72, 0.66, 0.0),
            impasto(true, 0.38, 0.32, 0.14, 0.52, 315.0, 45.0),
            "rough-pastel", 0.78, "compare", 0.95, 36.0,
        ),
        "wide-hog-flat-oil" => preset_json(
            id, 56.0, 0.36, 0.95, 1.0, 0.92, 0.048, 1.2, "bristle-ribbon",
            bristle("flat", 38, 0.44, 0.72, 0.95, 0.3, 0.36, 0.42),
            "impasto_mix", 0.84, 0.96, 0.72,
            natural(0.92, 0.84, 0.24, 0.62, 0.64, 0.54, 0.38, 0.0),
            impasto(true, 0.74, 0.8, 0.44, 0.66, 225.0, 34.0),
            "linen-canvas", 0.42, "compare", 0.86, 24.0,
        ),
        "splayed-fan-foliage" => preset_json(
            id, 64.0, 0.4, 0.92, 1.0, 0.9, 0.05, 1.35, "bristle-ribbon",
            bristle("fan", 36, 0.64, 0.78, 1.25, 0.56, 0.58, 0.16),
            "blend", 0.82, 0.94, 0.64,
            natural(0.88, 0.82, 0.3, 0.46, 0.58, 0.48, 0.48, 0.0),
            impasto(true, 0.48, 0.78, 0.28, 0.56, 225.0, 36.0),
            "coarse-burlap", 0.46, "compare", 0.85, 26.0,
        ),
        "sumi-ink-wash-natural" => {
            let mut v = preset_json(
                id, 40.0, 0.18, 0.82, 0.9, 0.76, 0.05, 1.4, "bristle-ribbon",
                bristle("round", 26, 0.32, 0.42, 1.4, 0.48, 0.36, 0.08),
                "blend", 0.78, 0.86, 0.68,
                natural(0.9, 0.78, 0.34, 0.72, 0.18, 0.62, 0.42, 0.58),
                impasto(false, 0.0, 0.0, 0.0, 0.0, 225.0, 42.0),
                "cold-press-watercolor", 0.5, "multiply", 0.92, 24.0,
            );
            v["wetEdge"] = json!(0.48);
            v["wetEdgeRadius"] = json!(2.5);
            v
        }
        "matte-casein-tempera" => preset_json(
            id, 42.0, 0.3, 0.94, 1.0, 0.88, 0.05, 1.1, "bristle-hybrid",
            bristle("filbert", 30, 0.28, 0.62, 0.95, 0.28, 0.32, 0.14),
            "blend", 0.86, 0.96, 0.52,
            natural(0.92, 0.86, 0.22, 0.48, 0.52, 0.46, 0.36, 0.0),
            impasto(true, 0.24, 0.36, 0.02, 0.34, 225.0, 42.0),
            "gesso-board", 0.36, "compare", 0.9, 20.0,
        ),
        other => panic!("unknown natural paint preset {other}"),
    };
    if id == "palette-knife-impasto" {
        v["sharpCorners"] = json!(true);
    }
    v["fgColor"] = json!(fg);
    serde_json::from_value(v).expect("natural paint preset deserializes into NativeBrushConfig")
}

/// Tablet-like stroke: dense samples (~`step` px apart) along `path(t)` with a natural pressure
/// envelope (quick touchdown ramp, sustained body, softer lift-off).
pub(super) fn tablet_stroke(
    path: impl Fn(f64) -> (f64, f64),
    step: f64,
    peak_pressure: f32,
    lift: f32,
    width: f32,
) -> Vec<StrokePoint> {
    // Estimate arc length to pick a sample count
    let mut len = 0.0;
    let mut prev = path(0.0);
    for i in 1..=400 {
        let p = path(i as f64 / 400.0);
        len += ((p.0 - prev.0).powi(2) + (p.1 - prev.1).powi(2)).sqrt();
        prev = p;
    }
    let n = ((len / step).ceil() as usize).max(4);
    let mut pts = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let t = i as f64 / n as f64;
        let (x, y) = path(t);
        let tf = t as f32;
        let touch = (tf / 0.08).clamp(0.0, 1.0);
        let touch = touch * touch * (3.0 - 2.0 * touch);
        let release = ((1.0 - tf) / 0.12).clamp(0.0, 1.0);
        let release = release * release * (3.0 - 2.0 * release);
        let env = 0.22 + 0.78 * touch;
        let p = peak_pressure * env * (lift + (1.0 - lift) * release);
        pts.push(StrokePoint {
            x,
            y,
            pressure: p.clamp(0.05, 1.0),
            width,
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            velocity: 0.45,
            timestamp_ms: i as f64 * 4.0,
            is_corner: false,
        });
    }
    pts
}

/// Runs one Natural Paint stroke through the bristle simulator + GPU pickup/raster in several
/// dispatch batches (like live input frames) and commits it to the layer.
pub(super) fn paint_stroke(
    renderer: &mut GpuRenderer,
    doc: &mut Document,
    layer_id: &str,
    brush: &NativeBrushConfig,
    pts: &[StrokePoint],
    seed: u32,
) -> usize {
    let _ = renderer.sync_document(doc, None);
    let mut sim = BristleRibbonSimulator::new(brush, seed);
    renderer.begin_natural_paint_stroke(
        &doc.id,
        layer_id,
        doc.dimensions.width,
        doc.dimensions.height,
        brush.clone(),
    );
    let layer_clone = doc.layer(layer_id).cloned().expect("layer exists");
    let mut total_caps = 0usize;
    for chunk in pts.chunks(6) {
        let mut caps = Vec::with_capacity(chunk.len() * 48);
        sim.step_points(chunk, brush, &mut caps);
        if caps.is_empty() {
            continue;
        }
        total_caps += caps.len();
        let _ = renderer.dispatch_natural_paint_capsules(doc, &layer_clone, &caps, None);
    }
    let mut tap = Vec::new();
    sim.flush_pending_tap(brush, &mut tap);
    if !tap.is_empty() {
        total_caps += tap.len();
        let _ = renderer.dispatch_natural_paint_capsules(doc, &layer_clone, &tap, None);
    }
    let batch = renderer
        .commit_natural_paint_to_layer()
        .expect("commit natural paint stroke");
    let empty_snap = HashMap::new();
    if let Some(layer) = doc.layer_mut(layer_id) {
        let _ = layer
            .grid
            .apply_gpu_committed_tiles(layer_id, batch.color_tiles, &empty_snap, 128);
        if !batch.impasto_tiles.is_empty() {
            let _ = layer
                .grid
                .apply_gpu_committed_impasto_tiles(layer_id, batch.impasto_tiles, &empty_snap);
            if let Some(light) = brush.impasto_layer_light() {
                layer.meta.impasto_light = Some(light);
            }
        }
    }
    total_caps
}

fn mean_region(doc: &Document, layer_id: &str, x0: i32, y0: i32, x1: i32, y1: i32) -> ([f32; 3], f32, f32) {
    let layer = doc.layer(layer_id).expect("layer exists");
    let (mut r, mut g, mut b, mut a, mut h) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut n = 0.0f64;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = layer.grid.get_pixel_rgba8(x, y, None);
            let w = p[3] as f64 / 255.0;
            r += p[0] as f64 / 255.0 * w;
            g += p[1] as f64 / 255.0 * w;
            b += p[2] as f64 / 255.0 * w;
            a += w;
            h += layer.grid.get_impasto_height_f32(x, y, None) as f64;
            n += 1.0;
        }
    }
    let rgb = if a > 1e-6 {
        [(r / a) as f32, (g / a) as f32, (b / a) as f32]
    } else {
        [0.0; 3]
    };
    (rgb, (a / n) as f32, (h / n) as f32)
}

#[test]
fn test_np_every_builtin_preset_paints_solid_textured_strokes() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_headless_renderer(512, 256, 512, 256) else {
        return;
    };
    for (i, id) in NATURAL_PAINT_PRESET_IDS.iter().enumerate() {
        let mut doc = make_doc(&format!("np-preset-{id}"), 512, 256);
        let lid = doc.layers[0].meta.id.clone();
        let fg = [0.10, 0.30, 0.70];
        if *id == "oil-bristle-blender" {
            // Blender carries no paint: give it wet paint to pull
            let base = natural_preset("impasto-bristle-oil", [0.85, 0.15, 0.12]);
            let pts = tablet_stroke(|t| (60.0 + t * 260.0, 128.0), 3.0, 0.9, 0.85, base.size);
            paint_stroke(&mut renderer, &mut doc, &lid, &base, &pts, 900);
        }
        let brush = natural_preset(id, fg);
        let size = brush.size;
        let pts = tablet_stroke(|t| (60.0 + t * 390.0, 128.0), 3.0, 0.9, 0.85, size);
        let caps = paint_stroke(&mut renderer, &mut doc, &lid, &brush, &pts, 1000 + i as u32);
        assert!(caps > 100, "{id}: bristle simulator must emit capsules (got {caps})");

        let (rgb, cov, h) = mean_region(&doc, &lid, 200, 118, 320, 138);
        assert!(cov > 0.35, "{id}: stroke body must deposit visible paint (coverage {cov:.3})");
        assert!(rgb.iter().all(|c| c.is_finite()), "{id}: color must stay finite");
        let imp_on = brush.impasto.map(|i| i.enabled && i.depth > 0.001).unwrap_or(false);
        if imp_on {
            assert!(h > 0.01, "{id}: impasto presets must sculpt relief (mean h {h:.4})");
        } else {
            assert!(h < 1e-3, "{id}: non-impasto presets must not write relief (mean h {h:.4})");
        }
        if *id != "oil-bristle-blender" {
            let opaque = matches!(
                *id,
                "impasto-bristle-oil" | "heavy-body-acrylic" | "palette-knife-impasto" | "wide-hog-flat-oil"
                    | "velvet-gouache" | "matte-casein-tempera" | "wet-mixing-filbert"
            );
            if opaque {
                assert!(cov > 0.85, "{id}: opaque body paint must cover the canvas (coverage {cov:.3})");
                let d = ((rgb[0] - 0.10).powi(2) + (rgb[1] - 0.30).powi(2) + (rgb[2] - 0.70).powi(2)).sqrt();
                assert!(d < 0.12, "{id}: fresh paint must keep its pigment color (got {rgb:?})");
            }
        }
    }
}

#[test]
fn test_np_loaded_brush_keeps_color_then_marbles_wet_underpaint() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_headless_renderer(768, 256, 768, 256) else {
        return;
    };
    let mut doc = make_doc("np-wet-pickup", 768, 256);
    let lid = doc.layers[0].meta.id.clone();
    // Wet blue underpaint band
    let blue = natural_preset("impasto-bristle-oil", [0.04, 0.22, 0.62]);
    for (k, y) in [96.0, 128.0, 160.0].iter().enumerate() {
        let pts = tablet_stroke(|t| (40.0 + t * 690.0, *y), 3.0, 0.95, 0.95, 80.0);
        let mut b = blue.clone();
        b.size = 80.0;
        paint_stroke(&mut renderer, &mut doc, &lid, &b, &pts, 50 + k as u32);
    }
    // Yellow creamy filbert dragged across the wet blue
    let mut yellow = natural_preset("wet-mixing-filbert", [1.0, 0.88, 0.05]);
    yellow.size = 70.0;
    let pts = tablet_stroke(|t| (40.0 + t * 690.0, 128.0), 3.0, 0.9, 0.9, 70.0);
    paint_stroke(&mut renderer, &mut doc, &lid, &yellow, &pts, 77);

    let (early, _, _) = mean_region(&doc, &lid, 110, 120, 170, 136);
    let (late, _, _) = mean_region(&doc, &lid, 600, 120, 660, 136);
    // Early in the stroke the loaded brush still lays mostly yellow (red channel high)
    assert!(early[0] > 0.6 && early[1] > 0.55, "early deposit should stay yellow, got {early:?}");
    // Further along, picked-up blue marbles in: greener (red drops) but never pure blue
    assert!(late[0] < early[0] - 0.08, "picked-up blue must shift the color toward green: early {early:?} late {late:?}");
    assert!(late[1] > late[2], "mix must read green, not blue: {late:?}");
}

/// Diagnostic (only with `INK_VISUAL_HEIGHT` set): writes the raw impasto heightfield of a crop as
/// normalized grayscale and prints a few raw rows (`INK_VISUAL_HEIGHT=<row>` picks the first row).
fn dump_height_crop(doc: &Document, layer_id: &str, rect: (i32, i32, u32, u32), path: &std::path::Path) {
    let Some(sel) = std::env::var_os("INK_VISUAL_HEIGHT") else {
        return;
    };
    let (x0, y0, w, h) = rect;
    let layer = doc.layer(layer_id).expect("layer exists");
    let first_row: i32 = sel.to_string_lossy().parse().unwrap_or(10);
    for ry in first_row..first_row + 4 {
        let row: Vec<String> = (20..48)
            .map(|x| format!("{:.3}", layer.grid.get_impasto_height_f32(x0 + x, y0 + ry, None)))
            .collect();
        eprintln!("h row {ry}: {}", row.join(" "));
        let px: Vec<String> = (20..48)
            .map(|x| {
                let p = layer.grid.get_pixel_rgba8(x0 + x, y0 + ry, None);
                format!("{}/{}/{}", p[0], p[1], p[3])
            })
            .collect();
        eprintln!("c row {ry}: {}", px.join(" "));
    }
    let mut hs = Vec::with_capacity((w * h) as usize);
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            hs.push(layer.grid.get_impasto_height_f32(x0 + x, y0 + y, None));
        }
    }
    let mx = hs.iter().cloned().fold(1e-6f32, f32::max);
    eprintln!("height crop max {mx:.4} mean {:.4}", hs.iter().sum::<f32>() / hs.len() as f32);
    let mut rgba = Vec::with_capacity(hs.len() * 4);
    for v in &hs {
        let g = ((v / mx).clamp(0.0, 1.0) * 255.0) as u8;
        rgba.extend_from_slice(&[g, g, g, 255]);
    }
    let png = crate::io::png_codec::encode_rgba8_to_png(w, h, &rgba).expect("encode png");
    std::fs::write(path, png).expect("write height crop");
}

#[test]
#[ignore]
fn test_np_visual_preset_scenes() {
    let _dx12_guard = crate::lock_dx12_test();
    let out_dir = std::env::var_os("INK_VISUAL_OUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("target")
                .join("natural_paint_renders")
        });
    let _ = std::fs::create_dir_all(&out_dir);
    let only = std::env::var("INK_VISUAL_ONLY").unwrap_or_default();
    let want = |name: &str| only.is_empty() || only.split(',').any(|s| name.contains(s.trim()));
    let save = |renderer: &mut GpuRenderer, doc: &Document, name: &str| {
        let opts = FlattenOptions {
            fill_white_background: true,
            show_checkerboard: false,
            ..Default::default()
        };
        let (w, h, rgba) = renderer
            .render_document_flattened(doc, None, &opts)
            .expect("flatten visual doc");
        let png = crate::io::png_codec::encode_rgba8_to_png(w, h, &rgba).expect("encode png");
        std::fs::write(out_dir.join(name), png).expect("write png");
    };

    // A. Ref 1: Prussian blue Impasto Bristle Oil, big loose overlapping strokes
    if want("A_") {
        if let Some(mut renderer) = make_headless_renderer(1000, 640, 1000, 640) {
            let mut doc = make_doc("np-vis-a", 1000, 640);
            let lid = doc.layers[0].meta.id.clone();
            let mut b = natural_preset("impasto-bristle-oil", [0.05, 0.20, 0.40]);
            b.size = 120.0;
            let strokes: [(f64, f64, f64, f64, f64); 7] = [
                (60.0, 210.0, 760.0, 70.0, -40.0),
                (70.0, 260.0, 790.0, 130.0, -30.0),
                (90.0, 300.0, 800.0, 200.0, -10.0),
                (110.0, 330.0, 820.0, 260.0, 20.0),
                (180.0, 390.0, 800.0, 330.0, 30.0),
                (260.0, 420.0, 780.0, 420.0, 10.0),
                (330.0, 470.0, 760.0, 500.0, -20.0),
            ];
            for (k, (x0, y0, x1, y1, amp)) in strokes.iter().enumerate() {
                let pts = tablet_stroke(
                    |t| (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t + (t * std::f64::consts::PI).sin() * amp),
                    3.0,
                    0.92,
                    0.75,
                    b.size,
                );
                paint_stroke(&mut renderer, &mut doc, &lid, &b, &pts, 10 + k as u32);
            }
            save(&mut renderer, &doc, "A_prussian_oil_strokes.png");
            dump_height_crop(&doc, &lid, (380, 180, 220, 140), &out_dir.join("A_height_crop.png"));
        }
    }

    // B. Ref 2: red & blue horizontal bars with Wide Hog-Bristle Flat
    if want("B_") {
        if let Some(mut renderer) = make_headless_renderer(800, 520, 800, 520) {
            let mut doc = make_doc("np-vis-b", 800, 520);
            let lid = doc.layers[0].meta.id.clone();
            let mut red = natural_preset("wide-hog-flat-oil", [0.93, 0.10, 0.08]);
            red.size = 96.0;
            let mut blue = natural_preset("wide-hog-flat-oil", [0.10, 0.36, 0.86]);
            blue.size = 96.0;
            for (k, y) in [100.0, 170.0].iter().enumerate() {
                let pts = tablet_stroke(|t| (70.0 + t * 700.0, *y + (t * 9.0).sin() * 3.0), 3.0, 0.95, 0.95, 96.0);
                paint_stroke(&mut renderer, &mut doc, &lid, &red, &pts, 20 + k as u32);
            }
            for (k, y) in [250.0, 320.0].iter().enumerate() {
                let pts = tablet_stroke(|t| (70.0 + t * 700.0, *y + (t * 7.0).cos() * 3.0), 3.0, 0.95, 0.95, 96.0);
                paint_stroke(&mut renderer, &mut doc, &lid, &blue, &pts, 30 + k as u32);
            }
            save(&mut renderer, &doc, "B_red_blue_bars.png");
            dump_height_crop(&doc, &lid, (380, 60, 200, 130), &out_dir.join("B_height_crop.png"));
        }
    }

    // C. Refs 3 & 4: blue impasto spiral, then yellow creamy filbert dragged through the wet blue
    if want("C_") {
        if let Some(mut renderer) = make_headless_renderer(820, 820, 820, 820) {
            let mut doc = make_doc("np-vis-c", 820, 820);
            let lid = doc.layers[0].meta.id.clone();
            let mut blue = natural_preset("impasto-bristle-oil", [0.06, 0.26, 0.58]);
            blue.size = 110.0;
            let pts = tablet_stroke(
                |t| {
                    let ang = t * std::f64::consts::TAU * 2.4 - 1.2;
                    let rad = 300.0 - t * 200.0;
                    (410.0 + ang.cos() * rad, 410.0 + ang.sin() * rad)
                },
                3.0,
                0.92,
                0.8,
                110.0,
            );
            paint_stroke(&mut renderer, &mut doc, &lid, &blue, &pts, 301);
            save(&mut renderer, &doc, "C1_blue_spiral.png");

            let mut yellow = natural_preset("wet-mixing-filbert", [1.0, 0.90, 0.05]);
            yellow.size = 120.0;
            for (k, (dx, dy)) in [(0.0, 0.0), (40.0, -60.0)].iter().enumerate() {
                let pts = tablet_stroke(
                    |t| {
                        let x = 170.0 + dx + t * 470.0 + (t * std::f64::consts::TAU).sin() * 20.0;
                        let y = 560.0 + dy - t * 300.0 + (t * std::f64::consts::PI * 1.5).cos() * 18.0;
                        (x, y)
                    },
                    3.0,
                    0.9,
                    0.8,
                    120.0,
                );
                paint_stroke(&mut renderer, &mut doc, &lid, &yellow, &pts, 302 + k as u32);
            }
            save(&mut renderer, &doc, "C2_yellow_over_blue.png");
        }
    }

    // D. Every built-in Natural Paint preset: one stroke each, crossing a wet umber strip
    if want("D_") {
        if let Some(mut renderer) = make_headless_renderer(1100, 1400, 1100, 1400) {
            let mut doc = make_doc("np-vis-d", 1100, 1400);
            let lid = doc.layers[0].meta.id.clone();
            let mut strip = natural_preset("wide-hog-flat-oil", [0.36, 0.22, 0.12]);
            strip.size = 120.0;
            let pts = tablet_stroke(|t| (880.0, 40.0 + t * 1320.0), 3.0, 0.95, 0.95, 120.0);
            paint_stroke(&mut renderer, &mut doc, &lid, &strip, &pts, 400);
            let colors: [[f32; 3]; 13] = [
                [0.78, 0.12, 0.14],
                [0.98, 0.78, 0.10],
                [0.08, 0.24, 0.52],
                [0.12, 0.46, 0.82],
                [0.96, 0.70, 0.12],
                [0.76, 0.32, 0.20],
                [0.10, 0.52, 0.72],
                [1.0, 1.0, 1.0],
                [0.94, 0.44, 0.20],
                [0.12, 0.48, 0.26],
                [0.20, 0.52, 0.22],
                [0.06, 0.06, 0.08],
                [0.14, 0.42, 0.34],
            ];
            for (i, id) in NATURAL_PAINT_PRESET_IDS.iter().enumerate() {
                let y = 60.0 + i as f64 * 102.0;
                let b = natural_preset(id, colors[i]);
                let size = b.size;
                let pts = tablet_stroke(
                    |t| (60.0 + t * 960.0, y + (t * std::f64::consts::PI * 2.0).sin() * 10.0),
                    3.0,
                    0.9,
                    0.7,
                    size,
                );
                paint_stroke(&mut renderer, &mut doc, &lid, &b, &pts, 500 + i as u32);
            }
            // Showcase layer uses a neutral oil light so every preset's relief is visible
            doc.layer_mut(&lid).unwrap().meta.impasto_light =
                natural_preset("impasto-bristle-oil", [0.0; 3]).impasto_layer_light();
            save(&mut renderer, &doc, "D_all_presets.png");
        }
    }
}
