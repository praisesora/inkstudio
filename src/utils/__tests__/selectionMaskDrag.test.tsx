import { act } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const bridge = vi.hoisted(() => ({
  nativeActive: true,
  hitBorder: true,
  calls: [] as Array<[string, ...unknown[]]>,
  selectionListeners: new Set<(ev: any) => void>(),
  customHitTest: null as null | ((x: number, y: number, r: number, docId?: string | null) => Promise<boolean>),
  customTranslate: null as null | ((dx: number, dy: number, docId?: string | null) => Promise<any>),
  customCommitFloating: null as null | ((docId?: string | null) => Promise<any>),
}));

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

vi.mock('../nativeEngineBridge', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../nativeEngineBridge')>();
  const record =
    <T,>(name: string, result: (...args: any[]) => T) =>
    async (...args: any[]) => {
      bridge.calls.push([name, ...args]);
      return result(...args);
    };
  return {
    ...actual,
    isNativeCanvasActive: () => bridge.nativeActive,
    subscribeNativeSelectionChanged: (cb: (ev: any) => void) => {
      bridge.selectionListeners.add(cb);
      return () => {
        bridge.selectionListeners.delete(cb);
      };
    },
    nativeSelectionGetState: async () => null,
    nativeSelectionHitTestBorder: (x: number, y: number, r: number, docId?: string | null) => {
      bridge.calls.push(['hitTestBorder', x, y, r, docId]);
      if (bridge.customHitTest) return bridge.customHitTest(x, y, r, docId);
      return Promise.resolve(bridge.hitBorder);
    },
    nativeSelectionPreviewOffset: record('previewOffset', (dx: number, dy: number) => ({
      active: true,
      bounds: { x: 100 + dx, y: 100 + dy, width: 100, height: 100 },
      version: 2,
      hasFloating: false,
    })),
    nativeSelectionTranslate: (dx: number, dy: number, docId?: string | null) => {
      bridge.calls.push(['translate', dx, dy, docId]);
      if (bridge.customTranslate) return bridge.customTranslate(dx, dy, docId);
      return Promise.resolve({
        active: true,
        bounds: { x: 100 + dx, y: 100 + dy, width: 100, height: 100 },
        version: 3,
        hasFloating: false,
      });
    },
    nativeSelectionLiftFloating: record('liftFloating', () => null),
    nativeSelectionMoveFloating: record('moveFloating', () => null),
    nativeSelectionCommitFloating: (docId?: string | null) => {
      bridge.calls.push(['commitFloating', docId]);
      if (bridge.customCommitFloating) return bridge.customCommitFloating(docId);
      return Promise.resolve({
        active: true,
        bounds: { x: 100, y: 100, width: 100, height: 100 },
        version: 2,
        hasFloating: false,
      });
    },
    nativeSelectRect: record('selectRect', (p: any) => ({
      active: true,
      bounds: { x: p.x, y: p.y, width: p.width, height: p.height },
      version: 4,
      hasFloating: false,
    })),
    nativeSelectLasso: record('selectLasso', () => ({
      active: true,
      bounds: { x: 120, y: 120, width: 40, height: 40 },
      version: 4,
      hasFloating: false,
    })),
    nativeSelectMagicWand: record('selectWand', () => ({
      active: true,
      bounds: { x: 140, y: 140, width: 20, height: 20 },
      version: 5,
      hasFloating: false,
    })),
    nativeDeselect: record('deselect', () => ({
      active: false,
      bounds: { x: 0, y: 0, width: 0, height: 0 },
      version: 6,
      hasFloating: false,
    })),
  };
});

import { useSelectionTools } from '../../hooks/drawing/useSelectionTools';
import { toolStoreActions } from '../../stores';
import {
  computeSelectionBorderHitRadiusDoc,
  isPointOnSelectionBorder,
} from '../selectionUtils';
import type { CanvasSelection, LayerItem } from '../../types/editor';

class MiniNode extends EventTarget {
  nodeType = 1;
  nodeName: string;
  tagName: string;
  namespaceURI = 'http://www.w3.org/1999/xhtml';
  ownerDocument: any;
  parentNode: any = null;
  childNodes: any[] = [];
  style: Record<string, string> = {};
  constructor(tag: string, doc?: any) {
    super();
    this.nodeName = tag.toUpperCase();
    this.tagName = this.nodeName;
    this.ownerDocument = doc ?? null;
  }
  appendChild(c: any) {
    c.parentNode = this;
    this.childNodes.push(c);
    return c;
  }
  removeChild(c: any) {
    const i = this.childNodes.indexOf(c);
    if (i >= 0) this.childNodes.splice(i, 1);
    c.parentNode = null;
    return c;
  }
  setPointerCapture() {}
  hasPointerCapture() {
    return false;
  }
  releasePointerCapture() {}
}

function installDom() {
  const prev = {
    window: (globalThis as any).window,
    document: (globalThis as any).document,
    HTMLElement: (globalThis as any).HTMLElement,
    HTMLIFrameElement: (globalThis as any).HTMLIFrameElement,
    Element: (globalThis as any).Element,
    Node: (globalThis as any).Node,
    IS_REACT_ACT_ENVIRONMENT: (globalThis as any).IS_REACT_ACT_ENVIRONMENT,
  };
  const doc: any = new MiniNode('#document');
  doc.nodeType = 9;
  doc.activeElement = null;
  doc.createElement = (tag: string) => new MiniNode(tag, doc);
  const win: any = new EventTarget();
  const FakeIFrame = class HTMLIFrameElement extends MiniNode {};
  win.document = doc;
  win.HTMLElement = MiniNode;
  win.HTMLIFrameElement = FakeIFrame;
  win.Element = MiniNode;
  win.Node = MiniNode;
  doc.defaultView = win;
  const container = new MiniNode('div', doc);
  (globalThis as any).window = win;
  (globalThis as any).document = doc;
  (globalThis as any).HTMLElement = MiniNode;
  (globalThis as any).HTMLIFrameElement = FakeIFrame;
  (globalThis as any).Element = MiniNode;
  (globalThis as any).Node = MiniNode;
  (globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;
  return {
    win,
    container,
    cleanup: () => {
      (globalThis as any).window = prev.window;
      (globalThis as any).document = prev.document;
      (globalThis as any).HTMLElement = prev.HTMLElement;
      (globalThis as any).HTMLIFrameElement = prev.HTMLIFrameElement;
      (globalThis as any).Element = prev.Element;
      (globalThis as any).Node = prev.Node;
      (globalThis as any).IS_REACT_ACT_ENVIRONMENT = prev.IS_REACT_ACT_ENVIRONMENT;
    },
  };
}

const makeEvt = (overrides: Partial<React.PointerEvent<HTMLElement>> = {}) =>
  ({
    pointerId: 1,
    shiftKey: false,
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    preventDefault: () => {},
    target: {
      setPointerCapture: () => {},
      hasPointerCapture: () => false,
      releasePointerCapture: () => {},
    },
    ...overrides,
  }) as unknown as React.PointerEvent<HTMLElement>;

const flush = async () => {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
};

describe('Selection border-only mask dragging', () => {
  let dom: ReturnType<typeof installDom>;
  let root: Root | null = null;

  beforeEach(() => {
    dom = installDom();
    bridge.nativeActive = true;
    bridge.hitBorder = true;
    bridge.calls = [];
    bridge.selectionListeners.clear();
    bridge.customHitTest = null;
    bridge.customTranslate = null;
    bridge.customCommitFloating = null;
    toolStoreActions.setSelectionMode('replace');
  });

  afterEach(() => {
    if (root) {
      act(() => root!.unmount());
      root = null;
    }
    dom.cleanup();
  });

  function mount(layer: LayerItem, initialSel: CanvasSelection | null, zoom = 1) {
    let api: ReturnType<typeof useSelectionTools> | null = null;
    const zoomRef = { current: zoom };
    function Harness() {
      api = useSelectionTools({
        dimensions: { width: 800, height: 800, dpi: 72 },
        colorMode: 'color',
        layers: [layer],
        activeLayer: layer,
        activeLayerId: layer.id,
        selectedLayerIds: [layer.id],
        zoomRef,
        updateLayerThumbnail: () => {},
        pushHistoryStep: () => {},
        showToast: () => {},
      });
      return null;
    }
    root = createRoot(dom.container as any);
    act(() => {
      root!.render(<Harness />);
    });
    if (initialSel) {
      act(() => {
        api!.setSelection(initialSel);
      });
    }
    return { get api() { return api!; } };
  }

  const lockedFolderLayer = {
    id: 'folder-1',
    name: 'Folder',
    type: 'folder',
    visible: true,
    locked: true,
    opacity: 1,
    blendMode: 'normal',
    parentId: null,
  } as LayerItem;

  const baseSel: CanvasSelection = {
    type: 'mask',
    bounds: { x: 100, y: 100, width: 100, height: 100 },
    nativeVersion: 1,
  };

  it('drags only the selection mask on marching ants for Rect, Lasso, and Wand even on locked/non-raster layers', async () => {
    for (const tool of ['select-rect', 'select-lasso', 'select-wand'] as const) {
      bridge.calls = [];
      bridge.hitBorder = true;
      toolStoreActions.selectTool(tool);
      const h = mount(lockedFolderLayer, baseSel);

      act(() => {
        h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
      });
      await flush();
      act(() => {
        h.api.handleSelectionPointerMove({ x: 135, y: 170 });
        h.api.handleSelectionPointerUp({ x: 135, y: 170 }, makeEvt());
      });
      await flush();

      const names = bridge.calls.map((c) => c[0]);
      expect(names).toContain('hitTestBorder');
      expect(names).toContain('previewOffset');
      expect(names).toContain('translate');
      expect(names).not.toContain('liftFloating');
      expect(names).not.toContain('moveFloating');
      expect(names).not.toContain('selectWand');
      expect(h.api.selection?.bounds).toEqual({ x: 135, y: 120, width: 100, height: 100 });
      act(() => root!.unmount());
      root = null;
    }
  });

  it('does nothing on a plain click on the marching ants border without dragging', async () => {
    toolStoreActions.selectTool('select-rect');
    const h = mount(lockedFolderLayer, baseSel);

    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
      h.api.handleSelectionPointerUp({ x: 101, y: 150 }, makeEvt());
    });
    await flush();

    const names = bridge.calls.map((c) => c[0]);
    expect(names).toEqual(['hitTestBorder']);
    expect(h.api.selection?.bounds).toEqual(baseSel.bounds);
  });

  it('runs normal new selection / wand when clicking deep inside the selection (off the border)', async () => {
    bridge.hitBorder = false;
    toolStoreActions.selectTool('select-wand');
    const h = mount(lockedFolderLayer, baseSel);

    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 150, y: 150 });
      h.api.handleSelectionPointerUp({ x: 150, y: 150 }, makeEvt());
    });
    await flush();

    const names = bridge.calls.map((c) => c[0]);
    expect(names).toEqual(['hitTestBorder', 'selectWand']);
    expect(names).not.toContain('translate');
  });

  it('cancels border drag on Escape and resets preview offset to (0, 0)', async () => {
    toolStoreActions.selectTool('select-lasso');
    const h = mount(lockedFolderLayer, baseSel);

    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
    });
    await flush();
    act(() => {
      h.api.handleSelectionPointerMove({ x: 140, y: 160 });
    });
    await flush();
    act(() => {
      dom.win.dispatchEvent(Object.assign(new Event('keydown'), { key: 'Escape' }));
    });
    await flush();

    const previewCalls = bridge.calls.filter((c) => c[0] === 'previewOffset');
    expect(previewCalls[previewCalls.length - 1]?.slice(1, 3)).toEqual([0, 0]);
    expect(bridge.calls.map((c) => c[0])).not.toContain('translate');
    expect(h.api.selection?.bounds).toEqual(baseSel.bounds);
  });

  it('commits an existing floating selection before moving only the outline, and Ctrl never lifts pixels', async () => {
    toolStoreActions.selectTool('select-rect');
    const floatingSel: CanvasSelection = {
      ...baseSel,
      floating: { x: 100, y: 100, width: 100, height: 100, origX: 80, origY: 80, layerId: 'layer-1' },
    };
    const h = mount(lockedFolderLayer, floatingSel);

    act(() => {
      h.api.handleSelectionPointerDown(makeEvt({ ctrlKey: true }), { x: 100, y: 150 });
    });
    await flush();
    act(() => {
      h.api.handleSelectionPointerMove({ x: 120, y: 150 });
      h.api.handleSelectionPointerUp({ x: 120, y: 150 }, makeEvt({ ctrlKey: true }));
    });
    await flush();

    const names = bridge.calls.map((c) => c[0]);
    expect(names[0]).toBe('commitFloating');
    expect(names).toContain('translate');
    expect(names).not.toContain('liftFloating');
  });

  it('computes zoom-aware border hit radius and non-native border hit-testing accurately', () => {
    expect(computeSelectionBorderHitRadiusDoc(1)).toBe(6);
    expect(computeSelectionBorderHitRadiusDoc(4)).toBe(2);
    expect(computeSelectionBorderHitRadiusDoc(0.25)).toBe(24);
    expect(computeSelectionBorderHitRadiusDoc(0.05)).toBe(64);

    const rectSel: CanvasSelection = {
      type: 'rect',
      bounds: { x: 100, y: 100, width: 100, height: 100 },
    };
    expect(isPointOnSelectionBorder(100, 150, rectSel, 6)).toBe(true);
    expect(isPointOnSelectionBorder(96, 150, rectSel, 6)).toBe(true);
    expect(isPointOnSelectionBorder(150, 150, rectSel, 6)).toBe(false);
    expect(isPointOnSelectionBorder(80, 150, rectSel, 6)).toBe(false);

    const lassoSel: CanvasSelection = {
      type: 'lasso',
      bounds: { x: 100, y: 100, width: 100, height: 100 },
      polygon: [
        { x: 100, y: 100 },
        { x: 200, y: 100 },
        { x: 200, y: 200 },
        { x: 100, y: 200 },
      ],
    };
    expect(isPointOnSelectionBorder(150, 102, lassoSel, 6)).toBe(true);
    expect(isPointOnSelectionBorder(150, 150, lassoSel, 6)).toBe(false);
    expect(isPointOnSelectionBorder(80, 150, lassoSel, 6)).toBe(false);
  });

  it('cancels active border drag and resets preview offset on tool switch, window blur, and deselect', async () => {
    // 1. Tool switch mid-drag
    toolStoreActions.selectTool('select-rect');
    let h = mount(lockedFolderLayer, baseSel);
    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
    });
    await flush();
    act(() => {
      h.api.handleSelectionPointerMove({ x: 140, y: 165 });
    });
    await flush();
    act(() => {
      toolStoreActions.selectTool('brush');
    });
    await flush();
    expect(bridge.calls.filter((c) => c[0] === 'previewOffset').pop()?.slice(1, 3)).toEqual([0, 0]);
    expect(h.api.selection?.bounds).toEqual(baseSel.bounds);
    act(() => root!.unmount());
    root = null;

    // 2. Window blur mid-drag
    bridge.calls = [];
    toolStoreActions.selectTool('select-rect');
    h = mount(lockedFolderLayer, baseSel);
    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
    });
    await flush();
    act(() => {
      h.api.handleSelectionPointerMove({ x: 130, y: 150 });
    });
    await flush();
    act(() => {
      dom.win.dispatchEvent(new Event('blur'));
    });
    await flush();
    expect(bridge.calls.filter((c) => c[0] === 'previewOffset').pop()?.slice(1, 3)).toEqual([0, 0]);
    expect(h.api.selection?.bounds).toEqual(baseSel.bounds);
    act(() => root!.unmount());
    root = null;

    // 3. Deselect mid-drag
    bridge.calls = [];
    toolStoreActions.selectTool('select-rect');
    h = mount(lockedFolderLayer, baseSel);
    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
    });
    await flush();
    act(() => {
      h.api.handleSelectionPointerMove({ x: 130, y: 150 });
    });
    await flush();
    act(() => {
      h.api.handleDeselect();
    });
    await flush();
    expect(bridge.calls.filter((c) => c[0] === 'previewOffset').pop()?.slice(1, 3)).toEqual([0, 0]);
    expect(h.api.selection).toBeNull();
  });

  it('serializes back-to-back drags and ignores stale selection events during an active drag', async () => {
    const firstTranslate = deferred<any>();
    let translateCount = 0;
    bridge.customTranslate = (dx, dy) => {
      translateCount += 1;
      if (translateCount === 1) return firstTranslate.promise;
      return Promise.resolve({
        active: true,
        bounds: { x: 120 + dx, y: 100 + dy, width: 100, height: 100 },
        version: 4,
        hasFloating: false,
      });
    };

    toolStoreActions.selectTool('select-rect');
    const h = mount(lockedFolderLayer, baseSel);

    // Drag 1
    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
    });
    await flush();
    act(() => {
      h.api.handleSelectionPointerMove({ x: 120, y: 150 });
      h.api.handleSelectionPointerUp({ x: 120, y: 150 }, makeEvt());
    });
    await flush();

    // Start Drag 2 immediately while Drag 1's translate is still pending
    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 120, y: 150 });
    });
    await flush();
    expect(bridge.calls.filter((c) => c[0] === 'hitTestBorder').length).toBe(1);

    // Resolve Drag 1 -> Drag 2's hitTestBorder can now proceed
    await act(async () => {
      firstTranslate.resolve({
        active: true,
        bounds: { x: 120, y: 100, width: 100, height: 100 },
        version: 3,
        hasFloating: false,
      });
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(bridge.calls.filter((c) => c[0] === 'hitTestBorder').length).toBe(2);

    // Move Drag 2 and emit a stale native-selection-changed event from Drag 1
    act(() => {
      h.api.handleSelectionPointerMove({ x: 150, y: 150 });
    });
    expect(h.api.selection?.bounds.x).toBe(150);
    act(() => {
      for (const listener of bridge.selectionListeners) {
        listener({
          docId: 'doc-1',
          selection: {
            active: true,
            bounds: { x: 120, y: 100, width: 100, height: 100 },
            version: 3,
            hasFloating: false,
          },
        });
      }
    });
    expect(h.api.selection?.bounds.x).toBe(150);

    act(() => {
      h.api.handleSelectionPointerUp({ x: 150, y: 150 }, makeEvt());
    });
    await flush();
    expect(h.api.selection?.bounds.x).toBe(150);
  });

  it('commits the full release offset when pointerup happens before async hitTestBorder resolves', async () => {
    const hitCheck = deferred<boolean>();
    bridge.customHitTest = () => hitCheck.promise;

    toolStoreActions.selectTool('select-rect');
    const h = mount(lockedFolderLayer, baseSel);

    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
      // Release immediately at a new coordinate with zero intermediate pointermove events
      h.api.handleSelectionPointerUp({ x: 145, y: 160 }, makeEvt());
    });

    await act(async () => {
      hitCheck.resolve(true);
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    const translateCall = bridge.calls.find((c) => c[0] === 'translate');
    expect(translateCall?.slice(1, 3)).toEqual([45, 10]);
  });

  it('uses post-commit bounds from commitFloating and falls through when commit returns empty', async () => {
    // 1. Clipped post-commit bounds
    bridge.customCommitFloating = async () => ({
      active: true,
      bounds: { x: 90, y: 100, width: 80, height: 100 },
      version: 5,
      hasFloating: false,
    });
    toolStoreActions.selectTool('select-rect');
    const floatingSel: CanvasSelection = {
      ...baseSel,
      floating: { x: 100, y: 100, width: 100, height: 100, origX: 80, origY: 80, layerId: 'layer-1' },
    };
    let h = mount(lockedFolderLayer, floatingSel);

    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
    });
    await flush();
    act(() => {
      h.api.handleSelectionPointerMove({ x: 120, y: 150 });
    });
    await flush();
    expect(h.api.selection?.bounds).toEqual({ x: 110, y: 100, width: 80, height: 100 });
    act(() => {
      h.api.handleSelectionPointerUp({ x: 120, y: 150 }, makeEvt());
    });
    await flush();
    act(() => root!.unmount());
    root = null;

    // 2. Empty post-commit selection falls through to drawing a new rect selection
    bridge.calls = [];
    bridge.customCommitFloating = async () => ({
      active: false,
      bounds: { x: 0, y: 0, width: 0, height: 0 },
      version: 6,
      hasFloating: false,
    });
    h = mount(lockedFolderLayer, floatingSel);

    act(() => {
      h.api.handleSelectionPointerDown(makeEvt(), { x: 100, y: 150 });
      h.api.handleSelectionPointerMove({ x: 140, y: 190 });
      h.api.handleSelectionPointerUp({ x: 140, y: 190 }, makeEvt());
    });
    await flush();
    const names = bridge.calls.map((c) => c[0]);
    expect(names).toContain('commitFloating');
    expect(names).toContain('selectRect');
    expect(names).not.toContain('hitTestBorder');
    expect(names).not.toContain('translate');
  });

  it('combines selections instead of dragging when Shift or Alt is held on the border', async () => {
    toolStoreActions.selectTool('select-rect');
    const h = mount(lockedFolderLayer, baseSel);

    act(() => {
      h.api.handleSelectionPointerDown(makeEvt({ shiftKey: true }), { x: 100, y: 150 });
      h.api.handleSelectionPointerMove({ x: 140, y: 180 });
      h.api.handleSelectionPointerUp({ x: 140, y: 180 }, makeEvt({ shiftKey: true }));
    });
    await flush();

    const names = bridge.calls.map((c) => c[0]);
    expect(names).toEqual(['selectRect']);
    expect(names).not.toContain('hitTestBorder');
    expect(names).not.toContain('translate');
  });
});
