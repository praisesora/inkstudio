import React, { useEffect, useMemo } from 'react';
import type { CameraTransformState, CanvasNavigationHandle } from '../hooks/useCanvasNavigation';
import { getFolderDescendantIds } from '../hooks/layerManager/layerTreeOps';
import { useDocumentStore } from '../stores/useDocumentStore';
import { selectLayerMotion, useLayerMotionStore } from '../stores/useLayerMotionStore';
import type {
  AnimationTimeline,
  CanvasDimensions,
  LayerItem,
  LayerMotion,
  LayerMotionPose,
} from '../types/editor';
import {
  applyMotionPose,
  getMotionPose,
  getOuterMotions,
  replaceMotion,
  setMotionKey,
  setMotionPivot,
  undoMotionPose,
} from '../utils/layerMotion';
import { bendMotions, type BentMotions } from '../utils/motionBend';
import { findMotionAt } from '../utils/motionHitTest';
import { getNativeLayerContentBounds, type NativeRectI32 } from '../utils/nativeEngineBridge';
import {
  FrameBackdrop,
  FrameOutline,
  type FrameChange,
  type FrameDragMode,
  type TransformFrame,
} from './FrameHandles';

type Rect = Pick<NativeRectI32, 'x' | 'y' | 'width' | 'height'>;

/** The box around what is painted on a layer, or in a folder, where the pose shows it */
export function getMotionFrame(
  motion: LayerMotion,
  pose: LayerMotionPose,
  bounds: Rect
): TransformFrame {
  const pivot = applyMotionPose(motion, pose, { x: motion.pivotX, y: motion.pivotY });
  const left = (bounds.x - motion.pivotX) * pose.scale;
  const top = (bounds.y - motion.pivotY) * pose.scale;
  return {
    ...pivot,
    rotation: pose.rotation,
    left,
    top,
    right: left + bounds.width * pose.scale,
    bottom: top + bounds.height * pose.scale,
    hasPivotHandle: true,
  };
}

/** The frame of a layer where the moving folders around it show it */
export function getFrameInside(
  frame: TransformFrame,
  outer: readonly LayerMotion[],
  atFrame: number
): TransformFrame {
  return outer.reduceRight((inner, motion) => {
    const pose = getMotionPose(motion, atFrame);
    return {
      ...inner,
      ...applyMotionPose(motion, pose, inner),
      rotation: inner.rotation + pose.rotation,
      left: inner.left * pose.scale,
      top: inner.top * pose.scale,
      right: inner.right * pose.scale,
      bottom: inner.bottom * pose.scale,
    };
  }, frame);
}

/** A drag on the canvas, as seen from inside of the moving folders around a layer */
export function getChangeInside(
  change: FrameChange,
  outer: readonly LayerMotion[],
  atFrame: number
): FrameChange {
  return outer.reduce((current, motion) => {
    const pose = getMotionPose(motion, atFrame);
    const rad = (pose.rotation * Math.PI) / 180;
    const cos = Math.cos(rad) / pose.scale;
    const sin = Math.sin(rad) / pose.scale;
    return {
      ...current,
      dx: current.dx * cos + current.dy * sin,
      dy: current.dy * cos - current.dx * sin,
      rotation: current.rotation - pose.rotation,
    };
  }, change);
}

/** The motion after a drag that changed its frame. */
export function dragMotion(
  motion: LayerMotion,
  frame: number,
  mode: FrameDragMode,
  { dx, dy, factor, rotation }: FrameChange
): LayerMotion {
  const pose = getMotionPose(motion, frame);
  if (mode === 'pivot') {
    // The pointer moves on the canvas, the pivot belongs to the layer below it
    const rad = (-pose.rotation * Math.PI) / 180;
    const x = (dx * Math.cos(rad) - dy * Math.sin(rad)) / pose.scale;
    const y = (dx * Math.sin(rad) + dy * Math.cos(rad)) / pose.scale;
    return setMotionPivot(motion, { x: motion.pivotX + x, y: motion.pivotY + y });
  }
  return setMotionKey(motion, frame, {
    x: pose.x + dx,
    y: pose.y + dy,
    scale: pose.scale * factor,
    rotation,
  });
}

interface DragInsideOptions {
  /** Moving the layer bends it together with the moving folder around it */
  isBending: boolean;
  /** Where on the canvas the drag started */
  from: { x: number; y: number };
  /** Result of the last step of the same drag */
  previous: BentMotions | null;
}

/** What a drag on the canvas makes of a layer inside of moving folders. `null` to change nothing. */
export function dragInside(
  motion: LayerMotion,
  outer: readonly LayerMotion[],
  frame: number,
  mode: FrameDragMode,
  change: FrameChange,
  { isBending, from, previous }: DragInsideOptions
): { draft: LayerMotion; parentDraft: LayerMotion | null } | null {
  const parent = outer[outer.length - 1];
  if (mode !== 'move' || !isBending || !parent) {
    const draft = dragMotion(motion, frame, mode, getChangeInside(change, outer, frame));
    return { draft, parentDraft: null };
  }
  const toParentSpace = (point: { x: number; y: number }) =>
    outer
      .slice(0, -1)
      .reduce((place, around) => undoMotionPose(around, getMotionPose(around, frame), place), point);
  const bent = bendMotions(
    { parent, child: motion },
    frame,
    toParentSpace(from),
    toParentSpace({ x: from.x + change.dx, y: from.y + change.dy }),
    previous
  );
  return bent && { draft: bent.child, parentDraft: bent.parent };
}

/** The selected motion, as it is right now during a drag */
function useSelectedMotion(timeline: AnimationTimeline | null | undefined): LayerMotion | null {
  const layerId = useLayerMotionStore((s) => s.selectedLayerId);
  const draft = useLayerMotionStore((s) => s.draft);
  if (!layerId) return null;
  return draft ?? timeline?.motions?.find((motion) => motion.layerId === layerId) ?? null;
}

/** Moving folders around the selected layer, as they are right now during a drag */
function useOuterMotions(
  timeline: AnimationTimeline | null | undefined,
  layers: LayerItem[],
  layerId: string | undefined
): LayerMotion[] {
  const parentDraft = useLayerMotionStore((s) => s.parentDraft);
  const motions = timeline?.motions;
  const outer = useMemo(
    () => (layerId && motions ? getOuterMotions(motions, layers, layerId) : []),
    [motions, layers, layerId]
  );
  return parentDraft ? replaceMotion(outer, parentDraft) : outer;
}

interface LayerMotionOverlayProps {
  timeline: AnimationTimeline | null | undefined;
  layers: LayerItem[];
  dimensions: CanvasDimensions;
  /** Zoom of the canvas view */
  zoom: number;
}

/** Box around the layer whose movement is selected. */
export const LayerMotionOverlay: React.FC<LayerMotionOverlayProps> = ({
  timeline,
  layers,
  dimensions,
  zoom,
}) => {
  const motion = useSelectedMotion(timeline);
  const bounds = useLayerMotionStore((s) => s.bounds);
  const docId = useDocumentStore((s) => s.activeDocumentId);
  const layerId = motion?.layerId;
  const outer = useOuterMotions(timeline, layers, layerId);

  useEffect(() => {
    if (!layerId) return;
    let isCurrent = true;
    void getNativeLayerContentBounds([layerId, ...getFolderDescendantIds(layers, layerId)], docId)
      .catch(() => null)
      .then((next) => {
        if (isCurrent) useLayerMotionStore.setState({ bounds: next });
      });
    return () => {
      isCurrent = false;
    };
  }, [layerId, layers, docId]);

  if (!motion || !timeline || timeline.isPlaying || bounds === undefined) return null;
  return (
    <FrameOutline
      testId="layer-motion-overlay"
      frame={getFrameInside(
        getMotionFrame(
          motion,
          getMotionPose(motion, timeline.currentFrame),
          bounds ?? { x: 0, y: 0, ...dimensions }
        ),
        outer,
        timeline.currentFrame
      )}
      dimensions={dimensions}
      zoom={zoom}
      hasHandles
    />
  );
};

/** How far from the paint a click still counts, in screen px */
const CLICK_RADIUS = 4;

interface LayerMotionBackdropProps {
  timeline: AnimationTimeline | null | undefined;
  layers: LayerItem[];
  onUpdateTimeline?: (timeline: AnimationTimeline) => void;
  dimensions: CanvasDimensions;
  viewportRef: React.RefObject<HTMLDivElement | null>;
  view: CameraTransformState;
  navigation?: CanvasNavigationHandle;
  isNavigationActive: boolean;
}

/** Lets the pointer move, scale and turn the selected layer. A click selects another one. */
export const LayerMotionBackdrop: React.FC<LayerMotionBackdropProps> = ({
  timeline,
  layers,
  onUpdateTimeline,
  ...backdropProps
}) => {
  const motion = useSelectedMotion(timeline);
  const bounds = useLayerMotionStore((s) => s.bounds);
  const docId = useDocumentStore((s) => s.activeDocumentId);
  const isBending = useLayerMotionStore((s) => s.isBending);
  const outer = useOuterMotions(timeline, layers, motion?.layerId);
  if (!motion || !timeline) return null;

  const frame = timeline.currentFrame;
  const selectAt = async (point: { x: number; y: number }, isInside: boolean) => {
    const zoom = backdropProps.navigation?.getCameraState().zoom ?? backdropProps.view.zoom;
    const radius = CLICK_RADIUS / Math.max(0.01, zoom);
    const found = await findMotionAt(timeline, layers, docId, point, radius).catch(() => null);
    // Something else was selected in the meantime
    if (useLayerMotionStore.getState().selectedLayerId !== motion.layerId) return;
    if (found) selectLayerMotion(found);
    else if (!isInside) selectLayerMotion(null);
  };
  const handleDragEnd = (save: boolean) => {
    const { draft, parentDraft } = useLayerMotionStore.getState();
    useLayerMotionStore.setState({ draft: null, parentDraft: null });
    if (save && draft) {
      const motions = replaceMotion(timeline.motions ?? [], draft);
      onUpdateTimeline?.({
        ...timeline,
        motions: parentDraft ? replaceMotion(motions, parentDraft) : motions,
      });
    }
  };
  const handleDrag = (mode: FrameDragMode, change: FrameChange, from: { x: number; y: number }) => {
    const { draft: child, parentDraft: parent } = useLayerMotionStore.getState();
    const next = dragInside(motion, outer, frame, mode, change, {
      isBending,
      from,
      previous: child && parent ? { parent, child } : null,
    });
    if (next) useLayerMotionStore.setState(next);
  };

  return (
    <FrameBackdrop
      {...backdropProps}
      testId="layer-motion-backdrop"
      frame={getFrameInside(
        getMotionFrame(
          motion,
          getMotionPose(motion, frame),
          bounds ?? { x: 0, y: 0, ...backdropProps.dimensions }
        ),
        outer,
        frame
      )}
      isLocked={Boolean(timeline.isPlaying)}
      onDrag={handleDrag}
      onDragEnd={handleDragEnd}
      onClickOutside={(point) => void selectAt(point, false)}
      onClickInside={(point) => void selectAt(point, true)}
    />
  );
};
