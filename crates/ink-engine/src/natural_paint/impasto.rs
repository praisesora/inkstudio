//! Sparse GPU `Rgba16Float` Color + `R16Float` Impasto Heightfield + Lazy Ground-Layer Tile Pools.
//!
//! Eliminates 100% of CPU `readPixels` stalls during active strokes:
//! - Touched `256×256` active-layer tiles are copied from `GpuTilePool` directly on GPU into
//!   sparse `color_pool` (`Rgba16Float`) and `height_pool` (`R16Float`) arrays.
//! - When `mixGroundColor == true`, visible layers below the active layer are composited
//!   on-demand per touched tile coordinate directly on GPU into `ground_pool` (`Rgba16Float`)
//!   at exact 1:1 document resolution — zero CPU readback, independent of zoom/pan/rotation!
//! - Compute shaders write safely into reusable `256×256` `rgba16float` + `r32float` scratch
//!   storage textures (100% DX12/WGSL portable without optional format extensions), then copy
//!   color -> `color_pool[slot]` and hardware-blit `r32float -> R16Float` into `height_pool[slot]`.
//! - On stroke finish (`commit_to_layer`), writes updated tiles straight into `GpuTilePool`
//!   and produces `(color_tiles, impasto_height_tiles)` for CoW `SparseLayerGrid` + Undo/Redo.

use crate::document::{Document, LayerNode};
use crate::memory::{GpuTileKey, GpuTilePool, ScratchBackend};
use crate::tiles::{
    allocate_tile_version, format::rgba16f_to_rgba8_dithered, TileCoord, BYTES_16F, BYTES_32BIT,
    BYTES_R16F, TILE_SIZE,
};
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;
use std::collections::HashMap;

/// Fullscreen 1-triangle hardware blit converting `R32Float` compute scratch -> `R16Float` height slice.
const R32F_TO_R16F_BLIT_WGSL: &str = r#"
@group(0) @binding(0) var src_h: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(pos[vid], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let h = textureLoad(src_h, vec2<i32>(pos.xy), 0).r;
    return vec4<f32>(max(h, 0.0), 0.0, 0.0, 1.0);
}
"#;

/// GPU compute shader compositing one lower visible layer tile (`src_slot` in `GpuTilePool`)
/// onto a `256×256` `Rgba16Float` ground accumulation tile (exact 1:1 document space for `mixGroundColor`).
const GROUND_COMPOSITE_WGSL: &str = r#"
struct GroundLayerUniforms {
    src_slot: i32,
    opacity: f32,
    is_first: u32,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> u: GroundLayerUniforms;
@group(0) @binding(1) var pool_atlas: texture_2d_array<f32>;
@group(0) @binding(2) var prev_ground: texture_2d<f32>;
@group(0) @binding(3) var dst_ground: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 16, 1)
fn cs_composite_ground(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= 256u || gid.y >= 256u) {
        return;
    }
    let p = vec2<i32>(i32(gid.x), i32(gid.y));
    var dst = vec4<f32>(0.0);
    if (u.is_first == 0u) {
        dst = textureLoad(prev_ground, p, 0);
    }
    if (u.src_slot >= 0) {
        let src_raw = textureLoad(pool_atlas, p, u.src_slot, 0);
        let sa = clamp(src_raw.a * u.opacity, 0.0, 1.0);
        if (sa > 1e-5) {
            // GpuTilePool stores straight sRGB RGBA16F
            let out_a = sa + dst.a * (1.0 - sa);
            if (out_a > 1e-5) {
                let rgb = (src_raw.rgb * sa + dst.rgb * dst.a * (1.0 - sa)) / out_a;
                dst = vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), out_a);
            }
        }
    }
    textureStore(dst_ground, p, dst);
}
"#;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct GroundLayerUniforms {
    src_slot: i32,
    opacity: f32,
    is_first: u32,
    _pad: u32,
}

/// Output of committing an active GPU natural-paint / impasto stroke back to CPU CoW tiles.
pub struct CommittedNaturalPaintBatch {
    /// `(coord, rgba8_256kb, gpu_slot_version)` ready for `SparseLayerGrid::apply_gpu_committed_tiles`.
    pub color_tiles: Vec<(TileCoord, Vec<u8>, u64)>,
    /// `(coord, r16f_128kb, gpu_slot_version)` ready for `SparseLayerGrid::apply_gpu_committed_impasto_tiles`.
    pub impasto_tiles: Vec<(TileCoord, Vec<u8>, u64)>,
}

/// Sparse GPU `256×256` working tile pools for a live Natural Paint / Color Mixing / Impasto stroke.
pub struct NaturalPaintTilePools {
    /// Active stroke updated layer color (`Rgba16Float`, straight sRGB matching `GpuTilePool`).
    pub color_tex: wgpu::Texture,
    pub color_array_view: wgpu::TextureView,
    pub color_slice_views: Vec<wgpu::TextureView>,

    /// Active stroke updated impasto 3D heightfield (`R16Float`, 128 KB/slot).
    pub height_tex: wgpu::Texture,
    pub height_array_view: wgpu::TextureView,
    pub height_slice_views: Vec<wgpu::TextureView>,

    /// Lazy 1:1 document-space ground below active layer (`Rgba16Float`, populated only when `mixGroundColor` is true).
    pub ground_tex: wgpu::Texture,
    pub ground_array_view: wgpu::TextureView,

    /// Reusable `256×256` compute storage scratch textures (avoiding read/write aliasing hazards).
    pub color_scratch_tex: wgpu::Texture,
    pub color_scratch_view: wgpu::TextureView,
    pub height_scratch_r32f_tex: wgpu::Texture,
    pub height_scratch_r32f_view: wgpu::TextureView,
    pub ground_scratch_a_tex: wgpu::Texture,
    pub ground_scratch_a_view: wgpu::TextureView,
    pub ground_scratch_b_tex: wgpu::Texture,
    pub ground_scratch_b_view: wgpu::TextureView,

    /// Hardware `R32Float -> R16Float` blit pipeline + ground layer composite compute pipeline.
    r32_to_r16_bgl: wgpu::BindGroupLayout,
    r32_to_r16_pipe: wgpu::RenderPipeline,
    ground_bgl: wgpu::BindGroupLayout,
    ground_pipe: wgpu::ComputePipeline,
    ground_uniform_buf: wgpu::Buffer,

    capacity: u32,
    /// Map of touched `TileCoord -> slot index` for the active stroke.
    pub coord_to_slot: HashMap<TileCoord, u32>,
    /// Tracks which slots already had their ground-below tiles composited.
    pub ground_populated: HashMap<TileCoord, bool>,
    /// Whether impasto height tiles were written during this stroke.
    pub impasto_dirty: bool,
    /// Number of zero-readback GPU tile copies executed (telemetry / unit test verification).
    pub gpu_pickup_tile_inits: u64,
}

impl NaturalPaintTilePools {
    pub fn new(device: &wgpu::Device, initial_capacity: u32) -> Self {
        let cap = initial_capacity.clamp(32, 256);
        let (color_tex, color_array_view, color_slice_views) =
            Self::create_rgba16f_array(device, "ink-np-color-pool", cap);
        let (height_tex, height_array_view, height_slice_views) =
            Self::create_r16f_array(device, "ink-np-height-pool", cap);
        let (ground_tex, ground_array_view, _) =
            Self::create_rgba16f_array(device, "ink-np-ground-pool", cap);

        let mk_rgba16f_scratch = |label: &str| {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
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
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let v = t.create_view(&wgpu::TextureViewDescriptor::default());
            (t, v)
        };

        let (color_scratch_tex, color_scratch_view) = mk_rgba16f_scratch("ink-np-color-scratch");
        let (ground_scratch_a_tex, ground_scratch_a_view) =
            mk_rgba16f_scratch("ink-np-ground-scratch-a");
        let (ground_scratch_b_tex, ground_scratch_b_view) =
            mk_rgba16f_scratch("ink-np-ground-scratch-b");

        let height_scratch_r32f_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ink-np-height-scratch-r32f"),
            size: wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let height_scratch_r32f_view =
            height_scratch_r32f_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let r32_to_r16_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-np-r32-to-r16-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let r32_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-np-r32-to-r16-wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(R32F_TO_R16F_BLIT_WGSL)),
        });
        let r32_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-np-r32-to-r16-pl"),
            bind_group_layouts: &[Some(&r32_to_r16_bgl)],
            immediate_size: 0,
        });
        let r32_to_r16_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-np-r32-to-r16-pipe"),
            layout: Some(&r32_pl),
            vertex: wgpu::VertexState {
                module: &r32_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &r32_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R16Float,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::RED,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let ground_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-np-ground-bgl"),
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
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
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
        let ground_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-np-ground-wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(GROUND_COMPOSITE_WGSL)),
        });
        let ground_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-np-ground-pl"),
            bind_group_layouts: &[Some(&ground_bgl)],
            immediate_size: 0,
        });
        let ground_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ink-np-ground-pipe"),
            layout: Some(&ground_pl),
            module: &ground_shader,
            entry_point: Some("cs_composite_ground"),
            compilation_options: Default::default(),
            cache: None,
        });
        let ground_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-ground-uniforms"),
            size: std::mem::size_of::<GroundLayerUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            color_tex,
            color_array_view,
            color_slice_views,
            height_tex,
            height_array_view,
            height_slice_views,
            ground_tex,
            ground_array_view,
            color_scratch_tex,
            color_scratch_view,
            height_scratch_r32f_tex,
            height_scratch_r32f_view,
            ground_scratch_a_tex,
            ground_scratch_a_view,
            ground_scratch_b_tex,
            ground_scratch_b_view,
            r32_to_r16_bgl,
            r32_to_r16_pipe,
            ground_bgl,
            ground_pipe,
            ground_uniform_buf,
            capacity: cap,
            coord_to_slot: HashMap::new(),
            ground_populated: HashMap::new(),
            impasto_dirty: false,
            gpu_pickup_tile_inits: 0,
        }
    }

    fn create_rgba16f_array(
        device: &wgpu::Device,
        label: &str,
        capacity: u32,
    ) -> (wgpu::Texture, wgpu::TextureView, Vec<wgpu::TextureView>) {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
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
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let arr_view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let slices = (0..capacity)
            .map(|i| {
                tex.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: i,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        (tex, arr_view, slices)
    }

    fn create_r16f_array(
        device: &wgpu::Device,
        label: &str,
        capacity: u32,
    ) -> (wgpu::Texture, wgpu::TextureView, Vec<wgpu::TextureView>) {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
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
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let arr_view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let slices = (0..capacity)
            .map(|i| {
                tex.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: i,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        (tex, arr_view, slices)
    }

    /// Resets touched tile mappings at the beginning of a new stroke (0 VRAM reallocations!).
    pub fn reset_for_stroke(&mut self) {
        self.coord_to_slot.clear();
        self.ground_populated.clear();
        self.impasto_dirty = false;
    }

    /// Ensures the pool has room for at least `needed` slots (grows cleanly on GPU if needed).
    fn grow_if_needed(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        needed: u32,
    ) {
        if needed <= self.capacity {
            return;
        }
        let max_layers = device.limits().max_texture_array_layers.max(64);
        let new_cap = (needed.next_power_of_two()).min(max_layers);
        if new_cap <= self.capacity {
            return;
        }
        let old_cap = self.capacity;
        let (new_color, new_color_v, new_color_slices) =
            Self::create_rgba16f_array(device, "ink-np-color-pool", new_cap);
        let (new_height, new_height_v, new_height_slices) =
            Self::create_r16f_array(device, "ink-np-height-pool", new_cap);
        let (new_ground, new_ground_v, _) =
            Self::create_rgba16f_array(device, "ink-np-ground-pool", new_cap);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-np-pool-grow"),
        });
        if !self.coord_to_slot.is_empty() {
            let count = old_cap.min(self.coord_to_slot.len() as u32);
            let ext = wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: count,
            };
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.color_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &new_color,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                ext,
            );
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.height_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &new_height,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                ext,
            );
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.ground_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &new_ground,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                ext,
            );
        }
        queue.submit(Some(encoder.finish()));

        self.color_tex = new_color;
        self.color_array_view = new_color_v;
        self.color_slice_views = new_color_slices;
        self.height_tex = new_height;
        self.height_array_view = new_height_v;
        self.height_slice_views = new_height_slices;
        self.ground_tex = new_ground;
        self.ground_array_view = new_ground_v;
        self.capacity = new_cap;
    }

    /// Ensures `coord` has an allocated slot in `color_pool` & `height_pool`, initializing it
    /// purely on GPU from the active layer's resident `GpuTilePool` tiles (ZERO CPU `readPixels`!).
    /// If `mix_ground_color` is true, also composites visible lower layers into `ground_pool[slot]` on GPU.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_tile_initialized(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        active_layer: &LayerNode,
        coord: TileCoord,
        mix_ground_color: bool,
        scratch: Option<&dyn ScratchBackend>,
    ) -> u32 {
        if let Some(&slot) = self.coord_to_slot.get(&coord) {
            if mix_ground_color && !self.ground_populated.get(&coord).copied().unwrap_or(false) {
                self.build_ground_tile_gpu(
                    device,
                    queue,
                    tile_pool,
                    doc,
                    &active_layer.meta.id,
                    coord,
                    slot,
                    scratch,
                );
                self.ground_populated.insert(coord, true);
            }
            return slot;
        }

        let slot = self.coord_to_slot.len() as u32;
        self.grow_if_needed(device, queue, slot + 1);
        let slot = slot.min(self.capacity - 1);
        self.coord_to_slot.insert(coord, slot);
        self.gpu_pickup_tile_inits += 1;

        // 1. Initialize color_pool[slot] directly on GPU from active layer's tile (or clear transparent)
        let color_src_slot = active_layer.grid.get_tile(coord).and_then(|tile| {
            let key = GpuTileKey {
                doc_id: doc.id.clone(),
                layer_id: active_layer.meta.id.clone(),
                lod: 0,
                coord,
            };
            tile_pool.ensure_tile_uploaded(queue, key, tile, scratch).ok()
        });

        // 2. Initialize height_pool[slot] directly on GPU from active layer's impasto tile (or clear 0.0)
        let height_src_slot = active_layer.grid.get_impasto_tile(coord).and_then(|tile| {
            let key = GpuTileKey {
                doc_id: doc.id.clone(),
                layer_id: active_layer.meta.id.clone(),
                lod: 0,
                coord,
            };
            tile_pool
                .ensure_impasto_uploaded(device, queue, key, tile, scratch)
                .ok()
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-np-init-tile-enc"),
        });

        if let Some(src_slot) = color_src_slot {
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tile_pool.atlas_texture(),
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: src_slot,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.color_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: slot,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: TILE_SIZE as u32,
                    height: TILE_SIZE as u32,
                    depth_or_array_layers: 1,
                },
            );
        } else {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ink-np-clear-color-slot"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.color_slice_views[slot as usize],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }

        if let Some(h_slot) = height_src_slot {
            let imp_tex = tile_pool.ensure_impasto_atlas_texture(device);
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: imp_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: h_slot,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.height_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: slot,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: TILE_SIZE as u32,
                    height: TILE_SIZE as u32,
                    depth_or_array_layers: 1,
                },
            );
        } else {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ink-np-clear-height-slot"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.height_slice_views[slot as usize],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }

        queue.submit(Some(encoder.finish()));

        if mix_ground_color {
            self.build_ground_tile_gpu(
                device,
                queue,
                tile_pool,
                doc,
                &active_layer.meta.id,
                coord,
                slot,
                scratch,
            );
            self.ground_populated.insert(coord, true);
        }

        slot
    }

    /// Composites visible layers strictly below `active_layer_id` at `coord` directly on GPU
    /// into `self.ground_tex[slot]` (exact 1:1 doc-space ground pickup with zero CPU readback!).
    #[allow(clippy::too_many_arguments)]
    fn build_ground_tile_gpu(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        active_layer_id: &str,
        coord: TileCoord,
        dst_slot: u32,
        scratch: Option<&dyn ScratchBackend>,
    ) {
        // Document layers are stored top-to-bottom (`layers[0]` = top, `layers[last]` = bottom).
        // Collect visible tile layers strictly BELOW `active_layer_id` in bottom-to-top order.
        let Some(active_idx) = doc.layers.iter().position(|l| l.meta.id == active_layer_id) else {
            return;
        };
        let mut lower_slots: Vec<(u32, f32)> = Vec::new();
        for layer in doc.layers[active_idx + 1..].iter().rev() {
            if !doc.is_layer_effectively_visible(&layer.meta.id)
                || !layer.meta.layer_type.has_tiles()
            {
                continue;
            }
            let eff_op = doc.effective_opacity(&layer.meta.id);
            if eff_op <= 0.001 {
                continue;
            }
            if let Some(tile) = layer.grid.get_tile(coord) {
                let key = GpuTileKey {
                    doc_id: doc.id.clone(),
                    layer_id: layer.meta.id.clone(),
                    lod: 0,
                    coord,
                };
                if let Ok(src_slot) = tile_pool.ensure_tile_uploaded(queue, key, tile, scratch) {
                    lower_slots.push((src_slot, eff_op));
                }
            }
        }

        if lower_slots.is_empty() {
            // Clear ground slot to transparent (no underlying pixels at this tile)
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-np-ground-clear-enc"),
            });
            let g_view = self.ground_tex.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: dst_slot,
                array_layer_count: Some(1),
                ..Default::default()
            });
            {
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ink-np-ground-clear-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &g_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            queue.submit(Some(encoder.finish()));
            return;
        }

        // Ping-pong composite every lower layer tile on GPU
        let mut ping = false;
        for (idx, &(src_slot, opacity)) in lower_slots.iter().enumerate() {
            let (read_view, write_view) = if !ping {
                (&self.ground_scratch_b_view, &self.ground_scratch_a_view)
            } else {
                (&self.ground_scratch_a_view, &self.ground_scratch_b_view)
            };
            let u = GroundLayerUniforms {
                src_slot: src_slot as i32,
                opacity,
                is_first: u32::from(idx == 0),
                _pad: 0,
            };
            queue.write_buffer(&self.ground_uniform_buf, 0, bytemuck::bytes_of(&u));

            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ink-np-ground-bg"),
                layout: &self.ground_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.ground_uniform_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(tile_pool.atlas_view()),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(read_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(write_view),
                    },
                ],
            });

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-np-ground-comp-enc"),
            });
            {
                let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("ink-np-ground-comp-pass"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.ground_pipe);
                cpass.set_bind_group(0, &bg, &[]);
                cpass.dispatch_workgroups(16, 16, 1);
            }
            queue.submit(Some(encoder.finish()));
            ping = !ping;
        }

        let final_tex = if ping {
            &self.ground_scratch_a_tex
        } else {
            &self.ground_scratch_b_tex
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-np-ground-copy-enc"),
        });
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: final_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &self.ground_tex,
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
    }

    /// Copies `color_scratch_tex` -> `color_tex[slot]` and hardware-blits `height_scratch_r32f_tex`
    /// -> `height_tex[slot]` (`R16Float`) inside the supplied command encoder!
    pub fn flush_scratch_to_slot(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        slot: u32,
        write_height: bool,
    ) {
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.color_scratch_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &self.color_tex,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: slot,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: TILE_SIZE as u32,
                height: TILE_SIZE as u32,
                depth_or_array_layers: 1,
            },
        );

        if write_height {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ink-np-r32-to-r16-bg"),
                layout: &self.r32_to_r16_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.height_scratch_r32f_view),
                }],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ink-np-r32-to-r16-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.height_slice_views[slot as usize],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.r32_to_r16_pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Commits all touched color & impasto heightfield tiles into `GpuTilePool` directly on GPU
    /// and reads back ONLY the touched tiles once at stroke-end for CPU CoW storage + Undo/Redo!
    pub fn commit_to_layer_pool(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc_id: &str,
        layer_id: &str,
    ) -> Result<CommittedNaturalPaintBatch, String> {
        if self.coord_to_slot.is_empty() {
            return Ok(CommittedNaturalPaintBatch {
                color_tiles: Vec::new(),
                impasto_tiles: Vec::new(),
            });
        }

        let coords_slots: Vec<(TileCoord, u32)> =
            self.coord_to_slot.iter().map(|(&c, &s)| (c, s)).collect();
        let n = coords_slots.len();
        let commit_impasto = self.impasto_dirty;

        let color_staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-np-commit-color-staging"),
            size: (n * BYTES_16F) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let height_staging = if commit_impasto {
            Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-np-commit-height-staging"),
                size: (n * BYTES_R16F) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }))
        } else {
            None
        };

        let mut color_versions = Vec::with_capacity(n);
        let mut height_versions = Vec::with_capacity(n);

        // Acquire destination slots in GpuTilePool first
        let mut dst_color_slots = Vec::with_capacity(n);
        let mut dst_height_slots = Vec::with_capacity(n);
        for &(coord, _) in &coords_slots {
            let c_ver = allocate_tile_version();
            let c_key = GpuTileKey {
                doc_id: doc_id.to_string(),
                layer_id: layer_id.to_string(),
                lod: 0,
                coord,
            };
            dst_color_slots.push(tile_pool.acquire_slot(c_key, c_ver));
            color_versions.push(c_ver);

            if commit_impasto {
                let h_ver = allocate_tile_version();
                let h_key = GpuTileKey {
                    doc_id: doc_id.to_string(),
                    layer_id: layer_id.to_string(),
                    lod: 0,
                    coord,
                };
                dst_height_slots.push(tile_pool.acquire_impasto_slot(device, h_key, h_ver));
                height_versions.push(h_ver);
            }
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-np-commit-enc"),
        });

        for (i, &(_coord, src_slot)) in coords_slots.iter().enumerate() {
            // GPU->GPU copy color into GpuTilePool
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.color_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: src_slot,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: tile_pool.atlas_texture(),
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: dst_color_slots[i],
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: TILE_SIZE as u32,
                    height: TILE_SIZE as u32,
                    depth_or_array_layers: 1,
                },
            );
            // Copy to stroke-end readback staging buffer
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.color_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: src_slot,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &color_staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: (i * BYTES_16F) as u64,
                        bytes_per_row: Some((TILE_SIZE * 8) as u32), // 2048
                        rows_per_image: Some(TILE_SIZE as u32),
                    },
                },
                wgpu::Extent3d {
                    width: TILE_SIZE as u32,
                    height: TILE_SIZE as u32,
                    depth_or_array_layers: 1,
                },
            );
        }

        if let Some(ref h_staging) = height_staging {
            let imp_tex = tile_pool.ensure_impasto_atlas_texture(device);
            for (i, &(_coord, src_slot)) in coords_slots.iter().enumerate() {
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.height_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: src_slot,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: imp_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: dst_height_slots[i],
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: TILE_SIZE as u32,
                        height: TILE_SIZE as u32,
                        depth_or_array_layers: 1,
                    },
                );
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.height_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: src_slot,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: h_staging,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: (i * BYTES_R16F) as u64,
                            bytes_per_row: Some((TILE_SIZE * 2) as u32), // 512 (multiple of 256!)
                            rows_per_image: Some(TILE_SIZE as u32),
                        },
                    },
                    wgpu::Extent3d {
                        width: TILE_SIZE as u32,
                        height: TILE_SIZE as u32,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        queue.submit(Some(encoder.finish()));

        // Map color staging buffer
        let c_slice = color_staging.slice(..);
        let (tx_c, rx_c) = std::sync::mpsc::channel();
        c_slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx_c.send(res);
        });

        let rx_h = height_staging.as_ref().map(|hs| {
            let h_slice = hs.slice(..);
            let (tx_h, rx_h) = std::sync::mpsc::channel();
            h_slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx_h.send(res);
            });
            rx_h
        });

        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx_c.recv()
            .map_err(|_| "NaturalPaint color commit channel closed".to_string())?
            .map_err(|e| format!("NaturalPaint color commit map failed: {e}"))?;

        let c_mapped = c_slice
            .get_mapped_range()
            .map_err(|e| format!("NaturalPaint color get_mapped_range failed: {e}"))?;
        let mut color_tiles = Vec::with_capacity(n);
        for (i, &(coord, _)) in coords_slots.iter().enumerate() {
            let raw_16f = &c_mapped[i * BYTES_16F..(i + 1) * BYTES_16F];
            let mut rgba8 = vec![0u8; BYTES_32BIT];
            rgba16f_to_rgba8_dithered(raw_16f, &mut rgba8);
            color_tiles.push((coord, rgba8, color_versions[i]));
        }
        drop(c_mapped);
        color_staging.unmap();

        let mut impasto_tiles = Vec::new();
        if let (Some(hs), Some(rx_h)) = (height_staging, rx_h) {
            rx_h.recv()
                .map_err(|_| "NaturalPaint impasto commit channel closed".to_string())?
                .map_err(|e| format!("NaturalPaint impasto commit map failed: {e}"))?;
            let h_mapped = hs
                .slice(..)
                .get_mapped_range()
                .map_err(|e| format!("NaturalPaint impasto get_mapped_range failed: {e}"))?;
            for (i, &(coord, _)) in coords_slots.iter().enumerate() {
                let raw_r16f = h_mapped[i * BYTES_R16F..(i + 1) * BYTES_R16F].to_vec();
                impasto_tiles.push((coord, raw_r16f, height_versions[i]));
            }
            drop(h_mapped);
            hs.unmap();
        }

        self.reset_for_stroke();
        Ok(CommittedNaturalPaintBatch {
            color_tiles,
            impasto_tiles,
        })
    }
}
