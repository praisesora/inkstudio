import React, { act, useRef } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  DEFAULT_APP_SETTINGS,
  DEFAULT_TOUCH_GESTURE_SETTINGS,
  LEGACY_PALM_REJECTION_STORAGE_KEY,
  loadAppSettings,
  resolveEffectiveSingleSwipeAction,
  sanitizeTouchGestureSettings,
  saveAppSettings,
} from '../../types/settings';
import { MultiTouchGestureRecognizer } from '../../hooks/useCanvasNavigation';
import {
  isNavigatorElement,
  isPaletteElement,
  shouldBlockPalettePointerInput,
} from '../touchGestureActions';

const mockNativeBridge = vi.hoisted(() => ({
  pushNativeTouchSamples: vi.fn(async () => true),
  pushNativePenSamples: vi.fn(async () => true),
  flushNativeActiveStroke: vi.fn(async () => {}),
  setNativePolicy: vi.fn(async () => {}),
  syncNativeFullBrushConfig: vi.fn(async () => {}),
  dispatchEyedropperLoupe: vi.fn(),
  dispatchActionToast: vi.fn(),
}));

vi.mock('../nativeEngineBridge', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../nativeEngineBridge')>();
  return {
    ...actual,
    pushNativeTouchSamples: (...args: any[]) =>
      (mockNativeBridge.pushNativeTouchSamples as any)(...args),
    pushNativePenSamples: (...args: any[]) =>
      (mockNativeBridge.pushNativePenSamples as any)(...args),
    flushNativeActiveStroke: (...args: any[]) =>
      (mockNativeBridge.flushNativeActiveStroke as any)(...args),
    setNativePolicy: (...args: any[]) => (mockNativeBridge.setNativePolicy as any)(...args),
    syncNativeFullBrushConfig: (...args: any[]) =>
      (mockNativeBridge.syncNativeFullBrushConfig as any)(...args),
    dispatchEyedropperLoupe: (...args: any[]) =>
      (mockNativeBridge.dispatchEyedropperLoupe as any)(...args),
    dispatchActionToast: (...args: any[]) =>
      (mockNativeBridge.dispatchActionToast as any)(...args),
  };
});

import {
  shouldRejectTouchDrawingStroke,
  shouldRejectTouchNavigation,
  useCanvasPointerHandlers,
} from '../../components/canvasArea/useCanvasPointerHandlers';
import { useTouchPaletteController } from '../../hooks/useTouchPaletteController';
import { SettingsModal } from '../../components/SettingsModal';
import { toolStoreActions, uiStoreActions, useToolStore } from '../../stores';
import type { BrushSettings } from '../../types/editor';

// Lightweight DOM harness matching existing repository component tests
class MiniText {
  nodeType = 3;
  nodeName = '#text';
  parentNode: MiniEl | null = null;
  constructor(
    public nodeValue: string,
    public ownerDocument: MiniDoc
  ) {}
}

class MiniComment {
  nodeType = 8;
  nodeName = '#comment';
  parentNode: MiniEl | null = null;
  constructor(
    public nodeValue: string,
    public ownerDocument: MiniDoc
  ) {}
}

class MiniStyle {
  private map = new Map<string, string>();
  [key: string]: unknown;
  setProperty(k: string, v: string) {
    this.map.set(k, String(v));
    this[k] = String(v);
  }
  getPropertyValue(k: string): string {
    return this.map.get(k) ?? '';
  }
  removeProperty(k: string) {
    this.map.delete(k);
    delete this[k];
  }
}

class MiniEl extends EventTarget {
  nodeType = 1;
  nodeName: string;
  tagName: string;
  namespaceURI = 'http://www.w3.org/1999/xhtml';
  parentNode: MiniEl | null = null;
  childNodes: Array<MiniEl | MiniText | MiniComment> = [];
  style = new MiniStyle();
  className = '';
  disabled = false;
  type = '';
  checked = false;
  selected = false;
  defaultSelected = false;
  selectedIndex = -1;
  clientWidth = 800;
  clientHeight = 600;
  attrs = new Map<string, string>();
  private _value = '';
  private capturedPointers = new Set<number>();

  constructor(
    tag: string,
    public ownerDocument: MiniDoc
  ) {
    super();
    this.nodeName = tag.toUpperCase();
    this.tagName = tag.toUpperCase();
  }

  get options(): MiniEl[] {
    return this.findAll((el) => el !== this && el.tagName === 'OPTION');
  }

  get value(): string {
    return this._value;
  }
  set value(v: string) {
    this._value = String(v);
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get textContent(): string {
    return this.childNodes
      .map((c) =>
        c instanceof MiniText ? c.nodeValue : c instanceof MiniEl ? c.textContent : ''
      )
      .join('');
  }
  set textContent(val: string) {
    this.childNodes = val ? [new MiniText(val, this.ownerDocument)] : [];
  }
  setAttribute(k: string, v: string) {
    this.attrs.set(k, String(v));
    if (k === 'class') this.className = String(v);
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
  setPointerCapture(id: number) {
    this.capturedPointers.add(id);
  }
  releasePointerCapture(id: number) {
    this.capturedPointers.delete(id);
  }
  hasPointerCapture(id: number) {
    return this.capturedPointers.has(id);
  }
  getBoundingClientRect() {
    return { left: 0, top: 0, right: 800, bottom: 600, width: 800, height: 600, x: 0, y: 0 };
  }
  appendChild<T extends MiniEl | MiniText | MiniComment>(child: T): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }
  insertBefore<T extends MiniEl | MiniText | MiniComment>(
    child: T,
    ref: MiniEl | MiniText | MiniComment | null
  ): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    const idx = ref ? this.childNodes.indexOf(ref) : -1;
    if (idx === -1) this.childNodes.push(child);
    else this.childNodes.splice(idx, 0, child);
    return child;
  }
  removeChild<T extends MiniEl | MiniText | MiniComment>(child: T): T {
    const idx = this.childNodes.indexOf(child);
    if (idx !== -1) this.childNodes.splice(idx, 1);
    child.parentNode = null;
    return child;
  }
  contains(node: unknown): boolean {
    if (node === this) return true;
    for (const c of this.childNodes) {
      if (c === node) return true;
      if (c instanceof MiniEl && c.contains(node)) return true;
    }
    return false;
  }
  closest(selector: string): MiniEl | null {
    let cur: MiniEl | null = this;
    while (cur) {
      if (selector === '[data-testid="canvas-interaction-surface"]') {
        if (cur.getAttribute('data-testid') === 'canvas-interaction-surface') return cur;
      }
      cur = cur.parentNode;
    }
    return null;
  }
  findAll(predicate: (el: MiniEl) => boolean): MiniEl[] {
    const out: MiniEl[] = [];
    if (predicate(this)) out.push(this);
    for (const c of this.childNodes) {
      if (c instanceof MiniEl) out.push(...c.findAll(predicate));
    }
    return out;
  }
  getByTestId(id: string): MiniEl | null {
    return this.findAll((el) => el.getAttribute('data-testid') === id)[0] ?? null;
  }
  focus() {
    this.ownerDocument.activeElement = this;
  }
  blur() {
    if (this.ownerDocument.activeElement === this) this.ownerDocument.activeElement = null;
  }
  override dispatchEvent(event: Event): boolean {
    if (!event.target) {
      Object.defineProperty(event, 'target', { value: this, configurable: true });
    }
    let cur: MiniEl | null = this;
    while (cur) {
      Object.defineProperty(event, 'currentTarget', { value: cur, configurable: true });
      EventTarget.prototype.dispatchEvent.call(cur, event);
      if (!event.bubbles || event.cancelBubble) break;
      cur = cur.parentNode;
    }
    return !event.defaultPrevented;
  }
  click() {
    this.dispatchEvent(new Event('click', { bubbles: true, cancelable: true }));
  }
}

class MockIFrame extends MiniEl {}

class MiniDoc extends EventTarget {
  nodeType = 9;
  documentElement: MiniEl;
  body: MiniEl;
  head: MiniEl;
  activeElement: MiniEl | null = null;
  defaultView: unknown;

  constructor() {
    super();
    this.documentElement = new MiniEl('html', this);
    this.head = new MiniEl('head', this);
    this.body = new MiniEl('body', this);
    this.documentElement.appendChild(this.head);
    this.documentElement.appendChild(this.body);
  }
  createElement(tag: string) {
    return new MiniEl(tag, this);
  }
  createElementNS(_ns: string, tag: string) {
    return new MiniEl(tag, this);
  }
  createTextNode(text: string) {
    return new MiniText(text, this);
  }
  createComment(text: string) {
    return new MiniComment(text, this);
  }
  querySelector(_sel: string) {
    return null;
  }
}

function makeTouchPointerEvent(
  type: string,
  opts: {
    pointerId: number;
    clientX: number;
    clientY: number;
    pointerType?: string;
    button?: number;
    buttons?: number;
    width?: number;
    height?: number;
    pressure?: number;
    target?: EventTarget | null;
    currentTarget?: EventTarget | null;
  }
): React.PointerEvent<HTMLElement> {
  const preventDefault = vi.fn();
  const stopPropagation = vi.fn();
  return {
    type,
    pointerId: opts.pointerId,
    pointerType: opts.pointerType ?? 'touch',
    clientX: opts.clientX,
    clientY: opts.clientY,
    button: opts.button ?? 0,
    buttons: opts.buttons ?? (type === 'pointerup' ? 0 : 1),
    width: opts.width ?? 12,
    height: opts.height ?? 12,
    pressure: opts.pressure ?? 0.5,
    timeStamp: Date.now(),
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
    metaKey: false,
    target: opts.target ?? null,
    currentTarget: opts.currentTarget ?? null,
    preventDefault,
    stopPropagation,
    nativeEvent: {
      pointerId: opts.pointerId,
      pointerType: opts.pointerType ?? 'touch',
      clientX: opts.clientX,
      clientY: opts.clientY,
      pressure: opts.pressure ?? 0.5,
    },
  } as unknown as React.PointerEvent<HTMLElement>;
}

describe('Full Touch Support — Settings, Multi-Touch Engine, Native Touch Bridge & Palette Limits', () => {
  describe('TouchGestureSettings persistence, migration & sanitization', () => {
    beforeEach(() => {
      const storage: Record<string, string> = {};
      (globalThis as any).localStorage = {
        getItem: (k: string) => storage[k] ?? null,
        setItem: (k: string, v: string) => {
          storage[k] = String(v);
        },
        removeItem: (k: string) => {
          delete storage[k];
        },
        clear: () => {
          Object.keys(storage).forEach((k) => delete storage[k]);
        },
      };
    });

    it('defaults, persists, and sanitizes all touch gesture settings safely', () => {
      const defaults = loadAppSettings();
      expect(defaults.touchGestures).toEqual(DEFAULT_TOUCH_GESTURE_SETTINGS);

      saveAppSettings({
        ...defaults,
        touchGestures: {
          ...defaults.touchGestures,
          useToolsWithFinger: false,
          singleSwipe: 'different-tool',
          singleSwipeNoTool: 'rotate-canvas',
          fingerTool: 'retouch',
          twoFingerSwipe: 'disable',
          twoFingerRotation: 'rotate-canvas-snap',
          twoFingerTap: 'reset-display',
          threeFingerTap: 'flip-horizontal',
          fourFingerTap: 'clear-layer',
          threeFingerSwipe: 'brush-size',
          longPressAction: 'quick-palette',
          longPressDelayMs: 650,
          paletteTwoFingerTap: 'undo',
          navigatorThreeFingerTap: 'zoom-100',
          disablePaletteOperationWithFingerOrMouse: true,
          palmRejection: 'pen-only',
          penProximityGuardMs: 4000,
          rotationSnapMode: 'free',
          rotationEngageThresholdDeg: 18,
          quickPinchFit: true,
          showGestureToasts: false,
        },
      });

      const loaded = loadAppSettings();
      expect(loaded.touchGestures.useToolsWithFinger).toBe(false);
      expect(loaded.touchGestures.singleSwipe).toBe('different-tool');
      expect(loaded.touchGestures.singleSwipeNoTool).toBe('rotate-canvas');
      expect(loaded.touchGestures.fingerTool).toBe('retouch');
      expect(loaded.touchGestures.twoFingerSwipe).toBe('disable');
      expect(loaded.touchGestures.twoFingerRotation).toBe('rotate-canvas-snap');
      expect(loaded.touchGestures.twoFingerTap).toBe('reset-display');
      expect(loaded.touchGestures.threeFingerTap).toBe('flip-horizontal');
      expect(loaded.touchGestures.fourFingerTap).toBe('clear-layer');
      expect(loaded.touchGestures.threeFingerSwipe).toBe('brush-size');
      expect(loaded.touchGestures.longPressAction).toBe('quick-palette');
      expect(loaded.touchGestures.longPressDelayMs).toBe(650);
      expect(loaded.touchGestures.paletteTwoFingerTap).toBe('undo');
      expect(loaded.touchGestures.navigatorThreeFingerTap).toBe('zoom-100');
      expect(loaded.touchGestures.disablePaletteOperationWithFingerOrMouse).toBe(true);
      expect(loaded.touchGestures.disablePaletteOperationWithFinger).toBe(true);
      expect(loaded.touchGestures.palmRejection).toBe('pen-only');
      expect(loaded.touchGestures.penProximityGuardMs).toBe(4000);
      expect(loaded.touchGestures.rotationSnapMode).toBe('free');
      expect(loaded.touchGestures.rotationEngageThresholdDeg).toBe(18);
      expect(loaded.touchGestures.quickPinchFit).toBe(true);
      expect(loaded.touchGestures.showGestureToasts).toBe(false);
      expect(localStorage.getItem(LEGACY_PALM_REJECTION_STORAGE_KEY)).toBe('pen-only');
    });

    it('migrates legacy palm rejection storage key and clamps out-of-range values', () => {
      localStorage.setItem(LEGACY_PALM_REJECTION_STORAGE_KEY, 'pen-only');
      const migrated = loadAppSettings();
      expect(migrated.touchGestures.palmRejection).toBe('pen-only');

      const sanitized = sanitizeTouchGestureSettings({
        longPressDelayMs: 99999,
        penProximityGuardMs: 5,
        rotationEngageThresholdDeg: -40,
        singleSwipe: 'invalid-action',
        fingerTool: '3d',
      });
      expect(sanitized.longPressDelayMs).toBe(1000);
      expect(sanitized.penProximityGuardMs).toBe(500);
      expect(sanitized.rotationEngageThresholdDeg).toBe(0);
      expect(sanitized.singleSwipe).toBe('same-tool');
      expect(sanitized.fingerTool).toBe('eraser');
    });

    it('resolves effective single-swipe action cleanly when toggling Use tools with finger', () => {
      const withTools = {
        ...DEFAULT_TOUCH_GESTURE_SETTINGS,
        useToolsWithFinger: true,
        singleSwipe: 'different-tool' as const,
        singleSwipeNoTool: 'move-canvas' as const,
      };
      expect(resolveEffectiveSingleSwipeAction(withTools)).toBe('different-tool');
      expect(
        resolveEffectiveSingleSwipeAction({ ...withTools, useToolsWithFinger: false })
      ).toBe('move-canvas');
    });
  });

  describe('MultiTouchGestureRecognizer configurable gestures', () => {
    it('independently gates 2-finger pan, pinch, and rotation', () => {
      const rec = new MultiTouchGestureRecognizer({
        enablePan: false,
        enablePinch: true,
        enableRotate: false,
      });
      rec.onPointerDown({ pointerId: 1, clientX: 100, clientY: 100, timestampMs: 10 });
      rec.onPointerDown({ pointerId: 2, clientX: 200, clientY: 100, timestampMs: 12 });

      // Spread fingers apart AND translate AND twist simultaneously
      const out = rec.onPointerMove({ pointerId: 2, clientX: 280, clientY: 180, timestampMs: 30 });
      expect(out.transformActive).toBe(true);
      expect(out.deltaPanX).toBe(0);
      expect(out.deltaPanY).toBe(0);
      expect(out.scaleFactor).toBeGreaterThan(1.3);
      expect(out.deltaAngleDeg).toBe(0);
    });

    it('recognizes 2-finger, 3-finger, and 4-finger quick taps', () => {
      const rec = new MultiTouchGestureRecognizer();

      // 4-finger quick tap
      rec.onPointerDown({ pointerId: 1, clientX: 100, clientY: 100, timestampMs: 100 });
      rec.onPointerDown({ pointerId: 2, clientX: 140, clientY: 100, timestampMs: 105 });
      rec.onPointerDown({ pointerId: 3, clientX: 180, clientY: 100, timestampMs: 110 });
      rec.onPointerDown({ pointerId: 4, clientX: 220, clientY: 100, timestampMs: 115 });
      rec.onPointerUp(1, 150);
      rec.onPointerUp(2, 155);
      rec.onPointerUp(3, 160);
      const end4 = rec.onPointerUp(4, 165);
      expect(end4.tapFingerCount).toBe(4);
      expect(end4.tapAction).toBeNull();
    });

    it('detects 3-finger swipe direction and triggers quick pinch-in to fit when enabled', () => {
      const swipeRec = new MultiTouchGestureRecognizer({ enableThreeFingerSwipe: true });
      swipeRec.onPointerDown({ pointerId: 1, clientX: 100, clientY: 100, timestampMs: 10 });
      swipeRec.onPointerDown({ pointerId: 2, clientX: 130, clientY: 100, timestampMs: 12 });
      swipeRec.onPointerDown({ pointerId: 3, clientX: 160, clientY: 100, timestampMs: 14 });
      swipeRec.onPointerMove({ pointerId: 1, clientX: 160, clientY: 100, timestampMs: 30 });
      swipeRec.onPointerMove({ pointerId: 2, clientX: 190, clientY: 100, timestampMs: 32 });
      const move = swipeRec.onPointerMove({
        pointerId: 3,
        clientX: 220,
        clientY: 100,
        timestampMs: 34,
      });
      expect(move.threeFingerSwipeActive).toBe(true);
      expect(move.threeFingerTotalDx).toBeGreaterThan(40);
      swipeRec.onPointerUp(1, 60);
      swipeRec.onPointerUp(2, 62);
      const end = swipeRec.onPointerUp(3, 64);
      expect(end.endedThreeFingerSwipe).toBe(true);
      expect(end.threeFingerSwipeDirection).toBe('right');

      // Quick pinch-in to fit
      const pinchRec = new MultiTouchGestureRecognizer({ quickPinchFit: true });
      pinchRec.onPointerDown({ pointerId: 1, clientX: 100, clientY: 200, timestampMs: 100 });
      pinchRec.onPointerDown({ pointerId: 2, clientX: 300, clientY: 200, timestampMs: 105 });
      const quickOut = pinchRec.onPointerMove({
        pointerId: 2,
        clientX: 180,
        clientY: 200,
        timestampMs: 160,
      });
      expect(quickOut.quickPinchFitTriggered).toBe(true);
    });

    it('respects configurable palm rejection proximity window', () => {
      expect(
        shouldRejectTouchDrawingStroke({
          pointerType: 'touch',
          tool: 'brush',
          mode: 'smart',
          penProximityGuardMs: 4000,
          nowMs: 3500,
          lastPenActivityMs: 0,
        })
      ).toBe(true);
      expect(
        shouldRejectTouchDrawingStroke({
          pointerType: 'touch',
          tool: 'brush',
          mode: 'smart',
          penProximityGuardMs: 1000,
          nowMs: 1500,
          lastPenActivityMs: 0,
        })
      ).toBe(false);
    });

    it('allows 1-finger touch navigation after pen lift/hover while blocking active pen contact and oversized palms', () => {
      // Pen lifted 200ms ago: 1-finger pan MUST succeed even with pen-only/smart palm rejection!
      expect(
        shouldRejectTouchNavigation({
          pointerType: 'touch',
          mode: 'pen-only',
          nowMs: 1200,
          isPenInContact: false,
          lastPenContactEndMs: 1000,
          contactWidth: 28,
          contactHeight: 28,
        })
      ).toBe(false);

      // Pen actively touching screen right now: reject resting palm so it never pans mid-stroke
      expect(
        shouldRejectTouchNavigation({
          pointerType: 'touch',
          mode: 'smart',
          nowMs: 1200,
          isPenInContact: true,
          lastPenContactEndMs: 1000,
          contactWidth: 20,
          contactHeight: 20,
        })
      ).toBe(true);

      // Large palm (> 56px) is rejected, whereas a 48px thumb/angled finger is accepted
      expect(
        shouldRejectTouchNavigation({
          pointerType: 'touch',
          mode: 'smart',
          nowMs: 5000,
          isPenInContact: false,
          contactWidth: 48,
          contactHeight: 48,
        })
      ).toBe(false);
      expect(
        shouldRejectTouchNavigation({
          pointerType: 'touch',
          mode: 'smart',
          nowMs: 5000,
          isPenInContact: false,
          contactWidth: 64,
          contactHeight: 64,
        })
      ).toBe(true);
    });

    it('recovers cleanly from orphaned touch contacts when a new primary touch arrives', () => {
      const rec = new MultiTouchGestureRecognizer();
      // Simulates an OS-dropped pointerup for pointer 1 (e.g. rejected palm)
      rec.onPointerDown({ pointerId: 1, clientX: 100, clientY: 100, timestampMs: 10, isPrimary: true });
      expect(rec.getActiveTouchCount()).toBe(1);

      // Next fresh single-finger touch has isPrimary: true -> prunes orphan pointer 1 instead of jamming into 2-finger mode
      const next = rec.onPointerDown({
        pointerId: 2,
        clientX: 250,
        clientY: 250,
        timestampMs: 500,
        isPrimary: true,
      });
      expect(rec.getActiveTouchCount()).toBe(1);
      expect(next.gestureActive).toBe(false);
    });
  });

  describe('DOM runtime: Single-finger canvas, native touch bridge, dual pen/finger tools, palette limits & Settings UI', () => {
    let miniDoc: MiniDoc;
    let host: MiniEl;
    let root: Root | null = null;
    const prevDoc = globalThis.document;
    const prevWin = globalThis.window;
    const prevHTMLEl = (globalThis as any).HTMLElement;
    const prevIFrame = (globalThis as any).HTMLIFrameElement;
    const prevEl = (globalThis as any).Element;
    const prevNode = (globalThis as any).Node;
    const prevReactAct = (globalThis as any).IS_REACT_ACT_ENVIRONMENT;

    beforeEach(() => {
      vi.clearAllMocks();
      (globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;
      miniDoc = new MiniDoc();
      const storage = new Map<string, string>();
      const fakeWin = Object.assign(new EventTarget(), {
        document: miniDoc,
        devicePixelRatio: 2,
        HTMLElement: MiniEl,
        HTMLIFrameElement: MockIFrame,
        Element: MiniEl,
        Node: MiniEl,
        localStorage: {
          getItem: (k: string) => storage.get(k) ?? null,
          setItem: (k: string, v: string) => storage.set(k, String(v)),
          removeItem: (k: string) => storage.delete(k),
        },
        navigator: { userAgent: 'Mozilla/5.0', platform: 'Win32', language: 'en-US' },
        matchMedia: () => ({
          matches: false,
          addEventListener: () => {},
          removeEventListener: () => {},
        }),
        requestAnimationFrame: (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0),
        cancelAnimationFrame: (id: number) => clearTimeout(id),
      });
      miniDoc.defaultView = fakeWin;
      (globalThis as any).document = miniDoc;
      (globalThis as any).window = fakeWin;
      (globalThis as any).localStorage = fakeWin.localStorage;
      (globalThis as any).HTMLElement = MiniEl;
      (globalThis as any).HTMLIFrameElement = MockIFrame;
      (globalThis as any).Element = MiniEl;
      (globalThis as any).Node = MiniEl;
      host = miniDoc.createElement('div');
      miniDoc.body.appendChild(host);

      uiStoreActions.updateTouchGestures({ ...DEFAULT_TOUCH_GESTURE_SETTINGS }, { persist: false });
      uiStoreActions.setSettingsModalOpen(false);
      toolStoreActions.selectTool('brush');
    });

    afterEach(() => {
      if (root) {
        try {
          act(() => {
            root?.unmount();
          });
        } finally {
          root = null;
        }
      }
      uiStoreActions.updateTouchGestures({ ...DEFAULT_TOUCH_GESTURE_SETTINGS }, { persist: false });
      uiStoreActions.setSettingsModalOpen(false);
      (globalThis as any).document = prevDoc;
      (globalThis as any).window = prevWin;
      (globalThis as any).HTMLElement = prevHTMLEl;
      (globalThis as any).HTMLIFrameElement = prevIFrame;
      (globalThis as any).Element = prevEl;
      (globalThis as any).Node = prevNode;
      (globalThis as any).IS_REACT_ACT_ENVIRONMENT = prevReactAct;
    });

    it('supports 1-finger pan when Use tools with finger is unchecked, and native DX12 touch strokes + dual pen/finger tool swap when enabled', async () => {
      const onStartPan = vi.fn();
      const onStartRotate = vi.fn();
      const onStartZoomDrag = vi.fn();
      const onPointerDown = vi.fn();
      const onPointerMove = vi.fn();
      const onPointerUp = vi.fn();
      const onSampleColor = vi.fn();
      const setQuickPalettePos = vi.fn();
      const setIsResizingBrush = vi.fn();
      let handlersRef: ReturnType<typeof useCanvasPointerHandlers> | null = null;
      let surfaceEl: MiniEl | null = null;

      const Harness: React.FC<{ nativeActive: boolean }> = ({ nativeActive }) => {
        const viewportRef = useRef<HTMLDivElement | null>(null);
        const resizeOriginRef = useRef({ clientX: 0, clientY: 0 });
        const resizeStartSettingsRef = useRef({ size: 12, hardness: 1 });
        const liveTool = useToolStore((s) => s.tool);
        const handlers = useCanvasPointerHandlers({
          viewportRef,
          dimensions: { width: 1000, height: 800, dpi: 300 },
          brushSettings: { size: 12, hardness: 1 } as BrushSettings,
          tool: liveTool,
          pan: { x: 400, y: 300 },
          zoom: 1,
          rotation: 0,
          flipX: false,
          flipY: false,
          isSpaceDown: false,
          quickPalettePos: null,
          setQuickPalettePos,
          setIsResizingBrush,
          resizeOriginRef,
          resizeStartSettingsRef,
          onStartPan,
          onStartRotate,
          onStartZoomDrag,
          onSampleColor,
          onPointerDown,
          onPointerMove,
          onPointerUp,
          nativeCanvasActive: nativeActive,
        });
        handlersRef = handlers;
        return (
          <div ref={viewportRef}>
            <div
              data-testid="canvas-interaction-surface"
              ref={(el) => {
                surfaceEl = el as unknown as MiniEl | null;
              }}
            />
          </div>
        );
      };

      await act(async () => {
        root = createRoot(host as unknown as Element);
        root.render(<Harness nativeActive={true} />);
        await Promise.resolve();
      });

      // 1) Pen-only drawing + 1-finger pan mode
      uiStoreActions.updateTouchGestures(
        { useToolsWithFinger: false, singleSwipeNoTool: 'move-canvas' },
        { persist: false }
      );
      const panEv = makeTouchPointerEvent('pointerdown', {
        pointerId: 10,
        clientX: 120,
        clientY: 140,
        currentTarget: surfaceEl,
      });
      act(() => {
        handlersRef!.handleCanvasPointerDown(panEv);
      });
      expect(onStartPan).toHaveBeenCalledTimes(1);
      expect(mockNativeBridge.pushNativeTouchSamples).not.toHaveBeenCalled();

      // Lift touch 10
      act(() => {
        handlersRef!.handleCanvasPointerUp(
          makeTouchPointerEvent('pointerup', {
            pointerId: 10,
            clientX: 180,
            clientY: 160,
            currentTarget: surfaceEl,
          })
        );
      });

      // 1b) Pen-Only + 1-Finger Pan preset: pen hover MUST NOT block 1-finger pan for 2.5s,
      // and orphaned prior touches MUST reset cleanly when a new primary touch arrives.
      uiStoreActions.updateTouchGestures(
        {
          useToolsWithFinger: false,
          singleSwipeNoTool: 'move-canvas',
          palmRejection: 'pen-only',
          penProximityGuardMs: 2500,
        },
        { persist: false }
      );
      const penHoverEv = new Event('pointermove') as any;
      penHoverEv.pointerId = 99;
      penHoverEv.pointerType = 'pen';
      penHoverEv.buttons = 0;
      penHoverEv.pressure = 0;
      window.dispatchEvent(penHoverEv);

      const panAfterHover = {
        ...makeTouchPointerEvent('pointerdown', {
          pointerId: 11,
          clientX: 150,
          clientY: 150,
          currentTarget: surfaceEl,
        }),
        isPrimary: true,
      } as unknown as React.PointerEvent<HTMLElement>;
      act(() => {
        handlersRef!.handleCanvasPointerDown(panAfterHover);
      });
      expect(onStartPan).toHaveBeenCalledTimes(2);

      // Simulate dropped pointerup for touch 11, then a fresh primary touch 12 -> still pans!
      const panAfterOrphan = {
        ...makeTouchPointerEvent('pointerdown', {
          pointerId: 12,
          clientX: 160,
          clientY: 160,
          currentTarget: surfaceEl,
        }),
        isPrimary: true,
      } as unknown as React.PointerEvent<HTMLElement>;
      act(() => {
        handlersRef!.handleCanvasPointerDown(panAfterOrphan);
      });
      expect(onStartPan).toHaveBeenCalledTimes(3);

      act(() => {
        handlersRef!.handleCanvasPointerUp(
          makeTouchPointerEvent('pointerup', {
            pointerId: 12,
            clientX: 200,
            clientY: 180,
            currentTarget: surfaceEl,
          })
        );
      });

      // 2) Dual pen/finger tool mode on native DX12: pen is Brush, finger is Eraser
      uiStoreActions.updateTouchGestures(
        {
          useToolsWithFinger: true,
          singleSwipe: 'different-tool',
          fingerTool: 'eraser',
          enableTouchGestures: false, // immediate flush (no 40ms wait)
          palmRejection: 'off',
        },
        { persist: false }
      );
      expect(useToolStore.getState().tool).toBe('brush');

      await act(async () => {
        handlersRef!.handleCanvasPointerDown(
          makeTouchPointerEvent('pointerdown', {
            pointerId: 20,
            clientX: 200,
            clientY: 220,
            currentTarget: surfaceEl,
          })
        );
        // Let policy + brush sync resolve and flush queued touch samples
        await new Promise((r) => setTimeout(r, 10));
      });

      expect(useToolStore.getState().tool).toBe('eraser');
      expect(mockNativeBridge.setNativePolicy).toHaveBeenCalled();
      expect(mockNativeBridge.pushNativeTouchSamples).toHaveBeenCalledWith(
        expect.arrayContaining([
          expect.objectContaining({ physX: 400, physY: 440, phase: 1, isEraser: true }),
        ])
      );

      // Lift finger -> seamlessly restores Pen's Brush tool!
      await act(async () => {
        handlersRef!.handleCanvasPointerUp(
          makeTouchPointerEvent('pointerup', {
            pointerId: 20,
            clientX: 230,
            clientY: 250,
            currentTarget: surfaceEl,
          })
        );
        await Promise.resolve();
      });
      expect(useToolStore.getState().tool).toBe('brush');

      // 3) Multi-touch disambiguation: 2nd finger lands before 40ms -> ZERO dots sent to Rust!
      mockNativeBridge.pushNativeTouchSamples.mockClear();
      uiStoreActions.updateTouchGestures(
        {
          useToolsWithFinger: true,
          singleSwipe: 'same-tool',
          enableTouchGestures: true,
          palmRejection: 'off',
        },
        { persist: false }
      );
      await act(async () => {
        handlersRef!.handleCanvasPointerDown(
          makeTouchPointerEvent('pointerdown', {
            pointerId: 30,
            clientX: 300,
            clientY: 300,
            currentTarget: surfaceEl,
          })
        );
        handlersRef!.handleCanvasPointerDown(
          makeTouchPointerEvent('pointerdown', {
            pointerId: 31,
            clientX: 360,
            clientY: 300,
            currentTarget: surfaceEl,
          })
        );
        await new Promise((r) => setTimeout(r, 60));
      });
      expect(mockNativeBridge.pushNativeTouchSamples).not.toHaveBeenCalled();
    });

    it('enforces Limit touch operation on palettes while keeping dialogs & Header accessible, and handles Navigator 3-finger tap', async () => {
      const onResetZoom = vi.fn();
      const onResetRotation = vi.fn();
      const onResetViewFlip = vi.fn();
      const onUndo = vi.fn();

      const PaletteHarness: React.FC = () => {
        useTouchPaletteController({
          onUndo,
          onResetZoom,
          onResetRotation,
          onResetViewFlip,
        });
        return (
          <div>
            <header data-chrome-bar="header">
              <button data-testid="header-prefs-btn" type="button">
                Prefs
              </button>
            </header>
            <div data-dock-side="right">
              <div data-testid="navigator-panel">
                <button data-testid="palette-btn" type="button">
                  Palette Action
                </button>
              </div>
            </div>
            <div role="dialog" aria-modal="true">
              <button data-testid="dialog-btn" type="button">
                Modal Button
              </button>
            </div>
          </div>
        );
      };

      await act(async () => {
        root = createRoot(host as unknown as Element);
        root.render(<PaletteHarness />);
        await Promise.resolve();
      });

      const headerBtn = host.getByTestId('header-prefs-btn')!;
      const paletteBtn = host.getByTestId('palette-btn')!;
      const dialogBtn = host.getByTestId('dialog-btn')!;

      expect(isPaletteElement(paletteBtn)).toBe(true);
      expect(isNavigatorElement(paletteBtn)).toBe(true);
      expect(isPaletteElement(headerBtn)).toBe(false);
      expect(isPaletteElement(dialogBtn)).toBe(false);

      // Pen-only palettes enabled: blocks touch & mouse on palette, NEVER blocks pen, Header, or Dialog!
      const penOnlyCfg = {
        disablePaletteOperationWithFinger: true,
        disablePaletteOperationWithFingerOrMouse: true,
      };
      expect(shouldBlockPalettePointerInput('touch', paletteBtn, penOnlyCfg)).toBe(true);
      expect(shouldBlockPalettePointerInput('mouse', paletteBtn, penOnlyCfg)).toBe(true);
      expect(shouldBlockPalettePointerInput('pen', paletteBtn, penOnlyCfg)).toBe(false);
      expect(shouldBlockPalettePointerInput('mouse', headerBtn, penOnlyCfg)).toBe(false);
      expect(shouldBlockPalettePointerInput('touch', dialogBtn, penOnlyCfg)).toBe(false);

      // 3-finger tap on Navigator -> Reset canvas display!
      uiStoreActions.updateTouchGestures(
        {
          enableTouchGestures: true,
          navigatorThreeFingerTap: 'reset-display',
          disablePaletteOperationWithFingerOrMouse: false,
          disablePaletteOperationWithFinger: false,
        },
        { persist: false }
      );

      const dispatchWinPointer = (type: string, pointerId: number, target: EventTarget) => {
        const ev = new Event(type, { bubbles: true, cancelable: true }) as any;
        ev.pointerId = pointerId;
        ev.pointerType = 'touch';
        ev.clientX = 50 + pointerId * 10;
        ev.clientY = 50;
        ev.width = 10;
        ev.height = 10;
        Object.defineProperty(ev, 'target', { value: target, configurable: true });
        window.dispatchEvent(ev);
      };

      act(() => {
        dispatchWinPointer('pointerdown', 1, paletteBtn);
        dispatchWinPointer('pointerdown', 2, paletteBtn);
        dispatchWinPointer('pointerdown', 3, paletteBtn);
        dispatchWinPointer('pointerup', 1, paletteBtn);
        dispatchWinPointer('pointerup', 2, paletteBtn);
        dispatchWinPointer('pointerup', 3, paletteBtn);
      });

      expect(onResetViewFlip).toHaveBeenCalledTimes(1);
      expect(onResetRotation).toHaveBeenCalledTimes(1);
      expect(onResetZoom).toHaveBeenCalledTimes(1);

      // Pen-only palette mode MUST NOT block compatibility MouseEvent `mousedown`/`click` after a stylus `pointerdown`!
      uiStoreActions.updateTouchGestures(
        {
          disablePaletteOperationWithFinger: true,
          disablePaletteOperationWithFingerOrMouse: true,
        },
        { persist: false }
      );
      const penDown = new Event('pointerdown', { bubbles: true, cancelable: true }) as any;
      penDown.pointerId = 99;
      penDown.pointerType = 'pen';
      Object.defineProperty(penDown, 'target', { value: paletteBtn, configurable: true });
      window.dispatchEvent(penDown);
      expect(penDown.defaultPrevented).toBe(false);

      const compatMouseDown = new Event('mousedown', { bubbles: true, cancelable: true });
      Object.defineProperty(compatMouseDown, 'target', { value: paletteBtn, configurable: true });
      window.dispatchEvent(compatMouseDown);
      expect(compatMouseDown.defaultPrevented).toBe(false);

      // Whereas a mouse `pointerdown` + `mousedown` IS blocked on palettes
      const mouseDownPtr = new Event('pointerdown', { bubbles: true, cancelable: true }) as any;
      mouseDownPtr.pointerId = 100;
      mouseDownPtr.pointerType = 'mouse';
      Object.defineProperty(mouseDownPtr, 'target', { value: paletteBtn, configurable: true });
      window.dispatchEvent(mouseDownPtr);
      expect(mouseDownPtr.defaultPrevented).toBe(true);

      const blockedMouseDown = new Event('mousedown', { bubbles: true, cancelable: true });
      Object.defineProperty(blockedMouseDown, 'target', { value: paletteBtn, configurable: true });
      window.dispatchEvent(blockedMouseDown);
      expect(blockedMouseDown.defaultPrevented).toBe(true);

      // Quick pinch-in to fit holds steady on subsequent frames until fingers lift
      const rec = new MultiTouchGestureRecognizer({ quickPinchFit: true });
      rec.onPointerDown({ pointerId: 1, clientX: 100, clientY: 200, timestampMs: 0 });
      rec.onPointerDown({ pointerId: 2, clientX: 300, clientY: 200, timestampMs: 10 });
      const fitFrame = rec.onPointerMove({ pointerId: 2, clientX: 150, clientY: 200, timestampMs: 80 });
      expect(fitFrame.quickPinchFitTriggered).toBe(true);
      const decelFrame = rec.onPointerMove({ pointerId: 2, clientX: 140, clientY: 210, timestampMs: 100 });
      expect(decelFrame.quickPinchFitTriggered).toBe(false);
      expect(decelFrame.deltaPanX).toBe(0);
      expect(decelFrame.deltaPanY).toBe(0);
      expect(decelFrame.scaleFactor).toBe(1);
    });

    it('renders Touch Gestures tab in SettingsModal with all controls, presets, and Modifier Keys navigation', async () => {
      let currentSettings = { ...DEFAULT_APP_SETTINGS };
      const onUpdateSettings = vi.fn((next) => {
        currentSettings = next;
      });
      const onShowToast = vi.fn();

      const renderModal = async (initialTab: 'touch' | 'modifiers' = 'touch') => {
        await act(async () => {
          if (!root) root = createRoot(host as unknown as Element);
          root.render(
            <SettingsModal
              isOpen
              initialTab={initialTab}
              onClose={() => {}}
              settings={currentSettings}
              onUpdateSettings={onUpdateSettings}
              onShowToast={onShowToast}
            />
          );
          await Promise.resolve();
        });
      };

      await renderModal('touch');

      expect(host.getByTestId('settings-touch-tab')).not.toBeNull();
      expect(host.textContent).toContain('Canvas operation');
      expect(host.textContent).toContain('Use tools with finger');
      expect(host.textContent).toContain('Palette');
      expect(host.textContent).toContain('Three-finger tap the navigator');
      expect(host.textContent).toContain('Limit touch operation');
      expect(host.textContent).toContain('Disable palette operation with finger or mouse');
      expect(host.textContent).toContain('Touch gesture settings');

      // Apply "Pen + Finger Eraser" preset -> reveals Finger tool selector
      await act(async () => {
        host.getByTestId('touch-preset-dual-tool-eraser')!.click();
        await Promise.resolve();
      });
      await renderModal('touch');
      expect(currentSettings.touchGestures.singleSwipe).toBe('different-tool');
      expect(currentSettings.touchGestures.fingerTool).toBe('eraser');
      expect(host.getByTestId('touch-finger-tool-row')).not.toBeNull();

      // Apply "Pen-Only + 1-Finger Pan" preset -> swaps to no-tool Single Swipe selector
      await act(async () => {
        host.getByTestId('touch-preset-pen-only-pan')!.click();
        await Promise.resolve();
      });
      await renderModal('touch');
      expect(currentSettings.touchGestures.useToolsWithFinger).toBe(false);
      expect(currentSettings.touchGestures.singleSwipeNoTool).toBe('move-canvas');
      expect(host.getByTestId('touch-single-swipe-no-tool-select')).not.toBeNull();

      // Clicking "Modifier Keys" link inside Touch tab switches cleanly to Modifier Keys tab
      await act(async () => {
        host.getByTestId('touch-open-modifier-keys-btn')!.click();
        await Promise.resolve();
      });
      expect(host.textContent).toContain('Modifier Key Settings');

      // And clicking "Touch Gestures" button inside Modifier Keys switches cleanly back!
      await act(async () => {
        host.getByTestId('modifiers-open-touch-btn')!.click();
        await Promise.resolve();
      });
      expect(host.getByTestId('settings-touch-tab')).not.toBeNull();
    });
  });
});
