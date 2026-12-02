//! L1 GPU VRAM Tile Atlas Pool (`Rgba16Float` `Texture2DArray`) with LRU Eviction
//! and WGSL Compute Mipmap Pyramid Generator (LOD 0 -> 1 -> 2 -> 3).
//!
//! All GPU working tiles are stored in `wgpu::TextureFormat::Rgba16Float` (`256×256`, 512 KB/slot)
//! so blending, filtering, and zoomed-out mipmaps execute with zero 8-bit banding.

use crate::memory::ScratchBackend;
use crate::tiles::{TileCoord, TileData, BYTES_16F, BYTES_R16F, TILE_SIZE};
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;
use std::collections::HashMap;

/// WGSL Compute Shader for 2×2 premultiplied-alpha box-filtered mipmap downsampling
/// (`4 child Rgba16Float tiles at LOD k-1 -> 1 parent Rgba16Float tile at LOD k`).
///
/// Writes into a dedicated `256×256` `rgba16float` storage scratch texture (avoiding
/// simultaneous read+write hazards on the atlas array), followed by an L2-speed VRAM copy
/// into the target atlas slice.
pub const MIPMAP_COMPUTE_WGSL: &str = r#"
struct MipmapParams {
    // Atlas slice indices for the 4 child quadrants (TL, TR, BL, BR).
    // Negative value (< 0) indicates an unallocated/transparent quadrant.
    child_slots: vec4<i32>,
    _pad: vec4<u32>,
};

@group(0) @binding(0) var<uniform> params: MipmapParams;
@group(0) @binding(1) var atlas_src: texture_2d_array<f32>;
@group(0) @binding(2) var dst_tile: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 16, 1)
fn cs_downsample(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= 256u || gid.y >= 256u) {
        return;
    }

    let qx = gid.x >> 7u; // 0 (left) or 1 (right)
    let qy = gid.y >> 7u; // 0 (top)  or 1 (bottom)
    let q_idx = qy * 2u + qx;

    var child_slot: i32 = -1;
    switch (q_idx) {
        case 0u: { child_slot = params.child_slots.x; }
        case 1u: { child_slot = params.child_slots.y; }
        case 2u: { child_slot = params.child_slots.z; }
        default: { child_slot = params.child_slots.w; }
    }

    if (child_slot < 0) {
        textureStore(dst_tile, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(0.0));
        return;
    }

    let local_x = i32((gid.x & 127u) << 1u);
    let local_y = i32((gid.y & 127u) << 1u);

    let p00 = textureLoad(atlas_src, vec2<i32>(local_x,     local_y),     child_slot, 0);
    let p10 = textureLoad(atlas_src, vec2<i32>(local_x + 1, local_y),     child_slot, 0);
    let p01 = textureLoad(atlas_src, vec2<i32>(local_x,     local_y + 1), child_slot, 0);
    let p11 = textureLoad(atlas_src, vec2<i32>(local_x + 1, local_y + 1), child_slot, 0);

    // Alpha-weighted (premultiplied) box filter prevents dark halos around anti-aliased ink
    let a0 = p00.a;
    let a1 = p10.a;
    let a2 = p01.a;
    let a3 = p11.a;
    let sum_a = a0 + a1 + a2 + a3;

    var out_px: vec4<f32>;
    if (sum_a <= 1e-5) {
        out_px = vec4<f32>(0.0);
    } else {
        let rgb = (p00.rgb * a0 + p10.rgb * a1 + p01.rgb * a2 + p11.rgb * a3) / sum_a;
        out_px = vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(sum_a * 0.25, 0.0, 1.0));
    }

    textureStore(dst_tile, vec2<i32>(i32(gid.x), i32(gid.y)), out_px);
}
"#;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct MipmapUniforms {
    child_slots: [i32; 4],
    _pad: [u32; 4],
}

/// Key identifying a single GPU-resident tile slice inside the L1 VRAM atlas.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GpuTileKey {
    pub doc_id: String,
    pub layer_id: String,
    pub lod: u8,
    pub coord: TileCoord,
}

#[derive(Debug, Clone)]
struct SlotRecord {
    key: Option<GpuTileKey>,
    version: u64,
    last_used_frame: u64,
}

/// Live L1 GPU VRAM tile atlas telemetry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GpuPoolStats {
    pub slots_used: u32,
    pub slots_capacity: u32,
    pub used_bytes: u64,
    pub capacity_bytes: u64,
    pub evictions: u64,
    pub mipmaps_generated: u64,
}

/// Lazily-allocated `R16Float` `Texture2DArray` storing sparse `256×256` impasto heightfield tiles
/// (128 KB/slot). Allocated only when a document actually paints or loads impasto height tiles.
struct ImpastoGpuAtlas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    capacity: u32,
    slots: Vec<SlotRecord>,
    key_to_slot: HashMap<GpuTileKey, u32>,
}

/// L1 GPU VRAM tiled atlas (`256×256×N` `Rgba16Float`) + LRU allocator + compute mipmap generator.
pub struct GpuTilePool {
    atlas_texture: wgpu::Texture,
    atlas_array_view: wgpu::TextureView,
    capacity: u32,

    // Dedicated 256×256 Rgba16Float storage target for compute mipmap output (512 KB)
    mipmap_scratch_tex: wgpu::Texture,
    mipmap_uniform_buf: wgpu::Buffer,
    mipmap_bind_group: wgpu::BindGroup,
    mipmap_pipeline: wgpu::ComputePipeline,

    // Compact R8Unorm 2D array pool for non-destructive 8-bit layer mask tiles (64 KB/slot)
    mask_atlas_texture: wgpu::Texture,
    mask_atlas_view: wgpu::TextureView,
    mask_capacity: u32,
    mask_slots: Vec<SlotRecord>,
    mask_key_to_slot: HashMap<GpuTileKey, u32>,

    // Lazily-allocated R16Float 2D array pool for persistent 3D impasto heightfield tiles (128 KB/slot)
    impasto_atlas: Option<ImpastoGpuAtlas>,
    impasto_desired_capacity: u32,
    _dummy_impasto_tex: wgpu::Texture,
    dummy_impasto_view: wgpu::TextureView,

    slots: Vec<SlotRecord>,
    key_to_slot: HashMap<GpuTileKey, u32>,
    frame_counter: u64,
    evictions: u64,
    mipmaps_generated: u64,
}

impl GpuTilePool {
    /// Creates a new L1 GPU VRAM tile atlas sized for `vram_budget_bytes` (clamped safely to
    /// hardware `max_texture_array_layers`, minimum 16 slots so small test pools always work).
    pub fn new(device: &wgpu::Device, vram_budget_bytes: u64) -> Self {
        let max_layers = device.limits().max_texture_array_layers.max(16);
        let desired_slots = (vram_budget_bytes / BYTES_16F as u64).clamp(16, max_layers as u64) as u32;
        let capacity = desired_slots.min(max_layers);
        let mask_capacity = (capacity / 4).clamp(16, max_layers);

        let (atlas_texture, atlas_array_view) = Self::create_atlas_texture(device, capacity);
        let (mask_atlas_texture, mask_atlas_view) = Self::create_mask_atlas(device, mask_capacity);

        let mipmap_scratch_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ink-mipmap-scratch-rgba16f"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mipmap_scratch_view =
            mipmap_scratch_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let mipmap_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-mipmap-uniforms"),
            size: std::mem::size_of::<MipmapUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mipmap_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-mipmap-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba16Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });

        let mipmap_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ink-mipmap-bg"),
            layout: &mipmap_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: mipmap_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas_array_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&mipmap_scratch_view),
                },
            ],
        });

        let mipmap_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-mipmap-compute-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(MIPMAP_COMPUTE_WGSL)),
        });
        let mipmap_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-mipmap-pl"),
            bind_group_layouts: &[Some(&mipmap_bgl)],
            immediate_size: 0,
        });
        let mipmap_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ink-mipmap-compute-pipeline"),
            layout: Some(&mipmap_pl),
            module: &mipmap_shader,
            entry_point: Some("cs_downsample"),
            compilation_options: Default::default(),
            cache: None,
        });

        let slots = (0..capacity)
            .map(|_| SlotRecord {
                key: None,
                version: 0,
                last_used_frame: 0,
            })
            .collect();
        let mask_slots = (0..mask_capacity)
            .map(|_| SlotRecord {
                key: None,
                version: 0,
                last_used_frame: 0,
            })
            .collect();

        let (_dummy_impasto_tex, dummy_impasto_view) = Self::create_dummy_impasto_atlas(device);
        let impasto_desired_capacity = (capacity / 2).clamp(32, max_layers);

        Self {
            atlas_texture,
            atlas_array_view,
            capacity,
            mipmap_scratch_tex,
            mipmap_uniform_buf,
            mipmap_bind_group,
            mipmap_pipeline,
            mask_atlas_texture,
            mask_atlas_view,
            mask_capacity,
            mask_slots,
            mask_key_to_slot: HashMap::with_capacity(mask_capacity as usize),
            impasto_atlas: None,
            impasto_desired_capacity,
            _dummy_impasto_tex,
            dummy_impasto_view,
            slots,
            key_to_slot: HashMap::with_capacity(capacity as usize),
            frame_counter: 1,
            evictions: 0,
            mipmaps_generated: 0,
        }
    }

    fn create_dummy_impasto_atlas(device: &wgpu::Device) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ink-dummy-impasto-r16f"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("ink-dummy-impasto-r16f-view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        (texture, view)
    }

    fn create_impasto_atlas(device: &wgpu::Device, capacity: u32) -> ImpastoGpuAtlas {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ink-l1-impasto-atlas-r16f"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: capacity,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("ink-l1-impasto-atlas-r16f-view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let slots = (0..capacity)
            .map(|_| SlotRecord {
                key: None,
                version: 0,
                last_used_frame: 0,
            })
            .collect();
        ImpastoGpuAtlas {
            texture,
            view,
            capacity,
            slots,
            key_to_slot: HashMap::with_capacity(capacity as usize),
        }
    }

    fn create_atlas_texture(
        device: &wgpu::Device,
        capacity: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ink-l1-tile-atlas-rgba16f"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: capacity,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("ink-l1-tile-atlas-view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        (texture, view)
    }

    fn create_mask_atlas(
        device: &wgpu::Device,
        capacity: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ink-l1-mask-atlas-r8"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: capacity,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("ink-l1-mask-atlas-view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        (texture, view)
    }

    #[inline]
    pub fn begin_frame(&mut self) {
        self.frame_counter = self.frame_counter.saturating_add(1);
    }

    #[inline]
    pub fn atlas_texture(&self) -> &wgpu::Texture {
        &self.atlas_texture
    }

    #[inline]
    pub fn atlas_view(&self) -> &wgpu::TextureView {
        &self.atlas_array_view
    }

    #[inline]
    pub fn mask_atlas_view(&self) -> &wgpu::TextureView {
        &self.mask_atlas_view
    }

    #[inline]
    pub fn mask_atlas_texture(&self) -> &wgpu::Texture {
        &self.mask_atlas_texture
    }

    /// Returns the lazily-allocated `R16Float` impasto heightfield `Texture2DArray` view
    /// (or a 1×1×1 dummy view when no impasto tiles exist yet).
    #[inline]
    pub fn impasto_atlas_view(&self) -> &wgpu::TextureView {
        self.impasto_atlas
            .as_ref()
            .map(|a| &a.view)
            .unwrap_or(&self.dummy_impasto_view)
    }

    /// Ensures the `R16Float` impasto atlas is allocated and returns a reference to its texture.
    pub fn ensure_impasto_atlas_texture(&mut self, device: &wgpu::Device) -> &wgpu::Texture {
        let cap = self.impasto_desired_capacity;
        let atlas = self
            .impasto_atlas
            .get_or_insert_with(|| Self::create_impasto_atlas(device, cap));
        &atlas.texture
    }

    #[inline]
    pub fn has_impasto_atlas(&self) -> bool {
        self.impasto_atlas.is_some()
    }

    #[inline]
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    pub fn stats(&self) -> GpuPoolStats {
        let used = self.key_to_slot.len() as u32;
        let (imp_used_bytes, imp_cap_bytes) = self
            .impasto_atlas
            .as_ref()
            .map(|a| {
                (
                    a.key_to_slot.len() as u64 * BYTES_R16F as u64,
                    a.capacity as u64 * BYTES_R16F as u64,
                )
            })
            .unwrap_or((0, 0));
        GpuPoolStats {
            slots_used: used,
            slots_capacity: self.capacity,
            used_bytes: used as u64 * BYTES_16F as u64
                + self.mask_key_to_slot.len() as u64 * (TILE_SIZE * TILE_SIZE) as u64
                + imp_used_bytes,
            capacity_bytes: self.capacity as u64 * BYTES_16F as u64
                + self.mask_capacity as u64 * (TILE_SIZE * TILE_SIZE) as u64
                + imp_cap_bytes,
            evictions: self.evictions,
            mipmaps_generated: self.mipmaps_generated,
        }
    }

    /// Looks up a resident GPU tile slot and touches its LRU timestamp.
    pub fn get_slot(&mut self, key: &GpuTileKey) -> Option<u32> {
        let &slot = self.key_to_slot.get(key)?;
        self.slots[slot as usize].last_used_frame = self.frame_counter;
        Some(slot)
    }

    /// Looks up a resident GPU tile slot only if its cached version matches `expected_version`.
    pub fn get_slot_if_version(&mut self, key: &GpuTileKey, expected_version: u64) -> Option<u32> {
        let &slot = self.key_to_slot.get(key)?;
        let rec = &mut self.slots[slot as usize];
        if rec.version != expected_version {
            return None;
        }
        rec.last_used_frame = self.frame_counter;
        Some(slot)
    }

    /// Looks up a resident GPU mask tile slot and touches its LRU timestamp.
    pub fn get_mask_slot(&mut self, key: &GpuTileKey) -> Option<u32> {
        let &slot = self.mask_key_to_slot.get(key)?;
        self.mask_slots[slot as usize].last_used_frame = self.frame_counter;
        Some(slot)
    }

    /// Looks up a resident GPU `R16Float` impasto heightfield tile slot and touches its LRU timestamp.
    pub fn get_impasto_slot(&mut self, key: &GpuTileKey) -> Option<u32> {
        let frame = self.frame_counter;
        let atlas = self.impasto_atlas.as_mut()?;
        let &slot = atlas.key_to_slot.get(key)?;
        atlas.slots[slot as usize].last_used_frame = frame;
        Some(slot)
    }

    /// Lazily allocates an `R16Float` impasto heightfield slot (creating the atlas on first use).
    pub fn acquire_impasto_slot(
        &mut self,
        device: &wgpu::Device,
        key: GpuTileKey,
        version: u64,
    ) -> u32 {
        let frame = self.frame_counter;
        let cap = self.impasto_desired_capacity;
        let atlas = self
            .impasto_atlas
            .get_or_insert_with(|| Self::create_impasto_atlas(device, cap));
        if let Some(&existing) = atlas.key_to_slot.get(&key) {
            let rec = &mut atlas.slots[existing as usize];
            rec.version = version;
            rec.last_used_frame = frame;
            return existing;
        }
        for (i, rec) in atlas.slots.iter_mut().enumerate() {
            if rec.key.is_none() {
                rec.key = Some(key.clone());
                rec.version = version;
                rec.last_used_frame = frame;
                atlas.key_to_slot.insert(key, i as u32);
                return i as u32;
            }
        }
        let mut victim = 0usize;
        let mut oldest = u64::MAX;
        for (i, rec) in atlas.slots.iter().enumerate() {
            if rec.last_used_frame < oldest {
                oldest = rec.last_used_frame;
                victim = i;
            }
        }
        if let Some(old) = atlas.slots[victim].key.take() {
            atlas.key_to_slot.remove(&old);
            self.evictions = self.evictions.saturating_add(1);
        }
        atlas.slots[victim] = SlotRecord {
            key: Some(key.clone()),
            version,
            last_used_frame: frame,
        };
        atlas.key_to_slot.insert(key, victim as u32);
        victim as u32
    }

    /// Ensures a CPU/L2/L3 `R16Float` impasto [`TileData`] is uploaded to the lazily-allocated
    /// GPU `R16Float` impasto atlas. Skips redundant uploads when `version` matches.
    pub fn ensure_impasto_uploaded(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: GpuTileKey,
        tile: &TileData,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<u32, String> {
        let frame = self.frame_counter;
        if let Some(atlas) = self.impasto_atlas.as_mut() {
            if let Some(&slot) = atlas.key_to_slot.get(&key) {
                let rec = &mut atlas.slots[slot as usize];
                rec.last_used_frame = frame;
                if rec.version == tile.version {
                    return Ok(slot);
                }
            }
        }
        let raw_r16f = tile.to_r16f(scratch)?;
        let slot = self.acquire_impasto_slot(device, key, tile.version);
        self.upload_impasto_r16f_slot(queue, slot, &raw_r16f);
        Ok(slot)
    }

    /// Writes 131,072 bytes (`256×256` `R16Float`, `bytes_per_row = 512`) into impasto atlas `slot`.
    pub fn upload_impasto_r16f_slot(&self, queue: &wgpu::Queue, slot: u32, r16f: &[u8]) {
        debug_assert_eq!(r16f.len(), BYTES_R16F);
        let Some(atlas) = self.impasto_atlas.as_ref() else {
            return;
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &atlas.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: slot,
                },
                aspect: wgpu::TextureAspect::All,
            },
            r16f,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((TILE_SIZE * 2) as u32), // 512 bytes (exact multiple of 256!)
                rows_per_image: Some(TILE_SIZE as u32),
            },
            wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Evicts a single cached `R16Float` impasto tile key if resident.
    pub fn evict_impasto_key(&mut self, key: &GpuTileKey) {
        if let Some(atlas) = self.impasto_atlas.as_mut() {
            if let Some(slot) = atlas.key_to_slot.remove(key) {
                atlas.slots[slot as usize].key = None;
                atlas.slots[slot as usize].version = 0;
            }
        }
    }

    /// Evicts a single cached mask tile key if resident.
    pub fn evict_mask_key(&mut self, key: &GpuTileKey) {
        if let Some(slot) = self.mask_key_to_slot.remove(key) {
            self.mask_slots[slot as usize].key = None;
            self.mask_slots[slot as usize].version = 0;
        }
    }

    /// Allocates a free slot or evicts the least-recently-used slot from the L1 VRAM pool.
    pub fn acquire_slot(&mut self, key: GpuTileKey, version: u64) -> u32 {
        if let Some(&existing) = self.key_to_slot.get(&key) {
            let rec = &mut self.slots[existing as usize];
            rec.version = version;
            rec.last_used_frame = self.frame_counter;
            return existing;
        }

        // First look for an empty slot
        for (i, rec) in self.slots.iter_mut().enumerate() {
            if rec.key.is_none() {
                rec.key = Some(key.clone());
                rec.version = version;
                rec.last_used_frame = self.frame_counter;
                self.key_to_slot.insert(key, i as u32);
                return i as u32;
            }
        }

        // Pool full -> evict the strictly least-recently-used slot
        let mut victim_idx = 0usize;
        let mut oldest_frame = u64::MAX;
        for (i, rec) in self.slots.iter().enumerate() {
            if rec.last_used_frame < oldest_frame {
                oldest_frame = rec.last_used_frame;
                victim_idx = i;
            }
        }

        if let Some(old_key) = self.slots[victim_idx].key.take() {
            self.key_to_slot.remove(&old_key);
            self.evictions = self.evictions.saturating_add(1);
        }
        self.slots[victim_idx] = SlotRecord {
            key: Some(key.clone()),
            version,
            last_used_frame: self.frame_counter,
        };
        self.key_to_slot.insert(key, victim_idx as u32);
        victim_idx as u32
    }

    /// Ensures a CPU/L2/L3 [`TileData`] is uploaded to an L1 VRAM `Rgba16Float` slot,
    /// skipping redundant GPU uploads when `version` matches.
    pub fn ensure_tile_uploaded(
        &mut self,
        queue: &wgpu::Queue,
        key: GpuTileKey,
        tile: &TileData,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<u32, String> {
        if let Some(&slot) = self.key_to_slot.get(&key) {
            let rec = &mut self.slots[slot as usize];
            rec.last_used_frame = self.frame_counter;
            if rec.version == tile.version {
                return Ok(slot);
            }
        }

        let rgba16f = tile.to_rgba16f(scratch)?;
        let slot = self.acquire_slot(key, tile.version);
        self.upload_rgba16f_slot(queue, slot, &rgba16f);
        Ok(slot)
    }

    /// Directly writes 524,288 bytes of `Rgba16Float` pixel data into `slot`.
    pub fn upload_rgba16f_slot(&self, queue: &wgpu::Queue, slot: u32, rgba16f: &[u8]) {
        debug_assert_eq!(rgba16f.len(), BYTES_16F);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: slot,
                },
                aspect: wgpu::TextureAspect::All,
            },
            rgba16f,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((TILE_SIZE * 8) as u32), // 2048 bytes (multiple of 256)
                rows_per_image: Some(TILE_SIZE as u32),
            },
            wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Uploads an 8-bit mask tile (`65,536` bytes) into the compact `R8Unorm` mask atlas.
    pub fn ensure_mask_uploaded(
        &mut self,
        queue: &wgpu::Queue,
        key: GpuTileKey,
        tile: &TileData,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<u32, String> {
        if let Some(&slot) = self.mask_key_to_slot.get(&key) {
            let rec = &mut self.mask_slots[slot as usize];
            rec.last_used_frame = self.frame_counter;
            if rec.version == tile.version {
                return Ok(slot);
            }
        }
        let raw_mask = tile.materialize_raw(scratch)?;
        let slot = self.acquire_mask_slot(key, tile.version);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.mask_atlas_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: slot,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &raw_mask,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(TILE_SIZE as u32), // 256 bytes (exact alignment!)
                rows_per_image: Some(TILE_SIZE as u32),
            },
            wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
        );
        Ok(slot)
    }

    fn acquire_mask_slot(&mut self, key: GpuTileKey, version: u64) -> u32 {
        if let Some(&existing) = self.mask_key_to_slot.get(&key) {
            let rec = &mut self.mask_slots[existing as usize];
            rec.version = version;
            rec.last_used_frame = self.frame_counter;
            return existing;
        }
        for (i, rec) in self.mask_slots.iter_mut().enumerate() {
            if rec.key.is_none() {
                rec.key = Some(key.clone());
                rec.version = version;
                rec.last_used_frame = self.frame_counter;
                self.mask_key_to_slot.insert(key, i as u32);
                return i as u32;
            }
        }
        let mut victim = 0usize;
        let mut oldest = u64::MAX;
        for (i, rec) in self.mask_slots.iter().enumerate() {
            if rec.last_used_frame < oldest {
                oldest = rec.last_used_frame;
                victim = i;
            }
        }
        if let Some(old) = self.mask_slots[victim].key.take() {
            self.mask_key_to_slot.remove(&old);
        }
        self.mask_slots[victim] = SlotRecord {
            key: Some(key.clone()),
            version,
            last_used_frame: self.frame_counter,
        };
        self.mask_key_to_slot.insert(key, victim as u32);
        victim as u32
    }

    /// Generates a parent mipmap tile (LOD `target_lod` in `1..=3`) on the GPU using the
    /// `cs_downsample` compute shader from up to 4 child atlas slots `(TL, TR, BL, BR)`.
    ///
    /// Pass `None` for any unallocated/empty child quadrant. Returns the destination atlas slot.
    pub fn generate_mipmap_tile(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        parent_key: GpuTileKey,
        child_slots: [Option<u32>; 4],
        version: u64,
    ) -> u32 {
        let dst_slot = self.acquire_slot(parent_key, version);
        let uniforms = MipmapUniforms {
            child_slots: [
                child_slots[0].map(|s| s as i32).unwrap_or(-1),
                child_slots[1].map(|s| s as i32).unwrap_or(-1),
                child_slots[2].map(|s| s as i32).unwrap_or(-1),
                child_slots[3].map(|s| s as i32).unwrap_or(-1),
            ],
            _pad: [0; 4],
        };
        queue.write_buffer(&self.mipmap_uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-mipmap-compute-encoder"),
        });

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("ink-mipmap-compute-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.mipmap_pipeline);
            pass.set_bind_group(0, &self.mipmap_bind_group, &[]);
            // 256 / 16 = 16 workgroups along X and Y
            pass.dispatch_workgroups(16, 16, 1);
        }

        // Copy compute output from scratch 2D texture into destination atlas slice
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.mipmap_scratch_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: dst_slot,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
        );

        queue.submit(Some(encoder.finish()));
        self.mipmaps_generated = self.mipmaps_generated.saturating_add(1);
        dst_slot
    }

    /// Reads back a `256×256` `Rgba16Float` atlas slice (524,288 bytes) from GPU VRAM into CPU memory.
    pub fn readback_slot_rgba16f(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: u32,
    ) -> Result<Vec<u8>, String> {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-tile-readback-staging"),
            size: BYTES_16F as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-tile-readback-encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: slot,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some((TILE_SIZE * 8) as u32), // 2048 bytes (aligned to 256)
                    rows_per_image: Some(TILE_SIZE as u32),
                },
            },
            wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| "GPU readback channel closed".to_string())?
            .map_err(|e| format!("GPU readback map_async failed: {e}"))?;

        let data = slice
            .get_mapped_range()
            .map_err(|e| format!("GPU readback get_mapped_range failed: {e}"))?
            .to_vec();
        staging.unmap();
        Ok(data)
    }

    /// Evicts a single cached tile key from L1 VRAM if resident (e.g. tile erased completely empty).
    pub fn evict_key(&mut self, key: &GpuTileKey) {
        if let Some(slot) = self.key_to_slot.remove(key) {
            self.slots[slot as usize].key = None;
            self.slots[slot as usize].version = 0;
        }
    }

    /// Invalidates all cached VRAM slices belonging to a document.
    pub fn invalidate_document(&mut self, doc_id: &str) {
        self.key_to_slot.retain(|k, &mut slot| {
            if k.doc_id == doc_id {
                self.slots[slot as usize].key = None;
                self.slots[slot as usize].version = 0;
                false
            } else {
                true
            }
        });
        self.mask_key_to_slot.retain(|k, &mut slot| {
            if k.doc_id == doc_id {
                self.mask_slots[slot as usize].key = None;
                self.mask_slots[slot as usize].version = 0;
                false
            } else {
                true
            }
        });
        if let Some(atlas) = self.impasto_atlas.as_mut() {
            atlas.key_to_slot.retain(|k, &mut slot| {
                if k.doc_id == doc_id {
                    atlas.slots[slot as usize].key = None;
                    atlas.slots[slot as usize].version = 0;
                    false
                } else {
                    true
                }
            });
        }
    }

    /// Invalidates all cached VRAM slices belonging to a specific layer.
    pub fn invalidate_layer(&mut self, doc_id: &str, layer_id: &str) {
        self.key_to_slot.retain(|k, &mut slot| {
            if k.doc_id == doc_id && k.layer_id == layer_id {
                self.slots[slot as usize].key = None;
                self.slots[slot as usize].version = 0;
                false
            } else {
                true
            }
        });
        self.mask_key_to_slot.retain(|k, &mut slot| {
            if k.doc_id == doc_id && k.layer_id == layer_id {
                self.mask_slots[slot as usize].key = None;
                self.mask_slots[slot as usize].version = 0;
                false
            } else {
                true
            }
        });
        if let Some(atlas) = self.impasto_atlas.as_mut() {
            atlas.key_to_slot.retain(|k, &mut slot| {
                if k.doc_id == doc_id && k.layer_id == layer_id {
                    atlas.slots[slot as usize].key = None;
                    atlas.slots[slot as usize].version = 0;
                    false
                } else {
                    true
                }
            });
        }
    }

    /// Flushes all resident slots (e.g. explicit GPU cache purge).
    pub fn flush_all(&mut self) {
        self.key_to_slot.clear();
        for rec in &mut self.slots {
            rec.key = None;
            rec.version = 0;
            rec.last_used_frame = 0;
        }
        self.mask_key_to_slot.clear();
        for rec in &mut self.mask_slots {
            rec.key = None;
            rec.version = 0;
            rec.last_used_frame = 0;
        }
        if let Some(atlas) = self.impasto_atlas.as_mut() {
            atlas.key_to_slot.clear();
            for rec in &mut atlas.slots {
                rec.key = None;
                rec.version = 0;
                rec.last_used_frame = 0;
            }
        }
    }
}
