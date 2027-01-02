import React, { useEffect, useMemo, useRef, useState } from 'react';
import ReactDOM from 'react-dom/client';
import { NavigatorPanel } from './components/NavigatorPanel';
import type {
  CameraSubscriber,
  CameraTransformState,
  CanvasNavigationHandle,
} from './hooks/useCanvasNavigation';
import { ensureLanguageLoaded, resolveLanguage, setLanguagePreference, useI18n } from './i18n';
import { useDocumentStore } from './stores';
import { applyIconScale } from './utils/iconScale';
import { applyInterfaceScale } from './utils/interfaceScale';
import { initNativeEngineBridge } from './utils/nativeEngineBridge';
import {
  listenToMain,
  NavigatorWindowButton,
  NavigatorWindowSettings,
  NavigatorWindowState,
  saveNavigatorWindowBounds,
  loadNavigatorWindowBounds,
  sendToMain,
} from './utils/navigatorWindow';
import { applyAppearanceToDocument } from './utils/themeEngine';
import './index.css';
import './styles/designs.css';

/** Stands in for the canvas navigation of the main window. */
function createRemoteNavigation() {
  const zoomRef = { current: 1 };
  const panRef = { current: { x: 0, y: 0 } };
  const rotationRef = { current: 0 };
  const flipXRef = { current: false };
  const flipYRef = { current: false };
  const subscribers = new Set<CameraSubscriber>();
  const getCameraState = (): CameraTransformState => ({
    zoom: zoomRef.current,
    pan: panRef.current,
    rotation: rotationRef.current,
    flipX: flipXRef.current,
    flipY: flipYRef.current,
  });

  // Moves of the pointer come faster than the main window draws
  let waiting: (() => void) | null = null;
  let frame = 0;
  const flush = () => {
    cancelAnimationFrame(frame);
    frame = 0;
    waiting?.();
    waiting = null;
  };
  const sendSoon = (send: () => void, isNow?: boolean) => {
    waiting = send;
    if (isNow) flush();
    else if (!frame) frame = requestAnimationFrame(flush);
  };

  const navigation: CanvasNavigationHandle = {
    zoomRef,
    panRef,
    rotationRef,
    flipXRef,
    flipYRef,
    getCameraState,
    subscribeCamera: (listener) => {
      subscribers.add(listener);
      return () => void subscribers.delete(listener);
    },
    setPanLive: (pan, commit = false) =>
      sendSoon(() => sendToMain({ type: 'pan', pan, commit }), commit),
    setZoomLive: (zoom, commit = false) =>
      sendSoon(() => sendToMain({ type: 'zoom', zoom, commit }), commit),
    commitCameraState: () => {
      flush();
      sendToMain({ type: 'commitCamera' });
    },
  };
  const receive = (camera: CameraTransformState) => {
    zoomRef.current = camera.zoom;
    panRef.current = camera.pan;
    rotationRef.current = camera.rotation;
    flipXRef.current = Boolean(camera.flipX);
    flipYRef.current = Boolean(camera.flipY);
    subscribers.forEach((listener) => listener(camera, { source: 'user' }));
  };
  return { navigation, receive };
}

const { navigation, receive: receiveCamera } = createRemoteNavigation();

const strokeListeners = new Set<(is: boolean) => void>();
let isStrokeRunning = false;
const strokes = {
  isStrokeInProgress: () => isStrokeRunning,
  subscribeStrokeInProgress: (listener: (is: boolean) => void) => {
    strokeListeners.add(listener);
    return () => void strokeListeners.delete(listener);
  },
};
function receiveStroke(is: boolean): void {
  if (is === isStrokeRunning) return;
  isStrokeRunning = is;
  strokeListeners.forEach((listener) => listener(is));
}

let appliedSettings = '';
async function applySettings(settings: NavigatorWindowSettings): Promise<void> {
  const key = JSON.stringify(settings);
  if (key === appliedSettings) return;
  appliedSettings = key;
  applyAppearanceToDocument(settings.appearance, {
    themePreset: settings.themePreset,
    legacyAccent: settings.appearance.accent,
  });
  applyIconScale(settings.iconScale);
  void applyInterfaceScale(settings.interfaceScale);
  await ensureLanguageLoaded(resolveLanguage(settings.language)).catch(() => {});
  setLanguagePreference(settings.language);
}

const press = (button: NavigatorWindowButton) => () => sendToMain({ type: 'button', button });
const BUTTONS = {
  onZoomIn: press('zoomIn'),
  onZoomOut: press('zoomOut'),
  onFitToScreen: press('fitToScreen'),
  onZoomActualSize: press('zoomActualSize'),
  onRotateLeft: press('rotateLeft'),
  onRotateRight: press('rotateRight'),
  onResetRotation: press('resetRotation'),
  onToggleFlipHorizontal: press('flipHorizontal'),
  onToggleFlipVertical: press('flipVertical'),
  onToggleValueCheck: press('valueCheck'),
};

/** Remembers where the window is. A maximized one keeps the place it had before. */
function useSavedBounds(): void {
  useEffect(() => {
    let isDone = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stops: (() => void)[] = [];
    void (async () => {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      const win = getCurrentWindow();
      const save = async () => {
        if (await win.isMinimized()) return;
        const [at, size, maximized] = await Promise.all([
          win.outerPosition(),
          win.innerSize(),
          win.isMaximized(),
        ]);
        const before = maximized ? loadNavigatorWindowBounds() : null;
        saveNavigatorWindowBounds({
          // The monitor it is maximized on may be another one
          x: at.x,
          y: at.y,
          width: before?.width ?? size.width,
          height: before?.height ?? size.height,
          maximized,
        });
      };
      const saveSoon = () => {
        clearTimeout(timer);
        timer = setTimeout(() => void save().catch(() => {}), 300);
      };
      const added = [await win.onMoved(saveSoon), await win.onResized(saveSoon)];
      if (isDone) added.forEach((stop) => stop());
      else stops.push(...added);
    })().catch((err) => console.warn('[navigatorWindow] bounds are not saved:', err));
    return () => {
      isDone = true;
      clearTimeout(timer);
      stops.forEach((stop) => stop());
    };
  }, []);
}

const NavigatorWindow: React.FC = () => {
  const { t } = useI18n();
  const [state, setState] = useState<NavigatorWindowState | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  useSavedBounds();

  useEffect(() => {
    let isDone = false;
    const stops: (() => void)[] = [];
    void (async () => {
      const added = [
        await listenToMain('state', (next) => {
          void applySettings(next.settings);
          receiveStroke(next.isStrokeInProgress);
          useDocumentStore.setState({
            activeDocumentId: next.docId,
            canvasTexture: next.canvasTexture,
          });
          setState(next);
          receiveCamera(next.camera);
        }),
        await listenToMain('camera', receiveCamera),
        await listenToMain('stroke', receiveStroke),
      ];
      if (isDone) return added.forEach((stop) => stop());
      stops.push(...added);
      await initNativeEngineBridge();
      sendToMain({ type: 'ready' });
    })();
    return () => {
      isDone = true;
      stops.forEach((stop) => stop());
    };
  }, []);

  const title = t('Navigator');
  useEffect(() => {
    document.title = title;
  }, [title]);

  const handlers = useMemo(
    () => ({
      onChangePreviewMode: (mode: NavigatorWindowState['previewMode']) =>
        sendToMain({ type: 'previewMode', mode }),
      onChangeSplitRatio: (ratio: number, persist = true) =>
        sendToMain({ type: 'splitRatio', ratio, persist }),
    }),
    []
  );

  return (
    <div className="w-screen h-screen overflow-hidden bg-ui-panel text-ui-primary">
      {/* As large as the canvas area of the main window: the panel measures it for the red frame */}
      <div className="fixed w-0 h-0 overflow-hidden invisible" aria-hidden="true">
        <div
          ref={viewportRef}
          style={{ width: state?.viewport.width ?? 800, height: state?.viewport.height ?? 600 }}
        />
      </div>
      {state?.docId ? (
        <NavigatorPanel
          viewportRef={viewportRef}
          navigation={navigation}
          dimensions={state.dimensions}
          layers={[]}
          layersSig={state.layersSig}
          strokes={strokes}
          isPreviewSharp
          showCheckerboard={state.showCheckerboard}
          zoom={state.camera.zoom}
          rotation={state.camera.rotation}
          flipX={Boolean(state.camera.flipX)}
          flipY={Boolean(state.camera.flipY)}
          previewMode={state.previewMode}
          splitRatio={state.splitRatio}
          valueCheckEnabled={state.valueCheckEnabled}
          themePreset={state.settings.themePreset}
          {...BUTTONS}
          {...handlers}
        />
      ) : (
        <div className="h-full flex items-center justify-center text-xs text-ui-muted">
          {state ? t('No canvas open') : null}
        </div>
      )}
    </div>
  );
};

// Shortcuts belong to the main window, so it gets the keyboard back after every click
window.addEventListener('pointerup', () => {
  setTimeout(() => {
    void import('@tauri-apps/api/core')
      .then(({ invoke }) => invoke('focus_main_from_navigator'))
      .catch(() => {});
  }, 0);
});
window.addEventListener('contextmenu', (e) => e.preventDefault());

const rootElement = document.getElementById('root');
if (rootElement) ReactDOM.createRoot(rootElement).render(<NavigatorWindow />);
