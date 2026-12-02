import React, { useRef, useState, useEffect, useCallback } from 'react';
import { Eraser, Droplets, Sun, Moon, Square } from 'lucide-react';
import type { BrushSettings, Point } from '../../types/editor';
import { IconButton, SegmentedControl } from '../ui';
import {
  buildBrushRenderOptions,
  centripetalCatmullRomToBezier,
  drawBrushCubicBezierSegment,
  drawBrushDot,
  renderCompleteStroke,
} from '../../engine/BrushEngine';
import {
  buildRibbonRenderOptionsFromBrushSettings,
  isRibbonBrush,
  RibbonStrokeSession,
} from '../../engine/RibbonBrushEngine';
import { resolveDualBrushConfig } from '../../engine/DualBrushEngine';
import {
  isNaturalPaintBrush,
  NaturalPaintStrokeSession,
} from '../../engine/NaturalPaintRenderer';
import {
  cleanDirtyBrush,
  LayerPixelSampler,
  PaintReservoir,
} from '../../utils/colorMixingEngine';
import {
  compositePigmentOverPixelInto,
  isPigmentCompatibleCombineMode,
} from '../../utils/spectralPigmentEngine';
import { useI18n } from '../../i18n';

type ScratchpadBg = 'dark' | 'gray' | 'white';

const BG_COLORS: Record<ScratchpadBg, string> = {
  dark: '#18181b',
  gray: '#525252',
  white: '#f6f4ef',
};

const BG_LABELS: Record<ScratchpadBg, string> = {
  dark: 'Dark',
  gray: 'Mid-Grey',
  white: 'Paper White',
};

const QUICK_SWATCHES = [
  { label: 'Sumi Ink', hex: '#18181b' },
  { label: 'Prussian Blue', hex: '#1d4ed8' },
  { label: 'Vermilion Red', hex: '#dc2626' },
  { label: 'Cadmium Yellow', hex: '#facc15' },
  { label: 'Ultramarine Violet', hex: '#6d28d9' },
];

export interface BrushStudioScratchpadProps {
  brushSettings: BrushSettings;
}

export const BrushStudioScratchpad: React.FC<BrushStudioScratchpadProps> = ({
  brushSettings,
}) => {
  const { t, tc } = useI18n();
  const baseCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const draftCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const [bgMode, setBgMode] = useState<ScratchpadBg>('white');
  const [testColor, setTestColor] = useState<string>(brushSettings.color || '#1d4ed8');
  const [useActiveColor, setUseActiveColor] = useState<boolean>(true);
  const strokeSeedRef = useRef<number>(2026);

  const activeColor = useActiveColor ? brushSettings.color || '#1d4ed8' : testColor;

  const sessionRef = useRef<{
    drawing: boolean;
    pointerId: number;
    points: Point[];
    natSession: NaturalPaintStrokeSession | null;
    natFlushRaf: number | null;
    ribbonSession: RibbonStrokeSession | null;
    useCompleteCommit: boolean;
    sampler: LayerPixelSampler | null;
    reservoir: PaintReservoir | null;
    remainderDist: number;
    dabCounter: { count: number };
    totalDist: number;
  }>({
    drawing: false,
    pointerId: -1,
    points: [],
    natSession: null,
    natFlushRaf: null,
    ribbonSession: null,
    useCompleteCommit: false,
    sampler: null,
    reservoir: null,
    remainderDist: 0,
    dabCounter: { count: 0 },
    totalDist: 0,
  });

  const clearScratchpad = useCallback(() => {
    const base = baseCanvasRef.current;
    const draft = draftCanvasRef.current;
    if (base) {
      const ctx = base.getContext('2d');
      ctx?.clearRect(0, 0, base.width, base.height);
    }
    if (draft) {
      const ctx = draft.getContext('2d');
      ctx?.clearRect(0, 0, draft.width, draft.height);
    }
  }, []);

  useEffect(() => {
    return () => {
      if (sessionRef.current.natFlushRaf !== null) {
        cancelAnimationFrame(sessionRef.current.natFlushRaf);
        sessionRef.current.natFlushRaf = null;
      }
      if (sessionRef.current.natSession) {
        sessionRef.current.natSession.finishAndDispose();
        sessionRef.current.natSession = null;
      }
    };
  }, []);

  const toCanvasPoint = (e: React.PointerEvent<HTMLCanvasElement>): Point => {
    const canvas = draftCanvasRef.current!;
    const rect = canvas.getBoundingClientRect();
    const scaleX = canvas.width / Math.max(1, rect.width);
    const scaleY = canvas.height / Math.max(1, rect.height);
    const x = (e.clientX - rect.left) * scaleX;
    const y = (e.clientY - rect.top) * scaleY;
    const pressure =
      e.pointerType === 'mouse' ? 0.72 : Math.max(0.05, Math.min(1, e.pressure || 0.5));
    const minFactor = brushSettings.minSizeFactor ?? 0.25;
    const baseSize = Math.min(110, Math.max(2, brushSettings.size || 24));
    const width =
      brushSettings.usePressure !== false
        ? baseSize * (minFactor + (1 - minFactor) * pressure)
        : baseSize;
    return {
      x,
      y,
      pressure,
      width,
      tiltX: e.tiltX ?? 0,
      tiltY: e.tiltY ?? 0,
      twist: e.twist ?? 0,
      timestamp: e.timeStamp,
    };
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const base = baseCanvasRef.current;
    const draft = draftCanvasRef.current;
    if (!base || !draft) return;
    const dCtx = draft.getContext('2d');
    if (!dCtx) return;

    draft.setPointerCapture(e.pointerId);
    dCtx.clearRect(0, 0, draft.width, draft.height);

    const pt = toCanvasPoint(e);
    const s = sessionRef.current;
    if (s.natFlushRaf !== null) {
      cancelAnimationFrame(s.natFlushRaf);
      s.natFlushRaf = null;
    }
    s.drawing = true;
    s.pointerId = e.pointerId;
    s.points = [pt];
    s.remainderDist = 0;
    s.dabCounter.count = 0;
    s.totalDist = 0;

    const naturalMode = isNaturalPaintBrush(brushSettings);
    const hasDualBrush = Boolean(resolveDualBrushConfig(brushSettings));
    const hasCompareDensity = brushSettings.brushCombineMode === 'compare-density';
    const ribbonMode = !naturalMode && !hasDualBrush && isRibbonBrush(brushSettings);
    s.useCompleteCommit = !naturalMode && (hasDualBrush || hasCompareDensity);

    const needsSampler = Boolean(
      brushSettings.colorMixing !== false &&
        (brushSettings.colorMixing || (naturalMode && brushSettings.naturalPaint?.spatialMixing))
    );
    s.sampler = needsSampler ? new LayerPixelSampler(base) : null;
    s.reservoir = brushSettings.colorMixing ? new PaintReservoir(activeColor) : null;

    if (naturalMode) {
      s.ribbonSession = null;
      strokeSeedRef.current = (strokeSeedRef.current + 7919) & 0x7fffffff;
      const previewBs: BrushSettings = {
        ...brushSettings,
        size: Math.min(110, Math.max(2, brushSettings.size || 24)),
      };
      s.natSession = new NaturalPaintStrokeSession(
        previewBs,
        activeColor,
        undefined,
        strokeSeedRef.current
      );
      s.natSession.stampInitialPoint(dCtx, pt, s.sampler || undefined, true);
    } else if (ribbonMode) {
      s.natSession = null;
      s.ribbonSession = new RibbonStrokeSession();
    } else {
      s.natSession = null;
      s.ribbonSession = null;
      const opts = buildBrushRenderOptions(brushSettings, {
        size: Math.min(110, Math.max(2, brushSettings.size || 24)),
        opacity: 1.0,
        underlyingCanvas: base,
        sampler: s.sampler || undefined,
        reservoir: s.reservoir || undefined,
        useGpu: false,
      });
      drawBrushDot(dCtx, pt, activeColor, opts);
    }
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const s = sessionRef.current;
    if (!s.drawing || e.pointerId !== s.pointerId) return;
    const base = baseCanvasRef.current;
    const draft = draftCanvasRef.current;
    if (!base || !draft) return;
    const dCtx = draft.getContext('2d');
    if (!dCtx) return;

    const pt = toCanvasPoint(e);
    const prev = s.points[s.points.length - 1];
    const dist = Math.hypot(pt.x - prev.x, pt.y - prev.y);
    if (dist < 1.2) return;

    s.points.push(pt);
    const len = s.points.length;
    const p0 = s.points[Math.max(0, len - 3)];
    const p1 = s.points[len - 2];
    const p2 = s.points[len - 1];
    const { c1, c2 } = centripetalCatmullRomToBezier(p0, p1, p2, p2);

    if (s.natSession) {
      s.natSession.appendCubicSegment(p1, c1, c2, p2, s.sampler || undefined);
      if (s.natFlushRaf === null) {
        s.natFlushRaf = requestAnimationFrame(() => {
          s.natFlushRaf = null;
          const draftEl = draftCanvasRef.current;
          const ctx2d = draftEl?.getContext('2d');
          if (ctx2d && s.natSession) {
            s.natSession.flushPendingDirtyToContext(ctx2d, true);
          }
        });
      }
    } else if (s.ribbonSession) {
      const previewBs: BrushSettings = {
        ...brushSettings,
        color: activeColor,
        size: Math.min(110, Math.max(2, brushSettings.size || 24)),
      };
      const ribbonOpts = buildRibbonRenderOptionsFromBrushSettings(
        previewBs,
        'color',
        false,
        false,
        false,
        false,
        undefined,
        {
          opacity: 1.0,
          useGpu: false,
        }
      );
      s.ribbonSession.appendCubicSegment(dCtx, { p0: p1, c1, c2, p3: p2 }, ribbonOpts, 'brush');
    } else {
      const opts = buildBrushRenderOptions(brushSettings, {
        size: Math.min(110, Math.max(2, brushSettings.size || 24)),
        opacity: 1.0,
        underlyingCanvas: base,
        sampler: s.sampler || undefined,
        reservoir: s.reservoir || undefined,
        currentStrokeDist: s.totalDist,
        useGpu: false,
      });
      s.remainderDist = drawBrushCubicBezierSegment(
        dCtx,
        p1,
        c1,
        c2,
        p2,
        activeColor,
        opts,
        s.remainderDist,
        s.dabCounter
      );
    }
    s.totalDist += dist;
  };

  const finishStroke = (e?: React.PointerEvent<HTMLCanvasElement>) => {
    const s = sessionRef.current;
    if (!s.drawing) return;
    s.drawing = false;

    const base = baseCanvasRef.current;
    const draft = draftCanvasRef.current;
    if (draft && e) {
      try {
        draft.releasePointerCapture(e.pointerId);
      } catch {
        // ignore
      }
    }

    if (base && draft) {
      const bCtx = base.getContext('2d', { willReadFrequently: true });
      const dCtx = draft.getContext('2d', { willReadFrequently: true });
      if (bCtx && dCtx) {
        const pigmentStrength =
          brushSettings.perceptualMixing === false ||
          brushSettings.isTransparentInk ||
          !isPigmentCompatibleCombineMode(brushSettings.brushCombineMode)
            ? 0
            : Math.max(
                0,
                Math.min(1, brushSettings.naturalPaint?.pigmentMixingStrength ?? 1.0)
              );
        const compositeDraftToBase = () => {
          const op = Math.max(0.01, Math.min(1, brushSettings.opacity ?? 1.0));
          if (pigmentStrength > 0.005) {
            const w = base.width;
            const h = base.height;
            const dstImg = bCtx.getImageData(0, 0, w, h);
            const srcImg = dCtx.getImageData(0, 0, w, h);
            const dd = dstImg.data;
            const sd = srcImg.data;
            const whiteGround = bgMode === 'white';
            const pxOut: [number, number, number, number] = [0, 0, 0, 0];
            for (let i = 0; i < dd.length; i += 4) {
              const sa = sd[i + 3];
              if (sa === 0) continue;
              const effA = op >= 0.999 ? sa : Math.round(sa * op);
              if (effA <= 0) continue;
              compositePigmentOverPixelInto(
                dd[i],
                dd[i + 1],
                dd[i + 2],
                dd[i + 3],
                sd[i],
                sd[i + 1],
                sd[i + 2],
                effA,
                pigmentStrength,
                whiteGround,
                'source-over',
                brushSettings.brushCombineMode,
                pxOut
              );
              dd[i] = pxOut[0];
              dd[i + 1] = pxOut[1];
              dd[i + 2] = pxOut[2];
              dd[i + 3] = pxOut[3];
            }
            bCtx.putImageData(dstImg, 0, 0);
          } else {
            bCtx.save();
            bCtx.globalAlpha = op;
            bCtx.drawImage(draft, 0, 0);
            bCtx.restore();
          }
          dCtx.clearRect(0, 0, draft.width, draft.height);
        };

        if (s.useCompleteCommit && s.points.length > 0) {
          dCtx.clearRect(0, 0, draft.width, draft.height);
          const previewBs: BrushSettings = {
            ...brushSettings,
            color: activeColor,
            size: Math.min(110, Math.max(2, brushSettings.size || 24)),
            useGpu: false,
          };
          if (pigmentStrength > 0.005) {
            renderCompleteStroke(
              dCtx,
              s.points,
              { ...previewBs, opacity: 1.0, brushCombineMode: undefined },
              'brush',
              'color',
              false,
              base,
              false
            );
            compositeDraftToBase();
          } else {
            renderCompleteStroke(bCtx, s.points, previewBs, 'brush', 'color', false, base, false);
          }
        } else {
          if (s.natSession) {
            if (s.natFlushRaf !== null) {
              cancelAnimationFrame(s.natFlushRaf);
              s.natFlushRaf = null;
            }
            s.natSession.flushPendingDirtyToContext(dCtx, true);
            s.natSession.flushPendingTapIfNeeded(s.sampler || undefined);
            const tapBounds = s.natSession.getDirtyBounds();
            if (tapBounds && s.points.length <= 1) {
              s.natSession.flushDirtyRectToContext(dCtx, tapBounds, true, 1.0, 'source-over');
            }
          } else if (s.ribbonSession && s.points.length === 1) {
            const opts = buildBrushRenderOptions(brushSettings, {
              size: Math.min(110, Math.max(2, brushSettings.size || 24)),
              opacity: 1.0,
              useGpu: false,
            });
            drawBrushDot(dCtx, s.points[0], activeColor, opts);
          }
          compositeDraftToBase();
        }
      }
    }

    if (s.natSession) {
      s.natSession.finishAndDispose();
      s.natSession = null;
    }
    if (s.ribbonSession) {
      s.ribbonSession.reset();
      s.ribbonSession = null;
    }
    s.useCompleteCommit = false;
    s.sampler = null;
    s.reservoir = null;
    s.points = [];
  };

  return (
    <div
      data-testid="brush-studio-scratchpad"
      className="flex flex-col h-full bg-ui-void"
    >
      {/* Compact Top Scratchpad Toolbar: Ink Swatches | Background Switcher | Clear */}
      <div className="px-2.5 py-1.5 border-b border-ui-subtle flex items-center justify-between gap-2 bg-ui-header shrink-0">
        <div className="flex items-center gap-1.5 min-w-0">
          <button
            type="button"
            onClick={() => setUseActiveColor(true)}
            title={t('Active foreground ink ({color})', {
              color: brushSettings.color || '#1d4ed8',
            })}
            aria-label={t('Use active foreground color')}
            aria-pressed={useActiveColor}
            className={`w-4 h-4 rounded-full border cursor-pointer transition-transform shrink-0 ${
              useActiveColor
                ? 'border-ui-strong scale-110 ring-1 ring-ui-accent ring-offset-1 ring-offset-ui-header'
                : 'border-ui-default hover:scale-105'
            }`}
            style={{ backgroundColor: brushSettings.color || '#1d4ed8' }}
          />
          <div className="w-px h-3.5 bg-ui-default mx-0.5 shrink-0" />
          {QUICK_SWATCHES.map((sw) => {
            const selected = !useActiveColor && testColor === sw.hex;
            const swLabel = t(sw.label);
            return (
              <button
                key={sw.hex}
                type="button"
                onClick={() => {
                  setUseActiveColor(false);
                  setTestColor(sw.hex);
                }}
                title={t('Test ink: {label}', { label: swLabel })}
                aria-label={t('Test ink: {label}', { label: swLabel })}
                aria-pressed={selected}
                className={`w-3.5 h-3.5 rounded-full border cursor-pointer transition-transform shrink-0 ${
                  selected
                    ? 'border-ui-strong scale-110 ring-1 ring-ui-accent ring-offset-1 ring-offset-ui-header'
                    : 'border-ui-default hover:scale-105'
                }`}
                style={{ backgroundColor: sw.hex }}
              />
            );
          })}
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          <SegmentedControl<ScratchpadBg>
            size="xs"
            aria-label={t('Scratchpad Surface')}
            data-testid="scratchpad-bg-switcher"
            value={bgMode}
            onChange={setBgMode}
            options={[
              {
                value: 'dark',
                label: tc('theme', 'Dark'),
                icon: <Moon className="w-2.5 h-2.5" />,
                title: t('Dark Studio Surface'),
              },
              {
                value: 'gray',
                label: t('Grey'),
                icon: <Square className="w-2.5 h-2.5" />,
                title: t('Mid-Grey Surface'),
              },
              {
                value: 'white',
                label: t('Paper'),
                icon: <Sun className="w-2.5 h-2.5" />,
                title: t('Paper White Surface'),
              },
            ]}
          />

          {brushSettings.naturalPaint?.autoClean === false && (
            <IconButton
              size="xs"
              variant="subtle"
              onClick={() => cleanDirtyBrush(brushSettings.preset)}
              title={t('Wash dirty pigment off bristles')}
              icon={<Droplets className="w-3 h-3 text-ui-accent" />}
              label={t('Clean')}
            />
          )}

          <IconButton
            size="xs"
            variant="subtle"
            onClick={clearScratchpad}
            title={t('Clear Scratchpad')}
            icon={<Eraser className="w-3 h-3" />}
            label={t('Clear')}
          />
        </div>
      </div>

      {/* Framed Interactive Dual-Canvas Live Painting Surface */}
      <div className="flex-1 min-h-0 p-2.5 bg-ui-void flex">
        <div
          className="relative flex-1 rounded-ui-md border border-ui-default overflow-hidden select-none touch-none"
          style={{ backgroundColor: BG_COLORS[bgMode] }}
        >
          <canvas
            ref={baseCanvasRef}
            width={560}
            height={440}
            className="absolute inset-0 w-full h-full pointer-events-none"
          />
          <canvas
            ref={draftCanvasRef}
            width={560}
            height={440}
            onPointerDown={handlePointerDown}
            onPointerMove={handlePointerMove}
            onPointerUp={finishStroke}
            onPointerCancel={finishStroke}
            style={{ opacity: Math.max(0.01, Math.min(1, brushSettings.opacity ?? 1.0)) }}
            className="absolute inset-0 w-full h-full cursor-crosshair"
          />
        </div>
      </div>

      {/* Clean Bottom Micro-Status Readout */}
      <div className="h-6 px-3 bg-ui-header border-t border-ui-subtle flex items-center justify-between gap-2 shrink-0 text-[10px]">
        <div className="flex items-center gap-1.5 min-w-0 text-ui-muted">
          <span
            aria-hidden="true"
            className="w-2 h-2 rounded-full border border-ui-strong shrink-0"
            style={{ backgroundColor: activeColor }}
          />
          <span className="font-ui-mono uppercase text-ui-secondary shrink-0">
            {activeColor}
          </span>
          <span className="text-ui-disabled">·</span>
          <span className="truncate">
            {t('{surface} — Draw & overlap strokes', { surface: t(BG_LABELS[bgMode]) })}
          </span>
        </div>

        <div className="flex items-center gap-2 font-ui-mono tabular-nums text-ui-secondary shrink-0">
          <span title={t('Brush Size')}>{Math.round(brushSettings.size ?? 14)}px</span>
          <span className="text-ui-disabled">·</span>
          <span title={t('Opacity')}>{Math.round((brushSettings.opacity ?? 1) * 100)}%</span>
          <span className="text-ui-disabled">·</span>
          <span title={t('Spacing')}>
            {t('{pct}% spc', { pct: Math.round((brushSettings.spacing ?? 0.06) * 100) })}
          </span>
        </div>
      </div>
    </div>
  );
};
