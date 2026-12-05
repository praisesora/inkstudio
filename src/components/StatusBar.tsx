import React, { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Contrast, Crosshair, Grid2x2 } from 'lucide-react';
import {
  ToolType,
  BrushSettings,
  CanvasColorMode,
  CanvasDimensions,
  SoftProofSettings,
  CmykStandard,
} from '../types/editor';
import { ThemePreset } from '../types/settings';
import { DEFAULT_STATUS_BAR_MODULES, StatusBarModulesConfig } from '../types/workspace';
import {
  CAMERA_CHANGE_EVENT,
  CameraTransformState,
  formatZoomPercent,
} from '../hooks/useCanvasNavigation';
import { formatRotationDegrees } from '../utils/canvasUtils';
import { toolStoreActions, uiStoreActions, useDocumentStore } from '../stores';
import { getCanvasTextureLabel } from './CanvasTexturePicker';
import { notifyOccludersDirty } from './focus/focusHudUtils';
import { ScrubSlider, ToggleSwitch } from './ui';
import { isImeComposing, useI18n } from '../i18n';

export const STABILIZER_QUICK_PRESETS = [
  { id: 'off', label: 'Off', value: 0 },
  { id: 'sketch', label: 'Sketch', value: 5 },
  { id: 'ink', label: 'Ink', value: 15 },
  { id: 'precision', label: 'Precision', value: 30 },
] as const;

export type StabilizerModeType = 'weighted-ema' | 'pull-string';

export interface StabilizerModeConfig {
  mode: StabilizerModeType;
  pullStringRadiusPx: number;
}

export const STABILIZER_MODE_STORAGE_KEY = 'inkstudio:stabilizerMode';
export const STABILIZER_MODE_CHANGE_EVENT = 'ink:stabilizer-mode-change';
export const DEFAULT_STABILIZER_MODE: StabilizerModeConfig = {
  mode: 'weighted-ema',
  pullStringRadiusPx: 24,
};

function sanitizeStabilizerMode(raw: unknown): StabilizerModeConfig {
  if (!raw || typeof raw !== 'object') return { ...DEFAULT_STABILIZER_MODE };
  const obj = raw as Partial<StabilizerModeConfig>;
  const mode: StabilizerModeType = obj.mode === 'pull-string' ? 'pull-string' : 'weighted-ema';
  const radius = Number.isFinite(obj.pullStringRadiusPx)
    ? Math.max(8, Math.min(60, Math.round(Number(obj.pullStringRadiusPx))))
    : 24;
  return { mode, pullStringRadiusPx: radius };
}

function readStabilizerMode(): StabilizerModeConfig {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem(STABILIZER_MODE_STORAGE_KEY);
      if (raw) return sanitizeStabilizerMode(JSON.parse(raw));
    }
  } catch {
    // Ignore storage read errors
  }
  return { ...DEFAULT_STABILIZER_MODE };
}

function writeStabilizerMode(next: StabilizerModeConfig): StabilizerModeConfig {
  const clean = sanitizeStabilizerMode(next);
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(STABILIZER_MODE_STORAGE_KEY, JSON.stringify(clean));
    }
  } catch {
    // Ignore storage write errors
  }
  if (typeof window !== 'undefined' && typeof CustomEvent === 'function') {
    window.dispatchEvent(new CustomEvent(STABILIZER_MODE_CHANGE_EVENT, { detail: { ...clean } }));
  }
  return clean;
}

export interface CursorProOptionsConfig {
  showCenterDot: boolean;
  showCrosshair: boolean;
  showDirectionTick: boolean | null;
  centerDotMinRadiusCss: number;
}

export const CURSOR_PRO_OPTIONS_STORAGE_KEY = 'inkstudio:cursorProOptions';
export const CURSOR_PRO_OPTIONS_CHANGE_EVENT = 'ink:cursor-pro-options-change';
export const DEFAULT_CURSOR_PRO_OPTIONS: CursorProOptionsConfig = {
  showCenterDot: true,
  showCrosshair: false,
  showDirectionTick: null,
  centerDotMinRadiusCss: 14,
};

function sanitizeCursorProOptions(raw: unknown): CursorProOptionsConfig {
  if (!raw || typeof raw !== 'object') return { ...DEFAULT_CURSOR_PRO_OPTIONS };
  const obj = raw as Partial<CursorProOptionsConfig>;
  const showDirectionTick =
    obj.showDirectionTick === true ? true : obj.showDirectionTick === false ? false : null;
  const minRadius = Number.isFinite(obj.centerDotMinRadiusCss)
    ? Math.max(4, Math.min(48, Math.round(Number(obj.centerDotMinRadiusCss))))
    : 14;
  return {
    showCenterDot: obj.showCenterDot !== false,
    showCrosshair: Boolean(obj.showCrosshair),
    showDirectionTick,
    centerDotMinRadiusCss: minRadius,
  };
}

function readCursorProOptions(): CursorProOptionsConfig {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem(CURSOR_PRO_OPTIONS_STORAGE_KEY);
      if (raw) return sanitizeCursorProOptions(JSON.parse(raw));
    }
  } catch {
    // Ignore storage read errors
  }
  return { ...DEFAULT_CURSOR_PRO_OPTIONS };
}

function writeCursorProOptions(next: CursorProOptionsConfig): CursorProOptionsConfig {
  const clean = sanitizeCursorProOptions(next);
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(CURSOR_PRO_OPTIONS_STORAGE_KEY, JSON.stringify(clean));
    }
  } catch {
    // Ignore storage write errors
  }
  if (typeof window !== 'undefined' && typeof CustomEvent === 'function') {
    window.dispatchEvent(
      new CustomEvent(CURSOR_PRO_OPTIONS_CHANGE_EVENT, { detail: { ...clean } })
    );
  }
  return clean;
}

const CMYK_STANDARD_LABELS: Record<CmykStandard, string> = {
  'japan-color-2001': 'Japan Color 2001',
  'us-web-coated-swop': 'US Web Coated',
  'iso-coated-v2': 'ISO Coated v2',
};

interface StatusBarProps {
  cursorPos?: { x: number; y: number } | null;
  currentPressure?: number;
  tool: ToolType;
  brushSettings: BrushSettings;
  dimensions?: CanvasDimensions;
  zoom: number;
  rotation: number;
  onResetRotation: () => void;
  onResetZoomTo100?: () => void;
  colorMode?: CanvasColorMode;
  showCursorCoordinates?: boolean;
  showPressureInStatusBar?: boolean;
  modules?: Partial<StatusBarModulesConfig>;
  hasOpenDocument?: boolean;
  themePreset?: ThemePreset;
  softProofSettings?: SoftProofSettings;
  valueCheckEnabled?: boolean;
  onToggleValueCheck?: () => void;
}

export const StatusBar: React.FC<StatusBarProps> = React.memo(({
  tool,
  brushSettings,
  dimensions,
  zoom,
  rotation,
  onResetRotation,
  onResetZoomTo100,
  colorMode = 'color',
  showCursorCoordinates = true,
  showPressureInStatusBar = true,
  modules,
  hasOpenDocument = true,
  themePreset: _themePreset = 'modern',
  softProofSettings,
  valueCheckEnabled = false,
  onToggleValueCheck,
}) => {
  const { t, tc, td } = useI18n();
  const canvasTexture = useDocumentStore((s) => s.canvasTexture);
  const posTextRef = useRef<HTMLSpanElement>(null);
  const pressureBarRef = useRef<HTMLDivElement>(null);
  const pressureTextRef = useRef<HTMLSpanElement>(null);
  const rotationTextRef = useRef<HTMLSpanElement>(null);
  const zoomTextRef = useRef<HTMLSpanElement>(null);
  const stabTriggerRef = useRef<HTMLButtonElement>(null);
  const stabPopoverRef = useRef<HTMLDivElement>(null);
  const [stabPopoverOpen, setStabPopoverOpen] = useState(false);
  const [stabPopoverPos, setStabPopoverPos] = useState<{ bottom: number; left: number }>({
    bottom: 34,
    left: 16,
  });
  const [stabilizerMode, setStabilizerMode] = useState<StabilizerModeConfig>(readStabilizerMode);
  const stabilizerModeRef = useRef<StabilizerModeConfig>(stabilizerMode);
  stabilizerModeRef.current = stabilizerMode;

  const cursorTriggerRef = useRef<HTMLButtonElement>(null);
  const cursorPopoverRef = useRef<HTMLDivElement>(null);
  const [cursorPopoverOpen, setCursorPopoverOpen] = useState(false);
  const [cursorPopoverPos, setCursorPopoverPos] = useState<{ bottom: number; left: number }>({
    bottom: 34,
    left: 180,
  });
  const [cursorProOptions, setCursorProOptions] =
    useState<CursorProOptionsConfig>(readCursorProOptions);
  const cursorProOptionsRef = useRef<CursorProOptionsConfig>(cursorProOptions);
  cursorProOptionsRef.current = cursorProOptions;

  const updateStabilizerMode = useCallback((patch: Partial<StabilizerModeConfig>) => {
    const clean = writeStabilizerMode({ ...stabilizerModeRef.current, ...patch });
    stabilizerModeRef.current = clean;
    setStabilizerMode(clean);
  }, []);

  const updateCursorProOptions = useCallback((patch: Partial<CursorProOptionsConfig>) => {
    const clean = writeCursorProOptions({ ...cursorProOptionsRef.current, ...patch });
    cursorProOptionsRef.current = clean;
    setCursorProOptions(clean);
  }, []);

  const computeStabPopoverPos = useCallback(() => {
    if (typeof window === 'undefined') return { bottom: 34, left: 16 };
    const btn = stabTriggerRef.current;
    const width = 228;
    if (!btn) return { bottom: 34, left: 16 };
    const rect = btn.getBoundingClientRect();
    const left = Math.max(8, Math.min(window.innerWidth - width - 8, Math.round(rect.left)));
    const bottom = Math.max(32, Math.round(window.innerHeight - rect.top + 6));
    return { bottom, left };
  }, []);

  const computeCursorPopoverPos = useCallback(() => {
    if (typeof window === 'undefined') return { bottom: 34, left: 180 };
    const btn = cursorTriggerRef.current;
    const width = 228;
    if (!btn) return { bottom: 34, left: 180 };
    const rect = btn.getBoundingClientRect();
    const left = Math.max(8, Math.min(window.innerWidth - width - 8, Math.round(rect.left)));
    const bottom = Math.max(32, Math.round(window.innerHeight - rect.top + 6));
    return { bottom, left };
  }, []);

  useEffect(() => {
    if (typeof window === 'undefined') return;
    const onStabEvent = (ev: Event) => {
      const detail = (ev as CustomEvent<StabilizerModeConfig>).detail;
      if (detail && typeof detail === 'object') {
        setStabilizerMode(sanitizeStabilizerMode(detail));
      }
    };
    const onCursorEvent = (ev: Event) => {
      const detail = (ev as CustomEvent<CursorProOptionsConfig>).detail;
      if (detail && typeof detail === 'object') {
        setCursorProOptions(sanitizeCursorProOptions(detail));
      }
    };
    const onStorage = () => {
      setStabilizerMode(readStabilizerMode());
      setCursorProOptions(readCursorProOptions());
    };
    window.addEventListener(STABILIZER_MODE_CHANGE_EVENT, onStabEvent);
    window.addEventListener(CURSOR_PRO_OPTIONS_CHANGE_EVENT, onCursorEvent);
    window.addEventListener('storage', onStorage);
    return () => {
      window.removeEventListener(STABILIZER_MODE_CHANGE_EVENT, onStabEvent);
      window.removeEventListener(CURSOR_PRO_OPTIONS_CHANGE_EVENT, onCursorEvent);
      window.removeEventListener('storage', onStorage);
    };
  }, []);

  useEffect(() => {
    notifyOccludersDirty();
    return () => notifyOccludersDirty();
  }, [stabPopoverOpen, cursorPopoverOpen]);

  useEffect(() => {
    if (!stabPopoverOpen) return;
    const handleOutside = (e: MouseEvent) => {
      const target = e.target as Node;
      if (stabTriggerRef.current?.contains(target) || stabPopoverRef.current?.contains(target)) {
        return;
      }
      setStabPopoverOpen(false);
    };
    const handleKey = (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      if (e.key === 'Escape') setStabPopoverOpen(false);
    };
    window.addEventListener('mousedown', handleOutside);
    window.addEventListener('keydown', handleKey);
    return () => {
      window.removeEventListener('mousedown', handleOutside);
      window.removeEventListener('keydown', handleKey);
    };
  }, [stabPopoverOpen]);

  useEffect(() => {
    if (!cursorPopoverOpen) return;
    const handleOutside = (e: MouseEvent) => {
      const target = e.target as Node;
      if (cursorTriggerRef.current?.contains(target) || cursorPopoverRef.current?.contains(target)) {
        return;
      }
      setCursorPopoverOpen(false);
    };
    const handleKey = (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      if (e.key === 'Escape') setCursorPopoverOpen(false);
    };
    window.addEventListener('mousedown', handleOutside);
    window.addEventListener('keydown', handleKey);
    return () => {
      window.removeEventListener('mousedown', handleOutside);
      window.removeEventListener('keydown', handleKey);
    };
  }, [cursorPopoverOpen]);

  // Direct zero-rerender subscription to live camera events during native/JS zoom & rotation gestures
  useEffect(() => {
    if (!hasOpenDocument || typeof window === 'undefined') return;
    const handleCameraChange = (e: Event) => {
      const detail = (e as CustomEvent<CameraTransformState>).detail;
      if (!detail) return;
      if (rotationTextRef.current && Number.isFinite(detail.rotation)) {
        rotationTextRef.current.textContent = formatRotationDegrees(detail.rotation);
      }
      if (zoomTextRef.current && Number.isFinite(detail.zoom)) {
        zoomTextRef.current.textContent = formatZoomPercent(detail.zoom);
      }
    };
    window.addEventListener(CAMERA_CHANGE_EVENT, handleCameraChange);
    return () => window.removeEventListener(CAMERA_CHANGE_EVENT, handleCameraChange);
  }, [hasOpenDocument]);

  const resolvedModules: StatusBarModulesConfig = {
    ...DEFAULT_STATUS_BAR_MODULES,
    ...modules,
  };
  const showCoords = showCursorCoordinates && resolvedModules.cursorCoords;
  const showPressure = showPressureInStatusBar && resolvedModules.pressureMeter;

  useEffect(() => {
    let animId: number;
    let latestDetail: { x: number | null; y: number | null; pressure: number } | null = null;

    const handlePointerStat = (e: Event) => {
      latestDetail = (e as CustomEvent).detail;
      cancelAnimationFrame(animId);
      animId = requestAnimationFrame(() => {
        if (!latestDetail) return;
        if (posTextRef.current) {
          if (
            latestDetail.x !== null &&
            latestDetail.y !== null &&
            latestDetail.x !== undefined &&
            latestDetail.y !== undefined &&
            Number.isFinite(latestDetail.x) &&
            Number.isFinite(latestDetail.y)
          ) {
            posTextRef.current.textContent = `${Math.round(latestDetail.x)}, ${Math.round(latestDetail.y)}px`;
          } else {
            posTextRef.current.textContent = '— , —';
          }
        }
        if (pressureBarRef.current && pressureTextRef.current) {
          const percent = Math.round((latestDetail.pressure || 0) * 100);
          pressureBarRef.current.style.width = `${percent}%`;
          pressureTextRef.current.textContent = `${percent}%`;
        }
      });
    };

    window.addEventListener('canvas-pointer-stat', handlePointerStat);
    return () => {
      window.removeEventListener('canvas-pointer-stat', handlePointerStat);
      cancelAnimationFrame(animId);
    };
  }, []);

  return (
    <footer
      data-testid="status-bar"
      data-chrome-bar="status"
      data-theme-preset="modern"
      className="h-7 bg-ui-header border-t border-ui-subtle px-2 text-ui-secondary flex items-center justify-between gap-1.5 text-xs select-none z-20 shrink-0 overflow-x-auto no-scrollbar"
    >
      {/* Left Cluster: Tool Info, Canvas Info & Value Check */}
      <div className="flex items-center gap-1 shrink-0">
        {resolvedModules.toolInfo && (
          <div
            data-testid="status-module-tool-info"
            className="bg-ui-input border border-ui-subtle px-1.5 py-0.5 rounded-ui-sm flex items-center gap-1"
          >
            <span className="text-ui-primary capitalize font-medium text-[11px]">
              {tc('toolId', tool)}
            </span>
            <span className="text-ui-disabled">|</span>
            <span className="text-[10px] font-ui-mono text-ui-secondary">
              {brushSettings.smoothing ? t('Bézier') : t('Direct')}
            </span>
            <span className="text-ui-disabled">|</span>
            <button
              ref={stabTriggerRef}
              type="button"
              data-testid="status-stab-trigger"
              aria-expanded={stabPopoverOpen}
              title={t('Stabilizer Presets & Pull-String Mode')}
              onClick={() => {
                setCursorPopoverOpen(false);
                setStabPopoverOpen((prev) => {
                  if (!prev) {
                    setStabPopoverPos(computeStabPopoverPos());
                    return true;
                  }
                  return false;
                });
              }}
              className={`px-1 -mx-0.5 rounded-ui-xs font-ui-mono tabular-nums text-[10px] inline-flex items-center gap-1 transition-colors cursor-pointer ${
                stabPopoverOpen
                  ? 'bg-ui-control-active text-ui-accent'
                  : 'text-ui-accent hover:bg-ui-control-hover'
              }`}
            >
              <span>{t('Stab: {value}', { value: brushSettings.stabilization ?? 0 })}</span>
              {stabilizerMode.mode === 'pull-string' && (
                <span
                  data-testid="status-stab-pull-badge"
                  className="px-1 py-0 rounded-ui-xs bg-ui-accent/20 border border-ui-accent-border text-[9px] font-medium leading-tight text-ui-accent"
                >
                  {t('Pull')}
                </span>
              )}
            </button>
          </div>
        )}

        {stabPopoverOpen &&
          typeof document !== 'undefined' &&
          createPortal(
            <div
              ref={stabPopoverRef}
              role="menu"
              aria-label={t('Stabilizer Presets & Mode')}
              data-testid="status-stab-popover"
              data-native-occluder="true"
              onPointerDown={(e) => e.stopPropagation()}
              onWheel={(e) => e.stopPropagation()}
              style={{
                position: 'fixed',
                bottom: stabPopoverPos.bottom,
                left: stabPopoverPos.left,
                width: 228,
                zIndex: 1000,
              }}
              className="rounded-ui-md bg-ui-elevated border border-ui-default shadow-ui-popover p-2 text-[11px] text-ui-primary select-none space-y-2"
            >
              {/* Mode Segmented Toggle: CSP Smooth vs Pull-String */}
              <div className="space-y-1">
                <div className="text-[9.5px] uppercase tracking-wider text-ui-muted">
                  {t('Stabilizer Mode')}
                </div>
                <div className="grid grid-cols-2 gap-0.5 bg-ui-input p-0.5 rounded-ui-sm border border-ui-subtle">
                  <button
                    type="button"
                    data-testid="status-stab-mode-ema"
                    aria-pressed={stabilizerMode.mode === 'weighted-ema'}
                    onClick={() => updateStabilizerMode({ mode: 'weighted-ema' })}
                    className={`h-6 rounded-ui-xs text-[10px] font-medium transition-colors cursor-pointer ${
                      stabilizerMode.mode === 'weighted-ema'
                        ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border'
                        : 'text-ui-muted hover:text-ui-primary border border-transparent'
                    }`}
                  >
                    {t('CSP Smooth')}
                  </button>
                  <button
                    type="button"
                    data-testid="status-stab-mode-pull-string"
                    aria-pressed={stabilizerMode.mode === 'pull-string'}
                    onClick={() => updateStabilizerMode({ mode: 'pull-string' })}
                    className={`h-6 rounded-ui-xs text-[10px] font-medium transition-colors cursor-pointer ${
                      stabilizerMode.mode === 'pull-string'
                        ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border'
                        : 'text-ui-muted hover:text-ui-primary border border-transparent'
                    }`}
                  >
                    {t('Pull-String')}
                  </button>
                </div>
              </div>

              {/* Pull-String Radius Slider (8–60px) */}
              {stabilizerMode.mode === 'pull-string' && (
                <ScrubSlider
                  data-testid="status-pull-string-radius-slider"
                  label={t('String Radius')}
                  size="xs"
                  min={8}
                  max={60}
                  step={1}
                  defaultValue={24}
                  unit="px"
                  value={stabilizerMode.pullStringRadiusPx}
                  onChange={(v) => updateStabilizerMode({ pullStringRadiusPx: Math.round(v) })}
                />
              )}

              {/* Quick Stabilizer Strength Presets */}
              <div className="pt-1.5 border-t border-ui-subtle space-y-0.5">
                <div className="px-1 py-0.5 text-[9.5px] uppercase tracking-wider text-ui-muted">
                  {t('Stabilizer Presets')}
                </div>
                {STABILIZER_QUICK_PRESETS.map((preset) => {
                  const isSelected = Math.round(brushSettings.stabilization ?? 0) === preset.value;
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      role="menuitemradio"
                      aria-checked={isSelected}
                      data-testid={`status-stab-preset-${preset.id}`}
                      onClick={() => {
                        toolStoreActions.updateBrushSettings({ stabilization: preset.value });
                        setStabPopoverOpen(false);
                      }}
                      className={`w-full flex items-center justify-between px-2 py-1 rounded-ui-xs text-left cursor-pointer transition-colors ${
                        isSelected
                          ? 'bg-ui-control-active text-ui-accent font-medium'
                          : 'text-ui-secondary hover:text-ui-primary hover:bg-ui-control-hover'
                      }`}
                    >
                      <span>{t(preset.label)}</span>
                      <span className="font-ui-mono tabular-nums text-[10px] text-ui-muted">
                        {preset.value}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>,
            document.body
          )}

        {/* GPU Cursor Pro Options Trigger & Popover */}
        {resolvedModules.toolInfo && (
          <button
            ref={cursorTriggerRef}
            type="button"
            data-testid="status-cursor-trigger"
            aria-label={t('GPU Cursor Options')}
            aria-expanded={cursorPopoverOpen}
            title={t('GPU Brush Cursor Options (Center Dot, Crosshair, Direction Tick)')}
            onClick={() => {
              setStabPopoverOpen(false);
              setCursorPopoverOpen((prev) => {
                if (!prev) {
                  setCursorPopoverPos(computeCursorPopoverPos());
                  return true;
                }
                return false;
              });
            }}
            className={`h-[21px] px-1.5 rounded-ui-sm border flex items-center justify-center transition-colors cursor-pointer ${
              cursorPopoverOpen || cursorProOptions.showCrosshair
                ? 'bg-ui-control-active border-ui-accent-border text-ui-accent'
                : 'bg-ui-input border-ui-subtle text-ui-secondary hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
          >
            <Crosshair className="w-3 h-3 shrink-0" />
          </button>
        )}

        {cursorPopoverOpen &&
          typeof document !== 'undefined' &&
          createPortal(
            <div
              ref={cursorPopoverRef}
              role="dialog"
              aria-label={t('GPU Cursor Options')}
              data-testid="status-cursor-popover"
              data-native-occluder="true"
              onPointerDown={(e) => e.stopPropagation()}
              onWheel={(e) => e.stopPropagation()}
              style={{
                position: 'fixed',
                bottom: cursorPopoverPos.bottom,
                left: cursorPopoverPos.left,
                width: 228,
                zIndex: 1000,
              }}
              className="rounded-ui-md bg-ui-elevated border border-ui-default shadow-ui-popover p-2.5 text-[11px] text-ui-primary select-none space-y-2"
            >
              <div className="text-[9.5px] uppercase tracking-wider text-ui-muted pb-1 border-b border-ui-subtle">
                {t('GPU Cursor Options')}
              </div>

              <div className="space-y-1.5">
                <ToggleSwitch
                  data-testid="status-cursor-center-dot-toggle"
                  size="xs"
                  label={t('Center Dot')}
                  checked={cursorProOptions.showCenterDot}
                  onChange={(checked) => updateCursorProOptions({ showCenterDot: checked })}
                />
                <ToggleSwitch
                  data-testid="status-cursor-crosshair-toggle"
                  size="xs"
                  label={t('Crosshair')}
                  checked={cursorProOptions.showCrosshair}
                  onChange={(checked) => updateCursorProOptions({ showCrosshair: checked })}
                />
              </div>

              {cursorProOptions.showCenterDot && (
                <ScrubSlider
                  data-testid="status-cursor-dot-min-radius-slider"
                  label={t('Dot Min Radius')}
                  size="xs"
                  min={4}
                  max={48}
                  step={1}
                  defaultValue={14}
                  unit="px"
                  value={cursorProOptions.centerDotMinRadiusCss}
                  onChange={(v) =>
                    updateCursorProOptions({ centerDotMinRadiusCss: Math.round(v) })
                  }
                />
              )}

              <div className="pt-1.5 border-t border-ui-subtle space-y-1">
                <div className="text-[9.5px] uppercase tracking-wider text-ui-muted">
                  {t('Direction Tick')}
                </div>
                <div className="grid grid-cols-3 gap-0.5 bg-ui-input p-0.5 rounded-ui-sm border border-ui-subtle">
                  {(
                    [
                      { id: 'auto', label: 'Auto', value: null },
                      { id: 'on', label: 'On', value: true },
                      { id: 'off', label: 'Off', value: false },
                    ] as const
                  ).map((opt) => {
                    const selected = cursorProOptions.showDirectionTick === opt.value;
                    return (
                      <button
                        key={opt.id}
                        type="button"
                        data-testid={`status-cursor-tick-${opt.id}`}
                        aria-pressed={selected}
                        onClick={() => updateCursorProOptions({ showDirectionTick: opt.value })}
                        className={`h-6 rounded-ui-xs text-[10px] font-medium transition-colors cursor-pointer ${
                          selected
                            ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border'
                            : 'text-ui-muted hover:text-ui-primary border border-transparent'
                        }`}
                      >
                        {t(opt.label)}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>,
            document.body
          )}

        {resolvedModules.canvasInfo && (
          <div
            data-testid="status-module-canvas-info"
            className="bg-ui-input border border-ui-subtle px-1.5 py-0.5 rounded-ui-sm flex items-center gap-1 font-ui-mono tabular-nums text-[10px]"
          >
            {hasOpenDocument ? (
              <>
                {dimensions && (
                  <>
                    <span className="text-ui-primary" title={t('Canvas Dimensions')}>
                      {dimensions.width}×{dimensions.height}px
                    </span>
                    {dimensions.dpi ? (
                      <span className="text-ui-muted">{dimensions.dpi}dpi</span>
                    ) : null}
                    <span className="text-ui-disabled">|</span>
                  </>
                )}
                <span
                  className={`font-medium ${
                    colorMode === 'monochrome'
                      ? 'text-ui-warning'
                      : colorMode === 'grayscale'
                        ? 'text-ui-secondary'
                        : 'text-ui-accent'
                  }`}
                  title={t('Active Document Color Mode: {mode}', {
                    mode: tc('colorModeId', colorMode),
                  })}
                >
                  {colorMode === 'monochrome'
                    ? t('1-bit Manga')
                    : colorMode === 'grayscale'
                      ? t('Grayscale')
                      : t('Color RGB')}
                </span>
                {softProofSettings?.enabled && (
                  <>
                    <span className="text-ui-disabled">|</span>
                    <span
                      className="text-ui-accent font-medium"
                      title={
                        softProofSettings.gamutWarning
                          ? t('CMYK Soft Proofing: {standard} (Gamut Warning ON)', {
                              standard: softProofSettings.standard,
                            })
                          : t('CMYK Soft Proofing: {standard}', {
                              standard: softProofSettings.standard,
                            })
                      }
                    >
                      {t('[CMYK Proof: {label}]', {
                        label: CMYK_STANDARD_LABELS[softProofSettings.standard] || 'US Web Coated',
                      })}
                    </span>
                  </>
                )}
              </>
            ) : (
              <span className="text-ui-disabled italic">{t('No active document')}</span>
            )}
          </div>
        )}

        {resolvedModules.canvasInfo && hasOpenDocument && (
          <button
            type="button"
            data-testid="status-canvas-texture-button"
            onClick={() => uiStoreActions.setCanvasTextureModalOpen(true)}
            className={`px-1.5 py-0.5 rounded-ui-sm border font-ui-mono text-[10px] font-medium flex items-center gap-1 transition-colors cursor-pointer ${
              canvasTexture
                ? 'bg-ui-control-active border-ui-accent-border text-ui-accent hover:text-ui-primary'
                : 'bg-ui-input border-ui-subtle text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
            title={
              canvasTexture
                ? t('Canvas Texture: {name} ({strength}%) — Click to change', {
                    name: td(getCanvasTextureLabel(canvasTexture.textureId)),
                    strength: Math.round(canvasTexture.strength * 100),
                  })
                : t('Canvas Texture: None — Click to apply a canvas or paper texture')
            }
          >
            <Grid2x2 className="w-3 h-3 shrink-0" />
            <span className="max-w-[110px] truncate">
              {canvasTexture
                ? td(getCanvasTextureLabel(canvasTexture.textureId))
                : t('Texture')}
            </span>
          </button>
        )}

        {resolvedModules.valueCheck && hasOpenDocument && (valueCheckEnabled || onToggleValueCheck) && (
          <button
            type="button"
            data-testid={valueCheckEnabled ? 'status-value-check-badge' : 'status-value-check-toggle'}
            aria-pressed={valueCheckEnabled}
            onClick={onToggleValueCheck}
            className={`px-1.5 py-0.5 rounded-ui-sm border font-ui-mono text-[10px] font-medium flex items-center gap-1 transition-colors cursor-pointer ${
              valueCheckEnabled
                ? 'bg-ui-control-active border-ui-accent-border text-ui-accent hover:text-ui-primary'
                : 'bg-ui-input border-ui-subtle text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
            title={
              valueCheckEnabled
                ? t('1-Click Value Check (Live B/W Tone Check) is ON — Click or press Shift+Y to disable')
                : t('1-Click Value Check (Shift+Y) — Toggle Live B/W Tone Preview')
            }
          >
            <Contrast className="w-3 h-3 shrink-0" />
            <span>{valueCheckEnabled ? t('[Value Check: B/W]') : t('Value')}</span>
          </button>
        )}
      </div>

      {/* Right Cluster: Pointer Stats, Rotation & Zoom */}
      <div className="flex items-center gap-1 font-ui-mono tabular-nums text-xs shrink-0">
        {/* Coordinates */}
        {showCoords && (
          <div
            data-testid="status-module-cursor-coords"
            className="bg-ui-input border border-ui-subtle px-1.5 py-0.5 rounded-ui-sm flex items-center gap-1"
          >
            <span className="text-ui-muted text-[10px]">{t('Pos:')}</span>
            <span ref={posTextRef} className="text-ui-primary text-[11px] tabular-nums">
              — , —
            </span>
          </div>
        )}

        {/* Stylus Pressure Bar */}
        {showPressure && (
          <div
            data-testid="status-module-pressure"
            className="bg-ui-input border border-ui-subtle px-1.5 py-0.5 rounded-ui-sm flex items-center gap-1.5"
          >
            <span className="text-ui-muted text-[10px]">{t('Pressure:')}</span>
            <div className="w-10 h-1.5 bg-ui-control rounded-full overflow-hidden">
              <div
                ref={pressureBarRef}
                data-testid="status-pressure-bar-fill"
                className="h-full bg-ui-accent"
                style={{ width: `0%` }}
              />
            </div>
            <span ref={pressureTextRef} className="w-7 text-right text-ui-secondary text-[10px] tabular-nums">
              0%
            </span>
          </div>
        )}

        {/* Rotation & Zoom */}
        {resolvedModules.rotationZoom && (
          <>
            <div
              data-testid="status-module-rotation"
              onClick={hasOpenDocument ? onResetRotation : undefined}
              onDoubleClick={hasOpenDocument ? onResetRotation : undefined}
              className={`bg-ui-input border border-ui-subtle px-1.5 py-0.5 rounded-ui-sm flex items-center gap-1 transition-colors ${
                hasOpenDocument
                  ? 'cursor-pointer hover:bg-ui-control-hover text-ui-primary'
                  : 'opacity-40 pointer-events-none'
              }`}
              title={t('Canvas Rotation (Click or Double-click to Reset 0°)')}
            >
              <span className="text-ui-muted text-[10px]">{t('Angle:')}</span>
              <span
                ref={rotationTextRef}
                data-testid="status-rotation-readout"
                className="text-ui-primary font-medium text-[11px] tabular-nums"
              >
                {hasOpenDocument ? formatRotationDegrees(rotation) : '0°'}
              </span>
            </div>

            <div
              data-testid="status-module-zoom"
              onClick={hasOpenDocument ? onResetZoomTo100 : undefined}
              className={`bg-ui-input border border-ui-subtle px-1.5 py-0.5 rounded-ui-sm flex items-center gap-1 transition-colors ${
                hasOpenDocument
                  ? onResetZoomTo100
                    ? 'cursor-pointer hover:bg-ui-control-hover text-ui-primary'
                    : ''
                  : 'opacity-40 pointer-events-none'
              }`}
              title={
                onResetZoomTo100
                  ? t('Canvas Zoom Level (Click to Reset to 100% — Ctrl+1)')
                  : t('Canvas Zoom Level')
              }
            >
              <span className="text-ui-muted text-[10px]">{t('Zoom:')}</span>
              <span
                ref={zoomTextRef}
                data-testid="status-zoom-readout"
                className="text-ui-primary font-medium text-[11px] tabular-nums"
              >
                {hasOpenDocument ? formatZoomPercent(zoom) : '—'}
              </span>
            </div>
          </>
        )}
      </div>
    </footer>
  );
});

StatusBar.displayName = 'StatusBar';
