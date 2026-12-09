//! Tiered RAM / LZ4 / Scratch Disk Memory Manager.
//!
//! Enforces configured RAM budgets across all open documents using a 4-tier frustum-aware LRU
//! eviction policy:
//! 1. **L2 Demotion (Raw -> LZ4 RAM):** Cold tiles are LZ4-compressed in place via `lz4_flex`,
//!    reclaiming 5–20× memory with zero disk I/O.
//! 2. **L3 Eviction (LZ4/Raw -> Scratch Disk):** When compressed RAM still exceeds the budget,
//!    lowest-priority tiles are written directly in-process to [`ScratchBackend`] keyed by
//!    `(layer_key, tx, ty, version)` inside a block-allocated arena (zero per-tile file leaks!).
//! 3. **Off-Lock Staged Paging:** [`TieredMemoryManager::plan_budget_demotions`] +
//!    [`TieredMemoryManager::execute_demotion_plan`] run all LZ4 compression and disk writes
//!    completely outside any `documents.write()` lock, then atomically swap unchanged `Arc`s.

use super::scratch::{ScratchBackend, ScratchTileWrite};
use crate::tiles::{pixel_to_tile_coord, TileCoord, TileData, TileKind, TileStorage};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Viewport bounding box in document pixel coordinates for frustum-aware eviction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportFrustum {
    pub min_x: i32,
    pub min_y: i32,
    pub max_x: i32,
    pub max_y: i32,
}

/// Runtime memory and history budget configuration mirrored from `performanceManager`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryBudgetConfig {
    /// Hard CPU RAM budget for tile data across all open documents (default 1024 MB).
    pub ram_budget_bytes: u64,
    /// Target L1 GPU VRAM tile atlas budget (default 512 MB = 1024 `Rgba16Float` slots).
    pub vram_budget_bytes: u64,
    /// Maximum history steps retained per document (clamped 10..=200, default 50).
    pub max_history_steps: usize,
    /// Whether inactive document tabs should eagerly compress to L2/L3 on tab switch.
    pub offload_inactive_tabs: bool,
}

impl Default for MemoryBudgetConfig {
    fn default() -> Self {
        Self {
            ram_budget_bytes: 1024 * 1024 * 1024,
            vram_budget_bytes: 512 * 1024 * 1024,
            max_history_steps: 50,
            offload_inactive_tabs: true,
        }
    }
}

/// Live tiered memory statistics surfaced to React's Performance settings & HUD.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStats {
    pub ram_raw_bytes: u64,
    pub ram_lz4_bytes: u64,
    pub ram_total_bytes: u64,
    pub ram_budget_bytes: u64,
    pub disk_paged_tiles: u64,
    pub disk_paged_logical_bytes: u64,
    pub vram_used_bytes: u64,
    pub vram_budget_bytes: u64,
    pub vram_slots_used: u32,
    pub vram_slots_capacity: u32,
    pub solid_tile_count: u64,
    pub raw_tile_count: u64,
    pub lz4_tile_count: u64,
    pub total_tile_count: u64,
    pub history_entry_count: u64,
    pub open_document_count: u32,
}

/// Snapshot of active document/layer/frustum state used to prioritize tile eviction.
#[derive(Debug, Clone, Default)]
pub struct EvictionContext {
    pub active_doc_id: Option<String>,
    pub active_layer_id: Option<String>,
    pub frustum: Option<ViewportFrustum>,
    /// `doc_id -> set of hidden layer_ids` for O(1) zero-allocation lookup during scoring.
    pub hidden_layers: HashMap<String, HashSet<String>>,
}

impl EvictionContext {
    #[inline]
    pub fn is_layer_hidden(&self, doc_id: &str, layer_id: &str) -> bool {
        self.hidden_layers
            .get(doc_id)
            .is_some_and(|layers| layers.contains(layer_id))
    }
}

/// Mutable tile reference item passed into [`TieredMemoryManager::enforce_budget`].
pub struct ManagedTileSlot<'a> {
    pub doc_id: &'a str,
    pub layer_id: &'a str,
    pub kind: TileKind,
    pub coord: TileCoord,
    pub tile: &'a mut Arc<TileData>,
    /// True when this slot belongs to an Undo/Redo history snapshot rather than a live layer grid.
    pub is_history: bool,
}

/// Read-only tile reference item passed into [`TieredMemoryManager::plan_budget_demotions`].
pub struct ReadOnlyTileSlot<'a> {
    pub doc_id: &'a str,
    pub layer_id: &'a str,
    pub kind: TileKind,
    pub coord: TileCoord,
    pub tile: &'a Arc<TileData>,
    pub is_history: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemotionTarget {
    Lz4,
    Disk,
}

/// Single tile group selected for off-lock compression or L3 scratch arena eviction.
pub struct PlannedDemotion {
    pub doc_id: String,
    pub layer_id: String,
    pub kind: TileKind,
    pub coord: TileCoord,
    pub original: Arc<TileData>,
    pub target: DemotionTarget,
}

/// Off-lock work plan snapshotted under a brief read lock and executed completely without holding
/// any document lock.
pub struct BudgetDemotionPlan {
    pub candidates: Vec<PlannedDemotion>,
    pub scratch: Arc<dyn ScratchBackend>,
}

/// Result of off-lock LZ4 compression / L3 arena writes ready to swap into `DocumentManager`
/// under a microsecond write lock ONLY where `Arc::ptr_eq` still matches.
pub struct ExecutedDemotionBatch {
    pub replacements: Vec<ExecutedDemotionEntry>,
    pub scratch: Arc<dyn ScratchBackend>,
    /// Content versions of `Lz4` candidates that did NOT shrink under LZ4 (noise / photos).
    /// Recorded via [`TieredMemoryManager::note_incompressible`] so idle passes skip them.
    pub incompressible_versions: Vec<u64>,
    /// Scratch sessions this batch wrote to off-lock (checked afterwards for documents that were
    /// closed meanwhile, whose freshly re-created `arena.bin` must be removed again).
    pub disk_sessions: Vec<String>,
}

pub struct ExecutedDemotionEntry {
    pub original: Arc<TileData>,
    pub demoted: Arc<TileData>,
    pub target: DemotionTarget,
}

/// Stable per-layer scratch key (no per-tile version suffix; version is stored as a native `u64`
/// component of the arena key `(layer_key, tx, ty, version)`).
#[inline]
pub fn stable_scratch_layer_key(layer_id: &str, kind: TileKind) -> String {
    match kind {
        TileKind::Raster => layer_id.to_string(),
        TileKind::Mask => format!("{layer_id}__mask"),
        TileKind::ImpastoHeight => format!("{layer_id}__impasto"),
    }
}

/// Coordinates L2 LZ4 RAM compression and L3 Scratch Disk paging.
pub struct TieredMemoryManager {
    pub config: MemoryBudgetConfig,
    scratch: Arc<dyn ScratchBackend>,
    /// Tile content versions known not to shrink under LZ4. Tile versions identify immutable
    /// content, so every copy sharing a version is equally incompressible. Pruned to versions
    /// still present on every planning pass, so it never grows unbounded.
    incompressible: std::sync::Mutex<HashSet<u64>>,
    /// RAM held outside the demotable tile slots (selection masks, floating selections, the
    /// clipboard). It cannot be paged, so it is subtracted from the tile budget.
    pinned_overhead_bytes: std::sync::atomic::AtomicU64,
}

impl TieredMemoryManager {
    pub fn new(config: MemoryBudgetConfig, scratch: Arc<dyn ScratchBackend>) -> Self {
        Self {
            config,
            scratch,
            incompressible: std::sync::Mutex::new(HashSet::new()),
            pinned_overhead_bytes: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Records non-demotable RAM (selection / clipboard buffers) that shares the RAM budget.
    pub fn set_pinned_overhead_bytes(&self, bytes: u64) {
        self.pinned_overhead_bytes
            .store(bytes, std::sync::atomic::Ordering::Relaxed);
    }

    /// Tile RAM budget after subtracting pinned overhead (floored at 1/8 of the configured
    /// budget so a giant clipboard cannot force every tile straight to disk).
    fn effective_tile_budget(&self) -> u64 {
        let budget = self.config.ram_budget_bytes.max(1);
        let overhead = self
            .pinned_overhead_bytes
            .load(std::sync::atomic::Ordering::Relaxed);
        budget.saturating_sub(overhead).max(budget / 8).max(1)
    }

    /// Records tile versions whose LZ4 attempt did not reduce RAM. Returns how many were new.
    pub fn note_incompressible(&self, versions: &[u64]) -> usize {
        if versions.is_empty() {
            return 0;
        }
        let Ok(mut set) = self.incompressible.lock() else {
            return 0;
        };
        versions.iter().filter(|v| set.insert(**v)).count()
    }

    fn incompressible_snapshot(&self, live_versions: &HashSet<u64>) -> HashSet<u64> {
        let Ok(mut set) = self.incompressible.lock() else {
            return HashSet::new();
        };
        set.retain(|v| live_versions.contains(v));
        set.clone()
    }

    pub fn scratch(&self) -> &Arc<dyn ScratchBackend> {
        &self.scratch
    }

    pub fn scratch_ref(&self) -> &dyn ScratchBackend {
        self.scratch.as_ref()
    }

    pub fn set_budget(&mut self, config: MemoryBudgetConfig) {
        self.config = config;
    }

    /// Computes live memory statistics across a slice of tile references (deduplicating shared CoW `Arc`s
    /// by pointer address so Copy-on-Write snapshots are never double-counted!).
    pub fn compute_stats<'a, I>(
        &self,
        tiles: I,
        history_entry_count: u64,
        open_document_count: u32,
    ) -> MemoryStats
    where
        I: IntoIterator<Item = &'a Arc<TileData>>,
    {
        let mut seen_ptrs: HashSet<*const TileData> = HashSet::new();
        let mut stats = MemoryStats {
            ram_budget_bytes: self.config.ram_budget_bytes,
            vram_budget_bytes: self.config.vram_budget_bytes,
            history_entry_count,
            open_document_count,
            ..Default::default()
        };

        for arc in tiles {
            let ptr = Arc::as_ptr(arc);
            if !seen_ptrs.insert(ptr) {
                continue;
            }
            stats.total_tile_count += 1;
            match &arc.storage {
                TileStorage::SolidColor { .. } => {
                    stats.solid_tile_count += 1;
                }
                TileStorage::Raw(v) => {
                    stats.raw_tile_count += 1;
                    stats.ram_raw_bytes += v.len() as u64;
                }
                TileStorage::CompressedLz4 { compressed, .. } => {
                    stats.lz4_tile_count += 1;
                    stats.ram_lz4_bytes += compressed.len() as u64;
                }
                TileStorage::PagedToDisk {
                    uncompressed_len, ..
                } => {
                    stats.disk_paged_tiles += 1;
                    stats.disk_paged_logical_bytes += *uncompressed_len as u64;
                }
            }
        }
        stats.ram_total_bytes = stats.ram_raw_bytes + stats.ram_lz4_bytes;
        stats
    }

    /// Phase 1 (brief read-only scan): identifies lowest-priority tiles exceeding `ram_budget_bytes`
    /// and returns an off-lock [`BudgetDemotionPlan`] (or `None` when already within soft budget).
    pub fn plan_budget_demotions(
        &self,
        slots: Vec<ReadOnlyTileSlot<'_>>,
        ctx: &EvictionContext,
    ) -> Option<BudgetDemotionPlan> {
        let budget = self.effective_tile_budget();
        let soft_limit = (budget * 4) / 5;
        let target_after_evict = (budget * 9) / 10;

        let mut seen: HashMap<*const TileData, usize> = HashMap::with_capacity(slots.len());
        for s in &slots {
            seen.entry(Arc::as_ptr(s.tile))
                .or_insert_with(|| s.tile.ram_bytes());
        }
        let initial_ram: u64 = seen.values().map(|&b| b as u64).sum();
        if initial_ram <= soft_limit {
            return None;
        }

        struct Group {
            lead_idx: usize,
            count: usize,
            tier: u8,
            dist: i64,
            last_access_seq: u64,
        }

        let mut ptr_to_group: HashMap<*const TileData, usize> = HashMap::with_capacity(slots.len());
        let mut groups: Vec<Group> = Vec::with_capacity(slots.len());

        for (idx, s) in slots.iter().enumerate() {
            if s.tile.ram_bytes() == 0 {
                continue;
            }
            let ptr = Arc::as_ptr(s.tile);
            let (tier, dist) = Self::score_meta(s.doc_id, s.layer_id, s.coord, s.is_history, ctx);
            if let Some(&g_idx) = ptr_to_group.get(&ptr) {
                let g = &mut groups[g_idx];
                g.count += 1;
                if tier > g.tier || (tier == g.tier && dist < g.dist) {
                    g.tier = tier;
                    g.dist = dist;
                }
                g.last_access_seq = g.last_access_seq.max(s.tile.last_access_seq);
            } else {
                let g_idx = groups.len();
                ptr_to_group.insert(ptr, g_idx);
                groups.push(Group {
                    lead_idx: idx,
                    count: 1,
                    tier,
                    dist,
                    last_access_seq: s.tile.last_access_seq,
                });
            }
        }

        groups.sort_by(|a, b| {
            a.tier
                .cmp(&b.tier)
                .then_with(|| b.dist.cmp(&a.dist))
                .then_with(|| a.last_access_seq.cmp(&b.last_access_seq))
        });

        let mut candidates = Vec::new();
        let mut projected_ram = initial_ram;
        let mut chosen_ptrs: HashSet<*const TileData> = HashSet::new();
        let live_versions: HashSet<u64> = slots.iter().map(|s| s.tile.version).collect();
        let incompressible = self.incompressible_snapshot(&live_versions);

        // Pass 1: estimate L2 LZ4 savings (~75% reduction on Raw tiles). Known-incompressible
        // tiles are skipped so they fall through to Pass 2 (disk) instead of being retried.
        for g in &groups {
            if projected_ram <= soft_limit {
                break;
            }
            let s = &slots[g.lead_idx];
            if !matches!(s.tile.storage, TileStorage::Raw(_)) {
                continue;
            }
            if incompressible.contains(&s.tile.version) {
                continue;
            }
            if Arc::strong_count(s.tile) > g.count {
                continue;
            }
            let raw_bytes = s.tile.ram_bytes() as u64;
            let est_saved = (raw_bytes * 3) / 4;
            projected_ram = projected_ram.saturating_sub(est_saved);
            chosen_ptrs.insert(Arc::as_ptr(s.tile));
            candidates.push(PlannedDemotion {
                doc_id: s.doc_id.to_string(),
                layer_id: s.layer_id.to_string(),
                kind: s.kind,
                coord: s.coord,
                original: Arc::clone(s.tile),
                target: DemotionTarget::Lz4,
            });
        }

        // Pass 2: if projected RAM still exceeds hard budget, promote lowest-priority groups to Disk
        if projected_ram > budget {
            for g in &groups {
                if projected_ram <= target_after_evict {
                    break;
                }
                let s = &slots[g.lead_idx];
                let ram = s.tile.ram_bytes() as u64;
                if ram == 0 || Arc::strong_count(s.tile) > g.count {
                    continue;
                }
                let ptr = Arc::as_ptr(s.tile);
                if chosen_ptrs.contains(&ptr) {
                    // Upgrade already-queued Lz4 candidate to Disk and account for remaining ~25%
                    if let Some(existing) = candidates
                        .iter_mut()
                        .find(|c| Arc::ptr_eq(&c.original, s.tile))
                    {
                        existing.target = DemotionTarget::Disk;
                        let rem = ram - (ram * 3) / 4;
                        projected_ram = projected_ram.saturating_sub(rem);
                    }
                } else {
                    chosen_ptrs.insert(ptr);
                    projected_ram = projected_ram.saturating_sub(ram);
                    candidates.push(PlannedDemotion {
                        doc_id: s.doc_id.to_string(),
                        layer_id: s.layer_id.to_string(),
                        kind: s.kind,
                        coord: s.coord,
                        original: Arc::clone(s.tile),
                        target: DemotionTarget::Disk,
                    });
                }
            }
        }

        if candidates.is_empty() {
            None
        } else {
            Some(BudgetDemotionPlan {
                candidates,
                scratch: Arc::clone(&self.scratch),
            })
        }
    }

    /// Proactive idle L2 LZ4 pass: compresses unshared `TileStorage::Raw` tiles belonging solely
    /// to undo/redo history, hidden layers, or inactive tabs (up to `max_batch` tiles per pass)
    /// WITHOUT waiting for RAM to reach 80% of a multi-gigabyte budget. When total raw CPU tile
    /// RAM still exceeds a 160 MiB soft cap (e.g. multi-layer 8K–16K canvases), also compresses
    /// non-active layers' raw tiles (already GPU-cached for 0 ms render cost) while always leaving
    /// the active layer's visible tiles uncompressed for 0 ms stroke latency.
    pub fn plan_idle_lz4_demotions(
        &self,
        slots: Vec<ReadOnlyTileSlot<'_>>,
        ctx: &EvictionContext,
        max_batch: usize,
    ) -> Option<BudgetDemotionPlan> {
        const IDLE_LIVE_RAW_SOFT_CAP_BYTES: u64 = 160 * 1024 * 1024;
        if max_batch == 0 || slots.is_empty() {
            return None;
        }
        struct IdleGroup {
            lead_idx: usize,
            count: usize,
            raw_bytes: u64,
            all_cold: bool,
            all_non_active: bool,
            tier: u8,
            last_access_seq: u64,
        }

        let mut ptr_to_group: HashMap<*const TileData, usize> = HashMap::with_capacity(slots.len());
        let mut groups: Vec<IdleGroup> = Vec::with_capacity(slots.len());
        let mut total_raw_bytes = 0u64;

        for (idx, s) in slots.iter().enumerate() {
            if !matches!(s.tile.storage, TileStorage::Raw(_)) {
                continue;
            }
            let is_inactive_doc = self.config.offload_inactive_tabs
                && ctx.active_doc_id.as_deref() != Some(s.doc_id);
            let is_cold_slot =
                s.is_history || is_inactive_doc || ctx.is_layer_hidden(s.doc_id, s.layer_id);
            let is_active_layer_live = !s.is_history
                && ctx.active_doc_id.as_deref() == Some(s.doc_id)
                && ctx.active_layer_id.as_deref() == Some(s.layer_id);
            let is_non_active_slot = is_cold_slot || !is_active_layer_live;
            let (tier, _) = Self::score_meta(s.doc_id, s.layer_id, s.coord, s.is_history, ctx);
            let ptr = Arc::as_ptr(s.tile);
            if let Some(&g_idx) = ptr_to_group.get(&ptr) {
                let g = &mut groups[g_idx];
                g.count += 1;
                g.all_cold &= is_cold_slot;
                g.all_non_active &= is_non_active_slot;
                g.tier = g.tier.max(tier);
                g.last_access_seq = g.last_access_seq.max(s.tile.last_access_seq);
            } else {
                let raw_bytes = s.tile.ram_bytes() as u64;
                total_raw_bytes = total_raw_bytes.saturating_add(raw_bytes);
                let g_idx = groups.len();
                ptr_to_group.insert(ptr, g_idx);
                groups.push(IdleGroup {
                    lead_idx: idx,
                    count: 1,
                    raw_bytes,
                    all_cold: is_cold_slot,
                    all_non_active: is_non_active_slot,
                    tier,
                    last_access_seq: s.tile.last_access_seq,
                });
            }
        }

        let live_versions: HashSet<u64> = slots.iter().map(|s| s.tile.version).collect();
        let incompressible = self.incompressible_snapshot(&live_versions);
        let over_soft_cap = total_raw_bytes > IDLE_LIVE_RAW_SOFT_CAP_BYTES;
        groups.retain(|g| {
            let s = &slots[g.lead_idx];
            let eligible = g.all_cold || (over_soft_cap && g.all_non_active);
            eligible
                && Arc::strong_count(s.tile) <= g.count
                && !incompressible.contains(&s.tile.version)
        });
        if groups.is_empty() {
            return None;
        }

        // Prioritize cold tiles (history/hidden/inactive) strictly before non-active live layers.
        groups.sort_by(|a, b| {
            b.all_cold
                .cmp(&a.all_cold)
                .then_with(|| a.tier.cmp(&b.tier))
                .then_with(|| a.last_access_seq.cmp(&b.last_access_seq))
        });

        let mut remaining_over_soft_cap =
            total_raw_bytes.saturating_sub(IDLE_LIVE_RAW_SOFT_CAP_BYTES);
        let mut candidates: Vec<PlannedDemotion> = Vec::with_capacity(max_batch.min(groups.len()));
        for g in groups {
            if candidates.len() >= max_batch {
                break;
            }
            if !g.all_cold {
                if remaining_over_soft_cap == 0 {
                    continue;
                }
                remaining_over_soft_cap = remaining_over_soft_cap.saturating_sub(g.raw_bytes);
            }
            let s = &slots[g.lead_idx];
            candidates.push(PlannedDemotion {
                doc_id: s.doc_id.to_string(),
                layer_id: s.layer_id.to_string(),
                kind: s.kind,
                coord: s.coord,
                original: Arc::clone(s.tile),
                target: DemotionTarget::Lz4,
            });
        }

        if candidates.is_empty() {
            None
        } else {
            Some(BudgetDemotionPlan {
                candidates,
                scratch: Arc::clone(&self.scratch),
            })
        }
    }

    /// Phase 2 (ZERO locks held): compresses planned tiles with LZ4 (in parallel via Rayon for
    /// large batches) and writes L3 disk candidates in batched per-session arena writes completely
    /// off the render/document locks.
    pub fn execute_demotion_plan(plan: BudgetDemotionPlan) -> Result<ExecutedDemotionBatch, String> {
        let mut replacements = Vec::with_capacity(plan.candidates.len());
        let mut disk_batches: HashMap<String, Vec<ScratchTileWrite>> = HashMap::new();
        let mut disk_replacements: Vec<ExecutedDemotionEntry> = Vec::new();
        let mut incompressible_versions: Vec<u64> = Vec::new();
        let mut lz4_items: Vec<Arc<TileData>> = Vec::new();

        for item in plan.candidates {
            match item.target {
                DemotionTarget::Lz4 => {
                    lz4_items.push(item.original);
                }
                DemotionTarget::Disk => {
                    if item.original.is_solid() || item.original.is_paged_to_disk() {
                        continue;
                    }
                    let Ok(raw) = item.original.materialize_raw(Some(plan.scratch.as_ref())) else {
                        continue;
                    };
                    let uncompressed_len = raw.len() as u32;
                    let layer_key = stable_scratch_layer_key(&item.layer_id, item.kind);
                    disk_batches
                        .entry(item.doc_id.clone())
                        .or_default()
                        .push(ScratchTileWrite {
                            layer_key: layer_key.clone(),
                            tx: item.coord.tx,
                            ty: item.coord.ty,
                            version: item.original.version,
                            data: raw,
                        });
                    let demoted = TileData {
                        format: item.original.format,
                        kind: item.original.kind,
                        storage: TileStorage::PagedToDisk {
                            session_id: item.doc_id,
                            layer_key,
                            tx: item.coord.tx,
                            ty: item.coord.ty,
                            uncompressed_len,
                        },
                        version: item.original.version,
                        remote_epoch: item.original.remote_epoch,
                        last_access_seq: item.original.last_access_seq,
                    };
                    disk_replacements.push(ExecutedDemotionEntry {
                        original: item.original,
                        demoted: Arc::new(demoted),
                        target: DemotionTarget::Disk,
                    });
                }
            }
        }

        if lz4_items.len() >= 8 {
            let results: Vec<(Arc<TileData>, Option<TileData>)> = lz4_items
                .into_par_iter()
                .map(|orig| {
                    let demoted = orig.to_demoted_lz4().map(|(td, _)| td);
                    (orig, demoted)
                })
                .collect();
            for (original, demoted_opt) in results {
                if let Some(new_td) = demoted_opt {
                    replacements.push(ExecutedDemotionEntry {
                        original,
                        demoted: Arc::new(new_td),
                        target: DemotionTarget::Lz4,
                    });
                } else if matches!(original.storage, TileStorage::Raw(_)) {
                    incompressible_versions.push(original.version);
                }
            }
        } else {
            for original in lz4_items {
                if let Some((new_td, _freed)) = original.to_demoted_lz4() {
                    replacements.push(ExecutedDemotionEntry {
                        original,
                        demoted: Arc::new(new_td),
                        target: DemotionTarget::Lz4,
                    });
                } else if matches!(original.storage, TileStorage::Raw(_)) {
                    incompressible_versions.push(original.version);
                }
            }
        }

        // Flush all L3 disk tiles per session in ONE batched write per document (off-lock!).
        let mut disk_sessions: Vec<String> = Vec::with_capacity(disk_batches.len());
        for (doc_id, writes) in disk_batches {
            disk_sessions.push(doc_id.clone());
            plan.scratch.init_session(&doc_id)?;
            plan.scratch.write_tiles(&doc_id, writes)?;
        }
        replacements.extend(disk_replacements);

        Ok(ExecutedDemotionBatch {
            replacements,
            scratch: plan.scratch,
            incompressible_versions,
            disk_sessions,
        })
    }

    /// Phase 3 (brief write lock): swaps demoted `Arc<TileData>`s into `slots` ONLY where the
    /// exact original `Arc` pointer is still live and unshared outside `slots` + `batch`.
    pub fn apply_executed_demotions(
        slots: &mut [ManagedTileSlot<'_>],
        batch: ExecutedDemotionBatch,
    ) -> (usize, usize, u64) {
        if batch.replacements.is_empty() {
            return (0, 0, 0);
        }
        let initial_ram = Self::unique_ram_bytes(slots);
        let mut ptr_to_indices: HashMap<*const TileData, Vec<usize>> =
            HashMap::with_capacity(slots.len());
        for (idx, s) in slots.iter().enumerate() {
            ptr_to_indices
                .entry(Arc::as_ptr(s.tile))
                .or_default()
                .push(idx);
        }

        let mut lz4_count = 0usize;
        let mut disk_count = 0usize;
        for entry in batch.replacements {
            let orig_ptr = Arc::as_ptr(&entry.original);
            let Some(indices) = ptr_to_indices.get(&orig_ptr) else {
                continue;
            };
            // `entry.original` holds 1 strong ref + each slot in `indices` holds 1 strong ref.
            // Only swap when NO external snapshot/worker is holding the old uncompressed buffer.
            let expected_strong = indices.len() + 1;
            if Arc::strong_count(&entry.original) != expected_strong {
                continue;
            }
            for &idx in indices {
                *slots[idx].tile = Arc::clone(&entry.demoted);
            }
            match entry.target {
                DemotionTarget::Lz4 => lz4_count += 1,
                DemotionTarget::Disk => disk_count += 1,
            }
        }
        let final_ram = Self::unique_ram_bytes(slots);
        (lz4_count, disk_count, initial_ram.saturating_sub(final_ram))
    }

    /// Enforces `ram_budget_bytes` across all supplied tiles synchronously (used by tests and
    /// explicit `set_memory_budget` calls).
    pub fn enforce_budget(
        &self,
        mut slots: Vec<ManagedTileSlot<'_>>,
        ctx: &EvictionContext,
    ) -> Result<(usize, usize, u64), String> {
        let budget = self.effective_tile_budget();
        let soft_limit = (budget * 4) / 5; // 80% triggers fast L2 LZ4 compression
        let target_after_evict = (budget * 9) / 10; // 90% target after L3 paging

        let initial_ram = Self::unique_ram_bytes(&slots);
        let mut total_ram = initial_ram;
        if total_ram <= soft_limit {
            return Ok((0, 0, 0));
        }

        struct TileGroup {
            indices: Vec<usize>,
            tier: u8,
            dist: i64,
            last_access_seq: u64,
        }

        let mut ptr_to_group: HashMap<*const TileData, usize> = HashMap::with_capacity(slots.len());
        let mut groups: Vec<TileGroup> = Vec::with_capacity(slots.len());

        for (idx, s) in slots.iter().enumerate() {
            if s.tile.ram_bytes() == 0 {
                continue;
            }
            let ptr = Arc::as_ptr(s.tile);
            let (tier, dist) = Self::score_slot(s, ctx);
            if let Some(&g_idx) = ptr_to_group.get(&ptr) {
                let g = &mut groups[g_idx];
                g.indices.push(idx);
                if tier > g.tier || (tier == g.tier && dist < g.dist) {
                    g.tier = tier;
                    g.dist = dist;
                }
                g.last_access_seq = g.last_access_seq.max(s.tile.last_access_seq);
            } else {
                let g_idx = groups.len();
                ptr_to_group.insert(ptr, g_idx);
                groups.push(TileGroup {
                    indices: vec![idx],
                    tier,
                    dist,
                    last_access_seq: s.tile.last_access_seq,
                });
            }
        }

        groups.sort_by(|a, b| {
            a.tier
                .cmp(&b.tier)
                .then_with(|| b.dist.cmp(&a.dist))
                .then_with(|| a.last_access_seq.cmp(&b.last_access_seq))
        });

        let mut lz4_count = 0usize;
        let mut disk_count = 0usize;

        // Pass 1: Demote Raw -> L2 LZ4 RAM (fast, zero disk I/O)
        for group in &groups {
            if total_ram <= soft_limit {
                break;
            }
            let lead_idx = group.indices[0];
            if !matches!(slots[lead_idx].tile.storage, TileStorage::Raw(_)) {
                continue;
            }
            let strong = Arc::strong_count(slots[lead_idx].tile);
            if strong > group.indices.len() {
                continue;
            }
            if strong == 1 && group.indices.len() == 1 {
                let td = Arc::make_mut(slots[lead_idx].tile);
                let freed = td.demote_to_lz4() as u64;
                if freed > 0 {
                    lz4_count += 1;
                    total_ram = total_ram.saturating_sub(freed);
                }
            } else if let Some((new_td, freed)) = slots[lead_idx].tile.to_demoted_lz4() {
                let new_arc = Arc::new(new_td);
                for &idx in &group.indices {
                    *slots[idx].tile = Arc::clone(&new_arc);
                }
                if freed > 0 {
                    lz4_count += 1;
                    total_ram = total_ram.saturating_sub(freed as u64);
                }
            }
        }

        total_ram = Self::unique_ram_bytes(&slots);
        if total_ram <= budget {
            let actual_freed = initial_ram.saturating_sub(total_ram);
            return Ok((lz4_count, disk_count, actual_freed));
        }

        // Pass 2: Demote L2/Raw -> L3 Scratch Disk (batched per session, stable layer key + version!)
        let mut to_page: Vec<usize> = Vec::new();
        let mut projected = total_ram;
        for (g_idx, group) in groups.iter().enumerate() {
            if projected <= target_after_evict {
                break;
            }
            let lead_idx = group.indices[0];
            let ram = slots[lead_idx].tile.ram_bytes() as u64;
            if ram == 0 {
                continue;
            }
            if Arc::strong_count(slots[lead_idx].tile) > group.indices.len() {
                continue;
            }
            to_page.push(g_idx);
            projected = projected.saturating_sub(ram);
        }

        if !to_page.is_empty() {
            let mut initialized_sessions: HashSet<&str> = HashSet::new();
            for g_idx in to_page {
                let group = &groups[g_idx];
                let lead_idx = group.indices[0];
                let strong = Arc::strong_count(slots[lead_idx].tile);
                if strong > group.indices.len() {
                    continue;
                }
                let doc_id = slots[lead_idx].doc_id;
                let layer_id = slots[lead_idx].layer_id;
                let kind = slots[lead_idx].kind;
                let coord = slots[lead_idx].coord;
                if initialized_sessions.insert(doc_id) {
                    self.scratch.init_session(doc_id)?;
                }
                let layer_key = stable_scratch_layer_key(layer_id, kind);

                if strong == 1 && group.indices.len() == 1 {
                    let td = Arc::make_mut(slots[lead_idx].tile);
                    let freed = td.demote_to_disk(
                        doc_id,
                        &layer_key,
                        coord,
                        self.scratch.as_ref(),
                    )? as u64;
                    if freed > 0 {
                        disk_count += 1;
                    }
                } else if let Some((new_td, freed)) = slots[lead_idx].tile.to_demoted_disk(
                    doc_id,
                    &layer_key,
                    coord,
                    self.scratch.as_ref(),
                )? {
                    let new_arc = Arc::new(new_td);
                    for &idx in &group.indices {
                        *slots[idx].tile = Arc::clone(&new_arc);
                    }
                    if freed > 0 {
                        disk_count += 1;
                    }
                }
            }
        }

        let final_ram = Self::unique_ram_bytes(&slots);
        let actual_freed = initial_ram.saturating_sub(final_ram);
        Ok((lz4_count, disk_count, actual_freed))
    }

    /// Compresses all eligible `Raw` tiles in `slots` to L2 LZ4 RAM (e.g. when switching away from a tab),
    /// deduplicating CoW-shared `Arc`s and skipping any `Arc` with external holders so RAM never grows.
    pub fn compress_all_to_lz4(&self, mut slots: Vec<ManagedTileSlot<'_>>) -> (usize, u64) {
        let initial_ram = Self::unique_ram_bytes(&slots);
        let mut ptr_to_indices: HashMap<*const TileData, Vec<usize>> =
            HashMap::with_capacity(slots.len());
        for (idx, s) in slots.iter().enumerate() {
            if matches!(s.tile.storage, TileStorage::Raw(_)) {
                ptr_to_indices
                    .entry(Arc::as_ptr(s.tile))
                    .or_default()
                    .push(idx);
            }
        }
        let mut count = 0usize;
        for indices in ptr_to_indices.values() {
            let lead = indices[0];
            let strong = Arc::strong_count(slots[lead].tile);
            if strong > indices.len() {
                continue;
            }
            if strong == 1 && indices.len() == 1 {
                let td = Arc::make_mut(slots[lead].tile);
                if td.demote_to_lz4() > 0 {
                    count += 1;
                }
            } else if let Some((new_td, freed)) = slots[lead].tile.to_demoted_lz4() {
                let new_arc = Arc::new(new_td);
                for &idx in indices {
                    *slots[idx].tile = Arc::clone(&new_arc);
                }
                if freed > 0 {
                    count += 1;
                }
            }
        }
        let final_ram = Self::unique_ram_bytes(&slots);
        (count, initial_ram.saturating_sub(final_ram))
    }

    /// Pages all eligible tiles in `slots` to L3 Scratch Disk (explicit memory purge / tab offload),
    /// deduplicating CoW-shared `Arc`s and skipping any `Arc` with external holders so RAM never grows.
    pub fn evict_all_to_disk(
        &self,
        mut slots: Vec<ManagedTileSlot<'_>>,
    ) -> Result<(usize, u64), String> {
        let initial_ram = Self::unique_ram_bytes(&slots);
        let mut ptr_to_indices: HashMap<*const TileData, Vec<usize>> =
            HashMap::with_capacity(slots.len());
        for (idx, s) in slots.iter().enumerate() {
            if s.tile.ram_bytes() > 0 {
                ptr_to_indices
                    .entry(Arc::as_ptr(s.tile))
                    .or_default()
                    .push(idx);
            }
        }
        let mut count = 0usize;
        let mut initialized: HashSet<String> = HashSet::new();
        for indices in ptr_to_indices.values() {
            let lead = indices[0];
            let strong = Arc::strong_count(slots[lead].tile);
            if strong > indices.len() {
                continue;
            }
            let doc_id = slots[lead].doc_id;
            let layer_id = slots[lead].layer_id;
            let kind = slots[lead].kind;
            let coord = slots[lead].coord;
            if initialized.insert(doc_id.to_string()) {
                self.scratch.init_session(doc_id)?;
            }
            let layer_key = stable_scratch_layer_key(layer_id, kind);
            if strong == 1 && indices.len() == 1 {
                let td = Arc::make_mut(slots[lead].tile);
                if td.demote_to_disk(doc_id, &layer_key, coord, self.scratch.as_ref())? > 0 {
                    count += 1;
                }
            } else if let Some((new_td, freed)) =
                slots[lead]
                    .tile
                    .to_demoted_disk(doc_id, &layer_key, coord, self.scratch.as_ref())?
            {
                let new_arc = Arc::new(new_td);
                for &idx in indices {
                    *slots[idx].tile = Arc::clone(&new_arc);
                }
                if freed > 0 {
                    count += 1;
                }
            }
        }
        let final_ram = Self::unique_ram_bytes(&slots);
        Ok((count, initial_ram.saturating_sub(final_ram)))
    }

    fn unique_ram_bytes(slots: &[ManagedTileSlot<'_>]) -> u64 {
        let mut seen: HashMap<*const TileData, usize> = HashMap::with_capacity(slots.len());
        for s in slots {
            seen.entry(Arc::as_ptr(s.tile))
                .or_insert_with(|| s.tile.ram_bytes());
        }
        seen.values().map(|&b| b as u64).sum()
    }

    #[inline]
    fn score_slot(slot: &ManagedTileSlot<'_>, ctx: &EvictionContext) -> (u8, i64) {
        Self::score_meta(slot.doc_id, slot.layer_id, slot.coord, slot.is_history, ctx)
    }

    #[inline]
    fn score_meta(
        doc_id: &str,
        layer_id: &str,
        coord: TileCoord,
        is_history: bool,
        ctx: &EvictionContext,
    ) -> (u8, i64) {
        if is_history {
            // Cold undo/redo history snapshots are lowest retention priority (evict before live canvas tiles)
            return (0, i64::MAX / 4);
        }
        let is_active_doc = ctx
            .active_doc_id
            .as_deref()
            .map(|id| id == doc_id)
            .unwrap_or(true);
        if !is_active_doc {
            return (0, i64::MAX / 2);
        }
        if ctx.is_layer_hidden(doc_id, layer_id) {
            return (0, 0);
        }

        let frustum_dist = if let Some(f) = ctx.frustum {
            let min_tx = pixel_to_tile_coord(f.min_x, 0);
            let max_tx = pixel_to_tile_coord(f.max_x, 0);
            let min_ty = pixel_to_tile_coord(f.min_y, 0);
            let max_ty = pixel_to_tile_coord(f.max_y, 0);
            let dx = if coord.tx < min_tx {
                (min_tx - coord.tx) as i64
            } else if coord.tx > max_tx {
                (coord.tx - max_tx) as i64
            } else {
                0
            };
            let dy = if coord.ty < min_ty {
                (min_ty - coord.ty) as i64
            } else if coord.ty > max_ty {
                (coord.ty - max_ty) as i64
            } else {
                0
            };
            dx * dx + dy * dy
        } else {
            0
        };

        if frustum_dist > 0 {
            return (1, frustum_dist);
        }

        let is_active_layer = ctx
            .active_layer_id
            .as_deref()
            .map(|id| id == layer_id)
            .unwrap_or(false);
        if is_active_layer {
            (3, 0)
        } else {
            (2, 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::InMemoryScratchBackend;
    use crate::tiles::{TileFormat, TileKind};

    fn make_raw_tile(byte: u8) -> Arc<TileData> {
        let mut buf = vec![byte; 256 * 256 * 4];
        // Add slight non-zero variation so auto-compact doesn't collapse to Solid while LZ4 compresses strongly
        buf[0] = byte.wrapping_add(1);
        Arc::new(TileData::from_raw(
            TileFormat::Color32Bit,
            TileKind::Raster,
            buf,
        ))
    }

    #[test]
    fn idle_lz4_compresses_cold_history_and_hidden_tiles_but_preserves_live_visible() {
        let mgr = TieredMemoryManager::new(
            MemoryBudgetConfig {
                ram_budget_bytes: 512 * 1024 * 1024, // well above test tiles
                ..Default::default()
            },
            Arc::new(InMemoryScratchBackend::new()),
        );

        let mut live_visible = make_raw_tile(10);
        let mut live_hidden = make_raw_tile(20);
        let mut history_only = make_raw_tile(30);
        let mut history_shared = Arc::clone(&live_visible);
        let mut inactive_doc = make_raw_tile(40);

        let mut ctx = EvictionContext {
            active_doc_id: Some("doc1".to_string()),
            active_layer_id: Some("layer_vis".to_string()),
            ..Default::default()
        };
        ctx.hidden_layers
            .entry("doc1".to_string())
            .or_default()
            .insert("layer_hid".to_string());

        let plan = {
            let slots = vec![
                ReadOnlyTileSlot {
                    doc_id: "doc1",
                    layer_id: "layer_vis",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(0, 0),
                    is_history: false,
                    tile: &live_visible,
                },
                ReadOnlyTileSlot {
                    doc_id: "doc1",
                    layer_id: "layer_hid",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(0, 0),
                    is_history: false,
                    tile: &live_hidden,
                },
                ReadOnlyTileSlot {
                    doc_id: "doc1",
                    layer_id: "layer_vis",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(1, 0),
                    is_history: true,
                    tile: &history_only,
                },
                ReadOnlyTileSlot {
                    doc_id: "doc1",
                    layer_id: "layer_vis",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(0, 0),
                    is_history: true,
                    tile: &history_shared,
                },
                ReadOnlyTileSlot {
                    doc_id: "doc2",
                    layer_id: "layer_other",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(0, 0),
                    is_history: false,
                    tile: &inactive_doc,
                },
            ];
            mgr.plan_idle_lz4_demotions(slots, &ctx, 16)
        }
        .expect("expected idle LZ4 demotion plan");

        // Must plan exactly the 3 cold unshared tiles (history_only, live_hidden, inactive_doc)
        // and MUST NOT touch live_visible or history_shared (shared with live_visible).
        assert_eq!(plan.candidates.len(), 3);
        let batch = TieredMemoryManager::execute_demotion_plan(plan).expect("execute");
        let (lz4_count, disk_count, freed) = {
            let mut mut_slots = vec![
                ManagedTileSlot {
                    doc_id: "doc1",
                    layer_id: "layer_vis",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(0, 0),
                    is_history: false,
                    tile: &mut live_visible,
                },
                ManagedTileSlot {
                    doc_id: "doc1",
                    layer_id: "layer_hid",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(0, 0),
                    is_history: false,
                    tile: &mut live_hidden,
                },
                ManagedTileSlot {
                    doc_id: "doc1",
                    layer_id: "layer_vis",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(1, 0),
                    is_history: true,
                    tile: &mut history_only,
                },
                ManagedTileSlot {
                    doc_id: "doc1",
                    layer_id: "layer_vis",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(0, 0),
                    is_history: true,
                    tile: &mut history_shared,
                },
                ManagedTileSlot {
                    doc_id: "doc2",
                    layer_id: "layer_other",
                    kind: TileKind::Raster,
                    coord: TileCoord::new(0, 0),
                    is_history: false,
                    tile: &mut inactive_doc,
                },
            ];
            TieredMemoryManager::apply_executed_demotions(&mut mut_slots, batch)
        };

        assert_eq!(lz4_count, 3);
        assert_eq!(disk_count, 0);
        assert!(freed > 700_000, "expected >700KB freed, got {freed}");
        assert!(matches!(live_visible.storage, TileStorage::Raw(_)));
        assert!(matches!(history_shared.storage, TileStorage::Raw(_)));
        assert!(matches!(live_hidden.storage, TileStorage::CompressedLz4 { .. }));
        assert!(matches!(history_only.storage, TileStorage::CompressedLz4 { .. }));
        assert!(matches!(inactive_doc.storage, TileStorage::CompressedLz4 { .. }));
    }
}
