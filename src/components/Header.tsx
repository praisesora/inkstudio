import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import {
  Minus,
  Plus,
  Users,
  Palette,
  Settings,
  RotateCcw,
  FlipHorizontal,
  FlipVertical,
  Contrast,
  Maximize2,
  Minimize2,
  X,
  Crosshair,
} from 'lucide-react';
import {
  CanvasDimensions,
  MenuSection,
  CanvasColorMode,
  SoftProofSettings,
  DocumentTab,
} from '../types/editor';
import { ThemePreset } from '../types/settings';
import {
  CAMERA_CHANGE_EVENT,
  CameraTransformState,
  formatZoomPercent,
} from '../hooks/useCanvasNavigation';
import { formatRotationDegrees } from '../utils/canvasUtils';
import { MenuBar } from './MenuBar';
import { WindowControls } from './WindowControls';
import { CommandBar, WorkspaceCommandHandlers } from './CommandBar';
import { notifyOccludersDirty } from './focus/focusHudUtils';
import { ScrubSlider, ToggleSwitch } from './ui';
import { isImeComposing, useI18n } from '../i18n';

export type SymmetryRulerMode =
  | 'off'
  | 'vertical'
  | 'horizontal'
  | 'quadrant'
  | 'radial'
  | 'kaleidoscope';

export interface SymmetryRulerState {
  enabled: boolean;
  visible: boolean;
  mode: SymmetryRulerMode;
  centerX: number;
  centerY: number;
  angleDeg: number;
  radialCount: number;
}

export const SYMMETRY_RULER_STORAGE_KEY = 'inkstudio:symmetryRuler';
export const SYMMETRY_RULER_CHANGE_EVENT = 'ink:symmetry-ruler-change';

export const DEFAULT_SYMMETRY_RULER: SymmetryRulerState = {
  enabled: false,
  visible: true,
  mode: 'vertical',
  centerX: 0.5,
  centerY: 0.5,
  angleDeg: 0,
  radialCount: 6,
};

const VALID_SYMMETRY_MODES = new Set<SymmetryRulerMode>([
  'off',
  'vertical',
  'horizontal',
  'quadrant',
  'radial',
  'kaleidoscope',
]);

function sanitizeSymmetryState(raw: unknown): SymmetryRulerState {
  if (!raw || typeof raw !== 'object') return { ...DEFAULT_SYMMETRY_RULER };
  const obj = raw as Partial<SymmetryRulerState>;
  const mode =
    typeof obj.mode === 'string' && VALID_SYMMETRY_MODES.has(obj.mode as SymmetryRulerMode)
      ? (obj.mode as SymmetryRulerMode)
      : DEFAULT_SYMMETRY_RULER.mode;
  const cx = Number.isFinite(obj.centerX) ? Math.max(0, Math.min(1, Number(obj.centerX))) : 0.5;
  const cy = Number.isFinite(obj.centerY) ? Math.max(0, Math.min(1, Number(obj.centerY))) : 0.5;
  const angle = Number.isFinite(obj.angleDeg)
    ? Math.max(-180, Math.min(180, Math.round(Number(obj.angleDeg))))
    : 0;
  const count = Number.isFinite(obj.radialCount)
    ? Math.max(2, Math.min(16, Math.round(Number(obj.radialCount))))
    : 6;
  return {
    enabled: Boolean(obj.enabled),
    visible: obj.visible !== false,
    mode,
    centerX: cx,
    centerY: cy,
    angleDeg: angle,
    radialCount: count,
  };
}

function readSymmetryRulerState(): SymmetryRulerState {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem(SYMMETRY_RULER_STORAGE_KEY);
      if (raw) return sanitizeSymmetryState(JSON.parse(raw));
    }
  } catch {
    // Ignore storage read errors
  }
  return { ...DEFAULT_SYMMETRY_RULER };
}

function writeSymmetryRulerState(next: SymmetryRulerState): SymmetryRulerState {
  const clean = sanitizeSymmetryState(next);
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(SYMMETRY_RULER_STORAGE_KEY, JSON.stringify(clean));
    }
  } catch {
    // Ignore storage write errors
  }
  if (typeof window !== 'undefined' && typeof CustomEvent === 'function') {
    window.dispatchEvent(new CustomEvent(SYMMETRY_RULER_CHANGE_EVENT, { detail: { ...clean } }));
  }
  return clean;
}

const SYMMETRY_MODE_OPTIONS: ReadonlyArray<{ id: Exclude<SymmetryRulerMode, 'off'>; label: string }> = [
  { id: 'vertical', label: 'Vertical' },
  { id: 'horizontal', label: 'Horizontal' },
  { id: 'quadrant', label: 'Quadrant' },
  { id: 'radial', label: 'Radial' },
  { id: 'kaleidoscope', label: 'Kaleidoscope' },
];

const SymmetryIcon: React.FC<{ className?: string }> = ({ className = 'w-3.5 h-3.5' }) => (
  <svg viewBox="0 0 16 16" fill="none" aria-hidden="true" className={className}>
    <line x1="8" y1="1.5" x2="8" y2="14.5" stroke="currentColor" strokeWidth="1.4" strokeDasharray="2 1.5" />
    <path d="M5.5 4.5L2.5 8L5.5 11.5" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
    <path d="M10.5 4.5L13.5 8L10.5 11.5" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);

const SYMMETRY_POPOVER_WIDTH = 244;

const HeaderSymmetryControl: React.FC<{ hasOpenDocument: boolean }> = React.memo(
  ({ hasOpenDocument }) => {
    const { t } = useI18n();
    const [symmetry, setSymmetry] = useState<SymmetryRulerState>(readSymmetryRulerState);
    const symmetryRef = useRef<SymmetryRulerState>(symmetry);
    symmetryRef.current = symmetry;
    const [open, setOpen] = useState(false);
    const [popoverPos, setPopoverPos] = useState<{ top: number; left: number }>({
      top: 40,
      left: 16,
    });
    const triggerRef = useRef<HTMLButtonElement>(null);
    const popoverRef = useRef<HTMLDivElement>(null);

    const isActive = symmetry.enabled && symmetry.mode !== 'off';

    const updateSymmetry = useCallback((patch: Partial<SymmetryRulerState>) => {
      const merged: SymmetryRulerState = { ...symmetryRef.current, ...patch };
      if (merged.enabled && merged.mode === 'off') {
        merged.mode = 'vertical';
      }
      const clean = writeSymmetryRulerState(merged);
      symmetryRef.current = clean;
      setSymmetry(clean);
    }, []);

    const computePos = useCallback(() => {
      if (typeof window === 'undefined') return { top: 40, left: 16 };
      const btn = triggerRef.current;
      const vw = window.innerWidth;
      if (!btn) return { top: 40, left: Math.max(8, vw - SYMMETRY_POPOVER_WIDTH - 12) };
      const rect = btn.getBoundingClientRect();
      const left = Math.max(
        8,
        Math.min(vw - SYMMETRY_POPOVER_WIDTH - 8, Math.round(rect.right - SYMMETRY_POPOVER_WIDTH))
      );
      const top = Math.round(rect.bottom + 6);
      return { top, left };
    }, []);

    useEffect(() => {
      if (typeof window === 'undefined') return;
      const handleEvent = (ev: Event) => {
        const detail = (ev as CustomEvent<SymmetryRulerState>).detail;
        if (detail && typeof detail === 'object') {
          setSymmetry(sanitizeSymmetryState(detail));
        }
      };
      const handleStorage = () => setSymmetry(readSymmetryRulerState());
      window.addEventListener(SYMMETRY_RULER_CHANGE_EVENT, handleEvent);
      window.addEventListener('storage', handleStorage);
      return () => {
        window.removeEventListener(SYMMETRY_RULER_CHANGE_EVENT, handleEvent);
        window.removeEventListener('storage', handleStorage);
      };
    }, []);

    useEffect(() => {
      if (!hasOpenDocument) setOpen(false);
    }, [hasOpenDocument]);

    useEffect(() => {
      notifyOccludersDirty();
      return () => notifyOccludersDirty();
    }, [open]);

    useEffect(() => {
      if (!open) return;
      const handleOutside = (e: MouseEvent) => {
        const target = e.target as Node;
        if (triggerRef.current?.contains(target) || popoverRef.current?.contains(target)) return;
        setOpen(false);
      };
      const handleKey = (e: KeyboardEvent) => {
        if (isImeComposing(e)) return;
        if (e.key === 'Escape') {
          e.stopPropagation();
          setOpen(false);
        }
      };
      const handleResize = () => setPopoverPos(computePos());
      window.addEventListener('mousedown', handleOutside);
      window.addEventListener('keydown', handleKey);
      window.addEventListener('resize', handleResize);
      return () => {
        window.removeEventListener('mousedown', handleOutside);
        window.removeEventListener('keydown', handleKey);
        window.removeEventListener('resize', handleResize);
      };
    }, [computePos, open]);

    const showRadialCount = symmetry.mode === 'radial' || symmetry.mode === 'kaleidoscope';

    return (
      <>
        <button
          ref={triggerRef}
          type="button"
          data-testid="header-symmetry-btn"
          disabled={!hasOpenDocument}
          aria-label={t('Symmetry Ruler')}
          aria-expanded={open}
          aria-pressed={isActive}
          title={
            isActive
              ? t('Symmetry Ruler: ON ({mode}) — Click to configure', { mode: symmetry.mode })
              : t('Symmetry Ruler — Click to configure mirror, radial & kaleidoscope axes')
          }
          onClick={() => {
            if (!hasOpenDocument) return;
            setOpen((prev) => {
              if (!prev) {
                setPopoverPos(computePos());
                return true;
              }
              return false;
            });
          }}
          className={`h-6 px-1.5 rounded-ui-sm border flex items-center gap-1 text-[10.5px] transition-colors ${
            !hasOpenDocument
              ? 'opacity-40 pointer-events-none bg-ui-input border-ui-subtle text-ui-disabled'
              : isActive
                ? 'bg-ui-control-active border-ui-accent-border text-ui-accent cursor-pointer'
                : open
                  ? 'bg-ui-control-hover border-ui-default text-ui-primary cursor-pointer'
                  : 'bg-ui-input border-ui-subtle text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover cursor-pointer'
          }`}
        >
          <SymmetryIcon className="w-3.5 h-3.5 shrink-0" />
          {isActive && (
            <span className="font-ui-mono text-[9.5px] uppercase tracking-tight">
              {symmetry.mode === 'radial' || symmetry.mode === 'kaleidoscope'
                ? `${symmetry.radialCount}×`
                : symmetry.mode === 'quadrant'
                  ? '4×'
                  : symmetry.mode === 'horizontal'
                    ? 'H'
                    : 'V'}
            </span>
          )}
        </button>

        {open &&
          hasOpenDocument &&
          typeof document !== 'undefined' &&
          createPortal(
            <div
              ref={popoverRef}
              role="dialog"
              aria-label={t('Symmetry Ruler Options')}
              data-testid="header-symmetry-popover"
              data-native-occluder="true"
              onPointerDown={(e) => e.stopPropagation()}
              onWheel={(e) => e.stopPropagation()}
              style={{
                position: 'fixed',
                top: popoverPos.top,
                left: popoverPos.left,
                width: SYMMETRY_POPOVER_WIDTH,
                zIndex: 1000,
              }}
              className="rounded-ui-md bg-ui-elevated border border-ui-default shadow-ui-popover p-2.5 text-[11px] text-ui-primary space-y-2.5 select-none ui-icon-stroke"
            >
              <div className="flex items-center justify-between pb-1.5 border-b border-ui-subtle">
                <div className="flex items-center gap-1.5">
                  <SymmetryIcon className="w-3.5 h-3.5 text-ui-accent" />
                  <span className="font-medium text-xs">{t('Symmetry Ruler')}</span>
                </div>
                <button
                  type="button"
                  onClick={() => setOpen(false)}
                  aria-label={t('Close Symmetry Ruler Options')}
                  className="w-4 h-4 rounded-ui-xs flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover cursor-pointer"
                >
                  <X className="w-3 h-3" />
                </button>
              </div>

              <ToggleSwitch
                data-testid="symmetry-enabled-toggle"
                size="xs"
                label={t('Enable Symmetry')}
                checked={isActive}
                onChange={(checked) => updateSymmetry({ enabled: checked })}
              />

              {/* Mode Selector Grid */}
              <div className="space-y-1">
                <div className="text-[9.5px] uppercase tracking-wider text-ui-muted">
                  {t('Axis Mode')}
                </div>
                <div className="grid grid-cols-2 gap-1">
                  {SYMMETRY_MODE_OPTIONS.map((opt) => {
                    const selected = symmetry.mode === opt.id;
                    return (
                      <button
                        key={opt.id}
                        type="button"
                        data-testid={`symmetry-mode-${opt.id}`}
                        aria-pressed={selected}
                        onClick={() => updateSymmetry({ mode: opt.id, enabled: true })}
                        className={`h-6 px-2 rounded-ui-xs border text-[10.5px] font-medium transition-colors cursor-pointer truncate ${
                          opt.id === 'kaleidoscope' ? 'col-span-2' : ''
                        } ${
                          selected
                            ? 'bg-ui-control-active border-ui-accent-border text-ui-accent'
                            : 'bg-ui-input border-ui-subtle text-ui-secondary hover:text-ui-primary hover:bg-ui-control-hover'
                        }`}
                      >
                        {t(opt.label)}
                      </button>
                    );
                  })}
                </div>
              </div>

              {/* Radial Count (2–16) */}
              {showRadialCount && (
                <ScrubSlider
                  data-testid="symmetry-radial-count-slider"
                  label={t('Radial Count')}
                  size="xs"
                  min={2}
                  max={16}
                  step={1}
                  defaultValue={6}
                  value={symmetry.radialCount}
                  onChange={(v) => updateSymmetry({ radialCount: Math.round(v) })}
                />
              )}

              {/* Axis Angle (-180°..180°) */}
              <ScrubSlider
                data-testid="symmetry-angle-slider"
                label={t('Angle')}
                size="xs"
                min={-180}
                max={180}
                step={1}
                defaultValue={0}
                unit="°"
                value={symmetry.angleDeg}
                onChange={(v) => updateSymmetry({ angleDeg: Math.round(v) })}
              />

              {/* Guide Visibility + Recenter */}
              <div className="pt-1.5 border-t border-ui-subtle space-y-1.5">
                <ToggleSwitch
                  data-testid="symmetry-visible-toggle"
                  size="xs"
                  label={t('Show Guide Lines')}
                  checked={symmetry.visible}
                  onChange={(checked) => updateSymmetry({ visible: checked })}
                />
                <button
                  type="button"
                  data-testid="symmetry-recenter-btn"
                  onClick={() => updateSymmetry({ centerX: 0.5, centerY: 0.5 })}
                  className="w-full h-6 px-2 rounded-ui-sm bg-ui-input hover:bg-ui-control-hover border border-ui-subtle text-[10px] text-ui-secondary hover:text-ui-primary flex items-center justify-center gap-1 transition-colors cursor-pointer"
                >
                  <Crosshair className="w-3 h-3" />
                  <span>{t('Recenter Axis (50%, 50%)')}</span>
                </button>
              </div>
            </div>,
            document.body
          )}
      </>
    );
  }
);
HeaderSymmetryControl.displayName = 'HeaderSymmetryControl';

export interface HeaderProps {
  canUndo: boolean;
  canRedo: boolean;
  onUndo: () => void;
  onRedo: () => void;
  zoom: number;
  onZoomIn: () => void;
  onZoomOut: () => void;
  onResetZoom: () => void;
  rotation: number;
  onResetRotation: () => void;
  flipX?: boolean;
  flipY?: boolean;
  onToggleFlipHorizontal?: () => void;
  onToggleFlipVertical?: () => void;
  onResetViewFlip?: () => void;
  valueCheckEnabled?: boolean;
  onToggleValueCheck?: () => void;
  dimensions?: CanvasDimensions;
  colorMode?: CanvasColorMode;
  menuSections?: MenuSection[];
  hasOpenDocument?: boolean;
  documents?: DocumentTab[];
  activeDocumentId?: string | null;
  onSelectDocument?: (id: string) => void;
  onCloseDocument?: (id: string) => void;
  onNewDocument?: () => void;
  onRenameDocument?: (id: string, newName: string) => void;
  commandHandlers?: WorkspaceCommandHandlers;
  isCollabConnected?: boolean;
  isCollabReconnecting?: boolean;
  collabPeerCount?: number;
  onOpenCollabModal?: () => void;
  isAppearanceStudioOpen?: boolean;
  onToggleAppearanceStudio?: () => void;
  isFocusMode?: boolean;
  onToggleFocusMode?: () => void;
  onOpenSettings?: () => void;
  themePreset?: ThemePreset;
  softProofSettings?: SoftProofSettings;
  appView?: 'home' | 'workspace';
  onSelectAppView?: (view: 'home' | 'workspace') => void;
}

export const Header: React.FC<HeaderProps> = React.memo(({
  canUndo,
  canRedo,
  onUndo,
  onRedo,
  zoom,
  onZoomIn,
  onZoomOut,
  onResetZoom,
  rotation,
  onResetRotation,
  flipX = false,
  flipY = false,
  onToggleFlipHorizontal,
  onToggleFlipVertical,
  onResetViewFlip,
  valueCheckEnabled = false,
  onToggleValueCheck,
  colorMode = 'color',
  menuSections,
  hasOpenDocument = true,
  commandHandlers,
  isCollabConnected = false,
  isCollabReconnecting = false,
  collabPeerCount = 1,
  onOpenCollabModal,
  isAppearanceStudioOpen = false,
  onToggleAppearanceStudio,
  isFocusMode = false,
  onToggleFocusMode,
  onOpenSettings,
  themePreset = 'modern',
  softProofSettings,
  appView = 'workspace',
  onSelectAppView,
}) => {
  const { t } = useI18n();
  const propRotated = Math.abs(rotation % 360) > 0.05;
  const [liveRotated, setLiveRotated] = useState(propRotated);
  const latestRotationRef = useRef(rotation);
  const rotationTextRef = useRef<HTMLSpanElement>(null);
  const zoomTextRef = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    latestRotationRef.current = rotation;
    setLiveRotated(Math.abs(rotation % 360) > 0.05);
  }, [rotation]);

  useEffect(() => {
    if (!hasOpenDocument || typeof window === 'undefined') return;
    const handleCameraChange = (e: Event) => {
      const detail = (e as CustomEvent<CameraTransformState>).detail;
      if (!detail) return;
      if (Number.isFinite(detail.rotation)) {
        latestRotationRef.current = detail.rotation;
        const nextRotated = Math.abs(detail.rotation % 360) > 0.05;
        setLiveRotated((prev) => (prev === nextRotated ? prev : nextRotated));
        if (rotationTextRef.current) {
          rotationTextRef.current.textContent = formatRotationDegrees(detail.rotation);
        }
      }
      if (zoomTextRef.current && Number.isFinite(detail.zoom)) {
        zoomTextRef.current.textContent = formatZoomPercent(detail.zoom);
      }
    };
    window.addEventListener(CAMERA_CHANGE_EVENT, handleCameraChange);
    return () => window.removeEventListener(CAMERA_CHANGE_EVENT, handleCameraChange);
  }, [hasOpenDocument]);

  const isRotated = liveRotated;

  const resolvedHandlers = useMemo<WorkspaceCommandHandlers>(
    () =>
      commandHandlers ?? {
        canUndo,
        canRedo,
        onUndo,
        onRedo,
        onFlipHorizontal: onToggleFlipHorizontal,
        onFlipVertical: onToggleFlipVertical,
        flipX,
        flipY,
        onToggleValueCheck,
        valueCheckEnabled,
        onResetZoom,
        onResetRotation,
        hasOpenDocument,
      },
    [
      commandHandlers,
      canUndo,
      canRedo,
      onUndo,
      onRedo,
      onToggleFlipHorizontal,
      onToggleFlipVertical,
      flipX,
      flipY,
      onToggleValueCheck,
      valueCheckEnabled,
      onResetZoom,
      onResetRotation,
      hasOpenDocument,
    ]
  );

  return (
    <header
      data-tauri-drag-region
      data-chrome-bar="header"
      data-theme-preset={themePreset}
      className="h-[36px] px-2 flex items-center justify-between gap-2 select-none z-40 shrink-0 bg-ui-header text-ui-primary border-b border-ui-subtle"
    >
      {/* Left: Brand Mark + Compact Home | Workspace Switcher + Menu Bar */}
      <div
        className="flex items-center gap-1.5 shrink-0"
        style={{ WebkitAppRegion: 'no-drag' } as React.CSSProperties}
      >
        <div className="w-5 h-5 flex items-center justify-center shrink-0">
          <img
            src="/app-icon.png"
            alt="Ink Studio"
            className="w-3.5 h-3.5 object-contain pointer-events-none opacity-90"
          />
        </div>

        <div
          role="tablist"
          aria-label={t('App View')}
          data-testid="header-view-switcher"
          className="h-6 p-0.5 rounded-ui-sm bg-ui-input border border-ui-subtle flex items-center gap-0.5 shrink-0"
        >
          <button
            type="button"
            role="tab"
            aria-selected={appView === 'home'}
            data-testid="header-view-home"
            onClick={() => onSelectAppView?.('home')}
            title={t('Home & Recent Documents')}
            className={`h-full px-2 rounded-ui-xs text-[10.5px] leading-none flex items-center transition-colors cursor-pointer ${
              appView === 'home'
                ? 'bg-ui-control-active text-ui-primary font-medium'
                : 'text-ui-muted hover:text-ui-primary'
            }`}
          >
            {t('Home')}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={appView === 'workspace'}
            data-testid="header-view-workspace"
            onClick={() => onSelectAppView?.('workspace')}
            title={t('Drawing Workspace')}
            className={`h-full px-2 rounded-ui-xs text-[10.5px] leading-none flex items-center transition-colors cursor-pointer ${
              appView === 'workspace'
                ? 'bg-ui-control-active text-ui-primary font-medium'
                : 'text-ui-muted hover:text-ui-primary'
            }`}
          >
            {t('Workspace')}
          </button>
        </div>

        <MenuBar sections={menuSections} />
      </div>

      {/* Center: Customizable CSP Command Bar + Workspace Preset Selector */}
      <div className="flex-1 min-w-0 flex items-center justify-center px-1">
        {appView === 'workspace' && (
          <CommandBar handlers={resolvedHandlers} themePreset={themePreset} />
        )}
      </div>

      {/* Right: Mode Badges, Zoom Level, View Flip, Collab, Settings & Window Controls */}
      <div
        className="flex items-center gap-1.5 shrink-0"
        style={{ WebkitAppRegion: 'no-drag' } as React.CSSProperties}
      >
        {hasOpenDocument && colorMode !== 'color' && (
          <span className="text-[10px] font-ui-mono uppercase px-1.5 py-0.5 rounded-ui-xs bg-ui-input border border-ui-subtle text-ui-muted">
            {colorMode === 'monochrome' ? t('1-bit') : t('Gray')}
          </span>
        )}

        {hasOpenDocument && softProofSettings?.enabled && (
          <span className="text-[10px] font-ui-mono uppercase px-1.5 py-0.5 rounded-ui-xs bg-ui-input border border-ui-accent-border text-ui-accent">
            CMYK
          </span>
        )}

        {hasOpenDocument && valueCheckEnabled && (
          <button
            type="button"
            onClick={onToggleValueCheck}
            data-testid="header-value-check-badge"
            title={t('Live 1-Click Value Check (B/W Tone Check) is active — display only, layer colors unchanged. Click or press Shift+Y to return to Color.')}
            className="h-6 px-1.5 rounded-ui-sm bg-ui-input hover:bg-ui-control-hover text-[10px] font-ui-mono uppercase text-ui-accent border border-ui-accent-border flex items-center gap-1 transition-colors cursor-pointer"
          >
            <Contrast className="w-3 h-3" />
            <span>{t('Value B/W')}</span>
          </button>
        )}

        {hasOpenDocument && (flipX || flipY) && (
          <button
            type="button"
            onClick={onResetViewFlip}
            data-testid="view-flip-badge"
            title={t('Non-destructive View Mirror active (display only — layer pixels unchanged). Click to reset view flip.')}
            className="h-6 px-1.5 rounded-ui-sm bg-ui-input hover:bg-ui-control-hover text-[10px] font-ui-mono uppercase text-ui-accent border border-ui-accent-border flex items-center gap-1 transition-colors cursor-pointer"
          >
            <span>
              {flipX && flipY ? t('View Flip H+V') : flipX ? t('View Flip H') : t('View Flip V')}
            </span>
          </button>
        )}

        {hasOpenDocument && isRotated && (
          <button
            type="button"
            data-testid="header-rotation-badge"
            onClick={onResetRotation}
            title={t('Reset Canvas Rotation (Ctrl+Alt+0)')}
            className="h-6 px-1.5 rounded-ui-sm bg-ui-input hover:bg-ui-control-hover border border-ui-subtle text-[11px] font-ui-mono tabular-nums text-ui-muted hover:text-ui-primary flex items-center gap-1 transition-colors cursor-pointer"
          >
            <RotateCcw className="w-3 h-3" />
            <span ref={rotationTextRef} data-testid="header-rotation-readout">
              {formatRotationDegrees(latestRotationRef.current)}
            </span>
          </button>
        )}

        {/* Compact Zoom Control */}
        <div
          className={`h-6 flex items-center rounded-ui-sm px-0.5 bg-ui-input border border-ui-subtle ${
            !hasOpenDocument ? 'opacity-40 pointer-events-none' : ''
          }`}
        >
          <button
            type="button"
            onClick={onZoomOut}
            title={t('Zoom Out (Ctrl+-)')}
            className="w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
          >
            <Minus className="w-3 h-3" />
          </button>
          <button
            type="button"
            onClick={() => onResetZoom()}
            title={t('Reset Zoom & Center (Ctrl+0)')}
            className="h-5 px-1.5 rounded-ui-xs font-ui-mono tabular-nums text-[11px] text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer min-w-[42px] text-center"
          >
            <span ref={zoomTextRef} data-testid="header-zoom-readout">
              {formatZoomPercent(zoom)}
            </span>
          </button>
          <button
            type="button"
            onClick={onZoomIn}
            title={t('Zoom In (Ctrl++)')}
            className="w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
          >
            <Plus className="w-3 h-3" />
          </button>
        </div>

        {/* Non-Destructive View Flip & 1-Click Value Check Controls */}
        {(onToggleFlipHorizontal || onToggleFlipVertical || onToggleValueCheck) && (
          <div
            className={`h-6 flex items-center rounded-ui-sm px-0.5 gap-0.5 bg-ui-input border border-ui-subtle ${
              !hasOpenDocument ? 'opacity-40 pointer-events-none' : ''
            }`}
          >
            {onToggleValueCheck && (
              <button
                type="button"
                data-testid="header-value-check-btn"
                onClick={onToggleValueCheck}
                aria-label={t('1-Click Value Check (Live B/W)')}
                aria-pressed={valueCheckEnabled}
                title={t('1-Click Value Check (Shift+Y) — Live B/W Tone Check (non-destructive)')}
                className={`w-5 h-5 rounded-ui-xs flex items-center justify-center transition-colors cursor-pointer ${
                  valueCheckEnabled
                    ? 'bg-ui-control-active text-ui-accent'
                    : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
                }`}
              >
                <Contrast className="w-3.5 h-3.5" />
              </button>
            )}
            {onToggleFlipHorizontal && (
              <button
                type="button"
                onClick={onToggleFlipHorizontal}
                aria-label={t('Flip View Horizontal')}
                aria-pressed={flipX}
                title={t('Flip View Horizontal (Shift+H) — non-destructive view mirror')}
                className={`w-5 h-5 rounded-ui-xs flex items-center justify-center transition-colors cursor-pointer ${
                  flipX
                    ? 'bg-ui-control-active text-ui-accent'
                    : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
                }`}
              >
                <FlipHorizontal className="w-3.5 h-3.5" />
              </button>
            )}
            {onToggleFlipVertical && (
              <button
                type="button"
                onClick={onToggleFlipVertical}
                aria-label={t('Flip View Vertical')}
                aria-pressed={flipY}
                title={t('Flip View Vertical (Shift+V) — non-destructive view mirror')}
                className={`w-5 h-5 rounded-ui-xs flex items-center justify-center transition-colors cursor-pointer ${
                  flipY
                    ? 'bg-ui-control-active text-ui-accent'
                    : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
                }`}
              >
                <FlipVertical className="w-3.5 h-3.5" />
              </button>
            )}
          </div>
        )}

        {/* Compact Symmetry Ruler Control */}
        {appView === 'workspace' && <HeaderSymmetryControl hasOpenDocument={hasOpenDocument} />}

        {/* Collab Session Button */}
        {onOpenCollabModal && (
          <button
            type="button"
            onClick={onOpenCollabModal}
            title={
              isCollabReconnecting
                ? t('Collab: Reconnecting...')
                : isCollabConnected
                  ? t('Collab ({count} online)', { count: collabPeerCount })
                  : t('Collaborative Session')
            }
            className={`h-6 px-1.5 rounded-ui-sm flex items-center gap-1 text-[11px] transition-colors cursor-pointer ${
              isCollabReconnecting
                ? 'bg-ui-warning/15 text-ui-warning border border-ui-warning/40 animate-pulse'
                : isCollabConnected
                  ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border'
                  : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
          >
            <Users className="w-3.5 h-3.5" />
            {isCollabReconnecting ? (
              <span className="font-ui-mono tabular-nums text-[10px]">...</span>
            ) : (
              isCollabConnected && <span className="font-ui-mono tabular-nums text-[10px]">{collabPeerCount}</span>
            )}
          </button>
        )}

        {/* Focus Mode (Tab) Quick Toggle */}
        {onToggleFocusMode && appView === 'workspace' && hasOpenDocument && (
          <button
            type="button"
            data-testid="header-focus-mode-btn"
            onClick={onToggleFocusMode}
            aria-label={isFocusMode ? t('Exit Focus Mode (Tab)') : t('Enter Focus Mode (Tab)')}
            aria-pressed={isFocusMode}
            title={isFocusMode ? t('Exit Focus Mode (Tab)') : t('Focus Mode — Hide Palettes (Tab)')}
            className={`w-6 h-6 rounded-ui-sm flex items-center justify-center transition-colors cursor-pointer ${
              isFocusMode
                ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border'
                : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
          >
            {isFocusMode ? (
              <Minimize2 className="w-3.5 h-3.5" />
            ) : (
              <Maximize2 className="w-3.5 h-3.5" />
            )}
          </button>
        )}

        {/* Live Appearance Studio Toggle */}
        {onToggleAppearanceStudio && (
          <button
            type="button"
            data-testid="header-appearance-btn"
            onClick={onToggleAppearanceStudio}
            aria-label={t('Live Appearance Studio')}
            aria-pressed={isAppearanceStudioOpen}
            title={t('Live Appearance Studio')}
            className={`w-6 h-6 rounded-ui-sm flex items-center justify-center transition-colors cursor-pointer ${
              isAppearanceStudioOpen
                ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border'
                : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
          >
            <Palette className="w-3.5 h-3.5" />
          </button>
        )}

        {/* Settings Button */}
        {onOpenSettings && (
          <button
            type="button"
            onClick={onOpenSettings}
            title={t('Preferences (Ctrl+,)')}
            className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
          >
            <Settings className="w-3.5 h-3.5" />
          </button>
        )}

        <WindowControls themePreset={themePreset} />
      </div>
    </header>
  );
});

Header.displayName = 'Header';
