import { BrushSettings } from '../types/editor';
import { getBuiltinBrushConfig } from './presetBrushes';
import { getPreloadedTipImage } from './brushStorage';

export interface TipOutline {
  path: string;
  viewBox: string;
  width: number;
  height: number;
}

// Memory cache to guarantee zero-latency synchronous access
const outlineCache = new Map<string, TipOutline>();
const MAX_CACHE_ENTRIES = 120;

/**
 * Resolves the active HTMLImageElement for a brush if one is already available synchronously.
 * Checks explicit images, preloaded data URLs, sub-tips, and built-in preset configs.
 */
export function resolveBrushTipImage(settings: Partial<BrushSettings>): HTMLImageElement | undefined {
  if (settings.customTipImage) return settings.customTipImage;

  if (settings.customTipDataUrl) {
    const preloaded = getPreloadedTipImage(settings.customTipDataUrl);
    if (preloaded) return preloaded;
  }

  if (settings.subTipImages && settings.subTipImages.length > 0 && settings.subTipImages[0]) {
    return settings.subTipImages[0];
  }

  const firstSubTipUrl = settings.subTips?.[0]?.dataUrl;
  if (firstSubTipUrl) {
    const preloadedSub = getPreloadedTipImage(firstSubTipUrl);
    if (preloadedSub) return preloadedSub;
  }

  if (settings.preset) {
    const builtin = getBuiltinBrushConfig(settings.preset);
    if (builtin) {
      const matchesBuiltinTip =
        !settings.customTipDataUrl ||
        settings.customTipDataUrl === builtin.customTipDataUrl ||
        settings.customTipDataUrl === builtin.subTips?.[0]?.dataUrl;
      if (matchesBuiltinTip) {
        if (builtin.customTipImage) return builtin.customTipImage;
        if (builtin.subTipImages && builtin.subTipImages.length > 0 && builtin.subTipImages[0]) {
          return builtin.subTipImages[0];
        }
        if (builtin.customTipDataUrl) {
          const preloadedBuiltin = getPreloadedTipImage(builtin.customTipDataUrl);
          if (preloadedBuiltin) return preloadedBuiltin;
        }
        const builtinSubUrl = builtin.subTips?.[0]?.dataUrl;
        if (builtinSubUrl) {
          const preloadedBuiltinSub = getPreloadedTipImage(builtinSubUrl);
          if (preloadedBuiltinSub) return preloadedBuiltinSub;
        }
      }
    }
  }

  return undefined;
}

/**
 * Resolves the active brush tip data URL (primary tip, first sub-tip, or built-in preset tip)
 * for asynchronous preloading when `resolveBrushTipImage` does not yet have a decoded image.
 */
export function resolveBrushTipDataUrl(settings: Partial<BrushSettings>): string | undefined {
  if (settings.customTipDataUrl) return settings.customTipDataUrl;
  const firstSubTipUrl = settings.subTips?.[0]?.dataUrl;
  if (firstSubTipUrl) return firstSubTipUrl;
  if (settings.preset) {
    const builtin = getBuiltinBrushConfig(settings.preset);
    if (builtin?.customTipDataUrl) return builtin.customTipDataUrl;
    if (builtin?.subTips?.[0]?.dataUrl) return builtin.subTips[0].dataUrl;
  }
  return undefined;
}

/**
 * Extracts and caches the vector SVG silhouette contour of a brush tip texture.
 * Uses adaptive thresholding and Marching Squares with RDP polygon reduction.
 */
interface TipMask {
  /** 1 where the tip leaves a visible mark, 0 elsewhere (gridW x gridH, row-major). */
  mask: Uint8Array;
  gridW: number;
  gridH: number;
}

/**
 * Rasterizes a brush tip onto a small grid and thresholds it exactly like the on-canvas outline,
 * so the DOM outline and the native GPU cursor silhouette always agree.
 */
function rasterizeTipMask(image: HTMLImageElement, maxGrid: number): TipMask | null {
  if (!image || !image.complete) return null;
  const w = image.naturalWidth || image.width;
  const h = image.naturalHeight || image.height;
  if (w <= 0 || h <= 0) return null;

  const maxDim = Math.max(w, h);
  const scale = maxDim > maxGrid ? maxGrid / maxDim : 1;
  const gridW = Math.max(8, Math.round(w * scale));
  const gridH = Math.max(8, Math.round(h * scale));

  if (typeof document === 'undefined') return null;
  const canvas = document.createElement('canvas');
  canvas.width = gridW;
  canvas.height = gridH;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  if (!ctx) return null;

  ctx.drawImage(image, 0, 0, gridW, gridH);
  const data = ctx.getImageData(0, 0, gridW, gridH).data;

  let hasAlpha = false;
  let maxAlpha = 0;
  for (let i = 0; i < data.length; i += 4) {
    const a = data[i + 3];
    if (a < 240) hasAlpha = true;
    if (a > maxAlpha) maxAlpha = a;
  }
  const alphaGrid = new Uint8Array(gridW * gridH);
  if (!hasAlpha) {
    let maxLumAlpha = 0;
    for (let i = 0, p = 0; i < data.length; i += 4, p++) {
      const lum = 0.299 * data[i] + 0.587 * data[i + 1] + 0.114 * data[i + 2];
      const a = Math.max(0, Math.min(255, Math.round(255 - lum)));
      alphaGrid[p] = a;
      if (a > maxLumAlpha) maxLumAlpha = a;
    }
    maxAlpha = maxLumAlpha;
  } else {
    for (let i = 3, p = 0; i < data.length; i += 4, p++) alphaGrid[p] = data[i];
  }
  if (maxAlpha < 10) return null;

  const threshold = Math.min(maxAlpha, Math.max(16, Math.round(maxAlpha * 0.15)));
  const mask = new Uint8Array(gridW * gridH);
  let count = 0;
  for (let p = 0; p < mask.length; p++) {
    if (alphaGrid[p] >= threshold) {
      mask[p] = 1;
      count++;
    }
  }
  return count > 0 ? { mask, gridW, gridH } : null;
}

/**
 * Drops isolated specks smaller than `minArea` texels (dust that would clutter the cursor)
 * and returns the number of remaining foreground texels.
 */
function removeTinyIslands(mask: Uint8Array, w: number, h: number, minArea: number): number {
  const seen = new Uint8Array(mask.length);
  const stack: number[] = [];
  const island: number[] = [];
  let kept = 0;
  for (let start = 0; start < mask.length; start++) {
    if (!mask[start] || seen[start]) continue;
    island.length = 0;
    stack.push(start);
    seen[start] = 1;
    while (stack.length > 0) {
      const p = stack.pop()!;
      island.push(p);
      const x = p % w;
      const y = (p - x) / w;
      if (x > 0 && mask[p - 1] && !seen[p - 1]) { seen[p - 1] = 1; stack.push(p - 1); }
      if (x < w - 1 && mask[p + 1] && !seen[p + 1]) { seen[p + 1] = 1; stack.push(p + 1); }
      if (y > 0 && mask[p - w] && !seen[p - w]) { seen[p - w] = 1; stack.push(p - w); }
      if (y < h - 1 && mask[p + w] && !seen[p + w]) { seen[p + w] = 1; stack.push(p + w); }
    }
    if (island.length < minArea) {
      for (let i = 0; i < island.length; i++) mask[island[i]] = 0;
    } else {
      kept += island.length;
    }
  }
  return kept;
}

function hashString(input: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return `${h.toString(16)}_${input.length}`;
}

const EDT_INF = 1e20;

/** Felzenszwalb–Huttenlocher 1D squared distance transform (in place via scratch buffers). */
function edt1d(f: Float64Array, n: number, d: Float64Array, v: Int32Array, z: Float64Array): void {
  let k = 0;
  v[0] = 0;
  z[0] = -EDT_INF;
  z[1] = EDT_INF;
  for (let q = 1; q < n; q++) {
    let s = (f[q] + q * q - (f[v[k]] + v[k] * v[k])) / (2 * q - 2 * v[k]);
    while (s <= z[k]) {
      k--;
      s = (f[q] + q * q - (f[v[k]] + v[k] * v[k])) / (2 * q - 2 * v[k]);
    }
    k++;
    v[k] = q;
    z[k] = s;
    z[k + 1] = EDT_INF;
  }
  k = 0;
  for (let q = 0; q < n; q++) {
    while (z[k + 1] < q) k++;
    const dq = q - v[k];
    d[q] = dq * dq + f[v[k]];
  }
}

/** Euclidean distance (in texels) from every cell to the nearest cell where `feature` is 1. */
function distanceToFeature(feature: Uint8Array, w: number, h: number): Float64Array {
  const grid = new Float64Array(w * h);
  for (let i = 0; i < grid.length; i++) grid[i] = feature[i] ? 0 : EDT_INF;
  const n = Math.max(w, h);
  const f = new Float64Array(n);
  const d = new Float64Array(n);
  const v = new Int32Array(n);
  const z = new Float64Array(n + 1);
  for (let x = 0; x < w; x++) {
    for (let y = 0; y < h; y++) f[y] = grid[y * w + x];
    edt1d(f, h, d, v, z);
    for (let y = 0; y < h; y++) grid[y * w + x] = d[y];
  }
  for (let y = 0; y < h; y++) {
    const row = y * w;
    for (let x = 0; x < w; x++) f[x] = grid[row + x];
    edt1d(f, w, d, v, z);
    for (let x = 0; x < w; x++) grid[row + x] = Math.sqrt(d[x]);
  }
  return grid;
}

/**
 * Brush-tip silhouette for the native GPU cursor: a signed distance field in texels
 * (negative inside, quantized `* 16`) with outside padding around the tip's own extent.
 */
export interface TipCursorShape {
  key: string;
  width: number;
  height: number;
  sdf: number[];
  /** Fraction of the field covered by the tip image itself, per axis. */
  contentScale: [number, number];
  /** Tip image aspect ratio (`height / width`). */
  aspect: number;
}

const cursorShapeCache = new Map<string, TipCursorShape | null>();
const CURSOR_SHAPE_GRID = 128;
const CURSOR_SHAPE_PAD = 6;

export function getBrushTipCursorShape(image: HTMLImageElement): TipCursorShape | null {
  if (!image || !image.complete) return null;
  const w = image.naturalWidth || image.width;
  const h = image.naturalHeight || image.height;
  if (w <= 0 || h <= 0) return null;
  const cacheKey = image.src || `${w}x${h}`;
  if (cursorShapeCache.has(cacheKey)) return cursorShapeCache.get(cacheKey)!;

  const tip = rasterizeTipMask(image, CURSOR_SHAPE_GRID);
  let shape: TipCursorShape | null = null;
  if (tip) {
    // Strip isolated micro-dust (< 4 texels) while guaranteeing fine spatter/stipple
    // tips never collapse to empty (which would fall back to a plain oval cursor).
    const rawMaskBackup = tip.mask.slice();
    const kept4 = removeTinyIslands(tip.mask, tip.gridW, tip.gridH, 4);
    if (kept4 === 0) {
      tip.mask.set(rawMaskBackup);
      const kept2 = removeTinyIslands(tip.mask, tip.gridW, tip.gridH, 2);
      if (kept2 === 0) {
        tip.mask.set(rawMaskBackup);
      }
    }
    const pad = CURSOR_SHAPE_PAD;
    const W = tip.gridW + pad * 2;
    const H = tip.gridH + pad * 2;
    const inside = new Uint8Array(W * H);
    let any = false;
    for (let y = 0; y < tip.gridH; y++) {
      for (let x = 0; x < tip.gridW; x++) {
        if (tip.mask[y * tip.gridW + x]) {
          inside[(y + pad) * W + x + pad] = 1;
          any = true;
        }
      }
    }
    if (any) {
      const outside = new Uint8Array(W * H);
      for (let i = 0; i < outside.length; i++) outside[i] = inside[i] ? 0 : 1;
      const toInside = distanceToFeature(inside, W, H);
      const toOutside = distanceToFeature(outside, W, H);
      const sdf = new Array<number>(W * H);
      for (let i = 0; i < sdf.length; i++) {
        // Cell centers sit half a texel from the silhouette boundary.
        const dist = inside[i] ? -(toOutside[i] - 0.5) : toInside[i] - 0.5;
        sdf[i] = Math.max(-32767, Math.min(32767, Math.round(dist * 16)));
      }
      shape = {
        key: `${hashString(cacheKey)}:${W}x${H}`,
        width: W,
        height: H,
        sdf,
        contentScale: [tip.gridW / W, tip.gridH / H],
        aspect: tip.gridH / tip.gridW,
      };
    }
  }

  if (cursorShapeCache.size >= MAX_CACHE_ENTRIES) {
    const firstKey = cursorShapeCache.keys().next().value;
    if (firstKey) cursorShapeCache.delete(firstKey);
  }
  cursorShapeCache.set(cacheKey, shape);
  return shape;
}

export function getBrushTipOutline(image: HTMLImageElement): TipOutline | null {
  if (!image || !image.complete) return null;

  const w = image.naturalWidth || image.width;
  const h = image.naturalHeight || image.height;
  if (w <= 0 || h <= 0) return null;

  const cacheKey = image.src || `${w}x${h}`;
  if (outlineCache.has(cacheKey)) {
    return outlineCache.get(cacheKey)!;
  }

  // Downsample to max 160px grid to guarantee sub-millisecond execution while preserving fine bristle details
  const maxDim = Math.max(w, h);
  const scale = maxDim > 160 ? 160 / maxDim : 1;
  const gridW = Math.max(8, Math.round(w * scale));
  const gridH = Math.max(8, Math.round(h * scale));

  const canvas = document.createElement('canvas');
  canvas.width = gridW;
  canvas.height = gridH;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  if (!ctx) return null;

  ctx.drawImage(image, 0, 0, gridW, gridH);
  const imgData = ctx.getImageData(0, 0, gridW, gridH);
  const data = imgData.data;

  // Check transparency vs opaque black-on-white
  let hasAlpha = false;
  let maxAlpha = 0;
  for (let i = 0; i < data.length; i += 4) {
    const a = data[i + 3];
    if (a < 240) hasAlpha = true;
    if (a > maxAlpha) maxAlpha = a;
  }

  const alphaGrid = new Uint8Array(gridW * gridH);
  if (!hasAlpha) {
    let maxLumAlpha = 0;
    for (let i = 0, p = 0; i < data.length; i += 4, p++) {
      const lum = 0.299 * data[i] + 0.587 * data[i + 1] + 0.114 * data[i + 2];
      const a = Math.max(0, Math.min(255, Math.round(255 - lum)));
      alphaGrid[p] = a;
      if (a > maxLumAlpha) maxLumAlpha = a;
    }
    maxAlpha = maxLumAlpha;
  } else {
    for (let i = 3, p = 0; i < data.length; i += 4, p++) {
      alphaGrid[p] = data[i];
    }
  }

  if (maxAlpha < 10) return null;

  // Adaptive thresholding: captures faint bristle marks while ignoring low noise
  const threshold = Math.min(maxAlpha, Math.max(16, Math.round(maxAlpha * 0.15)));

  const padW = gridW + 2;
  const padH = gridH + 2;
  const grid = new Uint8Array(padW * padH);

  let opaqueCount = 0;
  for (let y = 0; y < gridH; y++) {
    const rowOffset = (y + 1) * padW + 1;
    const imgOffset = y * gridW;
    for (let x = 0; x < gridW; x++) {
      if (alphaGrid[imgOffset + x] >= threshold) {
        grid[rowOffset + x] = 1;
        opaqueCount++;
      }
    }
  }

  if (opaqueCount === 0) return null;

  // Marching Squares contour segment generation
  const segments: [[number, number], [number, number]][] = [];

  for (let cy = 0; cy < padH - 1; cy++) {
    const row0 = cy * padW;
    const row1 = (cy + 1) * padW;
    for (let cx = 0; cx < padW - 1; cx++) {
      const tl = grid[row0 + cx];
      const tr = grid[row0 + cx + 1];
      const br = grid[row1 + cx + 1];
      const bl = grid[row1 + cx];

      const mask = (tl << 3) | (tr << 2) | (br << 1) | bl;
      if (mask === 0 || mask === 15) continue;

      const p0: [number, number] = [2 * cx + 1, 2 * cy];
      const p1: [number, number] = [2 * cx + 2, 2 * cy + 1];
      const p2: [number, number] = [2 * cx + 1, 2 * cy + 2];
      const p3: [number, number] = [2 * cx, 2 * cy + 1];

      switch (mask) {
        case 1: segments.push([p3, p2]); break;
        case 2: segments.push([p2, p1]); break;
        case 3: segments.push([p3, p1]); break;
        case 4: segments.push([p1, p0]); break;
        case 5: segments.push([p3, p0], [p2, p1]); break;
        case 6: segments.push([p2, p0]); break;
        case 7: segments.push([p3, p0]); break;
        case 8: segments.push([p0, p3]); break;
        case 9: segments.push([p0, p2]); break;
        case 10: segments.push([p0, p1], [p2, p3]); break;
        case 11: segments.push([p0, p1]); break;
        case 12: segments.push([p1, p3]); break;
        case 13: segments.push([p1, p2]); break;
        case 14: segments.push([p2, p3]); break;
      }
    }
  }

  // Build vertex adjacency map
  const adj = new Map<number, { pt: [number, number]; neighbors: number[] }>();
  function addEdge(a: [number, number], b: [number, number]) {
    const ka = (a[0] << 16) | a[1];
    const kb = (b[0] << 16) | b[1];
    let na = adj.get(ka);
    if (!na) { na = { pt: a, neighbors: [] }; adj.set(ka, na); }
    let nb = adj.get(kb);
    if (!nb) { nb = { pt: b, neighbors: [] }; adj.set(kb, nb); }
    na.neighbors.push(kb);
    nb.neighbors.push(ka);
  }

  for (let i = 0; i < segments.length; i++) {
    addEdge(segments[i][0], segments[i][1]);
  }

  const visitedEdges = new Set<string>();
  function edgeKey(u: number, v: number): string {
    return u < v ? `${u}_${v}` : `${v}_${u}`;
  }

  const loops: { x: number; y: number }[][] = [];
  const fallbackLoops: { x: number; y: number }[][] = [];

  for (const [startK, node] of adj.entries()) {
    for (let ni = 0; ni < node.neighbors.length; ni++) {
      const nextK = node.neighbors[ni];
      const eK = edgeKey(startK, nextK);
      if (visitedEdges.has(eK)) continue;

      const loop: [number, number][] = [node.pt];
      visitedEdges.add(eK);
      let prevK = startK;
      let currK = nextK;

      while (currK !== startK) {
        const currNode = adj.get(currK);
        if (!currNode) break;
        loop.push(currNode.pt);
        let foundNext: number | null = null;
        for (let j = 0; j < currNode.neighbors.length; j++) {
          const nK = currNode.neighbors[j];
          if (nK === prevK) continue;
          const neK = edgeKey(currK, nK);
          if (!visitedEdges.has(neK)) {
            foundNext = nK;
            visitedEdges.add(neK);
            break;
          }
        }
        if (foundNext === null) break;
        prevK = currK;
        currK = foundNext;
      }

      if (loop.length >= 4) {
        // Map back to unpadded image grid coordinates
        const floatLoop = loop.map(p => ({
          x: p[0] * 0.5 - 1,
          y: p[1] * 0.5 - 1,
        }));

        // Shoelace polygon area: filter out negligible micro-noise (< 3px² area)
        let area = 0;
        for (let i = 0; i < floatLoop.length; i++) {
          const next = (i + 1) % floatLoop.length;
          area += floatLoop[i].x * floatLoop[next].y - floatLoop[next].x * floatLoop[i].y;
        }
        const absArea = Math.abs(area) * 0.5;
        if (absArea >= 3) {
          loops.push(floatLoop);
        } else if (absArea >= 0.5) {
          fallbackLoops.push(floatLoop);
        }
      }
    }
  }

  const selectedLoops = loops.length > 0 ? loops : fallbackLoops;
  if (selectedLoops.length === 0) return null;

  // Simplify and generate SVG path
  const pathParts: string[] = [];
  for (let l = 0; l < selectedLoops.length; l++) {
    const rawLoop = selectedLoops[l];
    let simplified = simplifyLoop(rawLoop, 0.65);
    if (simplified.length < 3) {
      simplified = simplifyLoop(rawLoop, 0.2);
    }
    if (simplified.length < 3) {
      simplified = rawLoop;
    }
    if (simplified.length < 3) continue;

    let part = `M ${simplified[0].x.toFixed(1)} ${simplified[0].y.toFixed(1)}`;
    for (let p = 1; p < simplified.length; p++) {
      part += ` L ${simplified[p].x.toFixed(1)} ${simplified[p].y.toFixed(1)}`;
    }
    part += ' Z';
    pathParts.push(part);
  }

  if (pathParts.length === 0) return null;

  const result: TipOutline = {
    path: pathParts.join(' '),
    viewBox: `0 0 ${gridW} ${gridH}`,
    width: gridW,
    height: gridH,
  };

  if (outlineCache.size >= MAX_CACHE_ENTRIES) {
    const firstKey = outlineCache.keys().next().value;
    if (firstKey) outlineCache.delete(firstKey);
  }
  outlineCache.set(cacheKey, result);

  return result;
}

function simplifyLoop(points: { x: number; y: number }[], epsilon: number): { x: number; y: number }[] {
  if (points.length <= 3) return points;
  return rdp(points, 0, points.length - 1, epsilon);
}

function rdp(
  points: { x: number; y: number }[],
  start: number,
  end: number,
  epsilon: number
): { x: number; y: number }[] {
  if (end <= start + 1) return [points[start], points[end]];

  let maxDist = 0;
  let index = start;
  const p1 = points[start];
  const p2 = points[end];
  const dx = p2.x - p1.x;
  const dy = p2.y - p1.y;
  const lenSq = dx * dx + dy * dy;

  for (let i = start + 1; i < end; i++) {
    const p = points[i];
    let dist: number;
    if (lenSq === 0) {
      dist = Math.hypot(p.x - p1.x, p.y - p1.y);
    } else {
      const t = Math.max(0, Math.min(1, ((p.x - p1.x) * dx + (p.y - p1.y) * dy) / lenSq));
      dist = Math.hypot(p.x - (p1.x + t * dx), p.y - (p1.y + t * dy));
    }
    if (dist > maxDist) {
      maxDist = dist;
      index = i;
    }
  }

  if (maxDist > epsilon) {
    const left = rdp(points, start, index, epsilon);
    const right = rdp(points, index, end, epsilon);
    return left.slice(0, -1).concat(right);
  }
  return [points[start], points[end]];
}

export function clearTipOutlineCache() {
  outlineCache.clear();
  cursorShapeCache.clear();
}
