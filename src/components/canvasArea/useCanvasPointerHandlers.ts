import React, { useEffect, useRef } from 'react';
import {
  BrushSettings,
  CanvasDimensions,
  FillSettings,
  LiquifySettings,
  RetouchSettings,
  ToolType,
} from '../../types/editor';
import { ModifierAction } from '../../types/settings';
import { CanvasNavigationHandle, isCanvasMultiTouchActive } from '../../hooks/useCanvasNavigation';
import {
  EYEDROPPER_OPTIONS_STORAGE_KEY,
  getEyedropperOptions,
  sanitizeEyedropperOptions,
  type EyedropperSampleOptions,
  type SampleColorCallOptions,
} from '../../hooks/drawing/useShapeAndFillTools';
import { screenToCanvas } from '../../utils/canvasUtils';
import { resolvePointerModifierAction } from '../../utils/shortcutManager';
import {
  EYEDROPPER_OPTIONS_CHANGE_EVENT,
  NativeWebviewPenSample,
  dispatchEyedropperLoupe,
  isNativeStrokeTool,
  pushNativePenSamples,
} from '../../utils/nativeEngineBridge';
import { isWorkspaceInteractionActive } from '../../utils/workspacePointerGuard';
import { artworkTimeTracker } from '../../utils/artworkTimeTracker';
import { recoveryService } from '../../services/recoveryService';
import { toolStoreActions, uiStoreActions, useToolStore, useUiStore } from '../../stores';
import { extractCoalescedEvents, extractPredictedEvents } from './types';

export type PalmRejectionMode = 'smart' | 'pen-only' | 'off';

export const PEN_PROXIMITY_PALM_GUARD_MS = 2500;
export const PALM_CONTACT_THRESHOLD_PX = 42;
export const TOUCH_LONG_PRESS_EYEDROPPER_MS = 450;
export const TOUCH_LONG_PRESS_MAX_MOVE_PX = 10;
export const ACTIVE_STROKE_HW_PROBE_BACKOFF_MS = 180;
export const IDLE_HOVER_HW_PROBE_BACKOFF_MS = 1000;

const PALM_REJECTION_STORAGE_KEY = 'ink_studio_palm_rejection_mode_v1';
let cachedPalmRejectionMode: PalmRejectionMode | null = null;

export function getPalmRejectionMode(): PalmRejectionMode {
  if (cachedPalmRejectionMode) return cachedPalmRejectionMode;
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem(PALM_REJECTION_STORAGE_KEY);
      if (raw === 'smart' || raw === 'pen-only' || raw === 'off') {
        cachedPalmRejectionMode = raw;
        return raw;
      }
    }
  } catch {
    // Ignore storage errors
  }
  cachedPalmRejectionMode = 'smart';
  return 'smart';
}

export function setPalmRejectionMode(mode: PalmRejectionMode): void {
  cachedPalmRejectionMode = mode;
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(PALM_REJECTION_STORAGE_KEY, mode);
    }
  } catch {
    // Ignore storage errors
  }
}

/**
 * Determines whether a `pointerType === 'touch'` pointerdown should be rejected to prevent
 * accidental palm strokes on non-native tools (Liquify, Retouch, Lasso, Fill, Shape, etc.).
 */
export function shouldRejectTouchDrawingStroke(params: {
  pointerType: string;
  tool: ToolType;
  mode?: PalmRejectionMode;
  nowMs: number;
  lastPenActivityMs: number;
  contactWidth?: number;
  contactHeight?: number;
  isMultiTouchActive?: boolean;
}): boolean {
  if (params.pointerType !== 'touch') return false;
  if (params.isMultiTouchActive) return true;
  const mode = params.mode ?? getPalmRejectionMode();
  if (mode === 'off') return false;
  if (mode === 'pen-only') return true;
  // Smart palm rejection: reject touch strokes when pen was recently active in proximity
  // OR when touch contact geometry indicates a palm/heel of hand rather than a fingertip.
  if (
    Number.isFinite(params.lastPenActivityMs) &&
    params.lastPenActivityMs >= 0 &&
    params.nowMs >= params.lastPenActivityMs &&
    params.nowMs - params.lastPenActivityMs <= PEN_PROXIMITY_PALM_GUARD_MS
  ) {
    return true;
  }
  if (
    (typeof params.contactWidth === 'number' && params.contactWidth > PALM_CONTACT_THRESHOLD_PX) ||
    (typeof params.contactHeight === 'number' && params.contactHeight > PALM_CONTACT_THRESHOLD_PX)
  ) {
    return true;
  }
  return false;
}

export interface UseCanvasPointerHandlersParams {
  viewportRef: React.RefObject<HTMLDivElement | null>;
  dimensions: CanvasDimensions;
  brushSettings: BrushSettings;
  fillSettings?: FillSettings;
  liquifySettings?: LiquifySettings;
  retouchSettings?: RetouchSettings;
  tool: ToolType;
  navigation?: CanvasNavigationHandle;
  pan: { x: number; y: number };
  zoom: number;
  rotation: number;
  flipX: boolean;
  flipY: boolean;
  isSpaceDown: boolean;
  quickPalettePos: { x: number; y: number } | null;
  setQuickPalettePos: React.Dispatch<React.SetStateAction<{ x: number; y: number } | null>>;
  setIsResizingBrush: React.Dispatch<React.SetStateAction<boolean>>;
  resizeOriginRef: React.MutableRefObject<{ clientX: number; clientY: number }>;
  resizeStartSettingsRef: React.MutableRefObject<{ size: number; hardness: number }>;
  onStartPan: (e: React.PointerEvent) => void;
  onStartRotate: (e: React.PointerEvent) => void;
  onStartZoomDrag?: (e: React.PointerEvent) => void;
  onSampleColor?: (
    pt: { x: number; y: number },
    commit?: boolean,
    opts?: SampleColorCallOptions
  ) => void;
  onUndo?: () => void;
  onSwapColors?: () => void;
  onPointerDown: (e: React.PointerEvent<HTMLElement>, coalesced?: PointerEvent[]) => void;
  onPointerMove: (e: React.PointerEvent<HTMLElement>, coalesced?: PointerEvent[], predicted?: PointerEvent[]) => void;
  onPointerUp: (e: React.PointerEvent<HTMLElement>) => void;
  nativeCanvasActive?: boolean;
  nativeStrokeOwned?: boolean;
}

export function useCanvasPointerHandlers({
  viewportRef,
  dimensions,
  brushSettings,
  fillSettings,
  liquifySettings,
  retouchSettings,
  tool,
  navigation,
  pan,
  zoom,
  rotation,
  flipX,
  flipY,
  isSpaceDown,
  quickPalettePos,
  setQuickPalettePos,
  setIsResizingBrush,
  resizeOriginRef,
  resizeStartSettingsRef,
  onStartPan,
  onStartRotate,
  onStartZoomDrag,
  onSampleColor,
  onUndo,
  onSwapColors,
  onPointerDown,
  onPointerMove,
  onPointerUp,
  nativeCanvasActive = false,
  nativeStrokeOwned,
}: UseCanvasPointerHandlersParams) {
  const tempEraserPrevToolRef = useRef<ToolType | null>(null);
  const activeDomPointerIdRef = useRef<number | null>(null);
  const activeNativePenPointerIdRef = useRef<number | null>(null);
  const activeNativePenTargetRef = useRef<HTMLElement | null>(null);
  const activeNativePenIsNavRef = useRef<boolean>(false);
  const activeNativePenAcceptedRef = useRef<boolean>(false);
  const nativeHwTabletUntilMsRef = useRef<number>(0);
  const penBridgeInFlightRef = useRef<boolean>(false);
  const penBridgeQueueRef = useRef<NativeWebviewPenSample[]>([]);
  const penBridgeDisposedRef = useRef<boolean>(false);
  const pendingNativePenHoverSampleRef = useRef<NativeWebviewPenSample | null>(null);
  const pendingNativePenHoverRafRef = useRef<number | null>(null);
  const lastPenActivityMsRef = useRef<number>(-Infinity);
  const activeTouchIdsRef = useRef<Set<number>>(new Set());
  const touchLongPressCleanupRef = useRef<(() => void) | null>(null);

  const cancelPendingNativePenHover = () => {
    pendingNativePenHoverSampleRef.current = null;
    if (
      pendingNativePenHoverRafRef.current !== null &&
      typeof cancelAnimationFrame === 'function'
    ) {
      cancelAnimationFrame(pendingNativePenHoverRafRef.current);
      pendingNativePenHoverRafRef.current = null;
    }
  };

  const nowPerfMs = () => (typeof performance !== 'undefined' ? performance.now() : Date.now());

  const buildNativeWebviewPenSample = (
    ev: {
      clientX: number;
      clientY: number;
      pressure?: number;
      tiltX?: number;
      tiltY?: number;
      twist?: number;
      timeStamp?: number;
      button?: number;
      buttons?: number;
      ctrlKey?: boolean;
      shiftKey?: boolean;
      altKey?: boolean;
    },
    phase: 0 | 1 | 2 | 3 | 4,
    mods?: {
      spaceKey?: boolean;
      ctrlKey?: boolean;
      shiftKey?: boolean;
      altKey?: boolean;
    }
  ): NativeWebviewPenSample => {
    const dpr = typeof window !== 'undefined' && window.devicePixelRatio > 0 ? window.devicePixelRatio : 1;
    const isEraser = ev.button === 5 || ((ev.buttons ?? 0) & 32) !== 0;
    const sample: NativeWebviewPenSample = {
      physX: ev.clientX * dpr,
      physY: ev.clientY * dpr,
      pressure: typeof ev.pressure === 'number' && Number.isFinite(ev.pressure) ? ev.pressure : 0.5,
      tiltX: typeof ev.tiltX === 'number' && Number.isFinite(ev.tiltX) ? ev.tiltX : 0,
      tiltY: typeof ev.tiltY === 'number' && Number.isFinite(ev.tiltY) ? ev.tiltY : 0,
      twist: typeof ev.twist === 'number' && Number.isFinite(ev.twist) ? ev.twist : 0,
      timestampMs:
        typeof ev.timeStamp === 'number' && Number.isFinite(ev.timeStamp) && ev.timeStamp > 0
          ? ev.timeStamp
          : nowPerfMs(),
      phase,
      isEraser,
    };
    if (mods?.spaceKey) sample.spaceKey = true;
    if (mods?.ctrlKey || ev.ctrlKey) sample.ctrlKey = true;
    if (mods?.shiftKey || ev.shiftKey) sample.shiftKey = true;
    if (mods?.altKey || ev.altKey) sample.altKey = true;
    return sample;
  };

  const dispatchPenBridgeBatch = (batch: NativeWebviewPenSample[]) => {
    if (batch.length === 0) return;
    penBridgeInFlightRef.current = true;
    void pushNativePenSamples(batch)
      .then((accepted) => {
        penBridgeInFlightRef.current = false;
        const ts = nowPerfMs();
        if (accepted) {
          const lastPhase = batch[batch.length - 1]?.phase;
          if (batch.some((s) => s.phase === 1 || s.phase === 2)) {
            activeNativePenAcceptedRef.current = lastPhase !== 3 && lastPhase !== 4;
          } else if (lastPhase === 3 || lastPhase === 4) {
            activeNativePenAcceptedRef.current = false;
          }
          nativeHwTabletUntilMsRef.current = 0;
          if (!penBridgeDisposedRef.current && penBridgeQueueRef.current.length > 0) {
            const nextBatch = penBridgeQueueRef.current;
            penBridgeQueueRef.current = [];
            dispatchPenBridgeBatch(nextBatch);
          }
        } else {
          if (!penBridgeDisposedRef.current) {
            // Never discard a queued new stroke probe (phase 1) behind a rejected prior
            // hover, lift (phase 3), or previous-stroke batch.
            const downIdx = penBridgeQueueRef.current.findIndex((s) => s.phase === 1);
            if (downIdx >= 0) {
              const strokeBatch = penBridgeQueueRef.current.slice(downIdx);
              penBridgeQueueRef.current = [];
              dispatchPenBridgeBatch(strokeBatch);
              return;
            }
            // If Rust already accepted an earlier batch for this active stroke and pen-up
            // (phase 3) is queued, still deliver phase 3 so Rust never stays wedged in contact.
            if (activeNativePenAcceptedRef.current) {
              const upIdx = penBridgeQueueRef.current.findIndex((s) => s.phase === 3);
              if (upIdx >= 0) {
                const upSample = penBridgeQueueRef.current[upIdx];
                penBridgeQueueRef.current = [];
                activeNativePenAcceptedRef.current = false;
                dispatchPenBridgeBatch([upSample]);
                return;
              }
            }
          }
          // During an active pen drag, probe again in 180 ms (instead of 1500 ms) so if
          // hardware WinTab / Win32 Ink stalls mid-stroke, WebView2 rescues immediately.
          const backoffMs =
            activeNativePenPointerIdRef.current !== null
              ? ACTIVE_STROKE_HW_PROBE_BACKOFF_MS
              : IDLE_HOVER_HW_PROBE_BACKOFF_MS;
          nativeHwTabletUntilMsRef.current = ts + backoffMs;
          penBridgeQueueRef.current = [];
        }
      })
      .catch(() => {
        penBridgeInFlightRef.current = false;
        penBridgeQueueRef.current = [];
      });
  };

  const forwardNativeWebviewPenSamples = (
    samples: NativeWebviewPenSample[],
    forceProbe: boolean
  ) => {
    if (samples.length === 0) return;
    const now = nowPerfMs();
    if (!forceProbe && now < nativeHwTabletUntilMsRef.current) {
      return;
    }
    if (penBridgeInFlightRef.current) {
      const queue = penBridgeQueueRef.current;
      // During Space/chord camera navigation, collapse consecutive queued drag moves to the
      // latest cursor position so high-rate WebView2 stylus moves never build an IPC backlog.
      if (
        activeNativePenIsNavRef.current &&
        samples.every((s) => s.phase === 2)
      ) {
        const latest = samples[samples.length - 1];
        if (queue.length > 0 && queue[queue.length - 1].phase === 2) {
          queue[queue.length - 1] = latest;
        } else {
          queue.push(latest);
        }
      } else {
        for (let i = 0; i < samples.length; i++) {
          queue.push(samples[i]);
        }
      }
      return;
    }
    dispatchPenBridgeBatch(samples);
  };

  const beginNativeWebviewPenBridge = (
    e: React.PointerEvent<HTMLElement>,
    isNavGesture: boolean = false
  ) => {
    cancelPendingNativePenHover();
    // Clear any prior hover backoff immediately so incoming pointermove (phase 2) events queue
    // cleanly behind the phase 1 probe while its IPC is in flight; if hardware WinTab/Win32 Ink
    // genuinely owns the stroke, the phase 1 reply (accepted=false) will re-arm backoff & clear.
    nativeHwTabletUntilMsRef.current = 0;
    if (penBridgeQueueRef.current.length > 0) {
      penBridgeQueueRef.current = penBridgeQueueRef.current.filter((s) => s.phase !== 0);
    }
    const prevPenId = activeNativePenPointerIdRef.current;
    const prevPenTarget = activeNativePenTargetRef.current;
    if (prevPenId !== null && prevPenId !== e.pointerId) {
      try {
        if (prevPenTarget?.hasPointerCapture?.(prevPenId)) {
          prevPenTarget.releasePointerCapture(prevPenId);
        }
      } catch {
        // Ignore synthetic capture release errors
      }
    }
    const target = (e.currentTarget as HTMLElement | null) ?? viewportRef.current;
    activeNativePenPointerIdRef.current = e.pointerId;
    activeNativePenTargetRef.current = target;
    activeNativePenIsNavRef.current = isNavGesture;
    activeNativePenAcceptedRef.current = false;
    try {
      target?.setPointerCapture?.(e.pointerId);
    } catch {
      // Ignore synthetic pointer capture errors
    }
    const mods = {
      spaceKey: isSpaceDown,
      ctrlKey: e.ctrlKey,
      shiftKey: e.shiftKey,
      altKey: e.altKey,
    };
    const samples: NativeWebviewPenSample[] = isNavGesture
      ? [buildNativeWebviewPenSample(e, 1, mods)]
      : (() => {
          const coalesced = extractCoalescedEvents(e);
          return coalesced.length > 0
            ? coalesced.map((ev, idx) => buildNativeWebviewPenSample(ev, idx === 0 ? 1 : 2, mods))
            : [buildNativeWebviewPenSample(e, 1, mods)];
        })();
    forwardNativeWebviewPenSamples(samples, true);
  };

  const endNativeWebviewPenBridge = (e: React.PointerEvent<HTMLElement>) => {
    const pointerId = activeNativePenPointerIdRef.current;
    if (pointerId === null || pointerId !== e.pointerId) return false;
    activeNativePenPointerIdRef.current = null;
    activeNativePenIsNavRef.current = false;
    const wasAccepted = activeNativePenAcceptedRef.current;
    activeNativePenAcceptedRef.current = false;
    const target = (e.currentTarget as HTMLElement | null) ?? activeNativePenTargetRef.current;
    activeNativePenTargetRef.current = null;
    try {
      if (target?.hasPointerCapture?.(e.pointerId)) {
        target.releasePointerCapture(e.pointerId);
      }
    } catch {
      // Ignore synthetic capture release errors
    }
    forwardNativeWebviewPenSamples([buildNativeWebviewPenSample(e, 3)], wasAccepted);
    return true;
  };

  const scheduleNativeWebviewPenHover = (e: React.PointerEvent<HTMLElement>) => {
    const now = nowPerfMs();
    if (now < nativeHwTabletUntilMsRef.current) {
      return;
    }
    const sample = buildNativeWebviewPenSample(e, 0);
    sample.pressure = 0;
    pendingNativePenHoverSampleRef.current = sample;
    if (pendingNativePenHoverRafRef.current !== null) {
      return;
    }
    const flush = () => {
      pendingNativePenHoverRafRef.current = null;
      const latest = pendingNativePenHoverSampleRef.current;
      pendingNativePenHoverSampleRef.current = null;
      if (!latest || activeNativePenPointerIdRef.current !== null) return;
      forwardNativeWebviewPenSamples([latest], false);
    };
    if (typeof requestAnimationFrame === 'function') {
      pendingNativePenHoverRafRef.current = requestAnimationFrame(flush);
    } else {
      flush();
    }
  };

  // Track stylus proximity/activity for smart palm rejection on non-native tools (#7.20)
  // and suppress Chromium/WebView2 OS pen-panning via a non-passive pointermove listener.
  useEffect(() => {
    if (typeof window === 'undefined') return;
    const recordPen = (ev: PointerEvent) => {
      if (ev.pointerType === 'pen') {
        lastPenActivityMsRef.current =
          typeof performance !== 'undefined' ? performance.now() : Date.now();
      }
    };
    const trackTouchUp = (ev: PointerEvent) => {
      if (ev.pointerType === 'touch') {
        activeTouchIdsRef.current.delete(ev.pointerId);
      }
    };
    penBridgeDisposedRef.current = false;
    const resetOnBlur = () => {
      cancelPendingNativePenHover();
      penBridgeQueueRef.current = [];
      nativeHwTabletUntilMsRef.current = 0;
      activeNativePenAcceptedRef.current = false;
      activeTouchIdsRef.current.clear();
      touchLongPressCleanupRef.current?.();
      touchLongPressCleanupRef.current = null;
      const penId = activeNativePenPointerIdRef.current;
      const penTarget = activeNativePenTargetRef.current;
      activeNativePenPointerIdRef.current = null;
      activeNativePenTargetRef.current = null;
      activeNativePenIsNavRef.current = false;
      if (penId !== null) {
        try {
          if (penTarget?.hasPointerCapture?.(penId)) {
            penTarget.releasePointerCapture(penId);
          }
        } catch {
          // Ignore synthetic capture release errors
        }
      }
    };
    const preventPenPanScroll = (ev: PointerEvent) => {
      if (
        ev.pointerType === 'pen' &&
        (ev.buttons !== 0 || activeNativePenPointerIdRef.current === ev.pointerId)
      ) {
        ev.preventDefault();
      }
    };
    const vp = viewportRef.current;
    vp?.addEventListener('pointermove', preventPenPanScroll, { passive: false });
    window.addEventListener('pointermove', recordPen, { passive: true });
    window.addEventListener('pointerdown', recordPen, { passive: true, capture: true });
    window.addEventListener('pointerup', recordPen, { passive: true, capture: true });
    window.addEventListener('pointerup', trackTouchUp, true);
    window.addEventListener('pointercancel', trackTouchUp, true);
    window.addEventListener('blur', resetOnBlur);
    return () => {
      penBridgeDisposedRef.current = true;
      penBridgeQueueRef.current = [];
      cancelPendingNativePenHover();
      vp?.removeEventListener('pointermove', preventPenPanScroll);
      window.removeEventListener('pointermove', recordPen);
      window.removeEventListener('pointerdown', recordPen, true);
      window.removeEventListener('pointerup', recordPen, true);
      window.removeEventListener('pointerup', trackTouchUp, true);
      window.removeEventListener('pointercancel', trackTouchUp, true);
      window.removeEventListener('blur', resetOnBlur);
    };
  }, [viewportRef]);

  const releaseExternalFocus = () => {
    const active = document.activeElement as HTMLElement | null;
    if (!active || active === document.body) return;
    if (viewportRef.current?.contains(active)) return;
    const tag = active.tagName;
    if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' || tag === 'BUTTON') {
      active.blur();
    }
  };

  // Start brush resizing drag
  const startBrushResize = (e: React.PointerEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setIsResizingBrush(true);
    resizeOriginRef.current = { clientX: e.clientX, clientY: e.clientY };
    resizeStartSettingsRef.current = {
      size:
        tool === 'liquify' && liquifySettings
          ? liquifySettings.size
          : tool === 'retouch' && retouchSettings
            ? retouchSettings.size
            : tool === 'fill' && fillSettings?.method === 'paint-unfilled'
              ? Math.max(2, Math.min(300, fillSettings.brushSize ?? 24))
              : brushSettings.size,
      hardness:
        tool === 'retouch' && retouchSettings
          ? retouchSettings.hardness / 100
          : (brushSettings.hardness ?? 1.0),
    };
  };

  const modifierEyedropperCleanupRef = useRef<(() => void) | null>(null);
  const eyedropperOptionsRef = useRef<EyedropperSampleOptions>(getEyedropperOptions());

  // Sync Eyedropper sample source & area radius live for Alt / Right-Click / Barrel / Touch Long-Press eyedropper
  useEffect(() => {
    eyedropperOptionsRef.current = getEyedropperOptions();
    if (typeof window === 'undefined') return;
    const handleOptionsChange = (ev: Event) => {
      const detail = (ev as CustomEvent<Partial<EyedropperSampleOptions>>).detail;
      if (detail && typeof detail === 'object') {
        eyedropperOptionsRef.current = sanitizeEyedropperOptions(
          detail,
          eyedropperOptionsRef.current
        );
      } else {
        eyedropperOptionsRef.current = getEyedropperOptions();
      }
    };
    const handleStorage = (ev: StorageEvent) => {
      if (ev.key === EYEDROPPER_OPTIONS_STORAGE_KEY) {
        eyedropperOptionsRef.current = getEyedropperOptions();
      }
    };
    window.addEventListener(EYEDROPPER_OPTIONS_CHANGE_EVENT, handleOptionsChange);
    window.addEventListener('ink:eyedropper-options-changed', handleOptionsChange);
    window.addEventListener('storage', handleStorage);
    return () => {
      window.removeEventListener(EYEDROPPER_OPTIONS_CHANGE_EVENT, handleOptionsChange);
      window.removeEventListener('ink:eyedropper-options-changed', handleOptionsChange);
      window.removeEventListener('storage', handleStorage);
    };
  }, []);

  const cancelActiveDomStroke = (source?: {
    clientX?: number;
    clientY?: number;
    currentTarget?: EventTarget | null;
    target?: EventTarget | null;
  }) => {
    const activeId = activeDomPointerIdRef.current;
    if (activeId === null) return;
    activeDomPointerIdRef.current = null;
    uiStoreActions.setIsDrawing(false);
    const vp = viewportRef.current;
    const targetEl = (source?.currentTarget ?? source?.target ?? vp) as HTMLElement | null;
    try {
      if (targetEl?.hasPointerCapture?.(activeId)) {
        targetEl.releasePointerCapture(activeId);
      }
    } catch {
      // Ignore synthetic capture release errors
    }
    const cancelEv = {
      type: 'pointercancel',
      pointerId: activeId,
      pointerType: 'touch',
      clientX: source?.clientX ?? 0,
      clientY: source?.clientY ?? 0,
      button: 0,
      buttons: 0,
      shiftKey: false,
      ctrlKey: false,
      altKey: false,
      metaKey: false,
      target: targetEl,
      currentTarget: targetEl,
      preventDefault: () => {},
      stopPropagation: () => {},
    } as unknown as React.PointerEvent<HTMLElement>;
    onPointerUp(cancelEv);
  };

  useEffect(() => {
    return () => {
      touchLongPressCleanupRef.current?.();
      touchLongPressCleanupRef.current = null;
      modifierEyedropperCleanupRef.current?.();
      modifierEyedropperCleanupRef.current = null;
    };
  }, []);

  // Start continuous eyedropper sampling for modifier buttons (Right Click / Alt / Barrel / Touch Long-Press)
  const startEyedropperSession = (
    pointerId: number,
    startClientX: number,
    startClientY: number
  ) => {
    if (!onSampleColor || !viewportRef.current) return;

    modifierEyedropperCleanupRef.current?.();

    const initialColor = useToolStore.getState().primaryColor;
    let lastClientX = startClientX;
    let lastClientY = startClientY;
    let moveRafId: number | null = null;
    let disposed = false;

    const sampleAtClient = (
      clientX: number,
      clientY: number,
      commit: boolean,
      immediate: boolean
    ) => {
      const vp = viewportRef.current;
      if (!vp) return;
      const rect = vp.getBoundingClientRect();
      const cam = navigation
        ? navigation.getCameraState()
        : { pan, zoom, rotation, flipX, flipY };
      const pt = screenToCanvas(
        clientX,
        clientY,
        rect,
        cam.pan,
        cam.zoom,
        cam.rotation,
        dimensions,
        cam.flipX,
        cam.flipY
      );
      if (!commit) {
        dispatchEyedropperLoupe({
          active: true,
          x: clientX,
          y: clientY,
          sampledColor: useToolStore.getState().primaryColor,
          currentColor: initialColor,
        });
      }
      const liveOpts = eyedropperOptionsRef.current;
      onSampleColor(pt, commit, {
        clientX,
        clientY,
        immediate,
        currentColor: initialColor,
        sampleAllLayers: liveOpts.sampleAllLayers,
        sampleRadius: liveOpts.sampleRadius,
      });
    };

    dispatchEyedropperLoupe({
      active: true,
      x: lastClientX,
      y: lastClientY,
      sampledColor: initialColor,
      currentColor: initialColor,
    });
    sampleAtClient(lastClientX, lastClientY, false, true);

    const handleMove = (ev: PointerEvent) => {
      if (disposed) return;
      if (typeof ev.pointerId === 'number' && ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      lastClientY = ev.clientY;
      dispatchEyedropperLoupe({
        active: true,
        x: lastClientX,
        y: lastClientY,
        sampledColor: useToolStore.getState().primaryColor,
        currentColor: initialColor,
      });
      if (typeof requestAnimationFrame === 'function') {
        if (moveRafId === null) {
          moveRafId = requestAnimationFrame(() => {
            moveRafId = null;
            if (!disposed) {
              sampleAtClient(lastClientX, lastClientY, false, true);
            }
          });
        }
      } else {
        sampleAtClient(lastClientX, lastClientY, false, true);
      }
    };

    const cleanup = () => {
      if (disposed) return;
      disposed = true;
      if (moveRafId !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(moveRafId);
        moveRafId = null;
      }
      window.removeEventListener('pointermove', handleMove);
      window.removeEventListener('pointerup', handleUp);
      window.removeEventListener('pointercancel', handleCancel);
      window.removeEventListener('blur', handleCancel);
      dispatchEyedropperLoupe({
        active: false,
        x: lastClientX,
        y: lastClientY,
        sampledColor: useToolStore.getState().primaryColor,
        currentColor: initialColor,
      });
      if (modifierEyedropperCleanupRef.current === cleanup) {
        modifierEyedropperCleanupRef.current = null;
      }
    };

    const handleUp = (ev: PointerEvent) => {
      if (typeof ev.pointerId === 'number' && ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      lastClientY = ev.clientY;
      sampleAtClient(lastClientX, lastClientY, true, true);
      cleanup();
    };

    const handleCancel = (ev?: Event) => {
      if (
        ev &&
        'pointerId' in ev &&
        typeof (ev as PointerEvent).pointerId === 'number' &&
        (ev as PointerEvent).pointerId !== pointerId
      ) {
        return;
      }
      cleanup();
    };

    modifierEyedropperCleanupRef.current = cleanup;
    window.addEventListener('pointermove', handleMove, { passive: true });
    window.addEventListener('pointerup', handleUp);
    window.addEventListener('pointercancel', handleCancel);
    window.addEventListener('blur', handleCancel);
  };

  const startModifierEyedropper = (e: React.PointerEvent) => {
    if (!onSampleColor || !viewportRef.current) return;
    e.preventDefault();
    e.stopPropagation();
    startEyedropperSession(e.pointerId, e.clientX, e.clientY);
  };

  // Touch long-press eyedropper (450ms stationary single finger when not panning/zooming) (#5.8)
  const armTouchLongPressEyedropper = (e: React.PointerEvent<HTMLElement>) => {
    if (!onSampleColor || !viewportRef.current || tool === 'pipette') return;
    touchLongPressCleanupRef.current?.();
    const pointerId = e.pointerId;
    const startX = e.clientX;
    const startY = e.clientY;
    let timerId: ReturnType<typeof setTimeout> | null = null;

    const disarm = () => {
      if (timerId !== null) {
        clearTimeout(timerId);
        timerId = null;
      }
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerdown', onOtherDown, true);
      window.removeEventListener('pointerup', onEnd, true);
      window.removeEventListener('pointercancel', onEnd, true);
      window.removeEventListener('blur', disarm);
      if (touchLongPressCleanupRef.current === disarm) {
        touchLongPressCleanupRef.current = null;
      }
    };

    const onMove = (ev: PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      if (Math.hypot(ev.clientX - startX, ev.clientY - startY) > TOUCH_LONG_PRESS_MAX_MOVE_PX) {
        disarm();
      }
    };

    const onOtherDown = (ev: PointerEvent) => {
      if (ev.pointerType === 'touch' && ev.pointerId !== pointerId) {
        disarm();
      }
    };

    const onEnd = (ev: PointerEvent) => {
      if (ev.pointerId === pointerId) {
        disarm();
      }
    };

    timerId = setTimeout(() => {
      timerId = null;
      disarm();
      if (
        isCanvasMultiTouchActive() ||
        activeTouchIdsRef.current.size >= 2 ||
        isWorkspaceInteractionActive()
      ) {
        return;
      }
      if (activeDomPointerIdRef.current === pointerId) {
        cancelActiveDomStroke({
          clientX: startX,
          clientY: startY,
          currentTarget: viewportRef.current,
          target: viewportRef.current,
        });
      }
      startEyedropperSession(pointerId, startX, startY);
    }, TOUCH_LONG_PRESS_EYEDROPPER_MS);

    touchLongPressCleanupRef.current = disarm;
    window.addEventListener('pointermove', onMove, { passive: true });
    window.addEventListener('pointerdown', onOtherDown, true);
    window.addEventListener('pointerup', onEnd, true);
    window.addEventListener('pointercancel', onEnd, true);
    window.addEventListener('blur', disarm);
  };

  // Open floating Quick Palette near cursor when mapped to 'quick-palette'
  const openQuickPaletteAt = (e: React.PointerEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const vp = viewportRef.current;
    if (!vp) return;
    const rect = vp.getBoundingClientRect();
    const x = Math.max(12, Math.min(rect.width - 210, e.clientX - rect.left));
    const y = Math.max(12, Math.min(rect.height - 150, e.clientY - rect.top));
    setQuickPalettePos({ x, y });
  };

  // Dispatch a resolved ModifierAction; returns true if the event was consumed
  const dispatchModifierAction = (
    action: ModifierAction,
    e: React.PointerEvent<HTMLElement>,
    allowDrawingPassThrough: boolean
  ): boolean => {
    switch (action) {
      case 'pan':
        e.stopPropagation();
        onStartPan(e);
        return true;
      case 'rotate':
        e.stopPropagation();
        onStartRotate(e);
        return true;
      case 'zoom-drag':
        if (onStartZoomDrag) {
          e.stopPropagation();
          onStartZoomDrag(e);
          return true;
        }
        return false;
      case 'brush-size':
        startBrushResize(e);
        return true;
      case 'eyedropper':
        if (
          allowDrawingPassThrough &&
          e.button === 0 &&
          e.altKey &&
          (tool === 'transform' ||
            (tool === 'retouch' && retouchSettings?.mode === 'clone-stamp') ||
            tool === 'pen' ||
            tool === '3d')
        ) {
          return false;
        }
        if (e.button !== 0 || !allowDrawingPassThrough) {
          startModifierEyedropper(e);
          return true;
        }
        // When button 0 + Alt is held, GlobalShortcutListener already switched tool to pipette,
        // or if not, sample directly via startModifierEyedropper
        if (tool !== 'pipette') {
          startModifierEyedropper(e);
          return true;
        }
        return false;
      case 'temp-eraser': {
        if (!allowDrawingPassThrough) return false;
        const cur = useToolStore.getState().tool;
        if (cur !== 'eraser') {
          tempEraserPrevToolRef.current = cur;
          toolStoreActions.selectTool('eraser');
        }
        return false; // let stroke begin on eraser
      }
      case 'undo':
        e.preventDefault();
        e.stopPropagation();
        onUndo?.();
        return true;
      case 'swap-colors':
        e.preventDefault();
        e.stopPropagation();
        onSwapColors?.();
        return true;
      case 'quick-palette':
        openQuickPaletteAt(e);
        return true;
      case 'straight-line':
      case 'none':
      default:
        return false;
    }
  };

  // Native DX12 engine owns Space+drag (pan/rotate/zoom-drag) directly at 120–240 Hz for
  // both mouse (WH_MOUSE_LL) and stylus (WinTab/Windows Ink). Skip duplicate JS drag loops
  // so WebView2 never fights Rust over camera coordinates.
  const isNativeOwnedSpaceNav = (
    resolved: { slot: string; action: ModifierAction },
    e: React.PointerEvent<HTMLElement>
  ): boolean => {
    if (!nativeCanvasActive || e.pointerType === 'touch') return false;
    if (
      resolved.slot !== 'space' &&
      resolved.slot !== 'shiftSpace' &&
      resolved.slot !== 'ctrlSpace'
    ) {
      return false;
    }
    return (
      resolved.action === 'pan' ||
      resolved.action === 'rotate' ||
      resolved.action === 'zoom-drag'
    );
  };

  // Viewport background pointer down (fallback if an unstopped event bubbles past interaction surface)
  const handleViewportPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.defaultPrevented || isWorkspaceInteractionActive()) return;
    releaseExternalFocus();
    if (quickPalettePos) setQuickPalettePos(null);

    const modSettings = useUiStore.getState().appSettings.modifierKeys;
    const resolved = resolvePointerModifierAction(
      {
        button: e.button,
        pointerType: e.pointerType,
        ctrlKey: e.ctrlKey,
        metaKey: e.metaKey,
        shiftKey: e.shiftKey,
        altKey: e.altKey,
        isSpaceDown,
      },
      modSettings
    );
    if (resolved) {
      if (useUiStore.getState().isResizeCanvasModalOpen) {
        if (
          resolved.action === 'pan' ||
          resolved.action === 'rotate' ||
          resolved.action === 'zoom-drag'
        ) {
          dispatchModifierAction(resolved.action, e, false);
        }
        return;
      }
      if (isNativeOwnedSpaceNav(resolved, e)) {
        e.preventDefault();
        e.stopPropagation();
        if (e.pointerType === 'pen') {
          beginNativeWebviewPenBridge(e, true);
        }
        return;
      }
      if (dispatchModifierAction(resolved.action, e, false)) {
        return;
      }
    }
  };

  // Canvas pointer down: resolve Modifier Key Settings first, otherwise dispatch drawing/tool stroke
  // Works uniformly across both the paper area and the surrounding viewport pasteboard (CSP-style).
  const handleCanvasPointerDown = (e: React.PointerEvent<HTMLElement>) => {
    if (isWorkspaceInteractionActive()) return;
    releaseExternalFocus();
    if (quickPalettePos) setQuickPalettePos(null);

    const modSettings = useUiStore.getState().appSettings.modifierKeys;
    const resolved = resolvePointerModifierAction(
      {
        button: e.button,
        pointerType: e.pointerType,
        ctrlKey: e.ctrlKey,
        metaKey: e.metaKey,
        shiftKey: e.shiftKey,
        altKey: e.altKey,
        isSpaceDown,
      },
      modSettings
    );

    if (resolved) {
      if (useUiStore.getState().isResizeCanvasModalOpen) {
        if (
          resolved.action === 'pan' ||
          resolved.action === 'rotate' ||
          resolved.action === 'zoom-drag'
        ) {
          if (dispatchModifierAction(resolved.action, e, false)) {
            return;
          }
        }
        return;
      }
      if (isNativeOwnedSpaceNav(resolved, e)) {
        e.preventDefault();
        e.stopPropagation();
        if (e.pointerType === 'pen') {
          beginNativeWebviewPenBridge(e, true);
        }
        return;
      }
      if (dispatchModifierAction(resolved.action, e, true)) {
        return;
      }
    }

    if (useUiStore.getState().isResizeCanvasModalOpen) {
      return;
    }

    if (e.pointerType === 'pen') {
      lastPenActivityMsRef.current =
        typeof performance !== 'undefined' ? performance.now() : Date.now();
    } else if (e.pointerType === 'touch') {
      activeTouchIdsRef.current.add(e.pointerId);
      if (activeTouchIdsRef.current.size >= 2 || isCanvasMultiTouchActive()) {
        touchLongPressCleanupRef.current?.();
        touchLongPressCleanupRef.current = null;
        cancelActiveDomStroke(e);
        e.preventDefault();
        e.stopPropagation();
        return;
      }
    }

    const isPenEraserContact =
      e.pointerType === 'pen' && (e.button === 5 || (e.button === 0 && (e.buttons & 32) !== 0));
    if (e.button === 0 || (e.pointerType === 'pen' && e.button === 5)) {
      e.preventDefault();
      e.stopPropagation();
    } else {
      return;
    }

    // Reject accidental palm/touch strokes on non-native tools (Liquify, Retouch, Lasso, Fill, Shape, etc.)
    // when stylus is in proximity, contact area is palm-sized, pen-only mode is on, or 2+ fingers are active (#7.20).
    const isNativeOwned = nativeStrokeOwned ?? (nativeCanvasActive && isNativeStrokeTool(tool));
    if (
      e.pointerType === 'touch' &&
      !isNativeOwned &&
      shouldRejectTouchDrawingStroke({
        pointerType: e.pointerType,
        tool,
        nowMs: typeof performance !== 'undefined' ? performance.now() : Date.now(),
        lastPenActivityMs: lastPenActivityMsRef.current,
        contactWidth: e.width,
        contactHeight: e.height,
        isMultiTouchActive: activeTouchIdsRef.current.size >= 2 || isCanvasMultiTouchActive(),
      })
    ) {
      // Do not keep a rejected palm touch in `activeTouchIdsRef` (tablets frequently omit pointerup for rejected palms)
      activeTouchIdsRef.current.delete(e.pointerId);
      return;
    }

    if (e.pointerType === 'touch' && activeTouchIdsRef.current.size === 1) {
      armTouchLongPressEyedropper(e);
    }

    // When native DX12 `ink-engine` owns Brush/Decoration/Eraser strokes directly via lock-free SPSC
    // rings (WinTab/Windows Ink/native mouse), notify BOTH recoveryService and uiStoreActions.setIsDrawing
    // so checkpoints pause AND Focus Mode `autoFadeWhileDrawing` fades immediately with 0ms latency (#5.9).
    // For stylus events, also capture the pointer and bridge into Rust as a fallback whenever
    // WinTab/same-process Win32 Ink isn't receiving cross-process WebView2 pen packets.
    if (isNativeOwned) {
      recoveryService.notifyNativeStrokeStart();
      if (!useUiStore.getState().isDrawing) {
        uiStoreActions.setIsDrawing(true);
      }
      if (e.pointerType === 'pen') {
        beginNativeWebviewPenBridge(e);
      }
      return;
    }

    if (isPenEraserContact) {
      const cur = useToolStore.getState().tool;
      if (cur !== 'eraser') {
        tempEraserPrevToolRef.current = cur;
        toolStoreActions.selectTool('eraser');
      }
    }

    // Capture pointer uniformly on the full-viewport interaction surface so dragging past any
    // canvas edge (or even outside the window) never cuts off frames, strokes, selections, or shapes.
    try {
      (e.currentTarget as HTMLElement)?.setPointerCapture?.(e.pointerId);
    } catch {
      // Ignore synthetic pointer capture errors
    }

    const coalesced = extractCoalescedEvents(e);
    (e as any).coalescedEvents = coalesced;
    if (e.nativeEvent) {
      (e.nativeEvent as any).coalescedEvents = coalesced;
    }
    artworkTimeTracker.recordArtworkAction();
    activeDomPointerIdRef.current = e.pointerId;
    uiStoreActions.setIsDrawing(true);
    onPointerDown(e, coalesced);
  };

  const handleCanvasPointerMove = (e: React.PointerEvent<HTMLElement>) => {
    if (activeNativePenPointerIdRef.current === e.pointerId && e.pointerType === 'pen') {
      e.preventDefault();
      const hasLivePressure =
        typeof e.pressure === 'number' && Number.isFinite(e.pressure) && e.pressure > 0.01;
      if (typeof e.buttons === 'number' && e.buttons === 0 && !hasLivePressure) {
        endNativeWebviewPenBridge(e);
        recoveryService.notifyNativeStrokeEnd();
        if (useUiStore.getState().isDrawing) {
          uiStoreActions.setIsDrawing(false);
        }
        return;
      }
      const mods = {
        spaceKey: isSpaceDown,
        ctrlKey: e.ctrlKey,
        shiftKey: e.shiftKey,
        altKey: e.altKey,
      };
      const samples: NativeWebviewPenSample[] = activeNativePenIsNavRef.current
        ? [buildNativeWebviewPenSample(e, 2, mods)]
        : (() => {
            const coalesced = extractCoalescedEvents(e);
            return coalesced.length > 0
              ? coalesced.map((ev) => buildNativeWebviewPenSample(ev, 2, mods))
              : [buildNativeWebviewPenSample(e, 2, mods)];
          })();
      forwardNativeWebviewPenSamples(samples, false);
      return;
    }
    if (isWorkspaceInteractionActive() || useUiStore.getState().isResizeCanvasModalOpen) return;
    if (modifierEyedropperCleanupRef.current !== null) return;
    if (isCanvasMultiTouchActive() || activeTouchIdsRef.current.size >= 2) return;
    if (
      e.pointerType === 'touch' &&
      activeDomPointerIdRef.current !== null &&
      activeDomPointerIdRef.current !== e.pointerId
    ) {
      return;
    }
    const isNativeOwned = nativeStrokeOwned ?? (nativeCanvasActive && isNativeStrokeTool(tool));
    if (isNativeOwned && activeDomPointerIdRef.current !== e.pointerId) {
      // Forward rAF-coalesced stylus hover into DX12 when Windows Ink over WebView2 is active
      // so the GPU brush tip follows the hovering stylus with live tilt/twist rotation.
      if (e.pointerType === 'pen' && e.buttons === 0) {
        scheduleNativeWebviewPenHover(e);
      }
      return;
    }
    const coalesced = extractCoalescedEvents(e);
    const predicted = extractPredictedEvents(e);
    (e as any).coalescedEvents = coalesced;
    (e as any).predictedEvents = predicted;
    if (e.nativeEvent) {
      (e.nativeEvent as any).coalescedEvents = coalesced;
      (e.nativeEvent as any).predictedEvents = predicted;
    }
    onPointerMove(e, coalesced, predicted);
  };

  const handleCanvasPointerUp = (e: React.PointerEvent<HTMLElement>) => {
    if (e.pointerType === 'touch') {
      activeTouchIdsRef.current.delete(e.pointerId);
    }
    const endedNativePen = endNativeWebviewPenBridge(e);
    const isTrackedDomStroke = activeDomPointerIdRef.current === e.pointerId;
    if (isTrackedDomStroke) {
      activeDomPointerIdRef.current = null;
    }
    if ((endedNativePen || (nativeCanvasActive && isNativeStrokeTool(tool))) && !isTrackedDomStroke) {
      recoveryService.notifyNativeStrokeEnd();
      if (useUiStore.getState().isDrawing) {
        uiStoreActions.setIsDrawing(false);
      }
      if (tempEraserPrevToolRef.current !== null) {
        const prev = tempEraserPrevToolRef.current;
        tempEraserPrevToolRef.current = null;
        toolStoreActions.selectTool(prev);
      }
      return;
    }
    if (!isTrackedDomStroke) {
      return;
    }
    onPointerUp(e);
    uiStoreActions.setIsDrawing(false);
    try {
      const target = e.currentTarget as HTMLElement | null;
      if (target?.hasPointerCapture?.(e.pointerId)) {
        target.releasePointerCapture(e.pointerId);
      }
    } catch {
      // Ignore synthetic capture release errors
    }
    if (tempEraserPrevToolRef.current !== null) {
      const prev = tempEraserPrevToolRef.current;
      tempEraserPrevToolRef.current = null;
      toolStoreActions.selectTool(prev);
    }
  };

  const handleCanvasPointerCancel = (e: React.PointerEvent<HTMLElement>) => {
    handleCanvasPointerUp(e);
  };

  const handleCanvasPointerLeave = (e: React.PointerEvent<HTMLElement>) => {
    if (e.pointerType !== 'pen') return;
    cancelPendingNativePenHover();
    const isNativeOwned = nativeStrokeOwned ?? (nativeCanvasActive && isNativeStrokeTool(tool));
    if (isNativeOwned && activeNativePenPointerIdRef.current === null) {
      const sample = buildNativeWebviewPenSample(e, 4);
      sample.pressure = 0;
      forwardNativeWebviewPenSamples([sample], false);
    }
  };

  const handleContextMenu = (e: React.MouseEvent<HTMLElement>) => {
    const modSettings = useUiStore.getState().appSettings.modifierKeys;
    if (modSettings.rightClick !== 'none' || modSettings.stylusButton1 !== 'none') {
      e.preventDefault();
    }
  };

  return {
    releaseExternalFocus,
    startBrushResize,
    startModifierEyedropper,
    openQuickPaletteAt,
    dispatchModifierAction,
    handleViewportPointerDown,
    handleCanvasPointerDown,
    handleCanvasPointerMove,
    handleCanvasPointerUp,
    handleCanvasPointerCancel,
    handleCanvasPointerLeave,
    handleContextMenu,
  };
}
