//! GPU `Rgba16Float` render target pool, scissored region copies, per-layer `R8Unorm`
//! document-level mask cache, and per-layer styled-surface LRU cache.

use super::stack_cache::ScissorRect;
use crate::document::LayerNode;
use crate::memory::ScratchBackend;
use crate::tiles::TILE_SIZE;
use std::collections::{HashMap, HashSet};

/// Single `Rgba16Float` offscreen GPU render target.
pub struct SurfaceRgba16F {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl SurfaceRgba16F {
    pub fn new(device: &wgpu::Device, label: &str, width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            texture,
            view,
            width: w,
            height: h,
        }
    }

    /// Resizes the texture only when dimensions actually differ. Returns `true` if recreated.
    pub fn ensure_size(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        width: u32,
        height: u32,
    ) -> bool {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return false;
        }
        *self = Self::new(device, label, w, h);
        true
    }

    /// Copies a top-left physical-pixel [`ScissorRect`] region from `self` into `dst` on the GPU.
    pub fn copy_region_to(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        dst: &SurfaceRgba16F,
        scissor: ScissorRect,
    ) {
        let max_w = self.width.min(dst.width);
        let max_h = self.height.min(dst.height);
        if scissor.x >= max_w || scissor.y >= max_h || scissor.width == 0 || scissor.height == 0 {
            return;
        }
        let copy_w = scissor.width.min(max_w - scissor.x);
        let copy_h = scissor.height.min(max_h - scissor.y);
        if copy_w == 0 || copy_h == 0 {
            return;
        }
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: scissor.x,
                    y: scissor.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &dst.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: scissor.x,
                    y: scissor.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: copy_w,
                height: copy_h,
                depth_or_array_layers: 1,
            },
        );
    }
}

/// Single `R16Float` offscreen GPU render target for live impasto 3D heightfield projection.
pub struct SurfaceR16F {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl SurfaceR16F {
    pub fn new(device: &wgpu::Device, label: &str, width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            texture,
            view,
            width: w,
            height: h,
        }
    }

    pub fn ensure_size(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        width: u32,
        height: u32,
    ) -> bool {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return false;
        }
        *self = Self::new(device, label, w, h);
        true
    }
}

/// Compact document-level `R8Unorm` mask texture cache (max 1024px along longest edge).
///
/// Used when sampling a layer's non-destructive 8-bit mask in fullscreen passes:
/// - Masked folders & frame-folders (`blit.rs`)
/// - Masked adjustment layers (`adjustment.rs`)
/// - Masked active layer during live stroke merge (`live_dab.rs`)
/// - Masked raster layers at zoomed-out LOD 1..3 (`layer_tile.rs`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DocMaskSig {
    doc_w: u32,
    doc_h: u32,
    mask_version: u64,
    layer_version: u64,
    mask_default: u8,
    mask_tile_count: usize,
}

struct CachedDocMask {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
    sig: DocMaskSig,
}

#[derive(Default)]
pub struct DocMaskCache {
    entries: HashMap<String, CachedDocMask>,
}

impl DocMaskCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_or_update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layer: &LayerNode,
        doc_w: u32,
        doc_h: u32,
        scratch: Option<&dyn ScratchBackend>,
    ) -> &wgpu::TextureView {
        let sig = DocMaskSig {
            doc_w,
            doc_h,
            mask_version: layer.meta.mask_version.unwrap_or(0),
            layer_version: layer.grid.layer_version,
            mask_default: layer.grid.mask_default_value,
            mask_tile_count: layer.grid.mask_tiles.len(),
        };

        let needs_update = self
            .entries
            .get(&layer.meta.id)
            .map(|e| e.sig != sig)
            .unwrap_or(true);

        if needs_update {
            let max_dim = 1024u32;
            let dw = doc_w.max(1);
            let dh = doc_h.max(1);
            let (tex_w, tex_h) = if dw <= max_dim && dh <= max_dim {
                (dw, dh)
            } else if dw >= dh {
                let h = ((dh as f64 * max_dim as f64) / dw as f64).round().max(1.0) as u32;
                (max_dim, h)
            } else {
                let w = ((dw as f64 * max_dim as f64) / dh as f64).round().max(1.0) as u32;
                (w, max_dim)
            };

            let bytes_per_row = tex_w.div_ceil(256) * 256;
            let mut buf = vec![layer.grid.mask_default_value; (bytes_per_row * tex_h) as usize];

            if !layer.grid.mask_tiles.is_empty() {
                // Sample sparse 8-bit mask tiles into the compact doc-level texture
                let scale_x = dw as f64 / tex_w as f64;
                let scale_y = dh as f64 / tex_h as f64;

                // Materialize resident/compressed mask tiles once
                let mut materialized: HashMap<(i32, i32), Vec<u8>> =
                    HashMap::with_capacity(layer.grid.mask_tiles.len());
                for (&coord, tile) in &layer.grid.mask_tiles {
                    if let Ok(raw) = tile.materialize_raw(scratch) {
                        materialized.insert((coord.tx, coord.ty), raw);
                    }
                }

                for y in 0..tex_h {
                    let doc_y = ((y as f64 + 0.5) * scale_y).floor().clamp(0.0, (dh - 1) as f64) as i32;
                    let ty = doc_y.div_euclid(TILE_SIZE as i32);
                    let ly = doc_y.rem_euclid(TILE_SIZE as i32) as usize;
                    let row_off = (y * bytes_per_row) as usize;

                    for x in 0..tex_w {
                        let doc_x =
                            ((x as f64 + 0.5) * scale_x).floor().clamp(0.0, (dw - 1) as f64) as i32;
                        let tx = doc_x.div_euclid(TILE_SIZE as i32);
                        let lx = doc_x.rem_euclid(TILE_SIZE as i32) as usize;
                        if let Some(tile_bytes) = materialized.get(&(tx, ty)) {
                            buf[row_off + x as usize] = tile_bytes[ly * TILE_SIZE + lx];
                        }
                    }
                }
            }

            let recreate = self
                .entries
                .get(&layer.meta.id)
                .map(|e| e.width != tex_w || e.height != tex_h)
                .unwrap_or(true);

            if recreate {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("ink-doc-mask-r8"),
                    size: wgpu::Extent3d {
                        width: tex_w,
                        height: tex_h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                self.entries.insert(
                    layer.meta.id.clone(),
                    CachedDocMask {
                        texture,
                        view,
                        width: tex_w,
                        height: tex_h,
                        sig,
                    },
                );
            }

            let entry = self.entries.get_mut(&layer.meta.id).expect("mask inserted");
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &entry.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &buf,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(tex_h),
                },
                wgpu::Extent3d {
                    width: tex_w,
                    height: tex_h,
                    depth_or_array_layers: 1,
                },
            );
            entry.sig = sig;
        }

        &self.entries.get(&layer.meta.id).expect("mask cached").view
    }

    pub fn get_cached_view(&self, layer_id: &str) -> Option<&wgpu::TextureView> {
        self.entries.get(layer_id).map(|e| &e.view)
    }

    pub fn retain_layers(&mut self, valid_ids: &HashSet<&str>) {
        self.entries.retain(|k, _| valid_ids.contains(k.as_str()));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Per-layer cached GPU styled output (`stroke`, `dropShadow`, `outerGlow`) with LRU eviction.
pub struct StyledLayerEntry {
    pub surface: SurfaceRgba16F,
    pub sig: u64,
    pub last_used_frame: u64,
}

pub struct StyledLayerCache {
    entries: HashMap<String, StyledLayerEntry>,
    max_entries: usize,
    frame: u64,
    pub hits: u64,
    pub rebuilds: u64,
}

impl Default for StyledLayerCache {
    fn default() -> Self {
        Self::new(8)
    }
}

impl StyledLayerCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: max_entries.max(2),
            frame: 1,
            hits: 0,
            rebuilds: 0,
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame = self.frame.saturating_add(1);
    }

    /// Checks whether a cached styled texture exists with exact matching signature and dimensions.
    pub fn get_hit(&mut self, layer_id: &str, sig: u64, w: u32, h: u32) -> Option<&SurfaceRgba16F> {
        let entry = self.entries.get_mut(layer_id)?;
        if entry.sig == sig && entry.surface.width == w && entry.surface.height == h {
            entry.last_used_frame = self.frame;
            self.hits = self.hits.saturating_add(1);
            Some(&entry.surface)
        } else {
            None
        }
    }

    /// Allocates or resizes a cache slot for `layer_id`, evicting the LRU entry if over budget.
    pub fn allocate_slot(
        &mut self,
        device: &wgpu::Device,
        layer_id: &str,
        sig: u64,
        w: u32,
        h: u32,
    ) -> &SurfaceRgba16F {
        if !self.entries.contains_key(layer_id) && self.entries.len() >= self.max_entries {
            if let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used_frame)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&lru_key);
            }
        }

        let frame = self.frame;
        self.rebuilds = self.rebuilds.saturating_add(1);
        let entry = self
            .entries
            .entry(layer_id.to_string())
            .or_insert_with(|| StyledLayerEntry {
                surface: SurfaceRgba16F::new(device, "ink-styled-layer-cache", w, h),
                sig,
                last_used_frame: frame,
            });
        entry
            .surface
            .ensure_size(device, "ink-styled-layer-cache", w, h);
        entry.sig = sig;
        entry.last_used_frame = frame;
        &entry.surface
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn retain_layers(&mut self, valid_ids: &HashSet<&str>) {
        self.entries.retain(|k, _| valid_ids.contains(k.as_str()));
    }
}

/// Complete pool of viewport-sized `Rgba16Float` targets and 1×1 fallback dummy textures.
pub struct CompositorTargets {
    pub width: u32,
    pub height: u32,

    // Final composited scene (read by viewport_present) & reusable backdrop copy
    pub final_scene: SurfaceRgba16F,
    pub backdrop_scratch: SurfaceRgba16F,

    // 3-Slice Baked Layer Stack Cache targets
    pub below_active_cache: SurfaceRgba16F,
    pub above_active_cache: SurfaceRgba16F,
    pub active_unit_surface: SurfaceRgba16F,

    // Live WYSIWYG Stroke targets
    pub active_layer_base_surface: SurfaceRgba16F,
    pub live_stroke_surface: SurfaceRgba16F,

    // Nested stack targets (grown on demand by folder/clipping nesting depth)
    pub folder_stack: Vec<SurfaceRgba16F>,
    pub clip_mask_stack: Vec<SurfaceRgba16F>,
    pub frame_mask_stack: Vec<SurfaceRgba16F>,

    // Reusable Layer Styles intermediate passes
    pub style_src: SurfaceRgba16F,
    pub style_blur_tmp: SurfaceRgba16F,
    pub style_shadow_blur: SurfaceRgba16F,
    pub style_glow_blur: SurfaceRgba16F,

    // Lazily-allocated Impasto Relief Lighting passes (0 VRAM cost on non-impasto documents!)
    pub impasto_height: Option<SurfaceR16F>,
    pub impasto_color_scratch: Option<SurfaceRgba16F>,
    pub impasto_lit_scratch: Option<SurfaceRgba16F>,

    // 1×1 immutable dummy fallback textures so unused bind-group slots always bind validly
    pub dummy_transparent_rgba16f: wgpu::Texture,
    pub dummy_transparent_rgba16f_view: wgpu::TextureView,
    pub dummy_white_rgba16f: wgpu::Texture,
    pub dummy_white_rgba16f_view: wgpu::TextureView,
    pub dummy_white_r8: wgpu::Texture,
    pub dummy_white_r8_view: wgpu::TextureView,
    pub dummy_lut_rgba8: wgpu::Texture,
    pub dummy_lut_rgba8_view: wgpu::TextureView,
}

impl CompositorTargets {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);

        let (dummy_transparent_rgba16f, dummy_transparent_rgba16f_view) =
            create_1x1_rgba16f(device, queue, "ink-dummy-transparent-16f", [0.0, 0.0, 0.0, 0.0]);
        let (dummy_white_rgba16f, dummy_white_rgba16f_view) =
            create_1x1_rgba16f(device, queue, "ink-dummy-white-16f", [1.0, 1.0, 1.0, 1.0]);
        let (dummy_white_r8, dummy_white_r8_view) =
            create_1x1_r8(device, queue, "ink-dummy-white-r8", 255);
        let (dummy_lut_rgba8, dummy_lut_rgba8_view) =
            create_identity_lut_rgba8(device, queue);

        Self {
            width: w,
            height: h,
            final_scene: SurfaceRgba16F::new(device, "ink-comp-final-scene", w, h),
            backdrop_scratch: SurfaceRgba16F::new(device, "ink-comp-backdrop-scratch", w, h),
            below_active_cache: SurfaceRgba16F::new(device, "ink-comp-below-cache", w, h),
            above_active_cache: SurfaceRgba16F::new(device, "ink-comp-above-cache", w, h),
            active_unit_surface: SurfaceRgba16F::new(device, "ink-comp-active-unit", w, h),
            active_layer_base_surface: SurfaceRgba16F::new(device, "ink-comp-active-base", w, h),
            live_stroke_surface: SurfaceRgba16F::new(device, "ink-comp-live-stroke", w, h),
            folder_stack: vec![SurfaceRgba16F::new(device, "ink-comp-folder-0", w, h)],
            clip_mask_stack: vec![SurfaceRgba16F::new(device, "ink-comp-clip-0", w, h)],
            frame_mask_stack: vec![SurfaceRgba16F::new(device, "ink-comp-frame-0", w, h)],
            style_src: SurfaceRgba16F::new(device, "ink-comp-style-src", w, h),
            style_blur_tmp: SurfaceRgba16F::new(device, "ink-comp-style-blur-tmp", w, h),
            style_shadow_blur: SurfaceRgba16F::new(device, "ink-comp-style-shadow-blur", w, h),
            style_glow_blur: SurfaceRgba16F::new(device, "ink-comp-style-glow-blur", w, h),
            impasto_height: None,
            impasto_color_scratch: None,
            impasto_lit_scratch: None,
            dummy_transparent_rgba16f,
            dummy_transparent_rgba16f_view,
            dummy_white_rgba16f,
            dummy_white_rgba16f_view,
            dummy_white_r8,
            dummy_white_r8_view,
            dummy_lut_rgba8,
            dummy_lut_rgba8_view,
        }
    }

    /// Resizes all viewport-sized compositor targets. Returns `true` if resized.
    pub fn ensure_size(&mut self, device: &wgpu::Device, width: u32, height: u32) -> bool {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return false;
        }
        self.width = w;
        self.height = h;
        self.final_scene.ensure_size(device, "ink-comp-final-scene", w, h);
        self.backdrop_scratch
            .ensure_size(device, "ink-comp-backdrop-scratch", w, h);
        self.below_active_cache
            .ensure_size(device, "ink-comp-below-cache", w, h);
        self.above_active_cache
            .ensure_size(device, "ink-comp-above-cache", w, h);
        self.active_unit_surface
            .ensure_size(device, "ink-comp-active-unit", w, h);
        self.active_layer_base_surface
            .ensure_size(device, "ink-comp-active-base", w, h);
        self.live_stroke_surface
            .ensure_size(device, "ink-comp-live-stroke", w, h);
        for (i, surf) in self.folder_stack.iter_mut().enumerate() {
            surf.ensure_size(device, &format!("ink-comp-folder-{i}"), w, h);
        }
        for (i, surf) in self.clip_mask_stack.iter_mut().enumerate() {
            surf.ensure_size(device, &format!("ink-comp-clip-{i}"), w, h);
        }
        for (i, surf) in self.frame_mask_stack.iter_mut().enumerate() {
            surf.ensure_size(device, &format!("ink-comp-frame-{i}"), w, h);
        }
        self.style_src.ensure_size(device, "ink-comp-style-src", w, h);
        self.style_blur_tmp
            .ensure_size(device, "ink-comp-style-blur-tmp", w, h);
        self.style_shadow_blur
            .ensure_size(device, "ink-comp-style-shadow-blur", w, h);
        self.style_glow_blur
            .ensure_size(device, "ink-comp-style-glow-blur", w, h);
        if let Some(ref mut surf) = self.impasto_height {
            surf.ensure_size(device, "ink-comp-impasto-height", w, h);
        }
        if let Some(ref mut surf) = self.impasto_color_scratch {
            surf.ensure_size(device, "ink-comp-impasto-color-scratch", w, h);
        }
        if let Some(ref mut surf) = self.impasto_lit_scratch {
            surf.ensure_size(device, "ink-comp-impasto-lit-scratch", w, h);
        }
        true
    }

    /// Lazily allocates the viewport `R16Float` heightfield and `Rgba16Float` relief scratch surfaces.
    pub fn ensure_impasto_surfaces(&mut self, device: &wgpu::Device) {
        let w = self.width;
        let h = self.height;
        self.impasto_height
            .get_or_insert_with(|| SurfaceR16F::new(device, "ink-comp-impasto-height", w, h));
        self.impasto_color_scratch.get_or_insert_with(|| {
            SurfaceRgba16F::new(device, "ink-comp-impasto-color-scratch", w, h)
        });
        self.impasto_lit_scratch.get_or_insert_with(|| {
            SurfaceRgba16F::new(device, "ink-comp-impasto-lit-scratch", w, h)
        });
    }

    pub fn ensure_folder_depth(&mut self, device: &wgpu::Device, depth: usize) {
        while self.folder_stack.len() <= depth {
            let i = self.folder_stack.len();
            self.folder_stack.push(SurfaceRgba16F::new(
                device,
                &format!("ink-comp-folder-{i}"),
                self.width,
                self.height,
            ));
        }
    }

    pub fn ensure_clip_depth(&mut self, device: &wgpu::Device, depth: usize) {
        while self.clip_mask_stack.len() <= depth {
            let i = self.clip_mask_stack.len();
            self.clip_mask_stack.push(SurfaceRgba16F::new(
                device,
                &format!("ink-comp-clip-{i}"),
                self.width,
                self.height,
            ));
        }
    }

    pub fn ensure_frame_depth(&mut self, device: &wgpu::Device, depth: usize) {
        while self.frame_mask_stack.len() <= depth {
            let i = self.frame_mask_stack.len();
            self.frame_mask_stack.push(SurfaceRgba16F::new(
                device,
                &format!("ink-comp-frame-{i}"),
                self.width,
                self.height,
            ));
        }
    }
}

fn create_1x1_rgba16f(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    rgba: [f32; 4],
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut bytes = [0u8; 8];
    for (i, &c) in rgba.iter().enumerate() {
        let bits = half::f16::from_f32(c).to_bits().to_le_bytes();
        bytes[i * 2] = bits[0];
        bytes[i * 2 + 1] = bits[1];
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn create_1x1_r8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    val: u8,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &[val],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(1),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn create_identity_lut_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ink-dummy-identity-lut"),
        size: wgpu::Extent3d {
            width: 256,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut data = vec![0u8; 256 * 4];
    for i in 0..256usize {
        let v = i as u8;
        data[i * 4] = v;
        data[i * 4 + 1] = v;
        data[i * 4 + 2] = v;
        data[i * 4 + 3] = 255;
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(256 * 4),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 256,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}
