/**
 * Linux (WebKitGTK) only window integration; renders nothing on Windows, macOS and the web.
 * - Eight invisible resize zones along the edges and corners of the frameless window
 *   (`decorations: false`), shown while the window is neither maximized nor fullscreen.
 * - The bridge for presses the native input path took over (see `nativeCanvasPointerDown`).
 *
 * Double-click on the header's drag region already toggles maximize through Tauri's own drag
 * script (`internal_toggle_maximize`, part of `core:window:default`).
 */
import React, { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { isWebKitGtkRuntime } from '../utils/interfaceScale';
import { installNativeCanvasPointerDownBridge } from '../utils/nativeCanvasPointerDown';

export type ResizeDirection =
  | 'North'
  | 'South'
  | 'East'
  | 'West'
  | 'NorthEast'
  | 'NorthWest'
  | 'SouthEast'
  | 'SouthWest';

const EDGE_PX = 5;
const CORNER_PX = 10;

export const RESIZE_ZONES: ReadonlyArray<{ direction: ResizeDirection; cursor: string; style: React.CSSProperties }> = [
  { direction: 'North', cursor: 'n-resize', style: { top: 0, left: CORNER_PX, right: CORNER_PX, height: EDGE_PX } },
  { direction: 'South', cursor: 's-resize', style: { bottom: 0, left: CORNER_PX, right: CORNER_PX, height: EDGE_PX } },
  { direction: 'West', cursor: 'w-resize', style: { left: 0, top: CORNER_PX, bottom: CORNER_PX, width: EDGE_PX } },
  { direction: 'East', cursor: 'e-resize', style: { right: 0, top: CORNER_PX, bottom: CORNER_PX, width: EDGE_PX } },
  { direction: 'NorthWest', cursor: 'nw-resize', style: { top: 0, left: 0, width: CORNER_PX, height: CORNER_PX } },
  { direction: 'NorthEast', cursor: 'ne-resize', style: { top: 0, right: 0, width: CORNER_PX, height: CORNER_PX } },
  { direction: 'SouthWest', cursor: 'sw-resize', style: { bottom: 0, left: 0, width: CORNER_PX, height: CORNER_PX } },
  { direction: 'SouthEast', cursor: 'se-resize', style: { bottom: 0, right: 0, width: CORNER_PX, height: CORNER_PX } },
];

async function startResize(direction: ResizeDirection): Promise<void> {
  try {
    const { getCurrentWindow } = await import('@tauri-apps/api/window');
    await getCurrentWindow().startResizeDragging(direction);
  } catch (err) {
    console.warn('startResizeDragging failed:', err);
  }
}

export const WindowResizeEdges: React.FC<{ enabled: boolean }> = ({ enabled }) => {
  // The main window starts maximized: stay hidden until the real state is known.
  const [state, setState] = useState({ maximized: true, fullscreen: false });

  useEffect(() => {
    if (!enabled) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void (async () => {
      try {
        const { getCurrentWindow } = await import('@tauri-apps/api/window');
        const win = getCurrentWindow();
        const sync = async () => {
          const [maximized, fullscreen] = await Promise.all([
            win.isMaximized().catch(() => true),
            win.isFullscreen().catch(() => false),
          ]);
          if (!disposed) setState({ maximized, fullscreen });
        };
        await sync();
        const off = await win.onResized(() => void sync());
        if (disposed) off();
        else unlisten = off;
      } catch (err) {
        console.warn('Window resize edges unavailable:', err);
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [enabled]);

  if (!enabled || state.maximized || state.fullscreen || typeof document === 'undefined') return null;
  return createPortal(
    <div data-window-resize-edges="true" aria-hidden="true">
      {RESIZE_ZONES.map(({ direction, cursor, style }) => (
        <div
          key={direction}
          data-resize-direction={direction}
          // The native input path must never take presses here, even over the canvas.
          data-native-occluder="true"
          data-tauri-drag-region="false"
          style={{ position: 'fixed', zIndex: 2147483647, cursor, ...style }}
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            e.preventDefault();
            e.stopPropagation();
            void startResize(direction);
          }}
        />
      ))}
    </div>,
    document.body
  );
};

export const LinuxWindowIntegration: React.FC = () => {
  const [enabled] = useState(() => isWebKitGtkRuntime());

  useEffect(() => {
    if (!enabled) return;
    return installNativeCanvasPointerDownBridge();
  }, [enabled]);

  return <WindowResizeEdges enabled={enabled} />;
};
