//! Decoupled L3 Scratch Disk backend trait & pure-Rust implementations.
//!
//! `crates/ink-engine` has zero Tauri dependencies: the desktop host (`src-tauri`)
//! supplies an in-process adapter directly wrapping `src-tauri/src/scratch_disk.rs`
//! (zero Tauri IPC!), while pure unit/headless tests use [`InMemoryScratchBackend`]
//! or [`FileScratchBackend`].

use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// Single uncompressed tile payload written to L3 scratch storage.
#[derive(Debug, Clone)]
pub struct ScratchTileWrite {
    pub layer_key: String,
    pub tx: i32,
    pub ty: i32,
    pub version: u64,
    pub data: Vec<u8>,
}

/// Thread-safe, synchronous in-process L3 scratch disk storage contract.
pub trait ScratchBackend: Send + Sync {
    fn init_session(&self, session_id: &str) -> Result<(), String>;
    fn write_tiles(&self, session_id: &str, tiles: Vec<ScratchTileWrite>) -> Result<usize, String>;
    fn read_tile(
        &self,
        session_id: &str,
        layer_key: &str,
        tx: i32,
        ty: i32,
    ) -> Result<Vec<u8>, String>;

    /// Reads a specific versioned tile `(layer_key, tx, ty, version)` from the scratch arena.
    fn read_tile_versioned(
        &self,
        session_id: &str,
        layer_key: &str,
        tx: i32,
        ty: i32,
        _version: u64,
    ) -> Result<Vec<u8>, String> {
        self.read_tile(session_id, layer_key, tx, ty)
    }

    /// Garbage-collects dead/orphaned scratch entries for `session_id`, retaining only
    /// keys present in `live_keys` (`(layer_key, tx, ty, version)`) and returning reclaimed count.
    fn retain_session_tiles(
        &self,
        _session_id: &str,
        _live_keys: &HashSet<(String, i32, i32, u64)>,
    ) -> Result<usize, String> {
        Ok(0)
    }

    fn clear_session(&self, session_id: &str) -> Result<(), String>;
}

type ScratchTileKey = (String, String, i32, i32, u64);

/// Fast in-memory LZ4-backed scratch disk used by unit tests and headless engine instances.
#[derive(Default)]
pub struct InMemoryScratchBackend {
    /// `(session_id, layer_key, tx, ty, version) -> lz4_flex::compress_prepend_size(raw)`
    store: RwLock<HashMap<ScratchTileKey, Vec<u8>>>,
}

impl InMemoryScratchBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tile_count(&self) -> usize {
        self.store.read().len()
    }

    pub fn compressed_bytes(&self) -> usize {
        self.store.read().values().map(|v| v.len()).sum()
    }
}

impl ScratchBackend for InMemoryScratchBackend {
    fn init_session(&self, _session_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn write_tiles(&self, session_id: &str, tiles: Vec<ScratchTileWrite>) -> Result<usize, String> {
        let count = tiles.len();
        let compressed_batch: Vec<(ScratchTileKey, Vec<u8>)> = tiles
            .into_iter()
            .map(|t| {
                let compressed = lz4_flex::compress_prepend_size(&t.data);
                ((session_id.to_string(), t.layer_key, t.tx, t.ty, t.version), compressed)
            })
            .collect();
        let mut guard = self.store.write();
        for (k, v) in compressed_batch {
            guard.insert(k, v);
        }
        Ok(count)
    }

    fn read_tile(
        &self,
        session_id: &str,
        layer_key: &str,
        tx: i32,
        ty: i32,
    ) -> Result<Vec<u8>, String> {
        self.read_tile_versioned(session_id, layer_key, tx, ty, 0)
    }

    fn read_tile_versioned(
        &self,
        session_id: &str,
        layer_key: &str,
        tx: i32,
        ty: i32,
        version: u64,
    ) -> Result<Vec<u8>, String> {
        let compressed = {
            let guard = self.store.read();
            if let Some(c) = guard.get(&(
                session_id.to_string(),
                layer_key.to_string(),
                tx,
                ty,
                version,
            )) {
                c.clone()
            } else if version == 0 {
                guard
                    .iter()
                    .find(|((sid, lk, x, y, _), _)| {
                        sid == session_id && lk == layer_key && *x == tx && *y == ty
                    })
                    .map(|(_, c)| c.clone())
                    .ok_or_else(|| {
                        format!(
                            "Tile not found in InMemoryScratchBackend (session={session_id}, layer={layer_key}, [{tx},{ty}], v={version})"
                        )
                    })?
            } else {
                return Err(format!(
                    "Tile not found in InMemoryScratchBackend (session={session_id}, layer={layer_key}, [{tx},{ty}], v={version})"
                ));
            }
        };
        lz4_flex::decompress_size_prepended(&compressed)
            .map_err(|e| format!("Failed to decompress scratch tile: {e}"))
    }

    fn retain_session_tiles(
        &self,
        session_id: &str,
        live_keys: &HashSet<(String, i32, i32, u64)>,
    ) -> Result<usize, String> {
        let mut guard = self.store.write();
        let before = guard.len();
        guard.retain(|(sid, lk, tx, ty, ver), _| {
            if sid != session_id {
                return true;
            }
            live_keys.contains(&(lk.clone(), *tx, *ty, *ver))
        });
        Ok(before.saturating_sub(guard.len()))
    }

    fn clear_session(&self, session_id: &str) -> Result<(), String> {
        let mut guard = self.store.write();
        guard.retain(|(sid, _, _, _, _), _| sid != session_id);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
struct ArenaBlock {
    offset: u64,
    capacity: u64,
    payload_len: u32,
    compressed: bool,
}

#[derive(Debug, Clone, Copy)]
struct FreeSpan {
    offset: u64,
    len: u64,
}

type ArenaKey = (String, i32, i32, u64);

struct FileSessionArena {
    path: PathBuf,
    file: Option<File>,
    end_offset: u64,
    entries: HashMap<ArenaKey, ArenaBlock>,
    free_list: Vec<FreeSpan>,
}

impl FileSessionArena {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            end_offset: 0,
            entries: HashMap::new(),
            free_list: Vec::new(),
        }
    }

    fn ensure_file(&mut self) -> Result<&mut File, String> {
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create scratch session dir: {e}"))?;
            }
            let f = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(&self.path)
                .map_err(|e| format!("Failed to open scratch arena {}: {e}", self.path.display()))?;
            if self.entries.is_empty() && self.free_list.is_empty() {
                // Truncate any leftover dead prefix from a prior crashed session before indexing.
                let _ = f.set_len(0);
                self.end_offset = 0;
            } else {
                self.end_offset = f.metadata().map(|m| m.len()).unwrap_or(0);
            }
            self.file = Some(f);
        }
        Ok(self.file.as_mut().unwrap())
    }

    fn release_block(&mut self, offset: u64, capacity: u64) {
        if capacity == 0 {
            return;
        }
        self.free_list.push(FreeSpan {
            offset,
            len: capacity,
        });
        self.coalesce_and_truncate_tail();
    }

    fn coalesce_and_truncate_tail(&mut self) {
        if self.free_list.is_empty() {
            return;
        }
        self.free_list.sort_by_key(|s| s.offset);
        let mut merged: Vec<FreeSpan> = Vec::with_capacity(self.free_list.len());
        for span in self.free_list.drain(..) {
            if let Some(last) = merged.last_mut() {
                if last.offset.saturating_add(last.len) >= span.offset {
                    let end = (last.offset + last.len).max(span.offset + span.len);
                    last.len = end - last.offset;
                    continue;
                }
            }
            merged.push(span);
        }
        while let Some(last) = merged.last() {
            if last.offset + last.len >= self.end_offset {
                self.end_offset = last.offset;
                merged.pop();
            } else {
                break;
            }
        }
        self.free_list = merged;
        if let Some(ref f) = self.file {
            let _ = f.set_len(self.end_offset);
        }
    }

    fn alloc_block(&mut self, need: u64) -> (u64, u64) {
        let mut best_idx: Option<usize> = None;
        let mut best_len = u64::MAX;
        for (i, span) in self.free_list.iter().enumerate() {
            if span.len >= need && span.len < best_len {
                best_len = span.len;
                best_idx = Some(i);
            }
        }
        if let Some(idx) = best_idx {
            let span = self.free_list.swap_remove(idx);
            let rem = span.len - need;
            if rem >= 64 {
                self.free_list.push(FreeSpan {
                    offset: span.offset + need,
                    len: rem,
                });
                (span.offset, need)
            } else {
                (span.offset, span.len)
            }
        } else {
            let off = self.end_offset;
            self.end_offset = self.end_offset.saturating_add(need);
            (off, need)
        }
    }
}

/// Standalone filesystem-backed block-allocated arena scratch disk for pure-Rust / non-Tauri hosts.
/// Stores all tile versions for a session in a single `arena.bin` file with cached handle + free-list GC.
pub struct FileScratchBackend {
    base_dir: PathBuf,
    use_lz4: bool,
    sessions: RwLock<HashMap<String, Arc<Mutex<FileSessionArena>>>>,
}

impl FileScratchBackend {
    pub fn new(base_dir: PathBuf, use_lz4: bool) -> Self {
        Self {
            base_dir,
            use_lz4,
            sessions: RwLock::new(HashMap::new()),
        }
    }

    fn fnv1a64(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }

    fn sanitize(raw: &str) -> String {
        let s: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if s.is_empty() {
            format!("default_{:08x}", Self::fnv1a64(raw.as_bytes()) as u32)
        } else if s == raw {
            s
        } else {
            format!("{}_{:016x}", s, Self::fnv1a64(raw.as_bytes()))
        }
    }

    fn session_arena(&self, session_id: &str) -> Arc<Mutex<FileSessionArena>> {
        if let Some(existing) = self.sessions.read().get(session_id) {
            return Arc::clone(existing);
        }
        let mut map = self.sessions.write();
        Arc::clone(map.entry(session_id.to_string()).or_insert_with(|| {
            let path = self
                .base_dir
                .join(Self::sanitize(session_id))
                .join("arena.bin");
            Arc::new(Mutex::new(FileSessionArena::new(path)))
        }))
    }
}

impl ScratchBackend for FileScratchBackend {
    fn init_session(&self, session_id: &str) -> Result<(), String> {
        let dir = self.base_dir.join(Self::sanitize(session_id));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create scratch session dir: {e}"))?;
        let _ = self.session_arena(session_id);
        Ok(())
    }

    fn write_tiles(&self, session_id: &str, tiles: Vec<ScratchTileWrite>) -> Result<usize, String> {
        if tiles.is_empty() {
            return Ok(0);
        }
        let count = tiles.len();
        let use_lz4 = self.use_lz4;
        // Compress completely off-lock before touching the session arena mutex.
        let prepared: Vec<(ArenaKey, Vec<u8>, bool)> = tiles
            .into_iter()
            .map(|t| {
                let payload = if use_lz4 {
                    lz4_flex::compress_prepend_size(&t.data)
                } else {
                    t.data
                };
                ((t.layer_key, t.tx, t.ty, t.version), payload, use_lz4)
            })
            .collect();

        let arena_arc = self.session_arena(session_id);
        let mut arena = arena_arc.lock();
        let _ = arena.ensure_file()?;

        for (key, payload, compressed) in prepared {
            let need = payload.len() as u64;
            // Allocate fresh block first & keep previous entry intact until write succeeds (ENOSPC safe).
            let (offset, capacity) = arena.alloc_block(need);
            let write_res = (|| -> Result<(), String> {
                let f = arena.ensure_file()?;
                f.seek(SeekFrom::Start(offset))
                    .map_err(|e| format!("Failed to seek scratch arena: {e}"))?;
                f.write_all(&payload)
                    .map_err(|e| format!("Failed to write scratch arena: {e}"))?;
                Ok(())
            })();
            if let Err(err) = write_res {
                arena.release_block(offset, capacity);
                return Err(err);
            }
            if let Some(prev) = arena.entries.insert(
                key,
                ArenaBlock {
                    offset,
                    capacity,
                    payload_len: payload.len() as u32,
                    compressed,
                },
            ) {
                arena.release_block(prev.offset, prev.capacity);
            }
        }
        if let Some(ref mut f) = arena.file {
            f.flush()
                .map_err(|e| format!("Failed to flush scratch arena: {e}"))?;
        }
        Ok(count)
    }

    fn read_tile(
        &self,
        session_id: &str,
        layer_key: &str,
        tx: i32,
        ty: i32,
    ) -> Result<Vec<u8>, String> {
        self.read_tile_versioned(session_id, layer_key, tx, ty, 0)
    }

    fn read_tile_versioned(
        &self,
        session_id: &str,
        layer_key: &str,
        tx: i32,
        ty: i32,
        version: u64,
    ) -> Result<Vec<u8>, String> {
        let arena_arc = self.session_arena(session_id);
        let (buf, compressed) = {
            let mut arena = arena_arc.lock();
            let block = arena
                .entries
                .get(&(layer_key.to_string(), tx, ty, version))
                .copied()
                .or_else(|| {
                    if version == 0 {
                        arena
                            .entries
                            .iter()
                            .find(|((lk, x, y, _), _)| lk == layer_key && *x == tx && *y == ty)
                            .map(|(_, b)| *b)
                    } else {
                        None
                    }
                })
                .ok_or_else(|| {
                    format!(
                        "Tile not found in FileScratchBackend arena (session={session_id}, layer={layer_key}, [{tx},{ty}], v={version})"
                    )
                })?;
            let f = arena.ensure_file()?;
            f.seek(SeekFrom::Start(block.offset))
                .map_err(|e| format!("Failed to seek scratch arena: {e}"))?;
            let mut buf = vec![0u8; block.payload_len as usize];
            f.read_exact(&mut buf)
                .map_err(|e| format!("Failed to read scratch arena: {e}"))?;
            (buf, block.compressed)
        };
        if compressed {
            lz4_flex::decompress_size_prepended(&buf)
                .map_err(|e| format!("Failed to LZ4-decompress scratch tile: {e}"))
        } else {
            Ok(buf)
        }
    }

    fn retain_session_tiles(
        &self,
        session_id: &str,
        live_keys: &HashSet<(String, i32, i32, u64)>,
    ) -> Result<usize, String> {
        let maybe_arc = self.sessions.read().get(session_id).cloned();
        let Some(arena_arc) = maybe_arc else {
            return Ok(0);
        };
        let mut arena = arena_arc.lock();
        let dead_keys: Vec<ArenaKey> = arena
            .entries
            .keys()
            .filter(|k| !live_keys.contains(*k))
            .cloned()
            .collect();
        let removed = dead_keys.len();
        for k in dead_keys {
            if let Some(block) = arena.entries.remove(&k) {
                arena.free_list.push(FreeSpan {
                    offset: block.offset,
                    len: block.capacity,
                });
            }
        }
        if removed > 0 {
            arena.coalesce_and_truncate_tail();
        }
        Ok(removed)
    }

    fn clear_session(&self, session_id: &str) -> Result<(), String> {
        if let Some(arena_arc) = self.sessions.write().remove(session_id) {
            let mut arena = arena_arc.lock();
            arena.file.take();
            arena.entries.clear();
            arena.free_list.clear();
        }
        let dir = self.base_dir.join(Self::sanitize(session_id));
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .map_err(|e| format!("Failed to remove scratch dir {}: {e}", dir.display()))?;
        }
        Ok(())
    }
}
