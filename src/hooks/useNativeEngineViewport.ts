import React, { useCallback, useEffect, useRef, useState } from 'react';
import { BrushSettings, CanvasDimensions, LayerItem, ToolType } from '../types/editor';
import { isBackgroundLayerId } from './drawing/types';
import { CanvasNavigationHandle } from './useCanvasNavigation';
import {
  selectIsAnyModalOpen,
  useDocumentStore,
  useToolStore,
  useUiStore,
  useWorkspaceStore,
} from '../stores';
import { DEFAULT_INTERFACE_SCALE } from '../utils/interfaceScale';
import {
  canNativeEngineHandleBrush,
  classifyNativeTool,
  clearNativeCanvas,
  getNativeDiagnostics,
  initNativeEngineBridge,
  isNativeCanvasActive,
  isNativeStrokeTool,
  NativeEngineDiagnostics,
  NativeUiRect,
  NativeWheelNavMode,
  parseCssColorToRgba,
  setNativeAppearance,
  setNativeCamera,
  setNativeCursor,
  setNativeDocument,
  setNativeMaskMode,
  setNativeOccludedRects,
  setNativePolicy,
  setNativePressureCurve,
  setNativeRulers,
  setNativeViewport,
  subscribeNativeCamera,
  subscribeNativeCanvasActive,
  subscribeNativeDiagnostics,
  subscribeNativePointerStat,
  syncNativeFullBrushConfig,
} from '../utils/nativeEngineBridge';

export interface UseNativeEngineViewportParams {
  viewportRef: React.RefObject<HTMLDivElement | null>;
  navigation?: CanvasNavigationHandle;
  dimensions: CanvasDimensions;
  showCheckerboard: boolean;
  hasOpenDocument: boolean;
  tool: ToolType;
  brushSettings: BrushSettings;
  primaryColor: string;
  activeLayer?: LayerItem | null;
  isMaskMode?: boolean;
  isSquare: boolean;
  thicknessRatio: number;
  thicknessVertical: boolean;
  tipAngleDeg: number;
  isResizingBrush: boolean;
  isSpaceDown: boolean;
  isPanning: boolean;
  isRotating: boolean;
  isZoomDragging: boolean;
  isRotateModifier: boolean;
  pan: { x: number; y: number };
  zoom: number;
  rotation: number;
  flipX: boolean;
  flipY: boolean;
}

const OCCLUDER_SELECTOR = [
  '[data-native-occluder="true"]',
  '[role="dialog"]',
  '[aria-modal="true"]',
  '[role="menu"]',
  '[data-chrome-floating="true"]',
  '[data-testid="floating-brush-pill"]',
  '[data-testid="quick-brush-panel"]',
  '[data-testid="collab-room-overlay"]',
  '[data-testid="collab-follow-banner"]',
  '[data-testid^="focus-hud"]',
  '[data-testid*="popover"]',
  '[data-testid*="modal"]',
].join(',');

function isEditableElement(el: Element | null): boolean {
  if (!el) return false;
  const tag = el.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true;
  return Boolean((el as HTMLElement).isContentEditable);
}

export function useNativeEngineViewport({
  viewportRef,
  navigation,
  dimensions,
  showCheckerboard,
  hasOpenDocument,
  tool,
  brushSettings,
  primaryColor,
  activeLayer,
  isMaskMode = false,
  isSquare,
  thicknessRatio,
  thicknessVertical,
  tipAngleDeg,
  isResizingBrush,
  isSpaceDown,
  isPanning,
  isRotating,
  isZoomDragging,
  isRotateModifier,
  pan,
  zoom,
  rotation,
  flipX,
  flipY,
}: UseNativeEngineViewportParams) {
  const [nativeActive, setNativeActive] = useState<boolean>(() => isNativeCanvasActive());
  const [diagnostics, setDiagnostics] = useState<NativeEngineDiagnostics | null>(null);
  const [textInputFocused, setTextInputFocused] = useState<boolean>(false);
  const [workspaceInteracting, setWorkspaceInteracting] = useState<boolean>(false);

  const interfaceScale = useUiStore(
    (s) => s.appSettings.interfaceScale ?? DEFAULT_INTERFACE_SCALE
  );
  const themePreset = useUiStore((s) => s.appSettings.themePreset);
  const appearance = useUiStore((s) => s.appSettings.appearance);
  const wheelModeRaw = useUiStore((s) => s.appSettings.modifierKeys?.mouseWheel ?? 'zoom');
  const globalPressureCurve = useUiStore((s) => s.appSettings.pressureCurve);
  const isWebtoonMode = useUiStore((s) => s.isWebtoonMode);
  const isModalOpen = useUiStore(
    (s) => selectIsAnyModalOpen(s) || s.isAppearanceStudioOpen || s.is3DLayerOpen
  );
  const secondaryColor = useToolStore((s) => s.secondaryColor);
  const straightRuler = useDocumentStore((s) => s.straightRuler);
  const perspectiveRuler = useDocumentStore((s) => s.perspectiveRuler);
  const openPopover = useWorkspaceStore((s) => s.openPopover);
  const floatingPanelsCount = useWorkspaceStore((s) => s.layout.floatingPanels?.length ?? 0);
  const palettesHidden = useWorkspaceStore((s) => s.palettesHidden);

  const applyingNativeCameraRef = useRef(false);
  const lastViewportSigRef = useRef<string>('');
  const lastOccludedSigRef = useRef<string>('');
  const lastBrushSyncSigRef = useRef<string>('');
  const lastRulerSyncSigRef = useRef<string>('');
  const lastPressureCurveSigRef = useRef<string>('');

  const nativeStrokeOwned =
    nativeActive &&
    hasOpenDocument &&
    canNativeEngineHandleBrush(tool, brushSettings, activeLayer, isMaskMode);

  // Detect native Windows DX12 DirectComposition engine once on desktop
  useEffect(() => {
    let mounted = true;
    const unsub = subscribeNativeCanvasActive((active) => {
      if (mounted) setNativeActive(active);
    });
    void initNativeEngineBridge().then((active) => {
      if (mounted) {
        setNativeActive(active);
        if (active) {
          void getNativeDiagnostics().then((diag) => {
            if (mounted && diag) setDiagnostics(diag);
          });
        }
      }
    });
    return () => {
      mounted = false;
      unsub();
    };
  }, []);

  // Toggle transparent WebView2 cutout attribute on :root while document is open
  useEffect(() => {
    if (typeof document === 'undefined' || !document.documentElement) return;
    const root = document.documentElement;
    if (nativeActive && hasOpenDocument) {
      if (typeof root.setAttribute === 'function') {
        root.setAttribute('data-native-canvas', 'true');
      } else if (root.dataset) {
        root.dataset.nativeCanvas = 'true';
      }
    } else if (typeof root.removeAttribute === 'function') {
      root.removeAttribute('data-native-canvas');
    } else if (root.dataset) {
      delete root.dataset.nativeCanvas;
    }
    return () => {
      if (typeof document !== 'undefined' && document.documentElement) {
        const el = document.documentElement;
        if (typeof el.removeAttribute === 'function') {
          el.removeAttribute('data-native-canvas');
        } else if (el.dataset) {
          delete el.dataset.nativeCanvas;
        }
      }
    };
  }, [nativeActive, hasOpenDocument]);

  // Hide DirectComposition visual whenever CanvasArea unmounts or document closes
  useEffect(() => {
    if (!nativeActive) return;
    if (!hasOpenDocument) {
      lastViewportSigRef.current = '';
      void setNativeViewport({
        xPx: 0,
        yPx: 0,
        widthPx: 0,
        heightPx: 0,
        dpr: typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1,
        visible: false,
      });
    }
    return () => {
      lastViewportSigRef.current = '';
      void setNativeViewport({
        xPx: 0,
        yPx: 0,
        widthPx: 0,
        heightPx: 0,
        dpr: typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1,
        visible: false,
      });
    };
  }, [nativeActive, hasOpenDocument]);

  // Track text-input focus and workspace splitter/drag guard on document
  useEffect(() => {
    if (!nativeActive || typeof document === 'undefined') return;
    const syncFocus = () => setTextInputFocused(isEditableElement(document.activeElement));
    syncFocus();
    document.addEventListener('focusin', syncFocus, true);
    document.addEventListener('focusout', syncFocus, true);

    const root = document.documentElement;
    const syncWorkspace = () => {
      setWorkspaceInteracting(root.getAttribute('data-workspace-interacting') === 'true');
    };
    syncWorkspace();
    const attrObserver = new MutationObserver(syncWorkspace);
    attrObserver.observe(root, {
      attributes: true,
      attributeFilter: ['data-workspace-interacting'],
    });

    return () => {
      document.removeEventListener('focusin', syncFocus, true);
      document.removeEventListener('focusout', syncFocus, true);
      attrObserver.disconnect();
    };
  }, [nativeActive]);

  // Observe canvas viewport physical bounds (ResizeObserver + DPR + interfaceScale + layout)
  // AND occluded UI rects (modals, popovers, context menus, FloatingBrushPill, floating docks)
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    const viewport = viewportRef.current;
    if (!viewport || typeof window === 'undefined') return;

    let rafId: number | null = null;
    let dprMql: MediaQueryList | null = null;
    let scaleTimer: ReturnType<typeof setTimeout> | null = null;

    const pushViewportAndOccluders = () => {
      rafId = null;
      const vp = viewportRef.current;
      if (!vp) return;

      const dpr = window.devicePixelRatio || 1;
      const rect = vp.getBoundingClientRect();
      const leftPx = Math.round(rect.left * dpr);
      const topPx = Math.round(rect.top * dpr);
      const rightPx = Math.round(rect.right * dpr);
      const bottomPx = Math.round(rect.bottom * dpr);
      const widthPx = Math.max(0, rightPx - leftPx);
      const heightPx = Math.max(0, bottomPx - topPx);
      const visible = widthPx > 0 && heightPx > 0;

      const vpSig = `${leftPx},${topPx},${widthPx},${heightPx},${dpr.toFixed(4)},${visible ? 1 : 0}`;
      if (vpSig !== lastViewportSigRef.current) {
        lastViewportSigRef.current = vpSig;
        void setNativeViewport({
          xPx: leftPx,
          yPx: topPx,
          widthPx,
          heightPx,
          dpr,
          visible,
        });
      }

      // Compute physical-pixel UI occlusion rects overlapping the canvas viewport
      const occluded: NativeUiRect[] = [];
      let occSig = '';
      if (visible) {
        const nodes = document.querySelectorAll(OCCLUDER_SELECTOR);
        for (let i = 0; i < nodes.length; i++) {
          const el = nodes[i] as HTMLElement;
          if (!el || el === vp) continue;
          const style = window.getComputedStyle(el);
          if (
            style.display === 'none' ||
            style.visibility === 'hidden' ||
            style.pointerEvents === 'none' ||
            parseFloat(style.opacity || '1') <= 0.01
          ) {
            continue;
          }
          const r = el.getBoundingClientRect();
          if (r.width <= 0 || r.height <= 0) continue;
          // Only include elements that overlap the viewport bounds
          if (
            r.right <= rect.left ||
            r.left >= rect.right ||
            r.bottom <= rect.top ||
            r.top >= rect.bottom
          ) {
            continue;
          }
          const x = Math.round(r.left * dpr);
          const y = Math.round(r.top * dpr);
          const w = Math.max(0, Math.round(r.right * dpr) - x);
          const h = Math.max(0, Math.round(r.bottom * dpr) - y);
          if (w > 0 && h > 0) {
            occluded.push({ x, y, width: w, height: h });
            occSig += `${x},${y},${w},${h};`;
          }
        }
      }

      if (occSig !== lastOccludedSigRef.current) {
        lastOccludedSigRef.current = occSig;
        void setNativeOccludedRects(occluded);
      }
    };

    const scheduleSync = () => {
      if (rafId !== null) return;
      rafId = requestAnimationFrame(pushViewportAndOccluders);
    };

    const handleDprChange = () => {
      scheduleSync();
      attachDprListener();
    };

    const attachDprListener = () => {
      if (dprMql) {
        dprMql.removeEventListener?.('change', handleDprChange);
        dprMql = null;
      }
      if (typeof window.matchMedia === 'function') {
        const cur = window.devicePixelRatio || 1;
        dprMql = window.matchMedia(`(resolution: ${cur}dppx)`);
        dprMql.addEventListener?.('change', handleDprChange);
      }
    };

    pushViewportAndOccluders();
    attachDprListener();
    // Re-sync after async Tauri setZoom() settles when interfaceScale changes
    scaleTimer = setTimeout(scheduleSync, 80);

    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(scheduleSync) : null;
    ro?.observe(viewport);
    if (document.body) {
      ro?.observe(document.body);
    }

    const mo = new MutationObserver(scheduleSync);
    mo.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['style', 'class', 'data-native-occluder', 'data-chrome-floating'],
    });

    window.addEventListener('resize', scheduleSync);

    return () => {
      if (rafId !== null) cancelAnimationFrame(rafId);
      if (scaleTimer !== null) clearTimeout(scaleTimer);
      dprMql?.removeEventListener?.('change', handleDprChange);
      ro?.disconnect();
      mo.disconnect();
      window.removeEventListener('resize', scheduleSync);
    };
  }, [
    nativeActive,
    hasOpenDocument,
    viewportRef,
    interfaceScale,
    palettesHidden,
    floatingPanelsCount,
    openPopover,
    isModalOpen,
  ]);

  // Sync document size
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    void setNativeDocument(dimensions.width, dimensions.height, showCheckerboard);
  }, [nativeActive, hasOpenDocument, dimensions.width, dimensions.height, showCheckerboard]);

  // Sync canvas matte color & checkerboard setting from CSS theme tokens
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument || typeof window === 'undefined') return;
    const syncAppearance = () => {
      const matteCss = getComputedStyle(document.documentElement).getPropertyValue(
        '--ui-canvas-matte'
      );
      const rgba = parseCssColorToRgba(matteCss, [0.086, 0.086, 0.086, 1.0]);
      void setNativeAppearance(rgba, showCheckerboard);
    };
    const raf = requestAnimationFrame(syncAppearance);
    return () => cancelAnimationFrame(raf);
  }, [nativeActive, hasOpenDocument, themePreset, appearance, showCheckerboard]);

  // Sync full Phase 4 CSP BrushSettings, FG/BG colors & content-hashed tip/paper textures ONLY on change
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    let sig = '';
    try {
      sig = JSON.stringify([
        tool,
        primaryColor,
        secondaryColor,
        brushSettings.size,
        brushSettings.minSizeFactor,
        brushSettings.opacity,
        brushSettings.flow,
        brushSettings.brushDensity,
        brushSettings.adjustDensityByGap,
        brushSettings.hardness,
        brushSettings.antiAlias,
        brushSettings.spacing,
        brushSettings.stabilization,
        brushSettings.sharpCorners,
        brushSettings.postCorrection,
        brushSettings.smoothing,
        brushSettings.usePressure,
        brushSettings.useTilt,
        brushSettings.tiltScale,
        brushSettings.pressureCurveGamma,
        brushSettings.pressureCurve,
        brushSettings.isTransparentInk,
        isBackgroundLayerId(activeLayer?.id ?? ''),
        brushSettings.customTipDataUrl?.length ?? 0,
        brushSettings.customTipDataUrl?.slice(0, 64) ?? '',
        brushSettings.subTips?.map((t) => `${t.width}x${t.height}:${t.dataUrl?.length ?? 0}`),
        brushSettings.subTipOrder,
        brushSettings.isColorTip,
        brushSettings.isDualToneTip,
        brushSettings.thickness,
        brushSettings.thicknessVertical,
        brushSettings.customTipAngle,
        brushSettings.customTipAngleDynamics,
        brushSettings.customTipRotationRandomScale,
        brushSettings.flipH,
        brushSettings.flipV,
        brushSettings.blendTipsMode,
        brushSettings.brushCombineMode,
        brushSettings.paperTexture?.length ?? 0,
        brushSettings.paperTexture?.slice(0, 64) ?? '',
        brushSettings.surfaceTextureId,
        brushSettings.grain,
        brushSettings.textureDensity,
        brushSettings.paperTextureMode,
        brushSettings.grainMappingMode,
        brushSettings.paperTextureScale,
        brushSettings.paperTextureRotate,
        brushSettings.paperTextureOffsetX,
        brushSettings.paperTextureOffsetY,
        brushSettings.paperTextureBrightness,
        brushSettings.paperTextureContrast,
        brushSettings.paperTextureInverted,
        brushSettings.paperTextureApplyEachPlot,
        brushSettings.paperTextureEmphasizeDensity,
        brushSettings.wetEdge,
        brushSettings.wetEdgeRadius,
        brushSettings.wetEdgeAlphaPower,
        brushSettings.wetEdgeValuePower,
        brushSettings.sizeSensor,
        brushSettings.opacitySensor,
        brushSettings.densitySensor,
        brushSettings.thicknessSensor,
        brushSettings.intervalSensor,
        brushSettings.textureDensitySensor,
        brushSettings.dynamics,
        brushSettings.spray,
        brushSettings.taper,
        brushSettings.dualBrush,
        brushSettings.dualBrushConfig?.enabled,
        brushSettings.dualBrushConfig?.compositeMode,
        brushSettings.dualBrushConfig?.size,
        brushSettings.dualBrushConfig?.sizeRatio,
        brushSettings.dualBrushConfig?.linkSizeWithMain,
        brushSettings.dualBrushConfig?.spacing,
        brushSettings.dualBrushConfig?.scatter,
        brushSettings.dualBrushConfig?.thickness,
        brushSettings.dualBrushConfig?.angle,
        brushSettings.dualBrushConfig?.angleDynamics,
        brushSettings.dualBrushConfig?.hardness,
        brushSettings.dualBrushConfig?.density,
        brushSettings.dualBrushConfig?.tipDataUrl?.length ?? 0,
        brushSettings.dualBrushConfig?.subTips?.length ?? 0,
        brushSettings.dualBrushConfig?.isRibbon,
        brushSettings.dualScale,
        brushSettings.dualTipDataUrl?.length ?? 0,
        // Phase 5: Natural Paint, Pigment Mixing, Bristle Ribbon, Continuous Ribbon & Impasto
        brushSettings.preset,
        brushSettings.brushName,
        brushSettings.renderMode,
        brushSettings.isRibbon,
        brushSettings.ribbonRepeatMode,
        brushSettings.colorMixing,
        brushSettings.perceptualMixing,
        brushSettings.amountOfPaint,
        brushSettings.densityOfPaint,
        brushSettings.colorStretch,
        brushSettings.mixGroundColor,
        brushSettings.useBlur,
        brushSettings.blurStrength,
        brushSettings.mixingMode,
        brushSettings.amountOfPaintSensor,
        brushSettings.densityOfPaintSensor,
        brushSettings.colorStretchSensor,
        brushSettings.bristleSplaySensor,
        brushSettings.paintLoadSensor,
        brushSettings.grainPenetrationSensor,
        brushSettings.dualSurfaceTextureId,
        brushSettings.dualGrainDepth,
        brushSettings.bristle,
        brushSettings.naturalPaint,
        brushSettings.impasto,
      ]);
    } catch {
      sig = `${Date.now()}`;
    }
    if (sig === lastBrushSyncSigRef.current) return;
    lastBrushSyncSigRef.current = sig;

    const isBgEraser =
      (tool === 'eraser' || Boolean(brushSettings.isTransparentInk)) &&
      isBackgroundLayerId(activeLayer?.id ?? '');
    void syncNativeFullBrushConfig(tool, brushSettings, primaryColor, secondaryColor, isBgEraser);
  }, [nativeActive, hasOpenDocument, tool, primaryColor, secondaryColor, brushSettings, activeLayer?.id]);

  // Sync non-destructive layer mask painting mode into native Rust engine
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    void setNativeMaskMode(Boolean(isMaskMode));
  }, [nativeActive, hasOpenDocument, isMaskMode]);

  // Sync global pressure curve ONLY when changed
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    const sig = JSON.stringify(globalPressureCurve ?? null);
    if (sig === lastPressureCurveSigRef.current) return;
    lastPressureCurveSigRef.current = sig;
    void setNativePressureCurve(globalPressureCurve);
  }, [nativeActive, hasOpenDocument, globalPressureCurve]);

  // Sync straight ruler & perspective ruler ONLY when changed
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    const sig = JSON.stringify([straightRuler ?? null, perspectiveRuler ?? null]);
    if (sig === lastRulerSyncSigRef.current) return;
    lastRulerSyncSigRef.current = sig;
    void setNativeRulers(straightRuler, perspectiveRuler);
  }, [nativeActive, hasOpenDocument, straightRuler, perspectiveRuler]);

  // Sync GPU brush cursor config
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    const hideCursor =
      isModalOpen ||
      isSpaceDown ||
      isPanning ||
      isRotating ||
      isZoomDragging ||
      isRotateModifier ||
      isResizingBrush ||
      !isNativeStrokeTool(tool);

    void setNativeCursor({
      size: Math.max(0.5, brushSettings.size || 12),
      thicknessRatio: Math.max(0.05, Math.min(1.0, thicknessRatio || 1.0)),
      thicknessVertical,
      tipAngleDeg,
      isSquare,
      visible: !hideCursor,
    });
  }, [
    nativeActive,
    hasOpenDocument,
    tool,
    brushSettings.size,
    thicknessRatio,
    thicknessVertical,
    tipAngleDeg,
    isSquare,
    isModalOpen,
    isSpaceDown,
    isPanning,
    isRotating,
    isZoomDragging,
    isRotateModifier,
    isResizingBrush,
  ]);

  // Sync interaction policy (tool classification, wheel mode, focus & modal guards)
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    const wheelMode: NativeWheelNavMode =
      wheelModeRaw === 'scroll'
        ? 'scroll'
        : wheelModeRaw === 'brush-size'
          ? 'brush-size'
          : 'zoom';

    void setNativePolicy({
      activeTool: classifyNativeTool(tool),
      nativeStrokeEnabled: nativeStrokeOwned,
      wheelMode,
      isWebtoonMode,
      textInputFocused,
      workspaceInteracting,
      modalOpen: isModalOpen || Boolean(openPopover),
    });
  }, [
    nativeActive,
    hasOpenDocument,
    tool,
    nativeStrokeOwned,
    wheelModeRaw,
    isWebtoonMode,
    textInputFocused,
    workspaceInteracting,
    isModalOpen,
    openPopover,
  ]);

  // Bidirectional camera sync between Rust 120–240Hz navigator and React useCanvasNavigation
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;

    // Push initial camera snapshot into Rust
    const initial = navigation
      ? navigation.getCameraState()
      : { pan, zoom, rotation, flipX, flipY };
    void setNativeCamera({
      panX: initial.pan.x,
      panY: initial.pan.y,
      zoom: initial.zoom,
      rotation: initial.rotation,
      flipX: initial.flipX,
      flipY: initial.flipY,
    });

    const unsubReactCam = navigation
      ? navigation.subscribeCamera((cam) => {
          if (applyingNativeCameraRef.current) return;
          void setNativeCamera({
            panX: cam.pan.x,
            panY: cam.pan.y,
            zoom: cam.zoom,
            rotation: cam.rotation,
            flipX: cam.flipX,
            flipY: cam.flipY,
          });
        })
      : () => {};

    const unsubNativeCam = subscribeNativeCamera((ev) => {
      if (!navigation?.setCameraLive) return;
      applyingNativeCameraRef.current = true;
      try {
        navigation.setCameraLive(
          {
            pan: { x: ev.panX, y: ev.panY },
            zoom: ev.zoom,
            rotation: ev.rotation,
            flipX: ev.flipX,
            flipY: ev.flipY,
          },
          ev.commit,
          'programmatic'
        );
      } finally {
        applyingNativeCameraRef.current = false;
      }
    });

    return () => {
      unsubReactCam();
      unsubNativeCam();
    };
  }, [nativeActive, hasOpenDocument, navigation]);

  // Subscribe to throttled GPU diagnostics (~4Hz) and pointer stats (~30Hz) from Rust
  useEffect(() => {
    if (!nativeActive || !hasOpenDocument) return;
    const unsubDiag = subscribeNativeDiagnostics((diag) => {
      setDiagnostics(diag);
    });
    const unsubStat = subscribeNativePointerStat((stat) => {
      if (typeof window !== 'undefined') {
        window.dispatchEvent(
          new CustomEvent('canvas-pointer-stat', {
            detail: {
              x: stat.docX,
              y: stat.docY,
              pressure: stat.pressure,
            },
          })
        );
      }
    });
    return () => {
      unsubDiag();
      unsubStat();
    };
  }, [nativeActive, hasOpenDocument]);

  const handleClearNativeCanvas = useCallback(() => {
    void clearNativeCanvas();
  }, []);

  return {
    nativeActive: nativeActive && hasOpenDocument,
    nativeStrokeOwned,
    diagnostics,
    onClearNativeCanvas: handleClearNativeCanvas,
  };
}
