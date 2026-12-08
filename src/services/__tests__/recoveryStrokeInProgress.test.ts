import { afterEach, describe, expect, it, vi } from 'vitest';
import { recoveryService } from '../recoveryService';

describe('recoveryService.isStrokeInProgress', () => {
  afterEach(() => {
    recoveryService.setDrawingActive(false);
    vi.useRealTimers();
  });

  it('turns off at native pen-up while drawing stays active through the grace window', () => {
    vi.useFakeTimers();
    const transitions: boolean[] = [];
    const unsub = recoveryService.subscribeStrokeInProgress((v) => transitions.push(v));
    try {
      recoveryService.notifyNativeStrokeStart();
      expect(recoveryService.isStrokeInProgress()).toBe(true);
      expect(recoveryService.getIsDrawingActive()).toBe(true);

      recoveryService.notifyNativeStrokeEnd(1500);
      // Pen is up: live previews may refresh now…
      expect(recoveryService.isStrokeInProgress()).toBe(false);
      // …while checkpoints keep waiting out the grace window.
      expect(recoveryService.getIsDrawingActive()).toBe(true);
      expect(transitions[transitions.length - 1]).toBe(false);

      vi.advanceTimersByTime(1600);
      expect(recoveryService.getIsDrawingActive()).toBe(false);
      expect(recoveryService.isStrokeInProgress()).toBe(false);
    } finally {
      unsub();
    }
  });

  it('follows non-native drawing exactly (no grace window)', () => {
    recoveryService.setDrawingActive(true);
    expect(recoveryService.isStrokeInProgress()).toBe(true);
    recoveryService.setDrawingActive(false);
    expect(recoveryService.isStrokeInProgress()).toBe(false);
  });
});
