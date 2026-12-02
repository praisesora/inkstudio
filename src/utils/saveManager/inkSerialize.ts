import { Zip, ZipDeflate, ZipPassThrough } from 'fflate';
import {
  InkTimelapseFrameMetadata,
  InkTimelapseMetadata,
  LayerItem,
  hasTileBackedLayer,
} from '../../types/editor';
import {
  SparseTileGrid,
  TILE_SIZE,
  TileBuffer,
  TileFormat,
  getTileByteSize,
} from '../tileEngine';
import { documentStore } from '../documentStore';
import { sanitizeWorkTimeMs } from '../artworkTimeTracker';
import {
  CHUNK_YIELD_INTERVAL,
  InkProjectManifest,
  MAX_TIMELAPSE_FRAMES,
  MAX_TIMELAPSE_FRAME_BYTES,
  SaveDocumentData,
  concatUint8Arrays,
  toPngDataUrl,
  toSafeZipKey,
  yieldToMainThread,
} from './types';
import { hydratePagedTilesForLayers, inferLayerTileFormat } from './exportGridPrep';
import {
  encodeMaskBinary,
  encodeNativeTileRecordInto,
  generatePreviewPng,
} from './inkCodec';
import { sanitizeDocumentStem } from './fileNameUtils';
import { TILE_BINARY_HEADER_BYTES } from './types';
import { t } from '../../i18n';

/**
 * Serializes a document into the native binary `.ink` ZIP container:
 * - `manifest.json` (metadata: document, layers, folders, masks, vectors, text, balloons, perspective, animation, timelapse)
 * - `preview.png` (downscaled preview for Recent Documents)
 * - `tiles/<layerKey>/<tx>_<ty>.bin` (native 1-bit/8-bit/32-bit SparseTileGrid buffers)
 * - `masks/<layerKey>.bin` (8-bit mask luminance buffers)
 * - `timelapse/frame_XXXXXX.{webp|jpg}` (stored time-lapse keyframes when recorded)
 */
export async function serializeInkProject(
  data: SaveDocumentData,
  tileGrid?: SparseTileGrid
): Promise<{
  bytes: Uint8Array;
  previewBytes: Uint8Array | null;
  previewDataUrl?: string;
  manifest: InkProjectManifest;
}> {
  const onProgress = data.onProgress;
  // Level 1 DEFLATE in fflate is ~2.5-3.5x faster than level 3 on RGBA tile buffers with
  // nearly identical file size, making repeated Ctrl+S resaves snappy.
  const tileCompressionLevel = data.compressionLevel ?? 1;
  const resolvedGrid =
    tileGrid ??
    data.tileGrid ??
    (data.tabId ? documentStore.getSession(data.tabId)?.tileGrid : undefined);

  onProgress?.({
    phase: 'preparing',
    current: 0,
    total: 1,
    percent: 2,
    message: t('Preparing project metadata...'),
  });

  const usedKeys = new Set<string>();
  const layerTileKeys: Record<string, string> = {};
  const layerFormats: Record<string, TileFormat> = {};
  const masksMeta: Record<string, { width: number; height: number; format: 'alpha-8bit' }> = {};
  const encodedMasks: Array<{ path: string; record: Uint8Array }> = [];

  let fallbackTempGrid: SparseTileGrid | null = null;

  type PendingTileSource = {
    path: string;
    tile: TileBuffer;
    sourceGrid: SparseTileGrid;
  };
  const pendingTiles: PendingTileSource[] = [];
  const serializableLayers: Array<Omit<LayerItem, 'maskCanvas'>> = [];

  for (const layer of data.layers) {
    const safeKey = toSafeZipKey(layer.id, usedKeys);
    layerTileKeys[layer.id] = safeKey;

    if (hasTileBackedLayer(layer)) {
      const gridHasTiles = Boolean(resolvedGrid && resolvedGrid.hasLayerTiles(layer.id));
      if (resolvedGrid && gridHasTiles) {
        const tiles = resolvedGrid.getLayerTiles(layer.id, 0);
        const fmt = tiles[0]?.format ?? resolvedGrid.getLayerFormat(layer.id);
        layerFormats[layer.id] = fmt;
        for (const tile of tiles) {
          pendingTiles.push({
            path: `tiles/${safeKey}/${tile.tileX}_${tile.tileY}.bin`,
            tile,
            sourceGrid: resolvedGrid,
          });
        }
      } else {
        const fmt = resolvedGrid?.getLayerFormat(layer.id) ?? inferLayerTileFormat(layer);
        layerFormats[layer.id] = fmt;

        const canvas = data.layerCanvasesMap?.get(layer.id);
        if (canvas && canvas.width > 0 && canvas.height > 0) {
          if (!fallbackTempGrid) {
            fallbackTempGrid = new SparseTileGrid();
          }
          fallbackTempGrid.ingestCanvas(layer.id, canvas, fmt);
          const tiles = fallbackTempGrid.getLayerTiles(layer.id, 0);
          for (const tile of tiles) {
            pendingTiles.push({
              path: `tiles/${safeKey}/${tile.tileX}_${tile.tileY}.bin`,
              tile,
              sourceGrid: fallbackTempGrid,
            });
          }
        }
      }
    }

    if (layer.maskCanvas) {
      const encodedMask = encodeMaskBinary(layer.maskCanvas);
      if (encodedMask) {
        masksMeta[layer.id] = {
          width: encodedMask.width,
          height: encodedMask.height,
          format: 'alpha-8bit',
        };
        encodedMasks.push({
          path: `masks/${safeKey}.bin`,
          record: encodedMask.record,
        });
      }
    }

    const { maskCanvas: _mc, ...rest } = layer;
    serializableLayers.push(rest);
  }

  onProgress?.({
    phase: 'preview',
    current: 0,
    total: 1,
    percent: 8,
    message: t('Generating preview thumbnail...'),
  });
  await hydratePagedTilesForLayers(resolvedGrid, data.layers, true);
  const preview = await generatePreviewPng(data, resolvedGrid);

  // Time-lapse keyframes are persisted in external local storage rather than embedded inside .ink
  // archives (keeping saves fast and project files lightweight). Legacy embedding only runs if
  // `embedTimelapseFrames` is explicitly requested.
  const shouldEmbedFrames = Boolean(data.embedTimelapseFrames);
  const tlProvider = data.timelapseFrameProvider ?? null;
  if (tlProvider?.waitForPendingCapture) {
    await tlProvider.waitForPendingCapture().catch(() => {});
  }
  const tlSnapshot = tlProvider ? tlProvider.getSessionSnapshot() : null;
  const explicitTimelapseFrames =
    shouldEmbedFrames && Array.isArray(data.timelapseFrames) ? data.timelapseFrames : null;
  const timelapseFramesSourceCount = shouldEmbedFrames
    ? explicitTimelapseFrames
      ? explicitTimelapseFrames.length
      : tlSnapshot
        ? tlSnapshot.frames.length
        : 0
    : 0;
  const hasTimelapseFramesToWrite = timelapseFramesSourceCount > 0;

  const tilesEndPct = hasTimelapseFramesToWrite ? 70 : 85;
  const masksEndPct = hasTimelapseFramesToWrite ? 78 : 95;

  const chunks: Uint8Array[] = [];
  let zipError: Error | null = null;
  const zip = new Zip((err, chunk, _final) => {
    if (err) {
      zipError = err;
      return;
    }
    if (chunk && chunk.byteLength > 0) {
      chunks.push(chunk);
    }
  });

  try {
    if (preview) {
      const previewEntry = new ZipPassThrough('preview.png');
      zip.add(previewEntry);
      previewEntry.push(preview.bytes, true);
      if (zipError) throw zipError;
    }

    const totalTiles = pendingTiles.length;
    // Reuse a single scratch buffer across tiles to eliminate per-tile 256 KB GC allocations
    let tileScratch = new Uint8Array(0);
    const zeroFallbackByFormat = new Map<TileFormat, Uint8Array>();

    for (let i = 0; i < totalTiles; i++) {
      const { tile, sourceGrid, path } = pendingTiles[i];

      let rawBytes: Uint8Array | null = tile.data;
      if (!rawBytes && tile.isPagedToDisk) {
        const mm = sourceGrid.getMemoryManager();
        if (mm) {
          rawBytes = await mm.getDriver().readTile(mm.getSessionId(), tile.layerId, tile.tileX, tile.tileY);
        }
      }
      if (!rawBytes) {
        let zeros = zeroFallbackByFormat.get(tile.format);
        if (!zeros) {
          zeros = new Uint8Array(getTileByteSize(tile.format));
          zeroFallbackByFormat.set(tile.format, zeros);
        }
        rawBytes = zeros;
      }

      const requiredScratch = TILE_BINARY_HEADER_BYTES + rawBytes.byteLength;
      if (tileScratch.byteLength < requiredScratch) {
        tileScratch = new Uint8Array(requiredScratch);
      }
      const record = encodeNativeTileRecordInto(tile, rawBytes, tileScratch);
      const entry = new ZipDeflate(path, { level: tileCompressionLevel });
      zip.add(entry);
      entry.push(record, true);
      if (zipError) throw zipError;

      const done = i + 1;
      if (done % CHUNK_YIELD_INTERVAL === 0 || done === totalTiles) {
        const pct = 10 + Math.round((done / Math.max(1, totalTiles)) * (tilesEndPct - 10));
        onProgress?.({
          phase: 'tiles',
          current: done,
          total: totalTiles,
          percent: Math.min(tilesEndPct, pct),
          message: t('Saving tiles ({done}/{total})...', { done, total: totalTiles }),
        });
        if (done < totalTiles) {
          await yieldToMainThread();
        }
      }
    }

    const totalMasks = encodedMasks.length;
    for (let i = 0; i < totalMasks; i++) {
      const m = encodedMasks[i];
      const entry = new ZipDeflate(m.path, { level: tileCompressionLevel });
      zip.add(entry);
      entry.push(m.record, true);
      if (zipError) throw zipError;

      const done = i + 1;
      onProgress?.({
        phase: 'masks',
        current: done,
        total: totalMasks,
        percent:
          tilesEndPct + Math.round((done / Math.max(1, totalMasks)) * (masksEndPct - tilesEndPct)),
        message: t('Saving layer masks ({done}/{total})...', { done, total: totalMasks }),
      });
      if (done % CHUNK_YIELD_INTERVAL === 0 && done < totalMasks) {
        await yieldToMainThread();
      }
    }

    // Stream time-lapse keyframes directly into ZIP with ZipPassThrough (already WebP/JPEG compressed)
    const savedTimelapseFrames: InkTimelapseFrameMetadata[] = [];
    const usedTimelapsePaths = new Set<string>();
    const allocateTimelapsePath = (frameIndex: number, ext: 'webp' | 'jpg' | 'png'): string => {
      const baseIndex = Number.isSafeInteger(frameIndex) && frameIndex >= 0 ? frameIndex : 0;
      let candidate = `timelapse/frame_${String(baseIndex).padStart(6, '0')}.${ext}`;
      let suffix = 1;
      while (usedTimelapsePaths.has(candidate)) {
        candidate = `timelapse/frame_${String(baseIndex).padStart(6, '0')}_${suffix++}.${ext}`;
      }
      usedTimelapsePaths.add(candidate);
      return candidate;
    };

    const framesLimit = Math.min(timelapseFramesSourceCount, MAX_TIMELAPSE_FRAMES);
    for (let i = 0; i < framesLimit; i++) {
      let frameMeta: {
        index: number;
        timestamp: number;
        width: number;
        height: number;
        mimeType: 'image/webp' | 'image/jpeg' | 'image/png';
      };
      let frameBytes: Uint8Array | null = null;

      if (explicitTimelapseFrames) {
        const src = explicitTimelapseFrames[i];
        frameMeta = src;
        frameBytes = src.bytes;
      } else if (tlSnapshot && tlProvider) {
        const src = tlSnapshot.frames[i];
        frameMeta = src;
        frameBytes = await tlProvider.readFrameBytes(src.index);
      } else {
        break;
      }

      if (
        frameBytes &&
        frameBytes.byteLength > 0 &&
        frameBytes.byteLength <= MAX_TIMELAPSE_FRAME_BYTES
      ) {
        const mimeType: 'image/webp' | 'image/jpeg' | 'image/png' =
          frameMeta.mimeType === 'image/jpeg'
            ? 'image/jpeg'
            : frameMeta.mimeType === 'image/png'
              ? 'image/png'
              : 'image/webp';
        const ext: 'webp' | 'jpg' | 'png' =
          mimeType === 'image/jpeg' ? 'jpg' : mimeType === 'image/png' ? 'png' : 'webp';
        const safeIndex =
          Number.isSafeInteger(frameMeta.index) && frameMeta.index >= 0 ? frameMeta.index : i;
        const framePath = allocateTimelapsePath(safeIndex, ext);

        const tlEntry = new ZipPassThrough(framePath);
        zip.add(tlEntry);
        tlEntry.push(frameBytes, true);
        if (zipError) throw zipError;

        savedTimelapseFrames.push({
          index: safeIndex,
          path: framePath,
          timestamp: Number.isFinite(frameMeta.timestamp) ? frameMeta.timestamp : 0,
          width: Math.max(2, Math.round(frameMeta.width) || 2),
          height: Math.max(2, Math.round(frameMeta.height) || 2),
          mimeType,
          bytes: frameBytes.byteLength,
        });
      }

      const done = i + 1;
      if (done % CHUNK_YIELD_INTERVAL === 0 || done === framesLimit) {
        const pct =
          masksEndPct + Math.round((done / Math.max(1, framesLimit)) * (95 - masksEndPct));
        onProgress?.({
          phase: 'timelapse',
          current: done,
          total: framesLimit,
          percent: Math.min(95, pct),
          message: t('Saving time-lapse frames ({done}/{total})...', { done, total: framesLimit }),
        });
        if (done < framesLimit) {
          await yieldToMainThread();
        }
      }
    }

    let manifestTimelapse: InkTimelapseMetadata | null;
    if (shouldEmbedFrames && (explicitTimelapseFrames !== null || tlProvider !== null)) {
      const enabled = tlSnapshot
        ? Boolean(tlSnapshot.enabled)
        : Boolean(data.timelapse?.enabled);
      const recordingId = tlSnapshot?.recordingId ?? data.timelapse?.recordingId;
      if (enabled || savedTimelapseFrames.length > 0) {
        const maxSavedNextIndex = savedTimelapseFrames.reduce(
          (max, f) => Math.max(max, f.index + 1),
          0
        );
        const nextIndex = Math.max(
          tlSnapshot?.nextIndex ?? 0,
          data.timelapse?.nextIndex ?? 0,
          maxSavedNextIndex
        );
        manifestTimelapse = {
          ...(recordingId ? { recordingId } : {}),
          ...(data.timelapse?.fps !== undefined ? { fps: data.timelapse.fps } : {}),
          ...(data.timelapse?.resolution !== undefined
            ? { resolution: data.timelapse.resolution }
            : {}),
          ...(data.timelapse?.aspectRatio !== undefined
            ? { aspectRatio: data.timelapse.aspectRatio }
            : {}),
          ...(data.timelapse?.quality !== undefined ? { quality: data.timelapse.quality } : {}),
          ...(tlSnapshot?.captureArea ?? data.timelapse?.captureArea
            ? { captureArea: tlSnapshot?.captureArea ?? data.timelapse?.captureArea }
            : {}),
          ...(tlSnapshot?.captureResolution ?? data.timelapse?.captureResolution
            ? {
                captureResolution:
                  tlSnapshot?.captureResolution ?? data.timelapse?.captureResolution,
              }
            : {}),
          enabled,
          frameCount: savedTimelapseFrames.length,
          nextIndex,
          ...(savedTimelapseFrames.length > 0
            ? { storageMode: 'embedded', frames: savedTimelapseFrames }
            : {}),
        };
      } else {
        manifestTimelapse = null;
      }
    } else if (tlSnapshot) {
      const enabled = Boolean(tlSnapshot.enabled);
      const frameCount = tlSnapshot.frames.length;
      const recordingId = tlSnapshot.recordingId ?? data.timelapse?.recordingId;
      if (enabled || frameCount > 0) {
        manifestTimelapse = {
          ...(recordingId ? { recordingId, storageMode: 'external' as const } : {}),
          enabled,
          frameCount,
          nextIndex: Math.max(tlSnapshot.nextIndex, data.timelapse?.nextIndex ?? 0),
          ...(tlSnapshot.captureArea ?? data.timelapse?.captureArea
            ? { captureArea: tlSnapshot.captureArea ?? data.timelapse?.captureArea }
            : {}),
          ...(tlSnapshot.captureResolution ?? data.timelapse?.captureResolution
            ? {
                captureResolution:
                  tlSnapshot.captureResolution ?? data.timelapse?.captureResolution,
              }
            : {}),
          ...(data.timelapse?.fps !== undefined ? { fps: data.timelapse.fps } : {}),
          ...(data.timelapse?.resolution !== undefined
            ? { resolution: data.timelapse.resolution }
            : {}),
          ...(data.timelapse?.aspectRatio !== undefined
            ? { aspectRatio: data.timelapse.aspectRatio }
            : {}),
          ...(data.timelapse?.quality !== undefined ? { quality: data.timelapse.quality } : {}),
        };
      } else {
        manifestTimelapse = null;
      }
    } else if (data.timelapse) {
      // Strip any embedded frame descriptors when writing lightweight external reference metadata
      const { frames: _stripFrames, ...lightweightMeta } = data.timelapse;
      manifestTimelapse = lightweightMeta;
    } else {
      manifestTimelapse = null;
    }

    const manifest: InkProjectManifest = {
      format: 'ink-v2',
      app: 'Ink Studio',
      version: '2.0',
      tileSize: TILE_SIZE,
      name: sanitizeDocumentStem(data.name, 'Untitled'),
      dimensions: {
        width: data.dimensions.width,
        height: data.dimensions.height,
        dpi: data.dimensions.dpi ?? 300,
      },
      colorMode: data.colorMode,
      layers: serializableLayers,
      layerFormats,
      layerTileKeys,
      masksMeta,
      perspectiveRuler: data.perspectiveRuler ?? null,
      animationTimeline: data.animationTimeline ?? null,
      timelapse: manifestTimelapse,
      workTimeMs: sanitizeWorkTimeMs(data.workTimeMs),
      preview: preview
        ? { path: 'preview.png', width: preview.width, height: preview.height }
        : null,
      savedAt: Date.now(),
    };

    const encoder = new TextEncoder();
    const manifestBytes = encoder.encode(JSON.stringify(manifest));
    const manifestEntry = new ZipDeflate('manifest.json', { level: 6 });
    zip.add(manifestEntry);
    manifestEntry.push(manifestBytes, true);
    if (zipError) throw zipError;

    onProgress?.({
      phase: 'finalizing',
      current: 1,
      total: 1,
      percent: 96,
      message: t('Finalizing .ink archive...'),
    });

    zip.end();
    if (zipError) throw zipError;

    const bytes = concatUint8Arrays(chunks);
    const previewBytes = preview ? preview.bytes : null;
    const previewDataUrl = toPngDataUrl(previewBytes);

    onProgress?.({
      phase: 'done',
      current: 1,
      total: 1,
      percent: 100,
      message: t('Saved successfully'),
    });

    return { bytes, previewBytes, previewDataUrl, manifest };
  } finally {
    if (fallbackTempGrid) {
      fallbackTempGrid.clearAll();
    }
  }
}
