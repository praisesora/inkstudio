import React, { useState, useRef, useCallback, useEffect } from 'react';
import {
  BlendMode,
  CanvasColorMode,
  CanvasDimensions,
  CanvasSelection,
  LayerItem,
  LayerTreeDelta,
  Point2D,
  TileDelta,
  ToolType,
  TransformMode,
  TransformSession,
  isFolderLikeLayer,
} from '../../types/editor';
import { documentStore } from '../../utils/documentStore';
import type { TileFormat } from '../../utils/tauriEnv';
import {
  LASSO_MIN_SPACING_PX,
  computePolygonBounds,
  computeSelectionBorderHitRadiusDoc,
  isPointNearSelectionBounds,
  isPointOnSelectionBorder,
  selectionMetaToCanvasSelection,
  SelectionTileSnapshot,
} from '../../utils/selectionUtils';
import {
  isNativeCanvasActive,
  nativeDeselect,
  nativeSelectAll,
  nativeSelectLasso,
  nativeSelectLayerAlpha,
  nativeSelectMagicWand,
  nativeSelectRect,
  nativeSelectionClearOutside,
  nativeSelectionClearPixels,
  nativeSelectionCommitFloating,
  nativeSelectionCopy,
  nativeSelectionCut,
  nativeSelectionExpand,
  nativeSelectionFeather,
  nativeSelectionFillColor,
  nativeSelectionGetState,
  nativeSelectionHitTestBorder,
  nativeSelectionInvert,
  nativeSelectionMoveToNewLayer,
  nativeSelectionPaste,
  nativeSelectionPreviewOffset,
  nativeSelectionTranslate,
  nativeTransformBegin,
  whenNativeVectorRasterIdle,
  isCpuCompatibilityModeError,
  nativeTransformCancel,
  nativeTransformCommit,
  nativeTransformUpdate,
  subscribeNativeSelectionChanged,
  type NativeSelectionCombineMode,
  type NativeTransformSessionSnapshot,
  type NativeWandReferMode,
  type NativeDocumentMetaSnapshot,
} from '../../utils/nativeEngineBridge';
import { documentStoreActions, toolStoreActions, useDocumentStore, useToolStore } from '../../stores';
import { resolveSelectionCombineMode } from '../../utils/toolParams';
import { isSelectionCombineTool } from '../../utils/shortcutManager';
import { multiplayerService } from '../../services/multiplayerService';
import { whenLayerMoveIsDone } from '../../utils/layerMoveDrag';
import { t } from '../../i18n';
import { meshWarpNeedsGpuMessage } from '../../utils/nativeGpuApi';
import { PushHistoryStepFn } from './types';
import { guardCollabEdit } from '../../utils/collabEditGuard';
import {
  getEffectiveLockReason,
  getLockToastMessage,
  isLayerMaskDisabled,
  isMaskEditTargetActive,
  layerHasMask,
} from '../layerManager/layerTreeOps';

/** True when edits go to the layer's mask instead of its pixels. */
function isEditingLayerMask(
  layer: LayerItem | null | undefined,
  selectedLayerIds?: readonly string[]
): boolean {
  return isMaskEditTargetActive(
    useDocumentStore.getState().activeEditTarget,
    layer,
    selectedLayerIds
  );
}

export function nativeTransformSnapshotToSession(
  snap: NativeTransformSessionSnapshot,
  fallbackLayerId: string,
  isSelection: boolean
): TransformSession {
  const srcBounds = snap.sourceBounds ?? { x: 0, y: 0, width: 1, height: 1 };
  const safeW = Math.max(1, srcBounds.width || 1);
  const safeH = Math.max(1, srcBounds.height || 1);

  // Rust MeshState stores cell counts (cols, rows) with (rows + 1) * (cols + 1) control points,
  // while TS TransformSession stores vertex grid counts (meshCols, meshRows).
  const cellCols = Math.max(1, snap.mesh?.cols || 3);
  const cellRows = Math.max(1, snap.mesh?.rows || 3);
  const vCols = cellCols + 1;
  const vRows = cellRows + 1;
  const rawMeshPoints = Array.isArray(snap.mesh?.points) ? snap.mesh.points : [];
  const meshPoints: Point2D[][] = [];
  for (let r = 0; r < vRows; r++) {
    const row: Point2D[] = [];
    for (let c = 0; c < vCols; c++) {
      const pt = rawMeshPoints[r * vCols + c] ?? {
        x: srcBounds.x + (c / Math.max(1, cellCols)) * safeW,
        y: srcBounds.y + (r / Math.max(1, cellRows)) * safeH,
      };
      row.push({ x: pt.x, y: pt.y });
    }
    meshPoints.push(row);
  }

  const aff = snap.affine ?? {
    x: srcBounds.x,
    y: srcBounds.y,
    width: safeW,
    height: safeH,
    rotation: 0,
    skewX: 0,
    skewY: 0,
    flipX: false,
    flipY: false,
  };
  const targetLayerIds =
    Array.isArray(snap.targetLayerIds) && snap.targetLayerIds.length > 0
      ? [...snap.targetLayerIds]
      : [fallbackLayerId];
  const rawCorners = Array.isArray(snap.corners) && snap.corners.length === 4 ? snap.corners : null;
  const rawPins = Array.isArray(snap.puppet?.pins) ? snap.puppet.pins : [];
  const rawCagePoints = Array.isArray(snap.cage?.points) ? snap.cage.points : [];
  const rawCageRest = Array.isArray(snap.cage?.restPoints) ? snap.cage.restPoints : [];
  const cageClosed = Boolean(snap.cage?.closed);

  return {
    active: snap.active,
    nativeGpuActive: true,
    layerId: targetLayerIds[0] || fallbackLayerId,
    layerIds: targetLayerIds,
    bounds: {
      x: srcBounds.x,
      y: srcBounds.y,
      width: safeW,
      height: safeH,
    },
    x: Number.isFinite(aff.x) ? aff.x : srcBounds.x,
    y: Number.isFinite(aff.y) ? aff.y : srcBounds.y,
    width: Math.max(1, Number.isFinite(aff.width) ? aff.width : safeW),
    height: Math.max(1, Number.isFinite(aff.height) ? aff.height : safeH),
    rotation: ((Number.isFinite(aff.rotation) ? aff.rotation : 0) * 180) / Math.PI,
    flipH: Boolean(aff.flipX),
    flipV: Boolean(aff.flipY),
    isSelection,
    mode: snap.mode ?? 'affine',
    perspectiveQuad: rawCorners
      ? [
          { x: rawCorners[0].x, y: rawCorners[0].y },
          { x: rawCorners[1].x, y: rawCorners[1].y },
          { x: rawCorners[2].x, y: rawCorners[2].y },
          { x: rawCorners[3].x, y: rawCorners[3].y },
        ]
      : [
          { x: srcBounds.x, y: srcBounds.y },
          { x: srcBounds.x + safeW, y: srcBounds.y },
          { x: srcBounds.x + safeW, y: srcBounds.y + safeH },
          { x: srcBounds.x, y: srcBounds.y + safeH },
        ],
    meshCols: vCols,
    meshRows: vRows,
    meshPoints,
    puppet: {
      pins: rawPins.map((p) => ({
        id: p.id,
        restX: p.restX,
        restY: p.restY,
        x: p.x,
        y: p.y,
        rotation: p.rotation,
        depth: p.depth,
      })),
      selectedPinId: rawPins[0]?.id ?? null,
      rigidity: 'normal',
      density: 'normal',
      expansion: 6,
      showMesh: snap.showMesh !== false,
    },
    cage: {
      phase: cageClosed ? 'deform' : 'define',
      closed: cageClosed,
      points: rawCagePoints.map((v, idx) => ({
        id: `cage-${idx}`,
        restX: rawCageRest[idx]?.x ?? v.x,
        restY: rawCageRest[idx]?.y ?? v.y,
        x: v.x,
        y: v.y,
      })),
      selectedPointId: null,
      showCage: true,
    },
  };
}

/** One-shot layer flips / right-angle rotations (CSP `Edit > Rotate/Flip`). */
export type QuickLayerTransform = 'flip-h' | 'flip-v' | 'rotate-cw' | 'rotate-ccw' | 'rotate-180';

/**
 * Applies a quick flip / right-angle rotation to a native affine transform state. Rotations
 * pivot around the box center; when width/height parity differs the box is nudged by half a
 * pixel so rotated pixels stay on the integer grid instead of being resampled half a pixel off.
 */
export function applyQuickLayerTransform<
  T extends { x: number; y: number; width: number; height: number; rotation: number; flipX: boolean; flipY: boolean },
>(aff: T, op: QuickLayerTransform): T {
  if (op === 'flip-h') return { ...aff, flipX: !aff.flipX };
  if (op === 'flip-v') return { ...aff, flipY: !aff.flipY };
  const delta = op === 'rotate-cw' ? Math.PI / 2 : op === 'rotate-ccw' ? -Math.PI / 2 : Math.PI;
  const next = { ...aff, rotation: aff.rotation + delta };
  if (op !== 'rotate-180') {
    const parityDiffers =
      (Math.round(aff.width) - Math.round(aff.height)) % 2 !== 0;
    if (parityDiffers) {
      next.x = aff.x + 0.5;
      next.y = aff.y + 0.5;
    }
  }
  return next;
}

export interface UseSelectionToolsParams {
  dimensions: CanvasDimensions;
  colorMode: CanvasColorMode;
  layers: LayerItem[];
  activeLayer: LayerItem | undefined;
  activeLayerId: string;
  selectedLayerIds: string[];
  zoomRef?: React.RefObject<number>;
  flushPendingHistoryTasks?: () => void;
  /** Closes the text editor; returns the layer if a text was stored. */
  finishOpenText?: () => LayerItem | undefined;
  updateLayerThumbnail: (layerId: string, immediate?: boolean) => void;
  pushHistoryStep: PushHistoryStepFn;
  showToast: (msg: string) => void;
  /** The engine has made a layer that the app does not have yet. */
  onLayerMade?: (doc: NativeDocumentMetaSnapshot, layerId: string) => void;
  onSelectionClipboardUpdated?: (layerId?: string) => void;
  copySelectionToClipboard?: (
    selection: CanvasSelection,
    targetId?: string
  ) => { copied: boolean; empty?: boolean; layerName?: string; snapshot?: SelectionTileSnapshot };
  createLayerFromTileSnapshot?: (
    tileSnapshot: {
      format: TileFormat;
      tiles: Array<{ tileX: number; tileY: number; format: TileFormat; data: Uint8Array }>;
    },
    layerName: string,
    blendMode?: BlendMode,
    opacity?: number,
    layerOverrides?: Partial<LayerItem>
  ) => { id: string; name: string; tileDeltas: TileDelta[]; layerTreeDelta?: LayerTreeDelta };
}

export interface UseSelectionToolsResult {
  selection: CanvasSelection | null;
  setSelection: React.Dispatch<React.SetStateAction<CanvasSelection | null>>;
  transformSession: TransformSession | null;
  setTransformSession: React.Dispatch<React.SetStateAction<TransformSession | null>>;
  isSelectionPenDrawingRef: React.MutableRefObject<boolean>;
  restoreSelectionFromHistory: (sel: CanvasSelection | null) => void;
  handleCommitFloatingSelection: () => Promise<void>;
  handleDeselect: (recordHistory?: boolean | unknown) => void;
  handleClearSelection: () => void;
  handleDeleteOutsideSelection: () => void;
  handleCopySelection: () => void;
  handleCutSelection: () => void;
  handleMoveSelectionToNewLayer: () => void;
  handleCopySelectionToNewLayer: () => void;
  handleFillSelectionColor: () => void;
  handleExpandSelection: (pixels?: number) => void;
  handleContractSelection: (pixels?: number) => void;
  handleFeatherSelection: (radius?: number) => void;
  handleInvertSelection: () => void;
  handleSelectAll: () => void;
  handleSelectLayerPixels: (
    layerId?: string,
    mode?: NativeSelectionCombineMode,
    target?: 'layer' | 'mask'
  ) => void;
  handleQuickTransformLayer: (op: QuickLayerTransform) => void;
  handleStartTransform: (initialMode?: TransformMode) => void;
  handleStartTransformLayer: (
    layerId: string,
    initialMode?: TransformMode,
    opts?: { ignoreSelection?: boolean }
  ) => void;
  handleApplyTransform: () => void;
  handleCancelTransform: () => void;
  handleSelectionPointerDown: (
    e: React.PointerEvent<HTMLElement>,
    pt: { x: number; y: number }
  ) => boolean;
  /** `samples`: every pen position since the last event (ending at `pt`), for a smooth lasso. */
  handleSelectionPointerMove: (
    pt: { x: number; y: number },
    samples?: Array<{ x: number; y: number }>
  ) => boolean;
  handleSelectionPointerUp: (
    pt: { x: number; y: number },
    e?: React.PointerEvent<HTMLElement>
  ) => boolean;
}

const VALID_TRANSFORM_MODES: ReadonlySet<TransformMode> = new Set<TransformMode>([
  'affine',
  'perspective',
  'mesh',
  'puppet',
  'cage',
]);

function normalizeTransformMode(mode: unknown): TransformMode {
  return typeof mode === 'string' && VALID_TRANSFORM_MODES.has(mode as TransformMode)
    ? (mode as TransformMode)
    : 'affine';
}

function getCombineMode(
  baseMode: NativeSelectionCombineMode,
  e?: React.PointerEvent<HTMLElement>
): NativeSelectionCombineMode {
  return resolveSelectionCombineMode(baseMode, e);
}

/** A transform copies the pixels, so a text on its way to Rust has to be there first. */
const whenTextIsStored = (before: Promise<unknown> | null) =>
  Promise.all([before, whenNativeVectorRasterIdle()]);

/** What a transform has to wait for before it reads the layer. `null` when it can begin at once. */
const whenLayerIsReady = (floating: Promise<unknown> | null, hasText: boolean) => {
  const move = whenLayerMoveIsDone();
  const before = move ? Promise.all([move, floating]) : floating;
  return hasText ? whenTextIsStored(before) : before;
};

/** Screen pixels the pointer must travel on the marching ants border before a press becomes a drag. */
const SELECTION_DRAG_THRESHOLD_PX = 3;

type SelectionBorderDragState =
  | {
      phase: 'checking';
      seq: number;
      tool: 'select-rect' | 'select-lasso' | 'select-wand';
      combineMode: NativeSelectionCombineMode;
      docId: string | null;
      startPt: { x: number; y: number };
      origSelection: CanvasSelection;
      latestPt: { x: number; y: number };
      bufferedSamples: Array<{ x: number; y: number }>;
      released: boolean;
      releasedPt: { x: number; y: number } | null;
    }
  | {
      phase: 'moving';
      tool: 'select-rect' | 'select-lasso' | 'select-wand';
      docId: string | null;
      startPt: { x: number; y: number };
      origSelection: CanvasSelection;
      hasDragged: boolean;
      hasSentPreview: boolean;
      lastDx: number;
      lastDy: number;
      inFlight: Promise<void> | null;
      pendingOffset: { dx: number; dy: number } | null;
      cancelled: boolean;
    };

export function useSelectionTools({
  dimensions,
  layers,
  activeLayer,
  activeLayerId,
  selectedLayerIds,
  zoomRef,
  flushPendingHistoryTasks,
  finishOpenText,
  updateLayerThumbnail,
  onLayerMade,
  onSelectionClipboardUpdated,
  showToast,
}: UseSelectionToolsParams): UseSelectionToolsResult {
  const activeDocumentId = useDocumentStore((s) => s.activeDocumentId);
  const activeTool = useToolStore((s) => s.tool);
  const [selection, setSelection] = useState<CanvasSelection | null>(null);
  const [transformSession, setTransformSession] = useState<TransformSession | null>(null);

  const isSelectionPenDrawingRef = useRef<boolean>(false);
  const selectionDragRef = useRef<SelectionBorderDragState | null>(null);
  const borderCheckSeqRef = useRef<number>(0);
  const pendingBorderCommitRef = useRef<Promise<void>>(Promise.resolve());
  const selectRectStartRef = useRef<{ x: number; y: number; mode: NativeSelectionCombineMode } | null>(
    null
  );
  const lassoPointsRef = useRef<Array<{ x: number; y: number }>>([]);
  const lassoModeRef = useRef<NativeSelectionCombineMode>('replace');
  const lassoPreviewRafRef = useRef<number | null>(null);

  // The outline is redrawn at most once per frame, however fast the pen reports.
  const scheduleLassoPreview = useCallback(() => {
    const flush = () => {
      const pts = lassoPointsRef.current;
      if (pts.length === 0) return;
      setSelection({
        type: 'lasso',
        bounds: computePolygonBounds(pts),
        polygon: [...pts],
        isDraftPreview: true,
      });
    };
    if (typeof requestAnimationFrame === 'undefined') {
      flush();
      return;
    }
    if (lassoPreviewRafRef.current !== null) return;
    lassoPreviewRafRef.current = requestAnimationFrame(() => {
      lassoPreviewRafRef.current = null;
      if (isMountedRef.current) flush();
    });
  }, []);

  const isMountedRef = useRef<boolean>(true);

  const enqueueBorderCommit = useCallback((task: () => Promise<void>) => {
    const next = pendingBorderCommitRef.current.then(task, task);
    pendingBorderCommitRef.current = next.catch(() => {});
    return next;
  }, []);

  const cancelActiveBorderDrag = useCallback(
    (restoreOrig: boolean) => {
      borderCheckSeqRef.current += 1;
      const cur = selectionDragRef.current;
      selectionDragRef.current = null;
      if (!cur) return;
      if (cur.phase === 'moving') {
        cur.cancelled = true;
        cur.pendingOffset = null;
        if (restoreOrig) {
          setSelection(cur.origSelection);
        }
        if (isNativeCanvasActive() && cur.hasSentPreview) {
          const wait = cur.inFlight;
          const docId = cur.docId;
          void enqueueBorderCommit(async () => {
            if (wait) await wait;
            await nativeSelectionPreviewOffset(0, 0, docId).catch(() => {});
          });
        }
      }
    },
    [enqueueBorderCommit]
  );

  // Keep React selection action-bar metadata synchronized with native Rust SparseSelectionMask
  // (including SelectPen / SelectEraser strokes painted directly in DX12 and document tab switches!)
  useEffect(() => {
    isMountedRef.current = true;
    const unsub = subscribeNativeSelectionChanged((ev) => {
      if (!isMountedRef.current) return;
      const curDocId = documentStore.getActiveDocumentId();
      if (curDocId && ev.docId && ev.docId !== curDocId) return;
      const drag = selectionDragRef.current;
      if (drag?.phase === 'moving' && (!ev.docId || !drag.docId || ev.docId === drag.docId)) {
        return;
      }
      setSelection(selectionMetaToCanvasSelection(ev.selection));
    });
    return () => {
      cancelActiveBorderDrag(false);
      isMountedRef.current = false;
      unsub();
    };
  }, [cancelActiveBorderDrag]);

  useEffect(() => {
    selectRectStartRef.current = null;
    lassoPointsRef.current = [];
    cancelActiveBorderDrag(false);
    if (!activeDocumentId) {
      setSelection(null);
      return;
    }
    if (!isNativeCanvasActive()) {
      setSelection(null);
      return;
    }
    let cancelled = false;
    void nativeSelectionGetState(activeDocumentId)
      .then((meta) => {
        if (!cancelled && isMountedRef.current && documentStore.getActiveDocumentId() === activeDocumentId) {
          setSelection(selectionMetaToCanvasSelection(meta));
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [activeDocumentId, cancelActiveBorderDrag]);

  const restoreSelectionFromHistory = useCallback(
    (sel: CanvasSelection | null) => {
      selectRectStartRef.current = null;
      lassoPointsRef.current = [];
      cancelActiveBorderDrag(false);
      isSelectionPenDrawingRef.current = false;
      setSelection(sel);
    },
    [cancelActiveBorderDrag]
  );

  const commitFloatingAndGetSelection = useCallback(async (): Promise<CanvasSelection | null> => {
    if (!selection?.floating) return selection;
    const docId = documentStore.getActiveDocumentId();
    const lid = selection.floating.layerId || activeLayerId;
    try {
      const meta = await nativeSelectionCommitFloating(docId);
      const next = selectionMetaToCanvasSelection(meta);
      setSelection(next);
      if (lid) updateLayerThumbnail(lid, true);
      return next;
    } catch {
      return { ...selection, floating: null };
    }
  }, [selection, activeLayerId, updateLayerThumbnail]);

  const handleCommitFloatingSelection = useCallback(async (): Promise<void> => {
    await commitFloatingAndGetSelection();
  }, [commitFloatingAndGetSelection]);

  const handleDeselect = useCallback(
    (_recordHistory?: boolean | unknown) => {
      selectRectStartRef.current = null;
      lassoPointsRef.current = [];
      cancelActiveBorderDrag(false);
      setSelection(null);
      void nativeDeselect(documentStore.getActiveDocumentId()).catch(() => {});
    },
    [cancelActiveBorderDrag]
  );

  const handleClearSelection = useCallback(() => {
    if (!selection) return;
    const lockReason = getEffectiveLockReason(layers, activeLayerId);
    if (lockReason) {
      showToast(lockReason === 'group' ? t('Group is locked') : t('Layer is locked'));
      return;
    }
    const targetMask = isEditingLayerMask(activeLayer, selectedLayerIds);
    if (targetMask && isLayerMaskDisabled(activeLayer)) {
      showToast(t('Layer mask is disabled'));
      return;
    }
    if (!activeLayer || (activeLayer.type !== 'raster' && !targetMask)) {
      showToast(t('Select an unlocked raster layer'));
      return;
    }
    if (!guardCollabEdit(activeLayerId)) return;
    flushPendingHistoryTasks?.();
    const docId = documentStore.getActiveDocumentId();
    const lid = activeLayerId;
    void nativeSelectionClearPixels(lid, docId, targetMask)
      .then((res) => {
        if (res?.modified) updateLayerThumbnail(lid, true);
      })
      .catch(() => {});
  }, [selection, layers, activeLayer, activeLayerId, selectedLayerIds, flushPendingHistoryTasks, updateLayerThumbnail, showToast]);

  const handleDeleteOutsideSelection = useCallback(() => {
    if (!selection) return;
    const lockReason = getEffectiveLockReason(layers, activeLayerId);
    if (lockReason) {
      showToast(lockReason === 'group' ? t('Group is locked') : t('Layer is locked'));
      return;
    }
    const targetMask = isEditingLayerMask(activeLayer, selectedLayerIds);
    if (targetMask && isLayerMaskDisabled(activeLayer)) {
      showToast(t('Layer mask is disabled'));
      return;
    }
    if (!activeLayer || (activeLayer.type !== 'raster' && !targetMask)) {
      showToast(t('Select an unlocked raster layer'));
      return;
    }
    if (!guardCollabEdit(activeLayerId)) return;
    flushPendingHistoryTasks?.();
    const docId = documentStore.getActiveDocumentId();
    const lid = activeLayerId;
    void nativeSelectionClearOutside(lid, docId, targetMask)
      .then((res) => {
        if (res?.modified) updateLayerThumbnail(lid, true);
      })
      .catch(() => {});
  }, [selection, layers, activeLayer, activeLayerId, selectedLayerIds, flushPendingHistoryTasks, updateLayerThumbnail, showToast]);

  const handleCopySelection = useCallback(() => {
    if (!activeLayer || activeLayer.type !== 'raster') {
      showToast(t('Select a raster layer to copy'));
      return;
    }
    const docId = documentStore.getActiveDocumentId();
    const lid = activeLayerId;
    void nativeSelectionCopy(lid, docId)
      .then((ok) => {
        if (ok) {
          onSelectionClipboardUpdated?.(lid);
        }
        showToast(ok ? t('Copied selection to clipboard') : t('Selection is empty'));
      })
      .catch(() => {});
  }, [activeLayer, activeLayerId, onSelectionClipboardUpdated, showToast]);

  const handleCutSelection = useCallback(() => {
    const lockReason = getEffectiveLockReason(layers, activeLayerId);
    if (lockReason) {
      showToast(getLockToastMessage(lockReason));
      return;
    }
    if (!activeLayer || activeLayer.type !== 'raster') {
      showToast(t('Select an unlocked raster layer to cut'));
      return;
    }
    if (!guardCollabEdit(activeLayerId)) return;
    flushPendingHistoryTasks?.();
    const docId = documentStore.getActiveDocumentId();
    const lid = activeLayerId;
    void nativeSelectionCut(lid, docId)
      .then((ok) => {
        if (ok) {
          onSelectionClipboardUpdated?.(lid);
          updateLayerThumbnail(lid, true);
          showToast(t('Cut selection to clipboard'));
        } else {
          showToast(t('Selection is empty'));
        }
      })
      .catch(() => {});
  }, [
    activeLayer,
    activeLayerId,
    flushPendingHistoryTasks,
    onSelectionClipboardUpdated,
    updateLayerThumbnail,
    showToast,
  ]);

  const handleMoveSelectionToNewLayer = useCallback(() => {
    if (!selection) return;
    const lockReason = getEffectiveLockReason(layers, activeLayerId);
    if (lockReason) {
      showToast(getLockToastMessage(lockReason));
      return;
    }
    if (!activeLayer || activeLayer.type !== 'raster') {
      showToast(t('Select an unlocked raster layer'));
      return;
    }
    if (!guardCollabEdit(activeLayerId)) return;
    flushPendingHistoryTasks?.();
    const docId = documentStore.getActiveDocumentId();
    const newId = `layer-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
    void nativeSelectionMoveToNewLayer(newId, activeLayerId, docId)
      .then((snap) => {
        if (snap) {
          onLayerMade?.(snap, newId);
          updateLayerThumbnail(activeLayerId, true);
          updateLayerThumbnail(newId, true);
          showToast(t('Moved selection to new layer'));
        }
      })
      .catch(() => {});
  }, [
    selection,
    activeLayer,
    activeLayerId,
    flushPendingHistoryTasks,
    onLayerMade,
    updateLayerThumbnail,
    showToast,
  ]);

  const handleCopySelectionToNewLayer = useCallback(() => {
    if (!selection) return;
    if (!activeLayer || activeLayer.type !== 'raster') return;
    // Creates a new layer: only the role matters (the source layer is just read).
    if (!guardCollabEdit([])) return;
    flushPendingHistoryTasks?.();
    const docId = documentStore.getActiveDocumentId();
    const newId = `layer-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
    void nativeSelectionCopy(activeLayerId, docId)
      .then((ok) => (ok ? nativeSelectionPaste(newId, docId) : null))
      .then((snap) => {
        if (snap) {
          onLayerMade?.(snap, newId);
          updateLayerThumbnail(newId, true);
          showToast(t('Copied selection to new layer'));
        }
      })
      .catch(() => {});
  }, [
    selection,
    activeLayer,
    activeLayerId,
    flushPendingHistoryTasks,
    onLayerMade,
    updateLayerThumbnail,
    showToast,
  ]);

  const handleFillSelectionColor = useCallback(() => {
    if (multiplayerService.isConnected() && multiplayerService.getLocalRole() === 'viewer') {
      showToast(t('Viewers have read-only access'));
      return;
    }
    const lockReason = getEffectiveLockReason(layers, activeLayerId);
    if (lockReason) {
      showToast(getLockToastMessage(lockReason));
      return;
    }
    const targetMask = isEditingLayerMask(activeLayer, selectedLayerIds);
    if (targetMask && isLayerMaskDisabled(activeLayer)) {
      showToast(t('Layer mask is disabled'));
      return;
    }
    if (!activeLayer || (activeLayer.type !== 'raster' && !targetMask)) {
      showToast(t('Select an unlocked raster layer'));
      return;
    }
    if (!guardCollabEdit(activeLayerId)) return;
    flushPendingHistoryTasks?.();
    const { primaryColor } = useToolStore.getState();
    const docId = documentStore.getActiveDocumentId();
    const lid = activeLayerId;
    void nativeSelectionFillColor({
      color: primaryColor || '#000000',
      opacity: 1.0,
      layerId: lid,
      docId,
      targetMask,
    })
      .then((res) => {
        if (res?.modified) {
          updateLayerThumbnail(lid, true);
          if (docId) documentStoreActions.markDocumentDirty(docId, true);
        }
      })
      .catch(() => {});
  }, [
    layers,
    activeLayer,
    activeLayerId,
    selectedLayerIds,
    flushPendingHistoryTasks,
    updateLayerThumbnail,
    showToast,
  ]);

  const handleExpandSelection = useCallback((pixels = 5) => {
    void nativeSelectionExpand(Math.abs(pixels), documentStore.getActiveDocumentId())
      .then((meta) => setSelection(selectionMetaToCanvasSelection(meta)))
      .catch(() => {});
  }, []);

  const handleContractSelection = useCallback((pixels = 5) => {
    void nativeSelectionExpand(-Math.abs(pixels), documentStore.getActiveDocumentId())
      .then((meta) => setSelection(selectionMetaToCanvasSelection(meta)))
      .catch(() => {});
  }, []);

  const handleFeatherSelection = useCallback((radius = 5) => {
    void nativeSelectionFeather(Math.max(1, radius), documentStore.getActiveDocumentId())
      .then((meta) => setSelection(selectionMetaToCanvasSelection(meta)))
      .catch(() => {});
  }, []);

  const handleInvertSelection = useCallback(() => {
    void nativeSelectionInvert(documentStore.getActiveDocumentId())
      .then((meta) => setSelection(selectionMetaToCanvasSelection(meta)))
      .catch(() => {});
  }, []);

  const handleSelectAll = useCallback(() => {
    void nativeSelectAll(documentStore.getActiveDocumentId())
      .then((meta) => setSelection(selectionMetaToCanvasSelection(meta)))
      .catch(() => {});
  }, []);

  const handleSelectLayerPixels = useCallback(
    (
      layerId?: string,
      mode: NativeSelectionCombineMode = 'replace',
      target?: 'layer' | 'mask'
    ) => {
      if (transformSession?.active) {
        showToast(t('Finish or cancel the current transform first'));
        return;
      }
      const targetId = layerId || activeLayerId;
      const targetLayer = layers.find((l) => l.id === targetId);
      if (!targetLayer) {
        showToast(t('Select a layer with pixels'));
        return;
      }
      const targetMask =
        target === 'mask'
          ? true
          : target === 'layer'
            ? false
            : targetId === activeLayerId && isEditingLayerMask(targetLayer, selectedLayerIds);
      if (targetMask) {
        if (!layerHasMask(targetLayer)) return;
      } else if (isFolderLikeLayer(targetLayer) || targetLayer.type === 'adjustment') {
        showToast(t('Select a layer with pixels'));
        return;
      }
      void nativeSelectLayerAlpha({
        docId: documentStore.getActiveDocumentId(),
        layerId: targetId,
        mode,
        targetMask,
      })
        .then((meta) => {
          const next = selectionMetaToCanvasSelection(meta);
          setSelection(next);
          if (!next && mode === 'replace') {
            showToast(targetMask ? t('Mask is empty') : t('Layer is empty'));
          }
        })
        .catch(() => {});
    },
    [activeLayerId, layers, selectedLayerIds, showToast, transformSession?.active]
  );

  // --- Interactive 5-Mode DX12 GPU Transform & Warp ---

  const preTransformToolRef = useRef<ToolType>('brush');

  const activateTransformToolState = useCallback(() => {
    const currentTool = useToolStore.getState().tool;
    if (currentTool !== 'transform') {
      preTransformToolRef.current = currentTool;
    }
    toolStoreActions.selectTool('transform');
  }, []);

  const restorePreTransformToolState = useCallback(() => {
    if (useToolStore.getState().tool === 'transform') {
      toolStoreActions.selectTool(preTransformToolRef.current || 'brush');
    }
  }, []);

  const handleStartTransform = useCallback(
    (initialMode: TransformMode = 'affine') => {
      if (transformSession?.active) return;
      if (!activeLayer) {
        showToast(t('Select a layer to transform'));
        return;
      }
      const lockReason = getEffectiveLockReason(layers, activeLayerId);
      if (lockReason) {
        showToast(getLockToastMessage(lockReason));
        return;
      }
      flushPendingHistoryTasks?.();
      const text = finishOpenText?.();
      const newText = layers.some((l) => l.id === text?.id) ? undefined : text;
      const mode = normalizeTransformMode(initialMode);
      const targetMask = !newText && isEditingLayerMask(activeLayer, selectedLayerIds);
      if (targetMask && isLayerMaskDisabled(activeLayer)) {
        showToast(t('Layer mask is disabled'));
        return;
      }
      const targets = newText
        ? [newText.id]
        : targetMask
          ? [activeLayerId]
          : selectedLayerIds.length > 1
            ? selectedLayerIds
            : activeLayer.type === 'folder'
              ? [activeLayer.id]
              : [activeLayerId];
      const hasSel = Boolean(selection);
      const fallbackId = newText?.id ?? activeLayerId;
      if (!guardCollabEdit(targets)) return;

      // Transform reads the layer, which has a hole where a floating selection was lifted.
      const floating = selection?.floating ? handleCommitFloatingSelection() : null;
      const ready = whenLayerIsReady(floating, Boolean(text));
      const begin = () => nativeTransformBegin(mode, targets, false, targetMask);
      void (ready ? ready.then(begin) : begin())
        .then((snap) => {
          if (!snap || !snap.active) {
            showToast(t('Nothing to transform on selected layer'));
            return;
          }
          activateTransformToolState();
          setTransformSession(nativeTransformSnapshotToSession(snap, fallbackId, hasSel));
        })
        .catch((err) => {
          console.warn('[NativeTransform] begin failed:', err);
          showToast(
            isCpuCompatibilityModeError(err)
              ? meshWarpNeedsGpuMessage()
              : t('Nothing to transform on selected layer')
          );
        });
    },
    [
      transformSession?.active,
      layers,
      activeLayer,
      activeLayerId,
      selectedLayerIds,
      selection,
      handleCommitFloatingSelection,
      flushPendingHistoryTasks,
      finishOpenText,
      showToast,
      activateTransformToolState,
    ]
  );

  const handleStartTransformLayer = useCallback(
    (
      layerId: string,
      initialMode: TransformMode = 'affine',
      opts?: { ignoreSelection?: boolean }
    ) => {
      if (!layerId) return;
      if (!guardCollabEdit(layerId)) return;
      flushPendingHistoryTasks?.();
      const text = finishOpenText?.();
      const mode = normalizeTransformMode(initialMode);
      const ignoreSelection = opts?.ignoreSelection ?? true;
      const hasSel = ignoreSelection ? false : Boolean(selection);
      const floating = selection?.floating ? handleCommitFloatingSelection() : null;
      const ready = whenLayerIsReady(floating, Boolean(text));
      const begin = () => nativeTransformBegin(mode, [layerId], ignoreSelection);
      void (ready ? ready.then(begin) : begin())
        .then((snap) => {
          if (!snap || !snap.active) return;
          activateTransformToolState();
          setTransformSession(nativeTransformSnapshotToSession(snap, layerId, hasSel));
        })
        .catch((err) => {
          console.warn('[NativeTransform] imported layer begin failed:', err);
        });
    },
    [
      selection,
      handleCommitFloatingSelection,
      flushPendingHistoryTasks,
      finishOpenText,
      activateTransformToolState,
    ]
  );

  const quickTransformInFlightRef = useRef(false);

  const handleQuickTransformLayer = useCallback(
    (op: QuickLayerTransform) => {
      if (multiplayerService.isConnected() && multiplayerService.getLocalRole() === 'viewer') {
        showToast(t('Viewers have read-only access'));
        return;
      }
      if (transformSession?.active) {
        showToast(t('Finish or cancel the current transform first'));
        return;
      }
      if (quickTransformInFlightRef.current) return;
      if (!activeLayer) {
        showToast(t('Select a layer to transform'));
        return;
      }
      const lockReason = getEffectiveLockReason(layers, activeLayerId);
      if (lockReason) {
        showToast(getLockToastMessage(lockReason));
        return;
      }
      flushPendingHistoryTasks?.();
      const targetMask = isEditingLayerMask(activeLayer, selectedLayerIds);
      if (targetMask && isLayerMaskDisabled(activeLayer)) {
        showToast(t('Layer mask is disabled'));
        return;
      }
      const targets = targetMask
        ? [activeLayerId]
        : selectedLayerIds.length > 1
          ? selectedLayerIds
          : activeLayer.type === 'folder'
            ? [activeLayer.id]
            : [activeLayerId];
      if (!guardCollabEdit(targets)) return;
      const docId = documentStore.getActiveDocumentId();
      quickTransformInFlightRef.current = true;
      let began = false;
      void (async () => {
        if (selection?.floating) {
          await handleCommitFloatingSelection();
        }
        await whenLayerMoveIsDone();
        const snap = await nativeTransformBegin('affine', targets, false, targetMask);
        if (!snap || !snap.active) {
          showToast(t('Nothing to transform on selected layer'));
          return;
        }
        began = true;
        const src = snap.sourceBounds ?? { x: 0, y: 0, width: 1, height: 1 };
        const aff = snap.affine ?? {
          x: src.x,
          y: src.y,
          width: Math.max(1, src.width),
          height: Math.max(1, src.height),
          rotation: 0,
          skewX: 0,
          skewY: 0,
          flipX: false,
          flipY: false,
        };
        await nativeTransformUpdate({ mode: 'affine', affine: applyQuickLayerTransform(aff, op) });
        const res = await nativeTransformCommit(docId);
        began = false;
        const dirtyIds = res?.layerIds?.length ? res.layerIds : targets;
        for (const lid of dirtyIds) updateLayerThumbnail(lid, true);
        if (docId) documentStoreActions.markDocumentDirty(docId, true);
      })()
        .catch((err) => {
          console.warn('[QuickTransform] failed:', err);
          if (began) void nativeTransformCancel();
        })
        .finally(() => {
          quickTransformInFlightRef.current = false;
        });
    },
    [
      transformSession,
      selection,
      handleCommitFloatingSelection,
      activeLayer,
      activeLayerId,
      selectedLayerIds,
      flushPendingHistoryTasks,
      updateLayerThumbnail,
      showToast,
    ]
  );

  const handleApplyTransform = useCallback(async (): Promise<void> => {
    if (!transformSession) return;
    const docId = documentStore.getActiveDocumentId();
    const fallbackIds = transformSession.layerIds ?? [transformSession.layerId];
    setTransformSession(null);
    restorePreTransformToolState();
    // Another participant may have locked a layer while the transform was open: committing
    // would desync this peer, so the transform is rolled back instead.
    if (!guardCollabEdit(fallbackIds)) {
      void nativeTransformCancel();
      return;
    }

    try {
      const res = await nativeTransformCommit(docId);
      const dirtyIds = res?.layerIds?.length ? res.layerIds : fallbackIds;
      for (const lid of dirtyIds) {
        updateLayerThumbnail(lid, true);
      }
    } catch (err) {
      console.warn('[NativeTransform] commit failed:', err);
    }
  }, [transformSession, updateLayerThumbnail, restorePreTransformToolState]);

  const handleCancelTransform = useCallback(() => {
    if (!transformSession) return;
    setTransformSession(null);
    restorePreTransformToolState();
    void nativeTransformCancel();
  }, [transformSession, restorePreTransformToolState]);

  // --- Pointer Interactions for Selection Tools ---

  const flushBorderPreviewOffset = useCallback(
    (state: Extract<SelectionBorderDragState, { phase: 'moving' }>) => {
      if (state.inFlight || !state.pendingOffset || state.cancelled) return;
      const { dx, dy } = state.pendingOffset;
      state.pendingOffset = null;
      state.inFlight = nativeSelectionPreviewOffset(dx, dy, state.docId)
        .then(() => {})
        .catch(() => {})
        .finally(() => {
          state.inFlight = null;
          if (selectionDragRef.current === state && !state.cancelled) {
            flushBorderPreviewOffset(state);
          }
        });
    },
    []
  );

  const updateBorderMoveDrag = useCallback(
    (state: Extract<SelectionBorderDragState, { phase: 'moving' }>, pt: { x: number; y: number }) => {
      const zoom = Math.max(0.05, zoomRef?.current ?? 1);
      if (!state.hasDragged) {
        const screenDist = Math.hypot(pt.x - state.startPt.x, pt.y - state.startPt.y) * zoom;
        if (screenDist < SELECTION_DRAG_THRESHOLD_PX) return;
        state.hasDragged = true;
      }
      const dx = Math.round(pt.x - state.startPt.x);
      const dy = Math.round(pt.y - state.startPt.y);
      if (dx === state.lastDx && dy === state.lastDy) return;
      state.lastDx = dx;
      state.lastDy = dy;
      const orig = state.origSelection;
      setSelection({
        ...orig,
        bounds: {
          ...orig.bounds,
          x: orig.bounds.x + dx,
          y: orig.bounds.y + dy,
        },
        polygon: orig.polygon
          ? orig.polygon.map((p) => ({ x: p.x + dx, y: p.y + dy }))
          : undefined,
        floating: null,
      });
      if (isNativeCanvasActive()) {
        state.hasSentPreview = true;
        state.pendingOffset = { dx, dy };
        flushBorderPreviewOffset(state);
      }
    },
    [flushBorderPreviewOffset, zoomRef]
  );

  const finishBorderMoveDrag = useCallback(
    (state: Extract<SelectionBorderDragState, { phase: 'moving' }>) => {
      const { lastDx: dx, lastDy: dy, docId } = state;
      state.pendingOffset = null;

      // Click on marching ants without dragging (or dragged back to origin): no-op
      if (!state.hasDragged || (dx === 0 && dy === 0)) {
        if (isNativeCanvasActive() && state.hasSentPreview) {
          const wait = state.inFlight;
          void enqueueBorderCommit(async () => {
            if (wait) await wait;
            await nativeSelectionPreviewOffset(0, 0, docId).catch(() => {});
          });
        }
        setSelection(state.origSelection);
        return;
      }

      if (isNativeCanvasActive()) {
        const wait = state.inFlight;
        void enqueueBorderCommit(async () => {
          if (wait) await wait;
          const meta = await nativeSelectionTranslate(dx, dy, docId).catch(() => null);
          if (meta && isMountedRef.current && selectionDragRef.current === null) {
            setSelection(selectionMetaToCanvasSelection(meta));
          }
        });
      } else {
        const orig = state.origSelection;
        const x0 = Math.max(0, orig.bounds.x + dx);
        const y0 = Math.max(0, orig.bounds.y + dy);
        const x1 = Math.min(dimensions.width, orig.bounds.x + orig.bounds.width + dx);
        const y1 = Math.min(dimensions.height, orig.bounds.y + orig.bounds.height + dy);
        if (x1 <= x0 || y1 <= y0) {
          setSelection(null);
        } else {
          setSelection({
            ...orig,
            bounds: { x: x0, y: y0, width: x1 - x0, height: y1 - y0 },
            polygon: orig.polygon
              ? orig.polygon.map((p) => ({ x: p.x + dx, y: p.y + dy }))
              : undefined,
            floating: null,
          });
        }
      }
    },
    [dimensions.height, dimensions.width, enqueueBorderCommit]
  );

  // Escape or window blur cancels an active selection-outline drag and snaps the marching ants back.
  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== 'Escape' || !selectionDragRef.current) return;
      if (selectionDragRef.current.phase === 'moving') {
        ev.preventDefault();
        ev.stopPropagation();
      }
      cancelActiveBorderDrag(true);
    };
    const onBlur = () => {
      if (selectionDragRef.current) {
        cancelActiveBorderDrag(true);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('blur', onBlur);
    };
  }, [cancelActiveBorderDrag]);

  // Switching away from the active selection tool mid-drag cancels and resets preview_offset.
  useEffect(() => {
    if (selectionDragRef.current && selectionDragRef.current.tool !== activeTool) {
      cancelActiveBorderDrag(true);
    }
  }, [activeTool, cancelActiveBorderDrag]);

  const triggerMagicWandAt = useCallback(
    (pt: { x: number; y: number }, combineMode: NativeSelectionCombineMode, docId: string | null) => {
      const px = Math.floor(pt.x);
      const py = Math.floor(pt.y);
      if (px < 0 || px >= dimensions.width || py < 0 || py >= dimensions.height) return;
      const { wandSettings } = useToolStore.getState();
      const referMode: NativeWandReferMode =
        wandSettings.referMode === 'all'
          ? 'all'
          : wandSettings.referMode === 'reference'
            ? 'reference'
            : 'active';
      void nativeSelectMagicWand({
        docId,
        x: px,
        y: py,
        tolerance: wandSettings.tolerance ?? 32,
        contiguous: wandSettings.contiguous ?? true,
        antiAlias: wandSettings.antiAlias ?? true,
        referMode,
        mode: combineMode,
      })
        .then((meta) => {
          if (isMountedRef.current) setSelection(selectionMetaToCanvasSelection(meta));
        })
        .catch(() => {});
    },
    [dimensions.height, dimensions.width]
  );

  const commitRectSelection = useCallback(
    (
      s: { x: number; y: number; mode: NativeSelectionCombineMode },
      pt: { x: number; y: number },
      docId: string | null
    ) => {
      const x0 = Math.max(0, Math.min(dimensions.width, Math.floor(Math.min(s.x, pt.x))));
      const y0 = Math.max(0, Math.min(dimensions.height, Math.floor(Math.min(s.y, pt.y))));
      const x1 = Math.max(0, Math.min(dimensions.width, Math.ceil(Math.max(s.x, pt.x))));
      const y1 = Math.max(0, Math.min(dimensions.height, Math.ceil(Math.max(s.y, pt.y))));
      const w = x1 - x0;
      const h = y1 - y0;
      if (w < 2 || h < 2) {
        if (s.mode === 'replace') {
          handleDeselect();
        } else if (isNativeCanvasActive()) {
          void nativeSelectionGetState(docId)
            .then((meta) => {
              if (isMountedRef.current) setSelection(selectionMetaToCanvasSelection(meta));
            })
            .catch(() => {});
        }
        return;
      }
      if (isNativeCanvasActive()) {
        void nativeSelectRect({ docId, x: x0, y: y0, width: w, height: h, mode: s.mode })
          .then((meta) => {
            if (isMountedRef.current) setSelection(selectionMetaToCanvasSelection(meta));
          })
          .catch(() => {});
      } else {
        setSelection({
          type: 'rect',
          bounds: { x: x0, y: y0, width: w, height: h },
        });
      }
    },
    [dimensions.height, dimensions.width, handleDeselect]
  );

  const commitLassoSelection = useCallback(
    (
      rawPts: Array<{ x: number; y: number }>,
      mode: NativeSelectionCombineMode,
      docId: string | null
    ) => {
      const pts = rawPts.map((p): [number, number] => [p.x, p.y]);
      if (pts.length < 3) {
        if (mode === 'replace') {
          handleDeselect();
        } else if (isNativeCanvasActive()) {
          void nativeSelectionGetState(docId)
            .then((meta) => {
              if (isMountedRef.current) setSelection(selectionMetaToCanvasSelection(meta));
            })
            .catch(() => {});
        }
        return;
      }
      if (isNativeCanvasActive()) {
        void nativeSelectLasso({ docId, points: pts, antiAlias: true, mode })
          .then((meta) => {
            if (isMountedRef.current) setSelection(selectionMetaToCanvasSelection(meta));
          })
          .catch(() => {});
      } else {
        const polyBounds = computePolygonBounds(rawPts);
        const x0 = Math.max(0, Math.min(dimensions.width, Math.floor(polyBounds.x)));
        const y0 = Math.max(0, Math.min(dimensions.height, Math.floor(polyBounds.y)));
        const x1 = Math.max(
          0,
          Math.min(dimensions.width, Math.ceil(polyBounds.x + polyBounds.width))
        );
        const y1 = Math.max(
          0,
          Math.min(dimensions.height, Math.ceil(polyBounds.y + polyBounds.height))
        );
        if (x1 - x0 < 2 || y1 - y0 < 2) {
          if (mode === 'replace') handleDeselect();
        } else {
          setSelection({
            type: 'lasso',
            bounds: { x: x0, y: y0, width: x1 - x0, height: y1 - y0 },
            polygon: rawPts,
          });
        }
      }
    },
    [dimensions.height, dimensions.width, handleDeselect]
  );

  const beginNewSelectionDraw = useCallback(
    (
      tool: 'select-rect' | 'select-lasso' | 'select-wand',
      combineMode: NativeSelectionCombineMode,
      startPt: { x: number; y: number },
      docId: string | null,
      bufferedSamples?: Array<{ x: number; y: number }>,
      releasedPt?: { x: number; y: number } | null
    ) => {
      if (tool === 'select-wand') {
        triggerMagicWandAt(startPt, combineMode, docId);
        return;
      }
      if (tool === 'select-rect') {
        const start = { x: startPt.x, y: startPt.y, mode: combineMode };
        if (releasedPt) {
          commitRectSelection(start, releasedPt, docId);
          return;
        }
        selectRectStartRef.current = start;
        const curPt =
          bufferedSamples && bufferedSamples.length > 0
            ? bufferedSamples[bufferedSamples.length - 1]
            : startPt;
        const x0 = Math.max(0, Math.min(dimensions.width, Math.floor(Math.min(start.x, curPt.x))));
        const y0 = Math.max(0, Math.min(dimensions.height, Math.floor(Math.min(start.y, curPt.y))));
        const x1 = Math.max(0, Math.min(dimensions.width, Math.ceil(Math.max(start.x, curPt.x))));
        const y1 = Math.max(0, Math.min(dimensions.height, Math.ceil(Math.max(start.y, curPt.y))));
        setSelection({
          type: 'rect',
          bounds: { x: x0, y: y0, width: Math.max(0, x1 - x0), height: Math.max(0, y1 - y0) },
          isDraftPreview: true,
        });
        return;
      }
      if (tool === 'select-lasso') {
        const pts: Array<{ x: number; y: number }> = [startPt];
        if (bufferedSamples) {
          for (const p of bufferedSamples) {
            const last = pts[pts.length - 1];
            if (Math.hypot(p.x - last.x, p.y - last.y) >= LASSO_MIN_SPACING_PX) pts.push(p);
          }
        }
        if (releasedPt) {
          commitLassoSelection(pts, combineMode, docId);
          return;
        }
        lassoModeRef.current = combineMode;
        lassoPointsRef.current = pts;
        setSelection({
          type: 'lasso',
          bounds: computePolygonBounds(pts),
          polygon: [...pts],
          isDraftPreview: true,
        });
      }
    },
    [commitLassoSelection, commitRectSelection, dimensions.height, dimensions.width, triggerMagicWandAt]
  );

  const handleSelectionPointerDown = useCallback(
    (e: React.PointerEvent<HTMLElement>, pt: { x: number; y: number }): boolean => {
      const { tool, selectionMode } = useToolStore.getState();
      if (
        tool !== 'select-rect' &&
        tool !== 'select-lasso' &&
        tool !== 'select-wand' &&
        tool !== 'select-pen' &&
        tool !== 'select-eraser'
      ) {
        return false;
      }

      // SelectPen & SelectEraser strokes run natively on the zero-IPC Rust DX12 stroke path!
      if (tool === 'select-pen' || tool === 'select-eraser') {
        return true;
      }

      e.preventDefault();
      const combineMode = getCombineMode(selectionMode, e);
      const docId = documentStore.getActiveDocumentId();
      const radiusDoc = computeSelectionBorderHitRadiusDoc(zoomRef?.current ?? 1);

      // Dragging on the marching ants border (in Replace mode) moves ONLY the selection mask.
      if (
        combineMode === 'replace' &&
        isSelectionCombineTool(tool) &&
        selection &&
        !selection.isDraftPreview &&
        isPointNearSelectionBounds(pt.x, pt.y, selection, radiusDoc)
      ) {
        const hadFloating = Boolean(selection.floating);
        const committedSelection: CanvasSelection = hadFloating
          ? { ...selection, floating: null }
          : selection;

        if (isNativeCanvasActive()) {
          try {
            (e.target as HTMLElement).setPointerCapture(e.pointerId);
          } catch {
            // Ignore
          }
          const seq = ++borderCheckSeqRef.current;
          const checking: Extract<SelectionBorderDragState, { phase: 'checking' }> = {
            phase: 'checking',
            seq,
            tool,
            combineMode,
            docId,
            startPt: pt,
            origSelection: committedSelection,
            latestPt: pt,
            bufferedSamples: [],
            released: false,
            releasedPt: null,
          };
          selectionDragRef.current = checking;

          const prepare = async (): Promise<boolean> => {
            await pendingBorderCommitRef.current;
            if (hadFloating) {
              const committed = await commitFloatingAndGetSelection();
              if (!committed) return false;
              checking.origSelection = committed;
            }
            return nativeSelectionHitTestBorder(Math.round(pt.x), Math.round(pt.y), radiusDoc, docId);
          };
          void prepare()
            .catch(() => false)
            .then((onBorder) => {
              if (!isMountedRef.current) return;
              if (selectionDragRef.current !== checking || borderCheckSeqRef.current !== seq) {
                return;
              }
              if (onBorder) {
                const moving: Extract<SelectionBorderDragState, { phase: 'moving' }> = {
                  phase: 'moving',
                  tool: checking.tool,
                  docId,
                  startPt: checking.startPt,
                  origSelection: checking.origSelection,
                  hasDragged: false,
                  hasSentPreview: false,
                  lastDx: 0,
                  lastDy: 0,
                  inFlight: null,
                  pendingOffset: null,
                  cancelled: false,
                };
                selectionDragRef.current = moving;
                const finalPt = checking.released
                  ? (checking.releasedPt ?? checking.latestPt)
                  : checking.bufferedSamples.length > 0
                    ? checking.latestPt
                    : null;
                if (finalPt) {
                  updateBorderMoveDrag(moving, finalPt);
                }
                if (checking.released) {
                  selectionDragRef.current = null;
                  finishBorderMoveDrag(moving);
                }
              } else {
                selectionDragRef.current = null;
                beginNewSelectionDraw(
                  checking.tool,
                  checking.combineMode,
                  checking.startPt,
                  checking.docId,
                  checking.bufferedSamples,
                  checking.released ? (checking.releasedPt ?? checking.latestPt) : null
                );
              }
            });
          return true;
        }

        // Non-native fallback (unit tests): synchronous exact border check on rect / lasso polygon
        if (isPointOnSelectionBorder(pt.x, pt.y, committedSelection, radiusDoc)) {
          if (hadFloating) {
            void handleCommitFloatingSelection();
          }
          try {
            (e.target as HTMLElement).setPointerCapture(e.pointerId);
          } catch {
            // Ignore
          }
          selectionDragRef.current = {
            phase: 'moving',
            tool,
            docId,
            startPt: pt,
            origSelection: committedSelection,
            hasDragged: false,
            hasSentPreview: false,
            lastDx: 0,
            lastDy: 0,
            inFlight: null,
            pendingOffset: null,
            cancelled: false,
          };
          return true;
        }
      }

      // Commit floating pixels before creating a brand-new selection
      if (selection?.floating) {
        handleCommitFloatingSelection();
      }

      if (tool !== 'select-wand') {
        try {
          (e.target as HTMLElement).setPointerCapture(e.pointerId);
        } catch {
          // Ignore
        }
      }

      beginNewSelectionDraw(tool, combineMode, pt, docId);
      return true;
    },
    [
      selection,
      zoomRef,
      commitFloatingAndGetSelection,
      handleCommitFloatingSelection,
      updateBorderMoveDrag,
      finishBorderMoveDrag,
      beginNewSelectionDraw,
    ]
  );

  const handleSelectionPointerMove = useCallback(
    (pt: { x: number; y: number }, samples?: Array<{ x: number; y: number }>): boolean => {
      const { tool } = useToolStore.getState();

      if (selectionDragRef.current) {
        const drag = selectionDragRef.current;
        if (drag.phase === 'checking') {
          drag.latestPt = pt;
          if (samples && samples.length > 0) {
            drag.bufferedSamples.push(...samples);
          } else {
            drag.bufferedSamples.push(pt);
          }
          return true;
        }
        updateBorderMoveDrag(drag, pt);
        return true;
      }

      if (selectRectStartRef.current) {
        if (tool !== 'select-rect') {
          selectRectStartRef.current = null;
          return false;
        }
        const s = selectRectStartRef.current;
        const x0 = Math.max(0, Math.min(dimensions.width, Math.floor(Math.min(s.x, pt.x))));
        const y0 = Math.max(0, Math.min(dimensions.height, Math.floor(Math.min(s.y, pt.y))));
        const x1 = Math.max(0, Math.min(dimensions.width, Math.ceil(Math.max(s.x, pt.x))));
        const y1 = Math.max(0, Math.min(dimensions.height, Math.ceil(Math.max(s.y, pt.y))));
        setSelection({
          type: 'rect',
          bounds: { x: x0, y: y0, width: Math.max(0, x1 - x0), height: Math.max(0, y1 - y0) },
          isDraftPreview: true,
        });
        return true;
      }

      if (lassoPointsRef.current.length > 0) {
        if (tool !== 'select-lasso') {
          lassoPointsRef.current = [];
          return false;
        }
        const pts = lassoPointsRef.current;
        const before = pts.length;
        for (const p of samples && samples.length > 0 ? samples : [pt]) {
          const last = pts[pts.length - 1];
          if (Math.hypot(p.x - last.x, p.y - last.y) >= LASSO_MIN_SPACING_PX) pts.push(p);
        }
        if (pts.length !== before) scheduleLassoPreview();
        return true;
      }

      return false;
    },
    [dimensions.height, dimensions.width, scheduleLassoPreview, updateBorderMoveDrag]
  );

  const handleSelectionPointerUp = useCallback(
    (pt: { x: number; y: number }, e?: React.PointerEvent<HTMLElement>): boolean => {
      if (e) {
        try {
          if ((e.target as HTMLElement).hasPointerCapture?.(e.pointerId)) {
            (e.target as HTMLElement).releasePointerCapture(e.pointerId);
          }
        } catch {
          // Ignore
        }
      }

      const docId = documentStore.getActiveDocumentId();

      if (selectionDragRef.current) {
        const drag = selectionDragRef.current;
        if (drag.phase === 'checking') {
          drag.released = true;
          drag.releasedPt = pt;
          return true;
        }
        selectionDragRef.current = null;
        finishBorderMoveDrag(drag);
        return true;
      }

      if (selectRectStartRef.current) {
        const s = selectRectStartRef.current;
        selectRectStartRef.current = null;
        commitRectSelection(s, pt, docId);
        return true;
      }

      if (lassoPointsRef.current.length > 0) {
        const rawPts = lassoPointsRef.current;
        const mode = lassoModeRef.current;
        lassoPointsRef.current = [];
        commitLassoSelection(rawPts, mode, docId);
        return true;
      }

      return false;
    },
    [commitLassoSelection, commitRectSelection, finishBorderMoveDrag]
  );

  // Unused layers reference kept in signature for caller compatibility
  void layers;

  return {
    selection,
    setSelection,
    transformSession,
    setTransformSession,
    isSelectionPenDrawingRef,
    restoreSelectionFromHistory,
    handleCommitFloatingSelection,
    handleDeselect,
    handleClearSelection,
    handleDeleteOutsideSelection,
    handleCopySelection,
    handleCutSelection,
    handleMoveSelectionToNewLayer,
    handleCopySelectionToNewLayer,
    handleFillSelectionColor,
    handleExpandSelection,
    handleContractSelection,
    handleFeatherSelection,
    handleInvertSelection,
    handleSelectAll,
    handleSelectLayerPixels,
    handleQuickTransformLayer,
    handleStartTransform,
    handleStartTransformLayer,
    handleApplyTransform,
    handleCancelTransform,
    handleSelectionPointerDown,
    handleSelectionPointerMove,
    handleSelectionPointerUp,
  };
}
