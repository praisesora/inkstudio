//! Chooses the color format of the viewport compositor targets (`FinalScene`, the 3-slice stack
//! cache, live-stroke, folder/clip/style scratch surfaces).
//!
//! `Rgba16Float` costs 8 B/px per surface; `Rgba8Unorm` costs 4 B/px. Every live frame reads and
//! writes several of these full-viewport surfaces, so on shared-memory integrated GPUs, software
//! rasterizers and 4K+ displays the 8-bit format roughly halves both compositor VRAM and frame
//! bandwidth. All compositor surfaces hold premultiplied colour, so an 8-bit surface adds at most
//! ±0.5/255 per channel to the composited result: the same precision as the 8-bit tile atlas
//! and the 8-bit swapchain the frame is shown on. The brush stroke pool stays 16-bit (low-flow
//! accumulation needs it) and exports/thumbnails always composite in `Rgba16Float`.

/// Viewport size from which 8-bit targets are used on any GPU (3840×2160).
pub const UHD_PIXELS: u64 = 3840 * 2160;

/// Picks the viewport compositor target format and a short human-readable reason.
///
/// `INK_COMPOSITOR_TARGETS=8|16` overrides the automatic choice.
pub fn choose_viewport_target_format(
    device_type: wgpu::DeviceType,
    viewport_pixels: u64,
    largest_display_pixels: u64,
) -> (wgpu::TextureFormat, &'static str) {
    choose_with_override(
        std::env::var("INK_COMPOSITOR_TARGETS").ok().as_deref(),
        device_type,
        viewport_pixels,
        largest_display_pixels,
    )
}

fn choose_with_override(
    env: Option<&str>,
    device_type: wgpu::DeviceType,
    viewport_pixels: u64,
    largest_display_pixels: u64,
) -> (wgpu::TextureFormat, &'static str) {
    match env.map(str::trim) {
        Some("8") => return (wgpu::TextureFormat::Rgba8Unorm, "8-bit (INK_COMPOSITOR_TARGETS=8)"),
        Some("16") => {
            return (wgpu::TextureFormat::Rgba16Float, "16-bit float (INK_COMPOSITOR_TARGETS=16)")
        }
        _ => {}
    }
    match device_type {
        wgpu::DeviceType::IntegratedGpu => {
            (wgpu::TextureFormat::Rgba8Unorm, "8-bit (integrated GPU)")
        }
        wgpu::DeviceType::Cpu => (wgpu::TextureFormat::Rgba8Unorm, "8-bit (software adapter)"),
        _ if viewport_pixels >= UHD_PIXELS || largest_display_pixels >= UHD_PIXELS => {
            (wgpu::TextureFormat::Rgba8Unorm, "8-bit (4K display)")
        }
        _ => (wgpu::TextureFormat::Rgba16Float, "16-bit float"),
    }
}

/// Largest attached display in physical pixels (0 when unknown). Decided once at startup: the
/// window surface is only 1×1 when the renderer is created, so the display size stands in for
/// the eventual maximized viewport.
#[cfg(target_os = "windows")]
pub fn largest_display_pixels() -> u64 {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let mut best = 0u64;
    // SAFETY: plain DXGI enumeration; every COM object is released when dropped.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return 0;
        };
        let mut ai = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            let mut oi = 0u32;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                if let Ok(desc) = output.GetDesc() {
                    let r = desc.DesktopCoordinates;
                    let w = (r.right - r.left).max(0) as u64;
                    let h = (r.bottom - r.top).max(0) as u64;
                    best = best.max(w * h);
                }
                oi += 1;
            }
            ai += 1;
        }
    }
    best
}

/// No portable probe: Linux hosts report the size through `EngineConfig::largest_display_pixels`
/// (GDK monitors), which keeps GTK out of the engine.
#[cfg(not(target_os = "windows"))]
pub fn largest_display_pixels() -> u64 {
    0
}

/// Largest display size reported by the host (`EngineConfig::largest_display_pixels`, 0 = not
/// reported). Process-wide because there is one window engine per process.
static HOST_DISPLAY_PIXELS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Records the host-reported largest display size (0 keeps the built-in probe).
pub fn set_host_display_pixels(pixels: u64) {
    HOST_DISPLAY_PIXELS.store(pixels, std::sync::atomic::Ordering::Relaxed);
}

/// The display size the target policy uses: the host-reported size when there is one, else the
/// built-in probe (DXGI outputs on Windows, nothing on Linux).
pub fn effective_largest_display_pixels() -> u64 {
    resolve_display_pixels(
        HOST_DISPLAY_PIXELS.load(std::sync::atomic::Ordering::Relaxed),
        largest_display_pixels,
    )
}

fn resolve_display_pixels(host_reported: u64, probe: impl FnOnce() -> u64) -> u64 {
    if host_reported > 0 {
        host_reported
    } else {
        probe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integrated_software_and_4k_pick_8bit_targets() {
        let small = 1920 * 1080;
        let (f, _) = choose_with_override(None, wgpu::DeviceType::IntegratedGpu, small, small);
        assert_eq!(f, wgpu::TextureFormat::Rgba8Unorm);
        let (f, _) = choose_with_override(None, wgpu::DeviceType::Cpu, small, small);
        assert_eq!(f, wgpu::TextureFormat::Rgba8Unorm);
        let (f, _) = choose_with_override(None, wgpu::DeviceType::DiscreteGpu, small, UHD_PIXELS);
        assert_eq!(f, wgpu::TextureFormat::Rgba8Unorm);
        let (f, _) = choose_with_override(None, wgpu::DeviceType::DiscreteGpu, UHD_PIXELS, 0);
        assert_eq!(f, wgpu::TextureFormat::Rgba8Unorm);
    }

    #[test]
    fn discrete_gpu_below_4k_keeps_16bit_and_env_overrides_win() {
        let small = 2560 * 1440;
        let (f, _) = choose_with_override(None, wgpu::DeviceType::DiscreteGpu, small, small);
        assert_eq!(f, wgpu::TextureFormat::Rgba16Float);
        let (f, _) = choose_with_override(Some("8"), wgpu::DeviceType::DiscreteGpu, small, small);
        assert_eq!(f, wgpu::TextureFormat::Rgba8Unorm);
        let (f, _) = choose_with_override(Some("16"), wgpu::DeviceType::IntegratedGpu, small, small);
        assert_eq!(f, wgpu::TextureFormat::Rgba16Float);
    }

    #[test]
    fn host_reported_display_size_wins_and_zero_keeps_the_probe() {
        assert_eq!(resolve_display_pixels(UHD_PIXELS, || 1), UHD_PIXELS);
        assert_eq!(resolve_display_pixels(0, || 1920 * 1080), 1920 * 1080);
        let mut probed = false;
        let _ = resolve_display_pixels(5, || {
            probed = true;
            0
        });
        assert!(!probed, "a host-reported size must not run the probe");
    }

    #[test]
    fn host_reported_4k_monitor_picks_8bit_targets_on_a_discrete_gpu() {
        // A maximized window on a 4K Linux monitor starts as a 1×1 surface: only the
        // host-reported display size can select the 8-bit targets up front.
        let display = resolve_display_pixels(3840 * 2160, largest_display_pixels);
        let (f, reason) = choose_with_override(None, wgpu::DeviceType::DiscreteGpu, 1, display);
        assert_eq!(f, wgpu::TextureFormat::Rgba8Unorm);
        assert!(reason.contains("4K"));
    }
}
