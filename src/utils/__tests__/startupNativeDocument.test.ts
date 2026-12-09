import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mockInvoke = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

describe('Startup native document initialization (no blank transparent launch canvas)', () => {
  const g = globalThis as unknown as Record<string, unknown>;
  const savedWindow = g.window;

  beforeEach(() => {
    vi.resetModules();
    mockInvoke.mockReset();
  });

  afterEach(() => {
    if (savedWindow === undefined) {
      delete g.window;
    } else {
      g.window = savedWindow;
    }
  });

  it('awaits initNativeEngineBridge before invoking native_engine_create_document on Tauri cold launch', async () => {
    g.window = { __TAURI_INTERNALS__: {} };

    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'native_engine_is_active') {
        return true;
      }
      if (cmd === 'native_engine_create_document') {
        return {
          id: args?.docId,
          name: args?.name,
          dimensions: args?.dimensions,
          colorMode: args?.colorMode,
          defaultToneFrequency: args?.defaultToneFrequency,
          layers: [
            { id: `layer-1-${args?.docId}`, name: 'Layer 1', type: 'raster', visible: true, opacity: 1, blendMode: 'normal', locked: false, parentId: null },
            { id: `layer-bg-${args?.docId}`, name: 'Background', type: 'raster', visible: true, opacity: 1, blendMode: 'normal', locked: true, parentId: null, thumbnailUrl: 'data:image/png;base64,white' },
          ],
          activeLayerId: `layer-1-${args?.docId}`,
          history: { entries: [], index: 0, canUndo: false, canRedo: false },
          workTimeMs: 0,
        };
      }
      return null;
    });

    const bridge = await import('../nativeEngineBridge');
    expect(bridge.isNativeCanvasActive()).toBe(false);

    // Simulate cold launch creating the initial white document BEFORE useNativeEngineViewport mounts
    const snap = await bridge.createNativeDocument({
      docId: 'doc-cold-start',
      name: 'Untitled*',
      dimensions: { width: 1920, height: 1080, dpi: 300 },
      colorMode: 'color',
      backgroundHex: '#ffffff',
      defaultToneFrequency: 60,
    });

    expect(bridge.isNativeCanvasActive()).toBe(true);
    expect(snap).not.toBeNull();
    expect(snap?.id).toBe('doc-cold-start');
    expect(snap?.layers.some((l) => l.name === 'Background')).toBe(true);
    expect(mockInvoke).toHaveBeenNthCalledWith(1, 'native_engine_is_active');
    expect(mockInvoke).toHaveBeenNthCalledWith(
      2,
      'native_engine_create_document',
      expect.objectContaining({
        docId: 'doc-cold-start',
        backgroundHex: '#ffffff',
      })
    );
  });

  it('returns null without invoking Tauri IPC outside Tauri desktop runtime', async () => {
    g.window = {};
    const bridge = await import('../nativeEngineBridge');
    const snap = await bridge.createNativeDocument({
      docId: 'doc-web',
      name: 'Untitled*',
      dimensions: { width: 800, height: 600, dpi: 300 },
      backgroundHex: '#ffffff',
    });
    expect(snap).toBeNull();
    expect(mockInvoke).not.toHaveBeenCalled();
  });

  it('exposes native_engine_get_status diagnostics and promotes active state when ready', async () => {
    g.window = { __TAURI_INTERNALS__: {} };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'native_engine_get_status') {
        return {
          active: false,
          initializing: false,
          initError: 'Simulated DX12 adapter error',
          adapterName: '',
          backend: '',
          compositionMode: '',
          logPath: 'C:\\Users\\test\\AppData\\Local\\com.inkstudio.app\\engine.log',
        };
      }
      return null;
    });

    const bridge = await import('../nativeEngineBridge');
    const failedStatus = await bridge.getNativeEngineStatus();
    expect(failedStatus?.active).toBe(false);
    expect(failedStatus?.initializing).toBe(false);
    expect(failedStatus?.initError).toContain('Simulated DX12 adapter error');
    expect(bridge.isNativeCanvasActive()).toBe(false);

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'native_engine_get_status') {
        return {
          active: true,
          initializing: false,
          initError: null,
          adapterName: 'Microsoft Basic Render Driver',
          backend: 'DX12',
          compositionMode: 'DirectComposition (Child HWND Underlay)',
          logPath: 'C:\\Users\\test\\AppData\\Local\\com.inkstudio.app\\engine.log',
        };
      }
      return null;
    });

    const recoveredStatus = await bridge.getNativeEngineStatus();
    expect(recoveredStatus?.active).toBe(true);
    expect(bridge.isNativeCanvasActive()).toBe(true);
  });

  it('puts only the canvas engine on WARP in software mode, not the interface', async () => {
    const { buildStartupPerformanceConfig } = await import('../performanceManager');
    const { DEFAULT_APP_SETTINGS } = await import('../../types/settings');
    const software = buildStartupPerformanceConfig({
      ...DEFAULT_APP_SETTINGS,
      renderBackend: 'canvas2d',
      desktopGraphicsApi: 'auto',
    });
    expect(software.engineSoftwareAdapter).toBe(true);
    expect(software.desktopGraphicsApi).toBe('auto');

    const hardware = buildStartupPerformanceConfig({
      ...DEFAULT_APP_SETTINGS,
      renderBackend: 'auto',
      desktopGraphicsApi: 'd3d11',
    });
    expect(hardware.engineSoftwareAdapter).toBe(false);
    expect(hardware.desktopGraphicsApi).toBe('d3d11');
  });

  it('does not pin initPromise to false when DX12 is not yet active on the first probe', async () => {
    g.window = { __TAURI_INTERNALS__: {} };
    let ready = false;
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'native_engine_is_active') {
        return ready;
      }
      if (cmd === 'native_engine_create_document') {
        return {
          id: args?.docId,
          name: args?.name,
          dimensions: args?.dimensions,
          colorMode: args?.colorMode,
          defaultToneFrequency: args?.defaultToneFrequency,
          layers: [],
          activeLayerId: null,
          history: { entries: [], index: 0, canUndo: false, canRedo: false },
          workTimeMs: 0,
        };
      }
      return null;
    });

    const bridge = await import('../nativeEngineBridge');
    expect(await bridge.initNativeEngineBridge()).toBe(false);
    expect(bridge.isNativeCanvasActive()).toBe(false);

    ready = true;
    const snap = await bridge.createNativeDocument({
      docId: 'doc-after-ready',
      name: 'Untitled',
      dimensions: { width: 1920, height: 1080, dpi: 300 },
      backgroundHex: '#ffffff',
    });
    expect(bridge.isNativeCanvasActive()).toBe(true);
    expect(snap?.id).toBe('doc-after-ready');
  });

  it('awaits in-flight createNativeDocument from getNativeDocumentState to prevent duplicate creation', async () => {
    g.window = { __TAURI_INTERNALS__: {} };
    let resolveCreate!: (value: unknown) => void;
    const createGate = new Promise((res) => {
      resolveCreate = res;
    });
    let createCalls = 0;

    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'native_engine_is_active') return true;
      if (cmd === 'native_engine_create_document') {
        createCalls += 1;
        await createGate;
        return {
          id: args?.docId,
          name: args?.name,
          dimensions: args?.dimensions,
          colorMode: args?.colorMode,
          defaultToneFrequency: args?.defaultToneFrequency,
          layers: [],
          activeLayerId: null,
          history: { entries: [], index: 0, canUndo: false, canRedo: false },
          workTimeMs: 0,
        };
      }
      if (cmd === 'native_engine_get_document_state') {
        return null;
      }
      return null;
    });

    const bridge = await import('../nativeEngineBridge');
    const createP = bridge.createNativeDocument({
      docId: 'doc-race',
      name: 'Untitled',
      dimensions: { width: 1920, height: 1080, dpi: 300 },
      backgroundHex: '#ffffff',
    });
    const dupCreateP = bridge.createNativeDocument({
      docId: 'doc-race',
      name: 'Untitled',
      dimensions: { width: 1920, height: 1080, dpi: 300 },
      backgroundHex: '#ffffff',
    });
    // Wait a tick so ensureNativeBridgeActive finishes and registers the in-flight promise
    await Promise.resolve();
    await Promise.resolve();
    const stateP = bridge.getNativeDocumentState('doc-race');

    resolveCreate(undefined);
    const [created, dupCreated, state] = await Promise.all([createP, dupCreateP, stateP]);
    expect(createCalls).toBe(1);
    expect(created?.id).toBe('doc-race');
    expect(dupCreated?.id).toBe('doc-race');
    expect(state?.id).toBe('doc-race');
  });

  it('retries createNativeDocument once after a transient IPC error', async () => {
    g.window = { __TAURI_INTERNALS__: {} };
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    let attempts = 0;
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'native_engine_is_active') return true;
      if (cmd === 'native_engine_create_document') {
        attempts += 1;
        if (attempts === 1) {
          throw new Error('transient IPC error');
        }
        return {
          id: args?.docId,
          name: args?.name,
          dimensions: args?.dimensions,
          colorMode: args?.colorMode,
          defaultToneFrequency: args?.defaultToneFrequency,
          layers: [],
          activeLayerId: null,
          history: { entries: [], index: 0, canUndo: false, canRedo: false },
          workTimeMs: 0,
        };
      }
      return null;
    });

    const bridge = await import('../nativeEngineBridge');
    const snap = await bridge.createNativeDocument({
      docId: 'doc-retry',
      name: 'Untitled',
      dimensions: { width: 1920, height: 1080, dpi: 300 },
      backgroundHex: '#ffffff',
    });
    expect(attempts).toBe(2);
    expect(snap?.id).toBe('doc-retry');
    expect(warnSpy).toHaveBeenCalled();
    warnSpy.mockRestore();
  });
});
