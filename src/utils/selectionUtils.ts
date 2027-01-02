/**
 * Lightweight Pure-TS Selection Metadata & Hit-Test Utilities (Phase 6 Native Rust Engine).
 *
 * All sparse `R8Unorm` selection masks, Magic Wand, Select Pen/Eraser, expand/contract/feather,
 * clipboard cut/copy/paste, floating pixels, and animated GPU marching ants execute natively
 * inside `crates/ink-engine/src/selection/` with ZERO WebView2 `<canvas>` backing stores.
 */

import type { CanvasSelection } from '../types/editor';
import type { NativeSelectionMetaSnapshot } from './nativeEngineBridge';

export interface SelectionTileSnapshot {
  format: 'monochrome-1bit' | 'grayscale-8bit' | 'color-32bit';
  tiles: Array<{ tileX: number; tileY: number; format: 'monochrome-1bit' | 'grayscale-8bit' | 'color-32bit'; data: Uint8Array }>;
  bounds: { x: number; y: number; width: number; height: number };
}

export function isPointInPolygon(
  px: number,
  py: number,
  polygon: Array<{ x: number; y: number }>
): boolean {
  if (polygon.length < 3) return false;
  let inside = false;
  for (let i = 0, j = polygon.length - 1; i < polygon.length; j = i++) {
    const xi = polygon[i].x;
    const yi = polygon[i].y;
    const xj = polygon[j].x;
    const yj = polygon[j].y;
    const intersect = yi > py !== yj > py && px < ((xj - xi) * (py - yi)) / (yj - yi) + xi;
    if (intersect) inside = !inside;
  }
  return inside;
}

export function isPointInSelection(
  x: number,
  y: number,
  selection: CanvasSelection | null
): boolean {
  if (!selection) return false;
  if (selection.floating) {
    const fx = selection.floating.x;
    const fy = selection.floating.y;
    const fw = selection.floating.width ?? selection.bounds.width;
    const fh = selection.floating.height ?? selection.bounds.height;
    return x >= fx && x <= fx + fw && y >= fy && y <= fy + fh;
  }
  const b = selection.bounds;
  if (x < b.x || x > b.x + b.width || y < b.y || y > b.y + b.height) {
    return false;
  }
  if (selection.type === 'lasso' && selection.polygon) {
    return isPointInPolygon(x, y, selection.polygon);
  }
  return true;
}

/** Screen-space grab half-width around the marching ants border for dragging the selection outline. */
export const SELECTION_BORDER_HIT_RADIUS_CSS = 6;

/** Converts the screen-space border grab radius into clamped document pixels for the current zoom. */
export function computeSelectionBorderHitRadiusDoc(zoom: number): number {
  const safeZoom = Number.isFinite(zoom) && zoom > 0.05 ? zoom : 0.05;
  return Math.max(1, Math.min(64, Math.ceil(SELECTION_BORDER_HIT_RADIUS_CSS / safeZoom)));
}

/** Fast bounding-box pre-filter expanded by `radiusDoc + 1` so points just outside the ants qualify. */
export function isPointNearSelectionBounds(
  x: number,
  y: number,
  selection: CanvasSelection | null,
  radiusDoc: number
): boolean {
  if (!selection) return false;
  const pad = Math.max(1, radiusDoc) + 1;
  const b = selection.bounds;
  return (
    x >= b.x - pad &&
    x <= b.x + b.width + pad &&
    y >= b.y - pad &&
    y <= b.y + b.height + pad
  );
}

function pointToSegmentDistSq(
  px: number,
  py: number,
  ax: number,
  ay: number,
  bx: number,
  by: number
): number {
  const dx = bx - ax;
  const dy = by - ay;
  const lenSq = dx * dx + dy * dy;
  if (lenSq <= 1e-9) {
    const ox = px - ax;
    const oy = py - ay;
    return ox * ox + oy * oy;
  }
  const t = Math.max(0, Math.min(1, ((px - ax) * dx + (py - ay) * dy) / lenSq));
  const cx = ax + t * dx;
  const cy = ay + t * dy;
  const ox = px - cx;
  const oy = py - cy;
  return ox * ox + oy * oy;
}

/**
 * Pure-TS border hit-test used when the native Rust engine is inactive (e.g. unit tests).
 * Matches Rust's `hit_test_border` for rectangular and polygon lasso selections.
 */
export function isPointOnSelectionBorder(
  x: number,
  y: number,
  selection: CanvasSelection | null,
  radiusDoc: number
): boolean {
  if (!selection) return false;
  const r = Math.max(1, radiusDoc);
  const b = selection.bounds;
  if (b.width <= 0 || b.height <= 0) return false;
  if (selection.type === 'lasso' && selection.polygon && selection.polygon.length >= 3) {
    if (!isPointNearSelectionBounds(x, y, selection, r)) return false;
    const r2 = r * r;
    const poly = selection.polygon;
    for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
      if (pointToSegmentDistSq(x, y, poly[j].x, poly[j].y, poly[i].x, poly[i].y) <= r2) {
        return true;
      }
    }
    return false;
  }
  const inOuter =
    x >= b.x - r && x <= b.x + b.width + r && y >= b.y - r && y <= b.y + b.height + r;
  if (!inOuter) return false;
  const strictlyInside =
    x > b.x + r && x < b.x + b.width - r && y > b.y + r && y < b.y + b.height - r;
  return !strictlyInside;
}

/**
 * Closest two freehand lasso points may be, in canvas pixels. Kept below one pixel so curves stay
 * smooth when zoomed in, where a canvas pixel covers many screen pixels.
 */
export const LASSO_MIN_SPACING_PX = 0.5;

export function computePolygonBounds(
  polygon: Array<{ x: number; y: number }>
): { x: number; y: number; width: number; height: number } {
  if (polygon.length === 0) return { x: 0, y: 0, width: 0, height: 0 };
  let minX = polygon[0].x;
  let maxX = polygon[0].x;
  let minY = polygon[0].y;
  let maxY = polygon[0].y;
  for (let i = 1; i < polygon.length; i++) {
    const p = polygon[i];
    if (p.x < minX) minX = p.x;
    if (p.x > maxX) maxX = p.x;
    if (p.y < minY) minY = p.y;
    if (p.y > maxY) maxY = p.y;
  }
  return {
    x: Math.floor(minX),
    y: Math.floor(minY),
    width: Math.max(1, Math.ceil(maxX - minX)),
    height: Math.max(1, Math.ceil(maxY - minY)),
  };
}

export function selectionMetaToCanvasSelection(
  meta: NativeSelectionMetaSnapshot | null | undefined
): CanvasSelection | null {
  if (!meta || !meta.active || meta.bounds.width <= 0 || meta.bounds.height <= 0) {
    return null;
  }
  return {
    type: 'mask',
    bounds: {
      x: meta.bounds.x,
      y: meta.bounds.y,
      width: meta.bounds.width,
      height: meta.bounds.height,
    },
    nativeVersion: meta.version,
    floating: meta.hasFloating
      ? {
          x: meta.floatingX ?? meta.bounds.x,
          y: meta.floatingY ?? meta.bounds.y,
          width: meta.floatingWidth ?? meta.bounds.width,
          height: meta.floatingHeight ?? meta.bounds.height,
          origX: meta.floatingX ?? meta.bounds.x,
          origY: meta.floatingY ?? meta.bounds.y,
          layerId: meta.floatingLayerId ?? '',
        }
      : null,
  };
}

export function cloneSelectionForHistory(
  selection: CanvasSelection | null
): CanvasSelection | null {
  if (!selection) return null;
  return {
    type: selection.type,
    bounds: { ...selection.bounds },
    polygon: selection.polygon ? selection.polygon.map((p) => ({ x: p.x, y: p.y })) : undefined,
    nativeVersion: selection.nativeVersion,
    floating: null,
  };
}

export function areSelectionsEqualForHistory(
  a: CanvasSelection | null,
  b: CanvasSelection | null
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.type === b.type &&
    a.nativeVersion === b.nativeVersion &&
    a.bounds.x === b.bounds.x &&
    a.bounds.y === b.bounds.y &&
    a.bounds.width === b.bounds.width &&
    a.bounds.height === b.bounds.height
  );
}
