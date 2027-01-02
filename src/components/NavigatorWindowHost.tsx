import React, { useEffect, useRef } from 'react';
import {
  documentStoreActions,
  selectHasOpenDocument,
  useDocumentStore,
  useUiStore,
  useWorkspaceStore,
  workspaceStoreActions,
} from '../stores';
import { recoveryService } from '../services/recoveryService';
import { isFinalizingAppClose } from '../utils/appCloseFlow';
import { performanceManager } from '../utils/performanceManager';
import { t } from '../i18n';
import {
  listenToNavigator,
  listenToNavigatorClosed,
  loadNavigatorWindowBounds,
  NavigatorWindowCommand,
  NavigatorWindowState,
  sendToNavigator,
  setNavigatorWindowOpen,
  useNavigatorWindowStore,
} from '../utils/navigatorWindow';
import { getNavigatorLayersSig, NavigatorPanelProps } from './NavigatorPanel';

type HostProps = Omit<NavigatorPanelProps, 'themePreset'>;

async function invokeHost(command: string, args?: Record<string, unknown>): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke(command, args);
}

/** Main window's side of the Navigator window: opens it, feeds it and does what is clicked there. */
const NavigatorWindowLink: React.FC<HostProps> = (props) => {
  const { navigation, viewportRef, dimensions, layers, showCheckerboard } = props;
  const hasOpenDocument = useDocumentStore(selectHasOpenDocument);
  const activeDocumentId = useDocumentStore((s) => s.activeDocumentId);
  const canvasTexture = useDocumentStore((s) => s.canvasTexture);
  const valueCheckEnabled = useDocumentStore((s) => s.valueCheckEnabled);
  const previewMode = useWorkspaceStore((s) => s.navigatorPreviewMode);
  const splitRatio = useWorkspaceStore((s) => s.navigatorSplitRatio);
  const settings = useUiStore((s) => s.appSettings);

  const propsRef = useRef(props);
  propsRef.current = props;
  const purgesRef = useRef(0);

  const buildState = (): NavigatorWindowState => ({
    docId: hasOpenDocument ? activeDocumentId : null,
    dimensions,
    // A purge of the caches asks for a new picture too
    layersSig: `${purgesRef.current}|${getNavigatorLayersSig(layers)}`,
    showCheckerboard,
    canvasTexture,
    camera: navigation.getCameraState(),
    viewport: {
      width: viewportRef.current?.clientWidth || 800,
      height: viewportRef.current?.clientHeight || 600,
    },
    previewMode,
    splitRatio,
    valueCheckEnabled,
    isStrokeInProgress: recoveryService.isStrokeInProgress(),
    settings: {
      appearance: settings.appearance,
      themePreset: settings.themePreset,
      language: settings.language,
      interfaceScale: settings.interfaceScale,
      iconScale: settings.iconScale,
    },
  });
  const sendStateRef = useRef(() => {});
  sendStateRef.current = () => sendToNavigator('state', buildState());

  useEffect(() => {
    sendStateRef.current();
  }, [
    hasOpenDocument,
    activeDocumentId,
    dimensions,
    layers,
    showCheckerboard,
    canvasTexture,
    previewMode,
    splitRatio,
    valueCheckEnabled,
    settings,
    props.zoom,
    props.rotation,
    props.flipX,
    props.flipY,
  ]);

  useEffect(() => {
    let isDone = false;
    const stops: (() => void)[] = [];
    const keep = (stop: () => void) => (isDone ? stop() : void stops.push(stop));

    const run = (command: NavigatorWindowCommand) => {
      const p = propsRef.current;
      const buttons = {
        zoomIn: p.onZoomIn,
        zoomOut: p.onZoomOut,
        fitToScreen: p.onFitToScreen,
        zoomActualSize: p.onZoomActualSize,
        rotateLeft: p.onRotateLeft,
        rotateRight: p.onRotateRight,
        resetRotation: p.onResetRotation,
        flipHorizontal: p.onToggleFlipHorizontal,
        flipVertical: p.onToggleFlipVertical,
        valueCheck: () => documentStoreActions.toggleValueCheck(),
      };
      switch (command.type) {
        case 'ready':
          return sendStateRef.current();
        case 'button':
          return buttons[command.button]?.();
        case 'pan':
          return p.navigation.setPanLive?.(command.pan, command.commit);
        case 'zoom':
          return p.navigation.setZoomLive?.(command.zoom, command.commit);
        case 'commitCamera':
          return p.navigation.commitCameraState?.();
        case 'previewMode':
          return workspaceStoreActions.setNavigatorPreviewMode(command.mode);
        case 'splitRatio':
          return workspaceStoreActions.setNavigatorSplitRatio(command.ratio, command.persist);
      }
    };

    void (async () => {
      try {
        // Listen first: the page asks for its state as soon as it is there
        keep(await listenToNavigator(run));
        keep(
          await listenToNavigatorClosed(() => {
            // Closed together with the app, it opens again with it
            if (!isDone && !isFinalizingAppClose()) closeNavigatorWindow();
          })
        );
        if (isDone) return;
        await invokeHost('open_navigator_window', {
          title: t('Navigator'),
          dark: document.documentElement.getAttribute('data-color-scheme') !== 'light',
          bounds: loadNavigatorWindowBounds(),
        });
      } catch (err) {
        console.warn('[NavigatorWindowHost] could not open the window:', err);
        if (!isDone) closeNavigatorWindow();
      }
    })();

    return () => {
      isDone = true;
      stops.forEach((stop) => stop());
    };
  }, []);

  // The red frame follows the canvas, at most once per drawn frame
  useEffect(() => {
    let frame = 0;
    const stop = navigation.subscribeCamera(() => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        sendToNavigator('camera', navigation.getCameraState());
      });
    });
    return () => {
      stop();
      cancelAnimationFrame(frame);
    };
  }, [navigation]);

  useEffect(() => {
    const stopStroke = recoveryService.subscribeStrokeInProgress((is) => sendToNavigator('stroke', is));
    const stopPurge = performanceManager.subscribePurge(() => {
      purgesRef.current += 1;
      sendStateRef.current();
    });
    return () => {
      stopStroke();
      stopPurge();
    };
  }, []);

  useEffect(() => {
    const viewport = viewportRef.current;
    if (!viewport || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => sendStateRef.current());
    observer.observe(viewport);
    return () => observer.disconnect();
  }, [viewportRef, hasOpenDocument]);

  return null;
};

export const NavigatorWindowHost: React.FC<HostProps> = (props) => {
  const isOpen = useNavigatorWindowStore((s) => s.isOpen);
  return isOpen ? <NavigatorWindowLink {...props} /> : null;
};

/** Moves the Navigator out of the main window. */
export function openNavigatorWindow(): void {
  workspaceStoreActions.hidePanelKeepingSlot('navigator');
  setNavigatorWindowOpen(true);
}

/** Closes the window and puts the panel back where it was. */
export function closeNavigatorWindow(): void {
  if (!useNavigatorWindowStore.getState().isOpen) return;
  setNavigatorWindowOpen(false);
  void invokeHost('close_navigator_window').catch(() => {});
  workspaceStoreActions.restoreHiddenPanel('navigator');
}
