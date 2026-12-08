import { describe, it, expect, afterEach, vi } from 'vitest';
import { ICollabTransport } from '../../services/collabTransport';
import { multiplayerService } from '../../services/multiplayerService';
import type { CollabPeer, CursorMoveMessage, MultiplayerMessage } from '../../types/multiplayer';
import { createPeerCursorStore } from '../peerCursorStore';
import {
  formatPeerCursorCounterTransform,
  samplePeerCursorPath,
} from '../../components/canvasArea/RemotePeerCursorsOverlay';

function attachLoopback(): { received: MultiplayerMessage[]; dispose: () => void } {
  const binaryListeners = new Set<(data: ArrayBuffer) => void>();
  const transport: ICollabTransport = {
    kind: 'webrtc-guest',
    isOpen: () => true,
    getBufferedAmount: () => 0,
    sendText: () => {},
    sendBinary: (data: ArrayBuffer | Uint8Array) => {
      const bytes = data instanceof Uint8Array ? data.slice() : new Uint8Array(data).slice();
      binaryListeners.forEach((h) => h(bytes.buffer));
    },
    close: () => {},
    onTextMessage: () => () => {},
    onBinaryMessage: (h) => {
      binaryListeners.add(h);
      return () => binaryListeners.delete(h);
    },
    onClose: () => () => {},
    onError: () => () => {},
  };
  const received: MultiplayerMessage[] = [];
  const unsub = multiplayerService.onMessage((msg) => received.push(msg));
  const peer: CollabPeer = { id: 'cursor-peer', name: 'Artist', color: '#3b82f6', role: 'editor' };
  multiplayerService.attachTransport(transport, peer, { sendJoinRequest: false });
  return { received, dispose: unsub };
}

const cursorMsgs = (received: MultiplayerMessage[]) =>
  received.filter((m): m is CursorMoveMessage => m.type === 'CURSOR_MOVE');

describe('remote cursor playback', () => {
  it('interpolates between bracketing samples and holds at the newest one', () => {
    const samples = [
      { t: 0, x: 0, y: 0 },
      { t: 20, x: 20, y: 40 },
      { t: 40, x: 60, y: 40 },
    ];
    expect(samplePeerCursorPath(samples, 10)).toMatchObject({ x: 10, y: 20, caughtUp: false });
    expect(samplePeerCursorPath(samples, 30)).toMatchObject({ x: 40, y: 40, caughtUp: false });
    // Never extrapolates past the newest sample (no overshoot "flying" cursor)
    expect(samplePeerCursorPath(samples, 500)).toEqual({ x: 60, y: 40, caughtUp: true });
    expect(samplePeerCursorPath(samples, -5)).toMatchObject({ x: 0, y: 0 });
  });

  it('counter-transform cancels artboard zoom, rotation and flip', () => {
    expect(formatPeerCursorCounterTransform(2, 30, false, false)).toBe('scale(0.5, 0.5) rotate(-30deg)');
    expect(formatPeerCursorCounterTransform(0.5, 0, true, false)).toBe('scale(-2, 2) rotate(0deg)');
    expect(formatPeerCursorCounterTransform(0, 0, false, false)).toBe('scale(1, 1) rotate(0deg)');
  });
});

describe('peerCursorStore hidden state', () => {
  it('hides on request and reappears on the next positional sample', () => {
    const store = createPeerCursorStore();
    const listener = vi.fn();
    store.subscribe(listener);

    store.update('p1', { x: 5, y: 6, isDrawing: true });
    expect(store.get('p1')).toMatchObject({ x: 5, y: 6, hidden: false, isDrawing: true });
    const seq = store.get('p1')!.sampleSeq;

    store.hide('p1');
    expect(store.get('p1')).toMatchObject({ hidden: true, isDrawing: false });

    // Drawing-flag-only patch does not count as a new positional sample
    store.update('p1', { isDrawing: false });
    expect(store.get('p1')!.sampleSeq).toBe(seq);
    expect(store.get('p1')!.hidden).toBe(true);

    store.update('p1', { x: 7, y: 8 });
    expect(store.get('p1')).toMatchObject({ x: 7, y: 8, hidden: false });
    expect(store.get('p1')!.sampleSeq).toBe(seq + 1);
    expect(listener).toHaveBeenCalled();
  });
});

describe('CURSOR_MOVE wire protocol', () => {
  afterEach(() => {
    multiplayerService.disconnect();
    vi.useRealTimers();
  });

  it('round-trips the hidden flag and suppresses redundant packets', () => {
    const { received, dispose } = attachLoopback();

    multiplayerService.sendCursor(100, 200, true, 'brush', true);
    multiplayerService.sendCursor(100, 200, true, 'brush', true); // identical -> skipped
    multiplayerService.sendCursorHide({ force: true });

    const msgs = cursorMsgs(received);
    expect(msgs).toHaveLength(2);
    expect(msgs[0]).toMatchObject({ x: 100, y: 200, isDrawing: true });
    expect(msgs[0].hidden).toBeUndefined();
    expect(msgs[1]).toMatchObject({ hidden: true, isDrawing: false });
    dispose();
  });

  it('prefers the native engine pointer stream over DOM samples', () => {
    const { received, dispose } = attachLoopback();

    multiplayerService.sendCursor(10, 10, false, 'brush', true, 'native');
    // DOM sample right after a native one is ignored (prevents two-source jitter)
    multiplayerService.sendCursor(999, 999, false, 'brush', true, 'dom');
    // A DOM pointerleave must not hide the cursor while the native stream is authoritative
    multiplayerService.sendCursorHide();
    multiplayerService.sendCursorHide({ source: 'native' });

    const msgs = cursorMsgs(received);
    expect(msgs.map((m) => [m.x, m.y, Boolean(m.hidden)])).toEqual([
      [10, 10, false],
      [10, 10, true],
    ]);
    dispose();
  });

  it('paces bursts to ~60 Hz and always delivers the latest position', () => {
    vi.useFakeTimers();
    const { received, dispose } = attachLoopback();

    multiplayerService.sendCursor(1, 1, false, 'brush', false, 'native');
    multiplayerService.sendCursor(2, 2, false, 'brush', false, 'native');
    multiplayerService.sendCursor(3, 3, false, 'brush', false, 'native');
    expect(cursorMsgs(received)).toHaveLength(1);

    vi.advanceTimersByTime(20);
    const msgs = cursorMsgs(received);
    expect(msgs).toHaveLength(2);
    expect(msgs[1]).toMatchObject({ x: 3, y: 3 });
    dispose();
  });
});
