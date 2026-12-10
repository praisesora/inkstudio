//! Linux window-target checks that run headless on CI (`ubuntu-22.04`, Mesa lavapipe):
//! the GPU external-frame readback, the CPU renderer feeding an external sink end to end, and
//! the rule that a window target never runs on the software Vulkan rasterizer by itself.

use crate::compositor::CompositorDisplayConfig;
use crate::document::{CanvasColorMode, CanvasDimensions, Document, LayerNode, LayerNodeMeta};
use crate::engine::{EngineConfig, EngineHandle};
use crate::gpu::GpuRenderer;
use crate::tiles::{RectI32, SparseLayerGrid, TileFormat};
use crate::types::{
    CameraState, CursorConfig, EngineCommand, ExternalFrame, ExternalFrameSink, FrameDirtyRect,
    GpuInitPreferences, SurfaceTarget, ViewportRect,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Received {
    width: u32,
    height: u32,
    stride: usize,
    dirty: Option<FrameDirtyRect>,
    /// BGRA of the frame's centre pixel.
    center: [u8; 4],
}

#[derive(Default)]
struct RecordingSink {
    frames: Mutex<Vec<Received>>,
}

impl RecordingSink {
    fn frames(&self) -> Vec<Received> {
        self.frames.lock().unwrap().clone()
    }
}

impl ExternalFrameSink for RecordingSink {
    fn present(&self, frame: &ExternalFrame<'_>) {
        assert!(frame.stride >= frame.width as usize * 4);
        assert!(frame.bytes.len() >= frame.stride * (frame.height as usize - 1) + frame.width as usize * 4);
        let (cx, cy) = (frame.width as usize / 2, frame.height as usize / 2);
        let o = cy * frame.stride + cx * 4;
        self.frames.lock().unwrap().push(Received {
            width: frame.width,
            height: frame.height,
            stride: frame.stride,
            dirty: frame.dirty,
            center: [frame.bytes[o], frame.bytes[o + 1], frame.bytes[o + 2], frame.bytes[o + 3]],
        });
    }
}

fn red_doc(w: u32, h: u32) -> Document {
    let mut doc = Document::new_blank(
        "linux-doc",
        "Linux Doc",
        CanvasDimensions { width: w, height: h, dpi: 72 },
        CanvasColorMode::Color,
        "#00000000",
        60.0,
        20,
    );
    doc.layers.clear();
    doc.layers.push(LayerNode {
        meta: LayerNodeMeta::new_raster("fill", "Fill"),
        grid: SparseLayerGrid::new(TileFormat::Color32Bit),
    });
    doc.active_layer_id = Some("fill".into());
    let buf: Vec<u8> = std::iter::repeat_n([255u8, 0, 0, 255], (w * h) as usize).flatten().collect();
    doc.ingest_dirty_rect("fill", RectI32::new(0, 0, w, h), &buf, false, false, "test", "fill", None, None, None)
        .expect("fill layer");
    doc
}

#[test]
fn gpu_external_frame_reads_back_bgra_into_the_sink_and_reuses_its_staging_buffer() {
    let _gpu = crate::lock_dx12_test();
    let sink = Arc::new(RecordingSink::default());
    // A window target never picks the software adapter on its own; the test asks for it so it
    // runs on CI's lavapipe.
    let prefs = GpuInitPreferences { force_software_adapter: true, ..Default::default() };
    let mut renderer = match GpuRenderer::new_with_options(
        SurfaceTarget::ExternalFrame { sink: sink.clone(), width: 64, height: 32 },
        128,
        64,
        64 * 1024 * 1024,
        prefs,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Skipping external-frame GPU test (no Vulkan adapter): {e}");
            return;
        }
    };
    assert!(renderer.composition_mode_label().starts_with("GTK Overlay (Vulkan"));
    let doc = red_doc(128, 64);
    let display = CompositorDisplayConfig { show_checkerboard: false, ..Default::default() };
    let cam = CameraState { pan_x: 64.0, pan_y: 32.0, zoom: 1.0, ..Default::default() };
    let vp = ViewportRect { x_px: 0, y_px: 0, width_px: 64, height_px: 32, dpr: 1.0 };
    for _ in 0..2 {
        renderer.render_document_frame(&doc, None, &display, &vp, &cam, &[], false, false, &CursorConfig::default(), None, true);
    }
    let frames = sink.frames();
    assert_eq!(frames.len(), 2, "one sink call per presented frame");
    for f in &frames {
        assert_eq!((f.width, f.height), (64, 32));
        assert_eq!(f.stride, 256);
        assert_eq!(f.dirty, None);
        // Red in BGRA memory order, opaque.
        assert!(f.center[2] > 240 && f.center[0] < 16 && f.center[1] < 16 && f.center[3] == 255, "{:?}", f.center);
    }
    assert_eq!(renderer.external_staging_allocations(), Some(1), "staging buffer is persistent");

    // A resize gives a new frame size with a 256-byte aligned row pitch and one new buffer.
    let vp2 = ViewportRect { width_px: 100, height_px: 40, ..vp };
    renderer.render_document_frame(&doc, None, &display, &vp2, &cam, &[], false, false, &CursorConfig::default(), None, true);
    let last = sink.frames().last().cloned().expect("frame after resize");
    assert_eq!((last.width, last.height, last.stride), (100, 40, 512));
    assert_eq!(renderer.external_staging_allocations(), Some(2));
    // Recovery rebuilds on the same sink.
    assert!(matches!(renderer.surface_target_for_recovery(), SurfaceTarget::ExternalFrame { width: 100, height: 40, .. }));
}

fn wait_for_frames(sink: &RecordingSink, timeout: Duration) -> Vec<Received> {
    let deadline = Instant::now() + timeout;
    loop {
        let frames = sink.frames();
        if !frames.is_empty() || Instant::now() >= deadline {
            return frames;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn spawn_external_engine(sink: Arc<RecordingSink>, prefs: GpuInitPreferences) -> EngineHandle {
    let (handle, _producers) = EngineHandle::spawn(
        SurfaceTarget::ExternalFrame { sink, width: 1, height: 1 },
        EngineConfig {
            doc_width: 96,
            doc_height: 64,
            gpu_preferences: prefs,
            largest_display_pixels: 3840 * 2160,
            ..Default::default()
        },
    )
    .expect("engine must start: window targets fall back to the CPU renderer");
    {
        let docs = handle.documents();
        let mut mgr = docs.write();
        mgr.create_document(
            "ext-doc",
            "Ext Doc",
            CanvasDimensions { width: 96, height: 64, dpi: 72 },
            CanvasColorMode::Color,
            "#ffffff",
            60.0,
        );
    }
    handle.send_command(EngineCommand::SyncActiveDocument);
    handle.send_command(EngineCommand::SetVisible(true));
    handle.send_command(EngineCommand::SetViewport(ViewportRect {
        x_px: 0,
        y_px: 0,
        width_px: 80,
        height_px: 48,
        dpr: 1.0,
    }));
    handle.send_command(EngineCommand::SetCamera(CameraState {
        pan_x: 48.0,
        pan_y: 32.0,
        zoom: 1.0,
        ..Default::default()
    }));
    handle
}

#[test]
fn cpu_renderer_presents_viewport_frames_into_an_external_sink() {
    let sink = Arc::new(RecordingSink::default());
    let handle = spawn_external_engine(
        sink.clone(),
        GpuInitPreferences { force_cpu_renderer: true, ..Default::default() },
    );
    let frames = wait_for_frames(&sink, Duration::from_secs(10));
    handle.shutdown();
    let first = frames.first().expect("the CPU renderer must hand frames to the sink");
    assert_eq!((first.width, first.height), (80, 48));
    assert_eq!(first.stride, 80 * 4);
    assert_eq!(first.dirty, None, "the first frame is sent whole");
    // White paper at the viewport centre.
    assert!(first.center.iter().all(|&c| c > 240), "{:?}", first.center);
    assert_eq!(handle.diagnostics().backend, crate::cpu::CPU_BACKEND_LABEL);
}

#[test]
fn capture_helpers_pick_copy_src_and_pack_bgra_rows() {
    use wgpu::{TextureFormat as F, TextureUsages as U};
    assert_eq!(crate::gpu::linux_swapchain_usage(U::RENDER_ATTACHMENT), U::RENDER_ATTACHMENT);
    assert_eq!(
        crate::gpu::linux_swapchain_usage(U::RENDER_ATTACHMENT | U::COPY_SRC | U::COPY_DST),
        U::RENDER_ATTACHMENT | U::COPY_SRC
    );
    // Two 1-pixel rows padded to 8 bytes; alpha is forced opaque.
    let rows = [1u8, 2, 3, 4, 9, 9, 9, 9, 5, 6, 7, 8, 9, 9, 9, 9];
    assert_eq!(
        crate::gpu::readback_rows_to_bgra(&rows, 1, 2, 8, F::Bgra8UnormSrgb).unwrap(),
        vec![1, 2, 3, 255, 5, 6, 7, 255]
    );
    assert_eq!(
        crate::gpu::readback_rows_to_bgra(&rows, 1, 2, 8, F::Rgba8Unorm).unwrap(),
        vec![3, 2, 1, 255, 7, 6, 5, 255]
    );
    assert!(crate::gpu::readback_rows_to_bgra(&rows, 1, 2, 8, F::Rgba16Float).is_err());
    assert!(crate::gpu::readback_rows_to_bgra(&rows[..10], 1, 2, 8, F::Bgra8Unorm).is_err());
}

#[test]
fn gpu_viewport_capture_reads_back_the_next_rendered_frame() {
    let _gpu = crate::lock_dx12_test();
    let sink = Arc::new(RecordingSink::default());
    let prefs = GpuInitPreferences { force_software_adapter: true, ..Default::default() };
    let mut renderer = match GpuRenderer::new_with_options(
        SurfaceTarget::ExternalFrame { sink: sink.clone(), width: 64, height: 32 },
        128,
        64,
        64 * 1024 * 1024,
        prefs,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Skipping viewport capture GPU test (no Vulkan adapter): {e}");
            return;
        }
    };
    let doc = red_doc(128, 64);
    let display = CompositorDisplayConfig { show_checkerboard: false, ..Default::default() };
    let cam = CameraState { pan_x: 64.0, pan_y: 32.0, zoom: 1.0, ..Default::default() };
    let vp = ViewportRect { x_px: 0, y_px: 0, width_px: 64, height_px: 32, dpr: 1.0 };
    let (tx, rx) = crossbeam_channel::bounded(1);
    renderer.request_viewport_capture(tx);
    renderer.render_document_frame(&doc, None, &display, &vp, &cam, &[], false, false, &CursorConfig::default(), None, true);
    let (w, h, bgra) = rx.try_recv().expect("answered by the rendered frame").expect("capture");
    assert_eq!((w, h, bgra.len()), (64, 32, 64 * 32 * 4));
    let o = (16 * 64 + 32) * 4;
    assert!(bgra[o + 2] > 240 && bgra[o] < 16 && bgra[o + 1] < 16 && bgra[o + 3] == 255, "{:?}", &bgra[o..o + 4]);
    assert!(!renderer.take_viewport_capture_redraw(), "no swapchain frame was skipped");
    // The frame still reached the host, and a capture is one-shot.
    assert_eq!(sink.frames().len(), 1);
    renderer.render_document_frame(&doc, None, &display, &vp, &cam, &[], false, false, &CursorConfig::default(), None, true);
    assert!(rx.try_recv().is_err());
}

#[test]
fn engine_capture_answers_on_an_idle_canvas() {
    let _gpu = crate::lock_dx12_test();
    for prefs in [
        GpuInitPreferences { force_cpu_renderer: true, ..Default::default() },
        GpuInitPreferences { force_software_adapter: true, ..Default::default() },
    ] {
        let sink = Arc::new(RecordingSink::default());
        let handle = spawn_external_engine(sink.clone(), prefs);
        assert!(!wait_for_frames(&sink, Duration::from_secs(20)).is_empty(), "first frame");
        // Let the render loop go idle before asking: the capture must schedule its own frame.
        std::thread::sleep(Duration::from_millis(300));
        let res = handle.capture_viewport_frame(Duration::from_secs(10));
        let backend = handle.diagnostics().backend;
        handle.shutdown();
        let (w, h, bgra) = res.unwrap_or_else(|e| panic!("capture on {backend}: {e}"));
        assert_eq!((w, h, bgra.len()), (80, 48, 80 * 48 * 4), "{backend}");
        // White paper at the viewport centre, opaque.
        let o = (24 * 80 + 40) * 4;
        assert!(bgra[o..o + 4].iter().all(|&c| c > 240), "{backend}: {:?}", &bgra[o..o + 4]);
    }
}

#[test]
fn window_target_never_falls_back_to_the_software_vulkan_rasterizer() {
    let _gpu = crate::lock_dx12_test();
    let sink = Arc::new(RecordingSink::default());
    let handle = spawn_external_engine(sink.clone(), GpuInitPreferences::default());
    let _ = wait_for_frames(&sink, Duration::from_secs(20));
    let diag = handle.diagnostics();
    handle.shutdown();
    // A machine with a hardware Vulkan GPU runs on it; CI (lavapipe only) gets the CPU renderer.
    if diag.backend != crate::cpu::CPU_BACKEND_LABEL {
        let name = diag.adapter_name.to_ascii_lowercase();
        assert!(
            !name.contains("llvmpipe") && !name.contains("lavapipe"),
            "a window target must not run on the software rasterizer: {}",
            diag.adapter_name
        );
    }
}
