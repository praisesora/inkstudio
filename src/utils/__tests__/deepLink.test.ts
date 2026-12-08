import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  DEEP_LINK_EVENT,
  listenForDeepLinks,
  takePendingDeepLinks,
} from '../deepLink';
import { parseCollabTarget } from '../../services/multiplayerService';

const mockInvoke = vi.fn();
const mockListen = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

describe('deepLink Tauri bridge', () => {
  const g = globalThis as unknown as { window?: Record<string, unknown> };
  const originalWindow = g.window;

  beforeEach(() => {
    mockInvoke.mockReset();
    mockListen.mockReset();
  });

  afterEach(() => {
    g.window = originalWindow;
  });

  it('returns empty array and no-op unlisten outside Tauri desktop environment', async () => {
    g.window = {};
    expect(await takePendingDeepLinks()).toEqual([]);
    const unlisten = await listenForDeepLinks(() => {});
    expect(typeof unlisten).toBe('function');
    expect(mockInvoke).not.toHaveBeenCalled();
    expect(mockListen).not.toHaveBeenCalled();
  });

  it('drains cold-launch pending deep links and forwards warm single-instance deep-link events', async () => {
    g.window = { __TAURI_INTERNALS__: {} };

    const tunnelDeepLink =
      'inkstudio://join?host=calm-brush.trycloudflare.com&port=443&room=My%20Studio&token=tok123&protocol=https';
    mockInvoke.mockResolvedValueOnce([tunnelDeepLink, '', '   ']);

    const pending = await takePendingDeepLinks();
    expect(mockInvoke).toHaveBeenCalledWith('take_pending_deep_links');
    expect(pending).toEqual([tunnelDeepLink]);

    const parsed = parseCollabTarget(pending[0]);
    expect(parsed).toMatchObject({
      kind: 'ws',
      host: 'calm-brush.trycloudflare.com',
      port: 443,
      roomName: 'My Studio',
      token: 'tok123',
      isSecure: true,
    });

    let capturedHandler: ((event: { payload: string[] }) => void) | null = null;
    const mockUnlisten = vi.fn();
    mockListen.mockImplementationOnce(
      async (eventName: string, cb: (event: { payload: string[] }) => void) => {
        expect(eventName).toBe(DEEP_LINK_EVENT);
        capturedHandler = cb;
        return mockUnlisten;
      }
    );

    const received: string[][] = [];
    const unlisten = await listenForDeepLinks((urls) => {
      received.push(urls);
    });

    expect(capturedHandler).not.toBeNull();
    capturedHandler!({ payload: ['inkstudio://p2p?code=INK-7429&secret=K8P2M9'] });
    capturedHandler!({ payload: [] });
    capturedHandler!({ payload: [tunnelDeepLink, '  '] });

    expect(received).toEqual([
      ['inkstudio://p2p?code=INK-7429&secret=K8P2M9'],
      [tunnelDeepLink],
    ]);
    unlisten();
    expect(mockUnlisten).toHaveBeenCalledTimes(1);
  });
});
