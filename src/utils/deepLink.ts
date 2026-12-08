import { isTauriDesktop } from './osFileOpen';

export const DEEP_LINK_EVENT = 'inkstudio://deep-link';

/**
 * Atomically marks the frontend ready for deep links in the Tauri backend and drains
 * any `inkstudio://` URLs queued during cold startup.
 */
export async function takePendingDeepLinks(): Promise<string[]> {
  if (!isTauriDesktop()) return [];
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    const urls = await invoke<string[]>('take_pending_deep_links');
    return Array.isArray(urls)
      ? urls.filter((u): u is string => typeof u === 'string' && u.trim().length > 0)
      : [];
  } catch (err) {
    console.warn('[deepLink] Failed to query pending deep links:', err);
    return [];
  }
}

/**
 * Subscribes to warm `inkstudio://` deep-link events forwarded by the Tauri single-instance
 * plugin (and macOS `RunEvent::Opened`) so clicking an invite link while Ink Studio is already
 * running connects directly inside the existing window.
 */
export async function listenForDeepLinks(
  onUrls: (urls: string[]) => void
): Promise<() => void> {
  if (!isTauriDesktop()) return () => {};
  try {
    const { listen } = await import('@tauri-apps/api/event');
    return await listen<string[]>(DEEP_LINK_EVENT, (event) => {
      const payload = event.payload;
      if (!Array.isArray(payload) || payload.length === 0) return;
      const valid = payload.filter(
        (u): u is string => typeof u === 'string' && u.trim().length > 0
      );
      if (valid.length > 0) {
        onUrls(valid);
      }
    });
  } catch (err) {
    console.warn('[deepLink] Failed to attach deep-link listener:', err);
    return () => {};
  }
}
