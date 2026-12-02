import React, { useState, useRef, useCallback, useEffect } from 'react';
import {
  CanvasColorMode,
  CanvasDimensions,
  CanvasSelection,
  ComicFrame,
  FrameDivideMode,
  LayerItem,
  LayerTreeDelta,
  ShapeDragPreview,
  SpeechBalloon,
  TextLayerData,
  TextSettings,
  TileDelta,
} from '../../types/editor';
import { documentStore } from '../../utils/documentStore';
import { SparseTileGrid, TileFormat, TileSnapshotEntry } from '../../utils/tileEngine';
import {
  executeFloodFillOnTileGridAsync,
  executeLassoFillOnTileGrid,
} from '../../utils/floodFill';
import {
  executeEncloseAndFillOnTileGrid,
  executePaintUnfilledAreaOnTileGrid,
} from '../../utils/smartLineFill';
import {
  LiquifySubStep,
  LiquifyWarpField,
  createLiquifySelectionMask,
  resampleLayerFromWarpField,
  resolveLiquifyTargetLayers,
  DirtyRect,
} from '../../utils/liquifyEngine';
import { rasterizeShapeToTileGrid, resolveShapeFillColor } from '../../utils/shapeEngine';
import { createSelectionMask } from '../../utils/tonalEngine';
import { sampleCompositedColor } from '../../utils/canvasUtils';
import { createDefaultSpeechBalloon } from '../../utils/balloonEngine';
import {
  createRectFrame,
  doesCutSegmentCrossFrame,
  MANGA_GUTTER_HORIZONTAL_MM,
  MANGA_GUTTER_VERTICAL_MM,
  mmToPixels,
  Point2D,
} from '../../utils/frameEngine';
import { hitTestEditableVectorLayer } from '../../utils/vectorLayerRenderer';
import { extractPersistableTextStyle, normalizeTextSettings } from '../../utils/textSettings';
import { useToolStore, toolStoreActions } from '../../stores';
import { t, tc } from '../../i18n';
import { PushHistoryStepFn } from './types';

export interface TextPlacementSession {
  x: number;
  y: number;
  settings: TextSettings;
  editingLayerId?: string | null;
}

export interface TextDragPreview {
  start: Point2D;
  end: Point2D;
}

export interface FrameDragPreview {
  mode: 'create' | 'divide';
  start: Point2D;
  end: Point2D;
}

export interface LassoFillPreview {
  points: Point2D[];
  color: string;
  opacity: number;
  isTransparentInk: boolean;
  mode?: 'lasso' | 'enclose-and-fill' | 'paint-unfilled';
  brushSize?: number;
}

export interface UseShapeAndFillToolsParams {
  dimensions: CanvasDimensions;
  colorMode: CanvasColorMode;
  layers: LayerItem[];
  activeLayer: LayerItem | undefined;
  activeLayerId: string;
  selectedLayerIds?: string[];
  selection: CanvasSelection | null;
  onCommitFloatingSelection?: () => void;
  flushPendingHistoryTasks?: () => void;
  isLayerEffectivelyVisible: (layer: LayerItem) => boolean;
  getEffectiveOpacity: (layer: LayerItem) => number;
  getCanvasCoords: (e: React.PointerEvent<HTMLElement> | PointerEvent) => { x: number; y: number };
  setActiveLayerId: (id: string) => void;
  upsertTextLayer: (textData: TextLayerData, editingLayerId?: string | null) => LayerItem;
  upsertBalloonLayer: (balloonData: SpeechBalloon, editingLayerId?: string | null) => LayerItem;
  createFrameFolder: (
    frames: ComicFrame[],
    customName?: string,
    addInitialChildLayer?: boolean
  ) => { folder: LayerItem; childLayer: LayerItem | null; layerTreeDelta: LayerTreeDelta };
  divideFrameFolder: (
    folderId: string,
    cutStart: Point2D,
    cutEnd: Point2D,
    dpi?: number,
    mode?: FrameDivideMode
  ) => { divided: boolean; layerTreeDelta?: LayerTreeDelta; tileDeltas?: TileDelta[] };
  deleteLayer?: (id: string) => void;
  updateLayerThumbnail: (layerId: string, immediate?: boolean) => void;
  pushHistoryStep: PushHistoryStepFn;
  showToast?: (msg: string) => void;
}

export interface UseShapeAndFillToolsResult {
  textSession: TextPlacementSession | null;
  setTextSession: React.Dispatch<React.SetStateAction<TextPlacementSession | null>>;
  textDragPreview: TextDragPreview | null;
  activeBalloon: SpeechBalloon | null;
  setActiveBalloon: React.Dispatch<React.SetStateAction<SpeechBalloon | null>>;
  frameDragPreview: FrameDragPreview | null;
  shapeDragPreview: ShapeDragPreview | null;
  lassoFillPreview: LassoFillPreview | null;
  openLayerForEditing: (layer: LayerItem) => boolean;
  isPipetteSamplingRef: React.MutableRefObject<boolean>;
  handleSampleColor: (pt: { x: number; y: number }, commit?: boolean) => void;
  handleConfirmText: () => void;
  handleCancelText: () => void;
  handleDeleteText: () => void;
  handleConfirmBalloon: () => void;
  handleDeleteBalloon: () => void;
  handleShapeFillPointerDown: (
    e: React.PointerEvent<HTMLElement>,
    pt: { x: number; y: number }
  ) => boolean;
  handleShapeFillPointerMove: (e: React.PointerEvent<HTMLElement>) => boolean;
  handleShapeFillPointerUp: (
    e: React.PointerEvent<HTMLElement>,
    pt: { x: number; y: number }
  ) => boolean;
}

interface LiquifyLayerSession {
  layer: LayerItem;
  layerId: string;
  targetFormat: TileFormat;
  beforeTileSnapshot: Map<string, TileSnapshotEntry>;
  origRgbaCache: Map<number, Uint8ClampedArray | null>;
  dirtyRect: DirtyRect | null;
}

interface PersistentLiquifyWarpSession {
  grid: SparseTileGrid;
  width: number;
  height: number;
  warpField: LiquifyWarpField;
  layers: Map<string, { origRgbaCache: Map<number, Uint8ClampedArray | null>; lastVersion: number }>;
}

function mergeDirtyRects(a: DirtyRect | null, b: DirtyRect | null): DirtyRect | null {
  if (!a) return b ? { ...b } : null;
  if (!b) return a;
  const minX = Math.min(a.x, b.x);
  const minY = Math.min(a.y, b.y);
  const maxX = Math.max(a.x + a.width, b.x + b.width);
  const maxY = Math.max(a.y + a.height, b.y + b.height);
  return { x: minX, y: minY, width: maxX - minX, height: maxY - minY };
}

export function useShapeAndFillTools({
  dimensions,
  colorMode,
  layers,
  activeLayer,
  activeLayerId,
  selectedLayerIds = [],
  selection,
  onCommitFloatingSelection,
  flushPendingHistoryTasks,
  isLayerEffectivelyVisible,
  getEffectiveOpacity,
  getCanvasCoords,
  setActiveLayerId,
  upsertTextLayer,
  upsertBalloonLayer,
  createFrameFolder,
  divideFrameFolder,
  deleteLayer,
  updateLayerThumbnail,
  pushHistoryStep,
  showToast,
}: UseShapeAndFillToolsParams): UseShapeAndFillToolsResult {
  const [textSession, setTextSession] = useState<TextPlacementSession | null>(null);
  const [textDragPreview, setTextDragPreview] = useState<TextDragPreview | null>(null);
  const [activeBalloon, setActiveBalloon] = useState<SpeechBalloon | null>(null);
  const [editingBalloonLayerId, setEditingBalloonLayerId] = useState<string | null>(null);
  const [frameDragPreview, setFrameDragPreview] = useState<FrameDragPreview | null>(null);
  const [shapeDragPreview, setShapeDragPreview] = useState<ShapeDragPreview | null>(null);
  const [lassoFillPreview, setLassoFillPreview] = useState<LassoFillPreview | null>(null);

  const textSessionRef = useRef<TextPlacementSession | null>(null);
  textSessionRef.current = textSession;
  const upsertTextLayerRef = useRef(upsertTextLayer);
  upsertTextLayerRef.current = upsertTextLayer;
  const textDragRef = useRef<{ start: { x: number; y: number }; end: { x: number; y: number } } | null>(null);

  const isPipetteSamplingRef = useRef<boolean>(false);
  const liquifyPersistentRef = useRef<PersistentLiquifyWarpSession | null>(null);
  const lassoFillPointsRef = useRef<Array<{ x: number; y: number }>>([]);
  const activeSmartFillModeRef = useRef<'lasso' | 'enclose-and-fill' | 'paint-unfilled' | null>(null);
  const frameStartRef = useRef<{ x: number; y: number } | null>(null);
  const shapeDragRef = useRef<{
    start: { x: number; y: number };
    end: { x: number; y: number };
    shiftKey: boolean;
    altKey: boolean;
    spaceHeld: boolean;
  } | null>(null);

  useEffect(() => {
    if (!shapeDragPreview) return;
    const handleKeyDown = (ev: KeyboardEvent) => {
      if (!shapeDragRef.current) return;
      if (ev.key === 'Escape') {
        ev.preventDefault();
        shapeDragRef.current = null;
        setShapeDragPreview(null);
        return;
      }
      if (ev.key === ' ' || ev.code === 'Space') {
        shapeDragRef.current.spaceHeld = true;
      }
      if (ev.key === 'Shift' || ev.key === 'Alt') {
        shapeDragRef.current.shiftKey = ev.shiftKey;
        shapeDragRef.current.altKey = ev.altKey;
        setShapeDragPreview({
          start: { ...shapeDragRef.current.start },
          end: { ...shapeDragRef.current.end },
          shiftKey: ev.shiftKey,
          altKey: ev.altKey,
          settings: useToolStore.getState().shapeSettings,
        });
      }
    };
    const handleKeyUp = (ev: KeyboardEvent) => {
      if (!shapeDragRef.current) return;
      if (ev.key === ' ' || ev.code === 'Space') {
        shapeDragRef.current.spaceHeld = false;
      }
      if (ev.key === 'Shift' || ev.key === 'Alt') {
        shapeDragRef.current.shiftKey = ev.shiftKey;
        shapeDragRef.current.altKey = ev.altKey;
        setShapeDragPreview({
          start: { ...shapeDragRef.current.start },
          end: { ...shapeDragRef.current.end },
          shiftKey: ev.shiftKey,
          altKey: ev.altKey,
          settings: useToolStore.getState().shapeSettings,
        });
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    window.addEventListener('keyup', handleKeyUp);
    return () => {
      window.removeEventListener('keydown', handleKeyDown);
      window.removeEventListener('keyup', handleKeyUp);
    };
  }, [shapeDragPreview]);

  // Cancel active Lasso / Smart Line Fill or Frame drag on Escape or when switching tool/method
  useEffect(() => {
    const cancelLassoFill = () => {
      if (lassoFillPointsRef.current.length > 0 || activeSmartFillModeRef.current !== null) {
        lassoFillPointsRef.current = [];
        activeSmartFillModeRef.current = null;
        setLassoFillPreview(null);
      }
    };
    const cancelFrameDrag = () => {
      if (frameStartRef.current !== null) {
        frameStartRef.current = null;
        setFrameDragPreview(null);
      }
    };
    const unsub = useToolStore.subscribe(() => {
      const s = useToolStore.getState();
      const activeMode = activeSmartFillModeRef.current;
      if (
        s.tool !== 'fill' ||
        (activeMode !== null && s.fillSettings.method !== activeMode) ||
        (s.fillSettings.method !== 'lasso' &&
          s.fillSettings.method !== 'enclose-and-fill' &&
          s.fillSettings.method !== 'paint-unfilled')
      ) {
        cancelLassoFill();
      }
      if (s.tool !== 'frame') {
        cancelFrameDrag();
      }
    });
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') {
        if (lassoFillPointsRef.current.length > 0) {
          ev.preventDefault();
          cancelLassoFill();
        }
        if (frameStartRef.current !== null) {
          ev.preventDefault();
          cancelFrameDrag();
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      unsub();
      window.removeEventListener('keydown', onKeyDown);
    };
  }, []);

  const openLayerForEditing = useCallback(
    (layer: LayerItem): boolean => {
      if (layer.locked) {
        showToast?.(t('Layer is locked'));
        return false;
      }
      if (layer.type === 'text' && layer.textData) {
        setActiveLayerId(layer.id);
        setActiveBalloon(null);
        setEditingBalloonLayerId(null);
        const td = layer.textData;
        const normalized = normalizeTextSettings(td);
        toolStoreActions.updateTextSettings(extractPersistableTextStyle(normalized));
        setTextSession({
          x: td.x,
          y: td.y,
          editingLayerId: layer.id,
          settings: normalized,
        });
        return true;
      }
      if (layer.type === 'balloon' && layer.balloonData) {
        setActiveLayerId(layer.id);
        setTextSession(null);
        setEditingBalloonLayerId(layer.id);
        setActiveBalloon(JSON.parse(JSON.stringify(layer.balloonData)));
        return true;
      }
      return false;
    },
    [setActiveLayerId, showToast]
  );

  const isLiquifyingRef = useRef<boolean>(false);
  const prevLiquifyPointRef = useRef<{ x: number; y: number } | null>(null);
  const liquifySessionsRef = useRef<LiquifyLayerSession[]>([]);
  const liquifyRafIdRef = useRef<number | null>(null);
  const liquifyLastPointerPosRef = useRef<{
    pt: { x: number; y: number };
    pressure: number;
  } | null>(null);
  const liquifySelectionMaskRef = useRef<Uint8Array | null>(null);

  const commitTextSession = useCallback((session: TextPlacementSession | null) => {
    if (!session) return;
    const persistable = extractPersistableTextStyle(session.settings);
    toolStoreActions.updateTextSettings(persistable);
    if (!session.settings.text.trim()) {
      return;
    }
    const normalized = normalizeTextSettings(session.settings);
    const textData: TextLayerData = {
      ...normalized,
      x: Math.round(session.x),
      y: Math.round(session.y),
    };
    upsertTextLayerRef.current(textData, session.editingLayerId);
  }, []);

  useEffect(() => {
    const clearPersistent = () => {
      if (liquifyPersistentRef.current) {
        liquifyPersistentRef.current.warpField.clear();
        liquifyPersistentRef.current.layers.clear();
        liquifyPersistentRef.current = null;
      }
    };
    let prevTool = useToolStore.getState().tool;
    let prevTextSettings = useToolStore.getState().textSettings;
    const unsub = useToolStore.subscribe(() => {
      const state = useToolStore.getState();
      const curTool = state.tool;
      if (prevTool === 'liquify' && curTool !== 'liquify') {
        clearPersistent();
      }
      if (prevTool !== curTool && curTool !== 'text' && curTool !== 'object') {
        if (textDragRef.current) {
          textDragRef.current = null;
          setTextDragPreview(null);
        }
        if (textSessionRef.current) {
          commitTextSession(textSessionRef.current);
          setTextSession(null);
        }
      }
      prevTool = curTool;

      // Live-sync Tool Options Bar / Property Inspector changes into an open textSession
      if (state.textSettings !== prevTextSettings) {
        prevTextSettings = state.textSettings;
        if (textSessionRef.current) {
          const syncedStyle = extractPersistableTextStyle(state.textSettings);
          setTextSession((prev) => {
            if (!prev) return null;
            const cur = prev.settings;
            let changed = false;
            for (const key of Object.keys(syncedStyle) as Array<keyof TextSettings>) {
              if (cur[key] !== syncedStyle[key]) {
                changed = true;
                break;
              }
            }
            if (!changed) return prev;
            return {
              ...prev,
              settings: {
                ...cur,
                ...syncedStyle,
              },
            };
          });
        }
      }
    });
    return () => {
      unsub();
      clearPersistent();
    };
  }, [commitTextSession]);

  const handleSampleColor = useCallback(
    (pt: { x: number; y: number }, commit = true) => {
      const sampled = sampleCompositedColor(
        layers,
        documentStore.getActiveTileGrid(),
        pt.x,
        pt.y,
        isLayerEffectivelyVisible,
        getEffectiveOpacity,
        dimensions.width,
        dimensions.height,
        selection?.floating
      );
      if (sampled) {
        toolStoreActions.setPrimaryColor(sampled, commit, colorMode);
      }
    },
    [
      layers,
      isLayerEffectivelyVisible,
      getEffectiveOpacity,
      dimensions.width,
      dimensions.height,
      selection?.floating,
      colorMode,
    ]
  );

  const handleConfirmText = useCallback(() => {
    commitTextSession(textSessionRef.current);
    setTextSession(null);
  }, [commitTextSession]);

  const handleCancelText = useCallback(() => {
    setTextSession(null);
  }, []);

  const handleDeleteText = useCallback(() => {
    const editingId = textSessionRef.current?.editingLayerId;
    if (editingId && deleteLayer) {
      deleteLayer(editingId);
    }
    setTextSession(null);
  }, [deleteLayer]);

  const handleConfirmBalloon = useCallback(() => {
    if (!activeBalloon) return;
    upsertBalloonLayer(activeBalloon, editingBalloonLayerId);
    setActiveBalloon(null);
    setEditingBalloonLayerId(null);
  }, [activeBalloon, editingBalloonLayerId, upsertBalloonLayer]);

  const handleDeleteBalloon = useCallback(() => {
    if (editingBalloonLayerId && deleteLayer) {
      deleteLayer(editingBalloonLayerId);
    }
    setActiveBalloon(null);
    setEditingBalloonLayerId(null);
  }, [editingBalloonLayerId, deleteLayer]);

  const startLiquifyLoop = useCallback(() => {
    if (liquifyRafIdRef.current) cancelAnimationFrame(liquifyRafIdRef.current);

    const tick = () => {
      const persistent = liquifyPersistentRef.current;
      if (
        !isLiquifyingRef.current ||
        !liquifyLastPointerPosRef.current ||
        !persistent ||
        liquifySessionsRef.current.length === 0
      ) {
        liquifyRafIdRef.current = null;
        return;
      }
      const { pt, pressure } = liquifyLastPointerPosRef.current;
      const liquifySettings = useToolStore.getState().liquifySettings;
      const grid = documentStore.getActiveTileGrid();

      const stepDirty = persistent.warpField.applySubSteps(
        [{ cx: pt.x, cy: pt.y, prevX: pt.x, prevY: pt.y, pressure }],
        dimensions,
        liquifySettings,
        liquifySelectionMaskRef.current
      );

      if (stepDirty) {
        let anyDirty = false;
        for (const session of liquifySessionsRef.current) {
          const dirty = resampleLayerFromWarpField({
            grid,
            layerId: session.layerId,
            dimensions,
            targetFormat: session.targetFormat,
            warpField: persistent.warpField,
            dirtyRect: stepDirty,
            beforeTileSnapshot: session.beforeTileSnapshot,
            origRgbaCache: session.origRgbaCache,
          });
          if (dirty) {
            session.dirtyRect = mergeDirtyRects(session.dirtyRect, dirty);
            anyDirty = true;
          }
        }
        if (anyDirty) {
          grid.notifyChange(true);
        }
      }

      liquifyRafIdRef.current = requestAnimationFrame(tick);
    };

    liquifyRafIdRef.current = requestAnimationFrame(tick);
  }, [dimensions]);

  const handleShapeFillPointerDown = useCallback(
    (e: React.PointerEvent<HTMLElement>, pt: { x: number; y: number }): boolean => {
      const {
        tool,
        primaryColor,
        fillSettings,
        balloonSettings,
        liquifySettings,
        shapeSettings,
      } = useToolStore.getState();

      if (tool === 'pipette') {
        e.preventDefault();
        try {
          (e.target as HTMLElement).setPointerCapture(e.pointerId);
        } catch {
          // Ignore pointer capture errors
        }
        isPipetteSamplingRef.current = true;
        handleSampleColor(pt, false);
        return true;
      }

      if (tool === 'shape') {
        e.preventDefault();
        if (
          !activeLayer ||
          activeLayer.type !== 'raster' ||
          activeLayer.locked ||
          !isLayerEffectivelyVisible(activeLayer)
        ) {
          showToast?.(t('Select an unlocked, visible raster layer to draw shapes'));
          return true;
        }
        try {
          (e.target as HTMLElement).setPointerCapture(e.pointerId);
        } catch {
          // Ignore pointer capture errors
        }
        shapeDragRef.current = {
          start: pt,
          end: pt,
          shiftKey: e.shiftKey,
          altKey: e.altKey,
          spaceHeld: false,
        };
        setShapeDragPreview({
          start: pt,
          end: pt,
          shiftKey: e.shiftKey,
          altKey: e.altKey,
          settings: shapeSettings,
        });
        return true;
      }

      if (tool === 'liquify') {
        e.preventDefault();
        flushPendingHistoryTasks?.();
        const isMulti = Boolean(liquifySettings.multiLayer);
        const targetLayers = resolveLiquifyTargetLayers(
          layers,
          activeLayer,
          selectedLayerIds,
          isLayerEffectivelyVisible,
          isMulti
        );
        if (targetLayers.length === 0) {
          return true;
        }

        const grid = documentStore.getActiveTileGrid();
        const eligibleLayers = targetLayers.filter((l) => grid.hasLayerTiles(l.id));
        if (eligibleLayers.length === 0) return true;

        // Reuse persistent warp field across consecutive Liquify strokes while layers remain
        // untouched by external edits/undo/redo, guaranteeing single-pass bicubic quality
        // and ghost-free cross-stroke Reconstruct.
        let persistent = liquifyPersistentRef.current;
        const canReuse =
          persistent !== null &&
          persistent.grid === grid &&
          persistent.width === dimensions.width &&
          persistent.height === dimensions.height &&
          persistent.layers.size === eligibleLayers.length &&
          eligibleLayers.every((l) => {
            const entry = persistent!.layers.get(l.id);
            return entry !== undefined && grid.getLayerVersion(l.id) === entry.lastVersion;
          });

        if (!canReuse) {
          if (persistent) {
            persistent.warpField.clear();
            persistent.layers.clear();
          }
          const layerEntries = new Map<
            string,
            { origRgbaCache: Map<number, Uint8ClampedArray | null>; lastVersion: number }
          >();
          for (const layer of eligibleLayers) {
            layerEntries.set(layer.id, {
              origRgbaCache: new Map<number, Uint8ClampedArray | null>(),
              lastVersion: grid.getLayerVersion(layer.id),
            });
          }
          persistent = {
            grid,
            width: dimensions.width,
            height: dimensions.height,
            warpField: new LiquifyWarpField(),
            layers: layerEntries,
          };
          liquifyPersistentRef.current = persistent;
        }

        const sessions: LiquifyLayerSession[] = [];
        for (const layer of eligibleLayers) {
          const targetId = layer.id;
          const isBg = targetId === 'layer-bg' || targetId.startsWith('layer-bg');
          const isMono = !isBg && (colorMode === 'monochrome' || layer.expressionColor === 'monochrome');
          const targetFormat: TileFormat = isMono ? 'monochrome-1bit' : 'color-32bit';
          const persistentEntry = persistent!.layers.get(targetId)!;

          sessions.push({
            layer,
            layerId: targetId,
            targetFormat,
            beforeTileSnapshot: new Map<string, TileSnapshotEntry>(),
            origRgbaCache: persistentEntry.origRgbaCache,
            dirtyRect: null,
          });
        }

        if (sessions.length === 0) return true;

        isLiquifyingRef.current = true;
        prevLiquifyPointRef.current = pt;
        liquifySessionsRef.current = sessions;
        liquifySelectionMaskRef.current = createLiquifySelectionMask(
          selection,
          dimensions.width,
          dimensions.height
        );
        liquifyLastPointerPosRef.current = { pt, pressure: e.pressure || 1.0 };

        try {
          (e.target as HTMLElement).setPointerCapture(e.pointerId);
        } catch {
          // Ignore pointer capture errors
        }

        const mode = liquifySettings.mode;
        if (
          mode === 'expand' ||
          mode === 'pinch' ||
          mode === 'twirl-cw' ||
          mode === 'twirl-ccw' ||
          mode === 'reconstruct'
        ) {
          const stepDirty = persistent!.warpField.applySubSteps(
            [{ cx: pt.x, cy: pt.y, prevX: pt.x, prevY: pt.y, pressure: e.pressure || 1.0 }],
            dimensions,
            liquifySettings,
            liquifySelectionMaskRef.current
          );
          if (stepDirty) {
            let anyDirty = false;
            for (const session of sessions) {
              const dirty = resampleLayerFromWarpField({
                grid,
                layerId: session.layerId,
                dimensions,
                targetFormat: session.targetFormat,
                warpField: persistent!.warpField,
                dirtyRect: stepDirty,
                beforeTileSnapshot: session.beforeTileSnapshot,
                origRgbaCache: session.origRgbaCache,
              });
              if (dirty) {
                session.dirtyRect = mergeDirtyRects(session.dirtyRect, dirty);
                anyDirty = true;
              }
            }
            if (anyDirty) {
              grid.notifyChange(true);
            }
          }
          startLiquifyLoop();
        }
        return true;
      }

      if (tool === 'fill') {
        e.preventDefault();
        if (selection?.floating) {
          onCommitFloatingSelection?.();
        }
        if (!activeLayerId || !activeLayer) {
          showToast?.(t('Select a raster layer to use the Fill tool'));
          return true;
        }
        if (activeLayer.type === 'frame-folder') {
          showToast?.(t('Select a child layer inside the Frame Border Folder to fill'));
          return true;
        }
        if (activeLayer.type !== 'raster') {
          showToast?.(t('Select a raster layer to use the Fill tool'));
          return true;
        }
        if (activeLayer.locked) {
          showToast?.(t('Active layer is locked'));
          return true;
        }
        if (!isLayerEffectivelyVisible(activeLayer)) {
          showToast?.(t('Active layer is hidden'));
          return true;
        }

        if (
          fillSettings.method === 'lasso' ||
          fillSettings.method === 'enclose-and-fill' ||
          fillSettings.method === 'paint-unfilled'
        ) {
          const isTransparentInk = useToolStore.getState().isTransparentColor;
          const isBg = activeLayerId === 'layer-bg' || activeLayerId.startsWith('layer-bg');
          if (fillSettings.method === 'paint-unfilled' && isTransparentInk && !isBg) {
            showToast?.(t('Switch off Transparent Ink (C) to paint unfilled areas'));
            return true;
          }
          try {
            (e.currentTarget as HTMLElement)?.setPointerCapture?.(e.pointerId);
          } catch {
            // Ignore capture errors in synthetic events
          }
          activeSmartFillModeRef.current = fillSettings.method;
          lassoFillPointsRef.current = [pt];
          setLassoFillPreview({
            points: [pt],
            color: primaryColor,
            opacity: Math.max(0, Math.min(1, fillSettings.opacity ?? 1)),
            isTransparentInk,
            mode: fillSettings.method,
            brushSize:
              fillSettings.method === 'paint-unfilled'
                ? Math.max(2, Math.min(300, fillSettings.brushSize ?? 24))
                : undefined,
          });
          return true;
        }

        const px = Math.floor(pt.x);
        const py = Math.floor(pt.y);
        if (px < 0 || px >= dimensions.width || py < 0 || py >= dimensions.height) return true;

        flushPendingHistoryTasks?.();

        const grid = documentStore.getActiveTileGrid();
        if (activeLayer.alphaLocked && !grid.hasLayerTiles(activeLayerId)) {
          showToast?.(t('Alpha Lock is enabled on an empty layer'));
          return true;
        }

        const isBg = activeLayerId === 'layer-bg' || activeLayerId.startsWith('layer-bg');
        const isMono =
          !isBg && (colorMode === 'monochrome' || activeLayer.expressionColor === 'monochrome');
        const targetFormat: TileFormat = isMono ? 'monochrome-1bit' : 'color-32bit';
        const referMode =
          fillSettings.method === 'refer-all'
            ? 'refer-all'
            : fillSettings.method === 'refer-reference'
              ? 'refer-reference'
              : 'active';

        const selMask = selection
          ? createSelectionMask(selection, dimensions.width, dimensions.height)
          : null;
        if (selMask && selMask[py * dimensions.width + px] === 0) {
          showToast?.(t('Click inside the active selection to fill'));
          return true;
        }

        const isTransparentInk = useToolStore.getState().isTransparentColor;
        const effectiveFillColor = isTransparentInk ? 'rgba(0,0,0,0)' : primaryColor;
        const targetLayerId = activeLayerId;
        void executeFloodFillOnTileGridAsync({
          grid,
          targetLayerId,
          layers,
          dimensions,
          startX: px,
          startY: py,
          fillColorHex: effectiveFillColor,
          tolerance: fillSettings.tolerance,
          referMode,
          targetFormat,
          options: {
            closeGap: fillSettings.closeGap ?? 0,
            areaScale: fillSettings.areaScale ?? 0,
            antiAlias: fillSettings.antiAlias ?? true,
            selectionMask: selMask,
            alphaLocked: Boolean(activeLayer.alphaLocked),
          },
        })
          .then((fillRes) => {
            if (fillRes.modified && fillRes.tileDeltas.length > 0) {
              pushHistoryStep(
                'fill',
                isTransparentInk ? t('Erase Fill') : t('Bucket Fill'),
                null,
                null,
                targetLayerId,
                fillRes.dirtyRect ?? undefined,
                fillRes.tileDeltas
              );
              updateLayerThumbnail(targetLayerId, true);
            }
          })
          .catch((err) => {
            console.warn('Flood fill failed:', err);
            showToast?.(t('Fill failed'));
          });
        return true;
      }

      if (tool === 'frame') {
        e.preventDefault();
        try {
          (e.currentTarget as HTMLElement)?.setPointerCapture?.(e.pointerId);
        } catch {
          // Ignore capture errors in synthetic events
        }
        const mode = useToolStore.getState().frameSettings.mode ?? 'create';
        frameStartRef.current = pt;
        setFrameDragPreview({ mode, start: pt, end: pt });
        return true;
      }

      if (tool === 'object') {
        e.preventDefault();
        const hit = hitTestEditableVectorLayer(layers, pt, isLayerEffectivelyVisible);
        if (hit) {
          openLayerForEditing(hit);
        } else {
          showToast?.(t('Click a Text or Speech Balloon layer to edit'));
        }
        return true;
      }

      if (tool === 'text') {
        e.preventDefault();
        const existingSession = textSessionRef.current;
        const hitText = hitTestEditableVectorLayer(layers, pt, isLayerEffectivelyVisible, 'text');

        if (existingSession) {
          const hadText = Boolean(existingSession.settings.text.trim());
          commitTextSession(existingSession);
          setTextSession(null);
          if (hitText && hitText.id !== existingSession.editingLayerId && openLayerForEditing(hitText)) {
            return true;
          }
          // Clicking outside commits non-empty text cleanly; if it was empty, allow placing at new point
          if (hadText) {
            return true;
          }
        } else if (hitText && openLayerForEditing(hitText)) {
          return true;
        }

        setActiveBalloon(null);
        setEditingBalloonLayerId(null);
        try {
          (e.currentTarget as HTMLElement)?.setPointerCapture?.(e.pointerId);
        } catch {
          // Ignore capture errors in synthetic events
        }
        textDragRef.current = { start: pt, end: pt };
        setTextDragPreview(null);
        return true;
      }

      if (tool === 'balloon') {
        e.preventDefault();
        const hitBalloon = hitTestEditableVectorLayer(
          layers,
          pt,
          isLayerEffectivelyVisible,
          'balloon'
        );
        if (hitBalloon && openLayerForEditing(hitBalloon)) {
          return true;
        }
        setTextSession(null);
        const newBalloon = createDefaultSpeechBalloon(
          Math.round(pt.x - 100),
          Math.round(pt.y - 70),
          200,
          140,
          balloonSettings.shape
        );
        newBalloon.strokeWidth = balloonSettings.strokeWidth;
        newBalloon.strokeColor = primaryColor || '#000000';
        newBalloon.fillColor = balloonSettings.fillColor || '#ffffff';
        newBalloon.vertical = balloonSettings.vertical;
        setEditingBalloonLayerId(null);
        setActiveBalloon(newBalloon);
        return true;
      }

      return false;
    },
    [
      handleSampleColor,
      activeLayer,
      activeLayerId,
      selectedLayerIds,
      isLayerEffectivelyVisible,
      flushPendingHistoryTasks,
      selection,
      onCommitFloatingSelection,
      dimensions,
      colorMode,
      startLiquifyLoop,
      layers,
      updateLayerThumbnail,
      pushHistoryStep,
      openLayerForEditing,
      commitTextSession,
      showToast,
    ]
  );

  const handleShapeFillPointerMove = useCallback(
    (e: React.PointerEvent<HTMLElement>): boolean => {
      const { tool, fillSettings, liquifySettings, shapeSettings } = useToolStore.getState();

      if (tool === 'pipette') {
        if (isPipetteSamplingRef.current) {
          const pt = getCanvasCoords(e);
          handleSampleColor(pt, false);
        }
        return true;
      }

      if (tool === 'shape') {
        if (!shapeDragRef.current) return true;
        const pt = getCanvasCoords(e);
        if (shapeDragRef.current.spaceHeld) {
          const dx = pt.x - shapeDragRef.current.end.x;
          const dy = pt.y - shapeDragRef.current.end.y;
          shapeDragRef.current.start = {
            x: shapeDragRef.current.start.x + dx,
            y: shapeDragRef.current.start.y + dy,
          };
        }
        shapeDragRef.current.end = pt;
        shapeDragRef.current.shiftKey = e.shiftKey;
        shapeDragRef.current.altKey = e.altKey;
        setShapeDragPreview({
          start: { ...shapeDragRef.current.start },
          end: { ...pt },
          shiftKey: e.shiftKey,
          altKey: e.altKey,
          settings: shapeSettings,
        });
        return true;
      }

      if (tool === 'liquify') {
        const persistent = liquifyPersistentRef.current;
        if (!isLiquifyingRef.current || !persistent || liquifySessionsRef.current.length === 0) {
          return true;
        }
        const pt = getCanvasCoords(e);
        const pressure = e.pressure || 1.0;
        liquifyLastPointerPosRef.current = { pt, pressure };

        const prev = prevLiquifyPointRef.current || pt;
        const dist = Math.hypot(pt.x - prev.x, pt.y - prev.y);
        const stepDist = Math.max(2, (liquifySettings.size / 2) * 0.25);
        const numSteps = Math.max(1, Math.ceil(dist / stepDist));
        const grid = documentStore.getActiveTileGrid();

        // Accumulate all sub-steps in float32 warp space, then resample pixels ONCE
        const subSteps: LiquifySubStep[] = new Array(numSteps);
        for (let i = 1; i <= numSteps; i++) {
          const t = i / numSteps;
          const tPrev = (i - 1) / numSteps;
          subSteps[i - 1] = {
            cx: prev.x + (pt.x - prev.x) * t,
            cy: prev.y + (pt.y - prev.y) * t,
            prevX: prev.x + (pt.x - prev.x) * tPrev,
            prevY: prev.y + (pt.y - prev.y) * tPrev,
            pressure,
          };
        }

        const batchDirty = persistent.warpField.applySubSteps(
          subSteps,
          dimensions,
          liquifySettings,
          liquifySelectionMaskRef.current
        );

        prevLiquifyPointRef.current = pt;

        if (batchDirty) {
          let anyDirty = false;
          for (const session of liquifySessionsRef.current) {
            const dirty = resampleLayerFromWarpField({
              grid,
              layerId: session.layerId,
              dimensions,
              targetFormat: session.targetFormat,
              warpField: persistent.warpField,
              dirtyRect: batchDirty,
              beforeTileSnapshot: session.beforeTileSnapshot,
              origRgbaCache: session.origRgbaCache,
            });
            if (dirty) {
              session.dirtyRect = mergeDirtyRects(session.dirtyRect, dirty);
              anyDirty = true;
            }
          }
          if (anyDirty) {
            grid.notifyChange(true);
          }
        }
        return true;
      }

      if (tool === 'frame' && frameStartRef.current) {
        const mode = useToolStore.getState().frameSettings.mode ?? 'create';
        setFrameDragPreview({ mode, start: frameStartRef.current, end: getCanvasCoords(e) });
        return true;
      }

      if (tool === 'text' && textDragRef.current) {
        const pt = getCanvasCoords(e);
        textDragRef.current.end = pt;
        const dist = Math.hypot(pt.x - textDragRef.current.start.x, pt.y - textDragRef.current.start.y);
        if (dist >= 12) {
          setTextDragPreview({ start: { ...textDragRef.current.start }, end: { ...pt } });
        }
        return true;
      }

      if (
        tool === 'fill' &&
        (fillSettings.method === 'lasso' ||
          fillSettings.method === 'enclose-and-fill' ||
          fillSettings.method === 'paint-unfilled') &&
        lassoFillPointsRef.current.length > 0
      ) {
        const pt = getCanvasCoords(e);
        const pts = lassoFillPointsRef.current;
        const last = pts[pts.length - 1];
        const minSpacing = fillSettings.method === 'paint-unfilled' ? 1.0 : 1.5;
        if (!last || Math.hypot(pt.x - last.x, pt.y - last.y) >= minSpacing) {
          pts.push(pt);
          const ts = useToolStore.getState();
          setLassoFillPreview({
            points: [...pts],
            color: ts.primaryColor,
            opacity: Math.max(0, Math.min(1, ts.fillSettings.opacity ?? 1)),
            isTransparentInk: ts.isTransparentColor,
            mode: fillSettings.method,
            brushSize:
              fillSettings.method === 'paint-unfilled'
                ? Math.max(2, Math.min(300, ts.fillSettings.brushSize ?? 24))
                : undefined,
          });
        }
        return true;
      }

      return false;
    },
    [dimensions, getCanvasCoords, handleSampleColor]
  );

  const handleShapeFillPointerUp = useCallback(
    (e: React.PointerEvent<HTMLElement>, pt: { x: number; y: number }): boolean => {
      const {
        tool,
        primaryColor,
        secondaryColor,
        fillSettings,
        frameSettings,
        liquifySettings,
        shapeSettings,
      } = useToolStore.getState();

      if (tool === 'pipette') {
        try {
          (e.target as HTMLElement).releasePointerCapture(e.pointerId);
        } catch {
          // Ignore release errors
        }
        if (isPipetteSamplingRef.current) {
          isPipetteSamplingRef.current = false;
          handleSampleColor(pt, true);
        }
        return true;
      }

      if (tool === 'shape') {
        try {
          (e.target as HTMLElement).releasePointerCapture(e.pointerId);
        } catch {
          // Ignore release errors
        }
        const drag = shapeDragRef.current;
        shapeDragRef.current = null;
        setShapeDragPreview(null);
        if (!drag) return true;

        if (
          !activeLayer ||
          activeLayer.type !== 'raster' ||
          activeLayer.locked ||
          !isLayerEffectivelyVisible(activeLayer)
        ) {
          return true;
        }

        flushPendingHistoryTasks?.();
        const isMono =
          colorMode === 'monochrome' || activeLayer.expressionColor === 'monochrome';
        const grid = documentStore.getActiveTileGrid();
        const fillColor = resolveShapeFillColor(shapeSettings, primaryColor, secondaryColor);
        const finalPreview: ShapeDragPreview = {
          start: drag.start,
          end: pt,
          shiftKey: e.shiftKey || drag.shiftKey,
          altKey: e.altKey || drag.altKey,
          settings: shapeSettings,
        };

        const { dirtyRect, tileDeltas } = rasterizeShapeToTileGrid(
          grid,
          activeLayerId,
          dimensions,
          finalPreview,
          primaryColor,
          fillColor,
          selection,
          colorMode,
          isMono,
          Boolean(activeLayer.alphaLocked)
        );

        if (dirtyRect && tileDeltas.length > 0) {
          const shapeName = tc(
            'shapeType',
            shapeSettings.shape.charAt(0).toUpperCase() + shapeSettings.shape.slice(1)
          );
          pushHistoryStep(
            'shape',
            t('Shape: {name}', { name: shapeName }),
            null,
            null,
            activeLayerId,
            dirtyRect,
            tileDeltas
          );
          grid.notifyChange(true);
          updateLayerThumbnail(activeLayerId, true);
        }
        return true;
      }

      if (tool === 'liquify') {
        try {
          (e.target as HTMLElement).releasePointerCapture(e.pointerId);
        } catch {
          // Ignore release errors
        }

        if (liquifyRafIdRef.current) {
          cancelAnimationFrame(liquifyRafIdRef.current);
          liquifyRafIdRef.current = null;
        }

        if (isLiquifyingRef.current) {
          isLiquifyingRef.current = false;
          const sessions = liquifySessionsRef.current;
          const grid = documentStore.getActiveTileGrid();
          const allDeltas: TileDelta[] = [];
          let combinedDirty: DirtyRect | null = null;
          let modifiedCount = 0;
          let primaryTargetId = activeLayerId;

          const persistent = liquifyPersistentRef.current;
          for (const session of sessions) {
            if (persistent) {
              const entry = persistent.layers.get(session.layerId);
              if (entry) entry.lastVersion = grid.getLayerVersion(session.layerId);
            }
            if (!session.dirtyRect) continue;
            modifiedCount++;
            primaryTargetId = session.layerId;
            combinedDirty = mergeDirtyRects(combinedDirty, session.dirtyRect);
            const deltas = grid.computeDeltasFromSnapshot(
              session.beforeTileSnapshot,
              session.layerId,
              session.dirtyRect
            );
            for (const d of deltas) {
              allDeltas.push(d);
            }
            updateLayerThumbnail(session.layerId, true);
          }

          if (allDeltas.length > 0) {
            const modeLabel = tc(
              'liquifyMode',
              liquifySettings.mode.charAt(0).toUpperCase() + liquifySettings.mode.slice(1)
            );
            const stepLabel =
              modifiedCount > 1
                ? t('Liquify ({count} layers): {mode}', { count: modifiedCount, mode: modeLabel })
                : t('Liquify: {mode}', { mode: modeLabel });
            pushHistoryStep(
              'liquify',
              stepLabel,
              null,
              null,
              primaryTargetId,
              combinedDirty ?? undefined,
              allDeltas
            );
            grid.notifyChange(true);
          }

          liquifySessionsRef.current = [];
          liquifySelectionMaskRef.current = null;
          prevLiquifyPointRef.current = null;
          liquifyLastPointerPosRef.current = null;
        }
        return true;
      }

      if (
        tool === 'fill' &&
        (fillSettings.method === 'lasso' ||
          fillSettings.method === 'enclose-and-fill' ||
          fillSettings.method === 'paint-unfilled') &&
        lassoFillPointsRef.current.length > 0
      ) {
        try {
          (e.currentTarget as HTMLElement)?.releasePointerCapture?.(e.pointerId);
        } catch {
          // Ignore release errors
        }
        const activeMethod = activeSmartFillModeRef.current ?? fillSettings.method;
        const pts = [...lassoFillPointsRef.current];
        lassoFillPointsRef.current = [];
        activeSmartFillModeRef.current = null;
        setLassoFillPreview(null);
        if (activeMethod !== 'paint-unfilled' && pts.length < 3) {
          return true;
        }
        flushPendingHistoryTasks?.();
        if (
          !activeLayerId ||
          !activeLayer ||
          activeLayer.type !== 'raster' ||
          activeLayer.locked ||
          !isLayerEffectivelyVisible(activeLayer)
        ) {
          return true;
        }

        const grid = documentStore.getActiveTileGrid();
        if (activeLayer.alphaLocked && !grid.hasLayerTiles(activeLayerId)) {
          showToast?.(t('Alpha Lock is enabled on an empty layer'));
          return true;
        }

        const isBg = activeLayerId === 'layer-bg' || activeLayerId.startsWith('layer-bg');
        const isMono =
          !isBg && (colorMode === 'monochrome' || activeLayer.expressionColor === 'monochrome');
        const targetFormat: TileFormat = isMono ? 'monochrome-1bit' : 'color-32bit';
        const selMask = selection
          ? createSelectionMask(selection, dimensions.width, dimensions.height)
          : null;
        const isTransparentInk = useToolStore.getState().isTransparentColor;
        const effectiveFillColor = isTransparentInk ? 'rgba(0,0,0,0)' : primaryColor;
        const fillOpacity = Math.max(0, Math.min(1, fillSettings.opacity ?? 1));

        let res: { dirtyRect: DirtyRect | null; modified: boolean; tileDeltas: TileDelta[] };
        let historyLabel: string;

        if (activeMethod === 'enclose-and-fill') {
          res = executeEncloseAndFillOnTileGrid({
            grid,
            targetLayerId: activeLayerId,
            layers,
            dimensions,
            polygon: pts,
            fillColorHex: effectiveFillColor,
            tolerance: fillSettings.tolerance ?? 32,
            referMode: fillSettings.smartReferMode ?? 'refer-reference',
            targetMode: fillSettings.encloseTarget ?? 'all-enclosed',
            targetFormat,
            options: {
              closeGap: fillSettings.smartCloseGap ?? 10,
              areaScale: fillSettings.smartAreaScale ?? 1,
              antiAlias: fillSettings.antiAlias ?? true,
              selectionMask: selMask,
              alphaLocked: Boolean(activeLayer.alphaLocked),
              opacity: fillOpacity,
            },
          });
          historyLabel = isTransparentInk ? t('Enclose & Erase') : t('Enclose & Fill');
          if (!res.modified) {
            showToast?.(t('No closed outline found — try increasing Close Gap or check Reference Layer'));
          }
        } else if (activeMethod === 'paint-unfilled') {
          res = executePaintUnfilledAreaOnTileGrid({
            grid,
            targetLayerId: activeLayerId,
            layers,
            dimensions,
            strokePoints: pts,
            brushSize: Math.max(2, Math.min(300, fillSettings.brushSize ?? 24)),
            fillColorHex: effectiveFillColor,
            tolerance: fillSettings.tolerance ?? 32,
            referMode: fillSettings.smartReferMode ?? 'refer-reference',
            targetFormat,
            options: {
              closeGap: fillSettings.smartCloseGap ?? 10,
              areaScale: fillSettings.smartAreaScale ?? 1,
              antiAlias: fillSettings.antiAlias ?? true,
              selectionMask: selMask,
              alphaLocked: Boolean(activeLayer.alphaLocked),
              opacity: fillOpacity,
            },
          });
          historyLabel = t('Paint Unfilled Area');
        } else {
          res = executeLassoFillOnTileGrid({
            grid,
            targetLayerId: activeLayerId,
            dimensions,
            polygon: pts,
            fillColorHex: effectiveFillColor,
            targetFormat,
            alphaLocked: Boolean(activeLayer.alphaLocked),
            selectionMask: selMask,
            opacity: fillOpacity,
          });
          historyLabel = isTransparentInk ? t('Lasso Erase') : t('Lasso Fill');
        }

        if (res.modified && res.tileDeltas.length > 0) {
          pushHistoryStep(
            'fill',
            historyLabel,
            null,
            null,
            activeLayerId,
            res.dirtyRect ?? undefined,
            res.tileDeltas
          );
          updateLayerThumbnail(activeLayerId, true);
        }
        return true;
      }

      if (tool === 'frame' && frameStartRef.current) {
        try {
          if ((e.currentTarget as HTMLElement)?.hasPointerCapture?.(e.pointerId)) {
            (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
          }
        } catch {
          // Ignore release errors
        }
        const s = frameStartRef.current;
        frameStartRef.current = null;
        setFrameDragPreview(null);
        const mode = frameSettings.mode ?? 'create';
        const dpi = dimensions.dpi ?? 600;

        if (mode === 'divide') {
          if (Math.hypot(pt.x - s.x, pt.y - s.y) < 8) return true;

          // Resolve target frame-folder: active frame-folder, active layer's parent frame-folder,
          // or topmost visible frame-folder crossed by the cut line
          let targetFolder: LayerItem | undefined;
          if (activeLayer?.type === 'frame-folder') {
            targetFolder = activeLayer;
          } else if (activeLayer?.parentId) {
            const parent = layers.find((l) => l.id === activeLayer.parentId);
            if (parent?.type === 'frame-folder') targetFolder = parent;
          }
          if (!targetFolder) {
            targetFolder = layers.find(
              (l) =>
                l.type === 'frame-folder' &&
                isLayerEffectivelyVisible(l) &&
                (l.comicFrames || []).some((f) => doesCutSegmentCrossFrame(f, s, pt))
            );
          }

          if (!targetFolder) {
            showToast?.(t('No Frame Border Folder intersected by cut line'));
            return true;
          }

          const divideMode = frameSettings.divideMode ?? 'same-folder';
          flushPendingHistoryTasks?.();
          const res = divideFrameFolder(targetFolder.id, s, pt, dpi, divideMode);
          if (res.divided) {
            pushHistoryStep(
              'frame',
              divideMode === 'split-folders' ? t('Divide Frame Folder') : t('Divide Frame Border'),
              null,
              null,
              targetFolder.id,
              undefined,
              res.tileDeltas,
              undefined,
              undefined,
              undefined,
              undefined,
              res.layerTreeDelta
            );
            showToast?.(
              divideMode === 'split-folders'
                ? t('Frame split into 2 Frame Folders')
                : t('Frame divided with manga gutter')
            );
          } else {
            showToast?.(t('Cut line must cross completely through a frame border'));
          }
          return true;
        }

        // Create Frame Border Folder mode (preserves off-canvas bleed / tachikiri coordinates)
        const minX = Math.floor(Math.min(s.x, pt.x));
        const minY = Math.floor(Math.min(s.y, pt.y));
        const maxX = Math.ceil(Math.max(s.x, pt.x));
        const maxY = Math.ceil(Math.max(s.y, pt.y));
        const w = maxX - minX;
        const h = maxY - minY;
        const overlapsCanvas =
          maxX > 0 && maxY > 0 && minX < dimensions.width && minY < dimensions.height;

        if (w >= 8 && h >= 8 && overlapsCanvas) {
          flushPendingHistoryTasks?.();
          const rectFrame = createRectFrame('', minX, minY, w, h, {
            dpi,
            borderWidth: frameSettings.thickness || 4,
            gutterVerticalPx: mmToPixels(
              frameSettings.gutterVerticalMm ?? MANGA_GUTTER_VERTICAL_MM,
              dpi
            ),
            gutterHorizontalPx: mmToPixels(
              frameSettings.gutterHorizontalMm ?? MANGA_GUTTER_HORIZONTAL_MM,
              dpi
            ),
            fillBackground: frameSettings.fillBackground,
            fillColor: frameSettings.fillColor || '#ffffff',
            strokeColor: frameSettings.strokeColor || primaryColor || '#000000',
          });
          const { folder, layerTreeDelta } = createFrameFolder([rectFrame], undefined, true);
          pushHistoryStep(
            'frame',
            t('Create Frame Folder'),
            null,
            null,
            folder.id,
            undefined,
            undefined,
            undefined,
            undefined,
            undefined,
            undefined,
            layerTreeDelta
          );
          showToast?.(t('Created Frame Border Folder (child layers auto-clip)'));
        }
        return true;
      }

      if (tool === 'text' && textDragRef.current) {
        try {
          if ((e.currentTarget as HTMLElement)?.hasPointerCapture?.(e.pointerId)) {
            (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
          }
        } catch {
          // Ignore release errors
        }
        const drag = textDragRef.current;
        textDragRef.current = null;
        setTextDragPreview(null);

        const latestTextSettings = useToolStore.getState().textSettings;
        const dragW = Math.abs(pt.x - drag.start.x);
        const dragH = Math.abs(pt.y - drag.start.y);
        const isBoxDrag = dragW >= 36 && Math.hypot(dragW, dragH) >= 36;
        const originX = isBoxDrag ? Math.min(drag.start.x, pt.x) : drag.start.x;
        const originY = isBoxDrag ? Math.min(drag.start.y, pt.y) : drag.start.y;
        const maxWidth = isBoxDrag ? Math.round(dragW) : null;

        setTextSession({
          x: Math.round(originX),
          y: Math.round(originY),
          editingLayerId: null,
          settings: normalizeTextSettings({
            ...latestTextSettings,
            text: '',
            maxWidth,
          }),
        });
        return true;
      }

      return false;
    },
    [
      handleSampleColor,
      activeLayerId,
      activeLayer,
      layers,
      isLayerEffectivelyVisible,
      pushHistoryStep,
      updateLayerThumbnail,
      flushPendingHistoryTasks,
      dimensions,
      selection,
      colorMode,
      createFrameFolder,
      divideFrameFolder,
      showToast,
    ]
  );

  return {
    textSession,
    setTextSession,
    textDragPreview,
    activeBalloon,
    setActiveBalloon,
    frameDragPreview,
    shapeDragPreview,
    lassoFillPreview,
    openLayerForEditing,
    isPipetteSamplingRef,
    handleSampleColor,
    handleConfirmText,
    handleCancelText,
    handleDeleteText,
    handleConfirmBalloon,
    handleDeleteBalloon,
    handleShapeFillPointerDown,
    handleShapeFillPointerMove,
    handleShapeFillPointerUp,
  };
}
