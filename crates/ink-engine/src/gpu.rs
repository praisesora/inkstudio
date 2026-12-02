//! `wgpu` 30.x DirectX 12 GPU renderer for InkStudio.
//!
//! Renders into a Windows DirectComposition visual (`IDCompositionVisual` via
//! `wgpu::SurfaceTargetUnsafe::CompositionVisual`) using a DXGI flip-model
//! composition swapchain with `SetMaximumFrameLatency(1)` + waitable frame latency object.
//! Also supports headless offscreen rendering for automated GPU tests.

use crate::document::Document;
use crate::io::compositor_cpu;
use crate::memory::{GpuPoolStats, GpuTileKey, GpuTilePool, ScratchBackend};
use crate::shaders::{CURSOR_SHADER_WGSL, DAB_SHADER_WGSL, VIEWPORT_SHADER_WGSL};
use crate::stroke::DabInstance;
use crate::tiles::TileCoord;
use crate::types::{CameraState, CursorConfig, SurfaceTarget, ViewportRect};
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;
use std::ffi::c_void;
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
    _pad: [u32; 2],
}

pub enum RenderOutcome {
    Presented,
    Skipped,
    NeedsReconfigure,
    DeviceLost,
}

enum OutputTarget {
    Surface {
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        configured: bool,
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

pub struct GpuRenderer {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    output: OutputTarget,

    adapter_name: String,
    present_mode_label: String,
    composition_mode_label: String,

    // Document canvas surface (single Rgba8Unorm GPU texture for Phase 1 PoC)
    doc_width: u32,
    doc_height: u32,
    doc_texture: wgpu::Texture,
    doc_view: wgpu::TextureView,

    // Viewport compositor pipeline
    viewport_uniform_buf: wgpu::Buffer,
    viewport_bgl: wgpu::BindGroupLayout,
    viewport_bind_group: wgpu::BindGroup,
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

    // Phase 2: L1 GPU VRAM Rgba16Float tile atlas pool + compute mipmap pyramid
    tile_pool: GpuTilePool,
    vram_budget_bytes: u64,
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

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ink-engine-dx12-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        }))
        .map_err(|e| format!("Failed to create DX12 wgpu device: {e}"))?;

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
        let (doc_texture, doc_view) = Self::create_doc_texture(&device, doc_w, doc_h);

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
        let viewport_bind_group = Self::create_viewport_bind_group(
            &device,
            &viewport_bgl,
            &viewport_uniform_buf,
            &doc_view,
            &doc_sampler_linear,
            &doc_sampler_nearest,
        );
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
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let cursor_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ink-cursor-bg"),
            layout: &cursor_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: cursor_uniform_buf.as_entire_binding(),
            }],
        });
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

        let tile_pool = GpuTilePool::new(&device, vram_budget_bytes);

        let mut renderer = Self {
            instance,
            adapter,
            device,
            queue,
            output,
            adapter_name,
            present_mode_label,
            composition_mode_label,
            doc_width: doc_w,
            doc_height: doc_h,
            doc_texture,
            doc_view,
            viewport_uniform_buf,
            viewport_bgl,
            viewport_bind_group,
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
            tile_pool,
            vram_budget_bytes,
        };
        renderer.clear_canvas();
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
        if modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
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
        self.tile_pool.stats()
    }

    pub fn vram_budget_bytes(&self) -> u64 {
        self.vram_budget_bytes
    }

    pub fn set_vram_budget(&mut self, budget_bytes: u64) {
        let clamped = budget_bytes.max(16 * 512 * 1024);
        if clamped != self.vram_budget_bytes {
            self.vram_budget_bytes = clamped;
            self.tile_pool = GpuTilePool::new(&self.device, clamped);
        }
    }

    pub fn flush_gpu_pool(&mut self) {
        self.tile_pool.flush_all();
    }

    /// Synchronizes an entire Rust `Document` into GPU VRAM:
    /// 1. Ensures active visible LOD 0 tiles and 8-bit masks are uploaded into the L1
    ///    `Rgba16Float` / `R8Unorm` `GpuTilePool` texture arrays.
    /// 2. Dispatches the WGSL compute mipmap shader (`cs_downsample`) for dirty LOD 1..3 tiles.
    /// 3. Composites the document into the display `doc_texture` (premultiplied RGBA8) so the
    ///    viewport shader renders the multi-layer document cleanly.
    pub fn sync_document(
        &mut self,
        doc: &mut Document,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<(), String> {
        let max_dim = self.device.limits().max_texture_dimension_2d.min(16384);
        let target_w = doc.dimensions.width.clamp(1, max_dim);
        let target_h = doc.dimensions.height.clamp(1, max_dim);
        if self.doc_width != target_w || self.doc_height != target_h {
            self.set_document_size(target_w, target_h);
        }

        self.tile_pool.begin_frame();
        let doc_id = doc.id.clone();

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

            // Upload LOD 0 raster tiles (version-checked; skips unchanged tiles in O(1))
            for (&coord, tile_arc) in &layer.grid.tiles {
                let key = GpuTileKey {
                    doc_id: doc_id.clone(),
                    layer_id: layer_id.clone(),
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
                        doc_id: doc_id.clone(),
                        layer_id: layer_id.clone(),
                        lod: 0,
                        coord,
                    };
                    let _ = self
                        .tile_pool
                        .ensure_mask_uploaded(&self.queue, key, mask_arc, scratch);
                }
            }

            // Regenerate dirty GPU compute mipmap pyramid levels LOD 1 -> 2 -> 3
            let ver = layer.grid.layer_version;
            for lod_idx in 0..3usize {
                let target_lod = (lod_idx + 1) as u8;
                let dirty_coords: Vec<TileCoord> =
                    layer.grid.dirty_lods[lod_idx].drain().collect();
                for parent_coord in dirty_coords {
                    let cx = parent_coord.tx * 2;
                    let cy = parent_coord.ty * 2;
                    let child_coords = [
                        TileCoord::new(cx, cy),
                        TileCoord::new(cx + 1, cy),
                        TileCoord::new(cx, cy + 1),
                        TileCoord::new(cx + 1, cy + 1),
                    ];
                    let mut child_slots = [None; 4];
                    let mut any_child = false;
                    for (qi, cc) in child_coords.iter().enumerate() {
                        let ckey = GpuTileKey {
                            doc_id: doc_id.clone(),
                            layer_id: layer_id.clone(),
                            lod: target_lod - 1,
                            coord: *cc,
                        };
                        if let Some(slot) = self.tile_pool.get_slot(&ckey) {
                            child_slots[qi] = Some(slot);
                            any_child = true;
                        }
                    }
                    if any_child {
                        let pkey = GpuTileKey {
                            doc_id: doc_id.clone(),
                            layer_id: layer_id.clone(),
                            lod: target_lod,
                            coord: parent_coord,
                        };
                        self.tile_pool.generate_mipmap_tile(
                            &self.device,
                            &self.queue,
                            pkey,
                            child_slots,
                            ver,
                        );
                    }
                }
            }
        }

        // 2. Composite document RGBA8 and upload premultiplied to display doc_texture
        let (upload_w, upload_h, mut rgba) =
            if doc.dimensions.width == target_w && doc.dimensions.height == target_h {
                (
                    target_w,
                    target_h,
                    compositor_cpu::composite_document_full_rgba(doc, scratch)?,
                )
            } else {
                compositor_cpu::composite_document_downscaled_rgba(
                    doc,
                    target_w.max(target_h),
                    false,
                    scratch,
                )?
            };
        if self.doc_width != upload_w || self.doc_height != upload_h {
            self.set_document_size(upload_w, upload_h);
        }

        // VIEWPORT_SHADER_WGSL expects premultiplied RGBA
        for px in rgba.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else if a < 255 {
                px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
                px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
                px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
            }
        }

        let expected_len = (upload_w as usize) * (upload_h as usize) * 4;
        if rgba.len() == expected_len {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.doc_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(upload_w * 4),
                    rows_per_image: Some(upload_h),
                },
                wgpu::Extent3d {
                    width: upload_w,
                    height: upload_h,
                    depth_or_array_layers: 1,
                },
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
                on_configured,
                ..
            } => {
                if *configured && config.width == w && config.height == h {
                    return;
                }
                config.width = w;
                config.height = h;
                surface.configure(&self.device, config);
                *configured = true;
                // Critical for SurfaceTargetUnsafe::CompositionVisual:
                // wgpu-hal calls visual.SetContent(swapchain) inside configure(),
                // and the DirectComposition host must call IDCompositionDevice::Commit().
                (on_configured)();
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

    pub fn force_reconfigure(&mut self) {
        if let OutputTarget::Surface {
            surface,
            config,
            configured,
            on_configured,
            ..
        } = &mut self.output
        {
            if config.width > 0 && config.height > 0 {
                surface.configure(&self.device, config);
                *configured = true;
                (on_configured)();
            }
        }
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
        let (tex, view) = Self::create_doc_texture(&self.device, w, h);
        self.doc_texture = tex;
        self.doc_view = view;
        self.viewport_bind_group = Self::create_viewport_bind_group(
            &self.device,
            &self.viewport_bgl,
            &self.viewport_uniform_buf,
            &self.doc_view,
            &self.doc_sampler_linear,
            &self.doc_sampler_nearest,
        );
        self.clear_canvas();
    }

    pub fn clear_canvas(&mut self) {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ink-clear-canvas"),
            });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ink-clear-canvas-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.doc_view,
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
        if viewport.width_px == 0 || viewport.height_px == 0 {
            return RenderOutcome::Skipped;
        }

        // Ensure swapchain matches physical viewport cutout bounds
        self.resize_surface(viewport.width_px, viewport.height_px);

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
        let (cx_phys, cy_phys) = cursor_local_phys.unwrap_or((-1000.0, -1000.0));
        let diam_css = (cursor_cfg.size * camera.zoom.max(0.01)).max(4.0);
        let thick = cursor_cfg.thickness_ratio.clamp(0.05, 1.0);
        let (w_css, h_css) = if cursor_cfg.thickness_vertical {
            (diam_css * thick, diam_css)
        } else {
            (diam_css, diam_css * thick)
        };
        let flip_sign = if camera.flip_x ^ camera.flip_y { -1.0 } else { 1.0 };
        let total_angle_rad = (camera.rotation + flip_sign * cursor_cfg.tip_angle_deg).to_radians();

        let cursor_uniforms = CursorUniforms {
            viewport_size_phys: [vp_w as f32, vp_h as f32],
            center_phys: [cx_phys, cy_phys],
            half_extents_phys: [(w_css * 0.5 * dpr).max(2.0), (h_css * 0.5 * dpr).max(2.0)],
            angle_rad: total_angle_rad,
            dpr,
            is_square: u32::from(cursor_cfg.is_square),
            visible: u32::from(show_cursor),
            _pad: [0, 0],
        };
        self.queue.write_buffer(
            &self.cursor_uniform_buf,
            0,
            bytemuck::bytes_of(&cursor_uniforms),
        );

        // Acquire swapchain frame (waits on DXGI waitable latency object = 1)
        let acquired_surface_tex = match &self.output {
            OutputTarget::Surface {
                surface,
                configured,
                ..
            } => {
                if !*configured {
                    return RenderOutcome::NeedsReconfigure;
                }
                match surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(tex)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => Some(tex),
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => return RenderOutcome::Skipped,
                    wgpu::CurrentSurfaceTexture::Outdated => {
                        return RenderOutcome::NeedsReconfigure;
                    }
                    wgpu::CurrentSurfaceTexture::Lost
                    | wgpu::CurrentSurfaceTexture::Validation => {
                        return RenderOutcome::DeviceLost;
                    }
                }
            }
            OutputTarget::Headless { .. } => None,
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
                    view: &self.doc_view,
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
            pass.set_bind_group(0, &self.viewport_bind_group, &[]);
            pass.draw(0..3, 0..1);

            if show_cursor {
                pass.set_pipeline(&self.cursor_pipeline);
                pass.set_bind_group(0, &self.cursor_bind_group, &[]);
                pass.draw(0..6, 0..1);
            }
        }

        self.queue.submit(Some(encoder.finish()));

        if let Some(frame) = acquired_surface_tex {
            self.queue.present(frame);
        } else {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }

        // Keep references alive through instance/adapter fields
        let _ = (&self.instance, &self.adapter, &self.doc_texture);

        RenderOutcome::Presented
    }
}
