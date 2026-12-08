import { describe, expect, it } from 'vitest';
import { LayerItem } from '../../types/editor';
import {
  computeMoveLayerStep,
  getAdjacentVisibleLayerId,
} from '../../hooks/layerManager/layerTreeOps';
import { applyQuickLayerTransform } from '../../hooks/drawing/useSelectionTools';
import { computeCanvasGridLines, sanitizeCanvasGrid } from '../canvasGrid';
import { DEFAULT_COMMANDS, parseShortcut } from '../shortcutManager';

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

// Top-to-bottom: A, Folder F (children F1, F2), B, Background
const stack = (): LayerItem[] => [
  mk('A'),
  mk('F', { type: 'folder' }),
  mk('F1', { parentId: 'F' }),
  mk('F2', { parentId: 'F' }),
  mk('B'),
  mk('bg'),
];
const order = (layers: LayerItem[] | null) => layers?.map((l) => l.id).join(',');

describe('computeMoveLayerStep (sibling-aware layer reorder)', () => {
  it('moves a layer over a whole folder block instead of into it', () => {
    expect(order(computeMoveLayerStep(stack(), 'A', 'down'))).toBe('F,F1,F2,A,B,bg');
    expect(order(computeMoveLayerStep(stack(), 'B', 'up'))).toBe('A,B,F,F1,F2,bg');
  });

  it('carries folder contents along with the folder', () => {
    expect(order(computeMoveLayerStep(stack(), 'F', 'up'))).toBe('F,F1,F2,A,B,bg');
    const moved = computeMoveLayerStep(stack(), 'F', 'down');
    expect(order(moved)).toBe('A,B,F,F1,F2,bg');
    expect(moved?.find((l) => l.id === 'F1')?.parentId).toBe('F');
  });

  it('stays inside the parent folder and stops at its edges', () => {
    expect(order(computeMoveLayerStep(stack(), 'F2', 'up'))).toBe('A,F,F2,F1,B,bg');
    expect(computeMoveLayerStep(stack(), 'F1', 'up')).toBeNull();
    expect(computeMoveLayerStep(stack(), 'F2', 'down')).toBeNull();
    expect(computeMoveLayerStep(stack(), 'A', 'up')).toBeNull();
    expect(computeMoveLayerStep(stack(), 'bg', 'down')).toBeNull();
  });
});

describe('getAdjacentVisibleLayerId (Select Upper / Lower Layer)', () => {
  it('walks panel rows top-to-bottom including folder children', () => {
    expect(getAdjacentVisibleLayerId(stack(), 'F', 'down')).toBe('F1');
    expect(getAdjacentVisibleLayerId(stack(), 'F2', 'down')).toBe('B');
    expect(getAdjacentVisibleLayerId(stack(), 'B', 'up')).toBe('F2');
    expect(getAdjacentVisibleLayerId(stack(), 'A', 'up')).toBeNull();
  });

  it('skips rows hidden inside collapsed folders', () => {
    const layers = stack().map((l) => (l.id === 'F' ? { ...l, collapsed: true } : l));
    expect(getAdjacentVisibleLayerId(layers, 'F', 'down')).toBe('B');
    expect(getAdjacentVisibleLayerId(layers, 'B', 'up')).toBe('F');
  });
});

describe('applyQuickLayerTransform', () => {
  const base = { x: 10, y: 20, width: 100, height: 50, rotation: 0, skewX: 0, skewY: 0, flipX: false, flipY: false };

  it('toggles flips without touching geometry', () => {
    expect(applyQuickLayerTransform(base, 'flip-h')).toMatchObject({ flipX: true, flipY: false, x: 10, y: 20 });
    expect(applyQuickLayerTransform(base, 'flip-v')).toMatchObject({ flipX: false, flipY: true });
  });

  it('rotates by right angles around the box centre', () => {
    expect(applyQuickLayerTransform(base, 'rotate-cw').rotation).toBeCloseTo(Math.PI / 2);
    expect(applyQuickLayerTransform(base, 'rotate-ccw').rotation).toBeCloseTo(-Math.PI / 2);
    expect(applyQuickLayerTransform(base, 'rotate-180').rotation).toBeCloseTo(Math.PI);
    // Same parity (even/even): stays on the pixel grid without a nudge
    expect(applyQuickLayerTransform(base, 'rotate-cw')).toMatchObject({ x: 10, y: 20 });
  });

  it('nudges odd/even boxes by half a pixel so 90° rotations stay pixel-aligned', () => {
    const odd = { ...base, width: 101 };
    expect(applyQuickLayerTransform(odd, 'rotate-cw')).toMatchObject({ x: 10.5, y: 20.5 });
    expect(applyQuickLayerTransform(odd, 'rotate-180')).toMatchObject({ x: 10, y: 20 });
  });
});

describe('canvas grid', () => {
  it('lists major and minor lines inside the canvas', () => {
    const { major, minor } = computeCanvasGridLines(256, 64, 4);
    expect(major).toEqual([64, 128, 192]);
    expect(minor).toHaveLength(12);
    expect(minor).not.toContain(64);
  });

  it('thins out lines on huge canvases', () => {
    const { major } = computeCanvasGridLines(100000, 8, 1, 600);
    expect(major.length).toBeLessThanOrEqual(600);
  });

  it('sanitizes stored settings', () => {
    expect(sanitizeCanvasGrid({ size: -5, subdivisions: 99, opacity: 7 })).toMatchObject({
      size: 2,
      subdivisions: 16,
      opacity: 1,
    });
  });
});

describe('editor parity shortcuts', () => {
  it('registers new commands with valid, conflict-free default shortcuts', () => {
    const ids = [
      'view.grid',
      'view.rotateLeft',
      'view.rotateRight',
      'layer.mergeDown',
      'layer.mergeVisibleToNew',
      'layer.selectAbove',
      'layer.selectBelow',
      'layer.moveUp',
      'layer.moveDown',
      'layer.toggleClipping',
      'layer.toggleAlphaLock',
      'layer.toggleLock',
      'edit.fill',
    ];
    for (const id of ids) {
      const cmd = DEFAULT_COMMANDS.find((c) => c.id === id);
      expect(cmd, id).toBeDefined();
      expect(parseShortcut(cmd!.defaultShortcut), id).not.toBeNull();
    }
    const seen = new Map<string, string>();
    for (const cmd of DEFAULT_COMMANDS) {
      for (const sc of [cmd.defaultShortcut, cmd.altDefaultShortcut]) {
        if (!sc) continue;
        const p = parseShortcut(sc);
        if (!p) continue;
        const key = `${p.ctrl}|${p.meta}|${p.shift}|${p.alt}|${p.code}`;
        expect(seen.get(key), `${cmd.id} collides with ${seen.get(key)}`).toBeUndefined();
        seen.set(key, cmd.id);
      }
    }
  });
});
