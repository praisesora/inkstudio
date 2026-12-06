import React, { useState, useEffect, useRef, useCallback, useMemo } from 'react';
import {
  Play,
  Pause,
  RotateCcw,
  Trash2,
  ChevronLeft,
  ChevronRight,
  ChevronDown,
  ArrowLeft,
  ArrowRight,
  Minus,
  Plus,
  GripVertical,
  X,
} from 'lucide-react';
import { AnimationTimeline as TimelineData, LayerItem, AnimationExportFormat } from '../types/editor';
import { useDocumentStore } from '../stores';
import {
  AnimationCelSpan,
  MAX_ANIMATION_FRAMES,
  getCelSpans,
  getCelSpanAtFrame,
  moveCelSpan,
  nudgeCelSpan,
  setCelSpanDuration,
  exportAnimationToGif,
  exportAnimationToApng,
  exportAnimationToVideo,
  exportAnimationToPngZip,
  saveAnimationBlob,
} from '../utils/animationEngine';
import { isImeComposing, useI18n } from '../i18n';

interface TimelineDragPreview {
  mode: 'move' | 'resize';
  layerId: string;
  activeStartFrame: number;
  previewTimeline: TimelineData;
}

export interface AnimationTimelineProps {
  timeline: TimelineData;
  onChangeTimeline: (timeline: TimelineData) => void;
  layers: LayerItem[];
  dimensions: { width: number; height: number };
  onAddCel: (frameIndex: number) => void;
  onDeleteCel: (frameIndex: number) => void;
  onSelectCelLayer?: (layerId: string) => void;
  onClose?: () => void;
}

export const AnimationTimeline: React.FC<AnimationTimelineProps> = ({
  timeline,
  onChangeTimeline,
  layers,
  dimensions,
  onAddCel,
  onDeleteCel,
  onSelectCelLayer,
  onClose,
}) => {
  const { t } = useI18n();
  const activeDocumentId = useDocumentStore((s) => s.activeDocumentId);
  const [isPlaying, setIsPlaying] = useState<boolean>(false);
  const [showOnionSettings, setShowOnionSettings] = useState<boolean>(false);
  const [showExportModal, setShowExportModal] = useState<boolean>(false);
  const [exportFormat, setExportFormat] = useState<AnimationExportFormat>('gif');
  const [isExporting, setIsExporting] = useState<boolean>(false);
  const [exportProgress, setExportProgress] = useState<string>('');
  const [dragPreview, setDragPreview] = useState<TimelineDragPreview | null>(null);
  const [durationDraft, setDurationDraft] = useState<string>('');

  const timelineRootRef = useRef<HTMLDivElement | null>(null);
  const onionSettingsRef = useRef<HTMLDivElement | null>(null);
  const scrubberRef = useRef<HTMLDivElement | null>(null);
  const playTimerRef = useRef<number | null>(null);
  const timelineRef = useRef<TimelineData>(timeline);
  timelineRef.current = timeline;
  const onChangeTimelineRef = useRef(onChangeTimeline);
  onChangeTimelineRef.current = onChangeTimeline;

  const validLayerIds = useMemo(() => new Set(layers.map((l) => l.id)), [layers]);
  const validLayerIdsRef = useRef<ReadonlySet<string>>(validLayerIds);
  validLayerIdsRef.current = validLayerIds;
  const layerNameById = useMemo(() => new Map(layers.map((l) => [l.id, l.name])), [layers]);

  const displayTimeline = dragPreview ? dragPreview.previewTimeline : timeline;
  const celSpans = useMemo(
    () => getCelSpans(displayTimeline, validLayerIds),
    [displayTimeline, validLayerIds]
  );
  const activeSpan = useMemo(
    () => getCelSpanAtFrame(displayTimeline, displayTimeline.currentFrame, validLayerIds),
    [displayTimeline, validLayerIds]
  );

  useEffect(() => {
    setDurationDraft(activeSpan ? String(activeSpan.duration) : '');
  }, [activeSpan?.startFrame, activeSpan?.duration, activeSpan?.layerId]);

  // Close onion skin settings popover on outside click or Escape
  useEffect(() => {
    if (!showOnionSettings) return;
    const handleOutside = (e: PointerEvent) => {
      if (onionSettingsRef.current && !onionSettingsRef.current.contains(e.target as Node)) {
        setShowOnionSettings(false);
      }
    };
    const handleEsc = (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      if (e.key === 'Escape') {
        e.stopPropagation();
        setShowOnionSettings(false);
      }
    };
    window.addEventListener('pointerdown', handleOutside);
    window.addEventListener('keydown', handleEsc);
    return () => {
      window.removeEventListener('pointerdown', handleOutside);
      window.removeEventListener('keydown', handleEsc);
    };
  }, [showOnionSettings]);

  // Keep `timeline.isPlaying` synchronized so onion skin hides cleanly during playback
  // and resumes immediately on pause, stop, or unmount.
  useEffect(() => {
    const curr = timelineRef.current;
    if (Boolean(curr.isPlaying) !== isPlaying) {
      onChangeTimelineRef.current({
        ...curr,
        isPlaying,
      });
    }
  }, [isPlaying]);

  useEffect(() => {
    return () => {
      const curr = timelineRef.current;
      if (curr.isPlaying) {
        onChangeTimelineRef.current({
          ...curr,
          isPlaying: false,
        });
      }
    };
  }, []);

  // Pause playback when switching documents
  useEffect(() => {
    setIsPlaying(false);
  }, [activeDocumentId]);

  // Playback timer loop
  useEffect(() => {
    if (!isPlaying) {
      if (playTimerRef.current !== null) {
        clearInterval(playTimerRef.current);
        playTimerRef.current = null;
      }
      return;
    }

    const intervalMs = Math.max(10, Math.round(1000 / Math.max(1, timeline.fps)));
    playTimerRef.current = window.setInterval(() => {
      const curr = timelineRef.current;
      const reachedEnd = !curr.loop && curr.currentFrame + 1 >= curr.totalFrames;
      const nextFrame =
        curr.currentFrame + 1 >= curr.totalFrames
          ? curr.loop
            ? 0
            : curr.totalFrames - 1
          : curr.currentFrame + 1;

      onChangeTimelineRef.current({
        ...curr,
        currentFrame: nextFrame,
        isPlaying: !reachedEnd,
      });

      if (reachedEnd) {
        setIsPlaying(false);
      }
    }, intervalMs);

    return () => {
      if (playTimerRef.current !== null) {
        clearInterval(playTimerRef.current);
        playTimerRef.current = null;
      }
    };
  }, [isPlaying, timeline.fps]);

  // Synchronize active cel layer when frame changes (only if cel layer still exists)
  useEffect(() => {
    const celId = timeline.cels[timeline.currentFrame];
    if (celId && onSelectCelLayer && layers.some((l) => l.id === celId)) {
      onSelectCelLayer(celId);
    }
  }, [timeline.currentFrame, timeline.cels, layers, onSelectCelLayer]);

  const scrubCleanupRef = useRef<(() => void) | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      scrubCleanupRef.current?.();
      scrubCleanupRef.current = null;
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  const clientXToFrame = useCallback((clientX: number, totalFramesOverride?: number): number => {
    if (!scrubberRef.current) return 0;
    const rect = scrubberRef.current.getBoundingClientRect();
    const totalFrames = Math.max(1, totalFramesOverride ?? timelineRef.current.totalFrames);
    if (rect.width <= 0) return 0;
    const clampedX = Math.max(0, Math.min(rect.width, clientX - rect.left));
    const ratio = clampedX / rect.width;
    return Math.max(0, Math.min(totalFrames - 1, Math.floor(ratio * totalFrames)));
  }, []);

  // Handle Scrub Click/Drag
  const handleScrub = useCallback(
    (clientX: number) => {
      if (!scrubberRef.current) return;
      const rect = scrubberRef.current.getBoundingClientRect();
      if (rect.width <= 0) return;
      const curr = timelineRef.current;
      const newFrame = clientXToFrame(clientX, curr.totalFrames);

      onChangeTimelineRef.current({
        ...curr,
        currentFrame: newFrame,
      });
    },
    [clientXToFrame]
  );

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    scrubCleanupRef.current?.();
    handleScrub(e.clientX);

    const onPointerMove = (ev: PointerEvent) => handleScrub(ev.clientX);
    const cleanup = () => {
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerup', cleanup);
      window.removeEventListener('pointercancel', cleanup);
      if (scrubCleanupRef.current === cleanup) {
        scrubCleanupRef.current = null;
      }
    };

    scrubCleanupRef.current = cleanup;
    window.addEventListener('pointermove', onPointerMove);
    window.addEventListener('pointerup', cleanup);
    window.addEventListener('pointercancel', cleanup);
  };

  // Drag a cel block body horizontally to rearrange drawings on the timeline
  const handleCelBodyPointerDown = (
    e: React.PointerEvent<HTMLDivElement>,
    span: AnimationCelSpan
  ) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();

    scrubCleanupRef.current?.();
    dragCleanupRef.current?.();

    const startTl = timelineRef.current;
    const startX = e.clientX;
    const downFrame = clientXToFrame(e.clientX, startTl.totalFrames);
    const grabOffset = Math.max(0, Math.min(span.duration - 1, downFrame - span.startFrame));

    let hasDragged = false;
    let cancelled = false;
    let latestPreview: TimelineData | null = null;

    const cleanup = () => {
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerup', onPointerUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('keydown', onKeyDown, true);
      if (dragCleanupRef.current === cleanup) {
        dragCleanupRef.current = null;
      }
    };

    const onPointerMove = (ev: PointerEvent) => {
      if (!hasDragged) {
        if (Math.abs(ev.clientX - startX) < 4) return;
        hasDragged = true;
        setIsPlaying(false);
      }
      if (!scrubberRef.current) return;
      const rect = scrubberRef.current.getBoundingClientRect();
      if (rect.width <= 0) return;

      const activeTotal = (latestPreview ?? startTl).totalFrames;
      const rawFrame = Math.floor(((ev.clientX - rect.left) / rect.width) * activeTotal);
      const maxStart = Math.max(0, startTl.totalFrames - span.duration);
      const desiredStart = Math.max(0, Math.min(maxStart, rawFrame - grabOffset));

      const nextPreview = moveCelSpan(
        startTl,
        span.startFrame,
        desiredStart,
        validLayerIdsRef.current
      );
      latestPreview = nextPreview;
      setDragPreview({
        mode: 'move',
        layerId: span.layerId,
        activeStartFrame: nextPreview === startTl ? span.startFrame : nextPreview.currentFrame,
        previewTimeline: nextPreview,
      });
    };

    const onCancel = () => {
      cancelled = true;
      cleanup();
      setDragPreview(null);
    };

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') {
        ev.preventDefault();
        ev.stopPropagation();
        onCancel();
      }
    };

    const onPointerUp = () => {
      cleanup();
      setDragPreview(null);
      if (cancelled) return;
      if (!hasDragged) {
        onChangeTimelineRef.current({
          ...timelineRef.current,
          currentFrame: downFrame,
        });
        return;
      }
      if (latestPreview && latestPreview !== startTl) {
        onChangeTimelineRef.current(latestPreview);
      }
    };

    dragCleanupRef.current = cleanup;
    window.addEventListener('pointermove', onPointerMove);
    window.addEventListener('pointerup', onPointerUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('keydown', onKeyDown, true);
  };

  // Drag the right edge of a cel block to adjust its frame count (exposure/duration)
  const handleCelResizePointerDown = (
    e: React.PointerEvent<HTMLDivElement>,
    span: AnimationCelSpan
  ) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();

    scrubCleanupRef.current?.();
    dragCleanupRef.current?.();
    setIsPlaying(false);

    const startTl = timelineRef.current;
    let cancelled = false;
    let latestPreview: TimelineData | null = null;

    const cleanup = () => {
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerup', onPointerUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('keydown', onKeyDown, true);
      if (dragCleanupRef.current === cleanup) {
        dragCleanupRef.current = null;
      }
    };

    const onPointerMove = (ev: PointerEvent) => {
      if (!scrubberRef.current) return;
      const rect = scrubberRef.current.getBoundingClientRect();
      if (rect.width <= 0) return;

      const activeTotal = (latestPreview ?? startTl).totalFrames;
      const rawEndFrame = Math.round(((ev.clientX - rect.left) / rect.width) * activeTotal);
      const clampedEnd = Math.max(span.startFrame + 1, Math.min(MAX_ANIMATION_FRAMES, rawEndFrame));
      const desiredDuration = Math.max(1, clampedEnd - span.startFrame);

      const nextPreview = setCelSpanDuration(
        startTl,
        span.startFrame,
        desiredDuration,
        validLayerIdsRef.current
      );
      latestPreview = nextPreview;
      setDragPreview({
        mode: 'resize',
        layerId: span.layerId,
        activeStartFrame: span.startFrame,
        previewTimeline: nextPreview,
      });
    };

    const onCancel = () => {
      cancelled = true;
      cleanup();
      setDragPreview(null);
    };

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') {
        ev.preventDefault();
        ev.stopPropagation();
        onCancel();
      }
    };

    const onPointerUp = () => {
      cleanup();
      setDragPreview(null);
      if (cancelled) return;
      if (latestPreview && latestPreview !== startTl) {
        onChangeTimelineRef.current(latestPreview);
      }
    };

    dragCleanupRef.current = cleanup;
    window.addEventListener('pointermove', onPointerMove);
    window.addEventListener('pointerup', onPointerUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('keydown', onKeyDown, true);
  };

  const handleChangeActiveCelDuration = useCallback(
    (nextDuration: number) => {
      const curr = timelineRef.current;
      const span = getCelSpanAtFrame(curr, curr.currentFrame, validLayerIdsRef.current);
      if (!span) return;
      setIsPlaying(false);
      const next = setCelSpanDuration(curr, span.startFrame, nextDuration, validLayerIdsRef.current);
      if (next !== curr) {
        onChangeTimelineRef.current(next);
      }
    },
    []
  );

  const handleNudgeActiveCel = useCallback((direction: -1 | 1) => {
    const curr = timelineRef.current;
    setIsPlaying(false);
    const next = nudgeCelSpan(curr, curr.currentFrame, direction, validLayerIdsRef.current);
    if (next !== curr) {
      onChangeTimelineRef.current(next);
    }
  }, []);

  // Keyboard navigation shortcuts (Alt+Space anywhere, or Space when timeline has focus, avoiding canvas Space-pan collision)
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      const target = e.target as HTMLElement | null;
      if (
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement ||
        target?.isContentEditable ||
        document.querySelector('[role="dialog"]')
      ) {
        return;
      }

      if (e.code === 'Space') {
        if (e.repeat || e.ctrlKey || e.metaKey) return;
        const isTimelineFocused = Boolean(
          timelineRootRef.current && document.activeElement && timelineRootRef.current.contains(document.activeElement)
        );
        if (e.altKey || isTimelineFocused) {
          e.preventDefault();
          setIsPlaying((p) => !p);
        }
        return;
      }

      if (e.ctrlKey || e.metaKey || e.altKey) return;

      // Shift + Left/Right: Rearrange active drawing earlier/later on the timeline
      if (e.shiftKey) {
        if (e.code === 'ArrowLeft') {
          e.preventDefault();
          handleNudgeActiveCel(-1);
        } else if (e.code === 'ArrowRight') {
          e.preventDefault();
          handleNudgeActiveCel(1);
        }
        return;
      }

      if (e.code === 'Home') {
        e.preventDefault();
        onChangeTimeline({
          ...timeline,
          currentFrame: 0,
        });
      } else if (e.code === 'ArrowLeft') {
        e.preventDefault();
        onChangeTimeline({
          ...timeline,
          currentFrame: Math.max(0, timeline.currentFrame - 1),
        });
      } else if (e.code === 'ArrowRight') {
        e.preventDefault();
        onChangeTimeline({
          ...timeline,
          currentFrame: Math.min(timeline.totalFrames - 1, timeline.currentFrame + 1),
        });
      }
    };

    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [timeline, onChangeTimeline, handleNudgeActiveCel]);

  // Export Action
  const handleExport = async () => {
    setIsExporting(true);
    setExportProgress(t('Encoding frames...'));

    try {
      const onProgress = (current: number, total: number) => {
        setExportProgress(t('Rendering {current}/{total}...', { current, total }));
      };

      let blob: Blob;
      let filename = `animation_${Date.now()}`;

      if (exportFormat === 'gif') {
        blob = await exportAnimationToGif(timeline, layers, dimensions, onProgress, activeDocumentId);
        filename += '.gif';
      } else if (exportFormat === 'apng') {
        blob = await exportAnimationToApng(timeline, layers, dimensions, onProgress, activeDocumentId);
        filename += '.png';
      } else if (exportFormat === 'webm' || exportFormat === 'mp4') {
        blob = await exportAnimationToVideo(timeline, layers, dimensions, onProgress, activeDocumentId);
        filename += exportFormat === 'mp4' ? '.mp4' : '.webm';
      } else {
        blob = await exportAnimationToPngZip(timeline, layers, dimensions, onProgress, activeDocumentId);
        filename += '.zip';
      }

      const saveRes = await saveAnimationBlob(blob, filename);
      if (saveRes.canceled) {
        return;
      }
      setShowExportModal(false);
    } catch (err) {
      console.error('[Animation Export Failed]:', err);
    } finally {
      setIsExporting(false);
      setExportProgress('');
    }
  };

  const currentCelId = displayTimeline.cels[displayTimeline.currentFrame];
  const currentCelLayer = currentCelId ? layers.find((l) => l.id === currentCelId) : null;
  const draggedSpan = dragPreview
    ? celSpans.find(
        (s) =>
          s.layerId === dragPreview.layerId && s.startFrame === dragPreview.activeStartFrame
      ) ?? null
    : null;

  return (
    <div
      ref={timelineRootRef}
      data-native-occluder="true"
      tabIndex={-1}
      className="absolute inset-x-0 bottom-0 z-40 bg-ui-panel border-t border-ui-default shadow-ui-floating flex flex-col select-none text-xs text-ui-primary outline-none"
    >
      {/* 1. Header & Transport Controls Dock */}
      <div className="flex items-center justify-between px-3 py-1.5 border-b border-ui-subtle bg-ui-header">
        {/* Playback Transport */}
        <div className="flex items-center space-x-1.5">
          <button
            type="button"
            onClick={() => onChangeTimeline({ ...timeline, currentFrame: 0 })}
            className="p-1 hover:bg-ui-control-hover rounded-ui-xs text-ui-icon-muted hover:text-ui-primary transition-colors cursor-pointer"
            title={t('First Frame (Home)')}
          >
            <RotateCcw className="w-3.5 h-3.5" />
          </button>
          <button
            type="button"
            onClick={() =>
              onChangeTimeline({
                ...timeline,
                currentFrame: Math.max(0, timeline.currentFrame - 1),
              })
            }
            className="p-1 hover:bg-ui-control-hover rounded-ui-xs text-ui-icon-muted hover:text-ui-primary transition-colors cursor-pointer"
            title={t('Previous Frame (Left Arrow)')}
          >
            <ChevronLeft className="w-4 h-4" />
          </button>
          <button
            type="button"
            onClick={() => setIsPlaying(!isPlaying)}
            className={`py-1 px-2.5 rounded-ui-sm font-medium flex items-center space-x-1.5 transition-colors cursor-pointer ${
              isPlaying
                ? 'bg-ui-control-active text-ui-accent ring-1 ring-ui-accent-border'
                : 'bg-ui-accent text-ui-accent-contrast hover:opacity-90'
            }`}
            title={t('Play / Pause (Alt+Space)')}
          >
            {isPlaying ? <Pause className="w-3.5 h-3.5" /> : <Play className="w-3.5 h-3.5" />}
            <span className="text-[11px] font-medium">{isPlaying ? t('Pause') : t('Play')}</span>
          </button>
          <button
            type="button"
            onClick={() =>
              onChangeTimeline({
                ...timeline,
                currentFrame: Math.min(timeline.totalFrames - 1, timeline.currentFrame + 1),
              })
            }
            className="p-1 hover:bg-ui-control-hover rounded-ui-xs text-ui-icon-muted hover:text-ui-primary transition-colors cursor-pointer"
            title={t('Next Frame (Right Arrow)')}
          >
            <ChevronRight className="w-4 h-4" />
          </button>

          {/* Loop Toggle */}
          <button
            type="button"
            onClick={() => onChangeTimeline({ ...timeline, loop: !timeline.loop })}
            className={`px-2 py-1 rounded-ui-sm text-[11px] transition-colors cursor-pointer ${
              timeline.loop
                ? 'bg-ui-accent-subtle text-ui-accent ring-1 ring-ui-accent-border'
                : 'bg-ui-input border border-ui-subtle text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
            title={t('Loop Playback')}
          >
            {t('Loop')}
          </button>

          {/* Frame Rate FPS Selector */}
          <div className="flex items-center space-x-1 bg-ui-input rounded-ui-sm px-2 py-0.5 border border-ui-subtle">
            <span className="text-[10px] text-ui-muted font-ui-mono">FPS</span>
            <select
              value={timeline.fps}
              onChange={(e) =>
                onChangeTimeline({
                  ...timeline,
                  fps: parseInt(e.target.value, 10),
                })
              }
              className="bg-transparent text-ui-primary font-ui-mono tabular-nums text-[11px] outline-none cursor-pointer"
            >
              {[6, 8, 12, 16, 24, 30, 60].map((rate) => (
                <option key={rate} value={rate} className="bg-ui-elevated text-ui-primary">
                  {rate} fps
                </option>
              ))}
            </select>
          </div>

          {/* Frame Ticker Counter */}
          <div className="font-ui-mono tabular-nums text-ui-primary bg-ui-input px-2.5 py-0.5 rounded-ui-sm border border-ui-subtle text-[11px] tracking-wider">
            {String(timeline.currentFrame + 1).padStart(3, '0')} / {String(timeline.totalFrames).padStart(3, '0')}
          </div>
        </div>

        {/* Cel & Onion Skin Tools */}
        <div className="flex items-center space-x-1.5">
          {/* Add Cel Button */}
          <button
            type="button"
            onClick={() => onAddCel(timeline.currentFrame)}
            className="px-2.5 py-1 bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-ui-primary rounded-ui-sm text-[11px] font-medium transition-colors cursor-pointer"
            title={t('Add Cel for Current Frame')}
          >
            {t('+ Add Cel')}
          </button>

          {/* Delete Cel Button */}
          {currentCelId && (
            <button
              type="button"
              onClick={() => onDeleteCel(timeline.currentFrame)}
              className="p-1 hover:bg-ui-danger/15 text-ui-icon-muted hover:text-ui-danger rounded-ui-xs transition-colors cursor-pointer"
              title={t('Delete Cel from Current Frame')}
            >
              <Trash2 className="w-3.5 h-3.5" />
            </button>
          )}

          {/* Onion Skin Direct Toggle + Quick Settings Popover */}
          <div ref={onionSettingsRef} className="relative flex items-center">
            <button
              type="button"
              data-testid="animation-onion-skin-toggle"
              onClick={() =>
                onChangeTimeline({
                  ...timeline,
                  onionSkin: {
                    ...timeline.onionSkin,
                    enabled: !timeline.onionSkin.enabled,
                  },
                })
              }
              aria-pressed={timeline.onionSkin.enabled}
              className={`px-2 py-1 rounded-l-ui-sm text-[11px] transition-colors cursor-pointer ${
                timeline.onionSkin.enabled
                  ? 'bg-ui-accent-subtle text-ui-accent ring-1 ring-ui-accent-border'
                  : 'bg-ui-input border border-ui-subtle text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
              }`}
              title={
                timeline.onionSkin.enabled
                  ? t('Disable Onion Skinning')
                  : t('Enable Onion Skinning')
              }
            >
              {t('Onion Skin')}
            </button>
            <button
              type="button"
              data-testid="animation-onion-skin-settings-btn"
              onClick={() => setShowOnionSettings((v) => !v)}
              aria-expanded={showOnionSettings}
              aria-label={t('Configure Colored Onion Skinning')}
              className={`px-1 py-1 rounded-r-ui-sm border-l-0 text-[11px] transition-colors cursor-pointer flex items-center justify-center ${
                timeline.onionSkin.enabled
                  ? 'bg-ui-accent-subtle text-ui-accent ring-1 ring-ui-accent-border hover:bg-ui-accent/20'
                  : 'bg-ui-input border border-ui-subtle text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
              }`}
              title={t('Configure Colored Onion Skinning')}
            >
              <ChevronDown
                className={`w-3 h-3 transition-transform ${showOnionSettings ? 'rotate-180' : ''}`}
              />
            </button>

            {showOnionSettings && (
              <div
                data-testid="animation-onion-skin-popover"
                data-native-occluder="true"
                className="absolute bottom-full mb-2 right-0 bg-ui-elevated border border-ui-default rounded-ui-md p-3 shadow-ui-popover z-50 flex flex-col space-y-2.5 w-64"
              >
                <div className="flex items-center justify-between">
                  <span className="font-medium text-ui-primary text-xs">{t('Onion Skin')}</span>
                  <label className="flex items-center space-x-1.5 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={timeline.onionSkin.enabled}
                      onChange={(e) =>
                        onChangeTimeline({
                          ...timeline,
                          onionSkin: {
                            ...timeline.onionSkin,
                            enabled: e.target.checked,
                          },
                        })
                      }
                    />
                    <span className="text-[10px] text-ui-muted">{t('Enabled')}</span>
                  </label>
                </div>

                {/* Prior Frames Settings */}
                <div className="flex items-center justify-between text-[11px] text-ui-secondary">
                  <span className="tabular-nums">
                    {t('Prior Frames ({count})', { count: timeline.onionSkin.prevFrames })}
                  </span>
                  <div className="flex items-center space-x-2">
                    <input
                      type="color"
                      value={timeline.onionSkin.prevTint}
                      onChange={(e) =>
                        onChangeTimeline({
                          ...timeline,
                          onionSkin: {
                            ...timeline.onionSkin,
                            prevTint: e.target.value,
                          },
                        })
                      }
                      className="w-5 h-5 rounded-ui-xs cursor-pointer border-0 bg-transparent"
                    />
                    <input
                      type="range"
                      min="0"
                      max="5"
                      value={timeline.onionSkin.prevFrames}
                      onChange={(e) =>
                        onChangeTimeline({
                          ...timeline,
                          onionSkin: {
                            ...timeline.onionSkin,
                            prevFrames: parseInt(e.target.value, 10),
                          },
                        })
                      }
                      className="w-16"
                    />
                  </div>
                </div>

                {/* Next Frames Settings */}
                <div className="flex items-center justify-between text-[11px] text-ui-secondary">
                  <span className="tabular-nums">
                    {t('Next Frames ({count})', { count: timeline.onionSkin.nextFrames })}
                  </span>
                  <div className="flex items-center space-x-2">
                    <input
                      type="color"
                      value={timeline.onionSkin.nextTint}
                      onChange={(e) =>
                        onChangeTimeline({
                          ...timeline,
                          onionSkin: {
                            ...timeline.onionSkin,
                            nextTint: e.target.value,
                          },
                        })
                      }
                      className="w-5 h-5 rounded-ui-xs cursor-pointer border-0 bg-transparent"
                    />
                    <input
                      type="range"
                      min="0"
                      max="5"
                      value={timeline.onionSkin.nextFrames}
                      onChange={(e) =>
                        onChangeTimeline({
                          ...timeline,
                          onionSkin: {
                            ...timeline.onionSkin,
                            nextFrames: parseInt(e.target.value, 10),
                          },
                        })
                      }
                      className="w-16"
                    />
                  </div>
                </div>

                {/* Base Opacity */}
                <div className="flex items-center justify-between text-[11px] text-ui-secondary">
                  <span>{t('Opacity')}</span>
                  <div className="flex items-center space-x-2">
                    <input
                      type="range"
                      min="0.1"
                      max="0.8"
                      step="0.05"
                      value={timeline.onionSkin.opacity}
                      onChange={(e) =>
                        onChangeTimeline({
                          ...timeline,
                          onionSkin: {
                            ...timeline.onionSkin,
                            opacity: parseFloat(e.target.value),
                          },
                        })
                      }
                      className="w-24"
                    />
                    <span className="font-ui-mono tabular-nums text-[10px] w-7 text-right text-ui-muted">
                      {Math.round(timeline.onionSkin.opacity * 100)}%
                    </span>
                  </div>
                </div>
              </div>
            )}
          </div>

          {/* Total Frames Adjuster */}
          <div className="flex items-center space-x-1 bg-ui-input rounded-ui-sm px-1.5 py-0.5 border border-ui-subtle">
            <span className="text-[10px] text-ui-muted">{t('Total')}</span>
            <input
              type="number"
              min="2"
              max={MAX_ANIMATION_FRAMES}
              value={timeline.totalFrames}
              onChange={(e) => {
                const nextTotal = Math.max(
                  2,
                  Math.min(MAX_ANIMATION_FRAMES, parseInt(e.target.value, 10) || 24)
                );
                onChangeTimeline({
                  ...timeline,
                  totalFrames: nextTotal,
                  currentFrame: Math.min(timeline.currentFrame, nextTotal - 1),
                });
              }}
              onKeyDown={(e) => {
                e.stopPropagation();
                if (isImeComposing(e)) return;
              }}
              className="w-10 bg-transparent font-ui-mono tabular-nums text-ui-primary text-center text-[11px] outline-none"
            />
          </div>

          {/* Export Video Modal Button */}
          <button
            type="button"
            onClick={() => setShowExportModal(true)}
            className="px-2.5 py-1 bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-ui-primary rounded-ui-sm text-[11px] font-medium transition-colors cursor-pointer"
            title={t('Export Animation')}
          >
            {t('Export')}
          </button>

          {/* Close Timeline */}
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              className="p-1 text-ui-icon-muted hover:text-ui-primary hover:bg-ui-control-hover rounded-ui-xs transition-colors cursor-pointer"
              title={t('Close Timeline Dock')}
            >
              <X className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>

      {/* 2. Interactive Scrubber & Rearrangeable Cel Timeline Track */}
      <div className="px-3 py-2 flex flex-col space-y-1.5 bg-ui-void">
        <div className="overflow-x-auto rounded-ui-sm border border-ui-default bg-ui-input">
          <div
            ref={scrubberRef}
            onPointerDown={handlePointerDown}
            style={{
              minWidth: `${displayTimeline.totalFrames * 30}px`,
              width: '100%',
            }}
            className="relative h-[62px] cursor-pointer overflow-hidden flex flex-col justify-between"
          >
            {/* Top Frame Tick Ruler (always scrubs playhead) */}
            <div className="relative h-5 border-b border-ui-subtle bg-ui-header flex items-center shrink-0">
              {Array.from({ length: displayTimeline.totalFrames }).map((_, f) => (
                <div
                  key={f}
                  style={{
                    width: `${100 / displayTimeline.totalFrames}%`,
                  }}
                  className={`h-full border-r border-ui-subtle flex items-center justify-center text-[9px] font-ui-mono tabular-nums select-none ${
                    f === 0 || (f + 1) % 5 === 0
                      ? 'text-ui-primary font-semibold'
                      : 'text-ui-muted text-[8px]'
                  }`}
                >
                  {f + 1}
                </div>
              ))}
            </div>

            {/* Cel Slots Background Grid + Contiguous Rearrangeable Cel Spans */}
            <div className="relative h-[42px] flex items-center shrink-0">
              {/* Empty Frame Grid Slots */}
              {Array.from({ length: displayTimeline.totalFrames }).map((_, f) => {
                const isCurrent = displayTimeline.currentFrame === f;
                return (
                  <div
                    key={f}
                    style={{
                      width: `${100 / displayTimeline.totalFrames}%`,
                    }}
                    className={`h-full border-r border-ui-subtle flex items-center justify-center transition-colors ${
                      isCurrent ? 'bg-ui-accent-subtle/60' : ''
                    }`}
                  >
                    <div className="w-1 h-1 rounded-full bg-ui-disabled" />
                  </div>
                );
              })}

              {/* Contiguous Cel Span Blocks (draggable to rearrange, right-edge resizable for frame count) */}
              {celSpans.map((span) => {
                const isCurrentSpan =
                  displayTimeline.currentFrame >= span.startFrame &&
                  displayTimeline.currentFrame < span.startFrame + span.duration;
                const isBeingDragged =
                  dragPreview !== null &&
                  dragPreview.layerId === span.layerId &&
                  span.startFrame === dragPreview.activeStartFrame;
                const layerName =
                  layerNameById.get(span.layerId) ||
                  t('Cel {index}', { index: span.celIndex });
                const startNum = span.startFrame + 1;
                const endNum = span.startFrame + span.duration;
                const frameRangeLabel =
                  span.duration > 1 ? `F${startNum}–F${endNum}` : `F${startNum}`;
                const tooltip =
                  span.duration > 1
                    ? t('{name} · {range} ({count} frames) — Drag to rearrange, drag right edge to adjust frame count', {
                        name: layerName,
                        range: frameRangeLabel,
                        count: span.duration,
                      })
                    : t('{name} · {range} (1 frame) — Drag to rearrange, drag right edge to adjust frame count', {
                        name: layerName,
                        range: frameRangeLabel,
                      });

                return (
                  <div
                    key={`${span.layerId}-${span.startFrame}`}
                    data-testid={`animation-cel-span-${span.startFrame}`}
                    data-cel-layer-id={span.layerId}
                    data-cel-start-frame={span.startFrame}
                    data-cel-duration={span.duration}
                    style={{
                      left: `${(span.startFrame / displayTimeline.totalFrames) * 100}%`,
                      width: `${(span.duration / displayTimeline.totalFrames) * 100}%`,
                    }}
                    onPointerDown={(e) => handleCelBodyPointerDown(e, span)}
                    title={tooltip}
                    className={`group absolute top-1 bottom-1 px-0.5 z-10 select-none ${
                      isBeingDragged ? 'z-20 cursor-grabbing' : 'cursor-grab'
                    }`}
                  >
                    <div
                      className={`relative w-full h-full rounded-ui-xs flex items-center justify-between overflow-hidden px-1 pr-2 transition-colors border ${
                        isCurrentSpan
                          ? 'bg-ui-accent text-ui-accent-contrast border-transparent font-semibold shadow-sm'
                          : 'bg-ui-control text-ui-primary hover:bg-ui-control-hover border-ui-default'
                      } ${isBeingDragged ? 'ring-2 ring-ui-accent-border brightness-110' : ''}`}
                    >
                      {/* Subtle internal frame-boundary ticks for multi-frame held cels */}
                      {span.duration > 1 &&
                        Array.from({ length: span.duration - 1 }).map((_, idx) => (
                          <div
                            key={idx}
                            style={{ left: `${((idx + 1) / span.duration) * 100}%` }}
                            className={`absolute top-1 bottom-1 w-px pointer-events-none ${
                              isCurrentSpan ? 'bg-current opacity-20' : 'bg-ui-subtle opacity-80'
                            }`}
                          />
                        ))}

                      {/* Drawing Label + Per-Cel Frame Count Badge */}
                      {span.duration >= 2 ? (
                        <>
                          <div className="flex items-center gap-0.5 min-w-0 relative z-[1]">
                            <GripVertical className="w-2.5 h-2.5 opacity-50 shrink-0" />
                            <span className="text-[9px] truncate leading-none">
                              {layerName}
                            </span>
                          </div>
                          <span
                            data-testid={`animation-cel-frame-count-${span.startFrame}`}
                            className={`relative z-[1] shrink-0 ml-1 px-1 py-0.5 rounded-ui-xs font-ui-mono tabular-nums text-[9px] leading-none ${
                              isCurrentSpan
                                ? 'bg-black/20 text-current'
                                : 'bg-ui-input text-ui-secondary border border-ui-subtle'
                            }`}
                          >
                            {span.duration}f
                          </span>
                        </>
                      ) : (
                        <span
                          data-testid={`animation-cel-frame-count-${span.startFrame}`}
                          className="relative z-[1] w-full text-center font-ui-mono tabular-nums text-[9px] leading-none truncate"
                        >
                          {span.duration}f
                        </span>
                      )}

                      {/* Right-edge Resize Handle for adjusting this cel's frame count */}
                      <div
                        data-testid={`animation-cel-resize-handle-${span.startFrame}`}
                        onPointerDown={(e) => handleCelResizePointerDown(e, span)}
                        title={t('Drag edge to adjust frame count')}
                        className={`absolute top-0 bottom-0 right-0 w-2 z-[2] cursor-ew-resize flex items-center justify-center ${
                          isCurrentSpan
                            ? 'hover:bg-black/20'
                            : 'hover:bg-ui-accent/25'
                        }`}
                      >
                        <div
                          className={`w-[2px] h-3.5 rounded-full transition-opacity ${
                            isCurrentSpan
                              ? 'bg-current opacity-40 group-hover:opacity-90'
                              : 'bg-ui-muted opacity-40 group-hover:opacity-100'
                          }`}
                        />
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>

            {/* Scrub Playhead Line */}
            <div
              className="absolute top-0 bottom-0 pointer-events-none z-30 transition-all duration-75 flex flex-col items-center"
              style={{
                left: `${((displayTimeline.currentFrame + 0.5) / displayTimeline.totalFrames) * 100}%`,
                transform: 'translateX(-50%)',
              }}
            >
              <div className="w-2.5 h-1.5 bg-ui-danger rounded-b" />
              <div className="w-[1.5px] h-full bg-ui-danger" />
            </div>
          </div>
        </div>

        {/* Cel Info, Frame Count & Rearrangement Bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 text-[10px] text-ui-muted px-1">
          <div className="flex items-center flex-wrap gap-2">
            <span>
              {t('Active Cel:')}{' '}
              {currentCelLayer ? (
                <span className="text-ui-accent font-medium font-ui-mono">
                  {currentCelLayer.name}
                </span>
              ) : (
                <span className="text-ui-muted italic">
                  {t('None (Drawing creates new frame cel)')}
                </span>
              )}
            </span>

            {activeSpan && (
              <>
                <span className="text-[10px] font-ui-mono tabular-nums text-ui-secondary">
                  {activeSpan.duration > 1
                    ? `F${activeSpan.startFrame + 1}–F${activeSpan.startFrame + activeSpan.duration}`
                    : `F${activeSpan.startFrame + 1}`}
                </span>

                {/* Per-Cel Frame Count Control */}
                <div
                  data-testid="animation-cel-duration-control"
                  className="flex items-center gap-0.5 bg-ui-input border border-ui-subtle rounded-ui-sm px-1 py-0.5"
                >
                  <span className="text-[10px] text-ui-muted px-1">{t('Frames')}</span>
                  <button
                    type="button"
                    data-testid="animation-cel-duration-dec"
                    disabled={activeSpan.duration <= 1}
                    onClick={() => handleChangeActiveCelDuration(activeSpan.duration - 1)}
                    className="w-4 h-4 rounded-ui-xs flex items-center justify-center text-ui-secondary hover:text-ui-primary hover:bg-ui-control-hover disabled:opacity-35 disabled:cursor-not-allowed cursor-pointer transition-colors"
                    title={t('Decrease cel frame count (-1 frame)')}
                  >
                    <Minus className="w-2.5 h-2.5" />
                  </button>
                  <input
                    type="number"
                    data-testid="animation-cel-duration-input"
                    aria-label={t('Cel Frame Count')}
                    min={1}
                    max={MAX_ANIMATION_FRAMES}
                    value={durationDraft}
                    onChange={(e) => {
                      const raw = e.target.value;
                      setDurationDraft(raw);
                      const parsed = parseInt(raw, 10);
                      if (Number.isFinite(parsed) && parsed >= 1) {
                        handleChangeActiveCelDuration(parsed);
                      }
                    }}
                    onBlur={() => {
                      const parsed = parseInt(durationDraft, 10);
                      if (Number.isFinite(parsed) && parsed >= 1) {
                        handleChangeActiveCelDuration(parsed);
                      } else {
                        setDurationDraft(String(activeSpan.duration));
                      }
                    }}
                    onKeyDown={(e) => {
                      e.stopPropagation();
                      if (isImeComposing(e)) return;
                      if (e.key === 'Enter') {
                        const parsed = parseInt(durationDraft, 10);
                        if (Number.isFinite(parsed) && parsed >= 1) {
                          handleChangeActiveCelDuration(parsed);
                        } else {
                          setDurationDraft(String(activeSpan.duration));
                        }
                        (e.currentTarget as HTMLInputElement).blur();
                      }
                    }}
                    className="w-8 bg-transparent font-ui-mono tabular-nums text-[10px] text-ui-primary text-center outline-none"
                  />
                  <span className="text-[9px] font-ui-mono text-ui-muted pr-0.5">f</span>
                  <button
                    type="button"
                    data-testid="animation-cel-duration-inc"
                    disabled={activeSpan.startFrame + activeSpan.duration >= MAX_ANIMATION_FRAMES}
                    onClick={() => handleChangeActiveCelDuration(activeSpan.duration + 1)}
                    className="w-4 h-4 rounded-ui-xs flex items-center justify-center text-ui-secondary hover:text-ui-primary hover:bg-ui-control-hover disabled:opacity-35 disabled:cursor-not-allowed cursor-pointer transition-colors"
                    title={t('Increase cel frame count (+1 frame)')}
                  >
                    <Plus className="w-2.5 h-2.5" />
                  </button>
                </div>

                {/* Rearrange Cel Earlier / Later Controls */}
                <div
                  data-testid="animation-cel-move-control"
                  className="flex items-center gap-0.5 bg-ui-input border border-ui-subtle rounded-ui-sm px-1 py-0.5"
                >
                  <span className="text-[10px] text-ui-muted px-1">{t('Reorder')}</span>
                  <button
                    type="button"
                    data-testid="animation-cel-move-left"
                    disabled={activeSpan.startFrame <= 0}
                    onClick={() => handleNudgeActiveCel(-1)}
                    className="w-4 h-4 rounded-ui-xs flex items-center justify-center text-ui-secondary hover:text-ui-primary hover:bg-ui-control-hover disabled:opacity-35 disabled:cursor-not-allowed cursor-pointer transition-colors"
                    title={t('Move Drawing Earlier (Shift+←)')}
                  >
                    <ArrowLeft className="w-2.5 h-2.5" />
                  </button>
                  <button
                    type="button"
                    data-testid="animation-cel-move-right"
                    disabled={
                      activeSpan.startFrame + activeSpan.duration >= displayTimeline.totalFrames
                    }
                    onClick={() => handleNudgeActiveCel(1)}
                    className="w-4 h-4 rounded-ui-xs flex items-center justify-center text-ui-secondary hover:text-ui-primary hover:bg-ui-control-hover disabled:opacity-35 disabled:cursor-not-allowed cursor-pointer transition-colors"
                    title={t('Move Drawing Later (Shift+→)')}
                  >
                    <ArrowRight className="w-2.5 h-2.5" />
                  </button>
                </div>
              </>
            )}
          </div>

          <div className="flex items-center space-x-2 text-ui-muted">
            {dragPreview && draggedSpan ? (
              <span className="text-ui-accent font-ui-mono tabular-nums font-medium">
                {dragPreview.mode === 'move'
                  ? t('Moving to {range} ({count}f) · Esc to cancel', {
                      range:
                        draggedSpan.duration > 1
                          ? `F${draggedSpan.startFrame + 1}–F${draggedSpan.startFrame + draggedSpan.duration}`
                          : `F${draggedSpan.startFrame + 1}`,
                      count: draggedSpan.duration,
                    })
                  : t('Duration: {count}f · Esc to cancel', { count: draggedSpan.duration })}
              </span>
            ) : (
              <>
                <span className="font-ui-mono tabular-nums text-ui-secondary">
                  {t('{count} cels', { count: celSpans.length })}
                </span>
                <span>·</span>
                <span>{t('Drag cels to reorder · Drag edge for frame count')}</span>
                <span>·</span>
                <span>{t('Alt+Space: Play/Pause')}</span>
              </>
            )}
          </div>
        </div>
      </div>

      {/* 3. Export Modal */}
      {showExportModal && (
        <div
          role="dialog"
          aria-modal="true"
          className="fixed inset-0 z-50 bg-ui-overlay flex items-center justify-center"
          onKeyDown={(e) => {
            if (isImeComposing(e)) return;
            if (e.key === 'Escape' && !isExporting) {
              e.preventDefault();
              setShowExportModal(false);
            }
          }}
        >
          <div className="bg-ui-elevated border border-ui-default rounded-ui-lg p-4 shadow-ui-popover w-80 flex flex-col space-y-3.5">
            <div className="flex items-center justify-between">
              <span className="text-xs font-medium text-ui-primary">{t('Export Animation')}</span>
              <button
                type="button"
                onClick={() => setShowExportModal(false)}
                aria-label={t('Close')}
                className="p-1 text-ui-icon-muted hover:text-ui-primary hover:bg-ui-control-hover rounded-ui-xs transition-colors cursor-pointer"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>

            <div className="flex flex-col space-y-1.5">
              <label className="text-[11px] text-ui-muted">{t('Format')}</label>
              <div className="grid grid-cols-2 gap-1.5 text-[11px]">
                {(
                  [
                    ['gif', 'Animated GIF'],
                    ['apng', 'Animated PNG'],
                    ['webm', 'WebM Video'],
                    ['png-zip', 'PNG Sequence (.zip)'],
                  ] as Array<[AnimationExportFormat, string]>
                ).map(([fmt, label]) => (
                  <button
                    key={fmt}
                    type="button"
                    onClick={() => setExportFormat(fmt)}
                    className={`py-1.5 px-2.5 rounded-ui-sm text-left border transition-colors cursor-pointer ${
                      exportFormat === fmt
                        ? 'bg-ui-accent-subtle border-ui-accent-border text-ui-accent font-medium'
                        : 'bg-ui-input border-ui-subtle text-ui-secondary hover:text-ui-primary hover:bg-ui-control-hover'
                    }`}
                  >
                    {t(label)}
                  </button>
                ))}
              </div>
            </div>

            <div className="text-[11px] text-ui-secondary space-y-1 bg-ui-input p-2.5 rounded-ui-sm border border-ui-subtle font-ui-mono tabular-nums">
              <div>
                {t('Resolution: {width} × {height} px', {
                  width: dimensions.width,
                  height: dimensions.height,
                })}
              </div>
              <div>{t('Frame Rate: {fps} FPS', { fps: timeline.fps })}</div>
              <div>{t('Total Frames: {count}', { count: timeline.totalFrames })}</div>
            </div>

            <button
              type="button"
              onClick={handleExport}
              disabled={isExporting}
              className="w-full py-1.5 bg-ui-accent text-ui-accent-contrast hover:opacity-90 font-medium rounded-ui-sm text-xs transition-opacity disabled:opacity-50 cursor-pointer"
            >
              {isExporting ? exportProgress || t('Exporting...') : t('Start Export')}
            </button>
          </div>
        </div>
      )}
    </div>
  );
};
