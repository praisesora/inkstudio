import type { LiquifyMode } from '../types/editor';

type Point = readonly [number, number];

export const LIQUIFY_ICON_NAMES: Record<LiquifyMode, string> = {
  push: 'LiquifyPush',
  expand: 'LiquifyExpand',
  pinch: 'LiquifyPinch',
  'push-left': 'LiquifyPushLeft',
  'push-right': 'LiquifyPushRight',
  'twirl-cw': 'LiquifyTwirlCw',
  'twirl-ccw': 'LiquifyTwirlCcw',
  reconstruct: 'LiquifyReconstruct',
};

/** Where the mode moves a point of the grid. The center is 0, the ends of the lines are at 10. */
function warp(mode: LiquifyMode, [x, y]: Point): Point {
  const weight = Math.max(0, 1 - (x * x + y * y) / 196) ** 2;
  switch (mode) {
    // The brush goes up: Push takes the lines along, the other two move them to its side
    case 'push':
      return [x, y - 5 * weight];
    case 'push-left':
      return [x - 5 * weight, y];
    case 'push-right':
      return [x + 5 * weight, y];
    case 'expand':
      return [x * (1 + 0.6 * weight), y * (1 + 0.6 * weight)];
    case 'pinch':
      return [x * (1 - 0.7 * weight), y * (1 - 0.7 * weight)];
    case 'twirl-cw':
    case 'twirl-ccw': {
      const angle = (mode === 'twirl-cw' ? 1 : -1) * 1.25 * weight;
      const [c, s] = [Math.cos(angle), Math.sin(angle)];
      return [x * c - y * s, x * s + y * c];
    }
    case 'reconstruct': {
      // Still crooked on the left, straight again on the right
      const crooked = Math.min(1, Math.max(0, -x / 4)) * (1 - (x * x) / 100) * (1 - (y * y) / 100);
      const wave = (v: number) => 4.8 * Math.sin((v * Math.PI) / 10) * crooked;
      return [x + wave(y), y - wave(x)];
    }
  }
}

/** Smooth curve through the points, as cubic Béziers. */
function curve(points: readonly Point[]): string {
  const at = (i: number) => points[Math.min(points.length - 1, Math.max(0, i))];
  const text = (x: number, y: number) => `${+x.toFixed(2)} ${+y.toFixed(2)}`;
  let path = `M${text(...points[0])}`;
  for (let i = 0; i < points.length - 1; i++) {
    const [p0, p1, p2, p3] = [at(i - 1), at(i), at(i + 1), at(i + 2)];
    path += `C${text(p1[0] + (p2[0] - p0[0]) / 6, p1[1] + (p2[1] - p0[1]) / 6)} ${text(
      p2[0] - (p3[0] - p1[0]) / 6,
      p2[1] - (p3[1] - p1[1]) / 6
    )} ${text(...p2)}`;
  }
  return path;
}

/**
 * The grid of the Frame icon, two lines across two others, as a mode of Liquify leaves it. `size`
 * is the one of the icon and `line` the distance of the lines from its center.
 */
export function liquifyGridPaths(mode: LiquifyMode, size: number, line: number) {
  const scale = size / 24;
  const offset = line / scale;
  const place = (point: Point): Point => {
    const [x, y] = warp(mode, point);
    return [(x + 12) * scale, (y + 12) * scale];
  };
  const steps = [-10, -7.5, -5, -2.5, 0, 2.5, 5, 7.5, 10];
  const lines = [-offset, offset].flatMap((at) => [
    curve(steps.map((s) => place([s, at]))),
    curve(steps.map((s) => place([at, s]))),
  ]);
  const sides = [-1, -0.5, 0, 0.5].map((s) => s * offset);
  const cell = [
    ...sides.map((s): Point => [s, -offset]),
    ...sides.map((s): Point => [offset, s]),
    ...sides.map((s): Point => [-s, offset]),
    ...sides.map((s): Point => [-offset, -s]),
  ].map(place);
  return { lines: lines.join(''), cell: `${curve([...cell, cell[0]])}z` };
}

/** Artwork of every mode for an icon pack. */
export function liquifyArt(
  draw: (paths: ReturnType<typeof liquifyGridPaths>) => string,
  size: number,
  line: number
): Record<string, string> {
  return Object.fromEntries(
    (Object.keys(LIQUIFY_ICON_NAMES) as LiquifyMode[]).map((mode) => [
      LIQUIFY_ICON_NAMES[mode],
      draw(liquifyGridPaths(mode, size, line)),
    ])
  );
}
