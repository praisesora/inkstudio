import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const setZoom = vi.fn(async () => {});
vi.mock('@tauri-apps/api/webview', () => ({
  getCurrentWebview: () => ({ setZoom }),
}));

import {
  applyInterfaceScale,
  getEffectivePhysicalDpr,
  isWebKitGtkRuntime,
  resetInterfaceScaleState,
} from '../interfaceScale';

const UA = {
  webview2:
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0',
  webkitGtk: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko)',
  webkitGtkNoLinuxInUa: 'Mozilla/5.0 (X11) AppleWebKit/605.1.15 (KHTML, like Gecko)',
  linuxChrome: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
  macWkWebView: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)',
};

function stubRuntime(opts: { ua: string; platform?: string; dpr?: number; tauri?: boolean }) {
  vi.stubGlobal('navigator', { userAgent: opts.ua, platform: opts.platform ?? '' });
  const win: Record<string, unknown> = { devicePixelRatio: opts.dpr };
  if (opts.tauri !== false) win.__TAURI_INTERNALS__ = {};
  vi.stubGlobal('window', win);
}

describe('getEffectivePhysicalDpr (setZoom vs devicePixelRatio)', () => {
  beforeEach(() => {
    resetInterfaceScaleState();
    setZoom.mockClear();
  });

  afterEach(() => {
    resetInterfaceScaleState();
    vi.unstubAllGlobals();
  });

  it('Windows / WebView2: exactly window.devicePixelRatio, zoom never folded in', async () => {
    stubRuntime({ ua: UA.webview2, platform: 'Win32', dpr: 1.5 });
    await applyInterfaceScale(125);
    expect(setZoom).toHaveBeenCalledWith(1.25);
    expect(isWebKitGtkRuntime()).toBe(false);
    // WebView2 already multiplies devicePixelRatio by the zoom itself.
    expect(getEffectivePhysicalDpr()).toBe(1.5);
  });

  it('Windows: falls back to 1 like `devicePixelRatio || 1`', () => {
    stubRuntime({ ua: UA.webview2, platform: 'Win32', dpr: 0 });
    expect(getEffectivePhysicalDpr()).toBe(1);
    stubRuntime({ ua: UA.webview2, platform: 'Win32', dpr: undefined });
    expect(getEffectivePhysicalDpr()).toBe(1);
  });

  it('Linux / WebKitGTK: devicePixelRatio times the native WebView zoom', async () => {
    stubRuntime({ ua: UA.webkitGtk, platform: 'Linux x86_64', dpr: 2 });
    expect(isWebKitGtkRuntime()).toBe(true);
    expect(getEffectivePhysicalDpr()).toBe(2);

    await applyInterfaceScale(125);
    expect(getEffectivePhysicalDpr()).toBeCloseTo(2.5, 10);

    await applyInterfaceScale(60);
    expect(getEffectivePhysicalDpr()).toBeCloseTo(1.2, 10);

    await applyInterfaceScale(100);
    expect(getEffectivePhysicalDpr()).toBe(2);
  });

  it('Linux / WebKitGTK at fractional HiDPI: CSS rects map onto whole device pixels', async () => {
    // GTK3 renders 150% desktop scaling at an integer scale of 2; the UI at 150% on top.
    stubRuntime({ ua: UA.webkitGtk, platform: 'Linux x86_64', dpr: 2 });
    await applyInterfaceScale(150);
    const dpr = getEffectivePhysicalDpr();
    expect(dpr).toBeCloseTo(3, 10);
    // A 100 CSS px wide panel at 150% UI covers 300 physical pixels, as the native view sees it.
    expect(Math.round(100 * dpr)).toBe(300);
  });

  it('detects Linux from navigator.platform when the UA omits it', () => {
    stubRuntime({ ua: UA.webkitGtkNoLinuxInUa, platform: 'Linux x86_64', dpr: 1 });
    expect(isWebKitGtkRuntime()).toBe(true);
  });

  it('is never WebKitGTK for Chromium on Linux, macOS WKWebView, or a plain browser', async () => {
    stubRuntime({ ua: UA.linuxChrome, platform: 'Linux x86_64', dpr: 1 });
    expect(isWebKitGtkRuntime()).toBe(false);

    stubRuntime({ ua: UA.macWkWebView, platform: 'MacIntel', dpr: 2 });
    expect(isWebKitGtkRuntime()).toBe(false);
    await applyInterfaceScale(125);
    expect(getEffectivePhysicalDpr()).toBe(2);

    resetInterfaceScaleState();
    stubRuntime({ ua: UA.webkitGtk, platform: 'Linux x86_64', dpr: 1, tauri: false });
    expect(isWebKitGtkRuntime()).toBe(false);
    expect(getEffectivePhysicalDpr()).toBe(1);
  });
});
