//! Tiered memory management across L1 (GPU VRAM `Rgba16Float` `Texture2DArray` pool),
//! L2 (CPU RAM LZ4-compressed cold tiles), and L3 (in-process scratch disk).

pub mod gpu_pool;
pub mod scratch;
pub mod tiered;

pub use gpu_pool::{
    binarize_solid_rgba16f, compute_lod_tile_version, compute_lod_tile_version_with_mono,
    ensure_grid_lod_tile_recursive, ensure_grid_lod_tile_recursive_with_mono,
    layer_mono_mipmap_threshold, regenerate_grid_lods_batched,
    regenerate_grid_lods_batched_with_mono, uniform_solid_color_for_lod_tile,
    uniform_solid_color_for_lod_tile_with_mono, GpuPoolStats, GpuTileKey, GpuTilePool,
    MipmapBatchJob, MIPMAP_COMPUTE_WGSL,
};
pub use scratch::{FileScratchBackend, InMemoryScratchBackend, ScratchBackend, ScratchTileWrite};
pub use tiered::{
    BudgetDemotionPlan, DemotionTarget, EvictionContext, ExecutedDemotionBatch, MemoryBudgetConfig,
    MemoryStats, ReadOnlyTileSlot, TieredMemoryManager, ViewportFrustum,
};
