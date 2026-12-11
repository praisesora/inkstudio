import React, { useState, useEffect, useCallback } from 'react';
import { isTauriEnvironment } from '../hooks/useMultiplayer';
import { ThemePreset } from '../types/settings';
import { requestAppClose } from '../utils/appCloseFlow';
import { useI18n } from '../i18n';

interface WindowControlsProps {
  themePreset?: ThemePreset;
}

export const WindowControls: React.FC<WindowControlsProps> = () => {
  const { t, tc } = useI18n();
  const [isTauri, setIsTauri] = useState(false);
  const [isMaximized, setIsMaximized] = useState(false);
  const [isFullscreen, setIsFullscreen] = useState(false);

  useEffect(() => {
    const tauri = isTauriEnvironment();
    setIsTauri(tauri);
    if (!tauri) return;

    let unlistenResize: (() => void) | undefined;
    let disposed = false;
    let activeWin: Awaited<ReturnType<typeof import('@tauri-apps/api/window')['getCurrentWindow']>> | null = null;

    const syncWindowState = async (appWindow: Awaited<ReturnType<typeof import('@tauri-apps/api/window')['getCurrentWindow']>>) => {
      const [max, full] = await Promise.all([
        appWindow.isMaximized().catch(() => false),
        appWindow.isFullscreen().catch(() => false),
      ]);
      if (!disposed) {
        setIsMaximized(max);
        setIsFullscreen(full);
      }
    };

    const handleFocusSync = () => {
      if (activeWin) void syncWindowState(activeWin);
    };
    window.addEventListener('focus', handleFocusSync);

    const setupWindow = async () => {
      try {
        const { getCurrentWindow } = await import('@tauri-apps/api/window');
        const appWindow = getCurrentWindow();
        activeWin = appWindow;
        await syncWindowState(appWindow);

        const off = await appWindow.onResized(async () => {
          try {
            await syncWindowState(appWindow);
          } catch {
            // ignore
          }
        });
        if (disposed) off();
        else unlistenResize = off;
      } catch (err) {
        console.warn('Failed to initialize Tauri window controls:', err);
      }
    };

    setupWindow();
    return () => {
      disposed = true;
      window.removeEventListener('focus', handleFocusSync);
      if (unlistenResize) unlistenResize();
    };
  }, []);

  useEffect(() => {
    const handleKeyDown = async (e: KeyboardEvent) => {
      if (e.key !== 'F11') return;
      e.preventDefault();
      try {
        if (isTauri) {
          const { getCurrentWindow } = await import('@tauri-apps/api/window');
          const appWindow = getCurrentWindow();
          const current = await appWindow.isFullscreen();
          await appWindow.setFullscreen(!current);
          setIsFullscreen(!current);
        } else if (!document.fullscreenElement) {
          await document.documentElement.requestFullscreen().catch(() => {});
          setIsFullscreen(true);
        } else {
          await document.exitFullscreen().catch(() => {});
          setIsFullscreen(false);
        }
      } catch (err) {
        console.error('Failed to toggle fullscreen:', err);
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [isTauri]);

  const handleMinimize = useCallback(
    async (e: React.MouseEvent) => {
      e.stopPropagation();
      try {
        if (isTauri) {
          const { getCurrentWindow } = await import('@tauri-apps/api/window');
          await getCurrentWindow().minimize();
        }
      } catch (err) {
        console.error('Failed to minimize window:', err);
      }
    },
    [isTauri]
  );

  const handleToggleMaximize = useCallback(
    async (e: React.MouseEvent) => {
      e.stopPropagation();
      try {
        if (isTauri) {
          const { getCurrentWindow } = await import('@tauri-apps/api/window');
          const appWindow = getCurrentWindow();
          if (await appWindow.isFullscreen()) {
            await appWindow.setFullscreen(false);
            setIsFullscreen(false);
            const max = await appWindow.isMaximized();
            setIsMaximized(max);
          } else {
            await appWindow.toggleMaximize();
            const max = await appWindow.isMaximized();
            setIsMaximized(max);
            // Wayland compositors (e.g. KWin) apply maximize/unmaximize asynchronously;
            // re-sync after configure settles so the button state stays accurate.
            window.setTimeout(() => {
              void appWindow
                .isMaximized()
                .then((settled) => setIsMaximized(settled))
                .catch(() => {});
            }, 150);
          }
        } else if (!document.fullscreenElement) {
          await document.documentElement.requestFullscreen().catch(() => {});
          setIsMaximized(true);
          setIsFullscreen(true);
        } else {
          await document.exitFullscreen().catch(() => {});
          setIsMaximized(false);
          setIsFullscreen(false);
        }
      } catch (err) {
        console.error('Failed to toggle maximize:', err);
      }
    },
    [isTauri]
  );

  const handleClose = useCallback((e: React.MouseEvent) => {
    e.stopPropagation();
    requestAppClose();
  }, []);

  const stopPressPropagation = useCallback((e: React.SyntheticEvent) => {
    e.stopPropagation();
  }, []);

  return (
    <div
      data-window-controls="true"
      className="flex items-center gap-0.5 ml-1 shrink-0 select-none"
      data-tauri-drag-region="false"
      style={{ WebkitAppRegion: 'no-drag' } as React.CSSProperties}
    >
      <button
        type="button"
        onMouseDown={stopPressPropagation}
        onPointerDown={stopPressPropagation}
        onClick={handleMinimize}
        tabIndex={-1}
        title={t('Minimize')}
        className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
      >
        <span className="w-2.5 h-[1.5px] bg-current rounded-full" />
      </button>

      <button
        type="button"
        onMouseDown={stopPressPropagation}
        onPointerDown={stopPressPropagation}
        onClick={handleToggleMaximize}
        tabIndex={-1}
        title={isFullscreen ? t('Exit Fullscreen') : isMaximized ? tc('window', 'Restore') : t('Maximize')}
        className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
      >
        <span className="w-2.5 h-2.5 border-[1.25px] border-current rounded-[1px]" />
      </button>

      <button
        type="button"
        onMouseDown={stopPressPropagation}
        onPointerDown={stopPressPropagation}
        onClick={handleClose}
        tabIndex={-1}
        title={tc('action', 'Close')}
        className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:text-white hover:bg-ui-danger transition-colors cursor-pointer"
      >
        <svg width="9" height="9" viewBox="0 0 9 9" fill="none" stroke="currentColor" strokeWidth="1.3">
          <path d="M1.5 1.5L7.5 7.5M7.5 1.5L1.5 7.5" strokeLinecap="round" />
        </svg>
      </button>
    </div>
  );
};
