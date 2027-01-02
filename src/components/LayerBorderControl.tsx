import React from 'react';
import type { LayerStyles } from '../types/editor';
import { useI18n } from '../i18n';
import { DEFAULT_STROKE, MAX_STROKE_SIZE } from './LayerStylesModal';
import { ScrubSlider } from './ui';

/** Border effect of a layer or folder: the stroke of its layer styles, white until changed. */
export const borderStrokeOf = (styles?: LayerStyles) => ({
  ...DEFAULT_STROKE,
  color: '#ffffff',
  ...styles?.stroke,
});

type BorderStroke = ReturnType<typeof borderStrokeOf>;

export const BorderEffectSettings: React.FC<{
  stroke: BorderStroke;
  /** Why the layer cannot be changed, if it is locked. */
  lockTooltip?: string;
  onChange: (patch: Partial<BorderStroke>) => void;
}> = ({ stroke, lockTooltip, onChange }) => {
  const { t } = useI18n();
  return (
    <div className="space-y-2" title={lockTooltip}>
      <ScrubSlider
        size="xs"
        label={t('Width')}
        value={stroke.size}
        disabled={Boolean(lockTooltip)}
        min={0.5}
        max={MAX_STROKE_SIZE}
        step={0.5}
        fineStep={0.1}
        logarithmic
        unit="px"
        onChange={(size) => onChange({ size: Math.round(size * 10) / 10 })}
      />
      <label className="flex items-center justify-between text-[10px]">
        <span className="text-ui-muted">{t('Color')}</span>
        <input
          type="color"
          value={stroke.color}
          disabled={Boolean(lockTooltip)}
          onChange={(e) => onChange({ color: e.target.value })}
          className="w-5 h-4 bg-transparent cursor-pointer disabled:cursor-not-allowed disabled:opacity-40"
        />
      </label>
    </div>
  );
};
