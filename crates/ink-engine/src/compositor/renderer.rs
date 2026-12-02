//! Complete Native `wgpu` + WGSL Layer Compositor (`WgpuCompositor`).
//!
//! Executes the full InkStudio layer pipeline on DX12 in `Rgba16Float` precision:
//! - Instanced frustum-culled tile rendering with automatic LOD 0..=3 compute mipmaps
//! - All 28 blend modes, clipping chains, pass-through & isolated folders, comic frame folders
//! - Non-destructive 8-bit layer masks, CSP expression color, two-tone tint, 1-bit screentones
//! - Non-destructive adjustment layers (`curves`, `levels`, `gradient-map`, `color-balance`)
//! - Non-destructive layer styles (`stroke`, `dropShadow`, `outerGlow`) with LRU surface cache
//! - 3-slice baked stack caching (`below_active_cache`, `active_unit_surface`, `above_active_cache`)
//!   with WYSIWYG in-stack live stroke compositing & dirty-rect scissor updates
//! - Viewport display passes (onion skin, CMYK soft proof + gamut warning, value check, pixel grid)
//! - Headless document-space GPU flattening (`render_document_flattened`) & layer thumbnails

use super::frame_geometry::{build_frame_border_triangles, triangulate_polygon};
use super::layer_tree::{
    build_layer_tree, flatten_layer_tree_to_units, group_tree_nodes_for_compositing,
    is_node_visible, layer_has_active_mask, AboveSliceStrategy, CompositingUnit, LayerTreeNode,
    TreeNodeRenderGroup,
};
use super::lut::{parse_adjustment_data, AdjustmentLutCache, ParsedAdjustment};
use super::shaders::{
    blend_mode_needs_backdrop, blend_mode_to_code, build_blit_shader_wgsl,
    build_layer_tile_shader_wgsl, build_live_stroke_merge_wgsl, ADJUSTMENT_SHADER_WGSL,
    FRAME_POLY_SHADER_WGSL, IMPASTO_HEIGHT_PROJECT_WGSL, IMPASTO_LIGHTING_WGSL,
    LAYER_STYLES_COMPOSITE_WGSL, LIVE_DAB_VIEWPORT_WGSL, SEPARABLE_ALPHA_BLUR_WGSL,
    SPARSE_STROKE_PROJECT_WGSL, VIEWPORT_PRESENT_WGSL,
};
use super::stack_cache::{
    calculate_visible_doc_bounds, doc_bounds_to_scissor, hash_camera_and_viewport,
    select_lod_for_zoom, DocBounds, Fnv1a64, LayerStackCacheTracker, ScissorRect, StackCacheStats,
};
use super::targets::{CompositorTargets, DocMaskCache, StyledLayerCache, SurfaceRgba16F};
use super::{
    hex_to_rgb_f32, parse_layer_styles, CompositorDisplayConfig, FlattenOptions, OnionSkinFrame,
    ParsedLayerStyles, SoftProofConfig,
};
use crate::brush::{CspBrushCombineMode, GpuBrushDab, GpuBrushEngine};
use crate::document::{
    BlendMode, CanvasColorMode, CanvasDimensions, Document, ExpressionColor, ImpastoLayerLight,
    LayerNode, LayerType, ToneDensityType, ToneDotShape,
};
use crate::memory::{GpuTileKey, GpuTilePool, ScratchBackend};
use crate::stroke::DabInstance;
use crate::tiles::{TileCoord, TILE_SIZE};
use crate::types::CameraState;
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::num::NonZeroU64;

const CLEAR_SURFACE_WGSL: &str = r#"
@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}
"#;

// ============================================================================
// GPU Pod Uniform & Vertex Structs (16-byte aligned, matching WGSL byte-for-byte)
// ============================================================================

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct LayerTileUniforms {
    viewport_size_phys: [f32; 2],
    doc_size: [f32; 2],
    pan_css: [f32; 2],
    zoom: f32,
    rotation_rad: f32,
    flip: [f32; 2],
    dpr: f32,
    layer_opacity: f32,
    flags0: [u32; 4],
    expr_flags: [u32; 4],
    tone_flags: [u32; 4],
    tone_params: [f32; 4],
    layer_color_and_mono: [f32; 4],
    layer_sub_color: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct TileInstanceGpu {
    tile_origin_doc: [f32; 2],
    tile_size_doc: [f32; 2],
    atlas_slice: i32,
    mask_slice: i32,
    mask_default: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct BlitUniforms {
    viewport_size_phys: [f32; 2],
    doc_size: [f32; 2],
    pan_css: [f32; 2],
    zoom: f32,
    rotation_rad: f32,
    flip: [f32; 2],
    dpr: f32,
    opacity: f32,
    flags: [u32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct AdjustmentUniforms {
    viewport_size_phys: [f32; 2],
    doc_size: [f32; 2],
    pan_css: [f32; 2],
    zoom: f32,
    rotation_rad: f32,
    flip: [f32; 2],
    dpr: f32,
    opacity: f32,
    flags: [u32; 4],
    cb_shadows: [f32; 4],
    cb_midtones: [f32; 4],
    cb_highlights: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct BlurUniforms {
    viewport_size_phys: [f32; 2],
    direction: [f32; 2],
    radius_px: f32,
    _pad: [f32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct LayerStylesUniforms {
    viewport_size_phys: [f32; 2],
    shadow_offset_px: [f32; 2],
    params0: [f32; 4],
    params1: [f32; 4],
    flags: [u32; 4],
    stroke_color: [f32; 4],
    glow_color: [f32; 4],
    shadow_color: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct FramePolyUniforms {
    viewport_size_phys: [f32; 2],
    doc_size: [f32; 2],
    pan_css: [f32; 2],
    zoom: f32,
    rotation_rad: f32,
    flip: [f32; 2],
    dpr: f32,
    _pad: f32,
    color: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct FramePolyVertex {
    doc_pos: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ViewportPresentUniforms {
    viewport_size_phys: [f32; 2],
    doc_size: [f32; 2],
    pan_css: [f32; 2],
    zoom: f32,
    rotation_rad: f32,
    flip: [f32; 2],
    dpr: f32,
    _pad0: f32,
    matte_color: [f32; 4],
    gamut_warning_color: [f32; 4],
    flags0: [u32; 4],
    flags1: [u32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct LiveDabUniforms {
    viewport_size_phys: [f32; 2],
    doc_size: [f32; 2],
    pan_css: [f32; 2],
    zoom: f32,
    rotation_rad: f32,
    flip: [f32; 2],
    dpr: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct SparseTileInst {
    tile_origin_doc: [f32; 2],
    slot_f: f32,
    tile_span: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ImpastoLightUniforms {
    viewport_size_phys: [f32; 2],
    inv_viewport_size: [f32; 2],
    light_dir: [f32; 4],
    params0: [f32; 4],
    params1: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct LiveStrokeMergeUniforms {
    viewport_size_phys: [f32; 2],
    doc_size: [f32; 2],
    pan_css: [f32; 2],
    zoom: f32,
    rotation_rad: f32,
    flip: [f32; 2],
    dpr: f32,
    layer_opacity: f32,
    flags0: [u32; 4],
    expr_flags: [u32; 4],
    tone_flags: [u32; 4],
    tone_params: [f32; 4],
    layer_color_and_mono: [f32; 4],
    layer_sub_color: [f32; 4],
    brush_params: [f32; 4],
}

// ============================================================================
// Surface addressing & per-frame staging arenas (zero per-pass buffer allocs)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceId {
    FinalScene,
    BackdropScratch,
    BelowCache,
    AboveCache,
    ActiveUnit,
    ActiveBase,
    LiveStroke,
    Folder(usize),
    ClipMask(usize),
    FrameMask(usize),
    StyleSrc,
    StyleBlurTmp,
    StyleShadowBlur,
    StyleGlowBlur,
    ImpastoColorScratch,
    ImpastoLitScratch,
}

fn get_surface(targets: &CompositorTargets, id: SurfaceId) -> &SurfaceRgba16F {
    match id {
        SurfaceId::FinalScene => &targets.final_scene,
        SurfaceId::BackdropScratch => &targets.backdrop_scratch,
        SurfaceId::BelowCache => &targets.below_active_cache,
        SurfaceId::AboveCache => &targets.above_active_cache,
        SurfaceId::ActiveUnit => &targets.active_unit_surface,
        SurfaceId::ActiveBase => &targets.active_layer_base_surface,
        SurfaceId::LiveStroke => &targets.live_stroke_surface,
        SurfaceId::Folder(d) => &targets.folder_stack[d],
        SurfaceId::ClipMask(d) => &targets.clip_mask_stack[d],
        SurfaceId::FrameMask(d) => &targets.frame_mask_stack[d],
        SurfaceId::StyleSrc => &targets.style_src,
        SurfaceId::StyleBlurTmp => &targets.style_blur_tmp,
        SurfaceId::StyleShadowBlur => &targets.style_shadow_blur,
        SurfaceId::StyleGlowBlur => &targets.style_glow_blur,
        SurfaceId::ImpastoColorScratch => targets
            .impasto_color_scratch
            .as_ref()
            .expect("impasto_color_scratch ensured"),
        SurfaceId::ImpastoLitScratch => targets
            .impasto_lit_scratch
            .as_ref()
            .expect("impasto_lit_scratch ensured"),
    }
}

struct FrameArenas {
    uniform_buf: wgpu::Buffer,
    uniform_capacity: usize,
    uniform_align: usize,
    uniform_staging: Vec<u8>,

    tile_inst_buf: wgpu::Buffer,
    tile_inst_capacity: usize,
    tile_inst_staging: Vec<u8>,

    poly_vert_buf: wgpu::Buffer,
    poly_vert_capacity: usize,
    poly_vert_staging: Vec<u8>,

    dab_inst_buf: wgpu::Buffer,
    dab_inst_capacity: usize,
    dab_inst_staging: Vec<u8>,
}

impl FrameArenas {
    fn new(device: &wgpu::Device) -> Self {
        let uniform_align = (device.limits().min_uniform_buffer_offset_alignment as usize).max(256);
        let uniform_capacity = 4 * 1024 * 1024; // 4 MB = 16,384 passes per frame
        let tile_inst_capacity = 4 * 1024 * 1024; // 4 MB = 131,072 tile instances
        let poly_vert_capacity = 1024 * 1024; // 1 MB = 131,072 vertices
        let dab_inst_capacity = 1024 * 1024; // 1 MB = 32,768 dabs

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-comp-uniform-arena"),
            size: uniform_capacity as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tile_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-comp-tile-inst-arena"),
            size: tile_inst_capacity as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let poly_vert_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-comp-poly-vert-arena"),
            size: poly_vert_capacity as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dab_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-comp-dab-inst-arena"),
            size: dab_inst_capacity as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            uniform_buf,
            uniform_capacity,
            uniform_align,
            uniform_staging: Vec::with_capacity(64 * 1024),
            tile_inst_buf,
            tile_inst_capacity,
            tile_inst_staging: Vec::with_capacity(64 * 1024),
            poly_vert_buf,
            poly_vert_capacity,
            poly_vert_staging: Vec::with_capacity(16 * 1024),
            dab_inst_buf,
            dab_inst_capacity,
            dab_inst_staging: Vec::with_capacity(16 * 1024),
        }
    }

    fn clear(&mut self) {
        self.uniform_staging.clear();
        self.tile_inst_staging.clear();
        self.poly_vert_staging.clear();
        self.dab_inst_staging.clear();
    }

    fn flush_and_submit(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: wgpu::CommandEncoder,
    ) -> wgpu::CommandEncoder {
        if !self.uniform_staging.is_empty() {
            queue.write_buffer(&self.uniform_buf, 0, &self.uniform_staging);
        }
        if !self.tile_inst_staging.is_empty() {
            queue.write_buffer(&self.tile_inst_buf, 0, &self.tile_inst_staging);
        }
        if !self.poly_vert_staging.is_empty() {
            queue.write_buffer(&self.poly_vert_buf, 0, &self.poly_vert_staging);
        }
        if !self.dab_inst_staging.is_empty() {
            queue.write_buffer(&self.dab_inst_buf, 0, &self.dab_inst_staging);
        }
        queue.submit(Some(encoder.finish()));
        self.clear();
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-compositor-encoder"),
        })
    }

    fn finish_and_submit(&mut self, queue: &wgpu::Queue, encoder: wgpu::CommandEncoder) {
        if !self.uniform_staging.is_empty() {
            queue.write_buffer(&self.uniform_buf, 0, &self.uniform_staging);
        }
        if !self.tile_inst_staging.is_empty() {
            queue.write_buffer(&self.tile_inst_buf, 0, &self.tile_inst_staging);
        }
        if !self.poly_vert_staging.is_empty() {
            queue.write_buffer(&self.poly_vert_buf, 0, &self.poly_vert_staging);
        }
        if !self.dab_inst_staging.is_empty() {
            queue.write_buffer(&self.dab_inst_buf, 0, &self.dab_inst_staging);
        }
        queue.submit(Some(encoder.finish()));
        self.clear();
    }

    fn push_uniform<T: Pod>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        val: &T,
    ) -> u32 {
        let bytes = bytemuck::bytes_of(val);
        let slot_size = bytes.len().div_ceil(self.uniform_align) * self.uniform_align;
        if self.uniform_staging.len() + slot_size > self.uniform_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
        }
        let offset = self.uniform_staging.len();
        self.uniform_staging.extend_from_slice(bytes);
        self.uniform_staging.resize(offset + slot_size, 0);
        offset as u32
    }

    fn push_tile_instances(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        instances: &[TileInstanceGpu],
    ) -> (u64, u64) {
        let bytes = bytemuck::cast_slice(instances);
        if bytes.len() > self.tile_inst_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
            self.tile_inst_capacity = bytes.len().next_power_of_two();
            self.tile_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-comp-tile-inst-arena"),
                size: self.tile_inst_capacity as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        } else if self.tile_inst_staging.len() + bytes.len() > self.tile_inst_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
        }
        let start = self.tile_inst_staging.len() as u64;
        self.tile_inst_staging.extend_from_slice(bytes);
        let end = self.tile_inst_staging.len() as u64;
        (start, end)
    }

    fn push_sparse_stroke_tiles(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        instances: &[SparseTileInst],
    ) -> (u64, u64) {
        let bytes = bytemuck::cast_slice(instances);
        if bytes.len() > self.tile_inst_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
            self.tile_inst_capacity = bytes.len().next_power_of_two();
            self.tile_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-comp-tile-inst-arena"),
                size: self.tile_inst_capacity as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        } else if self.tile_inst_staging.len() + bytes.len() > self.tile_inst_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
        }
        let start = self.tile_inst_staging.len() as u64;
        self.tile_inst_staging.extend_from_slice(bytes);
        let end = self.tile_inst_staging.len() as u64;
        (start, end)
    }

    fn push_poly_vertices(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        verts: &[FramePolyVertex],
    ) -> (u64, u64) {
        let bytes = bytemuck::cast_slice(verts);
        if bytes.len() > self.poly_vert_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
            self.poly_vert_capacity = bytes.len().next_power_of_two();
            self.poly_vert_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-comp-poly-vert-arena"),
                size: self.poly_vert_capacity as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        } else if self.poly_vert_staging.len() + bytes.len() > self.poly_vert_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
        }
        let start = self.poly_vert_staging.len() as u64;
        self.poly_vert_staging.extend_from_slice(bytes);
        let end = self.poly_vert_staging.len() as u64;
        (start, end)
    }

    fn push_dab_instances(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        dabs: &[DabInstance],
    ) -> (u64, u64) {
        let bytes = bytemuck::cast_slice(dabs);
        if bytes.len() > self.dab_inst_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
            self.dab_inst_capacity = bytes.len().next_power_of_two();
            self.dab_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink-comp-dab-inst-arena"),
                size: self.dab_inst_capacity as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        } else if self.dab_inst_staging.len() + bytes.len() > self.dab_inst_capacity {
            let old = std::mem::replace(
                encoder,
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-encoder-tmp"),
                }),
            );
            *encoder = self.flush_and_submit(device, queue, old);
        }
        let start = self.dab_inst_staging.len() as u64;
        self.dab_inst_staging.extend_from_slice(bytes);
        let end = self.dab_inst_staging.len() as u64;
        (start, end)
    }
}

// ============================================================================
// Compiled wgpu RenderPipelines & BindGroupLayouts
// ============================================================================

struct CompositorPipelines {
    linear_sampler: wgpu::Sampler,

    clear_rect: wgpu::RenderPipeline,

    layer_tile_bgl: wgpu::BindGroupLayout,
    layer_tile_blend: wgpu::RenderPipeline,

    blit_bgl: wgpu::BindGroupLayout,
    blit_blend: wgpu::RenderPipeline,

    adjustment_bgl: wgpu::BindGroupLayout,
    adjustment: wgpu::RenderPipeline,

    blur_bgl: wgpu::BindGroupLayout,
    separable_blur: wgpu::RenderPipeline,

    layer_styles_bgl: wgpu::BindGroupLayout,
    layer_styles: wgpu::RenderPipeline,

    frame_poly_bgl: wgpu::BindGroupLayout,
    frame_poly: wgpu::RenderPipeline,

    live_dab_bgl: wgpu::BindGroupLayout,
    live_dab_paint: wgpu::RenderPipeline,

    sparse_stroke_bgl: wgpu::BindGroupLayout,
    sparse_stroke_project: wgpu::RenderPipeline,

    live_merge_bgl: wgpu::BindGroupLayout,
    live_stroke_merge: wgpu::RenderPipeline,

    impasto_height_project: wgpu::RenderPipeline,
    impasto_light_bgl: wgpu::BindGroupLayout,
    impasto_lighting: wgpu::RenderPipeline,

    present_bgl: wgpu::BindGroupLayout,
    present_surface: wgpu::RenderPipeline,
    present_rgba16f: wgpu::RenderPipeline,
}

impl CompositorPipelines {
    fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ink-comp-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        // 1. Clear Rect (scissored transparent clear)
        let clear_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-clear-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(CLEAR_SURFACE_WGSL)),
        });
        let clear_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-clear-pl"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let clear_rect = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-comp-clear-pipeline"),
            layout: Some(&clear_pl),
            vertex: wgpu::VertexState {
                module: &clear_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &clear_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // 2. Instanced Layer Tile Pipeline
        let layer_tile_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-layer-tile-bgl"),
            entries: &[
                dyn_uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, std::mem::size_of::<LayerTileUniforms>()),
                tex_array_entry(1, false),
                tex_array_entry(2, false),
                tex_2d_entry(3, false),
                tex_2d_entry(4, false),
                tex_2d_entry(5, true),
                sampler_entry(6),
            ],
        });
        let layer_tile_wgsl = build_layer_tile_shader_wgsl();
        let layer_tile_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-layer-tile-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(layer_tile_wgsl)),
        });
        let layer_tile_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-layer-tile-pl"),
            bind_group_layouts: &[Some(&layer_tile_bgl)],
            immediate_size: 0,
        });
        let tile_instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<TileInstanceGpu>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 8, shader_location: 1, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 16, shader_location: 2, format: wgpu::VertexFormat::Sint32 },
                wgpu::VertexAttribute { offset: 20, shader_location: 3, format: wgpu::VertexFormat::Sint32 },
                wgpu::VertexAttribute { offset: 24, shader_location: 4, format: wgpu::VertexFormat::Float32 },
                wgpu::VertexAttribute { offset: 28, shader_location: 5, format: wgpu::VertexFormat::Float32 },
            ],
        };
        let layer_tile_blend = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-comp-layer-tile-pipeline"),
            layout: Some(&layer_tile_pl),
            vertex: wgpu::VertexState {
                module: &layer_tile_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(tile_instance_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &layer_tile_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // 3. Fullscreen Blit / Folder / Cache Composite Pipelines
        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-blit-bgl"),
            entries: &[
                dyn_uniform_entry(0, wgpu::ShaderStages::FRAGMENT, std::mem::size_of::<BlitUniforms>()),
                tex_2d_entry(1, false),
                tex_2d_entry(2, false),
                tex_2d_entry(3, false),
                tex_2d_entry(4, true),
                sampler_entry(5),
            ],
        });
        let blit_wgsl = build_blit_shader_wgsl();
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-blit-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(blit_wgsl)),
        });
        let blit_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-blit-pl"),
            bind_group_layouts: &[Some(&blit_bgl)],
            immediate_size: 0,
        });
        let blit_blend = make_fullscreen_pipeline(
            device,
            "ink-comp-blit-blend",
            &blit_pl,
            &blit_shader,
            wgpu::TextureFormat::Rgba16Float,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );

        // 4. Adjustment Layer Pipeline
        let adjustment_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-adjustment-bgl"),
            entries: &[
                dyn_uniform_entry(0, wgpu::ShaderStages::FRAGMENT, std::mem::size_of::<AdjustmentUniforms>()),
                tex_2d_entry(1, false),
                tex_2d_entry(2, true),
                tex_2d_entry(3, true),
                tex_2d_entry(4, false),
                sampler_entry(5),
            ],
        });
        let adjustment_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-adjustment-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(ADJUSTMENT_SHADER_WGSL)),
        });
        let adjustment_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-adjustment-pl"),
            bind_group_layouts: &[Some(&adjustment_bgl)],
            immediate_size: 0,
        });
        let adjustment = make_fullscreen_pipeline(
            device,
            "ink-comp-adjustment",
            &adjustment_pl,
            &adjustment_shader,
            wgpu::TextureFormat::Rgba16Float,
            Some(wgpu::BlendState::REPLACE),
        );

        // 5. Separable Gaussian Alpha Blur Pipeline
        let blur_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-blur-bgl"),
            entries: &[
                dyn_uniform_entry(0, wgpu::ShaderStages::FRAGMENT, std::mem::size_of::<BlurUniforms>()),
                tex_2d_entry(1, true),
                sampler_entry(2),
            ],
        });
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-blur-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(SEPARABLE_ALPHA_BLUR_WGSL)),
        });
        let blur_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-blur-pl"),
            bind_group_layouts: &[Some(&blur_bgl)],
            immediate_size: 0,
        });
        let separable_blur = make_fullscreen_pipeline(
            device,
            "ink-comp-separable-blur",
            &blur_pl,
            &blur_shader,
            wgpu::TextureFormat::Rgba16Float,
            Some(wgpu::BlendState::REPLACE),
        );

        // 6. Layer Styles Composite Pipeline
        let layer_styles_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-styles-bgl"),
            entries: &[
                dyn_uniform_entry(0, wgpu::ShaderStages::FRAGMENT, std::mem::size_of::<LayerStylesUniforms>()),
                tex_2d_entry(1, true),
                tex_2d_entry(2, true),
                tex_2d_entry(3, true),
                sampler_entry(4),
            ],
        });
        let styles_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-styles-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(LAYER_STYLES_COMPOSITE_WGSL)),
        });
        let styles_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-styles-pl"),
            bind_group_layouts: &[Some(&layer_styles_bgl)],
            immediate_size: 0,
        });
        let layer_styles = make_fullscreen_pipeline(
            device,
            "ink-comp-layer-styles",
            &styles_pl,
            &styles_shader,
            wgpu::TextureFormat::Rgba16Float,
            Some(wgpu::BlendState::REPLACE),
        );

        // 7. Comic Frame Polygon Pipeline
        let frame_poly_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-frame-poly-bgl"),
            entries: &[dyn_uniform_entry(
                0,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
                std::mem::size_of::<FramePolyUniforms>(),
            )],
        });
        let frame_poly_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-frame-poly-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(FRAME_POLY_SHADER_WGSL)),
        });
        let frame_poly_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-frame-poly-pl"),
            bind_group_layouts: &[Some(&frame_poly_bgl)],
            immediate_size: 0,
        });
        let poly_vert_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<FramePolyVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x2,
            }],
        };
        let frame_poly = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-comp-frame-poly"),
            layout: Some(&frame_poly_pl),
            vertex: wgpu::VertexState {
                module: &frame_poly_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(poly_vert_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &frame_poly_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // 8. Live Dab Viewport Rasterizer
        let live_dab_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-live-dab-bgl"),
            entries: &[dyn_uniform_entry(
                0,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
                std::mem::size_of::<LiveDabUniforms>(),
            )],
        });
        let live_dab_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-live-dab-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(LIVE_DAB_VIEWPORT_WGSL)),
        });
        let live_dab_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-live-dab-pl"),
            bind_group_layouts: &[Some(&live_dab_bgl)],
            immediate_size: 0,
        });
        let dab_inst_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<DabInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 8, shader_location: 1, format: wgpu::VertexFormat::Float32 },
                wgpu::VertexAttribute { offset: 12, shader_location: 2, format: wgpu::VertexFormat::Float32 },
                wgpu::VertexAttribute { offset: 16, shader_location: 3, format: wgpu::VertexFormat::Float32x4 },
            ],
        };
        let live_dab_paint = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-comp-live-dab-paint"),
            layout: Some(&live_dab_pl),
            vertex: wgpu::VertexState {
                module: &live_dab_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(dab_inst_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &live_dab_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // 8b. Phase 4 Sparse GPU Stroke Tile Projector
        let sparse_stroke_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-sparse-stroke-bgl"),
            entries: &[
                dyn_uniform_entry(
                    0,
                    wgpu::ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<LiveDabUniforms>(),
                ),
                tex_array_entry(1, true),
                sampler_entry(2),
            ],
        });
        let sparse_stroke_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-sparse-stroke-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(SPARSE_STROKE_PROJECT_WGSL)),
        });
        let sparse_stroke_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-sparse-stroke-pl"),
            bind_group_layouts: &[Some(&sparse_stroke_bgl)],
            immediate_size: 0,
        });
        let sparse_tile_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SparseTileInst>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 8,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32,
                },
            ],
        };
        let sparse_stroke_project = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-comp-sparse-stroke-project"),
            layout: Some(&sparse_stroke_pl),
            vertex: wgpu::VertexState {
                module: &sparse_stroke_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(sparse_tile_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &sparse_stroke_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // 9. Live Stroke In-Stack Merge Pipeline
        let live_merge_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-live-merge-bgl"),
            entries: &[
                dyn_uniform_entry(
                    0,
                    wgpu::ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<LiveStrokeMergeUniforms>(),
                ),
                tex_2d_entry(1, false),
                tex_2d_entry(2, false),
                tex_2d_entry(3, true),
                sampler_entry(4),
                tex_2d_entry(5, false),
            ],
        });
        let live_merge_wgsl = build_live_stroke_merge_wgsl();
        let live_merge_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-live-merge-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(live_merge_wgsl)),
        });
        let live_merge_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-live-merge-pl"),
            bind_group_layouts: &[Some(&live_merge_bgl)],
            immediate_size: 0,
        });
        let live_stroke_merge = make_fullscreen_pipeline(
            device,
            "ink-comp-live-stroke-merge",
            &live_merge_pl,
            &live_merge_shader,
            wgpu::TextureFormat::Rgba16Float,
            Some(wgpu::BlendState::REPLACE),
        );

        // 9b. Phase 5 Live Impasto Heightfield Projection & Directional Relief Lighting
        let impasto_proj_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-impasto-proj-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(IMPASTO_HEIGHT_PROJECT_WGSL)),
        });
        let impasto_tile_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SparseTileInst>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 8,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32,
                },
            ],
        };
        let impasto_height_project =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ink-comp-impasto-height-project"),
                layout: Some(&sparse_stroke_pl),
                vertex: wgpu::VertexState {
                    module: &impasto_proj_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[Some(impasto_tile_layout)],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &impasto_proj_shader,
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

        let impasto_light_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-impasto-light-bgl"),
            entries: &[
                dyn_uniform_entry(
                    0,
                    wgpu::ShaderStages::FRAGMENT,
                    std::mem::size_of::<ImpastoLightUniforms>(),
                ),
                tex_2d_entry(1, false),
                tex_2d_entry(2, true),
                sampler_entry(3),
            ],
        });
        let impasto_light_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-impasto-light-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(IMPASTO_LIGHTING_WGSL)),
        });
        let impasto_light_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-impasto-light-pl"),
            bind_group_layouts: &[Some(&impasto_light_bgl)],
            immediate_size: 0,
        });
        let impasto_lighting = make_fullscreen_pipeline(
            device,
            "ink-comp-impasto-lighting",
            &impasto_light_pl,
            &impasto_light_shader,
            wgpu::TextureFormat::Rgba16Float,
            Some(wgpu::BlendState::REPLACE),
        );

        // 10. Viewport Presentation Pipelines (swapchain + headless Rgba16Float export)
        let present_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-comp-present-bgl"),
            entries: &[
                dyn_uniform_entry(
                    0,
                    wgpu::ShaderStages::FRAGMENT,
                    std::mem::size_of::<ViewportPresentUniforms>(),
                ),
                tex_2d_entry(1, false),
            ],
        });
        let present_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-comp-present-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(VIEWPORT_PRESENT_WGSL)),
        });
        let present_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-comp-present-pl"),
            bind_group_layouts: &[Some(&present_bgl)],
            immediate_size: 0,
        });
        let present_surface = make_fullscreen_pipeline(
            device,
            "ink-comp-present-surface",
            &present_pl,
            &present_shader,
            surface_format,
            None,
        );
        let present_rgba16f = make_fullscreen_pipeline(
            device,
            "ink-comp-present-rgba16f",
            &present_pl,
            &present_shader,
            wgpu::TextureFormat::Rgba16Float,
            None,
        );

        Self {
            linear_sampler,
            clear_rect,
            layer_tile_bgl,
            layer_tile_blend,
            blit_bgl,
            blit_blend,
            adjustment_bgl,
            adjustment,
            blur_bgl,
            separable_blur,
            layer_styles_bgl,
            layer_styles,
            frame_poly_bgl,
            frame_poly,
            live_dab_bgl,
            live_dab_paint,
            sparse_stroke_bgl,
            sparse_stroke_project,
            live_merge_bgl,
            live_stroke_merge,
            impasto_height_project,
            impasto_light_bgl,
            impasto_lighting,
            present_bgl,
            present_surface,
            present_rgba16f,
        }
    }
}

fn dyn_uniform_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    size_bytes: usize,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: true,
            min_binding_size: NonZeroU64::new(size_bytes as u64),
        },
        count: None,
    }
}

fn tex_2d_entry(binding: u32, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn tex_array_entry(binding: u32, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn make_fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

// ============================================================================
// Frame Context & Live Stroke Tracking
// ============================================================================

/// Optional Phase 5 active impasto heightfield overlay (`R16Float` sparse tile array)
/// composited live during an active natural-paint impasto stroke.
pub struct LiveImpastoOverlay<'a> {
    pub height_atlas_view: &'a wgpu::TextureView,
    pub height_tile_map: &'a HashMap<TileCoord, u32>,
    pub light: ImpastoLayerLight,
}

/// Phase 4/5 live GPU brush stroke overlay composited in-stack at `activeLayerId`
/// from sparse GPU stroke tiles + ephemeral predicted tip dabs (zero 8K FBO!).
pub struct LiveGpuStrokeOverlay<'a> {
    pub brush_engine: &'a mut GpuBrushEngine,
    pub predicted_dabs: &'a [GpuBrushDab],
    /// Optional dirty document-space bounds for tight scissor updates.
    pub dirty_doc_bounds: Option<DocBounds>,
    /// Optional live `R16Float` impasto heightfield overlay for real-time relief lighting.
    pub live_impasto: Option<LiveImpastoOverlay<'a>>,
    /// Optional viewport-projected `R8Unorm` selection mask view for real-time stroke clipping.
    pub selection_vp_mask: Option<&'a wgpu::TextureView>,
}

#[derive(Debug, Default)]
struct LiveStrokeSession {
    active_key: Option<(String, String, u64, u64)>, // (doc_id, layer_id, camera_sig, layer_version)
    has_live_dabs: bool,
    is_eraser: bool,
    last_predicted_scissor: Option<ScissorRect>,
}

#[derive(Clone, Copy)]
struct FrameRenderView {
    viewport_w: u32,
    viewport_h: u32,
    dpr: f32,
    dimensions: CanvasDimensions,
    color_mode: CanvasColorMode,
    camera: CameraState,
    rot_rad: f32,
    flip: [f32; 2],
    frustum: DocBounds,
    lod: u8,
    camera_sig: u64,
    force_nearest: bool,
}

impl FrameRenderView {
    fn new(
        doc: &Document,
        camera: CameraState,
        viewport_w: u32,
        viewport_h: u32,
        dpr: f32,
        force_lod_zero: bool,
        force_nearest: bool,
    ) -> Self {
        let safe_dpr = dpr.max(0.05);
        let frustum = calculate_visible_doc_bounds(
            viewport_w as f32 / safe_dpr,
            viewport_h as f32 / safe_dpr,
            &camera,
            doc.dimensions.width,
            doc.dimensions.height,
        );
        let lod = if force_lod_zero {
            0
        } else {
            select_lod_for_zoom(camera.zoom)
        };
        let mut h = Fnv1a64::new();
        hash_camera_and_viewport(
            &mut h,
            &doc.id,
            viewport_w,
            viewport_h,
            safe_dpr,
            doc.dimensions,
            &camera,
            doc.color_mode,
        );
        Self {
            viewport_w,
            viewport_h,
            dpr: safe_dpr,
            dimensions: doc.dimensions,
            color_mode: doc.color_mode,
            camera,
            rot_rad: camera.rotation.to_radians(),
            flip: [
                if camera.flip_x { -1.0 } else { 1.0 },
                if camera.flip_y { -1.0 } else { 1.0 },
            ],
            frustum,
            lod,
            camera_sig: h.finish(),
            force_nearest,
        }
    }
}

/// Complete native `wgpu` + WGSL Layer Compositor.
pub struct WgpuCompositor {
    pipelines: CompositorPipelines,
    arenas: FrameArenas,
    targets: CompositorTargets,
    export_targets: Option<CompositorTargets>,
    export_readback_surface: Option<SurfaceRgba16F>,

    lut_cache: AdjustmentLutCache,
    doc_mask_cache: DocMaskCache,
    styled_cache: StyledLayerCache,
    stack_tracker: LayerStackCacheTracker,

    live_stroke: LiveStrokeSession,
    last_camera_sig: Option<u64>,
}

impl WgpuCompositor {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Self {
        let pipelines = CompositorPipelines::new(device, surface_format);
        let arenas = FrameArenas::new(device);
        let targets = CompositorTargets::new(device, queue, width.max(1), height.max(1));
        Self {
            pipelines,
            arenas,
            targets,
            export_targets: None,
            export_readback_surface: None,
            lut_cache: AdjustmentLutCache::new(),
            doc_mask_cache: DocMaskCache::new(),
            styled_cache: StyledLayerCache::new(8),
            stack_tracker: LayerStackCacheTracker::new(),
            live_stroke: LiveStrokeSession::default(),
            last_camera_sig: None,
        }
    }

    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self.targets.ensure_size(device, width, height) {
            self.stack_tracker.invalidate_all();
            self.styled_cache.clear();
            self.live_stroke.active_key = None;
        }
    }

    pub fn invalidate_all_caches(&mut self) {
        self.stack_tracker.invalidate_all();
        self.styled_cache.clear();
        self.doc_mask_cache.clear();
        self.lut_cache.clear();
        self.live_stroke.active_key = None;
    }

    pub fn clear_live_stroke(&mut self) {
        self.live_stroke.active_key = None;
        self.live_stroke.has_live_dabs = false;
        self.live_stroke.is_eraser = false;
        self.live_stroke.last_predicted_scissor = None;
    }

    pub fn stack_cache_stats(&self) -> StackCacheStats {
        self.stack_tracker.stats
    }

    pub fn styled_cache_stats(&self) -> (u64, u64) {
        (self.styled_cache.hits, self.styled_cache.rebuilds)
    }

    // ========================================================================
    // Main Real-Time Viewport Render Entry Point (3-Slice Cache + Dirty Scissor)
    // ========================================================================

    #[allow(clippy::too_many_arguments)]
    pub fn render_viewport_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        display: &CompositorDisplayConfig,
        camera: &CameraState,
        viewport_w: u32,
        viewport_h: u32,
        dpr: f32,
        pending_dabs: &[DabInstance],
        live_is_eraser: bool,
        stroke_active: bool,
        output_view: &wgpu::TextureView,
    ) {
        self.render_viewport_frame_with_brush(
            device,
            queue,
            tile_pool,
            doc,
            scratch,
            display,
            camera,
            viewport_w,
            viewport_h,
            dpr,
            pending_dabs,
            live_is_eraser,
            stroke_active,
            None,
            output_view,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_viewport_frame_with_brush(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        display: &CompositorDisplayConfig,
        camera: &CameraState,
        viewport_w: u32,
        viewport_h: u32,
        dpr: f32,
        pending_dabs: &[DabInstance],
        live_is_eraser: bool,
        stroke_active: bool,
        gpu_stroke_overlay: Option<LiveGpuStrokeOverlay<'_>>,
        output_view: &wgpu::TextureView,
    ) {
        self.render_viewport_frame_full(
            device,
            queue,
            tile_pool,
            doc,
            scratch,
            display,
            camera,
            viewport_w,
            viewport_h,
            dpr,
            pending_dabs,
            live_is_eraser,
            stroke_active,
            gpu_stroke_overlay,
            None,
            output_view,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_viewport_frame_full(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        display: &CompositorDisplayConfig,
        camera: &CameraState,
        viewport_w: u32,
        viewport_h: u32,
        dpr: f32,
        pending_dabs: &[DabInstance],
        live_is_eraser: bool,
        stroke_active: bool,
        mut gpu_stroke_overlay: Option<LiveGpuStrokeOverlay<'_>>,
        liquify_engine: Option<&crate::tools::GpuLiquifyEngine>,
        output_view: &wgpu::TextureView,
    ) {
        let vp_w = viewport_w.max(1);
        let vp_h = viewport_h.max(1);
        self.resize(device, vp_w, vp_h);
        tile_pool.begin_frame();
        self.styled_cache.begin_frame();

        let liquify_active = liquify_engine.is_some_and(|l| l.is_active());
        let view = FrameRenderView::new(doc, *camera, vp_w, vp_h, dpr, liquify_active, false);
        let full_scissor = ScissorRect::full(vp_w, vp_h);

        // Pre-upload all visible frustum tiles, compute LOD mipmaps, LUTs, and doc-level masks
        // strictly BEFORE encoding graphics passes so queue ordering is 100% deterministic.
        prepare_document_gpu_resources(
            device,
            queue,
            tile_pool,
            &mut self.lut_cache,
            &mut self.doc_mask_cache,
            doc,
            scratch,
            &display.cel_visibility_overrides,
            &display.onion_skin_frames,
            &view,
        );

        let gpu_overlay_active = gpu_stroke_overlay
            .as_ref()
            .is_some_and(|ov| ov.brush_engine.is_active());
        let is_live_stroke = stroke_active || gpu_overlay_active || !pending_dabs.is_empty();
        if !is_live_stroke {
            self.live_stroke.active_key = None;
            self.live_stroke.has_live_dabs = false;
            self.live_stroke.last_predicted_scissor = None;
        }

        let is_camera_moving = self
            .last_camera_sig
            .is_some_and(|prev| prev != view.camera_sig)
            && !is_live_stroke;
        self.last_camera_sig = Some(view.camera_sig);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-compositor-viewport-encoder"),
        });

        let use_stack_cache = display.layer_stack_caching && !is_camera_moving && !liquify_active;

        if use_stack_cache {
            let eval = self.stack_tracker.evaluate(doc, display, vp_w, vp_h, view.dpr, camera);
            let partition = &eval.partition;

            // Step 1: Rebuild above_active_cache if dirty
            if eval.above_dirty {
                clear_surface(
                    &self.pipelines,
                    &self.targets,
                    &mut encoder,
                    SurfaceId::AboveCache,
                    full_scissor,
                );
                let override_blend = partition.above_strategy == AboveSliceStrategy::BakedSingleBlend;
                for unit in &partition.above_cached_units {
                    let mut ctx = PassCtx {
                        device,
                        queue,
                        pipelines: &self.pipelines,
                        arenas: &mut self.arenas,
                        targets: &mut self.targets,
                        tile_pool,
                        lut_cache: &self.lut_cache,
                        doc_mask_cache: &self.doc_mask_cache,
                        styled_cache: &mut self.styled_cache,
                        doc,
                        cel_overrides: &display.cel_visibility_overrides,
                        view: &view,
                        live_stroke_layer_id: None,
                        allow_style_cache: true,
                        liquify_engine: None,
                    };
                    render_compositing_unit(
                        &mut ctx,
                        &mut encoder,
                        unit,
                        SurfaceId::AboveCache,
                        None,
                        0,
                        0,
                        0,
                        override_blend,
                        full_scissor,
                    );
                }
                self.stack_tracker.stats.above_rebuilds += 1;
            }

            // Step 2: Rebuild below_active_cache if dirty (onion skins + below_units)
            if eval.below_dirty {
                clear_surface(
                    &self.pipelines,
                    &self.targets,
                    &mut encoder,
                    SurfaceId::BelowCache,
                    full_scissor,
                );
                {
                    let mut ctx = PassCtx {
                        device,
                        queue,
                        pipelines: &self.pipelines,
                        arenas: &mut self.arenas,
                        targets: &mut self.targets,
                        tile_pool,
                        lut_cache: &self.lut_cache,
                        doc_mask_cache: &self.doc_mask_cache,
                        styled_cache: &mut self.styled_cache,
                        doc,
                        cel_overrides: &display.cel_visibility_overrides,
                        view: &view,
                        live_stroke_layer_id: None,
                        allow_style_cache: true,
                        liquify_engine: None,
                    };
                    for unit in &partition.below_units {
                        render_compositing_unit(
                            &mut ctx,
                            &mut encoder,
                            unit,
                            SurfaceId::BelowCache,
                            None,
                            0,
                            0,
                            0,
                            false,
                            full_scissor,
                        );
                    }
                    // Render onion skin ghosts ON TOP of paper/background layers (underneath active cel)
                    render_onion_skins(
                        &mut ctx,
                        &mut encoder,
                        &display.onion_skin_frames,
                        SurfaceId::BelowCache,
                        full_scissor,
                    );
                }
                self.stack_tracker.stats.below_rebuilds += 1;
            }

            if !eval.below_dirty && !eval.above_dirty {
                self.stack_tracker.stats.cache_hits += 1;
            }

            // Step 3: Live WYSIWYG stroke update + tight dirty-rect scissor computation
            let active_layer_opt = doc
                .active_layer_id
                .as_deref()
                .and_then(|id| doc.layers.iter().find(|l| l.meta.id == id))
                .filter(|l| l.meta.layer_type.has_tiles());

            let mut use_live_layer_id: Option<&str> = None;
            let mut composite_scissor = full_scissor;

            if is_live_stroke {
                if let Some(active_layer) = active_layer_opt {
                    let desired_key = (
                        doc.id.clone(),
                        active_layer.meta.id.clone(),
                        view.camera_sig,
                        active_layer.grid.layer_version,
                    );
                    let needs_init = self.live_stroke.active_key.as_ref() != Some(&desired_key);

                    if needs_init {
                        // First dab (or camera/layer changed): capture active layer raw base tiles once
                        clear_surface(
                            &self.pipelines,
                            &self.targets,
                            &mut encoder,
                            SurfaceId::ActiveBase,
                            full_scissor,
                        );
                        clear_surface(
                            &self.pipelines,
                            &self.targets,
                            &mut encoder,
                            SurfaceId::LiveStroke,
                            full_scissor,
                        );
                        {
                            let mut ctx = PassCtx {
                                device,
                                queue,
                                pipelines: &self.pipelines,
                                arenas: &mut self.arenas,
                                targets: &mut self.targets,
                                tile_pool,
                                lut_cache: &self.lut_cache,
                                doc_mask_cache: &self.doc_mask_cache,
                                styled_cache: &mut self.styled_cache,
                                doc,
                                cel_overrides: &display.cel_visibility_overrides,
                                view: &view,
                                live_stroke_layer_id: None,
                                allow_style_cache: false,
                                liquify_engine: None,
                            };
                            render_layer_raw_tiles(
                                &mut ctx,
                                &mut encoder,
                                active_layer,
                                SurfaceId::ActiveBase,
                                full_scissor,
                            );
                        }
                        self.live_stroke.active_key = Some(desired_key);
                        self.live_stroke.has_live_dabs = false;
                        self.live_stroke.is_eraser = live_is_eraser;
                    }

                    if let Some(overlay) = gpu_stroke_overlay.as_mut().filter(|ov| ov.brush_engine.is_active()) {
                        // Phase 4 Sparse GPU Stroke Tiles + Ephemeral Predicted Stroke Head!
                        let styles = parse_layer_styles(active_layer.meta.styles.as_ref());
                        let style_pad = (styles.max_margin_doc_px() * view.camera.zoom * view.dpr).ceil() as i32;

                        // Compute scissor covering newly stamped tiles + previous & current predicted head
                        let cur_pred_scissor = if !overlay.predicted_dabs.is_empty() {
                            gpu_dabs_dirty_scissor(overlay.predicted_dabs, &view, 8 + style_pad)
                        } else {
                            None
                        };
                        let dirty_doc_scissor = overlay.dirty_doc_bounds.and_then(|b| {
                            doc_bounds_to_scissor(
                                b,
                                &view.camera,
                                view.dimensions.width,
                                view.dimensions.height,
                                view.viewport_w,
                                view.viewport_h,
                                view.dpr,
                                8 + style_pad,
                            )
                        });

                        let mut update_scissor = if needs_init || eval.below_dirty || eval.above_dirty {
                            full_scissor
                        } else {
                            let mut acc: Option<ScissorRect> = dirty_doc_scissor;
                            if let Some(prev_p) = self.live_stroke.last_predicted_scissor {
                                acc = Some(match acc {
                                    Some(a) => a.union(prev_p),
                                    None => prev_p,
                                });
                            }
                            if let Some(cur_p) = cur_pred_scissor {
                                acc = Some(match acc {
                                    Some(a) => a.union(cur_p),
                                    None => cur_p,
                                });
                            }
                            acc.unwrap_or(full_scissor)
                        };
                        update_scissor = update_scissor.clamp(view.viewport_w, view.viewport_h);
                        self.live_stroke.last_predicted_scissor = cur_pred_scissor;

                        let is_direct_replace = overlay.brush_engine.is_direct_replace_mode();

                        if is_direct_replace {
                            // Phase 5 Natural Paint / Color Mixing: seed LiveStroke with ActiveBase
                            // inside update_scissor, then project complete updated straight RGBA16F
                            // tiles with premultiplication + BlendState::REPLACE!
                            get_surface(&self.targets, SurfaceId::ActiveBase).copy_region_to(
                                &mut encoder,
                                get_surface(&self.targets, SurfaceId::LiveStroke),
                                update_scissor,
                            );
                        } else {
                            // Clear live stroke surface inside update_scissor so stale predicted dabs disappear cleanly
                            clear_surface(
                                &self.pipelines,
                                &self.targets,
                                &mut encoder,
                                SurfaceId::LiveStroke,
                                update_scissor,
                            );
                        }

                        // Project ONLY visible touched sparse GPU stroke tiles into LiveStroke surface
                        let (stroke_atlas_view, stroke_tile_map) = overlay.brush_engine.active_stroke_atlas();
                        project_sparse_stroke_tiles_into_surface(
                            device,
                            queue,
                            &self.pipelines,
                            &mut self.arenas,
                            &self.targets,
                            &mut encoder,
                            stroke_atlas_view,
                            stroke_tile_map,
                            is_direct_replace,
                            &view,
                            update_scissor,
                        );

                        // Render transient predicted head dabs directly inside the DX12 frame
                        if !is_direct_replace && !overlay.predicted_dabs.is_empty() {
                            overlay.brush_engine.render_predicted_dabs_into_viewport(
                                device,
                                queue,
                                &mut encoder,
                                &self.targets.live_stroke_surface.view,
                                overlay.predicted_dabs,
                                [view.viewport_w as f32, view.viewport_h as f32],
                                [view.camera.pan_x, view.camera.pan_y],
                                view.camera.zoom,
                                view.rot_rad,
                                view.flip,
                                view.dpr,
                            );
                        }

                        let ab = overlay.brush_engine.active_brush();
                        let merge_params = LiveMergeParams {
                            combine_mode: if is_direct_replace {
                                32
                            } else {
                                ab.brush_combine_mode.as_u32()
                            },
                            is_eraser: !is_direct_replace && (ab.is_effective_eraser() || live_is_eraser),
                            is_bg_eraser: !is_direct_replace && ab.is_bg_eraser,
                            brush_opacity: if is_direct_replace {
                                1.0
                            } else {
                                ab.opacity.clamp(0.0, 1.0)
                            },
                            bg_color: ab.bg_color,
                        };
                        self.live_stroke.has_live_dabs = true;
                        self.live_stroke.is_eraser = merge_params.is_eraser;

                        merge_live_stroke_layer(
                            device,
                            queue,
                            &self.pipelines,
                            &mut self.arenas,
                            &self.targets,
                            &self.doc_mask_cache,
                            &mut encoder,
                            active_layer,
                            merge_params,
                            overlay.selection_vp_mask,
                            &view,
                            update_scissor,
                        );

                        // Phase 5 Live Impasto 3D Relief Lighting on ActiveUnit (zero cost on flat layers!)
                        let engine_imp_overlay = overlay.brush_engine.active_impasto_overlay();
                        let live_imp_light = overlay
                            .live_impasto
                            .as_ref()
                            .map(|li| li.light)
                            .or_else(|| engine_imp_overlay.map(|(_, _, l)| l))
                            .or_else(|| {
                                if active_layer.grid.has_impasto() {
                                    Some(active_layer.meta.impasto_light.unwrap_or_default())
                                } else {
                                    None
                                }
                            })
                            .filter(|l| l.enabled && l.depth > 0.001 && l.relief_contrast > 0.001);

                        if let Some(imp_light) = live_imp_light {
                            self.targets.ensure_impasto_surfaces(device);
                            let live_height_pair = overlay
                                .live_impasto
                                .as_ref()
                                .map(|li| (li.height_atlas_view, li.height_tile_map))
                                .or_else(|| engine_imp_overlay.map(|(v, m, _)| (v, m)));
                            // Project base layer impasto height tiles + live stroke impasto height tiles
                            project_impasto_height_tiles(
                                device,
                                queue,
                                &self.pipelines,
                                &mut self.arenas,
                                &self.targets,
                                tile_pool,
                                &mut encoder,
                                doc,
                                active_layer,
                                live_height_pair,
                                &view,
                            );
                            // Copy unlit ActiveUnit -> ImpastoColorScratch, then light back -> ActiveUnit
                            get_surface(&self.targets, SurfaceId::ActiveUnit).copy_region_to(
                                &mut encoder,
                                get_surface(&self.targets, SurfaceId::ImpastoColorScratch),
                                update_scissor,
                            );
                            run_impasto_lighting_pass(
                                device,
                                queue,
                                &self.pipelines,
                                &mut self.arenas,
                                &self.targets,
                                &mut encoder,
                                SurfaceId::ImpastoColorScratch,
                                SurfaceId::ActiveUnit,
                                imp_light,
                                &view,
                                update_scissor,
                            );
                        }

                        use_live_layer_id = Some(active_layer.meta.id.as_str());
                        if !needs_init && !eval.below_dirty && !eval.above_dirty {
                            composite_scissor = update_scissor;
                        }
                    } else {
                        // Legacy Phase 3 radial dab preview path (retained for compositor unit tests)
                        let dab_scissor = if !needs_init && !eval.below_dirty && !eval.above_dirty && !pending_dabs.is_empty() {
                            let styles = parse_layer_styles(active_layer.meta.styles.as_ref());
                            let style_pad = (styles.max_margin_doc_px() * view.camera.zoom * view.dpr).ceil() as i32;
                            dabs_dirty_scissor(pending_dabs, &view, 6 + style_pad)
                        } else {
                            Some(full_scissor)
                        };

                        if !pending_dabs.is_empty() {
                            self.live_stroke.has_live_dabs = true;
                            self.live_stroke.is_eraser = live_is_eraser;
                            if let Some(sc) = dab_scissor {
                                stamp_live_dabs_into_surface(
                                    device,
                                    queue,
                                    &self.pipelines,
                                    &mut self.arenas,
                                    &self.targets,
                                    &mut encoder,
                                    pending_dabs,
                                    &view,
                                    sc,
                                );
                            }
                        }

                        if self.live_stroke.has_live_dabs {
                            let merge_scissor = dab_scissor.unwrap_or(full_scissor);
                            let merge_params = LiveMergeParams {
                                combine_mode: CspBrushCombineMode::Normal.as_u32(),
                                is_eraser: self.live_stroke.is_eraser,
                                is_bg_eraser: false,
                                brush_opacity: 1.0,
                                bg_color: [1.0, 1.0, 1.0],
                            };
                            merge_live_stroke_layer(
                                device,
                                queue,
                                &self.pipelines,
                                &mut self.arenas,
                                &self.targets,
                                &self.doc_mask_cache,
                                &mut encoder,
                                active_layer,
                                merge_params,
                                None,
                                &view,
                                merge_scissor,
                            );
                            use_live_layer_id = Some(active_layer.meta.id.as_str());
                            if !needs_init && !eval.below_dirty && !eval.above_dirty {
                                composite_scissor = merge_scissor;
                            }
                        }
                    }
                }
            }

            // Step 4: Composite the 3 slices into FinalScene strictly inside `composite_scissor`!
            if !composite_scissor.is_empty() {
                get_surface(&self.targets, SurfaceId::BelowCache).copy_region_to(
                    &mut encoder,
                    get_surface(&self.targets, SurfaceId::FinalScene),
                    composite_scissor,
                );

                {
                    let mut ctx = PassCtx {
                        device,
                        queue,
                        pipelines: &self.pipelines,
                        arenas: &mut self.arenas,
                        targets: &mut self.targets,
                        tile_pool,
                        lut_cache: &self.lut_cache,
                        doc_mask_cache: &self.doc_mask_cache,
                        styled_cache: &mut self.styled_cache,
                        doc,
                        cel_overrides: &display.cel_visibility_overrides,
                        view: &view,
                        live_stroke_layer_id: use_live_layer_id,
                        allow_style_cache: use_live_layer_id.is_none(),
                        liquify_engine: None,
                    };

                    if let Some(active_unit) = &partition.active_unit {
                        render_compositing_unit(
                            &mut ctx,
                            &mut encoder,
                            active_unit,
                            SurfaceId::FinalScene,
                            None,
                            0,
                            0,
                            0,
                            false,
                            composite_scissor,
                        );
                    }

                    for dyn_unit in &partition.above_dynamic_units {
                        render_compositing_unit(
                            &mut ctx,
                            &mut encoder,
                            dyn_unit,
                            SurfaceId::FinalScene,
                            None,
                            0,
                            0,
                            0,
                            false,
                            composite_scissor,
                        );
                    }

                    if !partition.above_cached_units.is_empty() {
                        let above_blend = if partition.above_strategy == AboveSliceStrategy::BakedSingleBlend {
                            partition.above_cache_blend_mode
                        } else {
                            BlendMode::Normal
                        };
                        blit_surface_onto(
                            &mut ctx,
                            &mut encoder,
                            SurfaceId::AboveCache,
                            SurfaceId::FinalScene,
                            above_blend,
                            1.0,
                            None,
                            None,
                            composite_scissor,
                        );
                    }
                }
            }

            self.stack_tracker.commit(
                eval.below_signature,
                eval.above_signature,
                !partition.above_cached_units.is_empty(),
            );
        } else {
            // Direct single-pass render while camera is moving or stack caching disabled
            clear_surface(
                &self.pipelines,
                &self.targets,
                &mut encoder,
                SurfaceId::FinalScene,
                full_scissor,
            );
            let tree = build_layer_tree(&doc.layers);
            let units = flatten_layer_tree_to_units(
                &tree,
                &doc.layers,
                &display.cel_visibility_overrides,
                1.0,
            );
            let mut ctx = PassCtx {
                device,
                queue,
                pipelines: &self.pipelines,
                arenas: &mut self.arenas,
                targets: &mut self.targets,
                tile_pool,
                lut_cache: &self.lut_cache,
                doc_mask_cache: &self.doc_mask_cache,
                styled_cache: &mut self.styled_cache,
                doc,
                cel_overrides: &display.cel_visibility_overrides,
                view: &view,
                live_stroke_layer_id: None,
                allow_style_cache: !liquify_active,
                liquify_engine,
            };
            for unit in &units {
                render_compositing_unit(
                    &mut ctx,
                    &mut encoder,
                    unit,
                    SurfaceId::FinalScene,
                    None,
                    0,
                    0,
                    0,
                    false,
                    full_scissor,
                );
            }
            render_onion_skins(
                &mut ctx,
                &mut encoder,
                &display.onion_skin_frames,
                SurfaceId::FinalScene,
                full_scissor,
            );
        }

        // Step 5: Present FinalScene -> swapchain view with matte, artboard chrome,
        // checkerboard, CMYK soft proof + gamut warning, value check, and pixel grid!
        present_scene_to_view(
            device,
            queue,
            &self.pipelines,
            &mut self.arenas,
            &self.targets,
            &mut encoder,
            output_view,
            &view,
            display.show_checkerboard,
            display.matte_color,
            &display.soft_proof,
            display.value_check_enabled,
            display.show_pixel_grid,
            false,
            false,
            false,
        );

        self.arenas.finish_and_submit(queue, encoder);

        // Prune deleted layer caches cleanly
        let valid_ids: HashSet<&str> = doc.layers.iter().map(|l| l.meta.id.as_str()).collect();
        self.lut_cache.retain_layers(&valid_ids);
        self.doc_mask_cache.retain_layers(&valid_ids);
        self.styled_cache.retain_layers(&valid_ids);
    }

    // ========================================================================
    // Headless Document-Space GPU Flattening (Export, Timelapse, Navigator)
    // ========================================================================

    /// Renders the document (or a sub-region / scaled preview) natively on the DX12 GPU
    /// into straight `RGBA8` pixels with 4×4 Bayer dithering.
    ///
    /// Automatically splits massive canvases (>2048px) into overlapping chunks padded by
    /// the document's max layer-style margin so 600 DPI manga & Webtoon exports have zero seams.
    /// Never disturbs the live viewport's 3-slice stack caches!
    pub fn render_document_flattened(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        options: &FlattenOptions,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let doc_w = doc.dimensions.width.max(1);
        let doc_h = doc.dimensions.height.max(1);

        let (src_x, src_y, src_w, src_h) = if let Some(reg) = options.region {
            let x0 = reg.x.clamp(0, doc_w as i32);
            let y0 = reg.y.clamp(0, doc_h as i32);
            let x1 = reg.x.saturating_add(reg.width as i32).clamp(x0, doc_w as i32);
            let y1 = reg.y.saturating_add(reg.height as i32).clamp(y0, doc_h as i32);
            (
                x0 as f32,
                y0 as f32,
                (x1 - x0).max(1) as u32,
                (y1 - y0).max(1) as u32,
            )
        } else {
            (0.0, 0.0, doc_w, doc_h)
        };

        let (out_w, out_h) = if let Some(max_d) = options.max_dim {
            let max_d = max_d.max(1);
            if src_w <= max_d && src_h <= max_d {
                (src_w, src_h)
            } else if src_w >= src_h {
                let h = ((src_h as f64 * max_d as f64) / src_w as f64).round().max(1.0) as u32;
                (max_d, h)
            } else {
                let w = ((src_w as f64 * max_d as f64) / src_h as f64).round().max(1.0) as u32;
                (w, max_d)
            }
        } else {
            (src_w, src_h)
        };

        let scale = out_w as f32 / src_w as f32;
        let max_style_doc_margin = doc
            .layers
            .iter()
            .filter(|l| is_node_visible(l, &options.cel_visibility_overrides))
            .map(|l| parse_layer_styles(l.meta.styles.as_ref()).max_margin_doc_px())
            .fold(0.0f32, f32::max);
        let pad_px = (max_style_doc_margin * scale).ceil().min(256.0) as u32;

        let max_chunk_core = 2048u32.saturating_sub(pad_px * 2).max(256);
        let mut out_rgba = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
        let transparent_bg = !options.fill_white_background && !options.show_checkerboard;

        let tree = build_layer_tree(&doc.layers);
        let units = flatten_layer_tree_to_units(
            &tree,
            &doc.layers,
            &options.cel_visibility_overrides,
            1.0,
        );

        let mut cy = 0u32;
        while cy < out_h {
            let core_h = (out_h - cy).min(max_chunk_core);
            let mut cx = 0u32;
            while cx < out_w {
                let core_w = (out_w - cx).min(max_chunk_core);
                let pad_l = if cx > 0 { pad_px } else { 0 };
                let pad_t = if cy > 0 { pad_px } else { 0 };
                let pad_r = if cx + core_w < out_w { pad_px } else { 0 };
                let pad_b = if cy + core_h < out_h { pad_px } else { 0 };

                let chunk_w = core_w + pad_l + pad_r;
                let chunk_h = core_h + pad_t + pad_b;

                // Ensure dedicated export targets (leaves live viewport targets untouched!)
                let export_targets = self.export_targets.get_or_insert_with(|| {
                    CompositorTargets::new(device, queue, chunk_w, chunk_h)
                });
                export_targets.ensure_size(device, chunk_w, chunk_h);

                let readback_surf = self.export_readback_surface.get_or_insert_with(|| {
                    SurfaceRgba16F::new(device, "ink-export-readback-16f", chunk_w, chunk_h)
                });
                readback_surf.ensure_size(device, "ink-export-readback-16f", chunk_w, chunk_h);

                // Exact orthographic camera mapping chunk doc origin onto pixel (0, 0)
                let doc_origin_x = src_x + (cx as f32 - pad_l as f32) / scale;
                let doc_origin_y = src_y + (cy as f32 - pad_t as f32) / scale;
                let cam = CameraState {
                    pan_x: (doc_w as f32 * 0.5 - doc_origin_x) * scale,
                    pan_y: (doc_h as f32 * 0.5 - doc_origin_y) * scale,
                    zoom: scale,
                    rotation: 0.0,
                    flip_x: false,
                    flip_y: false,
                };
                let is_1to1 = (scale - 1.0).abs() < 1e-4;
                let view = FrameRenderView::new(doc, cam, chunk_w, chunk_h, 1.0, is_1to1, is_1to1);
                let full_scissor = ScissorRect::full(chunk_w, chunk_h);

                tile_pool.begin_frame();
                prepare_document_gpu_resources(
                    device,
                    queue,
                    tile_pool,
                    &mut self.lut_cache,
                    &mut self.doc_mask_cache,
                    doc,
                    scratch,
                    &options.cel_visibility_overrides,
                    &options.onion_skin_frames,
                    &view,
                );

                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ink-compositor-flatten-encoder"),
                });
                clear_surface(
                    &self.pipelines,
                    export_targets,
                    &mut encoder,
                    SurfaceId::FinalScene,
                    full_scissor,
                );
                {
                    let mut ctx = PassCtx {
                        device,
                        queue,
                        pipelines: &self.pipelines,
                        arenas: &mut self.arenas,
                        targets: export_targets,
                        tile_pool,
                        lut_cache: &self.lut_cache,
                        doc_mask_cache: &self.doc_mask_cache,
                        styled_cache: &mut self.styled_cache,
                        doc,
                        cel_overrides: &options.cel_visibility_overrides,
                        view: &view,
                        live_stroke_layer_id: None,
                        allow_style_cache: false,
                        liquify_engine: None,
                    };
                    render_onion_skins(
                        &mut ctx,
                        &mut encoder,
                        &options.onion_skin_frames,
                        SurfaceId::FinalScene,
                        full_scissor,
                    );
                    for unit in &units {
                        render_compositing_unit(
                            &mut ctx,
                            &mut encoder,
                            unit,
                            SurfaceId::FinalScene,
                            None,
                            0,
                            0,
                            0,
                            false,
                            full_scissor,
                        );
                    }
                }

                let proof_cfg = if options.apply_soft_proof {
                    options.soft_proof.clone()
                } else {
                    SoftProofConfig::default()
                };
                present_scene_to_view(
                    device,
                    queue,
                    &self.pipelines,
                    &mut self.arenas,
                    export_targets,
                    &mut encoder,
                    &readback_surf.view,
                    &view,
                    options.show_checkerboard && !options.fill_white_background,
                    [1.0, 1.0, 1.0, 1.0],
                    &proof_cfg,
                    options.apply_value_check,
                    false,
                    true,
                    transparent_bg,
                    true,
                );
                self.arenas.finish_and_submit(queue, encoder);

                let chunk_f16 = readback_surface_rgba16f(device, queue, readback_surf)?;
                copy_chunk_rgba16f_to_rgba8(
                    &chunk_f16,
                    chunk_w,
                    pad_l,
                    pad_t,
                    core_w,
                    core_h,
                    &mut out_rgba,
                    out_w,
                    cx,
                    cy,
                    transparent_bg,
                );

                cx += core_w;
            }
            cy += core_h;
        }

        Ok((out_w, out_h, out_rgba))
    }

    /// Renders a single layer's GPU-accurate thumbnail (respecting expression color,
    /// screentone, layer color tint, and layer mask) into straight `RGBA8`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_layer_thumbnail_gpu(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_pool: &mut GpuTilePool,
        doc: &Document,
        layer_id: &str,
        scratch: Option<&dyn ScratchBackend>,
        max_dim: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let layer = doc
            .layers
            .iter()
            .find(|l| l.meta.id == layer_id)
            .ok_or_else(|| format!("Layer '{layer_id}' not found"))?;

        let doc_w = doc.dimensions.width.max(1);
        let doc_h = doc.dimensions.height.max(1);
        let max_d = max_dim.max(8);
        let (out_w, out_h) = if doc_w >= doc_h {
            let h = ((doc_h as f64 * max_d as f64) / doc_w as f64).round().max(1.0) as u32;
            (max_d, h)
        } else {
            let w = ((doc_w as f64 * max_d as f64) / doc_h as f64).round().max(1.0) as u32;
            (w, max_d)
        };
        let scale = out_w as f32 / doc_w as f32;
        let cam = CameraState {
            pan_x: out_w as f32 * 0.5,
            pan_y: out_h as f32 * 0.5,
            zoom: scale,
            rotation: 0.0,
            flip_x: false,
            flip_y: false,
        };
        let view = FrameRenderView::new(doc, cam, out_w, out_h, 1.0, false, false);
        let full_scissor = ScissorRect::full(out_w, out_h);

        let export_targets = self
            .export_targets
            .get_or_insert_with(|| CompositorTargets::new(device, queue, out_w, out_h));
        export_targets.ensure_size(device, out_w, out_h);

        tile_pool.begin_frame();
        prepare_layer_gpu_resources(
            device,
            queue,
            tile_pool,
            &mut self.doc_mask_cache,
            doc,
            layer,
            scratch,
            &view,
        );

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ink-compositor-thumb-encoder"),
        });
        clear_surface(
            &self.pipelines,
            export_targets,
            &mut encoder,
            SurfaceId::FinalScene,
            full_scissor,
        );
        {
            let empty_overrides = HashMap::new();
            let mut ctx = PassCtx {
                device,
                queue,
                pipelines: &self.pipelines,
                arenas: &mut self.arenas,
                targets: export_targets,
                tile_pool,
                lut_cache: &self.lut_cache,
                doc_mask_cache: &self.doc_mask_cache,
                styled_cache: &mut self.styled_cache,
                doc,
                cel_overrides: &empty_overrides,
                view: &view,
                live_stroke_layer_id: None,
                allow_style_cache: false,
                liquify_engine: None,
            };
            render_raster_layer_tiles(
                &mut ctx,
                &mut encoder,
                layer,
                SurfaceId::FinalScene,
                BlendMode::Normal,
                1.0,
                None,
                None,
                full_scissor,
            );
        }
        self.arenas.finish_and_submit(queue, encoder);

        let raw_f16 = readback_surface_rgba16f(device, queue, &export_targets.final_scene)?;
        let mut out_rgba = vec![0u8; (out_w * out_h * 4) as usize];
        copy_chunk_rgba16f_to_rgba8(
            &raw_f16,
            out_w,
            0,
            0,
            out_w,
            out_h,
            &mut out_rgba,
            out_w,
            0,
            0,
            true,
        );
        Ok((out_w, out_h, out_rgba))
    }
}

// ============================================================================
// Resource Preparation (Frustum-Culled Tile Upload, LOD Mipmaps, Masks, LUTs)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn prepare_document_gpu_resources(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tile_pool: &mut GpuTilePool,
    lut_cache: &mut AdjustmentLutCache,
    doc_mask_cache: &mut DocMaskCache,
    doc: &Document,
    scratch: Option<&dyn ScratchBackend>,
    cel_overrides: &HashMap<String, bool>,
    onion_frames: &[OnionSkinFrame],
    view: &FrameRenderView,
) {
    let onion_ids: HashSet<&str> = onion_frames.iter().map(|f| f.layer_id.as_str()).collect();
    for layer in &doc.layers {
        let visible = is_node_visible(layer, cel_overrides)
            || (onion_ids.contains(layer.meta.id.as_str()) && layer.meta.visible);
        if !visible {
            continue;
        }

        if layer.meta.layer_type == LayerType::Adjustment {
            if let Some(adj_val) = &layer.meta.adjustment_data {
                if let Some(parsed) = parse_adjustment_data(adj_val) {
                    let mut h = Fnv1a64::new();
                    h.write_json_opt(Some(adj_val));
                    lut_cache.get_or_update(device, queue, &layer.meta.id, h.finish(), &parsed);
                }
            }
            if layer_has_active_mask(layer) {
                doc_mask_cache.get_or_update(
                    device,
                    queue,
                    layer,
                    doc.dimensions.width,
                    doc.dimensions.height,
                    scratch,
                );
            }
            continue;
        }

        if layer.meta.layer_type.is_folder_like() {
            if layer_has_active_mask(layer) {
                doc_mask_cache.get_or_update(
                    device,
                    queue,
                    layer,
                    doc.dimensions.width,
                    doc.dimensions.height,
                    scratch,
                );
            }
            continue;
        }

        prepare_layer_gpu_resources(
            device,
            queue,
            tile_pool,
            doc_mask_cache,
            doc,
            layer,
            scratch,
            view,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_layer_gpu_resources(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tile_pool: &mut GpuTilePool,
    doc_mask_cache: &mut DocMaskCache,
    doc: &Document,
    layer: &LayerNode,
    scratch: Option<&dyn ScratchBackend>,
    view: &FrameRenderView,
) {
    let has_mask = layer_has_active_mask(layer);
    // Active layer during live stroke, OR masked layers at LOD > 0 need the compact doc-level mask
    let is_active = doc.active_layer_id.as_deref() == Some(layer.meta.id.as_str());
    if has_mask && (view.lod > 0 || is_active) {
        doc_mask_cache.get_or_update(
            device,
            queue,
            layer,
            doc.dimensions.width,
            doc.dimensions.height,
            scratch,
        );
    }

    if layer.grid.tiles.is_empty() || view.frustum.is_empty() {
        return;
    }

    let scale = 1i32 << view.lod;
    let span = TILE_SIZE as i32 * scale;
    let min_tx = view.frustum.min_x.div_euclid(span);
    let max_tx = (view.frustum.max_x - 1).div_euclid(span);
    let min_ty = view.frustum.min_y.div_euclid(span);
    let max_ty = (view.frustum.max_y - 1).div_euclid(span);

    if view.lod == 0 {
        for (&coord, tile) in &layer.grid.tiles {
            if coord.tx < min_tx || coord.tx > max_tx || coord.ty < min_ty || coord.ty > max_ty {
                continue;
            }
            let key = GpuTileKey {
                doc_id: doc.id.clone(),
                layer_id: layer.meta.id.clone(),
                lod: 0,
                coord,
            };
            let _ = tile_pool.ensure_tile_uploaded(queue, key, tile, scratch);

            if has_mask {
                if let Some(mask_tile) = layer.grid.mask_tiles.get(&coord) {
                    let mkey = GpuTileKey {
                        doc_id: doc.id.clone(),
                        layer_id: layer.meta.id.clone(),
                        lod: 0,
                        coord,
                    };
                    let _ = tile_pool.ensure_mask_uploaded(queue, mkey, mask_tile, scratch);
                }
            }
        }
    } else {
        // Collect unique populated parent LOD coords inside frustum
        let mut parent_coords: HashSet<TileCoord> = HashSet::new();
        for &coord in layer.grid.tiles.keys() {
            let ptx = coord.tx.div_euclid(scale);
            let pty = coord.ty.div_euclid(scale);
            if ptx >= min_tx && ptx <= max_tx && pty >= min_ty && pty <= max_ty {
                parent_coords.insert(TileCoord::new(ptx, pty));
            }
        }
        for pcoord in parent_coords {
            let _ = ensure_lod_tile_recursive(
                device,
                queue,
                tile_pool,
                &doc.id,
                layer,
                view.lod,
                pcoord,
                scratch,
            );
        }
    }

    // Lazily upload visible LOD 0 R16Float impasto heightfield tiles only for layers that have impasto!
    if !layer.grid.impasto_tiles.is_empty() {
        let imp_min_tx = view.frustum.min_x.div_euclid(TILE_SIZE as i32) - 1;
        let imp_max_tx = (view.frustum.max_x - 1).div_euclid(TILE_SIZE as i32) + 1;
        let imp_min_ty = view.frustum.min_y.div_euclid(TILE_SIZE as i32) - 1;
        let imp_max_ty = (view.frustum.max_y - 1).div_euclid(TILE_SIZE as i32) + 1;
        for (&coord, imp_tile) in &layer.grid.impasto_tiles {
            if coord.tx < imp_min_tx
                || coord.tx > imp_max_tx
                || coord.ty < imp_min_ty
                || coord.ty > imp_max_ty
            {
                continue;
            }
            let key = GpuTileKey {
                doc_id: doc.id.clone(),
                layer_id: layer.meta.id.clone(),
                lod: 0,
                coord,
            };
            let _ = tile_pool.ensure_impasto_uploaded(device, queue, key, imp_tile, scratch);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn ensure_lod_tile_recursive(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tile_pool: &mut GpuTilePool,
    doc_id: &str,
    layer: &LayerNode,
    lod: u8,
    coord: TileCoord,
    scratch: Option<&dyn ScratchBackend>,
) -> Option<u32> {
    let key = GpuTileKey {
        doc_id: doc_id.to_string(),
        layer_id: layer.meta.id.clone(),
        lod,
        coord,
    };
    if lod == 0 {
        let tile = layer.grid.tiles.get(&coord)?;
        return tile_pool.ensure_tile_uploaded(queue, key, tile, scratch).ok();
    }
    if let Some(slot) = tile_pool.get_slot_if_version(&key, layer.grid.layer_version) {
        return Some(slot);
    }

    let c00 = ensure_lod_tile_recursive(
        device,
        queue,
        tile_pool,
        doc_id,
        layer,
        lod - 1,
        TileCoord::new(coord.tx * 2, coord.ty * 2),
        scratch,
    );
    let c10 = ensure_lod_tile_recursive(
        device,
        queue,
        tile_pool,
        doc_id,
        layer,
        lod - 1,
        TileCoord::new(coord.tx * 2 + 1, coord.ty * 2),
        scratch,
    );
    let c01 = ensure_lod_tile_recursive(
        device,
        queue,
        tile_pool,
        doc_id,
        layer,
        lod - 1,
        TileCoord::new(coord.tx * 2, coord.ty * 2 + 1),
        scratch,
    );
    let c11 = ensure_lod_tile_recursive(
        device,
        queue,
        tile_pool,
        doc_id,
        layer,
        lod - 1,
        TileCoord::new(coord.tx * 2 + 1, coord.ty * 2 + 1),
        scratch,
    );

    if c00.is_none() && c10.is_none() && c01.is_none() && c11.is_none() {
        return None;
    }

    Some(tile_pool.generate_mipmap_tile(
        device,
        queue,
        key,
        [c00, c10, c01, c11],
        layer.grid.layer_version,
    ))
}

// ============================================================================
// Recursive Pass Rendering Context & Functions
// ============================================================================

struct PassCtx<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    pipelines: &'a CompositorPipelines,
    arenas: &'a mut FrameArenas,
    targets: &'a mut CompositorTargets,
    tile_pool: &'a mut GpuTilePool,
    lut_cache: &'a AdjustmentLutCache,
    doc_mask_cache: &'a DocMaskCache,
    styled_cache: &'a mut StyledLayerCache,
    doc: &'a Document,
    cel_overrides: &'a HashMap<String, bool>,
    view: &'a FrameRenderView,
    live_stroke_layer_id: Option<&'a str>,
    allow_style_cache: bool,
    liquify_engine: Option<&'a crate::tools::GpuLiquifyEngine>,
}

fn clear_surface(
    pipelines: &CompositorPipelines,
    targets: &CompositorTargets,
    encoder: &mut wgpu::CommandEncoder,
    dst: SurfaceId,
    scissor: ScissorRect,
) {
    if scissor.is_empty() {
        return;
    }
    let surf = get_surface(targets, dst);
    let is_full =
        scissor.x == 0 && scissor.y == 0 && scissor.width >= surf.width && scissor.height >= surf.height;
    if is_full {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ink-comp-clear-full"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &surf.view,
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
    } else {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ink-comp-clear-scissor"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &surf.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
        pass.set_pipeline(&pipelines.clear_rect);
        pass.draw(0..3, 0..1);
    }
}

fn render_onion_skins(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    onion_frames: &[OnionSkinFrame],
    dst: SurfaceId,
    scissor: ScissorRect,
) {
    for onion in onion_frames {
        if onion.opacity <= 0.001 {
            continue;
        }
        let Some(target_layer) = ctx.doc.layers.iter().find(|l| l.meta.id == onion.layer_id) else {
            continue;
        };
        if !target_layer.meta.visible || !target_layer.meta.layer_type.has_tiles() {
            continue;
        }
        render_raster_layer_tiles(
            ctx,
            encoder,
            target_layer,
            dst,
            BlendMode::Normal,
            onion.opacity,
            Some((onion.tint, [1.0, 1.0, 1.0])),
            None,
            scissor,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_compositing_unit(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    unit: &CompositingUnit,
    dst: SurfaceId,
    outer_clip: Option<SurfaceId>,
    folder_depth: usize,
    clip_depth: usize,
    frame_depth: usize,
    override_root_blend_normal: bool,
    scissor: ScissorRect,
) {
    render_group(
        ctx,
        encoder,
        &unit.group,
        unit.inherited_opacity,
        dst,
        outer_clip,
        folder_depth,
        clip_depth,
        frame_depth,
        override_root_blend_normal,
        scissor,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_group(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    group: &TreeNodeRenderGroup,
    inherited_opacity: f32,
    dst: SurfaceId,
    outer_clip: Option<SurfaceId>,
    folder_depth: usize,
    clip_depth: usize,
    frame_depth: usize,
    override_root_blend_normal: bool,
    scissor: ScissorRect,
) {
    let Some(base_layer) = ctx.doc.layers.get(group.base_node.layer_index) else {
        return;
    };
    if !is_node_visible(base_layer, ctx.cel_overrides) || base_layer.meta.opacity <= 0.001 {
        return;
    }

    let visible_clipped: Vec<&LayerTreeNode> = group
        .clipped_nodes
        .iter()
        .filter(|cn| {
            ctx.doc.layers.get(cn.layer_index).is_some_and(|l| {
                is_node_visible(l, ctx.cel_overrides)
                    && l.meta.opacity > 0.001
                    && !l.meta.layer_type.is_folder_like()
            })
        })
        .collect();

    if visible_clipped.is_empty() {
        render_tree_node(
            ctx,
            encoder,
            &group.base_node,
            inherited_opacity,
            dst,
            outer_clip,
            folder_depth,
            clip_depth,
            frame_depth,
            override_root_blend_normal,
            scissor,
        );
        return;
    }

    // Clipping-mask chain:
    // 1. Render base node into `ClipMask(clip_depth)` with Normal blend & outer_clip
    //    so `clip_surf` holds the exact continuous-alpha silhouette of the base layer!
    ctx.targets.ensure_clip_depth(ctx.device, clip_depth);
    let clip_surf = SurfaceId::ClipMask(clip_depth);
    clear_surface(ctx.pipelines, ctx.targets, encoder, clip_surf, scissor);

    render_tree_node(
        ctx,
        encoder,
        &group.base_node,
        inherited_opacity,
        clip_surf,
        outer_clip,
        folder_depth,
        clip_depth + 1,
        frame_depth,
        true, // bake base with Normal onto transparent clip_surf
        scissor,
    );

    // 2. Composite base silhouette onto `dst` with base's true blend mode
    let base_blend = if override_root_blend_normal
        || (base_layer.meta.layer_type.is_folder_like()
            && base_layer.meta.blend_mode == BlendMode::PassThrough)
    {
        BlendMode::Normal
    } else {
        base_layer.meta.blend_mode
    };
    blit_surface_onto(
        ctx,
        encoder,
        clip_surf,
        dst,
        base_blend,
        1.0,
        None,
        None, // outer_clip already baked into clip_surf!
        scissor,
    );

    // 3. Render every clipped sibling node onto `dst` clipped strictly by `clip_surf`!
    for cn in visible_clipped {
        render_tree_node(
            ctx,
            encoder,
            cn,
            inherited_opacity,
            dst,
            Some(clip_surf),
            folder_depth,
            clip_depth + 1,
            frame_depth,
            false,
            scissor,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tree_node(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    node: &LayerTreeNode,
    inherited_opacity: f32,
    dst: SurfaceId,
    outer_clip: Option<SurfaceId>,
    folder_depth: usize,
    clip_depth: usize,
    frame_depth: usize,
    override_blend_normal: bool,
    scissor: ScissorRect,
) {
    let Some(layer) = ctx.doc.layers.get(node.layer_index) else {
        return;
    };
    if !is_node_visible(layer, ctx.cel_overrides) || layer.meta.opacity <= 0.001 {
        return;
    }

    match layer.meta.layer_type {
        LayerType::Adjustment => {
            render_adjustment_layer(ctx, encoder, layer, inherited_opacity, dst, outer_clip, scissor);
        }
        LayerType::Folder => {
            render_folder_node(
                ctx,
                encoder,
                node,
                layer,
                inherited_opacity,
                dst,
                outer_clip,
                folder_depth,
                clip_depth,
                frame_depth,
                override_blend_normal,
                scissor,
            );
        }
        LayerType::FrameFolder => {
            render_frame_folder_node(
                ctx,
                encoder,
                node,
                layer,
                inherited_opacity,
                dst,
                outer_clip,
                folder_depth,
                clip_depth,
                frame_depth,
                override_blend_normal,
                scissor,
            );
        }
        _ => {
            let eff_opacity = (layer.meta.opacity * inherited_opacity).clamp(0.0, 1.0);
            let blend = if override_blend_normal {
                BlendMode::Normal
            } else {
                layer.meta.blend_mode
            };

            let styles = parse_layer_styles(layer.meta.styles.as_ref());
            let is_live = ctx.live_stroke_layer_id == Some(layer.meta.id.as_str());

            if styles.has_active() {
                render_styled_layer(
                    ctx,
                    encoder,
                    layer,
                    &styles,
                    eff_opacity,
                    blend,
                    dst,
                    outer_clip,
                    is_live,
                    scissor,
                );
            } else if is_live {
                // ActiveUnit already contains ActiveBase + LiveStroke merged with expression/tone/tint/mask/opacity!
                // Apply inherited_opacity if inside a pass-through folder.
                blit_surface_onto(
                    ctx,
                    encoder,
                    SurfaceId::ActiveUnit,
                    dst,
                    blend,
                    inherited_opacity.clamp(0.0, 1.0),
                    None,
                    outer_clip,
                    scissor,
                );
            } else {
                render_raster_layer_tiles(
                    ctx,
                    encoder,
                    layer,
                    dst,
                    blend,
                    eff_opacity,
                    None,
                    outer_clip,
                    scissor,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_folder_node(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    node: &LayerTreeNode,
    layer: &LayerNode,
    inherited_opacity: f32,
    dst: SurfaceId,
    outer_clip: Option<SurfaceId>,
    folder_depth: usize,
    clip_depth: usize,
    frame_depth: usize,
    override_blend_normal: bool,
    scissor: ScissorRect,
) {
    let has_mask = layer_has_active_mask(layer);
    let styles = parse_layer_styles(layer.meta.styles.as_ref());
    let is_pass_through = layer.meta.blend_mode == BlendMode::PassThrough
        && !has_mask
        && !styles.has_active()
        && !override_blend_normal;

    // Children in `node.children` are top-to-bottom; reverse to bottom-to-top for compositing
    let children_b2t: Vec<LayerTreeNode> = node.children.iter().rev().cloned().collect();
    let child_groups = group_tree_nodes_for_compositing(children_b2t, &ctx.doc.layers);

    if is_pass_through {
        let next_opacity = (inherited_opacity * layer.meta.opacity).clamp(0.0, 1.0);
        for grp in &child_groups {
            render_group(
                ctx,
                encoder,
                grp,
                next_opacity,
                dst,
                outer_clip,
                folder_depth,
                clip_depth,
                frame_depth,
                false,
                scissor,
            );
        }
        return;
    }

    // Isolated Folder: render children onto `Folder(folder_depth)`, then composite onto `dst`
    ctx.targets.ensure_folder_depth(ctx.device, folder_depth);
    let folder_surf = SurfaceId::Folder(folder_depth);
    clear_surface(ctx.pipelines, ctx.targets, encoder, folder_surf, scissor);

    for grp in &child_groups {
        render_group(
            ctx,
            encoder,
            grp,
            1.0,
            folder_surf,
            None,
            folder_depth + 1,
            clip_depth,
            frame_depth,
            false,
            scissor,
        );
    }

    let folder_blend = if override_blend_normal || layer.meta.blend_mode == BlendMode::PassThrough {
        BlendMode::Normal
    } else {
        layer.meta.blend_mode
    };
    let eff_opacity = (layer.meta.opacity * inherited_opacity).clamp(0.0, 1.0);
    let mask_id = if has_mask {
        Some(layer.meta.id.as_str())
    } else {
        None
    };

    if styles.has_active() {
        apply_styles_to_surface_and_blit(
            ctx,
            encoder,
            folder_surf,
            &styles,
            eff_opacity,
            folder_blend,
            dst,
            mask_id,
            outer_clip,
            scissor,
        );
    } else {
        blit_surface_onto(
            ctx,
            encoder,
            folder_surf,
            dst,
            folder_blend,
            eff_opacity,
            mask_id,
            outer_clip,
            scissor,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_frame_folder_node(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    node: &LayerTreeNode,
    layer: &LayerNode,
    inherited_opacity: f32,
    dst: SurfaceId,
    outer_clip: Option<SurfaceId>,
    folder_depth: usize,
    clip_depth: usize,
    frame_depth: usize,
    override_blend_normal: bool,
    scissor: ScissorRect,
) {
    let frames = layer.meta.comic_frames.as_deref().unwrap_or(&[]);
    let has_mask = layer_has_active_mask(layer);
    let styles = parse_layer_styles(layer.meta.styles.as_ref());
    let eff_opacity = (layer.meta.opacity * inherited_opacity).clamp(0.0, 1.0);
    let is_isolated = override_blend_normal
        || has_mask
        || styles.has_active()
        || (layer.meta.blend_mode != BlendMode::PassThrough && layer.meta.blend_mode != BlendMode::Normal)
        || eff_opacity < 0.999
        || outer_clip.is_some();

    let render_target = if is_isolated {
        ctx.targets.ensure_folder_depth(ctx.device, folder_depth);
        let f_surf = SurfaceId::Folder(folder_depth);
        clear_surface(ctx.pipelines, ctx.targets, encoder, f_surf, scissor);
        f_surf
    } else {
        dst
    };

    // 1. Build comic frame polygon clip mask if any frame has `clip_children == true`
    let mut clip_verts: Vec<FramePolyVertex> = Vec::new();
    for frame in frames {
        if frame.clip_children && frame.polygon.len() >= 3 {
            for pt in triangulate_polygon(&frame.polygon) {
                clip_verts.push(FramePolyVertex { doc_pos: pt });
            }
        }
    }

    let child_clip = if !clip_verts.is_empty() {
        ctx.targets.ensure_frame_depth(ctx.device, frame_depth);
        let mask_surf = SurfaceId::FrameMask(frame_depth);
        clear_surface(ctx.pipelines, ctx.targets, encoder, mask_surf, scissor);
        draw_frame_polygons(
            ctx,
            encoder,
            mask_surf,
            &clip_verts,
            [1.0, 1.0, 1.0, 1.0],
            scissor,
        );
        Some(mask_surf)
    } else {
        None
    };

    // 2. Optional comic panel background fills (behind children)
    for frame in frames {
        if frame.fill_background.unwrap_or(true) && frame.polygon.len() >= 3 {
            let fill_rgb = frame
                .fill_color
                .as_deref()
                .map(|hex| hex_to_rgb_f32(hex, [1.0, 1.0, 1.0]))
                .unwrap_or([1.0, 1.0, 1.0]);
            let verts: Vec<FramePolyVertex> = triangulate_polygon(&frame.polygon)
                .into_iter()
                .map(|doc_pos| FramePolyVertex { doc_pos })
                .collect();
            if !verts.is_empty() {
                draw_frame_polygons(
                    ctx,
                    encoder,
                    render_target,
                    &verts,
                    [fill_rgb[0], fill_rgb[1], fill_rgb[2], 1.0],
                    scissor,
                );
            }
        }
    }

    // 3. Render children bottom-to-top clipped to comic frame polygons
    let children_b2t: Vec<LayerTreeNode> = node.children.iter().rev().cloned().collect();
    let child_groups = group_tree_nodes_for_compositing(children_b2t, &ctx.doc.layers);
    for grp in &child_groups {
        render_group(
            ctx,
            encoder,
            grp,
            1.0,
            render_target,
            child_clip,
            folder_depth + usize::from(is_isolated),
            clip_depth,
            frame_depth + 1,
            false,
            scissor,
        );
    }

    // 4. Crisp mitered comic frame borders ON TOP of clipped children
    for frame in frames {
        if frame.border_width > 0.0 && frame.polygon.len() >= 3 {
            let stroke_rgb = frame
                .stroke_color
                .as_deref()
                .map(|hex| hex_to_rgb_f32(hex, [0.0, 0.0, 0.0]))
                .unwrap_or([0.0, 0.0, 0.0]);
            let verts: Vec<FramePolyVertex> =
                build_frame_border_triangles(&frame.polygon, frame.border_width, 4.0)
                    .into_iter()
                    .map(|doc_pos| FramePolyVertex { doc_pos })
                    .collect();
            if !verts.is_empty() {
                draw_frame_polygons(
                    ctx,
                    encoder,
                    render_target,
                    &verts,
                    [stroke_rgb[0], stroke_rgb[1], stroke_rgb[2], 1.0],
                    scissor,
                );
            }
        }
    }

    // 5. If isolated, composite `Folder(folder_depth)` onto `dst`
    if is_isolated {
        let blend = if override_blend_normal || layer.meta.blend_mode == BlendMode::PassThrough {
            BlendMode::Normal
        } else {
            layer.meta.blend_mode
        };
        let mask_id = if has_mask {
            Some(layer.meta.id.as_str())
        } else {
            None
        };
        if styles.has_active() {
            apply_styles_to_surface_and_blit(
                ctx,
                encoder,
                render_target,
                &styles,
                eff_opacity,
                blend,
                dst,
                mask_id,
                outer_clip,
                scissor,
            );
        } else {
            blit_surface_onto(
                ctx,
                encoder,
                render_target,
                dst,
                blend,
                eff_opacity,
                mask_id,
                outer_clip,
                scissor,
            );
        }
    }
}

fn draw_frame_polygons(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    dst: SurfaceId,
    verts: &[FramePolyVertex],
    color: [f32; 4],
    scissor: ScissorRect,
) {
    if verts.is_empty() || scissor.is_empty() {
        return;
    }
    let uniforms = FramePolyUniforms {
        viewport_size_phys: [ctx.view.viewport_w as f32, ctx.view.viewport_h as f32],
        doc_size: [ctx.view.dimensions.width as f32, ctx.view.dimensions.height as f32],
        pan_css: [ctx.view.camera.pan_x, ctx.view.camera.pan_y],
        zoom: ctx.view.camera.zoom,
        rotation_rad: ctx.view.rot_rad,
        flip: ctx.view.flip,
        dpr: ctx.view.dpr,
        _pad: 0.0,
        color,
    };
    let u_off = ctx.arenas.push_uniform(ctx.device, ctx.queue, encoder, &uniforms);
    let (v_start, v_end) = ctx.arenas.push_poly_vertices(ctx.device, ctx.queue, encoder, verts);

    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-frame-poly-bg"),
        layout: &ctx.pipelines.frame_poly_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &ctx.arenas.uniform_buf,
                offset: 0,
                size: NonZeroU64::new(std::mem::size_of::<FramePolyUniforms>() as u64),
            }),
        }],
    });

    let dst_surf = get_surface(ctx.targets, dst);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-frame-poly-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dst_surf.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&ctx.pipelines.frame_poly);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.set_vertex_buffer(0, ctx.arenas.poly_vert_buf.slice(v_start..v_end));
    pass.draw(0..verts.len() as u32, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn render_adjustment_layer(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    layer: &LayerNode,
    inherited_opacity: f32,
    dst: SurfaceId,
    outer_clip: Option<SurfaceId>,
    scissor: ScissorRect,
) {
    if scissor.is_empty() {
        return;
    }
    let Some(adj_val) = &layer.meta.adjustment_data else {
        return;
    };
    let Some(parsed) = parse_adjustment_data(adj_val) else {
        return;
    };

    // Snapshot backdrop strictly inside `scissor`!
    get_surface(ctx.targets, dst).copy_region_to(
        encoder,
        get_surface(ctx.targets, SurfaceId::BackdropScratch),
        scissor,
    );

    let (adj_mode, cb_shadows, cb_midtones, cb_highlights, preserve_lum) = match &parsed {
        ParsedAdjustment::ColorBalance {
            shadows,
            midtones,
            highlights,
            preserve_luminosity,
        } => (
            2u32,
            [shadows[0], shadows[1], shadows[2], 0.0],
            [midtones[0], midtones[1], midtones[2], 0.0],
            [highlights[0], highlights[1], highlights[2], 0.0],
            u32::from(*preserve_luminosity),
        ),
        ParsedAdjustment::GradientMap { .. } => (1u32, [0.0; 4], [0.0; 4], [0.0; 4], 0u32),
        _ => (0u32, [0.0; 4], [0.0; 4], [0.0; 4], 0u32),
    };

    let has_mask = layer_has_active_mask(layer);
    let mask_view = if has_mask {
        ctx.doc_mask_cache
            .get_cached_view(&layer.meta.id)
            .unwrap_or(&ctx.targets.dummy_white_r8_view)
    } else {
        &ctx.targets.dummy_white_r8_view
    };

    let lut_view = ctx
        .lut_cache
        .get_view(&layer.meta.id)
        .unwrap_or(&ctx.targets.dummy_lut_rgba8_view);

    let clip_view = outer_clip
        .map(|id| &get_surface(ctx.targets, id).view)
        .unwrap_or(&ctx.targets.dummy_white_rgba16f_view);

    let uniforms = AdjustmentUniforms {
        viewport_size_phys: [ctx.view.viewport_w as f32, ctx.view.viewport_h as f32],
        doc_size: [ctx.view.dimensions.width as f32, ctx.view.dimensions.height as f32],
        pan_css: [ctx.view.camera.pan_x, ctx.view.camera.pan_y],
        zoom: ctx.view.camera.zoom,
        rotation_rad: ctx.view.rot_rad,
        flip: ctx.view.flip,
        dpr: ctx.view.dpr,
        opacity: (layer.meta.opacity * inherited_opacity).clamp(0.0, 1.0),
        flags: [
            adj_mode,
            u32::from(has_mask),
            u32::from(outer_clip.is_some()),
            preserve_lum,
        ],
        cb_shadows,
        cb_midtones,
        cb_highlights,
    };
    let u_off = ctx.arenas.push_uniform(ctx.device, ctx.queue, encoder, &uniforms);

    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-adjustment-bg"),
        layout: &ctx.pipelines.adjustment_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &ctx.arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<AdjustmentUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&ctx.targets.backdrop_scratch.view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(lut_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(mask_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(clip_view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(&ctx.pipelines.linear_sampler),
            },
        ],
    });

    let dst_surf = get_surface(ctx.targets, dst);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-adjustment-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dst_surf.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&ctx.pipelines.adjustment);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.draw(0..3, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn render_styled_layer(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    layer: &LayerNode,
    styles: &ParsedLayerStyles,
    eff_opacity: f32,
    blend: BlendMode,
    dst: SurfaceId,
    outer_clip: Option<SurfaceId>,
    is_live: bool,
    scissor: ScissorRect,
) {
    if scissor.is_empty() {
        return;
    }

    let is_full = scissor.x == 0
        && scissor.y == 0
        && scissor.width >= ctx.view.viewport_w
        && scissor.height >= ctx.view.viewport_h;

    // Check LRU StyledLayerCache when full viewport & not actively streaming a live stroke
    if ctx.allow_style_cache && !is_live && is_full {
        let style_sig = compute_styled_layer_sig(layer, ctx.view);
        if let Some(cached) = ctx.styled_cache.get_hit(
            &layer.meta.id,
            style_sig,
            ctx.view.viewport_w,
            ctx.view.viewport_h,
        ) {
            let cached_view = &cached.view;
            blit_view_onto(
                ctx.device,
                ctx.queue,
                ctx.pipelines,
                ctx.arenas,
                ctx.targets,
                ctx.doc_mask_cache,
                encoder,
                cached_view,
                dst,
                blend,
                eff_opacity,
                None,
                outer_clip,
                ctx.view,
                scissor,
            );
            return;
        }

        // Cache miss -> render raw styled layer at opacity 1.0 into StyleSrc, run blurs + styles into cached slot!
        clear_surface(ctx.pipelines, ctx.targets, encoder, SurfaceId::StyleSrc, scissor);
        render_raster_layer_tiles(
            ctx,
            encoder,
            layer,
            SurfaceId::StyleSrc,
            BlendMode::Normal,
            1.0,
            None,
            None,
            scissor,
        );
        run_style_blurs(ctx, encoder, SurfaceId::StyleSrc, styles, scissor);

        let slot_surf = ctx.styled_cache.allocate_slot(
            ctx.device,
            &layer.meta.id,
            style_sig,
            ctx.view.viewport_w,
            ctx.view.viewport_h,
        );
        run_layer_styles_composite(
            ctx.device,
            ctx.queue,
            ctx.pipelines,
            ctx.arenas,
            ctx.targets,
            encoder,
            &ctx.targets.style_src.view,
            &slot_surf.view,
            styles,
            1.0,
            ctx.view,
            scissor,
        );
        blit_view_onto(
            ctx.device,
            ctx.queue,
            ctx.pipelines,
            ctx.arenas,
            ctx.targets,
            ctx.doc_mask_cache,
            encoder,
            &slot_surf.view,
            dst,
            blend,
            eff_opacity,
            None,
            outer_clip,
            ctx.view,
            scissor,
        );
        return;
    }

    // Live stroke or partial-scissor styled path (bypass LRU cache)
    let src_id = if is_live {
        SurfaceId::ActiveUnit
    } else {
        clear_surface(ctx.pipelines, ctx.targets, encoder, SurfaceId::StyleSrc, scissor);
        render_raster_layer_tiles(
            ctx,
            encoder,
            layer,
            SurfaceId::StyleSrc,
            BlendMode::Normal,
            1.0,
            None,
            None,
            scissor,
        );
        SurfaceId::StyleSrc
    };
    let final_opacity = if is_live {
        // ActiveUnit already has layer.meta.opacity applied
        (eff_opacity / layer.meta.opacity.max(0.001)).clamp(0.0, 1.0)
    } else {
        eff_opacity
    };
    apply_styles_to_surface_and_blit(
        ctx,
        encoder,
        src_id,
        styles,
        final_opacity,
        blend,
        dst,
        None,
        outer_clip,
        scissor,
    );
}

#[allow(clippy::too_many_arguments)]
fn apply_styles_to_surface_and_blit(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    src: SurfaceId,
    styles: &ParsedLayerStyles,
    eff_opacity: f32,
    blend: BlendMode,
    dst: SurfaceId,
    mask_layer_id: Option<&str>,
    outer_clip: Option<SurfaceId>,
    scissor: ScissorRect,
) {
    run_style_blurs(ctx, encoder, src, styles, scissor);
    // Write styled result into StyleBlurTmp (safe: blur passes already finished into Shadow/Glow!)
    run_layer_styles_composite(
        ctx.device,
        ctx.queue,
        ctx.pipelines,
        ctx.arenas,
        ctx.targets,
        encoder,
        &get_surface(ctx.targets, src).view,
        &ctx.targets.style_blur_tmp.view,
        styles,
        1.0,
        ctx.view,
        scissor,
    );
    blit_surface_onto(
        ctx,
        encoder,
        SurfaceId::StyleBlurTmp,
        dst,
        blend,
        eff_opacity,
        mask_layer_id,
        outer_clip,
        scissor,
    );
}

fn run_style_blurs(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    src: SurfaceId,
    styles: &ParsedLayerStyles,
    scissor: ScissorRect,
) {
    let scale = ctx.view.camera.zoom * ctx.view.dpr;
    if let Some(sh) = styles.drop_shadow {
        if sh.enabled && sh.opacity > 0.001 && sh.blur > 0.25 {
            let rad_px = (sh.blur * scale).min(128.0);
            run_separable_blur_pass(
                ctx.device,
                ctx.queue,
                ctx.pipelines,
                ctx.arenas,
                ctx.targets,
                encoder,
                src,
                SurfaceId::StyleBlurTmp,
                [1.0, 0.0],
                rad_px,
                ctx.view,
                scissor,
            );
            run_separable_blur_pass(
                ctx.device,
                ctx.queue,
                ctx.pipelines,
                ctx.arenas,
                ctx.targets,
                encoder,
                SurfaceId::StyleBlurTmp,
                SurfaceId::StyleShadowBlur,
                [0.0, 1.0],
                rad_px,
                ctx.view,
                scissor,
            );
        }
    }
    if let Some(gl) = styles.outer_glow {
        if gl.enabled && gl.opacity > 0.001 && gl.blur > 0.0 {
            let rad_px = (gl.blur * scale).min(128.0);
            run_separable_blur_pass(
                ctx.device,
                ctx.queue,
                ctx.pipelines,
                ctx.arenas,
                ctx.targets,
                encoder,
                src,
                SurfaceId::StyleBlurTmp,
                [1.0, 0.0],
                rad_px,
                ctx.view,
                scissor,
            );
            run_separable_blur_pass(
                ctx.device,
                ctx.queue,
                ctx.pipelines,
                ctx.arenas,
                ctx.targets,
                encoder,
                SurfaceId::StyleBlurTmp,
                SurfaceId::StyleGlowBlur,
                [0.0, 1.0],
                rad_px,
                ctx.view,
                scissor,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_separable_blur_pass(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    encoder: &mut wgpu::CommandEncoder,
    src: SurfaceId,
    dst: SurfaceId,
    direction: [f32; 2],
    radius_px: f32,
    view: &FrameRenderView,
    scissor: ScissorRect,
) {
    let uniforms = BlurUniforms {
        viewport_size_phys: [view.viewport_w as f32, view.viewport_h as f32],
        direction,
        radius_px,
        _pad: [0.0; 3],
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-blur-bg"),
        layout: &pipelines.blur_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<BlurUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&get_surface(targets, src).view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&pipelines.linear_sampler),
            },
        ],
    });

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-blur-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &get_surface(targets, dst).view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&pipelines.separable_blur);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.draw(0..3, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn run_layer_styles_composite(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    encoder: &mut wgpu::CommandEncoder,
    layer_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    styles: &ParsedLayerStyles,
    layer_opacity: f32,
    view: &FrameRenderView,
    scissor: ScissorRect,
) {
    let scale = view.camera.zoom * view.dpr;
    let stroke_active = styles
        .stroke
        .filter(|s| s.enabled && s.size > 0.0 && s.opacity > 0.001);
    let glow_active = styles
        .outer_glow
        .filter(|g| g.enabled && g.blur > 0.0 && g.opacity > 0.001);
    let shadow_active = styles
        .drop_shadow
        .filter(|s| s.enabled && s.opacity > 0.001);

    // Transform shadow document-space offset through camera flip & rotation into screen-phys pixels
    let shadow_offset_px = if let Some(sh) = shadow_active {
        let fx = sh.offset_x * view.flip[0];
        let fy = sh.offset_y * view.flip[1];
        let cos_r = view.rot_rad.cos();
        let sin_r = view.rot_rad.sin();
        [
            (fx * cos_r - fy * sin_r) * scale,
            (fx * sin_r + fy * cos_r) * scale,
        ]
    } else {
        [0.0, 0.0]
    };

    let shadow_blur_px = shadow_active.map(|s| (s.blur * scale).min(128.0)).unwrap_or(0.0);
    let glow_blur_px = glow_active.map(|g| (g.blur * scale).min(128.0)).unwrap_or(0.0);

    let uniforms = LayerStylesUniforms {
        viewport_size_phys: [view.viewport_w as f32, view.viewport_h as f32],
        shadow_offset_px,
        params0: [
            layer_opacity,
            stroke_active.map(|s| s.size * scale).unwrap_or(0.0),
            glow_blur_px,
            glow_active.map(|g| g.spread).unwrap_or(0.0),
        ],
        params1: [
            shadow_blur_px,
            shadow_active.map(|s| s.spread).unwrap_or(0.0),
            0.0,
            0.0,
        ],
        flags: [
            u32::from(stroke_active.is_some()),
            stroke_active.map(|s| s.position as u32).unwrap_or(0),
            u32::from(glow_active.is_some()),
            u32::from(shadow_active.is_some()),
        ],
        stroke_color: stroke_active
            .map(|s| [s.color[0], s.color[1], s.color[2], s.opacity])
            .unwrap_or([0.0; 4]),
        glow_color: glow_active
            .map(|g| [g.color[0], g.color[1], g.color[2], g.opacity])
            .unwrap_or([0.0; 4]),
        shadow_color: shadow_active
            .map(|s| [s.color[0], s.color[1], s.color[2], s.opacity])
            .unwrap_or([0.0; 4]),
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);

    let shadow_tex_view = if shadow_active.is_some() && shadow_blur_px > 0.25 {
        &targets.style_shadow_blur.view
    } else {
        layer_view
    };
    let glow_tex_view = if glow_active.is_some() {
        &targets.style_glow_blur.view
    } else {
        &targets.dummy_transparent_rgba16f_view
    };

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-styles-bg"),
        layout: &pipelines.layer_styles_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<LayerStylesUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(layer_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(shadow_tex_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(glow_tex_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&pipelines.linear_sampler),
            },
        ],
    });

    // Clear target region first since LAYER_STYLES_COMPOSITE_WGSL discards transparent pixels
    let is_full = scissor.x == 0
        && scissor.y == 0
        && scissor.width >= view.viewport_w
        && scissor.height >= view.viewport_h;
    let load_op = if is_full {
        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
    } else {
        wgpu::LoadOp::Load
    };

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-styles-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: load_op,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    if !is_full {
        pass.set_pipeline(&pipelines.clear_rect);
        pass.draw(0..3, 0..1);
    }
    pass.set_pipeline(&pipelines.layer_styles);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.draw(0..3, 0..1);
}

fn compute_styled_layer_sig(layer: &LayerNode, view: &FrameRenderView) -> u64 {
    let mut h = Fnv1a64::new();
    layer.meta.id.hash(&mut h);
    layer.grid.layer_version.hash(&mut h);
    view.camera_sig.hash(&mut h);
    h.write_bool(layer_has_active_mask(layer));
    layer.meta.mask_version.unwrap_or(0).hash(&mut h);
    layer.grid.mask_default_value.hash(&mut h);
    layer.grid.mask_tiles.len().hash(&mut h);
    h.write_json_opt(layer.meta.styles.as_ref());
    h.write_bool(layer.meta.tone_enabled.unwrap_or(false));
    h.write_f32(layer.meta.tone_frequency.unwrap_or(60.0));
    h.write_f32(layer.meta.tone_angle.unwrap_or(45.0));
    h.write_f32(layer.meta.tone_density.unwrap_or(40.0));
    h.write_bool(layer.meta.layer_color_enabled.unwrap_or(false));
    layer.meta.layer_color.hash(&mut h);
    layer.meta.layer_sub_color.hash(&mut h);
    layer.meta.expression_color.map(|e| e as u8).unwrap_or(0).hash(&mut h);
    layer.meta.mono_threshold.unwrap_or(128).hash(&mut h);
    h.finish()
}

// ============================================================================
// Instanced Tile Rendering (Raster / Vector / Frame / Text / Balloon Layers)
// ============================================================================

/// Renders a layer's RAW tiles into `ActiveBase` with NO expression/tone/tint/mask/opacity
/// so `LIVE_STROKE_MERGE_WGSL` can combine raw base + live stroke BEFORE applying layer effects.
fn render_layer_raw_tiles(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    layer: &LayerNode,
    dst: SurfaceId,
    scissor: ScissorRect,
) {
    let instances = collect_visible_tile_instances(ctx.doc, layer, ctx.tile_pool, ctx.view, false);
    if instances.is_empty() || scissor.is_empty() {
        return;
    }

    let use_nearest = u32::from(ctx.view.force_nearest || ctx.view.camera.zoom >= 4.0);
    let uniforms = LayerTileUniforms {
        viewport_size_phys: [ctx.view.viewport_w as f32, ctx.view.viewport_h as f32],
        doc_size: [ctx.view.dimensions.width as f32, ctx.view.dimensions.height as f32],
        pan_css: [ctx.view.camera.pan_x, ctx.view.camera.pan_y],
        zoom: ctx.view.camera.zoom,
        rotation_rad: ctx.view.rot_rad,
        flip: ctx.view.flip,
        dpr: ctx.view.dpr,
        layer_opacity: 1.0,
        flags0: [0, 0, 0, 0],
        expr_flags: [0, 1, 1, 0],
        tone_flags: [0, 0, 1, use_nearest],
        tone_params: [60.0, 0.0, ctx.view.dimensions.dpi.max(72) as f32, 0.4],
        layer_color_and_mono: [0.0, 0.0, 0.0, 0.5],
        layer_sub_color: [1.0, 1.0, 1.0, 0.0],
    };

    draw_layer_tile_instances(
        ctx.device,
        ctx.queue,
        ctx.pipelines,
        ctx.arenas,
        ctx.targets,
        ctx.tile_pool,
        encoder,
        &uniforms,
        &instances,
        dst,
        &ctx.targets.dummy_transparent_rgba16f_view,
        &ctx.targets.dummy_white_rgba16f_view,
        &ctx.targets.dummy_white_r8_view,
        scissor,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_raster_layer_tiles(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    layer: &LayerNode,
    dst: SurfaceId,
    blend: BlendMode,
    eff_opacity: f32,
    tint_override: Option<([f32; 3], [f32; 3])>,
    outer_clip: Option<SurfaceId>,
    scissor: ScissorRect,
) {
    if eff_opacity <= 0.001 || scissor.is_empty() || layer.grid.tiles.is_empty() {
        return;
    }

    // Phase 5 Persistent Impasto Relief Lighting Pass (runs ONLY on layers with R16F height tiles!)
    let impasto_light = if tint_override.is_none() && !layer.grid.impasto_tiles.is_empty() {
        let cfg = layer.meta.impasto_light.unwrap_or_default();
        if cfg.enabled && cfg.depth > 0.001 && cfg.relief_contrast > 0.001 {
            Some(cfg)
        } else {
            None
        }
    } else {
        None
    };

    if let Some(imp_light) = impasto_light {
        ctx.targets.ensure_impasto_surfaces(ctx.device);
        clear_surface(
            ctx.pipelines,
            ctx.targets,
            encoder,
            SurfaceId::ImpastoColorScratch,
            scissor,
        );
        render_raster_layer_tiles_direct(
            ctx,
            encoder,
            layer,
            SurfaceId::ImpastoColorScratch,
            BlendMode::Normal,
            1.0,
            None,
            None,
            scissor,
        );
        project_impasto_height_tiles(
            ctx.device,
            ctx.queue,
            ctx.pipelines,
            ctx.arenas,
            ctx.targets,
            ctx.tile_pool,
            encoder,
            ctx.doc,
            layer,
            None,
            ctx.view,
        );
        run_impasto_lighting_pass(
            ctx.device,
            ctx.queue,
            ctx.pipelines,
            ctx.arenas,
            ctx.targets,
            encoder,
            SurfaceId::ImpastoColorScratch,
            SurfaceId::ImpastoLitScratch,
            imp_light,
            ctx.view,
            scissor,
        );
        blit_surface_onto(
            ctx,
            encoder,
            SurfaceId::ImpastoLitScratch,
            dst,
            blend,
            eff_opacity,
            None,
            outer_clip,
            scissor,
        );
        return;
    }

    render_raster_layer_tiles_direct(
        ctx,
        encoder,
        layer,
        dst,
        blend,
        eff_opacity,
        tint_override,
        outer_clip,
        scissor,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_raster_layer_tiles_direct(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    layer: &LayerNode,
    dst: SurfaceId,
    blend: BlendMode,
    eff_opacity: f32,
    tint_override: Option<([f32; 3], [f32; 3])>,
    outer_clip: Option<SurfaceId>,
    scissor: ScissorRect,
) {
    if eff_opacity <= 0.001 || scissor.is_empty() || layer.grid.tiles.is_empty() {
        return;
    }

    let has_mask = layer_has_active_mask(layer);
    let use_sparse_mask = has_mask && ctx.view.lod == 0;
    let mask_mode = if !has_mask {
        0u32
    } else if use_sparse_mask {
        1u32
    } else {
        2u32
    };

    let liquify_override = ctx
        .liquify_engine
        .and_then(|liq| liq.layer_override(&layer.meta.id));

    let instances =
        collect_visible_tile_instances(ctx.doc, layer, ctx.tile_pool, ctx.view, use_sparse_mask);
    if instances.is_empty() && liquify_override.is_none() {
        return;
    }

    let needs_backdrop = blend_mode_needs_backdrop(blend);
    if needs_backdrop {
        get_surface(ctx.targets, dst).copy_region_to(
            encoder,
            get_surface(ctx.targets, SurfaceId::BackdropScratch),
            scissor,
        );
    }

    let (expr_mode, mono_thresh, mono_black, mono_white) =
        resolve_expression_params(layer, ctx.view.color_mode);
    let (tint_enabled, main_rgb, sub_rgb) = if let Some((m, s)) = tint_override {
        (true, m, s)
    } else if layer.meta.layer_color_enabled.unwrap_or(false) {
        (
            true,
            layer
                .meta
                .layer_color
                .as_deref()
                .map(|hex| hex_to_rgb_f32(hex, [0.29, 0.56, 0.89]))
                .unwrap_or([0.29, 0.56, 0.89]),
            layer
                .meta
                .layer_sub_color
                .as_deref()
                .map(|hex| hex_to_rgb_f32(hex, [1.0, 1.0, 1.0]))
                .unwrap_or([1.0, 1.0, 1.0]),
        )
    } else {
        (false, [0.0; 3], [1.0; 3])
    };

    let tone_enabled = layer.meta.tone_enabled.unwrap_or(false);
    let tone_shape = match layer.meta.tone_dot_shape.unwrap_or(ToneDotShape::Circle) {
        ToneDotShape::Circle => 0u32,
        ToneDotShape::Euclidean => 1u32,
        ToneDotShape::Line => 2u32,
        ToneDotShape::Diamond => 3u32,
    };
    let tone_density_type = match layer.meta.tone_density_type.unwrap_or(ToneDensityType::Image) {
        ToneDensityType::Specified => 0u32,
        ToneDensityType::Image => 1u32,
    };
    let use_nearest = u32::from(
        ctx.view.force_nearest
            || ctx.view.camera.zoom >= 4.0
            || expr_mode == 2
            || tone_enabled,
    );

    let uniforms = LayerTileUniforms {
        viewport_size_phys: [ctx.view.viewport_w as f32, ctx.view.viewport_h as f32],
        doc_size: [ctx.view.dimensions.width as f32, ctx.view.dimensions.height as f32],
        pan_css: [ctx.view.camera.pan_x, ctx.view.camera.pan_y],
        zoom: ctx.view.camera.zoom,
        rotation_rad: ctx.view.rot_rad,
        flip: ctx.view.flip,
        dpr: ctx.view.dpr,
        layer_opacity: eff_opacity,
        flags0: [
            blend_mode_to_code(blend),
            u32::from(needs_backdrop),
            u32::from(outer_clip.is_some()),
            mask_mode,
        ],
        expr_flags: [
            expr_mode,
            u32::from(mono_black),
            u32::from(mono_white),
            u32::from(tint_enabled),
        ],
        tone_flags: [
            u32::from(tone_enabled),
            tone_shape,
            tone_density_type,
            use_nearest,
        ],
        tone_params: [
            layer.meta.tone_frequency.unwrap_or(60.0).max(1.0),
            layer.meta.tone_angle.unwrap_or(45.0).to_radians(),
            ctx.view.dimensions.dpi.max(72) as f32,
            (layer.meta.tone_density.unwrap_or(40.0) / 100.0).clamp(0.0, 1.0),
        ],
        layer_color_and_mono: [main_rgb[0], main_rgb[1], main_rgb[2], mono_thresh],
        layer_sub_color: [sub_rgb[0], sub_rgb[1], sub_rgb[2], 0.0],
    };

    let backdrop_view = if needs_backdrop {
        &ctx.targets.backdrop_scratch.view
    } else {
        &ctx.targets.dummy_transparent_rgba16f_view
    };
    let clip_view = outer_clip
        .map(|id| &get_surface(ctx.targets, id).view)
        .unwrap_or(&ctx.targets.dummy_white_rgba16f_view);
    let doc_mask_view = if mask_mode == 2 {
        ctx.doc_mask_cache
            .get_cached_view(&layer.meta.id)
            .unwrap_or(&ctx.targets.dummy_white_r8_view)
    } else {
        &ctx.targets.dummy_white_r8_view
    };

    if let Some((warped_view, warped_map)) = liquify_override {
        // Draw untouched base tiles from GpuTilePool (excluding tiles overridden by live Liquify)
        let base_instances: Vec<TileInstanceGpu> = instances
            .into_iter()
            .filter(|inst| {
                let tx = (inst.tile_origin_doc[0] / TILE_SIZE as f32).round() as i32;
                let ty = (inst.tile_origin_doc[1] / TILE_SIZE as f32).round() as i32;
                !warped_map.contains_key(&TileCoord::new(tx, ty))
            })
            .collect();
        if !base_instances.is_empty() {
            draw_layer_tile_instances_with_atlas(
                ctx.device,
                ctx.queue,
                ctx.pipelines,
                ctx.arenas,
                ctx.targets,
                ctx.tile_pool.atlas_view(),
                ctx.tile_pool.mask_atlas_view(),
                encoder,
                &uniforms,
                &base_instances,
                dst,
                backdrop_view,
                clip_view,
                doc_mask_view,
                scissor,
            );
        }

        // Draw live warped RG16F-displaced tiles directly in-stack with full blend modes/masks/clipping!
        let mask_default = layer.grid.mask_default_value as f32 / 255.0;
        let warped_instances: Vec<TileInstanceGpu> = warped_map
            .iter()
            .map(|(&coord, &slot)| {
                let mask_slice = if use_sparse_mask {
                    ctx.tile_pool
                        .get_mask_slot(&GpuTileKey {
                            doc_id: ctx.doc.id.clone(),
                            layer_id: layer.meta.id.clone(),
                            lod: 0,
                            coord,
                        })
                        .map(|s| s as i32)
                        .unwrap_or(-1)
                } else {
                    -1
                };
                TileInstanceGpu {
                    tile_origin_doc: [
                        (coord.tx * TILE_SIZE as i32) as f32,
                        (coord.ty * TILE_SIZE as i32) as f32,
                    ],
                    tile_size_doc: [TILE_SIZE as f32, TILE_SIZE as f32],
                    atlas_slice: slot as i32,
                    mask_slice,
                    mask_default,
                    _pad: 0.0,
                }
            })
            .collect();
        if !warped_instances.is_empty() {
            draw_layer_tile_instances_with_atlas(
                ctx.device,
                ctx.queue,
                ctx.pipelines,
                ctx.arenas,
                ctx.targets,
                warped_view,
                ctx.tile_pool.mask_atlas_view(),
                encoder,
                &uniforms,
                &warped_instances,
                dst,
                backdrop_view,
                clip_view,
                doc_mask_view,
                scissor,
            );
        }
        return;
    }

    draw_layer_tile_instances(
        ctx.device,
        ctx.queue,
        ctx.pipelines,
        ctx.arenas,
        ctx.targets,
        ctx.tile_pool,
        encoder,
        &uniforms,
        &instances,
        dst,
        backdrop_view,
        clip_view,
        doc_mask_view,
        scissor,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_layer_tile_instances(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    tile_pool: &GpuTilePool,
    encoder: &mut wgpu::CommandEncoder,
    uniforms: &LayerTileUniforms,
    instances: &[TileInstanceGpu],
    dst: SurfaceId,
    backdrop_view: &wgpu::TextureView,
    clip_view: &wgpu::TextureView,
    doc_mask_view: &wgpu::TextureView,
    scissor: ScissorRect,
) {
    draw_layer_tile_instances_with_atlas(
        device,
        queue,
        pipelines,
        arenas,
        targets,
        tile_pool.atlas_view(),
        tile_pool.mask_atlas_view(),
        encoder,
        uniforms,
        instances,
        dst,
        backdrop_view,
        clip_view,
        doc_mask_view,
        scissor,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_layer_tile_instances_with_atlas(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    atlas_view: &wgpu::TextureView,
    mask_atlas_view: &wgpu::TextureView,
    encoder: &mut wgpu::CommandEncoder,
    uniforms: &LayerTileUniforms,
    instances: &[TileInstanceGpu],
    dst: SurfaceId,
    backdrop_view: &wgpu::TextureView,
    clip_view: &wgpu::TextureView,
    doc_mask_view: &wgpu::TextureView,
    scissor: ScissorRect,
) {
    let u_off = arenas.push_uniform(device, queue, encoder, uniforms);
    let (i_start, i_end) = arenas.push_tile_instances(device, queue, encoder, instances);

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-layer-tile-bg"),
        layout: &pipelines.layer_tile_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<LayerTileUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(atlas_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(mask_atlas_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(backdrop_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(clip_view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(doc_mask_view),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Sampler(&pipelines.linear_sampler),
            },
        ],
    });

    let dst_surf = get_surface(targets, dst);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-layer-tile-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dst_surf.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&pipelines.layer_tile_blend);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.set_vertex_buffer(0, arenas.tile_inst_buf.slice(i_start..i_end));
    pass.draw(0..6, 0..instances.len() as u32);
}

fn collect_visible_tile_instances(
    doc: &Document,
    layer: &LayerNode,
    tile_pool: &mut GpuTilePool,
    view: &FrameRenderView,
    use_sparse_mask: bool,
) -> Vec<TileInstanceGpu> {
    if layer.grid.tiles.is_empty() || view.frustum.is_empty() {
        return Vec::new();
    }

    let scale = 1i32 << view.lod;
    let span = TILE_SIZE as i32 * scale;
    let min_tx = view.frustum.min_x.div_euclid(span);
    let max_tx = (view.frustum.max_x - 1).div_euclid(span);
    let min_ty = view.frustum.min_y.div_euclid(span);
    let max_ty = (view.frustum.max_y - 1).div_euclid(span);

    let mut instances = Vec::new();

    if view.lod == 0 {
        let mask_default = layer.grid.mask_default_value as f32 / 255.0;
        for &coord in layer.grid.tiles.keys() {
            if coord.tx < min_tx || coord.tx > max_tx || coord.ty < min_ty || coord.ty > max_ty {
                continue;
            }
            let key = GpuTileKey {
                doc_id: doc.id.clone(),
                layer_id: layer.meta.id.clone(),
                lod: 0,
                coord,
            };
            let Some(atlas_slice) = tile_pool.get_slot(&key) else {
                continue;
            };
            let mask_slice = if use_sparse_mask {
                let mkey = GpuTileKey {
                    doc_id: doc.id.clone(),
                    layer_id: layer.meta.id.clone(),
                    lod: 0,
                    coord,
                };
                match tile_pool.get_mask_slot(&mkey) {
                    Some(ms) => ms as i32,
                    None => {
                        if mask_default <= 0.001 {
                            // Completely hidden by hide-all mask default with no reveal mask tile
                            continue;
                        }
                        -1
                    }
                }
            } else {
                -1
            };

            instances.push(TileInstanceGpu {
                tile_origin_doc: [(coord.tx * span) as f32, (coord.ty * span) as f32],
                tile_size_doc: [span as f32, span as f32],
                atlas_slice: atlas_slice as i32,
                mask_slice,
                mask_default,
                _pad: 0.0,
            });
        }
    } else {
        let mut parent_coords: HashSet<TileCoord> = HashSet::new();
        for &coord in layer.grid.tiles.keys() {
            let ptx = coord.tx.div_euclid(scale);
            let pty = coord.ty.div_euclid(scale);
            if ptx >= min_tx && ptx <= max_tx && pty >= min_ty && pty <= max_ty {
                parent_coords.insert(TileCoord::new(ptx, pty));
            }
        }
        for pcoord in parent_coords {
            let key = GpuTileKey {
                doc_id: doc.id.clone(),
                layer_id: layer.meta.id.clone(),
                lod: view.lod,
                coord: pcoord,
            };
            let Some(atlas_slice) = tile_pool.get_slot(&key) else {
                continue;
            };
            instances.push(TileInstanceGpu {
                tile_origin_doc: [(pcoord.tx * span) as f32, (pcoord.ty * span) as f32],
                tile_size_doc: [span as f32, span as f32],
                atlas_slice: atlas_slice as i32,
                mask_slice: -1,
                mask_default: 1.0,
                _pad: 0.0,
            });
        }
    }

    instances
}

fn resolve_expression_params(layer: &LayerNode, doc_color_mode: CanvasColorMode) -> (u32, f32, bool, bool) {
    let expr = layer.meta.expression_color.unwrap_or(match doc_color_mode {
        CanvasColorMode::Monochrome => ExpressionColor::Monochrome,
        CanvasColorMode::Grayscale => ExpressionColor::Gray,
        CanvasColorMode::Color => ExpressionColor::Color,
    });
    let mode = match expr {
        ExpressionColor::Color => 0u32,
        ExpressionColor::Gray => 1u32,
        ExpressionColor::Monochrome => 2u32,
    };
    let thresh = layer.meta.mono_threshold.unwrap_or(128) as f32 / 255.0;
    let black = layer.meta.mono_express_black.unwrap_or(true);
    let white = layer.meta.mono_express_white.unwrap_or(true);
    (mode, thresh, black, white)
}

// ============================================================================
// Fullscreen Surface Blit (Folders, Stack Caches, Styled Layers, Live Unit)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn blit_surface_onto(
    ctx: &mut PassCtx<'_>,
    encoder: &mut wgpu::CommandEncoder,
    src: SurfaceId,
    dst: SurfaceId,
    blend: BlendMode,
    opacity: f32,
    mask_layer_id: Option<&str>,
    outer_clip: Option<SurfaceId>,
    scissor: ScissorRect,
) {
    if opacity <= 0.001 || scissor.is_empty() {
        return;
    }
    let needs_backdrop = blend_mode_needs_backdrop(blend);
    if needs_backdrop {
        get_surface(ctx.targets, dst).copy_region_to(
            encoder,
            get_surface(ctx.targets, SurfaceId::BackdropScratch),
            scissor,
        );
    }
    let src_view = &get_surface(ctx.targets, src).view;
    blit_view_onto_inner(
        ctx.device,
        ctx.queue,
        ctx.pipelines,
        ctx.arenas,
        ctx.targets,
        ctx.doc_mask_cache,
        encoder,
        src_view,
        dst,
        blend,
        needs_backdrop,
        opacity,
        mask_layer_id,
        outer_clip,
        ctx.view,
        scissor,
    );
}

#[allow(clippy::too_many_arguments)]
fn blit_view_onto(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    doc_mask_cache: &DocMaskCache,
    encoder: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    dst: SurfaceId,
    blend: BlendMode,
    opacity: f32,
    mask_layer_id: Option<&str>,
    outer_clip: Option<SurfaceId>,
    view: &FrameRenderView,
    scissor: ScissorRect,
) {
    if opacity <= 0.001 || scissor.is_empty() {
        return;
    }
    let needs_backdrop = blend_mode_needs_backdrop(blend);
    if needs_backdrop {
        get_surface(targets, dst).copy_region_to(
            encoder,
            get_surface(targets, SurfaceId::BackdropScratch),
            scissor,
        );
    }
    blit_view_onto_inner(
        device,
        queue,
        pipelines,
        arenas,
        targets,
        doc_mask_cache,
        encoder,
        src_view,
        dst,
        blend,
        needs_backdrop,
        opacity,
        mask_layer_id,
        outer_clip,
        view,
        scissor,
    );
}

#[allow(clippy::too_many_arguments)]
fn blit_view_onto_inner(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    doc_mask_cache: &DocMaskCache,
    encoder: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    dst: SurfaceId,
    blend: BlendMode,
    needs_backdrop: bool,
    opacity: f32,
    mask_layer_id: Option<&str>,
    outer_clip: Option<SurfaceId>,
    view: &FrameRenderView,
    scissor: ScissorRect,
) {
    let has_mask = mask_layer_id.is_some();
    let doc_mask_view = mask_layer_id
        .and_then(|id| doc_mask_cache.get_cached_view(id))
        .unwrap_or(&targets.dummy_white_r8_view);
    let backdrop_view = if needs_backdrop {
        &targets.backdrop_scratch.view
    } else {
        &targets.dummy_transparent_rgba16f_view
    };
    let clip_view = outer_clip
        .map(|id| &get_surface(targets, id).view)
        .unwrap_or(&targets.dummy_white_rgba16f_view);

    let uniforms = BlitUniforms {
        viewport_size_phys: [view.viewport_w as f32, view.viewport_h as f32],
        doc_size: [view.dimensions.width as f32, view.dimensions.height as f32],
        pan_css: [view.camera.pan_x, view.camera.pan_y],
        zoom: view.camera.zoom,
        rotation_rad: view.rot_rad,
        flip: view.flip,
        dpr: view.dpr,
        opacity: opacity.clamp(0.0, 1.0),
        flags: [
            blend_mode_to_code(blend),
            u32::from(needs_backdrop),
            u32::from(has_mask),
            u32::from(outer_clip.is_some()),
        ],
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-blit-bg"),
        layout: &pipelines.blit_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<BlitUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(backdrop_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(clip_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(doc_mask_view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(&pipelines.linear_sampler),
            },
        ],
    });

    let dst_surf = get_surface(targets, dst);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-blit-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dst_surf.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&pipelines.blit_blend);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.draw(0..3, 0..1);
}

// ============================================================================
// Live Stroke Dab Stamping & In-Stack Merge (Dirty-Rect Scissored)
// ============================================================================

fn dabs_dirty_scissor(
    dabs: &[DabInstance],
    view: &FrameRenderView,
    pad_px: i32,
) -> Option<ScissorRect> {
    if dabs.is_empty() {
        return None;
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for d in dabs {
        let r = d.radius_doc.max(0.5) + 3.0;
        min_x = min_x.min(d.center_doc[0] - r);
        min_y = min_y.min(d.center_doc[1] - r);
        max_x = max_x.max(d.center_doc[0] + r);
        max_y = max_y.max(d.center_doc[1] + r);
    }
    let bounds = DocBounds {
        min_x: (min_x.floor() as i32).clamp(0, view.dimensions.width as i32),
        min_y: (min_y.floor() as i32).clamp(0, view.dimensions.height as i32),
        max_x: (max_x.ceil() as i32).clamp(0, view.dimensions.width as i32),
        max_y: (max_y.ceil() as i32).clamp(0, view.dimensions.height as i32),
    };
    doc_bounds_to_scissor(
        bounds,
        &view.camera,
        view.dimensions.width,
        view.dimensions.height,
        view.viewport_w,
        view.viewport_h,
        view.dpr,
        pad_px,
    )
}

#[derive(Debug, Clone, Copy)]
struct LiveMergeParams {
    combine_mode: u32,
    is_eraser: bool,
    is_bg_eraser: bool,
    brush_opacity: f32,
    bg_color: [f32; 3],
}

fn gpu_dabs_dirty_scissor(
    dabs: &[GpuBrushDab],
    view: &FrameRenderView,
    pad_phys_px: i32,
) -> Option<ScissorRect> {
    if dabs.is_empty() {
        return None;
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for d in dabs {
        let (x0, y0, x1, y1) = d.doc_bounds();
        min_x = min_x.min(x0);
        min_y = min_y.min(y0);
        max_x = max_x.max(x1);
        max_y = max_y.max(y1);
    }
    if !min_x.is_finite() || !min_y.is_finite() {
        return None;
    }
    doc_bounds_to_scissor(
        DocBounds {
            min_x: min_x.floor() as i32,
            min_y: min_y.floor() as i32,
            max_x: max_x.ceil() as i32,
            max_y: max_y.ceil() as i32,
        },
        &view.camera,
        view.dimensions.width,
        view.dimensions.height,
        view.viewport_w,
        view.viewport_h,
        view.dpr,
        pad_phys_px,
    )
}

#[allow(clippy::too_many_arguments)]
fn project_sparse_stroke_tiles_into_surface(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    encoder: &mut wgpu::CommandEncoder,
    stroke_atlas_view: &wgpu::TextureView,
    tile_slots: &HashMap<TileCoord, u32>,
    premultiply_straight: bool,
    view: &FrameRenderView,
    scissor: ScissorRect,
) {
    if tile_slots.is_empty() || scissor.is_empty() {
        return;
    }
    let min_tx = view.frustum.min_x.div_euclid(TILE_SIZE as i32) - 1;
    let min_ty = view.frustum.min_y.div_euclid(TILE_SIZE as i32) - 1;
    let max_tx = view.frustum.max_x.div_euclid(TILE_SIZE as i32) + 1;
    let max_ty = view.frustum.max_y.div_euclid(TILE_SIZE as i32) + 1;

    let mut insts: Vec<SparseTileInst> = Vec::with_capacity(tile_slots.len());
    for (&coord, &slot) in tile_slots {
        if coord.tx < min_tx || coord.tx > max_tx || coord.ty < min_ty || coord.ty > max_ty {
            continue;
        }
        insts.push(SparseTileInst {
            tile_origin_doc: [
                (coord.tx * TILE_SIZE as i32) as f32,
                (coord.ty * TILE_SIZE as i32) as f32,
            ],
            slot_f: slot as f32,
            tile_span: TILE_SIZE as f32,
        });
    }
    if insts.is_empty() {
        return;
    }

    let uniforms = LiveDabUniforms {
        viewport_size_phys: [view.viewport_w as f32, view.viewport_h as f32],
        doc_size: [view.dimensions.width as f32, view.dimensions.height as f32],
        pan_css: [view.camera.pan_x, view.camera.pan_y],
        zoom: view.camera.zoom,
        rotation_rad: view.rot_rad,
        flip: view.flip,
        dpr: view.dpr,
        _pad: if premultiply_straight { 1.0 } else { 0.0 },
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);
    let (v_start, v_end) = arenas.push_sparse_stroke_tiles(device, queue, encoder, &insts);

    let sampler = &pipelines.linear_sampler;
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-sparse-stroke-bg"),
        layout: &pipelines.sparse_stroke_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<LiveDabUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(stroke_atlas_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-sparse-stroke-project-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &targets.live_stroke_surface.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&pipelines.sparse_stroke_project);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.set_vertex_buffer(0, arenas.tile_inst_buf.slice(v_start..v_end));
    pass.draw(0..6, 0..insts.len() as u32);
}

#[allow(clippy::too_many_arguments)]
fn stamp_live_dabs_into_surface(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    encoder: &mut wgpu::CommandEncoder,
    dabs: &[DabInstance],
    view: &FrameRenderView,
    scissor: ScissorRect,
) {
    if dabs.is_empty() || scissor.is_empty() {
        return;
    }
    let uniforms = LiveDabUniforms {
        viewport_size_phys: [view.viewport_w as f32, view.viewport_h as f32],
        doc_size: [view.dimensions.width as f32, view.dimensions.height as f32],
        pan_css: [view.camera.pan_x, view.camera.pan_y],
        zoom: view.camera.zoom,
        rotation_rad: view.rot_rad,
        flip: view.flip,
        dpr: view.dpr,
        _pad: 0.0,
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);
    let (d_start, d_end) = arenas.push_dab_instances(device, queue, encoder, dabs);

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-live-dab-bg"),
        layout: &pipelines.live_dab_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &arenas.uniform_buf,
                offset: 0,
                size: NonZeroU64::new(std::mem::size_of::<LiveDabUniforms>() as u64),
            }),
        }],
    });

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-live-dab-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &targets.live_stroke_surface.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&pipelines.live_dab_paint);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.set_vertex_buffer(0, arenas.dab_inst_buf.slice(d_start..d_end));
    pass.draw(0..6, 0..dabs.len() as u32);
}

#[allow(clippy::too_many_arguments)]
fn merge_live_stroke_layer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    doc_mask_cache: &DocMaskCache,
    encoder: &mut wgpu::CommandEncoder,
    layer: &LayerNode,
    merge: LiveMergeParams,
    selection_vp_mask: Option<&wgpu::TextureView>,
    view: &FrameRenderView,
    scissor: ScissorRect,
) {
    if scissor.is_empty() {
        return;
    }
    let has_mask = layer_has_active_mask(layer);
    let mask_view = if has_mask {
        doc_mask_cache
            .get_cached_view(&layer.meta.id)
            .unwrap_or(&targets.dummy_white_r8_view)
    } else {
        &targets.dummy_white_r8_view
    };

    let (expr_mode, mono_thresh, mono_black, mono_white) =
        resolve_expression_params(layer, view.color_mode);
    let tint_enabled = layer.meta.layer_color_enabled.unwrap_or(false);
    let main_rgb = layer
        .meta
        .layer_color
        .as_deref()
        .map(|hex| hex_to_rgb_f32(hex, [0.29, 0.56, 0.89]))
        .unwrap_or([0.29, 0.56, 0.89]);
    let sub_rgb = layer
        .meta
        .layer_sub_color
        .as_deref()
        .map(|hex| hex_to_rgb_f32(hex, [1.0, 1.0, 1.0]))
        .unwrap_or([1.0, 1.0, 1.0]);

    let tone_enabled = layer.meta.tone_enabled.unwrap_or(false);
    let tone_shape = match layer.meta.tone_dot_shape.unwrap_or(ToneDotShape::Circle) {
        ToneDotShape::Circle => 0u32,
        ToneDotShape::Euclidean => 1u32,
        ToneDotShape::Line => 2u32,
        ToneDotShape::Diamond => 3u32,
    };
    let tone_density_type = match layer.meta.tone_density_type.unwrap_or(ToneDensityType::Image) {
        ToneDensityType::Specified => 0u32,
        ToneDensityType::Image => 1u32,
    };

    let uniforms = LiveStrokeMergeUniforms {
        viewport_size_phys: [view.viewport_w as f32, view.viewport_h as f32],
        doc_size: [view.dimensions.width as f32, view.dimensions.height as f32],
        pan_css: [view.camera.pan_x, view.camera.pan_y],
        zoom: view.camera.zoom,
        rotation_rad: view.rot_rad,
        flip: view.flip,
        dpr: view.dpr,
        layer_opacity: layer.meta.opacity.clamp(0.0, 1.0),
        flags0: [
            u32::from(merge.is_eraser),
            u32::from(layer.meta.alpha_locked.unwrap_or(false)),
            u32::from(has_mask),
            merge.combine_mode,
        ],
        expr_flags: [
            expr_mode,
            u32::from(mono_black),
            u32::from(mono_white),
            u32::from(tint_enabled),
        ],
        tone_flags: [
            u32::from(tone_enabled),
            tone_shape,
            tone_density_type,
            u32::from(merge.is_bg_eraser),
        ],
        tone_params: [
            layer.meta.tone_frequency.unwrap_or(60.0).max(1.0),
            layer.meta.tone_angle.unwrap_or(45.0).to_radians(),
            view.dimensions.dpi.max(72) as f32,
            (layer.meta.tone_density.unwrap_or(40.0) / 100.0).clamp(0.0, 1.0),
        ],
        layer_color_and_mono: [main_rgb[0], main_rgb[1], main_rgb[2], mono_thresh],
        layer_sub_color: [
            sub_rgb[0],
            sub_rgb[1],
            sub_rgb[2],
            if selection_vp_mask.is_some() { 1.0 } else { 0.0 },
        ],
        brush_params: [
            merge.bg_color[0],
            merge.bg_color[1],
            merge.bg_color[2],
            merge.brush_opacity,
        ],
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);

    let sel_vp_view = selection_vp_mask.unwrap_or(&targets.dummy_white_r8_view);

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-live-merge-bg"),
        layout: &pipelines.live_merge_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<LiveStrokeMergeUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&targets.active_layer_base_surface.view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&targets.live_stroke_surface.view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(mask_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&pipelines.linear_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(sel_vp_view),
            },
        ],
    });

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-live-merge-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &targets.active_unit_surface.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&pipelines.live_stroke_merge);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.draw(0..3, 0..1);
}

// ============================================================================
// Phase 5 Live Impasto Heightfield Projection & Relief Lighting Passes
// ============================================================================

/// Computes the screen-space directional light vector from `(azimuth_deg, elevation_deg)`
/// transformed through the active camera flip and rotation so lighting stays locked to artwork.
fn compute_impasto_screen_light_dir(light: ImpastoLayerLight, view: &FrameRenderView) -> [f32; 4] {
    let az = light.light_azimuth.to_radians();
    let el = light.light_elevation.clamp(5.0, 88.0).to_radians();
    let cos_el = el.cos();
    let doc_lx = az.cos() * cos_el * view.flip[0];
    let doc_ly = az.sin() * cos_el * view.flip[1];
    let c = view.rot_rad.cos();
    let s = view.rot_rad.sin();
    let scr_lx = doc_lx * c - doc_ly * s;
    let scr_ly = doc_lx * s + doc_ly * c;
    let scr_lz = el.sin();
    let len = (scr_lx * scr_lx + scr_ly * scr_ly + scr_lz * scr_lz).sqrt().max(1e-5);
    [scr_lx / len, scr_ly / len, scr_lz / len, 0.0]
}

#[allow(clippy::too_many_arguments)]
fn project_impasto_height_tiles(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    tile_pool: &mut GpuTilePool,
    encoder: &mut wgpu::CommandEncoder,
    doc: &Document,
    layer: &LayerNode,
    live_height_overlay: Option<(&wgpu::TextureView, &HashMap<TileCoord, u32>)>,
    view: &FrameRenderView,
) {
    let Some(height_surf) = targets.impasto_height.as_ref() else {
        return;
    };

    let min_tx = view.frustum.min_x.div_euclid(TILE_SIZE as i32) - 1;
    let min_ty = view.frustum.min_y.div_euclid(TILE_SIZE as i32) - 1;
    let max_tx = view.frustum.max_x.div_euclid(TILE_SIZE as i32) + 1;
    let max_ty = view.frustum.max_y.div_euclid(TILE_SIZE as i32) + 1;

    // Collect base layer impasto height tiles (skipping coords replaced by live stroke height tiles)
    let mut base_insts: Vec<SparseTileInst> = Vec::with_capacity(layer.grid.impasto_tiles.len());
    for &coord in layer.grid.impasto_tiles.keys() {
        if coord.tx < min_tx || coord.tx > max_tx || coord.ty < min_ty || coord.ty > max_ty {
            continue;
        }
        if let Some((_, live_map)) = live_height_overlay {
            if live_map.contains_key(&coord) {
                continue;
            }
        }
        let key = GpuTileKey {
            doc_id: doc.id.clone(),
            layer_id: layer.meta.id.clone(),
            lod: 0,
            coord,
        };
        if let Some(slot) = tile_pool.get_impasto_slot(&key) {
            base_insts.push(SparseTileInst {
                tile_origin_doc: [
                    (coord.tx * TILE_SIZE as i32) as f32,
                    (coord.ty * TILE_SIZE as i32) as f32,
                ],
                slot_f: slot as f32,
                tile_span: TILE_SIZE as f32,
            });
        }
    }

    let mut live_insts: Vec<SparseTileInst> = Vec::new();
    if let Some((_, live_map)) = live_height_overlay {
        for (&coord, &slot) in live_map {
            if coord.tx < min_tx || coord.tx > max_tx || coord.ty < min_ty || coord.ty > max_ty {
                continue;
            }
            live_insts.push(SparseTileInst {
                tile_origin_doc: [
                    (coord.tx * TILE_SIZE as i32) as f32,
                    (coord.ty * TILE_SIZE as i32) as f32,
                ],
                slot_f: slot as f32,
                tile_span: TILE_SIZE as f32,
            });
        }
    }

    let uniforms = LiveDabUniforms {
        viewport_size_phys: [view.viewport_w as f32, view.viewport_h as f32],
        doc_size: [view.dimensions.width as f32, view.dimensions.height as f32],
        pan_css: [view.camera.pan_x, view.camera.pan_y],
        zoom: view.camera.zoom,
        rotation_rad: view.rot_rad,
        flip: view.flip,
        dpr: view.dpr,
        _pad: 0.0,
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);

    let base_range = if !base_insts.is_empty() {
        Some(arenas.push_sparse_stroke_tiles(device, queue, encoder, &base_insts))
    } else {
        None
    };
    let live_range = if !live_insts.is_empty() {
        Some(arenas.push_sparse_stroke_tiles(device, queue, encoder, &live_insts))
    } else {
        None
    };

    let base_bg = base_range.map(|_| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ink-comp-impasto-proj-base-bg"),
            layout: &pipelines.sparse_stroke_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &arenas.uniform_buf,
                        offset: 0,
                        size: NonZeroU64::new(std::mem::size_of::<LiveDabUniforms>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(tile_pool.impasto_atlas_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&pipelines.linear_sampler),
                },
            ],
        })
    });

    let live_bg = live_range.and_then(|_| {
        live_height_overlay.map(|(view_ref, _)| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ink-comp-impasto-proj-live-bg"),
                layout: &pipelines.sparse_stroke_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &arenas.uniform_buf,
                            offset: 0,
                            size: NonZeroU64::new(std::mem::size_of::<LiveDabUniforms>() as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view_ref),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&pipelines.linear_sampler),
                    },
                ],
            })
        })
    });

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-impasto-height-project-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &height_surf.view,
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
    pass.set_pipeline(&pipelines.impasto_height_project);
    if let (Some((start, end)), Some(ref bg)) = (base_range, base_bg) {
        pass.set_bind_group(0, bg, &[u_off]);
        pass.set_vertex_buffer(0, arenas.tile_inst_buf.slice(start..end));
        pass.draw(0..6, 0..base_insts.len() as u32);
    }
    if let (Some((start, end)), Some(ref bg)) = (live_range, live_bg) {
        pass.set_bind_group(0, bg, &[u_off]);
        pass.set_vertex_buffer(0, arenas.tile_inst_buf.slice(start..end));
        pass.draw(0..6, 0..live_insts.len() as u32);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_impasto_lighting_pass(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    encoder: &mut wgpu::CommandEncoder,
    color_src: SurfaceId,
    color_dst: SurfaceId,
    light: ImpastoLayerLight,
    view: &FrameRenderView,
    scissor: ScissorRect,
) {
    if scissor.is_empty() {
        return;
    }
    let Some(height_surf) = targets.impasto_height.as_ref() else {
        return;
    };

    let vw = view.viewport_w.max(1) as f32;
    let vh = view.viewport_h.max(1) as f32;
    let zoom_scale = (view.camera.zoom * view.dpr).clamp(0.25, 4.0);
    let step_px = zoom_scale.clamp(1.0, 2.0);
    let uniforms = ImpastoLightUniforms {
        viewport_size_phys: [vw, vh],
        inv_viewport_size: [1.0 / vw, 1.0 / vh],
        light_dir: compute_impasto_screen_light_dir(light, view),
        params0: [
            light.depth.clamp(0.0, 2.5),
            light.gloss.clamp(0.0, 1.5),
            light.relief_contrast.clamp(0.0, 3.0),
            zoom_scale,
        ],
        params1: [
            0.42, // micro-AO strength
            0.34, // directional cast shadow strength
            step_px,
            if light.enabled { 1.0 } else { 0.0 },
        ],
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-impasto-light-bg"),
        layout: &pipelines.impasto_light_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<ImpastoLightUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&get_surface(targets, color_src).view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&height_surf.view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&pipelines.linear_sampler),
            },
        ],
    });

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-impasto-lighting-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &get_surface(targets, color_dst).view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    pass.set_pipeline(&pipelines.impasto_lighting);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.draw(0..3, 0..1);
}

// ============================================================================
// Viewport Presentation Pass & Headless Rgba16Float -> Dithered RGBA8 Readback
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn present_scene_to_view(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &CompositorPipelines,
    arenas: &mut FrameArenas,
    targets: &CompositorTargets,
    encoder: &mut wgpu::CommandEncoder,
    output_view: &wgpu::TextureView,
    view: &FrameRenderView,
    show_checkerboard: bool,
    matte_color: [f32; 4],
    soft_proof: &SoftProofConfig,
    value_check: bool,
    show_pixel_grid: bool,
    hide_artboard_chrome: bool,
    transparent_bg: bool,
    target_is_rgba16f: bool,
) {
    let gw_rgb = hex_to_rgb_f32(&soft_proof.gamut_warning_color, [0.5, 0.5, 0.5]);
    let uniforms = ViewportPresentUniforms {
        viewport_size_phys: [view.viewport_w as f32, view.viewport_h as f32],
        doc_size: [view.dimensions.width as f32, view.dimensions.height as f32],
        pan_css: [view.camera.pan_x, view.camera.pan_y],
        zoom: view.camera.zoom,
        rotation_rad: view.rot_rad,
        flip: view.flip,
        dpr: view.dpr,
        _pad0: 0.0,
        matte_color,
        gamut_warning_color: [gw_rgb[0], gw_rgb[1], gw_rgb[2], 1.0],
        flags0: [
            u32::from(show_checkerboard),
            u32::from(soft_proof.enabled),
            u32::from(soft_proof.gamut_warning),
            soft_proof.standard.to_shader_code(),
        ],
        flags1: [
            u32::from(value_check),
            u32::from(show_pixel_grid),
            u32::from(hide_artboard_chrome),
            u32::from(transparent_bg),
        ],
    };
    let u_off = arenas.push_uniform(device, queue, encoder, &uniforms);

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-comp-present-bg"),
        layout: &pipelines.present_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &arenas.uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<ViewportPresentUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&targets.final_scene.view),
            },
        ],
    });

    let pipeline = if target_is_rgba16f {
        &pipelines.present_rgba16f
    } else {
        &pipelines.present_surface
    };

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ink-comp-present-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: output_view,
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
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bg, &[u_off]);
    pass.draw(0..3, 0..1);
}

fn readback_surface_rgba16f(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    surf: &SurfaceRgba16F,
) -> Result<Vec<u8>, String> {
    let raw_bpr = surf.width * 8; // 8 bytes per Rgba16Float pixel
    let aligned_bpr = raw_bpr.div_ceil(256) * 256;
    let staging_size = (aligned_bpr as u64) * (surf.height as u64);

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ink-comp-readback-staging"),
        size: staging_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("ink-comp-readback-encoder"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &surf.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_bpr),
                rows_per_image: Some(surf.height),
            },
        },
        wgpu::Extent3d {
            width: surf.width,
            height: surf.height,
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
        .map_err(|_| "Compositor readback channel closed".to_string())?
        .map_err(|e| format!("Compositor readback map_async failed: {e}"))?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("Compositor readback get_mapped_range failed: {e}"))?;

    let mut tight = vec![0u8; (raw_bpr * surf.height) as usize];
    for y in 0..surf.height as usize {
        let src_off = y * aligned_bpr as usize;
        let dst_off = y * raw_bpr as usize;
        tight[dst_off..dst_off + raw_bpr as usize]
            .copy_from_slice(&mapped[src_off..src_off + raw_bpr as usize]);
    }
    drop(mapped);
    staging.unmap();
    Ok(tight)
}

const BAYER_4X4: [[f32; 4]; 4] = [
    [0.0 / 16.0, 8.0 / 16.0, 2.0 / 16.0, 10.0 / 16.0],
    [12.0 / 16.0, 4.0 / 16.0, 14.0 / 16.0, 6.0 / 16.0],
    [3.0 / 16.0, 11.0 / 16.0, 1.0 / 16.0, 9.0 / 16.0],
    [15.0 / 16.0, 7.0 / 16.0, 13.0 / 16.0, 5.0 / 16.0],
];

#[allow(clippy::too_many_arguments)]
fn copy_chunk_rgba16f_to_rgba8(
    chunk_f16: &[u8],
    chunk_w: u32,
    pad_l: u32,
    pad_t: u32,
    core_w: u32,
    core_h: u32,
    out_rgba: &mut [u8],
    out_w: u32,
    dst_x: u32,
    dst_y: u32,
    unpremultiply: bool,
) {
    let read_f16 = |off: usize| -> f32 {
        half::f16::from_bits(u16::from_le_bytes([chunk_f16[off], chunk_f16[off + 1]])).to_f32()
    };

    for y in 0..core_h {
        let sy = y + pad_t;
        let dy = dst_y + y;
        let bayer_row = &BAYER_4X4[(dy & 3) as usize];
        for x in 0..core_w {
            let sx = x + pad_l;
            let dx = dst_x + x;
            let src_off = ((sy * chunk_w + sx) * 8) as usize;
            let dst_off = ((dy * out_w + dx) * 4) as usize;

            let mut r = read_f16(src_off);
            let mut g = read_f16(src_off + 2);
            let mut b = read_f16(src_off + 4);
            let a = read_f16(src_off + 6).clamp(0.0, 1.0);

            if unpremultiply {
                if a <= 1e-4 {
                    out_rgba[dst_off] = 0;
                    out_rgba[dst_off + 1] = 0;
                    out_rgba[dst_off + 2] = 0;
                    out_rgba[dst_off + 3] = 0;
                    continue;
                }
                r /= a;
                g /= a;
                b /= a;
            }

            // Subtle ordered Bayer dithering breaks 16F -> 8-bit gradient banding cleanly
            let dither = (bayer_row[(dx & 3) as usize] - 0.5) * 0.5;
            out_rgba[dst_off] = (r.clamp(0.0, 1.0) * 255.0 + dither).round().clamp(0.0, 255.0) as u8;
            out_rgba[dst_off + 1] =
                (g.clamp(0.0, 1.0) * 255.0 + dither).round().clamp(0.0, 255.0) as u8;
            out_rgba[dst_off + 2] =
                (b.clamp(0.0, 1.0) * 255.0 + dither).round().clamp(0.0, 255.0) as u8;
            out_rgba[dst_off + 3] = if unpremultiply {
                (a * 255.0).round().clamp(0.0, 255.0) as u8
            } else {
                255
            };
        }
    }
}
