import { act, useRef } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  CAMERA_CHANGE_EVENT,
  isCanvasOffscreen,
  useCanvasNavigation,
} from '../../hooks/useCanvasNavigation';
import { CanvasViewportHud } from '../../components/canvasArea/CanvasViewportHud';
import { StatusBar } from '../../components/StatusBar';
import type { BrushSettings } from '../../types/editor';

const TEST_BRUSH_SETTINGS: BrushSettings = {
  size: 12,
  opacity: 1,
  flow: 1,
  hardness: 1,
  spacing: 0.1,
  color: '#000000',
  smoothing: false,
  stabilization: 10,
  usePressure: true,
  useTilt: false,
  minSizeFactor: 0.1,
  preset: 'g-pen',
};

class MiniElement {
  nodeType = 1;
  nodeName: string;
  tagName: string;
  ownerDocument: any = null;
  style: Record<string, string> = {};
  attrs = new Map<string, string>();
  children: Array<MiniElement | MiniText> = [];
  parentNode: MiniElement | null = null;
  listeners = new Map<string, Set<EventListener>>();
  rect = { left: 0, top: 0, right: 1000, bottom: 700, width: 1000, height: 700 };

  constructor(tag: string, ownerDoc?: any) {
    this.tagName = tag.toUpperCase();
    this.nodeName = this.tagName;
    this.ownerDocument = ownerDoc ?? null;
  }

  get clientWidth() {
    return this.rect.width;
  }

  get clientHeight() {
    return this.rect.height;
  }

  getBoundingClientRect() {
    return { ...this.rect, x: this.rect.left, y: this.rect.top, toJSON: () => this.rect };
  }

  setAttribute(name: string, value: string) {
    this.attrs.set(name, String(value));
  }

  getAttribute(name: string): string | null {
    return this.attrs.get(name) ?? null;
  }

  removeAttribute(name: string) {
    this.attrs.delete(name);
  }

  appendChild<T extends MiniElement | MiniText>(child: T): T {
    child.parentNode = this;
    this.children.push(child);
    return child;
  }

  insertBefore<T extends MiniElement | MiniText>(child: T, ref: any): T {
    child.parentNode = this;
    const idx = this.children.indexOf(ref);
    if (idx >= 0) this.children.splice(idx, 0, child);
    else this.children.push(child);
    return child;
  }

  removeChild<T extends MiniElement | MiniText>(child: T): T {
    this.children = this.children.filter((c) => c !== child);
    child.parentNode = null;
    return child;
  }

  get textContent(): string {
    return this.children.map((c) => c.textContent).join('');
  }

  set textContent(val: string) {
    this.children = [new MiniText(String(val), this.ownerDocument)];
  }

  addEventListener(type: string, cb: EventListener) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type)!.add(cb);
  }

  removeEventListener(type: string, cb: EventListener) {
    this.listeners.get(type)?.delete(cb);
  }

  dispatchEvent(ev: Event) {
    Object.defineProperty(ev, 'target', { value: this, configurable: true });
    let cur: MiniElement | null = this;
    while (cur) {
      Object.defineProperty(ev, 'currentTarget', { value: cur, configurable: true });
      const cbs = cur.listeners.get(ev.type);
      if (cbs) {
        for (const cb of [...cbs]) cb(ev);
      }
      if (!ev.bubbles) break;
      cur = cur.parentNode;
    }
    return !ev.defaultPrevented;
  }

  findByTestId(id: string): MiniElement | null {
    if (this.getAttribute('data-testid') === id) return this;
    for (const c of this.children) {
      if (c instanceof MiniElement) {
        const found = c.findByTestId(id);
        if (found) return found;
      }
    }
    return null;
  }
}

class MiniText {
  nodeType = 3;
  nodeValue: string;
  ownerDocument: any = null;
  parentNode: MiniElement | null = null;

  constructor(text: string, ownerDoc?: any) {
    this.nodeValue = text;
    this.ownerDocument = ownerDoc ?? null;
  }

  get textContent() {
    return this.nodeValue;
  }

  set textContent(v: string) {
    this.nodeValue = v;
  }
}

describe('Canvas Off-Screen Prevention, Recovery Pill & Coordinate Formatting Regressions', () => {
  let root: Root | null = null;
  let container: MiniElement;
  let winListeners: Map<string, Set<EventListener>>;
  let roCallbacks: Array<(entries: Array<{ contentRect: { width: number; height: number } }>) => void>;
  let rafQueue: FrameRequestCallback[];
  let savedGlobals: Record<string, any>;

  const flushRaf = () => {
    const q = rafQueue.splice(0);
    for (const cb of q) cb(performance.now());
  };

  beforeEach(() => {
    (globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;
    winListeners = new Map();
    roCallbacks = [];
    rafQueue = [];

    const body = new MiniElement('body');
    const docEl = new MiniElement('html');
    docEl.appendChild(body);
    container = new MiniElement('div');
    body.appendChild(container);

    const miniDoc: any = {
      nodeType: 9,
      body,
      documentElement: docEl,
      activeElement: body,
      defaultView: null,
      createElement: (tag: string) => new MiniElement(tag, miniDoc),
      createElementNS: (_ns: string, tag: string) => new MiniElement(tag, miniDoc),
      createTextNode: (text: string) => new MiniText(text, miniDoc),
      querySelector: () => null,
      querySelectorAll: () => [],
      addEventListener: () => {},
      removeEventListener: () => {},
    };
    body.ownerDocument = miniDoc;
    docEl.ownerDocument = miniDoc;
    container.ownerDocument = miniDoc;

    const miniWin: any = {
      document: miniDoc,
      innerWidth: 1200,
      innerHeight: 800,
      devicePixelRatio: 1,
      navigator: { userAgent: 'Windows', platform: 'Win32' },
      addEventListener: (type: string, cb: EventListener) => {
        if (!winListeners.has(type)) winListeners.set(type, new Set());
        winListeners.get(type)!.add(cb);
      },
      removeEventListener: (type: string, cb: EventListener) => {
        winListeners.get(type)?.delete(cb);
      },
      dispatchEvent: (ev: Event) => {
        const cbs = winListeners.get(ev.type);
        if (cbs) {
          for (const cb of [...cbs]) cb(ev);
        }
        return !ev.defaultPrevented;
      },
      requestAnimationFrame: (cb: FrameRequestCallback) => {
        rafQueue.push(cb);
        return rafQueue.length;
      },
      cancelAnimationFrame: () => {},
    };
    miniDoc.defaultView = miniWin;

    class MockResizeObserver {
      private cb: (entries: any[]) => void;
      constructor(cb: (entries: any[]) => void) {
        this.cb = cb;
        roCallbacks.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {
        roCallbacks = roCallbacks.filter((fn) => fn !== this.cb);
      }
    }

    savedGlobals = {
      window: (globalThis as any).window,
      document: (globalThis as any).document,
      ResizeObserver: (globalThis as any).ResizeObserver,
      requestAnimationFrame: (globalThis as any).requestAnimationFrame,
      cancelAnimationFrame: (globalThis as any).cancelAnimationFrame,
      Element: (globalThis as any).Element,
      HTMLElement: (globalThis as any).HTMLElement,
      HTMLIFrameElement: (globalThis as any).HTMLIFrameElement,
      Node: (globalThis as any).Node,
    };

    class MockIframe extends MiniElement {}
    miniWin.HTMLIFrameElement = MockIframe;
    miniWin.HTMLElement = MiniElement;
    miniWin.Element = MiniElement;
    miniWin.Node = MiniElement;
    (globalThis as any).window = miniWin;
    (globalThis as any).document = miniDoc;
    (globalThis as any).ResizeObserver = MockResizeObserver;
    (globalThis as any).requestAnimationFrame = miniWin.requestAnimationFrame;
    (globalThis as any).cancelAnimationFrame = miniWin.cancelAnimationFrame;
    (globalThis as any).Element = MiniElement;
    (globalThis as any).HTMLElement = MiniElement;
    (globalThis as any).HTMLIFrameElement = MockIframe;
    (globalThis as any).Node = MiniElement;
  });

  afterEach(() => {
    if (root) {
      act(() => {
        root!.unmount();
      });
      root = null;
    }
    for (const [k, v] of Object.entries(savedGlobals)) {
      if (v === undefined) delete (globalThis as any)[k];
      else (globalThis as any)[k] = v;
    }
  });

  it('prevents extreme pan drags and 0x0->1000x700 ResizeObserver layout transitions from pushing a 4K canvas off-screen', () => {
    let navApi: ReturnType<typeof useCanvasNavigation> | null = null;
    const dims = { width: 3840, height: 2160, dpi: 300 };

    function Host() {
      navApi = useCanvasNavigation({ dimensions: dims, activeDocumentId: 'doc-4k', appView: 'workspace' });
      return <div ref={navApi.viewportRef as any} />;
    }

    root = createRoot(container as unknown as HTMLElement);
    act(() => {
      root!.render(<Host />);
    });

    const vpEl = navApi!.viewportRef.current as unknown as MiniElement;
    // Simulate pre-layout 0x0 viewport when resetZoomAndCenter runs, then layout settles to 1000x700
    vpEl.rect = { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
    act(() => {
      navApi!.resetZoomAndCenter(dims, { silent: true });
    });

    vpEl.rect = { left: 0, top: 0, right: 1000, bottom: 700, width: 1000, height: 700 };
    act(() => {
      for (const cb of [...roCallbacks]) {
        cb([{ contentRect: { width: 1000, height: 700 } }]);
      }
      flushRaf();
    });

    expect(
      isCanvasOffscreen(navApi!.panRef.current, navApi!.zoomRef.current, navApi!.rotationRef.current, dims, 1000, 700)
    ).toBe(false);

    // Attempt to fling canvas 50,000px off-screen via startPan
    act(() => {
      navApi!.startPan({
        pointerId: 1,
        clientX: 500,
        clientY: 350,
        buttons: 1,
        preventDefault: () => {},
      } as unknown as PointerEvent);
      const moveEv = new Event('pointermove') as any;
      moveEv.pointerId = 1;
      moveEv.buttons = 1;
      moveEv.clientX = -50000;
      moveEv.clientY = -50000;
      window.dispatchEvent(moveEv);
      const upEv = new Event('pointerup') as any;
      upEv.pointerId = 1;
      upEv.buttons = 0;
      window.dispatchEvent(upEv);
      flushRaf();
    });

    expect(
      isCanvasOffscreen(navApi!.panRef.current, navApi!.zoomRef.current, navApi!.rotationRef.current, dims, 1000, 700)
    ).toBe(false);

    // Recover cleanly from NaN pan injection
    act(() => {
      navApi!.setPan({ x: Number.NaN, y: Number.POSITIVE_INFINITY });
    });
    expect(Number.isFinite(navApi!.panRef.current.x)).toBe(true);
    expect(Number.isFinite(navApi!.panRef.current.y)).toBe(true);
    expect(
      isCanvasOffscreen(navApi!.panRef.current, navApi!.zoomRef.current, navApi!.rotationRef.current, dims, 1000, 700)
    ).toBe(false);
  });

  it('shows the off-screen recovery pill when camera leaves viewport and recenters on Fit to Screen click', () => {
    const onResetZoom = vi.fn();
    const dims = { width: 3840, height: 2160, dpi: 300 };

    function Host() {
      const vpRef = useRef<HTMLDivElement | null>(null);
      const cursorRingRef = useRef<HTMLDivElement | null>(null);
      const pointerStatRef = useRef<HTMLDivElement | null>(null);
      return (
        <div ref={vpRef as any}>
          <CanvasViewportHud
            canvasProps={
              {
                viewportRef: vpRef,
                dimensions: dims,
                brushSettings: TEST_BRUSH_SETTINGS,
                onUpdateBrushSettings: () => {},
                zoom: 0.312,
                pan: { x: 500, y: 350 },
                rotation: 0,
                isSpaceDown: false,
                isShiftDown: false,
                isRotateModifier: false,
                isPanning: false,
                isRotating: false,
                onStartPan: () => {},
                onStartRotate: () => {},
                onResetZoom,
                isHovering: false,
                cursorPos: null,
                onPointerDown: () => {},
                onPointerMove: () => {},
                onPointerUp: () => {},
                onPointerEnter: () => {},
                onPointerLeave: () => {},
                layers: [],
                getEffectiveOpacity: () => 1,
                isLayerEffectivelyVisible: () => true,
                interactionRef: { current: null },
              } as any
            }
            cursorRingRef={cursorRingRef}
            pointerStatRef={pointerStatRef}
            livePan={{ x: 500, y: 350 }}
            liveZoom={0.312}
            liveRotation={0}
            liveFlipX={false}
            liveFlipY={false}
            cursorWidth={12}
            cursorHeight={12}
            totalAngleDeg={0}
            isCustomTip={false}
            isSquare={false}
            tipOutline={null}
            isResizingBrush={false}
            resizePreviewX={0}
            resizePreviewY={0}
            quickPalettePos={null}
            setQuickPalettePos={() => {}}
          />
        </div>
      );
    }

    root = createRoot(container as unknown as HTMLElement);
    act(() => {
      root!.render(<Host />);
    });

    // Centered: pill must stay hidden
    expect(container.findByTestId('canvas-offscreen-recovery-pill')).toBeNull();

    // Emit an off-screen camera event -> recovery pill appears
    act(() => {
      window.dispatchEvent(
        new CustomEvent(CAMERA_CHANGE_EVENT, {
          detail: { pan: { x: -9000, y: -9000 }, zoom: 0.312, rotation: 0, flipX: false, flipY: false },
        })
      );
    });

    const pill = container.findByTestId('canvas-offscreen-recovery-pill');
    expect(pill).not.toBeNull();
    expect(pill?.getAttribute('data-native-occluder')).toBe('true');

    const btn = container.findByTestId('canvas-offscreen-recenter-btn');
    expect(btn).not.toBeNull();
    const clickEv = new Event('click', { bubbles: true });
    act(() => {
      btn!.dispatchEvent(clickEv);
    });
    expect(onResetZoom).toHaveBeenCalledTimes(1);
  });

  it('rounds floating-point cursor coordinates in StatusBar cleanly instead of showing 15-digit floats', () => {
    root = createRoot(container as unknown as HTMLElement);
    act(() => {
      root!.render(
        <StatusBar
          tool="brush"
          brushSettings={TEST_BRUSH_SETTINGS}
          dimensions={{ width: 3840, height: 2160, dpi: 300 }}
          zoom={0.312}
          rotation={0}
          onResetRotation={() => {}}
          showCursorCoordinates
          showPressureInStatusBar
        />
      );
    });

    act(() => {
      window.dispatchEvent(
        new CustomEvent('canvas-pointer-stat', {
          detail: { x: 127.71923828125, y: -27.2415404077867, pressure: 0.8 },
        })
      );
      flushRaf();
    });

    const coords = container.findByTestId('status-module-cursor-coords');
    expect(coords?.textContent).toContain('128, -27px');
    expect(coords?.textContent).not.toContain('719238');

    // Non-finite coordinates fall back cleanly to — , —
    act(() => {
      window.dispatchEvent(
        new CustomEvent('canvas-pointer-stat', {
          detail: { x: Number.NaN, y: 10, pressure: 0 },
        })
      );
      flushRaf();
    });
    expect(coords?.textContent).toContain('— , —');
  });
});
