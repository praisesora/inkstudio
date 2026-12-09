import { zipSync } from 'fflate';
import { AnimationTimeline, OnionSkinSettings, LayerItem } from '../types/editor';
import { saveFileWithDialog, SaveFileDialogResult } from './fileSaveDialog';
import {
  exportNativeDocumentImage,
  flattenNativeDocument,
} from './nativeEngineBridge';

export const MAX_ANIMATION_FRAMES = 240;

export interface OnionSkinFrameInfo {
  frame: number;
  layerId: string;
  tint: string;
  opacity: number;
  direction: 'prev' | 'next';
}

export interface AnimationCelSpan {
  /** 0-based first frame of this contiguous cel exposure */
  startFrame: number;
  /** Number of consecutive frames this cel is held (frame count, >= 1) */
  duration: number;
  /** Layer ID assigned to every frame in [startFrame, startFrame + duration - 1] */
  layerId: string;
  /** 1-based ordinal index among all cel spans on the timeline */
  celIndex: number;
}

export type AnimationCelInsertMode =
  | 'add-after'
  | 'add-split-halfway'
  | 'add-split-current'
  | 'duplicate-after'
  | 'duplicate-split-halfway'
  | 'duplicate-split-current';

export interface CelInsertAvailability {
  hasTargetSpan: boolean;
  canAddAfter: boolean;
  canSplitHalfway: boolean;
  canSplitAtCurrentFrame: boolean;
  canDuplicateAfter: boolean;
  canDuplicateSplitHalfway: boolean;
  canDuplicateSplitAtCurrentFrame: boolean;
}

export interface CelInsertResult {
  timeline: AnimationTimeline;
  insertedStartFrame: number;
  insertedDuration: number;
  wasSplit: boolean;
}

export interface BatchCelDurationResult {
  timeline: AnimationTimeline;
  selectedStartFrames: number[];
}

function isBackgroundAnimationLayer(layer: LayerItem): boolean {
  const id = layer.id || '';
  if (id === 'layer-bg' || id.startsWith('layer-bg-') || id.startsWith('bg-')) {
    return true;
  }
  return layer.name.trim().toLowerCase() === 'background';
}

const CEL_LAYER_NAME_FRAME_RE = /^(?:cel\s+frame|celda\s+del\s+cuadro|セル)\s+(\d+)$/i;
const NATIVE_CEL_LAYER_ID_FRAME_RE = /^layer-cel-(\d{1,3})-\d{10,}-\d+$/;

function parseExplicitCelFrameIndex(layer: LayerItem): number | null {
  const nameMatch = layer.name.trim().match(CEL_LAYER_NAME_FRAME_RE);
  if (nameMatch) {
    const n = Number(nameMatch[1]);
    if (Number.isInteger(n) && n >= 1 && n <= MAX_ANIMATION_FRAMES) {
      return n - 1;
    }
  }
  const idMatch = (layer.id || '').match(NATIVE_CEL_LAYER_ID_FRAME_RE);
  if (idMatch) {
    const n = Number(idMatch[1]);
    if (Number.isInteger(n) && n >= 1 && n <= MAX_ANIMATION_FRAMES) {
      return n - 1;
    }
  }
  return null;
}

export function isExplicitCelLayer(layer: LayerItem): boolean {
  if (layer.type !== 'raster' || isBackgroundAnimationLayer(layer)) return false;
  if ((layer.id || '').startsWith('layer-cel-')) return true;
  return parseExplicitCelFrameIndex(layer) !== null;
}

function createDefaultOnionSkin(): OnionSkinSettings {
  return {
    enabled: true,
    prevFrames: 2,
    nextFrames: 2,
    prevTint: '#00bcd4',
    nextTint: '#ec4899',
    opacity: 0.35,
  };
}

/**
 * Persisted stand-in for "the user turned the animation timeline off".
 *
 * The native document treats a `null` timeline in `syncNativeDocumentMeta` as "leave unchanged",
 * and a file without timeline metadata but with cel layers is auto-recovered on open. Persisting
 * this explicit marker instead lets both saves and crash-recovery checkpoints remember that the
 * timeline is off. It keeps a valid (empty) timeline shape so older app versions that do not know
 * the `disabled` flag still open the file without errors.
 */
export type DisabledAnimationTimelineMarker = AnimationTimeline & { disabled: true };

export function createDisabledAnimationTimelineMarker(): DisabledAnimationTimelineMarker {
  return {
    fps: 12,
    totalFrames: 24,
    currentFrame: 0,
    cels: {},
    onionSkin: createDefaultOnionSkin(),
    isPlaying: false,
    loop: true,
    disabled: true,
  };
}

export function isDisabledAnimationTimelineMarker(raw: unknown): boolean {
  return (
    Boolean(raw) &&
    typeof raw === 'object' &&
    (raw as { disabled?: unknown }).disabled === true
  );
}

/**
 * Normalizes a persisted/loaded `AnimationTimeline` so playback is always paused on open
 * and frame indices / `cels` map are well-formed. Returns `null` for the "timeline off" marker.
 */
export function sanitizeLoadedAnimationTimeline(
  raw: AnimationTimeline | null | undefined
): AnimationTimeline | null {
  if (!raw || typeof raw !== 'object') return null;
  if (isDisabledAnimationTimelineMarker(raw)) return null;
  const totalFrames = Math.max(
    1,
    Math.min(MAX_ANIMATION_FRAMES, Math.floor(Number(raw.totalFrames) || 24))
  );
  const fps = Math.max(1, Math.min(60, Math.floor(Number(raw.fps) || 12)));
  const currentFrame = Math.max(
    0,
    Math.min(totalFrames - 1, Math.floor(Number(raw.currentFrame) || 0))
  );
  const cels: Record<number, string> = {};
  if (raw.cels && typeof raw.cels === 'object') {
    for (const [k, v] of Object.entries(raw.cels)) {
      const f = Number(k);
      if (
        Number.isInteger(f) &&
        f >= 0 &&
        f < MAX_ANIMATION_FRAMES &&
        typeof v === 'string' &&
        v.length > 0
      ) {
        cels[f] = v;
      }
    }
  }
  const baseOnion = createDefaultOnionSkin();
  const onionSkin: OnionSkinSettings =
    raw.onionSkin && typeof raw.onionSkin === 'object'
      ? {
          enabled: raw.onionSkin.enabled !== false,
          prevFrames: Math.max(0, Math.min(10, Math.floor(Number(raw.onionSkin.prevFrames) || 0))),
          nextFrames: Math.max(0, Math.min(10, Math.floor(Number(raw.onionSkin.nextFrames) || 0))),
          prevTint: typeof raw.onionSkin.prevTint === 'string' ? raw.onionSkin.prevTint : baseOnion.prevTint,
          nextTint: typeof raw.onionSkin.nextTint === 'string' ? raw.onionSkin.nextTint : baseOnion.nextTint,
          opacity: Math.max(0.05, Math.min(1, Number(raw.onionSkin.opacity) || baseOnion.opacity)),
        }
      : baseOnion;

  return {
    fps,
    totalFrames,
    currentFrame,
    cels,
    onionSkin,
    isPlaying: false,
    loop: raw.loop !== false,
  };
}

/**
 * Reconstructs an `AnimationTimeline` from existing cel layers (`layer-cel-*` or `Cel Frame N`)
 * when timeline metadata was missing (e.g. toggling the timeline off/on or opening a `.ink` file
 * saved before timeline metadata was synced). Returns `null` if no explicit cel layers exist.
 */
export function recoverAnimationTimelineFromCelLayers(
  initialLayers: LayerItem[] = []
): AnimationTimeline | null {
  const celLayers = initialLayers.filter(isExplicitCelLayer);
  if (celLayers.length === 0) return null;

  const cels: Record<number, string> = {};
  const overflow: LayerItem[] = [];
  let maxFrame = 0;
  let minFrame = MAX_ANIMATION_FRAMES;

  // Iterate bottom-to-top (oldest created cel first) so earlier cels keep their exact frame slots.
  for (let i = celLayers.length - 1; i >= 0; i--) {
    const layer = celLayers[i];
    const preferred = parseExplicitCelFrameIndex(layer);
    if (preferred !== null && cels[preferred] === undefined) {
      cels[preferred] = layer.id;
      if (preferred > maxFrame) maxFrame = preferred;
      if (preferred < minFrame) minFrame = preferred;
    } else {
      overflow.push(layer);
    }
  }

  let nextFree = 0;
  for (const layer of overflow) {
    while (nextFree < MAX_ANIMATION_FRAMES && cels[nextFree] !== undefined) {
      nextFree += 1;
    }
    if (nextFree >= MAX_ANIMATION_FRAMES) break;
    cels[nextFree] = layer.id;
    if (nextFree > maxFrame) maxFrame = nextFree;
    if (nextFree < minFrame) minFrame = nextFree;
    nextFree += 1;
  }

  if (Object.keys(cels).length === 0) return null;
  const totalFrames = Math.min(MAX_ANIMATION_FRAMES, Math.max(24, maxFrame + 1));

  return {
    fps: 12,
    totalFrames,
    currentFrame: minFrame < totalFrames ? minFrame : 0,
    cels,
    onionSkin: createDefaultOnionSkin(),
    isPlaying: false,
    loop: true,
  };
}

/**
 * Creates default animation timeline settings.
 * Never binds the document's Background paper layer as an animation cel.
 * If explicit cel layers (`layer-cel-*` / `Cel Frame N`) already exist, preserves their frame mapping.
 */
export function createDefaultAnimationTimeline(initialLayers: LayerItem[] = []): AnimationTimeline {
  const recovered = recoverAnimationTimelineFromCelLayers(initialLayers);
  if (recovered) {
    return recovered;
  }

  const cels: Record<number, string> = {};

  const firstDrawableRaster = initialLayers.find(
    (l) => l.type === 'raster' && !isBackgroundAnimationLayer(l)
  );
  if (firstDrawableRaster) {
    cels[0] = firstDrawableRaster.id;
  }

  return {
    fps: 12,
    totalFrames: 24,
    currentFrame: 0,
    cels,
    onionSkin: createDefaultOnionSkin(),
    isPlaying: false,
    loop: true,
  };
}

export function getFrameCelLayerId(timeline: AnimationTimeline, frame: number): string | null {
  return timeline.cels[frame] ?? null;
}

export function setFrameCel(
  timeline: AnimationTimeline,
  frame: number,
  layerId: string
): AnimationTimeline {
  return {
    ...timeline,
    cels: {
      ...timeline.cels,
      [frame]: layerId,
    },
  };
}

export function removeFrameCel(
  timeline: AnimationTimeline,
  frame: number
): AnimationTimeline {
  const newCels = { ...timeline.cels };
  delete newCels[frame];
  return {
    ...timeline,
    cels: newCels,
  };
}

/**
 * Decomposes `timeline.cels` into maximal contiguous cel spans (`startFrame`, `duration`, `layerId`).
 * Adjacent frames referencing the same layer form a single held drawing/cel span.
 */
export function getCelSpans(
  timeline: AnimationTimeline,
  validLayerIds?: ReadonlySet<string>
): AnimationCelSpan[] {
  const spans: AnimationCelSpan[] = [];
  const total = Math.max(0, Math.floor(timeline.totalFrames));

  let active: AnimationCelSpan | null = null;
  for (let f = 0; f < total; f++) {
    const layerId = timeline.cels[f];
    const valid = Boolean(layerId && (!validLayerIds || validLayerIds.has(layerId)));
    if (!valid || !layerId) {
      active = null;
      continue;
    }

    if (active && active.layerId === layerId && active.startFrame + active.duration === f) {
      active.duration += 1;
    } else {
      active = {
        startFrame: f,
        duration: 1,
        layerId,
        celIndex: spans.length + 1,
      };
      spans.push(active);
    }
  }

  return spans;
}

/**
 * Returns the contiguous cel span covering `frame`, or `null` if that frame is empty.
 */
export function getCelSpanAtFrame(
  timeline: AnimationTimeline,
  frame: number,
  validLayerIds?: ReadonlySet<string>
): AnimationCelSpan | null {
  const spans = getCelSpans(timeline, validLayerIds);
  for (const span of spans) {
    if (frame >= span.startFrame && frame < span.startFrame + span.duration) {
      return span;
    }
  }
  return null;
}

function buildCelsRecordFromSpans(
  spans: ReadonlyArray<{ startFrame: number; duration: number; layerId: string }>
): Record<number, string> {
  const nextCels: Record<number, string> = {};
  for (const span of spans) {
    for (let offset = 0; offset < span.duration; offset++) {
      nextCels[span.startFrame + offset] = span.layerId;
    }
  }
  return nextCels;
}

function spansOverlap(aStart: number, aDur: number, bStart: number, bDur: number): boolean {
  return aStart < bStart + bDur && bStart < aStart + aDur;
}

/**
 * Removes the entire contiguous cel span covering `frame` (so deleting a held 3-frame cel
 * deletes all 3 exposure frames cleanly instead of punching a hole in the middle).
 */
export function removeCelSpanAtFrame(
  timeline: AnimationTimeline,
  frame: number,
  validLayerIds?: ReadonlySet<string>
): AnimationTimeline {
  const span = getCelSpanAtFrame(timeline, frame, validLayerIds);
  if (!span) {
    return removeFrameCel(timeline, frame);
  }
  const newCels = { ...timeline.cels };
  for (let f = span.startFrame; f < span.startFrame + span.duration; f++) {
    delete newCels[f];
  }
  return {
    ...timeline,
    cels: newCels,
  };
}

/**
 * Changes the frame count (exposure/hold duration) of the cel span covering `frameInSpan`.
 * - Shrinking trims trailing frames (minimum 1 frame), leaving empty frames for in-betweens
 *   without shifting downstream keyframe timing.
 * - Expanding fills empty frames first and ripple-pushes colliding downstream cels right,
 *   auto-expanding `totalFrames` up to `MAX_ANIMATION_FRAMES` without ever overwriting cels.
 */
export function setCelSpanDuration(
  timeline: AnimationTimeline,
  frameInSpan: number,
  newDuration: number,
  validLayerIds?: ReadonlySet<string>
): AnimationTimeline {
  const spans = getCelSpans(timeline, validLayerIds);
  const targetIdx = spans.findIndex(
    (s) => frameInSpan >= s.startFrame && frameInSpan < s.startFrame + s.duration
  );
  if (targetIdx < 0) return timeline;

  const target = spans[targetIdx];
  const clamped = Math.max(
    1,
    Math.min(MAX_ANIMATION_FRAMES - target.startFrame, Math.floor(newDuration))
  );
  if (!Number.isFinite(clamped) || clamped === target.duration) return timeline;

  const before = spans.slice(0, targetIdx);
  const after = spans.slice(targetIdx + 1);

  if (clamped < target.duration) {
    const updatedSpans = [
      ...before,
      { startFrame: target.startFrame, duration: clamped, layerId: target.layerId },
      ...after,
    ];
    let nextCurrentFrame = timeline.currentFrame;
    if (
      nextCurrentFrame >= target.startFrame + clamped &&
      nextCurrentFrame < target.startFrame + target.duration
    ) {
      nextCurrentFrame = target.startFrame + clamped - 1;
    }
    return {
      ...timeline,
      cels: buildCelsRecordFromSpans(updatedSpans),
      currentFrame: nextCurrentFrame,
    };
  }

  const placeAfter = (endFrame: number) => {
    let cursor = endFrame;
    const placed: Array<{ startFrame: number; duration: number; layerId: string }> = [];
    for (const s of after) {
      const start = Math.max(s.startFrame, cursor);
      placed.push({ startFrame: start, duration: s.duration, layerId: s.layerId });
      cursor = start + s.duration;
    }
    return { placed, maxEnd: cursor };
  };

  let validDuration = clamped;
  let result = placeAfter(target.startFrame + validDuration);
  while (result.maxEnd > MAX_ANIMATION_FRAMES && validDuration > target.duration) {
    validDuration -= 1;
    result = placeAfter(target.startFrame + validDuration);
  }
  if (validDuration === target.duration || result.maxEnd > MAX_ANIMATION_FRAMES) {
    return timeline;
  }

  const updatedSpans = [
    ...before,
    { startFrame: target.startFrame, duration: validDuration, layerId: target.layerId },
    ...result.placed,
  ];
  return {
    ...timeline,
    totalFrames: Math.max(timeline.totalFrames, result.maxEnd),
    cels: buildCelsRecordFromSpans(updatedSpans),
  };
}

/**
 * Rearranges a drawing/cel span to a new position on the timeline without ever overwriting
 * or splitting other drawings:
 * - Dropping onto empty frames places the cel freely at `targetStartFrame` (pose-to-pose timing).
 * - Dropping right onto a contiguous packed sequence shifts intervening cels left to close the gap
 *   and places the moved cel immediately after the target cel.
 * - Dropping onto an occupied cel (left or across a gap) inserts cleanly without splitting cels
 *   and ripple-pushes colliding cels right (auto-expanding `totalFrames` up to `MAX_ANIMATION_FRAMES`).
 */
export function moveCelSpan(
  timeline: AnimationTimeline,
  sourceFrame: number,
  targetStartFrame: number,
  validLayerIds?: ReadonlySet<string>
): AnimationTimeline {
  const spans = getCelSpans(timeline, validLayerIds);
  const srcIdx = spans.findIndex(
    (s) => sourceFrame >= s.startFrame && sourceFrame < s.startFrame + s.duration
  );
  if (srcIdx < 0) return timeline;

  const moving = spans[srcIdx];
  const dur = moving.duration;
  const dest = Math.max(0, Math.min(MAX_ANIMATION_FRAMES - dur, Math.floor(targetStartFrame)));
  if (!Number.isFinite(dest) || dest === moving.startFrame) return timeline;

  const others = spans.filter((_, i) => i !== srcIdx);
  const overlapping = others.filter((s) => spansOverlap(dest, dur, s.startFrame, s.duration));

  // Case 1: Free placement into empty frames
  if (overlapping.length === 0) {
    const placed = [...others, { startFrame: dest, duration: dur, layerId: moving.layerId }].sort(
      (a, b) => a.startFrame - b.startFrame
    );
    return {
      ...timeline,
      totalFrames: Math.max(timeline.totalFrames, dest + dur),
      currentFrame: dest,
      cels: buildCelsRecordFromSpans(placed),
    };
  }

  // Case 2: Moving right onto occupied frames
  if (dest > moving.startFrame) {
    const rightmostHit = overlapping[overlapping.length - 1];
    const betweenAndHit = others.filter(
      (s) => s.startFrame >= moving.startFrame + dur && s.startFrame <= rightmostHit.startFrame
    );
    let expectedStart = moving.startFrame + dur;
    let isContiguousRight = betweenAndHit.length > 0;
    for (const s of betweenAndHit) {
      if (s.startFrame !== expectedStart) {
        isContiguousRight = false;
        break;
      }
      expectedStart = s.startFrame + s.duration;
    }

    if (isContiguousRight) {
      const movedSet = new Set(betweenAndHit.map((s) => s.startFrame));
      const newStart = expectedStart - dur;
      const placed = [
        ...others.map((s) =>
          movedSet.has(s.startFrame)
            ? { startFrame: s.startFrame - dur, duration: s.duration, layerId: s.layerId }
            : { startFrame: s.startFrame, duration: s.duration, layerId: s.layerId }
        ),
        { startFrame: newStart, duration: dur, layerId: moving.layerId },
      ].sort((a, b) => a.startFrame - b.startFrame);

      return {
        ...timeline,
        currentFrame: newStart,
        cels: buildCelsRecordFromSpans(placed),
      };
    }

    // Sparse move right: never split an existing cel span in half
    const enclosing = others.find(
      (s) => dest > s.startFrame && dest < s.startFrame + s.duration
    );
    const insertStart = enclosing ? enclosing.startFrame + enclosing.duration : dest;

    const before = others.filter((s) => s.startFrame + s.duration <= insertStart);
    const after = others.filter((s) => s.startFrame + s.duration > insertStart);
    let cursor = insertStart + dur;
    const pushedAfter: Array<{ startFrame: number; duration: number; layerId: string }> = [];
    for (const s of after) {
      const nextStart = Math.max(s.startFrame, cursor);
      pushedAfter.push({ startFrame: nextStart, duration: s.duration, layerId: s.layerId });
      cursor = nextStart + s.duration;
    }
    if (cursor > MAX_ANIMATION_FRAMES) return timeline;

    const placed = [
      ...before,
      { startFrame: insertStart, duration: dur, layerId: moving.layerId },
      ...pushedAfter,
    ];
    return {
      ...timeline,
      totalFrames: Math.max(timeline.totalFrames, cursor),
      currentFrame: insertStart,
      cels: buildCelsRecordFromSpans(placed),
    };
  }

  // Case 3: Moving left onto occupied frames
  const enclosing = others.find(
    (s) => dest >= s.startFrame && dest < s.startFrame + s.duration
  );
  const insertStart = enclosing ? enclosing.startFrame : dest;

  const before = others.filter((s) => s.startFrame + s.duration <= insertStart);
  const after = others.filter((s) => s.startFrame + s.duration > insertStart);
  let cursor = insertStart + dur;
  const pushedAfter: Array<{ startFrame: number; duration: number; layerId: string }> = [];
  for (const s of after) {
    const nextStart = Math.max(s.startFrame, cursor);
    pushedAfter.push({ startFrame: nextStart, duration: s.duration, layerId: s.layerId });
    cursor = nextStart + s.duration;
  }
  if (cursor > MAX_ANIMATION_FRAMES) return timeline;

  const placed = [
    ...before,
    { startFrame: insertStart, duration: dur, layerId: moving.layerId },
    ...pushedAfter,
  ];
  return {
    ...timeline,
    totalFrames: Math.max(timeline.totalFrames, cursor),
    currentFrame: insertStart,
    cels: buildCelsRecordFromSpans(placed),
  };
}

/**
 * Nudges or swaps the cel span covering `sourceFrame` one step earlier (`-1`) or later (`+1`).
 * Moves 1 frame across empty gaps, or cleanly swaps order past adjacent cels of any duration.
 */
export function nudgeCelSpan(
  timeline: AnimationTimeline,
  sourceFrame: number,
  direction: -1 | 1,
  validLayerIds?: ReadonlySet<string>
): AnimationTimeline {
  const span = getCelSpanAtFrame(timeline, sourceFrame, validLayerIds);
  if (!span) return timeline;
  const maxStart = Math.max(0, timeline.totalFrames - span.duration);
  const targetStart = span.startFrame + direction;
  if (targetStart < 0 || targetStart > maxStart) return timeline;
  return moveCelSpan(timeline, span.startFrame, targetStart, validLayerIds);
}

function rippleInsertSpanAt(
  spans: ReadonlyArray<AnimationCelSpan>,
  insertStart: number,
  duration: number,
  newLayerId: string
): { spans: Array<{ startFrame: number; duration: number; layerId: string }>; maxEnd: number } | null {
  if (insertStart < 0 || duration < 1 || insertStart + duration > MAX_ANIMATION_FRAMES) {
    return null;
  }

  const before = spans
    .filter((s) => s.startFrame + s.duration <= insertStart)
    .map((s) => ({ startFrame: s.startFrame, duration: s.duration, layerId: s.layerId }));
  const after = spans.filter((s) => s.startFrame >= insertStart);

  let cursor = insertStart + duration;
  const pushedAfter: Array<{ startFrame: number; duration: number; layerId: string }> = [];
  for (const s of after) {
    const nextStart = Math.max(s.startFrame, cursor);
    pushedAfter.push({ startFrame: nextStart, duration: s.duration, layerId: s.layerId });
    cursor = nextStart + s.duration;
  }
  if (cursor > MAX_ANIMATION_FRAMES) {
    return null;
  }

  return {
    spans: [
      ...before,
      { startFrame: insertStart, duration, layerId: newLayerId },
      ...pushedAfter,
    ],
    maxEnd: cursor,
  };
}

/**
 * Inserts a new cel directly at the playhead (`frameIndex`) so animators never have to drag
 * newly created cels back from the end of the timeline:
 * - On an empty frame: places a 1-frame cel right at `frameIndex`.
 * - Strictly inside a multi-frame cel: splits that cel at `frameIndex` so the new cel takes
 *   the trailing frames without shifting downstream timing.
 * - At the start of an existing cel: inserts a 1-frame cel at `frameIndex` and ripple-pushes
 *   colliding downstream cels right (absorbing gaps, capped at `MAX_ANIMATION_FRAMES`).
 */
export function insertCelAtPlayhead(
  timeline: AnimationTimeline,
  frameIndex: number,
  newLayerId: string,
  validLayerIds?: ReadonlySet<string>
): CelInsertResult | null {
  const targetFrame = Math.max(0, Math.min(MAX_ANIMATION_FRAMES - 1, Math.floor(frameIndex)));
  const spans = getCelSpans(timeline, validLayerIds);
  const enclosingIdx = spans.findIndex(
    (s) => targetFrame >= s.startFrame && targetFrame < s.startFrame + s.duration
  );

  // Playhead strictly inside a multi-frame cel -> split in-place at playhead
  if (enclosingIdx >= 0 && targetFrame > spans[enclosingIdx].startFrame) {
    const target = spans[enclosingIdx];
    const leftDuration = targetFrame - target.startFrame;
    const rightDuration = target.startFrame + target.duration - targetFrame;
    const updatedSpans = [
      ...spans.slice(0, enclosingIdx).map((s) => ({
        startFrame: s.startFrame,
        duration: s.duration,
        layerId: s.layerId,
      })),
      { startFrame: target.startFrame, duration: leftDuration, layerId: target.layerId },
      { startFrame: targetFrame, duration: rightDuration, layerId: newLayerId },
      ...spans.slice(enclosingIdx + 1).map((s) => ({
        startFrame: s.startFrame,
        duration: s.duration,
        layerId: s.layerId,
      })),
    ];
    return {
      timeline: {
        ...timeline,
        currentFrame: targetFrame,
        cels: buildCelsRecordFromSpans(updatedSpans),
      },
      insertedStartFrame: targetFrame,
      insertedDuration: rightDuration,
      wasSplit: true,
    };
  }

  // Empty frame or start of an existing cel -> insert 1f cel right at playhead
  const inserted = rippleInsertSpanAt(spans, targetFrame, 1, newLayerId);
  if (!inserted) return null;

  return {
    timeline: {
      ...timeline,
      totalFrames: Math.max(timeline.totalFrames, inserted.maxEnd),
      currentFrame: targetFrame,
      cels: buildCelsRecordFromSpans(inserted.spans),
    },
    insertedStartFrame: targetFrame,
    insertedDuration: 1,
    wasSplit: false,
  };
}

/**
 * Computes which Add / Split / Duplicate cel menu actions are currently valid for `targetFrame`.
 */
export function getCelInsertAvailability(
  timeline: AnimationTimeline,
  targetFrame: number,
  validLayerIds?: ReadonlySet<string>
): CelInsertAvailability {
  const spans = getCelSpans(timeline, validLayerIds);
  const targetIdx = spans.findIndex(
    (s) => targetFrame >= s.startFrame && targetFrame < s.startFrame + s.duration
  );
  if (targetIdx < 0) {
    return {
      hasTargetSpan: false,
      canAddAfter: false,
      canSplitHalfway: false,
      canSplitAtCurrentFrame: false,
      canDuplicateAfter: false,
      canDuplicateSplitHalfway: false,
      canDuplicateSplitAtCurrentFrame: false,
    };
  }

  const span = spans[targetIdx];
  const insertAfterStart = span.startFrame + span.duration;
  const canAfter = rippleInsertSpanAt(spans, insertAfterStart, 1, '__probe__') !== null;
  const canSplitHalfway = span.duration >= 2;
  const canSplitAtCurrentFrame =
    span.duration >= 2 &&
    timeline.currentFrame > span.startFrame &&
    timeline.currentFrame < span.startFrame + span.duration;

  return {
    hasTargetSpan: true,
    canAddAfter: canAfter,
    canSplitHalfway,
    canSplitAtCurrentFrame,
    canDuplicateAfter: canAfter,
    canDuplicateSplitHalfway: canSplitHalfway,
    canDuplicateSplitAtCurrentFrame: canSplitAtCurrentFrame,
  };
}

/**
 * Applies one of the six Add / Split / Duplicate cel operations relative to the cel span at `targetFrame`.
 * The caller supplies `newLayerId` (either a fresh blank layer for `add-*` or a duplicated copy of
 * the target cel's layer for `duplicate-*`).
 */
export function applyCelInsertAction(
  timeline: AnimationTimeline,
  targetFrame: number,
  mode: AnimationCelInsertMode,
  newLayerId: string,
  validLayerIds?: ReadonlySet<string>
): CelInsertResult | null {
  const spans = getCelSpans(timeline, validLayerIds);
  const targetIdx = spans.findIndex(
    (s) => targetFrame >= s.startFrame && targetFrame < s.startFrame + s.duration
  );
  if (targetIdx < 0) return null;

  const span = spans[targetIdx];

  if (mode === 'add-after' || mode === 'duplicate-after') {
    const insertStart = span.startFrame + span.duration;
    const inserted = rippleInsertSpanAt(spans, insertStart, 1, newLayerId);
    if (!inserted) return null;
    return {
      timeline: {
        ...timeline,
        totalFrames: Math.max(timeline.totalFrames, inserted.maxEnd),
        currentFrame: insertStart,
        cels: buildCelsRecordFromSpans(inserted.spans),
      },
      insertedStartFrame: insertStart,
      insertedDuration: 1,
      wasSplit: false,
    };
  }

  if (mode === 'add-split-halfway' || mode === 'duplicate-split-halfway') {
    if (span.duration < 2) return null;
    const leftDuration = Math.floor(span.duration / 2);
    const rightDuration = span.duration - leftDuration;
    const insertedStart = span.startFrame + leftDuration;
    const updatedSpans = [
      ...spans.slice(0, targetIdx).map((s) => ({
        startFrame: s.startFrame,
        duration: s.duration,
        layerId: s.layerId,
      })),
      { startFrame: span.startFrame, duration: leftDuration, layerId: span.layerId },
      { startFrame: insertedStart, duration: rightDuration, layerId: newLayerId },
      ...spans.slice(targetIdx + 1).map((s) => ({
        startFrame: s.startFrame,
        duration: s.duration,
        layerId: s.layerId,
      })),
    ];
    return {
      timeline: {
        ...timeline,
        currentFrame: insertedStart,
        cels: buildCelsRecordFromSpans(updatedSpans),
      },
      insertedStartFrame: insertedStart,
      insertedDuration: rightDuration,
      wasSplit: true,
    };
  }

  // 'add-split-current' | 'duplicate-split-current'
  const splitFrame = timeline.currentFrame;
  if (
    span.duration < 2 ||
    splitFrame <= span.startFrame ||
    splitFrame >= span.startFrame + span.duration
  ) {
    return null;
  }
  const leftDuration = splitFrame - span.startFrame;
  const rightDuration = span.startFrame + span.duration - splitFrame;
  const updatedSpans = [
    ...spans.slice(0, targetIdx).map((s) => ({
      startFrame: s.startFrame,
      duration: s.duration,
      layerId: s.layerId,
    })),
    { startFrame: span.startFrame, duration: leftDuration, layerId: span.layerId },
    { startFrame: splitFrame, duration: rightDuration, layerId: newLayerId },
    ...spans.slice(targetIdx + 1).map((s) => ({
      startFrame: s.startFrame,
      duration: s.duration,
      layerId: s.layerId,
    })),
  ];
  return {
    timeline: {
      ...timeline,
      currentFrame: splitFrame,
      cels: buildCelsRecordFromSpans(updatedSpans),
    },
    insertedStartFrame: splitFrame,
    insertedDuration: rightDuration,
    wasSplit: true,
  };
}

/**
 * Returns every cel span intersecting the inclusive frame range `[min(frameA, frameB), max(frameA, frameB)]`.
 */
export function getCelSpansInFrameRange(
  timeline: AnimationTimeline,
  frameA: number,
  frameB: number,
  validLayerIds?: ReadonlySet<string>
): AnimationCelSpan[] {
  const lo = Math.min(Math.floor(frameA), Math.floor(frameB));
  const hi = Math.max(Math.floor(frameA), Math.floor(frameB));
  return getCelSpans(timeline, validLayerIds).filter(
    (s) => s.startFrame <= hi && s.startFrame + s.duration - 1 >= lo
  );
}

function layoutBatchSpans(
  spans: ReadonlyArray<AnimationCelSpan>,
  durations: ReadonlyArray<number>
): { placed: Array<{ startFrame: number; duration: number; layerId: string }>; maxEnd: number } {
  const placed: Array<{ startFrame: number; duration: number; layerId: string }> = [];
  let cursor = 0;

  for (let i = 0; i < spans.length; i++) {
    const s = spans[i];
    const dur = durations[i];
    let nextStart: number;
    if (i === 0) {
      nextStart = s.startFrame;
    } else {
      const prevOrigEnd = spans[i - 1].startFrame + spans[i - 1].duration;
      const origGap = s.startFrame - prevOrigEnd;
      const prevShiftedLeft = cursor < prevOrigEnd;
      if (origGap === 0 && prevShiftedLeft) {
        // Keep contiguous spans tightly packed when shrinking multiple cels
        nextStart = cursor;
      } else {
        nextStart = Math.max(s.startFrame, cursor);
      }
    }
    placed.push({ startFrame: nextStart, duration: dur, layerId: s.layerId });
    cursor = nextStart + dur;
  }

  return { placed, maxEnd: cursor };
}

function finalizeBatchDurationResult(
  timeline: AnimationTimeline,
  spans: ReadonlyArray<AnimationCelSpan>,
  selectedIndices: ReadonlyArray<number>,
  placed: ReadonlyArray<{ startFrame: number; duration: number; layerId: string }>,
  maxEnd: number
): BatchCelDurationResult {
  const nextTotalFrames = Math.max(timeline.totalFrames, maxEnd);
  const activeSpanIdx = spans.findIndex(
    (s) => timeline.currentFrame >= s.startFrame && timeline.currentFrame < s.startFrame + s.duration
  );
  let nextCurrentFrame = timeline.currentFrame;
  if (activeSpanIdx >= 0) {
    const orig = spans[activeSpanIdx];
    const moved = placed[activeSpanIdx];
    const relOffset = timeline.currentFrame - orig.startFrame;
    nextCurrentFrame = moved.startFrame + Math.min(relOffset, moved.duration - 1);
  }
  nextCurrentFrame = Math.max(0, Math.min(nextTotalFrames - 1, nextCurrentFrame));

  return {
    timeline: {
      ...timeline,
      totalFrames: nextTotalFrames,
      currentFrame: nextCurrentFrame,
      cels: buildCelsRecordFromSpans(placed),
    },
    selectedStartFrames: selectedIndices.map((idx) => placed[idx].startFrame),
  };
}

/**
 * Simultaneously adds or removes `delta` frames on all selected cel spans (`selectedStartFrames`).
 * Returns the updated timeline plus the remapped `selectedStartFrames` so repeated batch edits
 * stay locked onto the same cels as their timeline positions shift.
 */
export function adjustCelSpansDuration(
  timeline: AnimationTimeline,
  selectedStartFrames: ReadonlyArray<number>,
  delta: number,
  validLayerIds?: ReadonlySet<string>
): BatchCelDurationResult {
  const spans = getCelSpans(timeline, validLayerIds);
  const selectedSet = new Set(selectedStartFrames);
  const selectedIndices = spans
    .map((s, idx) => (selectedSet.has(s.startFrame) ? idx : -1))
    .filter((idx) => idx >= 0);

  const normalizedSelection = selectedIndices.map((idx) => spans[idx].startFrame);
  const step = Math.trunc(delta);
  if (selectedIndices.length === 0 || !Number.isFinite(step) || step === 0) {
    return { timeline, selectedStartFrames: normalizedSelection };
  }

  // Single selected cel matches exact single-cel duration semantics
  if (selectedIndices.length === 1) {
    const target = spans[selectedIndices[0]];
    const nextTl = setCelSpanDuration(
      timeline,
      target.startFrame,
      target.duration + step,
      validLayerIds
    );
    return { timeline: nextTl, selectedStartFrames: [target.startFrame] };
  }

  const selectedIndexSet = new Set(selectedIndices);

  if (step > 0) {
    // Try full positive delta first, clamping down if hitting MAX_ANIMATION_FRAMES
    for (let d = step; d >= 1; d--) {
      const durations = spans.map((s, idx) =>
        selectedIndexSet.has(idx) ? s.duration + d : s.duration
      );
      const { placed, maxEnd } = layoutBatchSpans(spans, durations);
      if (maxEnd <= MAX_ANIMATION_FRAMES) {
        return finalizeBatchDurationResult(timeline, spans, selectedIndices, placed, maxEnd);
      }
    }
    return { timeline, selectedStartFrames: normalizedSelection };
  }

  // Negative delta (shrink selected cels down to min 1 frame each)
  const durations = spans.map((s, idx) =>
    selectedIndexSet.has(idx) ? Math.max(1, s.duration + step) : s.duration
  );
  const anyChanged = durations.some((d, idx) => d !== spans[idx].duration);
  if (!anyChanged) {
    return { timeline, selectedStartFrames: normalizedSelection };
  }
  const { placed, maxEnd } = layoutBatchSpans(spans, durations);
  return finalizeBatchDurationResult(timeline, spans, selectedIndices, placed, maxEnd);
}

/**
 * Simultaneously sets every selected cel span (`selectedStartFrames`) to an explicit frame count (`newDuration >= 1`).
 */
export function setCelSpansDuration(
  timeline: AnimationTimeline,
  selectedStartFrames: ReadonlyArray<number>,
  newDuration: number,
  validLayerIds?: ReadonlySet<string>
): BatchCelDurationResult {
  const spans = getCelSpans(timeline, validLayerIds);
  const selectedSet = new Set(selectedStartFrames);
  const selectedIndices = spans
    .map((s, idx) => (selectedSet.has(s.startFrame) ? idx : -1))
    .filter((idx) => idx >= 0);

  const normalizedSelection = selectedIndices.map((idx) => spans[idx].startFrame);
  const target = Math.floor(newDuration);
  if (selectedIndices.length === 0 || !Number.isFinite(target) || target < 1) {
    return { timeline, selectedStartFrames: normalizedSelection };
  }

  if (selectedIndices.length === 1) {
    const span = spans[selectedIndices[0]];
    const nextTl = setCelSpanDuration(timeline, span.startFrame, target, validLayerIds);
    return { timeline: nextTl, selectedStartFrames: [span.startFrame] };
  }

  const selectedIndexSet = new Set(selectedIndices);
  const clampedTarget = Math.min(MAX_ANIMATION_FRAMES, target);
  const exactDurations = spans.map((s, idx) => (selectedIndexSet.has(idx) ? clampedTarget : s.duration));
  if (!exactDurations.some((d, idx) => d !== spans[idx].duration)) {
    return { timeline, selectedStartFrames: normalizedSelection };
  }
  const exactLayout = layoutBatchSpans(spans, exactDurations);
  if (exactLayout.maxEnd <= MAX_ANIMATION_FRAMES) {
    return finalizeBatchDurationResult(
      timeline,
      spans,
      selectedIndices,
      exactLayout.placed,
      exactLayout.maxEnd
    );
  }

  // Exact target overflowed MAX_ANIMATION_FRAMES: clamp down without shrinking any selected cel
  const minSafeCandidate = Math.max(...selectedIndices.map((idx) => spans[idx].duration));
  for (let candidate = clampedTarget - 1; candidate >= minSafeCandidate; candidate--) {
    const durations = spans.map((s, idx) => (selectedIndexSet.has(idx) ? candidate : s.duration));
    if (!durations.some((d, idx) => d !== spans[idx].duration)) {
      return { timeline, selectedStartFrames: normalizedSelection };
    }
    const { placed, maxEnd } = layoutBatchSpans(spans, durations);
    if (maxEnd <= MAX_ANIMATION_FRAMES) {
      return finalizeBatchDurationResult(timeline, spans, selectedIndices, placed, maxEnd);
    }
  }

  return { timeline, selectedStartFrames: normalizedSelection };
}

/**
 * Calculates prior and upcoming onion skin frames with progressive opacity falloff.
 *
 * - Automatically hidden while the timeline is playing (`timeline.isPlaying`).
 * - Respects `prevFrames = 0` and `nextFrames = 0` accurately.
 * - Scans across empty frame gaps (e.g. animating on 2s/3s) to locate up to `prevFrames`
 *   distinct prior cels and `nextFrames` distinct upcoming cels, skipping the current cel
 *   and any deleted/missing layer IDs.
 * - Orders ghosts farthest-to-closest per direction so closer frames composite cleanly
 *   on top of farther, fainter ghosts.
 */
export function getOnionSkinFrames(
  timeline: AnimationTimeline,
  validLayerIds?: ReadonlySet<string>
): OnionSkinFrameInfo[] {
  const { onionSkin, currentFrame, cels } = timeline;
  if (!onionSkin || !onionSkin.enabled || timeline.isPlaying) return [];

  const currentCelId = cels[currentFrame] ?? null;
  const baseOpacity =
    typeof onionSkin.opacity === 'number' && Number.isFinite(onionSkin.opacity)
      ? Math.max(0.05, Math.min(1, onionSkin.opacity))
      : 0.35;

  const isUsableCel = (layerId: string | undefined): layerId is string => {
    if (!layerId) return false;
    if (currentCelId && layerId === currentCelId) return false;
    if (validLayerIds && !validLayerIds.has(layerId)) return false;
    return true;
  };

  const prevCount =
    typeof onionSkin.prevFrames === 'number' && Number.isFinite(onionSkin.prevFrames)
      ? Math.max(0, Math.min(12, Math.floor(onionSkin.prevFrames)))
      : 2;
  const prevFramesFound: OnionSkinFrameInfo[] = [];
  const seenPrevLayers = new Set<string>();
  if (prevCount > 0) {
    let step = 0;
    for (let f = currentFrame - 1; f >= 0 && step < prevCount; f--) {
      const layerId = cels[f];
      if (!isUsableCel(layerId) || seenPrevLayers.has(layerId)) continue;
      seenPrevLayers.add(layerId);
      step += 1;
      const falloff = 1 - (step - 1) / prevCount;
      prevFramesFound.push({
        frame: f,
        layerId,
        tint: onionSkin.prevTint || '#00bcd4',
        opacity: Math.max(0.05, baseOpacity * falloff),
        direction: 'prev',
      });
    }
  }

  const nextCount =
    typeof onionSkin.nextFrames === 'number' && Number.isFinite(onionSkin.nextFrames)
      ? Math.max(0, Math.min(12, Math.floor(onionSkin.nextFrames)))
      : 2;
  const nextFramesFound: OnionSkinFrameInfo[] = [];
  const seenNextLayers = new Set<string>();
  if (nextCount > 0) {
    let step = 0;
    for (let f = currentFrame + 1; f < timeline.totalFrames && step < nextCount; f++) {
      const layerId = cels[f];
      if (!isUsableCel(layerId) || seenNextLayers.has(layerId) || seenPrevLayers.has(layerId)) {
        continue;
      }
      seenNextLayers.add(layerId);
      step += 1;
      const falloff = 1 - (step - 1) / nextCount;
      nextFramesFound.push({
        frame: f,
        layerId,
        tint: onionSkin.nextTint || '#ec4899',
        opacity: Math.max(0.05, baseOpacity * falloff),
        direction: 'next',
      });
    }
  }

  // Composite farthest-to-closest so closer ghosts sit cleanly over farther ones.
  prevFramesFound.reverse();
  nextFramesFound.reverse();
  return [...prevFramesFound, ...nextFramesFound];
}

/**
 * Builds per-layer visibility overrides so only the active frame's cel is visible during render/export.
 */
export function buildCelVisibilityOverrides(
  timeline: AnimationTimeline,
  frameIndex: number,
  validLayerIds?: ReadonlySet<string>
): Record<string, boolean> {
  const overrides: Record<string, boolean> = {};
  const activeCelId = timeline.cels[frameIndex];
  for (const celLayerId of Object.values(timeline.cels)) {
    if (!celLayerId) continue;
    if (validLayerIds && !validLayerIds.has(celLayerId)) continue;
    overrides[celLayerId] = celLayerId === activeCelId;
  }
  return overrides;
}

export async function saveAnimationBlob(
  blob: Blob,
  filename: string
): Promise<SaveFileDialogResult> {
  const dotIdx = filename.lastIndexOf('.');
  const ext = dotIdx >= 0 ? filename.slice(dotIdx).toLowerCase() : '.gif';
  const description =
    ext === '.gif'
      ? 'GIF Animation'
      : ext === '.png'
        ? 'Animated PNG (APNG)'
        : ext === '.mp4'
          ? 'MP4 Video'
          : ext === '.webm'
            ? 'WebM Video'
            : ext === '.zip'
              ? 'PNG Sequence Archive'
              : 'Animation File';

  return saveFileWithDialog({
    data: blob,
    suggestedName: filename,
    mimeType: blob.type || 'application/octet-stream',
    description,
    extensions: [ext],
    category: 'animation',
    title: 'Save Animation As',
  });
}

export function downloadBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/**
 * Zero-canvas Export Pipeline: renders each frame directly via Rust DX12 compositor into PNG bytes and zips them.
 */
export async function exportAnimationToPngZip(
  timeline: AnimationTimeline,
  _layers: LayerItem[],
  _dimensions: { width: number; height: number },
  onProgress?: (current: number, total: number) => void,
  docId?: string | null
): Promise<Blob> {
  const files: Record<string, Uint8Array> = {};
  const total = timeline.totalFrames;

  for (let f = 0; f < total; f++) {
    onProgress?.(f + 1, total);
    const pngBytes = await exportNativeDocumentImage({
      docId: docId ?? null,
      format: 'png',
      options: {
        celVisibilityOverrides: buildCelVisibilityOverrides(timeline, f),
      },
    });
    if (!pngBytes) {
      throw new Error('Native animation export requires the Windows desktop Rust engine.');
    }
    const pad = String(f + 1).padStart(4, '0');
    files[`frame_${pad}.png`] = pngBytes;
  }

  const zipped = zipSync(files, { level: 0 });
  return new Blob([zipped as BlobPart], { type: 'application/zip' });
}

/**
 * Export Pipeline: renders downscaled animation frames on Rust DX12 and encodes WebM/MP4 via MediaRecorder.
 */
export async function exportAnimationToVideo(
  timeline: AnimationTimeline,
  _layers: LayerItem[],
  dimensions: { width: number; height: number },
  onProgress?: (current: number, total: number) => void,
  docId?: string | null
): Promise<Blob> {
  const { fps, totalFrames } = timeline;
  const safeFps = Math.max(1, Number.isFinite(fps) ? fps : 12);
  const safeTotalFrames = Math.max(0, Number.isFinite(totalFrames) ? Math.floor(totalFrames) : 0);
  const maxDim = Math.min(1920, Math.max(1, dimensions.width, dimensions.height));
  const scale = Math.min(1, maxDim / Math.max(1, dimensions.width, dimensions.height));
  const targetW = Math.max(2, Math.round(dimensions.width * scale));
  const targetH = Math.max(2, Math.round(dimensions.height * scale));

  const canvas = document.createElement('canvas');
  canvas.width = targetW;
  canvas.height = targetH;
  const ctx = canvas.getContext('2d');
  if (!ctx) {
    canvas.width = 0;
    canvas.height = 0;
    throw new Error('Failed to create 2D context for animation video export.');
  }
  const stream = canvas.captureStream(safeFps);

  const preferredTypes = [
    'video/webm;codecs=vp9',
    'video/webm;codecs=vp8',
    'video/webm',
    'video/mp4',
  ];
  const mimeType = preferredTypes.find((t) => MediaRecorder.isTypeSupported(t)) || 'video/webm';

  const recorder = new MediaRecorder(stream, {
    mimeType,
    videoBitsPerSecond: 8000000,
  });

  const chunks: Blob[] = [];
  recorder.ondataavailable = (e) => {
    if (e.data && e.data.size > 0) chunks.push(e.data);
  };

  const delayMs = 1000 / safeFps;

  return new Promise<Blob>((resolve, reject) => {
    let settled = false;
    let frameTimer: ReturnType<typeof setTimeout> | null = null;
    const cleanupResources = () => {
      if (frameTimer !== null) {
        clearTimeout(frameTimer);
        frameTimer = null;
      }
      stream.getTracks().forEach((t) => {
        try {
          t.stop();
        } catch {
          // Ignore track stop errors
        }
      });
      canvas.width = 0;
      canvas.height = 0;
    };

    recorder.onstop = () => {
      cleanupResources();
      if (!settled) {
        settled = true;
        resolve(new Blob(chunks, { type: mimeType }));
      }
    };
    recorder.onerror = (e) => {
      cleanupResources();
      if (!settled) {
        settled = true;
        reject(e);
      }
    };

    recorder.start();

    let frame = 0;
    const renderNext = async () => {
      frameTimer = null;
      if (settled) return;
      try {
        if (frame >= safeTotalFrames) {
          if (recorder.state !== 'inactive') {
            recorder.stop();
          }
          return;
        }

        onProgress?.(frame + 1, safeTotalFrames);
        const flat = await flattenNativeDocument(docId ?? null, {
          maxDim,
          celVisibilityOverrides: buildCelVisibilityOverrides(timeline, frame),
        });
        if (settled) return;
        ctx.clearRect(0, 0, canvas.width, canvas.height);
        if (flat) {
          if (canvas.width !== flat.width) canvas.width = flat.width;
          if (canvas.height !== flat.height) canvas.height = flat.height;
          ctx.putImageData(new ImageData(flat.rgba, flat.width, flat.height), 0, 0);
        }

        frame++;
        if (!settled) {
          frameTimer = setTimeout(() => void renderNext(), delayMs);
        }
      } catch (err) {
        try {
          if (recorder.state !== 'inactive') {
            recorder.stop();
          }
        } catch {
          // Ignore stop errors after failure
        }
        cleanupResources();
        if (!settled) {
          settled = true;
          reject(err);
        }
      }
    };

    void renderNext();
  });
}

/**
 * Streaming zero-canvas Animated GIF89a Encoder consuming one downscaled RGBA8 frame at a time
 * from Rust DX12 and emitting compact `Uint8Array` chunks directly (eliminating multi-GB V8 OOM
 * from buffering all RGBA frames + boxed `number[]` output).
 */
export async function exportAnimationToGif(
  timeline: AnimationTimeline,
  _layers: LayerItem[],
  dimensions: { width: number; height: number },
  onProgress?: (current: number, total: number) => void,
  docId?: string | null
): Promise<Blob> {
  const { fps, totalFrames } = timeline;
  const safeFps = Math.max(1, Number.isFinite(fps) ? fps : 12);
  const safeTotalFrames = Math.max(0, Number.isFinite(totalFrames) ? Math.floor(totalFrames) : 0);
  const maxDim = Math.min(1280, Math.max(1, dimensions.width, dimensions.height));
  const delayCentisecs = Math.max(2, Math.round(100 / safeFps));

  const gifChunks: Uint8Array[] = [];
  let headerWritten = false;
  let canvasWidth = Math.min(1280, Math.max(1, dimensions.width));
  let canvasHeight = Math.max(
    1,
    Math.round((canvasWidth / Math.max(1, dimensions.width)) * dimensions.height)
  );

  const writeHeader = (w: number, h: number) => {
    const hdr = new Uint8Array(13 + 19);
    // GIF89a + Logical Screen Descriptor
    hdr[0] = 0x47; hdr[1] = 0x49; hdr[2] = 0x46; hdr[3] = 0x38; hdr[4] = 0x39; hdr[5] = 0x61;
    hdr[6] = w & 0xff; hdr[7] = (w >> 8) & 0xff;
    hdr[8] = h & 0xff; hdr[9] = (h >> 8) & 0xff;
    hdr[10] = 0x70; hdr[11] = 0x00; hdr[12] = 0x00;
    // NETSCAPE2.0 loop extension
    hdr[13] = 0x21; hdr[14] = 0xff; hdr[15] = 0x0b;
    hdr[16] = 0x4e; hdr[17] = 0x45; hdr[18] = 0x54; hdr[19] = 0x53; hdr[20] = 0x43;
    hdr[21] = 0x41; hdr[22] = 0x50; hdr[23] = 0x45; hdr[24] = 0x32; hdr[25] = 0x2e; hdr[26] = 0x30;
    hdr[27] = 0x03; hdr[28] = 0x01;
    const loopCount = timeline.loop === false ? 1 : 0;
    hdr[29] = loopCount & 0xff; hdr[30] = (loopCount >> 8) & 0xff;
    hdr[31] = 0x00;
    gifChunks.push(hdr);
    headerWritten = true;
  };

  // Reusable per-frame scratch buffers to minimize GC churn across 240+ frames
  let indexedPixels = new Uint8Array(0);
  const paletteRgb = new Uint8Array(127 * 3);
  const colorMap = new Map<number, number>();
  const minCodeSize = 7;
  const clearCode = 1 << minCodeSize;
  const eoiCode = clearCode + 1;

  for (let f = 0; f < safeTotalFrames; f++) {
    onProgress?.(f + 1, safeTotalFrames);
    const flat = await flattenNativeDocument(docId ?? null, {
      maxDim,
      celVisibilityOverrides: buildCelVisibilityOverrides(timeline, f),
    });
    if (!flat) {
      throw new Error('Native GIF export requires the Windows desktop Rust engine.');
    }

    if (!headerWritten) {
      canvasWidth = Math.max(1, flat.width);
      canvasHeight = Math.max(1, flat.height);
      writeHeader(canvasWidth, canvasHeight);
    }

    const fw = Math.max(1, flat.width);
    const fh = Math.max(1, flat.height);
    const pixelCount = fw * fh;
    if (indexedPixels.length !== pixelCount) {
      indexedPixels = new Uint8Array(pixelCount);
    }
    paletteRgb.fill(0);
    colorMap.clear();
    let paletteLen = 0;

    const pixels = flat.rgba;
    for (let i = 0; i < pixelCount; i++) {
      const p4 = i << 2;
      const a = pixels[p4 + 3];
      if (a < 128) {
        indexedPixels[i] = 0;
        continue;
      }
      const r = pixels[p4] & 0xe0;
      const g = pixels[p4 + 1] & 0xe0;
      const b = pixels[p4 + 2] & 0xc0;
      const key = (r << 16) | (g << 8) | b;
      let colorIdx = colorMap.get(key);
      if (colorIdx === undefined) {
        if (paletteLen < 127) {
          const p3 = paletteLen * 3;
          paletteRgb[p3] = r;
          paletteRgb[p3 + 1] = g;
          paletteRgb[p3 + 2] = b;
          paletteLen += 1;
          colorIdx = paletteLen;
          colorMap.set(key, colorIdx);
        } else {
          colorIdx = 1;
        }
      }
      indexedPixels[i] = colorIdx;
    }

    // Exact frame byte size: GCE(8) + Desc(10) + LCT(384) + MinCode(1) + SubBlocks + EOI(3)
    const numBlocks = Math.ceil(pixelCount / 125);
    const frameBytes = new Uint8Array(8 + 10 + 384 + 1 + numBlocks * 2 + pixelCount + 3);
    let p = 0;

    // Graphic Control Extension
    frameBytes[p++] = 0x21; frameBytes[p++] = 0xf9; frameBytes[p++] = 0x04; frameBytes[p++] = 0x09;
    frameBytes[p++] = delayCentisecs & 0xff; frameBytes[p++] = (delayCentisecs >> 8) & 0xff;
    frameBytes[p++] = 0x00; frameBytes[p++] = 0x00;

    // Image Descriptor
    frameBytes[p++] = 0x2c; frameBytes[p++] = 0x00; frameBytes[p++] = 0x00; frameBytes[p++] = 0x00; frameBytes[p++] = 0x00;
    frameBytes[p++] = fw & 0xff; frameBytes[p++] = (fw >> 8) & 0xff;
    frameBytes[p++] = fh & 0xff; frameBytes[p++] = (fh >> 8) & 0xff;
    frameBytes[p++] = 0x86; // Local color table flag, 128 entries

    // Local Color Table: index 0 transparent (0,0,0), indices 1..127 from paletteRgb
    frameBytes[p++] = 0; frameBytes[p++] = 0; frameBytes[p++] = 0;
    frameBytes.set(paletteRgb, p);
    p += 127 * 3;

    // Uncompressed LZW stream (clear code every <=125 symbols)
    frameBytes[p++] = minCodeSize;
    let offset = 0;
    while (offset < pixelCount) {
      const blockSize = Math.min(125, pixelCount - offset);
      frameBytes[p++] = blockSize + 1;
      frameBytes[p++] = clearCode;
      frameBytes.set(indexedPixels.subarray(offset, offset + blockSize), p);
      p += blockSize;
      offset += blockSize;
    }
    frameBytes[p++] = 0x01;
    frameBytes[p++] = eoiCode;
    frameBytes[p++] = 0x00;

    gifChunks.push(frameBytes);
  }

  if (!headerWritten) {
    writeHeader(canvasWidth, canvasHeight);
  }
  gifChunks.push(new Uint8Array([0x3b]));
  return new Blob(gifChunks as BlobPart[], { type: 'image/gif' });
}

/**
 * Streaming zero-canvas Animated PNG (APNG) exporter consuming one PNG frame at a time
 * directly from Rust DX12 without retaining all raw PNG buffers or copying final output twice.
 */
export async function exportAnimationToApng(
  timeline: AnimationTimeline,
  _layers: LayerItem[],
  dimensions: { width: number; height: number },
  onProgress?: (current: number, total: number) => void,
  docId?: string | null
): Promise<Blob> {
  const { fps, totalFrames } = timeline;
  const safeFps = Math.max(1, Number.isFinite(fps) ? fps : 12);
  const numFrames = Math.max(0, Number.isFinite(totalFrames) ? Math.floor(totalFrames) : 0);
  if (numFrames === 0) {
    throw new Error('Cannot export an APNG with 0 frames.');
  }

  const crcTable = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    crcTable[n] = c;
  }
  const computeCrc = (type: string, data: Uint8Array): number => {
    let crc = 0xffffffff;
    for (let i = 0; i < 4; i++) crc = crcTable[(crc ^ type.charCodeAt(i)) & 0xff] ^ (crc >>> 8);
    for (let i = 0; i < data.length; i++) crc = crcTable[(crc ^ data[i]) & 0xff] ^ (crc >>> 8);
    return (crc ^ 0xffffffff) >>> 0;
  };

  const createChunk = (type: string, data: Uint8Array): Uint8Array => {
    const chunk = new Uint8Array(4 + 4 + data.length + 4);
    const dv = new DataView(chunk.buffer);
    dv.setUint32(0, data.length);
    for (let i = 0; i < 4; i++) chunk[4 + i] = type.charCodeAt(i);
    chunk.set(data, 8);
    dv.setUint32(8 + data.length, computeCrc(type, data));
    return chunk;
  };

  const createFctlChunk = (seqNum: number, w: number, h: number): Uint8Array => {
    const fctl = new Uint8Array(26);
    const dv = new DataView(fctl.buffer);
    dv.setUint32(0, seqNum);
    dv.setUint32(4, w);
    dv.setUint32(8, h);
    dv.setUint32(12, 0);
    dv.setUint32(16, 0);
    dv.setUint16(20, 1);
    dv.setUint16(22, safeFps);
    dv.setUint8(24, 0);
    dv.setUint8(25, 0);
    return createChunk('fcTL', fctl);
  };

  const outChunks: Uint8Array[] = [];
  outChunks.push(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));

  let seq = 0;
  let frameWidth = dimensions.width;
  let frameHeight = dimensions.height;

  for (let f = 0; f < numFrames; f++) {
    onProgress?.(f + 1, numFrames);
    const pngBytes = await exportNativeDocumentImage({
      docId: docId ?? null,
      format: 'png',
      options: {
        celVisibilityOverrides: buildCelVisibilityOverrides(timeline, f),
      },
    });
    if (!pngBytes) {
      throw new Error('Native APNG export requires the Windows desktop Rust engine.');
    }

    let offset = 8;
    if (f === 0) {
      let ihdrChunk: Uint8Array | null = null;
      const frame0IdatChunks: Uint8Array[] = [];
      while (offset + 12 <= pngBytes.length) {
        const len = new DataView(pngBytes.buffer, pngBytes.byteOffset + offset, 4).getUint32(0);
        const fullLen = 8 + len + 4;
        if (offset + fullLen > pngBytes.length) break;
        const type = String.fromCharCode(
          pngBytes[offset + 4],
          pngBytes[offset + 5],
          pngBytes[offset + 6],
          pngBytes[offset + 7]
        );
        if (type === 'IHDR') {
          ihdrChunk = pngBytes.subarray(offset, offset + fullLen);
          if (len >= 8) {
            const ihdrDv = new DataView(pngBytes.buffer, pngBytes.byteOffset + offset + 8, 8);
            frameWidth = ihdrDv.getUint32(0);
            frameHeight = ihdrDv.getUint32(4);
          }
        } else if (type === 'IDAT') {
          frame0IdatChunks.push(pngBytes.subarray(offset, offset + fullLen));
        }
        offset += fullLen;
      }

      if (ihdrChunk) outChunks.push(ihdrChunk);
      const actlData = new Uint8Array(8);
      const actlDv = new DataView(actlData.buffer);
      actlDv.setUint32(0, numFrames);
      actlDv.setUint32(4, timeline.loop === false ? 1 : 0);
      outChunks.push(createChunk('acTL', actlData));
      outChunks.push(createFctlChunk(seq++, frameWidth, frameHeight));
      for (const idatChunk of frame0IdatChunks) {
        outChunks.push(idatChunk);
      }
    } else {
      outChunks.push(createFctlChunk(seq++, frameWidth, frameHeight));
      while (offset + 12 <= pngBytes.length) {
        const len = new DataView(pngBytes.buffer, pngBytes.byteOffset + offset, 4).getUint32(0);
        const fullLen = 8 + len + 4;
        if (offset + fullLen > pngBytes.length) break;
        const type = String.fromCharCode(
          pngBytes[offset + 4],
          pngBytes[offset + 5],
          pngBytes[offset + 6],
          pngBytes[offset + 7]
        );
        if (type === 'IDAT') {
          const idatPayload = pngBytes.subarray(offset + 8, offset + 8 + len);
          const fdat = new Uint8Array(4 + len);
          new DataView(fdat.buffer).setUint32(0, seq++);
          fdat.set(idatPayload, 4);
          outChunks.push(createChunk('fdAT', fdat));
        }
        offset += fullLen;
      }
    }
  }

  outChunks.push(createChunk('IEND', new Uint8Array(0)));
  return new Blob(outChunks as BlobPart[], { type: 'image/png' });
}
