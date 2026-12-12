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
  rotateGradientMeshFromBase,
  selectGradientMeshNodesInRect,
  setGradientMeshSelection,
  toNativeGradientParams,
  toggleGradientMeshNodeSelection,
  updateGradientMeshNodes,
} from '../../utils/toolConfigs';
import { documentStore } from '../../utils/documentStore';
import {
  nativeClearToolPreview,
  nativeGradientCommit,
  nativeGradientPreview,
} from '../../utils/nativeEngineBridge';
import { interactiveToolBridge, toolStoreActions, useToolStore } from '../../stores';
import { t } from '../../i18n';
import type { PushHistoryStepFn } from './types';
import { guardCollabEdit } from '../../utils/collabEditGuard';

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
  activeLayer,
  activeLayerId,
  selection,
  zoomRef,
  flushPendingHistoryTasks,
  isLayerEffectivelyVisible,
  getCanvasCoords,
  updateLayerThumbnail,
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

  const dragRef = useRef<{
    start: Point2D;
    end: Point2D;
    type: 'linear' | 'radial' | 'conical' | 'diamond';
  } | null>(null);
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
  const previewInFlightRef = useRef<boolean>(false);

  const pushLiveGradientPreview = useCallback(
    (args: {
      start: Point2D;
      end: Point2D;
      type: 'linear' | 'radial' | 'conical' | 'diamond' | 'mesh';
      mesh?: GradientMeshState | null;
    }) => {
      if (previewInFlightRef.current) return;
      const { gradientSettings, primaryColor, secondaryColor } = useToolStore.getState();
      const docId = documentStore.getActiveDocumentId();
      const nativeParams = toNativeGradientParams({
        settings: { ...gradientSettings, type: args.type },
        start: args.start,
        end: args.end,
        primaryColor,
        secondaryColor,
        mesh: args.mesh ?? null,
        layerId: activeLayerId,
      });
      previewInFlightRef.current = true;
      void nativeGradientPreview(nativeParams, docId)
        .catch(() => {})
        .finally(() => {
          previewInFlightRef.current = false;
        });
    },
    [activeLayerId]
  );

  // Live GPU preview whenever Mesh Gradient vertices/colors update
  useEffect(() => {
    if (!gradientMesh) return;
    pushLiveGradientPreview({
      start: { x: 0, y: 0 },
      end: { x: dimensions.width, y: dimensions.height },
      type: 'mesh',
      mesh: gradientMesh,
    });
  }, [gradientMesh, dimensions.width, dimensions.height, pushLiveGradientPreview]);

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
      void nativeClearToolPreview();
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
    // Collab: viewers and layers reserved by another participant are read-only.
    return guardCollabEdit(activeLayer.id);
  }, [activeLayer, isLayerEffectivelyVisible, showToast]);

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
  }, [dimensions.height, dimensions.width, selection, setGradientMesh]);

  const handleApplyGradientMesh = useCallback(() => {
    const mesh = gradientMeshRef.current;
    if (!mesh) return;
    if (!canPaintActiveLayer()) return;

    flushPendingHistoryTasks?.();
    const { gradientSettings, primaryColor, secondaryColor } = useToolStore.getState();
    const docId = documentStore.getActiveDocumentId();
    const nativeParams = toNativeGradientParams({
      settings: { ...gradientSettings, type: 'mesh' },
      start: { x: 0, y: 0 },
      end: { x: dimensions.width, y: dimensions.height },
      primaryColor,
      secondaryColor,
      mesh,
      layerId: activeLayerId,
    });

    stopMeshRotation();
    setGradientMesh(null);
    void nativeGradientCommit(nativeParams, docId)
      .then((res) => {
        if (res?.modified) {
          updateLayerThumbnail(activeLayerId, true);
        }
      })
      .catch(() => {
        void nativeClearToolPreview();
      });
  }, [
    activeLayerId,
    canPaintActiveLayer,
    dimensions.height,
    dimensions.width,
    flushPendingHistoryTasks,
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
    void nativeClearToolPreview();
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
        void nativeClearToolPreview();
      }
      prevTool = s.tool;
      prevType = s.gradientSettings.type;
    });
  }, [handleCancelGradientMesh, setGradientMesh, stopMeshRotation]);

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
        // Ignore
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

          meshMarqueeRef.current = {
            start: pt,
            end: pt,
            additive: e.shiftKey || e.ctrlKey || e.metaKey,
          };
          setGradientMeshMarqueeRect({ x: pt.x, y: pt.y, width: 0, height: 0 });
          return true;
        }
        meshRectDragRef.current = { start: pt, end: pt };
        setGradientMesh(
          createDefaultGradientMesh(
            { x: pt.x, y: pt.y, width: 1, height: 1 },
            gradientSettings.meshCols,
            gradientSettings.meshRows,
            primaryColor,
            secondaryColor,
            gradientSettings.stops
          )
        );
        return true;
      }

      const mode =
        gradientSettings.type === 'radial' ||
        gradientSettings.type === 'conical' ||
        gradientSettings.type === 'diamond'
          ? gradientSettings.type
          : 'linear';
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
        if (Math.hypot(dx, dy) >= 2) drag.moved = true;
        const posMap = new Map<number, { x: number; y: number }>();
        for (const bp of drag.basePositions) {
          posMap.set(bp.idx, { x: bp.x + dx, y: bp.y + dy });
        }
        setGradientMesh((prev) => {
          if (!prev) return prev;
          return {
            ...prev,
            nodes: prev.nodes.map((n, i) => {
              const movedPos = posMap.get(i);
              return movedPos ? { ...n, x: movedPos.x, y: movedPos.y } : n;
            }),
          };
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
        setGradientMesh(
          createDefaultGradientMesh(
            {
              x: Math.min(s.x, pt.x),
              y: Math.min(s.y, pt.y),
              width: Math.max(4, Math.abs(pt.x - s.x)),
              height: Math.max(4, Math.abs(pt.y - s.y)),
            },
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
        if (Math.hypot(pt.x - dragRef.current.start.x, pt.y - dragRef.current.start.y) >= 2) {
          pushLiveGradientPreview({
            start: dragRef.current.start,
            end: pt,
            type: dragRef.current.type,
          });
        }
        return true;
      }

      return false;
    },
    [getCanvasCoords, pushLiveGradientPreview, setGradientMesh]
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
        // Ignore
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
          setGradientMesh((prev) =>
            prev
              ? selectGradientMeshNodesInRect(
                  prev,
                  {
                    x: Math.min(marquee.start.x, pt.x),
                    y: Math.min(marquee.start.y, pt.y),
                    width: w,
                    height: h,
                  },
                  marquee.additive
                )
              : prev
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
          void nativeClearToolPreview();
          return true;
        }
        if (!canPaintActiveLayer()) {
          void nativeClearToolPreview();
          return true;
        }

        flushPendingHistoryTasks?.();
        const docId = documentStore.getActiveDocumentId();
        const nativeParams = toNativeGradientParams({
          settings: { ...gradientSettings, type: dragType },
          start,
          end,
          primaryColor,
          secondaryColor,
          layerId: activeLayerId,
        });
        void nativeGradientCommit(nativeParams, docId)
          .then((res) => {
            if (res?.modified) {
              updateLayerThumbnail(activeLayerId, true);
            }
          })
          .catch(() => {
            void nativeClearToolPreview();
          });
        return true;
      }

      return false;
    },
    [
      activeLayerId,
      canPaintActiveLayer,
      flushPendingHistoryTasks,
      handleInitGradientMesh,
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
