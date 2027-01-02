import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AnimationTimeline as AnimationTimelineType,
  CanvasColorMode,
  CanvasDimensions,
  LayerItem,
  SoftProofSettings,
} from '../../types/editor';
import { CanvasNavigationHandle } from '../../hooks/useCanvasNavigation';
import { computeTipStampDimensions } from '../../utils/brushMath';
import { getFrameForNewCel, getOnionSkinFrames } from '../../utils/animationEngine';
import { expandOnionSkinFolders } from '../../utils/folderCels';
import { useCelVisibility } from '../../hooks/useCelVisibility';
import { planCelFolder } from '../../utils/celFolder';
import { getCanvasPoses, replaceMotion } from '../../utils/layerMotion';
import {
  RuntimePerformanceConfig,
  performanceManager,
  resolveEffectiveDpr,
} from '../../utils/performanceManager';
import {
  NativeEngineDiagnostics,
  flushNativeGpuPool,
  getNativeDiagnostics,
  parseCssColorToRgba,
  setNativeDisplayConfig,
  subscribeNativeDeviceRecovered,
  subscribeNativeDiagnostics,
} from '../../utils/nativeEngineBridge';
import { useDocumentStore, useLayerMotionStore, useUiStore } from '../../stores';
import { getEffectivePhysicalDpr, INTERFACE_SCALE_APPLIED_EVENT, isWebKitGtkRuntime } from '../../utils/interfaceScale';
import { nativeGpuApiName } from '../../utils/nativeGpuApi';
import {
  computeEffectiveCursorAngleDeg,
  CursorConfig,
  formatArtboardTransform,
  formatCursorRingTransform,
} from './types';

// Physical pixels per CSS pixel. WebKitGTK (Linux) keeps the UI zoom out of `devicePixelRatio`,
// so it is folded in there; elsewhere this is `devicePixelRatio` exactly as before.
function readRawDpr(): number {
  if (typeof window === 'undefined') return 1;
  if (isWebKitGtkRuntime()) return getEffectivePhysicalDpr();
  return Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0 ? window.devicePixelRatio : 1;
}

export interface UseCompositorViewportParams {
  viewportRef: React.RefObject<HTMLDivElement | null>;
  onViewportReady?: (viewport: HTMLDivElement) => void;
  artboardRef: React.RefObject<HTMLDivElement | null>;
  cursorRingRef: React.RefObject<HTMLDivElement | null>;
  cursorConfigRef: React.MutableRefObject<CursorConfig>;
  lastPointerPosRef: React.MutableRefObject<{ x: number; y: number } | null>;
  navigation?: CanvasNavigationHandle;
  layers: LayerItem[];
  animationTimeline: AnimationTimelineType | null;
  pan: { x: number; y: number };
  zoom: number;
  rotation: number;
  flipX: boolean;
  flipY: boolean;
  livePan: { x: number; y: number };
  liveZoom: number;
  liveRotation: number;
  liveFlipX: boolean;
  liveFlipY: boolean;
  dimensions: CanvasDimensions;
  showCheckerboard: boolean;
  showCanvasShadow?: boolean;
  hasOpenDocument: boolean;
  softProofSettings?: SoftProofSettings;
  valueCheckEnabled?: boolean;
  activeLayerId?: string;
  brushOpacity?: number;
  colorMode: CanvasColorMode;
  nativeCanvasActive?: boolean;
  /** Text layer being edited: the editor overlay draws it, so the compositor must not. */
  editingTextLayerId?: string | null;
}

function readCanvasMatteRgba(): [number, number, number, number] {
  if (typeof window === 'undefined' || typeof document === 'undefined') {
    return [0.086, 0.086, 0.086, 1.0];
  }
  try {
    const val = getComputedStyle(document.documentElement)
      .getPropertyValue('--ui-canvas-matte')
      .trim();
    return parseCssColorToRgba(val, [0.086, 0.086, 0.086, 1.0]);
  } catch {
    return [0.086, 0.086, 0.086, 1.0];
  }
}

/**
 * Lightweight native `ink-engine` DX12 state-sync & overlay coordination hook.
 *
 * Replaces the legacy WebGL2/Canvas2D `ViewportCompositor`: allocates ZERO WebGL2 contexts,
 * ZERO FBOs, and ZERO viewport `<canvas>` elements inside WebView2. Instead, it pushes
 * animation cel overrides, onion skin frames, soft-proofing, value check, checkerboard,
 * matte theme color, and layer-stack-caching settings directly to the native DX12 WGSL
 * compositor while keeping DOM overlays (rulers, selection marching ants, vector handles)
 * synchronized at 60–240 Hz via `navigation.subscribeCamera`.
 */
export function useCompositorViewport({
  viewportRef,
  onViewportReady,
  artboardRef,
  cursorRingRef,
  cursorConfigRef,
  lastPointerPosRef,
  navigation,
  layers,
  animationTimeline,
  livePan,
  liveZoom,
  liveRotation,
  liveFlipX,
  liveFlipY,
  dimensions,
  showCheckerboard,
  showCanvasShadow = false,
  softProofSettings,
  valueCheckEnabled = false,
  activeLayerId,
  nativeCanvasActive = false,
  editingTextLayerId = null,
}: UseCompositorViewportParams): void {
  const [perfConfig, setPerfConfig] = useState<RuntimePerformanceConfig>(() =>
    performanceManager.getConfig()
  );

  useEffect(() => {
    return performanceManager.subscribe((next) => {
      setPerfConfig(next);
    });
  }, []);

  const appearance = useUiStore((s) => s.appSettings.appearance);
  const activeDocumentId = useDocumentStore((s) => s.activeDocumentId);

  // Track latest native DX12 diagnostics for PerformanceSettingsTab & InfoPanel telemetry
  const latestDiagRef = useRef<NativeEngineDiagnostics | null>(null);
  useEffect(() => {
    let active = true;
    void getNativeDiagnostics().then((diag) => {
      if (active && diag) latestDiagRef.current = diag;
    });
    const unsub = subscribeNativeDiagnostics((diag) => {
      if (active) latestDiagRef.current = diag;
    });
    return () => {
      active = false;
      unsub();
    };
  }, [nativeCanvasActive]);

  // Register DX12 GPU telemetry & VRAM pool flush hooks with performanceManager
  useEffect(() => {
    performanceManager.registerCompositorHooks({
      getTelemetry: () => {
        const d = latestDiagRef.current;
        return {
          backend: 'dx12',
          rendererName: d?.adapterName || `${nativeGpuApiName()} (wgpu)`,
          arrayPoolUsed: d?.gpuTilesResident ?? 0,
          arrayPoolCapacity: d?.gpuTilesCapacity ?? 0,
          texture2DPoolUsed: 0,
          estimatedVramMb: d?.gpuVramUsedBytes
            ? Math.round((d.gpuVramUsedBytes / (1024 * 1024)) * 10) / 10
            : 0,
          stackCacheHits: d?.stackCacheHits ?? 0,
          stackCacheRebuilds: d?.stackCacheRebuilds ?? 0,
        };
      },
      flushGpuCaches: () => {
        void flushNativeGpuPool();
      },
    });
    return () => {
      performanceManager.registerCompositorHooks(null);
    };
  }, []);

  const validLayerIds = useMemo(() => new Set(layers.map((l) => l.id)), [layers]);

  // Compute native onion skin frames & animation cel visibility overrides
  const nativeOnionSkinFrames = useMemo(() => {
    if (!animationTimeline || !animationTimeline.onionSkin?.enabled || animationTimeline.isPlaying) {
      return [];
    }
    const frames = getOnionSkinFrames(animationTimeline, validLayerIds);
    return expandOnionSkinFolders(frames, layers).map((f) => {
      const [r, g, b] = parseCssColorToRgba(f.tint, [0.0, 0.74, 0.83, 1.0]);
      return {
        layerId: f.layerId,
        tint: [r, g, b] as [number, number, number],
        opacity: f.opacity,
      };
    });
  }, [animationTimeline, layers, validLayerIds]);

  const selectedMotionLayerId = useLayerMotionStore((s) => s.selectedLayerId);
  const celVisibility = useCelVisibility(animationTimeline, layers, activeLayerId);
  const celVisibilityOverrides = useMemo<Record<string, boolean>>(
    // View-only, so a save during the edit never stores the layer as hidden
    () => (editingTextLayerId ? { ...celVisibility, [editingTextLayerId]: false } : celVisibility),
    [celVisibility, editingTextLayerId]
  );

  const motionDraft = useLayerMotionStore((s) => s.draft);
  const parentMotionDraft = useLayerMotionStore((s) => s.parentDraft);
  const layerPoses = useMemo(() => {
    if (!animationTimeline) return {};
    const selected =
      motionDraft ??
      animationTimeline.motions?.find((m) => m.layerId === selectedMotionLayerId) ??
      null;
    const timeline = parentMotionDraft
      ? {
          ...animationTimeline,
          motions: replaceMotion(animationTimeline.motions ?? [], parentMotionDraft),
        }
      : animationTimeline;
    return getCanvasPoses(timeline, layers, activeLayerId ? [activeLayerId] : [], selected);
  }, [
    animationTimeline,
    layers,
    activeLayerId,
    selectedMotionLayerId,
    motionDraft,
    parentMotionDraft,
  ]);

  const autoCreateCels = useUiStore((s) => s.appSettings.autoCreateAnimationCels);
  const autoCreateCelForFrame = useMemo<number | null>(
    () => (autoCreateCels ? getFrameForNewCel(animationTimeline, layers, activeLayerId) : null),
    [autoCreateCels, animationTimeline, layers, activeLayerId]
  );
  const groupCels = useUiStore((s) => s.appSettings.groupAnimationCels);
  const autoCreateCelFolder = useMemo(
    () =>
      (groupCels || animationTimeline?.trackId) &&
      animationTimeline &&
      autoCreateCelForFrame !== null
        ? planCelFolder(layers, animationTimeline)
        : null,
    [groupCels, animationTimeline, autoCreateCelForFrame, layers]
  );

  const [rawDpr, setRawDpr] = useState<number>(readRawDpr);

  useEffect(() => {
    if (typeof window === 'undefined') return;
    const syncDpr = () => {
      const next = readRawDpr();
      setRawDpr((prev) => (Math.abs(prev - next) > 0.001 ? next : prev));
    };
    window.addEventListener('resize', syncDpr);
    window.addEventListener(INTERFACE_SCALE_APPLIED_EVENT, syncDpr);
    return () => {
      window.removeEventListener('resize', syncDpr);
      window.removeEventListener(INTERFACE_SCALE_APPLIED_EVENT, syncDpr);
    };
  }, []);

  const toneArea = useUiStore((s) => s.toneArea);
  const showSelectionOutline = useUiStore((s) => s.appSettings.showSelectionOutline);
  const pushDisplayConfigRef = useRef<() => void>(() => {});
  pushDisplayConfigRef.current = () => {
    if (!nativeCanvasActive) return;
    const matteColor = readCanvasMatteRgba();
    const effDpr = resolveEffectiveDpr(rawDpr, perfConfig.viewportResolutionScale);
    const renderScale = Math.max(0.5, Math.min(1, effDpr / Math.max(0.05, rawDpr)));
    void setNativeDisplayConfig({
      showCheckerboard,
      matteColor,
      softProof: {
        enabled: Boolean(softProofSettings?.enabled),
        standard: softProofSettings?.standard ?? 'japan-color-2001',
        gamutWarning: Boolean(softProofSettings?.gamutWarning),
        gamutWarningColor: softProofSettings?.gamutWarningColor ?? '#808080',
      },
      valueCheckEnabled: Boolean(valueCheckEnabled),
      toneArea,
      showPixelGrid: true,
      showCanvasShadow,
      showSelectionOutline,
      onionSkinFrames: nativeOnionSkinFrames,
      celVisibilityOverrides,
      layerPoses,
      autoCreateCelForFrame,
      autoCreateCelFolder,
      layerStackCaching: perfConfig.layerStackCaching,
      renderScale,
    });
  };

  // Push complete display configuration to Rust DX12 WGSL compositor whenever display state changes
  useEffect(() => {
    pushDisplayConfigRef.current();
  }, [
    nativeCanvasActive,
    activeDocumentId,
    showCheckerboard,
    showCanvasShadow,
    showSelectionOutline,
    softProofSettings,
    valueCheckEnabled,
    toneArea,
    nativeOnionSkinFrames,
    celVisibilityOverrides,
    layerPoses,
    autoCreateCelForFrame,
    autoCreateCelFolder,
    perfConfig.layerStackCaching,
    perfConfig.viewportResolutionScale,
    rawDpr,
    appearance,
    dimensions.width,
    dimensions.height,
  ]);

  // Re-push display configuration after DX12 DeviceRecovered
  useEffect(() => {
    if (!nativeCanvasActive) return;
    return subscribeNativeDeviceRecovered(() => {
      pushDisplayConfigRef.current();
    });
  }, [nativeCanvasActive]);

  const renderParamsRef = useRef({
    pan: livePan,
    zoom: liveZoom,
    rotation: liveRotation,
    flipX: liveFlipX,
    flipY: liveFlipY,
    dimensions,
  });
  renderParamsRef.current = {
    pan: livePan,
    zoom: liveZoom,
    rotation: liveRotation,
    flipX: liveFlipX,
    flipY: liveFlipY,
    dimensions,
  };

  // Direct zero-React-rerender camera subscription for DOM overlays (artboard guides, rulers, selection, cursor ring)
  useEffect(() => {
    if (!navigation) return;
    return navigation.subscribeCamera((cam) => {
      const rp = renderParamsRef.current;
      rp.pan = cam.pan;
      rp.zoom = cam.zoom;
      rp.rotation = cam.rotation;
      rp.flipX = cam.flipX;
      rp.flipY = cam.flipY;

      const cfg = cursorConfigRef.current;
      cfg.rotation = cam.rotation;
      cfg.flipX = cam.flipX;
      cfg.flipY = cam.flipY;

      const artboard = artboardRef.current;
      if (artboard) {
        artboard.style.transform = formatArtboardTransform(
          cam.pan,
          cam.zoom,
          cam.rotation,
          cam.flipX,
          cam.flipY,
          rp.dimensions
        );
      }

      const ring = cursorRingRef.current;
      if (ring) {
        const baseW = Math.max(4, cfg.activeToolSize * cam.zoom);
        const dims = computeTipStampDimensions(
          baseW,
          cfg.thicknessRatio,
          cfg.thicknessVertical,
          1,
          cfg.tipAspect
        );
        const cW = Math.max(2, dims.width);
        const cH = Math.max(2, dims.height);
        ring.style.width = `${cW}px`;
        ring.style.height = `${cH}px`;
        const pos = lastPointerPosRef.current;
        if (pos && ring.style.display !== 'none') {
          ring.style.transform = formatCursorRingTransform(
            pos.x,
            pos.y,
            cam.rotation,
            cam.flipX,
            cam.flipY,
            computeEffectiveCursorAngleDeg(cfg)
          );
        }
      }
    });
  }, [navigation, artboardRef, cursorRingRef, cursorConfigRef, lastPointerPosRef]);

  useEffect(() => {
    if (viewportRef.current) {
      onViewportReady?.(viewportRef.current);
      const raf = requestAnimationFrame(() => {
        if (viewportRef.current) {
          onViewportReady?.(viewportRef.current);
        }
      });
      return () => cancelAnimationFrame(raf);
    }
  }, [onViewportReady, viewportRef]);
}
