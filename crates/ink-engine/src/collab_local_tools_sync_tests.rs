//! Phase 3 collaboration sync for non-brush local tools: every tool mutates the author's
//! document, `probe_layer_pixels` / `diff_layer_pixels` report the exact changed tiles (emptied
//! tiles included), `encode_layer_tile_packets(.., Some(coords))` ships them and
//! `apply_tile_delta_packet` on a peer must leave both documents byte-identical. Emptied tiles
//! must travel as `TILE_CODEC_EMPTY` tombstones.

use crate::collab::{
    apply_tile_delta_packet, diff_layer_pixels, encode_layer_tile_packets, probe_layer_pixels,
    LocalPixelChange, TILE_CODEC_EMPTY,
};
use crate::document::{CanvasColorMode, CanvasDimensions, Document, LayerNodeMeta};
use crate::gpu::GpuRenderer;
use crate::selection::{
    clear_selection_pixels, cut_selection, fill_selection_color, select_rect,
    SelectionCombineMode,
};
use crate::tiles::{RectI32, TileCoord, TILE_SIZE};
use crate::tools::{
    apply_image_op_to_document, commit_gradient_to_document, commit_shape_to_document,
    flood_fill_document, FloodFillParams, GradientParams, ImageOpSpec, LiquifyMode,
    LiquifySettings, LiquifyStepParams, ShapeParams, TransformMode, TransformUpdatePayload,
};
use crate::types::SurfaceTarget;

const W: u32 = 512;
const H: u32 = 512;
/// Byte offset of the codec in a wire tile packet (`tx i32, ty i32, fmt u8, version u32, codec u8`).
const CODEC_OFFSET: usize = 13;

fn new_doc() -> Document {
    // Same doc id on both sides so the generated layer ids match (as in a real session).
    Document::new_blank(
        "doc-tools",
        "Tools",
        CanvasDimensions {
            width: W,
            height: H,
            dpi: 72,
        },
        CanvasColorMode::Color,
        "transparent",
        60.0,
        50,
    )
}

fn pair() -> (Document, Document, String) {
    let host = new_doc();
    let peer = new_doc();
    let lid = host.active_layer_id.clone().expect("active layer");
    assert_eq!(peer.active_layer_id.as_deref(), Some(lid.as_str()));
    (host, peer, lid)
}

/// Writes the same solid rect on both documents (shared starting state, no history).
fn seed_rect(docs: [&mut Document; 2], lid: &str, rect: RectI32, px: [u8; 4]) {
    let mut bytes = Vec::with_capacity((rect.width * rect.height * 4) as usize);
    for _ in 0..(rect.width * rect.height) {
        bytes.extend_from_slice(&px);
    }
    for doc in docs {
        doc.layer_mut(lid)
            .unwrap()
            .grid
            .write_rgba8_rect(&bytes, rect, 128, None)
            .expect("seed write");
    }
}

fn read_all(doc: &Document, lid: &str) -> Vec<u8> {
    doc.layer(lid)
        .unwrap()
        .grid
        .read_rgba8_rect(RectI32::new(0, 0, W, H), false, None)
        .unwrap()
}

fn populated(doc: &Document, lid: &str) -> Vec<TileCoord> {
    let mut v: Vec<TileCoord> = doc.layer(lid).unwrap().grid.tiles.keys().copied().collect();
    v.sort_by_key(|c| (c.ty, c.tx));
    v
}

fn assert_identical(a: &Document, b: &Document, lid: &str) {
    assert_eq!(populated(a, lid), populated(b, lid), "tile sets differ on {lid}");
    assert!(read_all(a, lid) == read_all(b, lid), "pixels differ on {lid}");
}

/// Ships `change` from `src` to `dst` exactly like the app does; returns the tombstone count.
/// Every tile the author no longer holds must go out as an EMPTY tombstone.
fn mirror(src: &Document, dst: &mut Document, change: &LocalPixelChange) -> usize {
    let mut tombstones = 0;
    for (lid, coords) in &change.changed_tiles {
        let packets = encode_layer_tile_packets(src, lid, Some(coords), None).expect("encode");
        assert_eq!(packets.len(), coords.len(), "one packet per changed tile");
        let grid = &src.layer(lid).unwrap().grid;
        for (pkt, coord) in packets.iter().zip(coords) {
            let is_empty = pkt[CODEC_OFFSET] == TILE_CODEC_EMPTY;
            assert_eq!(
                is_empty,
                !grid.tiles.contains_key(coord),
                "tile {coord:?} of {lid}: EMPTY codec iff the author has no tile"
            );
            if is_empty {
                tombstones += 1;
            }
            apply_tile_delta_packet(dst, lid, pkt, true, None).expect("apply");
        }
    }
    tombstones
}

/// Runs `op` on the host between a probe and a diff, mirrors the change and checks convergence.
fn run_and_mirror(
    host: &mut Document,
    peer: &mut Document,
    lid: &str,
    op: impl FnOnce(&mut Document),
) -> (LocalPixelChange, usize) {
    let probe = probe_layer_pixels(host, None);
    op(host);
    let change = diff_layer_pixels(host, &probe, None);
    assert!(!change.is_empty(), "the tool must report changed tiles");
    let tombstones = mirror(host, peer, &change);
    assert_identical(host, peer, lid);
    (change, tombstones)
}

fn sorted(mut v: Vec<TileCoord>) -> Vec<TileCoord> {
    v.sort_by_key(|c| (c.ty, c.tx));
    v
}

// ----------------------------------------------------------------------------
// CPU tools
// ----------------------------------------------------------------------------

#[test]
fn flood_fill_syncs_exact_tiles() {
    let (mut host, mut peer, lid) = pair();
    let params: FloodFillParams = serde_json::from_value(serde_json::json!({
        "x": 10, "y": 10, "color": "#ff0000", "tolerance": 0, "antiAlias": false,
        "referMode": "refer-active", "layerId": lid
    }))
    .expect("flood params");
    let (change, tombstones) = run_and_mirror(&mut host, &mut peer, &lid, |d| {
        let r = flood_fill_document(d, &params, None).expect("flood fill");
        assert!(r.modified);
    });
    // An empty transparent layer: the fill covers the whole canvas (2x2 tiles).
    assert_eq!(change.changed_tiles.get(&lid).map(|v| v.len()), Some(4));
    assert_eq!(tombstones, 0);
}

#[test]
fn gradient_syncs_exact_tiles() {
    let (mut host, mut peer, lid) = pair();
    let params: GradientParams = serde_json::from_value(serde_json::json!({
        "stops": [
            { "position": 0.0, "color": "#000000" },
            { "position": 1.0, "color": "#00ff00" }
        ],
        "start": [0.0, 0.0],
        "end": [512.0, 512.0],
        "layerId": lid
    }))
    .expect("gradient params");
    let (change, _) = run_and_mirror(&mut host, &mut peer, &lid, |d| {
        let r = commit_gradient_to_document(d, &params, None).expect("gradient");
        assert!(r.modified);
    });
    assert_eq!(change.changed_tiles.get(&lid).map(|v| v.len()), Some(4));
}

#[test]
fn shape_syncs_only_touched_tiles() {
    let (mut host, mut peer, lid) = pair();
    // A filled rectangle entirely inside tile (1, 1).
    let params: ShapeParams = serde_json::from_value(serde_json::json!({
        "kind": "rectangle",
        "mode": "fill",
        "start": [300.0, 300.0],
        "end": [400.0, 400.0],
        "fillColor": "#0000ff",
        "layerId": lid
    }))
    .expect("shape params");
    let (change, _) = run_and_mirror(&mut host, &mut peer, &lid, |d| {
        let r = commit_shape_to_document(d, &params, None).expect("shape");
        assert!(r.modified);
    });
    assert_eq!(change.changed_tiles.get(&lid), Some(&vec![TileCoord::new(1, 1)]));
}

#[test]
fn filter_and_tonal_sync_exact_tiles() {
    let (mut host, mut peer, lid) = pair();
    seed_rect([&mut host, &mut peer], &lid, RectI32::new(20, 20, 100, 100), [200, 40, 40, 255]);
    let tonal: ImageOpSpec = serde_json::from_value(serde_json::json!({
        "category": "tonal",
        "tonal": { "kind": "brightness-contrast", "brightness": 40.0, "contrast": 10.0 }
    }))
    .expect("tonal spec");
    let (change, _) = run_and_mirror(&mut host, &mut peer, &lid, |d| {
        let r = apply_image_op_to_document(d, Some(&lid), &tonal, None).expect("tonal");
        assert!(r.modified);
    });
    assert_eq!(change.changed_tiles.get(&lid), Some(&vec![TileCoord::new(0, 0)]));

    let invert: ImageOpSpec = serde_json::from_value(serde_json::json!({
        "category": "tonal",
        "tonal": { "kind": "reverse-gradient" }
    }))
    .expect("reverse gradient spec");
    run_and_mirror(&mut host, &mut peer, &lid, |d| {
        let r = apply_image_op_to_document(d, Some(&lid), &invert, None).expect("invert");
        assert!(r.modified);
    });
}

#[test]
fn selection_clear_cut_and_fill_sync_with_tombstones() {
    let (mut host, mut peer, lid) = pair();
    // Content in tiles (0,0) and (1,0).
    seed_rect([&mut host, &mut peer], &lid, RectI32::new(0, 0, 512, 256), [10, 120, 30, 255]);

    // Clear exactly tile (0,0): it becomes empty on the author -> tombstone.
    select_rect(&mut host, RectI32::new(0, 0, 256, 256), SelectionCombineMode::Replace);
    let (change, tombstones) = run_and_mirror(&mut host, &mut peer, &lid, |d| {
        let r = clear_selection_pixels(d, &lid, None).expect("clear");
        assert!(r.modified);
    });
    assert_eq!(change.changed_tiles.get(&lid), Some(&vec![TileCoord::new(0, 0)]));
    assert_eq!(tombstones, 1, "cleared tile travels as an EMPTY tombstone");

    // Cut exactly tile (1,0): another tombstone, the layer is empty afterwards.
    select_rect(&mut host, RectI32::new(256, 0, 256, 256), SelectionCombineMode::Replace);
    let (change, tombstones) = run_and_mirror(&mut host, &mut peer, &lid, |d| {
        let clip = cut_selection(d, &lid, None).expect("cut");
        assert!(clip.is_some());
    });
    assert_eq!(change.changed_tiles.get(&lid), Some(&vec![TileCoord::new(1, 0)]));
    assert_eq!(tombstones, 1);
    assert!(populated(&peer, &lid).is_empty());

    // Fill a selection straddling all four tiles.
    select_rect(&mut host, RectI32::new(200, 200, 100, 100), SelectionCombineMode::Replace);
    let (change, tombstones) = run_and_mirror(&mut host, &mut peer, &lid, |d| {
        let r = fill_selection_color(d, &lid, [255, 255, 0, 255], 1.0, None).expect("fill");
        assert!(r.modified);
    });
    assert_eq!(change.changed_tiles.get(&lid).map(|v| v.len()), Some(4));
    assert_eq!(tombstones, 0);
}

#[test]
fn merge_down_syncs_destination_tiles_and_reports_removed_source() {
    let mut host = new_doc();
    let mut peer = new_doc();
    let low = host.active_layer_id.clone().unwrap();
    for doc in [&mut host, &mut peer] {
        let idx = doc.layer_index(&low).unwrap();
        doc.add_layer(
            LayerNodeMeta::new_raster("top".to_string(), "Top".to_string()),
            Some(idx),
            false,
            false,
        );
    }
    let below = {
        let idx = host.layer_index("top").unwrap();
        host.layers
            .iter()
            .enumerate()
            .find(|(i, l)| *i != idx && l.meta.id == low)
            .map(|(_, l)| l.meta.id.clone())
            .unwrap()
    };
    seed_rect([&mut host, &mut peer], &low, RectI32::new(0, 0, 100, 100), [0, 0, 255, 255]);
    seed_rect([&mut host, &mut peer], "top", RectI32::new(300, 300, 50, 50), [255, 0, 0, 255]);

    let probe = probe_layer_pixels(&host, None);
    let (dst, src) = host.merge_down("top", None).expect("merge down");
    assert_eq!(src, "top");
    assert_eq!(dst, below);
    let change = diff_layer_pixels(&host, &probe, None);
    assert_eq!(change.removed_layer_ids, vec!["top".to_string()]);
    assert!(!change.changed_tiles.contains_key("top"), "removed layer ships no tiles");
    assert_eq!(change.changed_tiles.get(&dst), Some(&vec![TileCoord::new(1, 1)]));

    // Peer: the layer tree diff deletes the source layer, the tile stream updates the target.
    peer.delete_layer("top", false).expect("peer delete");
    mirror(&host, &mut peer, &change);
    assert_identical(&host, &peer, &dst);
    assert!(peer.layer("top").is_none());
}

// ----------------------------------------------------------------------------
// GPU tools (skipped without an adapter)
// ----------------------------------------------------------------------------

fn headless_renderer() -> Option<GpuRenderer> {
    match GpuRenderer::new(
        SurfaceTarget::Headless {
            width: W,
            height: H,
        },
        W,
        H,
    ) {
        Ok(r) => Some(r),
        Err(err) => {
            eprintln!("Skipping collab GPU tool sync test (no adapter): {err}");
            None
        }
    }
}

#[test]
fn transform_move_syncs_moved_tiles_and_tombstones_emptied_source() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = headless_renderer() else {
        return;
    };
    let (mut host, mut peer, lid) = pair();
    // Content entirely inside tile (0,0); move it into tile (1,1).
    seed_rect([&mut host, &mut peer], &lid, RectI32::new(40, 40, 80, 80), [250, 30, 30, 255]);

    let probe = probe_layer_pixels(&host, None);
    let snap = renderer
        .transform_begin_with_options(&mut host, TransformMode::Affine, None, true, None)
        .expect("transform begin");
    let mut moved = snap.affine;
    moved.x += 300.0;
    moved.y += 300.0;
    renderer
        .transform_update(TransformUpdatePayload {
            mode: TransformMode::Affine,
            affine: Some(moved),
            corners: None,
            mesh: None,
            puppet_pins: None,
            cage: None,
        })
        .expect("transform update");
    let res = renderer.transform_commit(&mut host, None).expect("transform commit");
    assert!(res.modified);

    let change = diff_layer_pixels(&host, &probe, Some(&res.layer_ids));
    let coords = change.changed_tiles.get(&lid).cloned().unwrap_or_default();
    assert!(coords.contains(&TileCoord::new(0, 0)), "emptied source tile reported");
    assert!(coords.contains(&TileCoord::new(1, 1)), "destination tile reported");
    assert!(!host.layer(&lid).unwrap().grid.tiles.contains_key(&TileCoord::new(0, 0)));
    let tombstones = mirror(&host, &mut peer, &change);
    assert!(tombstones >= 1, "emptied source tile travels as an EMPTY tombstone");
    assert_identical(&host, &peer, &lid);
    assert_eq!(sorted(coords.clone()), coords, "coords are sorted (ty, tx)");
}

#[test]
fn liquify_push_across_tile_boundary_converges_with_tombstones() {
    let _dx12_guard = crate::lock_dx12_test();
    let Some(mut renderer) = headless_renderer() else {
        return;
    };
    let (mut host, mut peer, lid) = pair();
    // A thin bar just left of the tile seam x = 256, pushed right into tile (1,0).
    let seam = TILE_SIZE as i32;
    seed_rect([&mut host, &mut peer], &lid, RectI32::new(seam - 12, 120, 8, 16), [20, 80, 250, 255]);

    let probe = probe_layer_pixels(&host, None);
    renderer.liquify_begin(&host, false, None).expect("liquify begin");
    for i in 0..6 {
        let from = (seam - 30 + i * 12) as f32;
        renderer
            .liquify_step(
                &host,
                None,
                LiquifyStepParams {
                    from_x: from,
                    from_y: 128.0,
                    to_x: from + 12.0,
                    to_y: 128.0,
                    pressure: 1.0,
                    settings: LiquifySettings {
                        mode: LiquifyMode::Push,
                        size: 120.0,
                        strength: 1.0,
                        hardness: 0.9,
                        use_pressure: false,
                        multi_layer: false,
                    },
                },
            )
            .expect("liquify step");
    }
    let (layer_ids, _rect) = renderer.liquify_commit(&mut host, None).expect("liquify commit");
    assert!(layer_ids.contains(&lid));

    let change = diff_layer_pixels(&host, &probe, Some(&layer_ids));
    assert!(!change.is_empty(), "liquify must report changed tiles");
    // `mirror` asserts EMPTY codec exactly for tiles the author emptied.
    mirror(&host, &mut peer, &change);
    assert_identical(&host, &peer, &lid);
}
