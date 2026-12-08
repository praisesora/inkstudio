import { safeLocalStorageSetItem } from './safeStorage';

/**
 * Non-destructive canvas grid guide (Clip Studio Paint `View > Grid`).
 * Purely visual: drawn as an SVG overlay in document space, never baked into layers or exports.
 */
export interface CanvasGridSettings {
  enabled: boolean;
  /** Major grid spacing in document pixels. */
  size: number;
  /** Number of minor cells per major cell (1 = no minor lines). */
  subdivisions: number;
  /** Overall line opacity (0..1). */
  opacity: number;
}

export const CANVAS_GRID_CHANGE_EVENT = 'inkstudio:canvas-grid-change';
const STORAGE_KEY = 'inkstudio:canvasGrid';

export const CANVAS_GRID_SIZE_PRESETS = [8, 16, 32, 50, 64, 100, 128, 256] as const;
export const CANVAS_GRID_SUBDIVISION_PRESETS = [1, 2, 4, 5, 8] as const;

export const DEFAULT_CANVAS_GRID: CanvasGridSettings = {
  enabled: false,
  size: 64,
  subdivisions: 4,
  opacity: 0.55,
};

export function sanitizeCanvasGrid(raw: unknown): CanvasGridSettings {
  const src = (raw && typeof raw === 'object' ? raw : {}) as Partial<CanvasGridSettings>;
  const num = (v: unknown, fallback: number) =>
    typeof v === 'number' && Number.isFinite(v) ? v : fallback;
  return {
    enabled: typeof src.enabled === 'boolean' ? src.enabled : DEFAULT_CANVAS_GRID.enabled,
    size: Math.round(Math.min(2048, Math.max(2, num(src.size, DEFAULT_CANVAS_GRID.size)))),
    subdivisions: Math.round(
      Math.min(16, Math.max(1, num(src.subdivisions, DEFAULT_CANVAS_GRID.subdivisions)))
    ),
    opacity: Math.min(1, Math.max(0.05, num(src.opacity, DEFAULT_CANVAS_GRID.opacity))),
  };
}

let current: CanvasGridSettings | null = null;

export function readCanvasGrid(): CanvasGridSettings {
  if (current) return current;
  let parsed: unknown = null;
  try {
    const raw = typeof localStorage !== 'undefined' ? localStorage.getItem(STORAGE_KEY) : null;
    parsed = raw ? JSON.parse(raw) : null;
  } catch {
    parsed = null;
  }
  // The grid always starts hidden on launch; only size/subdivision/opacity preferences persist.
  current = { ...sanitizeCanvasGrid(parsed), enabled: false };
  return current;
}

export function updateCanvasGrid(patch: Partial<CanvasGridSettings>): CanvasGridSettings {
  const next = sanitizeCanvasGrid({ ...readCanvasGrid(), ...patch });
  current = next;
  safeLocalStorageSetItem(STORAGE_KEY, JSON.stringify(next));
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(CANVAS_GRID_CHANGE_EVENT, { detail: next }));
  }
  return next;
}

export function toggleCanvasGrid(): CanvasGridSettings {
  return updateCanvasGrid({ enabled: !readCanvasGrid().enabled });
}

export function subscribeCanvasGrid(listener: (next: CanvasGridSettings) => void): () => void {
  if (typeof window === 'undefined') return () => {};
  const handler = (ev: Event) => {
    const detail = (ev as CustomEvent<CanvasGridSettings>).detail;
    listener(detail ? sanitizeCanvasGrid(detail) : readCanvasGrid());
  };
  window.addEventListener(CANVAS_GRID_CHANGE_EVENT, handler);
  return () => window.removeEventListener(CANVAS_GRID_CHANGE_EVENT, handler);
}

/**
 * Lists the document-space positions of grid lines along one axis. Minor lines are thinned out
 * when the grid would otherwise produce an unreadable number of lines on very large canvases.
 */
export function computeCanvasGridLines(
  length: number,
  size: number,
  subdivisions: number,
  maxLines = 600
): { major: number[]; minor: number[] } {
  const major: number[] = [];
  const minor: number[] = [];
  if (!(length > 0) || !(size > 0)) return { major, minor };
  let step = size;
  while (length / step > maxLines) step *= 2;
  for (let p = step; p < length; p += step) major.push(p);
  const subs = Math.max(1, Math.round(subdivisions));
  const minorStep = step / subs;
  if (subs > 1 && length / minorStep <= maxLines * 2) {
    for (let p = minorStep; p < length; p += minorStep) {
      const k = Math.round(p / minorStep);
      if (k % subs !== 0) minor.push(p);
    }
  }
  return { major, minor };
}
