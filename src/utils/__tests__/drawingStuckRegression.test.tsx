import React, { act } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { SparseTileGrid } from '../tileEngine';
import {
  useBrushStrokeSession,
  UseBrushStrokeSessionResult,
} from '../../hooks/drawing/useBrushStrokeSession';
import {
  createInitialStrokeSessionState,
  StrokeSessionHelpers,
  StrokeSessionState,
  UseBrushStrokeSessionParams,
} from '../../hooks/drawing/brushStrokeSession/types';
import { runPointerDown } from '../../hooks/drawing/brushStrokeSession/pointerDownHandler';
import { runPointerUp } from '../../hooks/drawing/brushStrokeSession/pointerUpHandler';
import {
  NATIVE_PEN_POINTER_ID,
  NativeTabletBridgeState,
  processNativeTabletBatch,
} from '../../hooks/drawing/brushStrokeSession/nativeTabletBridge';
import {
  clearNativePenContact,
  NativeTabletSample,
  recordNativeTabletBatchForSuppression,
  resetNativeTabletSuppressionState,
} from '../nativeTabletInput';
import { applySelectionCanvasClip } from '../../hooks/drawing/types';
import { GlobalShortcutListener } from '../../components/GlobalShortcutListener';
import { toolStoreActions, useToolStore, useUiStore } from '../../stores';
import type { BrushSettings, LayerItem } from '../../types/editor';

function getTestBrushSettings(overrides: Partial<BrushSettings> = {}): BrushSettings {
  return {
    ...useToolStore.getState().brushSettings,
    color: '#112233',
    size: 12,
    opacity: 1,
    hardness: 1,
    flow: 1,
    spacing: 0.1,
    ...overrides,
  };
}

class ShimNode extends EventTarget {
  nodeType = 1;
  nodeName = 'DIV';
  tagName = 'DIV';
  namespaceURI = 'http://www.w3.org/1999/xhtml';
  ownerDocument: any;
  parentNode: any = null;
  childNodes: any[] = [];
  style: Record<string, string> = {};
  width = 256;
  height = 256;
  private _ctx: any = null;

  constructor(tag = 'DIV', doc?: any) {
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

  insertBefore(c: any, ref: any) {
    c.parentNode = this;
    const i = this.childNodes.indexOf(ref);
    if (i >= 0) this.childNodes.splice(i, 0, c);
    else this.childNodes.push(c);
    return c;
  }

  getBoundingClientRect(): DOMRect {
    return {
      left: 0,
      top: 0,
      right: 256,
      bottom: 256,
      width: 256,
      height: 256,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    } as DOMRect;
  }

  setPointerCapture() {}
  releasePointerCapture() {}
  hasPointerCapture() {
    return false;
  }

  getContext() {
    if (!this._ctx) {
      this._ctx = createMockCtx(this);
    }
    return this._ctx;
  }
}

function createMockCtx(canvas: any) {
  return {
    canvas,
    globalAlpha: 1,
    globalCompositeOperation: 'source-over',
    fillStyle: '#000',
    strokeStyle: '#000',
    lineWidth: 1,
    lineCap: 'round',
    lineJoin: 'round',
    imageSmoothingEnabled: true,
    save: vi.fn(),
    restore: vi.fn(),
    resetTransform: vi.fn(),
    setTransform: vi.fn(),
    translate: vi.fn(),
    scale: vi.fn(),
    rotate: vi.fn(),
    clearRect: vi.fn(),
    fillRect: vi.fn(),
    beginPath: vi.fn(),
    closePath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    arc: vi.fn(),
    rect: vi.fn(),
    fill: vi.fn(),
    stroke: vi.fn(),
    clip: vi.fn(),
    drawImage: vi.fn(),
    putImageData: vi.fn(),
    createImageData: (w: number, h: number) => ({
      width: w,
      height: h,
      data: new Uint8ClampedArray(w * h * 4),
    }),
    getImageData: (_x: number, _y: number, w: number, h: number) => ({
      width: w,
      height: h,
      data: new Uint8ClampedArray(w * h * 4),
    }),
  };
}

function installDomShim() {
  const doc: any = new ShimNode('#document');
  doc.nodeType = 9;
  doc.hidden = false;
  doc.activeElement = null;
  doc.createElement = (tag: string) => new ShimNode(tag, doc);
  doc.createTextNode = (txt: string) => {
    const n: any = new ShimNode('#text', doc);
    n.nodeType = 3;
    n.nodeValue = txt;
    return n;
  };
  doc.documentElement = new ShimNode('HTML', doc);
  doc.body = new ShimNode('BODY', doc);
  doc.getElementById = () => null;

  let nextRafId = 1;
  const rafQueue = new Map<number, FrameRequestCallback>();

  const win: any = new EventTarget();
  win.document = doc;
  doc.defaultView = win;
  class HTMLIFrameElementShim extends ShimNode {}
  win.HTMLElement = ShimNode;
  win.HTMLIFrameElement = HTMLIFrameElementShim;
  win.Element = ShimNode;
  win.Node = ShimNode;
  win.devicePixelRatio = 1;
  win.navigator = { platform: 'Win32', userAgent: 'Windows' };
  win.getSelection = () => ({ toString: () => '' });
  win.requestAnimationFrame = (cb: FrameRequestCallback) => {
    const id = nextRafId++;
    rafQueue.set(id, cb);
    return id;
  };
  win.cancelAnimationFrame = (id: number) => {
    rafQueue.delete(id);
  };

  (globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;
  (globalThis as any).window = win;
  (globalThis as any).document = doc;
  (globalThis as any).HTMLElement = ShimNode;
  (globalThis as any).HTMLIFrameElement = HTMLIFrameElementShim;
  (globalThis as any).Element = ShimNode;
  (globalThis as any).Node = ShimNode;
  (globalThis as any).requestAnimationFrame = win.requestAnimationFrame;
  (globalThis as any).cancelAnimationFrame = win.cancelAnimationFrame;

  const flushRafs = () => {
    const pending = Array.from(rafQueue.entries());
    rafQueue.clear();
    for (const [, cb] of pending) {
      cb(performance.now());
    }
  };

  return { win, doc, rafQueue, flushRafs };
}

function makePointerEvent(
  overrides: Partial<{
    pointerId: number;
    pointerType: string;
    button: number;
    buttons: number;
    clientX: number;
    clientY: number;
    pressure: number;
    timeStamp: number;
    altKey: boolean;
    shiftKey: boolean;
    ctrlKey: boolean;
  }> = {}
): React.PointerEvent<HTMLElement> {
  const ev: any = {
    pointerId: 1,
    pointerType: 'mouse',
    button: 0,
    buttons: 1,
    clientX: 100,
    clientY: 100,
    pressure: 0.5,
    tiltX: 0,
    tiltY: 0,
    twist: 0,
    timeStamp: performance.now(),
    altKey: false,
    shiftKey: false,
    ctrlKey: false,
    metaKey: false,
    preventDefault: vi.fn(),
    stopPropagation: vi.fn(),
    ...overrides,
  };
  ev.nativeEvent = ev;
  return ev as React.PointerEvent<HTMLElement>;
}

function makeNativeSample(
  overrides: Partial<NativeTabletSample> = {}
): NativeTabletSample {
  return {
    clientX: 120,
    clientY: 120,
    pressure: 0.6,
    tiltX: 0,
    tiltY: 0,
    twist: 0,
    timestamp: 1000,
    buttons: 1,
    phase: 1,
    backend: 2,
    ...overrides,
  };
}

describe('Drawing stuck-state regression fixes (Ctrl+Z symptom)', () => {
  let shim: ReturnType<typeof installDomShim>;
  let root: Root | null = null;
  let container: any;

  beforeEach(() => {
    shim = installDomShim();
    container = shim.doc.createElement('div');
    shim.doc.body.appendChild(container);
    useToolStore.reset();
    useUiStore.reset();
    resetNativeTabletSuppressionState(false);
  });

  afterEach(async () => {
    if (root) {
      await act(async () => {
        root!.unmount();
      });
      root = null;
    }
    resetNativeTabletSuppressionState(false);
  });

  it('aborts stroke & nulls drawRafId cleanly when disabled toggles mid-stroke (e.g. Space pan)', async () => {
    const viewportEl = shim.doc.createElement('div');
    const draftCanvas = shim.doc.createElement('canvas');
    const grid = new SparseTileGrid();
    const isDrawingRef = { current: false };
    const layer: LayerItem = {
      id: 'layer-1',
      name: 'Layer 1',
      type: 'raster',
      visible: true,
      locked: false,
      opacity: 1,
      blendMode: 'normal',
      alphaLocked: false,
      parentId: null,
    };

    let session!: UseBrushStrokeSessionResult;
    const pushHistoryStep = vi.fn();

    function Harness({ disabled }: { disabled: boolean }) {
      const viewportRef = React.useRef<HTMLDivElement | null>(viewportEl);
      const interactionRef = React.useRef<HTMLDivElement | null>(viewportEl);
      const draftRef = React.useRef<HTMLCanvasElement | null>(draftCanvas);
      const activeTileGridRef = React.useRef(grid);
      const layersRef = React.useRef<LayerItem[] | undefined>([layer]);
      const brushSettings: BrushSettings = getTestBrushSettings({ size: 12 });

      session = useBrushStrokeSession({
        disabled,
        activeSessionId: 'doc-1',
        viewportRef,
        interactionRef,
        isDrawingRef,
        lastStrokeEndRef: React.useRef(null),
        panRef: React.useRef({ x: 0, y: 0 }),
        zoomRef: React.useRef(1),
        rotationRef: React.useRef(0),
        flipXRef: React.useRef(false),
        flipYRef: React.useRef(false),
        toolOverrideRef: React.useRef('brush'),
        brushSettingsOverrideRef: React.useRef(brushSettings),
        colorModeRef: React.useRef('color'),
        activeLayerIdRef: React.useRef('layer-1'),
        activeLayerLockedRef: React.useRef(false),
        activeLayerVisibleRef: React.useRef(true),
        dimensionsRef: React.useRef({ width: 256, height: 256, dpi: 300 }),
        selectionRef: React.useRef(null),
        isMaskModeRef: React.useRef(false),
        layersRef,
        effectiveDraftCanvasRef: draftRef,
        activeTileGridRef,
        rulerRef: React.useRef(null),
        straightRulerRef: React.useRef(null),
        onActiveConstraintAxisChangeRef: React.useRef(undefined),
        onQuickShapePreviewChangeRef: React.useRef(undefined),
        onUpdateLayerThumbnail: vi.fn(),
        onUpdateMaskThumbnailRef: React.useRef(undefined),
        onCollabStrokeStartRef: React.useRef(undefined),
        onCollabStrokeChunkRef: React.useRef(undefined),
        onCollabStrokeFinishRef: React.useRef(undefined),
        onCollabCursorMoveRef: React.useRef(undefined),
        getActiveMaskCanvas: () => null,
        pushHistoryStep,
        flushPendingHistoryTasks: vi.fn(),
        enqueueHistoryTask: (fn) => fn(),
      });
      return null;
    }

    await act(async () => {
      root = createRoot(container);
      root.render(<Harness disabled={false} />);
    });

    // 1. Start a stroke and move pointer so drawRafId is actively pending (before flushing)
    act(() => {
      session.handlePointerDown(makePointerEvent({ pointerId: 7, clientX: 80, clientY: 80 }));
      session.handlePointerMove(makePointerEvent({ pointerId: 7, clientX: 110, clientY: 100 }));
    });
    expect(isDrawingRef.current).toBe(true);
    const pendingBeforeDisable = shim.rafQueue.size;
    expect(pendingBeforeDisable).toBeGreaterThan(0);

    // 2. Toggle disabled=true mid-stroke (simulating tapping Space / pan / rotate)
    await act(async () => {
      root!.render(<Harness disabled={true} />);
    });

    // Stroke MUST be cleanly aborted and its drawRafId cancelled & nulled
    expect(isDrawingRef.current).toBe(false);
    expect(shim.rafQueue.size).toBeLessThan(pendingBeforeDisable);

    // 3. Re-enable drawing and start a brand-new stroke WITHOUT pressing Ctrl+Z
    await act(async () => {
      root!.render(<Harness disabled={false} />);
    });

    shim.flushRafs();
    act(() => {
      session.handlePointerDown(makePointerEvent({ pointerId: 8, clientX: 90, clientY: 90 }));
    });
    expect(isDrawingRef.current).toBe(true);
    const rafsBeforeMove = shim.rafQueue.size;

    act(() => {
      session.handlePointerMove(makePointerEvent({ pointerId: 8, clientX: 140, clientY: 120 }));
    });
    // Live draw rAF MUST be scheduled (previously permanently blocked by non-null orphaned drawRafId!)
    expect(shim.rafQueue.size).toBeGreaterThan(rafsBeforeMove);

    act(() => {
      shim.flushRafs();
      session.handlePointerUp(makePointerEvent({ pointerId: 8, clientX: 140, clientY: 120 }));
    });
    expect(isDrawingRef.current).toBe(false);
    expect(pushHistoryStep).toHaveBeenCalledTimes(1);
  });

  it('DOM pointerdown recovers from stale native pen lockout, while still protecting live native pen contact', () => {
    const state: StrokeSessionState = createInitialStrokeSessionState();
    const abortSpy = vi.fn(() => {
      params.isDrawingRef.current = false;
      state.activePointerId = null;
    });
    const viewportEl = shim.doc.createElement('div');
    const draftCanvas = shim.doc.createElement('canvas');
    const grid = new SparseTileGrid();

    const params: UseBrushStrokeSessionParams = {
      disabled: false,
      activeSessionId: 'doc-1',
      viewportRef: { current: viewportEl },
      interactionRef: { current: viewportEl },
      isDrawingRef: { current: true },
      lastStrokeEndRef: { current: null },
      panRef: { current: { x: 0, y: 0 } },
      zoomRef: { current: 1 },
      rotationRef: { current: 0 },
      flipXRef: { current: false },
      flipYRef: { current: false },
      toolOverrideRef: { current: 'brush' },
      brushSettingsOverrideRef: { current: getTestBrushSettings() },
      colorModeRef: { current: 'color' },
      activeLayerIdRef: { current: 'layer-1' },
      activeLayerLockedRef: { current: false },
      activeLayerVisibleRef: { current: true },
      dimensionsRef: { current: { width: 256, height: 256, dpi: 300 } },
      selectionRef: { current: null },
      isMaskModeRef: { current: false },
      layersRef: {
        current: [
          {
            id: 'layer-1',
            name: 'Layer 1',
            type: 'raster',
            visible: true,
            locked: false,
            opacity: 1,
            blendMode: 'normal',
            alphaLocked: false,
            parentId: null,
          },
        ],
      },
      effectiveDraftCanvasRef: { current: draftCanvas },
      activeTileGridRef: { current: grid },
      rulerRef: { current: null },
      straightRulerRef: { current: null },
      onActiveConstraintAxisChangeRef: { current: undefined },
      onQuickShapePreviewChangeRef: { current: undefined },
      onUpdateLayerThumbnail: vi.fn(),
      onUpdateMaskThumbnailRef: { current: undefined },
      onCollabStrokeStartRef: { current: undefined },
      onCollabStrokeChunkRef: { current: undefined },
      onCollabStrokeFinishRef: { current: undefined },
      onCollabCursorMoveRef: { current: undefined },
      getActiveMaskCanvas: () => null,
      pushHistoryStep: vi.fn(),
      flushPendingHistoryTasks: vi.fn(),
      enqueueHistoryTask: (fn) => fn(),
    };

    const helpers: StrokeSessionHelpers = {
      getTool: () => 'brush',
      getBrushSettings: () => getTestBrushSettings(),
      getPredictedCanvas: () => null,
      clearPredictedCanvas: vi.fn(),
      emitConstraintAxisChange: vi.fn(),
      markTouchedTiles: vi.fn(),
      getViewportRect: () => viewportEl.getBoundingClientRect(),
      dispatchPointerStat: vi.fn(),
      abortActiveStroke: abortSpy,
      getCanvasPoint: () => ({ x: 100, y: 100, pressure: 0.5, width: 12, timestamp: performance.now() }),
      resolveEffectiveOpacitySensor: () => undefined,
      resolveLiveAntiAlias: () => undefined,
      buildTouchedTileSpans: () => [],
      buildLiveBrushOptions: () => ({} as any),
      resolveStrokeColor: () => '#000000',
      emitLiveSegment: vi.fn(),
      renderPredictedStroke: vi.fn(),
      flushPendingPoints: vi.fn(),
    };

    // (a) Active live native pen contact MUST NOT be aborted by synthesized mouse pointerdown
    state.activePointerId = NATIVE_PEN_POINTER_ID;
    params.isDrawingRef.current = true;
    resetNativeTabletSuppressionState(true);
    recordNativeTabletBatchForSuppression([makeNativeSample({ phase: 1 })], performance.now());

    runPointerDown(state, params, helpers, makePointerEvent({ pointerId: 1, pointerType: 'mouse' }));
    expect(abortSpy).not.toHaveBeenCalled();
    expect(state.activePointerId).toBe(NATIVE_PEN_POINTER_ID);

    // (b) Once native pen is no longer in contact (e.g. missed pen-up / focus loss / hover),
    //     a mouse pointerdown MUST recover instead of staying permanently locked out!
    clearNativePenContact();
    runPointerDown(state, params, helpers, makePointerEvent({ pointerId: 1, pointerType: 'mouse' }));
    expect(abortSpy).toHaveBeenCalledTimes(1);
    expect(state.activePointerId).toBe(1);
    expect(params.isDrawingRef.current).toBe(true);
  });

  it('runPointerUp always resets isDrawingRef and activePointerId even if commit throws', () => {
    const state = createInitialStrokeSessionState();
    state.activePointerId = 5;
    state.drawRafId = 99;
    const isDrawingRef = { current: true };
    const draftCanvas = shim.doc.createElement('canvas');
    const grid = new SparseTileGrid();

    const params: any = {
      isDrawingRef,
      interactionRef: { current: null },
      effectiveDraftCanvasRef: { current: draftCanvas },
      activeTileGridRef: { current: grid },
      dimensionsRef: { current: { width: 256, height: 256, dpi: 300 } },
      activeLayerIdRef: { current: 'layer-1' },
      colorModeRef: { current: 'color' },
      layersRef: { current: [] },
      isMaskModeRef: { current: false },
      getActiveMaskCanvas: () => null,
      onQuickShapePreviewChangeRef: { current: undefined },
      onUpdateLayerThumbnail: vi.fn(),
      onUpdateMaskThumbnailRef: { current: undefined },
      onCollabStrokeFinishRef: { current: undefined },
    };

    const helpers: any = {
      clearPredictedCanvas: vi.fn(),
      flushPendingPoints: vi.fn(() => {
        throw new Error('simulated commit failure');
      }),
      emitConstraintAxisChange: vi.fn(),
    };

    const errSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      expect(() =>
        runPointerUp(state, params, helpers, makePointerEvent({ pointerId: 5 }))
      ).not.toThrow();
    } finally {
      errSpy.mockRestore();
    }

    expect(isDrawingRef.current).toBe(false);
    expect(state.activePointerId).toBeNull();
    expect(state.drawRafId).toBeNull();
  });

  it('nativeTabletBridge self-heals rejected pointerdown, hover after dropped pen-up, and delayed new pen-down', () => {
    const bridge: NativeTabletBridgeState = {
      nativeStrokeActive: false,
      prevToolBeforeEraserFlip: null,
      contactBlockedUntilPenUp: false,
    };
    const modKeys = { shift: false, alt: false };

    let strokeAccepted = false;
    const onPointerDown = vi.fn();
    const onPointerMove = vi.fn();
    const onPointerUp = vi.fn();
    const onHover = vi.fn();

    const cb = {
      getTool: () => 'brush' as const,
      selectTool: vi.fn(),
      isDisabled: () => false,
      isStrokeActive: () => strokeAccepted,
      isPointOverCanvasViewport: () => true,
      onPointerDown: (e: any) => {
        onPointerDown(e);
        return strokeAccepted;
      },
      onPointerMove,
      onPointerUp: (e: any) => {
        strokeAccepted = false;
        onPointerUp(e);
      },
      onHover,
    };

    // 1. Rejected pointerdown (e.g. locked layer): nativeStrokeActive MUST revert to false
    processNativeTabletBatch([makeNativeSample({ phase: 1, timestamp: 100 })], bridge, modKeys, cb);
    expect(onPointerDown).toHaveBeenCalledTimes(1);
    expect(bridge.nativeStrokeActive).toBe(false);

    // 2. Accepted stroke whose phase=3 pen-up was dropped -> hover (phase=0, pressure=0, buttons=0) ends it!
    strokeAccepted = true;
    processNativeTabletBatch([makeNativeSample({ phase: 1, timestamp: 200 })], bridge, modKeys, cb);
    expect(bridge.nativeStrokeActive).toBe(true);

    processNativeTabletBatch(
      [makeNativeSample({ phase: 0, buttons: 0, pressure: 0, timestamp: 240 })],
      bridge,
      modKeys,
      cb
    );
    expect(onPointerUp).toHaveBeenCalledTimes(1);
    expect(bridge.nativeStrokeActive).toBe(false);
    expect(onHover).toHaveBeenCalledTimes(1);

    // 3. Duplicate immediate phase=1 within 60ms continues as move (child-HWND dedup),
    //    whereas a delayed phase=1 (>60ms after dropped pen-up) ends the old stroke and starts fresh!
    strokeAccepted = true;
    processNativeTabletBatch([makeNativeSample({ phase: 1, timestamp: 300 })], bridge, modKeys, cb);
    processNativeTabletBatch([makeNativeSample({ phase: 1, timestamp: 305 })], bridge, modKeys, cb);
    expect(onPointerMove).toHaveBeenCalledTimes(1);
    expect(onPointerUp).toHaveBeenCalledTimes(1);

    // Delayed genuine new pen-down (300ms later after missed pen-up)
    const downCountBefore = onPointerDown.mock.calls.length;
    onPointerDown.mockImplementationOnce(() => {
      strokeAccepted = true;
    });
    processNativeTabletBatch([makeNativeSample({ phase: 1, timestamp: 600 })], bridge, modKeys, cb);
    expect(onPointerUp).toHaveBeenCalledTimes(2);
    expect(onPointerDown.mock.calls.length).toBe(downCountBefore + 1);
    expect(bridge.nativeStrokeActive).toBe(true);
  });

  it('GlobalShortcutListener self-heals a stuck Alt eyedropper hold on pointerdown when Alt is no longer pressed', async () => {
    toolStoreActions.selectTool('brush');
    expect(useToolStore.getState().tool).toBe('brush');

    const noop = vi.fn();
    await act(async () => {
      root = createRoot(container);
      root.render(
        <GlobalShortcutListener
          hasOpenDocument={true}
          dimensions={{ width: 256, height: 256, dpi: 300 }}
          layers={[]}
          activeLayer={undefined}
          activeLayerId="layer-1"
          selection={null}
          transformSession={null}
          textSession={null}
          activeAnimationTimeline={null}
          isSpaceDown={false}
          isHostModalOpen={false}
          isDrawingRef={{ current: false }}
          isSelectionPenDrawingRef={{ current: false }}
          isPipetteSamplingRef={{ current: false }}
          handleUndo={noop}
          redo={noop}
          handleAddLayer={noop}
          handleTriggerOpenFile={noop}
          handleSave={noop}
          handleSaveAs={noop}
          duplicateLayer={noop}
          handleCutSelection={noop}
          handleCopySelection={noop}
          handleCopySelectedLayer={noop}
          handlePasteSelectedLayer={noop}
          handleMoveSelectionToNewLayer={noop}
          handleCopySelectionToNewLayer={noop}
          handleGroupSelectedLayers={noop}
          handleStartTransform={noop}
          handleSelectAll={noop}
          handleDeselect={noop}
          handleInvertSelection={noop}
          handleApplyReverseGradient={noop}
          handleOpenTonalModal={noop}
          handleUpdateAnimationTimeline={noop}
          handleAddAnimationCel={noop}
          toggleFlipHorizontal={noop}
          toggleFlipVertical={noop}
          handleClearSelection={noop}
          handleDeleteSelectedLayer={noop}
          handleCancelTransform={noop}
          handleCancelText={noop}
          handleApplyTransform={noop}
          handleProcessFile={noop}
          showToast={noop}
        />
      );
    });

    // Press bare Alt -> temporarily switches to pipette
    act(() => {
      const altDown = Object.assign(new Event('keydown', { cancelable: true }), {
        key: 'Alt',
        code: 'AltLeft',
        altKey: true,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        repeat: false,
      });
      shim.win.dispatchEvent(altDown);
    });
    expect(useToolStore.getState().tool).toBe('pipette');

    // Simulate Windows/WebView2 swallowing Alt keyup: user clicks canvas with altKey=false
    act(() => {
      const clickWithoutAlt = Object.assign(new Event('pointerdown', { cancelable: true }), {
        altKey: false,
        ctrlKey: false,
        shiftKey: false,
        metaKey: false,
      });
      shim.win.dispatchEvent(clickWithoutAlt);
    });

    // Tool MUST immediately revert back to 'brush' without needing Ctrl+Z!
    expect(useToolStore.getState().tool).toBe('brush');
  });

  it('applySelectionCanvasClip ignores degenerate 0x0 rect selection so strokes are never silently clipped out', () => {
    const ctx = createMockCtx({});
    applySelectionCanvasClip(ctx as any, {
      type: 'rect',
      bounds: { x: 10, y: 10, width: 0, height: 0 },
    });
    expect(ctx.clip).not.toHaveBeenCalled();

    applySelectionCanvasClip(ctx as any, {
      type: 'rect',
      bounds: { x: 10, y: 10, width: 50, height: 40 },
    });
    expect(ctx.clip).toHaveBeenCalledTimes(1);
  });
});
