import React, { useRef, useState, useCallback } from 'react';
import { Eraser, Droplets, Sun, Moon, Square } from 'lucide-react';
import type { BrushSettings, Point } from '../../types/editor';
import { IconButton, SegmentedControl } from '../ui';
import { isNaturalPaintBrush } from '../../utils/brushMath';
import { cleanNativeDirtyBrush } from '../../utils/nativeEngineBridge';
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

  const activeColor = useActiveColor ? brushSettings.color || '#1d4ed8' : testColor;

  const sessionRef = useRef<{
    drawing: boolean;
    pointerId: number;
    lastPoint: Point | null;
    randState: number;
  }>({
    drawing: false,
    pointerId: -1,
    lastPoint: null,
    randState: 0x2468ace1,
  });

  const clearScratchpad = useCallback(() => {
    const base = baseCanvasRef.current;
    const draft = draftCanvasRef.current;
    base?.getContext('2d')?.clearRect(0, 0, base.width, base.height);
    draft?.getContext('2d')?.clearRect(0, 0, draft.width, draft.height);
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

  const nextRand = () => {
    const s = sessionRef.current;
    s.randState = (Math.imul(s.randState, 1664525) + 1013904223) >>> 0;
    return s.randState / 4294967296;
  };

  const stampSegment = (ctx: CanvasRenderingContext2D, p0: Point, p1: Point) => {
    const naturalMode = isNaturalPaintBrush(brushSettings);
    const isSpray = Boolean(brushSettings.spray?.enabled);
    const flow = Math.max(0.08, Math.min(1, brushSettings.flow ?? 1.0));
    const hardness = Math.max(0.05, Math.min(1, brushSettings.hardness ?? 0.9));
    const tipImg = brushSettings.customTipImage;

    ctx.save();
    ctx.fillStyle = activeColor;
    ctx.strokeStyle = activeColor;
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';

    const dist = Math.hypot(p1.x - p0.x, p1.y - p0.y);
    if (isSpray) {
      const steps = Math.max(1, Math.ceil(dist / Math.max(4, p1.width * 0.25)));
      const particles = Math.max(3, Math.min(14, Math.round((brushSettings.spray?.density ?? 3) * 2)));
      ctx.globalAlpha = flow * 0.7;
      for (let i = 0; i <= steps; i++) {
        const t = steps > 0 ? i / steps : 1;
        const cx = p0.x + (p1.x - p0.x) * t;
        const cy = p0.y + (p1.y - p0.y) * t;
        const rad = Math.max(2, (p0.width + (p1.width - p0.width) * t) * 0.55);
        for (let j = 0; j < particles; j++) {
          const ang = nextRand() * Math.PI * 2;
          const r = Math.sqrt(nextRand()) * rad;
          const pr = Math.max(0.8, (brushSettings.spray?.particleSize ?? 3) * 0.35 * (0.4 + nextRand()));
          ctx.beginPath();
          ctx.arc(cx + Math.cos(ang) * r, cy + Math.sin(ang) * r, pr, 0, Math.PI * 2);
          ctx.fill();
        }
      }
      ctx.restore();
      return;
    }

    if (naturalMode) {
      const strands = Math.max(6, Math.min(18, Math.round((brushSettings.bristle?.count ?? 20) * 0.5)));
      const dx = p1.x - p0.x;
      const dy = p1.y - p0.y;
      const len = Math.hypot(dx, dy) || 1;
      const nx = -dy / len;
      const ny = dx / len;
      const avgW = (p0.width + p1.width) * 0.5;
      for (let b = 0; b < strands; b++) {
        const frac = strands > 1 ? (b / (strands - 1)) * 2 - 1 : 0;
        const off = frac * avgW * 0.44;
        ctx.globalAlpha = flow * (0.42 + 0.45 * (1 - Math.abs(frac) * 0.4));
        ctx.lineWidth = Math.max(1.0, (avgW / strands) * 1.35);
        ctx.beginPath();
        ctx.moveTo(p0.x + nx * off, p0.y + ny * off);
        ctx.lineTo(p1.x + nx * off, p1.y + ny * off);
        ctx.stroke();
      }
      ctx.restore();
      return;
    }

    if (tipImg && tipImg.complete && (tipImg.naturalWidth || tipImg.width) > 0) {
      const sp = Math.max(1.5, Math.max(p0.width, p1.width) * Math.max(0.06, brushSettings.spacing ?? 0.12));
      const steps = Math.max(1, Math.ceil(dist / sp));
      ctx.globalAlpha = flow;
      for (let i = 0; i <= steps; i++) {
        const t = steps > 0 ? i / steps : 1;
        const x = p0.x + (p1.x - p0.x) * t;
        const y = p0.y + (p1.y - p0.y) * t;
        const w = p0.width + (p1.width - p0.width) * t;
        ctx.drawImage(tipImg, x - w * 0.5, y - w * 0.5, w, w);
      }
      ctx.restore();
      return;
    }

    const avgW = Math.max(1, (p0.width + p1.width) * 0.5);
    if (hardness < 0.75) {
      ctx.globalAlpha = flow * 0.32;
      ctx.lineWidth = avgW * 1.25;
      ctx.beginPath();
      ctx.moveTo(p0.x, p0.y);
      ctx.lineTo(p1.x, p1.y);
      ctx.stroke();
    }
    ctx.globalAlpha = flow;
    ctx.lineWidth = avgW;
    ctx.beginPath();
    ctx.moveTo(p0.x, p0.y);
    ctx.lineTo(p1.x, p1.y);
    ctx.stroke();
    ctx.restore();
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const draft = draftCanvasRef.current;
    if (!draft) return;
    const dCtx = draft.getContext('2d');
    if (!dCtx) return;

    draft.setPointerCapture(e.pointerId);
    dCtx.clearRect(0, 0, draft.width, draft.height);
    const pt = toCanvasPoint(e);
    sessionRef.current.drawing = true;
    sessionRef.current.pointerId = e.pointerId;
    sessionRef.current.lastPoint = pt;
    stampSegment(dCtx, pt, { ...pt, x: pt.x + 0.1, y: pt.y + 0.1 });
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const s = sessionRef.current;
    if (!s.drawing || e.pointerId !== s.pointerId) return;
    const draft = draftCanvasRef.current;
    const dCtx = draft?.getContext('2d');
    if (!draft || !dCtx || !s.lastPoint) return;

    const pt = toCanvasPoint(e);
    stampSegment(dCtx, s.lastPoint, pt);
    s.lastPoint = pt;
  };

  const finishStroke = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const s = sessionRef.current;
    if (!s.drawing || e.pointerId !== s.pointerId) return;
    s.drawing = false;
    s.pointerId = -1;
    s.lastPoint = null;

    const base = baseCanvasRef.current;
    const draft = draftCanvasRef.current;
    if (draft?.hasPointerCapture(e.pointerId)) {
      try {
        draft.releasePointerCapture(e.pointerId);
      } catch {
        // Ignore release errors
      }
    }
    if (base && draft) {
      const bCtx = base.getContext('2d');
      const dCtx = draft.getContext('2d');
      if (bCtx && dCtx) {
        bCtx.save();
        bCtx.globalAlpha = Math.max(0.01, Math.min(1, brushSettings.opacity ?? 1.0));
        bCtx.drawImage(draft, 0, 0);
        bCtx.restore();
        dCtx.clearRect(0, 0, draft.width, draft.height);
      }
    }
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
              onClick={() => void cleanNativeDirtyBrush(brushSettings.preset)}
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
