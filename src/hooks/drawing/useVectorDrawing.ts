import {
  BrushSettings,
  CanvasDimensions,
  LayerItem,
  Point,
  VectorKnot,
  VectorStroke,
} from '../../types/editor';
import { documentStore } from '../../utils/documentStore';
import {
  nativeRasterizeVectorLayer,
  type NativeVectorStrokePath,
} from '../../utils/nativeEngineBridge';
import { multiplayerService } from '../../services/multiplayerService';
import {
  applyVectorEraser,
  computeStrokeBounds,
  simplifyPathPoints,
} from '../../utils/vectorEngine';
import { t, td } from '../../i18n';
import { PushHistoryStepFn } from './types';

export function toNativeVectorStrokes(strokes: VectorStroke[]): NativeVectorStrokePath[] {
  return strokes
    .filter((s) => !s.deleted && s.knots.length > 0)
    .map((s) => ({
      id: s.id,
      points: s.knots.map((k) => ({
        x: k.x,
        y: k.y,
        pressure: k.pressure ?? 1.0,
        width: k.width,
      })),
      color: s.color === 'none' ? '#000000' : s.color,
      size: s.baseWidth || 4,
      opacity: s.opacity ?? 1.0,
      hardness: 0.92,
      closed: Boolean(s.closed),
    }));
}

export interface CommitVectorStrokeArgs {
  activeLayer: LayerItem;
  currentLayerId: string;
  allPoints: Point[];
  bs: BrushSettings;
  isEraser: boolean;
  isPencil: boolean;
  isMonochrome: boolean;
  strokeColor: string;
  dims: CanvasDimensions;
  mergedDirty: { minX: number; minY: number; maxX: number; maxY: number } | null;
  strokeId: string | null;
  labelOverride?: string;
  pushHistoryStep: PushHistoryStepFn;
}

export function commitVectorStrokeOrErase({
  activeLayer,
  currentLayerId,
  allPoints,
  bs,
  isEraser,
  isPencil,
  strokeColor,
  dims,
  mergedDirty,
  strokeId,
  labelOverride,
  pushHistoryStep,
}: CommitVectorStrokeArgs): VectorStroke | undefined {
  const knots: VectorKnot[] = allPoints.map((pt, idx) => ({
    x: pt.x,
    y: pt.y,
    pressure: pt.pressure,
    width: pt.width || Math.max(0.5, (bs.size || 10) * pt.pressure),
    timestamp: Date.now() + idx,
  }));
  const prevStrokes = [...(activeLayer.vectorStrokes || [])];
  const docId = documentStore.getActiveDocumentId();

  if (isEraser) {
    const eraserRadius = Math.max(1, (bs.size || 10) * 0.5);
    const eraserPath = allPoints.map((p) => ({ x: p.x, y: p.y }));
    const eraserResult = applyVectorEraser(eraserPath, eraserRadius, prevStrokes, 'intersection');
    const updatedStrokes = eraserResult.updatedStrokes;
    activeLayer.vectorStrokes = updatedStrokes;

    void nativeRasterizeVectorLayer(
      currentLayerId,
      toNativeVectorStrokes(updatedStrokes),
      true,
      docId
    ).catch(() => {});

    pushHistoryStep(
      'eraser',
      t('Vector Eraser'),
      null,
      null,
      currentLayerId,
      mergedDirty
        ? {
            x: Math.max(0, Math.floor(mergedDirty.minX)),
            y: Math.max(0, Math.floor(mergedDirty.minY)),
            width: Math.max(1, Math.ceil(mergedDirty.maxX - mergedDirty.minX)),
            height: Math.max(1, Math.ceil(mergedDirty.maxY - mergedDirty.minY)),
          }
        : { x: 0, y: 0, width: dims.width, height: dims.height },
      undefined,
      { before: prevStrokes, after: updatedStrokes },
      undefined,
      strokeId || undefined
    );
    if (multiplayerService.isConnected()) {
      multiplayerService.sendLayerUpdate(currentLayerId, { vectorStrokes: updatedStrokes });
    }
    return undefined;
  }

  const simplifiedKnots = simplifyPathPoints(knots, 0.5);
  const strokeKnots = simplifiedKnots.length >= 2 ? simplifiedKnots : knots;
  const bounds = computeStrokeBounds(strokeKnots);
  const newStroke: VectorStroke = {
    id: strokeId || `vec-${Date.now()}-${Math.random().toString(36).substring(2, 7)}`,
    layerId: currentLayerId,
    tool: isPencil ? 'pencil' : 'brush',
    knots: strokeKnots,
    color: strokeColor,
    baseWidth: bs.size || 10,
    opacity: bs.opacity ?? 1.0,
    bounds,
  };

  const updatedStrokes = [...prevStrokes, newStroke];
  activeLayer.vectorStrokes = updatedStrokes;

  void nativeRasterizeVectorLayer(
    currentLayerId,
    toNativeVectorStrokes(updatedStrokes),
    true,
    docId
  ).catch(() => {});

  const vPad = Math.ceil(Math.max(16, bs.size || 10));
  const vx = Math.max(0, Math.floor(bounds.minX - vPad));
  const vy = Math.max(0, Math.floor(bounds.minY - vPad));
  const vw = Math.max(0, Math.min(dims.width, Math.ceil(bounds.maxX + vPad)) - vx);
  const vh = Math.max(0, Math.min(dims.height, Math.ceil(bounds.maxY + vPad)) - vy);

  pushHistoryStep(
    isPencil ? 'pencil' : 'brush',
    labelOverride || (bs.brushName ? td(bs.brushName) : isPencil ? t('Vector Pencil') : t('Vector Pen')),
    null,
    null,
    currentLayerId,
    vw > 0 && vh > 0
      ? { x: vx, y: vy, width: vw, height: vh }
      : { x: 0, y: 0, width: dims.width, height: dims.height },
    undefined,
    { before: prevStrokes, after: updatedStrokes },
    undefined,
    newStroke.id
  );

  return newStroke;
}
