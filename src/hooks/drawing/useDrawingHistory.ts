import React, { useRef, useState, useCallback, useEffect } from 'react';
import {
  CanvasDimensions,
  CanvasColorMode,
  DirtyRect,
  DocumentStateDelta,
  HistoryActionType,
  HistoryItem,
  HistoryItemMeta,
  LayerItem,
  LayerTreeDelta,
  TileDelta,
  VectorStroke,
} from '../../types/editor';
import {
  SparseTileGrid,
  globalTileGrid,
  parseTileKey,
  releaseTemporaryCanvas,
} from '../../utils/tileEngine';
import { UndoCacheManager, globalUndoCache } from '../../utils/undoCache';
import { documentStore } from '../../utils/documentStore';
import { performanceManager } from '../../utils/performanceManager';
import { multiplayerService } from '../../services/multiplayerService';
import { recoveryService } from '../../services/recoveryService';
import {
  clearNativeLayer,
  fromNativeLayerNodeMeta,
  isNativeCanvasActive,
  nativeGetHistory,
  nativeJumpHistory,
  nativePushHistoryMeta,
  nativeRedo,
  nativeResetHistory,
  nativeSelectiveRedo,
  nativeSelectiveUndo,
  nativeUndo,
  NativeHistoryMutationResult,
  NativeHistoryStateSnapshot,
  requestNativeThumbnails,
  subscribeNativeHistory,
} from '../../utils/nativeEngineBridge';
import { documentStoreActions } from '../../stores';
import { renderVectorLayer } from '../../utils/vectorEngine';
import { createCanvasThumbnail, formatTime, get2DContext } from '../../utils/canvasUtils';
import { canEditLayer } from '../../utils/collabPermissions';
import {
  applyConflictAwareTileDeltas,
  applySelectiveVectorStep,
  markVectorStrokeDeleted,
} from '../../utils/collabUndoUtils';
import {
  ApplyDocumentStateDeltaFn,
  ApplyLayerTreeDeltaFn,
  isBackgroundLayerId,
  LastStrokeEndState,
  PushHistoryStepFn,
} from './types';
import { t } from '../../i18n';

function rerenderVectorStrokesToGrid(
  targetLayerId: string,
  strokes: VectorStroke[],
  isMono: boolean,
  dims: CanvasDimensions,
  grid: SparseTileGrid
): void {
  grid.clearLayer(targetLayerId);
  if (strokes.length === 0 || typeof document === 'undefined' || dims.width <= 0 || dims.height <= 0) {
    return;
  }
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
  if (vw <= 0 || vh <= 0) return;

  const tempVec = document.createElement('canvas');
  tempVec.width = vw;
  tempVec.height = vh;
  const cCtx = get2DContext(tempVec);
  if (cCtx) {
    cCtx.save();
    cCtx.translate(-vx, -vy);
    renderVectorLayer(cCtx, strokes);
    cCtx.restore();
    const subData = cCtx.getImageData(0, 0, vw, vh);
    grid.writeImageData(
      targetLayerId,
      subData,
      vx,
      vy,
      isMono ? 'monochrome-1bit' : 'color-32bit'
    );
  }
  releaseTemporaryCanvas(tempVec);
}

type IdleCallbackWindow = Window & {
  requestIdleCallback?: (cb: () => void, options?: { timeout: number }) => number;
  cancelIdleCallback?: (id: number) => void;
};

export interface UseDrawingHistoryParams {
  activeSessionId?: string | null;
  tileGrid?: SparseTileGrid;
  activeLayerId: string;
  activeLayerLocked: boolean;
  dimensions: CanvasDimensions;
  dimensionsRef: React.MutableRefObject<CanvasDimensions>;
  activeLayerIdRef: React.MutableRefObject<string>;
  colorModeRef: React.MutableRefObject<CanvasColorMode>;
  layersRef: React.MutableRefObject<LayerItem[] | undefined>;
  onUpdateLayerThumbnail: (layerId: string, immediate?: boolean) => void;
  onApplyLayerTreeDeltaRef?: React.MutableRefObject<ApplyLayerTreeDeltaFn | undefined>;
  onApplyDocumentStateDeltaRef?: React.MutableRefObject<ApplyDocumentStateDeltaFn | undefined>;
  onUpdateMaskThumbnailRef: React.MutableRefObject<((layerId: string) => void) | undefined>;
  isDrawingRef: React.MutableRefObject<boolean>;
  lastStrokeEndRef: React.MutableRefObject<LastStrokeEndState | null>;
  abortActiveStrokeRef: React.MutableRefObject<() => void>;
}

export interface SelectiveUndoResult {
  strokeId?: string;
  layerId: string;
  tileDeltas?: TileDelta[];
  syncedRemotely?: boolean;
  hadContestedTiles?: boolean;
  preservedPeerEdits?: boolean;
  conflictNotice?: string;
}

export interface UseDrawingHistoryResult {
  activeSessionIdRef: React.MutableRefObject<string | null>;
  activeTileGridRef: React.MutableRefObject<SparseTileGrid>;
  activeUndoCacheRef: React.MutableRefObject<UndoCacheManager>;
  historyList: HistoryItemMeta[];
  historyIndex: number;
  canUndo: boolean;
  canRedo: boolean;
  pushHistoryStep: PushHistoryStepFn;
  flushPendingHistoryTasks: () => void;
  enqueueHistoryTask: (task: () => void) => void;
  jumpToHistoryIndex: (targetIndex: number) => Promise<void>;
  undo: () => void;
  redo: () => void;
  selectiveUndo: (
    peerIdToUndo?: string | number,
    strokeIdToUndo?: string
  ) => Promise<SelectiveUndoResult | null>;
  selectiveRedo: (
    peerIdToRedo?: string | number
  ) => Promise<SelectiveUndoResult | null>;
  clearCanvas: () => void;
  resetHistory: (targetDocumentId?: string) => void;
}

export function useDrawingHistory({
  activeSessionId,
  tileGrid,
  activeLayerId,
  activeLayerLocked,
  dimensions,
  dimensionsRef,
  activeLayerIdRef,
  colorModeRef,
  layersRef,
  onUpdateLayerThumbnail,
  onApplyLayerTreeDeltaRef,
  onApplyDocumentStateDeltaRef,
  onUpdateMaskThumbnailRef,
  isDrawingRef,
  lastStrokeEndRef,
  abortActiveStrokeRef,
}: UseDrawingHistoryParams): UseDrawingHistoryResult {
  const activeSessionIdRef = useRef<string | null>(activeSessionId ?? null);
  const activeTileGridRef = useRef<SparseTileGrid>(
    tileGrid ??
      (activeSessionId
        ? documentStore.getOrCreateSession(activeSessionId).tileGrid
        : globalTileGrid)
  );
  const activeUndoCacheRef = useRef<UndoCacheManager>(
    activeSessionId
      ? documentStore.getOrCreateSession(activeSessionId).undoCache
      : globalUndoCache
  );

  const initialSession = activeSessionId
    ? documentStore.getOrCreateSession(activeSessionId)
    : null;
  const historyRef = useRef<HistoryItem[]>(initialSession ? initialSession.history : []);
  const historyIndexRef = useRef<number>(initialSession ? initialSession.historyIndex : -1);
  const localRedoStackRef = useRef<string[]>(
    initialSession ? initialSession.localRedoStack : []
  );
  const historyQueueRef = useRef<Promise<void>>(Promise.resolve());
  const inFlightHistoryOpsRef = useRef<number>(0);
  const pendingTargetIndexRef = useRef<number | null>(null);

  const [historyList, setHistoryList] = useState<HistoryItemMeta[]>([]);
  const [historyIndex, setHistoryIndex] = useState<number>(-1);
  const [canUndo, setCanUndo] = useState(false);
  const [canRedo, setCanRedo] = useState(false);

  if (tileGrid) {
    activeTileGridRef.current = tileGrid;
  } else if (activeSessionId) {
    const sess = documentStore.getOrCreateSession(activeSessionId);
    activeTileGridRef.current = sess.tileGrid;
    activeUndoCacheRef.current = sess.undoCache;
  }

  const persistSessionHistory = useCallback((docId?: string | null) => {
    const targetDocId = docId !== undefined ? docId : activeSessionIdRef.current;
    if (!targetDocId) return;
    const sess = documentStore.getSession(targetDocId);
    if (sess) {
      sess.history = historyRef.current;
      sess.historyIndex = historyIndexRef.current;
      sess.localRedoStack = localRedoStackRef.current;
    }
  }, []);

  const syncHistoryState = useCallback(() => {
    const idx = historyIndexRef.current;
    const history = historyRef.current;
    const len = history.length;

    if (localRedoStackRef.current.length > 0) {
      const undoneIds = new Set<string>();
      for (let i = 0; i < len; i++) {
        if (history[i].undone) undoneIds.add(history[i].id);
      }
      localRedoStackRef.current = localRedoStackRef.current.filter((id) => undoneIds.has(id));
    }

    const hasSelectiveState =
      multiplayerService.isConnected() ||
      localRedoStackRef.current.length > 0 ||
      history.some((it) => Boolean(it.undone));

    setHistoryIndex(idx);
    if (hasSelectiveState) {
      let hasUndoableLocal = false;
      for (let i = Math.min(idx, len - 1); i >= 1; i--) {
        const it = history[i];
        if (it.type !== 'initial' && !it.undone && (!it.peerId || it.peerId === 'local')) {
          hasUndoableLocal = true;
          break;
        }
      }
      const hasForwardLocal =
        idx >= 0 &&
        idx < len - 1 &&
        (!history[idx + 1]?.peerId || history[idx + 1]?.peerId === 'local');
      setCanUndo(hasUndoableLocal);
      setCanRedo(localRedoStackRef.current.length > 0 || hasForwardLocal);
    } else {
      setCanUndo(idx > 0);
      setCanRedo(idx >= 0 && idx < len - 1);
    }

    setHistoryList(
      history.map((item) => ({
        id: item.id,
        type: item.type,
        label: item.label,
        timestamp: item.timestamp,
        timeFormatted: item.timeFormatted,
        thumbnailUrl: item.thumbnailUrl,
        layerId: item.layerId,
        ...(item.undone ? { undone: true } : {}),
      }))
    );
  }, []);

  const applyNativeHistorySnapshot = useCallback((snap: NativeHistoryStateSnapshot) => {
    historyIndexRef.current = snap.index;
    setHistoryIndex(snap.index);
    setCanUndo(snap.canUndo);
    setCanRedo(snap.canRedo);
    setHistoryList(snap.items);
  }, []);

  const applyNativeMutationResult = useCallback(
    (res: NativeHistoryMutationResult | null) => {
      if (!res) return;
      applyNativeHistorySnapshot(res.doc.history);
      if (res.dimensionsChanged) {
        dimensionsRef.current = res.doc.dimensions;
        documentStoreActions.setDimensions(res.doc.dimensions, res.doc.id);
      }
      if (res.layersChanged) {
        const hydrated = res.doc.layers.map(fromNativeLayerNodeMeta);
        const prevLayers = layersRef.current ?? [];
        const prevActive = activeLayerIdRef.current;
        const nextActive = res.doc.activeLayerId ?? hydrated[0]?.id ?? '';
        layersRef.current = hydrated;
        if (nextActive) {
          activeLayerIdRef.current = nextActive;
        }
        onApplyLayerTreeDeltaRef?.current?.(
          {
            beforeLayers: prevLayers,
            afterLayers: hydrated,
            beforeActiveLayerId: prevActive,
            afterActiveLayerId: nextActive,
          },
          'redo'
        );
      }
      if (res.changedLayerIds.length > 0) {
        void requestNativeThumbnails(res.doc.id, res.changedLayerIds);
      }
    },
    [activeLayerIdRef, applyNativeHistorySnapshot, dimensionsRef, layersRef, onApplyLayerTreeDeltaRef]
  );

  // Phase 2: Subscribe to live Rust CoW history updates (e.g. native DX12 brush stroke commits)
  useEffect(() => {
    return subscribeNativeHistory((ev) => {
      if (!isNativeCanvasActive()) return;
      if (activeSessionIdRef.current && ev.docId !== activeSessionIdRef.current) return;
      applyNativeHistorySnapshot(ev.history);
    });
  }, [applyNativeHistorySnapshot]);

  const ensureInitialHistory = useCallback(() => {
    if (isNativeCanvasActive()) return;
    if (historyRef.current.length === 0) {
      const now = Date.now();
      const targetLayerId = activeLayerIdRef.current;
      const dims = dimensionsRef.current;
      const grid = activeTileGridRef.current;
      const initialThumb = targetLayerId
        ? createCanvasThumbnail(
            { grid, layerId: targetLayerId, dimensions: dims },
            !isBackgroundLayerId(targetLayerId)
          )
        : '';

      const initialItem: HistoryItem = {
        id: `hist-init-${now}`,
        type: 'initial',
        label: t('New Document'),
        timestamp: now,
        timeFormatted: formatTime(now),
        thumbnailUrl: initialThumb,
        imageData: undefined,
        beforeImageData: null,
        afterImageData: null,
        layerId: targetLayerId,
      };

      historyRef.current = [initialItem];
      historyIndexRef.current = 0;
      persistSessionHistory();
      syncHistoryState();
    }
  }, [activeLayerIdRef, dimensionsRef, persistSessionHistory, syncHistoryState]);

  const pushHistoryStep = useCallback<PushHistoryStepFn>(
    (
      actionType: HistoryActionType,
      label: string,
      beforeData: ImageData | null,
      afterData: ImageData | null,
      targetLayerId: string,
      dirtyRect?: DirtyRect,
      explicitTileDeltas?: TileDelta[],
      vectorDelta?: { before: VectorStroke[]; after: VectorStroke[] },
      peerId?: string | number,
      strokeId?: string,
      isMaskEdit?: boolean,
      layerTreeDelta?: LayerTreeDelta,
      documentStateDelta?: DocumentStateDelta
    ) => {
      const docId = activeSessionIdRef.current;
      // Phase 2 Native Rust path: Rust owns all tile & layer CoW history — never duplicate pixel
      // buffers or TileDeltas in JS RAM/UndoCacheManager. Only push compact document-state metadata.
      if (isNativeCanvasActive() && docId) {
        if (documentStateDelta && !explicitTileDeltas?.length && !layerTreeDelta) {
          void nativePushHistoryMeta({
            docId,
            actionType,
            label,
            layerId: targetLayerId || null,
            documentStateDelta,
            coalesceKey: documentStateDelta.coalesceKey,
          }).then((snap) => {
            if (snap) applyNativeHistorySnapshot(snap);
          });
        }
        return;
      }

      ensureInitialHistory();
      const now = Date.now();
      const dims = dimensionsRef.current;
      const grid = activeTileGridRef.current;
      const undoCache = activeUndoCacheRef.current;

      let tileDeltas = explicitTileDeltas;

      const effectiveDirtyRect =
        dirtyRect ||
        (dims.width > 0 && dims.height > 0
          ? { x: 0, y: 0, width: dims.width, height: dims.height }
          : undefined);

      if (!isMaskEdit && !tileDeltas && effectiveDirtyRect && (beforeData || afterData)) {
        const activeLayer = layersRef.current?.find((l) => l.id === targetLayerId);
        const isMono =
          !isBackgroundLayerId(targetLayerId) &&
          (colorModeRef.current === 'monochrome' ||
            activeLayer?.expressionColor === 'monochrome');
        const targetFormat = isMono ? 'monochrome-1bit' : 'color-32bit';

        if (beforeData) {
          const bx =
            beforeData.width === effectiveDirtyRect.width &&
            beforeData.height === effectiveDirtyRect.height
              ? effectiveDirtyRect.x
              : 0;
          const by =
            beforeData.width === effectiveDirtyRect.width &&
            beforeData.height === effectiveDirtyRect.height
              ? effectiveDirtyRect.y
              : 0;
          grid.writeImageData(targetLayerId, beforeData, bx, by, targetFormat);
        }

        const beforeSnapshot = grid.snapshotTilesInRect(targetLayerId, effectiveDirtyRect);

        if (afterData) {
          const ax =
            afterData.width === effectiveDirtyRect.width &&
            afterData.height === effectiveDirtyRect.height
              ? effectiveDirtyRect.x
              : 0;
          const ay =
            afterData.width === effectiveDirtyRect.width &&
            afterData.height === effectiveDirtyRect.height
              ? effectiveDirtyRect.y
              : 0;
          grid.writeImageData(targetLayerId, afterData, ax, ay, targetFormat);
        } else if (actionType === 'clear') {
          grid.clearLayer(targetLayerId);
        }

        tileDeltas = grid.computeDeltasFromSnapshot(
          beforeSnapshot,
          targetLayerId,
          effectiveDirtyRect
        );
      }

      const hasDeltas = Boolean(tileDeltas && tileDeltas.length > 0);

      // Coalesce rapid continuous property slider edits (e.g. opacity, tone frequency) into one undo step
      if (
        !hasDeltas &&
        layerTreeDelta?.coalesceKey &&
        layerTreeDelta.beforeLayers &&
        layerTreeDelta.afterLayers &&
        historyIndexRef.current >= 0 &&
        historyIndexRef.current === historyRef.current.length - 1
      ) {
        const topItem = historyRef.current[historyIndexRef.current];
        if (
          topItem &&
          topItem.layerTreeDelta?.coalesceKey === layerTreeDelta.coalesceKey &&
          topItem.layerTreeDelta.beforeLayers &&
          now - topItem.timestamp <= 800
        ) {
          topItem.label = label;
          topItem.timestamp = now;
          topItem.timeFormatted = formatTime(now);
          topItem.layerTreeDelta = {
            ...topItem.layerTreeDelta,
            afterLayers: layerTreeDelta.afterLayers,
            afterActiveLayerId: layerTreeDelta.afterActiveLayerId,
          };
          persistSessionHistory(docId);
          syncHistoryState();
          return;
        }
      }

      // Coalesce rapid continuous document state edits (e.g. ruler handle drag, animation FPS/settings)
      if (
        !hasDeltas &&
        !layerTreeDelta &&
        documentStateDelta?.coalesceKey &&
        historyIndexRef.current >= 0 &&
        historyIndexRef.current === historyRef.current.length - 1
      ) {
        const topItem = historyRef.current[historyIndexRef.current];
        if (
          topItem &&
          !topItem.tileDeltas &&
          !topItem.layerTreeDelta &&
          topItem.documentStateDelta?.coalesceKey === documentStateDelta.coalesceKey &&
          now - topItem.timestamp <= 800
        ) {
          topItem.label = label;
          topItem.timestamp = now;
          topItem.timeFormatted = formatTime(now);
          topItem.documentStateDelta = {
            ...topItem.documentStateDelta,
            ...(documentStateDelta.afterDimensions !== undefined
              ? { afterDimensions: documentStateDelta.afterDimensions }
              : {}),
            ...(documentStateDelta.afterPerspectiveRuler !== undefined
              ? { afterPerspectiveRuler: documentStateDelta.afterPerspectiveRuler }
              : {}),
            ...(documentStateDelta.afterStraightRuler !== undefined
              ? { afterStraightRuler: documentStateDelta.afterStraightRuler }
              : {}),
            ...(documentStateDelta.afterAnimationTimeline !== undefined
              ? { afterAnimationTimeline: documentStateDelta.afterAnimationTimeline }
              : {}),
            ...(documentStateDelta.afterSelection !== undefined
              ? { afterSelection: documentStateDelta.afterSelection }
              : {}),
          };
          persistSessionHistory(docId);
          syncHistoryState();
          return;
        }
      }

      let tileRemoteEpochs: Record<string, number> | undefined;
      if (hasDeltas && tileDeltas) {
        tileRemoteEpochs = {};
        for (let i = 0; i < tileDeltas.length; i++) {
          const d = tileDeltas[i];
          tileRemoteEpochs[d.key] = d.remoteEpoch ?? grid.getTileRemoteEpoch(d.key);
        }
      }

      const item: HistoryItem = {
        id: `hist-${now}-${Math.random().toString(36).substring(2, 7)}`,
        type: actionType,
        label,
        timestamp: now,
        timeFormatted: formatTime(now),
        thumbnailUrl: '',
        layerId: targetLayerId,
        beforeImageData: hasDeltas ? null : beforeData,
        afterImageData: hasDeltas ? null : afterData,
        imageData: hasDeltas ? undefined : afterData || undefined,
        dirtyRect: effectiveDirtyRect,
        tileDeltas: hasDeltas ? tileDeltas : undefined,
        tileRemoteEpochs,
        vectorStrokesDelta: vectorDelta,
        layerTreeDelta,
        documentStateDelta,
        peerId,
        strokeId,
        isMaskEdit,
      };

      const isRemoteStep = peerId !== undefined && peerId !== 'local';
      let newHistory: HistoryItem[];
      if (isRemoteStep) {
        // Remote steps append without discarding the local user's collaborative redo stack
        newHistory = [...historyRef.current, item];
      } else {
        localRedoStackRef.current = [];
        const sliced = historyRef.current.slice(0, historyIndexRef.current + 1);
        newHistory = sliced.filter(
          (it) => !(it.undone && (!it.peerId || it.peerId === 'local'))
        );
        newHistory.push(item);
      }

      const maxHistorySteps = Math.max(
        10,
        Math.min(200, performanceManager.getConfig().maxHistorySteps || 50)
      );
      while (newHistory.length > maxHistorySteps) {
        const evicted = newHistory.shift();
        if (evicted && localRedoStackRef.current.length > 0) {
          localRedoStackRef.current = localRedoStackRef.current.filter((id) => id !== evicted.id);
        }
      }

      historyRef.current = newHistory;
      historyIndexRef.current = newHistory.length - 1;
      pendingTargetIndexRef.current = null;
      persistSessionHistory(docId);

      if (targetLayerId && dims.width > 0 && dims.height > 0) {
        const isLarge = dims.width * dims.height > 1024 * 1024;
        if (isLarge && hasDeltas) {
          const existingLayerThumb =
            layersRef.current?.find((l) => l.id === targetLayerId)?.thumbnailUrl || '';
          item.thumbnailUrl = existingLayerThumb;
        } else if (!documentStateDelta || hasDeltas || layerTreeDelta) {
          item.thumbnailUrl = createCanvasThumbnail(
            { grid, layerId: targetLayerId, dimensions: dims },
            !isBackgroundLayerId(targetLayerId)
          );
        }
      }
      syncHistoryState();

      if (tileDeltas && tileDeltas.length > 0) {
        const registerPromise = docId
          ? documentStore.registerUndoStep(docId, item)
          : undoCache.registerStep(
              item,
              historyRef.current,
              performanceManager.getConfig().undoRamSteps
            );
        registerPromise.catch((err) => {
          console.warn('[History] LRU cache registration failed:', err);
        });
      }

      if ((tileDeltas && tileDeltas.length > 0) || vectorDelta) {
        const sessionKey = docId || recoveryService.getCurrentSessionId() || 'default-session';
        recoveryService.logStrokeDelta(sessionKey, tileDeltas, vectorDelta, targetLayerId);
      }

      // Broadcast authoritative LZ4 BINARY_TILEs after any local raster op (fill, transform, liquify, filter, tonal, shape, etc.)
      // Strokes are already broadcast immediately on pointerup and deduped via WeakSet inside sendTileDeltas.
      if (
        !peerId &&
        !isMaskEdit &&
        tileDeltas &&
        tileDeltas.length > 0 &&
        multiplayerService.isConnected()
      ) {
        multiplayerService.sendTileDeltas(tileDeltas, grid);
      }
    },
    [colorModeRef, dimensionsRef, ensureInitialHistory, layersRef, persistSessionHistory, syncHistoryState]
  );

  const pendingHistoryTasksRef = useRef<Array<() => void>>([]);
  const idleCallbackIdRef = useRef<number | ReturnType<typeof setTimeout> | null>(null);

  const flushPendingHistoryTasks = useCallback(() => {
    if (idleCallbackIdRef.current !== null) {
      const win = typeof window !== 'undefined' ? (window as IdleCallbackWindow) : null;
      if (win?.cancelIdleCallback && typeof idleCallbackIdRef.current === 'number') {
        win.cancelIdleCallback(idleCallbackIdRef.current);
      } else {
        clearTimeout(idleCallbackIdRef.current as ReturnType<typeof setTimeout>);
      }
      idleCallbackIdRef.current = null;
    }
    const tasks = pendingHistoryTasksRef.current.splice(0);
    for (const task of tasks) {
      try {
        task();
      } catch (err) {
        console.warn('[History] Error flushing pending history task:', err);
      }
    }
  }, []);

  const enqueueHistoryTask = useCallback(
    (task: () => void) => {
      pendingHistoryTasksRef.current.push(task);
      if (idleCallbackIdRef.current === null) {
        const win = typeof window !== 'undefined' ? (window as IdleCallbackWindow) : null;
        const scheduleRun = () => {
          if (win?.requestIdleCallback) {
            idleCallbackIdRef.current = win.requestIdleCallback(runTasks, { timeout: 1200 });
          } else {
            idleCallbackIdRef.current = setTimeout(runTasks, 32);
          }
        };
        const runTasks = () => {
          idleCallbackIdRef.current = null;
          if (isDrawingRef.current) {
            scheduleRun();
            return;
          }
          const sliceBudgetMs = 6;
          const start = typeof performance !== 'undefined' ? performance.now() : Date.now();
          while (pendingHistoryTasksRef.current.length > 0) {
            if (isDrawingRef.current) {
              break;
            }
            const nextTask = pendingHistoryTasksRef.current.shift();
            if (!nextTask) break;
            try {
              nextTask();
            } catch (err) {
              console.warn('[History] Error running idle history task:', err);
            }
            const elapsed =
              (typeof performance !== 'undefined' ? performance.now() : Date.now()) - start;
            if (elapsed >= sliceBudgetMs && pendingHistoryTasksRef.current.length > 0) {
              break;
            }
          }
          if (pendingHistoryTasksRef.current.length > 0) {
            scheduleRun();
          }
        };
        scheduleRun();
      }
    },
    [isDrawingRef]
  );

  const applySingleHistoryStep = useCallback(
    (
      item: HistoryItem,
      deltas: TileDelta[] | null,
      direction: 'undo' | 'redo',
      grid: SparseTileGrid,
      dims: CanvasDimensions
    ) => {
      let effectiveDims = dims;
      if (item.documentStateDelta) {
        const targetDims =
          direction === 'undo'
            ? item.documentStateDelta.beforeDimensions
            : item.documentStateDelta.afterDimensions;
        if (targetDims) {
          effectiveDims = targetDims;
          dimensionsRef.current = targetDims;
        }
        onApplyDocumentStateDeltaRef?.current?.(item.documentStateDelta, direction);
      }

      const targetLayerId = item.layerId || activeLayerId;
      const targetLayer = layersRef.current?.find((l) => l.id === targetLayerId);
      const dataToApply =
        direction === 'undo' ? item.beforeImageData : item.afterImageData || item.imageData;

      if (item.layerTreeDelta) {
        const applied = onApplyLayerTreeDeltaRef?.current?.(item.layerTreeDelta, direction);
        if (applied) {
          layersRef.current = applied.nextLayers;
          if (applied.nextActiveLayerId !== null) {
            activeLayerIdRef.current = applied.nextActiveLayerId;
          }
        }
        if (deltas && deltas.length > 0) {
          if (multiplayerService.isConnected()) {
            const res = applyConflictAwareTileDeltas(grid, deltas, direction, {
              actionType: item.type,
              recordedRemoteEpochs: item.tileRemoteEpochs,
            });
            if (res.appliedDeltas.length > 0) {
              multiplayerService.sendTileDeltas(res.appliedDeltas, grid, { force: true });
            }
          } else {
            grid.applyTileDeltas(deltas, direction);
          }
        }
        const liveLayerIds = new Set((layersRef.current ?? []).map((l) => l.id));
        const affectedLayerIds = new Set<string>();
        if (deltas) {
          for (const d of deltas) {
            affectedLayerIds.add(parseTileKey(d.key).layerId);
          }
        }
        if (applied) {
          for (const added of applied.addedLayers) {
            affectedLayerIds.add(added.id);
          }
        }
        for (const lid of affectedLayerIds) {
          if (lid !== targetLayerId && liveLayerIds.has(lid)) {
            onUpdateLayerThumbnail(lid, true);
          }
        }
        grid.notifyChange(true);
      } else if (item.isMaskEdit && targetLayer?.maskCanvas) {
        const mCtx = get2DContext(targetLayer.maskCanvas);
        if (mCtx && dataToApply) {
          const mx =
            item.dirtyRect && dataToApply.width === item.dirtyRect.width ? item.dirtyRect.x : 0;
          const my =
            item.dirtyRect && dataToApply.height === item.dirtyRect.height ? item.dirtyRect.y : 0;
          mCtx.putImageData(dataToApply, mx, my);
          targetLayer.maskVersion = (targetLayer.maskVersion || 0) + 1;
          onUpdateMaskThumbnailRef.current?.(targetLayerId);
          if (multiplayerService.isConnected()) {
            multiplayerService.sendLayerMaskData(
              targetLayerId,
              targetLayer.maskCanvas,
              item.dirtyRect
            );
          }
        }
      } else if (item.vectorStrokesDelta && targetLayer) {
        targetLayer.vectorStrokes =
          direction === 'undo' ? item.vectorStrokesDelta.before : item.vectorStrokesDelta.after;
        const isMono = targetLayer.expressionColor === 'monochrome';
        rerenderVectorStrokesToGrid(
          targetLayerId,
          targetLayer.vectorStrokes,
          isMono,
          effectiveDims,
          grid
        );
        if (multiplayerService.isConnected()) {
          multiplayerService.sendLayerUpdate(targetLayerId, {
            vectorStrokes: targetLayer.vectorStrokes,
          });
        }
      } else if (deltas && deltas.length > 0) {
        let appliedForThumbs: TileDelta[] = deltas;
        if (multiplayerService.isConnected()) {
          const res = applyConflictAwareTileDeltas(grid, deltas, direction, {
            actionType: item.type,
            recordedRemoteEpochs: item.tileRemoteEpochs,
          });
          appliedForThumbs = res.appliedDeltas;
          if (res.appliedDeltas.length > 0) {
            multiplayerService.sendTileDeltas(res.appliedDeltas, grid, { force: true });
          }
        } else {
          grid.applyTileDeltas(deltas, direction);
        }

        const affectedLayerIds = new Set<string>();
        for (const d of appliedForThumbs) {
          affectedLayerIds.add(parseTileKey(d.key).layerId);
        }
        for (const lid of affectedLayerIds) {
          if (lid !== targetLayerId) {
            onUpdateLayerThumbnail(lid, true);
          }
        }
      } else {
        const isMono =
          !isBackgroundLayerId(targetLayerId) &&
          (targetLayer?.expressionColor === 'monochrome' ||
            colorModeRef.current === 'monochrome');
        const targetFormat = isMono ? 'monochrome-1bit' : 'color-32bit';

        if (dataToApply) {
          const ax =
            item.dirtyRect &&
            dataToApply.width === item.dirtyRect.width &&
            dataToApply.height === item.dirtyRect.height
              ? item.dirtyRect.x
              : 0;
          const ay =
            item.dirtyRect &&
            dataToApply.width === item.dirtyRect.width &&
            dataToApply.height === item.dirtyRect.height
              ? item.dirtyRect.y
              : 0;
          grid.writeImageData(targetLayerId, dataToApply, ax, ay, targetFormat);
        } else if (item.type === 'initial') {
          if (isBackgroundLayerId(targetLayerId)) {
            grid.fillLayerSolidWhite(
              targetLayerId,
              effectiveDims.width,
              effectiveDims.height,
              'color-32bit'
            );
          } else {
            grid.clearLayer(targetLayerId);
          }
        }
      }

      const hasVisualLayerChange = Boolean(
        item.layerTreeDelta ||
          item.isMaskEdit ||
          item.vectorStrokesDelta ||
          (deltas && deltas.length > 0) ||
          dataToApply ||
          item.type === 'initial'
      );

      if (
        hasVisualLayerChange &&
        targetLayerId &&
        (!item.layerTreeDelta ||
          (layersRef.current ?? []).some((l) => l.id === targetLayerId))
      ) {
        onUpdateLayerThumbnail(targetLayerId, true);
      }
    },
    [
      activeLayerId,
      activeLayerIdRef,
      colorModeRef,
      dimensionsRef,
      layersRef,
      onApplyDocumentStateDeltaRef,
      onApplyLayerTreeDeltaRef,
      onUpdateLayerThumbnail,
      onUpdateMaskThumbnailRef,
    ]
  );

  const jumpToHistoryIndex = useCallback(
    (targetIndex: number): Promise<void> => {
      flushPendingHistoryTasks();
      if (isDrawingRef.current) {
        abortActiveStrokeRef.current();
      }
      lastStrokeEndRef.current = null;

      const nativeDocId = isNativeCanvasActive() ? activeSessionIdRef.current : null;
      if (nativeDocId) {
        return nativeJumpHistory(nativeDocId, targetIndex)
          .then((res) => applyNativeMutationResult(res))
          .catch((err) => {
            console.warn('[History] Native jumpToHistoryIndex failed:', err);
          });
      }

      // Fast synchronous path when no async history job is in flight and every touched step is
      // already resident in RAM (eliminates Ctrl+Z -> quick-draw race conditions).
      if (inFlightHistoryOpsRef.current === 0) {
        if (targetIndex < 0 || targetIndex >= historyRef.current.length) {
          return Promise.resolve();
        }
        const currentIndex = historyIndexRef.current;
        if (targetIndex === currentIndex) {
          return Promise.resolve();
        }

        const undoCache = activeUndoCacheRef.current;
        let canRunSync = true;
        if (targetIndex < currentIndex) {
          for (let i = currentIndex; i > targetIndex; i--) {
            const item = historyRef.current[i];
            if (item && !undoCache.canResolveDeltasSync(item)) {
              canRunSync = false;
              break;
            }
          }
        } else {
          for (let i = currentIndex + 1; i <= targetIndex; i++) {
            const item = historyRef.current[i];
            if (item && !undoCache.canResolveDeltasSync(item)) {
              canRunSync = false;
              break;
            }
          }
        }

        if (canRunSync) {
          const grid = activeTileGridRef.current;
          if (targetIndex < currentIndex) {
            for (let i = currentIndex; i > targetIndex; i--) {
              const item = historyRef.current[i];
              if (item) {
                const deltas = undoCache.resolveDeltasSync(item);
                applySingleHistoryStep(item, deltas, 'undo', grid, dimensionsRef.current);
              }
            }
          } else {
            for (let i = currentIndex + 1; i <= targetIndex; i++) {
              const item = historyRef.current[i];
              if (item) {
                const deltas = undoCache.resolveDeltasSync(item);
                applySingleHistoryStep(item, deltas, 'redo', grid, dimensionsRef.current);
              }
            }
          }
          historyIndexRef.current = targetIndex;
          pendingTargetIndexRef.current = null;
          persistSessionHistory();
          syncHistoryState();
          grid.notifyChange(true);
          return Promise.resolve();
        }
      }

      pendingTargetIndexRef.current = targetIndex;
      inFlightHistoryOpsRef.current++;
      const nextOp = historyQueueRef.current.then(async () => {
        if (targetIndex < 0 || targetIndex >= historyRef.current.length) return;
        const currentIndex = historyIndexRef.current;
        if (targetIndex === currentIndex) return;

        const grid = activeTileGridRef.current;
        const undoCache = activeUndoCacheRef.current;

        if (targetIndex < currentIndex) {
          for (let i = currentIndex; i > targetIndex; i--) {
            const item = historyRef.current[i];
            if (item) {
              const deltas = await undoCache.resolveDeltas(item);
              applySingleHistoryStep(item, deltas, 'undo', grid, dimensionsRef.current);
            }
          }
        } else {
          for (let i = currentIndex + 1; i <= targetIndex; i++) {
            const item = historyRef.current[i];
            if (item) {
              const deltas = await undoCache.resolveDeltas(item);
              applySingleHistoryStep(item, deltas, 'redo', grid, dimensionsRef.current);
            }
          }
        }

        historyIndexRef.current = targetIndex;
        persistSessionHistory();
        syncHistoryState();
        grid.notifyChange(true);
      });
      historyQueueRef.current = nextOp
        .catch((err) => {
          console.warn('[History] Error during jumpToHistoryIndex:', err);
        })
        .finally(() => {
          inFlightHistoryOpsRef.current = Math.max(0, inFlightHistoryOpsRef.current - 1);
          if (inFlightHistoryOpsRef.current === 0) {
            pendingTargetIndexRef.current = null;
          }
        });
      return historyQueueRef.current;
    },
    [
      abortActiveStrokeRef,
      applySingleHistoryStep,
      dimensionsRef,
      flushPendingHistoryTasks,
      isDrawingRef,
      lastStrokeEndRef,
      persistSessionHistory,
      syncHistoryState,
    ]
  );

  const undo = useCallback(() => {
    if (multiplayerService.isConnected() && multiplayerService.getLocalRole() === 'viewer') return;
    flushPendingHistoryTasks();
    if (isDrawingRef.current) {
      abortActiveStrokeRef.current();
    }
    const nativeDocId = isNativeCanvasActive() ? activeSessionIdRef.current : null;
    if (nativeDocId) {
      void nativeUndo(nativeDocId)
        .then((res) => applyNativeMutationResult(res))
        .catch((err) => console.warn('[History] Native undo failed:', err));
      return;
    }
    const baseIndex =
      pendingTargetIndexRef.current !== null
        ? pendingTargetIndexRef.current
        : historyIndexRef.current;
    if (baseIndex <= 0) return;
    jumpToHistoryIndex(baseIndex - 1);
  }, [abortActiveStrokeRef, applyNativeMutationResult, flushPendingHistoryTasks, isDrawingRef, jumpToHistoryIndex]);

  const selectiveUndo = useCallback(
    (
      peerIdToUndo?: string | number,
      strokeIdToUndo?: string
    ): Promise<SelectiveUndoResult | null> => {
      flushPendingHistoryTasks();
      if (isDrawingRef.current) {
        abortActiveStrokeRef.current();
      }
      lastStrokeEndRef.current = null;

      const nativeDocId = isNativeCanvasActive() ? activeSessionIdRef.current : null;
      if (nativeDocId) {
        return nativeSelectiveUndo(nativeDocId, peerIdToUndo, strokeIdToUndo)
          .then((res) => {
            if (!res) return null;
            applyNativeMutationResult(res);
            const outcome = res.selectiveOutcome;
            if (!outcome?.applied) return null;
            return {
              strokeId: outcome.strokeId ?? undefined,
              layerId: outcome.layerId ?? activeLayerId,
              hadContestedTiles: outcome.contestedTileCount > 0,
              preservedPeerEdits: outcome.preservedPeerEdits,
            };
          })
          .catch((err) => {
            console.warn('[History] Native selectiveUndo failed:', err);
            return null;
          });
      }

      let result: SelectiveUndoResult | null = null;
      const nextOp = historyQueueRef.current.then(async () => {
        const isLocalUndo = !peerIdToUndo || peerIdToUndo === 'local';
        if (
          isLocalUndo &&
          multiplayerService.isConnected() &&
          multiplayerService.getLocalRole() === 'viewer'
        ) {
          return;
        }

        const history = historyRef.current;
        const currIdx = Math.min(historyIndexRef.current, history.length - 1);
        const grid = activeTileGridRef.current;
        const undoCache = activeUndoCacheRef.current;
        const dims = dimensionsRef.current;

        let targetItemIdx = -1;

        // 1. Exact strokeId match when provided (reliable collaborative selective undo)
        if (strokeIdToUndo) {
          for (let i = currIdx; i >= 1; i--) {
            const item = history[i];
            if (item.type !== 'initial' && !item.undone && item.strokeId === strokeIdToUndo) {
              targetItemIdx = i;
              break;
            }
          }
        }

        // 2. Fallback to most recent active step matching peerId (only when no explicit strokeId was requested)
        if (targetItemIdx === -1 && !strokeIdToUndo) {
          for (let i = currIdx; i >= 1; i--) {
            const item = history[i];
            if (item.type === 'initial' || item.undone) continue;
            if (
              !peerIdToUndo ||
              item.peerId === peerIdToUndo ||
              (peerIdToUndo === 'local' && (!item.peerId || item.peerId === 'local'))
            ) {
              targetItemIdx = i;
              break;
            }
          }
        }

        // 3. Remote SELECTIVE_UNDO for a vector stroke not present in local history (e.g. late joiner)
        if (targetItemIdx === -1 && strokeIdToUndo) {
          const allLayers = layersRef.current ?? [];
          for (let i = 0; i < allLayers.length; i++) {
            const layer = allLayers[i];
            if (layer.type !== 'vector' || !layer.vectorStrokes?.length) continue;
            const marked = markVectorStrokeDeleted(layer.vectorStrokes, strokeIdToUndo);
            if (marked.changed) {
              layer.vectorStrokes = marked.nextStrokes;
              const isMono = layer.expressionColor === 'monochrome';
              rerenderVectorStrokesToGrid(layer.id, layer.vectorStrokes, isMono, dims, grid);
              onUpdateLayerThumbnail(layer.id, true);
              grid.notifyChange(true);
              result = {
                strokeId: strokeIdToUndo,
                layerId: layer.id,
                syncedRemotely: true,
              };
              return;
            }
          }
          return;
        }

        if (targetItemIdx === -1) return;

        const item = history[targetItemIdx];
        const targetLayerId = item.layerId || activeLayerId;
        const targetLayer = layersRef.current?.find((l) => l.id === targetLayerId);

        if (isLocalUndo && multiplayerService.isConnected()) {
          const myPeer = multiplayerService.getPeer();
          const myRole = multiplayerService.getLocalRole();
          if (myPeer) {
            const perm = canEditLayer(targetLayer, myPeer.id, myRole);
            if (!perm.allowed) {
              result = {
                strokeId: item.strokeId,
                layerId: targetLayerId,
                syncedRemotely: true,
                conflictNotice: perm.reason || t('Layer is locked by its owner'),
              };
              return;
            }
          }
        }

        let appliedDeltas: TileDelta[] | null = null;
        let syncedRemotely = false;
        let hadContestedTiles = false;
        let preservedPeerEdits = false;
        let conflictNotice: string | undefined;

        let effectiveDims = dims;
        if (item.documentStateDelta) {
          if (item.documentStateDelta.beforeDimensions) {
            effectiveDims = item.documentStateDelta.beforeDimensions;
            dimensionsRef.current = effectiveDims;
          }
          onApplyDocumentStateDeltaRef?.current?.(item.documentStateDelta, 'undo');
        }

        if (item.layerTreeDelta) {
          const resolvedDeltas = await undoCache.resolveDeltas(item);
          const applied = onApplyLayerTreeDeltaRef?.current?.(item.layerTreeDelta, 'undo');
          if (applied) {
            layersRef.current = applied.nextLayers;
            if (applied.nextActiveLayerId !== null) {
              activeLayerIdRef.current = applied.nextActiveLayerId;
            }
          }
          if (resolvedDeltas && resolvedDeltas.length > 0) {
            const tileRes = applyConflictAwareTileDeltas(grid, resolvedDeltas, 'undo', {
              actionType: item.type,
              recordedRemoteEpochs: item.tileRemoteEpochs,
            });
            appliedDeltas = tileRes.appliedDeltas;
            hadContestedTiles = tileRes.contestedTileCount > 0;
            preservedPeerEdits = tileRes.preservedPeerEdits;
            conflictNotice = tileRes.conflictNotice;
            if (isLocalUndo && multiplayerService.isConnected() && tileRes.appliedDeltas.length > 0) {
              multiplayerService.sendTileDeltas(tileRes.appliedDeltas, grid, { force: true });
            }
          }
          if (isLocalUndo && multiplayerService.isConnected()) {
            syncedRemotely = true;
          }
        } else if (item.isMaskEdit && targetLayer?.maskCanvas) {
          const mCtx = get2DContext(targetLayer.maskCanvas);
          if (mCtx && item.beforeImageData) {
            const mx =
              item.dirtyRect && item.beforeImageData.width === item.dirtyRect.width
                ? item.dirtyRect.x
                : 0;
            const my =
              item.dirtyRect && item.beforeImageData.height === item.dirtyRect.height
                ? item.dirtyRect.y
                : 0;
            mCtx.putImageData(item.beforeImageData, mx, my);
            targetLayer.maskVersion = (targetLayer.maskVersion || 0) + 1;
            onUpdateMaskThumbnailRef.current?.(targetLayerId);
            if (isLocalUndo && multiplayerService.isConnected()) {
              multiplayerService.sendLayerMaskData(
                targetLayerId,
                targetLayer.maskCanvas,
                item.dirtyRect
              );
              syncedRemotely = true;
            }
          }
        } else if (item.vectorStrokesDelta && targetLayer) {
          const vecRes = applySelectiveVectorStep(
            targetLayer.vectorStrokes || [],
            item.vectorStrokesDelta,
            'undo',
            strokeIdToUndo || item.strokeId
          );
          targetLayer.vectorStrokes = vecRes.nextStrokes;
          const isMono = targetLayer.expressionColor === 'monochrome';
          rerenderVectorStrokesToGrid(
            targetLayerId,
            targetLayer.vectorStrokes,
            isMono,
            effectiveDims,
            grid
          );
          if (isLocalUndo && multiplayerService.isConnected()) {
            if (vecRes.broadcastMode === 'selective-undo' && vecRes.selectiveUndoStrokeId) {
              multiplayerService.sendSelectiveUndo(vecRes.selectiveUndoStrokeId);
            } else if (vecRes.broadcastMode === 'layer-update') {
              multiplayerService.sendLayerUpdate(targetLayerId, {
                vectorStrokes: targetLayer.vectorStrokes,
              });
            }
            syncedRemotely = true;
          }
        } else {
          const resolvedDeltas = await undoCache.resolveDeltas(item);
          if (resolvedDeltas && resolvedDeltas.length > 0) {
            const tileRes = applyConflictAwareTileDeltas(grid, resolvedDeltas, 'undo', {
              actionType: item.type,
              recordedRemoteEpochs: item.tileRemoteEpochs,
            });
            appliedDeltas = tileRes.appliedDeltas;
            hadContestedTiles = tileRes.contestedTileCount > 0;
            preservedPeerEdits = tileRes.preservedPeerEdits;
            conflictNotice = tileRes.conflictNotice;
            if (isLocalUndo && multiplayerService.isConnected()) {
              if (tileRes.appliedDeltas.length > 0) {
                multiplayerService.sendTileDeltas(tileRes.appliedDeltas, grid, { force: true });
              }
              syncedRemotely = true;
            }
            const affectedLayerIds = new Set<string>();
            for (const d of tileRes.appliedDeltas) {
              affectedLayerIds.add(parseTileKey(d.key).layerId);
            }
            for (const lid of affectedLayerIds) {
              if (lid !== targetLayerId) {
                onUpdateLayerThumbnail(lid, true);
              }
            }
          } else if (item.beforeImageData) {
            const isMono =
              !isBackgroundLayerId(targetLayerId) &&
              (targetLayer?.expressionColor === 'monochrome' ||
                colorModeRef.current === 'monochrome');
            const bx =
              item.dirtyRect &&
              item.beforeImageData.width === item.dirtyRect.width &&
              item.beforeImageData.height === item.dirtyRect.height
                ? item.dirtyRect.x
                : 0;
            const by =
              item.dirtyRect &&
              item.beforeImageData.width === item.dirtyRect.width &&
              item.beforeImageData.height === item.dirtyRect.height
                ? item.dirtyRect.y
                : 0;
            grid.writeImageData(
              targetLayerId,
              item.beforeImageData,
              bx,
              by,
              isMono ? 'monochrome-1bit' : 'color-32bit'
            );
          }
        }

        // Preserve item as undone tombstone (never splice-delete) so collaborative Redo & remote history stay intact
        item.undone = true;
        if (isLocalUndo) {
          localRedoStackRef.current.push(item.id);
        }
        persistSessionHistory();
        syncHistoryState();

        const hasVisualLayerChange = Boolean(
          item.layerTreeDelta ||
            item.isMaskEdit ||
            item.vectorStrokesDelta ||
            (appliedDeltas && appliedDeltas.length > 0) ||
            item.beforeImageData
        );

        if (
          hasVisualLayerChange &&
          targetLayerId &&
          (!item.layerTreeDelta ||
            (layersRef.current ?? []).some((l) => l.id === targetLayerId))
        ) {
          onUpdateLayerThumbnail(targetLayerId);
        }
        grid.notifyChange(true);

        result = {
          strokeId: item.strokeId,
          layerId: targetLayerId,
          tileDeltas: appliedDeltas ?? undefined,
          syncedRemotely,
          hadContestedTiles,
          preservedPeerEdits,
          conflictNotice,
        };
      });

      historyQueueRef.current = nextOp.catch((err) => {
        console.warn('[History] Error during selectiveUndo:', err);
      });
      return historyQueueRef.current.then(() => result);
    },
    [
      abortActiveStrokeRef,
      activeLayerId,
      activeLayerIdRef,
      colorModeRef,
      dimensionsRef,
      flushPendingHistoryTasks,
      isDrawingRef,
      lastStrokeEndRef,
      layersRef,
      onApplyDocumentStateDeltaRef,
      onApplyLayerTreeDeltaRef,
      onUpdateLayerThumbnail,
      onUpdateMaskThumbnailRef,
      persistSessionHistory,
      syncHistoryState,
    ]
  );

  const selectiveRedo = useCallback(
    (peerIdToRedo?: string | number): Promise<SelectiveUndoResult | null> => {
      flushPendingHistoryTasks();
      if (isDrawingRef.current) {
        abortActiveStrokeRef.current();
      }
      lastStrokeEndRef.current = null;

      const nativeDocId = isNativeCanvasActive() ? activeSessionIdRef.current : null;
      if (nativeDocId) {
        return nativeSelectiveRedo(nativeDocId, peerIdToRedo)
          .then((res) => {
            if (!res) return null;
            applyNativeMutationResult(res);
            const outcome = res.selectiveOutcome;
            if (!outcome?.applied) return null;
            return {
              strokeId: outcome.strokeId ?? undefined,
              layerId: outcome.layerId ?? activeLayerId,
              hadContestedTiles: outcome.contestedTileCount > 0,
              preservedPeerEdits: outcome.preservedPeerEdits,
            };
          })
          .catch((err) => {
            console.warn('[History] Native selectiveRedo failed:', err);
            return null;
          });
      }

      let result: SelectiveUndoResult | null = null;
      const nextOp = historyQueueRef.current.then(async () => {
        const isLocalRedo = !peerIdToRedo || peerIdToRedo === 'local';
        if (
          isLocalRedo &&
          multiplayerService.isConnected() &&
          multiplayerService.getLocalRole() === 'viewer'
        ) {
          return;
        }

        const history = historyRef.current;
        const grid = activeTileGridRef.current;
        const undoCache = activeUndoCacheRef.current;
        const dims = dimensionsRef.current;

        let targetItem: HistoryItem | null = null;
        let poppedId: string | undefined;

        if (isLocalRedo) {
          while (localRedoStackRef.current.length > 0) {
            const candidateId = localRedoStackRef.current.pop()!;
            const found = history.find(
              (it) =>
                it.id === candidateId &&
                it.undone &&
                (!it.peerId || it.peerId === 'local')
            );
            if (found) {
              targetItem = found;
              poppedId = candidateId;
              break;
            }
          }
        } else {
          for (let i = history.length - 1; i >= 1; i--) {
            const candidate = history[i];
            if (candidate.undone && candidate.peerId === peerIdToRedo) {
              targetItem = candidate;
              break;
            }
          }
        }

        if (!targetItem) return;

        const targetLayerId = targetItem.layerId || activeLayerId;
        const targetLayer = layersRef.current?.find((l) => l.id === targetLayerId);

        if (isLocalRedo && multiplayerService.isConnected()) {
          const myPeer = multiplayerService.getPeer();
          const myRole = multiplayerService.getLocalRole();
          if (myPeer) {
            const perm = canEditLayer(targetLayer, myPeer.id, myRole);
            if (!perm.allowed) {
              if (poppedId) {
                localRedoStackRef.current.push(poppedId);
              }
              result = {
                strokeId: targetItem.strokeId,
                layerId: targetLayerId,
                syncedRemotely: true,
                conflictNotice: perm.reason || t('Layer is locked by its owner'),
              };
              return;
            }
          }
        }

        let appliedDeltas: TileDelta[] | null = null;
        let syncedRemotely = false;
        let hadContestedTiles = false;
        let preservedPeerEdits = false;
        let conflictNotice: string | undefined;

        let effectiveDims = dims;
        if (targetItem.documentStateDelta) {
          if (targetItem.documentStateDelta.afterDimensions) {
            effectiveDims = targetItem.documentStateDelta.afterDimensions;
            dimensionsRef.current = effectiveDims;
          }
          onApplyDocumentStateDeltaRef?.current?.(targetItem.documentStateDelta, 'redo');
        }

        if (targetItem.layerTreeDelta) {
          const resolvedDeltas = await undoCache.resolveDeltas(targetItem);
          const applied = onApplyLayerTreeDeltaRef?.current?.(targetItem.layerTreeDelta, 'redo');
          if (applied) {
            layersRef.current = applied.nextLayers;
            if (applied.nextActiveLayerId !== null) {
              activeLayerIdRef.current = applied.nextActiveLayerId;
            }
          }
          if (resolvedDeltas && resolvedDeltas.length > 0) {
            const tileRes = applyConflictAwareTileDeltas(grid, resolvedDeltas, 'redo', {
              actionType: targetItem.type,
              recordedRemoteEpochs: targetItem.tileRemoteEpochs,
            });
            appliedDeltas = tileRes.appliedDeltas;
            hadContestedTiles = tileRes.contestedTileCount > 0;
            preservedPeerEdits = tileRes.preservedPeerEdits;
            conflictNotice = tileRes.conflictNotice;
            if (isLocalRedo && multiplayerService.isConnected() && tileRes.appliedDeltas.length > 0) {
              multiplayerService.sendTileDeltas(tileRes.appliedDeltas, grid, { force: true });
            }
          }
          if (isLocalRedo && multiplayerService.isConnected()) {
            syncedRemotely = true;
          }
        } else if (targetItem.isMaskEdit && targetLayer?.maskCanvas) {
          const mCtx = get2DContext(targetLayer.maskCanvas);
          const redoImg = targetItem.afterImageData || targetItem.imageData;
          if (mCtx && redoImg) {
            const mx =
              targetItem.dirtyRect && redoImg.width === targetItem.dirtyRect.width
                ? targetItem.dirtyRect.x
                : 0;
            const my =
              targetItem.dirtyRect && redoImg.height === targetItem.dirtyRect.height
                ? targetItem.dirtyRect.y
                : 0;
            mCtx.putImageData(redoImg, mx, my);
            targetLayer.maskVersion = (targetLayer.maskVersion || 0) + 1;
            onUpdateMaskThumbnailRef.current?.(targetLayerId);
            if (isLocalRedo && multiplayerService.isConnected()) {
              multiplayerService.sendLayerMaskData(
                targetLayerId,
                targetLayer.maskCanvas,
                targetItem.dirtyRect
              );
              syncedRemotely = true;
            }
          }
        } else if (targetItem.vectorStrokesDelta && targetLayer) {
          const vecRes = applySelectiveVectorStep(
            targetLayer.vectorStrokes || [],
            targetItem.vectorStrokesDelta,
            'redo',
            targetItem.strokeId
          );
          targetLayer.vectorStrokes = vecRes.nextStrokes;
          const isMono = targetLayer.expressionColor === 'monochrome';
          rerenderVectorStrokesToGrid(
            targetLayerId,
            targetLayer.vectorStrokes,
            isMono,
            effectiveDims,
            grid
          );
          if (isLocalRedo && multiplayerService.isConnected()) {
            if (vecRes.broadcastMode === 'layer-update') {
              multiplayerService.sendLayerUpdate(targetLayerId, {
                vectorStrokes: targetLayer.vectorStrokes,
              });
            }
            syncedRemotely = true;
          }
        } else {
          const resolvedDeltas = await undoCache.resolveDeltas(targetItem);
          if (resolvedDeltas && resolvedDeltas.length > 0) {
            const tileRes = applyConflictAwareTileDeltas(grid, resolvedDeltas, 'redo', {
              actionType: targetItem.type,
              recordedRemoteEpochs: targetItem.tileRemoteEpochs,
            });
            appliedDeltas = tileRes.appliedDeltas;
            hadContestedTiles = tileRes.contestedTileCount > 0;
            preservedPeerEdits = tileRes.preservedPeerEdits;
            conflictNotice = tileRes.conflictNotice;
            if (isLocalRedo && multiplayerService.isConnected()) {
              if (tileRes.appliedDeltas.length > 0) {
                multiplayerService.sendTileDeltas(tileRes.appliedDeltas, grid, { force: true });
              }
              syncedRemotely = true;
            }
            const affectedLayerIds = new Set<string>();
            for (const d of tileRes.appliedDeltas) {
              affectedLayerIds.add(parseTileKey(d.key).layerId);
            }
            for (const lid of affectedLayerIds) {
              if (lid !== targetLayerId) {
                onUpdateLayerThumbnail(lid, true);
              }
            }
          } else {
            const redoImg = targetItem.afterImageData || targetItem.imageData;
            if (redoImg) {
              const isMono =
                !isBackgroundLayerId(targetLayerId) &&
                (targetLayer?.expressionColor === 'monochrome' ||
                  colorModeRef.current === 'monochrome');
              const ax =
                targetItem.dirtyRect &&
                redoImg.width === targetItem.dirtyRect.width &&
                redoImg.height === targetItem.dirtyRect.height
                  ? targetItem.dirtyRect.x
                  : 0;
              const ay =
                targetItem.dirtyRect &&
                redoImg.width === targetItem.dirtyRect.width &&
                redoImg.height === targetItem.dirtyRect.height
                  ? targetItem.dirtyRect.y
                  : 0;
              grid.writeImageData(
                targetLayerId,
                redoImg,
                ax,
                ay,
                isMono ? 'monochrome-1bit' : 'color-32bit'
              );
            }
          }
        }

        targetItem.undone = false;
        persistSessionHistory();
        syncHistoryState();

        const hasVisualLayerChange = Boolean(
          targetItem.layerTreeDelta ||
            targetItem.isMaskEdit ||
            targetItem.vectorStrokesDelta ||
            (appliedDeltas && appliedDeltas.length > 0) ||
            targetItem.afterImageData ||
            targetItem.imageData
        );

        if (
          hasVisualLayerChange &&
          targetLayerId &&
          (!targetItem.layerTreeDelta ||
            (layersRef.current ?? []).some((l) => l.id === targetLayerId))
        ) {
          onUpdateLayerThumbnail(targetLayerId);
        }
        grid.notifyChange(true);

        result = {
          strokeId: targetItem.strokeId,
          layerId: targetLayerId,
          tileDeltas: appliedDeltas ?? undefined,
          syncedRemotely,
          hadContestedTiles,
          preservedPeerEdits,
          conflictNotice,
        };
      });

      historyQueueRef.current = nextOp.catch((err) => {
        console.warn('[History] Error during selectiveRedo:', err);
      });
      return historyQueueRef.current.then(() => result);
    },
    [
      abortActiveStrokeRef,
      activeLayerId,
      activeLayerIdRef,
      colorModeRef,
      dimensionsRef,
      flushPendingHistoryTasks,
      isDrawingRef,
      lastStrokeEndRef,
      layersRef,
      onApplyDocumentStateDeltaRef,
      onApplyLayerTreeDeltaRef,
      onUpdateLayerThumbnail,
      onUpdateMaskThumbnailRef,
      persistSessionHistory,
      syncHistoryState,
    ]
  );

  const redo = useCallback(() => {
    if (multiplayerService.isConnected() && multiplayerService.getLocalRole() === 'viewer') return;
    flushPendingHistoryTasks();
    if (isDrawingRef.current) {
      abortActiveStrokeRef.current();
    }
    const nativeDocId = isNativeCanvasActive() ? activeSessionIdRef.current : null;
    if (nativeDocId) {
      void nativeRedo(nativeDocId)
        .then((res) => applyNativeMutationResult(res))
        .catch((err) => console.warn('[History] Native redo failed:', err));
      return;
    }
    if (localRedoStackRef.current.length > 0) {
      void selectiveRedo('local');
      return;
    }
    const baseIndex =
      pendingTargetIndexRef.current !== null
        ? pendingTargetIndexRef.current
        : historyIndexRef.current;
    if (baseIndex >= historyRef.current.length - 1) return;
    const nextItem = historyRef.current[baseIndex + 1];
    if (
      multiplayerService.isConnected() &&
      nextItem?.peerId !== undefined &&
      nextItem.peerId !== 'local'
    ) {
      return;
    }
    jumpToHistoryIndex(baseIndex + 1);
  }, [abortActiveStrokeRef, applyNativeMutationResult, flushPendingHistoryTasks, isDrawingRef, jumpToHistoryIndex, selectiveRedo]);

  const clearCanvas = useCallback(() => {
    if (!activeLayerId || activeLayerLocked) return;
    const dims = dimensionsRef.current;
    if (dims.width <= 0 || dims.height <= 0) return;

    const nativeDocId = isNativeCanvasActive() ? activeSessionIdRef.current : null;
    if (nativeDocId) {
      void clearNativeLayer(nativeDocId, activeLayerId, true).then((snap) => {
        if (snap) {
          applyNativeHistorySnapshot(snap.history);
          void requestNativeThumbnails(nativeDocId, [activeLayerId]);
        }
      });
      return;
    }

    const grid = activeTileGridRef.current;
    const activeLayer = layersRef.current?.find((l) => l.id === activeLayerId);
    const isBg = isBackgroundLayerId(activeLayerId);
    const fullRect = { x: 0, y: 0, width: dims.width, height: dims.height };

    const beforeSnapshot = isBg
      ? grid.snapshotTilesInRect(activeLayerId, fullRect)
      : grid.snapshotLayerTiles(activeLayerId);

    let vectorDelta: { before: VectorStroke[]; after: VectorStroke[] } | undefined;
    if (activeLayer?.type === 'vector') {
      const beforeStrokes = [...(activeLayer.vectorStrokes || [])];
      activeLayer.vectorStrokes = [];
      vectorDelta = { before: beforeStrokes, after: [] };
      if (multiplayerService.isConnected()) {
        multiplayerService.sendLayerUpdate(activeLayerId, { vectorStrokes: [] });
      }
    }

    if (isBg) {
      grid.fillLayerSolidWhite(activeLayerId, dims.width, dims.height, 'color-32bit');
    } else {
      grid.clearLayer(activeLayerId);
      grid.markLayerIngested(activeLayerId);
    }

    const tileDeltas = grid.computeDeltasFromSnapshot(
      beforeSnapshot,
      activeLayerId,
      isBg ? fullRect : undefined
    );

    onUpdateLayerThumbnail(activeLayerId);
    pushHistoryStep(
      'clear',
      t('Clear Layer'),
      null,
      null,
      activeLayerId,
      fullRect,
      tileDeltas,
      vectorDelta
    );
    grid.notifyChange(true);
  }, [
    activeLayerId,
    activeLayerLocked,
    dimensionsRef,
    layersRef,
    onUpdateLayerThumbnail,
    pushHistoryStep,
  ]);

  const resetHistory = useCallback(
    (targetDocumentId?: string) => {
      flushPendingHistoryTasks();
      const docId = targetDocumentId ?? activeSessionIdRef.current;
      if (isNativeCanvasActive() && docId) {
        void nativeResetHistory(docId, t('New Document')).then((snap) => {
          if (snap && (!targetDocumentId || targetDocumentId === activeSessionIdRef.current)) {
            applyNativeHistorySnapshot(snap);
          }
        });
        return;
      }
      const sess = docId ? documentStore.getSession(docId) : null;
      const targetCache = sess ? sess.undoCache : activeUndoCacheRef.current;
      const targetGrid = sess ? sess.tileGrid : activeTileGridRef.current;

      if (sess) {
        sess.history = [];
        sess.historyIndex = -1;
        sess.localRedoStack = [];
      }

      if (!targetDocumentId || targetDocumentId === activeSessionIdRef.current) {
        historyRef.current = [];
        historyIndexRef.current = -1;
        localRedoStackRef.current = [];
        pendingTargetIndexRef.current = null;
        lastStrokeEndRef.current = null;
        setHistoryList([]);
        setHistoryIndex(-1);
        setCanUndo(false);
        setCanRedo(false);
      }

      targetCache.clearCache().catch(() => {});

      const now = Date.now();
      const dims = dimensionsRef.current;
      const layerId = activeLayerIdRef.current || activeLayerId;
      if (layerId && dims.width > 0 && dims.height > 0) {
        const thumbnail = createCanvasThumbnail(
          { grid: targetGrid, layerId, dimensions: dims },
          !isBackgroundLayerId(layerId)
        );
        const initialItem: HistoryItem = {
          id: `hist-init-${now}`,
          type: 'initial',
          label: t('New Document'),
          timestamp: now,
          timeFormatted: formatTime(now),
          thumbnailUrl: thumbnail,
          imageData: undefined,
          beforeImageData: null,
          afterImageData: null,
          layerId,
        };
        if (sess) {
          sess.history = [initialItem];
          sess.historyIndex = 0;
        }
        if (!targetDocumentId || targetDocumentId === activeSessionIdRef.current) {
          historyRef.current = [initialItem];
          historyIndexRef.current = 0;
          syncHistoryState();
        }
      }
    },
    [
      activeLayerId,
      activeLayerIdRef,
      dimensionsRef,
      flushPendingHistoryTasks,
      lastStrokeEndRef,
      syncHistoryState,
    ]
  );

  // Swap per-document history & UndoCacheManager on activeSessionId change
  useEffect(() => {
    const prevDocId = activeSessionIdRef.current;
    const nextDocId = activeSessionId ?? null;
    if (prevDocId === nextDocId) return;

    flushPendingHistoryTasks();
    if (isDrawingRef.current) {
      abortActiveStrokeRef.current();
    }
    if (prevDocId) {
      persistSessionHistory(prevDocId);
    }

    activeSessionIdRef.current = nextDocId;
    pendingTargetIndexRef.current = null;
    lastStrokeEndRef.current = null;

    if (nextDocId) {
      const sess = documentStore.getOrCreateSession(nextDocId);
      activeTileGridRef.current = tileGrid ?? sess.tileGrid;
      activeUndoCacheRef.current = sess.undoCache;
      if (isNativeCanvasActive()) {
        void nativeGetHistory(nextDocId).then((snap) => {
          if (snap && activeSessionIdRef.current === nextDocId) {
            applyNativeHistorySnapshot(snap);
          }
        });
        return;
      }
      historyRef.current = sess.history;
      historyIndexRef.current = sess.historyIndex;
      localRedoStackRef.current = sess.localRedoStack;
    } else {
      activeTileGridRef.current = tileGrid ?? globalTileGrid;
      activeUndoCacheRef.current = globalUndoCache;
      historyRef.current = [];
      historyIndexRef.current = -1;
      localRedoStackRef.current = [];
    }

    syncHistoryState();
  }, [
    abortActiveStrokeRef,
    activeSessionId,
    applyNativeHistorySnapshot,
    flushPendingHistoryTasks,
    isDrawingRef,
    lastStrokeEndRef,
    persistSessionHistory,
    syncHistoryState,
    tileGrid,
  ]);

  useEffect(() => {
    if (historyRef.current.length > 0) return;
    if (!activeLayerId || dimensions.width <= 0 || dimensions.height <= 0) return;
    ensureInitialHistory();
  }, [activeLayerId, activeSessionId, dimensions.width, dimensions.height, ensureInitialHistory]);

  return {
    activeSessionIdRef,
    activeTileGridRef,
    activeUndoCacheRef,
    historyList,
    historyIndex,
    canUndo,
    canRedo,
    pushHistoryStep,
    flushPendingHistoryTasks,
    enqueueHistoryTask,
    jumpToHistoryIndex,
    undo,
    redo,
    selectiveUndo,
    selectiveRedo,
    clearCanvas,
    resetHistory,
  };
}
