import { useCallback } from 'react';
import { CanvasDimensions, LayerItem } from '../../types/editor';
import {
  LayerClearableField,
  LayerMaskDataMessage,
  WireLayerItem,
} from '../../types/multiplayer';
import {
  applyRemoteLayerPatch,
  areVectorStrokesEqual,
  deepEqualWireValue,
  mergeRemoteLayerTree,
  mergeRemoteWireLayerIntoLocal,
} from '../../utils/collabSyncUtils';
import { documentStore } from '../../utils/documentStore';
import {
  addNativeLayer,
  addNativeLayerMask,
  createNativeDocument,
  deleteNativeLayer,
  ingestNativeDirtyRect,
  nativeRasterizeVectorLayer,
  requestNativeThumbnails,
  syncNativeLayers,
} from '../../utils/nativeEngineBridge';
import { syncVectorObjectLayerToGrid } from '../../utils/vectorLayerRenderer';
import { toNativeVectorStrokes } from '../drawing/useVectorDrawing';
import { computeBatchDeleteLayers, isBackgroundLayerId } from './layerTreeOps';
import { LayerManagerContext } from './types';

export function useLayerCollabSync(
  ctx: LayerManagerContext,
  updateLayerThumbnail?: (id: string, immediate?: boolean) => void
) {
  const {
    dimensionsRef,
    activeSessionIdRef,
    thumbDebounceTimersRef,
    setLayers,
    layersRef,
    activeLayerIdRef,
    setActiveLayerId,
    setSelectedLayerIds,
  } = ctx;

  const addRemoteLayer = useCallback(
    (
      wireLayer: LayerItem | WireLayerItem,
      insertIndex?: number,
      onCommitted?: (nextLayers: LayerItem[]) => void
    ) => {
      const dims = dimensionsRef.current;
      const docId = activeSessionIdRef.current;
      const hydrated = mergeRemoteWireLayerIntoLocal(undefined, wireLayer as WireLayerItem, dims);

      setLayers((prev) => {
        if (prev.some((l) => l.id === hydrated.id)) {
          onCommitted?.(prev);
          return prev;
        }
        const next = [...prev];
        if (insertIndex !== undefined && insertIndex >= 0 && insertIndex <= next.length) {
          next.splice(insertIndex, 0, hydrated);
        } else {
          const bgIdx = next.findIndex((l) => isBackgroundLayerId(l.id));
          if (bgIdx >= 0) {
            next.splice(bgIdx, 0, hydrated);
          } else {
            next.push(hydrated);
          }
        }
        layersRef.current = next;
        onCommitted?.(next);
        return next;
      });

      if (docId) {
        void addNativeLayer(docId, hydrated, insertIndex, false).then(() => {
          if (
            (hydrated.type === 'text' && hydrated.textData) ||
            (hydrated.type === 'balloon' && hydrated.balloonData)
          ) {
            syncVectorObjectLayerToGrid(hydrated, dims, docId);
          } else if (hydrated.type === 'vector' && hydrated.vectorStrokes?.length) {
            void nativeRasterizeVectorLayer(
              hydrated.id,
              toNativeVectorStrokes(hydrated.vectorStrokes),
              false,
              docId
            ).then(() => updateLayerThumbnail?.(hydrated.id, true));
          }
        });
      }
    },
    [activeSessionIdRef, dimensionsRef, layersRef, setLayers, updateLayerThumbnail]
  );

  const deleteRemoteLayer = useCallback(
    (layerId: string, onCommitted?: (nextLayers: LayerItem[]) => void) => {
      const docId = activeSessionIdRef.current;
      const prev = layersRef.current;
      const res = computeBatchDeleteLayers(prev, [layerId], activeLayerIdRef.current);
      if (res.deletedIds.length === 0) {
        onCommitted?.(prev);
        return;
      }
      for (const delId of res.deletedIds) {
        const timer = thumbDebounceTimersRef.current.get(delId);
        if (timer) {
          clearTimeout(timer);
          thumbDebounceTimersRef.current.delete(delId);
        }
      }
      layersRef.current = res.nextLayers;
      setLayers(res.nextLayers);
      if (res.deletedIds.includes(activeLayerIdRef.current)) {
        setActiveLayerId(res.nextActiveId);
      } else {
        setSelectedLayerIds((prevSel) => prevSel.filter((sid) => !res.deletedIds.includes(sid)));
      }
      onCommitted?.(res.nextLayers);
      if (docId) {
        void deleteNativeLayer(docId, layerId, false).catch(() => {});
      }
    },
    [
      activeLayerIdRef,
      activeSessionIdRef,
      layersRef,
      setActiveLayerId,
      setLayers,
      setSelectedLayerIds,
      thumbDebounceTimersRef,
    ]
  );

  const applyRemoteLayerUpdate = useCallback(
    (
      layerId: string,
      patch: Partial<WireLayerItem>,
      clearedFields?: LayerClearableField[],
      onCommitted?: (nextLayers: LayerItem[]) => void
    ) => {
      const dims = dimensionsRef.current;
      const docId = activeSessionIdRef.current;
      const prev = layersRef.current;
      let found = false;
      let needsTextBalloonRender: LayerItem | null = null;
      let needsVectorRender: LayerItem | null = null;

      const next = prev.map((l) => {
        if (l.id !== layerId) return l;
        found = true;
        const updated = applyRemoteLayerPatch(l, patch, clearedFields, dims);
        if (
          (updated.type === 'text' &&
            updated.textData &&
            !deepEqualWireValue(l.textData, updated.textData)) ||
          (updated.type === 'balloon' &&
            updated.balloonData &&
            !deepEqualWireValue(l.balloonData, updated.balloonData))
        ) {
          needsTextBalloonRender = updated;
        }
        if (
          updated.type === 'vector' &&
          patch.vectorStrokes !== undefined &&
          !areVectorStrokesEqual(l.vectorStrokes, updated.vectorStrokes)
        ) {
          needsVectorRender = updated;
        }
        return updated;
      });

      if (!found) {
        onCommitted?.(prev);
        return;
      }

      layersRef.current = next;
      setLayers(next);
      onCommitted?.(next);

      if (docId) {
        void syncNativeLayers(docId, next, activeLayerIdRef.current)
          .then(() => {
            if (needsTextBalloonRender) {
              syncVectorObjectLayerToGrid(needsTextBalloonRender, dims, docId);
              updateLayerThumbnail?.(layerId, true);
            } else if (needsVectorRender) {
              const vr = needsVectorRender as LayerItem;
              return nativeRasterizeVectorLayer(
                vr.id,
                toNativeVectorStrokes(vr.vectorStrokes || []),
                false,
                docId
              ).then(() => updateLayerThumbnail?.(layerId, true));
            }
            return undefined;
          })
          .catch(() => {});
      }
    },
    [activeLayerIdRef, activeSessionIdRef, dimensionsRef, layersRef, setLayers, updateLayerThumbnail]
  );

  const applyRemoteLayerTree = useCallback(
    (
      wireLayers: WireLayerItem[],
      removedLayerIds?: string[],
      onCommitted?: (nextLayers: LayerItem[]) => void
    ) => {
      const dims = dimensionsRef.current;
      const docId = activeSessionIdRef.current;
      const prev = layersRef.current;
      const mergeResult = mergeRemoteLayerTree(prev, wireLayers, removedLayerIds, dims);

      for (const remId of mergeResult.removedIds) {
        const timer = thumbDebounceTimersRef.current.get(remId);
        if (timer) {
          clearTimeout(timer);
          thumbDebounceTimersRef.current.delete(remId);
        }
      }

      const toRenderTextBalloon = mergeResult.toRenderTextBalloon;
      const toRenderVector = mergeResult.toRenderVector;
      const next = mergeResult.nextLayers;
      const mergedIds = new Set(next.map((l) => l.id));

      layersRef.current = next;
      setLayers(next);

      let nextActiveId = activeLayerIdRef.current;
      if (!mergedIds.has(activeLayerIdRef.current)) {
        const fallback =
          next.find((l) => l.type === 'raster' && !isBackgroundLayerId(l.id))?.id ||
          next[0]?.id ||
          '';
        nextActiveId = fallback;
        setActiveLayerId(fallback);
      } else {
        setSelectedLayerIds((prevSel) => {
          const filtered = prevSel.filter((id) => mergedIds.has(id));
          return filtered.length > 0 ? filtered : [activeLayerIdRef.current];
        });
      }

      onCommitted?.(next);

      if (docId) {
        void syncNativeLayers(docId, next, nextActiveId)
          .then(() => {
            for (const layer of toRenderTextBalloon) {
              syncVectorObjectLayerToGrid(layer, dims, docId);
              updateLayerThumbnail?.(layer.id, true);
            }
            for (const layer of toRenderVector) {
              void nativeRasterizeVectorLayer(
                layer.id,
                toNativeVectorStrokes(layer.vectorStrokes || []),
                false,
                docId
              ).then(() => updateLayerThumbnail?.(layer.id, true));
            }
          })
          .catch(() => {});
      }
    },
    [
      activeLayerIdRef,
      activeSessionIdRef,
      dimensionsRef,
      layersRef,
      setActiveLayerId,
      setLayers,
      setSelectedLayerIds,
      thumbDebounceTimersRef,
      updateLayerThumbnail,
    ]
  );

  // Apply binary grayscale mask directly into Rust sparse 8-bit mask tiles (zero DOM canvas)
  const applyRemoteMaskData = useCallback(
    (msg: LayerMaskDataMessage, onCommitted?: (nextLayers: LayerItem[]) => void) => {
      const docId = activeSessionIdRef.current;

      setLayers((prev) => {
        let changed = false;
        const next = prev.map((l) => {
          if (l.id !== msg.layerId) return l;
          changed = true;
          return {
            ...l,
            hasMask: true,
            maskEnabled: l.maskEnabled ?? true,
            maskLinked: l.maskLinked ?? true,
            maskVersion: (l.maskVersion || 0) + 1,
          };
        });
        if (!changed) {
          onCommitted?.(prev);
          return prev;
        }
        layersRef.current = next;
        onCommitted?.(next);
        return next;
      });

      if (!docId || msg.width <= 0 || msg.height <= 0) return;

      const bytes =
        msg.solidFill !== undefined
          ? new Uint8Array(msg.width * msg.height).fill(
              Math.max(0, Math.min(255, Math.round(msg.solidFill)))
            )
          : msg.data;
      if (!bytes) return;

      void addNativeLayerMask(docId, msg.layerId, 255, false)
        .then(() =>
          ingestNativeDirtyRect({
            docId,
            layerId: msg.layerId,
            x: msg.x,
            y: msg.y,
            width: msg.width,
            height: msg.height,
            bytes,
            isMask: true,
            recordHistory: false,
            actionType: 'mask',
            label: 'Remote Mask',
          })
        )
        .then(() => requestNativeThumbnails(docId, [msg.layerId]));
    },
    [activeSessionIdRef, layersRef, setLayers]
  );

  const syncRemoteDocument = useCallback(
    (
      syncedLayers: Array<LayerItem | WireLayerItem>,
      assignedLayerId?: string,
      targetDocumentId?: string,
      syncDims?: CanvasDimensions,
      onCommitted?: (nextLayers: LayerItem[]) => void
    ) => {
      for (const timer of thumbDebounceTimersRef.current.values()) {
        clearTimeout(timer);
      }
      thumbDebounceTimersRef.current.clear();

      const docId = targetDocumentId ?? activeSessionIdRef.current ?? `doc-collab-${Date.now()}`;
      documentStore.setActiveDocument(docId) ?? documentStore.getOrCreateSession(docId);
      activeSessionIdRef.current = docId;

      if (syncDims) {
        dimensionsRef.current = syncDims;
      }
      const dims = syncDims || dimensionsRef.current;

      const hydratedLayers: LayerItem[] = syncedLayers.map((raw) =>
        mergeRemoteWireLayerIntoLocal(undefined, raw as WireLayerItem, dims)
      );

      setLayers(hydratedLayers);
      layersRef.current = hydratedLayers;
      onCommitted?.(hydratedLayers);

      let resolvedActive = hydratedLayers[0]?.id || '';
      if (assignedLayerId && hydratedLayers.some((l) => l.id === assignedLayerId)) {
        resolvedActive = assignedLayerId;
      } else {
        const topRaster = hydratedLayers.find(
          (l) => l.type === 'raster' && !isBackgroundLayerId(l.id)
        );
        if (topRaster) resolvedActive = topRaster.id;
      }
      setActiveLayerId(resolvedActive);

      void createNativeDocument({
        docId,
        name: 'Collab Session',
        dimensions: dims,
        colorMode: 'color',
        backgroundHex: 'transparent',
      }).then(async () => {
        await syncNativeLayers(docId, hydratedLayers, resolvedActive);
        for (const layer of hydratedLayers) {
          if (
            (layer.type === 'text' && layer.textData) ||
            (layer.type === 'balloon' && layer.balloonData)
          ) {
            syncVectorObjectLayerToGrid(layer, dims, docId);
          } else if (layer.type === 'vector' && layer.vectorStrokes?.length) {
            await nativeRasterizeVectorLayer(
              layer.id,
              toNativeVectorStrokes(layer.vectorStrokes),
              false,
              docId
            );
          }
        }
      });
    },
    [
      activeSessionIdRef,
      dimensionsRef,
      layersRef,
      setActiveLayerId,
      setLayers,
      thumbDebounceTimersRef,
    ]
  );

  return {
    addRemoteLayer,
    deleteRemoteLayer,
    applyRemoteLayerUpdate,
    applyRemoteLayerTree,
    applyRemoteMaskData,
    syncRemoteDocument,
  };
}
