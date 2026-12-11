//! CPU compatibility backend.
//!
//! Used when the PC has no hardware DX12 adapter that wgpu accepts (Intel HD 4200–5500,
//! NVIDIA Fermi, VMs, RDP sessions) or when the GPU device keeps getting lost. The canvas is
//! composited and painted on the CPU (Rayon) from the same `DocumentManager` / sparse tiles /
//! history as the GPU path, and the finished frame is shown through a D3D11 composition swapchain
//! on the same DirectComposition visual — so files, layers and undo stay fully compatible.

pub mod backend;
pub mod present;
pub mod preview;
pub mod selection;
pub mod stroke;
pub mod transform;
pub mod viewport;

/// Adapter name reported in diagnostics / `native_engine_get_status` while the CPU backend runs.
/// Contains "software" so the UI's `isSoftwareRendererString` picks the light performance profile.
pub const CPU_ADAPTER_NAME: &str = "InkStudio CPU Renderer (software compatibility)";

/// Backend label reported in `EngineDiagnostics::backend`.
pub const CPU_BACKEND_LABEL: &str = "CPU";
