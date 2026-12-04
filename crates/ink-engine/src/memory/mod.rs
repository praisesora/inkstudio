//! Tiered memory management across L1 (GPU VRAM `Rgba16Float` `Texture2DArray` pool),
//! L2 (CPU RAM LZ4-compressed cold tiles), and L3 (in-process scratch disk).

pub mod gpu_pool;
pub mod scratch;
pub mod tiered;

pub use gpu_pool::{
    compute_lod_tile_version, ensure_grid_lod_tile_recursive, regenerate_grid_lods_batched,
    uniform_solid_color_for_lod_tile, GpuPoolStats, GpuTileKey, GpuTilePool, MipmapBatchJob,
    MIPMAP_COMPUTE_WGSL,
};
pub use scratch::{FileScratchBackend, InMemoryScratchBackend, ScratchBackend, ScratchTileWrite};
pub use tiered::{
    BudgetDemotionPlan, DemotionTarget, EvictionContext, ExecutedDemotionBatch, MemoryBudgetConfig,
    MemoryStats, ReadOnlyTileSlot, TieredMemoryManager, ViewportFrustum,
};
