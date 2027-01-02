import React, { useState, useRef, useEffect, useCallback } from 'react';
import { t } from '../i18n';
import { useActiveBrushCursor } from '../stores/useBrushCursorStore';
import { isSizeStripQuiet, useDocumentStore, useToolStore, useUiStore, useWorkspaceStore, uiStoreActions } from '../stores';
import { resolveSelectionCombineMode } from '../utils/toolParams';
import { screenToCanvas } from '../utils/canvasUtils';
import { documentStore } from '../utils/documentStore';
import { isNativeCanvasActive, nativeSelectionHitTestBorder } from '../utils/nativeEngineBridge';
import {
  computeSelectionBorderHitRadiusDoc,
  isPointNearSelectionBounds,
  isPointOnSelectionBorder,
} from '../utils/selectionUtils';
import { getFrameForNewCel, isActiveLayerHiddenOnEmptyFrame } from '../utils/animationEngine';
import { isInSymbol } from '../utils/layerSymbols';
import {
  getEffectiveLockReason,
  getLockToastMessage,
  isLayerEffectivelyLocked,
} from '../hooks/layerManager/layerTreeOps';
import { resolveLiquifyTarget, usesFillBrush } from '../types/editor';
import { FloatingBrushPill } from './FloatingBrushPill';
import { CanvasResizeMarqueeBackdrop } from './CanvasResizeOverlay';
import { CameraFrameBackdrop } from './CameraFrameOverlay';
import { LayerMotionBackdrop } from './LayerMotionOverlay';
import { ToneMoveBackdrop } from './tone/ToneMoveBackdrop';
import {
  CanvasAreaProps,
  SelectionCombineCursorMode,
  extractCoalescedEvents,
  getCursorStyle,
  isToolDisabledOnActiveTarget,
} from './canvasArea/types';
import { useCanvasEffects } from './canvasArea/useCanvasEffects';
import { useCompositorViewport } from './canvasArea/useCompositorViewport';
import { useCanvasPointerHandlers } from './canvasArea/useCanvasPointerHandlers';
import { CanvasArtboardOverlays } from './canvasArea/CanvasArtboardOverlays';
import { CanvasViewportHud } from './canvasArea/CanvasViewportHud';
import { NativeEngineRecoveryBanner } from './canvasArea/NativeEngineRecoveryBanner';
import { GpuCrashFallbackNotice } from './canvasArea/GpuCrashFallbackNotice';
import { useNativeEngineViewport } from '../hooks/useNativeEngineViewport';
import { ModifierAction } from '../types/settings';
import { useHeldCanvasAction } from '../utils/heldCanvasAction';
import {
  isSelectionCombineTool,
  resolveHeldKeyModifierAction,
} from '../utils/shortcutManager';

export { extractCoalescedEvents };

export const CanvasArea: React.FC<CanvasAreaProps> = React.memo((props) => {
  const {
    viewportRef,
    onViewportReady,
    dimensions,
    brushSettings,
    onUpdateBrushSettings,
    zoom,
    pan,
    rotation,
    flipX = false,
    flipY = false,
    navigation,
    isSpaceDown,
    heldModifierAction = 'none',
    isRotateModifier,
    isPanning,
    isRotating,
    isZoomDragging = false,
    onStartPan,
    onStartRotate,
    onStartZoomDrag,
    onSampleColor,
    onUndo,
    onPointerDown,
    onPointerMove,
    onPointerUp,
    layers,
    showCheckerboard = true,
    showCanvasShadow = false,
    hasOpenDocument = true,
    tool = 'brush',
    fillSettings,
    onUpdateFillSettings,
    liquifySettings,
    onUpdateLiquifySettings,
    retouchSettings,
    onUpdateRetouchSettings,
    primaryColor = '#000000',
    onSwapColors,
    showCursorCoordinates = false,
    showPressureInStatusBar = false,
    animationTimeline = null,
    softProofSettings,
    valueCheckEnabled = false,
    activeLayerId,
    colorMode = 'color',
  } = props;

  const isResizeCanvasOpen = useUiStore((s) => s.isResizeCanvasModalOpen);
  const modifierKeys = useUiStore((s) => s.appSettings.modifierKeys);
  const showBrushSizeStrip = useUiStore((s) => s.appSettings.showBrushSizeStrip);
  const activeEditTarget = useDocumentStore((s) => s.activeEditTarget);
  const isStripQuiet = useWorkspaceStore(isSizeStripQuiet);
  const palettesHidden = useWorkspaceStore((s) => s.palettesHidden);

  const activeLayer = Array.isArray(layers)
    ? layers.find((l) => l.id === activeLayerId)
    : undefined;
  const autoCreateCels = useUiStore((s) => s.appSettings.autoCreateAnimationCels);
  const isMaskMode = activeEditTarget === 'mask' && Boolean(activeLayer?.hasMask || activeLayer?.maskCanvas);
  // An empty track has its folder selected. The engine makes the cel and draws the same stroke on it
  const drawsOnNewCel =
    !isMaskMode &&
    autoCreateCels &&
    activeLayer?.type === 'folder' &&
    !isLayerEffectivelyLocked(layers, activeLayer.id) &&
    getFrameForNewCel(animationTimeline, layers, activeLayer.id) !== null;

  // Dynamic cursor dimensions according to brush tip shape, aspect ratio, and thickness
  const liveCamera = navigation
    ? navigation.getCameraState()
    : { pan, zoom, rotation, flipX, flipY };
  const liveZoom = liveCamera.zoom;
  const livePan = liveCamera.pan;
  const liveRotation = liveCamera.rotation;
  const liveFlipX = liveCamera.flipX;
  const liveFlipY = liveCamera.flipY;

  // Dynamic on-canvas brush resizing via configured modifier (default Ctrl + Alt + Drag or Shift + Alt + Drag)
  const [isResizingBrush, setIsResizingBrush] = useState(false);
  const [quickPalettePos, setQuickPalettePos] = useState<{ x: number; y: number } | null>(null);
  const resizeOriginRef = useRef<{ clientX: number; clientY: number }>({ clientX: 0, clientY: 0 });
  const resizeStartSettingsRef = useRef<{ size: number; hardness: number }>({
    size: brushSettings.size,
    hardness: brushSettings.hardness ?? 1.0,
  });

  const artboardRef = useRef<HTMLDivElement | null>(null);

  const isTransformActive = Boolean(props.transformSession?.active);
  const effectiveTool = isTransformActive ? 'transform' : tool;

  const hasRawModifierFlags =
    props.isCtrlDown !== undefined || props.isAltDown !== undefined;
  // Read inside the call below, subscribed here so that it is read again
  useHeldCanvasAction();
  const effectiveHeldModifierAction: ModifierAction = hasRawModifierFlags
    ? resolveHeldKeyModifierAction(
        {
          ctrl: Boolean(props.isCtrlDown),
          shift: Boolean(props.isShiftDown),
          alt: Boolean(props.isAltDown),
          space: Boolean(isSpaceDown),
        },
        modifierKeys,
        isResizeCanvasOpen ? undefined : effectiveTool
      )
    : heldModifierAction;
  const effectiveIsRotateModifier = hasRawModifierFlags
    ? effectiveHeldModifierAction === 'rotate'
    : isRotateModifier;
  const selectionMode = useToolStore((s) => s.selectionMode);
  const selectionCombineMode: SelectionCombineCursorMode =
    !isResizeCanvasOpen &&
    isSelectionCombineTool(effectiveTool) &&
    !isSpaceDown &&
    !props.isCtrlDown
      ? resolveSelectionCombineMode(selectionMode, {
          shiftKey: props.isShiftDown,
          altKey: props.isAltDown,
        })
      : 'replace';

  const isNativeBrushOrEraser =
    effectiveTool === 'brush' || effectiveTool === 'decoration' || effectiveTool === 'eraser';
  const brushCursor = useActiveBrushCursor(brushSettings, effectiveTool);
  const {
    nativeActive,
    nativeStrokeOwned,
    onClearNativeCanvas,
  } = useNativeEngineViewport({
    viewportRef,
    navigation,
    dimensions,
    showCheckerboard,
    hasOpenDocument,
    tool: effectiveTool,
    brushSettings,
    primaryColor,
    activeLayer,
    drawsOnNewCel,
    isMaskMode,
    isSquare: isNativeBrushOrEraser && brushSettings.preset === 'square-digital',
    thicknessRatio: isNativeBrushOrEraser ? (brushSettings.thickness ?? 1.0) : 1.0,
    thicknessVertical: Boolean(brushSettings.thicknessVertical && isNativeBrushOrEraser),
    tipAngleDeg: isNativeBrushOrEraser ? (brushSettings.customTipAngle ?? 0) : 0,
    isResizingBrush,
    isSpaceDown,
    isPanning,
    isRotating,
    isZoomDragging,
    isRotateModifier: effectiveIsRotateModifier,
    pan: livePan,
    zoom: liveZoom,
    rotation: liveRotation,
    flipX: liveFlipX,
    flipY: liveFlipY,
    hasBrushOutline: brushCursor.hasOutline,
  });

  const isToolDisabled = isToolDisabledOnActiveTarget({
    tool: effectiveTool,
    activeLayer,
    isMaskMode,
  });

  const {
    tipOutline,
    isCustomTip,
    isSquare,
    isCursorRotating,
    cursorOrientationOffsetDeg,
    thicknessRatio,
    cursorWidth,
    cursorHeight,
    totalAngleDeg,
    liveResizePreview,
    cursorConfigRef,
    lastPointerPosRef,
    cursorRingRef,
    pointerStatRef,
  } = useCanvasEffects({
    viewportRef,
    brushSettings,
    onUpdateBrushSettings,
    fillSettings,
    onUpdateFillSettings,
    liquifySettings,
    onUpdateLiquifySettings,
    retouchSettings,
    onUpdateRetouchSettings,
    tool: effectiveTool,
    liveZoom,
    liveRotation,
    liveFlipX,
    liveFlipY,
    isSpaceDown,
    isPanning,
    isRotating,
    isZoomDragging,
    isRotateModifier: effectiveIsRotateModifier,
    hasOpenDocument,
    showCursorCoordinates,
    showPressureInStatusBar,
    heldModifierAction: effectiveHeldModifierAction,
    isResizingBrush,
    setIsResizingBrush,
    quickPalettePos,
    setQuickPalettePos,
    resizeOriginRef,
    resizeStartSettingsRef,
    nativeCanvasActive: nativeActive,
    isToolDisabled,
    hasBrushOutline: brushCursor.hasOutline,
  });

  useCompositorViewport({
    viewportRef,
    onViewportReady,
    artboardRef,
    cursorRingRef,
    cursorConfigRef,
    lastPointerPosRef,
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
    showCanvasShadow,
    hasOpenDocument,
    softProofSettings,
    valueCheckEnabled,
    activeLayerId,
    brushOpacity: brushSettings.opacity,
    colorMode,
    nativeCanvasActive: nativeActive,
    editingTextLayerId: props.textSession?.editingLayerId,
  });

  const {
    handleViewportPointerDown,
    handleCanvasPointerDown,
    handleCanvasPointerMove,
    handleCanvasPointerUp,
    handleCanvasPointerCancel,
    handleCanvasLostPointerCapture,
    handleCanvasPointerLeave,
    handleContextMenu,
  } = useCanvasPointerHandlers({
    viewportRef,
    dimensions,
    brushSettings,
    fillSettings,
    liquifySettings,
    retouchSettings,
    tool: effectiveTool,
    navigation,
    pan,
    zoom,
    rotation,
    flipX,
    flipY,
    isSpaceDown,
    quickPalettePos,
    setQuickPalettePos,
    setIsResizingBrush,
    resizeOriginRef,
    resizeStartSettingsRef,
    onStartPan,
    onStartRotate,
    onStartZoomDrag,
    onSampleColor,
    onUndo,
    onSwapColors,
    onPointerDown,
    onPointerMove,
    onPointerUp,
    nativeCanvasActive: nativeActive,
    nativeStrokeOwned,
    onNativeStrokeStart: () => {
      const lockReason = getEffectiveLockReason(layers, activeLayerId);
      if (lockReason) {
        uiStoreActions.showToast(getLockToastMessage(lockReason));
        return;
      }
      if (!animationTimeline) return;
      if (!isMaskMode && animationTimeline.symbols?.some((s) => s.layerId === activeLayerId)) {
        uiStoreActions.showToast(t('Choose or add a drawing of the symbol to draw here'));
      } else if (
        !useUiStore.getState().appSettings.autoCreateAnimationCels &&
        !isInSymbol(animationTimeline, layers, activeLayerId) &&
        isActiveLayerHiddenOnEmptyFrame(animationTimeline, activeLayerId, layers)
      ) {
        uiStoreActions.showToast(
          t('This frame is empty. Add a cel or select another layer to draw here')
        );
      }
    },
    layers,
    activeLayer,
    isMaskMode,
  });

  const activeLayerEffectivelyLocked = isLayerEffectivelyLocked(layers, activeLayer?.id);

  const [isHoveringSelectionMove, setIsHoveringSelectionMove] = useState(false);
  const borderHoverRef = useRef<{
    inFlight: boolean;
    pending: { x: number; y: number; r: number } | null;
    seq: number;
  }>({ inFlight: false, pending: null, seq: 0 });

  const canHoverSelectionBorder =
    !isResizeCanvasOpen &&
    !isSpaceDown &&
    isSelectionCombineTool(effectiveTool) &&
    resolveSelectionCombineMode(selectionMode, {
      shiftKey: props.isShiftDown,
      altKey: props.isAltDown,
    }) === 'replace' &&
    Boolean(props.selection && !props.selection.isDraftPreview);

  useEffect(() => {
    borderHoverRef.current.seq += 1;
    borderHoverRef.current.pending = null;
    setIsHoveringSelectionMove(false);
    return () => {
      borderHoverRef.current.seq += 1;
      borderHoverRef.current.pending = null;
    };
  }, [
    canHoverSelectionBorder,
    props.selection?.nativeVersion,
    props.selection?.bounds.x,
    props.selection?.bounds.y,
    props.selection?.bounds.width,
    props.selection?.bounds.height,
    liveZoom,
    livePan.x,
    livePan.y,
    liveRotation,
    liveFlipX,
    liveFlipY,
  ]);

  const flushBorderHoverCheck = useCallback((seq: number) => {
    const state = borderHoverRef.current;
    if (state.inFlight || !state.pending) return;
    const req = state.pending;
    state.pending = null;
    state.inFlight = true;
    void nativeSelectionHitTestBorder(req.x, req.y, req.r, documentStore.getActiveDocumentId())
      .catch(() => false)
      .then((hit) => {
        if (borderHoverRef.current.seq === seq) {
          setIsHoveringSelectionMove(Boolean(hit));
        }
      })
      .finally(() => {
        borderHoverRef.current.inFlight = false;
        if (borderHoverRef.current.seq === seq && borderHoverRef.current.pending) {
          flushBorderHoverCheck(seq);
        }
      });
  }, []);

  const updateSelectionBorderHover = useCallback(
    (e: React.PointerEvent<HTMLElement>) => {
      if (!canHoverSelectionBorder || e.buttons !== 0) return;
      const sel = props.selection;
      const vp = viewportRef.current;
      if (!sel || !vp) {
        setIsHoveringSelectionMove(false);
        return;
      }
      const cam = navigation
        ? navigation.getCameraState()
        : { pan, zoom, rotation, flipX, flipY };
      const pt = screenToCanvas(
        e.clientX,
        e.clientY,
        vp.getBoundingClientRect(),
        cam.pan,
        cam.zoom,
        cam.rotation,
        dimensions,
        cam.flipX,
        cam.flipY
      );
      const radiusDoc = computeSelectionBorderHitRadiusDoc(cam.zoom);
      if (!isPointNearSelectionBounds(pt.x, pt.y, sel, radiusDoc)) {
        borderHoverRef.current.seq += 1;
        borderHoverRef.current.pending = null;
        setIsHoveringSelectionMove(false);
        return;
      }
      if (!isNativeCanvasActive()) {
        setIsHoveringSelectionMove(isPointOnSelectionBorder(pt.x, pt.y, sel, radiusDoc));
        return;
      }
      const seq = borderHoverRef.current.seq;
      borderHoverRef.current.pending = {
        x: Math.round(pt.x),
        y: Math.round(pt.y),
        r: radiusDoc,
      };
      flushBorderHoverCheck(seq);
    },
    [
      canHoverSelectionBorder,
      props.selection,
      viewportRef,
      navigation,
      pan,
      zoom,
      rotation,
      flipX,
      flipY,
      dimensions,
      flushBorderHoverCheck,
    ]
  );

  const cursorStyleBase = {
    isResizingBrush,
    heldModifierAction: effectiveHeldModifierAction,
    isZoomDragging,
    isRotating,
    isRotateModifier: effectiveIsRotateModifier,
    isPanning,
    isSpaceDown,
    isResizeCanvasOpen,
    isToolDisabled,
    tool: effectiveTool,
    fillMethod: fillSettings?.method,
    selectionCombineMode,
    isHoveringSelectionMove,
    activeLayerLocked: activeLayerEffectivelyLocked,
    liquifyTarget: liquifySettings ? resolveLiquifyTarget(liquifySettings) : undefined,
    brushCursorCss: brushCursor.css,
  };

  // Viewport bounds for positioning floating preview
  const viewportRect = isResizingBrush ? viewportRef.current?.getBoundingClientRect() : null;
  const resizePreviewX = viewportRect
    ? resizeOriginRef.current.clientX - viewportRect.left
    : pan.x;
  const resizePreviewY = viewportRect
    ? resizeOriginRef.current.clientY - viewportRect.top
    : pan.y;

  // If no document is open, display an empty canvas workspace
  if (!hasOpenDocument) {
    return (
      <main
        ref={viewportRef}
        className="flex-1 bg-ui-canvas-matte overflow-hidden relative select-none"
      />
    );
  }

  const showFloatingPill =
    showBrushSizeStrip &&
    !palettesHidden &&
    !isStripQuiet &&
    !isResizeCanvasOpen &&
    !isTransformActive &&
    (effectiveTool === 'brush' ||
      effectiveTool === 'decoration' ||
      effectiveTool === 'eraser' ||
      effectiveTool === 'liquify' ||
      effectiveTool === 'retouch' ||
      effectiveTool === 'select-pen' ||
      effectiveTool === 'select-eraser' ||
      usesFillBrush(effectiveTool, fillSettings));

  const canvasCursorStyle = getCursorStyle({ ...cursorStyleBase, isOverCanvas: true });
  const isNavigationActive =
    isSpaceDown ||
    isPanning ||
    isRotating ||
    isZoomDragging ||
    effectiveIsRotateModifier ||
    effectiveHeldModifierAction === 'pan' ||
    effectiveHeldModifierAction === 'rotate' ||
    effectiveHeldModifierAction === 'zoom-drag';

  const frameBackdropProps = {
    timeline: animationTimeline,
    onUpdateTimeline: props.onUpdateAnimationTimeline,
    dimensions,
    viewportRef,
    navigation,
    view: {
      pan: livePan,
      zoom: liveZoom,
      rotation: liveRotation,
      flipX: liveFlipX,
      flipY: liveFlipY,
    },
    isNavigationActive,
  };

  return (
    <main
      ref={viewportRef}
      data-drop-zone="canvas"
      onPointerDown={handleViewportPointerDown}
      onContextMenu={handleContextMenu}
      className="flex-1 bg-ui-canvas-matte overflow-hidden relative select-none canvas-viewport"
      style={{
        touchAction: 'none',
        ...getCursorStyle({ ...cursorStyleBase, isOverCanvas: false }),
      }}
    >
      {/* Sleek Floating Pill Slider near Canvas Edge for Brush Size & Opacity */}
      {showFloatingPill && (
        <FloatingBrushPill
          tool={tool}
          brushSettings={brushSettings}
          onUpdateBrushSettings={onUpdateBrushSettings}
          fillSettings={fillSettings}
          onUpdateFillSettings={onUpdateFillSettings}
          liquifySettings={liquifySettings}
          onUpdateLiquifySettings={onUpdateLiquifySettings}
          retouchSettings={retouchSettings}
          onUpdateRetouchSettings={onUpdateRetouchSettings}
          primaryColor={primaryColor}
          onSwapColors={onSwapColors}
          zoom={zoom}
        />
      )}
      {/* Full-Viewport Transparent Interaction Surface (CSP-style: allows starting & dragging strokes,
          manga bleed frames, selections, shapes, and gradients freely across & outside canvas edges) */}
      <div
        ref={props.interactionRef}
        data-testid="canvas-interaction-surface"
        onPointerDown={handleCanvasPointerDown}
        onPointerMove={(e) => {
          handleCanvasPointerMove(e);
          updateSelectionBorderHover(e);
        }}
        onPointerUp={handleCanvasPointerUp}
        onPointerCancel={handleCanvasPointerCancel}
        onLostPointerCapture={handleCanvasLostPointerCapture}
        onPointerEnter={props.onPointerEnter}
        onPointerLeave={(e) => {
          borderHoverRef.current.seq += 1;
          borderHoverRef.current.pending = null;
          setIsHoveringSelectionMove(false);
          handleCanvasPointerLeave(e);
          props.onPointerLeave?.();
        }}
        onContextMenu={handleContextMenu}
        className="absolute inset-0 block touch-none z-15"
        style={{
          ...canvasCursorStyle,
        }}
      />

      {/* Full-Viewport Outside-Frame Crop Marquee Capture (active only during Resize Canvas in Bounds mode) */}
      <CanvasResizeMarqueeBackdrop
        dimensions={dimensions}
        viewportRef={viewportRef}
        navigation={navigation}
        pan={livePan}
        zoom={liveZoom}
        rotation={liveRotation}
        flipX={liveFlipX}
        flipY={liveFlipY}
        isSpaceDown={isSpaceDown}
        isNavigationActive={isNavigationActive}
      />

      <CameraFrameBackdrop {...frameBackdropProps} />
      <LayerMotionBackdrop {...frameBackdropProps} layers={layers} />
      <ToneMoveBackdrop {...frameBackdropProps} layers={layers} activeLayerId={activeLayerId ?? null} />

      {/* Artboard Container with 2D Affine Transformation (Pan, Zoom, Rotation, and Non-Destructive View Flip) */}
      <CanvasArtboardOverlays
        canvasProps={props}
        artboardRef={artboardRef}
        livePan={livePan}
        liveZoom={liveZoom}
        liveRotation={liveRotation}
        liveFlipX={liveFlipX}
        liveFlipY={liveFlipY}
        isMaskMode={isMaskMode}
      />

      {/* SVG 1-bit Discrete Binary Threshold Filter for Manga WYSIWYG */}
      <svg className="absolute w-0 h-0 pointer-events-none overflow-hidden" aria-hidden="true">
        <defs>
          <filter id="ink-monochrome-threshold" colorInterpolationFilters="sRGB">
            <feComponentTransfer>
              <feFuncA type="discrete" tableValues="0 1" />
            </feComponentTransfer>
          </filter>
        </defs>
      </svg>

      {/* Native DX12 initialization / failure recovery banner (Tauri desktop only, zero <canvas>) */}
      <NativeEngineRecoveryBanner
        nativeActive={nativeActive}
        hasOpenDocument={hasOpenDocument}
      />
      <GpuCrashFallbackNotice />

      {/* Viewport-Space Overlays & HUD */}
      <CanvasViewportHud
        canvasProps={props}
        cursorRingRef={cursorRingRef}
        pointerStatRef={pointerStatRef}
        livePan={livePan}
        liveZoom={liveZoom}
        liveRotation={liveRotation}
        liveFlipX={liveFlipX}
        liveFlipY={liveFlipY}
        cursorWidth={cursorWidth}
        cursorHeight={cursorHeight}
        totalAngleDeg={totalAngleDeg}
        isCustomTip={isCustomTip}
        isSquare={isSquare}
        isCursorRotating={isCursorRotating}
        cursorOrientationOffsetDeg={cursorOrientationOffsetDeg}
        thicknessRatio={thicknessRatio}
        tipOutline={tipOutline}
        isResizingBrush={isResizingBrush}
        liveResizePreview={liveResizePreview}
        resizePreviewX={resizePreviewX}
        resizePreviewY={resizePreviewY}
        quickPalettePos={quickPalettePos}
        setQuickPalettePos={setQuickPalettePos}
        nativeCanvasActive={nativeActive}
        onClearNativeCanvas={onClearNativeCanvas}
      />
    </main>
  );
});

CanvasArea.displayName = 'CanvasArea';
