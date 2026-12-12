import { isTauriEnvironment } from './tauriEnv';

export const MIN_INTERFACE_SCALE = 60;
export const MAX_INTERFACE_SCALE = 200;
export const DEFAULT_INTERFACE_SCALE = 100;
export const INTERFACE_SCALE_STEP = 5;
export const INTERFACE_SCALE_PRESETS = [60, 80, 100, 125, 150, 200] as const;

let activeNativeWebviewZoom = 1;
let lastAppliedNativeScale: number | null = null;
/**
 * GTK/Tauri toplevel display scale factor (`window.scale_factor()`, independent of WebKit page
 * zoom) on Linux/WebKitGTK. Populated lazily by `ensureLinuxDisplayScaleSync()` and kept live
 * via `getCurrentWindow().onScaleChanged(...)`.
 */
let nativeDisplayScaleFactor: number | null = null;
/**
 * Baseline `window.devicePixelRatio` observed while WebKitGTK page zoom was at 100%, used as a
 * fallback before `scaleFactor()` resolves (or in tests without `@tauri-apps/api/window`).
 */
let baselineRawDprAtZoom1: number | null = null;
let linuxScaleSyncPromise: Promise<void> | null = null;
let linuxScaleSyncGen = 0;
let linuxScaleUnlisten: (() => void) | null = null;
let applySequence = 0;

/**
 * Clamps and normalizes an interface scale percentage into the supported [60, 200] range.
 */
export function clampInterfaceScale(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    return DEFAULT_INTERFACE_SCALE;
  }
  return Math.max(MIN_INTERFACE_SCALE, Math.min(MAX_INTERFACE_SCALE, Math.round(value)));
}

/**
 * Returns the active Tauri native WebView zoom factor (1.0 when running in web mode or at 100%).
 * Used by native tablet input to convert OS window client coordinates into zoomed CSS pixels.
 */
export function getActiveNativeWebviewZoom(): number {
  return activeNativeWebviewZoom;
}

/**
 * `true` inside the Tauri desktop app on Linux, where the page runs in WebKitGTK. Always `false`
 * on Windows, macOS, and plain browsers.
 */
export function isWebKitGtkRuntime(): boolean {
  if (!isTauriEnvironment() || typeof navigator === 'undefined') return false;
  const ua = navigator.userAgent || '';
  const platform = navigator.platform || '';
  return (
    (ua.includes('Linux') || platform.includes('Linux')) &&
    ua.includes('AppleWebKit') &&
    !ua.includes('Chrome') &&
    !ua.includes('Edg')
  );
}

function recordBaselineDprIfUnzoomed(raw: number): void {
  if (
    Math.abs(activeNativeWebviewZoom - 1) <= 1e-4 &&
    Number.isFinite(raw) &&
    raw > 0
  ) {
    baselineRawDprAtZoom1 = raw;
  }
}

/**
 * Queries Tauri's native window scale factor (GTK `window.scale_factor()`, independent of WebKit
 * page zoom) and subscribes to monitor scale changes on Linux/WebKitGTK.
 *
 * Safe to call repeatedly; concurrent and repeated calls share a single subscription.
 */
export function ensureLinuxDisplayScaleSync(): Promise<void> {
  if (!isWebKitGtkRuntime()) return Promise.resolve();
  if (linuxScaleSyncPromise) return linuxScaleSyncPromise;

  const gen = ++linuxScaleSyncGen;
  const task = (async () => {
    try {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      const win = getCurrentWindow();
      const prevDpr = getEffectivePhysicalDpr();

      if (typeof win.scaleFactor === 'function') {
        const sf = await win.scaleFactor();
        if (linuxScaleSyncGen !== gen) return;
        if (Number.isFinite(sf) && sf > 0) {
          nativeDisplayScaleFactor = sf;
          const nextDpr = getEffectivePhysicalDpr();
          if (Math.abs(nextDpr - prevDpr) > 1e-3) {
            notifyInterfaceScaleApplied(
              Math.round(activeNativeWebviewZoom * 100),
              activeNativeWebviewZoom
            );
          }
        }
      }

      if (typeof win.onScaleChanged === 'function' && !linuxScaleUnlisten) {
        const unlisten = await win.onScaleChanged(({ payload }) => {
          const sf = payload?.scaleFactor;
          if (typeof sf === 'number' && Number.isFinite(sf) && sf > 0) {
            const changed = nativeDisplayScaleFactor !== sf;
            nativeDisplayScaleFactor = sf;
            if (changed) {
              notifyInterfaceScaleApplied(
                Math.round(activeNativeWebviewZoom * 100),
                activeNativeWebviewZoom
              );
            }
          }
        });
        if (linuxScaleSyncGen !== gen) {
          unlisten();
        } else {
          linuxScaleUnlisten = unlisten;
        }
      }
    } catch {
      // Window API unavailable (e.g. unit tests without @tauri-apps/api/window mock);
      // getEffectivePhysicalDpr() falls back to baseline/integer heuristics.
    }
  })();

  linuxScaleSyncPromise = task;
  return task;
}

/**
 * Physical pixels per CSS pixel, for converting DOM coordinates into the native engine's
 * physical space (viewport, occluders, pen / touch samples).
 * - Windows / Chromium: `window.devicePixelRatio || 1`, which already includes the UI zoom.
 * - Linux / WebKitGTK: older WebKitGTK leaves `window.devicePixelRatio` at GTK's `scale_factor`
 *   when `setZoom` is active, whereas newer WebKitGTK (2.52+ / Safari 26.4 core) already folds
 *   `pageZoomFactor` into `window.devicePixelRatio`. Computing `GTK scale_factor * activeZoom`
 *   directly (with a fold-aware fallback before Tauri's `scaleFactor()` resolves) produces the
 *   exact native physical-to-CSS ratio on every WebKitGTK version without double-multiplying.
 */
export function getEffectivePhysicalDpr(): number {
  const raw = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;
  if (!isWebKitGtkRuntime()) return raw;

  const zoom = activeNativeWebviewZoom;
  const safeZoom = Number.isFinite(zoom) && zoom > 0 ? zoom : 1;

  if (nativeDisplayScaleFactor !== null) {
    return nativeDisplayScaleFactor * safeZoom;
  }

  recordBaselineDprIfUnzoomed(raw);
  if (Math.abs(safeZoom - 1) <= 1e-4) {
    return raw;
  }

  // Fallback before Tauri's `scaleFactor()` resolves (or in unit tests without window mock):
  // if `window.devicePixelRatio` already reflects `S * zoom`, avoid multiplying by `zoom` twice.
  if (baselineRawDprAtZoom1 !== null && Math.abs(raw - baselineRawDprAtZoom1 * safeZoom) < 0.02) {
    return raw;
  }
  const divided = raw / safeZoom;
  const nearestInt = Math.round(divided);
  if (
    Math.abs(raw - Math.round(raw)) > 0.02 &&
    nearestInt >= 1 &&
    Math.abs(divided - nearestInt) < 0.02
  ) {
    return raw;
  }

  return raw * safeZoom;
}

/**
 * Returns the active root CSS `zoom` factor in web mode (1.0 when at 100% or when Tauri native
 * WebView zoom is active). Used to keep the WebGL2/2D viewport compositor and pointer-to-canvas
 * transforms aligned with CSS-zoomed artboard overlays (including the 3D viewport stage).
 */
export function getActiveCssZoom(): number {
  if (typeof document === 'undefined' || !document.documentElement) return 1;
  const raw = document.documentElement.style?.zoom;
  if (!raw) return 1;
  const parsed = parseFloat(String(raw));
  return Number.isFinite(parsed) && parsed > 0.25 && parsed < 4 ? parsed : 1;
}

/**
 * Resets internal interface scale tracking state (primarily for unit tests).
 */
export function resetInterfaceScaleState(): void {
  activeNativeWebviewZoom = 1;
  lastAppliedNativeScale = null;
  nativeDisplayScaleFactor = null;
  baselineRawDprAtZoom1 = null;
  linuxScaleSyncPromise = null;
  linuxScaleSyncGen += 1;
  applySequence += 1;
  if (linuxScaleUnlisten) {
    try {
      linuxScaleUnlisten();
    } catch {
      // Ignore cleanup errors in tests
    }
    linuxScaleUnlisten = null;
  }
}

export const INTERFACE_SCALE_APPLIED_EVENT = 'ink-interface-scale-applied';

function notifyInterfaceScaleApplied(scale: number, factor: number): void {
  if (typeof window === 'undefined' || typeof CustomEvent !== 'function') return;
  try {
    window.dispatchEvent(
      new CustomEvent(INTERFACE_SCALE_APPLIED_EVENT, { detail: { scale, factor } })
    );
  } catch {
    // Ignore synthetic window dispatch failures in tests
  }
}

/**
 * Applies the user's interface scale (60%–200%) across the application.
 * - On Tauri desktop, uses the native WebView zoom API (`getCurrentWebview().setZoom`) so all
 *   DOM coordinates, floating panels, modals, HiDPI canvas backing buffers, and pointer events
 *   remain 100% geometrically aligned.
 * - On Web browsers, falls back to root CSS `zoom`.
 */
export async function applyInterfaceScale(percent: number): Promise<number> {
  const clamped = clampInterfaceScale(percent);
  const factor = clamped / 100;
  const seq = ++applySequence;

  if (typeof document !== 'undefined' && document.documentElement) {
    const root = document.documentElement;
    if (typeof root.setAttribute === 'function') {
      root.setAttribute('data-ui-scale', String(clamped));
    }
    if (root.style) {
      if (typeof root.style.setProperty === 'function') {
        root.style.setProperty('--ui-scale', String(factor));
      }

      if (!isTauriEnvironment()) {
        activeNativeWebviewZoom = 1;
        lastAppliedNativeScale = null;
        root.style.zoom = clamped === DEFAULT_INTERFACE_SCALE ? '' : String(factor);
        notifyInterfaceScaleApplied(clamped, factor);
        return clamped;
      }

      // Clear any web CSS zoom when native WebView zoom is active
      root.style.zoom = '';
    } else if (!isTauriEnvironment()) {
      activeNativeWebviewZoom = 1;
      lastAppliedNativeScale = null;
      notifyInterfaceScaleApplied(clamped, factor);
      return clamped;
    }
  }

  if (isTauriEnvironment()) {
    if (isWebKitGtkRuntime()) {
      if (typeof window !== 'undefined') {
        recordBaselineDprIfUnzoomed(window.devicePixelRatio || 1);
      }
      await ensureLinuxDisplayScaleSync();
      if (seq !== applySequence) return clamped;
    }

    if (lastAppliedNativeScale !== clamped) {
      lastAppliedNativeScale = clamped;
      try {
        const { getCurrentWebview } = await import('@tauri-apps/api/webview');
        await getCurrentWebview().setZoom(factor);
      } catch (err) {
        console.warn('Failed to apply native WebView interface scale:', err);
      }
      if (seq !== applySequence) return clamped;
      activeNativeWebviewZoom = factor;
      notifyInterfaceScaleApplied(clamped, factor);
    } else {
      activeNativeWebviewZoom = factor;
    }
  } else {
    activeNativeWebviewZoom = 1;
  }

  return clamped;
}
