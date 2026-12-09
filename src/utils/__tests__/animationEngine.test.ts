import { describe, it, expect } from 'vitest';
import {
  createDefaultAnimationTimeline,
  createDisabledAnimationTimelineMarker,
  isDisabledAnimationTimelineMarker,
  recoverAnimationTimelineFromCelLayers,
  sanitizeLoadedAnimationTimeline,
  setFrameCel,
  removeFrameCel,
  removeCelSpanAtFrame,
  getCelSpans,
  getCelSpanAtFrame,
  getCelSpansInFrameRange,
  setCelSpanDuration,
  moveCelSpan,
  nudgeCelSpan,
  insertCelAtPlayhead,
  getCelInsertAvailability,
  applyCelInsertAction,
  adjustCelSpansDuration,
  setCelSpansDuration,
  getOnionSkinFrames,
  buildCelVisibilityOverrides,
  MAX_ANIMATION_FRAMES,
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

  it('never binds the Background layer as Frame 1 cel', () => {
    const bgLayer: LayerItem = {
      id: 'layer-bg-doc-1',
      name: 'Background',
      type: 'raster',
      visible: true,
      opacity: 1,
      blendMode: 'normal',
      locked: true,
      collapsed: false,
      parentId: null,
    };
    const tl = createDefaultAnimationTimeline([bgLayer, dummyLayer]);
    expect(tl.cels[0]).toBe('layer-1');

    const onlyBgTl = createDefaultAnimationTimeline([bgLayer]);
    expect(onlyBgTl.cels[0]).toBeUndefined();
  });

  it('finds prior and upcoming cels across empty frame gaps (animating on 2s/3s) and orders farthest-first', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setFrameCel(tl, 0, 'cel-0');
    tl = setFrameCel(tl, 3, 'cel-3');
    tl = setFrameCel(tl, 9, 'cel-9');
    tl.currentFrame = 6;
    tl.onionSkin.prevFrames = 2;
    tl.onionSkin.nextFrames = 2;
    tl.onionSkin.opacity = 0.4;

    const onion = getOnionSkinFrames(tl);
    expect(onion.map((f) => f.frame)).toEqual([0, 3, 9]);
    // Farthest prev (frame 0) comes before closest prev (frame 3) with lower opacity
    expect(onion[0].direction).toBe('prev');
    expect(onion[1].direction).toBe('prev');
    expect(onion[1].opacity).toBeGreaterThan(onion[0].opacity);
    expect(onion[2].direction).toBe('next');
    expect(onion[2].opacity).toBeCloseTo(0.4);
  });

  it('hides onion skin while playing, supports 0 prev/next frames, and skips current/deleted layers', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setFrameCel(tl, 0, 'cel-0');
    tl = setFrameCel(tl, 1, 'cel-1');
    tl = setFrameCel(tl, 2, 'cel-2');
    tl = setFrameCel(tl, 3, 'cel-deleted');
    tl.currentFrame = 1;

    // Hidden during playback
    expect(getOnionSkinFrames({ ...tl, isPlaying: true })).toEqual([]);

    // prevFrames = 0 shows ONLY next frames; deleted layers skipped when validLayerIds provided
    const valid = new Set(['cel-0', 'cel-1', 'cel-2']);
    const nextOnly = getOnionSkinFrames(
      {
        ...tl,
        onionSkin: { ...tl.onionSkin, prevFrames: 0, nextFrames: 2 },
      },
      valid
    );
    expect(nextOnly.map((f) => f.layerId)).toEqual(['cel-2']);

    // nextFrames = 0 shows ONLY prev frames
    const prevOnly = getOnionSkinFrames(
      {
        ...tl,
        onionSkin: { ...tl.onionSkin, prevFrames: 2, nextFrames: 0 },
      },
      valid
    );
    expect(prevOnly.map((f) => f.layerId)).toEqual(['cel-0']);

    // Shared cel held across frames never ghosts the current cel itself
    const heldTl = setFrameCel(setFrameCel(tl, 0, 'cel-1'), 1, 'cel-1');
    const heldOnion = getOnionSkinFrames(heldTl, valid);
    expect(heldOnion.some((f) => f.layerId === 'cel-1')).toBe(false);
  });

  it('decomposes contiguous cel spans, counts per-cel frames, and removes whole spans cleanly', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setFrameCel(tl, 0, 'pose-1');
    tl = setFrameCel(tl, 1, 'pose-1');
    tl = setFrameCel(tl, 2, 'pose-1');
    tl = setFrameCel(tl, 5, 'pose-2');
    tl = setFrameCel(tl, 6, 'pose-2');
    tl = setFrameCel(tl, 8, 'pose-1'); // Reused layer later in cycle forms its own span

    const spans = getCelSpans(tl);
    expect(spans).toEqual([
      { startFrame: 0, duration: 3, layerId: 'pose-1', celIndex: 1 },
      { startFrame: 5, duration: 2, layerId: 'pose-2', celIndex: 2 },
      { startFrame: 8, duration: 1, layerId: 'pose-1', celIndex: 3 },
    ]);

    expect(getCelSpanAtFrame(tl, 1)).toEqual(spans[0]);
    expect(getCelSpanAtFrame(tl, 3)).toBeNull();
    expect(getCelSpanAtFrame(tl, 6)).toEqual(spans[1]);

    // Removing from middle of pose-1 clears all 3 frames of that span without touching the cycle reuse at frame 8
    const removed = removeCelSpanAtFrame(tl, 1);
    expect(removed.cels[0]).toBeUndefined();
    expect(removed.cels[1]).toBeUndefined();
    expect(removed.cels[2]).toBeUndefined();
    expect(removed.cels[5]).toBe('pose-2');
    expect(removed.cels[8]).toBe('pose-1');
  });

  it('adjusts individual cel frame counts with collision-safe ripple expansion and non-destructive shrinking', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setFrameCel(tl, 0, 'pose-A');
    tl = setFrameCel(tl, 1, 'pose-B');
    tl = setFrameCel(tl, 2, 'pose-C');
    tl = setFrameCel(tl, 7, 'pose-D'); // Separated by gap

    // Expand pose-A from 1f -> 4f: pose-B and pose-C ripple right; pose-D stays untouched (gap absorbed!)
    const expanded = setCelSpanDuration(tl, 0, 4);
    expect(getCelSpans(expanded)).toEqual([
      { startFrame: 0, duration: 4, layerId: 'pose-A', celIndex: 1 },
      { startFrame: 4, duration: 1, layerId: 'pose-B', celIndex: 2 },
      { startFrame: 5, duration: 1, layerId: 'pose-C', celIndex: 3 },
      { startFrame: 7, duration: 1, layerId: 'pose-D', celIndex: 4 },
    ]);

    // Shrink pose-A from 4f -> 2f while playhead is on trimmed frame 3: clamps playhead to frame 1 and leaves empty frames 2..3 for in-betweens
    const shrunk = setCelSpanDuration({ ...expanded, currentFrame: 3 }, 0, 2);
    expect(getCelSpans(shrunk)).toEqual([
      { startFrame: 0, duration: 2, layerId: 'pose-A', celIndex: 1 },
      { startFrame: 4, duration: 1, layerId: 'pose-B', celIndex: 2 },
      { startFrame: 5, duration: 1, layerId: 'pose-C', celIndex: 3 },
      { startFrame: 7, duration: 1, layerId: 'pose-D', celIndex: 4 },
    ]);
    expect(shrunk.currentFrame).toBe(1);

    // Expanding past current totalFrames auto-expands totalFrames (capped at MAX_ANIMATION_FRAMES)
    let nearEnd = { ...createDefaultAnimationTimeline(), totalFrames: 6 };
    nearEnd = setFrameCel(nearEnd, 4, 'end-A');
    nearEnd = setFrameCel(nearEnd, 5, 'end-B');
    const grown = setCelSpanDuration(nearEnd, 4, 4);
    expect(grown.totalFrames).toBe(9);
    expect(getCelSpans(grown)).toEqual([
      { startFrame: 4, duration: 4, layerId: 'end-A', celIndex: 1 },
      { startFrame: 8, duration: 1, layerId: 'end-B', celIndex: 2 },
    ]);

    // Respects MAX_ANIMATION_FRAMES cap without losing cels
    const full = { ...createDefaultAnimationTimeline(), totalFrames: MAX_ANIMATION_FRAMES };
    const capped = setCelSpanDuration(
      setFrameCel(setFrameCel(full, MAX_ANIMATION_FRAMES - 2, 'penult'), MAX_ANIMATION_FRAMES - 1, 'last'),
      MAX_ANIMATION_FRAMES - 2,
      5
    );
    expect(capped.totalFrames).toBe(MAX_ANIMATION_FRAMES);
    expect(capped.cels[MAX_ANIMATION_FRAMES - 1]).toBe('last');
  });

  it('rearranges drawings freely on empty frames and reorders packed or mixed-duration cels without splitting or losing artwork', () => {
    // 1. Pose-to-pose free placement onto empty frames
    let sparse = createDefaultAnimationTimeline();
    sparse = setFrameCel(sparse, 0, 'key-1');
    sparse = setFrameCel(sparse, 1, 'key-2');
    sparse = setFrameCel(sparse, 2, 'key-3');

    const spaced = moveCelSpan(moveCelSpan(sparse, 2, 12), 1, 6);
    expect(getCelSpans(spaced)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'key-1', celIndex: 1 },
      { startFrame: 6, duration: 1, layerId: 'key-2', celIndex: 2 },
      { startFrame: 12, duration: 1, layerId: 'key-3', celIndex: 3 },
    ]);

    // 2. Reordering packed sequence with mixed durations: [A(0..1, 2f), B(2..4, 3f), C(5, 1f)]
    let packed = createDefaultAnimationTimeline();
    packed = setCelSpanDuration(setFrameCel(packed, 0, 'A'), 0, 2);
    packed = setCelSpanDuration(setFrameCel(packed, 2, 'B'), 2, 3);
    packed = setFrameCel(packed, 5, 'C');

    // Drag A right onto C -> [B(0..2, 3f), C(3, 1f), A(4..5, 2f)]
    const aAfterC = moveCelSpan(packed, 0, 4);
    expect(getCelSpans(aAfterC)).toEqual([
      { startFrame: 0, duration: 3, layerId: 'B', celIndex: 1 },
      { startFrame: 3, duration: 1, layerId: 'C', celIndex: 2 },
      { startFrame: 4, duration: 2, layerId: 'A', celIndex: 3 },
    ]);
    expect(aAfterC.currentFrame).toBe(4);

    // Drag C left onto A -> [C(0, 1f), A(1..2, 2f), B(3..5, 3f)]
    const cBeforeA = moveCelSpan(packed, 5, 0);
    expect(getCelSpans(cBeforeA)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'C', celIndex: 1 },
      { startFrame: 1, duration: 2, layerId: 'A', celIndex: 2 },
      { startFrame: 3, duration: 3, layerId: 'B', celIndex: 3 },
    ]);
    expect(cBeforeA.currentFrame).toBe(0);

    // 3. Sparse move right onto the middle of a multi-frame cel never splits that cel
    let withGap = createDefaultAnimationTimeline();
    withGap = setFrameCel(withGap, 0, 'A');
    withGap = setCelSpanDuration(setFrameCel(withGap, 4, 'B'), 4, 3); // frames 4..6
    const ontoMiddle = moveCelSpan(withGap, 0, 5);
    expect(getCelSpans(ontoMiddle)).toEqual([
      { startFrame: 4, duration: 3, layerId: 'B', celIndex: 1 },
      { startFrame: 7, duration: 1, layerId: 'A', celIndex: 2 },
    ]);

    // 4. nudgeCelSpan swaps adjacent cels cleanly in both directions and moves 1f across gaps
    const nudgedRight = nudgeCelSpan(packed, 0, 1);
    expect(getCelSpans(nudgedRight)).toEqual([
      { startFrame: 0, duration: 3, layerId: 'B', celIndex: 1 },
      { startFrame: 3, duration: 2, layerId: 'A', celIndex: 2 },
      { startFrame: 5, duration: 1, layerId: 'C', celIndex: 3 },
    ]);

    const nudgedBackLeft = nudgeCelSpan(nudgedRight, 3, -1);
    expect(getCelSpans(nudgedBackLeft)).toEqual([
      { startFrame: 0, duration: 2, layerId: 'A', celIndex: 1 },
      { startFrame: 2, duration: 3, layerId: 'B', celIndex: 2 },
      { startFrame: 5, duration: 1, layerId: 'C', celIndex: 3 },
    ]);
  });

  it('inserts new cels directly at the playhead (empty frame, split inside held cel, or ripple at cel start)', () => {
    // 1. Empty frame at playhead -> places directly at playhead with zero ripple
    let tl = createDefaultAnimationTimeline();
    tl = setCelSpanDuration(setFrameCel(tl, 0, 'A'), 0, 2); // F1-F2
    tl = setFrameCel(tl, 6, 'B'); // F7

    const atEmpty = insertCelAtPlayhead(tl, 4, 'new-empty');
    expect(atEmpty).not.toBeNull();
    expect(atEmpty!.wasSplit).toBe(false);
    expect(atEmpty!.insertedStartFrame).toBe(4);
    expect(atEmpty!.timeline.currentFrame).toBe(4);
    expect(getCelSpans(atEmpty!.timeline)).toEqual([
      { startFrame: 0, duration: 2, layerId: 'A', celIndex: 1 },
      { startFrame: 4, duration: 1, layerId: 'new-empty', celIndex: 2 },
      { startFrame: 6, duration: 1, layerId: 'B', celIndex: 3 },
    ]);

    // 2. Playhead strictly inside multi-frame cel -> splits in-place at playhead without shifting downstream cels
    let held = createDefaultAnimationTimeline();
    held = setCelSpanDuration(setFrameCel(held, 0, 'pose-1'), 0, 6); // F1-F6
    held = setCelSpanDuration(setFrameCel(held, 6, 'pose-2'), 6, 4); // F7-F10
    const splitAtPlayhead = insertCelAtPlayhead(held, 3, 'inbetween');
    expect(splitAtPlayhead).not.toBeNull();
    expect(splitAtPlayhead!.wasSplit).toBe(true);
    expect(splitAtPlayhead!.insertedStartFrame).toBe(3);
    expect(splitAtPlayhead!.insertedDuration).toBe(3);
    expect(splitAtPlayhead!.timeline.currentFrame).toBe(3);
    expect(getCelSpans(splitAtPlayhead!.timeline)).toEqual([
      { startFrame: 0, duration: 3, layerId: 'pose-1', celIndex: 1 },
      { startFrame: 3, duration: 3, layerId: 'inbetween', celIndex: 2 },
      { startFrame: 6, duration: 4, layerId: 'pose-2', celIndex: 3 },
    ]);

    // 3. Playhead at the start of an existing cel -> inserts right at playhead and ripples colliding cels (absorbing gaps)
    let packed = createDefaultAnimationTimeline();
    packed = setFrameCel(packed, 0, 'A');
    packed = setFrameCel(packed, 1, 'B');
    packed = setFrameCel(packed, 2, 'C');
    packed = setFrameCel(packed, 6, 'D'); // separated by gap
    const atStart = insertCelAtPlayhead(packed, 1, 'inserted');
    expect(atStart).not.toBeNull();
    expect(atStart!.wasSplit).toBe(false);
    expect(atStart!.timeline.currentFrame).toBe(1);
    expect(getCelSpans(atStart!.timeline)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'A', celIndex: 1 },
      { startFrame: 1, duration: 1, layerId: 'inserted', celIndex: 2 },
      { startFrame: 2, duration: 1, layerId: 'B', celIndex: 3 },
      { startFrame: 3, duration: 1, layerId: 'C', celIndex: 4 },
      { startFrame: 6, duration: 1, layerId: 'D', celIndex: 5 },
    ]);

    // 4. Respects MAX_ANIMATION_FRAMES cap cleanly without dropping cels
    let full = { ...createDefaultAnimationTimeline(), totalFrames: MAX_ANIMATION_FRAMES };
    full = setCelSpanDuration(setFrameCel(full, 0, 'all'), 0, MAX_ANIMATION_FRAMES);
    expect(insertCelAtPlayhead(full, 0, 'overflow')).toBeNull();
  });

  it('computes split/duplicate availability accurately and performs all 6 Add/Duplicate Split/After actions', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setCelSpanDuration(setFrameCel(tl, 0, 'pose-1'), 0, 4); // F1-F4
    tl = setFrameCel(tl, 4, 'pose-2'); // F5 (1f)

    // Playhead at startFrame of multi-frame cel (matches Photo 1: split-at-current disabled, halfway & after enabled)
    const availAtStart = getCelInsertAvailability({ ...tl, currentFrame: 0 }, 0);
    expect(availAtStart).toEqual({
      hasTargetSpan: true,
      canAddAfter: true,
      canSplitHalfway: true,
      canSplitAtCurrentFrame: false,
      canDuplicateAfter: true,
      canDuplicateSplitHalfway: true,
      canDuplicateSplitAtCurrentFrame: false,
    });

    // Playhead strictly inside multi-frame cel -> all 6 enabled
    const availInside = getCelInsertAvailability({ ...tl, currentFrame: 2 }, 0);
    expect(availInside.canSplitAtCurrentFrame).toBe(true);
    expect(availInside.canDuplicateSplitAtCurrentFrame).toBe(true);

    // 1-frame cel -> only Add after & Duplicate after enabled
    const availSingle = getCelInsertAvailability({ ...tl, currentFrame: 4 }, 4);
    expect(availSingle).toEqual({
      hasTargetSpan: true,
      canAddAfter: true,
      canSplitHalfway: false,
      canSplitAtCurrentFrame: false,
      canDuplicateAfter: true,
      canDuplicateSplitHalfway: false,
      canDuplicateSplitAtCurrentFrame: false,
    });

    // Add after ripples pose-2 right by 1f and focuses new cel at frame 4
    const addedAfter = applyCelInsertAction(tl, 0, 'add-after', 'new-after');
    expect(addedAfter).not.toBeNull();
    expect(addedAfter!.timeline.currentFrame).toBe(4);
    expect(getCelSpans(addedAfter!.timeline)).toEqual([
      { startFrame: 0, duration: 4, layerId: 'pose-1', celIndex: 1 },
      { startFrame: 4, duration: 1, layerId: 'new-after', celIndex: 2 },
      { startFrame: 5, duration: 1, layerId: 'pose-2', celIndex: 3 },
    ]);

    // Duplicate split halfway on 4f cel -> 2f + 2f without moving pose-2
    const dupHalf = applyCelInsertAction(tl, 0, 'duplicate-split-halfway', 'pose-1-copy');
    expect(dupHalf).not.toBeNull();
    expect(dupHalf!.insertedStartFrame).toBe(2);
    expect(dupHalf!.insertedDuration).toBe(2);
    expect(dupHalf!.timeline.currentFrame).toBe(2);
    expect(getCelSpans(dupHalf!.timeline)).toEqual([
      { startFrame: 0, duration: 2, layerId: 'pose-1', celIndex: 1 },
      { startFrame: 2, duration: 2, layerId: 'pose-1-copy', celIndex: 2 },
      { startFrame: 4, duration: 1, layerId: 'pose-2', celIndex: 3 },
    ]);

    // Repeated halfway split on odd 3f cel: 3f -> 1f + 2f -> 1f + 1f + 1f
    let odd = createDefaultAnimationTimeline();
    odd = setCelSpanDuration(setFrameCel(odd, 0, 'odd-1'), 0, 3);
    const split1 = applyCelInsertAction(odd, 0, 'add-split-halfway', 'odd-2')!;
    expect(getCelSpans(split1.timeline)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'odd-1', celIndex: 1 },
      { startFrame: 1, duration: 2, layerId: 'odd-2', celIndex: 2 },
    ]);
    const split2 = applyCelInsertAction(
      split1.timeline,
      split1.timeline.currentFrame,
      'add-split-halfway',
      'odd-3'
    )!;
    expect(getCelSpans(split2.timeline)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'odd-1', celIndex: 1 },
      { startFrame: 1, duration: 1, layerId: 'odd-2', celIndex: 2 },
      { startFrame: 2, duration: 1, layerId: 'odd-3', celIndex: 3 },
    ]);

    // Duplicate split at current frame (frame 1 inside F1-F4 -> 1f + 3f)
    const dupAtCur = applyCelInsertAction(
      { ...tl, currentFrame: 1 },
      0,
      'duplicate-split-current',
      'pose-1-dup-cur'
    )!;
    expect(dupAtCur.timeline.currentFrame).toBe(1);
    expect(getCelSpans(dupAtCur.timeline)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'pose-1', celIndex: 1 },
      { startFrame: 1, duration: 3, layerId: 'pose-1-dup-cur', celIndex: 2 },
      { startFrame: 4, duration: 1, layerId: 'pose-2', celIndex: 3 },
    ]);
  });

  it('supports drag-selecting cel ranges and simultaneously adding, removing, or setting frames across selected cels', () => {
    let tl = createDefaultAnimationTimeline();
    tl = setFrameCel(tl, 0, 'A');
    tl = setFrameCel(tl, 1, 'B');
    tl = setFrameCel(tl, 2, 'C');
    tl = setFrameCel(tl, 3, 'D');
    tl = setFrameCel(tl, 10, 'E'); // separated by gap

    // Range selection across frames 1..3 picks B, C, D
    const inRange = getCelSpansInFrameRange(tl, 3, 1);
    expect(inRange.map((s) => s.layerId)).toEqual(['B', 'C', 'D']);

    // Add +1f simultaneously to B, C, D -> 1s to 2s, remapping selectedStartFrames cleanly
    const plusOne = adjustCelSpansDuration(tl, [1, 2, 3], 1);
    expect(plusOne.selectedStartFrames).toEqual([1, 3, 5]);
    expect(getCelSpans(plusOne.timeline)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'A', celIndex: 1 },
      { startFrame: 1, duration: 2, layerId: 'B', celIndex: 2 },
      { startFrame: 3, duration: 2, layerId: 'C', celIndex: 3 },
      { startFrame: 5, duration: 2, layerId: 'D', celIndex: 4 },
      { startFrame: 10, duration: 1, layerId: 'E', celIndex: 5 },
    ]);

    // Repeat +1f using remapped selection -> 2s to 3s (E stays untouched at 10 because gap absorbs ripple)
    const plusTwo = adjustCelSpansDuration(plusOne.timeline, plusOne.selectedStartFrames, 1);
    expect(plusTwo.selectedStartFrames).toEqual([1, 4, 7]);
    expect(getCelSpans(plusTwo.timeline)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'A', celIndex: 1 },
      { startFrame: 1, duration: 3, layerId: 'B', celIndex: 2 },
      { startFrame: 4, duration: 3, layerId: 'C', celIndex: 3 },
      { startFrame: 7, duration: 3, layerId: 'D', celIndex: 4 },
      { startFrame: 10, duration: 1, layerId: 'E', celIndex: 5 },
    ]);

    // Reverse with -1f: contiguous cels pull tightly left with zero flickering gaps (and E stays at 10 -> wait: E touched D at 10, now pulls to 7? Let's verify gap preservation!)
    const minusOne = adjustCelSpansDuration(plusOne.timeline, plusOne.selectedStartFrames, -1);
    expect(minusOne.selectedStartFrames).toEqual([1, 2, 3]);
    expect(getCelSpans(minusOne.timeline)).toEqual([
      { startFrame: 0, duration: 1, layerId: 'A', celIndex: 1 },
      { startFrame: 1, duration: 1, layerId: 'B', celIndex: 2 },
      { startFrame: 2, duration: 1, layerId: 'C', celIndex: 3 },
      { startFrame: 3, duration: 1, layerId: 'D', celIndex: 4 },
      { startFrame: 10, duration: 1, layerId: 'E', celIndex: 5 }, // E kept its pose-to-pose beat at F11!
    ]);

    // Explicit uniform duration across mixed cels
    const uniform = setCelSpansDuration(plusOne.timeline, [0, 1, 3], 3);
    expect(uniform.selectedStartFrames).toEqual([0, 3, 6]);
    expect(getCelSpans(uniform.timeline)).toEqual([
      { startFrame: 0, duration: 3, layerId: 'A', celIndex: 1 },
      { startFrame: 3, duration: 3, layerId: 'B', celIndex: 2 },
      { startFrame: 6, duration: 3, layerId: 'C', celIndex: 3 },
      { startFrame: 9, duration: 2, layerId: 'D', celIndex: 4 },
      { startFrame: 11, duration: 1, layerId: 'E', celIndex: 5 },
    ]);

    // Overflow guard in setCelSpansDuration never shrinks a selected cel below its current duration
    let nearMax = { ...createDefaultAnimationTimeline(), totalFrames: MAX_ANIMATION_FRAMES };
    nearMax = setFrameCel(nearMax, MAX_ANIMATION_FRAMES - 3, 'x1');
    nearMax = setCelSpanDuration(setFrameCel(nearMax, MAX_ANIMATION_FRAMES - 2, 'x2'), MAX_ANIMATION_FRAMES - 2, 2);
    const overflowAttempt = setCelSpansDuration(
      nearMax,
      [MAX_ANIMATION_FRAMES - 3, MAX_ANIMATION_FRAMES - 2],
      5
    );
    expect(overflowAttempt.timeline).toBe(nearMax);
  });

  it('recovers explicit cel layers onto their frame slots instead of leaving them unassigned', () => {
    const layers: LayerItem[] = [];
    // Newest cels sit at top of layer stack (like Cel Frame 20 .. Cel Frame 1)
    for (let n = 20; n >= 1; n--) {
      layers.push({
        id: `layer-cel-${n}-1700000000000-${n}`,
        name: `Cel Frame ${n}`,
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        collapsed: false,
        parentId: null,
      });
    }
    // Plus a static reference layer (e.g. character lineart) and Background
    layers.push(
      {
        id: 'layer-static-char',
        name: 'Character',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        collapsed: false,
        parentId: null,
      },
      {
        id: 'layer-bg',
        name: 'Background',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: true,
        collapsed: false,
        parentId: null,
      }
    );

    const tl = createDefaultAnimationTimeline(layers);
    expect(tl.totalFrames).toBe(24);
    expect(tl.currentFrame).toBe(0);
    expect(getCelSpans(tl)).toHaveLength(20);
    for (let n = 1; n <= 20; n++) {
      expect(tl.cels[n - 1]).toBe(`layer-cel-${n}-1700000000000-${n}`);
    }
    // Static layers must NOT be hijacked into timeline cels
    expect(Object.values(tl.cels)).not.toContain('layer-static-char');
    expect(Object.values(tl.cels)).not.toContain('layer-bg');

    // Only frame 1's cel is visible at frame 0; all other 19 cels are hidden (never simultaneous!)
    const overrides = buildCelVisibilityOverrides(tl, 0);
    expect(overrides['layer-cel-1-1700000000000-1']).toBe(true);
    for (let n = 2; n <= 20; n++) {
      expect(overrides[`layer-cel-${n}-1700000000000-${n}`]).toBe(false);
    }
    expect(overrides['layer-static-char']).toBeUndefined();
  });

  it('recovers localized and renamed native cel layers and sanitizes loaded timelines', () => {
    const layers: LayerItem[] = [
      {
        id: 'layer-cel-7-1700000000000-2',
        name: 'Renamed Punch Cel',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        collapsed: false,
        parentId: null,
      },
      {
        id: 'layer-cel-custom-ja',
        name: 'セル 3',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        collapsed: false,
        parentId: null,
      },
      {
        id: 'layer-cel-custom-es',
        name: 'Celda del cuadro 1',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        collapsed: false,
        parentId: null,
      },
    ];

    const recovered = recoverAnimationTimelineFromCelLayers(layers);
    expect(recovered).not.toBeNull();
    expect(recovered!.cels[0]).toBe('layer-cel-custom-es');
    expect(recovered!.cels[2]).toBe('layer-cel-custom-ja');
    expect(recovered!.cels[6]).toBe('layer-cel-7-1700000000000-2');

    const sanitized = sanitizeLoadedAnimationTimeline({
      ...recovered!,
      isPlaying: true,
      currentFrame: 999,
    });
    expect(sanitized?.isPlaying).toBe(false);
    expect(sanitized?.currentFrame).toBe(23);
  });

  it('treats the persisted "timeline off" marker as no timeline', () => {
    const marker = createDisabledAnimationTimelineMarker();
    expect(isDisabledAnimationTimelineMarker(marker)).toBe(true);
    expect(sanitizeLoadedAnimationTimeline(marker)).toBeNull();
    // Still a valid timeline shape for older app versions that ignore `disabled`
    expect(marker.cels).toEqual({});
    expect(marker.totalFrames).toBeGreaterThan(0);

    const regular = createDefaultAnimationTimeline([]);
    expect(isDisabledAnimationTimelineMarker(regular)).toBe(false);
    expect(isDisabledAnimationTimelineMarker(null)).toBe(false);
    expect(sanitizeLoadedAnimationTimeline(regular)).not.toBeNull();
  });
});
