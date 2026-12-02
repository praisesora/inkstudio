import React from 'react';
import { ToolType } from '../../../types/editor';
import { NativeTabletSample } from '../../../utils/nativeTabletInput';

export const NATIVE_PEN_POINTER_ID = -1001;

export interface NativeTabletBridgeState {
  nativeStrokeActive: boolean;
  prevToolBeforeEraserFlip: ToolType | null;
  /**
   * Set when stylus tip contact begins outside the drawable canvas viewport (e.g., on a dock tab,
   * floating panel title bar, resize splitter, scrollbar, or while a workspace UI drag lock is held).
   * Blocks phase=2 missed-down recovery from starting an accidental canvas stroke until genuine pen-up.
   */
  contactBlockedUntilPenUp?: boolean;
  /** Timestamp (ms) of the last in-contact sample processed during an active native stroke. */
  lastActiveSampleTimestamp?: number;
}

export interface NativeTabletBridgeCallbacks {
  getTool: () => ToolType;
  selectTool: (tool: ToolType) => void;
  isDisabled: () => boolean;
  isStrokeActive?: () => boolean;
  isPointOverCanvasViewport: (x: number, y: number) => boolean;
  onPointerDown: (e: React.PointerEvent<HTMLElement>) => boolean | void;
  onPointerMove: (
    e: React.PointerEvent<HTMLElement>,
    coalesced: PointerEvent[]
  ) => void;
  onPointerUp: (e: React.PointerEvent<HTMLElement>) => void;
  onHover: (e: React.PointerEvent<HTMLElement>) => void;
}

export function createSyntheticNativePenEvent(
  s: NativeTabletSample,
  modKeys: { shift: boolean; alt: boolean }
): React.PointerEvent<HTMLElement> {
  const evt: Record<string, unknown> = {
    pointerId: NATIVE_PEN_POINTER_ID,
    pointerType: 'pen',
    button: 0,
    buttons: s.buttons & 1 ? 1 : 0,
    clientX: s.clientX,
    clientY: s.clientY,
    pressure: s.pressure,
    tiltX: s.tiltX,
    tiltY: s.tiltY,
    twist: s.twist,
    timeStamp: s.timestamp,
    shiftKey: modKeys.shift,
    altKey: modKeys.alt,
    ctrlKey: false,
    metaKey: false,
    preventDefault() {},
    stopPropagation() {},
  };
  evt.nativeEvent = evt;
  return evt as unknown as React.PointerEvent<HTMLElement>;
}

/**
 * Processes a batch of native WinTab / Windows Ink samples into pointer lifecycle callbacks.
 * Resilient against:
 *  - Spurious child-HWND phase=4 (leave) events while tip contact (buttons & 1) or pressure is still active
 *  - Missed phase=1 (down) events: cleanly recovers and starts a stroke when phase=2 arrives in-contact over canvas
 */
export function processNativeTabletBatch(
  batch: ReadonlyArray<NativeTabletSample>,
  bridge: NativeTabletBridgeState,
  modKeys: { shift: boolean; alt: boolean },
  cb: NativeTabletBridgeCallbacks
): void {
  const curTool = cb.getTool();
  const isBrushOrEraser = curTool === 'brush' || curTool === 'decoration' || curTool === 'eraser';

  const startStrokeFromSample = (s: NativeTabletSample): boolean => {
    if (
      cb.isDisabled() ||
      !isBrushOrEraser ||
      !cb.isPointOverCanvasViewport(s.clientX, s.clientY)
    ) {
      return false;
    }
    const isTailEraser = (s.buttons & 8) !== 0;
    if (isTailEraser && curTool !== 'eraser') {
      bridge.prevToolBeforeEraserFlip = curTool;
      cb.selectTool('eraser');
    }
    bridge.nativeStrokeActive = true;
    bridge.lastActiveSampleTimestamp = s.timestamp;
    const started = cb.onPointerDown(createSyntheticNativePenEvent(s, modKeys));
    // If runPointerDown rejected the stroke (e.g. locked/hidden layer, mask mode without mask,
    // unsupported layer type), do not leave nativeStrokeActive desynced as true.
    if (started === false) {
      bridge.nativeStrokeActive = false;
      bridge.lastActiveSampleTimestamp = undefined;
      if (bridge.prevToolBeforeEraserFlip !== null) {
        const prev = bridge.prevToolBeforeEraserFlip;
        bridge.prevToolBeforeEraserFlip = null;
        cb.selectTool(prev);
      }
      return false;
    }
    return true;
  };

  const endActiveStroke = (s: NativeTabletSample): void => {
    bridge.nativeStrokeActive = false;
    bridge.lastActiveSampleTimestamp = undefined;
    cb.onPointerUp(createSyntheticNativePenEvent(s, modKeys));
    if (bridge.prevToolBeforeEraserFlip !== null) {
      const prev = bridge.prevToolBeforeEraserFlip;
      bridge.prevToolBeforeEraserFlip = null;
      cb.selectTool(prev);
    }
  };

  let i = 0;
  while (i < batch.length) {
    const s = batch[i];

    if (s.phase === 1) {
      // Pen down: if the drawing session was externally aborted (e.g. Ctrl+Z during WinTab
      // pen-up hysteresis), resync bridge.nativeStrokeActive so the next pen-down starts cleanly.
      if (bridge.nativeStrokeActive && cb.isStrokeActive && !cb.isStrokeActive()) {
        bridge.nativeStrokeActive = false;
        bridge.lastActiveSampleTimestamp = undefined;
        if (bridge.prevToolBeforeEraserFlip !== null) {
          const prev = bridge.prevToolBeforeEraserFlip;
          bridge.prevToolBeforeEraserFlip = null;
          cb.selectTool(prev);
        }
      }
      if (!bridge.nativeStrokeActive) {
        bridge.contactBlockedUntilPenUp = false;
        if (!startStrokeFromSample(s)) {
          bridge.contactBlockedUntilPenUp = true;
        }
      } else if (
        cb.isDisabled() ||
        (bridge.lastActiveSampleTimestamp !== undefined &&
          s.timestamp - bridge.lastActiveSampleTimestamp > 60)
      ) {
        // Previous stroke missed its pen-up (or drawing became disabled); close it cleanly and start fresh.
        endActiveStroke(s);
        bridge.contactBlockedUntilPenUp = false;
        if (!startStrokeFromSample(s)) {
          bridge.contactBlockedUntilPenUp = true;
        }
      } else {
        // Immediate duplicate down from parent/child HWND: treat as drag point so we don't abort mid-stroke
        bridge.lastActiveSampleTimestamp = s.timestamp;
        const evt = createSyntheticNativePenEvent(s, modKeys);
        cb.onPointerMove(evt, [evt as unknown as PointerEvent]);
      }
      i++;
    } else if (s.phase === 2) {
      // If a phase=1 was missed or dropped, cleanly recover on in-contact drag over the canvas viewport —
      // UNLESS contact started outside the canvas or while UI chrome was locked (contactBlockedUntilPenUp).
      if (!bridge.nativeStrokeActive && !bridge.contactBlockedUntilPenUp && (s.buttons & 1) !== 0) {
        if (startStrokeFromSample(s)) {
          i++;
        } else {
          bridge.contactBlockedUntilPenUp = true;
        }
      }

      // Batch all contiguous drag samples in this hardware burst
      const coalesced: PointerEvent[] = [];
      let lastDragTs: number | undefined;
      while (i < batch.length && batch[i].phase === 2) {
        lastDragTs = batch[i].timestamp;
        coalesced.push(createSyntheticNativePenEvent(batch[i], modKeys) as unknown as PointerEvent);
        i++;
      }
      if (bridge.nativeStrokeActive && coalesced.length > 0) {
        if (lastDragTs !== undefined) {
          bridge.lastActiveSampleTimestamp = lastDragTs;
        }
        const last = coalesced[coalesced.length - 1] as unknown as React.PointerEvent<HTMLElement>;
        cb.onPointerMove(last, coalesced);
      }
    } else if (s.phase === 3) {
      // Genuine pen up
      bridge.contactBlockedUntilPenUp = false;
      if (bridge.nativeStrokeActive) {
        endActiveStroke(s);
      }
      i++;
    } else if (s.phase === 4) {
      // Leave: ONLY end stroke / unblock if the pen truly lost contact (not a child-HWND hover bounce!)
      const stillInContact = (s.buttons & 1) !== 0 || s.pressure > 0.001;
      if (!stillInContact) {
        bridge.contactBlockedUntilPenUp = false;
        if (bridge.nativeStrokeActive) {
          endActiveStroke(s);
        }
      }
      i++;
    } else {
      // Hover (phase 0): if pen is genuinely out of contact (no tip button, zero pressure),
      // clear any missed pen-up / stuck nativeStrokeActive state immediately.
      if ((s.buttons & 1) === 0 && s.pressure <= 0.001) {
        bridge.contactBlockedUntilPenUp = false;
        if (bridge.nativeStrokeActive) {
          endActiveStroke(s);
        }
      }
      if (
        !bridge.nativeStrokeActive &&
        !cb.isDisabled() &&
        cb.isPointOverCanvasViewport(s.clientX, s.clientY)
      ) {
        cb.onHover(createSyntheticNativePenEvent(s, modKeys));
      }
      i++;
    }
  }
}
