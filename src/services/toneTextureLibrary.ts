/**
 * User screentone texture library.
 *
 * Imported images (paper scans, leather, fabric, photos…) are converted once to 8-bit grayscale
 * (≤ 2048 px), content-hashed to a stable `user:<hash>` id, persisted in IndexedDB and registered
 * with `ink-engine` on demand. The engine turns them into rank-equalized threshold maps, so any
 * image becomes a 1-bit screentone whose density follows the layer exactly. Documents embed the
 * textures they use (`.ink` → `tone_textures/`), so files render the same on other machines.
 */
import { useEffect, useMemo, useSyncExternalStore } from 'react';
import type { LayerItem } from '../types/editor';
import { handleIndexedDbError } from '../utils/safeStorage';
import { hasNativeToneTexture, registerNativeToneTexture } from '../utils/nativeEngineBridge';

export interface ToneTextureEntry {
  id: string;
  name: string;
  width: number;
  height: number;
  seamless: boolean;
  /** Uneven lighting / broad blotches removed (local contrast normalisation in the engine). */
  flatten?: boolean;
  /** Small grayscale preview (data URL). */
  thumbnail: string;
  addedAt: number;
}

interface StoredToneTexture extends ToneTextureEntry {
  gray: ArrayBuffer;
}

const DB_NAME = 'InkStudioToneTexturesDB';
const DB_VERSION = 1;
const STORE = 'tone_textures';
export const MAX_TONE_TEXTURE_DIM = 2048;
const THUMB_SIZE = 96;
const MAX_IMPORT_BYTES = 80 * 1024 * 1024;

export const TONE_TEXTURE_FILE_ACCEPT = 'image/png,image/jpeg,image/webp,image/bmp,image/gif,image/avif';

const records = new Map<string, StoredToneTexture>();
let snapshot: ToneTextureEntry[] = [];
const listeners = new Set<() => void>();
let loadPromise: Promise<void> | null = null;
let dbPromise: Promise<IDBDatabase | null> | null = null;

function emit() {
  snapshot = [...records.values()]
    .sort((a, b) => b.addedAt - a.addedAt)
    .map(({ gray: _gray, ...meta }) => meta);
  for (const l of listeners) {
    try {
      l();
    } catch {
      // ignore listener errors
    }
  }
}

function openDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null);
  if (dbPromise) return dbPromise;
  dbPromise = new Promise((resolve) => {
    try {
      const req = indexedDB.open(DB_NAME, DB_VERSION);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(STORE)) {
          db.createObjectStore(STORE, { keyPath: 'id' });
        }
      };
      req.onsuccess = () => {
        const db = req.result;
        db.onversionchange = () => {
          db.close();
          dbPromise = null;
        };
        resolve(db);
      };
      req.onerror = () => {
        dbPromise = null;
        handleIndexedDbError(req.error);
        resolve(null);
      };
    } catch (err) {
      dbPromise = null;
      handleIndexedDbError(err);
      resolve(null);
    }
  });
  return dbPromise;
}

function runTx(mode: IDBTransactionMode, fn: (store: IDBObjectStore) => void): Promise<void> {
  return openDb().then(
    (db) =>
      new Promise<void>((resolve) => {
        if (!db) {
          resolve();
          return;
        }
        try {
          const tx = db.transaction(STORE, mode);
          fn(tx.objectStore(STORE));
          tx.oncomplete = () => resolve();
          tx.onerror = () => {
            handleIndexedDbError(tx.error);
            resolve();
          };
          tx.onabort = () => resolve();
        } catch (err) {
          handleIndexedDbError(err);
          resolve();
        }
      })
  );
}

/** Loads the persisted library once (idempotent). */
export function loadToneTextureLibrary(): Promise<void> {
  if (loadPromise) return loadPromise;
  loadPromise = openDb().then(
    (db) =>
      new Promise<void>((resolve) => {
        if (!db) {
          resolve();
          return;
        }
        try {
          const tx = db.transaction(STORE, 'readonly');
          const req = tx.objectStore(STORE).getAll();
          req.onsuccess = () => {
            for (const rec of (req.result ?? []) as StoredToneTexture[]) {
              if (rec && typeof rec.id === 'string' && rec.gray instanceof ArrayBuffer) {
                records.set(rec.id, rec);
              }
            }
            emit();
            resolve();
          };
          req.onerror = () => resolve();
        } catch {
          resolve();
        }
      })
  );
  return loadPromise;
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  void loadToneTextureLibrary();
  return () => {
    listeners.delete(listener);
  };
}

function getSnapshot() {
  return snapshot;
}

/** React hook: the user's imported tone textures (newest first). */
export function useToneTextureLibrary(): ToneTextureEntry[] {
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

export function getToneTextureEntry(id: string | undefined): ToneTextureEntry | undefined {
  if (!id) return undefined;
  return snapshot.find((e) => e.id === id);
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

function fnv1a32(bytes: Uint8Array, seed: number, stride: number): number {
  let h = seed >>> 0;
  for (let i = 0; i < bytes.length; i += stride) {
    h ^= bytes[i];
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h >>> 0;
}

export function computeToneTextureId(
  gray: Uint8Array,
  width: number,
  height: number,
  seamless: boolean,
  flatten: boolean
): string {
  const header = new Uint8Array(
    new Uint32Array([width, height, (seamless ? 1 : 0) | (flatten ? 2 : 0)]).buffer
  );
  const h1 = fnv1a32(gray, fnv1a32(header, 0x811c9dc5, 1), 1);
  const h2 = fnv1a32(gray, fnv1a32(header, 0x2b1f6a37, 1) ^ 0x9e3779b9, 1);
  return `user:${h1.toString(16).padStart(8, '0')}${h2.toString(16).padStart(8, '0')}`;
}

async function decodeToBitmapSource(
  blob: Blob
): Promise<{ source: CanvasImageSource; width: number; height: number; close: () => void }> {
  if (typeof createImageBitmap === 'function') {
    const bmp = await createImageBitmap(blob);
    return { source: bmp, width: bmp.width, height: bmp.height, close: () => bmp.close() };
  }
  const url = URL.createObjectURL(blob);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error('Image could not be decoded.'));
      el.src = url;
    });
    return {
      source: img,
      width: img.naturalWidth,
      height: img.naturalHeight,
      close: () => URL.revokeObjectURL(url),
    };
  } catch (err) {
    URL.revokeObjectURL(url);
    throw err;
  }
}

/** Decodes an image to 8-bit luminance (transparent → white), downscaled to ≤ 2048 px. */
export async function decodeImageToGray(
  blob: Blob
): Promise<{ width: number; height: number; gray: Uint8Array }> {
  const decoded = await decodeToBitmapSource(blob);
  try {
    if (decoded.width < 1 || decoded.height < 1) throw new Error('Image is empty.');
    const k = Math.min(1, MAX_TONE_TEXTURE_DIM / Math.max(decoded.width, decoded.height));
    const width = Math.max(1, Math.round(decoded.width * k));
    const height = Math.max(1, Math.round(decoded.height * k));
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    try {
      const ctx = canvas.getContext('2d', { willReadFrequently: true });
      if (!ctx) throw new Error('Canvas 2D is unavailable.');
      ctx.fillStyle = '#ffffff';
      ctx.fillRect(0, 0, width, height);
      ctx.imageSmoothingEnabled = true;
      ctx.imageSmoothingQuality = 'high';
      ctx.drawImage(decoded.source, 0, 0, width, height);
      const rgba = ctx.getImageData(0, 0, width, height).data;
      const gray = new Uint8Array(width * height);
      for (let i = 0, p = 0; i < gray.length; i++, p += 4) {
        gray[i] = (rgba[p] * 299 + rgba[p + 1] * 587 + rgba[p + 2] * 114 + 500) / 1000;
      }
      return { width, height, gray };
    } finally {
      canvas.width = 0;
      canvas.height = 0;
    }
  } finally {
    decoded.close();
  }
}

function makeThumbnail(gray: Uint8Array, width: number, height: number): string {
  if (typeof document === 'undefined') return '';
  const canvas = document.createElement('canvas');
  canvas.width = THUMB_SIZE;
  canvas.height = THUMB_SIZE;
  try {
    const ctx = canvas.getContext('2d');
    if (!ctx) return '';
    // Center-crop a square and sample at 1 texel per thumb pixel where possible (keeps grain visible).
    const side = Math.min(width, height, THUMB_SIZE * 3);
    const x0 = Math.floor((width - side) / 2);
    const y0 = Math.floor((height - side) / 2);
    const img = ctx.createImageData(THUMB_SIZE, THUMB_SIZE);
    for (let y = 0; y < THUMB_SIZE; y++) {
      const sy = y0 + Math.floor(((y + 0.5) * side) / THUMB_SIZE);
      for (let x = 0; x < THUMB_SIZE; x++) {
        const sx = x0 + Math.floor(((x + 0.5) * side) / THUMB_SIZE);
        const v = gray[sy * width + sx];
        const o = (y * THUMB_SIZE + x) * 4;
        img.data[o] = v;
        img.data[o + 1] = v;
        img.data[o + 2] = v;
        img.data[o + 3] = 255;
      }
    }
    ctx.putImageData(img, 0, 0);
    try {
      return canvas.toDataURL('image/webp', 0.85);
    } catch {
      return canvas.toDataURL();
    }
  } finally {
    canvas.width = 0;
    canvas.height = 0;
  }
}

function stripExtension(name: string): string {
  return name.replace(/\.[a-z0-9]{2,5}$/i, '').trim() || 'Texture';
}

export function isImportableToneImage(file: File): boolean {
  return /^image\//.test(file.type) || /\.(png|jpe?g|webp|bmp|gif|avif)$/i.test(file.name);
}

/**
 * Imports an image file into the library and registers it with the engine.
 * Re-importing identical content returns the existing entry.
 */
export async function importToneTextureFile(
  file: Blob & { name?: string },
  options: { seamless?: boolean; flatten?: boolean; name?: string } = {}
): Promise<ToneTextureEntry> {
  if (file.size <= 0) throw new Error('The selected file is empty.');
  if (file.size > MAX_IMPORT_BYTES) throw new Error('Image exceeds the 80 MB import limit.');
  await loadToneTextureLibrary();
  const seamless = options.seamless ?? true;
  const flatten = options.flatten ?? true;
  const { width, height, gray } = await decodeImageToGray(file);
  if (width < 8 || height < 8) throw new Error('Texture must be at least 8×8 pixels.');
  const id = computeToneTextureId(gray, width, height, seamless, flatten);
  const existing = records.get(id);
  if (existing) {
    void ensureToneTextureRegistered(id);
    const { gray: _g, ...meta } = existing;
    return meta;
  }
  const record: StoredToneTexture = {
    id,
    name: (options.name ?? stripExtension(file.name ?? 'Texture')).slice(0, 64),
    width,
    height,
    seamless,
    flatten,
    thumbnail: makeThumbnail(gray, width, height),
    addedAt: Date.now(),
    gray: gray.buffer.slice(gray.byteOffset, gray.byteOffset + gray.byteLength) as ArrayBuffer,
  };
  records.set(id, record);
  emit();
  await runTx('readwrite', (store) => store.put(record));
  await ensureToneTextureRegistered(id);
  const { gray: _g, ...meta } = record;
  return meta;
}

export async function renameToneTexture(id: string, name: string): Promise<void> {
  const rec = records.get(id);
  const trimmed = name.trim().slice(0, 64);
  if (!rec || !trimmed || rec.name === trimmed) return;
  const next = { ...rec, name: trimmed };
  records.set(id, next);
  emit();
  await runTx('readwrite', (store) => store.put(next));
}

/**
 * Removes a texture from the library. Layers and documents that already use it keep rendering
 * (the engine and saved `.ink` files hold their own copy).
 */
export async function deleteToneTexture(id: string): Promise<void> {
  if (!records.delete(id)) return;
  emit();
  await runTx('readwrite', (store) => store.delete(id));
}

/**
 * Keeps the engine supplied with every library texture the given layers reference (e.g. after
 * opening a document that refers to a texture which was imported in an earlier session).
 */
export function useToneTextureAutoRegistration(layers: readonly LayerItem[]): void {
  const key = useMemo(() => {
    const ids = new Set<string>();
    for (const l of layers) {
      if (l.toneEnabled && l.toneTextureId?.startsWith('user:')) ids.add(l.toneTextureId);
    }
    return [...ids].sort().join('|');
  }, [layers]);
  useEffect(() => {
    if (!key) return;
    for (const id of key.split('|')) void ensureToneTextureRegistered(id);
  }, [key]);
}

const pendingRegistrations = new Map<string, Promise<boolean>>();

/**
 * Makes sure the engine holds a `user:` texture: no-op when it already does (registered earlier
 * or restored from an opened `.ink`), otherwise uploads it from the library.
 */
export function ensureToneTextureRegistered(id: string | undefined): Promise<boolean> {
  if (!id || !id.startsWith('user:')) return Promise.resolve(true);
  const pending = pendingRegistrations.get(id);
  if (pending) return pending;
  const p = (async () => {
    if (await hasNativeToneTexture(id)) return true;
    await loadToneTextureLibrary();
    const rec = records.get(id);
    if (!rec) return false;
    return registerNativeToneTexture(
      rec.id,
      rec.name,
      rec.width,
      rec.height,
      new Uint8Array(rec.gray),
      rec.seamless,
      rec.flatten ?? false
    );
  })().finally(() => {
    pendingRegistrations.delete(id);
  });
  pendingRegistrations.set(id, p);
  return p;
}
