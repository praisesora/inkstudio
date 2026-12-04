let splashReadyNotified = false;
let tauriInvokePromise: Promise<typeof import('@tauri-apps/api/core').invoke> | null = null;

function isTauriRuntime(): boolean {
  if (typeof window === 'undefined') return false;
  const w = window as unknown as Record<string, unknown>;
  return Boolean(w.__TAURI_INTERNALS__ || w.__TAURI__);
}

function getInvoke() {
  if (!tauriInvokePromise) {
    tauriInvokePromise = import('@tauri-apps/api/core')
      .then((m) => m.invoke)
      .catch((err) => {
        tauriInvokePromise = null;
        throw err;
      });
  }
  return tauriInvokePromise;
}

export async function reportSplashProgress(progress: number, label: string): Promise<void> {
  if (!isTauriRuntime() || splashReadyNotified) return;
  try {
    const invoke = await getInvoke();
    await invoke('splash_report_progress', {
      progress: Math.max(0, Math.min(100, Math.round(progress))),
      label,
    });
  } catch {
    // Ignore outside Tauri runtime or after splash has already closed
  }
}

export async function notifySplashAppReady(immediate = false): Promise<void> {
  if (!isTauriRuntime()) return;
  if (splashReadyNotified && !immediate) return;
  splashReadyNotified = true;
  try {
    const invoke = await getInvoke();
    if (immediate) {
      await invoke('splash_app_ready', { immediate: true });
    } else {
      await invoke('splash_app_ready');
    }
  } catch {
    // Ignore outside Tauri runtime or if splash handoff already completed
  }
}
