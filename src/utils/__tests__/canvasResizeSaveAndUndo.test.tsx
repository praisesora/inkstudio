import React, { act, useCallback, useEffect, useRef } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import {
  AnimationTimeline,
  CanvasDimensions,
  DocumentStateDelta,
  DocumentTab,
  LayerItem,
} from '../../types/editor';
import type { PerspectiveRuler, StraightRuler } from '../../types/perspective';
import type { ResizeCanvasOptions } from '../../types/settings';
import {
  SparseTileGrid,
  InMemoryScratchDiskDriver,
  TileMemoryManager,
  TILE_SIZE,
  pixelToTileCoord,
} from '../tileEngine';
import { documentStore } from '../documentStore';
import {
  documentStoreActions,
  uiStoreActions,
  useDocumentStore,
  useUiStore,
} from '../../stores';
import { serializeInkProject, parseInkProject } from '../saveManager';
import { hydratePagedTilesForLayers } from '../saveManager/exportGridPrep';
import { useLayerManager } from '../../hooks/useLayerManager';
import {
  useDrawingHistory,
  useSelectionTools,
  type PushHistoryStepFn,
} from '../../hooks/drawing';
import { useDocumentLifecycle } from '../../components/DocumentLifecycleManager';
import { ResizeCanvasModal } from '../../components/ResizeCanvasModal';
import { createLayerTreeSnapshotDelta } from '../../hooks/layerManager/layerTreeOps';
import { createDefaultAnimationTimeline, setFrameCel } from '../animationEngine';

// ---------------------------------------------------------------------------
// Minimal DOM shim for React 19 createRoot tests without jsdom dependency
// ---------------------------------------------------------------------------

class MiniText {
  nodeType = 3;
  nodeName = '#text';
  parentNode: MiniEl | null = null;
  ownerDocument: MiniDoc;
  private _data: string;
  constructor(data: string, doc: MiniDoc) {
    this._data = String(data);
    this.ownerDocument = doc;
  }
  get data() {
    return this._data;
  }
  set data(v: string) {
    this._data = String(v);
  }
  get nodeValue() {
    return this._data;
  }
  set nodeValue(v: string) {
    this._data = String(v);
  }
  get textContent() {
    return this._data;
  }
  set textContent(v: string) {
    this._data = String(v);
  }
}

class MiniComment {
  nodeType = 8;
  nodeName = '#comment';
  parentNode: MiniEl | null = null;
  ownerDocument: MiniDoc;
  data: string;
  constructor(data: string, doc: MiniDoc) {
    this.data = data;
    this.ownerDocument = doc;
  }
}

class MiniEl extends EventTarget {
  nodeType = 1;
  tagName: string;
  nodeName: string;
  namespaceURI: string;
  ownerDocument: MiniDoc;
  parentNode: MiniEl | null = null;
  childNodes: Array<MiniEl | MiniText | MiniComment> = [];
  attrs = new Map<string, string>();
  style: Record<string, string> = {};
  className = '';
  type = '';
  disabled = false;
  width = 0;
  height = 0;
  isContentEditable = false;

  constructor(tag: string, doc: MiniDoc, ns = 'http://www.w3.org/1999/xhtml') {
    super();
    this.tagName = ns === 'http://www.w3.org/1999/xhtml' ? tag.toUpperCase() : tag;
    this.nodeName = this.tagName;
    this.namespaceURI = ns;
    this.ownerDocument = doc;
  }

  getContext() {
    return null;
  }

  get firstChild() {
    return this.childNodes[0] ?? null;
  }

  get textContent(): string {
    return this.childNodes.map((c) => ('textContent' in c ? c.textContent : '')).join('');
  }
  set textContent(v: string) {
    this.childNodes = [];
    if (v !== '') this.appendChild(new MiniText(v, this.ownerDocument));
  }

  appendChild<T extends MiniEl | MiniText | MiniComment>(child: T): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }

  removeChild<T extends MiniEl | MiniText | MiniComment>(child: T): T {
    const idx = this.childNodes.indexOf(child);
    if (idx >= 0) {
      this.childNodes.splice(idx, 1);
      child.parentNode = null;
    }
    return child;
  }

  insertBefore<T extends MiniEl | MiniText | MiniComment>(
    node: T,
    ref: MiniEl | MiniText | MiniComment | null
  ): T {
    if (node.parentNode) node.parentNode.removeChild(node);
    node.parentNode = this;
    const idx = ref ? this.childNodes.indexOf(ref) : -1;
    if (idx >= 0) this.childNodes.splice(idx, 0, node);
    else this.childNodes.push(node);
    return node;
  }

  setAttribute(k: string, v: string) {
    this.attrs.set(k, String(v));
    if (k === 'type') this.type = String(v);
    if (k === 'disabled') this.disabled = true;
  }
  getAttribute(k: string): string | null {
    return this.attrs.get(k) ?? null;
  }
  removeAttribute(k: string) {
    this.attrs.delete(k);
    if (k === 'disabled') this.disabled = false;
  }
  setAttributeNS(_ns: string | null, k: string, v: string) {
    this.attrs.set(k, String(v));
  }
  removeAttributeNS(_ns: string | null, k: string) {
    this.attrs.delete(k);
  }
  contains(target: unknown): boolean {
    if (target === this) return true;
    for (const c of this.childNodes) {
      if (c === target) return true;
      if (c instanceof MiniEl && c.contains(target)) return true;
    }
    return false;
  }
  blur() {}
  focus() {}
}

interface MiniDoc {
  nodeType: number;
  nodeName: string;
  documentElement: MiniEl;
  body: MiniEl;
  activeElement: MiniEl;
  defaultView: Record<string, unknown>;
  createElement: (tag: string) => MiniEl;
  createElementNS: (ns: string, tag: string) => MiniEl;
  createTextNode: (text: string) => MiniText;
  createComment: (text: string) => MiniComment;
  addEventListener: EventTarget['addEventListener'];
  removeEventListener: EventTarget['removeEventListener'];
  dispatchEvent: EventTarget['dispatchEvent'];
}

function installMiniDom() {
  const docTarget = new EventTarget();
  const winTarget = new EventTarget();

  const doc = {
    nodeType: 9,
    nodeName: '#document',
    documentElement: null as unknown as MiniEl,
    body: null as unknown as MiniEl,
    activeElement: null as unknown as MiniEl,
    defaultView: null as unknown as Record<string, unknown>,
    createElement(tag: string) {
      return new MiniEl(tag, doc);
    },
    createElementNS(ns: string, tag: string) {
      return new MiniEl(tag, doc, ns);
    },
    createTextNode(text: string) {
      return new MiniText(text, doc);
    },
    createComment(text: string) {
      return new MiniComment(text, doc);
    },
    addEventListener: docTarget.addEventListener.bind(docTarget),
    removeEventListener: docTarget.removeEventListener.bind(docTarget),
    dispatchEvent: docTarget.dispatchEvent.bind(docTarget),
  } as unknown as MiniDoc;

  doc.documentElement = new MiniEl('html', doc);
  doc.body = new MiniEl('body', doc);
  doc.documentElement.appendChild(doc.body);
  doc.activeElement = doc.body;

  class MockIFrame extends MiniEl {}
  const win: Record<string, unknown> = {
    document: doc,
    Node: MiniEl,
    Element: MiniEl,
    HTMLElement: MiniEl,
    HTMLInputElement: MiniEl,
    HTMLIFrameElement: MockIFrame,
    SVGElement: MiniEl,
    Event,
    CustomEvent,
    KeyboardEvent: Event,
    MouseEvent: Event,
    PointerEvent: Event,
    addEventListener: winTarget.addEventListener.bind(winTarget),
    removeEventListener: winTarget.removeEventListener.bind(winTarget),
    dispatchEvent: winTarget.dispatchEvent.bind(winTarget),
    requestAnimationFrame: (cb: FrameRequestCallback) => {
      cb(0);
      return 1;
    },
    cancelAnimationFrame: () => {},
  };
  doc.defaultView = win;

  const prev = {
    window: (globalThis as any).window,
    document: (globalThis as any).document,
    Node: (globalThis as any).Node,
    Element: (globalThis as any).Element,
    HTMLElement: (globalThis as any).HTMLElement,
    HTMLIFrameElement: (globalThis as any).HTMLIFrameElement,
    IS_REACT_ACT_ENVIRONMENT: (globalThis as any).IS_REACT_ACT_ENVIRONMENT,
  };

  (globalThis as any).window = win;
  (globalThis as any).document = doc;
  (globalThis as any).Node = MiniEl;
  (globalThis as any).Element = MiniEl;
  (globalThis as any).HTMLElement = MiniEl;
  (globalThis as any).HTMLIFrameElement = MockIFrame;
  (globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;

  return {
    doc,
    win,
    cleanup() {
      (globalThis as any).window = prev.window;
      (globalThis as any).document = prev.document;
      (globalThis as any).Node = prev.Node;
      (globalThis as any).Element = prev.Element;
      (globalThis as any).HTMLElement = prev.HTMLElement;
      (globalThis as any).HTMLIFrameElement = prev.HTMLIFrameElement;
      (globalThis as any).IS_REACT_ACT_ENVIRONMENT = prev.IS_REACT_ACT_ENVIRONMENT;
    },
  };
}

function makeKeyEvent(
  key: string,
  mods: { ctrlKey?: boolean; metaKey?: boolean; shiftKey?: boolean; altKey?: boolean } = {}
): KeyboardEvent {
  const ev = new Event('keydown', { bubbles: true, cancelable: true }) as KeyboardEvent;
  Object.defineProperty(ev, 'key', { value: key });
  Object.defineProperty(ev, 'ctrlKey', { value: Boolean(mods.ctrlKey) });
  Object.defineProperty(ev, 'metaKey', { value: Boolean(mods.metaKey) });
  Object.defineProperty(ev, 'shiftKey', { value: Boolean(mods.shiftKey) });
  Object.defineProperty(ev, 'altKey', { value: Boolean(mods.altKey) });
  return ev;
}

function writeGridPixel(
  grid: SparseTileGrid,
  layerId: string,
  x: number,
  y: number,
  rgba: [number, number, number, number]
): void {
  const tx = pixelToTileCoord(x);
  const ty = pixelToTileCoord(y);
  const lx = x - tx * TILE_SIZE;
  const ly = y - ty * TILE_SIZE;
  const tile = grid.getOrCreateTile(layerId, tx, ty, 'color-32bit', 0);
  const off = (ly * TILE_SIZE + lx) * 4;
  tile.data![off] = rgba[0];
  tile.data![off + 1] = rgba[1];
  tile.data![off + 2] = rgba[2];
  tile.data![off + 3] = rgba[3];
}

function readGridPixel(
  grid: SparseTileGrid,
  layerId: string,
  x: number,
  y: number
): [number, number, number, number] {
  const tx = pixelToTileCoord(x);
  const ty = pixelToTileCoord(y);
  const lx = x - tx * TILE_SIZE;
  const ly = y - ty * TILE_SIZE;
  const tile = grid.getTile(layerId, tx, ty, 0);
  if (!tile || !tile.data) return [0, 0, 0, 0];
  const off = (ly * TILE_SIZE + lx) * 4;
  return [tile.data[off], tile.data[off + 1], tile.data[off + 2], tile.data[off + 3]];
}

// ---------------------------------------------------------------------------
// 1. Tile Engine Resize Correctness (Overhang Clamp, Premultiplied Alpha, Paged Tiles)
// ---------------------------------------------------------------------------

describe('Tile Engine Resize & Hydration Correctness', () => {
  it('clamps edge-tile overhang pixels beyond oldDims on tile-aligned canvas expansion', () => {
    const grid = new SparseTileGrid();
    grid.setLayerFormat('layer-1', 'color-32bit');

    // Valid pixel inside old 100x100 canvas
    writeGridPixel(grid, 'layer-1', 20, 30, [255, 0, 0, 255]);
    // Stray overhang pixel inside tile (0,0) beyond old 100x100 bounds
    writeGridPixel(grid, 'layer-1', 150, 50, [0, 255, 0, 255]);

    // Expand canvas to 300x300 with offset (0, 0) (tile-aligned fast path!)
    grid.resizeLayerInGrid(
      'layer-1',
      { width: 100, height: 100, dpi: 300 },
      { width: 300, height: 300, dpi: 300 },
      {
        scaleContent: false,
        offsetX: 0,
        offsetY: 0,
        isBackground: false,
        backgroundColor: '#ffffff',
        targetFormat: 'color-32bit',
      }
    );

    expect(readGridPixel(grid, 'layer-1', 20, 30)).toEqual([255, 0, 0, 255]);
    // Overhang pixel must NOT leak into newly expanded area
    expect(readGridPixel(grid, 'layer-1', 150, 50)).toEqual([0, 0, 0, 0]);
  });

  it('uses premultiplied-alpha bilinear interpolation on scaled resize (no dark fringes)', () => {
    const grid = new SparseTileGrid();
    grid.setLayerFormat('layer-1', 'color-32bit');

    // Bright white pixel at (0,0), transparent black [0,0,0,0] at (1,0)
    writeGridPixel(grid, 'layer-1', 0, 0, [255, 255, 255, 255]);
    writeGridPixel(grid, 'layer-1', 0, 1, [255, 255, 255, 255]);

    grid.resizeLayerInGrid(
      'layer-1',
      { width: 2, height: 2, dpi: 300 },
      { width: 4, height: 4, dpi: 300 },
      {
        scaleContent: true,
        offsetX: 0,
        offsetY: 0,
        isBackground: false,
        backgroundColor: '#ffffff',
        targetFormat: 'color-32bit',
      }
    );

    // Sample transitional semi-transparent pixel near the boundary between white and transparent
    const mid = readGridPixel(grid, 'layer-1', 1, 1);
    expect(mid[3]).toBeGreaterThan(0);
    // Without premultiplication, RGB would darken toward gray (~128); with premultiplication it stays pure white!
    expect(mid[0]).toBeGreaterThanOrEqual(250);
    expect(mid[1]).toBeGreaterThanOrEqual(250);
    expect(mid[2]).toBeGreaterThanOrEqual(250);
  });

  it('hydrates paged-to-disk tiles before resize so large canvases never lose paged artwork', async () => {
    const grid = new SparseTileGrid();
    const driver = new InMemoryScratchDiskDriver();
    const mm = new TileMemoryManager(grid, {
      budgetMb: 64,
      sessionId: 'paged-resize-test',
      driver,
    });
    grid.setMemoryManager(mm);
    grid.setLayerFormat('layer-1', 'color-32bit');

    writeGridPixel(grid, 'layer-1', 40, 50, [10, 180, 240, 255]);
    const tile = grid.getTile('layer-1', 0, 0, 0)!;
    // Simulate tile paged out to scratch disk
    await driver.writeTiles(mm.getSessionId(), [
      { layerId: 'layer-1', tileX: 0, tileY: 0, data: tile.data! },
    ]);
    tile.data = null;
    tile.isPagedToDisk = true;

    const layers: LayerItem[] = [
      {
        id: 'layer-1',
        name: 'Art',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
      },
    ];

    await hydratePagedTilesForLayers(grid, layers, false);
    expect(tile.data).not.toBeNull();
    expect(readGridPixel(grid, 'layer-1', 40, 50)).toEqual([10, 180, 240, 255]);

    grid.resizeLayerInGrid(
      'layer-1',
      { width: 200, height: 200, dpi: 300 },
      { width: 150, height: 150, dpi: 300 },
      {
        scaleContent: false,
        offsetX: -10,
        offsetY: -20,
        isBackground: false,
        backgroundColor: '#ffffff',
        targetFormat: 'color-32bit',
      }
    );

    expect(readGridPixel(grid, 'layer-1', 30, 30)).toEqual([10, 180, 240, 255]);
  });
});

// ---------------------------------------------------------------------------
// 2. End-to-End Resize -> .ink Save Round-Trip & Full Ctrl+Z / Ctrl+Y Integration
// ---------------------------------------------------------------------------

describe('Canvas Resize .ink Save Sync & Broad Ctrl+Z / Ctrl+Y Integration', () => {
  let dom: ReturnType<typeof installMiniDom>;
  let root: Root | null = null;
  let container: MiniEl;

  beforeEach(() => {
    dom = installMiniDom();
    container = dom.doc.createElement('div');
    dom.doc.body.appendChild(container);
    documentStoreActions.setRulerHistoryRecorder(null);
    documentStoreActions.setDocuments([]);
    documentStoreActions.setActiveDocumentId(null);
    documentStoreActions.setPerspectiveRuler(null, { recordHistory: false });
    documentStoreActions.setStraightRuler(null, { recordHistory: false });
    documentStoreActions.setAnimationTimeline(null);
    uiStoreActions.setResizeCanvasModalOpen(false);
  });

  afterEach(() => {
    if (root) {
      act(() => {
        root!.unmount();
      });
      root = null;
    }
    documentStoreActions.setRulerHistoryRecorder(null);
    documentStoreActions.setDocuments([]);
    documentStoreActions.setActiveDocumentId(null);
    uiStoreActions.setResizeCanvasModalOpen(false);
    dom.cleanup();
    vi.restoreAllMocks();
  });

  it('syncs documents[activeId].dimensions on resize, saves exact cropped .ink with zero transparent borders, and fully undoes/redoes resize without wiping prior strokes', async () => {
    const docId = 'doc-resize-save-test';
    const origDims: CanvasDimensions = { width: 400, height: 300, dpi: 300 };
    const session = documentStore.getOrCreateSession(docId);
    const grid = session.tileGrid;
    grid.clearAll();

    // Seed background + artwork layer
    grid.fillLayerSolidColor('layer-bg', 400, 300, '#ffffff', 'color-32bit');
    grid.setLayerFormat('layer-1', 'color-32bit');
    grid.markLayerIngested('layer-1');
    writeGridPixel(grid, 'layer-1', 150, 120, [200, 30, 40, 255]); // Inside crop
    writeGridPixel(grid, 'layer-1', 350, 250, [20, 40, 220, 255]); // Outside crop (cropped away!)

    const initialMask = dom.doc.createElement('canvas') as unknown as HTMLCanvasElement;
    initialMask.width = 400;
    initialMask.height = 300;

    const initialLayers: LayerItem[] = [
      {
        id: 'layer-1',
        name: 'Painting',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
        maskCanvas: initialMask,
        maskEnabled: true,
        maskVersion: 1,
      },
      {
        id: 'layer-bg',
        name: 'Background',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
      },
    ];

    const initialTab: DocumentTab = {
      id: docId,
      name: 'Portrait.ink',
      dimensions: { ...origDims },
      colorMode: 'color',
      layers: initialLayers,
      activeLayerId: 'layer-1',
      isDirty: false,
    };

    documentStoreActions.setDimensions(origDims);
    documentStoreActions.setColorMode('color');
    documentStoreActions.setDocumentName('Portrait.ink');
    documentStoreActions.setDocuments([initialTab]);
    documentStoreActions.setActiveDocumentId(docId);

    const perspRuler: PerspectiveRuler = {
      id: 'pr-1',
      type: '1-point',
      enabled: true,
      locked: false,
      snapEnabled: true,
      vps: [{ id: 'vp1', x: 200, y: 150, label: 'VP1', color: '#3b82f6' }],
      horizonAngle: 0,
      guideRayCount: 12,
      grid: { enabled: false, density: 12, plane: 'ground', opacity: 0.3 },
    };
    const straightRuler: StraightRuler = {
      enabled: true,
      x: 180,
      y: 140,
      angle: 15,
      locked: false,
      snapEnabled: true,
    };
    documentStoreActions.setPerspectiveRuler(perspRuler, { recordHistory: false });
    documentStoreActions.setStraightRuler(straightRuler, { recordHistory: false });

    interface HarnessApi {
      layerMgr: ReturnType<typeof useLayerManager>;
      history: ReturnType<typeof useDrawingHistory>;
      selectionTools: ReturnType<typeof useSelectionTools>;
      docLifecycle: ReturnType<typeof useDocumentLifecycle>;
    }
    let api!: HarnessApi;

    const Harness: React.FC = () => {
      const dims = useDocumentStore((s) => s.dimensions);
      const colorMode = useDocumentStore((s) => s.colorMode);
      const activeDocId = useDocumentStore((s) => s.activeDocumentId);
      const pushHistoryStepRef = useRef<PushHistoryStepFn | null>(null);
      const dimensionsRef = useRef(dims);
      dimensionsRef.current = dims;
      const colorModeRef = useRef(colorMode);
      colorModeRef.current = colorMode;

      const layerMgr = useLayerManager({
        dimensions: dims,
        activeSessionId: activeDocId,
        tileGrid: grid,
        pushHistoryStepRef,
      });

      // Seed initial layers on mount
      const seededRef = useRef(false);
      if (!seededRef.current) {
        seededRef.current = true;
        layerMgr.loadDocument(
          { name: 'Portrait.ink', dimensions: origDims, colorMode: 'color', layers: initialLayers },
          docId,
          true
        );
      }

      const activeLayerIdRef = useRef(layerMgr.activeLayerId);
      activeLayerIdRef.current = layerMgr.activeLayerId;
      const layersRef = useRef<LayerItem[] | undefined>(layerMgr.layers);
      layersRef.current = layerMgr.layers;
      const onApplyLayerTreeDeltaRef = useRef(layerMgr.applyLayerTreeDelta);
      onApplyLayerTreeDeltaRef.current = layerMgr.applyLayerTreeDelta;
      const onUpdateMaskThumbnailRef = useRef<((id: string) => void) | undefined>(undefined);
      const isDrawingRef = useRef(false);
      const lastStrokeEndRef = useRef(null);
      const abortActiveStrokeRef = useRef(() => {});

      const stablePush = useCallback<PushHistoryStepFn>((...args) => {
        pushHistoryStepRef.current?.(...args);
      }, []);

      const selectionTools = useSelectionTools({
        dimensions: dims,
        colorMode,
        layers: layerMgr.layers,
        activeLayer: layerMgr.activeLayer,
        activeLayerId: layerMgr.activeLayerId,
        selectedLayerIds: layerMgr.selectedLayerIds,
        tileGrid: grid,
        updateLayerThumbnail: layerMgr.updateLayerThumbnail,
        pushHistoryStep: stablePush,
        showToast: vi.fn(),
      });

      const handleApplyDocumentStateDelta = useCallback(
        (delta: DocumentStateDelta, direction: 'undo' | 'redo') => {
          const aid = useDocumentStore.getState().activeDocumentId;
          if (delta.beforeDimensions !== undefined || delta.afterDimensions !== undefined) {
            const targetDims = direction === 'undo' ? delta.beforeDimensions : delta.afterDimensions;
            if (targetDims) {
              documentStoreActions.setDimensions({ ...targetDims }, aid);
            }
          }
          if (delta.beforePerspectiveRuler !== undefined || delta.afterPerspectiveRuler !== undefined) {
            const target =
              direction === 'undo' ? delta.beforePerspectiveRuler : delta.afterPerspectiveRuler;
            documentStoreActions.setPerspectiveRuler(target ?? null, { recordHistory: false });
          }
          if (delta.beforeStraightRuler !== undefined || delta.afterStraightRuler !== undefined) {
            const target =
              direction === 'undo' ? delta.beforeStraightRuler : delta.afterStraightRuler;
            documentStoreActions.setStraightRuler(target ?? null, { recordHistory: false });
          }
          if (delta.beforeSelection !== undefined || delta.afterSelection !== undefined) {
            const target = direction === 'undo' ? delta.beforeSelection : delta.afterSelection;
            selectionTools.restoreSelectionFromHistory(target ?? null);
          }
        },
        [selectionTools.restoreSelectionFromHistory]
      );

      const onApplyDocumentStateDeltaRef = useRef(handleApplyDocumentStateDelta);
      onApplyDocumentStateDeltaRef.current = handleApplyDocumentStateDelta;

      const history = useDrawingHistory({
        activeSessionId: activeDocId,
        tileGrid: grid,
        activeLayerId: layerMgr.activeLayerId,
        activeLayerLocked: false,
        dimensions: dims,
        dimensionsRef,
        activeLayerIdRef,
        colorModeRef,
        layersRef,
        onUpdateLayerThumbnail: layerMgr.updateLayerThumbnail,
        onApplyLayerTreeDeltaRef,
        onApplyDocumentStateDeltaRef,
        onUpdateMaskThumbnailRef,
        isDrawingRef,
        lastStrokeEndRef,
        abortActiveStrokeRef,
      });

      pushHistoryStepRef.current = history.pushHistoryStep;

      const docLifecycle = useDocumentLifecycle({
        layers: layerMgr.layers,
        activeLayer: layerMgr.activeLayer,
        activeLayerId: layerMgr.activeLayerId,
        getEffectiveOpacity: layerMgr.getEffectiveOpacity,
        isLayerEffectivelyVisible: layerMgr.isLayerEffectivelyVisible,
        setActiveLayerId: layerMgr.setActiveLayerId,
        resetToNewCanvas: layerMgr.resetToNewCanvas,
        setDefaultToneFrequency: layerMgr.setDefaultToneFrequency,
        clearDocument: layerMgr.clearDocument,
        loadDocument: layerMgr.loadDocument,
        switchDocumentSession: layerMgr.switchDocumentSession,
        resizeCanvas: layerMgr.resizeCanvas,
        copyLayer: layerMgr.copyLayer,
        pasteLayer: layerMgr.pasteLayer,
        onDeselectAfterPaste: () => selectionTools.handleDeselect(false),
        getSelection: () => selectionTools.selection,
        clearSelectionWithoutHistory: () => selectionTools.handleDeselect(false),
        flushPendingHistoryTasks: history.flushPendingHistoryTasks,
        deleteLayer: layerMgr.deleteLayer,
        pasteLayerFromFile: layerMgr.pasteLayerFromFile,
        resetZoomAndCenter: vi.fn(),
        resetHistory: history.resetHistory,
        pushHistoryStep: history.pushHistoryStep,
        showToast: vi.fn(),
      });

      api = { layerMgr, history, selectionTools, docLifecycle };
      return null;
    };

    root = createRoot(container as unknown as HTMLElement);
    act(() => {
      root!.render(<Harness />);
    });

    // 1. Simulate a pre-resize brush stroke committed to history
    act(() => {
      const snap = grid.snapshotLayerTiles('layer-1');
      writeGridPixel(grid, 'layer-1', 160, 130, [50, 210, 90, 255]);
      const strokeDeltas = grid.computeFullLayerDeltasFromSnapshot(snap, 'layer-1');
      api.history.pushHistoryStep(
        'brush',
        'Brush Stroke',
        null,
        null,
        'layer-1',
        { x: 160, y: 130, width: 1, height: 1 },
        strokeDeltas
      );
    });
    expect(readGridPixel(grid, 'layer-1', 160, 130)).toEqual([50, 210, 90, 255]);

    // Set an active selection before resizing
    act(() => {
      api.selectionTools.setSelection({
        type: 'rect',
        bounds: { x: 100, y: 100, width: 80, height: 60 },
      });
    });

    // 2. Crop canvas from 400x300 -> 200x150 starting at cropX=100, cropY=80 (offsetX=-100, offsetY=-80)
    const cropOpts: ResizeCanvasOptions = {
      width: 200,
      height: 150,
      dpi: 300,
      scaleContent: false,
      offsetX: -100,
      offsetY: -80,
      backgroundColor: '#ffffff',
    };
    act(() => {
      api.docLifecycle.handleResizeCanvas(cropOpts);
    });

    // Verify BOTH top-level store.dimensions AND documents[docId].dimensions updated atomically!
    const afterStore = useDocumentStore.getState();
    expect(afterStore.dimensions).toEqual({ width: 200, height: 150, dpi: 300 });
    expect(afterStore.documents[0].dimensions).toEqual({ width: 200, height: 150, dpi: 300 });
    expect(afterStore.documents[0].isDirty).toBe(true);
    // Rulers shifted by (-100, -80)
    expect(afterStore.perspectiveRuler?.vps[0]).toMatchObject({ x: 100, y: 70 });
    expect(afterStore.straightRuler).toMatchObject({ x: 80, y: 60 });
    // Selection cleared without extra step
    expect(api.selectionTools.selection).toBeNull();
    // Original maskCanvas was NOT mutated in-place; new mask has cropped dimensions
    expect(initialMask.width).toBe(400);
    expect(initialMask.height).toBe(300);
    const resizedLayer1 = api.layerMgr.layers.find((l) => l.id === 'layer-1')!;
    expect(resizedLayer1.maskCanvas?.width).toBe(200);
    expect(resizedLayer1.maskCanvas?.height).toBe(150);

    // 3. Serialize to .ink using targetDoc.dimensions (just like Ctrl+S) and reopen!
    const savedDocTab = useDocumentStore.getState().documents[0];
    const serialized = await serializeInkProject(
      {
        name: 'Portrait',
        dimensions: savedDocTab.dimensions,
        colorMode: savedDocTab.colorMode,
        layers: api.layerMgr.layers,
        tileGrid: grid,
        getEffectiveOpacity: (l) => l.opacity,
        isLayerEffectivelyVisible: (l) => l.visible,
        perspectiveRuler: useDocumentStore.getState().perspectiveRuler,
      },
      grid
    );
    const reopened = await parseInkProject(serialized.bytes);
    const reopenGrid = reopened.tileGrid;

    // Exact cropped dimensions, NO transparent margins, shifted art preserved!
    expect(reopened.dimensions).toEqual({ width: 200, height: 150, dpi: 300 });
    expect(readGridPixel(reopenGrid, 'layer-1', 50, 40)).toEqual([200, 30, 40, 255]);
    expect(readGridPixel(reopenGrid, 'layer-1', 60, 50)).toEqual([50, 210, 90, 255]);
    expect(readGridPixel(reopenGrid, 'layer-bg', 199, 149)).toEqual([255, 255, 255, 255]);
    expect(reopened.perspectiveRuler?.vps[0]).toMatchObject({ x: 100, y: 70 });

    // 4. Ctrl+Z #1: Undoes Canvas Resize completely!
    expect(api.history.historyList.some((h) => h.type === 'brush')).toBe(true);
    expect(api.history.historyList.some((h) => h.type === 'canvas-resize')).toBe(true);
    act(() => {
      api.history.undo();
    });

    const undoneStore = useDocumentStore.getState();
    expect(undoneStore.dimensions).toEqual(origDims);
    expect(undoneStore.documents[0].dimensions).toEqual(origDims);
    // Both kept AND previously cropped-away pixels are restored!
    expect(readGridPixel(grid, 'layer-1', 150, 120)).toEqual([200, 30, 40, 255]);
    expect(readGridPixel(grid, 'layer-1', 160, 130)).toEqual([50, 210, 90, 255]);
    expect(readGridPixel(grid, 'layer-1', 350, 250)).toEqual([20, 40, 220, 255]);
    expect(readGridPixel(grid, 'layer-bg', 399, 299)).toEqual([255, 255, 255, 255]);
    // Rulers, selection, and mask dimensions restored
    expect(undoneStore.perspectiveRuler?.vps[0]).toMatchObject({ x: 200, y: 150 });
    expect(undoneStore.straightRuler).toMatchObject({ x: 180, y: 140 });
    expect(api.selectionTools.selection?.bounds).toEqual({ x: 100, y: 100, width: 80, height: 60 });
    expect(api.layerMgr.layers.find((l) => l.id === 'layer-1')?.maskCanvas?.width).toBe(400);

    // 5. Ctrl+Z #2: Pre-resize Brush Stroke is STILL in undo history and undoes cleanly!
    act(() => {
      api.history.undo();
    });
    expect(readGridPixel(grid, 'layer-1', 160, 130)).toEqual([0, 0, 0, 0]);
    expect(readGridPixel(grid, 'layer-1', 150, 120)).toEqual([200, 30, 40, 255]);

    // 6. Ctrl+Y x2: Redoes Stroke, then Redoes Resize!
    act(() => {
      api.history.redo();
    });
    expect(readGridPixel(grid, 'layer-1', 160, 130)).toEqual([50, 210, 90, 255]);
    act(() => {
      api.history.redo();
    });
    expect(useDocumentStore.getState().dimensions).toEqual({ width: 200, height: 150, dpi: 300 });
    expect(useDocumentStore.getState().documents[0].dimensions).toEqual({
      width: 200,
      height: 150,
      dpi: 300,
    });
    expect(readGridPixel(grid, 'layer-1', 60, 50)).toEqual([50, 210, 90, 255]);
    expect(readGridPixel(grid, 'layer-1', 350, 250)[3]).toBe(0);

    await documentStore.closeSession(docId);
  });

  it('supports Ctrl+Z / Ctrl+Y for Selections, Layer Solo, Rulers (with coalescing), and Animation Timeline Cel Creation', async () => {
    const docId = 'doc-broad-undo-test';
    const dims: CanvasDimensions = { width: 120, height: 80, dpi: 300 };
    const session = documentStore.getOrCreateSession(docId);
    const grid = session.tileGrid;
    grid.clearAll();

    const initialLayers: LayerItem[] = [
      {
        id: 'layer-1',
        name: 'Lineart',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
      },
      {
        id: 'layer-2',
        name: 'Colors',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
      },
      {
        id: 'layer-bg',
        name: 'Background',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
      },
    ];

    documentStoreActions.setDimensions(dims);
    documentStoreActions.setDocuments([
      {
        id: docId,
        name: 'Scene.ink',
        dimensions: dims,
        colorMode: 'color',
        layers: initialLayers,
        activeLayerId: 'layer-1',
        animation: null,
      },
    ]);
    documentStoreActions.setActiveDocumentId(docId);

    interface BroadApi {
      layerMgr: ReturnType<typeof useLayerManager>;
      history: ReturnType<typeof useDrawingHistory>;
      selectionTools: ReturnType<typeof useSelectionTools>;
      addCel: (frameIdx: number) => void;
    }
    let api!: BroadApi;

    const Harness: React.FC = () => {
      const curDims = useDocumentStore((s) => s.dimensions);
      const activeDocId = useDocumentStore((s) => s.activeDocumentId);
      const pushHistoryStepRef = useRef<PushHistoryStepFn | null>(null);
      const dimensionsRef = useRef(curDims);
      dimensionsRef.current = curDims;
      const colorModeRef = useRef<'color'>('color');

      const layerMgr = useLayerManager({
        dimensions: curDims,
        activeSessionId: activeDocId,
        tileGrid: grid,
        pushHistoryStepRef,
      });

      const seededRef = useRef(false);
      if (!seededRef.current) {
        seededRef.current = true;
        layerMgr.loadDocument(
          { name: 'Scene.ink', dimensions: dims, colorMode: 'color', layers: initialLayers },
          docId,
          true
        );
      }

      const activeLayerIdRef = useRef(layerMgr.activeLayerId);
      activeLayerIdRef.current = layerMgr.activeLayerId;
      const layersRef = useRef<LayerItem[] | undefined>(layerMgr.layers);
      layersRef.current = layerMgr.layers;
      const onApplyLayerTreeDeltaRef = useRef(layerMgr.applyLayerTreeDelta);
      onApplyLayerTreeDeltaRef.current = layerMgr.applyLayerTreeDelta;
      const onUpdateMaskThumbnailRef = useRef<((id: string) => void) | undefined>(undefined);
      const isDrawingRef = useRef(false);
      const lastStrokeEndRef = useRef(null);
      const abortActiveStrokeRef = useRef(() => {});

      const stablePush = useCallback<PushHistoryStepFn>((...args) => {
        pushHistoryStepRef.current?.(...args);
      }, []);

      const selectionTools = useSelectionTools({
        dimensions: curDims,
        colorMode: 'color',
        layers: layerMgr.layers,
        activeLayer: layerMgr.activeLayer,
        activeLayerId: layerMgr.activeLayerId,
        selectedLayerIds: layerMgr.selectedLayerIds,
        tileGrid: grid,
        updateLayerThumbnail: layerMgr.updateLayerThumbnail,
        pushHistoryStep: stablePush,
        showToast: vi.fn(),
      });

      useEffect(() => {
        documentStoreActions.setRulerHistoryRecorder((label, delta) => {
          pushHistoryStepRef.current?.(
            'ruler',
            label,
            null,
            null,
            activeLayerIdRef.current || '',
            undefined,
            undefined,
            undefined,
            undefined,
            undefined,
            false,
            undefined,
            delta
          );
        });
        return () => documentStoreActions.setRulerHistoryRecorder(null);
      }, []);

      const handleApplyDocumentStateDelta = useCallback(
        (delta: DocumentStateDelta, direction: 'undo' | 'redo') => {
          if (delta.beforePerspectiveRuler !== undefined || delta.afterPerspectiveRuler !== undefined) {
            const target =
              direction === 'undo' ? delta.beforePerspectiveRuler : delta.afterPerspectiveRuler;
            documentStoreActions.setPerspectiveRuler(target ?? null, { recordHistory: false });
          }
          if (delta.beforeStraightRuler !== undefined || delta.afterStraightRuler !== undefined) {
            const target =
              direction === 'undo' ? delta.beforeStraightRuler : delta.afterStraightRuler;
            documentStoreActions.setStraightRuler(target ?? null, { recordHistory: false });
          }
          if (
            delta.beforeAnimationTimeline !== undefined ||
            delta.afterAnimationTimeline !== undefined
          ) {
            const target =
              direction === 'undo' ? delta.beforeAnimationTimeline : delta.afterAnimationTimeline;
            documentStoreActions.setAnimationTimeline(target ?? null);
          }
          if (delta.beforeSelection !== undefined || delta.afterSelection !== undefined) {
            const target = direction === 'undo' ? delta.beforeSelection : delta.afterSelection;
            selectionTools.restoreSelectionFromHistory(target ?? null);
          }
        },
        [selectionTools.restoreSelectionFromHistory]
      );

      const onApplyDocumentStateDeltaRef = useRef(handleApplyDocumentStateDelta);
      onApplyDocumentStateDeltaRef.current = handleApplyDocumentStateDelta;

      const history = useDrawingHistory({
        activeSessionId: activeDocId,
        tileGrid: grid,
        activeLayerId: layerMgr.activeLayerId,
        activeLayerLocked: false,
        dimensions: curDims,
        dimensionsRef,
        activeLayerIdRef,
        colorModeRef,
        layersRef,
        onUpdateLayerThumbnail: layerMgr.updateLayerThumbnail,
        onApplyLayerTreeDeltaRef,
        onApplyDocumentStateDeltaRef,
        onUpdateMaskThumbnailRef,
        isDrawingRef,
        lastStrokeEndRef,
        abortActiveStrokeRef,
      });

      pushHistoryStepRef.current = history.pushHistoryStep;

      const addCel = useCallback(
        (frameIndex: number) => {
          const beforeLayers = layerMgr.layers;
          const beforeActive = layerMgr.activeLayerId;
          const beforeTl: AnimationTimeline | null = useDocumentStore.getState().animationTimeline;
          const newId = `layer-cel-test-${frameIndex}`;
          const celLayer: LayerItem = {
            id: newId,
            name: `Cel Frame ${frameIndex + 1}`,
            type: 'raster',
            visible: true,
            opacity: 1,
            blendMode: 'normal',
            locked: false,
            parentId: null,
          };
          const nextLayers = [celLayer, ...beforeLayers];
          layerMgr.setLayers(nextLayers);
          layerMgr.setActiveLayerId(newId);
          const nextTl = setFrameCel(
            beforeTl || createDefaultAnimationTimeline(beforeLayers),
            frameIndex,
            newId
          );
          documentStoreActions.setAnimationTimeline(nextTl);
          pushHistoryStepRef.current?.(
            'animation',
            `Add Cel Frame ${frameIndex + 1}`,
            null,
            null,
            newId,
            undefined,
            undefined,
            undefined,
            undefined,
            undefined,
            false,
            createLayerTreeSnapshotDelta(beforeLayers, nextLayers, beforeActive, newId),
            {
              beforeAnimationTimeline: beforeTl,
              afterAnimationTimeline: nextTl,
            }
          );
        },
        [layerMgr]
      );

      api = { layerMgr, history, selectionTools, addCel };
      return null;
    };

    root = createRoot(container as unknown as HTMLElement);
    act(() => {
      root!.render(<Harness />);
    });

    // A. Selection actions undo & redo
    act(() => {
      api.selectionTools.handleSelectAll();
    });
    expect(api.selectionTools.selection?.bounds).toEqual({ x: 0, y: 0, width: 120, height: 80 });

    act(() => {
      api.selectionTools.handleContractSelection(10);
    });
    const contractedBounds = api.selectionTools.selection?.bounds;
    expect(contractedBounds).toBeDefined();
    expect(contractedBounds!.width).toBeLessThan(120);
    expect(contractedBounds!.height).toBeLessThan(80);

    act(() => {
      api.selectionTools.handleDeselect();
    });
    expect(api.selectionTools.selection).toBeNull();

    // Undo Deselect -> contracted bounds back
    act(() => {
      api.history.undo();
    });
    expect(api.selectionTools.selection?.bounds).toEqual(contractedBounds);

    // Undo Contract -> full canvas Select All back
    act(() => {
      api.history.undo();
    });
    expect(api.selectionTools.selection?.bounds).toEqual({ x: 0, y: 0, width: 120, height: 80 });

    // Undo Select All -> null
    act(() => {
      api.history.undo();
    });
    expect(api.selectionTools.selection).toBeNull();

    // Redo Select All -> full canvas back
    act(() => {
      api.history.redo();
    });
    expect(api.selectionTools.selection?.bounds).toEqual({ x: 0, y: 0, width: 120, height: 80 });

    // B. Layer Solo & Exit Solo undo / redo
    act(() => {
      api.layerMgr.toggleSoloLayer('layer-1');
    });
    expect(api.layerMgr.layers.find((l) => l.id === 'layer-1')?.visible).toBe(true);
    expect(api.layerMgr.layers.find((l) => l.id === 'layer-2')?.visible).toBe(false);

    act(() => {
      api.history.undo();
    });
    expect(api.layerMgr.layers.find((l) => l.id === 'layer-2')?.visible).toBe(true);

    act(() => {
      api.history.redo();
    });
    expect(api.layerMgr.layers.find((l) => l.id === 'layer-2')?.visible).toBe(false);

    // C. Perspective & Straight Rulers undo / redo + drag coalescing
    const ruler1: PerspectiveRuler = {
      id: 'p1',
      type: '1-point',
      enabled: true,
      locked: false,
      snapEnabled: true,
      vps: [{ id: 'vp1', x: 60, y: 40, label: 'VP1', color: '#3b82f6' }],
      horizonAngle: 0,
      guideRayCount: 12,
      grid: { enabled: false, density: 10, plane: 'ground', opacity: 0.3 },
    };
    act(() => {
      documentStoreActions.setPerspectiveRuler(ruler1);
    });
    expect(useDocumentStore.getState().perspectiveRuler?.vps[0].x).toBe(60);

    // Rapid handle drags coalesce into ONE single undo step
    const countAfterAdd = api.history.historyList.length;
    act(() => {
      documentStoreActions.setPerspectiveRuler({
        ...ruler1,
        vps: [{ ...ruler1.vps[0], x: 75 }],
      });
      documentStoreActions.setPerspectiveRuler({
        ...ruler1,
        vps: [{ ...ruler1.vps[0], x: 95 }],
      });
    });
    expect(api.history.historyList.length).toBe(countAfterAdd + 1);
    expect(useDocumentStore.getState().perspectiveRuler?.vps[0].x).toBe(95);

    // System ruler updates with { recordHistory: false } do NOT create undo steps
    const countBeforeSilent = api.history.historyList.length;
    act(() => {
      documentStoreActions.setStraightRuler(
        { enabled: true, x: 50, y: 50, angle: 0, locked: false, snapEnabled: true },
        { recordHistory: false }
      );
    });
    expect(api.history.historyList.length).toBe(countBeforeSilent);

    // Undo coalesced VP drag -> jumps straight back to x=60!
    act(() => {
      api.history.undo();
    });
    expect(useDocumentStore.getState().perspectiveRuler?.vps[0].x).toBe(60);

    // Undo Add Perspective Ruler -> null
    act(() => {
      api.history.undo();
    });
    expect(useDocumentStore.getState().perspectiveRuler).toBeNull();

    // D. Atomic Animation Cel creation undo / redo
    act(() => {
      api.addCel(2);
    });
    expect(api.layerMgr.layers.some((l) => l.id === 'layer-cel-test-2')).toBe(true);
    expect(useDocumentStore.getState().animationTimeline?.cels[2]).toBe('layer-cel-test-2');

    // Single Ctrl+Z removes BOTH cel layer AND frame binding atomically!
    act(() => {
      api.history.undo();
    });
    expect(api.layerMgr.layers.some((l) => l.id === 'layer-cel-test-2')).toBe(false);
    expect(useDocumentStore.getState().animationTimeline).toBeNull();

    // Single Ctrl+Y restores BOTH cel layer AND frame binding!
    act(() => {
      api.history.redo();
    });
    expect(api.layerMgr.layers.some((l) => l.id === 'layer-cel-test-2')).toBe(true);
    expect(useDocumentStore.getState().animationTimeline?.cels[2]).toBe('layer-cel-test-2');

    await documentStore.closeSession(docId);
  });

  it('supports Ctrl+Z and Ctrl+Y / Ctrl+Shift+Z on live crop draft adjustments inside ResizeCanvasModal', () => {
    const dims: CanvasDimensions = { width: 1000, height: 800, dpi: 300 };
    const onResize = vi.fn();

    uiStoreActions.setResizeCanvasModalOpen(true, dims);

    const Harness: React.FC = () => {
      const isOpen = useUiStore((s) => s.isResizeCanvasModalOpen);
      return (
        <ResizeCanvasModal
          isOpen={isOpen}
          onClose={() => uiStoreActions.setResizeCanvasModalOpen(false)}
          currentDimensions={dims}
          onResize={onResize}
        />
      );
    };

    root = createRoot(container as unknown as HTMLElement);
    act(() => {
      root!.render(<Harness />);
    });

    expect(useUiStore.getState().canvasResizeDraft?.cropX).toBe(0);
    expect(useUiStore.getState().canvasResizeDraft?.width).toBe(1000);

    // Step 1: ArrowRight + Shift (+10px cropX)
    act(() => {
      (dom.win as unknown as EventTarget).dispatchEvent(
        makeKeyEvent('ArrowRight', { shiftKey: true })
      );
    });
    expect(useUiStore.getState().canvasResizeDraft?.cropX).toBe(10);

    // Step 2: Simulate continuous pointer drag (multiple draft moves between pointerdown and pointerup -> 1 step!)
    act(() => {
      (dom.win as unknown as EventTarget).dispatchEvent(new Event('pointerdown'));
      const cur = useUiStore.getState().canvasResizeDraft!;
      uiStoreActions.updateCanvasResizeDraft({ ...cur, width: 900, height: 700 });
      uiStoreActions.updateCanvasResizeDraft({ ...cur, width: 750, height: 600 });
      (dom.win as unknown as EventTarget).dispatchEvent(new Event('pointerup'));
    });
    expect(useUiStore.getState().canvasResizeDraft?.width).toBe(750);
    expect(useUiStore.getState().canvasResizeDraft?.height).toBe(600);

    // Ctrl+Z #1: Reverts the entire drag in one step back to 1000x800, cropX=10
    act(() => {
      (dom.win as unknown as EventTarget).dispatchEvent(makeKeyEvent('z', { ctrlKey: true }));
    });
    expect(useUiStore.getState().canvasResizeDraft?.width).toBe(1000);
    expect(useUiStore.getState().canvasResizeDraft?.cropX).toBe(10);

    // Ctrl+Z #2: Reverts the arrow nudge back to cropX=0
    act(() => {
      (dom.win as unknown as EventTarget).dispatchEvent(makeKeyEvent('z', { ctrlKey: true }));
    });
    expect(useUiStore.getState().canvasResizeDraft?.cropX).toBe(0);

    // Ctrl+Y: Redoes arrow nudge
    act(() => {
      (dom.win as unknown as EventTarget).dispatchEvent(makeKeyEvent('y', { ctrlKey: true }));
    });
    expect(useUiStore.getState().canvasResizeDraft?.cropX).toBe(10);

    // Ctrl+Shift+Z: Redoes drag
    act(() => {
      (dom.win as unknown as EventTarget).dispatchEvent(
        makeKeyEvent('z', { ctrlKey: true, shiftKey: true })
      );
    });
    expect(useUiStore.getState().canvasResizeDraft?.width).toBe(750);
    expect(useUiStore.getState().canvasResizeDraft?.height).toBe(600);
  });
});
