//! Phase 3 Comprehensive Unit & Headless DX12 `wgpu` Compositor Test Suite.
//!
//! Verifies:
//! - Layer tree construction, clipping chains, pass-through vs isolated folders, `AboveSliceStrategy`
//! - 3-slice baked stack cache invalidation independence across 150 layers
//! - Fritsch-Carlson cubic curves, levels, gradient-map, and color-balance LUTs
//! - Comic frame polygon ear-clipping triangulation & mitered borders
//! - Frustum culling, automatic LOD selection (0..=3), and top-left scissor projection
//! - Headless DX12 GPU pixel readback for ALL 28 blend modes (`0..=27`) against reference formulas
//! - Headless DX12 GPU clipping chains, 8-bit `mask_tiles`, pass-through vs isolated folders,
//!   comic `frame-folder` polygon clipping/fill/border, expression color (`gray`/`monochrome`),
//!   two-tone `layerColor` tint, 1-bit screentones (`circle`/`euclidean`/`line`/`diamond`),
//!   all 4 adjustment layers, layer styles (`stroke`/`dropShadow`/`outerGlow`) + LRU cache hits,
//!   3-slice cache + WYSIWYG live strokes with dirty-rect scissor, onion skins, CMYK soft proof +
//!   out-of-gamut warning, perceptual value check, and chunked (>2048px) GPU document flattening.

use crate::compositor::frame_geometry::{
    build_frame_border_triangles, frames_union_bounds, signed_polygon_area, triangulate_polygon,
};
use crate::compositor::layer_tree::{
    build_layer_tree, flatten_layer_tree_to_units, partition_layer_stack, AboveSliceStrategy,
};
use crate::compositor::lut::{
    build_adjustment_lut_rgba8, build_gradient_map_lut, build_levels_lut,
    build_monotonic_cubic_spline_lut, evaluate_color_balance_pixel, parse_adjustment_data,
};
use crate::compositor::shaders::blend_mode_to_code;
use crate::compositor::stack_cache::{
    calculate_visible_doc_bounds, doc_bounds_to_scissor, select_lod_for_zoom, DocBounds,
    LayerStackCacheTracker,
};
use crate::compositor::{
    CmykStandard, CompositorDisplayConfig, FlattenOptions, OnionSkinFrame, SoftProofConfig,
};
use crate::document::types::Point2D;
use crate::document::{
    BlendMode, CanvasColorMode, CanvasDimensions, ComicFrame, Document, ExpressionColor,
    LayerNode, LayerNodeMeta, LayerType, ToneDensityType, ToneDotShape,
};
use crate::gpu::GpuRenderer;
use crate::stroke::DabInstance;
use crate::tiles::{RectI32, SparseLayerGrid, TileFormat};
use crate::types::{CameraState, CursorConfig, SurfaceTarget, ViewportRect};
use std::collections::HashMap;

// ============================================================================
// Pure Reference Oracle for All 28 Blend Modes
// ============================================================================

fn ref_lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn ref_clip_color(mut c: [f32; 3]) -> [f32; 3] {
    let l = ref_lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    if n < 0.0 {
        for ch in &mut c {
            *ch = l + ((*ch - l) * l) / (l - n).max(0.0001);
        }
    }
    if x > 1.0 {
        for ch in &mut c {
            *ch = l + ((*ch - l) * (1.0 - l)) / (x - l).max(0.0001);
        }
    }
    [
        c[0].clamp(0.0, 1.0),
        c[1].clamp(0.0, 1.0),
        c[2].clamp(0.0, 1.0),
    ]
}

fn ref_set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - ref_lum(c);
    ref_clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn ref_sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn ref_set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let cmin = c[0].min(c[1]).min(c[2]);
    let cmax = c[0].max(c[1]).max(c[2]);
    let delta = cmax - cmin;
    if delta <= 0.0001 {
        return [0.0; 3];
    }
    [
        (c[0] - cmin) * s / delta,
        (c[1] - cmin) * s / delta,
        (c[2] - cmin) * s / delta,
    ]
}

fn ref_blend_channel(b: f32, s: f32, mode: u32) -> f32 {
    match mode {
        1 => b * s,
        2 => b + s - b * s,
        3 => {
            if b < 0.5 {
                2.0 * b * s
            } else {
                1.0 - 2.0 * (1.0 - b) * (1.0 - s)
            }
        }
        4 => b.min(s),
        5 => b.max(s),
        6 => {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s).max(0.0001)).min(1.0)
            }
        }
        7 => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s.max(0.0001)).min(1.0)
            }
        }
        8 => {
            if s < 0.5 {
                2.0 * b * s
            } else {
                1.0 - 2.0 * (1.0 - b) * (1.0 - s)
            }
        }
        9 => {
            let d = if b <= 0.25 {
                ((16.0 * b - 12.0) * b + 4.0) * b
            } else {
                b.max(0.0).sqrt()
            };
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                b + (2.0 * s - 1.0) * (d - b)
            }
        }
        10 => (b - s).abs(),
        11 => b + s - 2.0 * b * s,
        13 => (b + s - 1.0).max(0.0),
        14 => (b + s).min(1.0),
        15 => {
            if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s).max(0.0001)).min(1.0)
            }
        }
        16 => {
            if s <= 0.0001 {
                1.0
            } else {
                (b / s).clamp(0.0, 1.0)
            }
        }
        17 => {
            if s <= 0.5 {
                let s2 = 2.0 * s;
                if s2 <= 0.0 {
                    0.0
                } else if b >= 1.0 {
                    1.0
                } else {
                    1.0 - ((1.0 - b) / s2.max(0.0001)).min(1.0)
                }
            } else {
                let s2 = 2.0 * (s - 0.5);
                if s2 >= 1.0 {
                    1.0
                } else if b <= 0.0 {
                    0.0
                } else {
                    (b / (1.0 - s2).max(0.0001)).min(1.0)
                }
            }
        }
        18 => (b + 2.0 * s - 1.0).clamp(0.0, 1.0),
        19 => {
            if s <= 0.5 {
                b.min(2.0 * s)
            } else {
                b.max(2.0 * (s - 0.5))
            }
        }
        20 => {
            if b + s >= 1.0 {
                1.0
            } else {
                0.0
            }
        }
        21 => (b - s).max(0.0),
        _ => s,
    }
}

fn ref_evaluate_blend_mode(cb: [f32; 3], cs: [f32; 3], mode: BlendMode) -> [f32; 3] {
    let code = blend_mode_to_code(mode);
    match code {
        0 | 12 => cs,
        22 => {
            if ref_lum(cs) < ref_lum(cb) {
                cs
            } else {
                cb
            }
        }
        23 => {
            if ref_lum(cs) > ref_lum(cb) {
                cs
            } else {
                cb
            }
        }
        24 => ref_set_lum(ref_set_sat(cs, ref_sat(cb)), ref_lum(cb)),
        25 => ref_set_lum(ref_set_sat(cb, ref_sat(cs)), ref_lum(cb)),
        26 => ref_set_lum(cs, ref_lum(cb)),
        27 => ref_set_lum(cb, ref_lum(cs)),
        _ => [
            ref_blend_channel(cb[0], cs[0], code),
            ref_blend_channel(cb[1], cs[1], code),
            ref_blend_channel(cb[2], cs[2], code),
        ],
    }
}

fn fill_layer_rect(doc: &mut Document, layer_id: &str, rect: RectI32, rgba: [u8; 4]) {
    let mut buf = vec![0u8; (rect.width * rect.height * 4) as usize];
    for px in buf.as_chunks_mut::<4>().0 {
        *px = rgba;
    }
    doc.ingest_dirty_rect(
        layer_id,
        rect,
        &buf,
        false,
        false,
        "test",
        "fill",
        None,
        None,
        None,
    )
    .expect("ingest_dirty_rect failed");
}

fn make_empty_doc(id: &str, w: u32, h: u32) -> Document {
    let mut doc = Document::new_blank(
        id,
        "Test Doc",
        CanvasDimensions {
            width: w,
            height: h,
            dpi: 300,
        },
        CanvasColorMode::Color,
        "#00000000",
        60.0,
        20,
    );
    doc.layers.clear();
    doc.active_layer_id = None;
    doc
}

fn try_headless_renderer(w: u32, h: u32) -> Option<GpuRenderer> {
    match GpuRenderer::new_with_vram(
        SurfaceTarget::Headless {
            width: w,
            height: h,
        },
        w,
        h,
        64 * 1024 * 1024,
    ) {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("Skipping DX12 GPU test (no adapter available): {e}");
            None
        }
    }
}

fn pixel_at(rgba: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let o = ((y * w + x) * 4) as usize;
    [rgba[o], rgba[o + 1], rgba[o + 2], rgba[o + 3]]
}

// ============================================================================
// Pure Unit Tests (Layer Tree, 3-Slice Stack Cache, LUTs, Geometry, Bounds)
// ============================================================================

#[test]
fn test_layer_tree_clipping_chains_folders_and_above_strategies() {
    let make_layer = |id: &str, ltype: LayerType, blend: BlendMode, clipped: bool, parent: Option<&str>| {
        let mut meta = match ltype {
            LayerType::Folder => LayerNodeMeta::new_folder(id, id),
            _ => LayerNodeMeta::new_raster(id, id),
        };
        meta.layer_type = ltype;
        meta.blend_mode = blend;
        meta.clipped = Some(clipped);
        meta.parent_id = parent.map(String::from);
        LayerNode {
            meta,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        }
    };

    // Stack (top-to-bottom):
    // top-normal (Normal)
    // mid-mul (Multiply)
    // pt-folder (PassThrough, opacity 0.5)
    //   clip-child (clipped -> active-base)
    //   active-base (Normal)
    // iso-folder (Multiply)
    //   iso-child
    // bg (Normal)
    let mut pt_folder = make_layer("pt-folder", LayerType::Folder, BlendMode::PassThrough, false, None);
    pt_folder.meta.opacity = 0.5;
    let layers = vec![
        make_layer("top-normal", LayerType::Raster, BlendMode::Normal, false, None),
        make_layer("mid-mul", LayerType::Raster, BlendMode::Multiply, false, None),
        pt_folder,
        make_layer("clip-child", LayerType::Raster, BlendMode::Screen, true, Some("pt-folder")),
        make_layer("active-base", LayerType::Raster, BlendMode::Normal, false, Some("pt-folder")),
        make_layer("iso-folder", LayerType::Folder, BlendMode::Multiply, false, None),
        make_layer("iso-child", LayerType::Raster, BlendMode::Normal, false, Some("iso-folder")),
        make_layer("bg", LayerType::Raster, BlendMode::Normal, false, None),
    ];

    let overrides = HashMap::new();
    let tree = build_layer_tree(&layers);
    let units = flatten_layer_tree_to_units(&tree, &layers, &overrides, 1.0);
    // Bottom-to-top units: bg, iso-folder, (active-base + clip-child), mid-mul, top-normal
    assert_eq!(units.len(), 5);
    assert_eq!(layers[units[2].group.base_node.layer_index].meta.id, "active-base");
    assert_eq!(units[2].group.clipped_nodes.len(), 1);
    assert!((units[2].inherited_opacity - 0.5).abs() < 1e-5);

    // Partition around active-base -> above has [mid-mul (non-assoc), top-normal (assoc)] => Mixed!
    let part = partition_layer_stack(&layers, &overrides, Some("active-base"));
    assert_eq!(part.below_units.len(), 2);
    assert!(part.active_unit.is_some());
    assert_eq!(part.above_strategy, AboveSliceStrategy::Mixed);
    assert_eq!(part.above_dynamic_units.len(), 1);
    assert_eq!(part.above_cached_units.len(), 1);

    // Partition around mid-mul -> above has only [top-normal] => BakedNormal!
    let part2 = partition_layer_stack(&layers, &overrides, Some("mid-mul"));
    assert_eq!(part2.above_strategy, AboveSliceStrategy::BakedNormal);
    assert!(part2.above_dynamic_units.is_empty());
    assert_eq!(part2.above_cached_units.len(), 1);

    // Partition around top-normal -> Empty above!
    let part3 = partition_layer_stack(&layers, &overrides, Some("top-normal"));
    assert_eq!(part3.above_strategy, AboveSliceStrategy::Empty);

    // Single Multiply unit above active => BakedSingleBlend!
    let single_mul = vec![
        make_layer("mul-top", LayerType::Raster, BlendMode::Multiply, false, None),
        make_layer("base", LayerType::Raster, BlendMode::Normal, false, None),
    ];
    let part4 = partition_layer_stack(&single_mul, &overrides, Some("base"));
    assert_eq!(part4.above_strategy, AboveSliceStrategy::BakedSingleBlend);
    assert_eq!(part4.above_cache_blend_mode, BlendMode::Multiply);
}

#[test]
fn test_stack_cache_150_layer_3slice_invalidation_independence() {
    let mut doc = make_empty_doc("doc-150", 1920, 1080);
    for i in 0..150usize {
        let meta = LayerNodeMeta::new_raster(format!("layer-{i}"), format!("Layer {i}"));
        doc.layers.push(LayerNode {
            meta,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        });
    }
    doc.active_layer_id = Some("layer-87".to_string());

    let mut tracker = LayerStackCacheTracker::new();
    let mut display = CompositorDisplayConfig::default();
    let cam = CameraState::default();

    let e1 = tracker.evaluate(&doc, &display, 1280, 720, 1.0, &cam);
    assert!(e1.below_dirty);
    assert!(e1.above_dirty);
    tracker.commit(
        e1.below_signature,
        e1.above_signature,
        !e1.partition.above_cached_units.is_empty(),
    );

    // Painting on active layer #87 -> NEITHER below NOR above is dirty!
    doc.layer_mut("layer-87").unwrap().grid.layer_version += 1;
    let e2 = tracker.evaluate(&doc, &display, 1280, 720, 1.0, &cam);
    assert!(!e2.below_dirty, "editing active layer must NOT invalidate below_active_cache");
    assert!(!e2.above_dirty, "editing active layer must NOT invalidate above_active_cache");

    // Editing a layer strictly below active (index 120 in top-to-bottom array) -> ONLY below_dirty!
    doc.layer_mut("layer-120").unwrap().grid.layer_version += 1;
    let e3 = tracker.evaluate(&doc, &display, 1280, 720, 1.0, &cam);
    assert!(e3.below_dirty);
    assert!(!e3.above_dirty);
    tracker.commit(e3.below_signature, e3.above_signature, true);

    // Editing a layer strictly above active (index 20 in top-to-bottom array) -> ONLY above_dirty!
    doc.layer_mut("layer-20").unwrap().grid.layer_version += 1;
    let e4 = tracker.evaluate(&doc, &display, 1280, 720, 1.0, &cam);
    assert!(!e4.below_dirty);
    assert!(e4.above_dirty);
    tracker.commit(e4.below_signature, e4.above_signature, true);

    // Enabling an onion skin frame -> ONLY below_dirty!
    display.onion_skin_frames.push(OnionSkinFrame {
        layer_id: "layer-100".to_string(),
        tint: [0.0, 0.7, 1.0],
        opacity: 0.35,
    });
    let e5 = tracker.evaluate(&doc, &display, 1280, 720, 1.0, &cam);
    assert!(e5.below_dirty);
    assert!(!e5.above_dirty);
}

#[test]
fn test_adjustment_luts_and_color_balance_accuracy() {
    // 1. Fritsch-Carlson monotonic cubic spline (invert + identity)
    let id_lut = build_monotonic_cubic_spline_lut(&[(0.0, 0.0), (128.0, 128.0), (255.0, 255.0)]);
    assert_eq!(id_lut[0], 0);
    assert_eq!(id_lut[128], 128);
    assert_eq!(id_lut[255], 255);

    let inv_lut = build_monotonic_cubic_spline_lut(&[(0.0, 255.0), (255.0, 0.0)]);
    assert_eq!(inv_lut[0], 255);
    assert_eq!(inv_lut[255], 0);
    assert!((inv_lut[100] as i32 - 155).abs() <= 1);

    // 2. Levels LUT
    let lv = build_levels_lut(50.0, 200.0, 1.0, 0.0, 255.0);
    assert_eq!(lv[40], 0);
    assert_eq!(lv[210], 255);
    assert!((lv[125] as i32 - 128).abs() <= 2);

    // 3. Gradient Map LUT (linear + smooth)
    let gm = build_gradient_map_lut(&[(0.0, [0, 0, 255]), (1.0, [255, 255, 0])], true);
    assert_eq!(&gm[0..4], &[0, 0, 255, 255]);
    assert_eq!(&gm[255 * 4..256 * 4], &[255, 255, 0, 255]);

    // 4. Color Balance preserveLuminosity
    let orig = [120u8, 120, 120];
    let shifted = evaluate_color_balance_pixel(
        orig[0],
        orig[1],
        orig[2],
        [0.0, 0.0, 0.0],
        [60.0, 0.0, -60.0],
        [0.0, 0.0, 0.0],
        true,
    );
    assert!(shifted[0] > shifted[2] + 40);
    let lum_before = 0.299 * orig[0] as f32 + 0.587 * orig[1] as f32 + 0.114 * orig[2] as f32;
    let lum_after = 0.299 * shifted[0] as f32 + 0.587 * shifted[1] as f32 + 0.114 * shifted[2] as f32;
    assert!((lum_before - lum_after).abs() < 2.5);

    // 5. JSON parser round-trip
    let parsed = parse_adjustment_data(&serde_json::json!({
        "type": "curves",
        "curves": { "rgb": [[0, 255], [255, 0]] }
    }))
    .expect("curves parse failed");
    let (mode, bytes) = build_adjustment_lut_rgba8(&parsed);
    assert_eq!(mode, 0);
    assert_eq!(bytes.len(), 256 * 4);
    assert_eq!(bytes[0], 255);
}

#[test]
fn test_frame_geometry_and_frustum_scissor_math() {
    let quad = vec![
        Point2D { x: 10.0, y: 10.0 },
        Point2D { x: 110.0, y: 10.0 },
        Point2D { x: 110.0, y: 110.0 },
        Point2D { x: 10.0, y: 110.0 },
    ];
    assert!((signed_polygon_area(&quad) - 10_000.0).abs() < 1e-3);
    let tris = triangulate_polygon(&quad);
    assert_eq!(tris.len(), 6); // 2 triangles = 6 vertices
    let border = build_frame_border_triangles(&quad, 4.0, 4.0);
    assert_eq!(border.len(), 4 * 6); // 4 edges * 2 triangles * 3 verts

    let frame = ComicFrame {
        id: "f1".into(),
        layer_id: "ff1".into(),
        polygon: quad,
        border_width: 4.0,
        gutter_vertical: 10.0,
        gutter_horizontal: 10.0,
        clip_children: true,
        fill_background: Some(true),
        fill_color: Some("#ffffff".into()),
        stroke_color: Some("#000000".into()),
    };
    let bounds = frames_union_bounds(&[frame]).unwrap();
    // pad = border_width.ceil() + 4.0 = 4 + 4 = 8 => [10 - 8, 110 + 8] = [2, 118]
    assert_eq!(bounds.min_x, 2);
    assert_eq!(bounds.max_x, 118);

    assert_eq!(select_lod_for_zoom(0.08), 3);
    assert_eq!(select_lod_for_zoom(0.20), 2);
    assert_eq!(select_lod_for_zoom(0.45), 1);
    assert_eq!(select_lod_for_zoom(1.00), 0);

    let cam = CameraState {
        pan_x: 500.0,
        pan_y: 400.0,
        zoom: 1.0,
        rotation: 0.0,
        flip_x: false,
        flip_y: false,
    };
    let vis = calculate_visible_doc_bounds(1000.0, 800.0, &cam, 1000, 800);
    assert_eq!(vis, DocBounds { min_x: 0, min_y: 0, max_x: 1000, max_y: 800 });

    let sc = doc_bounds_to_scissor(
        DocBounds { min_x: 100, min_y: 50, max_x: 300, max_y: 250 },
        &cam,
        1000,
        800,
        1000,
        800,
        1.0,
        0,
    )
    .unwrap();
    // Top-left origin for wgpu!
    assert_eq!((sc.x, sc.y, sc.width, sc.height), (100, 50, 200, 200));
}

// ============================================================================
// Headless DX12 `wgpu` GPU Pixel-Readback Tests
// ============================================================================

#[test]
fn test_gpu_all_28_blend_modes_pixel_accurate() {
    let Some(mut renderer) = try_headless_renderer(64, 64) else {
        return;
    };

    let all_modes = [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::ColorDodge,
        BlendMode::ColorBurn,
        BlendMode::HardLight,
        BlendMode::SoftLight,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::PassThrough,
        BlendMode::LinearBurn,
        BlendMode::AddGlow,
        BlendMode::ColorDodgeGlow,
        BlendMode::Divide,
        BlendMode::VividLight,
        BlendMode::LinearLight,
        BlendMode::PinLight,
        BlendMode::HardMix,
        BlendMode::Subtract,
        BlendMode::DarkerColor,
        BlendMode::LighterColor,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];
    assert_eq!(all_modes.len(), 28);

    // Two distinct (backdrop, source) pairs exercising both dark (<0.5) and bright (>0.5) branches
    // (avoiding exact cb + cs == 255 knife-edge discontinuity of HardMix under f16 precision)
    let pairs: [([u8; 4], [u8; 4]); 2] = [
        ([90, 166, 204, 255], [178, 102, 56, 255]),
        ([191, 64, 115, 255], [60, 180, 220, 255]),
    ];

    for (pair_idx, &(cb_u8, cs_u8)) in pairs.iter().enumerate() {
        let cb = [
            cb_u8[0] as f32 / 255.0,
            cb_u8[1] as f32 / 255.0,
            cb_u8[2] as f32 / 255.0,
        ];
        let cs = [
            cs_u8[0] as f32 / 255.0,
            cs_u8[1] as f32 / 255.0,
            cs_u8[2] as f32 / 255.0,
        ];

        for &mode in &all_modes {
            let mut doc = make_empty_doc(&format!("doc-bm-{pair_idx}-{mode:?}"), 32, 32);
            let mut top_meta = LayerNodeMeta::new_raster("top", "Top");
            top_meta.blend_mode = mode;
            let bot_meta = LayerNodeMeta::new_raster("bot", "Bottom");
            doc.layers.push(LayerNode {
                meta: top_meta,
                grid: SparseLayerGrid::new(TileFormat::Color32Bit),
            });
            doc.layers.push(LayerNode {
                meta: bot_meta,
                grid: SparseLayerGrid::new(TileFormat::Color32Bit),
            });
            fill_layer_rect(&mut doc, "bot", RectI32::new(0, 0, 32, 32), cb_u8);
            fill_layer_rect(&mut doc, "top", RectI32::new(0, 0, 32, 32), cs_u8);

            let (w, h, rgba) = renderer
                .render_document_flattened(&doc, None, &FlattenOptions::default())
                .expect("GPU flatten failed");
            assert_eq!((w, h), (32, 32));
            let px = pixel_at(&rgba, w, 16, 16);
            assert_eq!(px[3], 255, "mode {mode:?} alpha");

            let expected = ref_evaluate_blend_mode(cb, cs, mode);
            for ch in 0..3 {
                let exp_u8 = (expected[ch].clamp(0.0, 1.0) * 255.0).round() as i32;
                let got_u8 = px[ch] as i32;
                assert!(
                    (got_u8 - exp_u8).abs() <= 3,
                    "BlendMode {mode:?} pair {pair_idx} ch {ch}: got {got_u8}, expected {exp_u8} (got={px:?}, cb={cb_u8:?}, cs={cs_u8:?})"
                );
            }
        }
    }
}

#[test]
fn test_gpu_clipping_chain_and_layer_masks() {
    let Some(mut renderer) = try_headless_renderer(128, 128) else {
        return;
    };

    let mut doc = make_empty_doc("doc-clip-mask", 128, 128);
    let mut clipped_meta = LayerNodeMeta::new_raster("clipped", "Clipped");
    clipped_meta.clipped = Some(true);
    let base_meta = LayerNodeMeta::new_raster("base", "Base");
    doc.layers.push(LayerNode {
        meta: clipped_meta,
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });
    doc.layers.push(LayerNode {
        meta: base_meta,
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });

    // Base red square [32..96, 32..96]; clipped green covers full 128×128
    fill_layer_rect(&mut doc, "base", RectI32::new(32, 32, 64, 64), [255, 0, 0, 255]);
    fill_layer_rect(&mut doc, "clipped", RectI32::new(0, 0, 128, 128), [0, 255, 0, 255]);

    let (w, _, rgba) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();
    // Inside base silhouette -> solid green
    assert_eq!(pixel_at(&rgba, w, 64, 64), [0, 255, 0, 255]);
    // Outside base silhouette -> completely transparent (clipped!)
    assert_eq!(pixel_at(&rgba, w, 10, 10)[3], 0);

    // Add 8-bit non-destructive layer mask on `base`: hide right half [64..128]
    doc.add_layer_mask("base", 255, false).unwrap();
    let hide_mask = vec![0u8; 64 * 128];
    doc.ingest_dirty_rect(
        "base",
        RectI32::new(64, 0, 64, 128),
        &hide_mask,
        true,
        false,
        "test",
        "mask",
        None,
        None,
        None,
    )
    .unwrap();

    let (w, _, rgba2) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();
    // Left half of square (48, 64) still visible & green!
    assert_eq!(pixel_at(&rgba2, w, 48, 64), [0, 255, 0, 255]);
    // Right half of square (80, 64) masked out -> transparent!
    assert_eq!(pixel_at(&rgba2, w, 80, 64)[3], 0);

    // Disable mask -> right half reappears cleanly!
    doc.layer_mut("base").unwrap().meta.mask_enabled = Some(false);
    let (w, _, rgba3) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();
    assert_eq!(pixel_at(&rgba3, w, 80, 64), [0, 255, 0, 255]);
}

#[test]
fn test_gpu_passthrough_vs_isolated_folders() {
    let Some(mut renderer) = try_headless_renderer(64, 64) else {
        return;
    };

    let build_folder_doc = |folder_blend: BlendMode| -> Document {
        let mut doc = make_empty_doc(&format!("doc-folder-{folder_blend:?}"), 64, 64);
        let mut folder = LayerNodeMeta::new_folder("folder", "Group");
        folder.blend_mode = folder_blend;
        let mut child = LayerNodeMeta::new_raster("child", "Child Mul");
        child.parent_id = Some("folder".to_string());
        child.blend_mode = BlendMode::Multiply;
        let bg = LayerNodeMeta::new_raster("bg", "Backdrop");

        doc.layers.push(LayerNode {
            meta: folder,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        });
        doc.layers.push(LayerNode {
            meta: child,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        });
        doc.layers.push(LayerNode {
            meta: bg,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        });

        fill_layer_rect(&mut doc, "bg", RectI32::new(0, 0, 64, 64), [200, 100, 100, 255]);
        fill_layer_rect(&mut doc, "child", RectI32::new(0, 0, 64, 64), [100, 200, 100, 255]);
        doc
    };

    // PassThrough: child multiplies directly against bg -> R = 200*100/255 ≈ 78, G = 100*200/255 ≈ 78
    let pt_doc = build_folder_doc(BlendMode::PassThrough);
    let (w, _, pt_rgba) = renderer
        .render_document_flattened(&pt_doc, None, &FlattenOptions::default())
        .unwrap();
    let pt_px = pixel_at(&pt_rgba, w, 32, 32);
    assert!((pt_px[0] as i32 - 78).abs() <= 3 && (pt_px[1] as i32 - 78).abs() <= 3, "PassThrough got {pt_px:?}");

    // Isolated Normal folder: child multiplies onto transparent folder interior -> pure child color [100, 200, 100],
    // then folder composites Normal over bg -> [100, 200, 100]!
    let iso_doc = build_folder_doc(BlendMode::Normal);
    let (w, _, iso_rgba) = renderer
        .render_document_flattened(&iso_doc, None, &FlattenOptions::default())
        .unwrap();
    let iso_px = pixel_at(&iso_rgba, w, 32, 32);
    assert!(
        (iso_px[0] as i32 - 100).abs() <= 3 && (iso_px[1] as i32 - 200).abs() <= 3,
        "Isolated folder got {iso_px:?}"
    );
}

#[test]
fn test_gpu_comic_frame_folder_clipping_fill_and_border() {
    let Some(mut renderer) = try_headless_renderer(160, 160) else {
        return;
    };

    let mut doc = make_empty_doc("doc-comic-frame", 160, 160);
    let mut ff_meta = LayerNodeMeta::new_folder("ff-1", "Manga Panel");
    ff_meta.layer_type = LayerType::FrameFolder;
    ff_meta.blend_mode = BlendMode::Normal;
    ff_meta.comic_frames = Some(vec![ComicFrame {
        id: "frame-1".into(),
        layer_id: "ff-1".into(),
        polygon: vec![
            Point2D { x: 40.0, y: 40.0 },
            Point2D { x: 120.0, y: 40.0 },
            Point2D { x: 120.0, y: 120.0 },
            Point2D { x: 40.0, y: 120.0 },
        ],
        border_width: 6.0,
        gutter_vertical: 10.0,
        gutter_horizontal: 10.0,
        clip_children: true,
        fill_background: Some(true),
        fill_color: Some("#ffffff".into()),
        stroke_color: Some("#000000".into()),
    }]);

    let mut art_meta = LayerNodeMeta::new_raster("art", "Panel Art");
    art_meta.parent_id = Some("ff-1".into());

    doc.layers.push(LayerNode {
        meta: ff_meta,
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });
    doc.layers.push(LayerNode {
        meta: art_meta,
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });

    // Paint bright blue across the ENTIRE canvas inside the frame folder
    fill_layer_rect(&mut doc, "art", RectI32::new(0, 0, 160, 160), [0, 128, 255, 255]);

    let (w, _, rgba) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();

    // Outside panel polygon -> clipped completely to transparent!
    assert_eq!(pixel_at(&rgba, w, 10, 10)[3], 0);
    // Inside panel interior -> blue child artwork!
    assert_eq!(pixel_at(&rgba, w, 80, 80), [0, 128, 255, 255]);
    // Right on panel border edge (40, 80) -> crisp black mitered border drawn ON TOP of child!
    let border_px = pixel_at(&rgba, w, 40, 80);
    assert!(
        border_px[0] < 15 && border_px[1] < 15 && border_px[2] < 15 && border_px[3] > 240,
        "Expected black comic frame border, got {border_px:?}"
    );
}

#[test]
fn test_gpu_expression_color_tint_and_screentones() {
    let Some(mut renderer) = try_headless_renderer(128, 128) else {
        return;
    };

    // 1. Expression Color Gray + Monochrome + expressWhite toggle + Layer Color Tint
    let mut doc = make_empty_doc("doc-expr", 64, 64);
    let mut meta = LayerNodeMeta::new_raster("l1", "Expr");
    meta.expression_color = Some(ExpressionColor::Gray);
    doc.layers.push(LayerNode {
        meta,
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });
    fill_layer_rect(&mut doc, "l1", RectI32::new(0, 0, 32, 64), [255, 0, 0, 255]); // lum ~ 0.299
    fill_layer_rect(&mut doc, "l1", RectI32::new(32, 0, 32, 64), [240, 240, 240, 255]);

    let (w, _, gray_rgba) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();
    let g_left = pixel_at(&gray_rgba, w, 16, 32);
    assert_eq!(g_left[0], g_left[1]);
    assert_eq!(g_left[1], g_left[2]);
    assert!((g_left[0] as i32 - 76).abs() <= 3, "Gray red got {g_left:?}");

    // Monochrome threshold 128: left (<0.5) -> black, right (>0.5) -> white
    {
        let m = &mut doc.layer_mut("l1").unwrap().meta;
        m.expression_color = Some(ExpressionColor::Monochrome);
        m.mono_threshold = Some(128);
        m.mono_express_black = Some(true);
        m.mono_express_white = Some(true);
    }
    let (w, _, mono_rgba) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();
    assert_eq!(pixel_at(&mono_rgba, w, 16, 32), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&mono_rgba, w, 48, 32), [255, 255, 255, 255]);

    // Turn off white expression -> right side discards to transparent!
    doc.layer_mut("l1").unwrap().meta.mono_express_white = Some(false);
    let (w, _, mono_no_white) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();
    assert_eq!(pixel_at(&mono_no_white, w, 16, 32), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&mono_no_white, w, 48, 32)[3], 0);

    // Two-tone Layer Color Tint: black -> #ff0000, white -> #0000ff
    {
        let m = &mut doc.layer_mut("l1").unwrap().meta;
        m.mono_express_white = Some(true);
        m.layer_color_enabled = Some(true);
        m.layer_color = Some("#ff0000".into());
        m.layer_sub_color = Some("#0000ff".into());
    }
    let (w, _, tint_rgba) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();
    assert_eq!(pixel_at(&tint_rgba, w, 16, 32), [255, 0, 0, 255]);
    assert_eq!(pixel_at(&tint_rgba, w, 48, 32), [0, 0, 255, 255]);

    // 2. Screentone Halftone across all 4 dot shapes (Circle, Euclidean, Line, Diamond)
    for shape in [
        ToneDotShape::Circle,
        ToneDotShape::Euclidean,
        ToneDotShape::Line,
        ToneDotShape::Diamond,
    ] {
        let mut tdoc = make_empty_doc(&format!("doc-tone-{shape:?}"), 128, 128);
        let mut tmeta = LayerNodeMeta::new_raster("tone", "Tone");
        tmeta.tone_enabled = Some(true);
        tmeta.tone_frequency = Some(30.0); // 10 px cell at 300 DPI
        tmeta.tone_angle = Some(45.0);
        tmeta.tone_dot_shape = Some(shape);
        tmeta.tone_density = Some(45.0);
        tmeta.tone_density_type = Some(ToneDensityType::Specified);
        tdoc.layers.push(LayerNode {
            meta: tmeta,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        });
        fill_layer_rect(&mut tdoc, "tone", RectI32::new(0, 0, 128, 128), [0, 0, 0, 255]);

        let (_, _, tone_rgba) = renderer
            .render_document_flattened(&tdoc, None, &FlattenOptions::default())
            .unwrap();
        let mut ink_count = 0usize;
        let mut empty_count = 0usize;
        for px in tone_rgba.as_chunks::<4>().0 {
            if px[3] > 200 {
                ink_count += 1;
            } else if px[3] < 20 {
                empty_count += 1;
            }
        }
        let total = 128 * 128;
        let ratio = ink_count as f32 / total as f32;
        assert!(
            ink_count > 1000 && empty_count > 1000 && (ratio - 0.45).abs() < 0.12,
            "Screentone {shape:?}: expected ~45% 1-bit ink coverage, got ink={ink_count}, empty={empty_count}, ratio={ratio:.3}"
        );
    }
}

#[test]
fn test_gpu_adjustment_layers_all_4_types() {
    let Some(mut renderer) = try_headless_renderer(64, 64) else {
        return;
    };

    let run_adj = |renderer: &mut GpuRenderer,
                   id: &str,
                   base_rgba: [u8; 4],
                   adj_json: serde_json::Value|
     -> [u8; 4] {
        let mut doc = make_empty_doc(id, 32, 32);
        let mut adj = LayerNodeMeta::new_raster("adj", "Adj");
        adj.layer_type = LayerType::Adjustment;
        adj.adjustment_data = Some(adj_json);
        let base = LayerNodeMeta::new_raster("base", "Base");
        doc.layers.push(LayerNode {
            meta: adj,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        });
        doc.layers.push(LayerNode {
            meta: base,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        });
        fill_layer_rect(&mut doc, "base", RectI32::new(0, 0, 32, 32), base_rgba);
        let (w, _, rgba) = renderer
            .render_document_flattened(&doc, None, &FlattenOptions::default())
            .unwrap();
        pixel_at(&rgba, w, 16, 16)
    };

    // 1. Curves (invert RGB)
    let curves_px = run_adj(
        &mut renderer,
        "doc-adj-curves",
        [50, 100, 200, 255],
        serde_json::json!({ "type": "curves", "curves": { "rgb": [[0, 255], [255, 0]] } }),
    );
    assert!(
        (curves_px[0] as i32 - 205).abs() <= 3
            && (curves_px[1] as i32 - 155).abs() <= 3
            && (curves_px[2] as i32 - 55).abs() <= 3,
        "Curves invert got {curves_px:?}"
    );

    // 2. Levels (blackPoint 64, whitePoint 192 -> 128 stays ~128, 32 clamps to 0, 220 clamps to 255)
    let lv_low = run_adj(
        &mut renderer,
        "doc-adj-lv-low",
        [32, 128, 220, 255],
        serde_json::json!({ "type": "levels", "blackPoint": 64, "whitePoint": 192, "gamma": 1.0, "outputMin": 0, "outputMax": 255, "channel": "rgb" }),
    );
    assert!(lv_low[0] <= 2 && (lv_low[1] as i32 - 128).abs() <= 3 && lv_low[2] >= 253, "Levels got {lv_low:?}");

    // 3. Gradient Map (dark -> blue, bright -> yellow)
    let gm_dark = run_adj(
        &mut renderer,
        "doc-adj-gm-dark",
        [10, 10, 10, 255],
        serde_json::json!({
            "type": "gradient-map",
            "interpolation": "linear",
            "stops": [{ "position": 0.0, "color": "#0000ff" }, { "position": 1.0, "color": "#ffff00" }]
        }),
    );
    assert!(gm_dark[2] > 230 && gm_dark[0] < 20, "GradientMap dark got {gm_dark:?}");

    // 4. Color Balance (shift midtones toward warm red + preserveLuminosity)
    let cb_px = run_adj(
        &mut renderer,
        "doc-adj-cb",
        [128, 128, 128, 255],
        serde_json::json!({
            "type": "color-balance",
            "shadows": [0, 0, 0],
            "midtones": [80, 0, -80],
            "highlights": [0, 0, 0],
            "preserveLuminosity": true
        }),
    );
    assert!(cb_px[0] > cb_px[2] + 60, "ColorBalance warm shift got {cb_px:?}");
    let lum = 0.299 * cb_px[0] as f32 + 0.587 * cb_px[1] as f32 + 0.114 * cb_px[2] as f32;
    assert!((lum - 128.0).abs() < 4.0, "ColorBalance preserveLuminosity got lum={lum}, px={cb_px:?}");
}

#[test]
fn test_gpu_layer_styles_and_lru_cache_hits() {
    let Some(mut renderer) = try_headless_renderer(256, 256) else {
        return;
    };

    let mut doc = make_empty_doc("doc-styles", 256, 256);
    let mut meta = LayerNodeMeta::new_raster("styled", "Styled");
    meta.styles = Some(serde_json::json!({
        "stroke": { "enabled": true, "size": 8, "color": "#ff0000", "opacity": 1.0, "position": "outside" },
        "dropShadow": { "enabled": true, "color": "#0000ff", "opacity": 0.9, "offsetX": 20, "offsetY": 20, "blur": 4, "spread": 0 },
        "outerGlow": { "enabled": true, "color": "#00ff00", "opacity": 0.8, "blur": 12, "spread": 0 }
    }));
    doc.layers.push(LayerNode {
        meta,
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });
    fill_layer_rect(&mut doc, "styled", RectI32::new(80, 80, 64, 64), [255, 255, 255, 255]);

    let (w, _, rgba) = renderer
        .render_document_flattened(&doc, None, &FlattenOptions::default())
        .unwrap();
    // Square center (112, 112) -> white layer body
    assert_eq!(pixel_at(&rgba, w, 112, 112), [255, 255, 255, 255]);
    // 4px outside left edge (76, 112) -> red outside stroke!
    let stroke_px = pixel_at(&rgba, w, 76, 112);
    assert!(stroke_px[0] > 200 && stroke_px[2] < 40 && stroke_px[3] > 200, "Stroke got {stroke_px:?}");
    // Offset (+20, +20) beyond bottom-right (154, 154) -> blue drop shadow!
    let shadow_px = pixel_at(&rgba, w, 154, 154);
    assert!(shadow_px[2] > 100 && shadow_px[3] > 80, "DropShadow got {shadow_px:?}");

    // Verify LRU StyledLayerCache hits when rendering viewport twice identically
    let vp = ViewportRect { x_px: 0, y_px: 0, width_px: 256, height_px: 256, dpr: 1.0 };
    let cam = CameraState { pan_x: 128.0, pan_y: 128.0, zoom: 1.0, ..Default::default() };
    let display = CompositorDisplayConfig { layer_stack_caching: false, ..Default::default() };
    renderer.render_document_frame(&doc, None, &display, &vp, &cam, &[], false, false, &CursorConfig::default(), None, true);
    let (hits1, rebuilds1) = renderer.compositor().styled_cache_stats();
    assert_eq!(rebuilds1, 1);
    renderer.render_document_frame(&doc, None, &display, &vp, &cam, &[], false, false, &CursorConfig::default(), None, true);
    let (hits2, rebuilds2) = renderer.compositor().styled_cache_stats();
    assert_eq!(rebuilds2, 1, "Unchanged styled layer must NOT rebuild blur/style passes");
    assert_eq!(hits2, hits1 + 1, "Styled layer cache hit must increment");
}

#[test]
fn test_gpu_3slice_cache_live_stroke_display_passes_and_chunked_flatten() {
    let Some(mut renderer) = try_headless_renderer(256, 256) else {
        return;
    };

    let mut doc = make_empty_doc("doc-3slice", 256, 256);
    let mut upper_mul = LayerNodeMeta::new_raster("upper", "Upper Blue Multiply");
    upper_mul.blend_mode = BlendMode::Multiply;
    let active = LayerNodeMeta::new_raster("active", "Active");
    let onion = LayerNodeMeta::new_raster("onion-cel", "Onion Cel");
    let bottom = LayerNodeMeta::new_raster("bottom", "Bottom White");

    for m in [upper_mul, active, onion, bottom] {
        doc.layers.push(LayerNode {
            meta: m,
            grid: SparseLayerGrid::new(TileFormat::Color32Bit),
        });
    }
    doc.active_layer_id = Some("active".into());

    fill_layer_rect(&mut doc, "bottom", RectI32::new(0, 0, 256, 256), [255, 255, 255, 255]);
    fill_layer_rect(&mut doc, "upper", RectI32::new(0, 0, 256, 256), [128, 128, 255, 255]);
    fill_layer_rect(&mut doc, "onion-cel", RectI32::new(10, 10, 40, 40), [0, 0, 0, 255]);

    let vp = ViewportRect { x_px: 0, y_px: 0, width_px: 256, height_px: 256, dpr: 1.0 };
    let cam = CameraState { pan_x: 128.0, pan_y: 128.0, zoom: 1.0, ..Default::default() };
    let mut display = CompositorDisplayConfig {
        show_checkerboard: false,
        layer_stack_caching: true,
        ..Default::default()
    };
    // Hide onion cel as regular layer via animation override, show it ONLY as cyan onion skin!
    display.cel_visibility_overrides.insert("onion-cel".into(), false);
    display.onion_skin_frames.push(OnionSkinFrame {
        layer_id: "onion-cel".into(),
        tint: [0.0, 1.0, 1.0],
        opacity: 0.5,
    });

    // Frame 1: builds below & above 3-slice caches
    renderer.render_document_frame(&doc, None, &display, &vp, &cam, &[], false, false, &CursorConfig::default(), None, true);
    let st1 = renderer.stack_cache_stats();
    assert_eq!(st1.below_rebuilds, 1);
    assert_eq!(st1.above_rebuilds, 1);

    // Frame 2 & 3: stream live red brush dabs onto `active` (dirty-rect scissor path!)
    let dab1 = [DabInstance {
        center_doc: [128.0, 128.0],
        radius_doc: 24.0,
        hardness: 1.0,
        color_rgba: [1.0, 0.0, 0.0, 1.0],
    }];
    renderer.render_document_frame(&doc, None, &display, &vp, &cam, &dab1, false, true, &CursorConfig::default(), None, true);
    let dab2 = [DabInstance {
        center_doc: [140.0, 128.0],
        radius_doc: 24.0,
        hardness: 1.0,
        color_rgba: [1.0, 0.0, 0.0, 1.0],
    }];
    renderer.render_document_frame(&doc, None, &display, &vp, &cam, &dab2, false, true, &CursorConfig::default(), None, true);

    let st3 = renderer.stack_cache_stats();
    assert_eq!(st3.below_rebuilds, 1, "Live strokes must NOT rebuild below_active_cache");
    assert_eq!(st3.above_rebuilds, 1, "Live strokes must NOT rebuild above_active_cache");
    assert!(st3.cache_hits >= 2, "Expected 3-slice cache hits during live stroke, got {st3:?}");

    // Verify WYSIWYG in-stack compositing: live red dab at (140, 128) UNDERNEATH upper Multiply (128,128,255)
    // yields dark red (~128, 0, 0) instead of raw bright red (255, 0, 0)!
    let (w, _, vp_rgba) = renderer.readback_headless_rgba8().unwrap();
    let dab_px = pixel_at(&vp_rgba, w, 140, 128);
    assert!(
        (dab_px[0] as i32 - 128).abs() <= 6 && dab_px[1] <= 6 && dab_px[2] <= 6,
        "Live stroke must composite in-stack underneath upper Multiply layer! got {dab_px:?}"
    );
    // Verify onion skin tinted cyan ghost at (25, 25)
    let onion_px = pixel_at(&vp_rgba, w, 25, 25);
    assert!(onion_px[1] > onion_px[0] + 20, "Expected cyan onion skin tint, got {onion_px:?}");

    renderer.clear_live_stroke();

    // Display pass: Value Check (linear-Rec.709 perceptual grayscale) + CMYK Soft Proof + Gamut Warning
    let mut color_doc = make_empty_doc("doc-display-passes", 128, 128);
    let cmeta = LayerNodeMeta::new_raster("c", "Color");
    color_doc.layers.push(LayerNode {
        meta: cmeta,
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });
    // Left: pure neon green (0, 255, 0) [out of CMYK gamut!]; right: pure blue (0, 0, 255)
    fill_layer_rect(&mut color_doc, "c", RectI32::new(0, 0, 64, 128), [0, 255, 0, 255]);
    fill_layer_rect(&mut color_doc, "c", RectI32::new(64, 0, 64, 128), [0, 0, 255, 255]);

    // Value check ON -> equal RGB channels, and green has much higher perceptual luminance than blue!
    let (_, _, vc_rgba) = renderer
        .render_document_flattened(
            &color_doc,
            None,
            &FlattenOptions {
                fill_white_background: true,
                apply_value_check: true,
                ..Default::default()
            },
        )
        .unwrap();
    let vc_g = pixel_at(&vc_rgba, 128, 32, 64);
    let vc_b = pixel_at(&vc_rgba, 128, 96, 64);
    assert!((vc_g[0] as i32 - vc_g[1] as i32).abs() <= 1 && (vc_g[1] as i32 - vc_g[2] as i32).abs() <= 1);
    assert!(vc_g[0] > vc_b[0] + 100, "Perceptual luminance green ({vc_g:?}) must exceed blue ({vc_b:?})");

    // Soft Proof + Gamut Warning across all 3 standards -> neon green triggers gamut warning color (#ff00ff)!
    for standard in [
        CmykStandard::JapanColor2001,
        CmykStandard::UsWebCoatedSwop,
        CmykStandard::IsoCoatedV2,
    ] {
        let (_, _, sp_rgba) = renderer
            .render_document_flattened(
                &color_doc,
                None,
                &FlattenOptions {
                    fill_white_background: true,
                    apply_soft_proof: true,
                    soft_proof: SoftProofConfig {
                        enabled: true,
                        standard,
                        gamut_warning: true,
                        gamut_warning_color: "#ff00ff".into(),
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        let warn_px = pixel_at(&sp_rgba, 128, 32, 64);
        assert!(
            warn_px[0] > 240 && warn_px[1] < 15 && warn_px[2] > 240,
            "CMYK Soft Proof {standard:?} gamut warning should flag neon green as #ff00ff, got {warn_px:?}"
        );
    }

    // Chunked (>2048px) seamless document flatten across chunk boundary x = 2048
    let mut wide_doc = make_empty_doc("doc-chunked", 2400, 128);
    wide_doc.layers.push(LayerNode {
        meta: LayerNodeMeta::new_raster("wide", "Wide"),
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });
    fill_layer_rect(&mut wide_doc, "wide", RectI32::new(0, 0, 2400, 128), [42, 180, 99, 255]);
    let (ww, wh, wide_rgba) = renderer
        .render_document_flattened(&wide_doc, None, &FlattenOptions::default())
        .unwrap();
    assert_eq!((ww, wh), (2400, 128));
    assert_eq!(pixel_at(&wide_rgba, ww, 2047, 64), [42, 180, 99, 255]);
    assert_eq!(pixel_at(&wide_rgba, ww, 2048, 64), [42, 180, 99, 255]);
    assert_eq!(pixel_at(&wide_rgba, ww, 2399, 64), [42, 180, 99, 255]);
}
