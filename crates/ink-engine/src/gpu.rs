//! `wgpu` 30.x DirectX 12 GPU renderer for InkStudio.
//!
//! Renders into a Windows DirectComposition visual (`IDCompositionVisual` via
//! `wgpu::SurfaceTargetUnsafe::CompositionVisual`) using a DXGI flip-model
//! composition swapchain with `SetMaximumFrameLatency(1)` + waitable frame latency object.
//! Also supports headless offscreen rendering for automated GPU tests.

use crate::brush::{
    BrushTextureKind, CommittedTileBatch, GpuBrushDab, GpuBrushEngine, NativeBrushConfig,
    StrokeDabEmitter,
};
use crate::compositor::{
    CompositorDisplayConfig, DocBounds, FlattenOptions, InStackOverlays, LiveGpuStrokeOverlay,
    ScissorRect, StackCacheStats, WgpuCompositor,
};
use crate::document::{CanvasColorMode, CanvasDimensions, Document, LayerNode};
use crate::memory::{
    regenerate_grid_lods_batched, GpuPoolStats, GpuTileKey, GpuTilePool, ScratchBackend,
};
use crate::collab::{RemotePeerDraftManager, RemoteStrokePoint, RemoteStrokeStartParams};
use crate::natural_paint::{
    BristleRibbonSimulator, CommittedNaturalPaintBatch, GpuBristleCapsule, RibbonMeshBuilder,
    RibbonVertex,
};
use crate::selection::GpuSelectionOverlay;
use crate::shaders::{CURSOR_SHADER_WGSL, DAB_SHADER_WGSL, VIEWPORT_SHADER_WGSL};
use crate::stroke::{polyline_to_bezier_segments, DabInstance, StrokePoint};
use crate::tiles::{RectI32, SparseLayerGrid, TileCoord};
use crate::tools::{
    GpuLiquifyEngine, GpuToolPreviewOverlay, GpuTransformEngine, LiquifyStepParams,
    TransformCommitResult, TransformMode, TransformSessionSnapshot, TransformUpdatePayload,
};
use crate::types::{CameraState, CursorConfig, SurfaceTarget, ViewportRect};
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ViewportUniforms {
    viewport_size_phys: [f32; 2],
    doc_size: [f32; 2],
    pan_css: [f32; 2],
    zoom: f32,
    rotation_rad: f32,
    flip: [f32; 2],
    dpr: f32,
    show_checkerboard: u32,
    matte_color: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct DabUniforms {
    doc_size: [f32; 2],
    _pad: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct CursorUniforms {
    viewport_size_phys: [f32; 2],
    center_phys: [f32; 2],
    half_extents_phys: [f32; 2],
    angle_rad: f32,
    dpr: f32,
    is_square: u32,
    visible: u32,
    use_shape: u32,
    pro_flags: u32,
    flip: [f32; 2],
    shape_content_scale: [f32; 2],
    tether_anchor_phys: [f32; 2],
    pro_params: [f32; 2],
}

/// Optional pro GPU brush-cursor visual features (backward-compatible defaults).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CursorProOptions {
    /// Show a crisp 1px dual-tone center dot when cursor radius >= `center_dot_min_radius_css`.
    pub show_center_dot: bool,
    /// Show a compact 1px dual-tone center crosshair instead of a single dot.
    pub show_crosshair: bool,
    /// Show a radial direction tick on circular/elliptical cursors (`None` = auto when rotating).
    pub show_direction_tick: Option<bool>,
    /// Minimum radius in CSS px before showing center dot/crosshair (keeps 2px–15px nibs hollow).
    pub center_dot_min_radius_css: f32,
}

impl Default for CursorProOptions {
    fn default() -> Self {
        Self {
            show_center_dot: false,
            show_crosshair: false,
            show_direction_tick: None,
            center_dot_min_radius_css: 8.0,
        }
    }
}

/// Uploaded brush-tip silhouette SDF for the GPU cursor.
struct CursorShapeGpu {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    content_scale: [f32; 2],
}

/// Creates a filterable `R16Float` signed-distance texture for the GPU brush cursor.
fn create_cursor_sdf_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    distances: &[f32],
) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ink-cursor-shape-sdf"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let texels: Vec<u16> = distances
        .iter()
        .map(|&d| half::f16::from_f32(d).to_bits())
        .collect();
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(&texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 2),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    texture
}

fn create_cursor_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniforms: &wgpu::Buffer,
    shape_texture: &wgpu::Texture,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    let view = shape_texture.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ink-cursor-bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// Cursor silhouette extent in CSS px for a brush of `diam_css`, matching Wave 1's
/// `compute_tip_stamp_dimensions` (tip aspect + `0.05..=20.0` thickness, longest side = brush size).
pub(crate) fn cursor_extent_css(cfg: &CursorConfig, diam_css: f32) -> (f32, f32) {
    let thick = cfg.thickness_ratio.clamp(0.05, 20.0);
    let aspect = if cfg.use_tip_shape && cfg.tip_aspect.is_finite() {
        cfg.tip_aspect.clamp(0.02, 50.0)
    } else {
        1.0
    };
    let (raw_w, raw_h) = if cfg.thickness_vertical {
        (thick, aspect)
    } else {
        (1.0, aspect * thick)
    };
    let max_raw = raw_w.max(raw_h).max(1e-4);
    (diam_css * raw_w / max_raw, diam_css * raw_h / max_raw)
}

/// Computes the screen-space cursor rotation in radians matching `dynamics.rs` dab orientation
/// under camera rotation, horizontal/vertical flips, and stylus tilt (`atan2(ty, tx)`).
pub(crate) fn compute_cursor_total_angle_rad(
    cursor_cfg: &CursorConfig,
    camera: &CameraState,
    dynamic_angle_deg: f32,
) -> f32 {
    let flip_sign = if camera.flip_x ^ camera.flip_y { -1.0 } else { 1.0 };
    let dynamic = match cursor_cfg.rotation_source {
        crate::types::CursorRotationSource::None => 0.0,
        // `engine.rs` computes tilt azimuth as `tx.atan2(-ty)` (+90° ahead of `dynamics.rs`
        // `compute_tilt_azimuth_rad` = `ty.atan2(tx)`). Subtract 90° so the cursor silhouette
        // matches stamped brush dabs 1:1 across rotated & flipped canvases!
        crate::types::CursorRotationSource::Tilt => dynamic_angle_deg - 90.0,
        crate::types::CursorRotationSource::Direction
        | crate::types::CursorRotationSource::Twist => dynamic_angle_deg,
    };
    let tip_angle = cursor_cfg.tip_angle_deg + cursor_cfg.orientation_offset_deg + dynamic;
    (camera.rotation + flip_sign * tip_angle).to_radians()
}

pub enum RenderOutcome {
    Presented,
    Skipped,
    NeedsReconfigure,
    DeviceLost,
}

/// Swapchain frame target acquired BEFORE the final post-VSync input drain so samples arriving
/// during the DXGI frame-latency wait are rendered into the very next display scanout.
pub enum AcquiredFrame {
    Surface(wgpu::SurfaceTexture),
    Headless,
}

enum OutputTarget {
    Surface {
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        configured: bool,
        pending_reconfigure: bool,
        needs_commit_after_present: bool,
        visual_ptr: usize,
        on_configured: Arc<dyn Fn() + Send + Sync>,
    },
    Headless {
        texture: wgpu::Texture,
        view: wgpu::TextureView,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    },
}

/// Lazily-allocated Phase 1 PoC single-texture canvas fallback (zero VRAM when a real `Document` exists).
struct LegacyDocSurface {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    viewport_bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
}

pub struct GpuRenderer {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    device_error_flag: Arc<AtomicBool>,
    validation_error_count: Arc<AtomicU64>,
    queue: wgpu::Queue,
    output: OutputTarget,

    adapter_name: String,
    present_mode_label: String,
    composition_mode_label: String,

    // Document canvas surface (lazily allocated ONLY for Phase 1 PoC fallback when no Document exists)
    doc_width: u32,
    doc_height: u32,
    legacy_doc: Option<LegacyDocSurface>,

    // Viewport compositor pipeline
    viewport_uniform_buf: wgpu::Buffer,
    viewport_bgl: wgpu::BindGroupLayout,
    viewport_pipeline: wgpu::RenderPipeline,
    doc_sampler_linear: wgpu::Sampler,
    doc_sampler_nearest: wgpu::Sampler,

    // GPU PoC dab brush pipelines (paint & erase)
    dab_uniform_buf: wgpu::Buffer,
    dab_bind_group: wgpu::BindGroup,
    dab_paint_pipeline: wgpu::RenderPipeline,
    dab_erase_pipeline: wgpu::RenderPipeline,
    dab_instance_buf: wgpu::Buffer,
    dab_instance_capacity: usize,

    // GPU brush cursor ring pipeline
    cursor_uniform_buf: wgpu::Buffer,
    cursor_bind_group: wgpu::BindGroup,
    cursor_pipeline: wgpu::RenderPipeline,
    cursor_bgl: wgpu::BindGroupLayout,
    cursor_sampler: wgpu::Sampler,
    cursor_shape: Option<CursorShapeGpu>,
    /// Live cursor rotation (canvas-space degrees) driven by stroke direction / tilt / twist.
    cursor_dynamic_angle_deg: f32,
    /// Pro cursor display options (center dot, crosshair, direction tick).
    cursor_pro_options: CursorProOptions,
    /// Optional Pull-String / Lazy-Mouse tether anchor in viewport-local physical pixels.
    cursor_tether_anchor_phys: Option<(f32, f32)>,

    // Phase 2: L1 GPU VRAM Rgba16Float tile atlas pool + compute mipmap pyramid
    tile_pool: GpuTilePool,
    vram_budget_bytes: u64,

    // Phase 3: Feature-complete native WGSL Rgba16Float Layer Compositor
    compositor: WgpuCompositor,

    // Phase 4: Native Sparse GPU Instanced Brush Engine (tip/paper cache, dual brush, wet edge, <1ms tile commit)
    brush_engine: GpuBrushEngine,

    // Phase 6: Native Sparse R8Unorm Selection Mask Atlas & Animated GPU Marching Ants Overlay
    selection_overlay: GpuSelectionOverlay,
    ants_start_instant: std::time::Instant,
    // Phase 6: Native GPU Liquify, 5-Mode Transform/Warp, Live Tool/Filter Preview & Collab GPU Drafts
    liquify_engine: GpuLiquifyEngine,
    transform_engine: GpuTransformEngine,
    tool_preview: GpuToolPreviewOverlay,
    remote_drafts: RemotePeerDraftManager,
}

impl GpuRenderer {
    pub fn new(target: SurfaceTarget, doc_width: u32, doc_height: u32) -> Result<Self, String> {
        Self::new_with_vram(target, doc_width, doc_height, 256 * 1024 * 1024)
    }

    pub fn new_with_vram(
        target: SurfaceTarget,
        doc_width: u32,
        doc_height: u32,
        vram_budget_bytes: u64,
    ) -> Result<Self, String> {
        let instance = Self::create_dx12_instance();

        let (raw_surface, visual_ptr_opt, on_configured_opt, headless_dims) = match target {
            SurfaceTarget::CompositionVisual {
                visual_ptr,
                on_configured,
            } => {
                if visual_ptr == 0 {
                    return Err("Null DirectComposition visual pointer".to_string());
                }
                let surface = unsafe {
                    instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(
                        visual_ptr as *mut c_void,
                    ))
                }
                .map_err(|e| format!("Failed to create wgpu DX12 composition surface: {e}"))?;
                (Some(surface), Some(visual_ptr), Some(on_configured), None)
            }
            SurfaceTarget::Headless { width, height } => (None, None, None, Some((width.max(1), height.max(1)))),
        };

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: raw_surface.as_ref(),
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("Failed to request DX12 GPU adapter: {e}"))?;

        let adapter_info = adapter.get_info();
        let adapter_name = if adapter_info.name.is_empty() {
            "DX12 GPU".to_string()
        } else {
            adapter_info.name.clone()
        };

        let adapter_limits = adapter.limits();
        let mut required_limits = wgpu::Limits::default().using_resolution(adapter_limits.clone());
        // `using_resolution` only copies 1D/2D/3D texture dimensions and leaves
        // `max_texture_array_layers` at the WebGPU default (256), artificially capping
        // `GpuTilePool` at 256 slots (128 MB) instead of the adapter's hardware limit (2048 on DX12).
        required_limits.max_texture_array_layers = adapter_limits.max_texture_array_layers;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ink-engine-dx12-device"),
            required_features: wgpu::Features::empty(),
            required_limits,
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        }))
        .map_err(|e| format!("Failed to create DX12 wgpu device: {e}"))?;

        let device_error_flag = Arc::new(AtomicBool::new(false));
        let validation_error_count = Arc::new(AtomicU64::new(0));
        {
            let flag = Arc::clone(&device_error_flag);
            let val_count = Arc::clone(&validation_error_count);
            device.on_uncaptured_error(Arc::new(move |err| {
                // Separate non-fatal Validation errors from fatal DeviceLost / OutOfMemory errors
                // so a shader/binding validation issue logs cleanly without triggering infinite
                // device-rebuild recovery loops!
                if matches!(err, wgpu::Error::Validation { .. }) {
                    val_count.fetch_add(1, Ordering::Relaxed);
                    eprintln!(
                        "[ink-engine] Non-fatal wgpu validation error (device retained): {err}"
                    );
                } else {
                    eprintln!("[ink-engine] Fatal wgpu device error (triggering recovery): {err}");
                    flag.store(true, Ordering::Release);
                }
            }));
        }

        let (output, surface_format, present_mode_label, composition_mode_label) =
            if let Some(surface) = raw_surface {
                let caps = surface.get_capabilities(&adapter);
                let format = Self::pick_surface_format(&caps.formats);
                let present_mode = Self::pick_present_mode(&caps.present_modes);
                let alpha_mode = Self::pick_alpha_mode(&caps.alpha_modes);

                let config = wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    format,
                    color_space: wgpu::SurfaceColorSpace::Srgb,
                    width: 1,
                    height: 1,
                    present_mode,
                    desired_maximum_frame_latency: 1,
                    alpha_mode,
                    view_formats: vec![],
                };

                let pm_label = format!("{present_mode:?}");
                (
                    OutputTarget::Surface {
                        surface,
                        config,
                        configured: false,
                        pending_reconfigure: false,
                        needs_commit_after_present: false,
                        visual_ptr: visual_ptr_opt.unwrap_or(0),
                        on_configured: on_configured_opt.unwrap_or_else(|| Arc::new(|| {})),
                    },
                    format,
                    pm_label,
                    "DirectComposition (DX12 Flip-Discard)".to_string(),
                )
            } else {
                let (w, h) = headless_dims.unwrap_or((64, 64));
                let format = wgpu::TextureFormat::Bgra8Unorm;
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("ink-engine-headless-target"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                (
                    OutputTarget::Headless {
                        texture,
                        view,
                        width: w,
                        height: h,
                        format,
                    },
                    format,
                    "Headless".to_string(),
                    "Headless DX12".to_string(),
                )
            };

        let max_dim = device.limits().max_texture_dimension_2d.min(16384);
        let doc_w = doc_width.clamp(1, max_dim);
        let doc_h = doc_height.clamp(1, max_dim);

        let doc_sampler_linear = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ink-doc-sampler-linear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let doc_sampler_nearest = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ink-doc-sampler-nearest"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        // --- Viewport Compositor Pipeline ---
        let viewport_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-viewport-uniforms"),
            size: std::mem::size_of::<ViewportUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let viewport_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-viewport-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                    count: None,
                },
            ],
        });
        let viewport_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-viewport-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(VIEWPORT_SHADER_WGSL)),
        });
        let viewport_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-viewport-pl"),
            bind_group_layouts: &[Some(&viewport_bgl)],
            immediate_size: 0,
        });
        let viewport_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-viewport-pipeline"),
            layout: Some(&viewport_pl),
            vertex: wgpu::VertexState {
                module: &viewport_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &viewport_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // --- GPU Dab Test Brush Pipelines ---
        let dab_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-dab-uniforms"),
            size: std::mem::size_of::<DabUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dab_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-dab-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let dab_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ink-dab-bg"),
            layout: &dab_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: dab_uniform_buf.as_entire_binding(),
            }],
        });
        let dab_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-dab-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(DAB_SHADER_WGSL)),
        });
        let dab_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-dab-pl"),
            bind_group_layouts: &[Some(&dab_bgl)],
            immediate_size: 0,
        });
        let dab_instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<DabInstance>() as wgpu::BufferAddress,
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
                wgpu::VertexAttribute {
                    offset: 16,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        };
        let dab_paint_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-dab-paint-pipeline"),
            layout: Some(&dab_pl),
            vertex: wgpu::VertexState {
                module: &dab_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(dab_instance_layout.clone())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &dab_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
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
        let dab_erase_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-dab-erase-pipeline"),
            layout: Some(&dab_pl),
            vertex: wgpu::VertexState {
                module: &dab_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(dab_instance_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &dab_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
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

        let dab_instance_capacity = 2048usize;
        let dab_instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-dab-instances"),
            size: (dab_instance_capacity * std::mem::size_of::<DabInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // --- GPU Brush Cursor Pipeline ---
        let cursor_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-cursor-uniforms"),
            size: std::mem::size_of::<CursorUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cursor_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ink-cursor-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let cursor_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ink-cursor-shape-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // 1x1 "far outside" placeholder so the ellipse/square cursor binds a valid texture.
        let cursor_placeholder = create_cursor_sdf_texture(&device, &queue, 1, 1, &[64.0]);
        let cursor_bind_group =
            create_cursor_bind_group(&device, &cursor_bgl, &cursor_uniform_buf, &cursor_placeholder, &cursor_sampler);
        let cursor_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ink-cursor-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(CURSOR_SHADER_WGSL)),
        });
        let cursor_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink-cursor-pl"),
            bind_group_layouts: &[Some(&cursor_bgl)],
            immediate_size: 0,
        });
        let cursor_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ink-cursor-pipeline"),
            layout: Some(&cursor_pl),
            vertex: wgpu::VertexState {
                module: &cursor_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &cursor_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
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

        let (init_w, init_h) = match &output {
            OutputTarget::Headless { width, height, .. } => (*width, *height),
            OutputTarget::Surface { .. } => (1, 1),
        };
        let compositor = WgpuCompositor::new(&device, &queue, surface_format, init_w, init_h);
        // Account for compositor targets/caches inside `vram_budget_bytes` while always preserving
        // a healthy floor (>= 50% of budget and >= 16 tile slots) for the tile atlas!
        let compositor_vram = compositor.total_compositor_vram_bytes();
        let tile_pool_budget = vram_budget_bytes
            .saturating_sub(compositor_vram)
            .max((vram_budget_bytes / 2).max(16 * 512 * 1024));
        let tile_pool = GpuTilePool::new(&device, tile_pool_budget);
        let brush_engine = GpuBrushEngine::new(&device, &queue);
        let selection_overlay = GpuSelectionOverlay::new(&device, surface_format);
        let ants_start_instant = std::time::Instant::now();
        let liquify_engine = GpuLiquifyEngine::new(&device);
        // Route interactive Transform, Tool Preview, and Multiplayer Remote Drafts through
        // `WgpuCompositor`'s in-stack `Rgba16Float` compositing pass so upper layers, blend modes,
        // clipping masks, adjustment layers, Value Check, CMYK Soft Proof, Pixel Grid, and Bayer
        // dithering apply identically!
        let transform_engine = GpuTransformEngine::new(&device, wgpu::TextureFormat::Rgba16Float);
        let tool_preview = GpuToolPreviewOverlay::new(&device, wgpu::TextureFormat::Rgba16Float);
        let remote_drafts = RemotePeerDraftManager::new(&device, wgpu::TextureFormat::Rgba16Float);

        let renderer = Self {
            instance,
            adapter,
            device,
            device_error_flag,
            validation_error_count,
            queue,
            output,
            adapter_name,
            present_mode_label,
            composition_mode_label,
            doc_width: doc_w,
            doc_height: doc_h,
            legacy_doc: None,
            viewport_uniform_buf,
            viewport_bgl,
            viewport_pipeline,
            doc_sampler_linear,
            doc_sampler_nearest,
            dab_uniform_buf,
            dab_bind_group,
            dab_paint_pipeline,
            dab_erase_pipeline,
            dab_instance_buf,
            dab_instance_capacity,
            cursor_uniform_buf,
            cursor_bind_group,
            cursor_pipeline,
            cursor_bgl,
            cursor_sampler,
            cursor_shape: None,
            cursor_dynamic_angle_deg: 0.0,
            cursor_pro_options: CursorProOptions::default(),
            cursor_tether_anchor_phys: None,
            tile_pool,
            vram_budget_bytes,
            compositor,
            brush_engine,
            selection_overlay,
            ants_start_instant,
            liquify_engine,
            transform_engine,
            tool_preview,
            remote_drafts,
        };
        Ok(renderer)
    }

    fn create_dx12_instance() -> wgpu::Instance {
        let flags = if std::env::var_os("INK_ENGINE_GPU_VALIDATION").is_some() {
            wgpu::InstanceFlags::VALIDATION
        } else {
            wgpu::InstanceFlags::empty()
        };

        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::DX12;
        desc.flags = flags;
        desc.backend_options = wgpu::BackendOptions {
            dx12: wgpu::Dx12BackendOptions {
                shader_compiler: wgpu::Dx12Compiler::Auto,
                presentation_system: wgpu::Dx12SwapchainKind::DxgiFromVisual,
                latency_waitable_object: wgpu::Dx12UseFrameLatencyWaitableObject::Wait,
                ..Default::default()
            },
            ..Default::default()
        };
        wgpu::Instance::new(desc)
    }

    fn pick_surface_format(formats: &[wgpu::TextureFormat]) -> wgpu::TextureFormat {
        // Prefer linear-pass-through Bgra8Unorm so CSS sRGB colors match identically
        for &preferred in &[
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ] {
            if formats.contains(&preferred) {
                return preferred;
            }
        }
        formats
            .first()
            .copied()
            .unwrap_or(wgpu::TextureFormat::Bgra8Unorm)
    }

    fn pick_present_mode(modes: &[wgpu::PresentMode]) -> wgpu::PresentMode {
        // Prefer Fifo with `desired_maximum_frame_latency = 1` + DXGI waitable latency object
        // + post-acquire input drain: paces cleanly to native display refresh rate (60–360 Hz)
        // with zero discarded Mailbox frames / 100% GPU hover burn and minimal input-to-photon!
        if modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else if modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            modes.first().copied().unwrap_or(wgpu::PresentMode::Fifo)
        }
    }

    fn pick_alpha_mode(modes: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
        // CreateSwapChainForComposition requires explicit Opaque (DXGI_ALPHA_MODE_IGNORE)
        // or PreMultiplied (DXGI_ALPHA_MODE_PREMULTIPLIED) — never Auto/Inherit (UNSPECIFIED).
        if modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else if modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else {
            modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::PreMultiplied)
        }
    }

    fn create_doc_texture(
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ink-poc-canvas-texture"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    fn create_viewport_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        doc_view: &wgpu::TextureView,
        linear_sampler: &wgpu::Sampler,
        nearest_sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ink-viewport-bg"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(doc_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(nearest_sampler),
                },
            ],
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn present_mode_label(&self) -> &str {
        &self.present_mode_label
    }

    pub fn composition_mode_label(&self) -> &str {
        &self.composition_mode_label
    }

    pub fn swapchain_size(&self) -> (u32, u32) {
        match &self.output {
            OutputTarget::Surface {
                config, configured, ..
            } => {
                if *configured {
                    (config.width, config.height)
                } else {
                    (0, 0)
                }
            }
            OutputTarget::Headless { width, height, .. } => (*width, *height),
        }
    }

    pub fn doc_size(&self) -> (u32, u32) {
        (self.doc_width, self.doc_height)
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn tile_pool(&self) -> &GpuTilePool {
        &self.tile_pool
    }

    pub fn tile_pool_mut(&mut self) -> &mut GpuTilePool {
        &mut self.tile_pool
    }

    pub fn gpu_pool_stats(&self) -> GpuPoolStats {
        let mut stats = self.tile_pool.stats();
        let comp_bytes = self.compositor.total_compositor_vram_bytes();
        let stroke_bytes = self.brush_engine.stroke_pools_vram_bytes();
        stats.used_bytes = stats
            .used_bytes
            .saturating_add(comp_bytes)
            .saturating_add(stroke_bytes);
        stats.capacity_bytes = self
            .vram_budget_bytes
            .max(stats.capacity_bytes.saturating_add(comp_bytes));
        stats
    }

    /// Total estimated VRAM bytes currently allocated across tile pool, compositor targets/caches,
    /// and brush / natural-paint working pools.
    pub fn total_allocated_vram_bytes(&self) -> u64 {
        self.gpu_pool_stats().used_bytes
    }

    pub fn compositor_vram_bytes(&self) -> u64 {
        self.compositor.total_compositor_vram_bytes()
    }

    pub fn color_atlas_evictions(&self) -> u64 {
        self.tile_pool.color_atlas_evictions()
    }

    pub fn color_atlas_grows(&self) -> u64 {
        self.tile_pool.color_atlas_grows()
    }

    pub fn validation_error_count(&self) -> u64 {
        self.validation_error_count.load(Ordering::Relaxed)
    }

    pub fn live_merge_bg_cache_stats(&self) -> (u64, u64) {
        self.compositor.live_merge_bg_cache_stats()
    }

    pub fn tree_cache_stats(&self) -> (u64, u64) {
        self.compositor.tree_cache_stats()
    }

    /// Returns true if an active selection needs an idle marching-ants tick (~18 Hz) at `now_ms`.
    pub fn should_redraw_marching_ants_idle(&self, now_ms: f64) -> bool {
        self.selection_overlay.should_redraw_ants_idle(now_ms)
    }

    pub fn mark_marching_ants_rendered(&mut self, now_ms: f64) {
        self.selection_overlay.mark_ants_rendered(now_ms);
    }

    pub fn last_composite_scissor(&self) -> Option<ScissorRect> {
        self.compositor.last_composite_scissor()
    }

    pub fn doc_mask_rebuilds(&self) -> u64 {
        self.compositor.doc_mask_rebuilds()
    }

    pub fn selection_vp_mask_rebuilds(&self) -> u64 {
        self.selection_overlay.vp_mask_rebuilds()
    }

    pub fn vram_budget_bytes(&self) -> u64 {
        self.vram_budget_bytes
    }

    pub fn set_vram_budget(&mut self, budget_bytes: u64) {
        let clamped = budget_bytes.max(16 * 512 * 1024);
        if clamped != self.vram_budget_bytes {
            self.vram_budget_bytes = clamped;
            let comp_vram = self.compositor.total_compositor_vram_bytes();
            let pool_budget = clamped
                .saturating_sub(comp_vram)
                .max((clamped / 2).max(16 * 512 * 1024));
            self.tile_pool = GpuTilePool::new(&self.device, pool_budget);
            self.compositor.invalidate_all_caches();
        }
    }

    pub fn flush_gpu_pool(&mut self) {
        self.tile_pool.flush_all();
        self.compositor.invalidate_all_caches();
        self.brush_engine.shrink_pools_if_oversized(&self.device, true);
    }

    /// Uploads (or clears) the brush-tip silhouette SDF the GPU cursor draws when
    /// `CursorConfig::use_tip_shape` is set.
    pub fn set_cursor_shape(&mut self, shape: Option<&crate::types::CursorShape>) {
        let Some(shape) = shape else {
            self.cursor_shape = None;
            return;
        };
        let (w, h) = (shape.width, shape.height);
        if w == 0 || h == 0 || w > 1024 || h > 1024 || shape.sdf.len() != (w * h) as usize {
            self.cursor_shape = None;
            return;
        }
        let distances: Vec<f32> = shape.sdf.iter().map(|&q| q as f32 / 16.0).collect();
        let texture = create_cursor_sdf_texture(&self.device, &self.queue, w, h, &distances);
        let bind_group = create_cursor_bind_group(
            &self.device,
            &self.cursor_bgl,
            &self.cursor_uniform_buf,
            &texture,
            &self.cursor_sampler,
        );
        let sanitize = |v: f32| if v.is_finite() { v.clamp(0.05, 1.0) } else { 1.0 };
        self.cursor_shape = Some(CursorShapeGpu {
            _texture: texture,
            bind_group,
            content_scale: [sanitize(shape.content_scale[0]), sanitize(shape.content_scale[1])],
        });
    }

    /// Sets the live cursor rotation (canvas-space degrees) tracked from pointer input.
    pub fn set_cursor_dynamic_angle(&mut self, angle_deg: f32) {
        self.cursor_dynamic_angle_deg = if angle_deg.is_finite() { angle_deg } else { 0.0 };
    }

    /// Configures optional pro GPU cursor features (center dot, crosshair, direction tick).
    pub fn set_cursor_pro_options(&mut self, options: CursorProOptions) {
        self.cursor_pro_options = options;
    }

    pub fn cursor_pro_options(&self) -> CursorProOptions {
        self.cursor_pro_options
    }

    /// Sets or clears the Pull-String / Lazy-Mouse tether anchor point (viewport-local physical px).
    pub fn set_cursor_tether(&mut self, anchor_local_phys: Option<(f32, f32)>) {
        self.cursor_tether_anchor_phys = anchor_local_phys
            .filter(|(x, y)| x.is_finite() && y.is_finite());
    }

    pub fn cursor_tether(&self) -> Option<(f32, f32)> {
        self.cursor_tether_anchor_phys
    }

    /// Builds the cursor uniform block and returns the bind group the cursor pass should use.
    fn prepare_cursor_uniforms(
        &self,
        cursor_cfg: &CursorConfig,
        camera: &CameraState,
        vp_size_phys: [f32; 2],
        center_phys: (f32, f32),
        dpr: f32,
        visible: bool,
    ) -> &wgpu::BindGroup {
        let shape = self
            .cursor_shape
            .as_ref()
            .filter(|_| cursor_cfg.use_tip_shape && !cursor_cfg.is_square);
        let safe_dpr = dpr.max(1.0);
        let diam_css = (cursor_cfg.size * camera.zoom.max(0.01)).max(2.0);
        let shape_cfg = CursorConfig {
            use_tip_shape: shape.is_some(),
            ..*cursor_cfg
        };
        let (w_css, h_css) = cursor_extent_css(&shape_cfg, diam_css);
        let total_angle_rad =
            compute_cursor_total_angle_rad(cursor_cfg, camera, self.cursor_dynamic_angle_deg);

        let mut pro_flags = 0u32;
        if self.cursor_pro_options.show_center_dot {
            pro_flags |= 1u32;
        }
        if self.cursor_pro_options.show_crosshair {
            pro_flags |= 2u32;
        }
        let show_tick = self.cursor_pro_options.show_direction_tick.unwrap_or(
            cursor_cfg.rotation_source != crate::types::CursorRotationSource::None
                && !cursor_cfg.is_square,
        );
        if show_tick {
            pro_flags |= 4u32;
        }
        let tether_anchor = if let Some((tx, ty)) = self.cursor_tether_anchor_phys {
            pro_flags |= 8u32;
            [tx, ty]
        } else {
            [center_phys.0, center_phys.1]
        };

        let uniforms = CursorUniforms {
            viewport_size_phys: vp_size_phys,
            center_phys: [center_phys.0, center_phys.1],
            half_extents_phys: [
                (w_css * 0.5 * safe_dpr).max(1.0),
                (h_css * 0.5 * safe_dpr).max(1.0),
            ],
            angle_rad: total_angle_rad,
            dpr: safe_dpr,
            is_square: u32::from(cursor_cfg.is_square),
            visible: u32::from(visible),
            use_shape: u32::from(shape.is_some()),
            pro_flags,
            flip: [
                if camera.flip_x { -1.0 } else { 1.0 },
                if camera.flip_y { -1.0 } else { 1.0 },
            ],
            shape_content_scale: shape.map_or([1.0, 1.0], |s| s.content_scale),
            tether_anchor_phys: tether_anchor,
            pro_params: [
                self.cursor_pro_options.center_dot_min_radius_css.max(4.0) * safe_dpr,
                4.5 * safe_dpr,
            ],
        };
        self.queue
            .write_buffer(&self.cursor_uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        shape.map_or(&self.cursor_bind_group, |s| &s.bind_group)
    }

    pub fn compositor(&self) -> &WgpuCompositor {
        &self.compositor
    }

    pub fn compositor_mut(&mut self) -> &mut WgpuCompositor {
        &mut self.compositor
    }

    pub fn set_camera_navigating(&mut self, active: bool) {
        self.compositor.set_camera_navigating(active);
    }

    pub fn stack_cache_stats(&self) -> StackCacheStats {
        self.compositor.stack_cache_stats()
    }

    pub fn invalidate_compositor_cache(&mut self) {
        self.compositor.invalidate_all_caches();
    }

    pub fn set_selection_brush_stroke(&mut self, active: bool) {
        self.brush_engine.set_selection_brush_stroke(active);
    }

    pub fn clear_live_stroke(&mut self) {
        self.compositor.clear_live_stroke();
        self.brush_engine.set_selection_brush_stroke(false);
        self.brush_engine.clear_stroke();
        self.brush_engine
            .shrink_pools_if_oversized(&self.device, false);
    }

    pub fn brush_engine(&self) -> &GpuBrushEngine {
        &self.brush_engine
    }

    pub fn brush_engine_mut(&mut self) -> &mut GpuBrushEngine {
        &mut self.brush_engine
    }

    /// Resolves tip layer count & natural aspect ratio for a brush configuration so
    /// `StrokeDabEmitter` steps and cycles sub-tips accurately.
    pub fn resolve_brush_tip_metrics(&mut self, brush: &NativeBrushConfig) -> (usize, f32) {
        let (_, arr) = self.brush_engine.tip_cache.resolve_tip_set(
            &self.device,
            &self.queue,
            brush.tip_key.as_deref(),
            &brush.sub_tip_keys,
        );
        (arr.layer_count.max(1) as usize, arr.aspect_w_over_h)
    }

    pub fn upload_brush_texture(
        &mut self,
        hash: String,
        kind: BrushTextureKind,
        is_png: bool,
        width: u32,
        height: u32,
        data: Vec<u8>,
    ) -> Result<(), String> {
        if is_png {
            self.brush_engine
                .upload_texture_png(&self.device, &self.queue, hash, kind, &data)?;
            Ok(())
        } else {
            self.brush_engine.upload_texture_rgba8(
                &self.device,
                &self.queue,
                hash,
                kind,
                width,
                height,
                data,
            )
        }
    }

    pub fn begin_gpu_stroke(
        &mut self,
        doc_width: u32,
        doc_height: u32,
        mono_1bit: bool,
        brush: NativeBrushConfig,
        stroke_rand_offset: [f32; 2],
    ) {
        self.brush_engine.begin_stroke(
            doc_width,
            doc_height,
            mono_1bit,
            brush,
            stroke_rand_offset,
        );
    }

    pub fn touched_stroke_coords(&self) -> Vec<TileCoord> {
        self.brush_engine.touched_tile_coords()
    }

    pub fn stamp_gpu_stroke_dabs(
        &mut self,
        primary_dabs: &[GpuBrushDab],
        secondary_dabs: &[GpuBrushDab],
    ) -> Vec<TileCoord> {
        self.brush_engine
            .stamp_dabs(&self.device, &self.queue, primary_dabs, secondary_dabs)
    }

    /// Commits all touched sparse GPU stroke tiles directly into `GpuTilePool` LOD 0 slots
    /// and returns packed RGBA8 bytes for `SparseLayerGrid` + CoW Undo.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_gpu_stroke_to_layer(
        &mut self,
        doc_id: &str,
        layer_id: &str,
        layer_grid: &SparseLayerGrid,
        scratch: Option<&dyn ScratchBackend>,
        alpha_locked: bool,
        mono_layer: bool,
    ) -> Result<CommittedTileBatch, String> {
        self.tile_pool.begin_frame();
        let res = self.brush_engine.commit_to_layer_pool(
            &self.device,
            &self.queue,
            &mut self.tile_pool,
            doc_id,
            layer_id,
            layer_grid,
            scratch,
            alpha_locked,
            mono_layer,
        );
        self.brush_engine
            .shrink_pools_if_oversized(&self.device, false);
        res
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_gpu_stroke_to_layer_with_selection(
        &mut self,
        doc_id: &str,
        layer_id: &str,
        layer_grid: &SparseLayerGrid,
        selection: Option<&crate::selection::SparseSelectionMask>,
        scratch: Option<&dyn ScratchBackend>,
        alpha_locked: bool,
        mono_layer: bool,
    ) -> Result<CommittedTileBatch, String> {
        self.tile_pool.begin_frame();
        self.selection_overlay
            .sync_from_mask(&self.device, &self.queue, selection);
        let res = self.brush_engine.commit_to_layer_pool_with_selection(
            &self.device,
            &self.queue,
            &mut self.tile_pool,
            doc_id,
            layer_id,
            layer_grid,
            scratch,
            alpha_locked,
            mono_layer,
            Some(&self.selection_overlay),
        );
        self.brush_engine
            .shrink_pools_if_oversized(&self.device, false);
        res
    }

    pub fn readback_stroke_alpha_tiles(&mut self) -> Result<Vec<(TileCoord, Vec<u8>)>, String> {
        self.tile_pool.begin_frame();
        self.brush_engine
            .readback_stroke_alpha_tiles(&self.device, &self.queue, &mut self.tile_pool)
    }

    // ========================================================================
    // Phase 6 GPU Liquify, 5-Mode Transform/Warp, Tool Preview & Collab Drafts
    // ========================================================================

    pub fn liquify_begin(
        &mut self,
        doc: &Document,
        multi_layer: bool,
        explicit_layer_ids: Option<&[String]>,
    ) -> Result<Vec<String>, String> {
        self.liquify_engine
            .begin_session(&self.device, doc, multi_layer, explicit_layer_ids)
    }

    pub fn liquify_step(
        &mut self,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        step: LiquifyStepParams,
    ) -> Result<RectI32, String> {
        self.tile_pool.begin_frame();
        self.selection_overlay
            .sync_from_mask(&self.device, &self.queue, doc.selection.as_ref());
        self.liquify_engine.apply_step(
            &self.device,
            &self.queue,
            &mut self.tile_pool,
            doc,
            scratch,
            Some(&self.selection_overlay),
            step,
        )
    }

    pub fn liquify_commit(
        &mut self,
        doc: &mut Document,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<(Vec<String>, RectI32), String> {
        self.tile_pool.begin_frame();
        let res = self.liquify_engine.commit_session(
            &self.device,
            &self.queue,
            &mut self.tile_pool,
            doc,
            scratch,
        );
        self.compositor.invalidate_all_caches();
        res
    }

    pub fn liquify_cancel(&mut self) {
        self.liquify_engine.cancel_session();
        self.compositor.invalidate_all_caches();
    }

    pub fn liquify_engine(&self) -> &GpuLiquifyEngine {
        &self.liquify_engine
    }

    pub fn transform_begin(
        &mut self,
        doc: &mut Document,
        mode: TransformMode,
        explicit_layer_ids: Option<&[String]>,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<TransformSessionSnapshot, String> {
        let snap = self.transform_engine.begin_session(
            &self.device,
            &self.queue,
            doc,
            mode,
            explicit_layer_ids,
            scratch,
        )?;
        self.compositor.invalidate_all_caches();
        Ok(snap)
    }

    pub fn transform_update(
        &mut self,
        payload: TransformUpdatePayload,
    ) -> Result<TransformSessionSnapshot, String> {
        self.transform_engine.update_state(payload)
    }

    pub fn transform_switch_mode(
        &mut self,
        next_mode: TransformMode,
    ) -> Result<TransformSessionSnapshot, String> {
        self.transform_engine
            .switch_mode(&self.device, &self.queue, next_mode)
    }

    pub fn transform_commit(
        &mut self,
        doc: &mut Document,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<TransformCommitResult, String> {
        let res = self.transform_engine.commit_session(doc, scratch)?;
        self.compositor.invalidate_all_caches();
        Ok(res)
    }

    pub fn transform_cancel(&mut self, doc: Option<&mut Document>) {
        self.transform_engine.cancel_session(doc);
        self.compositor.invalidate_all_caches();
    }

    pub fn transform_engine(&self) -> &GpuTransformEngine {
        &self.transform_engine
    }

    pub fn set_tool_preview_rgba8(
        &mut self,
        rect: RectI32,
        rgba: &[u8],
        opacity: f32,
        replaced_layer_id: Option<String>,
    ) {
        self.tool_preview.set_rgba8_preview(
            &self.device,
            &self.queue,
            rect,
            rgba,
            opacity,
            replaced_layer_id,
        );
        self.compositor.invalidate_all_caches();
    }

    pub fn clear_tool_preview(&mut self) {
        if self.tool_preview.is_active() {
            self.tool_preview.clear();
            self.compositor.invalidate_all_caches();
        }
    }

    pub fn remote_stroke_start(&mut self, params: RemoteStrokeStartParams) {
        self.remote_drafts.start_stroke(params);
    }

    pub fn remote_stroke_chunk(
        &mut self,
        peer_id: &str,
        stroke_id: &str,
        points: &[RemoteStrokePoint],
    ) {
        self.remote_drafts
            .push_chunk(&self.device, &self.queue, peer_id, stroke_id, points);
    }

    pub fn remote_stroke_finish(&mut self, peer_id: &str, stroke_id: &str, expected_tiles: u32) {
        self.remote_drafts
            .finish_stroke(peer_id, stroke_id, expected_tiles);
    }

    pub fn remote_stroke_dispose(&mut self, peer_id: &str, stroke_id: &str) {
        self.remote_drafts.dispose_stroke(peer_id, stroke_id);
    }

    pub fn remote_peer_dispose(&mut self, peer_id: &str) {
        self.remote_drafts.dispose_peer(peer_id);
    }

    pub fn remote_notify_tile_delta(&mut self, layer_id: &str) {
        self.remote_drafts.notify_tile_delta_landed(layer_id);
    }

    pub fn remote_drafts(&self) -> &RemotePeerDraftManager {
        &self.remote_drafts
    }

    // ========================================================================
    // Phase 5 Natural Paint, Ribbon, Impasto, Mask & Preview GPU Forwarding
    // ========================================================================

    pub fn resolve_ribbon_tip_dims(&mut self, brush: &NativeBrushConfig) -> (u32, u32, usize) {
        self.brush_engine
            .resolve_tip_dims(&self.device, &self.queue, brush)
    }

    pub fn stamp_gpu_ribbon_vertices(
        &mut self,
        primary_verts: &[RibbonVertex],
        secondary_verts: &[RibbonVertex],
        clear_existing: bool,
    ) -> Vec<TileCoord> {
        self.brush_engine.stamp_ribbon_vertices(
            &self.device,
            &self.queue,
            primary_verts,
            secondary_verts,
            clear_existing,
        )
    }

    pub fn begin_natural_paint_stroke(
        &mut self,
        doc_id: &str,
        layer_id: &str,
        doc_width: u32,
        doc_height: u32,
        brush: NativeBrushConfig,
    ) {
        self.brush_engine.begin_natural_paint_stroke(
            &self.device,
            &self.queue,
            doc_id,
            layer_id,
            doc_width,
            doc_height,
            brush,
        );
    }

    #[allow(clippy::type_complexity)]
    pub fn dispatch_natural_paint_capsules(
        &mut self,
        doc: &Document,
        active_layer: &LayerNode,
        capsules: &[GpuBristleCapsule],
        scratch: Option<&dyn ScratchBackend>,
    ) -> (Vec<TileCoord>, Option<(f32, f32, f32, f32)>) {
        self.tile_pool.begin_frame();
        self.selection_overlay
            .sync_from_mask(&self.device, &self.queue, doc.selection.as_ref());
        self.brush_engine.dispatch_natural_paint_capsules_with_selection(
            &self.device,
            &self.queue,
            &mut self.tile_pool,
            doc,
            active_layer,
            capsules,
            scratch,
            Some(&self.selection_overlay),
        )
    }

    #[inline]
    pub fn set_natural_paint_stroke_rand_offset(&mut self, offset: [f32; 2]) {
        self.brush_engine
            .set_natural_paint_stroke_rand_offset(offset);
    }

    #[allow(clippy::type_complexity)]
    pub fn dispatch_color_mixing_dabs(
        &mut self,
        doc: &Document,
        active_layer: &LayerNode,
        dabs: &[GpuBrushDab],
        scratch: Option<&dyn ScratchBackend>,
    ) -> (Vec<TileCoord>, Option<(f32, f32, f32, f32)>) {
        self.dispatch_color_mixing_dabs_with_secondary(doc, active_layer, dabs, &[], scratch)
    }

    #[allow(clippy::type_complexity)]
    pub fn dispatch_color_mixing_dabs_with_secondary(
        &mut self,
        doc: &Document,
        active_layer: &LayerNode,
        dabs: &[GpuBrushDab],
        secondary_dabs: &[GpuBrushDab],
        scratch: Option<&dyn ScratchBackend>,
    ) -> (Vec<TileCoord>, Option<(f32, f32, f32, f32)>) {
        self.tile_pool.begin_frame();
        self.selection_overlay
            .sync_from_mask(&self.device, &self.queue, doc.selection.as_ref());
        self.brush_engine
            .dispatch_color_mixing_dabs_with_dual_and_selection(
                &self.device,
                &self.queue,
                &mut self.tile_pool,
                doc,
                active_layer,
                dabs,
                secondary_dabs,
                scratch,
                Some(&self.selection_overlay),
            )
    }

    pub fn commit_natural_paint_to_layer(
        &mut self,
    ) -> Result<CommittedNaturalPaintBatch, String> {
        self.tile_pool.begin_frame();
        let res = self.brush_engine
            .commit_natural_paint_to_layer(&self.device, &self.queue, &mut self.tile_pool);
        self.brush_engine
            .shrink_pools_if_oversized(&self.device, false);
        res
    }

    pub fn clean_dirty_brush(&mut self, preset_key: Option<&str>) {
        self.brush_engine.clean_dirty_brush(preset_key);
    }

    /// Renders an authentic GPU S-curve brush preview (`width × height`, straight RGBA8) using
    /// the exact same native DX12 brush engine (Stamp, Ribbon, BristleRibbon, Impasto, Dual Brush,
    /// Color Mixing, Paper Grain, Wet Edge)!
    pub fn render_brush_preview_rgba8(
        &mut self,
        brush: &NativeBrushConfig,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let w = width.clamp(32, 1024);
        let h = height.clamp(16, 512);
        let mut preview_brush = brush.clone();
        // Clamp preview brush diameter gracefully so huge 250px brushes fit cleanly inside the card!
        let max_prev_size = (h as f32 * 0.56).max(6.0);
        if preview_brush.size > max_prev_size {
            preview_brush.size = max_prev_size;
        }
        // Use dark ink on transparent preview card for pure white / eraser brushes so shape is visible
        if preview_brush.is_effective_eraser() {
            preview_brush.is_eraser = false;
            preview_brush.is_transparent_ink = false;
            preview_brush.brush_combine_mode = crate::brush::CspBrushCombineMode::Normal;
            preview_brush.fg_color = [0.42, 0.45, 0.52];
        } else {
            preview_brush.fg_color = [0.92, 0.93, 0.96];
        }
        // Always clean preview brush state and use a dedicated ephemeral preset key
        preview_brush.preset_key = Some("__preview__".to_string());
        if let Some(ref mut np) = preview_brush.natural_paint {
            np.auto_clean = true;
        }

        // Build an ephemeral 1-layer Rust Document for the S-curve preview
        let mut doc = Document::new_blank(
            "__brush_preview_doc__",
            "Brush Preview",
            CanvasDimensions {
                width: w,
                height: h,
                dpi: 72,
            },
            CanvasColorMode::Color,
            "transparent",
            60.0,
            1,
        );
        // Remove solid white background so preview PNG has clean alpha transparency
        doc.layers.retain(|l| !Document::is_background_layer_id(&l.meta.id));
        if doc.layers.is_empty() {
            let _ = doc.add_layer(
                crate::document::LayerNodeMeta::new_raster("preview-layer", "Preview"),
                None,
                true,
                false,
            );
        }
        let doc_id = doc.id.clone();
        let layer_id = doc.layers[0].meta.id.clone();
        doc.active_layer_id = Some(layer_id.clone());

        // Pure blenders (smudge / chalk blender / tortillon / sfumato mop with amountOfPaint < 0.08)
        // carry little or no fresh paint of their own, so stroking an empty transparent layer yields
        // blank alpha. Seed a clean two-tone tapered pigment ribbon across the card center first so
        // the S-curve visibly demonstrates the brush's exact smear, Gaussian soften, or chalk tooth!
        let is_pure_blender = (preview_brush.is_color_mixing_stamp_brush()
            && preview_brush.amount_of_paint < 0.08)
            || (preview_brush.is_natural_paint_brush()
                && (preview_brush.mixing_mode == crate::brush::NaturalMixingMode::Smear
                    || preview_brush.amount_of_paint < 0.08));
        if is_pure_blender {
            let mut swab = vec![0u8; (w as usize) * (h as usize) * 4];
            let pad_swab_x = (w as f32 * 0.12).max(8.0);
            let span_swab_x = (w as f32 - pad_swab_x * 2.0).max(8.0);
            let mid_swab_y = h as f32 * 0.5;
            let wave_amp = (h as f32 * 0.14).max(2.0);
            let sigma_y = (h as f32 * 0.20).max(3.5);
            let smooth01 = |e0: f32, e1: f32, x: f32| -> f32 {
                let t = ((x - e0) / (e1 - e0).max(1e-5)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            };
            for py in 0..h {
                let fy = py as f32 + 0.5;
                for px in 0..w {
                    let fx = px as f32 + 0.5;
                    let u = (fx - pad_swab_x) / span_swab_x;
                    if u <= -0.04 || u >= 1.04 {
                        continue;
                    }
                    // Soft organic tapered cloud counter-waving across the blender S-curve
                    // (zero boxy horizontal bar edges!)
                    let cy = mid_swab_y + (u * std::f32::consts::TAU).sin() * wave_amp;
                    let dy = (fy - cy) / sigma_y;
                    let vy = (-dy * dy * 1.15).exp();
                    let vx = smooth01(0.0, 0.22, u) * (1.0 - smooth01(0.78, 1.0, u));
                    let a = (vx * vy * 0.90).clamp(0.0, 1.0);
                    if a <= 0.008 {
                        continue;
                    }
                    // High-contrast two-tone pigment seam (warm chalk cream <-> cool slate blue)
                    // sliced cleanly by the S-curve so chalk tooth drag, Gaussian sfumato melt,
                    // and directional bristle smears read immediately on the brush card!
                    let slant = u + (fy - mid_swab_y) / (w as f32).max(1.0) * 0.45;
                    let right_side = smooth01(0.45, 0.51, slant);
                    let r = 0.96 + (0.34 - 0.96) * right_side;
                    let g = 0.93 + (0.42 - 0.93) * right_side;
                    let b = 0.88 + (0.56 - 0.88) * right_side;
                    let off = ((py * w + px) * 4) as usize;
                    swab[off] = (r * 255.0 + 0.5) as u8;
                    swab[off + 1] = (g * 255.0 + 0.5) as u8;
                    swab[off + 2] = (b * 255.0 + 0.5) as u8;
                    swab[off + 3] = (a * 255.0 + 0.5) as u8;
                }
            }
            if let Some(layer) = doc.layer_mut(&layer_id) {
                let _ = layer.grid.write_rgba8_rect(
                    &swab,
                    RectI32::new(0, 0, w, h),
                    128,
                    None,
                );
            }
        }

        // Generate smooth pressure-tapered S-curve points across the preview strip,
        // honoring the pen's custom pressure sensitivity (curve, gamma, input range, min size).
        let preview_pressure_lut = preview_brush
            .effective_pressure_curve()
            .map(crate::stroke::CompiledCurveLut::compile);
        let steps = 48usize;
        let pad_x = (w as f32 * 0.10).max(8.0);
        let span_x = (w as f32 - pad_x * 2.0).max(16.0);
        let mid_y = h as f32 * 0.5;
        let amp_y = (h as f32 * 0.28).max(4.0);
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = pad_x + span_x * t;
            let y = mid_y - (t * std::f32::consts::TAU).sin() * amp_y;
            let raw_p = (t * std::f32::consts::PI)
                .sin()
                .max(0.0)
                .powf(0.65)
                .clamp(0.08, 1.0);
            let cal_p = crate::stroke::apply_pen_pressure_input_calibration(
                raw_p,
                preview_brush.pressure_input_min,
                preview_brush.pressure_input_max,
                preview_brush.pressure_curve_gamma,
            );
            let width = crate::stroke::calculate_stroke_width(
                cal_p,
                preview_brush.size,
                preview_brush.use_pressure,
                preview_brush.min_size_factor,
                1.0,
                preview_pressure_lut.as_ref(),
            );
            pts.push(StrokePoint {
                x: x as f64,
                y: y as f64,
                pressure: cal_p,
                width,
                tilt_x: 0.0,
                tilt_y: 0.0,
                twist: 0.0,
                velocity: 0.4,
                timestamp_ms: i as f64 * 4.0,
                is_corner: false,
            });
        }

        // Save any active stroke state? Preview only runs when user opens Brush Library (no active stroke).
        let was_active = self.brush_engine.is_active();
        if was_active {
            return Err("Cannot render brush preview during active stroke".to_string());
        }

        // Guaranteed cleanup scope: even if any `?` step fails mid-preview, always reset live
        // stroke state, invalidate ephemeral preview tiles, and clean the preview brush reservoir!
        let res = (|| -> Result<(u32, u32, Vec<u8>), String> {
            if preview_brush.is_natural_paint_brush() {
                let mut sim = BristleRibbonSimulator::new(&preview_brush, 0x51A0_1234);
                let mut caps = Vec::with_capacity(512);
                sim.step_points(&pts, &preview_brush, &mut caps);
                self.begin_natural_paint_stroke(&doc.id, &layer_id, w, h, preview_brush.clone());
                if let Some(layer) = doc.layer(&layer_id).cloned() {
                    let _ = self.dispatch_natural_paint_capsules(&doc, &layer, &caps, None);
                }
                let batch = self.commit_natural_paint_to_layer()?;
                if let Some(layer) = doc.layer_mut(&layer_id) {
                    let empty_snap = HashMap::new();
                    let _ = layer
                        .grid
                        .apply_gpu_committed_tiles(&layer_id, batch.color_tiles, &empty_snap, 128);
                    if !batch.impasto_tiles.is_empty() {
                        let _ = layer.grid.apply_gpu_committed_impasto_tiles(
                            &layer_id,
                            batch.impasto_tiles,
                            &empty_snap,
                        );
                        layer.meta.impasto_light = preview_brush.impasto_layer_light();
                    }
                }
            } else if preview_brush.is_ribbon_brush() {
                let (tw, th, sub_c) = self.resolve_ribbon_tip_dims(&preview_brush);
                let mut rb = RibbonMeshBuilder::new(tw, th, sub_c, 0x51A0_5678);
                let mut verts = Vec::with_capacity(512);
                rb.push_points(&pts, &preview_brush, &mut verts);
                rb.finish(&preview_brush, &mut verts);
                self.begin_gpu_stroke(w, h, false, preview_brush.clone(), [0.0, 0.0]);
                let _ = self.stamp_gpu_ribbon_vertices(&verts, &[], false);
                if let Some(layer) = doc.layer_mut(&layer_id) {
                    let batch = self.commit_gpu_stroke_to_layer(
                        &doc_id,
                        &layer_id,
                        &layer.grid,
                        None,
                        false,
                        false,
                    )?;
                    let empty_snap = HashMap::new();
                    let _ = layer
                        .grid
                        .apply_gpu_committed_tiles(&layer_id, batch.tiles, &empty_snap, 128);
                }
                self.clear_live_stroke();
            } else if preview_brush.is_color_mixing_stamp_brush() {
                let metrics = self.resolve_brush_tip_metrics(&preview_brush);
                let mut emitter = StrokeDabEmitter::new(preview_brush.clone(), 0x51A0_9999, metrics.0, metrics.1);
                let mut sec_emitter = preview_brush.build_secondary_brush_config().map(|sc| {
                    let sm = self.resolve_brush_tip_metrics(&sc);
                    StrokeDabEmitter::new(sc, 0x51A0_AAAA, sm.0, sm.1)
                });
                let segs = polyline_to_bezier_segments(&pts, 0.0);
                let mut dabs = Vec::with_capacity(256);
                let mut s_dabs = Vec::with_capacity(256);
                emitter.emit_initial_point(&pts[0], None, 0.0, &mut dabs);
                if let Some(ref mut se) = sec_emitter {
                    se.emit_initial_point(&pts[0], None, 0.0, &mut s_dabs);
                }
                for seg in &segs {
                    emitter.emit_segment(seg, None, 0.0, &mut dabs);
                    if let Some(ref mut se) = sec_emitter {
                        se.emit_segment(seg, None, 0.0, &mut s_dabs);
                    }
                }
                self.begin_natural_paint_stroke(&doc.id, &layer_id, w, h, preview_brush.clone());
                self.set_natural_paint_stroke_rand_offset(emitter.stroke_grain_offset);
                if let Some(layer) = doc.layer(&layer_id).cloned() {
                    let _ = self.dispatch_color_mixing_dabs_with_secondary(
                        &doc, &layer, &dabs, &s_dabs, None,
                    );
                }
                let batch = self.commit_natural_paint_to_layer()?;
                if let Some(layer) = doc.layer_mut(&layer_id) {
                    let empty_snap = HashMap::new();
                    let _ = layer
                        .grid
                        .apply_gpu_committed_tiles(&layer_id, batch.color_tiles, &empty_snap, 128);
                }
            } else {
                let metrics = self.resolve_brush_tip_metrics(&preview_brush);
                let mut emitter = StrokeDabEmitter::new(preview_brush.clone(), 0x51A0_7777, metrics.0, metrics.1);
                let mut sec_emitter = preview_brush.build_secondary_brush_config().map(|sc| {
                    let sm = self.resolve_brush_tip_metrics(&sc);
                    StrokeDabEmitter::new(sc, 0x51A0_8888, sm.0, sm.1)
                });
                let segs = polyline_to_bezier_segments(&pts, 0.0);
                let mut p_dabs = Vec::with_capacity(256);
                let mut s_dabs = Vec::with_capacity(256);
                emitter.emit_initial_point(&pts[0], None, 0.0, &mut p_dabs);
                if let Some(ref mut se) = sec_emitter {
                    se.emit_initial_point(&pts[0], None, 0.0, &mut s_dabs);
                }
                for seg in &segs {
                    emitter.emit_segment(seg, None, 0.0, &mut p_dabs);
                    if let Some(ref mut se) = sec_emitter {
                        se.emit_segment(seg, None, 0.0, &mut s_dabs);
                    }
                }
                self.begin_gpu_stroke(w, h, false, preview_brush.clone(), emitter.stroke_grain_offset);
                let _ = self.stamp_gpu_stroke_dabs(&p_dabs, &s_dabs);
                if let Some(layer) = doc.layer_mut(&layer_id) {
                    let batch = self.commit_gpu_stroke_to_layer(
                        &doc_id,
                        &layer_id,
                        &layer.grid,
                        None,
                        false,
                        false,
                    )?;
                    let empty_snap = HashMap::new();
                    let _ = layer
                        .grid
                        .apply_gpu_committed_tiles(&layer_id, batch.tiles, &empty_snap, 128);
                }
                self.clear_live_stroke();
            }

            // Flatten preview document on DX12 (including live Impasto 3D relief lighting!)
            let opts = FlattenOptions {
                fill_white_background: false,
                show_checkerboard: false,
                ..Default::default()
            };
            self.render_document_flattened(&doc, None, &opts)
        })();

        self.clear_live_stroke();
        self.tile_pool.invalidate_document(&doc_id);
        self.clean_dirty_brush(Some("__preview__"));
        res
    }

    /// Re-renders user-drawn Brush Studio scratchpad strokes on DX12 with the live-edited
    /// [`NativeBrushConfig`] (full fidelity for Size, Pressure Curve, Stabilization, Taper,
    /// Dual Brush, Grain/Texture, Natural Paint Bristles, Color Mixing, Wet Edge, and Impasto).
    pub fn render_scratchpad_preview_rgba8(
        &mut self,
        brush: &NativeBrushConfig,
        strokes: &[crate::types::ScratchpadStrokeInput],
        width: u32,
        height: u32,
        global_pressure_curve: &crate::stroke::GlobalPressureCurve,
        global_pressure_lut: Option<&crate::stroke::CompiledCurveLut>,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let w = width.clamp(32, 1024);
        let h = height.clamp(32, 1024);

        if strokes.is_empty() {
            return Ok((w, h, vec![0u8; (w as usize) * (h as usize) * 4]));
        }

        if self.brush_engine.is_active() {
            return Err("Cannot render scratchpad preview during active stroke".to_string());
        }

        let mut doc = Document::new_blank(
            "__studio_scratchpad_doc__",
            "Brush Studio Scratchpad",
            CanvasDimensions {
                width: w,
                height: h,
                dpi: 72,
            },
            CanvasColorMode::Color,
            "transparent",
            60.0,
            1,
        );
        doc.layers
            .retain(|l| !Document::is_background_layer_id(&l.meta.id));
        if doc.layers.is_empty() {
            let _ = doc.add_layer(
                crate::document::LayerNodeMeta::new_raster("scratchpad-layer", "Scratchpad"),
                None,
                true,
                false,
            );
        }
        let doc_id = doc.id.clone();
        let layer_id = doc.layers[0].meta.id.clone();
        doc.active_layer_id = Some(layer_id.clone());

        let brush_pressure_lut = brush
            .effective_pressure_curve()
            .map(crate::stroke::CompiledCurveLut::compile);

        // Reset ephemeral dirty brush state before replaying the scratchpad sequence
        self.clean_dirty_brush(Some("__studio_scratchpad__"));

        // Guaranteed cleanup scope so any `?` early return always clears live stroke state,
        // invalidates ephemeral scratchpad GPU tiles, and cleans the scratchpad brush reservoir!
        let res = (|| -> Result<(u32, u32, Vec<u8>), String> {
            for (stroke_idx, stroke_in) in strokes.iter().enumerate() {
                if stroke_in.points.is_empty() {
                    continue;
                }
                let mut preview_brush = brush.clone();
                preview_brush.size = preview_brush.size.clamp(0.5, 220.0);
                if preview_brush.is_effective_eraser() {
                    preview_brush.is_eraser = false;
                    preview_brush.is_transparent_ink = false;
                    preview_brush.brush_combine_mode = crate::brush::CspBrushCombineMode::Normal;
                }
                preview_brush.fg_color = [
                    stroke_in.color[0].clamp(0.0, 1.0),
                    stroke_in.color[1].clamp(0.0, 1.0),
                    stroke_in.color[2].clamp(0.0, 1.0),
                ];
                preview_brush.preset_key = Some("__studio_scratchpad__".to_string());

                let pipe_cfg = crate::stroke::StrokePipelineConfig {
                    base_size: preview_brush.size,
                    min_size_factor: preview_brush.min_size_factor,
                    use_pressure: preview_brush.use_pressure,
                    pressure_curve_gamma: preview_brush.pressure_curve_gamma,
                    brush_pressure_lut: brush_pressure_lut.clone(),
                    pressure_smoothing: preview_brush.pressure_smoothing,
                    pressure_input_min: preview_brush.pressure_input_min,
                    pressure_input_max: preview_brush.pressure_input_max,
                    ignore_global_pressure_curve: preview_brush.ignore_global_pressure_curve,
                    global_pressure_curve: global_pressure_curve.clone(),
                    global_pressure_lut: global_pressure_lut.cloned(),
                    stabilization: preview_brush.stabilization,
                    sharp_corners: preview_brush.sharp_corners,
                    post_correction: preview_brush.post_correction,
                    smoothing: preview_brush.smoothing,
                    enable_flick_taper: preview_brush.enable_flick_taper,
                    zoom: 1.0,
                    straight_ruler: None,
                    perspective_ruler: None,
                };

                let mut pipeline = crate::stroke::NativeStrokePipeline::new();
                let first = stroke_in.points[0];
                let first_ts = if first.timestamp_ms.is_finite() && first.timestamp_ms > 0.0 {
                    first.timestamp_ms
                } else {
                    0.0
                };
                let _ = pipeline.begin(
                    first.x as f64,
                    first.y as f64,
                    first.pressure,
                    first.tilt_x,
                    first.tilt_y,
                    first.twist,
                    first_ts,
                    false,
                    None,
                    pipe_cfg,
                );
                let mut last_ts = first_ts;
                for (pt_idx, pt) in stroke_in.points.iter().enumerate().skip(1) {
                    let ts = if pt.timestamp_ms.is_finite() && pt.timestamp_ms > last_ts {
                        pt.timestamp_ms
                    } else {
                        last_ts + 4.0 + (pt_idx as f64) * 0.001
                    };
                    last_ts = ts;
                    let _ = pipeline.push_move(
                        pt.x as f64,
                        pt.y as f64,
                        pt.pressure,
                        pt.tilt_x,
                        pt.tilt_y,
                        pt.twist,
                        ts,
                        false,
                    );
                }
                let end_step = pipeline.end(last_ts + 4.0);
                let pts = end_step
                    .finalized_points
                    .unwrap_or_else(|| pipeline.committed_points().to_vec());
                if pts.is_empty() {
                    continue;
                }

                let total_len: f64 = pts
                    .windows(2)
                    .map(|win| (win[1].x - win[0].x).hypot(win[1].y - win[0].y))
                    .sum();
                let exit_vel = pts.last().map(|p| p.velocity).unwrap_or(0.0);
                let seed = if stroke_in.seed != 0 {
                    stroke_in.seed
                } else {
                    0x51A0_0001u64.wrapping_add((stroke_idx as u64).wrapping_mul(0x9E37_79B9))
                };

                if preview_brush.is_natural_paint_brush() {
                    let mut sim = BristleRibbonSimulator::new(&preview_brush, seed as u32);
                    let mut caps = Vec::with_capacity(512);
                    sim.step_points(&pts, &preview_brush, &mut caps);
                    sim.flush_pending_tap(&preview_brush, &mut caps);
                    self.begin_natural_paint_stroke(&doc_id, &layer_id, w, h, preview_brush.clone());
                    if let Some(layer) = doc.layer(&layer_id).cloned() {
                        let _ = self.dispatch_natural_paint_capsules(&doc, &layer, &caps, None);
                    }
                    let batch = self.commit_natural_paint_to_layer()?;
                    if let Some(layer) = doc.layer_mut(&layer_id) {
                        let empty_snap = HashMap::new();
                        let _ = layer.grid.apply_gpu_committed_tiles(
                            &layer_id,
                            batch.color_tiles,
                            &empty_snap,
                            128,
                        );
                        if !batch.impasto_tiles.is_empty() {
                            let _ = layer.grid.apply_gpu_committed_impasto_tiles(
                                &layer_id,
                                batch.impasto_tiles,
                                &empty_snap,
                            );
                            layer.meta.impasto_light = preview_brush.impasto_layer_light();
                        }
                    }
                } else if preview_brush.is_ribbon_brush() {
                    let (tw, th, sub_c) = self.resolve_ribbon_tip_dims(&preview_brush);
                    let mut rb = RibbonMeshBuilder::new(tw, th, sub_c, seed);
                    let mut verts = Vec::with_capacity(512);
                    let segs = polyline_to_bezier_segments(&pts, 0.0);
                    let mut sampled = Vec::with_capacity(pts.len() * 2);
                    sampled.push(pts[0]);
                    for seg in &segs {
                        let chord = (seg.p3.x - seg.p0.x).hypot(seg.p3.y - seg.p0.y);
                        let steps = ((chord / 3.5).ceil() as usize).clamp(2, 16);
                        for s in 1..=steps {
                            sampled.push(seg.sample_point(s as f64 / steps as f64));
                        }
                    }
                    let _ = rb.push_points(&sampled, &preview_brush, &mut verts);
                    let _ = rb.finish(&preview_brush, &mut verts);
                    let mut sec_verts = Vec::new();
                    if let Some(scfg) = preview_brush.build_secondary_brush_config() {
                        if scfg.is_ribbon {
                            let (stw, sth, ssub) = self.resolve_ribbon_tip_dims(&scfg);
                            let mut srb =
                                RibbonMeshBuilder::new(stw, sth, ssub, seed ^ 0xA5A5_5A5A_F0F0_0F0F);
                            let _ = srb.push_points(&sampled, &scfg, &mut sec_verts);
                            let _ = srb.finish(&scfg, &mut sec_verts);
                        }
                    }
                    self.begin_gpu_stroke(w, h, false, preview_brush.clone(), [0.0, 0.0]);
                    let is_once =
                        preview_brush.ribbon_repeat_mode == crate::brush::RibbonRepeatMode::Once;
                    let _ = self.stamp_gpu_ribbon_vertices(&verts, &sec_verts, is_once);
                    if let Some(layer) = doc.layer_mut(&layer_id) {
                        let batch = self.commit_gpu_stroke_to_layer(
                            &doc_id,
                            &layer_id,
                            &layer.grid,
                            None,
                            false,
                            false,
                        )?;
                        let empty_snap = HashMap::new();
                        let _ = layer
                            .grid
                            .apply_gpu_committed_tiles(&layer_id, batch.tiles, &empty_snap, 128);
                    }
                    self.clear_live_stroke();
                } else if preview_brush.is_color_mixing_stamp_brush() {
                    let metrics = self.resolve_brush_tip_metrics(&preview_brush);
                    let mut emitter =
                        StrokeDabEmitter::new(preview_brush.clone(), seed, metrics.0, metrics.1);
                    let mut sec_emitter = preview_brush.build_secondary_brush_config().map(|sc| {
                        let sm = self.resolve_brush_tip_metrics(&sc);
                        StrokeDabEmitter::new(sc, seed ^ 0xA5A5_5A5A_F0F0_0F0F, sm.0, sm.1)
                    });
                    let mut dabs = Vec::with_capacity(256);
                    let mut s_dabs = Vec::with_capacity(256);
                    if pts.len() < 2 {
                        emitter.emit_initial_point(&pts[0], Some(total_len), exit_vel, &mut dabs);
                        if let Some(ref mut se) = sec_emitter {
                            se.emit_initial_point(&pts[0], Some(total_len), exit_vel, &mut s_dabs);
                        }
                    } else {
                        let segs = polyline_to_bezier_segments(&pts, 0.0);
                        for seg in &segs {
                            emitter.emit_segment(seg, Some(total_len), exit_vel, &mut dabs);
                            if let Some(ref mut se) = sec_emitter {
                                se.emit_segment(seg, Some(total_len), exit_vel, &mut s_dabs);
                            }
                        }
                    }
                    self.begin_natural_paint_stroke(&doc_id, &layer_id, w, h, preview_brush.clone());
                    self.set_natural_paint_stroke_rand_offset(emitter.stroke_grain_offset);
                    if let Some(layer) = doc.layer(&layer_id).cloned() {
                        let _ = self.dispatch_color_mixing_dabs_with_secondary(
                            &doc, &layer, &dabs, &s_dabs, None,
                        );
                    }
                    let batch = self.commit_natural_paint_to_layer()?;
                    if let Some(layer) = doc.layer_mut(&layer_id) {
                        let empty_snap = HashMap::new();
                        let _ = layer.grid.apply_gpu_committed_tiles(
                            &layer_id,
                            batch.color_tiles,
                            &empty_snap,
                            128,
                        );
                    }
                } else {
                    let metrics = self.resolve_brush_tip_metrics(&preview_brush);
                    let mut emitter =
                        StrokeDabEmitter::new(preview_brush.clone(), seed, metrics.0, metrics.1);
                    let mut sec_emitter = preview_brush.build_secondary_brush_config().map(|sc| {
                        let sm = self.resolve_brush_tip_metrics(&sc);
                        StrokeDabEmitter::new(sc, seed ^ 0xA5A5_5A5A_F0F0_0F0F, sm.0, sm.1)
                    });
                    let mut p_dabs = Vec::with_capacity(256);
                    let mut s_dabs = Vec::with_capacity(256);
                    if pts.len() < 2 {
                        emitter.emit_initial_point(&pts[0], Some(total_len), exit_vel, &mut p_dabs);
                        if let Some(ref mut se) = sec_emitter {
                            se.emit_initial_point(&pts[0], Some(total_len), exit_vel, &mut s_dabs);
                        }
                    } else {
                        let segs = polyline_to_bezier_segments(&pts, 0.0);
                        for seg in &segs {
                            emitter.emit_segment(seg, Some(total_len), exit_vel, &mut p_dabs);
                            if let Some(ref mut se) = sec_emitter {
                                se.emit_segment(seg, Some(total_len), exit_vel, &mut s_dabs);
                            }
                        }
                    }
                    self.begin_gpu_stroke(
                        w,
                        h,
                        false,
                        preview_brush.clone(),
                        emitter.stroke_grain_offset,
                    );
                    let _ = self.stamp_gpu_stroke_dabs(&p_dabs, &s_dabs);
                    if let Some(layer) = doc.layer_mut(&layer_id) {
                        let batch = self.commit_gpu_stroke_to_layer(
                            &doc_id,
                            &layer_id,
                            &layer.grid,
                            None,
                            false,
                            false,
                        )?;
                        let empty_snap = HashMap::new();
                        let _ = layer
                            .grid
                            .apply_gpu_committed_tiles(&layer_id, batch.tiles, &empty_snap, 128);
                    }
                    self.clear_live_stroke();
                }
            }

            let opts = FlattenOptions {
                fill_white_background: false,
                show_checkerboard: false,
                ..Default::default()
            };
            self.render_document_flattened(&doc, None, &opts)
        })();

        self.clear_live_stroke();
        self.tile_pool.invalidate_document(&doc_id);
        self.clean_dirty_brush(Some("__studio_scratchpad__"));
        res
    }

    /// Regenerates dirty LOD 1..3 compute mipmap tiles directly on GPU for `layer_id`
    /// in **ONE batched `CommandEncoder` + ONE `queue.submit`** and evicts any LOD 0 tiles
    /// that became completely transparent.
    ///
    /// Guarantees every existing sibling child tile in `grid.tiles` (and child LOD 1..2 tiles)
    /// is resident and pinned before `cs_downsample`, so evicted siblings can NEVER erase
    /// a quadrant to transparent.
    pub fn regenerate_layer_mipmaps(
        &mut self,
        doc_id: &str,
        layer_id: &str,
        grid: &mut SparseLayerGrid,
        cleared_coords: &[TileCoord],
        scratch: Option<&dyn ScratchBackend>,
    ) {
        let dirty_lods: [Vec<TileCoord>; 3] = [
            grid.dirty_lods[0].drain().collect(),
            grid.dirty_lods[1].drain().collect(),
            grid.dirty_lods[2].drain().collect(),
        ];
        self.regenerate_layer_mipmaps_from_dirty(
            doc_id,
            layer_id,
            grid,
            &dirty_lods,
            cleared_coords,
            scratch,
        );
    }

    /// Read-only-grid variant of [`Self::regenerate_layer_mipmaps`] accepting already-drained
    /// `dirty_lods` so `documents.write()` can be released BEFORE submitting mipmap GPU work.
    pub fn regenerate_layer_mipmaps_from_dirty(
        &mut self,
        doc_id: &str,
        layer_id: &str,
        grid: &SparseLayerGrid,
        dirty_lods: &[Vec<TileCoord>; 3],
        cleared_coords: &[TileCoord],
        scratch: Option<&dyn ScratchBackend>,
    ) {
        if !cleared_coords.is_empty() {
            let doc_key = self.tile_pool.intern_doc(doc_id);
            let layer_key = self.tile_pool.intern_layer(layer_id);
            for &coord in cleared_coords {
                let key = GpuTileKey {
                    doc_id: doc_key,
                    layer_id: layer_key,
                    lod: 0,
                    coord,
                };
                self.tile_pool.evict_key(&key);
            }
        }

        let doc_w = self.doc_width;
        let doc_h = self.doc_height;
        regenerate_grid_lods_batched(
            &self.device,
            &self.queue,
            &mut self.tile_pool,
            doc_id,
            layer_id,
            grid,
            doc_w,
            doc_h,
            dirty_lods,
            true,
            scratch,
        );
    }

    /// Executes headless document-space GPU flattening directly on DX12 using the warm L1 tile pool.
    pub fn render_document_flattened(
        &mut self,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        options: &FlattenOptions,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        self.compositor.render_document_flattened(
            &self.device,
            &self.queue,
            &mut self.tile_pool,
            doc,
            scratch,
            options,
        )
    }

    /// Renders a GPU-accurate per-layer thumbnail (with expression color, screentone, tint, mask).
    pub fn render_layer_thumbnail_gpu(
        &mut self,
        doc: &Document,
        layer_id: &str,
        scratch: Option<&dyn ScratchBackend>,
        max_dim: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        self.compositor.render_layer_thumbnail_gpu(
            &self.device,
            &self.queue,
            &mut self.tile_pool,
            doc,
            layer_id,
            scratch,
            max_dim,
        )
    }

    /// Reads back the headless render target (`Bgra8Unorm`) converted to straight `RGBA8`.
    pub fn readback_headless_rgba8(&self) -> Result<(u32, u32, Vec<u8>), String> {
        let OutputTarget::Headless {
            texture,
            width,
            height,
            ..
        } = &self.output
        else {
            return Err("readback_headless_rgba8 called on non-headless surface".to_string());
        };
        let w = *width;
        let h = *height;
        let raw_bpr = w * 4;
        let aligned_bpr = raw_bpr.div_ceil(256) * 256;
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-headless-readback-staging"),
            size: (aligned_bpr as u64) * (h as u64),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-headless-readback-encoder"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| "Headless readback channel closed".to_string())?
            .map_err(|e| format!("Headless readback map_async failed: {e}"))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| format!("Headless readback get_mapped_range failed: {e}"))?;
        let mut rgba = vec![0u8; (raw_bpr * h) as usize];
        for y in 0..h as usize {
            let src_row = &mapped[y * aligned_bpr as usize..y * aligned_bpr as usize + raw_bpr as usize];
            let dst_row = &mut rgba[y * raw_bpr as usize..(y + 1) * raw_bpr as usize];
            // Headless target format is Bgra8Unorm -> swizzle B and R to RGBA8
            for (s, d) in src_row.as_chunks::<4>().0.iter().zip(dst_row.as_chunks_mut::<4>().0.iter_mut()) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        drop(mapped);
        staging.unmap();
        Ok((w, h, rgba))
    }

    /// O(resident_slots) lazy document metadata sync used by the live render loop under a
    /// read-only `documents.read()` lock: updates document dimensions and evicts any stale/removed
    /// resident VRAM keys while deferring actual tile uploads to frustum-culled rendering!
    pub fn sync_document_lazy(&mut self, doc: &Document) {
        self.doc_width = doc.dimensions.width.max(1);
        self.doc_height = doc.dimensions.height.max(1);
        self.tile_pool.prune_stale_document_keys(doc);
        self.compositor.invalidate_final_scene_cache();
    }

    /// Synchronizes an entire Rust `Document` into L1 GPU VRAM (`GpuTilePool`):
    /// 1. Ensures active visible LOD 0 tiles and 8-bit masks are uploaded into the L1
    ///    `Rgba16Float` / `R8Unorm` `GpuTilePool` texture arrays.
    /// 2. Dispatches the WGSL compute mipmap shader (`cs_downsample`) for dirty LOD 1..3 tiles.
    ///
    /// (Phase 3: zero CPU full-canvas flattening — `WgpuCompositor` composites directly on GPU!)
    pub fn sync_document(
        &mut self,
        doc: &mut Document,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<(), String> {
        self.doc_width = doc.dimensions.width.max(1);
        self.doc_height = doc.dimensions.height.max(1);

        self.tile_pool.begin_frame();
        let doc_id = doc.id.clone();
        let doc_key = self.tile_pool.intern_doc(&doc_id);

        // 1. Upload visible layers' tiles into L1 Rgba16Float atlas + generate dirty compute mipmaps
        let visible_ids: Vec<String> = doc
            .layers
            .iter()
            .filter(|l| l.meta.layer_type.has_tiles() && doc.is_layer_effectively_visible(&l.meta.id))
            .map(|l| l.meta.id.clone())
            .collect();

        for layer_id in &visible_ids {
            let Some(layer) = doc.layer_mut(layer_id) else {
                continue;
            };
            let layer_key = self.tile_pool.intern_layer(layer_id);

            // Upload LOD 0 raster tiles (version-checked; skips unchanged tiles in O(1))
            for (&coord, tile_arc) in &layer.grid.tiles {
                let key = GpuTileKey {
                    doc_id: doc_key,
                    layer_id: layer_key,
                    lod: 0,
                    coord,
                };
                let _ = self
                    .tile_pool
                    .ensure_tile_uploaded(&self.queue, key, tile_arc, scratch);
            }

            // Upload 8-bit mask tiles into compact R8Unorm mask array
            if layer.grid.has_mask && layer.meta.mask_enabled.unwrap_or(true) {
                for (&coord, mask_arc) in &layer.grid.mask_tiles {
                    let key = GpuTileKey {
                        doc_id: doc_key,
                        layer_id: layer_key,
                        lod: 0,
                        coord,
                    };
                    let _ = self
                        .tile_pool
                        .ensure_mask_uploaded(&self.device, &self.queue, key, mask_arc, scratch);
                }
            }

            // Lazily upload R16Float impasto height tiles when present
            if !layer.grid.impasto_tiles.is_empty() {
                for (&coord, imp_arc) in &layer.grid.impasto_tiles {
                    let key = GpuTileKey {
                        doc_id: doc_key,
                        layer_id: layer_key,
                        lod: 0,
                        coord,
                    };
                    let _ = self.tile_pool.ensure_impasto_uploaded(
                        &self.device,
                        &self.queue,
                        key,
                        imp_arc,
                        scratch,
                    );
                }
            }

            // Regenerate dirty GPU compute mipmap pyramid levels LOD 1 -> 2 -> 3 in ONE batch submit
            let doc_w = self.doc_width;
            let doc_h = self.doc_height;
            let dirty_lods: [Vec<TileCoord>; 3] = [
                layer.grid.dirty_lods[0].drain().collect(),
                layer.grid.dirty_lods[1].drain().collect(),
                layer.grid.dirty_lods[2].drain().collect(),
            ];
            regenerate_grid_lods_batched(
                &self.device,
                &self.queue,
                &mut self.tile_pool,
                &doc_id,
                layer_id,
                &layer.grid,
                doc_w,
                doc_h,
                &dirty_lods,
                true,
                scratch,
            );
        }

        doc.dirty_for_render = false;
        Ok(())
    }

    pub fn surface_target_for_recovery(&self) -> SurfaceTarget {
        match &self.output {
            OutputTarget::Surface {
                visual_ptr,
                on_configured,
                ..
            } => SurfaceTarget::CompositionVisual {
                visual_ptr: *visual_ptr,
                on_configured: Arc::clone(on_configured),
            },
            OutputTarget::Headless { width, height, .. } => SurfaceTarget::Headless {
                width: *width,
                height: *height,
            },
        }
    }

    pub fn resize_surface(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let max_dim = self.device.limits().max_texture_dimension_2d.min(16384);
        let w = width.clamp(1, max_dim);
        let h = height.clamp(1, max_dim);

        match &mut self.output {
            OutputTarget::Surface {
                surface,
                config,
                configured,
                pending_reconfigure,
                needs_commit_after_present,
                ..
            } => {
                if *configured && !*pending_reconfigure && config.width == w && config.height == h {
                    return;
                }
                config.width = w;
                config.height = h;
                surface.configure(&self.device, config);
                *configured = true;
                *pending_reconfigure = false;
                // Defer `IDCompositionDevice::Commit()` until strictly AFTER `queue.present()`!
                // Both `CreateSwapChainForComposition` (`visual.SetContent`) and `ResizeBuffers`
                // leave backbuffers unpresented; committing DComp ahead of `present()` exposes
                // a blank/transparent swapchain frame to DWM.
                *needs_commit_after_present = true;
            }
            OutputTarget::Headless {
                texture,
                view,
                width: cur_w,
                height: cur_h,
                format,
            } => {
                if *cur_w == w && *cur_h == h {
                    return;
                }
                *cur_w = w;
                *cur_h = h;
                *texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("ink-engine-headless-target"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: *format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                *view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            }
        }
    }

    /// Marks the swapchain for reconfiguration on the next frame acquire (using the latest
    /// viewport dimensions rather than stale pre-resize dimensions).
    pub fn schedule_reconfigure(&mut self) {
        if let OutputTarget::Surface {
            pending_reconfigure,
            ..
        } = &mut self.output
        {
            *pending_reconfigure = true;
        }
    }

    /// Marks the swapchain as needing an atomic DirectComposition `Commit()` strictly after
    /// the next `queue.present()` (e.g. when viewport offset/clip changed without resizing).
    pub fn mark_viewport_commit_pending(&mut self) {
        if let OutputTarget::Surface {
            needs_commit_after_present,
            ..
        } = &mut self.output
        {
            *needs_commit_after_present = true;
        }
    }

    /// Commits any pending DirectComposition swapchain binding or staged viewport offset/clip
    /// strictly AFTER `queue.present()` so DWM never observes an unpresented flip-model buffer.
    fn commit_after_present_if_needed(&mut self) {
        if let OutputTarget::Surface {
            configured,
            needs_commit_after_present,
            on_configured,
            ..
        } = &mut self.output
        {
            if *configured && *needs_commit_after_present {
                *needs_commit_after_present = false;
                (on_configured)();
            }
        }
    }

    /// Commits any staged DirectComposition viewport offset/clip update immediately when
    /// swapchain dimensions did not change and a frame has already been presented.
    pub fn commit_surface_viewport(&mut self) {
        if let OutputTarget::Surface {
            configured,
            needs_commit_after_present,
            on_configured,
            ..
        } = &mut self.output
        {
            if *configured {
                *needs_commit_after_present = false;
                (on_configured)();
            }
        }
    }

    pub fn invalidate_layer_tiles(&mut self, doc_id: &str, layer_id: &str) {
        self.tile_pool.invalidate_layer(doc_id, layer_id);
    }

    pub fn trim_compositor_on_idle(&mut self) {
        self.compositor.trim_on_idle(&self.device);
    }

    pub fn force_reconfigure(&mut self) -> bool {
        if let OutputTarget::Surface {
            surface,
            config,
            configured,
            pending_reconfigure,
            needs_commit_after_present,
            ..
        } = &mut self.output
        {
            // Never prematurely configure the initial placeholder 1x1 surface before
            // the host reports the real physical viewport cutout dimensions.
            if *configured && config.width > 0 && config.height > 0 {
                surface.configure(&self.device, config);
                *pending_reconfigure = false;
                // Defer DComp Commit until strictly after the replacement frame is presented.
                *needs_commit_after_present = true;
                return true;
            }
        }
        false
    }

    pub fn set_document_size(&mut self, width: u32, height: u32) {
        let max_dim = self.device.limits().max_texture_dimension_2d.min(16384);
        let w = width.clamp(1, max_dim);
        let h = height.clamp(1, max_dim);
        if self.doc_width == w && self.doc_height == h {
            return;
        }
        self.doc_width = w;
        self.doc_height = h;
        // Drop any lazily-allocated legacy PoC canvas so it reallocates only if actually used.
        self.legacy_doc = None;
    }

    fn ensure_legacy_doc(&mut self) -> &LegacyDocSurface {
        let w = self.doc_width.max(1);
        let h = self.doc_height.max(1);
        let needs_alloc = self
            .legacy_doc
            .as_ref()
            .is_none_or(|d| d.width != w || d.height != h);
        if needs_alloc {
            let (tex, view) = Self::create_doc_texture(&self.device, w, h);
            let bg = Self::create_viewport_bind_group(
                &self.device,
                &self.viewport_bgl,
                &self.viewport_uniform_buf,
                &view,
                &self.doc_sampler_linear,
                &self.doc_sampler_nearest,
            );
            let mut encoder =
                self.device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("ink-clear-legacy-canvas"),
                    });
            {
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ink-clear-legacy-canvas-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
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
            self.queue.submit(Some(encoder.finish()));
            self.legacy_doc = Some(LegacyDocSurface {
                _texture: tex,
                view,
                viewport_bind_group: bg,
                width: w,
                height: h,
            });
        }
        self.legacy_doc.as_ref().expect("legacy_doc ensured")
    }

    pub fn clear_canvas(&mut self) {
        let Some(ref legacy) = self.legacy_doc else {
            return;
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-clear-canvas"),
            });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ink-clear-canvas-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &legacy.view,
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
        self.queue.submit(Some(encoder.finish()));
    }

    fn ensure_dab_capacity(&mut self, needed: usize) {
        if needed <= self.dab_instance_capacity {
            return;
        }
        let next_cap = needed.next_power_of_two().max(2048);
        self.dab_instance_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ink-dab-instances"),
            size: (next_cap * std::mem::size_of::<DabInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.dab_instance_capacity = next_cap;
    }

    /// Phase 3 primary viewport render path: composites the full multi-layer Rust `Document`
    /// natively on DX12 in `Rgba16Float` via [`WgpuCompositor`] (28 blend modes, clipping chains,
    /// folders, comic frames, masks, screentones, expression color, adjustments, layer styles,
    /// 3-slice stack caching, WYSIWYG live strokes + dirty-rect scissor updates, onion skin,
    /// CMYK soft proof, value check, and pixel grid) + native GPU brush cursor ring overlay.
    #[allow(clippy::too_many_arguments)]
    pub fn render_document_frame(
        &mut self,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        display: &CompositorDisplayConfig,
        viewport: &ViewportRect,
        camera: &CameraState,
        pending_dabs: &[DabInstance],
        dabs_are_eraser: bool,
        stroke_active: bool,
        cursor_cfg: &CursorConfig,
        cursor_local_phys: Option<(f32, f32)>,
        cursor_suppressed: bool,
    ) -> RenderOutcome {
        self.render_document_frame_with_brush(
            doc,
            scratch,
            display,
            viewport,
            camera,
            pending_dabs,
            dabs_are_eraser,
            stroke_active,
            &[],
            None,
            cursor_cfg,
            cursor_local_phys,
            cursor_suppressed,
        )
    }

    /// Acquires the swapchain surface texture (blocking on DXGI waitable latency object = 1 / VSync)
    /// BEFORE the caller performs its final non-blocking drain of pending nav/tablet rings, cutting
    /// up to 1 full scanout period (8–16.6 ms) of input-to-photon latency!
    pub fn acquire_frame_target(&mut self, viewport: &ViewportRect) -> Result<AcquiredFrame, RenderOutcome> {
        if self.device_error_flag.load(Ordering::Acquire) {
            return Err(RenderOutcome::DeviceLost);
        }
        if viewport.width_px == 0 || viewport.height_px == 0 {
            return Err(RenderOutcome::Skipped);
        }

        self.resize_surface(viewport.width_px, viewport.height_px);
        let (vp_w, vp_h) = self.swapchain_size();
        if vp_w == 0 || vp_h == 0 {
            return Err(RenderOutcome::Skipped);
        }

        match &mut self.output {
            OutputTarget::Surface {
                surface,
                configured,
                pending_reconfigure,
                ..
            } => {
                if !*configured {
                    return Err(RenderOutcome::Skipped);
                }
                match surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(tex) => Ok(AcquiredFrame::Surface(tex)),
                    wgpu::CurrentSurfaceTexture::Suboptimal(tex) => {
                        // Present `tex` cleanly this frame AND schedule a reconfigure for the next frame.
                        *pending_reconfigure = true;
                        Ok(AcquiredFrame::Surface(tex))
                    }
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => Err(RenderOutcome::Skipped),
                    wgpu::CurrentSurfaceTexture::Outdated => Err(RenderOutcome::NeedsReconfigure),
                    wgpu::CurrentSurfaceTexture::Lost
                    | wgpu::CurrentSurfaceTexture::Validation => Err(RenderOutcome::DeviceLost),
                }
            }
            OutputTarget::Headless { .. } => Ok(AcquiredFrame::Headless),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_document_frame_with_brush(
        &mut self,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        display: &CompositorDisplayConfig,
        viewport: &ViewportRect,
        camera: &CameraState,
        pending_dabs: &[DabInstance],
        dabs_are_eraser: bool,
        stroke_active: bool,
        predicted_dabs: &[GpuBrushDab],
        dirty_doc_bounds: Option<DocBounds>,
        cursor_cfg: &CursorConfig,
        cursor_local_phys: Option<(f32, f32)>,
        cursor_suppressed: bool,
    ) -> RenderOutcome {
        let acquired = match self.acquire_frame_target(viewport) {
            Ok(frame) => frame,
            Err(outcome) => return outcome,
        };
        self.render_document_frame_into_acquired(
            acquired,
            doc,
            scratch,
            display,
            viewport,
            camera,
            pending_dabs,
            dabs_are_eraser,
            stroke_active,
            false,
            predicted_dabs,
            dirty_doc_bounds,
            cursor_cfg,
            cursor_local_phys,
            cursor_suppressed,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_document_frame_into_acquired(
        &mut self,
        acquired: AcquiredFrame,
        doc: &Document,
        scratch: Option<&dyn ScratchBackend>,
        display: &CompositorDisplayConfig,
        viewport: &ViewportRect,
        camera: &CameraState,
        pending_dabs: &[DabInstance],
        dabs_are_eraser: bool,
        stroke_active: bool,
        is_mask_stroke: bool,
        predicted_dabs: &[GpuBrushDab],
        dirty_doc_bounds: Option<DocBounds>,
        cursor_cfg: &CursorConfig,
        cursor_local_phys: Option<(f32, f32)>,
        cursor_suppressed: bool,
    ) -> RenderOutcome {
        if self.device_error_flag.load(Ordering::Acquire) {
            return RenderOutcome::DeviceLost;
        }
        self.doc_width = doc.dimensions.width.max(1);
        self.doc_height = doc.dimensions.height.max(1);

        let (vp_w, vp_h) = self.swapchain_size();
        if vp_w == 0 || vp_h == 0 {
            return RenderOutcome::Skipped;
        }

        let acquired_surface_tex = match acquired {
            AcquiredFrame::Surface(tex) => Some(tex),
            AcquiredFrame::Headless => None,
        };

        let surface_view_owned;
        let target_view: &wgpu::TextureView = match (&acquired_surface_tex, &self.output) {
            (Some(tex), _) => {
                surface_view_owned = tex
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                &surface_view_owned
            }
            (None, OutputTarget::Headless { view, .. }) => view,
            _ => return RenderOutcome::Skipped,
        };

        let dpr = viewport.safe_dpr();

        // Combine selection projection, compositor passes, marching ants, and GPU brush cursor
        // into ONE CommandEncoder + ONE queue.submit per frame (total <= 2 submits on live strokes)!
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-viewport-frame-encoder"),
            });

        // Project sparse R8Unorm selection mask into viewport space before compositor so live strokes
        // clip accurately to the active selection, then draw floating pixels & GPU Marching Ants after!
        self.selection_overlay.encode_viewport_mask(
            &self.device,
            &self.queue,
            &mut encoder,
            doc.selection.as_ref(),
            camera,
            vp_w,
            vp_h,
            dpr,
        );

        let sel_vp_view_and_id =
            if self.selection_overlay.is_active() && !self.brush_engine.is_selection_brush_stroke()
            {
                Some((
                    self.selection_overlay.viewport_mask_view(),
                    self.selection_overlay.vp_mask_view_id(),
                ))
            } else {
                None
            };

        let gpu_overlay = if self.brush_engine.is_active() {
            Some(LiveGpuStrokeOverlay {
                brush_engine: &mut self.brush_engine,
                predicted_dabs,
                dirty_doc_bounds,
                live_impasto: None,
                selection_vp_mask: sel_vp_view_and_id.map(|(v, _)| v),
                selection_vp_mask_id: sel_vp_view_and_id.map(|(_, id)| id).unwrap_or(0),
                is_mask_stroke,
            })
        } else {
            None
        };

        let liq_ref = if self.liquify_engine.is_active() {
            Some(&self.liquify_engine)
        } else {
            None
        };

        // Route active Transform, Tool Preview, and Multiplayer Remote Drafts through
        // `WgpuCompositor`'s in-stack `Rgba16Float` pass so upper layers, blend modes, clipping
        // masks, adjustment layers, Value Check, CMYK soft proof, pixel grid, and Bayer dithering
        // apply accurately!
        let in_stack_overlays = InStackOverlays {
            transform_engine: if self.transform_engine.is_active() {
                Some(&mut self.transform_engine)
            } else {
                None
            },
            tool_preview: if self.tool_preview.is_active() {
                Some(&self.tool_preview)
            } else {
                None
            },
            remote_drafts: if self.remote_drafts.has_active_drafts() {
                Some(&mut self.remote_drafts)
            } else {
                None
            },
        };

        self.compositor.encode_viewport_frame_with_overlays(
            &self.device,
            &self.queue,
            &mut encoder,
            &mut self.tile_pool,
            doc,
            scratch,
            display,
            camera,
            vp_w,
            vp_h,
            dpr,
            pending_dabs,
            dabs_are_eraser,
            stroke_active,
            gpu_overlay,
            liq_ref,
            in_stack_overlays,
            target_view,
        );

        // Phase 6: Floating selection pixels + animated display-resolution GPU Marching Ants
        if self.selection_overlay.is_active() {
            let ants_time = self.ants_start_instant.elapsed().as_secs_f32();
            self.selection_overlay.encode_floating_and_ants(
                &self.device,
                &self.queue,
                &mut encoder,
                doc.selection.as_ref(),
                camera,
                vp_w,
                vp_h,
                dpr,
                ants_time,
                target_view,
            );
        }

        // Native GPU brush cursor ring overlay (zero React latency, 240 Hz)
        let show_cursor = cursor_cfg.visible && !cursor_suppressed && cursor_local_phys.is_some();
        if show_cursor {
            let center = cursor_local_phys.unwrap_or((-1000.0, -1000.0));
            let cursor_bind_group = self.prepare_cursor_uniforms(
                cursor_cfg,
                camera,
                [vp_w as f32, vp_h as f32],
                center,
                dpr,
                true,
            );

            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ink-cursor-overlay-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target_view,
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
                pass.set_pipeline(&self.cursor_pipeline);
                pass.set_bind_group(0, cursor_bind_group, &[]);
                pass.draw(0..6, 0..1);
            }
        }

        // Submit the entire frame (selection + compositor + transform/tool/collab overlays + ants + cursor) in ONE submit!
        self.queue.submit(Some(encoder.finish()));

        if let Some(frame) = acquired_surface_tex {
            self.queue.present(frame);
            self.commit_after_present_if_needed();
        } else {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }

        let _ = (&self.instance, &self.adapter);
        RenderOutcome::Presented
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        &mut self,
        viewport: &ViewportRect,
        camera: &CameraState,
        show_checkerboard: bool,
        matte_color: [f32; 4],
        pending_dabs: &[DabInstance],
        dabs_are_eraser: bool,
        cursor_cfg: &CursorConfig,
        cursor_local_phys: Option<(f32, f32)>,
        cursor_suppressed: bool,
    ) -> RenderOutcome {
        let acquired = match self.acquire_frame_target(viewport) {
            Ok(frame) => frame,
            Err(outcome) => return outcome,
        };
        self.render_frame_into_acquired(
            acquired,
            viewport,
            camera,
            show_checkerboard,
            matte_color,
            pending_dabs,
            dabs_are_eraser,
            cursor_cfg,
            cursor_local_phys,
            cursor_suppressed,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_frame_into_acquired(
        &mut self,
        acquired: AcquiredFrame,
        viewport: &ViewportRect,
        camera: &CameraState,
        show_checkerboard: bool,
        matte_color: [f32; 4],
        pending_dabs: &[DabInstance],
        dabs_are_eraser: bool,
        cursor_cfg: &CursorConfig,
        cursor_local_phys: Option<(f32, f32)>,
        cursor_suppressed: bool,
    ) -> RenderOutcome {
        if self.device_error_flag.load(Ordering::Acquire) {
            return RenderOutcome::DeviceLost;
        }
        let (vp_w, vp_h) = self.swapchain_size();
        if vp_w == 0 || vp_h == 0 {
            return RenderOutcome::Skipped;
        }

        // Upload pending brush dab instances if any
        if !pending_dabs.is_empty() {
            self.ensure_dab_capacity(pending_dabs.len());
            let dab_uniforms = DabUniforms {
                doc_size: [self.doc_width as f32, self.doc_height as f32],
                _pad: [0.0, 0.0],
            };
            self.queue
                .write_buffer(&self.dab_uniform_buf, 0, bytemuck::bytes_of(&dab_uniforms));
            self.queue
                .write_buffer(&self.dab_instance_buf, 0, bytemuck::cast_slice(pending_dabs));
        }

        // Upload viewport uniforms (exact match to formatArtboardTransform)
        let vp_uniforms = ViewportUniforms {
            viewport_size_phys: [vp_w as f32, vp_h as f32],
            doc_size: [self.doc_width as f32, self.doc_height as f32],
            pan_css: [camera.pan_x, camera.pan_y],
            zoom: camera.zoom.max(0.01),
            rotation_rad: camera.rotation.to_radians(),
            flip: [
                if camera.flip_x { -1.0 } else { 1.0 },
                if camera.flip_y { -1.0 } else { 1.0 },
            ],
            dpr: viewport.safe_dpr(),
            show_checkerboard: u32::from(show_checkerboard),
            matte_color,
        };
        self.queue.write_buffer(
            &self.viewport_uniform_buf,
            0,
            bytemuck::bytes_of(&vp_uniforms),
        );

        // Upload GPU brush cursor ring uniforms
        let dpr = viewport.safe_dpr();
        let show_cursor = cursor_cfg.visible && !cursor_suppressed && cursor_local_phys.is_some();
        let center = cursor_local_phys.unwrap_or((-1000.0, -1000.0));
        let cursor_bind_group = self
            .prepare_cursor_uniforms(
                cursor_cfg,
                camera,
                [vp_w as f32, vp_h as f32],
                center,
                dpr,
                show_cursor,
            )
            .clone();

        // Lazily allocate the Phase 1 PoC fallback doc texture only when this legacy path runs
        self.ensure_legacy_doc();

        let acquired_surface_tex = match acquired {
            AcquiredFrame::Surface(tex) => Some(tex),
            AcquiredFrame::Headless => None,
        };

        let surface_view_owned;
        let target_view: &wgpu::TextureView = match (&acquired_surface_tex, &self.output) {
            (Some(tex), _) => {
                surface_view_owned = tex
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                &surface_view_owned
            }
            (None, OutputTarget::Headless { view, .. }) => view,
            _ => return RenderOutcome::Skipped,
        };

        let legacy = self.legacy_doc.as_ref().expect("legacy_doc ensured");

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-frame-encoder"),
            });

        // Pass 1: Stamp new brush dabs into the GPU document canvas texture
        if !pending_dabs.is_empty() {
            let mut dab_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ink-dab-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &legacy.view,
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
            dab_pass.set_pipeline(if dabs_are_eraser {
                &self.dab_erase_pipeline
            } else {
                &self.dab_paint_pipeline
            });
            dab_pass.set_bind_group(0, &self.dab_bind_group, &[]);
            dab_pass.set_vertex_buffer(0, self.dab_instance_buf.slice(..));
            dab_pass.draw(0..6, 0..(pending_dabs.len() as u32));
        }

        // Pass 2: Composite matte + artboard shadow/border + checkerboard + doc texture + GPU cursor
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ink-viewport-composite-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: matte_color[0] as f64,
                            g: matte_color[1] as f64,
                            b: matte_color[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_pipeline(&self.viewport_pipeline);
            pass.set_bind_group(0, &legacy.viewport_bind_group, &[]);
            pass.draw(0..3, 0..1);

            if show_cursor {
                pass.set_pipeline(&self.cursor_pipeline);
                pass.set_bind_group(0, &cursor_bind_group, &[]);
                pass.draw(0..6, 0..1);
            }
        }

        self.queue.submit(Some(encoder.finish()));

        if let Some(frame) = acquired_surface_tex {
            self.queue.present(frame);
            self.commit_after_present_if_needed();
        } else {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }

        // Keep references alive through instance/adapter fields
        let _ = (&self.instance, &self.adapter);

        RenderOutcome::Presented
    }
}
