import { DocumentTab } from '../types/editor';
import {
  extractFilenameFromPath,
  getExtensionLower,
  getMimeTypeForFilename,
  readTauriFileBytes,
} from './fileDropImport';

export const OPEN_FILES_EVENT = 'inkstudio://open-files';

/**
 * Document & raster formats handled natively in Rust via `openNativeDocumentFromPath`
 * (`.ink`, `.clip`/`.csp`/`.lip`, `.psd`/`.psb`, and Windows WIC/pure-Rust raster codecs)
 * so opening from a real disk path requires zero JS byte reads or IPC payload copies.
 */
export const NATIVE_ZERO_COPY_OPEN_EXTENSIONS = new Set<string>([
  '.ink',
  '.clip',
  '.csp',
  '.lip',
  '.psd',
  '.psb',
  '.png',
  '.jpg',
  '.jpeg',
  '.webp',
  '.bmp',
  '.gif',
  '.ico',
  '.tif',
  '.tiff',
]);

export function isNativeZeroCopyOpenFormat(filenameOrPath: string | null | undefined): boolean {
  if (!filenameOrPath || typeof filenameOrPath !== 'string') return false;
  const ext = getExtensionLower(filenameOrPath);
  return ext !== '' && NATIVE_ZERO_COPY_OPEN_EXTENSIONS.has(ext);
}

/**
 * Creates a zero-byte descriptor `File` carrying only the filename & MIME type so the
 * native Rust engine can read and hydrate the document directly from its disk path via
 * `openNativeDocumentFromPath` with zero JS heap allocation or `read_file_binary` IPC.
 */
export function createZeroCopyPathDescriptorFile(
  filePath: string,
  displayName?: string
): File {
  const pathFilename = extractFilenameFromPath(filePath);
  const pathExt = getExtensionLower(pathFilename);
  const trimmedDisplay = displayName?.trim();
  const displayExt = trimmedDisplay ? getExtensionLower(trimmedDisplay) : '';
  const filename =
    trimmedDisplay &&
    ((pathExt !== '' && displayExt === pathExt) ||
      (pathExt === '' && isNativeZeroCopyOpenFormat(trimmedDisplay)))
      ? trimmedDisplay
      : pathFilename || trimmedDisplay || 'Untitled.ink';
  const mime = getMimeTypeForFilename(filename);
  return new File([], filename, { type: mime });
}

interface TauriWindow extends Window {
  __TAURI_INTERNALS__?: unknown;
}

export function isTauriDesktop(): boolean {
  return typeof window !== 'undefined' && Boolean((window as TauriWindow).__TAURI_INTERNALS__);
}

/**
 * Strips Windows verbatim prefixes (`\\?\` / `\\?\UNC\`) and normalizes path separators
 * and casing (case-insensitive for Windows drive/UNC paths) for reliable tab deduplication.
 */
export function normalizePathForComparison(rawPath: string | null | undefined): string {
  if (!rawPath || typeof rawPath !== 'string') return '';
  let p = rawPath.trim();
  if (!p) return '';
  if (p.startsWith('\\\\?\\UNC\\') || p.startsWith('//?/UNC/')) {
    p = '\\\\' + p.slice(8);
  } else if (p.startsWith('\\\\?\\') || p.startsWith('//?/')) {
    p = p.slice(4);
  }
  const normalizedSlashes = p.replace(/\\/g, '/').replace(/\/+$/, '');
  const isWindowsPath =
    /^[a-zA-Z]:\//.test(normalizedSlashes) || normalizedSlashes.startsWith('//');
  return isWindowsPath ? normalizedSlashes.toLowerCase() : normalizedSlashes;
}

/**
 * Finds an already-open DocumentTab matching the given OS filesystem path so re-opening
 * the same `.ink` file focuses the existing tab instead of creating a duplicate.
 */
export function findOpenDocumentBySourcePath(
  documents: readonly DocumentTab[],
  filePath: string
): DocumentTab | undefined {
  const target = normalizePathForComparison(filePath);
  if (!target) return undefined;
  return documents.find((doc) => {
    const tabPath = doc.sourcePath ?? doc.savedFileInfo?.path ?? null;
    if (!tabPath) return false;
    return normalizePathForComparison(tabPath) === target;
  });
}

/**
 * Reads an OS-authorized local file from Tauri's backend and wraps it as a standard Web `File`
 * without making an extra `Uint8Array` copy when the IPC buffer is already an exact-fit `ArrayBuffer`.
 */
export async function readTauriPathAsFile(filePath: string): Promise<File> {
  const bytes = await readTauriFileBytes(filePath);
  if (bytes.byteLength === 0) {
    throw new Error('File is empty');
  }
  const filename = extractFilenameFromPath(filePath);
  const mime = getMimeTypeForFilename(filename);
  const buffer: ArrayBuffer =
    bytes.buffer instanceof ArrayBuffer &&
    bytes.byteOffset === 0 &&
    bytes.byteLength === bytes.buffer.byteLength
      ? bytes.buffer
      : bytes.slice().buffer;
  return new File([buffer], filename, { type: mime });
}

/**
 * Atomically marks the frontend ready in the Tauri backend and drains any OS launch file paths
 * (e.g. from double-clicking a `.ink` file on cold startup).
 */
export async function takePendingOpenFiles(): Promise<string[]> {
  if (!isTauriDesktop()) return [];
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    const paths = await invoke<string[]>('take_pending_open_files');
    return Array.isArray(paths)
      ? paths.filter((p): p is string => typeof p === 'string' && p.trim().length > 0)
      : [];
  } catch (err) {
    console.warn('[osFileOpen] Failed to query pending launch files:', err);
    return [];
  }
}

/**
 * Subscribes to warm OS file-open events forwarded by the Tauri single-instance plugin
 * (and macOS `RunEvent::Opened`) so files opened while Ink Studio is running open inside
 * the existing app window.
 */
export async function listenForOpenFiles(
  onPaths: (paths: string[]) => void
): Promise<() => void> {
  if (!isTauriDesktop()) return () => {};
  try {
    const { listen } = await import('@tauri-apps/api/event');
    return await listen<string[]>(OPEN_FILES_EVENT, (event) => {
      const payload = event.payload;
      if (!Array.isArray(payload) || payload.length === 0) return;
      const valid = payload.filter(
        (p): p is string => typeof p === 'string' && p.trim().length > 0
      );
      if (valid.length > 0) {
        onPaths(valid);
      }
    });
  } catch (err) {
    console.warn('[osFileOpen] Failed to attach open-files listener:', err);
    return () => {};
  }
}
