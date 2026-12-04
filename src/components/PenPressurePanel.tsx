import React, { useMemo, useState, useSyncExternalStore } from 'react';
import {
  ChevronDown,
  ChevronRight,
  ClipboardPaste,
  Copy,
  RotateCcw,
  Sliders,
} from 'lucide-react';
import type { BrushSettings, CspBrush } from '../types/editor';
import { getFactoryBrushDefaults } from '../utils/brushPresetManager';
import {
  DEFAULT_PRESSURE_SMOOTHING,
  PenPressureProfile,
  applyPenPressureProfile,
  buildPenMinSizePatch,
  buildPenPressureCurvePatch,
  buildPenPressureTogglePatch,
  buildResetPenPressurePatch,
  clampPressureGamma,
  clampPressureSmoothing,
  extractPenPressureProfile,
  hasCustomPenPressure,
  pressureGammaToSensitivity,
  pressureSensitivityToGamma,
  resolveEffectiveBrushPressureCurve,
  sanitizePressureInputRange,
} from '../utils/pressureCurve';
import { PressureCurveEditor } from './PressureCurveEditor';
import { ScrubSlider, SectionDisclosure, ToggleSwitch } from './ui';
import { useI18n } from '../i18n';

let copiedPenPressureProfile: PenPressureProfile | null = null;
const clipboardListeners = new Set<() => void>();

function notifyClipboardListeners(): void {
  clipboardListeners.forEach((fn) => fn());
}

function subscribeClipboard(listener: () => void): () => void {
  clipboardListeners.add(listener);
  return () => {
    clipboardListeners.delete(listener);
  };
}

export function getCopiedPenPressureProfile(): PenPressureProfile | null {
  return copiedPenPressureProfile;
}

export function setCopiedPenPressureProfile(profile: PenPressureProfile | null): void {
  copiedPenPressureProfile = profile;
  notifyClipboardListeners();
}

export function clearCopiedPenPressureProfile(): void {
  if (copiedPenPressureProfile === null) return;
  copiedPenPressureProfile = null;
  notifyClipboardListeners();
}

export interface PenPressurePanelProps {
  layout?: 'inspector' | 'studio' | 'popover';
  brushSettings: BrushSettings;
  presetId: string;
  customBrushes?: CspBrush[];
  onPatch: (patch: Partial<BrushSettings>) => void;
  liveInputPressure?: number | null;
  onOpenStudioPressure?: () => void;
  showToast?: (msg: string) => void;
}

function formatSignedPercent(v: number): string {
  const rounded = Math.round(v);
  if (rounded > 0) return `+${rounded}%`;
  return `${rounded}%`;
}

export const PenPressurePanel: React.FC<PenPressurePanelProps> = ({
  layout = 'inspector',
  brushSettings,
  presetId,
  customBrushes,
  onPatch,
  liveInputPressure,
  onOpenStudioPressure,
  showToast,
}) => {
  const { t } = useI18n();
  const isStudio = layout === 'studio';
  const isPopover = layout === 'popover';
  const sliderSize = isStudio ? 'sm' : 'xs';
  const toggleSize = isStudio ? 'sm' : 'xs';

  const copiedProfile = useSyncExternalStore(
    subscribeClipboard,
    getCopiedPenPressureProfile,
    getCopiedPenPressureProfile
  );

  const [calibrationOpen, setCalibrationOpen] = useState<boolean>(isStudio);
  const [targetsOpen, setTargetsOpen] = useState<boolean>(true);
  const [curveOpen, setCurveOpen] = useState<boolean>(true);

  const factoryDefaults = useMemo(
    () => getFactoryBrushDefaults(presetId, customBrushes),
    [presetId, customBrushes]
  );

  const isCustomized = useMemo(
    () => hasCustomPenPressure(brushSettings, factoryDefaults),
    [brushSettings, factoryDefaults]
  );

  const pressureEnabled = brushSettings.usePressure !== false;
  const effectiveCurve = useMemo(
    () => resolveEffectiveBrushPressureCurve(brushSettings),
    [brushSettings]
  );
  const gamma = clampPressureGamma(brushSettings.pressureCurveGamma);
  const sensitivity = pressureGammaToSensitivity(gamma);
  const { inputMin, inputMax } = sanitizePressureInputRange(
    brushSettings.pressureInputMin,
    brushSettings.pressureInputMax
  );
  const pressureSmoothing = clampPressureSmoothing(brushSettings.pressureSmoothing);
  const ignoreGlobal = Boolean(brushSettings.ignoreGlobalPressureCurve);

  const minSizePct = Math.round(
    Math.max(
      0,
      Math.min(100, (brushSettings.minSizeFactor ?? brushSettings.sizeSensor?.pressureMin ?? 0.05) * 100)
    )
  );
  const opacityPressureOn = Boolean(brushSettings.opacitySensor?.usePressure);
  const opacityMinPct = Math.round(
    Math.max(0, Math.min(100, (brushSettings.opacitySensor?.pressureMin ?? 0) * 100))
  );
  const densityPressureOn = Boolean(brushSettings.densitySensor?.usePressure);
  const densityMinPct = Math.round(
    Math.max(0, Math.min(100, (brushSettings.densitySensor?.pressureMin ?? 0) * 100))
  );

  const handleTogglePressure = (enabled: boolean) => {
    onPatch(buildPenPressureTogglePatch(brushSettings, enabled));
  };

  const handleCopyProfile = () => {
    setCopiedPenPressureProfile(extractPenPressureProfile(brushSettings));
    showToast?.(t('Copied pressure settings'));
  };

  const handlePasteProfile = () => {
    if (!copiedProfile) return;
    onPatch(applyPenPressureProfile(brushSettings, copiedProfile));
    showToast?.(t('Pasted pressure settings'));
  };

  const handleResetPressure = () => {
    onPatch(buildResetPenPressurePatch(brushSettings, factoryDefaults));
    showToast?.(t('Pressure settings reset to pen default'));
  };

  const handleInputMinChange = (pct: number) => {
    const lo = Math.max(0, Math.min(0.85, pct / 100));
    const hi = Math.max(lo + 0.05, inputMax);
    onPatch({ pressureInputMin: lo, pressureInputMax: hi });
  };

  const handleInputMaxChange = (pct: number) => {
    const hi = Math.max(0.15, Math.min(1.0, pct / 100));
    const lo = Math.min(inputMin, hi - 0.05);
    onPatch({ pressureInputMin: lo, pressureInputMax: hi });
  };

  const actionButtons = (
    <div className="flex items-center gap-1">
      <button
        type="button"
        data-testid="pen-pressure-copy-btn"
        onClick={handleCopyProfile}
        title={t('Copy pressure settings from this pen')}
        className="h-5 px-1.5 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-[10px] text-ui-secondary hover:text-ui-primary flex items-center gap-1 cursor-pointer transition-colors"
      >
        <Copy className="w-2.5 h-2.5 shrink-0" />
        <span>{t('Copy')}</span>
      </button>
      <button
        type="button"
        data-testid="pen-pressure-paste-btn"
        disabled={!copiedProfile}
        onClick={handlePasteProfile}
        title={t('Paste pressure settings onto this pen')}
        className={`h-5 px-1.5 rounded-ui-xs border text-[10px] flex items-center gap-1 transition-colors ${
          copiedProfile
            ? 'bg-ui-control hover:bg-ui-control-hover border-ui-subtle text-ui-secondary hover:text-ui-primary cursor-pointer'
            : 'bg-ui-input border-ui-subtle text-ui-disabled opacity-50 cursor-not-allowed'
        }`}
      >
        <ClipboardPaste className="w-2.5 h-2.5 shrink-0" />
        <span>{t('Paste')}</span>
      </button>
      <button
        type="button"
        data-testid="pen-pressure-reset-btn"
        disabled={!isCustomized}
        onClick={handleResetPressure}
        title={t('Reset pressure settings to this pen default')}
        className={`h-5 px-1.5 rounded-ui-xs border text-[10px] flex items-center gap-1 transition-colors ${
          isCustomized
            ? 'bg-ui-control hover:bg-ui-control-hover border-ui-subtle text-ui-secondary hover:text-ui-primary cursor-pointer'
            : 'bg-ui-input border-ui-subtle text-ui-disabled opacity-50 cursor-not-allowed'
        }`}
      >
        <RotateCcw className="w-2.5 h-2.5 shrink-0" />
        <span>{t('Reset')}</span>
      </button>
    </div>
  );

  const sensitivityControl = (
    <div className="space-y-0.5">
      <ScrubSlider
        data-testid="pen-pressure-sensitivity-slider"
        size={sliderSize}
        label={t('Sensitivity')}
        min={-100}
        max={100}
        step={1}
        defaultValue={0}
        value={sensitivity}
        formatValue={formatSignedPercent}
        onChange={(v) => onPatch({ pressureCurveGamma: pressureSensitivityToGamma(v) })}
        title={t('Adjust how lightly or firmly you need to press with this pen')}
      />
      <div className="flex items-center justify-between text-[9px] text-ui-muted px-0.5 select-none">
        <span>{t('Firmer')}</span>
        <span>{t('Balanced')}</span>
        <span>{t('Lighter')}</span>
      </div>
    </div>
  );

  const curveControl = (
    <PressureCurveEditor
      variant="compact"
      presets="pen"
      showHeader={false}
      showEnabledToggle={false}
      showTestStrip={false}
      height={isStudio ? 164 : isPopover ? 132 : 140}
      gamma={gamma}
      inputMin={inputMin}
      inputMax={inputMax}
      liveInputPressure={liveInputPressure}
      disabled={!pressureEnabled}
      value={{
        enabled: pressureEnabled,
        preset: 'custom',
        points: effectiveCurve,
      }}
      onChange={(next) => onPatch(buildPenPressureCurvePatch(brushSettings, next.points))}
    />
  );

  const targetsControls = (
    <div className={`space-y-2 ${!pressureEnabled ? 'opacity-50 pointer-events-none' : ''}`}>
      <ScrubSlider
        data-testid="pen-pressure-min-size-slider"
        size={sliderSize}
        label={t('Min Size')}
        min={0}
        max={100}
        step={1}
        defaultValue={Math.round((factoryDefaults?.minSizeFactor ?? 0.05) * 100)}
        unit="%"
        value={minSizePct}
        onChange={(v) => onPatch(buildPenMinSizePatch(brushSettings, v / 100))}
      />

      <div className="pt-1.5 border-t border-ui-subtle space-y-1.5">
        <ToggleSwitch
          data-testid="pen-pressure-opacity-toggle"
          size={toggleSize}
          label={t('Opacity by Pressure')}
          checked={opacityPressureOn}
          onChange={(checked) =>
            onPatch({
              opacitySensor: {
                ...(brushSettings.opacitySensor || {}),
                usePressure: checked,
              },
            })
          }
        />
        {opacityPressureOn && (
          <ScrubSlider
            data-testid="pen-pressure-opacity-min-slider"
            size={sliderSize}
            label={t('Min Opacity')}
            min={0}
            max={100}
            step={1}
            defaultValue={0}
            unit="%"
            value={opacityMinPct}
            onChange={(v) =>
              onPatch({
                opacitySensor: {
                  ...(brushSettings.opacitySensor || {}),
                  usePressure: true,
                  pressureMin: v / 100,
                },
              })
            }
          />
        )}
      </div>

      <div className="pt-1.5 border-t border-ui-subtle space-y-1.5">
        <ToggleSwitch
          data-testid="pen-pressure-flow-toggle"
          size={toggleSize}
          label={t('Flow by Pressure')}
          checked={densityPressureOn}
          onChange={(checked) =>
            onPatch({
              densitySensor: {
                ...(brushSettings.densitySensor || {}),
                usePressure: checked,
              },
            })
          }
        />
        {densityPressureOn && (
          <ScrubSlider
            data-testid="pen-pressure-flow-min-slider"
            size={sliderSize}
            label={t('Min Flow')}
            min={0}
            max={100}
            step={1}
            defaultValue={0}
            unit="%"
            value={densityMinPct}
            onChange={(v) =>
              onPatch({
                densitySensor: {
                  ...(brushSettings.densitySensor || {}),
                  usePressure: true,
                  pressureMin: v / 100,
                },
              })
            }
          />
        )}
      </div>
    </div>
  );

  const calibrationControls = (
    <div className={`space-y-2 ${!pressureEnabled ? 'opacity-50 pointer-events-none' : ''}`}>
      <ScrubSlider
        data-testid="pen-pressure-input-min-slider"
        size={sliderSize}
        label={t('Start Threshold')}
        min={0}
        max={80}
        step={1}
        defaultValue={0}
        unit="%"
        value={Math.round(inputMin * 100)}
        onChange={handleInputMinChange}
        title={t('Ignore ultra-light stylus touches below this pressure threshold')}
      />
      <ScrubSlider
        data-testid="pen-pressure-input-max-slider"
        size={sliderSize}
        label={t('Max Pressure')}
        min={20}
        max={100}
        step={1}
        defaultValue={100}
        unit="%"
        value={Math.round(inputMax * 100)}
        onChange={handleInputMaxChange}
        title={t('Reach full 100% output at this input pressure (lower = easier to reach max size)')}
      />
      <ScrubSlider
        data-testid="pen-pressure-smoothing-slider"
        size={sliderSize}
        label={t('Pressure Smoothing')}
        min={0}
        max={100}
        step={1}
        defaultValue={Math.round(DEFAULT_PRESSURE_SMOOTHING * 100)}
        unit="%"
        value={Math.round(pressureSmoothing * 100)}
        onChange={(v) => onPatch({ pressureSmoothing: v / 100 })}
        title={t('Smooth out pen pressure jitter (0% = raw instantaneous response)')}
      />
      <ToggleSwitch
        data-testid="pen-pressure-ignore-global-toggle"
        size={toggleSize}
        label={t('Bypass Global Curve')}
        description={
          isStudio
            ? t('Use only this pen pressure curve and ignore the global tablet curve in Settings')
            : undefined
        }
        title={t('Use only this pen pressure curve and ignore the global tablet curve in Settings')}
        checked={ignoreGlobal}
        onChange={(checked) => onPatch({ ignoreGlobalPressureCurve: checked })}
      />
    </div>
  );

  if (isStudio) {
    return (
      <div data-testid="pen-pressure-panel" className="divide-y divide-ui-subtle">
        <SectionDisclosure
          title={t('Pen Pressure Curve')}
          summary={
            !pressureEnabled
              ? t('Off')
              : sensitivity !== 0
                ? formatSignedPercent(sensitivity)
                : isCustomized
                  ? t('Custom')
                  : t('Default')
          }
          summaryTone={pressureEnabled && isCustomized ? 'accent' : 'muted'}
          open={curveOpen}
          onToggle={() => setCurveOpen((v) => !v)}
          divider={false}
          bodyClassName="space-y-2.5"
        >
          <div className="flex items-center justify-between gap-2">
            <ToggleSwitch
              data-testid="pen-pressure-enabled-toggle"
              size="sm"
              label={t('Enable Pen Pressure')}
              checked={pressureEnabled}
              onChange={handleTogglePressure}
            />
          </div>

          <div className="flex items-center justify-between gap-1.5">
            <span className="text-[10px] text-ui-muted truncate">
              {t('Draw on the scratchpad to monitor live input')}
            </span>
            {actionButtons}
          </div>

          {curveControl}
          {pressureEnabled && sensitivityControl}
        </SectionDisclosure>

        <SectionDisclosure
          title={t('Pressure Targets')}
          summary={
            pressureEnabled
              ? `${minSizePct}%`
              : t('Off')
          }
          summaryTone={
            pressureEnabled && (opacityPressureOn || densityPressureOn) ? 'accent' : 'muted'
          }
          open={targetsOpen}
          onToggle={() => setTargetsOpen((v) => !v)}
          divider={false}
          bodyClassName="space-y-2.5"
        >
          {targetsControls}
        </SectionDisclosure>

        <SectionDisclosure
          title={t('Input Range & Smoothing')}
          summary={
            inputMin > 0.005 || inputMax < 0.995 || ignoreGlobal
              ? `${Math.round(inputMin * 100)}–${Math.round(inputMax * 100)}%`
              : `${Math.round(pressureSmoothing * 100)}%`
          }
          summaryTone={
            inputMin > 0.005 || inputMax < 0.995 || ignoreGlobal ? 'accent' : 'muted'
          }
          open={calibrationOpen}
          onToggle={() => setCalibrationOpen((v) => !v)}
          divider={false}
          bodyClassName="space-y-2.5"
        >
          {calibrationControls}
        </SectionDisclosure>
      </div>
    );
  }

  return (
    <div data-testid="pen-pressure-panel" className="space-y-2">
      <div className="flex items-center justify-between gap-1.5">
        <ToggleSwitch
          data-testid="pen-pressure-enabled-toggle"
          size="xs"
          label={t('Pen Pressure')}
          checked={pressureEnabled}
          onChange={handleTogglePressure}
        />
        {isCustomized && (
          <span className="px-1.5 py-0.5 rounded-ui-xs bg-ui-accent-subtle text-ui-accent text-[9px] font-medium shrink-0">
            {t('Custom')}
          </span>
        )}
      </div>

      <div className="flex items-center justify-between gap-1">
        {actionButtons}
        {onOpenStudioPressure && (
          <button
            type="button"
            data-testid="pen-pressure-open-studio-btn"
            onClick={onOpenStudioPressure}
            title={t('Open Pressure tab in Brush Studio')}
            className="h-5 px-1.5 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-[10px] text-ui-accent flex items-center gap-1 cursor-pointer shrink-0 transition-colors"
          >
            <Sliders className="w-2.5 h-2.5" />
            <span>{t('Studio')}</span>
          </button>
        )}
      </div>

      {pressureEnabled && (
        <>
          {curveControl}
          {sensitivityControl}
          <div className="pt-1 border-t border-ui-subtle">{targetsControls}</div>

          {/* Collapsible Fine Calibration */}
          <div className="pt-1 border-t border-ui-subtle">
            <button
              type="button"
              data-testid="pen-pressure-calibration-toggle"
              onClick={() => setCalibrationOpen((v) => !v)}
              className="w-full flex items-center justify-between py-0.5 text-[10px] font-medium text-ui-secondary hover:text-ui-primary cursor-pointer"
            >
              <span className="flex items-center gap-1">
                {calibrationOpen ? (
                  <ChevronDown className="w-3 h-3 text-ui-muted" />
                ) : (
                  <ChevronRight className="w-3 h-3 text-ui-muted" />
                )}
                <span>{t('Input Range & Smoothing')}</span>
              </span>
              <span className="font-ui-mono tabular-nums text-[9.5px] text-ui-muted">
                {Math.round(inputMin * 100)}–{Math.round(inputMax * 100)}%
              </span>
            </button>
            {calibrationOpen && <div className="pt-1.5">{calibrationControls}</div>}
          </div>
        </>
      )}
    </div>
  );
};
