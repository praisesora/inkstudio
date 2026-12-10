//! Lightweight GPU adapter listing for hardware info on Linux (settings, diagnostics).
//!
//! Creates a bare Vulkan instance, lists its physical devices and drops the instance again: no
//! window, surface or logical device is created, so it is safe to call while the engine runs.

/// What kind of device an adapter is, as Vulkan reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuAdapterKind {
    Discrete,
    Integrated,
    /// Virtual GPU (VM passthrough / paravirtual).
    Virtual,
    /// Software rasterizer (llvmpipe / lavapipe).
    Cpu,
    Other,
}

/// One Vulkan physical device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuAdapterSummary {
    pub name: String,
    /// PCI vendor ID (0x10DE NVIDIA, 0x1002 AMD, 0x8086 Intel); 0 when unknown.
    pub vendor_id: u32,
    /// PCI device ID; 0 when unknown.
    pub device_id: u32,
    pub kind: GpuAdapterKind,
    /// Driver name and version as the driver reports them (may be empty).
    pub driver: String,
    /// Size of the largest `DEVICE_LOCAL` memory heap. For a discrete GPU this is its VRAM;
    /// for integrated and software adapters it is a share of system RAM.
    pub device_local_bytes: u64,
}

fn kind_of(device_type: wgpu::DeviceType) -> GpuAdapterKind {
    match device_type {
        wgpu::DeviceType::DiscreteGpu => GpuAdapterKind::Discrete,
        wgpu::DeviceType::IntegratedGpu => GpuAdapterKind::Integrated,
        wgpu::DeviceType::VirtualGpu => GpuAdapterKind::Virtual,
        wgpu::DeviceType::Cpu => GpuAdapterKind::Cpu,
        wgpu::DeviceType::Other => GpuAdapterKind::Other,
    }
}

fn largest_device_local_heap(adapter: &wgpu::Adapter) -> u64 {
    // SAFETY: the HAL adapter is only borrowed for this read-only query while `adapter`
    // (and with it the Vulkan instance) is alive; no handles escape this function.
    unsafe {
        let Some(hal) = adapter.as_hal::<wgpu::hal::api::Vulkan>() else {
            return 0;
        };
        let instance = hal.shared_instance().raw_instance();
        let props = instance.get_physical_device_memory_properties(hal.raw_physical_device());
        props
            .memory_heaps_as_slice()
            .iter()
            .filter(|heap| heap.flags.contains(ash::vk::MemoryHeapFlags::DEVICE_LOCAL))
            .map(|heap| heap.size)
            .max()
            .unwrap_or(0)
    }
}

/// Lists the Vulkan adapters of this machine. Returns an empty list when no Vulkan loader or
/// driver is installed.
pub fn enumerate_gpu_adapters() -> Vec<GpuAdapterSummary> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    desc.flags = wgpu::InstanceFlags::empty();
    let instance = wgpu::Instance::new(desc);
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    adapters
        .iter()
        .map(|adapter| {
            let info = adapter.get_info();
            let driver = [info.driver.trim(), info.driver_info.trim()]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" ");
            GpuAdapterSummary {
                name: info.name.trim().to_string(),
                vendor_id: info.vendor,
                device_id: info.device,
                kind: kind_of(info.device_type),
                driver,
                device_local_bytes: largest_device_local_heap(adapter),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_without_panicking_and_reports_sane_fields() {
        let adapters = enumerate_gpu_adapters();
        for a in &adapters {
            assert!(!a.name.is_empty(), "adapter without a name: {a:?}");
            eprintln!("[gpu_adapters] {a:?}");
        }
        // The CI image installs Mesa's lavapipe, so at least the software adapter is there.
        if std::env::var_os("CI").is_some() {
            assert!(!adapters.is_empty(), "no Vulkan adapter found on CI (lavapipe expected)");
        }
    }

    #[test]
    fn is_repeatable() {
        let first: Vec<_> = enumerate_gpu_adapters().into_iter().map(|a| a.name).collect();
        let second: Vec<_> = enumerate_gpu_adapters().into_iter().map(|a| a.name).collect();
        assert_eq!(first, second);
    }
}
