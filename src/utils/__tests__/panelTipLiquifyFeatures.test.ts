import { describe, expect, it } from 'vitest';
import { LayerItem, resolveLiquifyTarget } from '../../types/editor';
import { resolveLiquifyTargetLayers } from '../../hooks/layerManager/layerTreeOps';
import {
  detachPanelToFloatingInLayout,
  findFloatingPanelLocation,
  findPanelLocation,
  getPresetLayout,
  isFloatingPanelShown,
  removePanelFromLayout,
  sanitizeLayout,
  setFloatingShowInFocusModeInLayout,
} from '../workspacePresets';
import {
  captureDockPanelSlot,
  isDockPanelOnScreen,
  resolveDockedRestoreTarget,
} from '../dockPanelToggle';
import {
  DEFAULT_COMMANDS,
  DOCK_PANEL_SHORTCUT_COMMANDS,
  getDockPanelCommandId,
  parseDockPanelCommandId,
} from '../shortcutManager';
import { ALL_DOCK_PANEL_IDS } from '../../types/workspace';
import { fitInkMaskToTip, findInkMaskBounds, rgbaToInkMask } from '../brushTipLibrary';
import {
  finishCanvasTipCapture,
  getCanvasTipCaptureSessionId,
  isCanvasTipCaptureActive,
  startCanvasTipCapture,
  viewportBoxToDocumentRect,
} from '../canvasTipCapture';
import { getCanvasToViewportMatrix } from '../canvasUtils';

const mk = (id: string, extra: Partial<LayerItem> = {}): LayerItem =>
  ({
    id,
    name: id,
    type: 'raster',
    visible: true,
    opacity: 1,
    blendMode: 'normal',
    locked: false,
    parentId: null,
    thumbnailUrl: '',
    ...extra,
  }) as LayerItem;

const visible = (l: LayerItem) => l.visible;

describe('Liquify target layers', () => {
  const layers = [
    mk('A'),
    mk('F', { type: 'folder' }),
    mk('F1', { parentId: 'F' }),
    mk('F2', { parentId: 'F', locked: true }),
    mk('H', { visible: false }),
    mk('T', { type: 'text' }),
    mk('layer-bg'),
  ];

  it('migrates the old Multi-layer checkbox', () => {
    expect(resolveLiquifyTarget({ multiLayer: true })).toBe('visible');
    expect(resolveLiquifyTarget({ multiLayer: false })).toBe('current');
    expect(resolveLiquifyTarget({ target: 'selected', multiLayer: true })).toBe('selected');
  });

  it('current layer needs an editable, visible raster layer', () => {
    expect(resolveLiquifyTargetLayers('current', layers, 'A', [], visible)).toEqual({
      ok: true,
      multiLayer: false,
      layerIds: ['A'],
    });
    expect(resolveLiquifyTargetLayers('current', layers, 'H', [], visible).ok).toBe(false);
    expect(resolveLiquifyTargetLayers('current', layers, 'T', [], visible).ok).toBe(false);
  });

  it('selected layers expand folders and skip locked / hidden / non-raster layers', () => {
    expect(resolveLiquifyTargetLayers('selected', layers, 'A', ['A', 'F', 'H', 'T'], visible)).toEqual({
      ok: true,
      multiLayer: true,
      layerIds: ['A', 'F1'],
    });
    expect(resolveLiquifyTargetLayers('selected', layers, 'H', ['H'], visible)).toEqual({
      ok: false,
      reason: 'no-selected-layers',
    });
  });

  it('all visible layers is delegated to the engine', () => {
    expect(resolveLiquifyTargetLayers('visible', layers, null, [], visible)).toEqual({
      ok: true,
      multiLayer: true,
      layerIds: null,
    });
  });
});

describe('Floating panels in Focus Mode', () => {
  it('toggles, persists through sanitize and controls visibility', () => {
    const base = detachPanelToFloatingInLayout(getPresetLayout('clip-studio'), 'layers', {
      x: 300,
      y: 200,
      viewport: { width: 1920, height: 1080 },
    });
    const floatingId = findFloatingPanelLocation(base, 'layers')!.floatingId;
    const on = setFloatingShowInFocusModeInLayout(base, floatingId);
    const fp = on.floatingPanels!.find((f) => f.id === floatingId)!;
    expect(fp.showInFocusMode).toBe(true);
    expect(isFloatingPanelShown(fp, true)).toBe(true);
    expect(isFloatingPanelShown({}, true)).toBe(false);
    expect(isFloatingPanelShown({}, false)).toBe(true);

    const restored = sanitizeLayout(JSON.parse(JSON.stringify(on)))!;
    expect(restored.floatingPanels!.find((f) => f.id === floatingId)!.showInFocusMode).toBe(true);

    const off = setFloatingShowInFocusModeInLayout(on, floatingId);
    expect(off.floatingPanels!.find((f) => f.id === floatingId)!.showInFocusMode).toBeUndefined();
    // No-op when forcing the current value
    expect(setFloatingShowInFocusModeInLayout(off, floatingId, false)).toBe(off);
  });
});

describe('Dock panel Show/Hide shortcuts', () => {
  it('registers one command per panel, without default keys', () => {
    expect(DOCK_PANEL_SHORTCUT_COMMANDS).toHaveLength(ALL_DOCK_PANEL_IDS.length);
    for (const pid of ALL_DOCK_PANEL_IDS) {
      const id = getDockPanelCommandId(pid);
      expect(parseDockPanelCommandId(id)).toBe(pid);
      const cmd = DEFAULT_COMMANDS.find((c) => c.id === id);
      expect(cmd?.defaultShortcut).toBe('');
      expect(cmd?.category).toBe('Panels');
    }
    expect(parseDockPanelCommandId('panel.toggle.nope')).toBeNull();
  });

  it('knows when a panel is on screen and remembers its docked spot', () => {
    const layout = getPresetLayout('clip-studio');
    const pid = ALL_DOCK_PANEL_IDS.find((p) => {
      const loc = findPanelLocation(layout, p);
      return loc && loc.side !== 'bottom' && isDockPanelOnScreen(layout, p, false);
    })!;
    expect(pid).toBeTruthy();
    expect(isDockPanelOnScreen(layout, pid, true)).toBe(false); // Focus Mode hides docks

    const slot = captureDockPanelSlot(layout, pid)!;
    expect(slot.kind).toBe('docked');
    const without = removePanelFromLayout(layout, pid);
    expect(findPanelLocation(without, pid)).toBeNull();
    const target = resolveDockedRestoreTarget(without, slot as Extract<typeof slot, { kind: 'docked' }>);
    expect(target?.side).toBe((slot as { side: string }).side);
  });

  it('remembers a floating window position', () => {
    const layout = detachPanelToFloatingInLayout(getPresetLayout('clip-studio'), 'history', {
      x: 420,
      y: 260,
      width: 260,
      height: 320,
      viewport: { width: 1920, height: 1080 },
    });
    const slot = captureDockPanelSlot(layout, 'history');
    expect(slot?.kind).toBe('floating');
    if (slot?.kind === 'floating') {
      const fp = layout.floatingPanels!.find((f) => f.id === slot.floatingId)!;
      expect([slot.x, slot.y]).toEqual([fp.x, fp.y]);
    }
    expect(isDockPanelOnScreen(layout, 'history', false)).toBe(true);
    expect(isDockPanelOnScreen(layout, 'history', true)).toBe(false);
  });
});

describe('Brush tip ink masks', () => {
  it('uses alpha for transparent pictures and darkness for opaque ones', () => {
    // 2x1: transparent pixel + half-alpha pixel
    const transparent = rgbaToInkMask([0, 0, 0, 0, 255, 0, 0, 128], 2, 1);
    expect(transparent.values[0]).toBe(0);
    expect(transparent.values[1]).toBeCloseTo(128 / 255, 3);
    // 2x1 opaque: black ink + white paper
    const opaque = rgbaToInkMask([0, 0, 0, 255, 255, 255, 255, 255], 2, 1);
    expect(Array.from(opaque.values)).toEqual([1, 0]);
    const inverted = rgbaToInkMask([0, 0, 0, 255, 255, 255, 255, 255], 2, 1, { invert: true });
    expect(Array.from(inverted.values)).toEqual([0, 1]);
  });

  it('crops to the ink, centres it and returns white + alpha pixels', () => {
    const w = 40;
    const h = 20;
    const rgba = new Uint8ClampedArray(w * h * 4).fill(255); // white paper
    for (let y = 5; y < 15; y++) {
      for (let x = 30; x < 38; x++) {
        const o = (y * w + x) * 4;
        rgba[o] = rgba[o + 1] = rgba[o + 2] = 0; // black block, off-centre
      }
    }
    const mask = rgbaToInkMask(rgba, w, h);
    expect(findInkMaskBounds(mask)).toEqual({ x: 30, y: 5, width: 8, height: 10 });
    const tip = fitInkMaskToTip(mask, 64)!;
    const alphaAt = (x: number, y: number) => tip[(y * 64 + x) * 4 + 3];
    expect(alphaAt(32, 32)).toBe(255); // ink is centred
    expect(alphaAt(1, 32)).toBe(0); // margins are empty
    expect(tip[(32 * 64 + 32) * 4]).toBe(255); // white colour channel
    expect(fitInkMaskToTip(rgbaToInkMask(new Uint8ClampedArray(16).fill(255), 2, 2))).toBeNull();
  });
});

describe('Canvas tip capture mapping', () => {
  it('maps a viewport box back to document pixels through pan / zoom / rotation', () => {
    const dims = { width: 1000, height: 800 };
    const m = getCanvasToViewportMatrix({ x: 500, y: 400 }, 2, 0, dims);
    // Doc centre (500,400) sits at viewport (500,400) with zoom 2.
    expect(viewportBoxToDocumentRect({ x0: 400, y0: 300, x1: 600, y1: 500 }, m, dims)).toEqual({
      x: 450,
      y: 350,
      width: 100,
      height: 100,
    });
    const rotated = getCanvasToViewportMatrix({ x: 500, y: 400 }, 1, 90, dims);
    const r = viewportBoxToDocumentRect({ x0: 450, y0: 350, x1: 550, y1: 450 }, rotated, dims)!;
    expect(r.width).toBe(100);
    expect(r.height).toBe(100);
    // Entirely outside the canvas
    expect(viewportBoxToDocumentRect({ x0: -900, y0: -900, x1: -800, y1: -800 }, m, dims)).toBeNull();
  });

  it('ignores stale capture completions after cancellation or restart', async () => {
    const firstPromise = startCanvasTipCapture();
    const firstSession = getCanvasTipCaptureSessionId();
    expect(isCanvasTipCaptureActive()).toBe(true);

    // User presses Esc -> cancels session 1
    finishCanvasTipCapture(null);
    expect(await firstPromise).toBeNull();
    expect(isCanvasTipCaptureActive()).toBe(false);

    // User starts session 2; stale async completion from session 1 must NOT resolve session 2
    const secondPromise = startCanvasTipCapture();
    const secondSession = getCanvasTipCaptureSessionId();
    finishCanvasTipCapture('data:image/png;base64,STALE', firstSession);
    expect(isCanvasTipCaptureActive()).toBe(true);

    finishCanvasTipCapture('data:image/png;base64,FRESH', secondSession);
    expect(await secondPromise).toBe('data:image/png;base64,FRESH');
    expect(isCanvasTipCaptureActive()).toBe(false);
  });
});
