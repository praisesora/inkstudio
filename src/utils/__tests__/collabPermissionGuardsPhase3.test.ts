import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LayerItem } from '../../types/editor';

/**
 * The tool hooks are called directly (outside a React renderer): hooks become plain helpers so
 * each tool's entry point can be exercised and the native commands it would run observed.
 */
/** Values handed out by the next `useState` calls (in order) instead of their initial value. */
const stateSeeds = vi.hoisted(() => ({ queue: [] as unknown[] }));

vi.mock('react', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react')>();
  const overrides = {
    useCallback: <T>(fn: T) => fn,
    useEffect: () => {},
    useLayoutEffect: () => {},
    useRef: <T>(v: T) => ({ current: v }),
    useMemo: <T>(fn: () => T) => fn(),
    useState: <T>(v: T | (() => T)) => [
      stateSeeds.queue.length > 0
        ? stateSeeds.queue.shift()
        : typeof v === 'function'
          ? (v as () => T)()
          : v,
      () => {},
    ],
    useSyncExternalStore: <T>(_s: unknown, get: () => T) => get(),
    useDebugValue: () => {},
  };
  return { ...actual, ...overrides, default: { ...actual, ...overrides } };
});

/** Every native command the tools reached, in call order. */
const nativeCalls = vi.hoisted(() => ({ list: [] as string[] }));

vi.mock('../nativeEngineBridge', async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  const out: Record<string, unknown> = { ...actual };
  for (const [name, value] of Object.entries(actual)) {
    if (typeof value === 'function' && /^native[A-Z]/.test(name)) {
      out[name] = (..._args: unknown[]) => {
        nativeCalls.list.push(name);
        return Promise.resolve(null);
      };
    }
  }
  return out;
});

import { useDocumentStore, useToolStore } from '../../stores';
import { useShapeAndFillTools } from '../../hooks/drawing/useShapeAndFillTools';
import { useGradientTool } from '../../hooks/drawing/useGradientTool';
import { useSelectionTools } from '../../hooks/drawing/useSelectionTools';
import { useTonalAndFilterActions } from '../../hooks/useTonalAndFilterActions';
import { createCollabSessionEditChecker, registerCollabEditGuard } from '../collabEditGuard';
import type { CollabRole } from '../../types/multiplayer';

const DIMS = { width: 512, height: 512, dpi: 72 };

function layer(partial: Partial<LayerItem> & { id: string }): LayerItem {
  return {
    name: partial.id,
    type: 'raster',
    visible: true,
    opacity: 1,
    blendMode: 'normal',
    locked: false,
    parentId: null,
    ...partial,
  } as LayerItem;
}

const MINE = layer({ id: 'mine' });
const HELD = layer({ id: 'held', reservedByPeerId: 'other', reservedByPeerName: 'Other' });
const LAYERS = [MINE, HELD];

/** Params proxy: explicit values win, anything else is a no-op function (refs get `{current}`). */
function params<T>(explicit: Record<string, unknown>): T {
  return new Proxy(explicit, {
    get(target, key: string) {
      if (key in target) return target[key];
      if (typeof key === 'string' && key.endsWith('Ref')) return { current: null };
      return vi.fn();
    },
  }) as T;
}

function pointerEvent() {
  const target = { setPointerCapture: vi.fn() };
  return {
    e: {
      preventDefault: vi.fn(),
      stopPropagation: vi.fn(),
      pointerId: 1,
      button: 0,
      clientX: 10,
      clientY: 10,
      shiftKey: false,
      altKey: false,
      ctrlKey: false,
      metaKey: false,
      pressure: 0.5,
      target,
      currentTarget: target,
      nativeEvent: {},
    } as unknown as React.PointerEvent<HTMLElement>,
    target,
  };
}

const toasts: string[] = [];
let uninstallGuard: (() => void) | null = null;

/** Installs the real session checker for `role` on `peerId` 'me'. */
function session(role: CollabRole) {
  uninstallGuard?.();
  uninstallGuard = registerCollabEditGuard(
    createCollabSessionEditChecker(() => ({
      isSessionActive: true,
      peerId: 'me',
      role,
      layers: LAYERS,
    })),
    (m) => toasts.push(m)
  );
}

type Case = { role: CollabRole; layer: LayerItem; allowed: boolean; label: string };
const CASES: Case[] = [
  { role: 'viewer', layer: MINE, allowed: false, label: 'viewer' },
  { role: 'editor', layer: HELD, allowed: false, label: 'layer reserved by another peer' },
  { role: 'editor', layer: MINE, allowed: true, label: 'editor on own layer' },
];

beforeEach(() => {
  stateSeeds.queue = [];
  nativeCalls.list.length = 0;
  toasts.length = 0;
  useDocumentStore.setState({ activeDocumentId: 'doc-1' } as never);
});

afterEach(() => {
  uninstallGuard?.();
  uninstallGuard = null;
  vi.clearAllMocks();
});

function shapeAndFill(active: LayerItem, flush = vi.fn()) {
  return useShapeAndFillTools(
    params({
      dimensions: DIMS,
      colorMode: 'color',
      layers: LAYERS,
      activeLayer: active,
      activeLayerId: active.id,
      selectedLayerIds: [active.id],
      selection: null,
      flushPendingHistoryTasks: flush,
      isLayerEffectivelyVisible: () => true,
      getEffectiveOpacity: () => 1,
      showToast: (m: string) => toasts.push(`tool:${m}`),
    })
  );
}

describe.each(CASES)('tool entry points — $label', ({ role, layer: active, allowed }) => {
  beforeEach(() => session(role));

  const expectOutcome = (ranNative: boolean) => {
    if (allowed) {
      expect(ranNative).toBe(true);
      expect(toasts).toHaveLength(0);
    } else {
      expect(ranNative).toBe(false);
      expect(nativeCalls.list).toEqual([]);
      expect(toasts).toHaveLength(1);
      // The refusal comes from the collab guard, not from a tool precondition.
      expect(toasts[0].startsWith('tool:')).toBe(false);
    }
  };

  it('Fill', () => {
    useToolStore.setState((s) => ({
      tool: 'fill',
      fillSettings: { ...s.fillSettings, method: 'refer-all' as never },
    }));
    const { e } = pointerEvent();
    const tools = shapeAndFill(active);
    expect(tools.handleShapeFillPointerDown(e, { x: 20, y: 20 })).toBe(true);
    expectOutcome(nativeCalls.list.includes('nativeFloodFillDoc'));
  });

  it('Shape', () => {
    useToolStore.setState({ tool: 'shape' } as never);
    const { e, target } = pointerEvent();
    const tools = shapeAndFill(active);
    expect(tools.handleShapeFillPointerDown(e, { x: 20, y: 20 })).toBe(true);
    // A refused shape never starts its drag (and so never commits anything).
    expectOutcome(target.setPointerCapture.mock.calls.length > 0);
  });

  it('Liquify', () => {
    useToolStore.setState((s) => ({
      tool: 'liquify',
      liquifySettings: { ...s.liquifySettings, target: 'current' as never, multiLayer: false },
    }));
    const flush = vi.fn();
    const { e } = pointerEvent();
    const tools = shapeAndFill(active, flush);
    expect(tools.handleShapeFillPointerDown(e, { x: 20, y: 20 })).toBe(true);
    expectOutcome(flush.mock.calls.length > 0 || nativeCalls.list.includes('nativeLiquifyBegin'));
  });

  it('Gradient', () => {
    useToolStore.setState({ tool: 'gradient' } as never);
    const { e, target } = pointerEvent();
    const gradient = useGradientTool(
      params({
        dimensions: DIMS,
        activeLayer: active,
        activeLayerId: active.id,
        layers: LAYERS,
        selection: null,
        isLayerEffectivelyVisible: () => true,
        showToast: (m: string) => toasts.push(`tool:${m}`),
      })
    );
    expect(gradient.handleGradientPointerDown(e, { x: 20, y: 20 })).toBe(true);
    // A refused gradient never starts its drag (and so never previews or commits).
    expectOutcome(target.setPointerCapture.mock.calls.length > 0);
  });

  function selectionTools() {
    // The hook's own selection state (first useState): an active rectangular selection.
    stateSeeds.queue = [{ bounds: { x: 0, y: 0, width: 64, height: 64 } }];
    return useSelectionTools(
      params({
        dimensions: DIMS,
        layers: LAYERS,
        activeLayer: active,
        activeLayerId: active.id,
        selectedLayerIds: [active.id],
        selection: { bounds: { x: 0, y: 0, width: 64, height: 64 } },
        showToast: (m: string) => toasts.push(`tool:${m}`),
        flushPendingHistoryTasks: vi.fn(),
      })
    );
  }

  it('Selection Clear', () => {
    selectionTools().handleClearSelection();
    expectOutcome(nativeCalls.list.includes('nativeSelectionClearPixels'));
  });

  it('Transform', () => {
    selectionTools().handleStartTransform('affine');
    expectOutcome(nativeCalls.list.includes('nativeTransformBegin'));
  });

  it('Filters', () => {
    const tonal = useTonalAndFilterActions(
      params({
        hasOpenDocument: true,
        dimensions: DIMS,
        colorMode: 'color',
        layers: LAYERS,
        activeLayer: active,
        activeLayerId: active.id,
        selection: null,
        showToast: (m: string) => toasts.push(`tool:${m}`),
      })
    );
    tonal.handleApplyFilter('gaussian-blur' as never, { radius: 2 } as never);
    expectOutcome(nativeCalls.list.includes('nativeImageOpApply'));
  });
});
