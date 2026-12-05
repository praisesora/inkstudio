import React, { useEffect, useState } from 'react';
import { Ban, Check, RotateCcw } from 'lucide-react';
import {
  CanvasTextureSettings,
  DEFAULT_CANVAS_TEXTURE_SCALE,
  DEFAULT_CANVAS_TEXTURE_STRENGTH,
  SurfaceTextureId,
} from '../types/editor';
import {
  SURFACE_TEXTURE_CATALOG,
  getSurfaceTextureSwatchDataUrl,
} from '../utils/proceduralBrushTips';
import { useI18n } from '../i18n';

const swatchUrlCache = new Map<SurfaceTextureId, string>();

export function getCachedCanvasTextureSwatchUrl(id: SurfaceTextureId): string {
  const existing = swatchUrlCache.get(id);
  if (existing !== undefined) return existing;
  const generated = getSurfaceTextureSwatchDataUrl(id);
  if (generated) {
    swatchUrlCache.set(id, generated);
  }
  return generated;
}

export function getCanvasTextureLabel(textureId: SurfaceTextureId | null | undefined): string {
  if (!textureId) return 'None';
  return SURFACE_TEXTURE_CATALOG.find((m) => m.id === textureId)?.label ?? textureId;
}

export interface CanvasTexturePickerProps {
  value: CanvasTextureSettings | null;
  onChange: (next: CanvasTextureSettings | null) => void;
  /** Compact mode slightly reduces card height for tighter dialogs like NewCanvasModal. */
  compact?: boolean;
  /** Optional hint displayed beneath the sliders. */
  showOverlayHint?: boolean;
}

export const CanvasTexturePicker: React.FC<CanvasTexturePickerProps> = ({
  value,
  onChange,
  compact = false,
  showOverlayHint = true,
}) => {
  const { t, td } = useI18n();
  const [swatches, setSwatches] = useState<Partial<Record<SurfaceTextureId, string>>>(() => {
    const initial: Partial<Record<SurfaceTextureId, string>> = {};
    for (const item of SURFACE_TEXTURE_CATALOG) {
      const hit = swatchUrlCache.get(item.id);
      if (hit) initial[item.id] = hit;
    }
    return initial;
  });

  // Progressively generate 96x96 tactile swatches 2 per frame so opening the dialog never hitches
  useEffect(() => {
    let cancelled = false;
    let rafId = 0;
    const pending = SURFACE_TEXTURE_CATALOG.map((m) => m.id).filter(
      (id) => !swatchUrlCache.has(id)
    );
    if (pending.length === 0) return;

    let idx = 0;
    const step = () => {
      if (cancelled) return;
      const batchEnd = Math.min(pending.length, idx + 2);
      const nextBatch: Partial<Record<SurfaceTextureId, string>> = {};
      let added = false;
      for (; idx < batchEnd; idx++) {
        const id = pending[idx];
        const url = getCachedCanvasTextureSwatchUrl(id);
        if (url) {
          nextBatch[id] = url;
          added = true;
        }
      }
      if (added) {
        setSwatches((prev) => ({ ...prev, ...nextBatch }));
      }
      if (idx < pending.length) {
        rafId = requestAnimationFrame(step);
      }
    };

    rafId = requestAnimationFrame(step);
    return () => {
      cancelled = true;
      cancelAnimationFrame(rafId);
    };
  }, []);

  const selectedId = value?.textureId ?? null;
  const strength = value?.strength ?? DEFAULT_CANVAS_TEXTURE_STRENGTH;
  const scale = value?.scale ?? DEFAULT_CANVAS_TEXTURE_SCALE;

  const handleSelectTexture = (textureId: SurfaceTextureId | null) => {
    if (!textureId) {
      onChange(null);
      return;
    }
    onChange({
      textureId,
      strength: value?.strength ?? DEFAULT_CANVAS_TEXTURE_STRENGTH,
      scale: value?.scale ?? DEFAULT_CANVAS_TEXTURE_SCALE,
    });
  };

  const handleStrengthChange = (pct: number) => {
    if (!selectedId) return;
    const clamped = Math.max(5, Math.min(100, Math.round(pct))) / 100;
    onChange({
      textureId: selectedId,
      strength: clamped,
      scale,
    });
  };

  const handleScaleChange = (pct: number) => {
    if (!selectedId) return;
    const clamped = Math.max(25, Math.min(300, Math.round(pct))) / 100;
    onChange({
      textureId: selectedId,
      strength,
      scale: clamped,
    });
  };

  const handleResetTuning = () => {
    if (!selectedId) return;
    onChange({
      textureId: selectedId,
      strength: DEFAULT_CANVAS_TEXTURE_STRENGTH,
      scale: DEFAULT_CANVAS_TEXTURE_SCALE,
    });
  };

  const strengthPct = Math.round(strength * 100);
  const scalePct = Math.round(scale * 100);
  const isDefaultTuning =
    Math.abs(strength - DEFAULT_CANVAS_TEXTURE_STRENGTH) < 0.005 &&
    Math.abs(scale - DEFAULT_CANVAS_TEXTURE_SCALE) < 0.005;

  return (
    <div className="space-y-2.5" data-testid="canvas-texture-picker">
      {/* 4x3 Visual Texture Swatch Grid: None + 11 Real-World Canvas/Paper/Board Surfaces */}
      <div className="grid grid-cols-3 sm:grid-cols-4 gap-1.5">
        {/* Smooth / None card */}
        <button
          type="button"
          data-testid="canvas-texture-option-none"
          aria-pressed={selectedId === null}
          onClick={() => handleSelectTexture(null)}
          title={t('Smooth digital canvas with no surface texture')}
          className={`group relative flex flex-col rounded-ui-sm border overflow-hidden text-left transition-colors cursor-pointer ${
            selectedId === null
              ? 'bg-ui-control-active border-ui-accent-border text-ui-primary'
              : 'bg-ui-header border-ui-subtle text-ui-secondary hover:border-ui-default hover:text-ui-primary'
          }`}
        >
          <div
            className={`w-full ${compact ? 'h-9' : 'h-11'} bg-[#f7f7f7] flex items-center justify-center relative border-b border-ui-subtle`}
          >
            <Ban className="w-3.5 h-3.5 text-neutral-400" />
            {selectedId === null && (
              <span className="absolute top-1 right-1 w-3.5 h-3.5 rounded-full bg-ui-accent text-ui-accent-contrast flex items-center justify-center shadow-xs">
                <Check className="w-2.5 h-2.5" />
              </span>
            )}
          </div>
          <span className="px-1.5 py-1 text-[10px] font-medium truncate w-full text-center">
            {t('None')}
          </span>
        </button>

        {/* 11 Built-In Procedural Canvas & Paper Textures */}
        {SURFACE_TEXTURE_CATALOG.map((item) => {
          const selected = selectedId === item.id;
          const swatchUrl = swatches[item.id];
          return (
            <button
              key={item.id}
              type="button"
              data-testid={`canvas-texture-option-${item.id}`}
              aria-pressed={selected}
              onClick={() => handleSelectTexture(item.id)}
              title={`${td(item.label)} — ${td(item.desc)}`}
              className={`group relative flex flex-col rounded-ui-sm border overflow-hidden text-left transition-colors cursor-pointer ${
                selected
                  ? 'bg-ui-control-active border-ui-accent-border text-ui-primary'
                  : 'bg-ui-header border-ui-subtle text-ui-secondary hover:border-ui-default hover:text-ui-primary'
              }`}
            >
              <div
                className={`w-full ${compact ? 'h-9' : 'h-11'} relative border-b border-ui-subtle bg-[#f3efe8]`}
                style={
                  swatchUrl
                    ? {
                        backgroundImage: `url(${swatchUrl})`,
                        backgroundSize: 'cover',
                        backgroundPosition: 'center',
                      }
                    : undefined
                }
              >
                {selected && (
                  <span className="absolute top-1 right-1 w-3.5 h-3.5 rounded-full bg-ui-accent text-ui-accent-contrast flex items-center justify-center shadow-xs">
                    <Check className="w-2.5 h-2.5" />
                  </span>
                )}
              </div>
              <span className="px-1 py-1 text-[10px] font-medium truncate w-full text-center">
                {td(item.label)}
              </span>
            </button>
          );
        })}
      </div>

      {/* Texture Strength & Scale Controls when a surface is active */}
      {selectedId && (
        <div className="bg-ui-header border border-ui-subtle rounded-ui-md p-2.5 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[10px] text-ui-muted truncate">
              {td(SURFACE_TEXTURE_CATALOG.find((m) => m.id === selectedId)?.desc ?? '')}
            </span>
            {!isDefaultTuning && (
              <button
                type="button"
                onClick={handleResetTuning}
                title={t('Reset strength and scale to defaults')}
                className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-ui-xs text-[10px] text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer shrink-0"
              >
                <RotateCcw className="w-2.5 h-2.5" />
                <span>{t('Reset')}</span>
              </button>
            )}
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
            <label className="space-y-1 block">
              <div className="flex items-center justify-between text-[10px]">
                <span className="text-ui-muted">{t('Strength')}</span>
                <span
                  data-testid="canvas-texture-strength-value"
                  className="font-ui-mono tabular-nums text-ui-primary"
                >
                  {strengthPct}%
                </span>
              </div>
              <input
                type="range"
                data-testid="canvas-texture-strength-slider"
                min={5}
                max={100}
                step={1}
                value={strengthPct}
                onChange={(e) => handleStrengthChange(Number(e.target.value))}
                className="w-full cursor-pointer"
              />
            </label>

            <label className="space-y-1 block">
              <div className="flex items-center justify-between text-[10px]">
                <span className="text-ui-muted">{t('Scale')}</span>
                <span
                  data-testid="canvas-texture-scale-value"
                  className="font-ui-mono tabular-nums text-ui-primary"
                >
                  {scalePct}%
                </span>
              </div>
              <input
                type="range"
                data-testid="canvas-texture-scale-slider"
                min={25}
                max={300}
                step={5}
                value={scalePct}
                onChange={(e) => handleScaleChange(Number(e.target.value))}
                className="w-full cursor-pointer"
              />
            </label>
          </div>
        </div>
      )}

      {showOverlayHint && (
        <p className="text-[10px] text-ui-muted leading-relaxed">
          {t(
            'Applied as a non-destructive top overlay above all layers. Hidden from the Layers panel — change anytime via Edit → Canvas Texture.'
          )}
        </p>
      )}
    </div>
  );
};
