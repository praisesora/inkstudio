import { unzipSync } from 'fflate';
import {
  CanvasColorMode,
  InkTimelapseFrameData,
  InkTimelapseFrameMetadata,
  InkTimelapseMetadata,
  LayerItem,
  hasTileBackedLayer,
} from '../../types/editor';
import { SparseTileGrid, TileBuffer, TileFormat } from '../tileEngine';
import { extractWorkTimeMsFromManifest } from '../artworkTimeTracker';
import {
  CHUNK_YIELD_INTERVAL,
  MAX_DOCUMENT_DIM,
  MAX_MANIFEST_BYTES,
  MAX_TILE_ENTRIES,
  MAX_TIMELAPSE_FRAMES,
  MAX_TIMELAPSE_FRAME_BYTES,
  ParsedInkProject,
  SaveProgress,
  isInkProjectBytes,
  isSafeZipPath,
  sanitizeJsonLayer,
  toPngDataUrl,
  yieldToMainThread,
} from './types';
import { inferLayerTileFormat } from './exportGridPrep';
import {
  createMaskCanvasFromAlpha,
  decodeMaskBinary,
  decodeNativeTileRecord,
} from './inkCodec';
import { t } from '../../i18n';

/**
 * Extracts `preview.png` from raw ZIP container bytes without inflating tile entries.
 */
export function extractZipPreview(zipBytes: Uint8Array): Uint8Array | null {
  if (!isInkProjectBytes(zipBytes)) return null;
  try {
    const extracted = unzipSync(zipBytes, {
      filter: (file) => file.name === 'preview.png',
    });
    const png = extracted['preview.png'];
    return png && png.byteLength > 0 ? png : null;
  } catch {
    return null;
  }
}

/**
 * Fast preview-only extraction from a `.ink` archive for Recent Documents.
 */
export function extractInkPreview(input: ArrayBuffer | Uint8Array): Uint8Array | null {
  const raw = input instanceof Uint8Array ? input : new Uint8Array(input);
  return extractZipPreview(raw);
}

/**
 * Unpacks and validates a binary v2 ZIP container (used by `.ink` and the read-only `.sora` migrator).
 */
export async function parseInkZipBytes(
  zipBytes: Uint8Array,
  options?: { onProgress?: (progress: SaveProgress) => void; containerLabel?: string }
): Promise<ParsedInkProject> {
  const onProgress = options?.onProgress;
  const label = options?.containerLabel ?? '.ink';

  onProgress?.({
    phase: 'preparing',
    current: 0,
    total: 1,
    percent: 5,
    message: t('Unpacking {label} container...', { label }),
  });

  const files = unzipSync(zipBytes);

  const fileNames = Object.keys(files);
  for (const name of fileNames) {
    if (!isSafeZipPath(name)) {
      throw new Error(t('Unsafe archive path in {label} file: "{name}"', { label, name }));
    }
  }

  const manifestRaw = files['manifest.json'];
  if (!manifestRaw || manifestRaw.byteLength === 0) {
    throw new Error(t('Invalid {label} project: missing manifest.json', { label }));
  }
  if (manifestRaw.byteLength > MAX_MANIFEST_BYTES) {
    throw new Error(t('Invalid {label} project: manifest.json exceeds size limit', { label }));
  }

  const manifestText = new TextDecoder('utf-8').decode(manifestRaw);
  const parsedManifest = JSON.parse(manifestText);
  if (
    !parsedManifest ||
    typeof parsedManifest !== 'object' ||
    !Array.isArray(parsedManifest.layers)
  ) {
    throw new Error(t('Invalid {label} manifest: missing layers array', { label }));
  }

  const width = Math.floor(Number(parsedManifest.dimensions?.width) || 0);
  const height = Math.floor(Number(parsedManifest.dimensions?.height) || 0);
  if (width <= 0 || height <= 0 || width > MAX_DOCUMENT_DIM || height > MAX_DOCUMENT_DIM) {
    throw new Error(t('Invalid {label} dimensions: {width}x{height}', { label, width, height }));
  }
  const dpi = Number(parsedManifest.dimensions?.dpi) || 300;
  const colorMode: CanvasColorMode = parsedManifest.colorMode || 'color';
  const layers: LayerItem[] = parsedManifest.layers.map((l: any) => sanitizeJsonLayer(l));

  const keyToLayerId = new Map<string, string>();
  if (parsedManifest.layerTileKeys && typeof parsedManifest.layerTileKeys === 'object') {
    for (const [layerId, safeKey] of Object.entries(parsedManifest.layerTileKeys)) {
      if (typeof safeKey === 'string' && safeKey.length > 0) {
        keyToLayerId.set(safeKey, layerId);
      }
    }
  }
  for (const layer of layers) {
    if (!keyToLayerId.has(layer.id)) {
      keyToLayerId.set(layer.id, layer.id);
    }
  }

  const layerFormats = new Map<string, TileFormat>();
  if (parsedManifest.layerFormats && typeof parsedManifest.layerFormats === 'object') {
    for (const [layerId, fmt] of Object.entries(parsedManifest.layerFormats)) {
      if (fmt === 'monochrome-1bit' || fmt === 'grayscale-8bit' || fmt === 'color-32bit') {
        layerFormats.set(layerId, fmt);
      }
    }
  }

  const tileRegex = /^tiles\/([^/]+)\/(-?\d+)_(-?\d+)\.bin$/;
  const maskRegex = /^masks\/([^/]+)\.bin$/;

  const tileEntries: Array<{ path: string; layerId: string; tx: number; ty: number }> = [];
  const maskEntries: Array<{ path: string; layerId: string }> = [];

  for (const path of fileNames) {
    const tileMatch = tileRegex.exec(path);
    if (tileMatch) {
      const safeKey = tileMatch[1];
      const layerId = keyToLayerId.get(safeKey);
      if (!layerId) continue;
      const tx = parseInt(tileMatch[2], 10);
      const ty = parseInt(tileMatch[3], 10);
      if (!Number.isSafeInteger(tx) || !Number.isSafeInteger(ty)) {
        throw new Error(t('Invalid tile coordinates in {label} archive: {path}', { label, path }));
      }
      tileEntries.push({ path, layerId, tx, ty });
      continue;
    }

    const maskMatch = maskRegex.exec(path);
    if (maskMatch) {
      const safeKey = maskMatch[1];
      const layerId = keyToLayerId.get(safeKey);
      if (layerId) {
        maskEntries.push({ path, layerId });
      }
    }
  }

  if (tileEntries.length > MAX_TILE_ENTRIES) {
    throw new Error(
      t('Invalid {label} project: tile count {count} exceeds limit', {
        label,
        count: tileEntries.length,
      })
    );
  }

  const restoredTiles: TileBuffer[] = [];
  for (let i = 0; i < tileEntries.length; i++) {
    const entry = tileEntries[i];
    const payload = files[entry.path];
    const tile = decodeNativeTileRecord(entry.layerId, entry.tx, entry.ty, payload);
    restoredTiles.push(tile);
    if (!layerFormats.has(entry.layerId)) {
      layerFormats.set(entry.layerId, tile.format);
    }

    const done = i + 1;
    if (done % (CHUNK_YIELD_INTERVAL * 2) === 0 && done < tileEntries.length) {
      onProgress?.({
        phase: 'tiles',
        current: done,
        total: tileEntries.length,
        percent: 15 + Math.round((done / tileEntries.length) * 70),
        message: t('Loading tiles ({done}/{total})...', { done, total: tileEntries.length }),
      });
      await yieldToMainThread();
    }
  }

  const tileGrid = new SparseTileGrid();
  tileGrid.restoreFromSnapshot(restoredTiles, layerFormats);
  for (const layer of layers) {
    if (hasTileBackedLayer(layer)) {
      const fmt = layerFormats.get(layer.id) ?? inferLayerTileFormat(layer);
      tileGrid.setLayerFormat(layer.id, fmt);
      tileGrid.markLayerIngested(layer.id);
    }
  }

  const masksBinary = new Map<string, { width: number; height: number; data: Uint8Array }>();
  const layerById = new Map<string, LayerItem>();
  for (const l of layers) layerById.set(l.id, l);

  for (const mEntry of maskEntries) {
    const decoded = decodeMaskBinary(files[mEntry.path]);
    masksBinary.set(mEntry.layerId, decoded);
    const layer = layerById.get(mEntry.layerId);
    if (layer) {
      const maskCanvas = createMaskCanvasFromAlpha(decoded.width, decoded.height, decoded.data);
      if (maskCanvas) {
        layer.maskCanvas = maskCanvas;
        layer.maskVersion = (layer.maskVersion || 0) + 1;
      }
    }
  }

  const previewPath =
    typeof parsedManifest.preview?.path === 'string' && isSafeZipPath(parsedManifest.preview.path)
      ? parsedManifest.preview.path
      : 'preview.png';
  const previewRaw = files[previewPath];
  const previewBytes = previewRaw && previewRaw.byteLength > 0 ? new Uint8Array(previewRaw) : null;
  const previewDataUrl = toPngDataUrl(previewBytes);

  // Extract embedded time-lapse keyframes (if present in archive)
  const rawTimelapse =
    parsedManifest.timelapse && typeof parsedManifest.timelapse === 'object'
      ? (parsedManifest.timelapse as Record<string, any>)
      : null;

  const timelapseFrames: InkTimelapseFrameData[] = [];
  const sanitizedFrameMetas: InkTimelapseFrameMetadata[] = [];
  const fallbackScale = Math.min(1, 1080 / Math.max(1, Math.max(width, height)));
  const fallbackFrameW = Math.max(2, Math.round((width * fallbackScale) / 2) * 2);
  const fallbackFrameH = Math.max(2, Math.round((height * fallbackScale) / 2) * 2);

  if (rawTimelapse && Array.isArray(rawTimelapse.frames)) {
    if (rawTimelapse.frames.length > MAX_TIMELAPSE_FRAMES) {
      throw new Error(
        t('Invalid {label} project: time-lapse frame count {count} exceeds limit', {
          label,
          count: rawTimelapse.frames.length,
        })
      );
    }
    const totalFrames = rawTimelapse.frames.length;
    for (let i = 0; i < totalFrames; i++) {
      const rawFrame = rawTimelapse.frames[i];
      if (!rawFrame || typeof rawFrame !== 'object') continue;
      const framePath = rawFrame.path;
      if (
        typeof framePath !== 'string' ||
        !isSafeZipPath(framePath) ||
        !framePath.startsWith('timelapse/')
      ) {
        throw new Error(
          t('Unsafe time-lapse frame path in {label} archive: "{path}"', {
            label,
            path: String(framePath),
          })
        );
      }
      const rawPayload = files[framePath];
      if (!rawPayload || rawPayload.byteLength === 0) continue;
      if (rawPayload.byteLength > MAX_TIMELAPSE_FRAME_BYTES) {
        throw new Error(
          t('Invalid {label} project: time-lapse frame "{path}" exceeds 8 MB size limit', {
            label,
            path: framePath,
          })
        );
      }

      const lowerPath = framePath.toLowerCase();
      const mimeType: 'image/webp' | 'image/jpeg' =
        rawFrame.mimeType === 'image/jpeg' ||
        lowerPath.endsWith('.jpg') ||
        lowerPath.endsWith('.jpeg')
          ? 'image/jpeg'
          : 'image/webp';
      const idx =
        typeof rawFrame.index === 'number' &&
        Number.isSafeInteger(rawFrame.index) &&
        rawFrame.index >= 0
          ? rawFrame.index
          : i;
      const timestamp =
        typeof rawFrame.timestamp === 'number' && Number.isFinite(rawFrame.timestamp)
          ? rawFrame.timestamp
          : 0;
      const fw = Math.max(
        2,
        Math.min(MAX_DOCUMENT_DIM, Math.round(Number(rawFrame.width)) || fallbackFrameW)
      );
      const fh = Math.max(
        2,
        Math.min(MAX_DOCUMENT_DIM, Math.round(Number(rawFrame.height)) || fallbackFrameH)
      );
      // Copy into a standalone Uint8Array so individual frames do not pin the whole archive buffer
      const copiedBytes = new Uint8Array(rawPayload);

      timelapseFrames.push({
        index: idx,
        timestamp,
        width: fw,
        height: fh,
        mimeType,
        bytes: copiedBytes,
      });
      sanitizedFrameMetas.push({
        index: idx,
        path: framePath,
        timestamp,
        width: fw,
        height: fh,
        mimeType,
        bytes: copiedBytes.byteLength,
      });

      const done = i + 1;
      if (done % (CHUNK_YIELD_INTERVAL * 4) === 0 && done < totalFrames) {
        onProgress?.({
          phase: 'timelapse',
          current: done,
          total: totalFrames,
          percent: 85 + Math.round((done / totalFrames) * 14),
          message: t('Loading time-lapse frames ({done}/{total})...', { done, total: totalFrames }),
        });
        await yieldToMainThread();
      }
    }
  } else {
    // Fallback recovery: detect timelapse/frame_XXXXXX.{webp|jpg} files even if manifest omitted frames[]
    const tlFrameRegex = /^timelapse\/frame_(\d+)(?:_\d+)?\.(webp|jpe?g)$/i;
    const orphanFrames: Array<{ index: number; path: string; ext: string }> = [];
    for (const path of fileNames) {
      const m = tlFrameRegex.exec(path);
      if (!m) continue;
      const idx = parseInt(m[1], 10);
      if (!Number.isSafeInteger(idx) || idx < 0) continue;
      orphanFrames.push({ index: idx, path, ext: m[2].toLowerCase() });
    }
    if (orphanFrames.length > MAX_TIMELAPSE_FRAMES) {
      throw new Error(
        t('Invalid {label} project: time-lapse frame count {count} exceeds limit', {
          label,
          count: orphanFrames.length,
        })
      );
    }
    orphanFrames.sort((a, b) => a.index - b.index || a.path.localeCompare(b.path));
    for (const item of orphanFrames) {
      const rawPayload = files[item.path];
      if (!rawPayload || rawPayload.byteLength === 0) continue;
      if (rawPayload.byteLength > MAX_TIMELAPSE_FRAME_BYTES) {
        throw new Error(
          t('Invalid {label} project: time-lapse frame "{path}" exceeds 8 MB size limit', {
            label,
            path: item.path,
          })
        );
      }
      const mimeType: 'image/webp' | 'image/jpeg' =
        item.ext === 'webp' ? 'image/webp' : 'image/jpeg';
      const copiedBytes = new Uint8Array(rawPayload);
      timelapseFrames.push({
        index: item.index,
        timestamp: 0,
        width: fallbackFrameW,
        height: fallbackFrameH,
        mimeType,
        bytes: copiedBytes,
      });
      sanitizedFrameMetas.push({
        index: item.index,
        path: item.path,
        timestamp: 0,
        width: fallbackFrameW,
        height: fallbackFrameH,
        mimeType,
        bytes: copiedBytes.byteLength,
      });
    }
  }

  if (timelapseFrames.length > 1) {
    const paired = timelapseFrames.map((f, i) => ({ frame: f, meta: sanitizedFrameMetas[i] }));
    paired.sort((a, b) => a.frame.index - b.frame.index);
    timelapseFrames.length = 0;
    sanitizedFrameMetas.length = 0;
    for (const p of paired) {
      timelapseFrames.push(p.frame);
      sanitizedFrameMetas.push(p.meta);
    }
  }

  let parsedTimelapse: InkTimelapseMetadata | null = null;
  if (rawTimelapse) {
    const hasEmbeddedFrames = sanitizedFrameMetas.length > 0;
    const rawRecordingId =
      typeof rawTimelapse.recordingId === 'string' &&
      rawTimelapse.recordingId.trim().length > 0 &&
      rawTimelapse.recordingId.length <= 128
        ? rawTimelapse.recordingId.trim()
        : undefined;
    const rawStorageMode =
      rawTimelapse.storageMode === 'external' || rawTimelapse.storageMode === 'embedded'
        ? rawTimelapse.storageMode
        : undefined;
    const rawCaptureArea =
      rawTimelapse.captureArea === 'artwork' ||
      rawTimelapse.captureArea === 'canvas-view' ||
      rawTimelapse.captureArea === 'app-window'
        ? rawTimelapse.captureArea
        : undefined;
    const rawCaptureResolution =
      rawTimelapse.captureResolution === '720p' ||
      rawTimelapse.captureResolution === '1080p' ||
      rawTimelapse.captureResolution === '2k' ||
      rawTimelapse.captureResolution === '4k'
        ? rawTimelapse.captureResolution
        : undefined;
    const rawResolution =
      rawTimelapse.resolution === '720p' ||
      rawTimelapse.resolution === '1080p' ||
      rawTimelapse.resolution === '2k' ||
      rawTimelapse.resolution === '4k'
        ? rawTimelapse.resolution
        : undefined;
    const rawAspectRatio =
      rawTimelapse.aspectRatio === 'original' ||
      rawTimelapse.aspectRatio === '16:9' ||
      rawTimelapse.aspectRatio === '9:16' ||
      rawTimelapse.aspectRatio === '1:1' ||
      rawTimelapse.aspectRatio === '4:5'
        ? rawTimelapse.aspectRatio
        : undefined;
    const rawQuality =
      rawTimelapse.quality === 'standard' ||
      rawTimelapse.quality === 'high' ||
      rawTimelapse.quality === 'ultra' ||
      rawTimelapse.quality === 'lossless'
        ? rawTimelapse.quality
        : undefined;

    const baseMeta: InkTimelapseMetadata = {
      ...(rawRecordingId ? { recordingId: rawRecordingId } : {}),
      ...(rawStorageMode ? { storageMode: rawStorageMode } : {}),
      enabled: Boolean(rawTimelapse.enabled),
      frameCount: hasEmbeddedFrames
        ? sanitizedFrameMetas.length
        : Math.max(0, Math.floor(Number(rawTimelapse.frameCount) || 0)),
      ...(rawCaptureArea ? { captureArea: rawCaptureArea } : {}),
      ...(rawCaptureResolution ? { captureResolution: rawCaptureResolution } : {}),
      ...(typeof rawTimelapse.fps === 'number' && Number.isFinite(rawTimelapse.fps)
        ? { fps: rawTimelapse.fps }
        : {}),
      ...(rawResolution ? { resolution: rawResolution } : {}),
      ...(rawAspectRatio ? { aspectRatio: rawAspectRatio } : {}),
      ...(rawQuality ? { quality: rawQuality } : {}),
      ...(typeof rawTimelapse.nextIndex === 'number' &&
      Number.isSafeInteger(rawTimelapse.nextIndex) &&
      rawTimelapse.nextIndex >= 0
        ? {
            nextIndex: Math.max(
              rawTimelapse.nextIndex,
              sanitizedFrameMetas.reduce((m, f) => Math.max(m, f.index + 1), 0)
            ),
          }
        : hasEmbeddedFrames
          ? { nextIndex: sanitizedFrameMetas.reduce((m, f) => Math.max(m, f.index + 1), 0) }
          : {}),
      ...(hasEmbeddedFrames ? { frames: sanitizedFrameMetas } : {}),
    };
    parsedTimelapse = baseMeta;
  } else if (sanitizedFrameMetas.length > 0) {
    parsedTimelapse = {
      enabled: false,
      frameCount: sanitizedFrameMetas.length,
      nextIndex: sanitizedFrameMetas.reduce((m, f) => Math.max(m, f.index + 1), 0),
      frames: sanitizedFrameMetas,
    };
  }

  onProgress?.({
    phase: 'done',
    current: 1,
    total: 1,
    percent: 100,
    message: t('Project loaded'),
  });

  return {
    format: 'ink-v2',
    app: typeof parsedManifest.app === 'string' ? parsedManifest.app : 'Ink Studio',
    version: typeof parsedManifest.version === 'string' ? parsedManifest.version : '2.0',
    name: typeof parsedManifest.name === 'string' ? parsedManifest.name : 'Untitled',
    dimensions: { width, height, dpi },
    colorMode,
    layers,
    tileGrid,
    masksBinary,
    perspectiveRuler: parsedManifest.perspectiveRuler ?? null,
    animationTimeline: parsedManifest.animationTimeline ?? null,
    timelapse: parsedTimelapse,
    ...(timelapseFrames.length > 0 ? { timelapseFrames } : {}),
    workTimeMs: extractWorkTimeMsFromManifest(parsedManifest),
    previewBytes,
    previewDataUrl,
  };
}

/**
 * Parses a native binary `.ink` project archive.
 */
export async function parseInkProject(
  input: ArrayBuffer | Uint8Array,
  options?: { onProgress?: (progress: SaveProgress) => void }
): Promise<ParsedInkProject> {
  const rawBytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  if (!isInkProjectBytes(rawBytes)) {
    throw new Error(t('Invalid .ink project: expected binary ZIP container'));
  }
  return parseInkZipBytes(rawBytes, { ...options, containerLabel: '.ink' });
}
