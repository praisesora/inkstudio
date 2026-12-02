import { describe, it, expect } from 'vitest';
import {
  createDefaultAnimationTimeline,
  setFrameCel,
  removeFrameCel,
  getOnionSkinFrames,
  buildCelVisibilityOverrides,
} from '../animationEngine';
import { LayerItem } from '../../types/editor';

describe('2D Animation Engine & Cel Timeline', () => {
  const dummyLayer: LayerItem = {
    id: 'layer-1',
    name: 'Cel 1',
    type: 'raster',
    visible: true,
    opacity: 1,
    blendMode: 'normal',
    locked: false,
    collapsed: false,
    parentId: null,
  };

  it('initializes default timeline with proper onion skin settings', () => {
    const tl = createDefaultAnimationTimeline([dummyLayer]);
    expect(tl.fps).toBe(12);
    expect(tl.totalFrames).toBe(24);
    expect(tl.currentFrame).toBe(0);
    expect(tl.cels[0]).toBe('layer-1');
    expect(tl.onionSkin.enabled).toBe(true);
    expect(tl.onionSkin.prevTint).toBe('#00bcd4');
    expect(tl.onionSkin.nextTint).toBe('#ec4899');
  });

  it('maps and removes frame cels cleanly', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setFrameCel(tl, 5, 'layer-cel-5');
    expect(tl.cels[5]).toBe('layer-cel-5');

    tl = removeFrameCel(tl, 5);
    expect(tl.cels[5]).toBeUndefined();
  });

  it('calculates progressive opacity falloff for colored onion skinning', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setFrameCel(tl, 0, 'cel-0');
    tl = setFrameCel(tl, 1, 'cel-1');
    tl = setFrameCel(tl, 2, 'cel-2');
    tl = setFrameCel(tl, 3, 'cel-3');
    tl = setFrameCel(tl, 4, 'cel-4');

    tl.currentFrame = 2;
    tl.onionSkin.prevFrames = 2;
    tl.onionSkin.nextFrames = 2;
    tl.onionSkin.opacity = 0.4;

    const onionFrames = getOnionSkinFrames(tl);
    expect(onionFrames.length).toBe(4);

    const prev1 = onionFrames.find((f) => f.frame === 1);
    const prev0 = onionFrames.find((f) => f.frame === 0);
    expect(prev1).toBeDefined();
    expect(prev0).toBeDefined();
    expect(prev1!.opacity).toBeGreaterThan(prev0!.opacity);
    expect(prev1!.tint).toBe('#00bcd4');

    const next3 = onionFrames.find((f) => f.frame === 3);
    const next4 = onionFrames.find((f) => f.frame === 4);
    expect(next3).toBeDefined();
    expect(next4).toBeDefined();
    expect(next3!.opacity).toBeGreaterThan(next4!.opacity);
    expect(next3!.tint).toBe('#ec4899');
  });

  it('builds per-frame cel visibility overrides for native Rust DX12 animation export', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setFrameCel(tl, 0, 'cel-0');
    tl = setFrameCel(tl, 1, 'cel-1');
    tl = setFrameCel(tl, 2, 'cel-2');

    const overrides = buildCelVisibilityOverrides(tl, 1);
    expect(overrides).toEqual({
      'cel-0': false,
      'cel-1': true,
      'cel-2': false,
    });
  });
});
