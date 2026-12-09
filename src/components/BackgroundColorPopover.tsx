import React, { useEffect, useRef, useState } from 'react';
import { Pipette, X } from 'lucide-react';
import { useToolStore } from '../stores';
import { notifyOccludersDirty } from './focus/focusHudUtils';
import { isImeComposing, useI18n } from '../i18n';

export interface BackgroundColorPreset {
  id: string;
  label: string;
  value: string;
}

export const QUICK_BG_COLOR_PRESETS: readonly BackgroundColorPreset[] = [
  { id: 'white', label: 'Pure White', value: '#ffffff' },
  { id: 'warm-paper', label: 'Warm Paper', value: '#f7f3e8' },
  { id: 'cream', label: 'Soft Cream', value: '#f2ead3' },
  { id: 'cool-paper', label: 'Cool Paper', value: '#eef2f6' },
  { id: 'light-gray', label: 'Light Gray', value: '#d4d4d8' },
  { id: 'mid-gray', label: 'Mid Gray', value: '#808080' },
  { id: 'charcoal', label: 'Dark Charcoal', value: '#262626' },
  { id: 'black', label: 'Pure Black', value: '#000000' },
  { id: 'soft-sky', label: 'Soft Sky', value: '#dce8f5' },
  { id: 'soft-sage', label: 'Soft Sage', value: '#e3eee2' },
  { id: 'soft-peach', label: 'Soft Peach', value: '#f7e4d8' },
  { id: 'soft-lavender', label: 'Soft Lavender', value: '#eae3f5' },
] as const;

function normalizeHex6Input(raw: string): string | null {
  const cleaned = raw.trim().replace(/^#/, '');
  if (/^[0-9a-fA-F]{3}$/.test(cleaned)) {
    const exp = cleaned
      .split('')
      .map((c) => c + c)
      .join('')
      .toLowerCase();
    return `#${exp}`;
  }
  if (/^[0-9a-fA-F]{6}$/.test(cleaned)) {
    return `#${cleaned.toLowerCase()}`;
  }
  return null;
}

export interface BackgroundColorPopoverProps {
  layerId: string;
  currentColor: string;
  anchorX: number;
  anchorY: number;
  primaryColorOverride?: string;
  onSelectColor: (layerId: string, color: string) => void;
  onClose: () => void;
}

export const BackgroundColorPopover: React.FC<BackgroundColorPopoverProps> = ({
  layerId,
  currentColor,
  anchorX,
  anchorY,
  primaryColorOverride,
  onSelectColor,
  onClose,
}) => {
  const { t, td } = useI18n();
  const storePrimary = useToolStore((s) => s.primaryColor);
  const effectivePrimary = primaryColorOverride ?? storePrimary ?? '#000000';

  const normalizedCurrent =
    currentColor.trim().toLowerCase() === 'transparent'
      ? 'transparent'
      : normalizeHex6Input(currentColor) ?? '#ffffff';
  const pickerHexValue = normalizedCurrent === 'transparent' ? '#ffffff' : normalizedCurrent;

  const [hexDraft, setHexDraft] = useState<string>(
    normalizedCurrent === 'transparent' ? '' : normalizedCurrent.toUpperCase()
  );
  const popoverRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setHexDraft(normalizedCurrent === 'transparent' ? '' : normalizedCurrent.toUpperCase());
  }, [normalizedCurrent]);

  useEffect(() => {
    notifyOccludersDirty();
    return () => notifyOccludersDirty();
  }, []);

  useEffect(() => {
    const handleOutside = (e: MouseEvent) => {
      if (popoverRef.current && !popoverRef.current.contains(e.target as Node)) {
        onClose();
      }
    };
    const handleKey = (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener('pointerdown', handleOutside);
    window.addEventListener('keydown', handleKey);
    return () => {
      window.removeEventListener('pointerdown', handleOutside);
      window.removeEventListener('keydown', handleKey);
    };
  }, [onClose]);

  const popoverW = 224;
  const popoverH = 216;
  const vw = typeof window !== 'undefined' ? window.innerWidth : 1280;
  const vh = typeof window !== 'undefined' ? window.innerHeight : 800;
  const left = Math.max(8, Math.min(anchorX - popoverW + 24, vw - popoverW - 8));
  const top = Math.max(8, Math.min(anchorY + 6, vh - popoverH - 8));

  const applyColor = (color: string) => {
    onSelectColor(layerId, color);
  };

  const commitHexDraft = () => {
    const norm = normalizeHex6Input(hexDraft);
    if (norm) {
      setHexDraft(norm.toUpperCase());
      applyColor(norm);
    } else {
      setHexDraft(normalizedCurrent === 'transparent' ? '' : normalizedCurrent.toUpperCase());
    }
  };

  return (
    <div
      ref={popoverRef}
      role="dialog"
      aria-label={t('Background Color')}
      data-testid="bg-color-popover"
      data-native-occluder="true"
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      onContextMenu={(e) => e.preventDefault()}
      className="fixed z-50 w-56 bg-ui-elevated border border-ui-default rounded-ui-md shadow-ui-popover p-2.5 space-y-2 text-[11px] text-ui-primary select-none"
      style={{ left: `${Math.round(left)}px`, top: `${Math.round(top)}px` }}
    >
      {/* Header */}
      <div className="flex items-center justify-between gap-2">
        <span className="text-[10px] font-medium uppercase tracking-wider text-ui-muted">
          {t('Background Color')}
        </span>
        <button
          type="button"
          onClick={onClose}
          title={t('Close (Esc)')}
          aria-label={t('Close')}
          className="w-4 h-4 rounded-ui-xs flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover cursor-pointer"
        >
          <X className="w-3 h-3" />
        </button>
      </div>

      {/* Quick Paper / Background Swatches + Transparent */}
      <div className="grid grid-cols-7 gap-1">
        {QUICK_BG_COLOR_PRESETS.map((preset) => {
          const isSelected = normalizedCurrent === preset.value;
          return (
            <button
              key={preset.id}
              type="button"
              data-testid={`bg-preset-${preset.id}`}
              onClick={() => applyColor(preset.value)}
              title={`${td(preset.label)} (${preset.value.toUpperCase()})`}
              className={`w-6 h-6 rounded-ui-xs transition-transform hover:scale-105 cursor-pointer ${
                isSelected
                  ? 'ring-2 ring-ui-accent ring-offset-1 ring-offset-[var(--ui-bg-elevated)]'
                  : 'border border-ui-default'
              }`}
              style={{ backgroundColor: preset.value }}
            />
          );
        })}
        <button
          type="button"
          data-testid="bg-preset-transparent"
          onClick={() => applyColor('transparent')}
          title={t('Transparent')}
          className={`w-6 h-6 rounded-ui-xs ui-layer-thumb-checker transition-transform hover:scale-105 cursor-pointer ${
            normalizedCurrent === 'transparent'
              ? 'ring-2 ring-ui-accent ring-offset-1 ring-offset-[var(--ui-bg-elevated)]'
              : 'border border-ui-default'
          }`}
        />
      </div>

      {/* Custom Color Picker + Hex Input */}
      <div className="flex items-center gap-1.5">
        <input
          type="color"
          data-testid="bg-color-native-input"
          aria-label={t('Custom Background Color')}
          value={pickerHexValue}
          onChange={(e) => {
            const norm = normalizeHex6Input(e.target.value);
            if (norm) {
              setHexDraft(norm.toUpperCase());
              applyColor(norm);
            }
          }}
          className="w-7 h-6 p-0 rounded-ui-xs border border-ui-default bg-transparent cursor-pointer shrink-0"
        />
        <input
          type="text"
          data-testid="bg-color-hex-input"
          aria-label={t('Background Hex Color')}
          value={hexDraft}
          placeholder="#FFFFFF"
          spellCheck={false}
          autoComplete="off"
          onChange={(e) => {
            const raw = e.target.value;
            setHexDraft(raw);
            const norm = normalizeHex6Input(raw);
            if (norm && raw.trim().replace(/^#/, '').length === 6) {
              applyColor(norm);
            }
          }}
          onBlur={commitHexDraft}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (isImeComposing(e)) return;
            if (e.key === 'Enter') {
              commitHexDraft();
              (e.currentTarget as HTMLInputElement).blur();
            } else if (e.key === 'Escape') {
              onClose();
            }
          }}
          className="flex-1 min-w-0 h-6 px-2 rounded-ui-xs bg-ui-input border border-ui-default font-ui-mono text-[11px] text-ui-primary select-text"
        />
      </div>

      {/* One-Click Use Current Active Color */}
      <button
        type="button"
        data-testid="bg-color-use-primary"
        onClick={() => applyColor(effectivePrimary)}
        className="w-full h-6 px-2 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle flex items-center justify-between gap-2 text-[10.5px] text-ui-primary transition-colors cursor-pointer"
      >
        <span className="flex items-center gap-1.5 truncate">
          <Pipette className="w-3 h-3 text-ui-icon-muted shrink-0" />
          <span className="truncate">{t('Use Current Color')}</span>
        </span>
        <span className="flex items-center gap-1 shrink-0 font-ui-mono text-[10px] text-ui-muted">
          <span
            className="w-3 h-3 rounded-ui-xs border border-ui-default"
            style={{ backgroundColor: effectivePrimary }}
          />
          <span>{effectivePrimary.toUpperCase()}</span>
        </span>
      </button>
    </div>
  );
};
