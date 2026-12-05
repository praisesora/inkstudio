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
});
