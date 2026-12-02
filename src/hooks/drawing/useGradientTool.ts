import React, { useCallback, useEffect, useRef, useState } from 'react';
import type {
  CanvasColorMode,
  CanvasDimensions,
  CanvasSelection,
  GradientDragPreview,
  GradientMeshState,
  LayerItem,
  Point2D,
} from '../../types/editor';
import {
  constrainGradientEndpoint,
  createDefaultGradientMesh,
  getGradientMeshCentroid,
  getSelectedMeshNodeIndices,
  renderGradientToTileGrid,
  rotateGradientMeshFromBase,
  selectGradientMeshNodesInRect,
  setGradientMeshSelection,
  toggleGradientMeshNodeSelection,
  updateGradientMeshNodes,
} from '../../utils/gradientEngine';
import { documentStore } from '../../utils/documentStore';
import { TileFormat } from '../../utils/tileEngine';
import { multiplayerService } from '../../services/multiplayerService';
import { interactiveToolBridge, toolStoreActions, useToolStore } from '../../stores';
import { t } from '../../i18n';
import type { PushHistoryStepFn } from './types';

export interface GradientMeshMarqueeRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface UseGradientToolParams {
  dimensions: CanvasDimensions;
  colorMode: CanvasColorMode;
  activeLayer: LayerItem | undefined;
  activeLayerId: string;
  selection: CanvasSelection | null;
  zoomRef: React.MutableRefObject<number>;
  flushPendingHistoryTasks?: () => void;
  isLayerEffectivelyVisible: (layer: LayerItem) => boolean;
  getCanvasCoords: (e: React.PointerEvent<HTMLElement> | PointerEvent) => Point2D;
  updateLayerThumbnail: (layerId: string, immediate?: boolean) => void;
  pushHistoryStep: PushHistoryStepFn;
  showToast?: (msg: string) => void;
}

export interface UseGradientToolResult {
  gradientDragPreview: GradientDragPreview | null;
  gradientMesh: GradientMeshState | null;
  gradientMeshMarqueeRect: GradientMeshMarqueeRect | null;
  isRotatingGradientMesh: boolean;
  setGradientMesh: React.Dispatch<React.SetStateAction<GradientMeshState | null>>;
  handleInitGradientMesh: () => void;
  handleApplyGradientMesh: () => void;
  handleCancelGradientMesh: () => void;
  handleUpdateMeshNode: (index: number, patch: { color?: string; opacity?: number }) => void;
  handleUpdateMeshNodes: (indices: number[], patch: { color?: string; opacity?: number }) => void;
  handleStartRotateGradientMesh: (e: React.PointerEvent<HTMLElement>) => void;
  handleGradientPointerDown: (e: React.PointerEvent<HTMLElement>, pt: Point2D) => boolean;
  handleGradientPointerMove: (e: React.PointerEvent<HTMLElement>) => boolean;
  handleGradientPointerUp: (e: React.PointerEvent<HTMLElement>, pt: Point2D) => boolean;
}

export function useGradientTool({
  dimensions,
  colorMode,
  activeLayer,
  activeLayerId,
  selection,
  zoomRef,
  flushPendingHistoryTasks,
  isLayerEffectivelyVisible,
  getCanvasCoords,
  updateLayerThumbnail,
  pushHistoryStep,
  showToast,
}: UseGradientToolParams): UseGradientToolResult {
  const [gradientDragPreview, setGradientDragPreview] = useState<GradientDragPreview | null>(null);
  const [gradientMeshMarqueeRect, setGradientMeshMarqueeRect] =
    useState<GradientMeshMarqueeRect | null>(null);
  const [isRotatingGradientMesh, setIsRotatingGradientMesh] = useState<boolean>(false);
  const gradientMesh = useToolStore((s) => s.activeGradientMesh);
  const setGradientMesh: React.Dispatch<React.SetStateAction<GradientMeshState | null>> =
    useCallback((updater) => {
      toolStoreActions.setActiveGradientMesh(updater);
    }, []);

  const dragRef = useRef<{ start: Point2D; end: Point2D; type: 'linear' | 'radial' } | null>(null);
  const draggingMeshNodesRef = useRef<{
    clickedIdx: number;
    startPt: Point2D;
    basePositions: Array<{ idx: number; x: number; y: number }>;
    wasAlreadyMultiSelected: boolean;
    moved: boolean;
  } | null>(null);
  const meshMarqueeRef = useRef<{
    start: Point2D;
    end: Point2D;
    additive: boolean;
  } | null>(null);
  const meshRectDragRef = useRef<{ start: Point2D; end: Point2D } | null>(null);
  const rotateCleanupRef = useRef<(() => void) | null>(null);
  const gradientMeshRef = useRef<GradientMeshState | null>(null);
  gradientMeshRef.current = gradientMesh;

  const stopMeshRotation = useCallback(() => {
    if (rotateCleanupRef.current) {
      rotateCleanupRef.current();
      rotateCleanupRef.current = null;
    }
    setIsRotatingGradientMesh(false);
  }, []);

  useEffect(() => {
    return () => {
      if (rotateCleanupRef.current) {
        rotateCleanupRef.current();
        rotateCleanupRef.current = null;
      }
    };
  }, []);

  const canPaintActiveLayer = useCallback((): boolean => {
    if (
      !activeLayer ||
      activeLayer.type !== 'raster' ||
      activeLayer.locked ||
      !isLayerEffectivelyVisible(activeLayer)
    ) {
      showToast?.(t('Select an unlocked, visible raster layer to apply gradients'));
      return false;
    }
    return true;
  }, [activeLayer, isLayerEffectivelyVisible, showToast]);

  const resolveLayerFormat = useCallback((): TileFormat => {
    const isBg = activeLayerId === 'layer-bg' || activeLayerId.startsWith('layer-bg');
    const isMono =
      !isBg && (colorMode === 'monochrome' || activeLayer?.expressionColor === 'monochrome');
    return isMono ? 'monochrome-1bit' : 'color-32bit';
  }, [activeLayer?.expressionColor, activeLayerId, colorMode]);

  const handleInitGradientMesh = useCallback(() => {
    const { gradientSettings, primaryColor, secondaryColor } = useToolStore.getState();
    const bounds = selection
      ? selection.bounds
      : {
          x: dimensions.width * 0.1,
          y: dimensions.height * 0.1,
          width: dimensions.width * 0.8,
          height: dimensions.height * 0.8,
        };
    setGradientMesh(
      createDefaultGradientMesh(
        bounds,
        gradientSettings.meshCols,
        gradientSettings.meshRows,
        primaryColor,
        secondaryColor,
        gradientSettings.stops
      )
    );
  }, [dimensions.height, dimensions.width, selection]);

  const handleApplyGradientMesh = useCallback(() => {
    const mesh = gradientMeshRef.current;
    if (!mesh) return;
    if (!canPaintActiveLayer()) return;

    flushPendingHistoryTasks?.();
    const { gradientSettings, primaryColor, secondaryColor } = useToolStore.getState();
    const grid = documentStore.getActiveTileGrid();
    const res = renderGradientToTileGrid({
      grid,
      layerId: activeLayerId,
      dimensions,
      targetFormat: resolveLayerFormat(),
      settings: { ...gradientSettings, type: 'mesh' },
      primaryColor,
      secondaryColor,
      mesh,
      selection,
      alphaLock: Boolean(activeLayer?.alphaLocked),
    });

    if (res.modified && res.tileDeltas.length > 0) {
      pushHistoryStep(
        'gradient',
        t('Mesh Gradient'),
        null,
        null,
        activeLayerId,
        res.dirtyRect ?? undefined,
        res.tileDeltas
      );
      if (multiplayerService.isConnected()) {
        multiplayerService.sendTileDeltas(res.tileDeltas, grid);
      }
      updateLayerThumbnail(activeLayerId, true);
    }
    stopMeshRotation();
    setGradientMesh(null);
  }, [
    activeLayer?.alphaLocked,
    activeLayerId,
    canPaintActiveLayer,
    dimensions,
    flushPendingHistoryTasks,
    pushHistoryStep,
    resolveLayerFormat,
    selection,
    setGradientMesh,
    stopMeshRotation,
    updateLayerThumbnail,
  ]);

  const handleCancelGradientMesh = useCallback(() => {
    stopMeshRotation();
    dragRef.current = null;
    draggingMeshNodesRef.current = null;
    meshMarqueeRef.current = null;
    meshRectDragRef.current = null;
    setGradientMeshMarqueeRect(null);
    setGradientDragPreview(null);
    setGradientMesh(null);
  }, [setGradientMesh, stopMeshRotation]);

  const handleUpdateMeshNode = useCallback(
    (index: number, patch: { color?: string; opacity?: number }) => {
      setGradientMesh((prev) => (prev ? updateGradientMeshNodes(prev, [index], patch) : prev));
    },
    [setGradientMesh]
  );

  const handleUpdateMeshNodes = useCallback(
    (indices: number[], patch: { color?: string; opacity?: number }) => {
      setGradientMesh((prev) => (prev ? updateGradientMeshNodes(prev, indices, patch) : prev));
    },
    [setGradientMesh]
  );

  const handleStartRotateGradientMesh = useCallback(
    (e: React.PointerEvent<HTMLElement>) => {
      e.preventDefault();
      e.stopPropagation();
      const mesh = gradientMeshRef.current;
      if (!mesh || mesh.nodes.length === 0) return;

      stopMeshRotation();

      const pivot = getGradientMeshCentroid(mesh);
      const startPt = getCanvasCoords(e);
      const startAngleRad = Math.atan2(startPt.y - pivot.y, startPt.x - pivot.x);
      const basePositions = mesh.nodes.map((n) => ({ x: n.x, y: n.y }));
      const baseRotationDeg = mesh.rotationDeg ?? 0;

      setIsRotatingGradientMesh(true);

      const onMove = (ev: PointerEvent) => {
        const curPt = getCanvasCoords(ev);
        const curAngleRad = Math.atan2(curPt.y - pivot.y, curPt.x - pivot.x);
        let deltaDeg = ((curAngleRad - startAngleRad) * 180) / Math.PI;
        if (ev.shiftKey) {
          const snappedTotal = Math.round((baseRotationDeg + deltaDeg) / 15) * 15;
          deltaDeg = snappedTotal - baseRotationDeg;
        }
        setGradientMesh((prev) =>
          prev
            ? rotateGradientMeshFromBase(basePositions, baseRotationDeg, prev, deltaDeg, pivot)
            : prev
        );
      };

      const cleanup = () => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onEnd);
        window.removeEventListener('pointercancel', onEnd);
      };

      const onEnd = () => {
        cleanup();
        rotateCleanupRef.current = null;
        setIsRotatingGradientMesh(false);
      };

      rotateCleanupRef.current = cleanup;
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onEnd);
      window.addEventListener('pointercancel', onEnd);
    },
    [getCanvasCoords, setGradientMesh, stopMeshRotation]
  );

  // Clear preview / mesh when switching away from gradient tool or changing away from mesh type
  useEffect(() => {
    let prevTool = useToolStore.getState().tool;
    let prevType = useToolStore.getState().gradientSettings.type;
    return useToolStore.subscribe(() => {
      const s = useToolStore.getState();
      if (prevTool === 'gradient' && s.tool !== 'gradient') {
        handleCancelGradientMesh();
      } else if (prevType === 'mesh' && s.gradientSettings.type !== 'mesh') {
        stopMeshRotation();
        setGradientMeshMarqueeRect(null);
        setGradientMesh(null);
      }
      prevTool = s.tool;
      prevType = s.gradientSettings.type;
    });
  }, [handleCancelGradientMesh, setGradientMesh, stopMeshRotation]);

  // Register bridge callbacks so ToolPropertyInspector can invoke mesh actions without prop drilling
  useEffect(() => {
    interactiveToolBridge.initGradientMesh = handleInitGradientMesh;
    interactiveToolBridge.applyGradientMesh = handleApplyGradientMesh;
    interactiveToolBridge.cancelGradientMesh = handleCancelGradientMesh;
    return () => {
      interactiveToolBridge.initGradientMesh = undefined;
      interactiveToolBridge.applyGradientMesh = undefined;
      interactiveToolBridge.cancelGradientMesh = undefined;
    };
  }, [handleApplyGradientMesh, handleCancelGradientMesh, handleInitGradientMesh]);

  // Enter commits mesh, Escape cancels drag or mesh
  useEffect(() => {
    if (!gradientMesh && !gradientDragPreview) return;
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') {
        ev.preventDefault();
        handleCancelGradientMesh();
      } else if (ev.key === 'Enter' && gradientMeshRef.current) {
        ev.preventDefault();
        handleApplyGradientMesh();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [gradientDragPreview, gradientMesh, handleApplyGradientMesh, handleCancelGradientMesh]);

  const handleGradientPointerDown = useCallback(
    (e: React.PointerEvent<HTMLElement>, pt: Point2D): boolean => {
      const { tool, gradientSettings, primaryColor, secondaryColor } = useToolStore.getState();
      if (tool !== 'gradient') return false;
      e.preventDefault();

      if (!canPaintActiveLayer()) return true;

      try {
        (e.target as HTMLElement).setPointerCapture(e.pointerId);
      } catch {
        // Ignore capture errors
      }

      if (gradientSettings.type === 'mesh') {
        const mesh = gradientMeshRef.current;
        if (mesh) {
          const hitRadius = 14 / Math.max(0.1, zoomRef.current || 1);
          let hitIdx = -1;
          let bestDist = hitRadius;
          for (let i = 0; i < mesh.nodes.length; i++) {
            const d = Math.hypot(mesh.nodes[i].x - pt.x, mesh.nodes[i].y - pt.y);
            if (d <= bestDist) {
              bestDist = d;
              hitIdx = i;
            }
          }
          if (hitIdx >= 0) {
            if (e.shiftKey || e.ctrlKey || e.metaKey) {
              setGradientMesh((prev) =>
                prev ? toggleGradientMeshNodeSelection(prev, hitIdx) : prev
              );
              return true;
            }
            const currentSelected = getSelectedMeshNodeIndices(mesh);
            const isAlreadySelected = currentSelected.includes(hitIdx);
            if (isAlreadySelected && currentSelected.length > 1) {
              setGradientMesh((prev) =>
                prev ? setGradientMeshSelection(prev, currentSelected, hitIdx) : prev
              );
              draggingMeshNodesRef.current = {
                clickedIdx: hitIdx,
                startPt: pt,
                basePositions: currentSelected.map((idx) => ({
                  idx,
                  x: mesh.nodes[idx].x,
                  y: mesh.nodes[idx].y,
                })),
                wasAlreadyMultiSelected: true,
                moved: false,
              };
            } else {
              setGradientMesh((prev) =>
                prev ? setGradientMeshSelection(prev, [hitIdx], hitIdx) : prev
              );
              draggingMeshNodesRef.current = {
                clickedIdx: hitIdx,
                startPt: pt,
                basePositions: [{ idx: hitIdx, x: mesh.nodes[hitIdx].x, y: mesh.nodes[hitIdx].y }],
                wasAlreadyMultiSelected: false,
                moved: false,
              };
            }
            return true;
          }

          // When a mesh already exists, dragging on empty canvas selects multiple vertices via marquee
          meshMarqueeRef.current = {
            start: pt,
            end: pt,
            additive: e.shiftKey || e.ctrlKey || e.metaKey,
          };
          setGradientMeshMarqueeRect({ x: pt.x, y: pt.y, width: 0, height: 0 });
          return true;
        }
        // Start dragging a new mesh bounding box (or click to initialize default bounds)
        meshRectDragRef.current = { start: pt, end: pt };
        const initial = createDefaultGradientMesh(
          { x: pt.x, y: pt.y, width: 1, height: 1 },
          gradientSettings.meshCols,
          gradientSettings.meshRows,
          primaryColor,
          secondaryColor,
          gradientSettings.stops
        );
        setGradientMesh(initial);
        return true;
      }

      const mode = gradientSettings.type === 'radial' ? 'radial' : 'linear';
      dragRef.current = { start: pt, end: pt, type: mode };
      setGradientDragPreview({
        type: mode,
        start: pt,
        end: pt,
        settings: gradientSettings,
      });
      return true;
    },
    [canPaintActiveLayer, setGradientMesh, zoomRef]
  );

  const handleGradientPointerMove = useCallback(
    (e: React.PointerEvent<HTMLElement>): boolean => {
      const { tool, gradientSettings, primaryColor, secondaryColor } = useToolStore.getState();
      if (tool !== 'gradient') return false;

      if (draggingMeshNodesRef.current && gradientMeshRef.current) {
        const pt = getCanvasCoords(e);
        const drag = draggingMeshNodesRef.current;
        const dx = pt.x - drag.startPt.x;
        const dy = pt.y - drag.startPt.y;
        if (Math.hypot(dx, dy) >= 2) {
          drag.moved = true;
        }
        const posMap = new Map<number, { x: number; y: number }>();
        for (const bp of drag.basePositions) {
          posMap.set(bp.idx, { x: bp.x + dx, y: bp.y + dy });
        }
        setGradientMesh((prev) => {
          if (!prev) return prev;
          const nextNodes = prev.nodes.map((n, i) => {
            const movedPos = posMap.get(i);
            return movedPos ? { ...n, x: movedPos.x, y: movedPos.y } : n;
          });
          return { ...prev, nodes: nextNodes };
        });
        return true;
      }

      if (meshMarqueeRef.current) {
        const pt = getCanvasCoords(e);
        meshMarqueeRef.current.end = pt;
        const s = meshMarqueeRef.current.start;
        setGradientMeshMarqueeRect({
          x: Math.min(s.x, pt.x),
          y: Math.min(s.y, pt.y),
          width: Math.abs(pt.x - s.x),
          height: Math.abs(pt.y - s.y),
        });
        return true;
      }

      if (meshRectDragRef.current) {
        const pt = getCanvasCoords(e);
        meshRectDragRef.current.end = pt;
        const s = meshRectDragRef.current.start;
        const x = Math.min(s.x, pt.x);
        const y = Math.min(s.y, pt.y);
        const w = Math.max(4, Math.abs(pt.x - s.x));
        const h = Math.max(4, Math.abs(pt.y - s.y));
        setGradientMesh(
          createDefaultGradientMesh(
            { x, y, width: w, height: h },
            gradientSettings.meshCols,
            gradientSettings.meshRows,
            primaryColor,
            secondaryColor,
            gradientSettings.stops
          )
        );
        return true;
      }

      if (dragRef.current) {
        const rawPt = getCanvasCoords(e);
        const pt = e.shiftKey ? constrainGradientEndpoint(dragRef.current.start, rawPt) : rawPt;
        dragRef.current.end = pt;
        setGradientDragPreview({
          type: dragRef.current.type,
          start: dragRef.current.start,
          end: pt,
          settings: gradientSettings,
        });
        return true;
      }

      return false;
    },
    [getCanvasCoords, setGradientMesh]
  );

  const handleGradientPointerUp = useCallback(
    (e: React.PointerEvent<HTMLElement>, pt: Point2D): boolean => {
      const { tool, gradientSettings, primaryColor, secondaryColor } = useToolStore.getState();
      if (tool !== 'gradient') return false;

      try {
        if ((e.target as HTMLElement).hasPointerCapture?.(e.pointerId)) {
          (e.target as HTMLElement).releasePointerCapture(e.pointerId);
        }
      } catch {
        // Ignore capture release errors
      }

      if (draggingMeshNodesRef.current) {
        const drag = draggingMeshNodesRef.current;
        draggingMeshNodesRef.current = null;
        if (drag.wasAlreadyMultiSelected && !drag.moved) {
          setGradientMesh((prev) =>
            prev ? setGradientMeshSelection(prev, [drag.clickedIdx], drag.clickedIdx) : prev
          );
        }
        return true;
      }

      if (meshMarqueeRef.current) {
        const marquee = meshMarqueeRef.current;
        meshMarqueeRef.current = null;
        setGradientMeshMarqueeRect(null);
        const w = Math.abs(pt.x - marquee.start.x);
        const h = Math.abs(pt.y - marquee.start.y);
        if (w < 4 && h < 4) {
          if (!marquee.additive) {
            setGradientMesh((prev) => (prev ? setGradientMeshSelection(prev, [], null) : prev));
          }
        } else {
          const rect = {
            x: Math.min(marquee.start.x, pt.x),
            y: Math.min(marquee.start.y, pt.y),
            width: w,
            height: h,
          };
          setGradientMesh((prev) =>
            prev ? selectGradientMeshNodesInRect(prev, rect, marquee.additive) : prev
          );
        }
        return true;
      }

      if (meshRectDragRef.current) {
        const start = meshRectDragRef.current.start;
        meshRectDragRef.current = null;
        if (Math.hypot(pt.x - start.x, pt.y - start.y) < 12) {
          handleInitGradientMesh();
        }
        return true;
      }

      if (dragRef.current) {
        const start = dragRef.current.start;
        const end = e.shiftKey ? constrainGradientEndpoint(start, pt) : pt;
        const dragType = dragRef.current.type;
        dragRef.current = null;
        setGradientDragPreview(null);

        if (Math.hypot(end.x - start.x, end.y - start.y) < 2) {
          return true;
        }
        if (!canPaintActiveLayer()) return true;

        flushPendingHistoryTasks?.();
        const grid = documentStore.getActiveTileGrid();
        const res = renderGradientToTileGrid({
          grid,
          layerId: activeLayerId,
          dimensions,
          targetFormat: resolveLayerFormat(),
          settings: { ...gradientSettings, type: dragType },
          primaryColor,
          secondaryColor,
          start,
          end,
          selection,
          alphaLock: Boolean(activeLayer?.alphaLocked),
        });

        if (res.modified && res.tileDeltas.length > 0) {
          pushHistoryStep(
            'gradient',
            dragType === 'radial' ? t('Radial Gradient') : t('Linear Gradient'),
            null,
            null,
            activeLayerId,
            res.dirtyRect ?? undefined,
            res.tileDeltas
          );
          if (multiplayerService.isConnected()) {
            multiplayerService.sendTileDeltas(res.tileDeltas, grid);
          }
          updateLayerThumbnail(activeLayerId, true);
        }
        return true;
      }

      return false;
    },
    [
      activeLayer?.alphaLocked,
      activeLayerId,
      canPaintActiveLayer,
      dimensions,
      flushPendingHistoryTasks,
      handleInitGradientMesh,
      pushHistoryStep,
      resolveLayerFormat,
      selection,
      setGradientMesh,
      updateLayerThumbnail,
    ]
  );

  return {
    gradientDragPreview,
    gradientMesh,
    gradientMeshMarqueeRect,
    isRotatingGradientMesh,
    setGradientMesh,
    handleInitGradientMesh,
    handleApplyGradientMesh,
    handleCancelGradientMesh,
    handleUpdateMeshNode,
    handleUpdateMeshNodes,
    handleStartRotateGradientMesh,
    handleGradientPointerDown,
    handleGradientPointerMove,
    handleGradientPointerUp,
  };
}
