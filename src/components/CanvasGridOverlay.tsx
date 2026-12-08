import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  CAMERA_CHANGE_EVENT,
  CameraTransformState,
  CanvasNavigationHandle,
} from '../hooks/useCanvasNavigation';
import { getCanvasToViewportMatrix } from '../utils/canvasUtils';
import { CanvasDimensions } from '../types/editor';
import {
  CanvasGridSettings,
  computeCanvasGridLines,
  readCanvasGrid,
  subscribeCanvasGrid,
} from '../utils/canvasGrid';

export interface CanvasGridOverlayProps {
  dimensions: CanvasDimensions;
  livePan: { x: number; y: number };
  liveZoom: number;
  liveRotation: number;
  liveFlipX: boolean;
  liveFlipY: boolean;
  navigation?: CanvasNavigationHandle | null;
}

/** Minimum on-screen spacing (px) before minor grid lines are faded out to avoid moiré noise. */
const MINOR_MIN_SCREEN_SPACING = 6;

/**
 * Non-destructive canvas grid guide drawn in document space (CSP `View > Grid`).
 * Follows pan/zoom/rotate/flip without React re-renders via the shared camera subscription.
 */
export const CanvasGridOverlay: React.FC<CanvasGridOverlayProps> = React.memo(
  ({ dimensions, livePan, liveZoom, liveRotation, liveFlipX, liveFlipY, navigation }) => {
    const [grid, setGrid] = useState<CanvasGridSettings>(readCanvasGrid);
    const groupRef = useRef<SVGGElement>(null);
    const majorRef = useRef<SVGPathElement>(null);
    const minorRef = useRef<SVGPathElement>(null);
    const dimsRef = useRef(dimensions);
    dimsRef.current = dimensions;
    const gridRef = useRef(grid);
    gridRef.current = grid;

    useEffect(() => subscribeCanvasGrid(setGrid), []);

    const applyCamera = useCallback((cam: CameraTransformState) => {
      const m = getCanvasToViewportMatrix(
        cam.pan,
        cam.zoom,
        cam.rotation,
        dimsRef.current,
        1,
        1,
        cam.flipX,
        cam.flipY
      );
      groupRef.current?.setAttribute('transform', `matrix(${m.a} ${m.b} ${m.c} ${m.d} ${m.e} ${m.f})`);
      const isRotated = Math.abs(cam.rotation % 90) > 0.01;
      const shapeRendering = isRotated ? 'geometricPrecision' : 'crispEdges';
      majorRef.current?.setAttribute('shape-rendering', shapeRendering);
      if (minorRef.current) {
        minorRef.current.setAttribute('shape-rendering', shapeRendering);
        const g = gridRef.current;
        const maxDim = Math.max(dimsRef.current.width, dimsRef.current.height);
        let effStep = g.size;
        while (maxDim / effStep > 600) effStep *= 2;
        const minorScreen = (effStep / Math.max(1, g.subdivisions)) * Math.max(0.0001, cam.zoom);
        minorRef.current.style.display = minorScreen < MINOR_MIN_SCREEN_SPACING ? 'none' : '';
      }
    }, []);

    useLayoutEffect(() => {
      if (!grid.enabled) return;
      applyCamera(
        navigation
          ? navigation.getCameraState()
          : { pan: livePan, zoom: liveZoom, rotation: liveRotation, flipX: liveFlipX, flipY: liveFlipY }
      );
    }, [
      grid,
      dimensions.width,
      dimensions.height,
      navigation,
      livePan.x,
      livePan.y,
      liveZoom,
      liveRotation,
      liveFlipX,
      liveFlipY,
      applyCamera,
    ]);

    useEffect(() => {
      if (!grid.enabled) return;
      const cleanups: Array<() => void> = [];
      if (navigation && typeof navigation.subscribeCamera === 'function') {
        cleanups.push(navigation.subscribeCamera(applyCamera));
      }
      const handleCamera = (ev: Event) => {
        const detail = (ev as CustomEvent<CameraTransformState>).detail;
        if (detail) applyCamera(detail);
      };
      window.addEventListener(CAMERA_CHANGE_EVENT, handleCamera);
      cleanups.push(() => window.removeEventListener(CAMERA_CHANGE_EVENT, handleCamera));
      return () => {
        for (const fn of cleanups) fn();
      };
    }, [grid.enabled, navigation, applyCamera]);

    const paths = useMemo(() => {
      if (!grid.enabled) return null;
      const w = dimensions.width;
      const h = dimensions.height;
      const xs = computeCanvasGridLines(w, grid.size, grid.subdivisions);
      const ys = computeCanvasGridLines(h, grid.size, grid.subdivisions);
      const build = (vx: number[], hy: number[]) =>
        vx.map((x) => `M${x} 0V${h}`).join('') + hy.map((y) => `M0 ${y}H${w}`).join('');
      return {
        major: build(xs.major, ys.major) + `M0 0H${w}V${h}H0Z`,
        minor: build(xs.minor, ys.minor),
      };
    }, [grid.enabled, grid.size, grid.subdivisions, dimensions.width, dimensions.height]);

    if (!grid.enabled || !paths) return null;

    return (
      <svg
        data-testid="canvas-grid-overlay"
        aria-hidden="true"
        className="pointer-events-none absolute inset-0 z-[24] w-full h-full overflow-hidden select-none"
        style={{ opacity: grid.opacity }}
      >
        <g ref={groupRef}>
          {paths.minor && (
            <path
              ref={minorRef}
              d={paths.minor}
              fill="none"
              stroke="rgba(56, 132, 255, 0.45)"
              strokeWidth={1}
              vectorEffect="non-scaling-stroke"
              shapeRendering="crispEdges"
            />
          )}
          <path
            ref={majorRef}
            d={paths.major}
            fill="none"
            stroke="rgba(56, 132, 255, 0.95)"
            strokeWidth={1}
            vectorEffect="non-scaling-stroke"
            shapeRendering="crispEdges"
          />
        </g>
      </svg>
    );
  }
);

CanvasGridOverlay.displayName = 'CanvasGridOverlay';
