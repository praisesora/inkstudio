import { useEffect, useRef } from 'react';
import {
  TOUCH_PALM_MAX_CONTACT_PX,
  TOUCH_TAP_MAX_DURATION_MS,
  TOUCH_TAP_MAX_MOVE_PX,
} from './useCanvasNavigation';
import { useUiStore } from '../stores';
import {
  executeTouchGestureAction,
  isNavigatorElement,
  isPaletteElement,
  shouldBlockPalettePointerInput,
} from '../utils/touchGestureActions';

export interface UseTouchPaletteControllerParams {
  onUndo?: () => void;
  onRedo?: () => void;
  onResetZoom?: () => void;
  onZoomActualSize?: () => void;
  onResetRotation?: () => void;
  onResetViewFlip?: () => void;
  onFlipHorizontal?: () => void;
  onFlipVertical?: () => void;
  onClearLayer?: () => void;
}

interface TrackedPaletteTouch {
  startX: number;
  startY: number;
  maxMovePx: number;
}

const SYNTHETIC_CLICK_SUPPRESS_WINDOW_MS = 650;

/**
 * Global capture-phase controller for:
 * 1. Palette multi-touch tap gestures (2-finger tap on any palette, 3-finger tap on Navigator)
 * 2. "Limit touch operation" (Disable palette operation with finger / finger or mouse)
 * 3. Touch-triggered `ink:touch-clear-layer` events
 *
 * Strictly excludes modals, dialogs, application menus, and the top Header bar so the user
 * can ALWAYS reach Preferences even when pen-only palette mode is enabled.
 */
export function useTouchPaletteController(params: UseTouchPaletteControllerParams): void {
  const paramsRef = useRef(params);
  paramsRef.current = params;

  useEffect(() => {
    if (typeof window === 'undefined') return;

    const paletteTouches = new Map<number, TrackedPaletteTouch>();
    let clusterStartMs = 0;
    let peakFingers = 0;
    let maxMovePx = 0;
    let palmRejected = false;
    let startedInNavigator = false;
    let startedInPalette = false;

    const blockedPointerIds = new Set<number>();
    let lastBlockedDownMs = -Infinity;
    let lastDownPointerType = '';
    let lastPenDownMs = -Infinity;

    const nowMs = () => (typeof performance !== 'undefined' ? performance.now() : Date.now());

    const resetCluster = () => {
      paletteTouches.clear();
      clusterStartMs = 0;
      peakFingers = 0;
      maxMovePx = 0;
      palmRejected = false;
      startedInNavigator = false;
      startedInPalette = false;
    };

    const handlePointerDown = (e: PointerEvent) => {
      const uiState = useUiStore.getState();
      if (uiState.isSettingsModalOpen) return;
      const tg = uiState.appSettings.touchGestures;

      lastDownPointerType = e.pointerType || '';
      if (e.pointerType === 'pen') {
        lastPenDownMs = nowMs();
      }

      // 1. Track touch clusters starting inside palettes / navigator for 2-finger & 3-finger taps
      if (e.pointerType === 'touch' && tg.enableTouchGestures) {
        const inNav = isNavigatorElement(e.target);
        const inPal = inNav || isPaletteElement(e.target);
        if (inPal) {
          const ts = nowMs();
          if (paletteTouches.size === 0) {
            clusterStartMs = ts;
            peakFingers = 0;
            maxMovePx = 0;
            palmRejected = false;
            startedInNavigator = inNav;
            startedInPalette = true;
          } else {
            if (!inNav) startedInNavigator = false;
          }
          if (
            tg.palmRejection !== 'off' &&
            ((typeof e.width === 'number' && e.width > TOUCH_PALM_MAX_CONTACT_PX) ||
              (typeof e.height === 'number' && e.height > TOUCH_PALM_MAX_CONTACT_PX))
          ) {
            palmRejected = true;
          }
          paletteTouches.set(e.pointerId, {
            startX: e.clientX,
            startY: e.clientY,
            maxMovePx: 0,
          });
          if (paletteTouches.size > peakFingers) {
            peakFingers = paletteTouches.size;
          }
          // When 2+ fingers tap a palette/navigator and a gesture is assigned, prevent accidental UI clicks
          const hasAssignedPaletteTap =
            (startedInNavigator && tg.navigatorThreeFingerTap !== 'disable') ||
            tg.paletteTwoFingerTap !== 'disable';
          if (paletteTouches.size >= 2 && hasAssignedPaletteTap) {
            lastBlockedDownMs = ts;
            e.preventDefault();
            e.stopPropagation();
            return;
          }
        }
      }

      // 2. Enforce "Limit touch operation" on palette chrome (never blocks dialogs/menus/header)
      if (shouldBlockPalettePointerInput(e.pointerType, e.target, tg)) {
        blockedPointerIds.add(e.pointerId);
        lastBlockedDownMs = nowMs();
        e.preventDefault();
        e.stopPropagation();
      }
    };

    const handlePointerMove = (e: PointerEvent) => {
      if (e.pointerType === 'touch') {
        const contact = paletteTouches.get(e.pointerId);
        if (contact) {
          const dist = Math.hypot(e.clientX - contact.startX, e.clientY - contact.startY);
          if (dist > contact.maxMovePx) contact.maxMovePx = dist;
          if (dist > maxMovePx) maxMovePx = dist;
        }
      }
      if (blockedPointerIds.has(e.pointerId)) {
        e.preventDefault();
        e.stopPropagation();
      }
    };

    const handlePointerUp = (e: PointerEvent) => {
      const wasBlocked = blockedPointerIds.delete(e.pointerId);

      if (e.pointerType === 'touch' && paletteTouches.has(e.pointerId)) {
        paletteTouches.delete(e.pointerId);
        if (paletteTouches.size === 0 && startedInPalette) {
          const durationMs = Math.max(0, nowMs() - clusterStartMs);
          const peak = peakFingers;
          const isNav = startedInNavigator;
          const validTap =
            !palmRejected &&
            durationMs <= TOUCH_TAP_MAX_DURATION_MS &&
            maxMovePx <= TOUCH_TAP_MAX_MOVE_PX;
          resetCluster();

          if (validTap) {
            const tg = useUiStore.getState().appSettings.touchGestures;
            if (tg.enableTouchGestures) {
              const p = paramsRef.current;
              const ctx = {
                onUndo: p.onUndo,
                onRedo: p.onRedo,
                onResetZoom: p.onResetZoom,
                onZoomActualSize: p.onZoomActualSize,
                onResetRotation: p.onResetRotation,
                onResetViewFlip: p.onResetViewFlip,
                onFlipHorizontal: p.onFlipHorizontal,
                onFlipVertical: p.onFlipVertical,
                onClearLayer: p.onClearLayer,
                showToasts: tg.showGestureToasts,
              };
              if (isNav && peak === 3 && tg.navigatorThreeFingerTap !== 'disable') {
                lastBlockedDownMs = nowMs();
                e.preventDefault();
                e.stopPropagation();
                executeTouchGestureAction(tg.navigatorThreeFingerTap, ctx);
                return;
              }
              if (peak === 2 && tg.paletteTwoFingerTap !== 'disable') {
                lastBlockedDownMs = nowMs();
                e.preventDefault();
                e.stopPropagation();
                executeTouchGestureAction(tg.paletteTwoFingerTap, ctx);
                return;
              }
            }
          }
        }
      }

      if (wasBlocked) {
        e.preventDefault();
        e.stopPropagation();
      }
    };

    const handlePointerCancel = (e: PointerEvent) => {
      blockedPointerIds.delete(e.pointerId);
      if (paletteTouches.has(e.pointerId)) {
        paletteTouches.delete(e.pointerId);
        palmRejected = true;
        if (paletteTouches.size === 0) {
          resetCluster();
        }
      }
    };

    const handleBlockedMouseOrClick = (e: Event) => {
      const uiState = useUiStore.getState();
      if (uiState.isSettingsModalOpen) return;
      const tg = uiState.appSettings.touchGestures;

      // Compatibility `mousedown` is always a MouseEvent (no `pointerType`), even when synthesized
      // from a genuine stylus tap. Never suppress pen-originated compatibility mouse/click events.
      const now = nowMs();
      const explicitPtrType =
        'pointerType' in e && typeof (e as PointerEvent).pointerType === 'string'
          ? (e as PointerEvent).pointerType
          : '';
      const isFromPen =
        explicitPtrType === 'pen' ||
        (explicitPtrType === '' &&
          lastDownPointerType === 'pen' &&
          now - lastPenDownMs >= 0 &&
          now - lastPenDownMs <= SYNTHETIC_CLICK_SUPPRESS_WINDOW_MS &&
          lastPenDownMs >= lastBlockedDownMs);
      if (isFromPen) {
        return;
      }

      // Suppress follow-up synthetic mousedown/click after a blocked palette pointerdown or multi-finger tap
      const elapsed = now - lastBlockedDownMs;
      if (elapsed >= 0 && elapsed <= SYNTHETIC_CLICK_SUPPRESS_WINDOW_MS && isPaletteElement(e.target)) {
        e.preventDefault();
        e.stopPropagation();
        return;
      }

      // Direct mouse click guard when `disablePaletteOperationWithFingerOrMouse` is active
      if (tg.disablePaletteOperationWithFingerOrMouse && isPaletteElement(e.target)) {
        const ptrType = explicitPtrType || lastDownPointerType || 'mouse';
        if (ptrType !== 'pen') {
          e.preventDefault();
          e.stopPropagation();
        }
      }
    };

    const handleTouchClearLayer = () => {
      paramsRef.current.onClearLayer?.();
    };

    const handleBlur = () => {
      blockedPointerIds.clear();
      lastDownPointerType = '';
      lastPenDownMs = -Infinity;
      resetCluster();
    };

    window.addEventListener('pointerdown', handlePointerDown, { capture: true, passive: false });
    window.addEventListener('pointermove', handlePointerMove, { capture: true, passive: false });
    window.addEventListener('pointerup', handlePointerUp, { capture: true, passive: false });
    window.addEventListener('pointercancel', handlePointerCancel, true);
    window.addEventListener('mousedown', handleBlockedMouseOrClick, true);
    window.addEventListener('click', handleBlockedMouseOrClick, true);
    window.addEventListener('ink:touch-clear-layer', handleTouchClearLayer);
    window.addEventListener('blur', handleBlur);

    return () => {
      window.removeEventListener('pointerdown', handlePointerDown, true);
      window.removeEventListener('pointermove', handlePointerMove, true);
      window.removeEventListener('pointerup', handlePointerUp, true);
      window.removeEventListener('pointercancel', handlePointerCancel, true);
      window.removeEventListener('mousedown', handleBlockedMouseOrClick, true);
      window.removeEventListener('click', handleBlockedMouseOrClick, true);
      window.removeEventListener('ink:touch-clear-layer', handleTouchClearLayer);
      window.removeEventListener('blur', handleBlur);
    };
  }, []);
}
