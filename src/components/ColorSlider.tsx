import React, { useState, useRef, useEffect, useMemo, useCallback } from 'react';
import {
  Sliders,
  ChevronUp,
  ChevronDown,
  Copy,
  Check,
  ArrowLeftRight,
} from 'lucide-react';
import { ToolType, CanvasColorMode } from '../types/editor';
import {
  hexToRgb,
  rgbToHex,
  hexToHsv,
  hsvToHex,
  hexToCmyk,
  cmykToHex,
  enforceColorMode,
  isValidHex,
} from '../utils/colorUtils';
import { safeLocalStorageGetItem, safeLocalStorageSetItem } from '../utils/safeStorage';
import { acquireWorkspaceInteractionLock } from '../utils/workspacePointerGuard';
import { toolStoreActions, useToolStore } from '../stores';
import { isImeComposing, useI18n } from '../i18n';

export interface ColorSliderProps {
  primaryColor: string;
  secondaryColor: string;
  onPrimaryColorChange: (color: string, commit?: boolean) => void;
  onSecondaryColorChange: (color: string, commit?: boolean) => void;
  onSwapColors?: () => void;
  colorMode?: CanvasColorMode;
  currentTool?: ToolType;
  onSelectTool?: (tool: ToolType) => void;
  isTransparentColor?: boolean;
  onToggleTransparentColor?: () => void;
  recentColors?: string[];
  containerWidth?: number;
  containerHeight?: number;
  activeTarget?: 'primary' | 'secondary';
  onActiveTargetChange?: (target: 'primary' | 'secondary') => void;
  hideHeader?: boolean;
  /** Compact mode for inline placement directly below ColorWheel (hides duplicate swatches & hex field) */
  compact?: boolean;
}

type SliderMode = 'rgb' | 'hsv' | 'cmyk';

interface ChannelDef {
  id: string;
  label: string;
  value: number;
  min: number;
  max: number;
  percent: number;
  gradient: string;
}

export const ColorSlider: React.FC<ColorSliderProps> = ({
  primaryColor,
  secondaryColor,
  onPrimaryColorChange,
  onSecondaryColorChange,
  onSwapColors,
  colorMode = 'color',
  currentTool: _currentTool = 'brush',
  onSelectTool: _onSelectTool,
  isTransparentColor: controlledTransparentColor,
  onToggleTransparentColor,
  recentColors = [],
  containerWidth = 320,
  containerHeight,
  activeTarget: controlledActiveTarget,
  onActiveTargetChange,
  hideHeader = false,
  compact = false,
}) => {
  const { t } = useI18n();
  const storeIsTransparent = useToolStore((s) => s.isTransparentColor);
  const isTransparentActive = controlledTransparentColor ?? storeIsTransparent;
  // Target swatch being edited: 'primary' or 'secondary'
  const [internalActiveTarget, setInternalActiveTarget] = useState<'primary' | 'secondary'>('primary');
  const activeTarget = controlledActiveTarget ?? internalActiveTarget;

  const setActiveTarget = (target: 'primary' | 'secondary') => {
    if (onActiveTargetChange) {
      onActiveTargetChange(target);
    } else {
      setInternalActiveTarget(target);
    }
  };

  // Color slider mode: 'rgb' | 'hsv' | 'cmyk' (persisted across sessions)
  const [mode, setModeState] = useState<SliderMode>(() => {
    const saved = safeLocalStorageGetItem('ink_color_slider_mode');
    if (saved === 'rgb' || saved === 'hsv' || saved === 'cmyk') return saved;
    return 'rgb';
  });
  const setMode = useCallback((next: SliderMode) => {
    setModeState(next);
    safeLocalStorageSetItem('ink_color_slider_mode', next, 'color slider mode');
  }, []);
  const [copiedHex, setCopiedHex] = useState(false);

  // Active hex color string
  const activeColor = activeTarget === 'primary' ? primaryColor : secondaryColor;
  const [hexDraft, setHexDraft] = useState(() => activeColor.replace('#', '').toUpperCase());

  // Track dragging channel
  const [draggingChannel, setDraggingChannel] = useState<string | null>(null);
  const draggingChannelRef = useRef<string | null>(null);
  draggingChannelRef.current = draggingChannel;

  // Active channel values cache to prevent drift while dragging + synchronous refs for fast-tap commit
  const [rgbValues, setRgbValues] = useState(() => hexToRgb(activeColor));
  const [hsvValues, setHsvValues] = useState(() => hexToHsv(activeColor));
  const [cmykValues, setCmykValues] = useState(() => hexToCmyk(activeColor));
  const latestRgbRef = useRef(rgbValues);
  const latestHsvRef = useRef(hsvValues);
  const latestCmykRef = useRef(cmykValues);
  const latestDraggedValueRef = useRef<{ channelId: string; value: number } | null>(null);

  // Container sizing
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [measuredSize, setMeasuredSize] = useState<{ width: number; height: number }>({
    width: containerWidth,
    height: containerHeight || 0,
  });

  useEffect(() => {
    const el = containerRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const { width: w, height: h } = entry.contentRect;
        setMeasuredSize({
          width: w > 0 ? Math.round(w) : containerWidth,
          height: h > 0 ? Math.round(h) : (containerHeight || 0),
        });
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [containerWidth, containerHeight]);

  const effectiveHeight = containerHeight || measuredSize.height || 0;
  const isShortDock = !compact && effectiveHeight > 0 && effectiveHeight < 185;
  const trackHeight = compact ? 8 : effectiveHeight > 340 ? 12 : effectiveHeight > 260 ? 10 : 8;
  const swatchHeight = effectiveHeight > 300 ? 'h-7' : isShortDock ? 'h-5' : 'h-6';
  const spacingClass = compact || isShortDock
    ? 'space-y-1'
    : effectiveHeight > 320
      ? 'space-y-3'
      : effectiveHeight > 240
        ? 'space-y-2'
        : 'space-y-1';

  // Sync color representation when external activeColor changes (if not dragging)
  useEffect(() => {
    if (draggingChannelRef.current) return;
    const cleanHex = activeColor.startsWith('#') ? activeColor : `#${activeColor}`;
    const rgb = hexToRgb(cleanHex);
    const hsv = hexToHsv(cleanHex);
    const cmyk = hexToCmyk(cleanHex);
    latestRgbRef.current = rgb;
    latestHsvRef.current = hsv;
    latestCmykRef.current = cmyk;
    setRgbValues(rgb);
    setHsvValues(hsv);
    setCmykValues(cmyk);
    setHexDraft(cleanHex.replace('#', '').toUpperCase());
  }, [activeColor]);

  // Emit color updates to parent and return the final color-mode-enforced hex
  const commitHexColor = useCallback(
    (newHex: string, commitToRecent = false): string => {
      let finalHex = newHex;
      if (colorMode && colorMode !== 'color') {
        finalHex = enforceColorMode(finalHex, colorMode);
      }
      if (activeTarget === 'primary') {
        onPrimaryColorChange(finalHex, commitToRecent);
      } else {
        onSecondaryColorChange(finalHex, commitToRecent);
      }
      return finalHex;
    },
    [activeTarget, colorMode, onPrimaryColorChange, onSecondaryColorChange]
  );

  // Channel update handler (updates synchronous refs so fast pointerdown+pointerup taps never revert)
  const handleChannelChange = (channelId: string, newValue: number, commit = false) => {
    if (mode === 'rgb') {
      const clamped = Math.max(0, Math.min(255, Math.round(newValue)));
      const nextRgb = { ...latestRgbRef.current, [channelId]: clamped };
      const nextHex = rgbToHex(nextRgb.r, nextRgb.g, nextRgb.b);
      const nextHsv = hexToHsv(nextHex);
      const nextCmyk = hexToCmyk(nextHex);
      latestRgbRef.current = nextRgb;
      latestHsvRef.current = nextHsv;
      latestCmykRef.current = nextCmyk;
      latestDraggedValueRef.current = { channelId, value: clamped };
      setRgbValues(nextRgb);
      setHsvValues(nextHsv);
      setCmykValues(nextCmyk);
      const emittedHex = commitHexColor(nextHex, commit);
      setHexDraft(emittedHex.replace('#', '').toUpperCase());
    } else if (mode === 'hsv') {
      const nextHsv = { ...latestHsvRef.current };
      let storedVal = Math.round(newValue);
      if (channelId === 'h') {
        storedVal = Math.max(0, Math.min(359, Math.round(newValue)));
        nextHsv.h = storedVal;
      } else if (channelId === 's') {
        storedVal = Math.max(0, Math.min(100, Math.round(newValue)));
        nextHsv.s = storedVal / 100;
      } else if (channelId === 'v') {
        storedVal = Math.max(0, Math.min(100, Math.round(newValue)));
        nextHsv.v = storedVal / 100;
      }
      const nextHex = hsvToHex(nextHsv.h, nextHsv.s, nextHsv.v);
      const nextRgb = hexToRgb(nextHex);
      const nextCmyk = hexToCmyk(nextHex);
      latestHsvRef.current = nextHsv;
      latestRgbRef.current = nextRgb;
      latestCmykRef.current = nextCmyk;
      latestDraggedValueRef.current = { channelId, value: storedVal };
      setHsvValues(nextHsv);
      setRgbValues(nextRgb);
      setCmykValues(nextCmyk);
      const emittedHex = commitHexColor(nextHex, commit);
      setHexDraft(emittedHex.replace('#', '').toUpperCase());
    } else if (mode === 'cmyk') {
      const clamped = Math.max(0, Math.min(100, Math.round(newValue)));
      const nextCmyk = { ...latestCmykRef.current, [channelId]: clamped };
      const nextHex = cmykToHex(nextCmyk.c, nextCmyk.m, nextCmyk.y, nextCmyk.k);
      const nextRgb = hexToRgb(nextHex);
      const nextHsv = hexToHsv(nextHex);
      latestCmykRef.current = nextCmyk;
      latestRgbRef.current = nextRgb;
      latestHsvRef.current = nextHsv;
      latestDraggedValueRef.current = { channelId, value: clamped };
      setCmykValues(nextCmyk);
      setRgbValues(nextRgb);
      setHsvValues(nextHsv);
      const emittedHex = commitHexColor(nextHex, commit);
      setHexDraft(emittedHex.replace('#', '').toUpperCase());
    }
  };

  // Build active channel definitions with dynamic Clip Studio Paint gradients
  const channels: ChannelDef[] = useMemo(() => {
    if (mode === 'rgb') {
      const { r, g, b } = rgbValues;
      return [
        {
          id: 'r',
          label: 'R',
          value: r,
          min: 0,
          max: 255,
          percent: (r / 255) * 100,
          gradient: `linear-gradient(to right, rgb(0, ${g}, ${b}), rgb(255, ${g}, ${b}))`,
        },
        {
          id: 'g',
          label: 'G',
          value: g,
          min: 0,
          max: 255,
          percent: (g / 255) * 100,
          gradient: `linear-gradient(to right, rgb(${r}, 0, ${b}), rgb(${r}, 255, ${b}))`,
        },
        {
          id: 'b',
          label: 'B',
          value: b,
          min: 0,
          max: 255,
          percent: (b / 255) * 100,
          gradient: `linear-gradient(to right, rgb(${r}, ${g}, 0), rgb(${r}, ${g}, 255))`,
        },
      ];
    } else if (mode === 'hsv') {
      const { h, s, v } = hsvValues;
      const sVal = Math.round(s * 100);
      const vVal = Math.round(v * 100);
      return [
        {
          id: 'h',
          label: 'H',
          value: Math.round(h),
          min: 0,
          max: 359,
          percent: (h / 359) * 100,
          gradient:
            'linear-gradient(to right, #ff0000 0%, #ffff00 17%, #00ff00 33%, #00ffff 50%, #0000ff 67%, #ff00ff 83%, #ff0000 100%)',
        },
        {
          id: 's',
          label: 'S',
          value: sVal,
          min: 0,
          max: 100,
          percent: sVal,
          gradient: `linear-gradient(to right, ${hsvToHex(h, 0, v)}, ${hsvToHex(h, 1, v)})`,
        },
        {
          id: 'v',
          label: 'V',
          value: vVal,
          min: 0,
          max: 100,
          percent: vVal,
          gradient: `linear-gradient(to right, #000000, ${hsvToHex(h, s, 1)})`,
        },
      ];
    } else {
      const { c, m, y, k } = cmykValues;
      return [
        {
          id: 'c',
          label: 'C',
          value: c,
          min: 0,
          max: 100,
          percent: c,
          gradient: `linear-gradient(to right, ${cmykToHex(0, m, y, k)}, ${cmykToHex(100, m, y, k)})`,
        },
        {
          id: 'm',
          label: 'M',
          value: m,
          min: 0,
          max: 100,
          percent: m,
          gradient: `linear-gradient(to right, ${cmykToHex(c, 0, y, k)}, ${cmykToHex(c, 100, y, k)})`,
        },
        {
          id: 'y',
          label: 'Y',
          value: y,
          min: 0,
          max: 100,
          percent: y,
          gradient: `linear-gradient(to right, ${cmykToHex(c, m, 0, k)}, ${cmykToHex(c, m, 100, k)})`,
        },
        {
          id: 'k',
          label: 'K',
          value: k,
          min: 0,
          max: 100,
          percent: k,
          gradient: `linear-gradient(to right, ${cmykToHex(c, m, y, 0)}, ${cmykToHex(c, m, y, 100)})`,
        },
      ];
    }
  }, [mode, rgbValues, hsvValues, cmykValues]);

  // Pointer dragging on slider tracks
  const trackRefs = useRef<{ [key: string]: HTMLDivElement | null }>({});
  const lockReleaseRef = useRef<(() => void) | null>(null);

  const releaseInteractionLock = useCallback(() => {
    if (lockReleaseRef.current) {
      const release = lockReleaseRef.current;
      lockReleaseRef.current = null;
      release();
    }
  }, []);

  useEffect(() => {
    return () => {
      releaseInteractionLock();
    };
  }, [releaseInteractionLock]);

  const handlePointerDown = (channelId: string, min: number, max: number, e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    releaseInteractionLock();
    lockReleaseRef.current = acquireWorkspaceInteractionLock(`color-slider-${channelId}`);
    draggingChannelRef.current = channelId;
    setDraggingChannel(channelId);
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId);
    } catch {
      // Ignore synthetic events
    }

    const track = trackRefs.current[channelId];
    if (!track) return;
    const rect = track.getBoundingClientRect();
    const width = Math.max(1, rect.width);
    const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / width));
    const val = min + ratio * (max - min);
    handleChannelChange(channelId, val, false);
  };

  const handlePointerMove = (channelId: string, min: number, max: number, e: React.PointerEvent<HTMLDivElement>) => {
    if (draggingChannelRef.current !== channelId) return;
    const track = trackRefs.current[channelId];
    if (!track) return;
    const rect = track.getBoundingClientRect();
    const width = Math.max(1, rect.width);
    const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / width));
    const val = min + ratio * (max - min);
    handleChannelChange(channelId, val, false);
  };

  const finishChannelDrag = (
    channelId: string,
    e: React.PointerEvent<HTMLDivElement>,
    commit: boolean
  ) => {
    if (draggingChannelRef.current !== channelId && !lockReleaseRef.current) return;
    try {
      if (e.currentTarget.hasPointerCapture?.(e.pointerId)) {
        e.currentTarget.releasePointerCapture?.(e.pointerId);
      }
    } catch {
      // Ignore capture release failures
    }
    const wasChannel = draggingChannelRef.current === channelId;
    draggingChannelRef.current = null;
    setDraggingChannel(null);
    releaseInteractionLock();
    const latestDragged = latestDraggedValueRef.current;
    latestDraggedValueRef.current = null;
    if (wasChannel && commit) {
      const valueToCommit =
        latestDragged && latestDragged.channelId === channelId
          ? latestDragged.value
          : channels.find((c) => c.id === channelId)?.value;
      if (valueToCommit !== undefined) {
        handleChannelChange(channelId, valueToCommit, true);
      }
    }
  };

  const handlePointerUp = (channelId: string, e: React.PointerEvent<HTMLDivElement>) => {
    finishChannelDrag(channelId, e, true);
  };

  const handlePointerCancel = (channelId: string, e: React.PointerEvent<HTMLDivElement>) => {
    finishChannelDrag(channelId, e, false);
  };

  const handleStep = (channelId: string, delta: number) => {
    const ch = channels.find((c) => c.id === channelId);
    if (!ch) return;
    const nextVal = Math.max(ch.min, Math.min(ch.max, ch.value + delta));
    handleChannelChange(channelId, nextVal, true);
  };

  // Direct Hex Input Handler
  const handleHexInput = (valStr: string) => {
    const cleaned = valStr.replace('#', '').toUpperCase().slice(0, 6);
    setHexDraft(cleaned);
    if (cleaned.length === 6 && isValidHex(cleaned)) {
      commitHexColor(`#${cleaned}`, true);
    }
  };

  const handleHexCommit = () => {
    const trimmed = hexDraft.trim();
    if (isValidHex(trimmed)) {
      const formatted = trimmed.startsWith('#') ? trimmed : `#${trimmed}`;
      commitHexColor(formatted, true);
    } else {
      setHexDraft(activeColor.replace('#', '').toUpperCase());
    }
  };

  const copyHexToClipboard = () => {
    try {
      void navigator.clipboard?.writeText(activeColor.toUpperCase());
    } catch {
      // ignore clipboard errors
    }
    setCopiedHex(true);
    setTimeout(() => setCopiedHex(false), 1500);
  };

  // Transparent Color Toggle (CSP checkered button — toggles transparent ink instead of switching to eraser)
  const handleToggleTransparent = () => {
    if (onToggleTransparentColor) {
      onToggleTransparentColor();
    } else {
      toolStoreActions.toggleTransparentColor();
    }
  };

  return (
    <div
      ref={containerRef}
      data-testid={compact ? 'color-slider-compact' : 'color-slider-panel'}
      className={`flex flex-col select-none text-ui-primary text-xs ${
        compact ? 'w-full' : 'h-full justify-between'
      }`}
    >
      {/* Optional Standalone Header if rendered outside ColorPanel */}
      {!hideHeader && (
        <div className="bg-ui-header px-3 py-1.5 border-b border-ui-subtle flex items-center justify-between shrink-0">
          <div className="flex items-center space-x-1.5 text-xs font-medium text-ui-primary">
            <Sliders className="w-3.5 h-3.5 text-ui-accent" />
            <span className="font-medium tracking-wide">{t('Color Slider')}</span>
          </div>

          {onSwapColors && (
            <button
              type="button"
              onClick={onSwapColors}
              title={t('Swap Primary & Secondary Colors (X)')}
              className="flex items-center space-x-1 px-1.5 py-0.5 bg-ui-control hover:bg-ui-control-hover text-ui-muted hover:text-ui-primary rounded-ui-xs border border-ui-subtle transition-colors cursor-pointer"
            >
              <ArrowLeftRight className="w-3 h-3" />
              <span className="text-[10px] font-ui-mono">X</span>
            </button>
          )}
        </div>
      )}

      {/* Main Slider Area */}
      <div
        className={
          compact
            ? 'p-1.5 flex flex-col'
            : isShortDock
              ? 'p-1.5 flex-1 flex flex-col justify-between space-y-1.5 overflow-y-auto min-h-0'
              : 'p-2 flex-1 flex flex-col justify-between space-y-2 overflow-y-auto min-h-0'
        }
      >
        {/* Sliders Container with Left Vertical Mode Selector Strip */}
        <div className="flex items-stretch">
          {/* Vertical Color Model Selector */}
          <div className="flex flex-col w-[22px] shrink-0 border border-ui-default border-r-0 rounded-l-ui-sm bg-ui-input overflow-hidden">
            {/* RGB Mode */}
            <button
              type="button"
              onClick={() => setMode('rgb')}
              title={t('RGB Color Model')}
              className={`flex-1 py-1 flex items-center justify-center cursor-pointer transition-colors relative ${
                mode === 'rgb'
                  ? 'bg-ui-control-active text-ui-primary font-semibold'
                  : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
              }`}
            >
              <span className="-rotate-90 whitespace-nowrap text-[9px] font-ui-mono tracking-wider">
                RGB
              </span>
            </button>

            {/* HSV Mode */}
            <button
              type="button"
              onClick={() => setMode('hsv')}
              title={t('HSV Color Model')}
              className={`flex-1 py-1 flex items-center justify-center cursor-pointer transition-colors border-t border-ui-subtle relative ${
                mode === 'hsv'
                  ? 'bg-ui-control-active text-ui-primary font-semibold'
                  : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
              }`}
            >
              <span className="-rotate-90 whitespace-nowrap text-[9px] font-ui-mono tracking-wider">
                HSV
              </span>
            </button>

            {/* CMYK Mode */}
            <button
              type="button"
              onClick={() => setMode('cmyk')}
              title={t('CMYK Color Model')}
              className={`flex-1 py-1 flex items-center justify-center cursor-pointer transition-colors border-t border-ui-subtle relative ${
                mode === 'cmyk'
                  ? 'bg-ui-control-active text-ui-primary font-semibold'
                  : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
              }`}
            >
              <span className="-rotate-90 whitespace-nowrap text-[8.5px] font-ui-mono tracking-wider">
                CMYK
              </span>
            </button>
          </div>

          {/* Main Slider Box */}
          <div
            className={`flex-1 min-w-0 bg-ui-input border border-ui-default rounded-r-ui-sm ${
              compact || isShortDock ? 'px-2 py-1.5' : 'p-2.5'
            } ${spacingClass}`}
          >
            {channels.map((channel) => (
              <div key={channel.id} className="flex items-center space-x-2">
                {/* Channel Label (R, G, B, H, S, V, C, M, Y, K) */}
                <span className="w-3 text-[11px] font-medium text-ui-secondary text-center shrink-0">
                  {channel.label}
                </span>

                {/* Track + Caret Section */}
                <div
                  data-testid={`color-slider-track-${channel.id}`}
                  className="flex-1 flex flex-col justify-center cursor-pointer touch-none select-none"
                  onPointerDown={(e) => handlePointerDown(channel.id, channel.min, channel.max, e)}
                  onPointerMove={(e) => handlePointerMove(channel.id, channel.min, channel.max, e)}
                  onPointerUp={(e) => handlePointerUp(channel.id, e)}
                  onPointerCancel={(e) => handlePointerCancel(channel.id, e)}
                  onLostPointerCapture={(e) => handlePointerCancel(channel.id, e)}
                >
                  {/* Track Bar */}
                  <div
                    ref={(el) => {
                      trackRefs.current[channel.id] = el;
                    }}
                    style={{ background: channel.gradient, height: trackHeight }}
                    className="relative w-full rounded-[2px] border border-ui-default"
                  />

                  {/* Caret Row */}
                  <div className="relative h-2 w-full pointer-events-none overflow-visible">
                    <div
                      className="absolute top-0 -translate-x-1/2"
                      style={{ left: `${channel.percent}%` }}
                    >
                      <svg
                        width="9"
                        height="5"
                        viewBox="0 0 9 5"
                        className="fill-ui-primary stroke-ui-void stroke-[0.5]"
                      >
                        <polygon points="4.5,0 9,5 0,5" />
                      </svg>
                    </div>
                  </div>
                </div>

                {/* Numeric Readout & Up/Down Steppers */}
                <div className="flex items-center space-x-0.5 shrink-0">
                  <input
                    type="number"
                    min={channel.min}
                    max={channel.max}
                    value={channel.value}
                    onChange={(e) => {
                      const val = parseInt(e.target.value, 10);
                      if (!isNaN(val)) {
                        handleChannelChange(channel.id, val, true);
                      }
                    }}
                    className="w-7 bg-transparent text-right font-ui-mono tabular-nums text-[11px] text-ui-primary outline-none [appearance:textfield] [&::-webkit-outer-spin-button]:appearance-none [&::-webkit-inner-spin-button]:appearance-none"
                  />
                  {/* Stepper Chevrons */}
                  <div className="flex flex-col justify-center -space-y-1">
                    <button
                      type="button"
                      onClick={() => handleStep(channel.id, 1)}
                      title={t('Increment (+1)')}
                      className="p-0 text-ui-icon-muted hover:text-ui-accent active:text-ui-primary cursor-pointer transition-colors"
                    >
                      <ChevronUp className="w-2.5 h-2.5" />
                    </button>
                    <button
                      type="button"
                      onClick={() => handleStep(channel.id, -1)}
                      title={t('Decrement (-1)')}
                      className="p-0 text-ui-icon-muted hover:text-ui-accent active:text-ui-primary cursor-pointer transition-colors"
                    >
                      <ChevronDown className="w-2.5 h-2.5" />
                    </button>
                  </div>
                </div>
              </div>
            ))}
          </div>
        </div>

        {/* Bottom 3 Swatches & Hex Input (omitted in inline compact mode where ColorPanel renders them above) */}
        {!compact && (
          <>
            <div className="flex items-center space-x-2 pt-0.5">
              <button
                type="button"
                data-testid="color-slider-primary-swatch"
                onClick={() => {
                  setActiveTarget('primary');
                  if (isTransparentActive) handleToggleTransparent();
                }}
                title={t('Primary Color: {color} (Click to select & edit)', {
                  color: primaryColor,
                })}
                className={`flex-1 ${swatchHeight} rounded-ui-sm cursor-pointer transition-all relative overflow-hidden ${
                  activeTarget === 'primary' && !isTransparentActive
                    ? 'ring-1 ring-ui-accent ring-offset-1 ring-offset-ui-panel border border-ui-strong z-10'
                    : 'border border-ui-default hover:border-ui-strong'
                }`}
                style={{ backgroundColor: primaryColor }}
              />

              <button
                type="button"
                data-testid="color-slider-secondary-swatch"
                onClick={() => {
                  setActiveTarget('secondary');
                  if (isTransparentActive) handleToggleTransparent();
                }}
                title={t('Secondary Color: {color} (Click to select & edit)', {
                  color: secondaryColor,
                })}
                className={`flex-1 ${swatchHeight} rounded-ui-sm cursor-pointer transition-all relative overflow-hidden ${
                  activeTarget === 'secondary' && !isTransparentActive
                    ? 'ring-1 ring-ui-accent ring-offset-1 ring-offset-ui-panel border border-ui-strong z-10'
                    : 'border border-ui-default hover:border-ui-strong'
                }`}
                style={{ backgroundColor: secondaryColor }}
              />

              <button
                type="button"
                data-testid="color-slider-transparent-swatch"
                aria-pressed={isTransparentActive}
                onClick={handleToggleTransparent}
                title={t('Transparent Color (C)')}
                className={`flex-1 ${swatchHeight} rounded-ui-sm cursor-pointer transition-all relative overflow-hidden ${
                  isTransparentActive
                    ? 'ring-1 ring-ui-accent ring-offset-1 ring-offset-ui-panel border border-ui-strong z-10'
                    : 'border border-ui-default hover:border-ui-strong'
                }`}
                style={{
                  backgroundImage: 'repeating-conic-gradient(#888888 0% 25%, #444444 0% 50%)',
                  backgroundSize: '8px 8px',
                }}
              />
            </div>

            {/* Hex Input & Copy Shortcut */}
            <div className="pt-0.5">
              <div className="relative flex items-center">
                <span className="absolute left-2 text-ui-muted font-ui-mono text-[11px]">#</span>
                <input
                  type="text"
                  data-testid="color-slider-hex-input"
                  value={hexDraft}
                  onChange={(e) => handleHexInput(e.target.value)}
                  onBlur={handleHexCommit}
                  onKeyDown={(e) => {
                    if (isImeComposing(e)) return;
                    if (e.key === 'Enter') handleHexCommit();
                  }}
                  className={`w-full bg-ui-input border border-ui-default focus:border-ui-focus rounded-ui-sm pl-5 pr-7 ${
                    isShortDock ? 'py-0.5 text-[11px]' : 'py-1 text-xs'
                  } text-ui-primary font-ui-mono tabular-nums outline-none`}
                  maxLength={6}
                  placeholder="000000"
                />
                <button
                  type="button"
                  onClick={copyHexToClipboard}
                  title={t('Copy Hex Code')}
                  className="absolute right-1.5 p-1 text-ui-icon-muted hover:text-ui-primary rounded-ui-xs transition-colors cursor-pointer"
                >
                  {copiedHex ? (
                    <Check className="w-3 h-3 text-ui-success" />
                  ) : (
                    <Copy className="w-3 h-3" />
                  )}
                </button>
              </div>
            </div>
          </>
        )}

        {/* Recent Color History Swatches */}
        {!compact && recentColors && recentColors.length > 0 && (
          <div className="pt-1.5 border-t border-ui-subtle">
            <div className="flex items-center justify-between text-[10px] text-ui-muted mb-1 font-medium">
              <span>{t('Recent Colors')}</span>
              <span className="text-[9px] font-ui-mono tabular-nums text-ui-muted">
                {t('{count} items', { count: recentColors.length })}
              </span>
            </div>
            <div className="flex items-center space-x-1 overflow-x-auto py-0.5 no-scrollbar">
              {recentColors.map((color, idx) => (
                <button
                  key={`${color}-${idx}`}
                  type="button"
                  onClick={() => {
                    commitHexColor(color, false);
                  }}
                  title={t('Recent: {color}', { color })}
                  className={`w-5 h-5 rounded-ui-xs border shrink-0 cursor-pointer transition-transform hover:scale-110 ${
                    activeColor.toLowerCase() === color.toLowerCase()
                      ? 'border-ui-accent ring-1 ring-ui-accent-border'
                      : 'border-ui-default hover:border-ui-strong'
                  }`}
                  style={{ backgroundColor: color }}
                />
              ))}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
