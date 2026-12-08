import { useSyncExternalStore } from 'react';
import type { CanvasTransformMatrix } from './canvasUtils';

/**
 * "Capture from Canvas" session for Brush Studio: the studio hides, the artist drags a box over
 * the canvas, and the boxed pixels come back as an ink-mask tip (PNG data URL).
 */
let active = false;
let sessionId = 0;
let pendingResolve: ((dataUrl: string | null) => void) | null = null;
const listeners = new Set<() => void>();

function emit() {
  for (const fn of listeners) fn();
}

export function isCanvasTipCaptureActive(): boolean {
  return active;
}

export function getCanvasTipCaptureSessionId(): number {
  return sessionId;
}

export function subscribeCanvasTipCapture(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useCanvasTipCaptureActive(): boolean {
  return useSyncExternalStore(subscribeCanvasTipCapture, isCanvasTipCaptureActive, () => false);
}

/** Starts a capture; resolves with the tip data URL, or `null` when cancelled / nothing captured. */
export function startCanvasTipCapture(): Promise<string | null> {
  // A second request cancels the first one.
  pendingResolve?.(null);
  sessionId += 1;
  active = true;
  emit();
  return new Promise((resolve) => {
    pendingResolve = resolve;
  });
}

export function finishCanvasTipCapture(dataUrl: string | null, expectedSessionId?: number): void {
  if (expectedSessionId !== undefined && expectedSessionId !== sessionId) {
    return;
  }
  const resolve = pendingResolve;
  pendingResolve = null;
  if (active) {
    sessionId += 1;
    active = false;
    emit();
  }
  resolve?.(dataUrl);
}

/**
 * Maps a box drawn in viewport space back to the document: the axis-aligned bounds of its four
 * corners under the inverse camera matrix, clamped to the canvas. `null` if it misses the canvas.
 */
export function viewportBoxToDocumentRect(
  box: { x0: number; y0: number; x1: number; y1: number },
  docToViewport: CanvasTransformMatrix,
  docSize: { width: number; height: number }
): { x: number; y: number; width: number; height: number } | null {
  const { a, b, c, d, e, f } = docToViewport;
  const det = a * d - b * c;
  if (!Number.isFinite(det) || Math.abs(det) < 1e-12) return null;
  const toDoc = (vx: number, vy: number) => {
    const px = vx - e;
    const py = vy - f;
    return { x: (d * px - c * py) / det, y: (-b * px + a * py) / det };
  };
  const corners = [
    toDoc(box.x0, box.y0),
    toDoc(box.x1, box.y0),
    toDoc(box.x0, box.y1),
    toDoc(box.x1, box.y1),
  ];
  // Small epsilon so rotation float noise (449.9999…) does not grow the box by a pixel.
  const EPS = 1e-6;
  const minX = Math.max(0, Math.floor(Math.min(...corners.map((p) => p.x)) + EPS));
  const minY = Math.max(0, Math.floor(Math.min(...corners.map((p) => p.y)) + EPS));
  const maxX = Math.min(docSize.width, Math.ceil(Math.max(...corners.map((p) => p.x)) - EPS));
  const maxY = Math.min(docSize.height, Math.ceil(Math.max(...corners.map((p) => p.y)) - EPS));
  if (maxX - minX < 2 || maxY - minY < 2) return null;
  return { x: minX, y: minY, width: maxX - minX, height: maxY - minY };
}
