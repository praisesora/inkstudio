import { buildLayerTree } from '../compositor';
import { recoveryService } from '../../services/recoveryService';
import { releaseTemporaryCanvas } from '../tileEngine';
import { documentStore } from '../documentStore';
import { buildInkStudioXmpMetadata, sanitizeWorkTimeMs } from '../artworkTimeTracker';
import {
  ExportImageOptions,
  ExportImageResult,
  INK_DEFAULT_TILE_EXPORT_SIZE,
  PRIMARY_PROJECT_EXTENSION,
  SaveDocumentData,
  SavedFileInfo,
  canvasToBlob,
} from './types';
import { hydratePagedTilesForLayers } from './exportGridPrep';
import { buildPsdLayerTree } from './psdExport';
import { compositeCanvasAsync } from './gpuComposite';
import { serializeInkProject } from './inkSerialize';
import {
  getRememberedSaveDir,
  rememberSaveDir,
} from '../fileSaveDialog';
import {
  buildCleanFileName,
  getParentDirectory,
  normalizeExtension,
  normalizeSavedFileName,
  sanitizeDocumentStem,
} from './fileNameUtils';
import { t } from '../../i18n';

interface NativePickSavePathResponse {
  canceled: boolean;
  fileName?: string | null;
  path?: string | null;
  directory?: string | null;
  extension?: string | null;
  filterIndex?: number;
}

interface SaveFilterSpec {
  name: string;
  extensions: string[];
}

function isTauriDesktopEnv(): boolean {
  return (
    typeof window !== 'undefined' &&
    Boolean((window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__)
  );
}

async function toRawBytes(serialized: {
  data: Blob | ArrayBuffer;
  rawBytes?: Uint8Array;
}): Promise<Uint8Array> {
  if (serialized.rawBytes) return serialized.rawBytes;
  if (serialized.data instanceof Blob) {
    return new Uint8Array(await serialized.data.arrayBuffer());
  }
  return new Uint8Array(serialized.data);
}

const PROJECT_SAVE_FILTERS: SaveFilterSpec[] = [
  { name: 'Ink Studio Project', extensions: ['ink'] },
  { name: 'Photoshop Document with Layers', extensions: ['psd'] },
  { name: 'PNG Image', extensions: ['png'] },
  { name: 'JPEG Image', extensions: ['jpg', 'jpeg'] },
  { name: 'WebP Image', extensions: ['webp'] },
];

const IMAGE_EXPORT_FILTERS: SaveFilterSpec[] = [
  { name: 'PNG Image', extensions: ['png'] },
  { name: 'JPEG Image', extensions: ['jpg', 'jpeg'] },
  { name: 'WebP Image', extensions: ['webp'] },
];

function findFilterIndexForExt(filters: SaveFilterSpec[], ext: string): number {
  const bare = ext.replace(/^\./, '').toLowerCase();
  const idx = filters.findIndex((f) => f.extensions.includes(bare));
  return idx >= 0 ? idx : 0;
}

/**
 * Pixel-accurate tiled GPU image exporter (PNG / JPEG / WebP) with automatic
 * CPU fallback when WebGL2 is unavailable.
 */
export async function exportImage(
  data: SaveDocumentData,
  options: ExportImageOptions = {}
): Promise<ExportImageResult> {
  const format = options.format ?? 'png';
  const isJpeg = format === 'jpg' || format === 'jpeg';
  const isWebp = format === 'webp';
  const mimeType = isJpeg ? 'image/jpeg' : isWebp ? 'image/webp' : 'image/png';
  const quality = isJpeg || isWebp ? (options.quality ?? 0.92) : undefined;
  const fillWhite = options.fillWhiteBackground ?? isJpeg;
  const tileGrid =
    data.tileGrid ??
    (data.tabId ? documentStore.getSession(data.tabId)?.tileGrid : documentStore.getActiveTileGrid());

  const onProgress = options.onProgress ?? data.onProgress;

  const { canvas, usedGpu } = await compositeCanvasAsync(
    data.dimensions,
    data.layers,
    data.layerCanvasesMap,
    data.getEffectiveOpacity,
    data.isLayerEffectivelyVisible,
    fillWhite,
    tileGrid,
    {
      tileSize: options.tileSize ?? INK_DEFAULT_TILE_EXPORT_SIZE,
      colorMode: data.colorMode,
      onProgress,
    }
  );

  try {
    onProgress?.({
      phase: 'encoding',
      current: 1,
      total: 1,
      percent: 92,
      message: t('Encoding {format}...', { format: format.toUpperCase() }),
    });
    const blob = await canvasToBlob(canvas, mimeType, quality);
    onProgress?.({
      phase: 'done',
      current: 1,
      total: 1,
      percent: 100,
      message: t('Export complete'),
    });
    return {
      blob,
      mimeType,
      width: data.dimensions.width,
      height: data.dimensions.height,
      usedGpu,
    };
  } finally {
    releaseTemporaryCanvas(canvas);
  }
}

/**
 * Serializes the document according to the requested file extension.
 */
export async function serializeDocument(
  data: SaveDocumentData,
  extension: string
): Promise<{
  data: Blob | ArrayBuffer;
  rawBytes?: Uint8Array;
  mimeType: string;
  previewDataUrl?: string;
}> {
  const ext = extension.toLowerCase();
  const tileGrid =
    data.tileGrid ??
    (data.tabId ? documentStore.getSession(data.tabId)?.tileGrid : documentStore.getActiveTileGrid());

  // 1. PSD/PSB format with full folder hierarchy, blend modes, clipping, alphaLock, and masks
  if (ext === '.psd' || ext === '.psb') {
    await hydratePagedTilesForLayers(tileGrid, data.layers, false);
    const tempCanvases: HTMLCanvasElement[] = [];
    try {
      const tree = buildLayerTree(data.layers);
      const children = buildPsdLayerTree(
        tree,
        data.dimensions,
        data.layerCanvasesMap,
        tileGrid,
        tempCanvases
      );

      const dpi = data.dimensions.dpi || 300;
      const workTimeMs = sanitizeWorkTimeMs(data.workTimeMs);
      const { writePsd } = await import('ag-psd');
      const psdBuffer = writePsd(
        {
          width: data.dimensions.width,
          height: data.dimensions.height,
          children,
          imageResources: {
            resolutionInfo: {
              horizontalResolution: dpi,
              horizontalResolutionUnit: 'PPI',
              widthUnit: 'Inches',
              verticalResolution: dpi,
              verticalResolutionUnit: 'PPI',
              heightUnit: 'Inches',
            },
            ...(workTimeMs > 0 ? { xmpMetadata: buildInkStudioXmpMetadata(workTimeMs) } : {}),
          },
        },
        {
          psb: ext === '.psb',
          noBackground: true,
        }
      );

      return {
        data: psdBuffer,
        rawBytes: new Uint8Array(psdBuffer),
        mimeType: 'image/vnd.adobe.photoshop',
      };
    } finally {
      for (const temp of tempCanvases) {
        releaseTemporaryCanvas(temp);
      }
    }
  }

  // 2. Native Ink Studio Project (.ink) — Binary v2 container (.sora is read-only)
  if (ext === '.sora') {
    throw new Error(t('Legacy .sora format is read-only. Save as .ink instead.'));
  }
  if (ext === PRIMARY_PROJECT_EXTENSION) {
    const result = await serializeInkProject(data, tileGrid);
    return {
      data: new Blob([result.bytes as BlobPart], { type: 'application/octet-stream' }),
      rawBytes: result.bytes,
      mimeType: 'application/octet-stream',
      previewDataUrl: result.previewDataUrl,
    };
  }

  // 3. JPEG format (tiled GPU compositor with white background)
  if (ext === '.jpg' || ext === '.jpeg') {
    const exported = await exportImage(
      { ...data, tileGrid },
      { format: 'jpg', quality: 0.92, fillWhiteBackground: true }
    );
    return { data: exported.blob, mimeType: exported.mimeType };
  }

  // 4. WebP format (tiled GPU compositor with transparency)
  if (ext === '.webp') {
    const exported = await exportImage(
      { ...data, tileGrid },
      { format: 'webp', quality: 0.92, fillWhiteBackground: false }
    );
    return { data: exported.blob, mimeType: exported.mimeType };
  }

  // 5. Default: PNG format (tiled GPU compositor with transparency)
  const exported = await exportImage(
    { ...data, tileGrid },
    { format: 'png', fillWhiteBackground: false }
  );
  return { data: exported.blob, mimeType: exported.mimeType };
}

/**
 * Triggers fallback download using standard anchor element.
 */
export function downloadFile(
  content: Blob | ArrayBuffer,
  fileName: string,
  mimeType: string
) {
  const blob = content instanceof Blob ? content : new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = fileName;
  document.body.appendChild(a);
  a.click();
  setTimeout(() => {
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
  }, 200);
}

function getSerializedByteSize(content: Blob | ArrayBuffer): number {
  return content instanceof Blob ? content.size : content.byteLength;
}

/**
 * Prompts user to select save location and format via native OS dialog (Tauri Desktop),
 * File System Access API (`showSaveFilePicker`), or anchor download fallback.
 *
 * Always picks the target path & format FIRST before serializing so Cancel does zero work
 * and the saved bytes always match the chosen format with a single clean extension.
 */
export async function promptSaveAs(
  data: SaveDocumentData,
  defaultExtension: string = PRIMARY_PROJECT_EXTENSION,
  fallbackToDownload: boolean = true,
  options?: { initialDir?: string }
): Promise<SavedFileInfo> {
  const resolvedDefaultExt = normalizeExtension(
    defaultExtension.toLowerCase() === '.sora' ? PRIMARY_PROJECT_EXTENSION : defaultExtension,
    PRIMARY_PROJECT_EXTENSION
  );
  const cleanStem = sanitizeDocumentStem(data.name, 'Untitled');
  const suggestedName = buildCleanFileName(cleanStem, resolvedDefaultExt, 'Untitled');

  // 1. Native OS Save As dialog in Tauri Desktop (pick path FIRST -> serialize ONCE -> atomic write)
  if (isTauriDesktopEnv()) {
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const initialDir = options?.initialDir || getRememberedSaveDir('project') || undefined;
      const defaultFilterIndex = findFilterIndexForExt(PROJECT_SAVE_FILTERS, resolvedDefaultExt);

      const picked = await invoke<NativePickSavePathResponse>('native_pick_save_path', {
        suggestedName: cleanStem,
        filters: PROJECT_SAVE_FILTERS.map((f) => ({ ...f, name: t(f.name) })),
        defaultFilterIndex,
        title: t('Save As'),
        initialDir: initialDir ?? null,
      });

      if (picked?.canceled) {
        throw new Error('Save canceled');
      }
      if (picked?.path) {
        const chosenPath = picked.path;
        const normalized = normalizeSavedFileName(
          picked.fileName || suggestedName,
          picked.extension || resolvedDefaultExt
        );
        const serialized = await serializeDocument(
          { ...data, name: normalized.stem },
          normalized.extension
        );
        const rawBytes = await toRawBytes(serialized);
        await invoke<number>('write_allowed_file_binary', rawBytes, {
          headers: {
            'x-path': encodeURIComponent(chosenPath),
          },
        });

        const dir = picked.directory || getParentDirectory(chosenPath);
        if (dir) {
          rememberSaveDir('project', dir);
        }
        if (data.tabId) {
          recoveryService.markCleanSaved(data.tabId).catch(console.warn);
        }

        return {
          name: normalized.fileName,
          path: chosenPath,
          extension: normalized.extension,
          size: rawBytes.byteLength,
          previewDataUrl: serialized.previewDataUrl,
        };
      }
    } catch (err: unknown) {
      if (err instanceof Error && err.message === 'Save canceled') {
        throw err;
      }
      console.warn('Native pick-and-save dialog failed, falling back:', err);
    }
  }

  const allPickerTypes = [
    {
      ext: '.ink',
      description: t('Ink Studio Project (*.ink)'),
      accept: { 'application/octet-stream': ['.ink'] },
    },
    {
      ext: '.psd',
      description: t('Photoshop Document with Layers (*.psd)'),
      accept: { 'image/vnd.adobe.photoshop': ['.psd'] },
    },
    {
      ext: '.png',
      description: t('PNG Image (*.png)'),
      accept: { 'image/png': ['.png'] },
    },
    {
      ext: '.jpg',
      description: t('JPEG Image (*.jpg, *.jpeg)'),
      accept: { 'image/jpeg': ['.jpg', '.jpeg'] },
    },
    {
      ext: '.webp',
      description: t('WebP Image (*.webp)'),
      accept: { 'image/webp': ['.webp'] },
    },
  ];
  // Put the active format first so Chromium's save picker defaults to it cleanly
  const preferredKey = resolvedDefaultExt === '.jpeg' ? '.jpg' : resolvedDefaultExt;
  const types = [
    ...allPickerTypes.filter((t) => t.ext === preferredKey),
    ...allPickerTypes.filter((t) => t.ext !== preferredKey),
  ].map(({ description, accept }) => ({ description, accept }));

  // 2. Browser File System Access API (`showSaveFilePicker`)
  if (typeof window !== 'undefined' && 'showSaveFilePicker' in window) {
    try {
      const handle = await (window as any).showSaveFilePicker({
        suggestedName,
        id: 'inkstudio-project',
        types,
      });

      const normalized = normalizeSavedFileName(
        handle.name || suggestedName,
        resolvedDefaultExt
      );

      const serialized = await serializeDocument(
        { ...data, name: normalized.stem },
        normalized.extension
      );
      const writable = await handle.createWritable();
      await writable.write(serialized.data);
      await writable.close();

      if (data.tabId) {
        recoveryService.markCleanSaved(data.tabId).catch(console.warn);
      }

      return {
        handle,
        name: handle.name || normalized.fileName,
        extension: normalized.extension,
        size: getSerializedByteSize(serialized.data),
        previewDataUrl: serialized.previewDataUrl,
      };
    } catch (err: any) {
      if (err.name === 'AbortError') {
        throw new Error('Save canceled');
      }
      console.warn('showSaveFilePicker failed or unsupported, using download fallback:', err);
    }
  }

  // 3. Anchor download fallback
  if (fallbackToDownload) {
    const serialized = await serializeDocument(
      { ...data, name: cleanStem },
      resolvedDefaultExt
    );
    downloadFile(serialized.data, suggestedName, serialized.mimeType);

    if (data.tabId) {
      recoveryService.markCleanSaved(data.tabId).catch(console.warn);
    }

    return {
      name: suggestedName,
      extension: resolvedDefaultExt,
      size: getSerializedByteSize(serialized.data),
      previewDataUrl: serialized.previewDataUrl,
    };
  }

  throw new Error(t('Save dialog was not available'));
}

/**
 * Writes directly to an already selected FileSystemFileHandle or authorized Tauri disk path without prompting.
 */
export async function saveToExistingHandle(
  data: SaveDocumentData,
  fileInfo: SavedFileInfo
): Promise<{ size: number; previewDataUrl?: string }> {
  const hasWebHandle = Boolean(
    fileInfo.handle && typeof fileInfo.handle.createWritable === 'function'
  );
  const hasNativePath = Boolean(
    isTauriDesktopEnv() && fileInfo.path && fileInfo.path.trim().length > 0
  );

  if (!hasWebHandle && !hasNativePath) {
    throw new Error(t('No valid file handle or disk path to save to'));
  }

  const cleanStem = sanitizeDocumentStem(fileInfo.name || data.name, 'Untitled');
  const targetExt = normalizeExtension(fileInfo.extension, PRIMARY_PROJECT_EXTENSION);

  // Prefer native atomic Tauri disk write when running on desktop with a real file path
  if (hasNativePath) {
    const serialized = await serializeDocument({ ...data, name: cleanStem }, targetExt);
    const { invoke } = await import('@tauri-apps/api/core');
    const bytes = await toRawBytes(serialized);
    await invoke<number>('write_allowed_file_binary', bytes, {
      headers: {
        'x-path': encodeURIComponent(fileInfo.path!),
      },
    });

    if (data.tabId) {
      recoveryService.markCleanSaved(data.tabId).catch(console.warn);
    }

    return {
      size: bytes.byteLength,
      previewDataUrl: serialized.previewDataUrl,
    };
  }

  // Web File System Access API: verify/request readwrite permission before serializing
  if (typeof fileInfo.handle.queryPermission === 'function') {
    let perm = await fileInfo.handle.queryPermission({ mode: 'readwrite' });
    if (perm !== 'granted' && typeof fileInfo.handle.requestPermission === 'function') {
      perm = await fileInfo.handle.requestPermission({ mode: 'readwrite' });
    }
    if (perm !== 'granted') {
      throw new Error(t('Write permission denied for file handle'));
    }
  }

  const serialized = await serializeDocument({ ...data, name: cleanStem }, targetExt);
  const writable = await fileInfo.handle.createWritable();
  await writable.write(serialized.data);
  await writable.close();

  if (data.tabId) {
    recoveryService.markCleanSaved(data.tabId).catch(console.warn);
  }

  return {
    size: getSerializedByteSize(serialized.data),
    previewDataUrl: serialized.previewDataUrl,
  };
}

/**
 * Prompts user to choose a save path specifically for an exported flattened image (PNG / JPG / WebP).
 */
export async function promptExportPngImage(
  data: SaveDocumentData,
  defaultName?: string,
  options?: { initialDir?: string }
): Promise<string> {
  const cleanStem = sanitizeDocumentStem(defaultName || data.name, 'artwork');
  const suggestedName = buildCleanFileName(cleanStem, '.png', 'artwork');

  // 1. Native OS Save As dialog in Tauri Desktop (pick path & format FIRST -> serialize ONCE -> atomic write)
  if (isTauriDesktopEnv()) {
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const initialDir = options?.initialDir || getRememberedSaveDir('project') || undefined;
      const picked = await invoke<NativePickSavePathResponse>('native_pick_save_path', {
        suggestedName: cleanStem,
        filters: IMAGE_EXPORT_FILTERS.map((f) => ({ ...f, name: t(f.name) })),
        defaultFilterIndex: 0,
        title: t('Export Image As'),
        initialDir: initialDir ?? null,
      });
      if (picked?.canceled) {
        throw new Error('Export canceled');
      }
      if (picked?.path) {
        const chosenPath = picked.path;
        const normalized = normalizeSavedFileName(
          picked.fileName || suggestedName,
          picked.extension || '.png'
        );
        const exportExt =
          normalized.extension === '.jpg' ||
          normalized.extension === '.jpeg' ||
          normalized.extension === '.webp'
            ? normalized.extension
            : '.png';
        const serialized = await serializeDocument({ ...data, name: normalized.stem }, exportExt);
        const rawBytes = await toRawBytes(serialized);
        await invoke<number>('write_allowed_file_binary', rawBytes, {
          headers: {
            'x-path': encodeURIComponent(chosenPath),
          },
        });
        const dir = picked.directory || getParentDirectory(chosenPath);
        if (dir) {
          rememberSaveDir('project', dir);
        }
        return normalized.fileName;
      }
    } catch (err: unknown) {
      if (err instanceof Error && err.message === 'Export canceled') {
        throw err;
      }
      console.warn('Native export dialog unavailable, falling back:', err);
    }
  }

  const types = [
    {
      description: t('PNG Image (*.png)'),
      accept: { 'image/png': ['.png'] },
    },
    {
      description: t('JPEG Image (*.jpg, *.jpeg)'),
      accept: { 'image/jpeg': ['.jpg', '.jpeg'] },
    },
    {
      description: t('WebP Image (*.webp)'),
      accept: { 'image/webp': ['.webp'] },
    },
  ];

  // 2. Browser File System Access API
  if (typeof window !== 'undefined' && 'showSaveFilePicker' in window) {
    try {
      const handle = await (window as any).showSaveFilePicker({
        suggestedName,
        id: 'inkstudio-export-image',
        types,
      });

      const normalized = normalizeSavedFileName(handle.name || suggestedName, '.png');
      const exportExt =
        normalized.extension === '.jpg' ||
        normalized.extension === '.jpeg' ||
        normalized.extension === '.webp'
          ? normalized.extension
          : '.png';
      const serialized = await serializeDocument({ ...data, name: normalized.stem }, exportExt);
      const writable = await handle.createWritable();
      await writable.write(serialized.data);
      await writable.close();

      return handle.name || normalized.fileName;
    } catch (err: any) {
      if (err.name === 'AbortError') {
        throw new Error('Export canceled');
      }
      console.warn('showSaveFilePicker failed for export, falling back to download:', err);
    }
  }

  // 3. Anchor download fallback
  const serialized = await serializeDocument({ ...data, name: cleanStem }, '.png');
  downloadFile(serialized.data, suggestedName, 'image/png');
  return suggestedName;
}
