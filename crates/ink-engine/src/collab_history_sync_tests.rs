//! Phase 1 collaboration history sync: exact changed tiles, EMPTY tombstones, byte-exact
//! convergence of `stroke → undo → stroke` between two documents, and capture-time remote epochs.

use crate::collab::{
    apply_tile_delta_packet, encode_layer_tile_packets, TILE_CODEC_EMPTY,
};
use crate::document::{CanvasColorMode, CanvasDimensions, Document};
use crate::tiles::{RectI32, TileCoord, TILE_SIZE};
use std::collections::HashMap;
use std::sync::Arc;

const W: u32 = 512;
const H: u32 = 512;

fn new_doc() -> Document {
    // Same doc id on both sides so the generated layer ids match (as in a real session).
    Document::new_blank(
        "doc-sync",
        "Sync",
        CanvasDimensions {
            width: W,
            height: H,
            dpi: 72,
        },
        CanvasColorMode::Color,
        "#ffffff",
        60.0,
        50,
    )
}

fn solid_rect(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        out.extend_from_slice(&px);
    }
    out
}

fn paint(doc: &mut Document, lid: &str, rect: RectI32, px: [u8; 4], peer: &str, stroke: &str) -> Vec<TileCoord> {
    let bytes = solid_rect(rect.width, rect.height, px);
    doc.ingest_dirty_rect(
        lid,
        rect,
        &bytes,
        false,
        true,
        "brush",
        "Stroke",
        Some(peer.to_string()),
        Some(stroke.to_string()),
        None,
    )
    .expect("ingest failed")
}

/// Encodes exactly `coords` of `lid` on `src` and applies the packets to `dst` (remote apply).
fn mirror(src: &Document, dst: &mut Document, lid: &str, coords: &[TileCoord]) -> Vec<Vec<u8>> {
    let packets = encode_layer_tile_packets(src, lid, Some(coords), None).expect("encode failed");
    for pkt in &packets {
        apply_tile_delta_packet(dst, lid, pkt, true, None).expect("apply failed");
    }
    packets
}

fn mirror_change(src: &Document, dst: &mut Document, changed: &HashMap<String, Vec<TileCoord>>) {
    for (lid, coords) in changed {
        mirror(src, dst, lid, coords);
    }
}

fn read_all(doc: &Document, lid: &str) -> Vec<u8> {
    doc.layer(lid)
        .unwrap()
        .grid
        .read_rgba8_rect(RectI32::new(0, 0, W, H), false, None)
        .unwrap()
}

fn populated_coords(doc: &Document, lid: &str) -> Vec<TileCoord> {
    let mut v: Vec<TileCoord> = doc.layer(lid).unwrap().grid.tiles.keys().copied().collect();
    v.sort_by_key(|c| (c.ty, c.tx));
    v
}

fn assert_layers_identical(a: &Document, b: &Document, lid: &str) {
    assert_eq!(populated_coords(a, lid), populated_coords(b, lid), "tile sets differ");
    assert!(read_all(a, lid) == read_all(b, lid), "layer pixels differ");
}

#[test]
fn undo_on_previously_empty_tiles_reports_exact_tiles_and_tombstones_clear_peer() {
    let mut host = new_doc();
    let mut peer = new_doc();
    let lid = host.active_layer_id.clone().unwrap();
    assert_eq!(peer.active_layer_id.as_deref(), Some(lid.as_str()));

    // A stroke across the corner of 4 previously EMPTY tiles.
    let rect = RectI32::new(TILE_SIZE as i32 - 5, TILE_SIZE as i32 - 5, 10, 10);
    let touched = paint(&mut host, &lid, rect, [255, 0, 0, 255], "local", "s1");
    assert_eq!(touched.len(), 4);
    mirror(&host, &mut peer, &lid, &touched);
    assert_layers_identical(&host, &peer, &lid);
    assert_eq!(populated_coords(&peer, &lid).len(), 4);

    let change = host.undo();
    let mut expected = touched.clone();
    expected.sort_by_key(|c| (c.ty, c.tx));
    assert_eq!(change.changed_tiles.get(&lid), Some(&expected), "exact changed tiles");
    assert!(change.changed_mask_layer_ids.is_empty());
    assert!(change.changed_layer_ids.contains(&lid));
    assert!(populated_coords(&host, &lid).is_empty());

    // The pre-fix path (encode the populated tiles only) would send nothing at all.
    let legacy = encode_layer_tile_packets(&host, &lid, None, None).unwrap();
    assert!(legacy.is_empty(), "layer without tiles encodes zero packets");

    // Exact coords: one EMPTY tombstone per tile, and the peer is cleared.
    let packets = mirror(&host, &mut peer, &lid, change.changed_tiles.get(&lid).unwrap());
    assert_eq!(packets.len(), 4);
    for pkt in &packets {
        assert_eq!(pkt[13], TILE_CODEC_EMPTY, "undo on an empty tile must ship a tombstone");
    }
    assert!(populated_coords(&peer, &lid).is_empty(), "peer must drop the undone stroke");
    assert_layers_identical(&host, &peer, &lid);

    // Redo reports the same tiles and restores the peer.
    let redo = host.redo();
    assert_eq!(redo.changed_tiles.get(&lid), Some(&expected));
    mirror_change(&host, &mut peer, &redo.changed_tiles);
    assert_layers_identical(&host, &peer, &lid);
    assert_eq!(populated_coords(&peer, &lid).len(), 4);
}

#[test]
fn wire_tile_versions_are_fresh_and_monotonic_for_tombstones_too() {
    let mut host = new_doc();
    let lid = host.active_layer_id.clone().unwrap();
    let touched = paint(&mut host, &lid, RectI32::new(10, 10, 4, 4), [0, 0, 255, 255], "local", "s1");
    let first = encode_layer_tile_packets(&host, &lid, Some(&touched), None).unwrap();
    let change = host.undo();
    let second =
        encode_layer_tile_packets(&host, &lid, Some(change.changed_tiles.get(&lid).unwrap()), None)
            .unwrap();
    let ver = |p: &Vec<u8>| u32::from_le_bytes([p[9], p[10], p[11], p[12]]);
    assert_eq!(second[0][13], TILE_CODEC_EMPTY);
    assert!(
        ver(&second[0]) > ver(&first[0]),
        "tombstone must carry a newer version than the tile it deletes"
    );
}

#[test]
fn stroke_undo_stroke_converges_byte_exact_on_two_documents() {
    let mut host = new_doc();
    let mut peer = new_doc();
    let lid = host.active_layer_id.clone().unwrap();

    let s1 = paint(&mut host, &lid, RectI32::new(10, 10, 300, 20), [255, 0, 0, 255], "local", "s1");
    mirror(&host, &mut peer, &lid, &s1);
    assert_layers_identical(&host, &peer, &lid);

    let undo = host.undo();
    mirror_change(&host, &mut peer, &undo.changed_tiles);
    assert_layers_identical(&host, &peer, &lid);

    // Second stroke overlaps part of the undone one and reaches new tiles.
    let s2 = paint(&mut host, &lid, RectI32::new(100, 5, 50, 300), [0, 0, 255, 255], "local", "s2");
    mirror(&host, &mut peer, &lid, &s2);
    assert_layers_identical(&host, &peer, &lid);

    // ...and an undo / redo of the second stroke stays converged as well.
    let undo2 = host.undo();
    mirror_change(&host, &mut peer, &undo2.changed_tiles);
    assert_layers_identical(&host, &peer, &lid);
    let redo2 = host.redo();
    mirror_change(&host, &mut peer, &redo2.changed_tiles);
    assert_layers_identical(&host, &peer, &lid);
}

#[test]
fn commit_records_capture_time_epoch_and_selective_undo_merges_per_pixel() {
    let mut host = new_doc();
    let mut peer = new_doc();
    let lid = host.active_layer_id.clone().unwrap();
    let coord = TileCoord::new(0, 0);

    // Stroke starts: capture the before-tile and the remote epoch at first touch.
    let (before_snapshots, captured_epochs) = {
        let grid = &host.layer(&lid).unwrap().grid;
        let mut snaps = HashMap::new();
        snaps.insert(coord, grid.tiles.get(&coord).cloned());
        let mut epochs = HashMap::new();
        epochs.insert(coord, grid.remote_epochs.get(&coord).copied().unwrap_or(0));
        (snaps, epochs)
    };
    let epoch_at_capture = captured_epochs[&coord];

    // Mid-stroke, a collaborator's tile lands on the same tile (bumps the live epoch).
    let peer_px = paint(&mut peer, &lid, RectI32::new(200, 200, 1, 1), [0, 255, 0, 255], "alice", "a1");
    mirror(&peer, &mut host, &lid, &peer_px);
    let live_after_remote = host.layer(&lid).unwrap().grid.remote_epochs[&coord];
    assert!(live_after_remote > epoch_at_capture);

    // GPU commit of the local stroke (a red pixel at 10,10; the tile already shows the peer's px).
    let mut committed = host
        .layer(&lid)
        .unwrap()
        .grid
        .read_rgba8_rect(RectI32::new(0, 0, TILE_SIZE as u32, TILE_SIZE as u32), false, None)
        .unwrap();
    let i = (10 * TILE_SIZE as usize + 10) * 4;
    committed[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
    let (deltas, _cleared) = host
        .layer_mut(&lid)
        .unwrap()
        .grid
        .apply_gpu_committed_tiles_with_epochs(
            &lid,
            vec![(coord, committed, 1)],
            &before_snapshots,
            Some(&captured_epochs),
            128,
        );
    assert_eq!(deltas.len(), 1);
    assert_eq!(
        deltas[0].remote_epoch, epoch_at_capture,
        "commit must record the epoch captured at first touch, not the live one"
    );
    let after = deltas[0].after.clone().expect("committed tile");
    host.record_stroke_deltas(
        &lid,
        "brush",
        "Local stroke",
        deltas,
        Some("local".to_string()),
        Some("s-local".to_string()),
    );
    assert!(Arc::ptr_eq(host.layer(&lid).unwrap().grid.tiles.get(&coord).unwrap(), &after));

    // After the commit the collaborator paints another pixel on the same tile.
    mirror(&host, &mut peer, &lid, &[coord]);
    let peer2 = paint(&mut peer, &lid, RectI32::new(220, 220, 1, 1), [0, 0, 255, 255], "alice", "a2");
    mirror(&peer, &mut host, &lid, &peer2);

    let outcome = host.selective_undo(Some("local"), Some("s-local"));
    assert!(outcome.applied);
    assert_eq!(outcome.contested_tile_count, 1);
    assert!(outcome.preserved_peer_edits);
    assert_eq!(outcome.change.changed_tiles.get(&lid), Some(&vec![coord]));

    let px = |doc: &Document, x: i32, y: i32| {
        doc.layer(&lid)
            .unwrap()
            .grid
            .read_rgba8_rect(RectI32::new(x, y, 1, 1), false, None)
            .unwrap()
    };
    assert_eq!(px(&host, 10, 10)[3], 0, "own stroke pixel is reverted");
    assert_eq!(px(&host, 220, 220), vec![0, 0, 255, 255], "peer pixel drawn later is kept");

    // The merged tile mirrors to the collaborator exactly.
    mirror_change(&host, &mut peer, &outcome.change.changed_tiles);
    assert_layers_identical(&host, &peer, &lid);
}

#[test]
fn selective_undo_of_whole_tile_stroke_leaves_no_tile_behind() {
    let mut host = new_doc();
    let mut peer = new_doc();
    let lid = host.active_layer_id.clone().unwrap();
    let s1 = paint(&mut host, &lid, RectI32::new(300, 300, 8, 8), [9, 9, 9, 255], "local", "s1");
    mirror(&host, &mut peer, &lid, &s1);

    let outcome = host.selective_undo(Some("local"), Some("s1"));
    assert!(outcome.applied);
    assert!(!outcome.preserved_peer_edits);
    let coords = outcome.change.changed_tiles.get(&lid).cloned().unwrap();
    let mut expected = s1.clone();
    expected.sort_by_key(|c| (c.ty, c.tx));
    assert_eq!(coords, expected);
    let packets = mirror(&host, &mut peer, &lid, &coords);
    assert!(packets.iter().all(|p| p[13] == TILE_CODEC_EMPTY));
    assert!(populated_coords(&peer, &lid).is_empty());
}

#[test]
fn state_checksum_pinpoints_only_the_diverged_tile() {
    let mut host = new_doc();
    let mut peer = new_doc();
    let lid = host.active_layer_id.clone().unwrap();
    let s1 = paint(&mut host, &lid, RectI32::new(10, 10, 400, 10), [1, 2, 3, 255], "local", "s1");
    mirror(&host, &mut peer, &lid, &s1);

    let a = crate::collab::compute_document_state_checksum(&host, None);
    let b = crate::collab::compute_document_state_checksum(&peer, None);
    assert_eq!(a, b, "identical documents give identical checksums");

    // A phantom tile on the peer only (e.g. an undo whose tombstone never arrived).
    paint(&mut peer, &lid, RectI32::new(300, 300, 1, 1), [7, 7, 7, 255], "local", "ghost");
    let b2 = crate::collab::compute_document_state_checksum(&peer, None);
    assert_ne!(a.doc_hash, b2.doc_hash);
    let la = a.layers.iter().find(|l| l.layer_id == lid).unwrap();
    let lb = b2.layers.iter().find(|l| l.layer_id == lid).unwrap();
    assert_ne!(la.hash, lb.hash);
    let da = la.tile_digests.as_ref().unwrap();
    let db = lb.tile_digests.as_ref().unwrap();
    let extra: Vec<&String> = db.keys().filter(|k| !da.contains_key(*k)).collect();
    assert_eq!(extra, vec!["1:1"], "only the phantom tile differs");
    for (k, v) in da {
        assert_eq!(db.get(k), Some(v), "unchanged tile {k} keeps its digest");
    }
    // Other layers (the background) are not marked diverged.
    for l in a.layers.iter().filter(|l| l.layer_id != lid) {
        let other = b2.layers.iter().find(|o| o.layer_id == l.layer_id).unwrap();
        assert_eq!(l.hash, other.hash);
    }
}
