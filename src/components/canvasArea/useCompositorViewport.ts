import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AnimationTimeline as AnimationTimelineType,
  CanvasColorMode,
  CanvasDimensions,
  LayerItem,
  SoftProofSettings,
} from '../../types/editor';
import { CanvasNavigationHandle } from '../../hooks/useCanvasNavigation';
import { computeTipStampDimensions } from '../../engine/BrushEngine';
import { ViewportCompositor } from '../../utils/compositor';
import { SparseTileGrid } from '../../utils/tileEngine';
import { getOnionSkinFrames } from '../../utils/animationEngine';
import {
  RuntimePerformanceConfig,
  performanceManager,
  resolveEffectiveDpr,
} from '../../utils/performanceManager';
import { DEFAULT_INTERFACE_SCALE, getActiveCssZoom } from '../../utils/interfaceScale';
import { useUiStore } from '../../stores';
import {
  computeEffectiveCursorAngleDeg,
  CursorConfig,
  formatArtboardTransform,
  formatCursorRingTransform,
} from './types';

export interface UseCompositorViewportParams {
  viewportRef: React.RefObject<HTMLDivElement | null>;
  onViewportReady?: (viewport: HTMLDivElement) => void;
  artboardRef: React.RefObject<HTMLDivElement | null>;
  cursorRingRef: React.RefObject<HTMLDivElement | null>;
  cursorConfigRef: React.MutableRefObject<CursorConfig>;
  lastPointerPosRef: React.MutableRefObject<{ x: number; y: number } | null>;
  effectiveDraftCanvasRef?: React.RefObject<HTMLCanvasElement | null>;
  effectivePredictedCanvasRef?: React.RefObject<HTMLCanvasElement | null>;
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
  hasOpenDocument: boolean;
  softProofSettings?: SoftProofSettings;
  valueCheckEnabled?: boolean;
  activeLayerId?: string;
  brushOpacity?: number;
  colorMode: CanvasColorMode;
  tileGrid: SparseTileGrid;
  nativeCanvasActive?: boolean;
}

export function useCompositorViewport({
  viewportRef,
  onViewportReady,
  artboardRef,
  cursorRingRef,
  cursorConfigRef,
  lastPointerPosRef,
  effectiveDraftCanvasRef,
  effectivePredictedCanvasRef,
  navigation,
  layers,
  animationTimeline,
  pan,
  zoom,
  rotation,
  flipX,
  flipY,
  livePan,
  liveZoom,
  liveRotation,
  liveFlipX,
  liveFlipY,
  dimensions,
  showCheckerboard,
  hasOpenDocument,
  softProofSettings,
  valueCheckEnabled = false,
  activeLayerId,
  brushOpacity,
  colorMode,
  tileGrid,
  nativeCanvasActive = false,
}: UseCompositorViewportParams) {
  const tileGridRef = useRef<SparseTileGrid>(tileGrid);
  tileGridRef.current = tileGrid;
  const nativeCanvasActiveRef = useRef<boolean>(nativeCanvasActive);
  nativeCanvasActiveRef.current = nativeCanvasActive;

  // Compute colored onion skin frames and active cel isolation for animation
  const onionSkinFrames = useMemo(() => {
    if (!animationTimeline || !animationTimeline.onionSkin?.enabled) return [];
    return getOnionSkinFrames(animationTimeline);
  }, [animationTimeline]);

  const effectiveLayers = useMemo(() => {
    if (!animationTimeline) return layers;
    const currentCelId = animationTimeline.cels[animationTimeline.currentFrame];
    const allCelIds = new Set(Object.values(animationTimeline.cels));
    return layers.map((layer) => {
      if (allCelIds.has(layer.id)) {
        return {
          ...layer,
          visible: layer.id === currentCelId && layer.visible,
        };
      }
      return layer;
    });
  }, [layers, animationTimeline]);

  // Unified GPU Viewport Compositor
  const viewportCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const compositorRef = useRef<ViewportCompositor | null>(null);
  const viewportCssSizeRef = useRef<{ width: number; height: number } | null>(null);
  const [perfConfig, setPerfConfig] = useState<RuntimePerformanceConfig>(() =>
    performanceManager.getConfig()
  );
  const perfConfigRef = useRef<RuntimePerformanceConfig>(perfConfig);
  perfConfigRef.current = perfConfig;

  useEffect(() => {
    return performanceManager.subscribe((next) => {
      setPerfConfig(next);
    });
  }, []);

  const interfaceScale = useUiStore(
    (s) => s.appSettings.interfaceScale ?? DEFAULT_INTERFACE_SCALE
  );

  const compositorKey = `${perfConfig.renderBackend}:${perfConfig.gpuPowerPreference}:${perfConfig.gpuTexturePoolPreset}`;

  const getViewportCssZoom = (viewport?: HTMLDivElement | null): number => {
    const vp = viewport ?? viewportRef.current;
    if (vp && vp.clientWidth > 0) {
      const rectW = vp.getBoundingClientRect().width;
      if (rectW > 0) {
        const ratio = rectW / vp.clientWidth;
        if (Number.isFinite(ratio) && ratio > 0.25 && ratio < 4) {
          return Math.abs(ratio - 1) < 0.002 ? 1 : ratio;
        }
      }
    }
    return getActiveCssZoom();
  };

  const getEffectiveDpr = () =>
    resolveEffectiveDpr(
      typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1,
      perfConfigRef.current.viewportResolutionScale
    ) * getViewportCssZoom();

  // Register live compositor telemetry & GPU cache flush hooks with performanceManager
  useEffect(() => {
    performanceManager.registerCompositorHooks({
      getTelemetry: () => {
        if (compositorRef.current) {
          return compositorRef.current.getTelemetry();
        }
        return {
          backend: perfConfigRef.current.renderBackend === 'canvas2d' ? 'canvas2d' : 'webgl2',
          rendererName:
            perfConfigRef.current.renderBackend === 'canvas2d'
              ? 'Canvas 2D (CPU Software)'
              : 'WebGL2',
          arrayPoolUsed: 0,
          arrayPoolCapacity: 0,
          texture2DPoolUsed: 0,
          estimatedVramMb: 0,
          stackCacheHits: 0,
          stackCacheRebuilds: 0,
        };
      },
      flushGpuCaches: () => {
        if (compositorRef.current) {
          compositorRef.current.flushGpuCaches();
          tileGridRef.current.notifyChange(true);
        }
      },
    });
    return () => {
      performanceManager.registerCompositorHooks(null);
    };
  }, []);
  const renderParamsRef = useRef({
    effectiveLayers,
    pan: livePan,
    zoom: liveZoom,
    rotation: liveRotation,
    flipX: liveFlipX,
    flipY: liveFlipY,
    dimensions,
    colorMode,
    showCheckerboard,
    onionSkinFrames,
    softProofSettings,
    valueCheckEnabled,
    activeLayerId,
    brushOpacity: brushOpacity ?? 1.0,
    effectiveDraftCanvasRef,
  });
  renderParamsRef.current = {
    effectiveLayers,
    pan: livePan,
    zoom: liveZoom,
    rotation: liveRotation,
    flipX: liveFlipX,
    flipY: liveFlipY,
    dimensions,
    colorMode,
    showCheckerboard,
    onionSkinFrames,
    softProofSettings,
    valueCheckEnabled,
    activeLayerId,
    brushOpacity: brushOpacity ?? 1.0,
    effectiveDraftCanvasRef,
  };

  const buildCompositorOptions = (rp: typeof renderParamsRef.current, dpr: number) => {
    const vCanvas = viewportCanvasRef.current;
    const cssSize = viewportCssSizeRef.current;
    if (vCanvas && compositorRef.current && cssSize && cssSize.width > 0 && cssSize.height > 0) {
      const expectedW = Math.max(1, Math.round(cssSize.width * dpr));
      const expectedH = Math.max(1, Math.round(cssSize.height * dpr));
      if (vCanvas.width !== expectedW || vCanvas.height !== expectedH) {
        compositorRef.current.resize(expectedW, expectedH);
        const predCanvas = rp.effectiveDraftCanvasRef ? effectivePredictedCanvasRef?.current : null;
        if (predCanvas && (predCanvas.width !== expectedW || predCanvas.height !== expectedH)) {
          predCanvas.width = expectedW;
          predCanvas.height = expectedH;
        }
      }
    }
    const draftCanvas = rp.effectiveDraftCanvasRef?.current ?? null;
    const draftVersion = draftCanvas ? ((draftCanvas as any).__draftVersion ?? 0) : 0;
    const draftSpace = ((draftCanvas as any)?.__draftSpace as 'document' | 'viewport' | undefined) ?? 'viewport';
    const draftDocRect = (draftCanvas as any)?.__draftDocRect ?? null;
    const draftMonochrome = Boolean((draftCanvas as any)?.__draftMonochrome);
    const draftPigmentStrength = Number((draftCanvas as any)?.__draftPigmentStrength ?? 0);
    const draftPigmentWhiteGround = Boolean((draftCanvas as any)?.__draftPigmentWhiteGround);
    const draftCombineMode = (draftCanvas as any)?.__draftCombineMode;
    return {
      dimensions: rp.dimensions,
      colorMode: rp.colorMode,
      showCheckerboard: rp.showCheckerboard,
      bypassStackCache: !perfConfigRef.current.layerStackCaching,
      devicePixelRatio: dpr,
      onionSkinFrames: rp.onionSkinFrames,
      softProof: rp.softProofSettings,
      valueCheck: rp.valueCheckEnabled,
      activeLayerId: rp.activeLayerId ?? null,
      activeDraftLayerId: rp.activeLayerId ?? null,
      activeDraftCanvas: draftCanvas,
      activeDraftDirtyRect: draftSpace === 'document' ? draftDocRect : null,
      activeDraftVersion: draftVersion,
      activeDraftSpace: draftSpace,
      activeDraftOpacity: rp.brushOpacity,
      activeDraftMonochrome: draftMonochrome,
      activeDraftPigmentStrength: draftPigmentStrength,
      activeDraftPigmentWhiteGround: draftPigmentWhiteGround,
      activeDraftCombineMode: draftCombineMode,
    };
  };

  const lastStationaryRenderSigRef = useRef<string | null>(null);
  const lastRenderedLayerObjsRef = useRef<Array<{
    styles: unknown;
    adjustmentData: unknown;
    comicFrames: unknown;
  }> | null>(null);
  const computeStationaryRenderSig = (
    rp: typeof renderParamsRef.current,
    dpr: number,
    grid: SparseTileGrid
  ): { sig: string; refsMatch: boolean } => {
    const draftCanvas = rp.effectiveDraftCanvasRef?.current as
      | (HTMLCanvasElement & { __draftVersion?: number; __draftHasContent?: boolean })
      | null
      | undefined;
    const draftTag =
      draftCanvas && draftCanvas.__draftHasContent !== false
        ? `${draftCanvas.__draftVersion ?? 0}:${draftCanvas.width}x${draftCanvas.height}`
        : 'none';
    const gridId = typeof grid.getGridId === 'function' ? grid.getGridId() : 0;
    const gridEpoch = typeof grid.getGridEpoch === 'function' ? grid.getGridEpoch() : 0;
    const contentVer = typeof grid.getContentVersion === 'function' ? grid.getContentVersion() : 0;
    const prevObjs = lastRenderedLayerObjsRef.current;
    let refsMatch = Boolean(prevObjs && prevObjs.length === rp.effectiveLayers.length);
    let layerSig = '';
    for (let i = 0; i < rp.effectiveLayers.length; i++) {
      const l = rp.effectiveLayers[i];
      if (
        refsMatch &&
        prevObjs &&
        (prevObjs[i].styles !== l.styles ||
          prevObjs[i].adjustmentData !== l.adjustmentData ||
          prevObjs[i].comicFrames !== l.comicFrames)
      ) {
        refsMatch = false;
      }
      layerSig += `${l.id}:${l.visible ? 1 : 0}:${l.opacity}:${l.blendMode}:${l.clipped ? 1 : 0}:${l.parentId ?? ''}:${l.maskVersion ?? 0}:${l.maskEnabled !== false ? 1 : 0}:${l.toneEnabled ? 1 : 0}:${l.toneDensity ?? ''}:${l.toneFrequency ?? ''}:${l.toneAngle ?? ''}:${l.toneDotShape ?? ''}:${l.layerColorEnabled ? 1 : 0}:${l.layerColor ?? ''}:${l.layerSubColor ?? ''}:${l.expressionColor ?? ''}:${l.monoThreshold ?? ''}:${l.monoExpressBlack !== false ? 1 : 0}:${l.monoExpressWhite !== false ? 1 : 0};`;
    }
    const sig = `${compositorKey}|${perfConfigRef.current.layerStackCaching ? 1 : 0}|${perfConfigRef.current.canvasFilteringQuality}|${dpr}|${rp.dimensions.width}x${rp.dimensions.height}|${rp.colorMode}|${rp.showCheckerboard ? 1 : 0}|${rp.valueCheckEnabled ? 1 : 0}|${rp.softProofSettings?.enabled ? 1 : 0}:${rp.softProofSettings?.gamutWarning ? 1 : 0}:${rp.softProofSettings?.standard ?? ''}|${rp.activeLayerId ?? ''}|${rp.brushOpacity}|${rp.onionSkinFrames?.length ?? 0}|${rp.pan.x},${rp.pan.y},${rp.zoom},${rp.rotation},${rp.flipX ? 1 : 0},${rp.flipY ? 1 : 0}|g:${gridId}:${gridEpoch}:${contentVer}|d:${draftTag}|L:${layerSig}`;
    return { sig, refsMatch };
  };
  const recordStationaryRenderSig = (
    rp: typeof renderParamsRef.current,
    sig: string
  ) => {
    lastStationaryRenderSigRef.current = sig;
    lastRenderedLayerObjsRef.current = rp.effectiveLayers.map((l) => ({
      styles: l.styles,
      adjustmentData: l.adjustmentData,
      comicFrames: l.comicFrames,
    }));
  };

  // Direct zero-React-rerender camera subscription for smooth 60-240Hz pan, zoom, rotation, and view flip
  useEffect(() => {
    if (!navigation) return;
    return navigation.subscribeCamera((cam) => {
      lastStationaryRenderSigRef.current = null;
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

      if (nativeCanvasActiveRef.current) {
        return;
      }
      if (viewportCanvasRef.current && !compositorRef.current) {
        compositorRef.current = new ViewportCompositor(viewportCanvasRef.current);
      }
      if (compositorRef.current) {
        const dpr = getEffectiveDpr();
        compositorRef.current.render(
          rp.effectiveLayers,
          {
            pan: cam.pan,
            zoom: cam.zoom,
            rotation: cam.rotation,
            flipX: cam.flipX,
            flipY: cam.flipY,
          },
          rp.dimensions,
          tileGridRef.current,
          buildCompositorOptions(rp, dpr)
        );
      }
    });
  }, [navigation]);

  // Synchronize viewport and draft overlay canvas resolution with the screen viewport
  useEffect(() => {
    let dprMql: MediaQueryList | null = null;

    const updateCanvasSizes = () => {
      const viewport = viewportRef.current;
      if (!viewport) return;
      const rect = viewport.getBoundingClientRect();
      const cssZoom = getViewportCssZoom(viewport);
      const localW = viewport.clientWidth > 0 ? viewport.clientWidth : rect.width / cssZoom;
      const localH = viewport.clientHeight > 0 ? viewport.clientHeight : rect.height / cssZoom;
      if (localW > 0 && localH > 0) {
        viewportCssSizeRef.current = { width: localW, height: localH };
      }
      const dpr = getEffectiveDpr();
      const w = Math.max(1, Math.round(localW * dpr));
      const h = Math.max(1, Math.round(localH * dpr));

      const draftCanvas = effectiveDraftCanvasRef?.current;
      if (
        draftCanvas &&
        (draftCanvas as any).__draftSpace !== 'document' &&
        (draftCanvas.width !== w || draftCanvas.height !== h)
      ) {
        draftCanvas.width = w;
        draftCanvas.height = h;
        (draftCanvas as any).__draftHasContent = false;
        (draftCanvas as any).__draftVersion = ((draftCanvas as any).__draftVersion || 0) + 1;
      }

      const predCanvas = effectivePredictedCanvasRef?.current;
      if (predCanvas && (predCanvas.width !== w || predCanvas.height !== h)) {
        predCanvas.width = w;
        predCanvas.height = h;
      }

      const vCanvas = viewportCanvasRef.current;
      if (vCanvas && !nativeCanvasActiveRef.current) {
        if (compositorRef.current && compositorRef.current.getCanvas() !== vCanvas) {
          compositorRef.current.dispose();
          compositorRef.current = null;
        }
        const sizeChanged = vCanvas.width !== w || vCanvas.height !== h;
        if (sizeChanged || !compositorRef.current) {
          if (!compositorRef.current) {
            vCanvas.width = w;
            vCanvas.height = h;
            compositorRef.current = new ViewportCompositor(vCanvas);
          } else {
            compositorRef.current.resize(w, h);
          }
          const rp = renderParamsRef.current;
          compositorRef.current.render(
            rp.effectiveLayers,
            {
              pan: rp.pan,
              zoom: rp.zoom,
              rotation: rp.rotation,
              flipX: rp.flipX,
              flipY: rp.flipY,
            },
            rp.dimensions,
            tileGridRef.current,
            buildCompositorOptions(rp, dpr)
          );
        }
      }
    };

    const handleDprChange = () => {
      updateCanvasSizes();
      attachDprListener();
    };

    const attachDprListener = () => {
      if (dprMql) {
        dprMql.removeEventListener?.('change', handleDprChange);
        dprMql = null;
      }
      if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
        const curDpr = window.devicePixelRatio || 1;
        dprMql = window.matchMedia(`(resolution: ${curDpr}dppx)`);
        dprMql.addEventListener?.('change', handleDprChange);
      }
    };

    updateCanvasSizes();
    attachDprListener();
    window.addEventListener('resize', updateCanvasSizes);
    const ro = typeof ResizeObserver !== 'undefined' && viewportRef.current
      ? new ResizeObserver(updateCanvasSizes)
      : null;
    if (ro && viewportRef.current) {
      ro.observe(viewportRef.current);
    }
    return () => {
      window.removeEventListener('resize', updateCanvasSizes);
      dprMql?.removeEventListener?.('change', handleDprChange);
      ro?.disconnect();
    };
  }, [
    viewportRef,
    effectiveDraftCanvasRef,
    effectivePredictedCanvasRef,
    hasOpenDocument,
    compositorKey,
    perfConfig.viewportResolutionScale,
    interfaceScale,
  ]);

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

  // Render scene using Unified GPU Viewport Compositor
  useEffect(() => {
    if (nativeCanvasActive) return;
    const vCanvas = viewportCanvasRef.current;
    if (!vCanvas) return;
    if (compositorRef.current && compositorRef.current.getCanvas() !== vCanvas) {
      compositorRef.current.dispose();
      compositorRef.current = null;
    }
    if (!compositorRef.current) {
      compositorRef.current = new ViewportCompositor(vCanvas);
    }
    compositorRef.current.setFilteringQuality(perfConfig.canvasFilteringQuality);

    const dpr = getEffectiveDpr();
    const rp = renderParamsRef.current;
    // Skip redundant WebGL re-render when React re-rendered only for non-visual metadata
    // (such as debounced layer thumbnailUrl / maskThumbnailUrl updates).
    const { sig: renderSig, refsMatch } = computeStationaryRenderSig(rp, dpr, tileGrid);
    if (refsMatch && lastStationaryRenderSigRef.current === renderSig) {
      return;
    }
    compositorRef.current.render(
      effectiveLayers,
      {
        pan: rp.pan,
        zoom: rp.zoom,
        rotation: rp.rotation,
        flipX: rp.flipX,
        flipY: rp.flipY,
      },
      dimensions,
      tileGrid,
      buildCompositorOptions(rp, dpr)
    );
    recordStationaryRenderSig(rp, renderSig);
  }, [
    effectiveLayers,
    layers,
    pan,
    zoom,
    rotation,
    flipX,
    flipY,
    dimensions,
    showCheckerboard,
    onionSkinFrames,
    softProofSettings,
    valueCheckEnabled,
    activeLayerId,
    brushOpacity,
    colorMode,
    tileGrid,
    compositorKey,
    perfConfig.layerStackCaching,
    perfConfig.canvasFilteringQuality,
    perfConfig.viewportResolutionScale,
    interfaceScale,
    nativeCanvasActive,
  ]);

  // Event-Driven Compositor Invalidation via active document's SparseTileGrid subscription
  useEffect(() => {
    if (nativeCanvasActive) return;
    let rafId: number | null = null;
    const activeGrid = tileGrid;
    const renderCompositor = () => {
      if (compositorRef.current) {
        const dpr = getEffectiveDpr();
        const rp = renderParamsRef.current;
        compositorRef.current.render(
          rp.effectiveLayers,
          {
            pan: rp.pan,
            zoom: rp.zoom,
            rotation: rp.rotation,
            flipX: rp.flipX,
            flipY: rp.flipY,
          },
          rp.dimensions,
          activeGrid,
          buildCompositorOptions(rp, dpr)
        );
        recordStationaryRenderSig(rp, computeStationaryRenderSig(rp, dpr, activeGrid).sig);
      }
    };

    const handleGridChange = (immediate?: boolean) => {
      if (immediate) {
        if (rafId !== null) {
          cancelAnimationFrame(rafId);
          rafId = null;
        }
        renderCompositor();
        return;
      }
      if (rafId !== null) return;
      rafId = requestAnimationFrame(() => {
        rafId = null;
        renderCompositor();
      });
    };

    const unsubscribe = activeGrid.subscribe(handleGridChange);
    return () => {
      unsubscribe();
      if (rafId !== null) cancelAnimationFrame(rafId);
    };
  }, [tileGrid, nativeCanvasActive]);

  useEffect(() => {
    return () => {
      if (compositorRef.current) {
        compositorRef.current.dispose();
        compositorRef.current = null;
      }
    };
  }, []);

  return {
    viewportCanvasRef,
    compositorKey,
  };
}
