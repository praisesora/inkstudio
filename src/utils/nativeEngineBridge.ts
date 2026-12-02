import type {
  BlendMode,
  CanvasColorMode,
  CanvasDimensions,
  ExpressionColor,
  HistoryItemMeta,
  LayerColorLabel,
  LayerItem,
  LayerType,
  ToolType,
} from '../types/editor';

type ToneDotShape = NonNullable<LayerItem['toneDotShape']>;
type ToneDensityType = NonNullable<LayerItem['toneDensityType']>;

export interface NativeViewportRect {
  xPx: number;
  yPx: number;
  widthPx: number;
  heightPx: number;
  dpr: number;
  visible: boolean;
}

export interface NativeUiRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface NativeCameraState {
  panX: number;
  panY: number;
  zoom: number;
  rotation: number;
  flipX: boolean;
  flipY: boolean;
}

export interface NativeCameraEvent extends NativeCameraState {
  commit: boolean;
}

export interface NativeCursorConfig {
  size: number;
  thicknessRatio: number;
  thicknessVertical: boolean;
  tipAngleDeg: number;
  isSquare: boolean;
  visible: boolean;
}

export interface NativeBrushParams {
  size: number;
  opacity: number;
  hardness: number;
  spacing: number;
  minSizeRatio: number;
  usePressureSize: boolean;
  usePressureOpacity: boolean;
  color: [number, number, number, number];
  isEraser: boolean;
}

export type NativeToolKind = 'brush' | 'eraser' | 'other';
export type NativeWheelNavMode = 'zoom' | 'scroll' | 'brush-size';

export interface NativeInteractionPolicy {
  activeTool: NativeToolKind;
  nativeStrokeEnabled: boolean;
  wheelMode: NativeWheelNavMode;
  isWebtoonMode: boolean;
  textInputFocused: boolean;
  workspaceInteracting: boolean;
  modalOpen: boolean;
}

export interface NativeEngineDiagnostics {
  ready: boolean;
  adapterName: string;
  backend: string;
  presentMode: string;
  fps: number;
  frameTimeMs: number;
  inputToPresentMs: number;
  swapchainWidth: number;
  swapchainHeight: number;
  docWidth: number;
  docHeight: number;
  activeStrokeDabs: number;
  totalFramesRendered: number;
  deviceLostRecoveries: number;
  maxFrameLatency: number;
  compositionMode: string;
  gpuVramUsedBytes?: number;
  gpuVramBudgetBytes?: number;
  gpuTilesResident?: number;
  gpuTilesCapacity?: number;
}

export interface NativePointerStatEvent {
  docX: number | null;
  docY: number | null;
  pressure: number;
}

// ---------------------------------------------------------------------------
// Phase 2: Rust Document Store, Layer Tree, CoW History & Tiered Memory Types
// ---------------------------------------------------------------------------

export interface NativeLayerNodeMeta {
  id: string;
  name: string;
  type: LayerType;
  visible: boolean;
  opacity: number;
  blendMode: BlendMode;
  locked: boolean;
  alphaLocked?: boolean;
  clipped?: boolean;
  collapsed?: boolean;
  parentId: string | null;
  isReference?: boolean;
  colorLabel?: LayerColorLabel;
  thumbnailUrl?: string;
  isToneLayer?: boolean;
  toneEnabled?: boolean;
  toneFrequency?: number;
  toneAngle?: number;
  toneDotShape?: ToneDotShape;
  toneDensity?: number;
  toneDensityType?: ToneDensityType;
  layerColorEnabled?: boolean;
  layerColor?: string;
  layerSubColor?: string;
  expressionColor?: ExpressionColor;
  monoThreshold?: number;
  monoExpressBlack?: boolean;
  monoExpressWhite?: boolean;
  hasMask?: boolean;
  maskEnabled?: boolean;
  maskLinked?: boolean;
  maskThumbnailUrl?: string;
  maskVersion?: number;
  adjustmentData?: unknown;
  styles?: unknown;
  comicFrames?: unknown;
  textData?: unknown;
  balloonData?: unknown;
  vectorStrokes?: unknown;
}

export interface NativeLayerPropsPatch {
  name?: string;
  visible?: boolean;
  opacity?: number;
  blendMode?: BlendMode;
  locked?: boolean;
  alphaLocked?: boolean;
  clipped?: boolean;
  collapsed?: boolean;
  parentId?: string | null;
  isReference?: boolean;
  colorLabel?: LayerColorLabel;
  isToneLayer?: boolean;
  toneEnabled?: boolean;
  toneFrequency?: number;
  toneAngle?: number;
  toneDotShape?: ToneDotShape;
  toneDensity?: number;
  toneDensityType?: ToneDensityType;
  layerColorEnabled?: boolean;
  layerColor?: string;
  layerSubColor?: string;
  expressionColor?: ExpressionColor;
  monoThreshold?: number;
  monoExpressBlack?: boolean;
  monoExpressWhite?: boolean;
  maskEnabled?: boolean;
  maskLinked?: boolean;
  adjustmentData?: unknown;
  styles?: unknown;
  comicFrames?: unknown;
  textData?: unknown;
  balloonData?: unknown;
  vectorStrokes?: unknown;
  recordHistory?: boolean;
  historyLabel?: string;
  coalesceKey?: string;
}

export interface NativeHistoryStateSnapshot {
  items: HistoryItemMeta[];
  index: number;
  canUndo: boolean;
  canRedo: boolean;
}

export interface NativeDocumentMetaSnapshot {
  id: string;
  name: string;
  dimensions: CanvasDimensions;
  colorMode: CanvasColorMode;
  defaultToneFrequency: number;
  layers: NativeLayerNodeMeta[];
  activeLayerId: string | null;
  history: NativeHistoryStateSnapshot;
  workTimeMs: number;
  previewDataUrl?: string | null;
  perspectiveRuler?: unknown;
  straightRuler?: unknown;
  animationTimeline?: unknown;
  timelapse?: unknown;
}

export interface NativeOpenDocumentResult {
  doc: NativeDocumentMetaSnapshot;
  previewDataUrl: string | null;
  sourceFormat: string;
}

export interface NativeSaveInkResult {
  path: string | null;
  bytesWritten: number;
  previewDataUrl: string | null;
  tileCount: number;
  maskCount: number;
}

export interface NativeSelectiveUndoOutcome {
  applied: boolean;
  strokeId?: string | null;
  layerId?: string | null;
  contestedTileCount: number;
  preservedPeerEdits: boolean;
  history: NativeHistoryStateSnapshot;
}

export interface NativeHistoryMutationResult {
  doc: NativeDocumentMetaSnapshot;
  dimensionsChanged: boolean;
  layersChanged: boolean;
  changedLayerIds: string[];
  documentStateDelta?: unknown;
  selectiveOutcome?: NativeSelectiveUndoOutcome;
}

export interface NativeMemoryStats {
  ramRawBytes: number;
  ramLz4Bytes: number;
  ramTotalBytes: number;
  ramBudgetBytes: number;
  diskPagedTiles: number;
  diskPagedLogicalBytes: number;
  vramUsedBytes: number;
  vramBudgetBytes: number;
  vramSlotsUsed: number;
  vramSlotsCapacity: number;
  solidTileCount: number;
  rawTileCount: number;
  lz4TileCount: number;
  totalTileCount: number;
  historyEntryCount: number;
  openDocumentCount: number;
}

export interface NativeMemoryBudgetInput {
  ramBudgetMb?: number;
  vramBudgetMb?: number;
  maxHistorySteps?: number;
  offloadInactiveTabs?: boolean;
}

export interface NativeThumbnailUpdate {
  layerId: string;
  thumbnailUrl?: string;
  maskThumbnailUrl?: string;
}

export interface NativeHistoryEvent {
  docId: string;
  history: NativeHistoryStateSnapshot;
}

export interface NativeThumbnailsEvent {
  docId: string;
  updates: NativeThumbnailUpdate[];
}

export interface NativeStrokeCommittedEvent {
  docId: string;
  layerId: string;
  entryId: string;
}

export interface NativeTimelapseCaptureResult {
  width: number;
  height: number;
  bytes: number;
  frameIndex: number;
}

export interface NativeRecoveryCheckpointResult {
  snapshotBytes: number;
  thumbnailBytes: number;
}

const EVENT_CAMERA = 'native-engine://camera';
const EVENT_DIAGNOSTICS = 'native-engine://diagnostics';
const EVENT_POINTER_STAT = 'native-engine://pointer-stat';
const EVENT_HISTORY = 'native-engine://history';
const EVENT_THUMBNAILS = 'native-engine://thumbnails';
const EVENT_STROKE_COMMITTED = 'native-engine://stroke-committed';

let cachedNativeActive = false;
let initPromise: Promise<boolean> | null = null;
const activeListeners = new Set<(active: boolean) => void>();

export function isTauriDesktopRuntime(): boolean {
  if (typeof window === 'undefined') return false;
  const w = window as unknown as Record<string, unknown>;
  return Boolean(w.__TAURI_INTERNALS__ || w.__TAURI__);
}

/**
 * Synchronous check used on hot input paths (pointer handlers, cursor ring, document ops)
 * to determine whether the native Windows DX12 DirectComposition engine is currently active.
 * Always returns `false` in web/Vitest environments.
 */
export function isNativeCanvasActive(): boolean {
  return cachedNativeActive;
}

/**
 * Returns true if the given tool is natively handled on the zero-IPC Rust stroke path.
 */
export function isNativeStrokeTool(tool: ToolType | string): boolean {
  return tool === 'brush' || tool === 'eraser';
}

export function classifyNativeTool(tool: ToolType | string): NativeToolKind {
  if (tool === 'brush') return 'brush';
  if (tool === 'eraser') return 'eraser';
  return 'other';
}

/**
 * Maps `performanceManager`'s `gpuTexturePoolPreset` string to an L1 DX12 VRAM tile budget (MB).
 */
export function vramBudgetMbFromPreset(preset?: string): number {
  switch (preset) {
    case 'low':
      return 128;
    case 'medium':
      return 256;
    case 'high':
      return 512;
    case 'ultra':
      return 1024;
    default:
      return 256;
  }
}

/**
 * Converts a React `LayerItem` into a compact JSON-serializable `NativeLayerNodeMeta`
 * (stripping DOM canvas references while preserving all layer properties and mask flags).
 */
export function toNativeLayerNodeMeta(layer: LayerItem): NativeLayerNodeMeta {
  const { maskCanvas, ...rest } = layer;
  const anyLayer = layer as LayerItem & { hasMask?: boolean };
  return {
    ...rest,
    hasMask: Boolean(maskCanvas || anyLayer.hasMask),
  } as NativeLayerNodeMeta;
}

/**
 * Hydrates a compact Rust `NativeLayerNodeMeta` into a React `LayerItem` without allocating
 * any full-resolution JS pixel buffers or DOM canvases.
 */
export function fromNativeLayerNodeMeta(meta: NativeLayerNodeMeta): LayerItem {
  return {
    ...(meta as unknown as LayerItem),
    thumbnailUrl: meta.thumbnailUrl ?? '',
  };
}

export function subscribeNativeCanvasActive(listener: (active: boolean) => void): () => void {
  activeListeners.add(listener);
  return () => {
    activeListeners.delete(listener);
  };
}

function setCachedNativeActive(active: boolean) {
  if (cachedNativeActive === active) return;
  cachedNativeActive = active;
  for (const cb of activeListeners) {
    try {
      cb(active);
    } catch {
      // Ignore subscriber errors
    }
  }
}

/**
 * Queries the Tauri host once to verify whether `ink-engine` initialized its Windows DX12
 * DirectComposition swapchain cleanly. Safe to call repeatedly.
 */
export async function initNativeEngineBridge(): Promise<boolean> {
  if (!isTauriDesktopRuntime()) {
    setCachedNativeActive(false);
    return false;
  }
  if (initPromise) return initPromise;

  initPromise = (async () => {
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const active = await invoke<boolean>('native_engine_is_active');
      const resolved = Boolean(active);
      setCachedNativeActive(resolved);
      return resolved;
    } catch {
      setCachedNativeActive(false);
      return false;
    }
  })();

  return initPromise;
}

/**
 * Parses a CSS hex (`#rgb`, `#rrggbb`, `#rrggbbaa`) or `rgb()/rgba()` color string into
 * normalized `[r, g, b, a]` in `0.0..=1.0`.
 */
export function parseCssColorToRgba(
  cssColor: string | null | undefined,
  fallback: [number, number, number, number] = [0.086, 0.086, 0.086, 1.0]
): [number, number, number, number] {
  if (!cssColor) return fallback;
  const raw = cssColor.trim();
  if (raw.startsWith('#')) {
    const hex = raw.slice(1);
    if (hex.length === 3) {
      const r = parseInt(hex[0] + hex[0], 16);
      const g = parseInt(hex[1] + hex[1], 16);
      const b = parseInt(hex[2] + hex[2], 16);
      if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b)) {
        return [r / 255, g / 255, b / 255, 1.0];
      }
    } else if (hex.length === 6 || hex.length === 8) {
      const r = parseInt(hex.slice(0, 2), 16);
      const g = parseInt(hex.slice(2, 4), 16);
      const b = parseInt(hex.slice(4, 6), 16);
      const a = hex.length === 8 ? parseInt(hex.slice(6, 8), 16) : 255;
      if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b) && !Number.isNaN(a)) {
        return [r / 255, g / 255, b / 255, a / 255];
      }
    }
    return fallback;
  }

  const match = raw.match(
    /rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)(?:\s*[,/]\s*([\d.]+))?\s*\)/i
  );
  if (match) {
    const r = Math.max(0, Math.min(255, Number(match[1]))) / 255;
    const g = Math.max(0, Math.min(255, Number(match[2]))) / 255;
    const b = Math.max(0, Math.min(255, Number(match[3]))) / 255;
    const a = match[4] !== undefined ? Math.max(0, Math.min(1, Number(match[4]))) : 1.0;
    if (Number.isFinite(r) && Number.isFinite(g) && Number.isFinite(b) && Number.isFinite(a)) {
      return [r, g, b, a];
    }
  }
  return fallback;
}

async function invokeFireAndForget(cmd: string, args?: Record<string, unknown>): Promise<void> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return;
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke(cmd, args);
  } catch {
    // Ignore transient IPC errors during window teardown
  }
}

async function invokeNative<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke<T>(cmd, args);
}

// ---------------------------------------------------------------------------
// Phase 1: Viewport, Camera, Brush, Cursor & Policy Commands
// ---------------------------------------------------------------------------

export function setNativeViewport(rect: NativeViewportRect): Promise<void> {
  return invokeFireAndForget('native_engine_set_viewport', {
    xPx: Math.round(rect.xPx),
    yPx: Math.round(rect.yPx),
    widthPx: Math.max(0, Math.round(rect.widthPx)),
    heightPx: Math.max(0, Math.round(rect.heightPx)),
    dpr: rect.dpr,
    visible: rect.visible,
  });
}

export function setNativeOccludedRects(rects: NativeUiRect[]): Promise<void> {
  return invokeFireAndForget('native_engine_set_occluded_rects', { rects });
}

export function setNativeDocument(
  width: number,
  height: number,
  showCheckerboard: boolean
): Promise<void> {
  return invokeFireAndForget('native_engine_set_document', {
    width: Math.max(1, Math.round(width)),
    height: Math.max(1, Math.round(height)),
    showCheckerboard,
  });
}

export function setNativeAppearance(
  matteRgba: [number, number, number, number],
  showCheckerboard: boolean
): Promise<void> {
  return invokeFireAndForget('native_engine_set_appearance', {
    matteRgba,
    showCheckerboard,
  });
}

export function setNativeCamera(camera: NativeCameraState): Promise<void> {
  return invokeFireAndForget('native_engine_set_camera', { camera });
}

export function setNativeCursor(config: NativeCursorConfig): Promise<void> {
  return invokeFireAndForget('native_engine_set_cursor', { config });
}

export function setNativeBrush(params: NativeBrushParams): Promise<void> {
  return invokeFireAndForget('native_engine_set_brush', { params });
}

export function setNativePolicy(policy: NativeInteractionPolicy): Promise<void> {
  return invokeFireAndForget('native_engine_set_policy', { policy });
}

export function clearNativeCanvas(): Promise<void> {
  return invokeFireAndForget('native_engine_clear_canvas');
}

export async function getNativeDiagnostics(): Promise<NativeEngineDiagnostics | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  try {
    return await invokeNative<NativeEngineDiagnostics>('native_engine_get_diagnostics');
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------
// Phase 2: Document Lifecycle & Zero-Copy File I/O Commands
// ---------------------------------------------------------------------------

export async function createNativeDocument(params: {
  docId: string;
  name: string;
  dimensions: CanvasDimensions;
  colorMode?: CanvasColorMode;
  backgroundHex?: string;
  defaultToneFrequency?: number;
}): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_create_document', {
    docId: params.docId,
    name: params.name,
    dimensions: params.dimensions,
    colorMode: params.colorMode ?? 'color',
    backgroundHex: params.backgroundHex ?? '#ffffff',
    defaultToneFrequency: params.defaultToneFrequency ?? 60,
  });
}

export async function openNativeDocumentFromPath(
  docId: string,
  path: string
): Promise<NativeOpenDocumentResult> {
  return invokeNative<NativeOpenDocumentResult>('native_engine_open_file', {
    docId,
    path,
  });
}

export async function openNativeDocumentBytes(
  docId: string,
  fileName: string,
  bytes: Uint8Array
): Promise<NativeOpenDocumentResult> {
  const { invoke } = await import('@tauri-apps/api/core');
  const payload =
    bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
      ? bytes
      : bytes.slice();
  return invoke<NativeOpenDocumentResult>('native_engine_open_file_bytes', payload, {
    headers: {
      'x-doc-id': encodeURIComponent(docId),
      'x-file-name': encodeURIComponent(fileName),
    },
  });
}

export async function saveNativeInkDocument(
  docId: string,
  path: string
): Promise<NativeSaveInkResult> {
  return invokeNative<NativeSaveInkResult>('native_engine_save_ink', {
    docId,
    path,
  });
}

export async function saveNativeInkDocumentWithDialog(
  docId: string,
  suggestedName: string,
  initialDir?: string
): Promise<NativeSaveInkResult> {
  return invokeNative<NativeSaveInkResult>('native_engine_save_ink_with_dialog', {
    docId,
    suggestedName,
    initialDir: initialDir ?? null,
  });
}

export async function switchNativeDocument(
  docId: string
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  try {
    return await invokeNative<NativeDocumentMetaSnapshot>('native_engine_switch_document', {
      docId,
    });
  } catch {
    return null;
  }
}

export async function closeNativeDocument(docId: string): Promise<boolean> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return false;
  try {
    return await invokeNative<boolean>('native_engine_close_document', { docId });
  } catch {
    return false;
  }
}

export async function getNativeDocumentState(
  docId?: string
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  try {
    return await invokeNative<NativeDocumentMetaSnapshot | null>(
      'native_engine_get_document_state',
      { docId: docId ?? null }
    );
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------
// Phase 2: Layer Tree CRUD, Properties, Masks & Dirty-Rect Raster Ingestion
// ---------------------------------------------------------------------------

export async function addNativeLayer(
  docId: string,
  layer: LayerItem,
  insertIndex?: number,
  recordHistory: boolean = true
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_add_layer', {
    docId,
    layer: toNativeLayerNodeMeta(layer),
    insertIndex: insertIndex ?? null,
    recordHistory,
  });
}

export async function deleteNativeLayer(
  docId: string,
  layerId: string,
  recordHistory: boolean = true
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_delete_layer', {
    docId,
    layerId,
    recordHistory,
  });
}

export async function duplicateNativeLayer(
  docId: string,
  sourceLayerId: string,
  newLayerId: string,
  recordHistory: boolean = true
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_duplicate_layer', {
    docId,
    sourceLayerId,
    newLayerId,
    recordHistory,
  });
}

export async function reorderNativeLayers(
  docId: string,
  orderedIds: string[],
  parentOverrides?: Record<string, string | null>,
  recordHistory: boolean = true
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_reorder_layers', {
    docId,
    orderedIds,
    parentOverrides: parentOverrides ?? null,
    recordHistory,
  });
}

export async function updateNativeLayer(
  docId: string,
  layerId: string,
  patch: NativeLayerPropsPatch
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_update_layer', {
    docId,
    layerId,
    patch,
  });
}

export async function syncNativeLayers(
  docId: string,
  layers: LayerItem[],
  activeLayerId?: string | null
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_sync_layers', {
    docId,
    layers: layers.map(toNativeLayerNodeMeta),
    activeLayerId: activeLayerId ?? null,
  });
}

export async function clearNativeLayer(
  docId: string,
  layerId: string,
  recordHistory: boolean = true
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_clear_layer', {
    docId,
    layerId,
    recordHistory,
  });
}

export async function mergeNativeDown(
  docId: string,
  srcLayerId: string
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_merge_down', {
    docId,
    srcLayerId,
  });
}

export async function mergeNativeFolder(
  docId: string,
  folderId: string,
  newLayerId: string
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_merge_folder', {
    docId,
    folderId,
    newLayerId,
  });
}

export async function addNativeLayerMask(
  docId: string,
  layerId: string,
  defaultValue: number = 255,
  recordHistory: boolean = true
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_add_mask', {
    docId,
    layerId,
    defaultValue,
    recordHistory,
  });
}

export async function removeNativeLayerMask(
  docId: string,
  layerId: string,
  applyToRaster: boolean = false,
  recordHistory: boolean = true
): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_remove_mask', {
    docId,
    layerId,
    applyToRaster,
    recordHistory,
  });
}

export async function resizeNativeCanvas(params: {
  docId: string;
  dimensions: CanvasDimensions;
  offsetX?: number;
  offsetY?: number;
  scaleContent?: boolean;
  bgHex?: string;
  recordHistory?: boolean;
}): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_resize_canvas', {
    docId: params.docId,
    dimensions: params.dimensions,
    offsetX: Math.round(params.offsetX ?? 0),
    offsetY: Math.round(params.offsetY ?? 0),
    scaleContent: Boolean(params.scaleContent),
    bgHex: params.bgHex ?? '#ffffff',
    recordHistory: params.recordHistory ?? true,
  });
}

/**
 * Raw binary IPC ingestion of a dirty rectangle (RGBA8 or 8-bit mask) into Rust's sparse
 * tile grid — used when UI-edited layers (text, speech balloons, 3D bakes, image paste) commit.
 */
export async function ingestNativeDirtyRect(params: {
  docId: string;
  layerId: string;
  x: number;
  y: number;
  width: number;
  height: number;
  bytes: Uint8Array;
  isMask?: boolean;
  recordHistory?: boolean;
  actionType?: string;
  label?: string;
  peerId?: string;
  strokeId?: string;
}): Promise<NativeDocumentMetaSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  const { invoke } = await import('@tauri-apps/api/core');
  const payload =
    params.bytes.byteOffset === 0 && params.bytes.byteLength === params.bytes.buffer.byteLength
      ? params.bytes
      : params.bytes.slice();
  const headers: Record<string, string> = {
    'x-doc-id': encodeURIComponent(params.docId),
    'x-layer-id': encodeURIComponent(params.layerId),
    'x-x': String(Math.round(params.x)),
    'x-y': String(Math.round(params.y)),
    'x-width': String(Math.max(1, Math.round(params.width))),
    'x-height': String(Math.max(1, Math.round(params.height))),
    'x-is-mask': params.isMask ? '1' : '0',
    'x-record-history': params.recordHistory === false ? '0' : '1',
    'x-action-type': encodeURIComponent(params.actionType ?? 'raster'),
    'x-label': encodeURIComponent(params.label ?? 'Edit Layer'),
  };
  if (params.peerId) headers['x-peer-id'] = encodeURIComponent(params.peerId);
  if (params.strokeId) headers['x-stroke-id'] = encodeURIComponent(params.strokeId);
  return invoke<NativeDocumentMetaSnapshot>('native_engine_ingest_dirty_rect', payload, {
    headers,
  });
}

// ---------------------------------------------------------------------------
// Phase 2: Rust CoW Undo / Redo & Collaborative Selective Undo Commands
// ---------------------------------------------------------------------------

export async function nativeUndo(docId: string): Promise<NativeHistoryMutationResult | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeHistoryMutationResult>('native_engine_undo', { docId });
}

export async function nativeRedo(docId: string): Promise<NativeHistoryMutationResult | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeHistoryMutationResult>('native_engine_redo', { docId });
}

export async function nativeJumpHistory(
  docId: string,
  targetIndex: number
): Promise<NativeHistoryMutationResult | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeHistoryMutationResult>('native_engine_jump_history', {
    docId,
    targetIndex,
  });
}

export async function nativeSelectiveUndo(
  docId: string,
  peerId?: string | number | null,
  strokeId?: string | null
): Promise<NativeHistoryMutationResult | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeHistoryMutationResult>('native_engine_selective_undo', {
    docId,
    peerId: peerId !== undefined && peerId !== null ? String(peerId) : null,
    strokeId: strokeId ?? null,
  });
}

export async function nativeSelectiveRedo(
  docId: string,
  peerId?: string | number | null
): Promise<NativeHistoryMutationResult | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeHistoryMutationResult>('native_engine_selective_redo', {
    docId,
    peerId: peerId !== undefined && peerId !== null ? String(peerId) : null,
  });
}

export async function nativePushHistoryMeta(params: {
  docId: string;
  actionType: string;
  label: string;
  layerId?: string | null;
  documentStateDelta?: unknown;
  coalesceKey?: string;
}): Promise<NativeHistoryStateSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeHistoryStateSnapshot>('native_engine_push_history_meta', {
    docId: params.docId,
    actionType: params.actionType,
    label: params.label,
    layerId: params.layerId ?? null,
    documentStateDelta: params.documentStateDelta ?? null,
    coalesceKey: params.coalesceKey ?? null,
  });
}

export async function nativeGetHistory(docId: string): Promise<NativeHistoryStateSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  try {
    return await invokeNative<NativeHistoryStateSnapshot>('native_engine_get_history', { docId });
  } catch {
    return null;
  }
}

export async function nativeResetHistory(
  docId: string,
  label?: string
): Promise<NativeHistoryStateSnapshot | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  try {
    return await invokeNative<NativeHistoryStateSnapshot>('native_engine_reset_history', {
      docId,
      label: label ?? null,
    });
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------
// Phase 2: Tiered Memory, Async Thumbnails, Timelapse & Crash Recovery
// ---------------------------------------------------------------------------

export async function getNativeMemoryStats(): Promise<NativeMemoryStats | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  try {
    return await invokeNative<NativeMemoryStats>('native_engine_get_memory_stats');
  } catch {
    return null;
  }
}

export async function setNativeMemoryBudget(
  input: NativeMemoryBudgetInput
): Promise<NativeMemoryStats | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  try {
    return await invokeNative<NativeMemoryStats>('native_engine_set_memory_budget', { input });
  } catch {
    return null;
  }
}

export async function purgeNativeMemory(): Promise<NativeMemoryStats | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  try {
    return await invokeNative<NativeMemoryStats>('native_engine_purge_memory');
  } catch {
    return null;
  }
}

export function requestNativeThumbnails(docId: string, layerIds?: string[]): Promise<void> {
  return invokeFireAndForget('native_engine_request_thumbnails', {
    docId,
    layerIds: layerIds ?? null,
  });
}

export async function captureNativeTimelapseFrame(params: {
  docId: string;
  sessionId: string;
  frameIndex: number;
  maxDim?: number;
  captureArea?: string;
}): Promise<NativeTimelapseCaptureResult | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeTimelapseCaptureResult>('native_engine_capture_timelapse_frame', {
    docId: params.docId,
    sessionId: params.sessionId,
    frameIndex: params.frameIndex,
    maxDim: params.maxDim ?? 1920,
    captureArea: params.captureArea ?? null,
  });
}

export async function nativeRecoveryCheckpoint(
  docId: string,
  sessionId: string,
  manifestJson?: string
): Promise<NativeRecoveryCheckpointResult | null> {
  if (!cachedNativeActive || !isTauriDesktopRuntime()) return null;
  return invokeNative<NativeRecoveryCheckpointResult>('native_engine_recovery_checkpoint', {
    docId,
    sessionId,
    manifestJson: manifestJson ?? null,
  });
}

export async function nativeRecoveryRestore(
  sessionId: string,
  docId: string
): Promise<NativeDocumentMetaSnapshot> {
  return invokeNative<NativeDocumentMetaSnapshot>('native_engine_recovery_restore', {
    sessionId,
    docId,
  });
}

// ---------------------------------------------------------------------------
// Event Subscriptions (Rust -> React)
// ---------------------------------------------------------------------------

function subscribeTauriEvent<T>(eventName: string, handler: (payload: T) => void): () => void {
  if (!isTauriDesktopRuntime()) return () => {};
  let unlistenFn: (() => void) | null = null;
  let disposed = false;

  void import('@tauri-apps/api/event')
    .then(({ listen }) =>
      listen<T>(eventName, (event) => {
        if (!disposed) {
          handler(event.payload);
        }
      })
    )
    .then((unlisten) => {
      if (disposed) {
        unlisten();
      } else {
        unlistenFn = unlisten;
      }
    })
    .catch(() => {
      // Ignore outside Tauri
    });

  return () => {
    disposed = true;
    unlistenFn?.();
    unlistenFn = null;
  };
}

export function subscribeNativeCamera(cb: (ev: NativeCameraEvent) => void): () => void {
  return subscribeTauriEvent<NativeCameraEvent>(EVENT_CAMERA, cb);
}

export function subscribeNativeDiagnostics(cb: (diag: NativeEngineDiagnostics) => void): () => void {
  return subscribeTauriEvent<NativeEngineDiagnostics>(EVENT_DIAGNOSTICS, cb);
}

export function subscribeNativePointerStat(
  cb: (stat: NativePointerStatEvent) => void
): () => void {
  return subscribeTauriEvent<NativePointerStatEvent>(EVENT_POINTER_STAT, cb);
}

export function subscribeNativeHistory(cb: (ev: NativeHistoryEvent) => void): () => void {
  return subscribeTauriEvent<NativeHistoryEvent>(EVENT_HISTORY, cb);
}

export function subscribeNativeThumbnails(cb: (ev: NativeThumbnailsEvent) => void): () => void {
  return subscribeTauriEvent<NativeThumbnailsEvent>(EVENT_THUMBNAILS, cb);
}

export function subscribeNativeStrokeCommitted(
  cb: (ev: NativeStrokeCommittedEvent) => void
): () => void {
  return subscribeTauriEvent<NativeStrokeCommittedEvent>(EVENT_STROKE_COMMITTED, cb);
}
