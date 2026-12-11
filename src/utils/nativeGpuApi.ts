import { isWebKitGtkRuntime } from './interfaceScale';
import { t } from '../i18n';

/** `true` in the Tauri desktop app on Linux (WebKitGTK); `false` on Windows, macOS and the web. */
export function isLinuxDesktopApp(): boolean {
  return isWebKitGtkRuntime();
}

/**
 * Short name of the graphics API the native canvas engine uses on this desktop, for labels
 * shown before the engine reports its own `backend`: `Vulkan` on Linux, `DX12` elsewhere.
 */
export function nativeGpuBackendLabel(): 'Vulkan' | 'DX12' {
  return isLinuxDesktopApp() ? 'Vulkan' : 'DX12';
}

/** Long form for diagnostics titles and renderer names: `Vulkan` / `DirectX 12`. */
export function nativeGpuApiName(): 'Vulkan' | 'DirectX 12' {
  return isLinuxDesktopApp() ? 'Vulkan' : 'DirectX 12';
}

/** Toast when Mesh / Puppet / Cage warps are refused in CPU Compatibility Mode. */
export function meshWarpNeedsGpuMessage(): string {
  return isLinuxDesktopApp()
    ? t('Mesh, Puppet and Cage warps need the graphics card (Vulkan). In CPU Compatibility Mode use Free Transform or Perspective.')
    : t('Mesh, Puppet and Cage warps need the graphics card (DirectX 12). In CPU Compatibility Mode use Free Transform or Perspective.');
}

/** Toast when Liquify is refused in CPU Compatibility Mode. */
export function liquifyNeedsGpuMessage(): string {
  return isLinuxDesktopApp()
    ? t('Liquify needs the graphics card (Vulkan). It is not available in CPU Compatibility Mode.')
    : t('Liquify needs the graphics card (DirectX 12). It is not available in CPU Compatibility Mode.');
}
