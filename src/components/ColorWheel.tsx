import React, { useState, useRef, useEffect, useCallback, useMemo } from 'react';
import { Play, Square } from 'lucide-react';
import { ToolType, CanvasColorMode } from '../types/editor';
import {
  hsvToRgb,
  hexToHsv,
  hsvToHex,
  enforceColorMode,
  HSV,
  RGB,
} from '../utils/colorUtils';
import { safeLocalStorageGetItem, safeLocalStorageSetItem } from '../utils/safeStorage';
import { acquireWorkspaceInteractionLock } from '../utils/workspacePointerGuard';
import { useI18n } from '../i18n';
import { getEffectivePhysicalDpr } from '../utils/interfaceScale';

export const COLOR_WHEEL_MODE_STORAGE_KEY = 'ink_color_wheel_mode';

export interface ColorWheelProps {
  primaryColor: string;
  secondaryColor: string;
  onPrimaryColorChange: (color: string, commit?: boolean) => void;
  onSecondaryColorChange: (color: string, commit?: boolean) => void;
  onSwapColors: () => void;
  colorMode?: CanvasColorMode;
  currentTool?: ToolType;
  onSelectTool?: (tool: ToolType) => void;
  recentColors?: string[];
  containerWidth?: number;
  containerHeight?: number;
  activeTarget?: 'primary' | 'secondary';
  onActiveTargetChange?: (target: 'primary' | 'secondary') => void;
  hideHeader?: boolean;
}

const HUE_OFFSET = -135;

export interface Point2D {
  x: number;
  y: number;
}

/**
 * Normalizes a hue angle strictly into `[0, 360)` (never `360`), with optional 15° Shift-snap.
 */
export function normalizeHueDegrees(rawDeg: number, snap15 = false): number {
  let normalized = ((rawDeg % 360) + 360) % 360;
  normalized = snap15 ? Math.round(normalized / 15) * 15 : Math.round(normalized);
  normalized = ((normalized % 360) + 360) % 360;
  return normalized >= 360 || normalized < 0 || Object.is(normalized, -0) ? 0 : normalized;
}

export function getTriangleVertices(
  cx: number,
  cy: number,
  rTri: number,
  hueDeg: number
): { pTip: Point2D; pWhite: Point2D; pBlack: Point2D } {
  const tipAngle = ((hueDeg + HUE_OFFSET) * Math.PI) / 180;
  return {
    pTip: { x: cx + rTri * Math.cos(tipAngle), y: cy + rTri * Math.sin(tipAngle) },
    pWhite: {
      x: cx + rTri * Math.cos(tipAngle + (2 * Math.PI) / 3),
      y: cy + rTri * Math.sin(tipAngle + (2 * Math.PI) / 3),
    },
    pBlack: {
      x: cx + rTri * Math.cos(tipAngle - (2 * Math.PI) / 3),
      y: cy + rTri * Math.sin(tipAngle - (2 * Math.PI) / 3),
    },
  };
}

/**
 * Exact barycentric RGB evaluation for the HSV color triangle:
 * `RGB(h, s, v) = (s*v)*PureHue + ((1-s)*v)*White + (1-v)*Black = wA*PureHue + wB*255`.
 * Produces exact neutral grays (`R = G = B`) along the White–Black edge with 0% chroma bleed.
 */
export function computeTriangleBarycentricRgb(
  px: number,
  py: number,
  pTip: Point2D,
  pWhite: Point2D,
  pBlack: Point2D,
  pureRgb: RGB
): { r: number; g: number; b: number; wA: number; wB: number; wC: number } {
  const det =
    (pWhite.y - pBlack.y) * (pTip.x - pBlack.x) +
    (pBlack.x - pWhite.x) * (pTip.y - pBlack.y);
  const wA =
    ((pWhite.y - pBlack.y) * (px - pBlack.x) + (pBlack.x - pWhite.x) * (py - pBlack.y)) / det;
  const wB =
    ((pBlack.y - pTip.y) * (px - pBlack.x) + (pTip.x - pBlack.x) * (py - pBlack.y)) / det;
  const wC = 1 - wA - wB;

  let cA = Math.max(0, wA);
  let cB = Math.max(0, wB);
  const cC = Math.max(0, wC);
  const sum = cA + cB + cC;
  if (sum > 0) {
    cA /= sum;
    cB /= sum;
  }

  return {
    r: Math.max(0, Math.min(255, Math.round(cA * pureRgb.r + cB * 255))),
    g: Math.max(0, Math.min(255, Math.round(cA * pureRgb.g + cB * 255))),
    b: Math.max(0, Math.min(255, Math.round(cA * pureRgb.b + cB * 255))),
    wA,
    wB,
    wC,
  };
}

export const ColorWheel: React.FC<ColorWheelProps> = ({
  primaryColor,
  secondaryColor,
  onPrimaryColorChange,
  onSecondaryColorChange,
  colorMode = 'color',
  containerWidth = 180,
  containerHeight,
  activeTarget: controlledActiveTarget,
}) => {
  const { t } = useI18n();
  const activeTarget = controlledActiveTarget ?? 'primary';
  const [wheelMode, setWheelModeState] = useState<'square' | 'triangle'>(() => {
    const saved = safeLocalStorageGetItem(COLOR_WHEEL_MODE_STORAGE_KEY);
    return saved === 'triangle' ? 'triangle' : 'square';
  });
  const setWheelMode = useCallback((updater: 'square' | 'triangle' | ((prev: 'square' | 'triangle') => 'square' | 'triangle')) => {
    setWheelModeState((prev) => {
      const next = typeof updater === 'function' ? updater(prev) : updater;
      safeLocalStorageSetItem(COLOR_WHEEL_MODE_STORAGE_KEY, next, 'color wheel mode');
      return next;
    });
  }, []);
  const activeColor = activeTarget === 'primary' ? primaryColor : secondaryColor;

  const [hsv, setHsv] = useState<HSV>(() => {
    const parsed = hexToHsv(activeColor);
    return { ...parsed, h: normalizeHueDegrees(parsed.h) };
  });
  const latestHsvRef = useRef<HSV>(hsv);
  latestHsvRef.current = hsv;

  const [isDragging, setIsDragging] = useState<'hue' | 'sv' | null>(null);
  const isDraggingRef = useRef<'hue' | 'sv' | null>(null);
  isDraggingRef.current = isDragging;
  const activePointerIdRef = useRef<number | null>(null);
  const lockReleaseRef = useRef<(() => void) | null>(null);

  const ringCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const triangleImageDataRef = useRef<{ width: number; height: number; data: ImageData } | null>(
    null
  );

  const releaseInteractionLock = useCallback(() => {
    if (lockReleaseRef.current) {
      const release = lockReleaseRef.current;
      lockReleaseRef.current = null;
      release();
    }
  }, []);

  // Unconditionally release workspace lock on unmount
  useEffect(() => {
    return () => {
      releaseInteractionLock();
    };
  }, [releaseInteractionLock]);

  useEffect(() => {
    if (isDraggingRef.current) return;
    const currentHex = hsvToHex(hsv.h, hsv.s, hsv.v);
    if (currentHex.toLowerCase() !== activeColor.toLowerCase()) {
      const parsed = hexToHsv(activeColor);
      if (parsed.s > 0.02 && parsed.v > 0.02) {
        setHsv({ ...parsed, h: normalizeHueDegrees(parsed.h) });
      } else {
        setHsv((prev) => ({ h: prev.h, s: parsed.s, v: parsed.v }));
      }
    }
  }, [activeColor, hsv.h, hsv.s, hsv.v]);

  const [measuredSize, setMeasuredSize] = useState<{ width: number; height: number }>({
    width: containerWidth,
    height: containerHeight || 150,
  });

  useEffect(() => {
    const el = containerRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const { width: w, height: h } = entry.contentRect;
        if (w > 0 && h > 0) {
          setMeasuredSize({ width: Math.round(w), height: Math.round(h) });
        }
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const wheelSize = useMemo(() => {
    const availW = Math.max(72, measuredSize.width - 12);
    const availH = Math.max(72, measuredSize.height - 8);
    return Math.min(200, Math.round(Math.min(availW, availH)));
  }, [measuredSize.width, measuredSize.height]);

  const cx = wheelSize / 2;
  const cy = wheelSize / 2;
  const outerRadius = Math.max(20, wheelSize / 2 - 4);
  const ringThickness = Math.max(11, Math.round(wheelSize * 0.1));
  const innerRadius = outerRadius - ringThickness;
  const squareSize = Math.max(10, Math.floor((innerRadius - 5) * Math.SQRT2));
  const sqX = cx - squareSize / 2;
  const sqY = cy - squareSize / 2;

  const dpr = getEffectivePhysicalDpr();

  const handleColorChange = useCallback(
    (newHsv: HSV, commitToRecent = false) => {
      const safeHsv: HSV = {
        h: normalizeHueDegrees(newHsv.h),
        s: Math.max(0, Math.min(1, newHsv.s)),
        v: Math.max(0, Math.min(1, newHsv.v)),
      };
      latestHsvRef.current = safeHsv;
      setHsv(safeHsv);
      let hex = hsvToHex(safeHsv.h, safeHsv.s, safeHsv.v);
      if (colorMode && colorMode !== 'color') {
        hex = enforceColorMode(hex, colorMode);
      }
      if (activeTarget === 'primary') {
        onPrimaryColorChange(hex, commitToRecent);
      } else {
        onSecondaryColorChange(hex, commitToRecent);
      }
    },
    [activeTarget, colorMode, onPrimaryColorChange, onSecondaryColorChange]
  );

  // Layer 1 (Static): Size both canvases and render the conic Hue Ring ONLY when geometry/DPR changes.
  // Never reallocated or redrawn on HSV pointermove!
  useEffect(() => {
    const targetPx = Math.max(1, Math.round(wheelSize * dpr));

    const svCanvas = canvasRef.current;
    if (svCanvas && (svCanvas.width !== targetPx || svCanvas.height !== targetPx)) {
      svCanvas.width = targetPx;
      svCanvas.height = targetPx;
    }

    const ringCanvas = ringCanvasRef.current;
    if (!ringCanvas) return;
    if (ringCanvas.width !== targetPx || ringCanvas.height !== targetPx) {
      ringCanvas.width = targetPx;
      ringCanvas.height = targetPx;
    }

    const ctx = ringCanvas.getContext('2d');
    if (!ctx) return;

    ctx.resetTransform();
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, wheelSize, wheelSize);

    ctx.save();
    const angleRad = (HUE_OFFSET * Math.PI) / 180;
    const conic = ctx.createConicGradient(angleRad, cx, cy);
    conic.addColorStop(0 / 6, '#ff0000');
    conic.addColorStop(1 / 6, '#ffff00');
    conic.addColorStop(2 / 6, '#00ff00');
    conic.addColorStop(3 / 6, '#00ffff');
    conic.addColorStop(4 / 6, '#0000ff');
    conic.addColorStop(5 / 6, '#ff00ff');
    conic.addColorStop(1, '#ff0000');

    ctx.beginPath();
    ctx.arc(cx, cy, outerRadius, 0, Math.PI * 2);
    ctx.arc(cx, cy, innerRadius, 0, Math.PI * 2, true);
    ctx.closePath();
    ctx.fillStyle = conic;
    ctx.fill();
    ctx.restore();
  }, [wheelSize, dpr, cx, cy, outerRadius, innerRadius]);

  // Layer 2 (Dynamic): Draw ONLY the SV area + Hue/SV indicators on HSV or wheelMode change
  // without touching canvas.width / canvas.height or repainting the hue ring.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    ctx.resetTransform();
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, wheelSize, wheelSize);

    // 1. Inner SV Area
    if (wheelMode === 'square') {
      ctx.save();
      const pureRgb = hsvToRgb(hsv.h, 1, 1);
      ctx.fillStyle = `rgb(${pureRgb.r}, ${pureRgb.g}, ${pureRgb.b})`;
      ctx.fillRect(sqX, sqY, squareSize, squareSize);

      const gradWhite = ctx.createLinearGradient(sqX, sqY, sqX + squareSize, sqY);
      gradWhite.addColorStop(0, 'rgba(255, 255, 255, 1)');
      gradWhite.addColorStop(1, 'rgba(255, 255, 255, 0)');
      ctx.fillStyle = gradWhite;
      ctx.fillRect(sqX, sqY, squareSize, squareSize);

      const gradBlack = ctx.createLinearGradient(sqX, sqY, sqX, sqY + squareSize);
      gradBlack.addColorStop(0, 'rgba(0, 0, 0, 0)');
      gradBlack.addColorStop(1, 'rgba(0, 0, 0, 1)');
      ctx.fillStyle = gradBlack;
      ctx.fillRect(sqX, sqY, squareSize, squareSize);

      const curX = sqX + hsv.s * squareSize;
      const curY = sqY + (1 - hsv.v) * squareSize;
      const cursorRadius = 4;

      ctx.beginPath();
      ctx.arc(curX, curY, cursorRadius, 0, Math.PI * 2);
      ctx.strokeStyle = 'rgba(0, 0, 0, 0.75)';
      ctx.lineWidth = 2.5;
      ctx.stroke();
      ctx.strokeStyle = '#ffffff';
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.restore();
    } else {
      ctx.save();
      const rTri = innerRadius - 5;
      const { pTip, pWhite, pBlack } = getTriangleVertices(cx, cy, rTri, hsv.h);
      const pureRgb = hsvToRgb(hsv.h, 1, 1);

      if (typeof ctx.createImageData === 'function' && typeof ctx.putImageData === 'function') {
        const canvasPx = Math.max(1, Math.round(wheelSize * dpr));
        const tTip = { x: pTip.x * dpr, y: pTip.y * dpr };
        const tWhite = { x: pWhite.x * dpr, y: pWhite.y * dpr };
        const tBlack = { x: pBlack.x * dpr, y: pBlack.y * dpr };

        const minX = Math.max(0, Math.floor(Math.min(tTip.x, tWhite.x, tBlack.x)) - 1);
        const maxX = Math.min(canvasPx - 1, Math.ceil(Math.max(tTip.x, tWhite.x, tBlack.x)) + 1);
        const minY = Math.max(0, Math.floor(Math.min(tTip.y, tWhite.y, tBlack.y)) - 1);
        const maxY = Math.min(canvasPx - 1, Math.ceil(Math.max(tTip.y, tWhite.y, tBlack.y)) + 1);
        const boxW = Math.max(1, maxX - minX + 1);
        const boxH = Math.max(1, maxY - minY + 1);

        let cached = triangleImageDataRef.current;
        if (!cached || cached.width !== boxW || cached.height !== boxH) {
          cached = { width: boxW, height: boxH, data: ctx.createImageData(boxW, boxH) };
          triangleImageDataRef.current = cached;
        }
        const buf = cached.data.data;

        const det =
          (tWhite.y - tBlack.y) * (tTip.x - tBlack.x) +
          (tBlack.x - tWhite.x) * (tTip.y - tBlack.y);
        const invDet = det !== 0 ? 1 / det : 0;
        const edgeFeather = 1 / Math.max(1, 1.5 * rTri * dpr);

        const aX = (tWhite.y - tBlack.y) * invDet;
        const aY = (tBlack.x - tWhite.x) * invDet;
        const bX = (tBlack.y - tTip.y) * invDet;
        const bY = (tTip.x - tBlack.x) * invDet;

        let offset = 0;
        for (let y = minY; y <= maxY; y++) {
          const dy = y + 0.5 - tBlack.y;
          const baseA = aY * dy;
          const baseB = bY * dy;
          for (let x = minX; x <= maxX; x++) {
            const dx = x + 0.5 - tBlack.x;
            const wA = aX * dx + baseA;
            const wB = bX * dx + baseB;
            const wC = 1 - wA - wB;
            const minW = Math.min(wA, wB, wC);

            if (minW <= -edgeFeather) {
              buf[offset] = 0;
              buf[offset + 1] = 0;
              buf[offset + 2] = 0;
              buf[offset + 3] = 0;
            } else {
              let cA = wA > 0 ? wA : 0;
              let cB = wB > 0 ? wB : 0;
              const cC = wC > 0 ? wC : 0;
              const sum = cA + cB + cC;
              if (sum > 0) {
                const invSum = 1 / sum;
                cA *= invSum;
                cB *= invSum;
              }
              const alpha =
                minW >= 0 ? 255 : Math.max(0, Math.min(255, Math.round(((minW + edgeFeather) / edgeFeather) * 255)));
              buf[offset] = Math.round(cA * pureRgb.r + cB * 255);
              buf[offset + 1] = Math.round(cA * pureRgb.g + cB * 255);
              buf[offset + 2] = Math.round(cA * pureRgb.b + cB * 255);
              buf[offset + 3] = alpha;
            }
            offset += 4;
          }
        }
        ctx.putImageData(cached.data, minX, minY);
      } else {
        // Minimal fallback for headless/mock 2D contexts without ImageData support
        ctx.beginPath();
        ctx.moveTo(pTip.x, pTip.y);
        ctx.lineTo(pWhite.x, pWhite.y);
        ctx.lineTo(pBlack.x, pBlack.y);
        ctx.closePath();
        ctx.fillStyle = `rgb(${pureRgb.r}, ${pureRgb.g}, ${pureRgb.b})`;
        ctx.fill();
      }

      const wA = hsv.s * hsv.v;
      const wB = (1 - hsv.s) * hsv.v;
      const wC = 1 - hsv.v;
      const curX = wA * pTip.x + wB * pWhite.x + wC * pBlack.x;
      const curY = wA * pTip.y + wB * pWhite.y + wC * pBlack.y;

      ctx.beginPath();
      ctx.arc(curX, curY, 4, 0, Math.PI * 2);
      ctx.strokeStyle = 'rgba(0, 0, 0, 0.75)';
      ctx.lineWidth = 2.5;
      ctx.stroke();
      ctx.strokeStyle = '#ffffff';
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.restore();
    }

    // 2. Hue Indicator (drawn on top of the static hue ring canvas)
    ctx.save();
    const hueAngle = ((hsv.h + HUE_OFFSET) * Math.PI) / 180;
    ctx.translate(cx, cy);
    ctx.rotate(hueAngle);
    const midRadius = (outerRadius + innerRadius) / 2;
    const handleRadius = ringThickness / 2 + 1;
    ctx.beginPath();
    ctx.arc(midRadius, 0, handleRadius, 0, Math.PI * 2);
    ctx.strokeStyle = 'rgba(0, 0, 0, 0.7)';
    ctx.lineWidth = 2.5;
    ctx.stroke();
    ctx.strokeStyle = '#ffffff';
    ctx.lineWidth = 1.5;
    ctx.stroke();
    ctx.restore();
  }, [cx, cy, outerRadius, innerRadius, ringThickness, sqX, sqY, squareSize, wheelSize, dpr, hsv, wheelMode]);

  const sampleTriangleSV = (px: number, py: number) => {
    const rTri = innerRadius - 5;
    const { pTip, pWhite, pBlack } = getTriangleVertices(cx, cy, rTri, latestHsvRef.current.h);

    const det =
      (pWhite.y - pBlack.y) * (pTip.x - pBlack.x) +
      (pBlack.x - pWhite.x) * (pTip.y - pBlack.y);
    let wA = ((pWhite.y - pBlack.y) * (px - pBlack.x) + (pBlack.x - pWhite.x) * (py - pBlack.y)) / det;
    let wB = ((pBlack.y - pTip.y) * (px - pBlack.x) + (pTip.x - pBlack.x) * (py - pBlack.y)) / det;
    let wC = 1 - wA - wB;

    wA = Math.max(0, Math.min(1, wA));
    wB = Math.max(0, Math.min(1, wB));
    wC = Math.max(0, Math.min(1, wC));
    const sum = wA + wB + wC;
    if (sum > 0) {
      wA /= sum;
      wB /= sum;
      wC /= sum;
    }

    const v = Math.max(0, Math.min(1, 1 - wC));
    const s = v > 0.001 ? Math.max(0, Math.min(1, wA / v)) : 0;
    return { s, v };
  };

  const finishDrag = useCallback(
    (e: React.PointerEvent<HTMLCanvasElement> | null, commit: boolean) => {
      if (!isDraggingRef.current && !lockReleaseRef.current) return;
      const canvas = canvasRef.current;
      const pointerId = e?.pointerId ?? activePointerIdRef.current;
      if (canvas && pointerId !== null) {
        try {
          if (canvas.hasPointerCapture?.(pointerId)) {
            canvas.releasePointerCapture?.(pointerId);
          }
        } catch {
          // Ignore release failures on detached elements
        }
      }
      activePointerIdRef.current = null;
      const wasDragging = isDraggingRef.current !== null;
      isDraggingRef.current = null;
      setIsDragging(null);
      releaseInteractionLock();
      if (wasDragging && commit) {
        handleColorChange(latestHsvRef.current, true);
      }
    },
    [handleColorChange, releaseInteractionLock]
  );

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (e.button !== 0) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    e.preventDefault();
    e.stopPropagation();

    const rect = canvas.getBoundingClientRect();
    const px = e.clientX - rect.left;
    const py = e.clientY - rect.top;
    const dx = px - cx;
    const dy = py - cy;
    const dist = Math.hypot(dx, dy);

    if (dist >= innerRadius - 4 && dist <= outerRadius + 6) {
      releaseInteractionLock();
      lockReleaseRef.current = acquireWorkspaceInteractionLock('color-wheel-hue-drag');
      activePointerIdRef.current = e.pointerId;
      try {
        canvas.setPointerCapture?.(e.pointerId);
      } catch {
        // Ignore synthetic events
      }
      isDraggingRef.current = 'hue';
      setIsDragging('hue');
      const deg = (Math.atan2(dy, dx) * 180) / Math.PI;
      const newHue = normalizeHueDegrees(deg - HUE_OFFSET, e.shiftKey);
      handleColorChange({ ...latestHsvRef.current, h: newHue }, false);
      return;
    }

    if (dist < innerRadius - 4) {
      releaseInteractionLock();
      lockReleaseRef.current = acquireWorkspaceInteractionLock('color-wheel-sv-drag');
      activePointerIdRef.current = e.pointerId;
      try {
        canvas.setPointerCapture?.(e.pointerId);
      } catch {
        // Ignore synthetic events
      }
      isDraggingRef.current = 'sv';
      setIsDragging('sv');
      if (wheelMode === 'square') {
        const s = Math.max(0, Math.min(1, (px - sqX) / squareSize));
        const v = Math.max(0, Math.min(1, 1 - (py - sqY) / squareSize));
        handleColorChange({ ...latestHsvRef.current, s, v }, false);
      } else {
        const { s, v } = sampleTriangleSV(px, py);
        handleColorChange({ ...latestHsvRef.current, s, v }, false);
      }
    }
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (!isDraggingRef.current) return;
    const canvas = canvasRef.current;
    if (!canvas) return;

    const rect = canvas.getBoundingClientRect();
    const px = e.clientX - rect.left;
    const py = e.clientY - rect.top;

    if (isDraggingRef.current === 'hue') {
      const deg = (Math.atan2(py - cy, px - cx) * 180) / Math.PI;
      const newHue = normalizeHueDegrees(deg - HUE_OFFSET, e.shiftKey);
      handleColorChange({ ...latestHsvRef.current, h: newHue }, false);
    } else if (isDraggingRef.current === 'sv') {
      if (wheelMode === 'square') {
        const s = Math.max(0, Math.min(1, (px - sqX) / squareSize));
        const v = Math.max(0, Math.min(1, 1 - (py - sqY) / squareSize));
        handleColorChange({ ...latestHsvRef.current, s, v }, false);
      } else {
        const { s, v } = sampleTriangleSV(px, py);
        handleColorChange({ ...latestHsvRef.current, s, v }, false);
      }
    }
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    finishDrag(e, true);
  };

  const handlePointerCancel = (e: React.PointerEvent<HTMLCanvasElement>) => {
    finishDrag(e, false);
  };

  return (
    <div
      ref={containerRef}
      data-testid="color-wheel-container"
      data-wheel-mode={wheelMode}
      className="relative flex-1 min-h-0 w-full h-full flex items-center justify-center select-none"
    >
      <div className="relative" style={{ width: wheelSize, height: wheelSize }}>
        <canvas
          ref={ringCanvasRef}
          data-testid="color-wheel-ring-canvas"
          aria-hidden="true"
          style={{ width: wheelSize, height: wheelSize }}
          className="pointer-events-none absolute inset-0 block"
        />
        <canvas
          ref={canvasRef}
          data-testid="color-wheel-sv-canvas"
          style={{ width: wheelSize, height: wheelSize }}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={handlePointerCancel}
          onLostPointerCapture={handlePointerCancel}
          className="relative block cursor-crosshair touch-none"
        />
      </div>

      <button
        type="button"
        data-testid="color-wheel-mode-toggle"
        onClick={() => setWheelMode((m) => (m === 'square' ? 'triangle' : 'square'))}
        title={
          wheelMode === 'square'
            ? t('Switch to Triangle Mode')
            : t('Switch to Square Mode')
        }
        className="absolute bottom-1 right-1.5 w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-icon-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
      >
        {wheelMode === 'square' ? (
          <Play className="w-2.5 h-2.5 rotate-90 fill-current" />
        ) : (
          <Square className="w-2.5 h-2.5" />
        )}
      </button>
    </div>
  );
};
