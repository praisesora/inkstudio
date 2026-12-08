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
pub(super) const NATURAL_PAINT_PRESET_IDS: [&str; 14] = [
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
    "gilded-trowel-knife",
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
        "gilded-trowel-knife" => {
            let mut v = preset_json(
                id, 46.0, 0.34, 0.96, 1.0, 0.98, 0.045, 1.25, "bristle-hybrid",
                bristle("custom", 14, 0.06, 0.95, 0.62, 0.12, 0.16, 0.88),
                "impasto_mix", 0.88, 0.98, 0.68,
                natural(0.90, 0.88, 0.28, 0.58, 0.76, 0.55, 0.34, 0.0),
                impasto(true, 0.86, 0.26, 0.74, 0.82, 225.0, 32.0),
                "linen-canvas", 0.34, "compare", 0.85, 22.0,
            );
            v["sharpCorners"] = json!(true);
            v["customTipAngleDynamics"] = json!("direction");
            v["tipKey"] = json!("tip:gilded-trowel-knife-256");
            v
        }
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
                "impasto-bristle-oil"
                    | "heavy-body-acrylic"
                    | "palette-knife-impasto"
                    | "wide-hog-flat-oil"
                    | "velvet-gouache"
                    | "matte-casein-tempera"
                    | "wet-mixing-filbert"
                    | "gilded-trowel-knife"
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
        if let Some(mut renderer) = make_headless_renderer(1100, 1500, 1100, 1500) {
            let mut doc = make_doc("np-vis-d", 1100, 1500);
            let lid = doc.layers[0].meta.id.clone();
            let mut strip = natural_preset("wide-hog-flat-oil", [0.36, 0.22, 0.12]);
            strip.size = 120.0;
            let pts = tablet_stroke(|t| (880.0, 40.0 + t * 1420.0), 3.0, 0.95, 0.95, 120.0);
            paint_stroke(&mut renderer, &mut doc, &lid, &strip, &pts, 400);
            let colors: [[f32; 3]; 14] = [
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
                [0.88, 0.70, 0.22],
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

    // E. Pigment-blending stress scene: repeated self-overlap of a dark color (drift), white paint
    //    dragged across a black | cream boundary (gray continuity), and a pure bristle blender
    //    starting on a red | blue boundary (first-contact streak).
    if want("E_") {
        if let Some(mut renderer) = make_headless_renderer(800, 600, 800, 600) {
            let mut doc = make_doc("np-vis-e", 800, 600);
            let lid = doc.layers[0].meta.id.clone();
            seed_pigment_stress_bands(&mut doc, &lid);
            for (k, brush) in pigment_stress_brushes().iter().enumerate() {
                for (pts, seed) in pigment_stress_strokes(k) {
                    if brush.render_mode != crate::brush::BrushRenderMode::Stamp {
                        paint_stroke(&mut renderer, &mut doc, &lid, brush, &pts, seed as u32);
                    } else {
                        paint_cmix_stroke(&mut renderer, &mut doc, &lid, brush, &pts, seed);
                    }
                }
            }
            save(&mut renderer, &doc, "E_pigment_stress.png");
        }
    }
}

/// Repainting a color over itself with a pigment-mixing brush must not shift it (the old fast
/// 4-band mixer drifted every overlapping dab: navy scrubbed over navy went near-black).
#[test]
fn test_pigment_scrub_over_same_color_is_stable_dx12() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_headless_renderer(800, 600, 800, 600) else {
        return;
    };
    let mut doc = make_doc("pigment-scrub-stability", 800, 600);
    let lid = doc.layers[0].meta.id.clone();
    seed_pigment_stress_bands(&mut doc, &lid);
    let brushes = pigment_stress_brushes();
    for (pts, seed) in pigment_stress_strokes(0) {
        paint_cmix_stroke(&mut renderer, &mut doc, &lid, &brushes[0], &pts, seed);
    }
    let (rgb, cov, _) = mean_region(&doc, &lid, 160, 100, 640, 122);
    let navy = [13.0 / 255.0, 28.0 / 255.0, 69.0 / 255.0];
    assert!(cov > 0.98, "scrubbed band must stay opaque (cov {cov:.3})");
    for ch in 0..3 {
        assert!(
            (rgb[ch] - navy[ch]).abs() < 0.02,
            "navy scrubbed over navy must stay navy: got {rgb:?}, expected {navy:?}"
        );
    }
}

/// Seeds the opaque bands used by the pigment-blending stress scene / regression test.
fn seed_pigment_stress_bands(doc: &mut Document, layer_id: &str) {
    let (w, h) = (800usize, 600usize);
    let mut base = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let px: [u8; 4] = if (40..180).contains(&y) && (40..760).contains(&x) {
                [13, 28, 69, 255] // dark navy
            } else if (220..360).contains(&y) && (40..760).contains(&x) {
                if x < 400 { [0, 0, 0, 255] } else { [250, 242, 226, 255] } // black | cream
            } else if (400..560).contains(&y) && (40..760).contains(&x) {
                if x < 400 { [214, 32, 28, 255] } else { [24, 64, 196, 255] } // red | blue
            } else {
                [0, 0, 0, 0]
            };
            base[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&px);
        }
    }
    doc.layer_mut(layer_id)
        .unwrap()
        .grid
        .write_rgba8_rect(&base, crate::tiles::RectI32::new(0, 0, w as u32, h as u32), 128, None)
        .expect("seed pigment stress bands");
}

/// `[navy wet scrubber (color-mix stamp), white wet brush (color-mix stamp), oil bristle blender]`
fn pigment_stress_brushes() -> [NativeBrushConfig; 3] {
    let cmix = |fg: [f32; 3], amount: f32, key: &str| -> NativeBrushConfig {
        serde_json::from_value(json!({
            "size": 60.0,
            "minSizeFactor": 0.5,
            "flow": 0.9,
            "opacity": 1.0,
            "hardness": 0.5,
            "spacing": 0.06,
            "usePressure": true,
            "colorMixing": true,
            "perceptualMixing": true,
            "mixingMode": "blend",
            "amountOfPaint": amount,
            "densityOfPaint": 0.9,
            "colorStretch": 0.6,
            "presetKey": key,
            "fgColor": fg,
        }))
        .expect("deserialize color-mix stress brush")
    };
    [
        cmix([13.0 / 255.0, 28.0 / 255.0, 69.0 / 255.0], 0.7, "stress-navy-scrub"),
        cmix([1.0, 1.0, 1.0], 0.55, "stress-white-wet"),
        natural_preset("oil-bristle-blender", [1.0, 1.0, 1.0]),
    ]
}

/// Strokes for brush `k` of [`pigment_stress_brushes`].
fn pigment_stress_strokes(k: usize) -> Vec<(Vec<StrokePoint>, u64)> {
    match k {
        // 10 back-and-forth scrubs of navy over the navy band
        0 => (0..10)
            .map(|i| {
                let fwd = i % 2 == 0;
                let pts = tablet_stroke(
                    move |t| {
                        let t = if fwd { t } else { 1.0 - t };
                        (100.0 + t * 600.0, 110.0 + ((i as f64) - 4.5) * 3.0)
                    },
                    3.0,
                    0.9,
                    0.9,
                    60.0,
                );
                (pts, 600 + i as u64)
            })
            .collect(),
        // White wet paint dragged across the black | cream seam
        1 => vec![(tablet_stroke(|t| (80.0 + t * 640.0, 290.0), 3.0, 0.9, 0.9, 60.0), 700)],
        // Pure blender starting right on the red | blue seam
        _ => vec![(tablet_stroke(|t| (390.0 + t * 300.0, 480.0), 3.0, 0.9, 0.85, 52.0), 800)],
    }
}

#[test]
fn test_all_new_and_upgraded_surfaces_are_1024_seamless_and_band_limited() {
    use crate::brush::procedural_tips::generate_builtin_paper_texture;

    let ids = [
        "fine-cotton",
        "rough-pastel",
        "stipple-grain",
        "sketch-tooth",
        "sanded-pastel",
        "portrait-linen",
        "primed-panel",
    ];
    for id in ids {
        let (w, h, rgba) = generate_builtin_paper_texture(id)
            .unwrap_or_else(|| panic!("surface texture '{id}' must be built-in"));
        assert_eq!((w, h), (1024, 1024), "{id}: must be 1024x1024 2x high-DPI");
        assert_eq!(rgba.len(), 1024 * 1024 * 4);

        let mut min_v = 255u8;
        let mut max_v = 0u8;
        let mut sum = 0.0f64;
        let mut sum_sq = 0.0f64;
        let n = (w * h) as f64;
        for px in rgba.chunks_exact(4) {
            let v = px[0];
            assert_eq!(px[0], px[1], "{id}: heightfield must be grayscale");
            assert_eq!(px[0], px[2], "{id}: heightfield must be grayscale");
            assert_eq!(px[3], 255, "{id}: heightfield alpha must be 255");
            min_v = min_v.min(v);
            max_v = max_v.max(v);
            sum += v as f64;
            sum_sq += (v as f64) * (v as f64);
        }
        let mean = sum / n;
        let std_dev = (sum_sq / n - mean * mean).max(0.0).sqrt();
        assert!(
            max_v.saturating_sub(min_v) >= 130,
            "{id}: dynamic range too narrow ({min_v}..{max_v})"
        );
        assert!(
            std_dev >= 16.0,
            "{id}: texture too flat (std_dev={std_dev:.2}, mean={mean:.1})"
        );
        assert!(
            (45.0..=210.0).contains(&mean),
            "{id}: mean height out of balanced range ({mean:.1})"
        );

        // Verify seamless wrap across both X (col 0 <-> col 1023) and Y (row 0 <-> row 1023)
        let mut seam_x = 0.0f64;
        let mut interior_x = 0.0f64;
        for y in 0..1024usize {
            let left = rgba[y * 1024 * 4] as f64;
            let right = rgba[(y * 1024 + 1023) * 4] as f64;
            let mid0 = rgba[(y * 1024 + 511) * 4] as f64;
            let mid1 = rgba[(y * 1024 + 512) * 4] as f64;
            seam_x += (left - right).abs();
            interior_x += (mid0 - mid1).abs();
        }
        seam_x /= 1024.0;
        interior_x /= 1024.0;

        let mut seam_y = 0.0f64;
        let mut interior_y = 0.0f64;
        for x in 0..1024usize {
            let top = rgba[x * 4] as f64;
            let bot = rgba[(1023 * 1024 + x) * 4] as f64;
            let mid0 = rgba[(511 * 1024 + x) * 4] as f64;
            let mid1 = rgba[(512 * 1024 + x) * 4] as f64;
            seam_y += (top - bot).abs();
            interior_y += (mid0 - mid1).abs();
        }
        seam_y /= 1024.0;
        interior_y /= 1024.0;

        assert!(
            seam_x <= (interior_x * 1.45).max(8.0),
            "{id}: horizontal tile seam detected (seam_x={seam_x:.2} vs interior_x={interior_x:.2})"
        );
        assert!(
            seam_y <= (interior_y * 1.45).max(8.0),
            "{id}: vertical tile seam detected (seam_y={seam_y:.2} vs interior_y={interior_y:.2})"
        );
        // Band-limited smoothness check: adjacent high-DPI texels must not be raw white-noise static
        assert!(
            interior_x < 28.0 && interior_y < 28.0,
            "{id}: excessive per-texel white-noise static (dx={interior_x:.2}, dy={interior_y:.2})"
        );
    }
}

fn paint_stamp_stroke(
    renderer: &mut GpuRenderer,
    doc: &mut Document,
    layer_id: &str,
    brush: &NativeBrushConfig,
    pts: &[StrokePoint],
    seed: u64,
) {
    let metrics = renderer.resolve_brush_tip_metrics(brush);
    let mut emitter = crate::brush::StrokeDabEmitter::new(brush.clone(), seed, metrics.0, metrics.1);
    let segs = crate::stroke::polyline_to_bezier_segments(pts, 0.0);
    let mut dabs = Vec::with_capacity(256);
    emitter.emit_initial_point(&pts[0], None, 0.0, &mut dabs);
    for seg in &segs {
        emitter.emit_segment(seg, None, 0.0, &mut dabs);
    }
    renderer.begin_gpu_stroke(
        doc.dimensions.width,
        doc.dimensions.height,
        false,
        brush.clone(),
        emitter.stroke_grain_offset,
    );
    let _ = renderer.stamp_gpu_stroke_dabs(&dabs, &[]);
    let doc_id = doc.id.clone();
    if let Some(layer) = doc.layer_mut(layer_id) {
        let batch = renderer
            .commit_gpu_stroke_to_layer(&doc_id, layer_id, &layer.grid, None, false, false)
            .expect("commit stamp stroke");
        let empty = HashMap::new();
        let _ = layer
            .grid
            .apply_gpu_committed_tiles(layer_id, batch.tiles, &empty, 128);
    }
    renderer.clear_live_stroke();
}

fn paint_cmix_stroke(
    renderer: &mut GpuRenderer,
    doc: &mut Document,
    layer_id: &str,
    brush: &NativeBrushConfig,
    pts: &[StrokePoint],
    seed: u64,
) {
    let metrics = renderer.resolve_brush_tip_metrics(brush);
    let mut emitter = crate::brush::StrokeDabEmitter::new(brush.clone(), seed, metrics.0, metrics.1);
    let segs = crate::stroke::polyline_to_bezier_segments(pts, 0.0);
    let mut dabs = Vec::with_capacity(256);
    emitter.emit_initial_point(&pts[0], None, 0.0, &mut dabs);
    for seg in &segs {
        emitter.emit_segment(seg, None, 0.0, &mut dabs);
    }
    renderer.begin_natural_paint_stroke(
        &doc.id,
        layer_id,
        doc.dimensions.width,
        doc.dimensions.height,
        brush.clone(),
    );
    renderer.set_natural_paint_stroke_rand_offset(emitter.stroke_grain_offset);
    if let Some(layer) = doc.layer(layer_id).cloned() {
        let _ = renderer.dispatch_color_mixing_dabs_with_secondary(doc, &layer, &dabs, &[], None);
    }
    let batch = renderer
        .commit_natural_paint_to_layer()
        .expect("commit cmix stroke");
    if let Some(layer) = doc.layer_mut(layer_id) {
        let empty = HashMap::new();
        let _ = layer
            .grid
            .apply_gpu_committed_tiles(layer_id, batch.color_tiles, &empty, 128);
    }
}

#[test]
fn test_height_paper_grain_pressure_to_tooth_progression_dx12() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_headless_renderer(512, 256, 512, 256) else {
        return;
    };
    let mut doc = make_doc("grain-height-tooth", 512, 256);
    let lid = doc.layers[0].meta.id.clone();

    let mut pencil: NativeBrushConfig = serde_json::from_value(json!({
        "size": 36.0,
        "minSizeFactor": 0.45,
        "flow": 0.42,
        "opacity": 0.92,
        "hardness": 0.72,
        "spacing": 0.08,
        "usePressure": true,
        "blendTipsMode": "normal",
        "surfaceTextureId": "sketch-tooth",
        "grainMappingMode": "canvas-locked",
        "grain": 0.78,
        "textureDensity": 0.78,
        "paperTextureMode": "height",
        "paperTextureScale": 1.0,
        "paperTextureApplyEachPlot": true,
        "paperTextureEmphasizeDensity": true,
        "fgColor": [0.12, 0.12, 0.14]
    }))
    .expect("deserialize pencil config");
    pencil.preset_key = Some("test-pencil-tooth".to_string());

    let light_pts = tablet_stroke(|t| (60.0 + t * 380.0, 72.0), 3.0, 0.22, 0.22, 26.0);
    let heavy_pts = tablet_stroke(|t| (60.0 + t * 380.0, 184.0), 3.0, 0.92, 0.92, 34.0);
    paint_stamp_stroke(&mut renderer, &mut doc, &lid, &pencil, &light_pts, 401);
    paint_stamp_stroke(&mut renderer, &mut doc, &lid, &pencil, &heavy_pts, 402);

    let (_, light_cov, _) = mean_region(&doc, &lid, 150, 62, 350, 82);
    let (_, heavy_cov, _) = mean_region(&doc, &lid, 150, 174, 350, 194);
    assert!(
        light_cov > 0.05 && light_cov < 0.75,
        "light pencil pressure should catch paper peaks lightly without mud (cov={light_cov:.3})"
    );
    assert!(
        heavy_cov > light_cov + 0.15,
        "firm pressure must push graphite deeper into valleys (light={light_cov:.3}, heavy={heavy_cov:.3})"
    );
}

#[test]
fn test_chalk_blender_preserves_tooth_and_gaussian_blur_blends_cleanly_dx12() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_headless_renderer(512, 256, 512, 256) else {
        return;
    };
    let mut doc = make_doc("chalk-blender-tooth", 512, 256);
    let lid = doc.layers[0].meta.id.clone();

    // Seed two contrasting chalk halves (warm ochre left, cool light right)
    let mut base = vec![0u8; 512 * 256 * 4];
    for y in 40..216usize {
        for x in 40..472usize {
            let off = (y * 512 + x) * 4;
            if x < 256 {
                base[off] = 215;
                base[off + 1] = 85;
                base[off + 2] = 52;
                base[off + 3] = 240;
            } else {
                base[off] = 240;
                base[off + 1] = 228;
                base[off + 2] = 195;
                base[off + 3] = 240;
            }
        }
    }
    doc.layer_mut(&lid)
        .unwrap()
        .grid
        .write_rgba8_rect(&base, crate::tiles::RectI32::new(0, 0, 512, 256), 128, None)
        .expect("seed base chalk bands");

    // 1. Tooth-preserving Chalk Grain Blender across top band (y = 88)
    let chalk_blender: NativeBrushConfig = serde_json::from_value(json!({
        "size": 48.0,
        "minSizeFactor": 0.4,
        "flow": 0.85,
        "opacity": 1.0,
        "hardness": 0.55,
        "spacing": 0.08,
        "usePressure": true,
        "colorMixing": true,
        "perceptualMixing": true,
        "mixingMode": "smear",
        "amountOfPaint": 0.02,
        "densityOfPaint": 0.86,
        "colorStretch": 0.80,
        "useBlur": false,
        "surfaceTextureId": "sanded-pastel",
        "grainMappingMode": "canvas-locked",
        "grain": 0.72,
        "textureDensity": 0.72,
        "paperTextureMode": "height",
        "paperTextureScale": 1.0,
        "paperTextureEmphasizeDensity": true,
        "presetKey": "test-chalk-blender"
    }))
    .expect("deserialize chalk blender");

    let blend_pts = tablet_stroke(|t| (140.0 + t * 230.0, 88.0), 3.0, 0.55, 0.55, 44.0);
    paint_cmix_stroke(&mut renderer, &mut doc, &lid, &chalk_blender, &blend_pts, 501);

    // Measure color pulled across the x=256 boundary into x=264..310 (must shift warmer/redder than pure cream!)
    let (pulled_rgb, pulled_cov, _) = mean_region(&doc, &lid, 264, 78, 310, 98);
    assert!(pulled_cov > 0.7, "chalk blender must keep strong coverage (cov={pulled_cov:.3})");
    assert!(
        pulled_rgb[1] < 0.85 && pulled_rgb[2] < 0.72,
        "chalk blender must pull ochre pigment across seam into cream side (got {pulled_rgb:?})"
    );
    // Measure micro-tooth variance in the blended zone (proves chalk tooth survived instead of flat mush!)
    let layer = doc.layer(&lid).unwrap();
    let mut lum_sum = 0.0f64;
    let mut lum_sq = 0.0f64;
    let mut cnt = 0.0f64;
    for y in 78..98i32 {
        for x in 262..306i32 {
            let p = layer.grid.get_pixel_rgba8(x, y, None);
            let l = p[0] as f64 * 0.299 + p[1] as f64 * 0.587 + p[2] as f64 * 0.114;
            lum_sum += l;
            lum_sq += l * l;
            cnt += 1.0;
        }
    }
    let lum_mean = lum_sum / cnt;
    let lum_std = (lum_sq / cnt - lum_mean * lum_mean).max(0.0).sqrt();
    assert!(
        lum_std > 2.2,
        "chalk blender must preserve crisp dry paper tooth variation (lum_std={lum_std:.2})"
    );

    // 2. Silky 13-tap Gaussian blur blender across bottom band (y = 170)
    let blur_mop: NativeBrushConfig = serde_json::from_value(json!({
        "size": 48.0,
        "minSizeFactor": 0.4,
        "flow": 0.75,
        "opacity": 1.0,
        "hardness": 0.25,
        "spacing": 0.10,
        "usePressure": true,
        "colorMixing": true,
        "perceptualMixing": true,
        "mixingMode": "blend",
        "amountOfPaint": 0.0,
        "densityOfPaint": 0.55,
        "colorStretch": 0.55,
        "useBlur": true,
        "blurStrength": 0.80,
        "presetKey": "test-gaussian-mop"
    }))
    .expect("deserialize gaussian mop");

    let blur_pts = tablet_stroke(|t| (200.0 + t * 112.0, 170.0), 3.0, 0.7, 0.7, 46.0);
    paint_cmix_stroke(&mut renderer, &mut doc, &lid, &blur_mop, &blur_pts, 502);

    let (soft_seam, soft_cov, _) = mean_region(&doc, &lid, 250, 162, 262, 178);
    assert!(soft_cov > 0.75, "gaussian mop must preserve coverage (cov={soft_cov:.3})");
    assert!(
        soft_seam[0] > 0.75 && soft_seam[1] > 0.40 && soft_seam[1] < 0.85,
        "gaussian mop must smoothly blend seam without black fringing (got {soft_seam:?})"
    );
}

#[test]
fn test_pure_blender_preview_renders_visible_smear_dx12() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_headless_renderer(256, 64, 256, 64) else {
        return;
    };

    let chalk_blender: NativeBrushConfig = serde_json::from_value(json!({
        "size": 28.0,
        "flow": 0.85,
        "opacity": 1.0,
        "hardness": 0.55,
        "spacing": 0.08,
        "usePressure": true,
        "colorMixing": true,
        "mixingMode": "smear",
        "amountOfPaint": 0.02,
        "densityOfPaint": 0.85,
        "colorStretch": 0.78,
        "surfaceTextureId": "sanded-pastel",
        "grain": 0.68,
        "textureDensity": 0.68,
        "paperTextureMode": "height",
        "paperTextureEmphasizeDensity": true
    }))
    .expect("deserialize chalk blender preview");

    let blur_mop: NativeBrushConfig = serde_json::from_value(json!({
        "size": 30.0,
        "flow": 0.75,
        "opacity": 1.0,
        "hardness": 0.2,
        "spacing": 0.1,
        "usePressure": true,
        "colorMixing": true,
        "mixingMode": "blend",
        "amountOfPaint": 0.0,
        "densityOfPaint": 0.5,
        "colorStretch": 0.5,
        "useBlur": true,
        "blurStrength": 0.75
    }))
    .expect("deserialize blur mop preview");

    let oil_blender = natural_preset("oil-bristle-blender", [1.0, 1.0, 1.0]);

    for (label, brush) in [
        ("chalk-blender", &chalk_blender),
        ("gaussian-mop", &blur_mop),
        ("oil-bristle-blender", &oil_blender),
    ] {
        let (pw, ph, rgba) = renderer
            .render_brush_preview_rgba8(brush, 220, 48)
            .unwrap_or_else(|e| panic!("{label}: render_brush_preview_rgba8 failed: {e}"));
        assert_eq!((pw, ph), (220, 48));
        let visible_px = rgba.chunks_exact(4).filter(|p| p[3] > 24).count();
        assert!(
            visible_px > 1200,
            "{label}: pure blender preview must be visibly populated, not blank (visible_px={visible_px})"
        );
    }
}

#[test]
fn test_matte_satin_impasto_avoids_plastic_glare_and_portrait_linen_tooth_shows_dx12() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = make_headless_renderer(512, 256, 512, 256) else {
        return;
    };

    // Compare matte impasto (gloss=0.0) vs wet glossy impasto (gloss=0.95) on dark crimson paint
    let render_max_lum = |renderer: &mut GpuRenderer, gloss: f32| -> f32 {
        let mut doc = make_doc(&format!("impasto-gloss-{gloss}"), 512, 256);
        let lid = doc.layers[0].meta.id.clone();
        let mut b = natural_preset("impasto-bristle-oil", [0.45, 0.08, 0.10]);
        b.size = 64.0;
        if let Some(ref mut imp) = b.impasto {
            imp.gloss = gloss;
            imp.depth = 0.80;
            imp.relief_contrast = 0.65;
        }
        let pts = tablet_stroke(|t| (80.0 + t * 350.0, 128.0), 3.0, 0.90, 0.85, 64.0);
        paint_stroke(renderer, &mut doc, &lid, &b, &pts, 701);
        let opts = FlattenOptions {
            fill_white_background: false,
            show_checkerboard: false,
            ..Default::default()
        };
        let (_, _, rgba) = renderer
            .render_document_flattened(&doc, None, &opts)
            .expect("flatten impasto gloss doc");
        let mut max_lum = 0.0f32;
        for y in 108..148usize {
            for x in 150..360usize {
                let off = (y * 512 + x) * 4;
                if rgba[off + 3] > 200 {
                    let lum = rgba[off] as f32 * 0.2126
                        + rgba[off + 1] as f32 * 0.7152
                        + rgba[off + 2] as f32 * 0.0722;
                    max_lum = max_lum.max(lum);
                }
            }
        }
        max_lum
    };

    let matte_peak = render_max_lum(&mut renderer, 0.0);
    let glossy_peak = render_max_lum(&mut renderer, 0.95);
    assert!(
        matte_peak < 180.0,
        "matte impasto (gloss=0) must not emit harsh white plastic specular spikes (matte_peak={matte_peak:.1})"
    );
    assert!(
        glossy_peak > matte_peak + 8.0,
        "wet glossy impasto should catch brighter highlights than matte (matte={matte_peak:.1}, glossy={glossy_peak:.1})"
    );

    // Mid-pressure dry scumble on portrait-linen must visibly catch canvas tooth
    let mut doc_scumble = make_doc("portrait-linen-scumble", 512, 256);
    let lid = doc_scumble.layers[0].meta.id.clone();
    let mut scumble = natural_preset("dry-bristle-rake", [0.92, 0.84, 0.70]);
    scumble.surface_texture_id = Some("portrait-linen".to_string());
    scumble.grain = 0.72;
    scumble.texture_density = 0.72;
    if let Some(ref mut np) = scumble.natural_paint {
        np.dry_brush = 0.72;
        np.paint_load = 0.68;
    }
    let pts = tablet_stroke(|t| (80.0 + t * 350.0, 128.0), 3.0, 0.55, 0.55, 56.0);
    paint_stroke(&mut renderer, &mut doc_scumble, &lid, &scumble, &pts, 702);

    let layer = doc_scumble.layer(&lid).unwrap();
    let mut a_sum = 0.0f64;
    let mut a_sq = 0.0f64;
    let mut n = 0.0f64;
    for y in 114..142i32 {
        for x in 150..360i32 {
            let a = layer.grid.get_pixel_rgba8(x, y, None)[3] as f64;
            a_sum += a;
            a_sq += a * a;
            n += 1.0;
        }
    }
    let a_mean = a_sum / n;
    let a_std = (a_sq / n - a_mean * a_mean).max(0.0).sqrt();
    assert!(
        a_mean > 40.0 && a_std > 12.0,
        "mid-pressure portrait-linen dry scumble must visibly break over canvas tooth (mean={a_mean:.1}, std={a_std:.1})"
    );
}
