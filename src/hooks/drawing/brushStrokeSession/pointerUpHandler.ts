import React from 'react';
import { CanvasColorMode, VectorStroke } from '../../../types/editor';
import { TileFormat } from '../../../utils/tileEngine';
import { get2DContext, getGpu2DContext, applyParametricTaper } from '../../../utils/canvasUtils';
import { computeClampedBakeDirtyRect } from '../../../engine/StrokePipeline';
import { CubicBezierSegment } from '../../../engine/SplineGenerator';
import { recoveryService } from '../../../services/recoveryService';
import { multiplayerService } from '../../../services/multiplayerService';
import { toolStoreActions, uiStoreActions } from '../../../stores';
import { DraftCanvasElement, isBackgroundLayerId } from '../types';
import { commitVectorStrokeOrErase } from '../useVectorDrawing';
import {
  StrokeSessionHelpers,
  StrokeSessionState,
  UseBrushStrokeSessionParams,
} from './types';
import {
  StrokeHistoryToolType,
  commitMaskModeStroke,
  resolveStrokeHistoryLabel,
} from './pointerUpSpecialCommit';
import { commitRasterStrokeToTiles } from './pointerUpRasterCommit';
import type { RasterPostPresentResult } from './pointerUpDirectCommit';
import { renderInitialStrokeDot } from './pointerDownInitialStamp';
import {
  resetAndClearOffscreenDraftCanvas,
  syncDualBrushRegionToDraft,
  syncStrokePaperTextureRegionToDraft,
} from './strokeHelpers';
import {
  cleanupQuickShapeState,
  clearQuickShapeHoldTimer,
  flushPendingQuickShapeDrag,
} from './quickShapeController';
import { getQuickShapeLabel } from '../../../utils/quickShapeEngine';

export function runPointerUp(
  state: StrokeSessionState,
  params: UseBrushStrokeSessionParams,
  helpers: StrokeSessionHelpers,
  e: React.PointerEvent<HTMLElement>
): void {
  if (!params.isDrawingRef.current || e.pointerId !== state.activePointerId) {
    return;
  }

  e.preventDefault();
  helpers.clearPredictedCanvas();

  if (params.interactionRef.current && params.interactionRef.current.hasPointerCapture(e.pointerId)) {
    try {
      params.interactionRef.current.releasePointerCapture(e.pointerId);
    } catch {
      // Ignore release errors
    }
  }

  if (state.drawRafId !== null) {
    cancelAnimationFrame(state.drawRafId);
    state.drawRafId = null;
  }
  clearQuickShapeHoldTimer(state);

  let postCommitMeta: {
    isEraser: boolean;
    isTransparentInk: boolean;
    strokeColor: string;
    currentLayerId: string;
    isMaskMode: boolean;
  } | null = null;

  try {
    const isQuickShape = state.quickShapeSession !== null;
    const quickShapeKind = state.quickShapeSession?.currentShape.kind ?? null;
    if (isQuickShape) {
      if (state.quickShapeRafId !== null) {
        cancelAnimationFrame(state.quickShapeRafId);
        state.quickShapeRafId = null;
      }
      flushPendingQuickShapeDrag(state, params, helpers);
    } else {
      helpers.flushPendingPoints(true);
    }

    const bs = helpers.getBrushSettings();
    const dims = params.dimensionsRef.current;
    const grid = params.activeTileGridRef.current;
    const endPoint = helpers.getCanvasPoint(e);
    const draftCanvas = params.effectiveDraftCanvasRef?.current as
      | DraftCanvasElement
      | null
      | undefined;
    const maskCanvas = params.getActiveMaskCanvas();

    const currentTool = helpers.getTool();
    const currentLayerId = params.activeLayerIdRef.current;
    const isEraser = currentTool === 'eraser';
    const isBgEraser = isEraser && isBackgroundLayerId(currentLayerId);
    const mode = params.colorModeRef.current;
    const isPencil =
      !isEraser && !bs.customTipImage && (bs.preset?.startsWith('pencil') ?? false);

    const activeLayer = params.layersRef.current?.find((l) => l.id === currentLayerId);
    const isMonoLayer = activeLayer?.expressionColor === 'monochrome';
    const isMonochrome = mode === 'monochrome' || isMonoLayer;
    const strokeColor = helpers.resolveStrokeColor(bs, isEraser, isBgEraser, isMonochrome, mode);

    postCommitMeta = {
      isEraser,
      isTransparentInk: Boolean(bs.isTransparentInk),
      strokeColor,
      currentLayerId,
      isMaskMode: params.isMaskModeRef.current,
    };

  const pipeline = state.strokePipeline;
  const scatterFactor = Math.max(0, bs.dynamics?.scatter ?? 0);
  const tailPadExtra = Math.ceil((bs.size || 10) * (1.8 + scatterFactor * 2) + 24);
  const enableFlickTaper =
    !isEraser &&
    !state.isShiftLineStroke &&
    activeLayer?.type !== 'vector' &&
    Boolean(bs.taper?.useOut) &&
    bs.taper?.inOutType === undefined;

  let addedFlickPoints = false;
  const tailSegments: CubicBezierSegment[] = [];
  if (!isQuickShape) {
    pipeline.finalizeStroke(e.nativeEvent?.timeStamp || e.timeStamp || performance.now(), {
      enableFlickTaper,
      dirtyPadExtra: tailPadExtra,
      onPoint: (sample) => {
        addedFlickPoints = true;
        state.allStrokePoints.push({
          x: sample.x,
          y: sample.y,
          pressure: sample.pressure,
          width: sample.width,
          tiltX: sample.tiltX,
          tiltY: sample.tiltY,
          twist: sample.twist,
          timestamp: sample.timestamp,
          isCorner: sample.isCorner,
        });
      },
      onSegment: (seg) => {
        tailSegments.push({
          p0: { ...seg.p0 },
          c1: { ...seg.c1 },
          c2: { ...seg.c2 },
          p3: { ...seg.p3 },
        });
        const segPad = Math.ceil(
          Math.max(seg.p0.width, seg.p3.width, bs.size || 10) * (2.8 + scatterFactor * 2) + 32
        );
        const tMinX = Math.min(seg.p0.x, seg.c1.x, seg.c2.x, seg.p3.x) - segPad;
        const tMinY = Math.min(seg.p0.y, seg.c1.y, seg.c2.y, seg.p3.y) - segPad;
        const tMaxX = Math.max(seg.p0.x, seg.c1.x, seg.c2.x, seg.p3.x) + segPad;
        const tMaxY = Math.max(seg.p0.y, seg.c1.y, seg.c2.y, seg.p3.y) + segPad;
        pipeline.expandDirtyRectBounds(tMinX, tMinY, tMaxX, tMaxY);
        helpers.markTouchedTiles(tMinX, tMinY, tMaxX, tMaxY);
      },
    });
  }

  const pDirty = pipeline.dirtyRect;
  const mergedDirty = isQuickShape
    ? state.dirtyRect
    : state.dirtyRect
    ? {
        minX: Math.min(
          state.dirtyRect.minX,
          Number.isFinite(pDirty.minX) ? pDirty.minX : state.dirtyRect.minX
        ),
        minY: Math.min(
          state.dirtyRect.minY,
          Number.isFinite(pDirty.minY) ? pDirty.minY : state.dirtyRect.minY
        ),
        maxX: Math.max(
          state.dirtyRect.maxX,
          Number.isFinite(pDirty.maxX) ? pDirty.maxX : state.dirtyRect.maxX
        ),
        maxY: Math.max(
          state.dirtyRect.maxY,
          Number.isFinite(pDirty.maxY) ? pDirty.maxY : state.dirtyRect.maxY
        ),
      }
    : Number.isFinite(pDirty.minX) && Number.isFinite(pDirty.maxX)
    ? { ...pDirty }
    : null;

  let exitSpeed = 0;
  if (state.recentPointsTrail.length >= 2) {
    const trail = state.recentPointsTrail;
    const sampleIdx = Math.max(0, trail.length - 4);
    const pA = trail[sampleIdx];
    const pB = trail[trail.length - 1];
    // Match clock domain of trail timestamps (native Rust QPC uptime vs DOM performance.now())
    const upTs =
      e.timeStamp && Number.isFinite(e.timeStamp) && Math.abs(e.timeStamp - pB.t) < 60000
        ? e.timeStamp
        : performance.now();
    const rawDwell = upTs - pB.t;
    const dwellMs = rawDwell >= 0 && rawDwell < 10000 ? rawDwell : 0;
    const dt = Math.max(1, Math.max(0, pB.t - pA.t) + dwellMs);
    const safeZoom = Math.max(0.02, params.zoomRef.current || 1.0);
    // Normalize exit speed to screen pixels / ms so 600 DPI zoomed-out manga pages match 100% zoom
    exitSpeed = (Math.hypot(pB.x - pA.x, pB.y - pA.y) * safeZoom) / dt;
  }

  const hasActiveTaper = Boolean(bs.taper && bs.taper.inOutType !== 0);
  const hasCspArcLengthTaper = Boolean(
    hasActiveTaper &&
      bs.taper &&
      (bs.taper.inOutType !== undefined ||
        bs.taper.affectDensity ||
        bs.taper.affectOpacity ||
        bs.taper.minSizeRatio !== undefined)
  );
  const shouldTaper =
    !isQuickShape &&
    hasActiveTaper &&
    (Boolean(bs.taper?.useIn) ||
      (Boolean(bs.taper?.useOut) && (!addedFlickPoints || hasCspArcLengthTaper)));
  if (shouldTaper && !hasCspArcLengthTaper && state.allStrokePoints.length >= 3) {
    applyParametricTaper(state.allStrokePoints, {
      useIn: Boolean(bs.taper?.useIn),
      useOut: Boolean(bs.taper?.useOut) && !addedFlickPoints,
      minSizeFactor: bs.minSizeFactor,
      exitSpeed,
    });
  }

  const allPoints = state.allStrokePoints;
  if (
    state.deferredInitialDot &&
    allPoints.length === 1 &&
    tailSegments.length === 0 &&
    draftCanvas
  ) {
    state.deferredInitialDot = false;
    const dCtx = getGpu2DContext(draftCanvas);
    if (dCtx) {
      const activeDrawCtx =
        state.isDualBrushStroke && state.dualPrimaryCanvas
          ? get2DContext(state.dualPrimaryCanvas) || dCtx
          : state.isStrokePaperTextureActive && state.rawDraftCanvas
          ? get2DContext(state.rawDraftCanvas) || dCtx
          : dCtx;
      const isVectorOrMask =
        activeLayer?.type === 'vector' || params.isMaskModeRef.current;
      const useWireframeEraser = isVectorOrMask && isEraser && !isBgEraser;
      renderInitialStrokeDot(state, helpers, {
        draftCtx: activeDrawCtx,
        firstDotPoint: allPoints[0],
        bs,
        strokeColor,
        strokeHardness: isMonochrome ? 1.0 : bs.hardness ?? 1.0,
        strokeFlow: isMonochrome ? 1.0 : bs.flow ?? 1.0,
        strokeSpacing: bs.spacing ?? 0.08,
        isMonochrome,
        isEraser,
        isBgEraser,
        useWireframeEraser,
        draftScale: draftCanvas.__draftScale ?? 1.0,
        zoom: params.zoomRef.current,
        canvas: maskCanvas,
        activeLayer,
      });
      if (state.isDualBrushStroke && mergedDirty) {
        syncDualBrushRegionToDraft(
          state,
          draftCanvas,
          dCtx,
          bs,
          mergedDirty.minX,
          mergedDirty.minY,
          mergedDirty.maxX,
          mergedDirty.maxY
        );
      } else if (state.isStrokePaperTextureActive && mergedDirty) {
        syncStrokePaperTextureRegionToDraft(
          state,
          draftCanvas,
          dCtx,
          bs,
          mergedDirty.minX,
          mergedDirty.minY,
          mergedDirty.maxX,
          mergedDirty.maxY
        );
      }
      draftCanvas.__draftHasContent = true;
    }
  }
  let createdVectorStroke: VectorStroke | undefined;
  let postPresentWork: (() => RasterPostPresentResult) | null = null;

  if (allPoints.length > 0 && !params.isMaskModeRef.current) {
    const finalPt = allPoints[allPoints.length - 1];
    params.lastStrokeEndRef.current = {
      x: finalPt.x,
      y: finalPt.y,
      pressure: finalPt.pressure,
      width: finalPt.width,
      layerId: currentLayerId,
    };
  }

  if (
    activeLayer?.type === 'vector' &&
    allPoints.length > 0 &&
    dims.width > 0 &&
    dims.height > 0
  ) {
    createdVectorStroke = commitVectorStrokeOrErase({
      activeLayer,
      currentLayerId,
      allPoints,
      bs,
      isEraser,
      isPencil,
      isMonochrome,
      strokeColor,
      dims,
      grid,
      mergedDirty,
      strokeId: state.currentStrokeId,
      labelOverride: quickShapeKind
        ? `QuickShape: ${getQuickShapeLabel(quickShapeKind)}`
        : undefined,
      pushHistoryStep: params.pushHistoryStep,
    });
  } else if (mergedDirty && allPoints.length > 0 && dims.width > 0 && dims.height > 0) {
    const hasWetEdge =
      !isMonochrome && !isEraser && !bs.isTransparentInk && (bs.wetEdge ?? 0) > 0.01;
    const clampedBakeRect = computeClampedBakeDirtyRect(
      mergedDirty,
      dims.width,
      dims.height,
      bs.size || 10,
      hasWetEdge ? bs.wetEdge ?? 0 : 0,
      bs.wetEdgeRadius ?? 3.0
    );

    if (clampedBakeRect) {
      const strokeIdForHistory = state.currentStrokeId || undefined;
      const label = quickShapeKind
        ? `QuickShape: ${getQuickShapeLabel(quickShapeKind)}`
        : resolveStrokeHistoryLabel(bs, currentTool, isMonochrome);
      const dirtyRect = clampedBakeRect;
      const toolForHistory: StrokeHistoryToolType =
        currentTool === 'eraser' ? 'eraser' : isPencil ? 'pencil' : 'brush';
      const targetFormat: TileFormat =
        isMonochrome && !isBackgroundLayerId(currentLayerId) ? 'monochrome-1bit' : 'color-32bit';
      const effectiveMode: CanvasColorMode = isMonochrome ? 'monochrome' : mode;
      const activeSelection = params.selectionRef.current;

      if (params.isMaskModeRef.current && maskCanvas) {
        commitMaskModeStroke({
          canvas: maskCanvas,
          dirtyRect,
          bs: isQuickShape ? { ...bs, postCorrection: 0, taper: undefined } : bs,
          strokeColor,
          isEraser,
          currentTool,
          allPoints,
          activeSelection,
          activeLayer,
          currentLayerId,
          toolForHistory,
          strokeIdForHistory,
          enqueueHistoryTask: params.enqueueHistoryTask,
          pushHistoryStep: params.pushHistoryStep,
        });
      } else {
        postPresentWork = commitRasterStrokeToTiles({
          state,
          helpers,
          grid,
          draftCanvas,
          dirtyRect,
          dims,
          bs,
          currentTool,
          currentLayerId,
          activeLayer,
          allLayers: params.layersRef.current,
          activeSelection,
          effectiveMode,
          targetFormat,
          isEraser,
          isBgEraser,
          isMonochrome,
          hasWetEdge,
          shouldTaper,
          isQuickShape,
          exitSpeed,
          strokeColor,
          allPoints,
          tailSegments,
          toolForHistory,
          label,
          strokeIdForHistory,
          enqueueHistoryTask: params.enqueueHistoryTask,
          pushHistoryStep: params.pushHistoryStep,
        });
      }
    }
  }

  if (state.clearDraftRaf !== null) {
    cancelAnimationFrame(state.clearDraftRaf);
    state.clearDraftRaf = null;
  }
  if (draftCanvas) {
    const dCtx = getGpu2DContext(draftCanvas);
    if (dCtx) {
      if (draftCanvas.__clipSaved) {
        try {
          dCtx.restore();
        } catch {
          // Ignore restore underflow
        }
        draftCanvas.__clipSaved = false;
      }
      dCtx.resetTransform();
      dCtx.clearRect(0, 0, draftCanvas.width, draftCanvas.height);
    } else {
      draftCanvas.__clipSaved = false;
    }
    draftCanvas.__draftHasContent = false;
    draftCanvas.__draftCompositeOp = 'source-over';
    draftCanvas.__draftMonochrome = false;
    draftCanvas.__draftPigmentStrength = 0;
    draftCanvas.__draftPigmentWhiteGround = false;
    draftCanvas.__draftCombineMode = undefined;
    draftCanvas.__draftFrameDirtyRect = null;
    draftCanvas.__draftForceFullUpload = true;
    draftCanvas.__draftVersion = (draftCanvas.__draftVersion || 0) + 1;
  }
  resetAndClearOffscreenDraftCanvas(state.rawDraftCanvas as DraftCanvasElement | null);
  resetAndClearOffscreenDraftCanvas(state.dualPrimaryCanvas as DraftCanvasElement | null);
  resetAndClearOffscreenDraftCanvas(state.dualSecondaryCanvas as DraftCanvasElement | null);
  helpers.clearPredictedCanvas();

  grid.notifyChange(true);
  const postPresentResult = postPresentWork?.();

  if (state.currentStrokeId) {
    const finishStrokeId = state.currentStrokeId;
    const finishDirtyRect = mergedDirty
      ? {
          x: Math.max(0, Math.floor(mergedDirty.minX)),
          y: Math.max(0, Math.floor(mergedDirty.minY)),
          width: Math.max(
            1,
            Math.ceil(mergedDirty.maxX) - Math.max(0, Math.floor(mergedDirty.minX))
          ),
          height: Math.max(
            1,
            Math.ceil(mergedDirty.maxY) - Math.max(0, Math.floor(mergedDirty.minY))
          ),
        }
      : undefined;

    if (!postPresentResult && !createdVectorStroke && multiplayerService.isConnected()) {
      multiplayerService.markStrokeTileCommit(finishStrokeId, 0, currentLayerId);
    }

    const emitStrokeFinish = () => {
      params.onCollabStrokeFinishRef.current?.(
        finishStrokeId,
        currentLayerId,
        endPoint,
        finishDirtyRect,
        createdVectorStroke
      );
    };

    if (
      postPresentResult?.pendingTileFlush &&
      multiplayerService.enqueueAfterStrokeTiles(finishStrokeId, emitStrokeFinish)
    ) {
      // STROKE_FINISH will fire automatically right after all tiles for this stroke flush to transport
    } else {
      emitStrokeFinish();
    }
    state.currentStrokeId = null;
  }
  } catch (err) {
    console.error('Failed to finalize brush stroke:', err);
    postCommitMeta = null;
    const failedDraft = params.effectiveDraftCanvasRef?.current as
      | DraftCanvasElement
      | null
      | undefined;
    if (failedDraft) {
      resetAndClearOffscreenDraftCanvas(failedDraft);
      failedDraft.__draftHasContent = false;
      failedDraft.__draftVersion = (failedDraft.__draftVersion || 0) + 1;
      params.activeTileGridRef.current?.notifyChange(true);
    }
  } finally {
    if (state.drawRafId !== null) {
      cancelAnimationFrame(state.drawRafId);
      state.drawRafId = null;
    }
    state.currentStrokeId = null;
    state.strokePipeline.abortStroke();
    state.frameGpuDabs.length = 0;
    params.isDrawingRef.current = false;
    recoveryService.setDrawingActive(false);
    uiStoreActions.setIsDrawing(false);
    state.activePointerId = null;
    state.allStrokePoints = [];
    state.stabilizedPoint = null;
    state.hasLastProcessedPoint = false;
    state.dirtyRect = null;
    state.touchedTiles.clear();
    state.liveNeedsNotify = false;
    state.isShiftLineStroke = false;
    state.deferredInitialDot = false;
    state.deferredStartRawPressure = 0;
    state.layerPixelSampler = null;
    state.activeReservoir = null;
    state.isStrokePaperTextureActive = false;
    state.isDualBrushStroke = false;
    state.dualSecondaryRemainderDist = 0;
    state.dualSecondaryDabCounter.count = 0;
    state.dualSecondaryDabCounter.lastAngle = undefined;
    state.dualSecondaryDabCounter.lastStepDist = undefined;
    state.dualSecondaryRibbonSession = null;
    state.dualFrameSecondaryGpuDabs.length = 0;
    if (state.naturalPaintSession) {
      state.naturalPaintSession.finishAndDispose();
      state.naturalPaintSession = null;
    }
    state.ribbonSession = null;
    state.snapSession.endStroke();
    state.straightSnapSession.endStroke();
    cleanupQuickShapeState(state, params);
    helpers.emitConstraintAxisChange(null);
  }

  if (!postCommitMeta) return;

  if (!postCommitMeta.isEraser && !postCommitMeta.isTransparentInk && !postCommitMeta.isMaskMode) {
    toolStoreActions.addRecentColor(postCommitMeta.strokeColor);
  }

  if (postCommitMeta.isMaskMode) {
    // commitMaskModeStroke already bumped maskVersion and grid.notifyChange(true) already presented it;
    // avoid double-bumping maskVersion which triggered a redundant second full-canvas mask upload!
    params.onUpdateMaskThumbnailRef.current?.(postCommitMeta.currentLayerId, false, true);
  } else {
    // onUpdateLayerThumbnail is already debounced (900ms for >1MP canvases); invoke directly so
    // flushPendingHistoryTasks() on rapid next pointerDown never blocks touchdown with thumbnail work!
    params.onUpdateLayerThumbnail(postCommitMeta.currentLayerId);
  }
}
