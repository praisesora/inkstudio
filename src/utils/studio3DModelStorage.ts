import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { OBJLoader } from 'three/examples/jsm/loaders/OBJLoader.js';
import { handleIndexedDbError } from './safeStorage';
import {
  getBuiltinModelUrl,
  getBuiltinStudio3DModel,
  Studio3DCustomModelMeta,
} from './studio3DTypes';

const STUDIO_3D_DB_NAME = 'InkStudio3DStudioModelsDB';
const STUDIO_3D_DB_VERSION = 1;
const STUDIO_3D_BLOB_STORE = 'custom_models';
const MAX_CUSTOM_MODEL_BYTES = 120 * 1024 * 1024; // 120 MB safety guard
const TARGET_NORMALIZED_HEIGHT = 1.9;

const SUPPORTED_EXT_RE = /\.(glb|gltf|obj)$/i;

interface StoredCustomModelRecord {
  id: string;
  name: string;
  format: 'glb' | 'gltf' | 'obj';
  sizeBytes: number;
  addedAt: string;
  data: ArrayBuffer;
}

// In-memory fallbacks & parsed template caches
const memoryBlobStore = new Map<string, StoredCustomModelRecord>();
const templateCache = new Map<string, THREE.Group>();
const inFlightLoads = new Map<string, Promise<THREE.Group>>();
const inFlightProgressListeners = new Map<string, Set<(ratio: number) => void>>();
const inFlightLastProgress = new Map<string, number>();

let sharedGltfLoader: GLTFLoader | null = null;
let sharedObjLoader: OBJLoader | null = null;

function getGltfLoader(): GLTFLoader {
  if (!sharedGltfLoader) sharedGltfLoader = new GLTFLoader();
  return sharedGltfLoader;
}

function getObjLoader(): OBJLoader {
  if (!sharedObjLoader) sharedObjLoader = new OBJLoader();
  return sharedObjLoader;
}

export function detect3DModelFormat(fileName: string): 'glb' | 'gltf' | 'obj' | null {
  const m = SUPPORTED_EXT_RE.exec(fileName.trim());
  if (!m) return null;
  const ext = m[1].toLowerCase();
  if (ext === 'glb' || ext === 'gltf' || ext === 'obj') return ext;
  return null;
}

export function strip3DModelExtension(fileName: string): string {
  return fileName.trim().replace(SUPPORTED_EXT_RE, '') || 'Custom Model';
}

export function formatByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

let cachedModelsDbFactory: IDBFactory | null = null;
let cachedModelsDbPromise: Promise<IDBDatabase | null> | null = null;

function openModelsDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') {
    return Promise.resolve(null);
  }
  if (cachedModelsDbPromise && cachedModelsDbFactory === indexedDB) {
    return cachedModelsDbPromise;
  }
  const idb = indexedDB;
  cachedModelsDbFactory = idb;
  const promise = new Promise<IDBDatabase | null>((resolve) => {
    try {
      const req = idb.open(STUDIO_3D_DB_NAME, STUDIO_3D_DB_VERSION);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(STUDIO_3D_BLOB_STORE)) {
          db.createObjectStore(STUDIO_3D_BLOB_STORE, { keyPath: 'id' });
        }
      };
      req.onsuccess = () => {
        const db = req.result;
        db.onclose = () => {
          if (cachedModelsDbPromise === promise) cachedModelsDbPromise = null;
        };
        db.onversionchange = () => {
          db.close();
          if (cachedModelsDbPromise === promise) cachedModelsDbPromise = null;
        };
        resolve(db);
      };
      req.onerror = () => {
        if (cachedModelsDbPromise === promise) cachedModelsDbPromise = null;
        handleIndexedDbError(req.error);
        resolve(null);
      };
    } catch (err) {
      if (cachedModelsDbPromise === promise) cachedModelsDbPromise = null;
      handleIndexedDbError(err);
      resolve(null);
    }
  });
  cachedModelsDbPromise = promise;
  return promise;
}

export async function saveCustom3DModelBlob(
  meta: Studio3DCustomModelMeta,
  data: ArrayBuffer
): Promise<void> {
  const record: StoredCustomModelRecord = {
    ...meta,
    data: data.slice(0),
  };
  memoryBlobStore.set(meta.id, record);

  const db = await openModelsDb();
  if (!db) return;

  await new Promise<void>((resolve) => {
    try {
      const tx = db.transaction(STUDIO_3D_BLOB_STORE, 'readwrite');
      tx.objectStore(STUDIO_3D_BLOB_STORE).put(record);
      tx.oncomplete = () => resolve();
      tx.onerror = () => {
        handleIndexedDbError(tx.error);
        resolve();
      };
    } catch (err) {
      handleIndexedDbError(err);
      resolve();
    }
  });
}

export async function loadCustom3DModelBlob(id: string): Promise<StoredCustomModelRecord | null> {
  const mem = memoryBlobStore.get(id);
  if (mem) return mem;

  const db = await openModelsDb();
  if (!db) return null;

  return new Promise((resolve) => {
    try {
      const tx = db.transaction(STUDIO_3D_BLOB_STORE, 'readonly');
      const req = tx.objectStore(STUDIO_3D_BLOB_STORE).get(id);
      req.onsuccess = () => {
        const rec = req.result as StoredCustomModelRecord | undefined;
        if (rec && rec.data instanceof ArrayBuffer) {
          memoryBlobStore.set(id, rec);
          resolve(rec);
        } else {
          resolve(null);
        }
      };
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
}

export async function deleteCustom3DModelBlob(id: string): Promise<void> {
  memoryBlobStore.delete(id);
  evictTemplateFromCache(`custom:${id}`);

  const db = await openModelsDb();
  if (!db) return;

  await new Promise<void>((resolve) => {
    try {
      const tx = db.transaction(STUDIO_3D_BLOB_STORE, 'readwrite');
      tx.objectStore(STUDIO_3D_BLOB_STORE).delete(id);
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
    } catch {
      resolve();
    }
  });
}

function disposeTemplateGroup(group: THREE.Group): void {
  const geometries = new Set<THREE.BufferGeometry>();
  const materials = new Set<THREE.Material>();
  group.traverse((obj) => {
    if ((obj as THREE.Mesh).isMesh) {
      const mesh = obj as THREE.Mesh;
      if (mesh.geometry) geometries.add(mesh.geometry);
      const mats = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
      for (const m of mats) {
        if (m) materials.add(m);
      }
      const orig = mesh.userData?.originalMaterial as THREE.Material | THREE.Material[] | undefined;
      if (orig) {
        const origList = Array.isArray(orig) ? orig : [orig];
        for (const m of origList) {
          if (m) materials.add(m);
        }
      }
    }
  });
  for (const g of geometries) g.dispose();
  for (const m of materials) m.dispose();
}

export function evictTemplateFromCache(cacheKey: string): void {
  const existing = templateCache.get(cacheKey);
  if (existing) {
    disposeTemplateGroup(existing);
    templateCache.delete(cacheKey);
  }
}

export function clearAllTemplateCache(): void {
  for (const [, group] of templateCache) {
    disposeTemplateGroup(group);
  }
  templateCache.clear();
  inFlightLoads.clear();
  inFlightProgressListeners.clear();
  inFlightLastProgress.clear();
}

/**
 * Normalizes a parsed Three.js model into a centered container group whose maximum dimension
 * equals `TARGET_NORMALIZED_HEIGHT` (1.9 world units), centered on X/Y/Z around origin [0, 0, 0].
 * Ensures every mesh has valid vertex normals and stores original materials in `userData.originalMaterial`.
 */
export function normalizeParsedModel(rawObject: THREE.Object3D): THREE.Group {
  let meshCount = 0;

  rawObject.traverse((obj) => {
    if ((obj as THREE.Mesh).isMesh) {
      const mesh = obj as THREE.Mesh;
      meshCount += 1;
      if (mesh.geometry && !mesh.geometry.attributes.normal) {
        mesh.geometry.computeVertexNormals();
      }
      if (mesh.geometry && !mesh.geometry.boundingSphere) {
        mesh.geometry.computeBoundingSphere();
      }
      if (mesh.geometry && !mesh.geometry.boundingBox) {
        mesh.geometry.computeBoundingBox();
      }
      mesh.castShadow = true;
      mesh.receiveShadow = true;
      mesh.userData.originalMaterial = mesh.material;
    }
  });

  if (meshCount === 0) {
    throw new Error('The 3D file contains no renderable mesh geometry.');
  }

  rawObject.updateMatrixWorld(true);
  const box = new THREE.Box3().setFromObject(rawObject);
  const size = new THREE.Vector3();
  const center = new THREE.Vector3();
  box.getSize(size);
  box.getCenter(center);

  const maxDim = Math.max(size.x, size.y, size.z);
  const wrapper = new THREE.Group();
  wrapper.name = 'Studio3DNormalizedTemplate';

  if (Number.isFinite(maxDim) && maxDim > 1e-6) {
    const scaleFactor = TARGET_NORMALIZED_HEIGHT / maxDim;
    rawObject.position.sub(center);
    const pivot = new THREE.Group();
    pivot.add(rawObject);
    pivot.scale.setScalar(scaleFactor);
    wrapper.add(pivot);
  } else {
    wrapper.add(rawObject);
  }

  wrapper.updateMatrixWorld(true);
  const normBox = new THREE.Box3().setFromObject(wrapper);
  wrapper.userData.normalizedSize = normBox.getSize(new THREE.Vector3()).toArray();
  wrapper.userData.normalizedMinY = normBox.min.y;
  wrapper.userData.hasEmbeddedTextures = detectEmbeddedTextures(wrapper);
  return wrapper;
}

function detectEmbeddedTextures(group: THREE.Object3D): boolean {
  let found = false;
  group.traverse((obj) => {
    if (found || !(obj as THREE.Mesh).isMesh) return;
    const mesh = obj as THREE.Mesh;
    const orig = mesh.userData.originalMaterial ?? mesh.material;
    const mats = Array.isArray(orig) ? orig : [orig];
    for (const m of mats) {
      const std = m as THREE.MeshStandardMaterial | undefined;
      if (std && (std.map || std.normalMap || std.roughnessMap || std.metalnessMap || std.emissiveMap)) {
        found = true;
        return;
      }
    }
  });
  return found;
}

export async function parse3DArrayBuffer(
  buffer: ArrayBuffer,
  format: 'glb' | 'gltf' | 'obj'
): Promise<THREE.Group> {
  if (!buffer || buffer.byteLength === 0) {
    throw new Error('3D model file is empty.');
  }
  if (format === 'obj') {
    const decoder = new TextDecoder('utf-8');
    const text = decoder.decode(buffer);
    const obj = getObjLoader().parse(text);
    return normalizeParsedModel(obj);
  }

  const loader = getGltfLoader();
  const payload: ArrayBuffer | string =
    format === 'gltf' ? new TextDecoder('utf-8').decode(buffer) : buffer;

  const gltf = await new Promise<{ scene: THREE.Group }>((resolve, reject) => {
    loader.parse(
      payload,
      '',
      (result) => resolve(result as { scene: THREE.Group }),
      (err) => reject(err instanceof Error ? err : new Error('Failed to parse GLTF/GLB model.'))
    );
  });

  return normalizeParsedModel(gltf.scene);
}

/**
 * Validates, parses, caches, and persists a user-uploaded 3D model file (.glb, .gltf, .obj).
 */
export async function importCustom3DModelFile(file: File): Promise<Studio3DCustomModelMeta> {
  const format = detect3DModelFormat(file.name);
  if (!format) {
    throw new Error('Unsupported 3D format. Please upload a .glb, .gltf, or .obj file.');
  }
  if (file.size <= 0) {
    throw new Error('Selected 3D file is empty.');
  }
  if (file.size > MAX_CUSTOM_MODEL_BYTES) {
    throw new Error('3D model exceeds the 120 MB safety limit.');
  }

  const buffer = await file.arrayBuffer();
  // Validate by parsing immediately so broken files are rejected before saving
  const template = await parse3DArrayBuffer(buffer.slice(0), format);

  const id = `custom-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
  const meta: Studio3DCustomModelMeta = {
    id,
    name: strip3DModelExtension(file.name).slice(0, 48),
    format,
    sizeBytes: buffer.byteLength,
    addedAt: new Date().toISOString(),
  };

  templateCache.set(`custom:${id}`, template);
  await saveCustom3DModelBlob(meta, buffer);
  return meta;
}

async function fetchArrayBufferWithProgress(
  url: string,
  onProgress?: (ratio: number) => void
): Promise<ArrayBuffer> {
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`Failed to load 3D model (${response.status} ${response.statusText})`);
  }

  const totalHeader = response.headers.get('content-length');
  const totalBytes = totalHeader ? parseInt(totalHeader, 10) : 0;

  if (!response.body || !Number.isFinite(totalBytes) || totalBytes <= 0 || !onProgress) {
    const ab = await response.arrayBuffer();
    onProgress?.(1);
    return ab;
  }

  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let loaded = 0;

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    if (value) {
      chunks.push(value);
      loaded += value.byteLength;
      onProgress(Math.min(0.95, loaded / totalBytes));
    }
  }

  const merged = new Uint8Array(loaded);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.byteLength;
  }
  onProgress(1);
  return merged.buffer;
}

function createAbortError(): Error {
  const err = new Error('Model load cancelled.');
  err.name = 'AbortError';
  return err;
}

function emitSharedProgress(cacheKey: string, ratio: number): void {
  inFlightLastProgress.set(cacheKey, ratio);
  const listeners = inFlightProgressListeners.get(cacheKey);
  if (!listeners) return;
  for (const fn of listeners) {
    try {
      fn(ratio);
    } catch {
      // ignore listener errors
    }
  }
}

/**
 * Loads (or returns cached) normalized template for either a built-in Asaro model or a custom uploaded model.
 * Shared in-flight fetches are isolated from individual caller AbortSignals so React StrictMode
 * double-mounts or Docked<->Theater transitions never poison or abort an active download.
 */
export async function loadStudio3DTemplate(
  sourceType: 'builtin' | 'custom',
  sourceId: string,
  options?: {
    onProgress?: (ratio: number) => void;
    signal?: AbortSignal;
  }
): Promise<THREE.Group> {
  if (options?.signal?.aborted) {
    throw createAbortError();
  }

  const cacheKey = `${sourceType}:${sourceId}`;
  const cached = templateCache.get(cacheKey);
  if (cached) {
    options?.onProgress?.(1);
    return cached;
  }

  let listeners = inFlightProgressListeners.get(cacheKey);
  if (!listeners) {
    listeners = new Set();
    inFlightProgressListeners.set(cacheKey, listeners);
  }
  if (options?.onProgress) {
    listeners.add(options.onProgress);
    const prevRatio = inFlightLastProgress.get(cacheKey);
    if (prevRatio !== undefined) {
      options.onProgress(prevRatio);
    }
  }

  let sharedPromise = inFlightLoads.get(cacheKey);
  if (!sharedPromise) {
    sharedPromise = (async () => {
      try {
        let template: THREE.Group;
        if (sourceType === 'builtin') {
          const def = getBuiltinStudio3DModel(sourceId);
          if (!def) {
            throw new Error(`Unknown built-in 3D model "${sourceId}".`);
          }
          const url = getBuiltinModelUrl(def);
          const ab = await fetchArrayBufferWithProgress(url, (ratio) =>
            emitSharedProgress(cacheKey, ratio)
          );
          template = await parse3DArrayBuffer(ab, 'glb');
        } else {
          const record = await loadCustom3DModelBlob(sourceId);
          if (!record) {
            throw new Error('Uploaded 3D model data could not be found in local storage.');
          }
          emitSharedProgress(cacheKey, 0.5);
          template = await parse3DArrayBuffer(record.data.slice(0), record.format);
          emitSharedProgress(cacheKey, 1);
        }
        templateCache.set(cacheKey, template);
        return template;
      } finally {
        inFlightLoads.delete(cacheKey);
        inFlightProgressListeners.delete(cacheKey);
        inFlightLastProgress.delete(cacheKey);
      }
    })();

    inFlightLoads.set(cacheKey, sharedPromise);
  }

  const signal = options?.signal;
  const detachListener = () => {
    if (options?.onProgress) {
      inFlightProgressListeners.get(cacheKey)?.delete(options.onProgress);
    }
  };

  if (!signal) {
    try {
      return await sharedPromise;
    } finally {
      detachListener();
    }
  }

  return new Promise<THREE.Group>((resolve, reject) => {
    const onAbort = () => {
      detachListener();
      reject(createAbortError());
    };
    if (signal.aborted) {
      onAbort();
      return;
    }
    signal.addEventListener('abort', onAbort, { once: true });

    sharedPromise!.then(
      (group) => {
        signal.removeEventListener('abort', onAbort);
        detachListener();
        if (signal.aborted) {
          reject(createAbortError());
        } else {
          resolve(group);
        }
      },
      (err) => {
        signal.removeEventListener('abort', onAbort);
        detachListener();
        if (signal.aborted) {
          reject(createAbortError());
        } else {
          reject(err);
        }
      }
    );
  });
}

/**
 * Creates a lightweight renderable clone of a cached template sharing GPU geometries
 * so multiple instances of 600k-vertex models cost near-zero extra VRAM.
 */
export function instantiateStudio3DModel(template: THREE.Group, itemId: string): THREE.Group {
  const clone = template.clone(true);
  clone.userData.studioItemId = itemId;
  clone.userData.normalizedMinY = template.userData.normalizedMinY ?? -0.95;
  clone.userData.hasEmbeddedTextures = Boolean(template.userData.hasEmbeddedTextures);

  // Preserve originalMaterial references (Object3D.clone shallow-copies userData)
  clone.traverse((obj) => {
    obj.userData.studioItemId = itemId;
    if ((obj as THREE.Mesh).isMesh) {
      const mesh = obj as THREE.Mesh;
      mesh.castShadow = true;
      mesh.receiveShadow = true;
    }
  });
  return clone;
}
