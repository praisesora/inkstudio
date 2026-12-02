//! Tiered RAM / LZ4 / Scratch Disk Memory Manager.
//!
//! Enforces configured RAM budgets across all open documents using a 4-tier frustum-aware LRU
//! eviction policy:
//! 1. **L2 Demotion (Raw -> LZ4 RAM):** Cold tiles are LZ4-compressed in place via `lz4_flex`,
//!    reclaiming 5–20× memory with zero disk I/O.
//! 2. **L3 Eviction (LZ4/Raw -> Scratch Disk):** When compressed RAM still exceeds the budget,
//!    lowest-priority tiles are written directly in-process to [`ScratchBackend`].

use super::scratch::ScratchBackend;
use crate::tiles::{pixel_to_tile_coord, TileCoord, TileData, TileKind, TileStorage};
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
    /// Target L1 GPU VRAM tile atlas budget (default 128 MB = 256 `Rgba16Float` slots).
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
            vram_budget_bytes: 128 * 1024 * 1024,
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
    pub hidden_layers: HashSet<(String, String)>, // (doc_id, layer_id)
}

/// Mutable tile reference item passed into [`TieredMemoryManager::enforce_budget`].
pub struct ManagedTileSlot<'a> {
    pub doc_id: &'a str,
    pub layer_id: &'a str,
    pub kind: TileKind,
    pub coord: TileCoord,
    pub tile: &'a mut Arc<TileData>,
}

/// Coordinates L2 LZ4 RAM compression and L3 Scratch Disk paging.
pub struct TieredMemoryManager {
    pub config: MemoryBudgetConfig,
    scratch: Arc<dyn ScratchBackend>,
}

impl TieredMemoryManager {
    pub fn new(config: MemoryBudgetConfig, scratch: Arc<dyn ScratchBackend>) -> Self {
        Self { config, scratch }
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

    /// Enforces `ram_budget_bytes` across all supplied tiles:
    /// - Pass 1 (L2): Compresses lowest-priority `Raw` tiles to `CompressedLz4` (or `SolidColor`)
    ///   when total RAM exceeds `soft_target` (80% of budget).
    /// - Pass 2 (L3): Pages lowest-priority remaining `Raw` / `CompressedLz4` tiles to scratch disk
    ///   when total RAM still exceeds `ram_budget_bytes` (down to 90% of budget).
    ///
    /// Returns `(lz4_compressed_count, disk_paged_count, bytes_freed)`.
    pub fn enforce_budget(
        &self,
        mut slots: Vec<ManagedTileSlot<'_>>,
        ctx: &EvictionContext,
    ) -> Result<(usize, usize, u64), String> {
        let budget = self.config.ram_budget_bytes.max(1);
        let soft_limit = (budget * 4) / 5; // 80% triggers fast L2 LZ4 compression
        let target_after_evict = (budget * 9) / 10; // 90% target after L3 paging

        let mut total_ram = Self::unique_ram_bytes(&slots);
        if total_ram <= soft_limit {
            return Ok((0, 0, 0));
        }

        // Score every slot by 4-tier frustum-aware LRU priority
        let mut order: Vec<(usize, u8, i64, u64)> = slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.tile.ram_bytes() > 0)
            .map(|(idx, s)| {
                let (tier, dist) = Self::score_slot(s, ctx);
                (idx, tier, dist, s.tile.last_access_seq)
            })
            .collect();

        order.sort_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| b.2.cmp(&a.2)) // Farthest outside frustum first
                .then_with(|| a.3.cmp(&b.3)) // Oldest access sequence first
        });

        let mut lz4_count = 0usize;
        let mut disk_count = 0usize;
        let mut freed_total = 0u64;

        // Pass 1: Demote Raw -> L2 LZ4 RAM (fast, zero disk I/O)
        for &(idx, _, _, _) in &order {
            if total_ram <= soft_limit {
                break;
            }
            let slot = &mut slots[idx];
            if !matches!(slot.tile.storage, TileStorage::Raw(_)) {
                continue;
            }
            // Only mutate in-place when uniquely owned or make CoW copy (still shrinks total unique RAM
            // if the old Arc is no longer held elsewhere).
            let td = Arc::make_mut(slot.tile);
            let freed = td.demote_to_lz4() as u64;
            if freed > 0 {
                lz4_count += 1;
                freed_total += freed;
                total_ram = total_ram.saturating_sub(freed);
            }
        }

        total_ram = Self::unique_ram_bytes(&slots);
        if total_ram <= budget {
            return Ok((lz4_count, disk_count, freed_total));
        }

        // Pass 2: Demote L2/Raw -> L3 Scratch Disk (in-process zero-IPC write!)
        // Group writes by session_id for batched disk I/O
        let mut to_page: Vec<usize> = Vec::new();
        let mut projected = total_ram;
        for &(idx, _, _, _) in &order {
            if projected <= target_after_evict {
                break;
            }
            let ram = slots[idx].tile.ram_bytes() as u64;
            if ram == 0 {
                continue;
            }
            to_page.push(idx);
            projected = projected.saturating_sub(ram);
        }

        if !to_page.is_empty() {
            let mut initialized_sessions: HashSet<&str> = HashSet::new();
            for idx in to_page {
                let slot = &mut slots[idx];
                if initialized_sessions.insert(slot.doc_id) {
                    self.scratch.init_session(slot.doc_id)?;
                }
                let layer_key = match slot.kind {
                    TileKind::Raster => slot.layer_id.to_string(),
                    TileKind::Mask => format!("{}__mask", slot.layer_id),
                    TileKind::ImpastoHeight => format!("{}__impasto", slot.layer_id),
                };
                let td = Arc::make_mut(slot.tile);
                let freed = td.demote_to_disk(
                    slot.doc_id,
                    &layer_key,
                    slot.coord,
                    self.scratch.as_ref(),
                )? as u64;
                if freed > 0 {
                    disk_count += 1;
                    freed_total += freed;
                }
            }
        }

        Ok((lz4_count, disk_count, freed_total))
    }

    /// Compresses all `Raw` tiles in `slots` to L2 LZ4 RAM (e.g. when switching away from a tab).
    pub fn compress_all_to_lz4(&self, mut slots: Vec<ManagedTileSlot<'_>>) -> (usize, u64) {
        let mut count = 0usize;
        let mut freed = 0u64;
        for slot in &mut slots {
            if matches!(slot.tile.storage, TileStorage::Raw(_)) {
                let td = Arc::make_mut(slot.tile);
                let f = td.demote_to_lz4() as u64;
                if f > 0 {
                    count += 1;
                    freed += f;
                }
            }
        }
        (count, freed)
    }

    /// Pages all eligible tiles in `slots` to L3 Scratch Disk (explicit memory purge / tab offload).
    pub fn evict_all_to_disk(
        &self,
        mut slots: Vec<ManagedTileSlot<'_>>,
    ) -> Result<(usize, u64), String> {
        let mut count = 0usize;
        let mut freed = 0u64;
        let mut initialized: HashSet<String> = HashSet::new();
        for slot in &mut slots {
            if slot.tile.ram_bytes() == 0 {
                continue;
            }
            if initialized.insert(slot.doc_id.to_string()) {
                self.scratch.init_session(slot.doc_id)?;
            }
            let layer_key = match slot.kind {
                TileKind::Raster => slot.layer_id.to_string(),
                TileKind::Mask => format!("{}__mask", slot.layer_id),
                TileKind::ImpastoHeight => format!("{}__impasto", slot.layer_id),
            };
            let td = Arc::make_mut(slot.tile);
            let f = td.demote_to_disk(
                slot.doc_id,
                &layer_key,
                slot.coord,
                self.scratch.as_ref(),
            )? as u64;
            if f > 0 {
                count += 1;
                freed += f;
            }
        }
        Ok((count, freed))
    }

    fn unique_ram_bytes(slots: &[ManagedTileSlot<'_>]) -> u64 {
        let mut seen: HashMap<*const TileData, usize> = HashMap::with_capacity(slots.len());
        for s in slots {
            seen.entry(Arc::as_ptr(s.tile))
                .or_insert_with(|| s.tile.ram_bytes());
        }
        seen.values().map(|&b| b as u64).sum()
    }

    fn score_slot(slot: &ManagedTileSlot<'_>, ctx: &EvictionContext) -> (u8, i64) {
        let is_active_doc = ctx
            .active_doc_id
            .as_deref()
            .map(|id| id == slot.doc_id)
            .unwrap_or(true);
        if !is_active_doc {
            return (0, i64::MAX / 2);
        }
        let is_hidden = ctx
            .hidden_layers
            .contains(&(slot.doc_id.to_string(), slot.layer_id.to_string()));
        if is_hidden {
            return (0, 0);
        }

        let frustum_dist = if let Some(f) = ctx.frustum {
            let min_tx = pixel_to_tile_coord(f.min_x, 0);
            let max_tx = pixel_to_tile_coord(f.max_x, 0);
            let min_ty = pixel_to_tile_coord(f.min_y, 0);
            let max_ty = pixel_to_tile_coord(f.max_y, 0);
            let dx = if slot.coord.tx < min_tx {
                (min_tx - slot.coord.tx) as i64
            } else if slot.coord.tx > max_tx {
                (slot.coord.tx - max_tx) as i64
            } else {
                0
            };
            let dy = if slot.coord.ty < min_ty {
                (min_ty - slot.coord.ty) as i64
            } else if slot.coord.ty > max_ty {
                (slot.coord.ty - max_ty) as i64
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
            .map(|id| id == slot.layer_id)
            .unwrap_or(false);
        if is_active_layer {
            (3, 0)
        } else {
            (2, 0)
        }
    }
}
