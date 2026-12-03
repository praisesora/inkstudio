import {
  CanvasColorMode,
  CanvasDimensions,
  LayerItem,
  LoadedDocument,
} from '../types/editor';
import {
  MAX_DOCUMENT_DIM,
  isInkProjectBytes,
  sanitizeJsonLayer,
} from './saveManager/types';
import { extractWorkTimeMsFromManifest } from './artworkTimeTracker';
import {
  fromNativeLayerNodeMeta,
  openNativeDocumentBytes,
} from './nativeEngineBridge';

/**
 * Read-only migrator for legacy `.sora` project files (v1 JSON and v2 binary/wrapped containers).
 * Never writes `.sora`; callers save migrated documents in the primary `.ink` format.
 */
export const LEGACY_SORA_EXTENSION = '.sora';

export interface LegacySoraV1Project {
  format: 'sora-v1';
  app: string;
  version: string;
  name: string;
  dimensions: CanvasDimensions;
  colorMode: CanvasColorMode;
  layers: LayerItem[];
  canvases: Record<string, string>;
  masks: Record<string, string>;
  workTimeMs?: number;
}

export function isLegacySoraExtension(filenameOrPath: string): boolean {
  const dot = filenameOrPath.lastIndexOf('.');
  return dot > 0 && filenameOrPath.slice(dot).toLowerCase() === LEGACY_SORA_EXTENSION;
}

/**
 * Detects the legacy 8-byte `SORA\x00\x02` binary wrapper prefix.
 */
export function hasLegacySoraHeader(input: Uint8Array | ArrayBuffer): boolean {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  return (
    bytes.byteLength >= 8 &&
    bytes[0] === 0x53 &&
    bytes[1] === 0x4f &&
    bytes[2] === 0x52 &&
    bytes[3] === 0x41 &&
    bytes[4] === 0x00 &&
    bytes[5] === 0x02
  );
}

/**
 * Strips the optional 8-byte `SORA\x00\x02` header prefix from legacy v2 containers.
 */
export function unwrapLegacySoraBytes(bytes: Uint8Array): Uint8Array {
  return hasLegacySoraHeader(bytes) ? bytes.subarray(8) : bytes;
}

/**
 * Checks whether binary input is a legacy `.sora` v2 archive (raw ZIP or `SORA\x00\x02`-prefixed ZIP).
 */
export function isLegacySoraV2Bytes(input: Uint8Array | ArrayBuffer): boolean {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  if (hasLegacySoraHeader(bytes)) return true;
  return isInkProjectBytes(bytes);
}

/**
 * Pure read-only parser for legacy `.sora` v1.x JSON payloads.
 */
export function parseLegacySoraV1Json(jsonText: string): LegacySoraV1Project {
  const cleanText = jsonText.charCodeAt(0) === 0xfeff ? jsonText.slice(1) : jsonText;
  let parsed: any;
  try {
    parsed = JSON.parse(cleanText);
  } catch {
    throw new Error('Invalid legacy .sora project payload: malformed JSON');
  }
  if (!parsed || typeof parsed !== 'object' || !Array.isArray(parsed.layers)) {
    throw new Error('Invalid legacy .sora project payload: missing layers array');
  }
  const layers = parsed.layers.map((l: unknown) => sanitizeJsonLayer(l));
  return {
    format: 'sora-v1',
    app: typeof parsed.app === 'string' ? parsed.app : 'Ink Studio',
    version: typeof parsed.version === 'string' ? parsed.version : '1.0',
    name: typeof parsed.name === 'string' ? parsed.name : 'Untitled',
    dimensions: {
      width: Math.max(1, Math.min(MAX_DOCUMENT_DIM, Number(parsed.dimensions?.width) || 1440)),
      height: Math.max(1, Math.min(MAX_DOCUMENT_DIM, Number(parsed.dimensions?.height) || 900)),
      dpi: Number(parsed.dimensions?.dpi) || 300,
    },
    colorMode: parsed.colorMode || 'color',
    layers,
    canvases: parsed.canvases && typeof parsed.canvases === 'object' ? parsed.canvases : {},
    masks: parsed.masks && typeof parsed.masks === 'object' ? parsed.masks : {},
    workTimeMs: extractWorkTimeMsFromManifest(parsed),
  };
}

/**
 * Loads a legacy `.sora` v2 file in read-only mode directly into Rust `crates/ink-engine`.
 */
export async function migrateLegacySoraFile(
  file: File,
  docId?: string
): Promise<LoadedDocument> {
  const rawBytes = new Uint8Array(await file.arrayBuffer());
  if (!isLegacySoraV2Bytes(rawBytes)) {
    throw new Error('Legacy .sora v1 JSON format is no longer supported; convert to .ink v2.');
  }
  const targetDocId = docId || `doc-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
  const unwrapped = unwrapLegacySoraBytes(rawBytes);
  const stem = file.name.replace(/\.[^/.]+$/, '') || 'Untitled';
  const nativeRes = await openNativeDocumentBytes(targetDocId, `${stem}.ink`, unwrapped);
  return {
    name: nativeRes.doc.name || stem,
    dimensions: nativeRes.doc.dimensions,
    colorMode: nativeRes.doc.colorMode,
    layers: nativeRes.doc.layers.map(fromNativeLayerNodeMeta),
    previewDataUrl: nativeRes.previewDataUrl ?? nativeRes.doc.previewDataUrl ?? undefined,
    perspectiveRuler: (nativeRes.doc.perspectiveRuler as LoadedDocument['perspectiveRuler']) ?? null,
    animationTimeline: nativeRes.doc.animationTimeline as LoadedDocument['animationTimeline'],
    timelapse: (nativeRes.doc.timelapse as LoadedDocument['timelapse']) ?? null,
    workTimeMs: nativeRes.doc.workTimeMs,
  };
}
