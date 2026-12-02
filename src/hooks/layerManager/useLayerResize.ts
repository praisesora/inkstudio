import { useCallback } from 'react';
import {
  CanvasDimensions,
  ComicFrame,
  LayerItem,
  LayerTreeDelta,
  SpeechBalloon,
  TextLayerData,
  TileDelta,
  VectorStroke,
  hasTileBackedLayer,
} from '../../types/editor';
import { PerspectiveRuler, StraightRuler } from '../../types/perspective';
import { ResizeCanvasOptions } from '../../types/settings';
import { createCanvasThumbnail, get2DContext } from '../../utils/canvasUtils';
import { releaseTemporaryCanvas, SparseTileGrid, TileSnapshotEntry } from '../../utils/tileEngine';
import { renderVectorLayer } from '../../utils/vectorEngine';
import { syncVectorObjectLayerToGrid } from '../../utils/vectorLayerRenderer';
import { createLayerTreeSnapshotDelta, isBackgroundLayerId } from './layerTreeOps';
import { LayerManagerContext } from './types';

export interface CanvasResizeResult {
  beforeDimensions: CanvasDimensions;
  afterDimensions: CanvasDimensions;
  offsetX: number;
  offsetY: number;
  scaleX: number;
  scaleY: number;
  scaleContent: boolean;
  tileDeltas: TileDelta[];
  layerTreeDelta: LayerTreeDelta;
}

function transformPoint(
  x: number,
  y: number,
  scaleContent: boolean,
  offsetX: number,
  offsetY: number,
  scaleX: number,
  scaleY: number
): { x: number; y: number } {
  if (scaleContent) {
    return { x: x * scaleX, y: y * scaleY };
  }
  return { x: x + offsetX, y: y + offsetY };
}

function transformAngleForResize(
  angleDeg: number,
  scaleContent: boolean,
  scaleX: number,
  scaleY: number
): number {
  if (!scaleContent || Math.abs(scaleX - scaleY) < 1e-6) return angleDeg;
  const rad = (angleDeg * Math.PI) / 180;
  const nextDeg = (Math.atan2(Math.sin(rad) * scaleY, Math.cos(rad) * scaleX) * 180) / Math.PI;
  return Number.isFinite(nextDeg) ? nextDeg : angleDeg;
}

export function transformPerspectiveRulerForResize(
  ruler: PerspectiveRuler | null,
  scaleContent: boolean,
  offsetX: number,
  offsetY: number,
  scaleX: number,
  scaleY: number
): PerspectiveRuler | null {
  if (!ruler) return null;
  return {
    ...ruler,
    grid: { ...ruler.grid },
    horizonAngle: transformAngleForResize(ruler.horizonAngle, scaleContent, scaleX, scaleY),
    vps: ruler.vps.map((vp) => {
      const p = transformPoint(vp.x, vp.y, scaleContent, offsetX, offsetY, scaleX, scaleY);
      return { ...vp, x: p.x, y: p.y };
    }),
  };
}

export function transformStraightRulerForResize(
  ruler: StraightRuler | null,
  scaleContent: boolean,
  offsetX: number,
  offsetY: number,
  scaleX: number,
  scaleY: number
): StraightRuler | null {
  if (!ruler) return null;
  const p = transformPoint(ruler.x, ruler.y, scaleContent, offsetX, offsetY, scaleX, scaleY);
  return {
    ...ruler,
    x: p.x,
    y: p.y,
    angle: transformAngleForResize(ruler.angle, scaleContent, scaleX, scaleY),
  };
}

function hasWorking2DCanvas(): boolean {
  if (typeof document === 'undefined') return false;
  try {
    const probe = document.createElement('canvas');
    probe.width = 1;
    probe.height = 1;
    const ctx = get2DContext(probe);
    const ok = Boolean(ctx && typeof ctx.getImageData === 'function');
    releaseTemporaryCanvas(probe);
    return ok;
  } catch {
    return false;
  }
}

function rerenderVectorLayerAtDimensions(
  layer: LayerItem,
  dims: CanvasDimensions,
  grid: SparseTileGrid
): boolean {
  if (layer.type !== 'vector' || !layer.vectorStrokes) return false;
  if (typeof document === 'undefined' || dims.width <= 0 || dims.height <= 0) return false;

  const strokes = layer.vectorStrokes;
  let minX = dims.width;
  let minY = dims.height;
  let maxX = 0;
  let maxY = 0;
  for (const st of strokes) {
    if (st.deleted || !st.bounds) continue;
    const pad = Math.ceil(Math.max(16, st.baseWidth || 10));
    if (st.bounds.minX - pad < minX) minX = st.bounds.minX - pad;
    if (st.bounds.minY - pad < minY) minY = st.bounds.minY - pad;
    if (st.bounds.maxX + pad > maxX) maxX = st.bounds.maxX + pad;
    if (st.bounds.maxY + pad > maxY) maxY = st.bounds.maxY + pad;
  }

  const vx = Math.max(0, Math.floor(minX));
  const vy = Math.max(0, Math.floor(minY));
  const vw = Math.max(0, Math.min(dims.width, Math.ceil(maxX)) - vx);
  const vh = Math.max(0, Math.min(dims.height, Math.ceil(maxY)) - vy);
  const targetFormat = layer.expressionColor === 'monochrome' ? 'monochrome-1bit' : 'color-32bit';

  if (vw <= 0 || vh <= 0) {
    grid.clearLayer(layer.id);
    grid.setLayerFormat(layer.id, targetFormat);
    grid.markLayerIngested(layer.id);
    return true;
  }

  const tempVec = document.createElement('canvas');
  tempVec.width = vw;
  tempVec.height = vh;
  const cCtx = get2DContext(tempVec);
  if (!cCtx || typeof cCtx.getImageData !== 'function') {
    releaseTemporaryCanvas(tempVec);
    return false;
  }

  cCtx.save();
  cCtx.translate(-vx, -vy);
  renderVectorLayer(cCtx, strokes);
  cCtx.restore();
  const subData = cCtx.getImageData(0, 0, vw, vh);
  grid.clearLayer(layer.id);
  grid.writeImageData(layer.id, subData, vx, vy, targetFormat, true);
  releaseTemporaryCanvas(tempVec);
  return true;
}

function transformComicFramesForResize(
  frames: ComicFrame[],
  scaleContent: boolean,
  offsetX: number,
  offsetY: number,
  scaleX: number,
  scaleY: number
): ComicFrame[] {
  const avgScale = (scaleX + scaleY) * 0.5;
  return frames.map((frame) => ({
    ...frame,
    polygon: frame.polygon.map((pt) =>
      transformPoint(pt.x, pt.y, scaleContent, offsetX, offsetY, scaleX, scaleY)
    ),
    borderWidth: scaleContent ? Math.max(0.5, frame.borderWidth * avgScale) : frame.borderWidth,
  }));
}

function transformVectorStrokesForResize(
  strokes: VectorStroke[],
  scaleContent: boolean,
  offsetX: number,
  offsetY: number,
  scaleX: number,
  scaleY: number
): VectorStroke[] {
  const avgScale = (scaleX + scaleY) * 0.5;
  return strokes.map((stroke) => {
    const nextKnots = stroke.knots.map((k) => {
      const p = transformPoint(k.x, k.y, scaleContent, offsetX, offsetY, scaleX, scaleY);
      const handleIn = k.handleIn
        ? transformPoint(k.handleIn.x, k.handleIn.y, scaleContent, offsetX, offsetY, scaleX, scaleY)
        : k.handleIn;
      const handleOut = k.handleOut
        ? transformPoint(
            k.handleOut.x,
            k.handleOut.y,
            scaleContent,
            offsetX,
            offsetY,
            scaleX,
            scaleY
          )
        : k.handleOut;
      return {
        ...k,
        x: p.x,
        y: p.y,
        width: scaleContent ? Math.max(0.25, k.width * avgScale) : k.width,
        handleIn,
        handleOut,
      };
    });
    const minP = transformPoint(
      stroke.bounds.minX,
      stroke.bounds.minY,
      scaleContent,
      offsetX,
      offsetY,
      scaleX,
      scaleY
    );
    const maxP = transformPoint(
      stroke.bounds.maxX,
      stroke.bounds.maxY,
      scaleContent,
      offsetX,
      offsetY,
      scaleX,
      scaleY
    );
    return {
      ...stroke,
      knots: nextKnots,
      baseWidth: scaleContent ? Math.max(0.25, stroke.baseWidth * avgScale) : stroke.baseWidth,
      bounds: {
        minX: minP.x,
        minY: minP.y,
        maxX: maxP.x,
        maxY: maxP.y,
      },
    };
  });
}

function transformTextDataForResize(
  textData: TextLayerData,
  scaleContent: boolean,
  offsetX: number,
  offsetY: number,
  scaleX: number,
  scaleY: number
): TextLayerData {
  const p = transformPoint(textData.x, textData.y, scaleContent, offsetX, offsetY, scaleX, scaleY);
  if (!scaleContent) {
    return { ...textData, x: p.x, y: p.y };
  }
  const avgScale = (scaleX + scaleY) * 0.5;
  return {
    ...textData,
    x: p.x,
    y: p.y,
    fontSize: Math.max(4, Math.round(textData.fontSize * avgScale)),
    maxWidth:
      typeof textData.maxWidth === 'number'
        ? Math.max(10, Math.round(textData.maxWidth * scaleX))
        : textData.maxWidth,
  };
}

function transformBalloonForResize(
  balloon: SpeechBalloon,
  scaleContent: boolean,
  offsetX: number,
  offsetY: number,
  scaleX: number,
  scaleY: number
): SpeechBalloon {
  const avgScale = (scaleX + scaleY) * 0.5;
  const bPos = transformPoint(
    balloon.bounds.x,
    balloon.bounds.y,
    scaleContent,
    offsetX,
    offsetY,
    scaleX,
    scaleY
  );
  const mapTailPt = (pt: SpeechBalloon['tail']['start']) => {
    const mapped = transformPoint(pt.x, pt.y, scaleContent, offsetX, offsetY, scaleX, scaleY);
    return { ...pt, x: mapped.x, y: mapped.y };
  };
  return {
    ...balloon,
    bounds: {
      x: bPos.x,
      y: bPos.y,
      width: scaleContent ? Math.max(4, balloon.bounds.width * scaleX) : balloon.bounds.width,
      height: scaleContent ? Math.max(4, balloon.bounds.height * scaleY) : balloon.bounds.height,
    },
    tail: {
      start: mapTailPt(balloon.tail.start),
      control1: mapTailPt(balloon.tail.control1),
      control2: mapTailPt(balloon.tail.control2),
      tip: mapTailPt(balloon.tail.tip),
    },
    strokeWidth: scaleContent ? Math.max(0.5, balloon.strokeWidth * avgScale) : balloon.strokeWidth,
    fontSize: scaleContent ? Math.max(4, Math.round(balloon.fontSize * avgScale)) : balloon.fontSize,
  };
}

export function useLayerResize(ctx: LayerManagerContext) {
  const {
    dimensions,
    dimensionsRef,
    activeTileGridRef,
    layers,
    layersRef,
    activeLayerId,
    activeLayerIdRef,
    setLayers,
  } = ctx;

  // Resize canvas dimensions tile-by-tile directly inside SparseTileGrid (zero full-doc layer canvas)
  // Returns full tileDeltas + layerTreeDelta so callers can push an atomic undoable history step.
  const resizeCanvas = useCallback(
    (
      newDims: CanvasDimensions,
      options: ResizeCanvasOptions = { width: newDims.width, height: newDims.height }
    ): CanvasResizeResult => {
      const {
        scaleContent = false,
        anchor = 'center',
        backgroundColor = '#ffffff',
      } = options;

      const currentDims = dimensionsRef?.current ?? dimensions;
      const beforeLayers = layersRef?.current ?? layers;
      const curActiveLayerId = activeLayerIdRef?.current ?? activeLayerId ?? '';

      const currentW = currentDims.width;
      const currentH = currentDims.height;
      const newW = newDims.width;
      const newH = newDims.height;
      const scaleX = newW / Math.max(1, currentW);
      const scaleY = newH / Math.max(1, currentH);

      let offsetX = 0;
      let offsetY = 0;

      if (!scaleContent) {
        if (typeof options.offsetX === 'number' && Number.isFinite(options.offsetX)) {
          offsetX = Math.round(options.offsetX);
        } else if (anchor === 'top-left' || anchor === 'left' || anchor === 'bottom-left') {
          offsetX = 0;
        } else if (anchor === 'top-right' || anchor === 'right' || anchor === 'bottom-right') {
          offsetX = newW - currentW;
        } else {
          offsetX = Math.round((newW - currentW) / 2);
        }

        if (typeof options.offsetY === 'number' && Number.isFinite(options.offsetY)) {
          offsetY = Math.round(options.offsetY);
        } else if (anchor === 'top-left' || anchor === 'top' || anchor === 'top-right') {
          offsetY = 0;
        } else if (anchor === 'bottom-left' || anchor === 'bottom' || anchor === 'bottom-right') {
          offsetY = newH - currentH;
        } else {
          offsetY = Math.round((newH - currentH) / 2);
        }
      }

      const grid = activeTileGridRef.current;

      // 1. Snapshot BEFORE tiles for every tile-backed layer so Ctrl+Z restores cropped/resized pixels losslessly
      const beforeTileSnapshots = new Map<string, Map<string, TileSnapshotEntry>>();
      for (const layer of beforeLayers) {
        if (!hasTileBackedLayer(layer)) continue;
        beforeTileSnapshots.set(layer.id, grid.snapshotLayerTiles(layer.id));
      }

      const updatedThumbnails = new Map<string, string>();

      for (const layer of beforeLayers) {
        if (!hasTileBackedLayer(layer)) continue;
        const layerId = layer.id;
        const isBg = isBackgroundLayerId(layerId);
        const targetFormat =
          !isBg && layer.expressionColor === 'monochrome'
            ? 'monochrome-1bit'
            : !isBg && layer.expressionColor === 'gray'
              ? 'grayscale-8bit'
              : 'color-32bit';

        if (!grid.hasLayerTiles(layerId)) {
          if (isBg && backgroundColor !== 'transparent') {
            grid.fillLayerSolidColor(layerId, newW, newH, backgroundColor, 'color-32bit');
            updatedThumbnails.set(
              layerId,
              createCanvasThumbnail({ grid, layerId, dimensions: newDims }, false)
            );
          } else {
            grid.setLayerFormat(layerId, targetFormat);
            grid.markLayerIngested(layerId);
          }
          continue;
        }

        grid.resizeLayerInGrid(layerId, currentDims, newDims, {
          scaleContent,
          offsetX,
          offsetY,
          isBackground: isBg,
          backgroundColor,
          targetFormat,
        });

        updatedThumbnails.set(
          layerId,
          createCanvasThumbnail({ grid, layerId, dimensions: newDims }, !isBg)
        );
      }

      // 2. Resize layer masks into brand-new canvases (never mutate l.maskCanvas in place so undo history stays intact)
      const updatedMasks = new Map<string, { maskCanvas: HTMLCanvasElement; maskThumb: string }>();
      beforeLayers.forEach((l) => {
        if (l.maskCanvas && typeof document !== 'undefined') {
          const resizedMask = document.createElement('canvas');
          resizedMask.width = newW;
          resizedMask.height = newH;
          const mCtx = get2DContext(resizedMask);
          if (mCtx) {
            mCtx.fillStyle = '#ffffff';
            mCtx.fillRect(0, 0, newW, newH);
            if (scaleContent) {
              mCtx.drawImage(
                l.maskCanvas,
                0,
                0,
                l.maskCanvas.width,
                l.maskCanvas.height,
                0,
                0,
                newW,
                newH
              );
            } else {
              mCtx.drawImage(l.maskCanvas, offsetX, offsetY);
            }
          }
          updatedMasks.set(l.id, {
            maskCanvas: resizedMask,
            maskThumb: createCanvasThumbnail(resizedMask, false),
          });
        }
      });

      const geometryChanged =
        scaleContent
          ? Math.abs(scaleX - 1) > 1e-6 || Math.abs(scaleY - 1) > 1e-6
          : offsetX !== 0 || offsetY !== 0;

      // 3. Transform vector/text/balloon/comicFrame metadata & build nextLayers
      let nextLayers: LayerItem[] = beforeLayers.map((l) => {
        const newThumb = updatedThumbnails.get(l.id);
        const maskInfo = updatedMasks.get(l.id);
        const hasCoordMeta =
          geometryChanged &&
          Boolean(
            l.comicFrames?.length ||
              l.vectorStrokes?.length ||
              l.textData ||
              l.balloonData ||
              l.balloons?.length
          );
        if (!newThumb && !maskInfo && !hasCoordMeta) return l;
        return {
          ...l,
          ...(newThumb ? { thumbnailUrl: newThumb } : {}),
          ...(maskInfo
            ? {
                maskCanvas: maskInfo.maskCanvas,
                maskThumbnailUrl: maskInfo.maskThumb,
                maskVersion: (l.maskVersion || 0) + 1,
              }
            : {}),
          ...(geometryChanged && l.comicFrames?.length
            ? {
                comicFrames: transformComicFramesForResize(
                  l.comicFrames,
                  scaleContent,
                  offsetX,
                  offsetY,
                  scaleX,
                  scaleY
                ),
              }
            : {}),
          ...(geometryChanged && l.vectorStrokes?.length
            ? {
                vectorStrokes: transformVectorStrokesForResize(
                  l.vectorStrokes,
                  scaleContent,
                  offsetX,
                  offsetY,
                  scaleX,
                  scaleY
                ),
              }
            : {}),
          ...(geometryChanged && l.textData
            ? {
                textData: transformTextDataForResize(
                  l.textData,
                  scaleContent,
                  offsetX,
                  offsetY,
                  scaleX,
                  scaleY
                ),
              }
            : {}),
          ...(geometryChanged && l.balloonData
            ? {
                balloonData: transformBalloonForResize(
                  l.balloonData,
                  scaleContent,
                  offsetX,
                  offsetY,
                  scaleX,
                  scaleY
                ),
              }
            : {}),
          ...(geometryChanged && l.balloons?.length
            ? {
                balloons: l.balloons.map((b) =>
                  transformBalloonForResize(b, scaleContent, offsetX, offsetY, scaleX, scaleY)
                ),
              }
            : {}),
        };
      });

      // 4. Re-render non-destructive vector, text & balloon layers crisply at the new dimensions
      //    when Canvas2D is available (keeps scaled typography & vector ink razor-sharp).
      if (hasWorking2DCanvas()) {
        const crispThumbs = new Map<string, string>();
        for (const layer of nextLayers) {
          if (layer.type === 'text' && layer.textData) {
            syncVectorObjectLayerToGrid(layer, newDims, grid);
            crispThumbs.set(
              layer.id,
              createCanvasThumbnail({ grid, layerId: layer.id, dimensions: newDims }, true)
            );
          } else if (layer.type === 'balloon' && layer.balloonData) {
            syncVectorObjectLayerToGrid(layer, newDims, grid);
            crispThumbs.set(
              layer.id,
              createCanvasThumbnail({ grid, layerId: layer.id, dimensions: newDims }, true)
            );
          } else if (layer.type === 'vector' && layer.vectorStrokes && layer.vectorStrokes.length > 0) {
            if (rerenderVectorLayerAtDimensions(layer, newDims, grid)) {
              crispThumbs.set(
                layer.id,
                createCanvasThumbnail({ grid, layerId: layer.id, dimensions: newDims }, true)
              );
            }
          }
        }
        if (crispThumbs.size > 0) {
          nextLayers = nextLayers.map((l) => {
            const thumb = crispThumbs.get(l.id);
            return thumb ? { ...l, thumbnailUrl: thumb } : l;
          });
        }
      }

      // 5. Compute full tileDeltas across ALL tile-backed layers (union of old & new tile coordinates)
      const allTileDeltas: TileDelta[] = [];
      for (const layer of nextLayers) {
        if (!hasTileBackedLayer(layer)) continue;
        const beforeSnap = beforeTileSnapshots.get(layer.id) ?? new Map<string, TileSnapshotEntry>();
        const layerDeltas = grid.computeFullLayerDeltasFromSnapshot(beforeSnap, layer.id);
        for (let i = 0; i < layerDeltas.length; i++) {
          allTileDeltas.push(layerDeltas[i]);
        }
      }

      const layerTreeDelta = createLayerTreeSnapshotDelta(
        beforeLayers,
        nextLayers,
        curActiveLayerId,
        curActiveLayerId,
        { cloneMasks: true }
      );

      if (layersRef) {
        layersRef.current = nextLayers;
      }
      setLayers(nextLayers);
      grid.notifyChange(true);

      return {
        beforeDimensions: { ...currentDims },
        afterDimensions: { ...newDims },
        offsetX,
        offsetY,
        scaleX,
        scaleY,
        scaleContent,
        tileDeltas: allTileDeltas,
        layerTreeDelta,
      };
    },
    [activeLayerId, activeLayerIdRef, activeTileGridRef, dimensions, dimensionsRef, layers, layersRef, setLayers]
  );

  return {
    resizeCanvas,
  };
}
