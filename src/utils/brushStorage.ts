import { CspBrush, BrushSettings, CspDualBrushConfig } from '../types/editor';
import {
  handleIndexedDbError,
  safeLocalStorageGetItem,
  safeLocalStorageSetItem,
} from './safeStorage';

const DB_NAME = 'InkStudioBrushesDB';
const DB_VERSION = 1;
const STORE_NAME = 'csp_brushes';
export const BRUSH_INDEX_LS_KEY = 'ink_studio_custom_brushes';
export const DELETED_BUILTIN_BRUSHES_LS_KEY = 'ink_studio_deleted_builtin_brushes_v1';

export const CUSTOM_BRUSHES_CHANGED_EVENT = 'ink-custom-brushes-changed';
export const DELETED_BUILTIN_BRUSHES_CHANGED_EVENT = 'ink-deleted-builtin-brushes-changed';

// Bounded LRU cache of lazily decoded HTMLImageElements for active/recent custom brushes
export const MAX_TIP_IMAGE_CACHE_ENTRIES = 64;
const tipImageCache = new Map<string, HTMLImageElement>();
const inFlightTipLoads = new Map<string, Promise<HTMLImageElement>>();

function getCachedTipImage(dataUrl: string): HTMLImageElement | null {
  const cached = tipImageCache.get(dataUrl);
  if (!cached) return null;
  tipImageCache.delete(dataUrl);
  tipImageCache.set(dataUrl, cached);
  return cached;
}

function setCachedTipImage(dataUrl: string, img: HTMLImageElement): void {
  if (tipImageCache.has(dataUrl)) {
    tipImageCache.delete(dataUrl);
  } else {
    while (tipImageCache.size >= MAX_TIP_IMAGE_CACHE_ENTRIES) {
      const oldestKey = tipImageCache.keys().next().value;
      if (oldestKey === undefined) break;
      tipImageCache.delete(oldestKey);
    }
  }
  tipImageCache.set(dataUrl, img);
}

function collectBrushAssetDataUrls(brush: CspBrush): string[] {
  const urls: string[] = [];
  if (brush.tipDataUrl) urls.push(brush.tipDataUrl);
  const dualTipUrl = brush.secondaryTipDataUrl || brush.dualBrushConfig?.tipDataUrl;
  if (dualTipUrl) urls.push(dualTipUrl);
  if (brush.subTips) {
    for (const st of brush.subTips) {
      if (st.dataUrl) urls.push(st.dataUrl);
    }
  }
  const dualSubTipList = brush.dualSubTips || brush.dualBrushConfig?.subTips;
  if (dualSubTipList) {
    for (const dst of dualSubTipList) {
      if (dst.dataUrl) urls.push(dst.dataUrl);
    }
  }
  if (brush.paperTexture) urls.push(brush.paperTexture);
  return urls;
}

// Cached IndexedDB connection keyed by factory instance (auto-invalidated on close or test mock swaps)
let _cachedDbFactory: IDBFactory | null = null;
let _cachedDbPromise: Promise<IDBDatabase> | null = null;

// In-memory registry of loaded custom brushes so tool switches (E -> B) never lose .sut presets
let _cachedCustomBrushes: CspBrush[] = [];
let _hasLoadedCustomBrushes = false;
const _debouncedBrushSaves = new Map<string, ReturnType<typeof setTimeout>>();

// Cached deleted built-in brush IDs synced against raw localStorage value so test resets
// (`localStorage.clear()`) are reflected immediately with O(1) steady-state lookup.
let _deletedBuiltinRaw: string | null | undefined = undefined;
let _deletedBuiltinList: string[] = [];
let _deletedBuiltinSet: Set<string> = new Set();
const _deletedBuiltinListeners = new Set<() => void>();

function emitCustomBrushesChanged(): void {
  if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
    window.dispatchEvent(new CustomEvent(CUSTOM_BRUSHES_CHANGED_EVENT));
  }
}

function emitDeletedBuiltinBrushesChanged(): void {
  for (const listener of _deletedBuiltinListeners) {
    try {
      listener();
    } catch {
      // Ignore subscriber errors
    }
  }
  if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
    window.dispatchEvent(new CustomEvent(DELETED_BUILTIN_BRUSHES_CHANGED_EVENT));
  }
}

function syncDeletedBuiltinCache(): void {
  const raw = safeLocalStorageGetItem(DELETED_BUILTIN_BRUSHES_LS_KEY);
  if (raw === _deletedBuiltinRaw) return;
  _deletedBuiltinRaw = raw;
  if (!raw) {
    _deletedBuiltinList = [];
    _deletedBuiltinSet = new Set();
    return;
  }
  try {
    const parsed = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      const cleaned: string[] = [];
      const seen = new Set<string>();
      for (const item of parsed) {
        if (typeof item === 'string') {
          const trimmed = item.trim();
          if (trimmed && !seen.has(trimmed)) {
            seen.add(trimmed);
            cleaned.push(trimmed);
          }
        }
      }
      _deletedBuiltinList = cleaned;
      _deletedBuiltinSet = seen;
      return;
    }
  } catch {
    // Ignore malformed storage data
  }
  _deletedBuiltinList = [];
  _deletedBuiltinSet = new Set();
}

function persistDeletedBuiltinIds(nextList: string[]): void {
  const cleaned: string[] = [];
  const seen = new Set<string>();
  for (const id of nextList) {
    const trimmed = id.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      cleaned.push(trimmed);
    }
  }
  const serialized = JSON.stringify(cleaned);
  _deletedBuiltinList = cleaned;
  _deletedBuiltinSet = seen;
  _deletedBuiltinRaw = serialized;
  safeLocalStorageSetItem(DELETED_BUILTIN_BRUSHES_LS_KEY, serialized, 'deleted built-in brushes');
  emitDeletedBuiltinBrushesChanged();
}

export function getDeletedBuiltinBrushIds(): string[] {
  syncDeletedBuiltinCache();
  return [..._deletedBuiltinList];
}

export function getDeletedBuiltinBrushIdSet(): ReadonlySet<string> {
  syncDeletedBuiltinCache();
  return _deletedBuiltinSet;
}

export function isBuiltinBrushDeleted(brushId: string | null | undefined): boolean {
  if (!brushId) return false;
  syncDeletedBuiltinCache();
  return _deletedBuiltinSet.has(brushId);
}

export function deleteBuiltinBrush(brushId: string): void {
  const trimmed = typeof brushId === 'string' ? brushId.trim() : '';
  if (!trimmed) return;
  syncDeletedBuiltinCache();
  if (_deletedBuiltinSet.has(trimmed)) return;
  persistDeletedBuiltinIds([..._deletedBuiltinList, trimmed]);
}

export function restoreBuiltinBrush(brushId: string): void {
  const trimmed = typeof brushId === 'string' ? brushId.trim() : '';
  if (!trimmed) return;
  syncDeletedBuiltinCache();
  if (!_deletedBuiltinSet.has(trimmed)) return;
  persistDeletedBuiltinIds(_deletedBuiltinList.filter((id) => id !== trimmed));
}

export function restoreAllBuiltinBrushes(): void {
  syncDeletedBuiltinCache();
  if (_deletedBuiltinList.length === 0) return;
  persistDeletedBuiltinIds([]);
}

export function subscribeDeletedBuiltinBrushesChanged(listener: () => void): () => void {
  _deletedBuiltinListeners.add(listener);
  return () => {
    _deletedBuiltinListeners.delete(listener);
  };
}

function sanitizeDualBrushConfigForStorage(
  cfg: CspDualBrushConfig | undefined,
  stripHeavyDataUrls: boolean
): CspDualBrushConfig | undefined {
  if (!cfg) return undefined;
  const {
    tipImage: _tipImg,
    subTipImages: _subImgs,
    tipDataUrl,
    subTips,
    ...rest
  } = cfg;
  if (stripHeavyDataUrls) {
    return rest;
  }
  return {
    ...rest,
    ...(tipDataUrl !== undefined ? { tipDataUrl } : {}),
    ...(subTips !== undefined ? { subTips } : {}),
  };
}

function normalizePersistedBrushCategory(brush: CspBrush): CspBrush {
  if ((brush.category as string | undefined) === 'texture-fx') {
    return { ...brush, category: 'brush' };
  }
  return brush;
}

function sanitizeBrushForIndexedDb(brush: CspBrush): CspBrush {
  const normalized = normalizePersistedBrushCategory(brush);
  if (!normalized.dualBrushConfig) return normalized;
  return {
    ...normalized,
    dualBrushConfig: sanitizeDualBrushConfigForStorage(normalized.dualBrushConfig, false),
  };
}

function hasHeavyBrushAssets(brush: CspBrush): boolean {
  return Boolean(
    brush.tipDataUrl ||
    brush.secondaryTipDataUrl ||
    brush.paperTexture ||
    (brush.subTips && brush.subTips.length > 0) ||
    (brush.dualSubTips && brush.dualSubTips.length > 0) ||
    brush.dualBrushConfig?.tipDataUrl ||
    (brush.dualBrushConfig?.subTips && brush.dualBrushConfig.subTips.length > 0)
  );
}

/**
 * Strips heavy base64 data URLs so only lightweight settings/IDs ever touch localStorage.
 */
function stripHeavyBrushAssets(brush: CspBrush): CspBrush {
  const {
    tipDataUrl: _tip,
    secondaryTipDataUrl: _sec,
    subTips: _subs,
    dualSubTips: _dualSubs,
    paperTexture: _tex,
    dualBrushConfig,
    ...lightweight
  } = brush;
  const lightDual = sanitizeDualBrushConfigForStorage(dualBrushConfig, true);
  return lightDual ? { ...lightweight, dualBrushConfig: lightDual } : lightweight;
}

/**
 * Synchronous accessor for cached custom brushes.
 */
export function getCachedCustomBrushes(): CspBrush[] {
  if (!_hasLoadedCustomBrushes) {
    const fallback = loadLightweightIndexFromLocalStorage();
    if (fallback.length > 0) {
      _cachedCustomBrushes = fallback;
      _hasLoadedCustomBrushes = true;
    }
  }
  return _cachedCustomBrushes;
}

/**
 * Resets in-memory brush cache (intended for unit tests).
 */
export function resetBrushStorageCache(): void {
  for (const timer of _debouncedBrushSaves.values()) {
    clearTimeout(timer);
  }
  _debouncedBrushSaves.clear();
  tipImageCache.clear();
  inFlightTipLoads.clear();
  _cachedCustomBrushes = [];
  _hasLoadedCustomBrushes = false;
  _cachedDbFactory = null;
  _cachedDbPromise = null;
}

/**
 * Lazily loads and decodes an image element from a data URL into a bounded LRU cache
 * (deduplicates concurrent loads).
 */
export function preloadTipImage(dataUrl: string): Promise<HTMLImageElement> {
  const cached = getCachedTipImage(dataUrl);
  if (cached && cached.complete) {
    return Promise.resolve(cached);
  }
  const existing = inFlightTipLoads.get(dataUrl);
  if (existing) {
    return existing;
  }
  if (typeof Image === 'undefined') {
    return Promise.reject(new Error('Image constructor unavailable'));
  }

  const promise = new Promise<HTMLImageElement>((resolve, reject) => {
    const img = new Image();
    img.crossOrigin = 'anonymous';
    img.onload = () => {
      img.onload = null;
      img.onerror = null;
      inFlightTipLoads.delete(dataUrl);
      setCachedTipImage(dataUrl, img);
      resolve(img);
    };
    img.onerror = (err) => {
      img.onload = null;
      img.onerror = null;
      inFlightTipLoads.delete(dataUrl);
      reject(err);
    };
    img.src = dataUrl;
  });
  inFlightTipLoads.set(dataUrl, promise);
  return promise;
}

/**
 * Synchronous getter for an already decoded tip image (refreshes LRU recency).
 */
export function getPreloadedTipImage(dataUrl?: string): HTMLImageElement | null {
  if (!dataUrl) return null;
  return getCachedTipImage(dataUrl);
}

/**
 * Opens or reuses the cached IndexedDB database connection.
 */
function openDB(): Promise<IDBDatabase> {
  const idb =
    typeof indexedDB !== 'undefined'
      ? indexedDB
      : typeof window !== 'undefined'
        ? window.indexedDB
        : undefined;
  if (!idb) {
    return Promise.reject(new Error('IndexedDB is not supported in this environment.'));
  }
  if (_cachedDbPromise && _cachedDbFactory === idb) {
    return _cachedDbPromise;
  }

  _cachedDbFactory = idb;
  const promise = new Promise<IDBDatabase>((resolve, reject) => {
    const request = idb.open(DB_NAME, DB_VERSION);

    request.onupgradeneeded = (e: IDBVersionChangeEvent) => {
      const db = (e.target as IDBOpenDBRequest).result;
      if (!db.objectStoreNames.contains(STORE_NAME)) {
        db.createObjectStore(STORE_NAME, { keyPath: 'id' });
      }
    };

    request.onsuccess = () => {
      const db = request.result;
      db.onclose = () => {
        if (_cachedDbPromise === promise) _cachedDbPromise = null;
      };
      db.onversionchange = () => {
        db.close();
        if (_cachedDbPromise === promise) _cachedDbPromise = null;
      };
      resolve(db);
    };
    request.onerror = () => {
      if (_cachedDbPromise === promise) _cachedDbPromise = null;
      reject(request.error);
    };
  });
  _cachedDbPromise = promise;
  return promise;
}

/**
 * Loads all imported Clip Studio Paint brushes from persistent IndexedDB storage.
 * Automatically migrates any legacy heavy brush payloads out of localStorage into IndexedDB.
 */
export async function loadCustomBrushes(): Promise<CspBrush[]> {
  const rawLegacy = loadRawFromLocalStorage();
  const hasLegacyHeavy = rawLegacy.some(hasHeavyBrushAssets);

  try {
    const db = await openDB();
    const idbBrushes = await new Promise<CspBrush[]>((resolve, reject) => {
      const transaction = db.transaction([STORE_NAME], 'readonly');
      const store = transaction.objectStore(STORE_NAME);
      const request = store.getAll();
      request.onsuccess = () => resolve((request.result as CspBrush[]) || []);
      request.onerror = () => reject(request.error);
    });

    const byId = new Map<string, CspBrush>();
    for (const b of idbBrushes) {
      const normalized = normalizePersistedBrushCategory(b);
      byId.set(normalized.id, normalized);
    }

    // Migrate any legacy brushes that still exist only in localStorage into IndexedDB
    const toMigrate: CspBrush[] = [];
    for (const legacy of rawLegacy) {
      const normalizedLegacy = normalizePersistedBrushCategory(legacy);
      if (!byId.has(normalizedLegacy.id)) {
        byId.set(normalizedLegacy.id, normalizedLegacy);
        toMigrate.push(normalizedLegacy);
      }
    }

    if (toMigrate.length > 0) {
      try {
        await new Promise<void>((resolve, reject) => {
          const tx = db.transaction([STORE_NAME], 'readwrite');
          const store = tx.objectStore(STORE_NAME);
          for (const b of toMigrate) {
            store.put(b);
          }
          tx.oncomplete = () => resolve();
          tx.onerror = () => reject(tx.error);
        });
      } catch (err) {
        handleIndexedDbError(err, 'custom brush migration');
      }
    }

    const brushes = Array.from(byId.values());
    if (hasLegacyHeavy || toMigrate.length > 0) {
      writeLightweightIndexToLocalStorage(brushes);
    }

    _cachedCustomBrushes = brushes;
    _hasLoadedCustomBrushes = true;
    return brushes;
  } catch {
    // Strip heavy data URLs from localStorage even if IDB is unavailable
    if (hasLegacyHeavy) {
      writeLightweightIndexToLocalStorage(rawLegacy);
    }
    if (_cachedCustomBrushes.length > 0) {
      _hasLoadedCustomBrushes = true;
      return _cachedCustomBrushes;
    }
    const fallback = rawLegacy.map(stripHeavyBrushAssets);
    _cachedCustomBrushes = fallback;
    _hasLoadedCustomBrushes = true;
    return fallback;
  }
}

/**
 * Saves or updates a Clip Studio Paint brush in persistent IndexedDB storage.
 * Only lightweight metadata/IDs are mirrored to localStorage (never tip/texture data URLs).
 */
export async function saveCustomBrush(brush: CspBrush): Promise<void> {
  const cleanBrush = sanitizeBrushForIndexedDb(brush);
  const existingIdx = _cachedCustomBrushes.findIndex((b) => b.id === cleanBrush.id);
  if (existingIdx >= 0) {
    _cachedCustomBrushes = [
      ..._cachedCustomBrushes.slice(0, existingIdx),
      cleanBrush,
      ..._cachedCustomBrushes.slice(existingIdx + 1),
    ];
  } else {
    _cachedCustomBrushes = [..._cachedCustomBrushes, cleanBrush];
  }
  _hasLoadedCustomBrushes = true;

  try {
    const db = await openDB();
    await new Promise<void>((resolve, reject) => {
      const transaction = db.transaction([STORE_NAME], 'readwrite');
      const store = transaction.objectStore(STORE_NAME);
      const request = store.put(cleanBrush);
      request.onsuccess = () => resolve();
      request.onerror = () => reject(request.error);
      transaction.onerror = () => reject(transaction.error);
    });
  } catch (err) {
    handleIndexedDbError(err, `custom brush "${cleanBrush.name}"`);
  }

  syncLightweightIndexToLocalStorage(cleanBrush);
  emitCustomBrushesChanged();
}

/**
 * Debounced variant of saveCustomBrush so live slider drags do not serialize Base64 blobs at 240Hz.
 */
export function saveCustomBrushDebounced(brush: CspBrush, delayMs: number = 350): void {
  const existingIdx = _cachedCustomBrushes.findIndex((b) => b.id === brush.id);
  if (existingIdx >= 0) {
    _cachedCustomBrushes[existingIdx] = brush;
  } else {
    _cachedCustomBrushes.push(brush);
  }
  _hasLoadedCustomBrushes = true;

  const prevTimer = _debouncedBrushSaves.get(brush.id);
  if (prevTimer) clearTimeout(prevTimer);

  const timer = setTimeout(() => {
    _debouncedBrushSaves.delete(brush.id);
    saveCustomBrush(brush).catch(() => {});
  }, delayMs);
  _debouncedBrushSaves.set(brush.id, timer);
}

/**
 * Deletes a Clip Studio Paint brush from persistent storage.
 */
export async function deleteCustomBrush(brushId: string): Promise<void> {
  const pending = _debouncedBrushSaves.get(brushId);
  if (pending) {
    clearTimeout(pending);
    _debouncedBrushSaves.delete(brushId);
  }
  const deletedBrush = _cachedCustomBrushes.find((b) => b.id === brushId);
  _cachedCustomBrushes = _cachedCustomBrushes.filter((b) => b.id !== brushId);

  if (deletedBrush && tipImageCache.size > 0) {
    const removedUrls = collectBrushAssetDataUrls(deletedBrush);
    if (removedUrls.length > 0) {
      const stillReferenced = new Set<string>();
      for (const b of _cachedCustomBrushes) {
        for (const u of collectBrushAssetDataUrls(b)) {
          stillReferenced.add(u);
        }
      }
      for (const u of removedUrls) {
        if (!stillReferenced.has(u)) {
          tipImageCache.delete(u);
        }
      }
    }
  }

  try {
    const db = await openDB();
    await new Promise<void>((resolve, reject) => {
      const transaction = db.transaction([STORE_NAME], 'readwrite');
      const store = transaction.objectStore(STORE_NAME);
      const request = store.delete(brushId);
      request.onsuccess = () => resolve();
      request.onerror = () => reject(request.error);
    });
  } catch {
    // Ignore IDB failure during delete
  }
  removeFromLightweightIndex(brushId);
  emitCustomBrushesChanged();
}

function loadRawFromLocalStorage(): CspBrush[] {
  try {
    const data = safeLocalStorageGetItem(BRUSH_INDEX_LS_KEY);
    if (!data) return [];
    const parsed = JSON.parse(data);
    return Array.isArray(parsed) ? parsed.map(normalizePersistedBrushCategory) : [];
  } catch {
    return [];
  }
}

function loadLightweightIndexFromLocalStorage(): CspBrush[] {
  return loadRawFromLocalStorage().map(stripHeavyBrushAssets);
}

function writeLightweightIndexToLocalStorage(brushes: CspBrush[]): void {
  const lightweight = brushes.map(stripHeavyBrushAssets);
  safeLocalStorageSetItem(BRUSH_INDEX_LS_KEY, JSON.stringify(lightweight), 'custom brush list');
}

function syncLightweightIndexToLocalStorage(brush: CspBrush): void {
  const current = loadLightweightIndexFromLocalStorage().filter((b) => b.id !== brush.id);
  current.push(stripHeavyBrushAssets(brush));
  safeLocalStorageSetItem(BRUSH_INDEX_LS_KEY, JSON.stringify(current), 'custom brush list');
}

function removeFromLightweightIndex(brushId: string): void {
  const current = loadLightweightIndexFromLocalStorage().filter((b) => b.id !== brushId);
  safeLocalStorageSetItem(BRUSH_INDEX_LS_KEY, JSON.stringify(current), 'custom brush list');
}

/**
 * Assembles fully resolved BrushSettings for a Clip Studio Paint brush,
 * ensuring all tips, dual-tips, sub-tips, curves, paper grain textures, and watercolor wet-edges are preloaded.
 */
export async function prepareBrushSettingsForCsp(brush: CspBrush): Promise<Partial<BrushSettings>> {
  let tipImg: HTMLImageElement | undefined = undefined;
  if (brush.tipDataUrl) {
    tipImg =
      getPreloadedTipImage(brush.tipDataUrl) ||
      (await preloadTipImage(brush.tipDataUrl).catch(() => undefined));
  }

  let dualTipImg: HTMLImageElement | undefined = undefined;
  const dualTipUrl = brush.secondaryTipDataUrl || brush.dualBrushConfig?.tipDataUrl;
  if (dualTipUrl) {
    dualTipImg =
      getPreloadedTipImage(dualTipUrl) ||
      (await preloadTipImage(dualTipUrl).catch(() => undefined));
  }

  let subTipImages: HTMLImageElement[] | undefined = undefined;
  if (brush.subTips && brush.subTips.length > 0) {
    subTipImages = [];
    for (const st of brush.subTips) {
      const img =
        getPreloadedTipImage(st.dataUrl) ||
        (await preloadTipImage(st.dataUrl).catch(() => undefined));
      if (img) subTipImages.push(img);
    }
  }

  let dualSubTipImages: HTMLImageElement[] | undefined = undefined;
  const resolvedDualSubTips = brush.dualSubTips || brush.dualBrushConfig?.subTips;
  if (resolvedDualSubTips && resolvedDualSubTips.length > 0) {
    dualSubTipImages = [];
    for (const dst of resolvedDualSubTips) {
      const img =
        getPreloadedTipImage(dst.dataUrl) ||
        (await preloadTipImage(dst.dataUrl).catch(() => undefined));
      if (img) dualSubTipImages.push(img);
    }
  }

  let paperTextureImage: HTMLImageElement | undefined = undefined;
  if (brush.paperTexture) {
    paperTextureImage =
      getPreloadedTipImage(brush.paperTexture) ||
      (await preloadTipImage(brush.paperTexture).catch(() => undefined));
  }

  return {
    preset: brush.id,
    brushName: brush.name,
    size: brush.size,
    brushSizeUnit: brush.brushSizeUnit,
    brushSizeSpecifiedByScreen: brush.brushSizeSpecifiedByScreen,
    minSizeFactor: brush.minSizeFactor,
    flow: brush.flow,
    brushDensity: brush.brushDensity,
    adjustDensityByGap: brush.adjustDensityByGap,
    blendTipsMode: brush.blendTipsMode,
    brushCombineMode: brush.brushCombineMode,
    opacity: brush.opacity,
    spacing: brush.spacing,
    hardness: brush.hardness,
    thickness: brush.thickness,
    thicknessVertical: brush.thicknessVertical,
    thicknessSensor: brush.thicknessSensor,
    antiAlias: brush.antiAlias,
    stabilization: brush.stabilization,
    postCorrection: brush.postCorrection,
    sharpCorners: brush.sharpCorners ?? true,
    smoothing: brush.smoothing ?? true,
    customTipDataUrl: brush.tipDataUrl,
    customTipImage: tipImg,
    isColorTip: brush.isColorTip,
    isDualToneTip: brush.isDualToneTip,
    flipH: brush.flipH,
    flipV: brush.flipV,
    customTipAngle: brush.angle,
    customTipAngleDynamics: brush.angleDynamics,
    customTipRotationRandomScale: brush.rotationRandomScale,
    rotateCursor: brush.rotateCursor,
    subTips: brush.subTips,
    subTipOrder: brush.subTipOrder,
    subTipImages,
    pressureCurve: brush.pressureCurve,
    pressureCurveGamma: brush.pressureCurveGamma ?? 1.0,
    pressureSmoothing: brush.pressureSmoothing ?? 0.35,
    pressureInputMin: brush.pressureInputMin ?? 0.0,
    pressureInputMax: brush.pressureInputMax ?? 1.0,
    ignoreGlobalPressureCurve: brush.ignoreGlobalPressureCurve ?? false,
    velocityCurve: brush.velocityCurve,
    usePressure: brush.usePressure,
    useVelocity: brush.useVelocity,
    useTilt: brush.useTilt ?? false,
    tiltScale: brush.tiltScale,
    sizeSensor: brush.sizeSensor,
    opacitySensor: brush.opacitySensor,
    densitySensor: brush.densitySensor,
    intervalSensor: brush.intervalSensor,
    textureDensitySensor: brush.textureDensitySensor,
    bristleSplaySensor: brush.bristleSplaySensor,
    paintLoadSensor: brush.paintLoadSensor,
    grainPenetrationSensor: brush.grainPenetrationSensor,
    angleSensor: brush.angleSensor,
    scatterSensor: brush.scatterSensor,
    spray: brush.spray,
    taper: brush.taper,
    isRibbon: brush.isRibbon,
    colorMixing: brush.colorMixing,
    perceptualMixing: brush.perceptualMixing ?? true,
    amountOfPaint: brush.amountOfPaint ?? 0.7,
    densityOfPaint: brush.densityOfPaint ?? 0.8,
    colorStretch: brush.colorStretch ?? 0.6,
    amountOfPaintSensor: brush.amountOfPaintSensor,
    densityOfPaintSensor: brush.densityOfPaintSensor,
    colorStretchSensor: brush.colorStretchSensor,
    mixGroundColor: brush.mixGroundColor,
    useBlur: brush.useBlur,
    blurStrength: brush.blurStrength,
    mixingMode: brush.mixingMode ?? 'blend',
    wetEdge: brush.wetEdge ?? 0,
    wetEdgeRadius: brush.wetEdgeRadius,
    wetEdgeAlphaPower: brush.wetEdgeAlphaPower,
    wetEdgeValuePower: brush.wetEdgeValuePower,
    grain: brush.textureDensity ?? 0,
    textureDensity: brush.textureDensity,
    paperTexture: brush.paperTexture,
    paperTextureImage,
    surfaceTextureId: brush.surfaceTextureId,
    grainMappingMode: brush.grainMappingMode,
    paperTextureScale: brush.paperTextureScale,
    paperTextureRotate: brush.paperTextureRotate,
    paperTextureOffsetX: brush.paperTextureOffsetX,
    paperTextureOffsetY: brush.paperTextureOffsetY,
    paperTextureMode: brush.paperTextureMode,
    paperTextureBrightness: brush.paperTextureBrightness,
    paperTextureContrast: brush.paperTextureContrast,
    paperTextureApplyEachPlot: brush.paperTextureApplyEachPlot,
    paperTextureEmphasizeDensity: brush.paperTextureEmphasizeDensity,
    paperTextureInverted: brush.paperTextureInverted,
    dualBrush: brush.dualBrush,
    dualBrushConfig: brush.dualBrushConfig
      ? {
          ...brush.dualBrushConfig,
          tipImage: dualTipImg ?? brush.dualBrushConfig.tipImage,
          subTipImages: dualSubTipImages ?? brush.dualBrushConfig.subTipImages,
        }
      : undefined,
    dualTipDataUrl: dualTipUrl,
    dualTipImage: dualTipImg,
    dualBrushCompositeMode: (brush.dualBrushCompositeMode as BrushSettings['dualBrushCompositeMode']) || 'multiply',
    dualSize: brush.dualSize,
    dualLinkSize: brush.dualLinkSize,
    dualSpacing: brush.dualSpacing,
    dualScatter: brush.dualScatter,
    dualThickness: brush.dualThickness,
    dualThicknessVertical: brush.dualThicknessVertical,
    dualAngle: brush.dualAngle,
    dualAngleDynamics: brush.dualAngleDynamics,
    dualAngleSensor: brush.dualAngleSensor,
    dualHardness: brush.dualHardness,
    dualDensity: brush.dualDensity,
    dualSubTips: resolvedDualSubTips,
    dualSubTipImages,
    dualSubTipOrder: brush.dualSubTipOrder,
    dualFlipH: brush.dualFlipH,
    dualFlipV: brush.dualFlipV,
    dualSpray: brush.dualSpray,
    dualIsRibbon: brush.dualIsRibbon,
    dualScale: brush.dualScale,
    dualSurfaceTextureId: brush.dualSurfaceTextureId,
    dualGrainDepth: brush.dualGrainDepth,
    dynamics: brush.dynamics,
    renderMode: brush.renderMode,
    bristle: brush.bristle,
    naturalPaint: brush.naturalPaint,
    impasto: brush.impasto,
    importWarnings: brush.importWarnings,
    useGpu: true,
  };
}
