//! Native raster crash journal.
//!
//! Every pixel-changing history step (DX12 brush strokes, fills, filters, transforms, undo,
//! redo, history jumps, collaborative selective undo) is appended to the document's recovery
//! WAL (`journal.wal`) as a `TD v1` frame holding the *current* state of each affected tile.
//! Without this, a crash only restored the last checkpoint, which may be up to ~25 strokes
//! or 30+ seconds of work behind.
//!
//! Design:
//! - One dedicated worker thread, so frames reach the WAL in the same order the history changed.
//! - The worker diffs each document's history stack against the applied/unapplied state it last
//!   journaled, so a single generic "history changed" notification covers every code path.
//! - Frames carry "tile = current contents" (or "tile removed"), which makes replay idempotent:
//!   re-applying a frame whose state a newer checkpoint already contains is harmless.
//! - Tile reads hold the document read lock only long enough to clone `Arc<TileData>` handles;
//!   compression and disk I/O happen with no lock held.

use crate::native_docs;
use crate::recovery;
use ink_engine::document::{Document, DocumentManager};
use parking_lot::RwLock;
use ink_engine::io::encode_cow_deltas_to_wal_payload;
use ink_engine::tiles::{CowTileDelta, TileCoord, TileKind};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{LazyLock, Mutex};

const WAL_ENTRY_STROKE_TILE_DELTA: u8 = 1;
/// Tiles per WAL frame (keeps every frame far below the 64 MB frame ceiling).
const TILES_PER_FRAME: usize = 48;
/// Upper bound on tiles journaled for one scan; larger structural edits rely on checkpoints.
const MAX_TILES_PER_SCAN: usize = 32_768;

enum Job {
    Scan,
    Baseline(String),
}

static SCAN_PENDING: AtomicBool = AtomicBool::new(false);
static TX: LazyLock<Mutex<Option<Sender<Job>>>> = LazyLock::new(|| Mutex::new(None));

fn send(job: Job) {
    let Ok(mut guard) = TX.lock() else {
        return;
    };
    if guard.is_none() {
        let (tx, rx) = channel::<Job>();
        let spawned = std::thread::Builder::new()
            .name("inkstudio-raster-journal".to_string())
            .spawn(move || {
                let mut worker = JournalWorker::default();
                while let Ok(job) = rx.recv() {
                    match job {
                        Job::Scan => {
                            SCAN_PENDING.store(false, Ordering::SeqCst);
                            worker.scan();
                        }
                        Job::Baseline(doc_id) => worker.baseline(&doc_id),
                    }
                }
            });
        if spawned.is_err() {
            return;
        }
        *guard = Some(tx);
    }
    if let Some(tx) = guard.as_ref() {
        let _ = tx.send(job);
    }
}

/// Call after anything that may have changed a document's history (cheap; coalesced).
pub fn notify_history_changed() {
    if !SCAN_PENDING.swap(true, Ordering::SeqCst) {
        send(Job::Scan);
    }
}

/// Call right after a recovery session's manifest is (re)written: history steps that already
/// exist at that moment are treated as part of the session's starting state.
pub fn baseline(doc_id: &str) {
    send(Job::Baseline(doc_id.to_string()));
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct TileKey {
    layer_id: String,
    kind: u8,
    tx: i32,
    ty: i32,
}

fn kind_code(kind: TileKind) -> u8 {
    match kind {
        TileKind::Raster => 0,
        TileKind::Mask => 1,
        TileKind::ImpastoHeight => 2,
    }
}

fn kind_from_code(code: u8) -> TileKind {
    match code {
        1 => TileKind::Mask,
        2 => TileKind::ImpastoHeight,
        _ => TileKind::Raster,
    }
}

/// `entry id -> applied` for every history step, as of the last journal write.
type AppliedMap = HashMap<String, bool>;

#[derive(Default)]
struct JournalWorker {
    docs: HashMap<String, AppliedMap>,
}

fn applied_map(doc: &Document) -> AppliedMap {
    let index = doc.history.index();
    doc.history
        .entries()
        .iter()
        .enumerate()
        .map(|(i, e)| (e.meta.id.clone(), (i as isize) <= index && !e.meta.undone))
        .collect()
}

fn add_grid_keys(
    out: &mut HashSet<TileKey>,
    layer_id: &str,
    grid: &ink_engine::tiles::SparseLayerGrid,
) {
    for (map, kind) in [
        (&grid.tiles, TileKind::Raster),
        (&grid.mask_tiles, TileKind::Mask),
        (&grid.impasto_tiles, TileKind::ImpastoHeight),
    ] {
        for coord in map.keys() {
            out.insert(TileKey {
                layer_id: layer_id.to_string(),
                kind: kind_code(kind),
                tx: coord.tx,
                ty: coord.ty,
            });
        }
    }
}

impl JournalWorker {
    fn baseline(&mut self, doc_id: &str) {
        self.baseline_in(&native_docs::documents_handle(), doc_id);
    }

    fn scan(&mut self) {
        self.scan_in(&native_docs::documents_handle());
    }

    fn baseline_in(&mut self, docs: &RwLock<DocumentManager>, doc_id: &str) {
        let mgr = docs.read();
        if let Some(doc) = mgr.get_document(doc_id) {
            self.docs.insert(doc_id.to_string(), applied_map(doc));
        }
    }

    fn scan_in(&mut self, docs: &RwLock<DocumentManager>) {
        // (doc_id, cursor to adopt once the batch is durably on disk, session_dir, deltas)
        let mut batches: Vec<(String, AppliedMap, std::path::PathBuf, Vec<CowTileDelta>)> =
            Vec::new();
        let mut overflow_checkpoints = Vec::new();
        let scratch;
        {
            let mgr = docs.read();
            scratch = std::sync::Arc::clone(mgr.scratch_backend());
            let live_ids = mgr.document_ids();
            self.docs.retain(|id, _| live_ids.iter().any(|l| l == id));

            for doc_id in live_ids {
                let Some(doc) = mgr.get_document(&doc_id) else {
                    continue;
                };
                let current = applied_map(doc);
                let Some(session_dir) = recovery::journal_ready_session_dir(&doc_id) else {
                    // No live recovery session: just track state so nothing is replayed twice
                    // once a session starts (its `baseline` call resets this anyway).
                    self.docs.insert(doc_id, current);
                    continue;
                };
                let Some(prev) = self.docs.get(&doc_id) else {
                    // First sighting (no explicit baseline): adopt as the starting point.
                    self.docs.insert(doc_id, current);
                    continue;
                };

                let mut keys: HashSet<TileKey> = HashSet::new();
                for entry in doc.history.entries() {
                    let now_applied = current.get(&entry.meta.id).copied().unwrap_or(false);
                    let changed = match prev.get(&entry.meta.id) {
                        Some(&was) => was != now_applied,
                        None => now_applied,
                    };
                    if !changed {
                        continue;
                    }
                    for d in &entry.tile_deltas {
                        keys.insert(TileKey {
                            layer_id: d.layer_id.clone(),
                            kind: kind_code(d.kind),
                            tx: d.coord.tx,
                            ty: d.coord.ty,
                        });
                    }
                    if let Some(ref tree) = entry.layer_tree_delta {
                        // Structural edits (merge, rasterize, duplicate...): journal the full
                        // current contents of every touched layer, plus removals of tiles that
                        // existed on the other side of the edit.
                        for (lid, grid) in tree.before_grids.iter().chain(tree.after_grids.iter())
                        {
                            add_grid_keys(&mut keys, lid, grid);
                            if let Some(layer) = doc.layer(lid) {
                                add_grid_keys(&mut keys, lid, &layer.grid);
                            }
                        }
                    }
                }
                if keys.is_empty() {
                    self.docs.insert(doc_id.clone(), current);
                    continue;
                }
                if keys.len() > MAX_TILES_PER_SCAN {
                    // Instead of silently dropping >32,768 changed tiles until a future checkpoint,
                    // capture a CoW document snapshot right now and flush a crash-safe checkpoint
                    // off-lock (only advancing `self.docs` once the checkpoint succeeds!).
                    // Watermark BEFORE the snapshot (both under this read lock): WAL frames
                    // appended after it stay in the kept tail, so a concurrent append can never be
                    // compacted away without being part of the snapshot. (Frames between the
                    // watermark and the snapshot are replayed on top of it idempotently.)
                    let watermark = recovery::wal_watermark_blocking(&session_dir);
                    let doc_snap = doc.clone_cow_snapshot();
                    overflow_checkpoints.push((
                        doc_id.clone(),
                        current,
                        session_dir,
                        doc_snap,
                        watermark,
                    ));
                    continue;
                }

                let mut deltas = Vec::with_capacity(keys.len());
                for k in keys {
                    let Some(layer) = doc.layer(&k.layer_id) else {
                        continue; // Layer deleted: removal is carried by the layer-mutation frame.
                    };
                    let kind = kind_from_code(k.kind);
                    let coord = TileCoord::new(k.tx, k.ty);
                    let tile = match kind {
                        TileKind::Raster => layer.grid.get_tile(coord),
                        TileKind::Mask => layer.grid.get_mask_tile(coord),
                        TileKind::ImpastoHeight => layer.grid.get_impasto_tile(coord),
                    }
                    .cloned();
                    deltas.push(CowTileDelta {
                        layer_id: k.layer_id,
                        kind,
                        coord,
                        before: None,
                        after: tile,
                        remote_epoch: 0,
                    });
                }
                if deltas.is_empty() {
                    self.docs.insert(doc_id.clone(), current);
                } else {
                    batches.push((doc_id.clone(), current, session_dir, deltas));
                }
            }
        }

        for (doc_id, next_cursor) in self.write_batches(batches, scratch.clone()) {
            // Advance the cursor only after the WAL append succeeded: a failed write is retried
            // on the next scan instead of being silently skipped.
            self.docs.insert(doc_id, next_cursor);
        }
        for (doc_id, next_cursor, session_dir, doc_snap, watermark) in overflow_checkpoints {
            match ink_engine::io::encode_document_checkpoint(&doc_snap, Some(scratch.as_ref())) {
                Ok((manifest_json, snapshot, thumb)) => {
                    match recovery::write_checkpoint_blocking(
                        &session_dir,
                        &snapshot,
                        &manifest_json,
                        &thumb,
                        Some(watermark),
                    ) {
                        Ok(()) => {
                            self.docs.insert(doc_id, next_cursor);
                        }
                        Err(e) => {
                            eprintln!("[raster-journal] overflow checkpoint write failed for {doc_id}: {e}");
                        }
                    }
                }
                Err(e) => {
                    eprintln!("[raster-journal] overflow checkpoint encode failed for {doc_id}: {e}");
                }
            }
        }
    }

    /// Encodes and appends each session's batch; returns the `(doc_id, cursor)` pairs whose
    /// batches were durably written (and may therefore advance the journal cursor).
    fn write_batches(
        &self,
        batches: Vec<(String, AppliedMap, std::path::PathBuf, Vec<CowTileDelta>)>,
        scratch: std::sync::Arc<dyn ink_engine::memory::ScratchBackend>,
    ) -> Vec<(String, AppliedMap)> {
        let mut written = Vec::with_capacity(batches.len());
        // Encode all chunks off-lock and append each session's batch with ONE `sync_data()`!
        for (doc_id, cursor, session_dir, deltas) in batches {
            let mut encoded_payloads: Vec<Vec<u8>> =
                Vec::with_capacity(deltas.len().div_ceil(TILES_PER_FRAME));
            let mut encode_failed = false;
            for chunk in deltas.chunks(TILES_PER_FRAME) {
                match encode_cow_deltas_to_wal_payload(chunk, Some(scratch.as_ref())) {
                    Ok(p) => encoded_payloads.push(p),
                    Err(e) => {
                        encode_failed = true;
                        eprintln!("[raster-journal] encode failed: {e}");
                    }
                }
            }
            if encoded_payloads.is_empty() {
                if !encode_failed {
                    written.push((doc_id, cursor));
                }
                continue;
            }
            match recovery::append_wal_entries_batch_blocking(
                &session_dir,
                WAL_ENTRY_STROKE_TILE_DELTA,
                &encoded_payloads,
            ) {
                Ok(_) if !encode_failed => written.push((doc_id, cursor)),
                Ok(_) => {}
                Err(e) => {
                    eprintln!("[raster-journal] batch append failed: {e}");
                }
            }
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ink_engine::document::{CanvasColorMode, CanvasDimensions};
    use ink_engine::io::{encode_document_checkpoint, replay_recovery_into_document, WalRawEntry};
    use ink_engine::memory::{InMemoryScratchBackend, MemoryBudgetConfig};
    use ink_engine::tiles::RectI32;
    use std::sync::Arc;

    fn pixel(doc: &Document, layer_id: &str, x: i32, y: i32) -> Vec<u8> {
        doc.layer(layer_id)
            .unwrap()
            .grid
            .read_rgba8_rect(RectI32::new(x, y, 1, 1), false, None)
            .unwrap()
    }

    /// Replays checkpoint + current WAL and returns the recovered pixel.
    fn recovered_pixel(
        session_dir: &std::path::Path,
        manifest: &str,
        snapshot: &[u8],
        layer_id: &str,
    ) -> (Vec<u8>, usize) {
        let frames = recovery::parse_wal_frames(
            &std::fs::read(session_dir.join("journal.wal")).unwrap_or_default(),
        );
        let entries: Vec<WalRawEntry> = frames
            .into_iter()
            .map(|f| WalRawEntry {
                entry_type: f.entry_type,
                payload: f.payload,
            })
            .collect();
        let n = entries.len();
        let (doc, _, _) =
            replay_recovery_into_document("recovered", manifest, Some(snapshot), &entries, 50)
                .expect("replay failed");
        (pixel(&doc, layer_id, 110, 110), n)
    }

    #[test]
    fn journal_tracks_strokes_undo_and_redo_end_to_end() {
        let doc_id = "doc-raster-journal-e2e";
        let docs = RwLock::new(DocumentManager::new(
            MemoryBudgetConfig::default(),
            Arc::new(InMemoryScratchBackend::new()),
        ));
        let layer_id = {
            let mut mgr = docs.write();
            let snap = mgr.create_document(
                doc_id,
                "Journal",
                CanvasDimensions {
                    width: 512,
                    height: 512,
                    dpi: 300,
                },
                CanvasColorMode::Color,
                "#ffffff",
                60.0,
            );
            snap.layers[0].id.clone()
        };

        // Recovery session with a checkpoint of the pre-stroke state.
        let session_dir = recovery::recovery_root_for_tests().join(doc_id);
        let _ = std::fs::remove_dir_all(&session_dir);
        std::fs::create_dir_all(&session_dir).unwrap();
        let (manifest, snapshot, _) = {
            let mgr = docs.read();
            encode_document_checkpoint(mgr.get_document(doc_id).unwrap(), None).unwrap()
        };
        std::fs::write(session_dir.join("manifest.json"), &manifest).unwrap();

        let mut worker = JournalWorker::default();
        worker.baseline_in(&docs, doc_id);
        let original = pixel(docs.read().get_document(doc_id).unwrap(), &layer_id, 110, 110);

        // 1. Stroke (red 32x32 square) -> journaled.
        {
            let mut mgr = docs.write();
            let doc = mgr.get_document_mut(doc_id).unwrap();
            let red: Vec<u8> = [220u8, 20, 30, 255].repeat(32 * 32);
            doc.ingest_dirty_rect(
                &layer_id,
                RectI32::new(100, 100, 32, 32),
                &red,
                false,
                true,
                "brush",
                "Brush Stroke",
                None,
                None,
                None,
            )
            .unwrap();
        }
        worker.scan_in(&docs);
        let (px, frames) = recovered_pixel(&session_dir, &manifest, &snapshot, &layer_id);
        assert!(frames >= 1, "stroke must produce a WAL frame");
        assert_eq!(px, vec![220, 20, 30, 255], "recovery must include the stroke");

        // 2. Nothing changed -> no new frames.
        worker.scan_in(&docs);
        assert_eq!(recovered_pixel(&session_dir, &manifest, &snapshot, &layer_id).1, frames);

        // 3. Undo -> recovery must show the pre-stroke pixels.
        docs.write().get_document_mut(doc_id).unwrap().undo();
        worker.scan_in(&docs);
        let (px, _) = recovered_pixel(&session_dir, &manifest, &snapshot, &layer_id);
        assert_eq!(px, original, "recovery must honor undo");

        // 4. Redo -> stroke is back.
        docs.write().get_document_mut(doc_id).unwrap().redo();
        worker.scan_in(&docs);
        let (px, _) = recovered_pixel(&session_dir, &manifest, &snapshot, &layer_id);
        assert_eq!(px, vec![220, 20, 30, 255], "recovery must honor redo");

        // 5. Session closed (clean save): journal must not recreate it.
        std::fs::remove_dir_all(&session_dir).unwrap();
        docs.write().get_document_mut(doc_id).unwrap().undo();
        worker.scan_in(&docs);
        assert!(!session_dir.exists(), "closed session must stay closed");
    }
}
