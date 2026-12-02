import React, { useCallback, useMemo, useState } from 'react';
import {
  ScrubSlider,
  SectionDisclosure,
  SegmentedControl,
  ToggleSwitch,
  formatNumericValue,
  type ScrubSliderVariant,
} from '../ui';
import { t } from '../../i18n';

export interface StudioSectionProps {
  title: string;
  summary?: React.ReactNode;
  summaryTone?: 'default' | 'accent' | 'success' | 'muted';
  defaultOpen?: boolean;
  divider?: boolean;
  children: React.ReactNode;
}

export const StudioSection: React.FC<StudioSectionProps> = ({
  title,
  summary,
  summaryTone = 'muted',
  defaultOpen = true,
  divider = true,
  children,
}) => {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <SectionDisclosure
      title={title}
      open={open}
      onToggle={() => setOpen((prev) => !prev)}
      summary={summary}
      summaryTone={summaryTone}
      divider={divider}
      bodyClassName="space-y-2.5"
    >
      {children}
    </SectionDisclosure>
  );
};

export interface StudioSliderProps {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  defaultValue?: number;
  unit?: string;
  variant?: ScrubSliderVariant;
  logarithmic?: boolean;
  valueLabel?: string;
  onChange: (value: number) => void;
  onCommit?: (value: number) => void;
}

function inferUnitFromLabel(valueLabel?: string): string {
  if (!valueLabel) return '';
  const match = valueLabel.trim().match(/(%|px|°|deg|mm| LPI|x)$/i);
  return match ? match[1] : '';
}

function inferVariantFromLabel(label: string): ScrubSliderVariant {
  const lower = label.toLowerCase();
  if (lower.includes('opacity') || label.includes('不透明度')) return 'opacity';
  if (
    (lower.includes('size') || label.includes('サイズ')) &&
    !lower.includes('jitter') &&
    !lower.includes('min') &&
    !label.includes('ジッター') &&
    !label.includes('最小') &&
    !label.includes('ランダム')
  ) {
    return 'size';
  }
  return 'default';
}

export const StudioSlider: React.FC<StudioSliderProps> = React.memo(
  ({
    label,
    value,
    min,
    max,
    step = 1,
    defaultValue,
    unit,
    variant,
    logarithmic,
    valueLabel,
    onChange,
    onCommit,
  }) => {
    const resolvedUnit = unit ?? inferUnitFromLabel(valueLabel);
    const resolvedVariant = variant ?? inferVariantFromLabel(label);

    const formatValue = useCallback(
      (v: number) => {
        if (valueLabel !== undefined && Math.abs(v - value) < 1e-6) {
          return valueLabel;
        }
        return formatNumericValue(v, step, resolvedUnit);
      },
      [resolvedUnit, step, value, valueLabel]
    );

    return (
      <ScrubSlider
        label={label}
        value={value}
        min={min}
        max={max}
        step={step}
        defaultValue={defaultValue}
        unit={resolvedUnit}
        variant={resolvedVariant}
        logarithmic={logarithmic}
        formatValue={valueLabel !== undefined ? formatValue : undefined}
        onChange={onChange}
        onCommit={onCommit}
      />
    );
  }
);
StudioSlider.displayName = 'StudioSlider';

export interface StudioToggleProps {
  label: string;
  description?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}

export const StudioToggle: React.FC<StudioToggleProps> = React.memo(
  ({ label, description, checked, onChange }) => (
    <ToggleSwitch
      label={label}
      description={description}
      checked={checked}
      onChange={onChange}
      size="sm"
    />
  )
);
StudioToggle.displayName = 'StudioToggle';

export interface StudioSegmentedProps<T extends string> {
  label: string;
  value: T;
  options: Array<{ id: T; label: string }>;
  onChange: (val: T) => void;
}

export function StudioSegmented<T extends string>({
  label,
  value,
  options,
  onChange,
}: StudioSegmentedProps<T>) {
  const mappedOptions = useMemo(
    () => options.map((opt) => ({ value: opt.id, label: opt.label })),
    [options]
  );

  return (
    <div className="space-y-1">
      <div className="text-[10.5px] text-ui-secondary leading-tight">{label}</div>
      <SegmentedControl<T>
        aria-label={label}
        value={value}
        options={mappedOptions}
        onChange={onChange}
        fullWidth
        wrap={options.length > 4}
        size="sm"
      />
    </div>
  );
}

export function readImageFileAsDataUrl(file: File): Promise<{
  dataUrl: string;
  image: HTMLImageElement;
  width: number;
  height: number;
}> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error(t('Failed to read image file.')));
    reader.onload = () => {
      const dataUrl = String(reader.result || '');
      const img = new Image();
      img.onload = () =>
        resolve({
          dataUrl,
          image: img,
          width: img.naturalWidth || img.width || 128,
          height: img.naturalHeight || img.height || 128,
        });
      img.onerror = () => reject(new Error(t('Unsupported or corrupted image file.')));
      img.src = dataUrl;
    };
    reader.readAsDataURL(file);
  });
}
