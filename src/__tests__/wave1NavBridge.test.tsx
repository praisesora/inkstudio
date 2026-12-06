import { act, useRef } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { BrushSettings, DocumentTab, LayerItem } from '../types/editor';
import {
  documentStoreActions,
  toolStoreActions,
  uiStoreActions,
  useDocumentStore,
  useToolStore,
  useUiStore,
  useUpdaterStore,
  useWorkspaceStore,
} from '../stores';
import { recoveryService } from '../services/recoveryService';

const mockTauri = vi.hoisted(() => ({
  invoke: vi.fn(async (_cmd: string, _args?: any) => null as any),
  listen: vi.fn(async (_event: string, _cb: any) => () => {}),
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: any[]) => (mockTauri.invoke as any)(...args),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: (...args: any[]) => (mockTauri.listen as any)(...args),
}));

const mockBridge = vi.hoisted(() => ({
  nativeActive: true,
  setNativeViewport: vi.fn(async () => {}),
  setNativeOccludedRects: vi.fn(async () => {}),
  setNativePolicy: vi.fn(async () => {}),
  setNativeCamera: vi.fn(async () => {}),
  setNativeDocument: vi.fn(async () => {}),
  setNativeAppearance: vi.fn(async () => {}),
  setNativeCursor: vi.fn(async () => {}),
  setNativeCursorShape: vi.fn(async () => {}),
  setNativeMaskMode: vi.fn(async () => {}),
  setNativeRulers: vi.fn(async () => {}),
  setNativePressureCurve: vi.fn(async () => {}),
  syncNativeFullBrushConfig: vi.fn(async () => {}),
  clearUploadedBrushTextureCache: vi.fn(),
  requestNativeThumbnails: vi.fn(async () => {}),
  ensureNativeStrokeFlushedBeforeHistory: vi.fn(async () => {}),
  updateNativeLayer: vi.fn(async () => null),
  nativeShapeCommit: vi.fn(async () => ({ modified: true })),
  nativeClearToolPreview: vi.fn(async () => {}),
  nativeLiquifyBegin: vi.fn(async () => true),
  nativeLiquifyCancel: vi.fn(async () => {}),
  nativeLiquifyCommit: vi.fn(async () => ({ layerIds: ['layer-1'] })),
  nativeJumpToHistory: vi.fn(async () => null),
  nativeResetHistory: vi.fn(async () => null),
  nativeUndo: vi.fn(),
  nativeRedo: vi.fn(),
  nativePickColor: vi.fn(),
  pointerStatListeners: new Set<(stat: any) => void>(),
  strokeCommittedListeners: new Set<(ev: any) => void>(),
  deviceRecoveredListeners: new Set<() => void>(),
  historyListeners: new Set<(ev: any) => void>(),
  viewportInvalidatedListeners: new Set<() => void>(),
  cameraListeners: new Set<(ev: any) => void>(),
}));

vi.mock('../utils/nativeEngineBridge', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../utils/nativeEngineBridge')>();
  return {
    ...actual,
    isNativeCanvasActive: () => mockBridge.nativeActive,
    initNativeEngineBridge: async () => mockBridge.nativeActive,
    canNativeEngineHandleBrush: () => true,
    setNativeViewport: (...args: any[]) => (mockBridge.setNativeViewport as any)(...args),
    setNativeOccludedRects: (...args: any[]) => (mockBridge.setNativeOccludedRects as any)(...args),
    setNativePolicy: (...args: any[]) => (mockBridge.setNativePolicy as any)(...args),
    setNativeCamera: (...args: any[]) => (mockBridge.setNativeCamera as any)(...args),
    setNativeDocument: (...args: any[]) => (mockBridge.setNativeDocument as any)(...args),
    setNativeAppearance: (...args: any[]) => (mockBridge.setNativeAppearance as any)(...args),
    setNativeCursor: (...args: any[]) => (mockBridge.setNativeCursor as any)(...args),
    setNativeCursorShape: (...args: any[]) => (mockBridge.setNativeCursorShape as any)(...args),
    setNativeMaskMode: (...args: any[]) => (mockBridge.setNativeMaskMode as any)(...args),
    setNativeRulers: (...args: any[]) => {
      (mockBridge.setNativeRulers as any)(...args);
      return actual.setNativeRulers(...(args as Parameters<typeof actual.setNativeRulers>));
    },
    setNativePressureCurve: (...args: any[]) => (mockBridge.setNativePressureCurve as any)(...args),
    syncNativeFullBrushConfig: (...args: any[]) =>
      (mockBridge.syncNativeFullBrushConfig as any)(...args),
    clearUploadedBrushTextureCache: () => {
      mockBridge.clearUploadedBrushTextureCache();
      actual.clearUploadedBrushTextureCache();
    },
    requestNativeThumbnails: (...args: any[]) =>
      (mockBridge.requestNativeThumbnails as any)(...args),
    ensureNativeStrokeFlushedBeforeHistory: (...args: any[]) =>
      (mockBridge.ensureNativeStrokeFlushedBeforeHistory as any)(...args),
    updateNativeLayer: (...args: any[]) => (mockBridge.updateNativeLayer as any)(...args),
    nativeShapeCommit: (...args: any[]) => (mockBridge.nativeShapeCommit as any)(...args),
    nativeClearToolPreview: (...args: any[]) => (mockBridge.nativeClearToolPreview as any)(...args),
    nativeLiquifyBegin: (...args: any[]) => (mockBridge.nativeLiquifyBegin as any)(...args),
    nativeLiquifyCancel: (...args: any[]) => (mockBridge.nativeLiquifyCancel as any)(...args),
    nativeLiquifyCommit: (...args: any[]) => (mockBridge.nativeLiquifyCommit as any)(...args),
    nativeJumpToHistory: (...args: any[]) => (mockBridge.nativeJumpToHistory as any)(...args),
    nativeResetHistory: (...args: any[]) => (mockBridge.nativeResetHistory as any)(...args),
    nativeGetHistory: async () => null,
    nativeUndo: (...args: any[]) => (mockBridge.nativeUndo as any)(...args),
    nativeRedo: (...args: any[]) => (mockBridge.nativeRedo as any)(...args),
    nativePickColor: (...args: any[]) => (mockBridge.nativePickColor as any)(...args),
    subscribeNativeCanvasActive: () => () => {},
    subscribeNativeCamera: (cb: (ev: any) => void) => {
      mockBridge.cameraListeners.add(cb);
      return () => mockBridge.cameraListeners.delete(cb);
    },
    subscribeNativeDiagnostics: () => () => {},
    subscribeNativePointerStat: (cb: (stat: any) => void) => {
      mockBridge.pointerStatListeners.add(cb);
      return () => mockBridge.pointerStatListeners.delete(cb);
    },
    subscribeNativeStrokeCommitted: (cb: (ev: any) => void) => {
      mockBridge.strokeCommittedListeners.add(cb);
      return () => mockBridge.strokeCommittedListeners.delete(cb);
    },
    subscribeNativeDeviceRecovered: (cb: () => void) => {
      mockBridge.deviceRecoveredListeners.add(cb);
      return () => mockBridge.deviceRecoveredListeners.delete(cb);
    },
    subscribeNativeHistory: (cb: (ev: any) => void) => {
      mockBridge.historyListeners.add(cb);
      return () => mockBridge.historyListeners.delete(cb);
    },
    subscribeNativeViewportInvalidated: (cb: () => void) => {
      mockBridge.viewportInvalidatedListeners.add(cb);
      return () => mockBridge.viewportInvalidatedListeners.delete(cb);
    },
  };
});

import {
  ACTION_TOAST_EVENT,
  EYEDROPPER_LOUPE_EVENT,
  OCCLUDERS_DIRTY_EVENT,
  buildNativeBrushConfigPayload,
  dispatchEyedropperLoupe,
  fitPenetrationCurveExponent,
  fnv1aHashHex,
  initNativeEngineBridge,
  setNativeRulers,
} from '../utils/nativeEngineBridge';
import {
  computeNativeBrushSyncSignature,
  isEditableElement,
  useNativeEngineViewport,
} from '../hooks/useNativeEngineViewport';
import {
  MOUSE_WHEEL_ZOOM_GAIN,
  MultiTouchGestureRecognizer,
  TRACKPAD_PINCH_GAIN,
  applyRotationDetent,
  applyZoomSoftDetent,
  classifyWheelGesture,
  isEditableNavElement,
  isNonTextFocusableControl,
  useCanvasNavigation,
} from '../hooks/useCanvasNavigation';
import { useDrawingHistory, UseDrawingHistoryResult } from '../hooks/drawing/useDrawingHistory';
import {
  getEyedropperOptions,
  setEyedropperOptions,
  useShapeAndFillTools,
  UseShapeAndFillToolsResult,
} from '../hooks/drawing/useShapeAndFillTools';
import {
  setPalmRejectionMode,
  shouldRejectTouchDrawingStroke,
  useCanvasPointerHandlers,
} from '../components/canvasArea/useCanvasPointerHandlers';
import { useCanvasEffects } from '../components/canvasArea/useCanvasEffects';
import { useLayerPropertiesAndMasks } from '../hooks/layerManager/useLayerPropertiesAndMasks';
import { QuickBrushPanelSettings } from '../components/QuickBrushPanelSettings';
import { DEFAULT_COMMANDS, normalizeShortcut } from '../utils/shortcutManager';

// Lightweight DOM test harness matching repo Vitest node environment
interface MiniNode {
  nodeType: number;
  nodeName: string;
  parentNode: MiniElement | null;
  ownerDocument: MiniDocument;
}

class MiniTextNode implements MiniNode {
  public nodeType = 3;
  public nodeName = '#text';
  public parentNode: MiniElement | null = null;
  constructor(
    public nodeValue: string,
    public ownerDocument: MiniDocument
  ) {}
}

class MiniCommentNode implements MiniNode {
  public nodeType = 8;
  public nodeName = '#comment';
  public parentNode: MiniElement | null = null;
  constructor(
    public nodeValue: string,
    public ownerDocument: MiniDocument
  ) {}
}

class MiniElement extends EventTarget implements MiniNode {
  public nodeType = 1;
  public nodeName: string;
  public tagName: string;
  public namespaceURI = 'http://www.w3.org/1999/xhtml';
  public parentNode: MiniElement | null = null;
  public childNodes: MiniNode[] = [];
  public style: Record<string, string> = {};
  public className = '';
  public isContentEditable = false;
  public type = '';
  public clientWidth = 960;
  public clientHeight = 720;
  public blurred = false;
  public rect = { left: 100, top: 50, right: 1060, bottom: 770, width: 960, height: 720 };
  private attrs = new Map<string, string>();

  constructor(
    tag: string,
    public ownerDocument: MiniDocument
  ) {
    super();
    this.nodeName = tag.toUpperCase();
    this.tagName = tag.toUpperCase();
  }

  get firstChild(): MiniNode | null {
    return this.childNodes[0] ?? null;
  }

  blur() {
    this.blurred = true;
    if (this.ownerDocument.activeElement === this) {
      this.ownerDocument.activeElement = this.ownerDocument.body;
    }
  }

  setPointerCapture(_id: number) {}
  releasePointerCapture(_id: number) {}
  hasPointerCapture(_id: number) {
    return false;
  }

  appendChild<T extends MiniNode>(child: T): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }

  removeChild<T extends MiniNode>(child: T): T {
    const idx = this.childNodes.indexOf(child);
    if (idx >= 0) {
      this.childNodes.splice(idx, 1);
      child.parentNode = null;
    }
    return child;
  }

  insertBefore<T extends MiniNode>(newNode: T, refNode: MiniNode | null): T {
    if (newNode.parentNode) newNode.parentNode.removeChild(newNode);
    newNode.parentNode = this;
    if (!refNode) {
      this.childNodes.push(newNode);
      return newNode;
    }
    const idx = this.childNodes.indexOf(refNode);
    if (idx < 0) this.childNodes.push(newNode);
    else this.childNodes.splice(idx, 0, newNode);
    return newNode;
  }

  setAttribute(k: string, v: string) {
    this.attrs.set(k, String(v));
    if (k === 'type') this.type = String(v);
  }
  getAttribute(k: string): string | null {
    return this.attrs.get(k) ?? null;
  }
  removeAttribute(k: string) {
    this.attrs.delete(k);
  }
  hasAttribute(k: string): boolean {
    return this.attrs.has(k);
  }
  getBoundingClientRect() {
    return { ...this.rect, x: this.rect.left, y: this.rect.top };
  }
}

class MiniDocument extends EventTarget {
  public nodeType = 9;
  public nodeName = '#document';
  public body: MiniElement;
  public documentElement: MiniElement;
  public activeElement: MiniElement | null = null;
  public hidden = false;
  public occluders: MiniElement[] = [];

  constructor(public defaultView: any) {
    super();
    this.documentElement = new MiniElement('html', this);
    this.body = new MiniElement('body', this);
    this.documentElement.appendChild(this.body);
  }

  createElement(tag: string) {
    return new MiniElement(tag, this);
  }
  createElementNS(_ns: string, tag: string) {
    return new MiniElement(tag, this);
  }
  createTextNode(text: string) {
    return new MiniTextNode(text, this);
  }
  createComment(text: string) {
    return new MiniCommentNode(text, this);
  }
  querySelector(_selector: string) {
    return null;
  }
  querySelectorAll(_selector: string) {
    return this.occluders;
  }
}

class FakeMutationObserver {
  public static instances: FakeMutationObserver[] = [];
  public observedTargets = new Set<Node>();
  constructor(private cb: MutationCallback) {
    FakeMutationObserver.instances.push(this);
  }
  observe(target: Node) {
    this.observedTargets.add(target);
  }
  disconnect() {
    this.observedTargets.clear();
  }
  trigger(records: Partial<MutationRecord>[] = []) {
    this.cb(records as MutationRecord[], this as unknown as MutationObserver);
  }
}

class FakeResizeObserver {
  public static instances: FakeResizeObserver[] = [];
  public observed = new Set<Element>();
  constructor(private cb: ResizeObserverCallback) {
    FakeResizeObserver.instances.push(this);
  }
  observe(el: Element) {
    this.observed.add(el);
  }
  unobserve(el: Element) {
    this.observed.delete(el);
  }
  disconnect() {
    this.observed.clear();
  }
  trigger(entries: Array<{ target: Element; contentRect: { width: number; height: number } }> = []) {
    this.cb(entries as unknown as ResizeObserverEntry[], this as unknown as ResizeObserver);
  }
}

function makeDoc(id: string): DocumentTab {
  return {
    id,
    name: 'Wave1Doc',
    isDirty: false,
    dimensions: { width: 1024, height: 1024, dpi: 300 },
    colorMode: 'color',
    layers: [
      {
        id: 'layer-1',
        name: 'Layer 1',
        type: 'raster',
        visible: true,
        opacity: 100,
        blendMode: 'normal',
        locked: false,
        alphaLocked: false,
        clipped: false,
        parentId: null,
      },
    ],
    activeLayerId: 'layer-1',
  };
}

function makeHistoryResult(
  docId: string,
  index: number,
  entries: Array<{ id: string; label: string }>,
  canUndo: boolean,
  canRedo: boolean
) {
  return {
    doc: {
      id: docId,
      name: 'Wave1Doc',
      dimensions: { width: 1024, height: 1024, dpi: 300 },
      colorMode: 'color',
      defaultToneFrequency: 60,
      layers: [],
      activeLayerId: 'layer-1',
      workTimeMs: 0,
      history: {
        entries: entries.map((e, i) => ({
          id: e.id,
          type: 'stroke',
          label: e.label,
          timestamp: 100 + i,
          timeFormatted: '00:00',
          thumbnailUrl: '',
        })),
        index,
        canUndo,
        canRedo,
      },
    },
    dimensionsChanged: false,
    layersChanged: false,
    changedLayerIds: ['layer-1'],
  };
}

describe('Wave 1: Frontend Navigation, Input Ergonomics & Engine Bridge', () => {
  let prevGlobals: Record<string, unknown>;
  let miniWin: any;
  let miniDoc: MiniDocument;
  let hostEl: MiniElement;
  let root: Root | null = null;
  let pendingRafs: Map<number, FrameRequestCallback>;
  let nextRafId: number;
  let rafClock: number;
  let storageData: Record<string, string>;

  const flushRaf = (stepMs = 16) => {
    rafClock += stepMs;
    const cbs = Array.from(pendingRafs.values());
    pendingRafs.clear();
    for (const cb of cbs) cb(rafClock);
  };

  beforeEach(() => {
    vi.clearAllMocks();
    mockBridge.nativeActive = true;
    mockBridge.pointerStatListeners.clear();
    mockBridge.strokeCommittedListeners.clear();
    mockBridge.deviceRecoveredListeners.clear();
    mockBridge.historyListeners.clear();
    mockBridge.viewportInvalidatedListeners.clear();
    mockBridge.cameraListeners.clear();
    FakeMutationObserver.instances = [];
    FakeResizeObserver.instances = [];
    pendingRafs = new Map();
    nextRafId = 1;
    rafClock = 1000;
    storageData = {};

    const g = globalThis as Record<string, unknown>;
    prevGlobals = {
      window: g.window,
      document: g.document,
      HTMLElement: g.HTMLElement,
      HTMLIFrameElement: g.HTMLIFrameElement,
      Element: g.Element,
      Node: g.Node,
      getComputedStyle: g.getComputedStyle,
      MutationObserver: g.MutationObserver,
      ResizeObserver: g.ResizeObserver,
      requestAnimationFrame: g.requestAnimationFrame,
      cancelAnimationFrame: g.cancelAnimationFrame,
      localStorage: g.localStorage,
      IS_REACT_ACT_ENVIRONMENT: g.IS_REACT_ACT_ENVIRONMENT,
    };

    const fakeGetComputedStyle = (el: MiniElement) => ({
      display: el.style?.display ?? 'block',
      visibility: el.style?.visibility ?? 'visible',
      pointerEvents: el.style?.pointerEvents ?? 'auto',
      opacity: el.style?.opacity ?? '1',
      getPropertyValue: () => '#18181b',
    });

    const FakeIFrame = class HTMLIFrameElement {};
    miniWin = Object.assign(new EventTarget(), {
      devicePixelRatio: 1,
      innerWidth: 1280,
      innerHeight: 800,
      HTMLElement: MiniElement,
      HTMLIFrameElement: FakeIFrame,
      Element: MiniElement,
      Node: MiniElement,
      matchMedia: () => ({
        matches: true,
        addEventListener: () => {},
        removeEventListener: () => {},
      }),
      getComputedStyle: fakeGetComputedStyle,
    });
    miniDoc = new MiniDocument(miniWin);
    miniWin.document = miniDoc;
    hostEl = miniDoc.createElement('div');
    miniDoc.body.appendChild(hostEl);

    g.window = miniWin;
    g.document = miniDoc;
    g.HTMLElement = MiniElement;
    g.HTMLIFrameElement = FakeIFrame;
    g.Element = MiniElement;
    g.Node = MiniElement;
    g.getComputedStyle = fakeGetComputedStyle;
    g.MutationObserver = FakeMutationObserver;
    g.ResizeObserver = FakeResizeObserver;
    g.localStorage = {
      getItem: (k: string) => storageData[k] ?? null,
      setItem: (k: string, v: string) => {
        storageData[k] = String(v);
      },
      removeItem: (k: string) => {
        delete storageData[k];
      },
      clear: () => {
        storageData = {};
      },
    };
    g.requestAnimationFrame = (cb: FrameRequestCallback) => {
      const id = nextRafId++;
      pendingRafs.set(id, cb);
      return id;
    };
    g.cancelAnimationFrame = (id: number) => {
      pendingRafs.delete(id);
    };
    g.IS_REACT_ACT_ENVIRONMENT = true;

    recoveryService.setDrawingActive(false);
    uiStoreActions.setIsDrawing(false);
    uiStoreActions.setAppView('workspace');
    uiStoreActions.setBrushStudioModalOpen(false);
    useUpdaterStore.setState({ isModalOpen: false });
    const doc = makeDoc('doc-wave1');
    documentStoreActions.setDocuments([doc]);
    documentStoreActions.setActiveDocumentId(doc.id);
    setEyedropperOptions({ sampleAllLayers: true, sampleRadius: 0 });
    setPalmRejectionMode('smart');
  });

  afterEach(async () => {
    vi.useRealTimers();
    recoveryService.setDrawingActive(false);
    uiStoreActions.setIsDrawing(false);
    if (root) {
      await act(async () => {
        root?.unmount();
      });
      root = null;
    }
    const g = globalThis as Record<string, unknown>;
    for (const [k, v] of Object.entries(prevGlobals)) {
      if (v === undefined) delete g[k];
      else g[k] = v;
    }
  });

  // -------------------------------------------------------------------------
  // 1. #5.3 Focus Trap: isEditableElement & Spacebar pan over non-text controls
  // -------------------------------------------------------------------------
  it('excludes non-text inputs and <select> from isEditableElement and blurs them on Space-pan', () => {
    const nonTextTypes = ['range', 'checkbox', 'radio', 'button', 'color', 'submit', 'reset', 'file', 'image'];
    for (const inputType of nonTextTypes) {
      const el = miniDoc.createElement('input');
      el.setAttribute('type', inputType);
      expect(isEditableElement(el as unknown as Element)).toBe(false);
      expect(isEditableNavElement(el as unknown as Element)).toBe(false);
    }

    const selectEl = miniDoc.createElement('select');
    expect(isEditableElement(selectEl as unknown as Element)).toBe(false);
    expect(isEditableNavElement(selectEl as unknown as Element)).toBe(false);

    const textInput = miniDoc.createElement('input');
    textInput.setAttribute('type', 'text');
    expect(isEditableElement(textInput as unknown as Element)).toBe(true);
    expect(isEditableNavElement(textInput as unknown as Element)).toBe(true);

    const textarea = miniDoc.createElement('textarea');
    expect(isEditableElement(textarea as unknown as Element)).toBe(true);
    expect(isEditableNavElement(textarea as unknown as Element)).toBe(true);

    const editableDiv = miniDoc.createElement('div');
    editableDiv.isContentEditable = true;
    expect(isEditableElement(editableDiv as unknown as Element)).toBe(true);
    expect(isEditableNavElement(editableDiv as unknown as Element)).toBe(true);

    // Mount useCanvasNavigation and verify Spacebar on focused checkbox & <select> blurs and activates pan
    let navApi: ReturnType<typeof useCanvasNavigation> | null = null;
    function NavHarness() {
      navApi = useCanvasNavigation({
        dimensions: { width: 1024, height: 1024, dpi: 300 },
        activeDocumentId: 'doc-wave1',
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<NavHarness />);
    });

    const checkbox = miniDoc.createElement('input');
    checkbox.setAttribute('type', 'checkbox');
    miniDoc.activeElement = checkbox;

    const spaceEv = new Event('keydown', { cancelable: true }) as any;
    spaceEv.code = 'Space';
    spaceEv.key = ' ';
    spaceEv.keyCode = 32;
    Object.defineProperty(spaceEv, 'target', { value: checkbox });

    act(() => {
      miniWin.dispatchEvent(spaceEv);
    });

    expect(spaceEv.defaultPrevented).toBe(true);
    expect(checkbox.blurred).toBe(true);
    expect(navApi!.isSpaceDown).toBe(true);

    // Release Space
    const upEv = new Event('keyup') as any;
    upEv.code = 'Space';
    upEv.key = ' ';
    act(() => {
      miniWin.dispatchEvent(upEv);
    });
    expect(navApi!.isSpaceDown).toBe(false);

    // Text input STILL traps Space so typing works normally
    const textEv = new Event('keydown', { cancelable: true }) as any;
    textEv.code = 'Space';
    textEv.key = ' ';
    Object.defineProperty(textEv, 'target', { value: textInput });
    act(() => {
      miniWin.dispatchEvent(textEv);
    });
    expect(textEv.defaultPrevented).toBe(false);
    expect(navApi!.isSpaceDown).toBe(false);
  });

  // -------------------------------------------------------------------------
  // 2. #5.2 & #5.9 & #6.5: ink:occluders-dirty, HUD positions, setIsDrawing, DeviceRecovered
  // -------------------------------------------------------------------------
  it('resyncs occluders on ink:occluders-dirty, HUD position changes, ResizeObserver, syncs isDrawing on native strokes, and re-uploads textures on DeviceRecovered', () => {
    const viewportEl = miniDoc.createElement('div');
    viewportEl.rect = { left: 0, top: 0, right: 1000, bottom: 800, width: 1000, height: 800 };

    const focusCard = miniDoc.createElement('div');
    focusCard.setAttribute('data-testid', 'focus-color-card');
    focusCard.setAttribute('data-native-occluder', 'true');
    focusCard.rect = { left: 100, top: 100, right: 260, bottom: 300, width: 160, height: 200 };
    miniDoc.occluders = [focusCard];

    const brushSettings: BrushSettings = {
      ...useToolStore.getState().brushSettings,
      customTipDataUrl: 'data:image/png;base64,AAAA_TIP_DATA_ONE',
    };
    const layer = useDocumentStore.getState().documents[0].layers[0];

    function ViewportHarness() {
      const vpRef = useRef<HTMLDivElement | null>(viewportEl as any);
      useNativeEngineViewport({
        viewportRef: vpRef,
        dimensions: { width: 1024, height: 1024, dpi: 300 },
        showCheckerboard: true,
        hasOpenDocument: true,
        tool: 'brush',
        brushSettings,
        primaryColor: '#223344',
        activeLayer: layer,
        isMaskMode: false,
        isSquare: false,
        thicknessRatio: 1,
        thicknessVertical: false,
        tipAngleDeg: 0,
        isResizingBrush: false,
        isSpaceDown: false,
        isPanning: false,
        isRotating: false,
        isZoomDragging: false,
        isRotateModifier: false,
        pan: { x: 0, y: 0 },
        zoom: 1,
        rotation: 0,
        flipX: false,
        flipY: false,
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<ViewportHarness />);
    });

    expect(mockBridge.setNativeOccludedRects).toHaveBeenLastCalledWith([
      { x: 100, y: 100, width: 160, height: 200 },
    ]);

    // 1) Dragging panel dispatches `ink:occluders-dirty` (multiple rapid dispatches coalesce to 1 rAF)
    mockBridge.setNativeOccludedRects.mockClear();
    focusCard.rect = { left: 420, top: 220, right: 580, bottom: 420, width: 160, height: 200 };
    act(() => {
      miniWin.dispatchEvent(new CustomEvent(OCCLUDERS_DIRTY_EVENT));
      miniWin.dispatchEvent(new CustomEvent(OCCLUDERS_DIRTY_EVENT));
      miniWin.dispatchEvent(new CustomEvent(OCCLUDERS_DIRTY_EVENT));
      flushRaf();
    });
    expect(mockBridge.setNativeOccludedRects).toHaveBeenCalledTimes(1);
    expect(mockBridge.setNativeOccludedRects).toHaveBeenLastCalledWith([
      { x: 420, y: 220, width: 160, height: 200 },
    ]);

    // 2) Updating `focusHud.hudPositions` in workspace store triggers occluder resync
    mockBridge.setNativeOccludedRects.mockClear();
    focusCard.rect = { left: 500, top: 300, right: 660, bottom: 500, width: 160, height: 200 };
    act(() => {
      const prev = useWorkspaceStore.getState().focusHud;
      useWorkspaceStore.setState({
        focusHud: {
          ...prev,
          hudPositions: { ...prev.hudPositions, colorWheel: { x: 500, y: 300 } },
        },
      });
    });
    act(() => {
      flushRaf();
    });
    expect(mockBridge.setNativeOccludedRects).toHaveBeenLastCalledWith([
      { x: 500, y: 300, width: 160, height: 200 },
    ]);

    // 3) ResizeObserver observes the floating `[data-native-occluder="true"]` element
    const roInst = FakeResizeObserver.instances.find((inst) =>
      inst.observed.has(focusCard as unknown as Element)
    );
    expect(roInst).toBeDefined();

    // 4) Native DX12 stroke begin/end/commit drives `uiStore.isDrawing` for Focus Mode autoFadeWhileDrawing
    expect(useUiStore.getState().isDrawing).toBe(false);
    act(() => {
      for (const cb of mockBridge.pointerStatListeners) {
        cb({ docX: 120, docY: 140, pressure: 0.6 });
      }
    });
    expect(useUiStore.getState().isDrawing).toBe(true);

    act(() => {
      for (const cb of mockBridge.pointerStatListeners) {
        cb({ docX: 140, docY: 160, pressure: 0 });
      }
    });
    expect(useUiStore.getState().isDrawing).toBe(false);

    // StrokeCommitted also guarantees restore even if trailing pressure=0 was missed
    act(() => {
      for (const cb of mockBridge.pointerStatListeners) {
        cb({ docX: 150, docY: 170, pressure: 0.4 });
      }
    });
    expect(useUiStore.getState().isDrawing).toBe(true);
    act(() => {
      for (const cb of mockBridge.strokeCommittedListeners) {
        cb({ docId: 'doc-wave1', layerId: 'layer-1' });
      }
    });
    expect(useUiStore.getState().isDrawing).toBe(false);

    // 5) DeviceRecovered clears uploaded texture hash cache and re-syncs active brush immediately
    mockBridge.clearUploadedBrushTextureCache.mockClear();
    mockBridge.syncNativeFullBrushConfig.mockClear();
    act(() => {
      for (const cb of mockBridge.deviceRecoveredListeners) {
        cb();
      }
    });
    expect(mockBridge.clearUploadedBrushTextureCache).toHaveBeenCalledTimes(1);
    expect(mockBridge.syncNativeFullBrushConfig).toHaveBeenCalledTimes(1);
  });

  // -------------------------------------------------------------------------
  // 3. #6.3 & #6.25: Serialized FIFO Undo/Redo Queue, Stroke Barrier & Action Toasts
  // -------------------------------------------------------------------------
  it('serializes rapid undo/redo strictly FIFO, runs stroke barrier when drawing, and dispatches ink:action-toast', async () => {
    const activeDoc = useDocumentStore.getState().documents[0];
    let latestHistory: UseDrawingHistoryResult | null = null;
    const toasts: Array<{ message: string; kind: string }> = [];
    const onToast = (e: Event) => {
      toasts.push((e as CustomEvent).detail);
    };
    miniWin.addEventListener(ACTION_TOAST_EVENT, onToast);

    const callOrder: string[] = [];
    const resolvers: Array<() => void> = [];

    mockBridge.nativeUndo.mockImplementation((docId: string) => {
      const idx = callOrder.length;
      callOrder.push(`undo-${idx}`);
      return new Promise((resolve) => {
        resolvers.push(() => {
          if (idx === 0) {
            resolve(
              makeHistoryResult(
                docId,
                0,
                [
                  { id: 'e1', label: 'Brush Stroke' },
                  { id: 'e2', label: 'Layer Opacity' },
                ],
                true,
                true
              )
            );
          } else {
            resolve(
              makeHistoryResult(
                docId,
                -1,
                [
                  { id: 'e1', label: 'Brush Stroke' },
                  { id: 'e2', label: 'Layer Opacity' },
                ],
                false,
                true
              )
            );
          }
        });
      });
    });

    mockBridge.nativeRedo.mockImplementation((docId: string) => {
      const idx = callOrder.length;
      callOrder.push(`redo-${idx}`);
      return new Promise((resolve) => {
        resolvers.push(() => {
          resolve(
            makeHistoryResult(
              docId,
              0,
              [
                { id: 'e1', label: 'Brush Stroke' },
                { id: 'e2', label: 'Layer Opacity' },
              ],
              true,
              true
            )
          );
        });
      });
    });

    function HistoryHarness() {
      const dimsRef = useRef(activeDoc.dimensions);
      const layerIdRef = useRef('layer-1');
      const colorModeRef = useRef(activeDoc.colorMode);
      const layersRef = useRef<LayerItem[] | undefined>(activeDoc.layers);
      const isDrawingRef = useRef(false);
      const lastStrokeEndRef = useRef(null);
      const abortRef = useRef(() => {});
      const maskThumbRef = useRef<((id: string) => void) | undefined>(undefined);

      latestHistory = useDrawingHistory({
        activeSessionId: activeDoc.id,
        activeLayerId: 'layer-1',
        activeLayerLocked: false,
        dimensions: activeDoc.dimensions,
        dimensionsRef: dimsRef,
        activeLayerIdRef: layerIdRef,
        colorModeRef,
        layersRef,
        onUpdateLayerThumbnail: () => {},
        onUpdateMaskThumbnailRef: maskThumbRef,
        isDrawingRef,
        lastStrokeEndRef,
        abortActiveStrokeRef: abortRef,
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<HistoryHarness />);
    });

    // Seed history with 2 entries (index = 1)
    act(() => {
      for (const cb of mockBridge.historyListeners) {
        cb({
          docId: activeDoc.id,
          history: {
            entries: [
              { id: 'e1', type: 'stroke', label: 'Brush Stroke', timestamp: 1, timeFormatted: '00:00', thumbnailUrl: '' },
              { id: 'e2', type: 'layer', label: 'Layer Opacity', timestamp: 2, timeFormatted: '00:01', thumbnailUrl: '' },
            ],
            index: 1,
            canUndo: true,
            canRedo: false,
          },
        });
      }
    });

    // Rapid-fire undo(), undo(), redo() concurrently
    act(() => {
      latestHistory!.undo();
      latestHistory!.undo();
      latestHistory!.redo();
    });

    // Strict FIFO: ONLY the first undo IPC is in flight until it completes!
    expect(callOrder).toEqual(['undo-0']);

    await act(async () => {
      resolvers[0]();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(callOrder).toEqual(['undo-0', 'undo-1']);
    expect(latestHistory!.historyIndex).toBe(0);

    await act(async () => {
      resolvers[1]();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(callOrder).toEqual(['undo-0', 'undo-1', 'redo-2']);
    expect(latestHistory!.historyIndex).toBe(-1);

    await act(async () => {
      resolvers[2]();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(latestHistory!.historyIndex).toBe(0);
    expect(toasts).toEqual([
      { message: 'Undo: Layer Opacity', kind: 'history' },
      { message: 'Undo: Brush Stroke', kind: 'history' },
      { message: 'Redo: Brush Stroke', kind: 'history' },
    ]);

    // Stroke barrier executes before nativeUndo when native drawing is active
    mockBridge.ensureNativeStrokeFlushedBeforeHistory.mockClear();
    recoveryService.setDrawingActive(true);
    mockBridge.nativeUndo.mockResolvedValueOnce(
      makeHistoryResult(activeDoc.id, -1, [{ id: 'e1', label: 'Brush Stroke' }], false, true)
    );
    await act(async () => {
      latestHistory!.undo();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(mockBridge.ensureNativeStrokeFlushedBeforeHistory).toHaveBeenCalledTimes(1);
    miniWin.removeEventListener(ACTION_TOAST_EVENT, onToast);
  });

  // -------------------------------------------------------------------------
  // 4. #5.8: Eyedropper IPC Sequence Guard, Layer-Scope/Radius, Loupe Event & Touch Long-Press
  // -------------------------------------------------------------------------
  it('guards nativePickColor with monotonic sequencing, forwards layer-scope & sampleRadius, and emits ink:eyedropper-loupe', async () => {
    const loupeEvents: Array<{ active: boolean; x: number; y: number; sampledColor: string; currentColor: string }> = [];
    miniWin.addEventListener(EYEDROPPER_LOUPE_EVENT, (e: Event) => {
      loupeEvents.push((e as CustomEvent).detail);
    });

    toolStoreActions.selectTool('pipette');
    toolStoreActions.setPrimaryColor('#111111', true, 'color');
    setEyedropperOptions({ sampleAllLayers: false, sampleRadius: 2 });
    expect(getEyedropperOptions()).toEqual({ sampleAllLayers: false, sampleRadius: 2 });

    const pickResolvers: Array<(val: any) => void> = [];
    mockBridge.nativePickColor.mockImplementation(
      () =>
        new Promise((resolve) => {
          pickResolvers.push(resolve);
        })
    );

    let shapeApi: UseShapeAndFillToolsResult | null = null;
    const activeDoc = useDocumentStore.getState().documents[0];

    function ShapeHarness() {
      shapeApi = useShapeAndFillTools({
        dimensions: activeDoc.dimensions,
        colorMode: 'color',
        layers: activeDoc.layers,
        activeLayer: activeDoc.layers[0],
        activeLayerId: 'layer-1',
        selection: null,
        isLayerEffectivelyVisible: () => true,
        getEffectiveOpacity: () => 1,
        getCanvasCoords: (e: any) => ({ x: e.clientX, y: e.clientY }),
        setActiveLayerId: () => {},
        upsertTextLayer: () => activeDoc.layers[0],
        createFrameFolder: () => ({
          folder: activeDoc.layers[0],
          childLayer: null,
          layerTreeDelta: { beforeLayers: [], afterLayers: [], beforeActiveLayerId: '', afterActiveLayerId: '' },
        }),
        divideFrameFolder: () => ({ divided: false }),
        updateLayerThumbnail: () => {},
        pushHistoryStep: () => {},
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<ShapeHarness />);
    });

    const targetEl = miniDoc.createElement('div');
    // Pointer down with pointerId=7
    act(() => {
      shapeApi!.handleShapeFillPointerDown(
        {
          pointerId: 7,
          clientX: 120,
          clientY: 220,
          target: targetEl,
          preventDefault: () => {},
        } as any,
        { x: 120, y: 220 }
      );
    });

    expect(mockBridge.nativePickColor).toHaveBeenCalledTimes(1);
    expect(mockBridge.nativePickColor).toHaveBeenCalledWith(
      expect.objectContaining({
        x: 120,
        y: 220,
        sampleAllLayers: false,
        layerId: 'layer-1',
        sampleRadius: 2,
      })
    );
    expect(loupeEvents[0]).toEqual({
      active: true,
      x: 120,
      y: 220,
      sampledColor: '#111111',
      currentColor: '#111111',
    });

    // Stray pointerId=99 move is ignored
    act(() => {
      shapeApi!.handleShapeFillPointerMove({
        pointerId: 99,
        clientX: 900,
        clientY: 900,
      } as any);
      flushRaf();
    });
    expect(mockBridge.nativePickColor).toHaveBeenCalledTimes(1);

    // 4 rapid moves on pointerId=7 within 1 animation frame coalesce into 1 IPC!
    act(() => {
      shapeApi!.handleShapeFillPointerMove({ pointerId: 7, clientX: 130, clientY: 230 } as any);
      shapeApi!.handleShapeFillPointerMove({ pointerId: 7, clientX: 140, clientY: 240 } as any);
      shapeApi!.handleShapeFillPointerMove({ pointerId: 7, clientX: 150, clientY: 250 } as any);
      shapeApi!.handleShapeFillPointerMove({ pointerId: 7, clientX: 160, clientY: 260 } as any);
      flushRaf();
    });
    expect(mockBridge.nativePickColor).toHaveBeenCalledTimes(2);
    expect(mockBridge.nativePickColor).toHaveBeenLastCalledWith(
      expect.objectContaining({ x: 160, y: 260 })
    );

    // Out-of-order resolution: Request #2 resolves FIRST (#00ff00), then stale Request #1 (#ff0000) resolves LATER
    await act(async () => {
      pickResolvers[1]({ hex: '#00ff00', r: 0, g: 255, b: 0, a: 255 });
      await Promise.resolve();
      pickResolvers[0]({ hex: '#ff0000', r: 255, g: 0, b: 0, a: 255 });
      await Promise.resolve();
    });

    // Latest wins! Stale #ff0000 MUST NOT overwrite #00ff00!
    expect(useToolStore.getState().primaryColor.toLowerCase()).toBe('#00ff00');
    expect(loupeEvents[loupeEvents.length - 1]).toEqual({
      active: true,
      x: 160,
      y: 260,
      sampledColor: '#00ff00',
      currentColor: '#111111',
    });

    // Pointer up dismisses loupe
    act(() => {
      shapeApi!.handleShapeFillPointerUp(
        {
          pointerId: 7,
          type: 'pointerup',
          clientX: 160,
          clientY: 260,
          target: targetEl,
        } as any,
        { x: 160, y: 260 }
      );
    });
    expect(loupeEvents[loupeEvents.length - 1].active).toBe(false);
  });

  // -------------------------------------------------------------------------
  // 5. #5.7, #5.10, #5.17: Multi-Touch Gestures, Trackpad Gain, Smooth Zoom & Detents
  // -------------------------------------------------------------------------
  it('recognizes 2-finger pinch/pan/rotate, 2-finger tap Undo, 3-finger tap Redo, trackpad pinch vs scroll, and magnetic detents', () => {
    // Multi-touch 2-finger quick tap -> Undo
    const rec = new MultiTouchGestureRecognizer();
    rec.onPointerDown({ pointerId: 1, clientX: 200, clientY: 200, timestampMs: 100 });
    rec.onPointerDown({ pointerId: 2, clientX: 280, clientY: 200, timestampMs: 120 });
    expect(rec.onPointerUp(1, 190).tapAction).toBeNull();
    expect(rec.onPointerUp(2, 200).tapAction).toBe('undo');

    // Multi-touch 3-finger quick tap -> Redo
    rec.onPointerDown({ pointerId: 1, clientX: 200, clientY: 200, timestampMs: 300 });
    rec.onPointerDown({ pointerId: 2, clientX: 260, clientY: 200, timestampMs: 315 });
    rec.onPointerDown({ pointerId: 3, clientX: 320, clientY: 200, timestampMs: 330 });
    rec.onPointerUp(1, 390);
    rec.onPointerUp(2, 400);
    expect(rec.onPointerUp(3, 410).tapAction).toBe('redo');

    // Accidental palm or slow hold MUST NOT trigger undo
    rec.onPointerDown({ pointerId: 1, clientX: 200, clientY: 200, timestampMs: 500, width: 70, height: 70 });
    rec.onPointerDown({ pointerId: 2, clientX: 280, clientY: 200, timestampMs: 510 });
    rec.onPointerUp(1, 560);
    expect(rec.onPointerUp(2, 570).tapAction).toBeNull();

    // 2-finger pinch-zoom + pan + rotate around midpoint
    rec.onPointerDown({ pointerId: 10, clientX: 300, clientY: 300, timestampMs: 1000 });
    rec.onPointerDown({ pointerId: 11, clientX: 400, clientY: 300, timestampMs: 1005 });
    const moveZoom = rec.onPointerMove({ pointerId: 11, clientX: 500, clientY: 300, timestampMs: 1020 });
    expect(moveZoom.transformActive).toBe(true);
    expect(moveZoom.scaleFactor).toBeCloseTo(2.0, 2);
    expect(moveZoom.deltaPanX).toBeCloseTo(50, 2);
    // Rotation stays locked when pure pinch has 0 twist
    expect(moveZoom.deltaAngleDeg).toBe(0);
    // Large twist unlocks rotation
    const moveRot = rec.onPointerMove({ pointerId: 11, clientX: 470, clientY: 420, timestampMs: 1035 });
    expect(Math.abs(moveRot.deltaAngleDeg)).toBeGreaterThan(10);
    // Lifting after transform never fires tap Undo
    rec.onPointerUp(10, 1080);
    expect(rec.onPointerUp(11, 1090).tapAction).toBeNull();

    // Trackpad pinch vs trackpad 2-finger pan vs mouse wheel zoom classification
    const pinch = classifyWheelGesture(
      { deltaX: 0, deltaY: -8, deltaMode: 0, ctrlKey: true, metaKey: false, shiftKey: false },
      'zoom'
    );
    expect(pinch.kind).toBe('pinch-zoom');
    expect(pinch.gain).toBe(TRACKPAD_PINCH_GAIN);
    expect(TRACKPAD_PINCH_GAIN).toBeGreaterThan(MOUSE_WHEEL_ZOOM_GAIN * 3);

    const trackpadPan = classifyWheelGesture(
      { deltaX: 4, deltaY: 12, deltaMode: 0, ctrlKey: false, metaKey: false, shiftKey: false },
      'zoom'
    );
    expect(trackpadPan.kind).toBe('pan');
    expect(trackpadPan.isTrackpadPan).toBe(true);

    const mouseWheel = classifyWheelGesture(
      { deltaX: 0, deltaY: -120, deltaMode: 0, ctrlKey: false, metaKey: false, shiftKey: false },
      'zoom'
    );
    expect(mouseWheel.kind).toBe('smooth-zoom');
    expect(mouseWheel.gain).toBe(MOUSE_WHEEL_ZOOM_GAIN);

    // 100% zoom soft detent
    expect(applyZoomSoftDetent(0.88, 0.98)).toEqual({ zoom: 1.0, snappedTo100: true });
    expect(applyZoomSoftDetent(1.0, 1.15)).toEqual({ zoom: 1.15, snappedTo100: false });

    // Magnetic 0/90/180/270 rotation detent with hysteresis during free rotation
    const snap90 = applyRotationDetent(88.2, null, false);
    expect(snap90).toEqual({
      angleDeg: 90,
      snappedCardinal: 90,
      newlySnapped: true,
      displayCardinalDeg: 90,
    });
    // Still locked within exit hysteresis (5 deg)
    const held90 = applyRotationDetent(94.2, 90, false);
    expect(held90.angleDeg).toBe(90);
    expect(held90.newlySnapped).toBe(false);
    // Breaks free past 5 deg
    const freed = applyRotationDetent(96.5, 90, false);
    expect(freed.angleDeg).toBe(96.5);
    expect(freed.snappedCardinal).toBeNull();
  });

  // -------------------------------------------------------------------------
  // 6. #7.20: Non-Native Tool Palm Rejection & Touch Long-Press Eyedropper
  // -------------------------------------------------------------------------
  it('rejects palm/touch strokes on non-native tools when pen is in proximity or pen-only mode is active, and supports touch long-press eyedropper', () => {
    vi.useFakeTimers();
    expect(
      shouldRejectTouchDrawingStroke({
        pointerType: 'touch',
        tool: 'liquify',
        mode: 'smart',
        nowMs: 2000,
        lastPenActivityMs: 1500,
      })
    ).toBe(true);

    expect(
      shouldRejectTouchDrawingStroke({
        pointerType: 'touch',
        tool: 'fill',
        mode: 'pen-only',
        nowMs: 50000,
        lastPenActivityMs: 0,
      })
    ).toBe(true);

    expect(
      shouldRejectTouchDrawingStroke({
        pointerType: 'touch',
        tool: 'shape',
        mode: 'smart',
        nowMs: 50000,
        lastPenActivityMs: 0,
        contactWidth: 55,
      })
    ).toBe(true);

    expect(
      shouldRejectTouchDrawingStroke({
        pointerType: 'pen',
        tool: 'liquify',
        mode: 'pen-only',
        nowMs: 2000,
        lastPenActivityMs: 1500,
      })
    ).toBe(false);

    // Integration test with useCanvasPointerHandlers on non-native Liquify tool
    const onPointerDown = vi.fn();
    const onSampleColor = vi.fn();
    const viewportEl = miniDoc.createElement('div');
    let handlers: ReturnType<typeof useCanvasPointerHandlers> | null = null;

    function PointerHarness({ activeTool }: { activeTool: 'liquify' | 'brush' }) {
      const vpRef = useRef<HTMLDivElement | null>(viewportEl as any);
      const resizeOriginRef = useRef({ clientX: 0, clientY: 0 });
      const resizeStartRef = useRef({ size: 20, hardness: 1 });
      handlers = useCanvasPointerHandlers({
        viewportRef: vpRef,
        dimensions: { width: 1024, height: 1024, dpi: 300 },
        brushSettings: useToolStore.getState().brushSettings,
        tool: activeTool,
        pan: { x: 500, y: 400 },
        zoom: 1,
        rotation: 0,
        flipX: false,
        flipY: false,
        isSpaceDown: false,
        quickPalettePos: null,
        setQuickPalettePos: () => {},
        setIsResizingBrush: () => {},
        resizeOriginRef,
        resizeStartSettingsRef: resizeStartRef,
        onStartPan: () => {},
        onStartRotate: () => {},
        onSampleColor,
        onPointerDown,
        onPointerMove: () => {},
        onPointerUp: () => {},
        nativeCanvasActive: false,
        nativeStrokeOwned: false,
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<PointerHarness activeTool="liquify" />);
    });

    // Simulate pen activity -> immediate palm rejection for touch on Liquify
    const penEv = new Event('pointermove') as any;
    penEv.pointerType = 'pen';
    act(() => {
      miniWin.dispatchEvent(penEv);
    });

    act(() => {
      handlers!.handleCanvasPointerDown({
        pointerType: 'touch',
        pointerId: 5,
        button: 0,
        clientX: 300,
        clientY: 300,
        width: 14,
        height: 14,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        altKey: false,
        currentTarget: viewportEl,
        preventDefault: () => {},
        stopPropagation: () => {},
      } as any);
    });
    expect(onPointerDown).not.toHaveBeenCalled();

    // Advance past pen proximity window -> single stationary finger triggers touch long-press eyedropper at 450ms
    vi.advanceTimersByTime(3000);
    act(() => {
      handlers!.handleCanvasPointerDown({
        pointerType: 'touch',
        pointerId: 6,
        button: 0,
        clientX: 320,
        clientY: 340,
        width: 12,
        height: 12,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        altKey: false,
        currentTarget: viewportEl,
        preventDefault: () => {},
        stopPropagation: () => {},
      } as any);
    });
    expect(onSampleColor).not.toHaveBeenCalled();
    act(() => {
      vi.advanceTimersByTime(460);
    });
    expect(onSampleColor).toHaveBeenCalledTimes(1);
  });

  // -------------------------------------------------------------------------
  // 7. #7.2, #7.8, #7.12, #7.24, #7.26 & #5.16: Bridge Serialization, Hash & Shortcuts
  // -------------------------------------------------------------------------
  it('serializes tiltInvert, distanceInvert, decoupled enableFlickTaper, full DualBrush, thickness > 1, penetrationCurve, rulers, fnv1aHashHex, and conflict-free shortcuts', async () => {
    const dualBrushConfig = {
      enabled: true,
      compositeMode: 'multiply' as const,
      size: 32,
      linkSizeWithMain: false,
      sizeRatio: 0.75,
      spacing: 0.2,
      scatter: 0.35,
      thickness: 1.4,
      thicknessVertical: true,
      angle: 25,
      angleDynamics: 'direction' as const,
      angleSensor: { useTilt: true, invertTilt: true, tiltMin: 0.2 },
      flipH: 'random' as const,
      flipV: 'alternate' as const,
      hardness: 0.7,
      density: 0.85,
      subTipOrder: 'random-no-repeat' as const,
      isRibbon: true,
      spray: { enabled: true, size: 12, density: 4, bias: 0, particleSize: 5 },
      rotationRandomScale: 0.4,
      adjustDensityByGap: true,
      ribbonRepeatMode: 'reverse' as const,
      sizeSensor: { usePressure: true, pressureMin: 0.25 },
      densitySensor: { useVelocity: true, velocityMin: 0.4, invertVelocity: true },
      thicknessSensor: { useDistance: true, distanceMin: 0.3, distanceMaxPx: 400, invertDistance: true },
      dynamics: {
        sizeJitter: 0.15,
        angleJitter: 0.2,
        roundnessJitter: 0.1,
        scatter: 0.5,
        scatterBothAxes: true,
        count: 3,
        flowJitter: 0.1,
        colorJitterEnabled: false,
        hueJitter: 0,
        saturationJitter: 0,
        brightnessJitter: 0,
        foregroundBackgroundJitter: 0,
      },
    };

    const payload = await buildNativeBrushConfigPayload(
      'brush',
      {
        size: 18,
        thickness: 1.5, // Rough Pen > 1.0 must NOT be clamped!
        sharpCorners: false,
        taper: { useIn: false, inLength: 0, inRatio: 0, useOut: true, outLength: 20, outRatio: 0, inOutBySpeed: true },
        sizeSensor: {
          useTilt: true,
          tiltMin: 1.0,
          tiltMax: 2.0,
          invertTilt: true,
          useDistance: true,
          distanceMin: 0.2,
          distanceMaxPx: 500,
          invertDistance: true,
        } as any,
        dualBrush: true,
        dualBrushConfig: dualBrushConfig as any,
        naturalPaint: {
          enabled: true,
          spatialMixing: true,
          pigmentMixingStrength: 0.9,
          paintLoad: 0.8,
          depletionRate: 0.2,
          wetness: 0.5,
          viscosity: 0.5,
          autoClean: true,
          chargePerPressure: 0.5,
          dryBrush: 0.1,
          penetrationCurve: [
            [0, 0],
            [0.5, 0.25],
            [1, 1],
          ],
        },
      },
      '#000000',
      '#ffffff',
      false
    );

    // #7.2 tiltInvert & #7.26 distanceInvert
    expect((payload.sizeSensor as any).tiltInvert).toBe(true);
    expect((payload.sizeSensor as any).distanceInvert).toBe(true);

    // #7.12 enableFlickTaper decoupled from sharpCorners (enabled by inOutBySpeed, NOT mere useOut)
    expect(payload.sharpCorners).toBe(false);
    expect(payload.enableFlickTaper).toBe(true);

    const useOutOnlyPayload = await buildNativeBrushConfigPayload(
      'brush',
      {
        size: 18,
        taper: { useIn: false, inLength: 0, inRatio: 0, useOut: true, outLength: 20, outRatio: 0, inOutBySpeed: false },
      },
      '#000000',
      '#ffffff',
      false
    );
    expect(useOutOnlyPayload.enableFlickTaper).toBe(false);

    // #7.26 thickness > 1.0 preserved
    expect(payload.thickness).toBe(1.5);

    // #7.26 penetrationCurve least-squares exponent + curve points
    expect(fitPenetrationCurveExponent([[0, 0], [1, 1]])).toBeCloseTo(1.0, 4);
    expect(fitPenetrationCurveExponent([[0, 0], [0.5, 0.25], [1, 1]])).toBeCloseTo(2.0, 4);
    expect(fitPenetrationCurveExponent([[0, 0], [0.25, 0.5], [1, 1]])).toBeCloseTo(0.5, 4);
    expect((payload.naturalPaint as any).penetrationCurve).toBeCloseTo(2.0, 4);
    expect((payload.naturalPaint as any).penetrationCurvePoints).toEqual([
      [0, 0],
      [0.5, 0.25],
      [1, 1],
    ]);

    // #7.8 full CspDualBrushConfig serialization
    const dual = payload.dualBrushConfig as any;
    expect(dual.thickness).toBe(1.4);
    expect(dual.thicknessVertical).toBe(true);
    expect(dual.rotationRandomScale).toBe(0.4);
    expect(dual.adjustDensityByGap).toBe(true);
    expect(dual.ribbonRepeatMode).toBe('reverse');
    expect(dual.angleSensor.tiltInvert).toBe(true);
    expect(dual.sizeSensor.pressureMin).toBe(0.25);
    expect(dual.densitySensor.velocityInvert).toBe(true);
    expect(dual.thicknessSensor.distanceInvert).toBe(true);
    expect(dual.dynamics.count).toBe(3);
    expect(dual.spray.enabled).toBe(true);

    // #7.26 & #7.8 brush sync signature: identical 64-char PNG header hashes differently + dual fields tracked
    const sameHeaderPrefix = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAYAAACqaXHe';
    expect(sameHeaderPrefix.length).toBeGreaterThanOrEqual(64);
    const tipA = `${sameHeaderPrefix}AAAAAAAAAAAAAAAA`;
    const tipB = `${sameHeaderPrefix}BBBBBBBBBBBBBBBB`;
    expect(fnv1aHashHex(tipA)).not.toBe(fnv1aHashHex(tipB));

    const baseBs: BrushSettings = { ...useToolStore.getState().brushSettings, customTipDataUrl: tipA };
    const sigA = computeNativeBrushSyncSignature('brush', baseBs, '#000', '#fff', false);
    const sigB = computeNativeBrushSyncSignature('brush', { ...baseBs, customTipDataUrl: tipB }, '#000', '#fff', false);
    expect(sigA).not.toBe(sigB);

    const sigDual1 = computeNativeBrushSyncSignature(
      'brush',
      { ...baseBs, dualBrush: true, dualBrushConfig: { enabled: true, compositeMode: 'multiply', flipH: 'none' } },
      '#000',
      '#fff',
      false
    );
    const sigDual2 = computeNativeBrushSyncSignature(
      'brush',
      { ...baseBs, dualBrush: true, dualBrushConfig: { enabled: true, compositeMode: 'multiply', flipH: 'random' } },
      '#000',
      '#fff',
      false
    );
    expect(sigDual1).not.toBe(sigDual2);

    // #5.16 shortcutManager parity with ToolStrip + zero default conflicts
    const objectCmd = DEFAULT_COMMANDS.find((c) => c.id === 'tool.object');
    expect(objectCmd?.defaultShortcut).toBe('');

    const seenShortcuts = new Map<string, string>();
    for (const cmd of DEFAULT_COMMANDS) {
      for (const raw of [cmd.defaultShortcut, cmd.altDefaultShortcut]) {
        if (!raw) continue;
        const norm = normalizeShortcut(raw);
        expect(seenShortcuts.has(norm), `Duplicate default shortcut ${norm} between ${seenShortcuts.get(norm)} and ${cmd.id}`).toBe(false);
        seenShortcuts.set(norm, cmd.id);
      }
    }
  });

  // -------------------------------------------------------------------------
  // 8. #7.24 setNativeRulers forwards actual straight.length & vp.enabled + #5.17 Smooth Wheel Zoom cancellation
  // -------------------------------------------------------------------------
  it('forwards actual straight.length & vp.enabled in setNativeRulers and interpolates/cancels smooth wheel zoom cleanly', async () => {
    // Verify setNativeRulers forwards actual straight.length and per-VP enabled=false via real nativeEngineBridge
    (miniWin as any).__TAURI_INTERNALS__ = {};
    mockTauri.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'native_engine_is_active') return true;
      return null;
    });
    const actualBridge = await vi.importActual<typeof import('../utils/nativeEngineBridge')>(
      '../utils/nativeEngineBridge'
    );
    await actualBridge.initNativeEngineBridge();
    mockTauri.invoke.mockClear();

    await actualBridge.setNativeRulers(
      { enabled: true, snapEnabled: true, x: 200, y: 300, angle: 15, locked: false, length: 1450 } as any,
      {
        id: 'p1',
        type: '2-point',
        enabled: true,
        locked: false,
        snapEnabled: true,
        horizonAngle: 5,
        guideRayCount: 12,
        grid: { enabled: false, density: 10, plane: 'ground', opacity: 0.3 },
        vps: [
          { id: 'vp1', x: 100, y: 200, label: 'VP1', color: '#f00', enabled: true } as any,
          { id: 'vp2', x: 900, y: 200, label: 'VP2', color: '#00f', enabled: false } as any,
        ],
      }
    );

    expect(mockTauri.invoke).toHaveBeenCalledWith('native_engine_set_rulers', {
      straight: expect.objectContaining({ length: 1450, enabled: true }),
      perspective: expect.objectContaining({
        vanishingPoints: [
          expect.objectContaining({ id: 'vp1', enabled: true }),
          expect.objectContaining({ id: 'vp2', enabled: false }),
        ],
      }),
    });
    delete (miniWin as any).__TAURI_INTERNALS__;
    expect(typeof initNativeEngineBridge).toBe('function');
    expect(typeof setNativeRulers).toBe('function');

    // Verify rAF-driven smooth wheel zoom interpolates smoothly and cancels on manual startPan
    const viewportEl = miniDoc.createElement('div');
    viewportEl.rect = { left: 0, top: 0, right: 1000, bottom: 800, width: 1000, height: 800 };
    let navApi: ReturnType<typeof useCanvasNavigation> | null = null;

    function WheelHarness() {
      navApi = useCanvasNavigation({
        dimensions: { width: 800, height: 600, dpi: 300 },
        activeDocumentId: 'doc-wheel',
      });
      navApi.viewportRef.current = viewportEl as any;
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<WheelHarness />);
    });

    const startZoom = navApi!.zoomRef.current;
    const wheelEv = new Event('wheel', { cancelable: true }) as any;
    wheelEv.deltaX = 0;
    wheelEv.deltaY = -240; // discrete mouse wheel zoom-in
    wheelEv.deltaMode = 0;
    wheelEv.clientX = 500;
    wheelEv.clientY = 400;
    wheelEv.ctrlKey = false;
    wheelEv.metaKey = false;
    wheelEv.shiftKey = false;

    act(() => {
      viewportEl.dispatchEvent(wheelEv);
    });
    expect(wheelEv.defaultPrevented).toBe(true);
    // Before rAF ticks, zoom has not snapped abruptly
    expect(navApi!.zoomRef.current).toBe(startZoom);

    // One rAF step moves smoothly partway toward target zoom
    act(() => {
      flushRaf(16);
    });
    const midZoom = navApi!.zoomRef.current;
    expect(midZoom).toBeGreaterThan(startZoom);
    expect(midZoom).toBeLessThan(startZoom * Math.exp(240 * MOUSE_WHEEL_ZOOM_GAIN));

    // Starting manual pan cancels remaining smooth wheel zoom animation cleanly!
    act(() => {
      navApi!.startPan({
        pointerId: 1,
        clientX: 500,
        clientY: 400,
        preventDefault: () => {},
      } as any);
      flushRaf(16);
      flushRaf(16);
    });
    expect(navApi!.zoomRef.current).toBeCloseTo(midZoom, 5);
  });

  // -------------------------------------------------------------------------
  // 9. #18.1 & #18.2: Unclamped cursor thicknessRatio > 1.0 & no redundant setNativeCursor in useCanvasEffects resize
  // -------------------------------------------------------------------------
  it('forwards unclamped thicknessRatio > 1.0 to setNativeCursor and avoids redundant setNativeCursor calls during useCanvasEffects resize', () => {
    const viewportEl = miniDoc.createElement('div');
    viewportEl.rect = { left: 0, top: 0, right: 1000, bottom: 800, width: 1000, height: 800 };
    const layer = useDocumentStore.getState().documents[0].layers[0];
    const roughBrush: BrushSettings = {
      ...useToolStore.getState().brushSettings,
      size: 24,
      thickness: 1.5,
    };

    function CursorThicknessHarness({ ratio }: { ratio: number }) {
      const vpRef = useRef<HTMLDivElement | null>(viewportEl as any);
      useNativeEngineViewport({
        viewportRef: vpRef,
        dimensions: { width: 1024, height: 1024, dpi: 300 },
        showCheckerboard: true,
        hasOpenDocument: true,
        tool: 'brush',
        brushSettings: { ...roughBrush, thickness: ratio },
        primaryColor: '#223344',
        activeLayer: layer,
        isMaskMode: false,
        isSquare: false,
        thicknessRatio: ratio,
        thicknessVertical: false,
        tipAngleDeg: 15,
        isResizingBrush: false,
        isSpaceDown: false,
        isPanning: false,
        isRotating: false,
        isZoomDragging: false,
        isRotateModifier: false,
        pan: { x: 0, y: 0 },
        zoom: 1,
        rotation: 0,
        flipX: false,
        flipY: false,
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<CursorThicknessHarness ratio={1.5} />);
    });
    expect(mockBridge.setNativeCursor).toHaveBeenLastCalledWith(
      expect.objectContaining({
        thicknessRatio: 1.5,
        visible: true,
      })
    );

    // Extreme values clamp cleanly to [0.05, 20.0] (never 1.0)
    act(() => {
      root!.render(<CursorThicknessHarness ratio={25} />);
    });
    expect(mockBridge.setNativeCursor).toHaveBeenLastCalledWith(
      expect.objectContaining({
        thicknessRatio: 20.0,
      })
    );

    // Unmount viewport harness, mount useCanvasEffects with active resize drag
    act(() => {
      root!.unmount();
    });
    mockBridge.setNativeCursor.mockClear();

    const onUpdateBrushSettings = vi.fn();
    const stableSetIsResizingBrush = vi.fn();
    const stableSetQuickPalettePos = vi.fn();
    let effectsApi: ReturnType<typeof useCanvasEffects> | null = null;

    function ResizeHarness() {
      const vpRef = useRef<HTMLDivElement | null>(viewportEl as any);
      const resizeOriginRef = useRef({ clientX: 200, clientY: 200 });
      const resizeStartRef = useRef({ size: 24, hardness: 0.8 });
      effectsApi = useCanvasEffects({
        viewportRef: vpRef,
        brushSettings: roughBrush,
        onUpdateBrushSettings,
        tool: 'brush',
        liveZoom: 1,
        liveRotation: 0,
        liveFlipX: false,
        liveFlipY: false,
        isSpaceDown: false,
        isPanning: false,
        isRotating: false,
        isZoomDragging: false,
        isRotateModifier: false,
        hasOpenDocument: true,
        showCursorCoordinates: false,
        showPressureInStatusBar: false,
        heldModifierAction: 'none',
        isResizingBrush: true,
        setIsResizingBrush: stableSetIsResizingBrush,
        quickPalettePos: null,
        setQuickPalettePos: stableSetQuickPalettePos,
        resizeOriginRef,
        resizeStartSettingsRef: resizeStartRef,
        nativeCanvasActive: true,
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<ResizeHarness />);
    });

    const moveEv = new Event('pointermove') as any;
    moveEv.clientX = 280;
    moveEv.clientY = 200;
    moveEv.buttons = 1;
    act(() => {
      miniWin.dispatchEvent(moveEv);
      flushRaf();
    });

    // Live preview updated, ZERO redundant setNativeCursor({ visible: false }) calls emitted by useCanvasEffects
    expect(effectsApi!.liveResizePreview?.size).toBeGreaterThan(24);
    expect(mockBridge.setNativeCursor).not.toHaveBeenCalled();

    // Pointerup commits final settings once
    act(() => {
      miniWin.dispatchEvent(new Event('pointerup'));
    });
    expect(onUpdateBrushSettings).toHaveBeenCalledTimes(1);
    expect(mockBridge.setNativeCursor).not.toHaveBeenCalled();
  });

  // -------------------------------------------------------------------------
  // 10. #22.1: Blend Mode Hover Preview skips Undo history and commits ONE accurate Undo entry
  // -------------------------------------------------------------------------
  it('updates live compositor without Undo entries during blend mode preview and commits one baseline-preserving Undo entry on selection', async () => {
    const initialLayers = makeDoc('doc-blend').layers;
    let currentLayers: LayerItem[] = initialLayers;
    let api: ReturnType<typeof useLayerPropertiesAndMasks> | null = null;

    function BlendHarness() {
      const activeSessionIdRef = useRef<string | null>('doc-blend');
      const layersRef = useRef<LayerItem[]>(initialLayers);
      const activeLayerIdRef = useRef<string>('layer-1');
      const selectedLayerIdsRef = useRef<string[]>(['layer-1']);
      const setLayers = (next: LayerItem[] | ((p: LayerItem[]) => LayerItem[])) => {
        currentLayers = typeof next === 'function' ? next(currentLayers) : next;
      };
      const dims = { width: 1024, height: 1024, dpi: 300 };
      const dimensionsRef = useRef(dims);
      const defaultToneFrequencyRef = useRef(60);
      const thumbDebounceTimersRef = useRef(new Map<string, ReturnType<typeof setTimeout>>());
      const suppressHistoryDepthRef = useRef(0);
      api = useLayerPropertiesAndMasks(
        {
          dimensions: dims,
          dimensionsRef,
          activeSessionIdRef,
          defaultToneFrequencyRef,
          thumbDebounceTimersRef,
          layers: currentLayers,
          layersRef,
          setLayers: setLayers as any,
          activeLayerId: 'layer-1',
          activeLayerIdRef,
          setActiveLayerId: () => {},
          selectedLayerIds: ['layer-1'],
          selectedLayerIdsRef,
          setSelectedLayerIds: () => {},
          suppressHistoryDepthRef,
          recordLayerHistory: () => {},
        },
        { updateLayerThumbnail: () => {} }
      );
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<BlendHarness />);
    });

    // 1) Hover over Multiply -> Screen -> Escape revert back to Normal: ZERO recordHistory:true calls!
    await act(async () => {
      api!.setBlendMode('layer-1', 'multiply', { preview: true });
      api!.setBlendMode('layer-1', 'screen', { preview: true });
      api!.setBlendMode('layer-1', 'normal', { preview: true });
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(currentLayers[0].blendMode).toBe('normal');
    expect(mockBridge.updateNativeLayer).toHaveBeenCalledTimes(3);
    for (const call of mockBridge.updateNativeLayer.mock.calls as any[]) {
      expect(call[2].recordHistory).toBe(false);
    }

    // 2) Hover Multiply -> Screen -> Click Screen to commit:
    //    Preview calls use recordHistory:false; final commit restores 'normal' (recordHistory:false)
    //    then applies 'screen' with ONE recordHistory:true + coalesceKey so Ctrl+Z restores 'normal'!
    mockBridge.updateNativeLayer.mockClear();
    await act(async () => {
      api!.setBlendMode('layer-1', 'multiply', { preview: true });
      api!.setBlendMode('layer-1', 'screen', { preview: true });
      api!.setBlendMode('layer-1', 'screen');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(currentLayers[0].blendMode).toBe('screen');
    const calls = (mockBridge.updateNativeLayer.mock.calls as any[]).map((c) => ({
      blendMode: c[2].blendMode,
      recordHistory: c[2].recordHistory,
      coalesceKey: c[2].coalesceKey,
    }));
    expect(calls).toEqual([
      { blendMode: 'multiply', recordHistory: false, coalesceKey: undefined },
      { blendMode: 'screen', recordHistory: false, coalesceKey: undefined },
      { blendMode: 'normal', recordHistory: false, coalesceKey: undefined },
      { blendMode: 'screen', recordHistory: true, coalesceKey: 'blendMode:layer-1' },
    ]);

    // 3) Hover Overlay then click original Screen -> restores Screen with ZERO Undo entries!
    mockBridge.updateNativeLayer.mockClear();
    await act(async () => {
      api!.setBlendMode('layer-1', 'overlay', { preview: true });
      api!.setBlendMode('layer-1', 'screen');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(currentLayers[0].blendMode).toBe('screen');
    for (const call of mockBridge.updateNativeLayer.mock.calls as any[]) {
      expect(call[2].recordHistory).toBe(false);
    }
  });

  // -------------------------------------------------------------------------
  // 11. #22.2: QuickBrushPanelSettings exposes data-native-occluder & dispatches ink:occluders-dirty
  // -------------------------------------------------------------------------
  it('marks QuickBrushPanelSettings popover as a native occluder and notifies occluders dirty on mount/unmount', () => {
    let dirtyCount = 0;
    const onDirty = () => {
      dirtyCount += 1;
    };
    miniWin.addEventListener(OCCLUDERS_DIRTY_EVENT, onDirty);

    const anchorEl = miniDoc.createElement('div');
    anchorEl.rect = { left: 40, top: 120, right: 90, bottom: 320, width: 50, height: 200 };
    const onClose = vi.fn();

    function SettingsHarness() {
      const anchorRef = useRef<HTMLElement | null>(anchorEl as any);
      return (
        <QuickBrushPanelSettings
          anchorRef={anchorRef}
          customBrushes={[]}
          onClose={onClose}
        />
      );
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<SettingsHarness />);
    });

    const findByTestId = (node: MiniElement, testId: string): MiniElement | null => {
      if (node.getAttribute('data-testid') === testId) return node;
      for (const child of node.childNodes) {
        if (child.nodeType === 1) {
          const found = findByTestId(child as MiniElement, testId);
          if (found) return found;
        }
      }
      return null;
    };

    const popover = findByTestId(miniDoc.body, 'quick-brush-settings-popover');
    expect(popover).not.toBeNull();
    expect(popover!.getAttribute('data-native-occluder')).toBe('true');
    expect(dirtyCount).toBeGreaterThanOrEqual(1);

    const countBeforeUnmount = dirtyCount;
    act(() => {
      root!.unmount();
      root = null;
    });
    expect(dirtyCount).toBeGreaterThan(countBeforeUnmount);
    miniWin.removeEventListener(OCCLUDERS_DIRTY_EVENT, onDirty);
  });

  // -------------------------------------------------------------------------
  // 12. #24.1, #24.4, #24.5: Fractional DPI Mouse Wheel, Slider Space-Blur, Queue Cancel & Sub-33ms Tap
  // -------------------------------------------------------------------------
  it('classifies fractional DPI mouse wheel as smooth-zoom, blurs role=slider on Space, settles cancelled history queue promises, and clears sub-33ms native taps', async () => {
    // #24.1: Fractional DPI/UI scale mouse wheel notch (e.g. 100 / 1.1 = -90.90909) MUST be smooth-zoom, not pan
    const scaledWheel = classifyWheelGesture(
      { deltaX: 0, deltaY: -90.90909, deltaMode: 0, ctrlKey: false, metaKey: false, shiftKey: false },
      'zoom'
    );
    expect(scaledWheel.kind).toBe('smooth-zoom');
    expect(scaledWheel.isTrackpadPan).toBe(false);

    const smallTrackpad = classifyWheelGesture(
      { deltaX: 0, deltaY: -12.5, deltaMode: 0, ctrlKey: false, metaKey: false, shiftKey: false },
      'zoom'
    );
    expect(smallTrackpad.kind).toBe('pan');
    expect(smallTrackpad.isTrackpadPan).toBe(true);

    // #24.5b: ScrubSlider (role="slider") recognized as non-text focusable control
    const sliderEl = miniDoc.createElement('div');
    sliderEl.setAttribute('role', 'slider');
    expect(isNonTextFocusableControl(sliderEl as unknown as Element)).toBe(true);

    // #24.4: Queued history promises resolve cleanly to null when resetHistory() clears queue
    const activeDoc = useDocumentStore.getState().documents[0];
    let resolveFirstUndo!: () => void;
    mockBridge.nativeUndo.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveFirstUndo = () => resolve(null);
        })
    );
    let latestHistory: UseDrawingHistoryResult | null = null;
    function QueueCancelHarness() {
      const dimsRef = useRef(activeDoc.dimensions);
      const layerIdRef = useRef('layer-1');
      const colorModeRef = useRef(activeDoc.colorMode);
      const layersRef = useRef<LayerItem[] | undefined>(activeDoc.layers);
      const isDrawingRef = useRef(false);
      const lastStrokeEndRef = useRef(null);
      const abortRef = useRef(() => {});
      const maskThumbRef = useRef<((id: string) => void) | undefined>(undefined);
      latestHistory = useDrawingHistory({
        activeSessionId: activeDoc.id,
        activeLayerId: 'layer-1',
        activeLayerLocked: false,
        dimensions: activeDoc.dimensions,
        dimensionsRef: dimsRef,
        activeLayerIdRef: layerIdRef,
        colorModeRef,
        layersRef,
        onUpdateLayerThumbnail: () => {},
        onUpdateMaskThumbnailRef: maskThumbRef,
        isDrawingRef,
        lastStrokeEndRef,
        abortActiveStrokeRef: abortRef,
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<QueueCancelHarness />);
    });

    let queuedJumpSettled = false;
    let queuedSelectiveSettled = false;
    let queuedSelectiveVal: unknown = 'pending';
    act(() => {
      latestHistory!.undo();
      void latestHistory!.jumpToHistoryIndex(0).then(() => {
        queuedJumpSettled = true;
      });
      void latestHistory!.selectiveUndo('peer-1').then((v) => {
        queuedSelectiveSettled = true;
        queuedSelectiveVal = v;
      });
      latestHistory!.resetHistory();
    });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(queuedJumpSettled).toBe(true);
    expect(queuedSelectiveSettled).toBe(true);
    expect(queuedSelectiveVal).toBeNull();
    resolveFirstUndo();

    // #24.5a: Sub-33ms native tap committed before any 30Hz pointerStat still clears recoveryService drawing state
    act(() => {
      root!.unmount();
    });
    const viewportEl = miniDoc.createElement('div');
    const layer = activeDoc.layers[0];
    function Sub33msHarness() {
      const vpRef = useRef<HTMLDivElement | null>(viewportEl as any);
      useNativeEngineViewport({
        viewportRef: vpRef,
        dimensions: activeDoc.dimensions,
        showCheckerboard: true,
        hasOpenDocument: true,
        tool: 'brush',
        brushSettings: useToolStore.getState().brushSettings,
        primaryColor: '#000',
        activeLayer: layer,
        isMaskMode: false,
        isSquare: false,
        thicknessRatio: 1,
        thicknessVertical: false,
        tipAngleDeg: 0,
        isResizingBrush: false,
        isSpaceDown: false,
        isPanning: false,
        isRotating: false,
        isZoomDragging: false,
        isRotateModifier: false,
        pan: { x: 0, y: 0 },
        zoom: 1,
        rotation: 0,
        flipX: false,
        flipY: false,
      });
      return null;
    }
    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<Sub33msHarness />);
    });
    const endSpy = vi.spyOn(recoveryService, 'notifyNativeStrokeEnd');
    recoveryService.notifyNativeStrokeStart();
    expect(recoveryService.getIsDrawingActive()).toBe(true);
    act(() => {
      for (const cb of mockBridge.strokeCommittedListeners) {
        cb({ docId: activeDoc.id, layerId: 'layer-1' });
      }
    });
    expect(endSpy).toHaveBeenCalledTimes(1);
    endSpy.mockRestore();
  });

  // -------------------------------------------------------------------------
  // 13. #24.2 & #24.3: Multi-Touch/Long-Press Tool Cancel, Tracked PointerUp Gate, Tool PointerCancel & Stale Loupe Guard
  // -------------------------------------------------------------------------
  it('cancels active DOM tools on 2nd-finger/long-press/pointercancel, gates pointerup on tracked strokes, and prevents stale IPCs from reopening dismissed loupe', async () => {
    vi.useFakeTimers();
    const onPointerDown = vi.fn();
    const onPointerMove = vi.fn();
    const onPointerUp = vi.fn();
    const onSampleColor = vi.fn();
    const viewportEl = miniDoc.createElement('div');
    let handlers: ReturnType<typeof useCanvasPointerHandlers> | null = null;

    function MultiTouchCancelHarness() {
      const vpRef = useRef<HTMLDivElement | null>(viewportEl as any);
      const resizeOriginRef = useRef({ clientX: 0, clientY: 0 });
      const resizeStartRef = useRef({ size: 20, hardness: 1 });
      handlers = useCanvasPointerHandlers({
        viewportRef: vpRef,
        dimensions: { width: 1024, height: 1024, dpi: 300 },
        brushSettings: useToolStore.getState().brushSettings,
        tool: 'shape',
        pan: { x: 500, y: 400 },
        zoom: 1,
        rotation: 0,
        flipX: false,
        flipY: false,
        isSpaceDown: false,
        quickPalettePos: null,
        setQuickPalettePos: () => {},
        setIsResizingBrush: () => {},
        resizeOriginRef,
        resizeStartSettingsRef: resizeStartRef,
        onStartPan: () => {},
        onStartRotate: () => {},
        onSampleColor,
        onPointerDown,
        onPointerMove,
        onPointerUp,
        nativeCanvasActive: false,
        nativeStrokeOwned: false,
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<MultiTouchCancelHarness />);
    });

    // #24.2a: Finger 1 starts shape tool, Finger 2 lands -> cancels Finger 1 immediately via pointercancel,
    // blocks moves while 2 fingers down, and lifting fingers does NOT commit tool!
    act(() => {
      handlers!.handleCanvasPointerDown({
        pointerType: 'touch',
        pointerId: 11,
        button: 0,
        clientX: 200,
        clientY: 200,
        width: 12,
        height: 12,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        altKey: false,
        currentTarget: viewportEl,
        preventDefault: () => {},
        stopPropagation: () => {},
      } as any);
    });
    expect(onPointerDown).toHaveBeenCalledTimes(1);

    act(() => {
      handlers!.handleCanvasPointerDown({
        pointerType: 'touch',
        pointerId: 12,
        button: 0,
        clientX: 280,
        clientY: 200,
        width: 12,
        height: 12,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        altKey: false,
        currentTarget: viewportEl,
        preventDefault: () => {},
        stopPropagation: () => {},
      } as any);
    });
    expect(onPointerUp).toHaveBeenCalledTimes(1);
    expect(onPointerUp.mock.calls[0][0].type).toBe('pointercancel');
    expect(onPointerUp.mock.calls[0][0].pointerId).toBe(11);

    // Move while 2 fingers active is blocked; lifting Finger 1 & Finger 2 does NOT call onPointerUp again!
    act(() => {
      handlers!.handleCanvasPointerMove({ pointerType: 'touch', pointerId: 11, clientX: 220, clientY: 220 } as any);
      handlers!.handleCanvasPointerUp({ pointerType: 'touch', pointerId: 11, clientX: 220, clientY: 220 } as any);
      handlers!.handleCanvasPointerUp({ pointerType: 'touch', pointerId: 12, clientX: 290, clientY: 210 } as any);
    });
    expect(onPointerMove).not.toHaveBeenCalled();
    expect(onPointerUp).toHaveBeenCalledTimes(1);

    // #24.2b: Touch long-press cancels active DOM tool BEFORE starting eyedropper, and blocks tool moves/up during eyedropper
    onPointerUp.mockClear();
    onPointerMove.mockClear();
    onSampleColor.mockClear();
    act(() => {
      handlers!.handleCanvasPointerDown({
        pointerType: 'touch',
        pointerId: 15,
        button: 0,
        clientX: 300,
        clientY: 300,
        width: 12,
        height: 12,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        altKey: false,
        currentTarget: viewportEl,
        preventDefault: () => {},
        stopPropagation: () => {},
      } as any);
    });
    act(() => {
      vi.advanceTimersByTime(460);
    });
    expect(onPointerUp).toHaveBeenCalledTimes(1);
    expect(onPointerUp.mock.calls[0][0].type).toBe('pointercancel');
    expect(onSampleColor).toHaveBeenCalledTimes(1);

    act(() => {
      handlers!.handleCanvasPointerMove({ pointerType: 'touch', pointerId: 15, clientX: 310, clientY: 310 } as any);
      handlers!.handleCanvasPointerUp({ pointerType: 'touch', pointerId: 15, clientX: 310, clientY: 310 } as any);
    });
    expect(onPointerMove).not.toHaveBeenCalled();
    expect(onPointerUp).toHaveBeenCalledTimes(1);

    // #24.2c: Untracked pointerup (e.g., stray right-click release) never reaches onPointerUp
    act(() => {
      handlers!.handleCanvasPointerUp({ pointerType: 'mouse', pointerId: 99, button: 2, clientX: 100, clientY: 100 } as any);
    });
    expect(onPointerUp).toHaveBeenCalledTimes(1);

    vi.useRealTimers();
    act(() => {
      root!.unmount();
    });

    // #24.2d & #24.3: useShapeAndFillTools cancels shape/liquify on pointercancel AND blocks stale loupe reopen after dismiss
    const activeDoc = useDocumentStore.getState().documents[0];
    let shapeApi: UseShapeAndFillToolsResult | null = null;
    let resolveStalePick!: (val: any) => void;
    mockBridge.nativePickColor.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveStalePick = resolve;
        })
    );

    function ShapeCancelHarness() {
      shapeApi = useShapeAndFillTools({
        dimensions: activeDoc.dimensions,
        colorMode: 'color',
        layers: activeDoc.layers,
        activeLayer: activeDoc.layers[0],
        activeLayerId: 'layer-1',
        selection: null,
        isLayerEffectivelyVisible: () => true,
        getEffectiveOpacity: () => 1,
        getCanvasCoords: (e: any) => ({ x: e.clientX, y: e.clientY }),
        setActiveLayerId: () => {},
        upsertTextLayer: () => activeDoc.layers[0],
        createFrameFolder: () => ({
          folder: activeDoc.layers[0],
          childLayer: null,
          layerTreeDelta: { beforeLayers: [], afterLayers: [], beforeActiveLayerId: '', afterActiveLayerId: '' },
        }),
        divideFrameFolder: () => ({ divided: false }),
        updateLayerThumbnail: () => {},
        pushHistoryStep: () => {},
      });
      return null;
    }

    root = createRoot(hostEl as any);
    act(() => {
      root!.render(<ShapeCancelHarness />);
    });

    // Shape pointercancel aborts without calling nativeShapeCommit
    toolStoreActions.selectTool('shape');
    mockBridge.nativeShapeCommit.mockClear();
    mockBridge.nativeClearToolPreview.mockClear();
    const tgt = miniDoc.createElement('div');
    act(() => {
      shapeApi!.handleShapeFillPointerDown(
        { pointerId: 21, clientX: 50, clientY: 50, target: tgt, preventDefault: () => {} } as any,
        { x: 50, y: 50 }
      );
      shapeApi!.handleShapeFillPointerUp(
        { pointerId: 21, type: 'pointercancel', clientX: 150, clientY: 150, target: tgt } as any,
        { x: 150, y: 150 }
      );
    });
    expect(mockBridge.nativeShapeCommit).not.toHaveBeenCalled();
    expect(mockBridge.nativeClearToolPreview).toHaveBeenCalled();

    // #24.3: Stale in-flight !commit nativePickColor resolving AFTER loupe dismissal MUST NOT re-open loupe!
    const loupeEvents: Array<{ active: boolean; sampledColor: string }> = [];
    const onLoupe = (ev: Event) => {
      const d = (ev as CustomEvent).detail;
      loupeEvents.push({ active: Boolean(d.active), sampledColor: d.sampledColor });
    };
    miniWin.addEventListener(EYEDROPPER_LOUPE_EVENT, onLoupe);
    toolStoreActions.setPrimaryColor('#222222', true, 'color');

    act(() => {
      dispatchEyedropperLoupe({
        active: true,
        x: 100,
        y: 100,
        sampledColor: '#222222',
        currentColor: '#222222',
      });
      shapeApi!.handleSampleColor({ x: 100, y: 100 }, false, {
        clientX: 100,
        clientY: 100,
        immediate: true,
        currentColor: '#222222',
      });
      // Modifier eyedropper cancels BEFORE IPC resolves -> dispatches active: false
      dispatchEyedropperLoupe({
        active: false,
        x: 100,
        y: 100,
        sampledColor: '#222222',
        currentColor: '#222222',
      });
    });

    await act(async () => {
      resolveStalePick({ hex: '#ff00ff', r: 255, g: 0, b: 255, a: 255 });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(loupeEvents[loupeEvents.length - 1].active).toBe(false);
    expect(useToolStore.getState().primaryColor.toLowerCase()).toBe('#222222');
    miniWin.removeEventListener(EYEDROPPER_LOUPE_EVENT, onLoupe);
  });
});
