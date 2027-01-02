import React, { useMemo, useCallback, useEffect, useRef } from 'react';
import { LAYER_FILE_ACCEPT, OPEN_FILE_ACCEPT, STAGE_FILE_ACCEPT } from '../utils/openableFiles';
import {
  AdjustmentType,
  AnimationTimeline,
  BlendMode,
  CanvasSelection,
  ExpressionColor,
  HistoryItemMeta,
  LayerColorLabel,
  LayerItem,
  LayerStyles,
  MenuSection,
  NewCanvasOptions,
  TransformSession,
  ShapeDragPreview,
  GradientDragPreview,
  GradientMeshState,
  PenPathSession,
  ToneLayerSettings,
} from '../types/editor';
import type { CloneSourceIndicator } from '../hooks/drawing/useRetouchTool';
import type { QuickShapePreviewState } from '../utils/quickShapeEngine';
import { CollabPeer } from '../types/multiplayer';
import { RecentDocument } from '../utils/recentDocumentsManager';
import { LayerRuler } from '../types/perspective';
import { ModifierAction, ResizeCanvasOptions } from '../types/settings';
import { applyAppearanceTokens } from '../utils/themeEngine';
import { CanvasNavigationHandle } from '../hooks/useCanvasNavigation';
import {
  TextPlacementSession,
  TextDragPreview,
  FrameDragPreview,
  LassoFillPreview,
} from '../hooks/drawing/useShapeAndFillTools';
import type { FillAreaPreview } from '../hooks/drawing/easyFillPreview';
import { extractPersistableTextStyle } from '../utils/textSettings';
import type { GradientMeshMarqueeRect } from '../hooks/drawing/useGradientTool';
import type { FrameEditOverlay } from '../utils/frameEditGeometry';
import { AutoAction } from '../utils/autoActionEngine';
import {
  ExternalFileDropPayloadKind,
  ExternalFileDropTarget,
} from '../utils/fileDropImport';
import type { AnimationCelInsertMode } from '../utils/animationEngine';
import type { SymbolAction } from '../utils/layerSymbols';
import { applyInterfaceScale, DEFAULT_INTERFACE_SCALE, getEffectivePhysicalDpr } from '../utils/interfaceScale';
import { LinuxWindowIntegration } from './LinuxWindowIntegration';
import { MacNativeMenuSync } from './MacNativeMenuSync';
import { isNativeCanvasActive, setNativeViewport } from '../utils/nativeEngineBridge';
import { useTouchPaletteController } from '../hooks/useTouchPaletteController';
import {
  documentStoreActions,
  selectHasOpenDocument,
  store3DActions,
  toolStoreActions,
  uiStoreActions,
  use3DStore,
  useDocumentStore,
  useToolStore,
  useUiStore,
  useWorkspaceStore,
  workspaceStoreActions,
} from '../stores';
import { Header } from './Header';
import { WelcomeScreen } from './WelcomeScreen';
import { EmptyWorkspace } from './EmptyWorkspace';
import { CanvasArea } from './CanvasArea';
import { DocumentTabBar } from './DocumentTabBar';
import { StatusBar } from './StatusBar';
import { DockWorkspace } from './DockWorkspace';
import { WorkspaceCommandHandlers } from './CommandBar';
import type { CollabRoomOverlayProps } from './CollabRoomOverlay';
import { ToolOptionsBar } from './ToolOptionsBar';
import { BrushCursorModal } from './BrushCursorModal';
import { resolveCompactCommandShortcut } from '../utils/searchCommands';
import { useI18n } from '../i18n';

const LazyCollabRoomOverlay = React.lazy(() =>
  import('./CollabRoomOverlay').then((m) => ({ default: m.CollabRoomOverlay }))
);
const LazyAppearanceStudioDrawer = React.lazy(() =>
  import('./AppearanceStudioDrawer').then((m) => ({ default: m.AppearanceStudioDrawer }))
);
const LazySearchCommandsPanel = React.lazy(() =>
  import('./SearchCommandsPanel').then((m) => ({ default: m.SearchCommandsPanel }))
);

const AppearanceStudioLazyHost: React.FC<{ showToast: (msg: string) => void }> = React.memo(
  ({ showToast }) => {
    const isOpen = useUiStore((s) => s.isAppearanceStudioOpen);
    if (!isOpen) return null;
    return (
      <React.Suspense fallback={null}>
        <LazyAppearanceStudioDrawer showToast={showToast} />
      </React.Suspense>
    );
  }
);
AppearanceStudioLazyHost.displayName = 'AppearanceStudioLazyHost';

const SearchCommandsLazyHost: React.FC<{
  menuSections: MenuSection[];
  onOpenCollabModal?: () => void;
  showToast: (msg: string) => void;
}> = React.memo(({ menuSections, onOpenCollabModal, showToast }) => {
  const isOpen = useUiStore((s) => s.isSearchCommandsOpen);
  if (!isOpen) return null;
  return (
    <React.Suspense fallback={null}>
      <LazySearchCommandsPanel
        menuSections={menuSections}
        onOpenCollabModal={onOpenCollabModal}
        showToast={showToast}
      />
    </React.Suspense>
  );
});
SearchCommandsLazyHost.displayName = 'SearchCommandsLazyHost';

/**
 * Isolated root CSS-token synchronizer so 60fps appearance slider scrubbing
 * never triggers re-renders of AppShell, Header, or docked palettes.
 */
const AppearanceRootSync: React.FC = React.memo(() => {
  const appearance = useUiStore((s) => s.appSettings.appearance);
  const themePreset = useUiStore((s) => s.appSettings.themePreset);

  useEffect(() => {
    applyAppearanceTokens(document.documentElement, appearance, {
      themePreset,
      legacyAccent: appearance.accent,
    });
  }, [appearance, themePreset]);

  return null;
});
AppearanceRootSync.displayName = 'AppearanceRootSync';

interface CanvasAreaContainerProps {
  viewportRef: React.RefObject<HTMLDivElement | null>;
  onViewportReady: (viewport: HTMLDivElement) => void;
  zoom: number;
  pan: { x: number; y: number };
  rotation: number;
  flipX: boolean;
  flipY: boolean;
  navigation: CanvasNavigationHandle;
  isSpaceDown: boolean;
  isShiftDown: boolean;
  isCtrlDown?: boolean;
  isAltDown?: boolean;
  heldModifierAction?: ModifierAction;
  isRotateModifier: boolean;
  isPanning: boolean;
  isRotating: boolean;
  isZoomDragging?: boolean;
  startPan: (e: React.PointerEvent) => void;
  startRotate: (e: React.PointerEvent) => void;
  startZoomDrag?: (e: React.PointerEvent) => void;
  onSampleColor?: (pt: { x: number; y: number }, commit?: boolean) => void;
  onUndo?: () => void;
  onRedo?: () => void;
  onFlipHorizontal?: () => void;
  onResetZoom?: () => void;
  isHovering: boolean;
  cursorPos: { x: number; y: number } | null;
  onPointerDown: (e: React.PointerEvent<HTMLElement>, coalescedEvents?: PointerEvent[]) => void;
  onPointerMove: (
    e: React.PointerEvent<HTMLElement>,
    coalescedEvents?: PointerEvent[],
    predictedEvents?: PointerEvent[]
  ) => void;
  onPointerUp: (e: React.PointerEvent<HTMLElement>) => void;
  onPointerEnter: () => void;
  onPointerLeave: () => void;
  layers: LayerItem[];
  activeLayerId: string;
  onChangeLayerRulers: (layerId: string, change: (rulers: LayerRuler[]) => LayerRuler[]) => void;
  getEffectiveOpacity: (layer: LayerItem) => number;
  isLayerEffectivelyVisible: (layer: LayerItem) => boolean;
  interactionRef: React.RefObject<HTMLDivElement | null>;
  peers: CollabPeer[];
  peerCursorStore?: import('../utils/peerCursorStore').PeerCursorStore;
  activePings: Array<{ id: string; x: number; y: number; color: string; name: string }>;
  selection: CanvasSelection | null;
  onDeselect: () => void;
  onTransformSelection: () => void;
  onFillScreentone: () => void;
  onFillColor: () => void;
  onClearSelection: () => void;
  onDeleteOutsideSelection: () => void;
  onCutSelection: () => void;
  onCopySelection: () => void;
  onPasteSelection: () => void;
  onMoveSelectionToNewLayer: () => void;
  onInvertSelection: () => void;
  onExpandSelection: () => void;
  onContractSelection: () => void;
  onFeatherSelection: () => void;
  transformSession: TransformSession | null;
  setTransformSession: React.Dispatch<React.SetStateAction<TransformSession | null>>;
  onApplyTransform: () => void;
  onCancelTransform: () => void;
  textSession: TextPlacementSession | null;
  setTextSession: React.Dispatch<React.SetStateAction<TextPlacementSession | null>>;
  textDragPreview?: TextDragPreview | null;
  onConfirmText: () => void;
  onCancelText: () => void;
  onDeleteText?: () => void;
  onInsertRasterLayer: (layer: LayerItem, canvas: HTMLCanvasElement) => void;
  frameDragPreview?: FrameDragPreview | null;
  frameEditOverlay?: FrameEditOverlay | null;
  shapeDragPreview?: ShapeDragPreview | null;
  quickShapePreview?: QuickShapePreviewState | null;
  lassoFillPreview?: LassoFillPreview | null;
  fillAreaPreview?: FillAreaPreview | null;
  gradientDragPreview?: GradientDragPreview | null;
  gradientMesh?: GradientMeshState | null;
  gradientMeshMarqueeRect?: GradientMeshMarqueeRect | null;
  isRotatingGradientMesh?: boolean;
  onApplyGradientMesh?: () => void;
  onCancelGradientMesh?: () => void;
  onStartRotateGradientMesh?: (e: React.PointerEvent<HTMLElement>) => void;
  cloneSourceIndicator?: CloneSourceIndicator | null;
  penSession?: PenPathSession | null;
  onCommitPenPath?: () => void;
  onCancelPenPath?: () => void;
  onToggleClosePenPath?: () => void;
  animationTimeline: AnimationTimeline | null;
  onUpdateAnimationTimeline: (timeline: AnimationTimeline | null) => void;
  onAddAnimationCel: (frameIndex: number) => void;
  onAnimationCelAction: (mode: AnimationCelInsertMode, targetFrame: number) => void;
  onSymbolAction: (action: SymbolAction) => string | null;
  onCollectCels: () => void;
  onAddCelTrack: () => void;
  onMoveCelToTrack: (sourceFrame: number, trackId: string, targetStartFrame: number) => void;
  onMakeCelFromLayers: () => void;
  onDeleteAnimationCel: (frameIndex: number) => void;
  onSelectCelLayer: (layerId: string) => void;
  onRenameCelLayer: (layerId: string, name: string) => void;
  isExternalFileDropActive?: boolean;
  externalFileDropKind?: ExternalFileDropPayloadKind;
  onApplyResizeCanvas?: (options: ResizeCanvasOptions) => void;
  commandHandlers?: WorkspaceCommandHandlers;
}

/** Takes no arguments, so that a click event is not read as a color mode. */
const swapColors = () => toolStoreActions.swapColors();

/**
 * Isolated store-connected CanvasArea wrapper so tool/brush/color changes only
 * re-render CanvasArea without re-rendering AppShell, Header, or RightSidebar.
 */
const CanvasAreaContainer: React.FC<CanvasAreaContainerProps> = React.memo((props) => {
  const tool = useToolStore((s) => s.tool);
  const brushSettings = useToolStore((s) => s.brushSettings);
  const fillSettings = useToolStore((s) => s.fillSettings);
  const liquifySettings = useToolStore((s) => s.liquifySettings);
  const gradientSettings = useToolStore((s) => s.gradientSettings);
  const retouchSettings = useToolStore((s) => s.retouchSettings);
  const penSettings = useToolStore((s) => s.penSettings);
  const primaryColor = useToolStore((s) => s.primaryColor);
  const secondaryColor = useToolStore((s) => s.secondaryColor);

  const dimensions = useDocumentStore((s) => s.dimensions);
  const colorMode = useDocumentStore((s) => s.colorMode);
  const hasOpenDocument = useDocumentStore(selectHasOpenDocument);
  const perspectiveRuler = useDocumentStore((s) => s.perspectiveRuler);
  const straightRuler = useDocumentStore((s) => s.straightRuler);
  const activeLockedAxis = useDocumentStore((s) => s.activeLockedAxis);
  const softProofSettings = useDocumentStore((s) => s.softProofSettings);
  const valueCheckEnabled = useDocumentStore((s) => s.valueCheckEnabled);

  const showCheckerboard = useUiStore((s) => s.appSettings.showCheckerboard);
  const showCanvasShadow = useUiStore((s) => s.appSettings.showCanvasShadow);
  const showCursorCoordinates = useUiStore((s) => s.appSettings.showCursorCoordinates);
  const showPressureInStatusBar = useUiStore((s) => s.appSettings.showPressureInStatusBar);
  const is3DLayerOpen = useUiStore((s) => s.is3DLayerOpen);
  const initial3DFile = useUiStore((s) => s.initial3DFile);

  const handleClose3DLayer = useCallback(() => {
    uiStoreActions.set3DLayerOpen(false, null);
    const prevTool = use3DStore.getState().previousToolBefore3D;
    store3DActions.resetSceneMeta();
    if (useToolStore.getState().tool === '3d') {
      toolStoreActions.selectTool((prevTool as import('../types/editor').ToolType) || 'brush');
    }
  }, []);

  const handleUpdateTransformSession = useCallback(
    (updater: (prev: TransformSession) => TransformSession) => {
      props.setTransformSession((prev) => (prev ? updater(prev) : null));
    },
    [props.setTransformSession]
  );

  const handleUpdateTextSettings = useCallback(
    (updater: (prev: TextPlacementSession['settings']) => TextPlacementSession['settings']) => {
      props.setTextSession((prev) => {
        if (!prev) return null;
        const nextSettings = updater(prev.settings);
        const prevStyle = extractPersistableTextStyle(prev.settings);
        const nextStyle = extractPersistableTextStyle(nextSettings);
        const styleChanged = (Object.keys(nextStyle) as Array<keyof typeof nextStyle>).some(
          (k) => prevStyle[k] !== nextStyle[k]
        );
        if (styleChanged) {
          toolStoreActions.updateTextSettings(nextStyle);
        }
        return { ...prev, settings: nextSettings };
      });
    },
    [props.setTextSession]
  );

  const editingTextLayerId = props.textSession?.editingLayerId ?? null;
  const effectiveCanvasLayerVisibility = useCallback(
    (layer: LayerItem) => {
      if (editingTextLayerId && layer.id === editingTextLayerId) return false;
      return props.isLayerEffectivelyVisible(layer);
    },
    [editingTextLayerId, props.isLayerEffectivelyVisible]
  );

  const handleMoveTextSession = useCallback(
    (newX: number, newY: number) => {
      props.setTextSession((prev) => (prev ? { ...prev, x: newX, y: newY } : null));
    },
    [props.setTextSession]
  );

  return (
    <CanvasArea
      viewportRef={props.viewportRef}
      onViewportReady={props.onViewportReady}
      dimensions={dimensions}
      brushSettings={brushSettings}
      onUpdateBrushSettings={toolStoreActions.updateBrushSettings}
      zoom={props.zoom}
      pan={props.pan}
      rotation={props.rotation}
      flipX={props.flipX}
      flipY={props.flipY}
      navigation={props.navigation}
      isSpaceDown={props.isSpaceDown}
      isShiftDown={props.isShiftDown}
      isCtrlDown={props.isCtrlDown}
      isAltDown={props.isAltDown}
      heldModifierAction={props.heldModifierAction}
      isRotateModifier={props.isRotateModifier}
      isPanning={props.isPanning}
      isRotating={props.isRotating}
      isZoomDragging={props.isZoomDragging}
      onStartPan={props.startPan}
      onStartRotate={props.startRotate}
      onStartZoomDrag={props.startZoomDrag}
      onSampleColor={props.onSampleColor}
      onUndo={props.onUndo}
      onRedo={props.onRedo}
      onFlipHorizontal={props.onFlipHorizontal}
      onResetZoom={props.onResetZoom}
      commandHandlers={props.commandHandlers}
      isHovering={props.isHovering}
      cursorPos={props.cursorPos}
      onPointerDown={props.onPointerDown}
      onPointerMove={props.onPointerMove}
      onPointerUp={props.onPointerUp}
      onPointerEnter={props.onPointerEnter}
      onPointerLeave={props.onPointerLeave}
      layers={props.layers}
      activeLayerId={props.activeLayerId}
      colorMode={colorMode}
      getEffectiveOpacity={props.getEffectiveOpacity}
      isLayerEffectivelyVisible={effectiveCanvasLayerVisibility}
      interactionRef={props.interactionRef}
      showCheckerboard={showCheckerboard}
      showCanvasShadow={showCanvasShadow}
      showCursorCoordinates={showCursorCoordinates}
      showPressureInStatusBar={showPressureInStatusBar}
      hasOpenDocument={hasOpenDocument}
      peers={props.peers}
      peerCursorStore={props.peerCursorStore}
      activePings={props.activePings}
      tool={tool}
      fillSettings={fillSettings}
      onUpdateFillSettings={toolStoreActions.updateFillSettings}
      liquifySettings={liquifySettings}
      onUpdateLiquifySettings={toolStoreActions.updateLiquifySettings}
      gradientSettings={gradientSettings}
      retouchSettings={retouchSettings}
      onUpdateRetouchSettings={toolStoreActions.updateRetouchSettings}
      penSettings={penSettings}
      primaryColor={primaryColor}
      onSwapColors={swapColors}
      selection={props.selection}
      onDeselect={props.onDeselect}
      onTransformSelection={props.onTransformSelection}
      onFillScreentone={props.onFillScreentone}
      onFillColor={props.onFillColor}
      onClearSelection={props.onClearSelection}
      onDeleteOutsideSelection={props.onDeleteOutsideSelection}
      onCutSelection={props.onCutSelection}
      onCopySelection={props.onCopySelection}
      onPasteSelection={props.onPasteSelection}
      onMoveSelectionToNewLayer={props.onMoveSelectionToNewLayer}
      onInvertSelection={props.onInvertSelection}
      onExpandSelection={props.onExpandSelection}
      onContractSelection={props.onContractSelection}
      onFeatherSelection={props.onFeatherSelection}
      transformSession={props.transformSession}
      onUpdateTransformSession={handleUpdateTransformSession}
      onApplyTransform={props.onApplyTransform}
      onCancelTransform={props.onCancelTransform}
      textSession={props.textSession}
      onUpdateTextSettings={handleUpdateTextSettings}
      onMoveTextSession={handleMoveTextSession}
      onConfirmText={props.onConfirmText}
      onCancelText={props.onCancelText}
      onDeleteText={props.onDeleteText}
      textDragPreview={props.textDragPreview}
      perspectiveRuler={hasOpenDocument ? perspectiveRuler : null}
      onUpdatePerspectiveRuler={documentStoreActions.setPerspectiveRuler}
      onChangeLayerRulers={hasOpenDocument ? props.onChangeLayerRulers : undefined}
      straightRuler={hasOpenDocument ? straightRuler : null}
      onUpdateStraightRuler={documentStoreActions.setStraightRuler}
      activeLockedAxis={activeLockedAxis}
      is3DLayerOpen={is3DLayerOpen}
      initial3DFile={initial3DFile}
      onClose3DLayer={handleClose3DLayer}
      onInsertRasterLayer={props.onInsertRasterLayer}
      frameDragPreview={props.frameDragPreview}
      frameEditOverlay={props.frameEditOverlay}
      shapeDragPreview={props.shapeDragPreview}
      quickShapePreview={props.quickShapePreview}
      lassoFillPreview={props.lassoFillPreview}
      fillAreaPreview={props.fillAreaPreview}
      gradientDragPreview={props.gradientDragPreview}
      gradientMesh={props.gradientMesh}
      gradientMeshMarqueeRect={props.gradientMeshMarqueeRect}
      isRotatingGradientMesh={props.isRotatingGradientMesh}
      onApplyGradientMesh={props.onApplyGradientMesh}
      onCancelGradientMesh={props.onCancelGradientMesh}
      onStartRotateGradientMesh={props.onStartRotateGradientMesh}
      cloneSourceIndicator={props.cloneSourceIndicator}
      penSession={props.penSession}
      onCommitPenPath={props.onCommitPenPath}
      onCancelPenPath={props.onCancelPenPath}
      onToggleClosePenPath={props.onToggleClosePenPath}
      secondaryColor={secondaryColor}
      animationTimeline={props.animationTimeline}
      onUpdateAnimationTimeline={props.onUpdateAnimationTimeline}
      onAddAnimationCel={props.onAddAnimationCel}
      onAnimationCelAction={props.onAnimationCelAction}
      onSymbolAction={props.onSymbolAction}
      onCollectCels={props.onCollectCels}
      onAddCelTrack={props.onAddCelTrack}
      onMoveCelToTrack={props.onMoveCelToTrack}
      onMakeCelFromLayers={props.onMakeCelFromLayers}
      onDeleteAnimationCel={props.onDeleteAnimationCel}
      onSelectCelLayer={props.onSelectCelLayer}
      onRenameCelLayer={props.onRenameCelLayer}
      softProofSettings={softProofSettings}
      valueCheckEnabled={valueCheckEnabled}
      isExternalFileDropActive={props.isExternalFileDropActive}
      externalFileDropKind={props.externalFileDropKind}
      onApplyResizeCanvas={props.onApplyResizeCanvas}
    />
  );
});
CanvasAreaContainer.displayName = 'CanvasAreaContainer';

interface StatusBarContainerProps {
  zoom: number;
  rotation: number;
  onResetRotation: () => void;
  onResetZoomTo100?: () => void;
}

/**
 * Isolated store-connected StatusBar wrapper so brush/tool changes only
 * re-render StatusBar without re-rendering AppShell, Header, or Layers.
 */
const StatusBarContainer: React.FC<StatusBarContainerProps> = React.memo(
  ({ zoom, rotation, onResetRotation, onResetZoomTo100 }) => {
    const tool = useToolStore((s) => s.tool);
    const brushSettings = useToolStore((s) => s.brushSettings);
    const dimensions = useDocumentStore((s) => s.dimensions);
    const colorMode = useDocumentStore((s) => s.colorMode);
    const hasOpenDocument = useDocumentStore(selectHasOpenDocument);
    const softProofSettings = useDocumentStore((s) => s.softProofSettings);
    const valueCheckEnabled = useDocumentStore((s) => s.valueCheckEnabled);
    const showCursorCoordinates = useUiStore((s) => s.appSettings.showCursorCoordinates);
    const showPressureInStatusBar = useUiStore((s) => s.appSettings.showPressureInStatusBar);
    const themePreset = useUiStore((s) => s.appSettings.themePreset);
    const statusBarModules = useWorkspaceStore((s) => s.statusBarModules);

    const handleToggleValueCheck = useCallback(() => {
      documentStoreActions.toggleValueCheck();
    }, []);

    return (
      <StatusBar
        tool={tool}
        brushSettings={brushSettings}
        dimensions={dimensions}
        zoom={zoom}
        rotation={rotation}
        onResetRotation={onResetRotation}
        onResetZoomTo100={onResetZoomTo100}
        colorMode={colorMode}
        showCursorCoordinates={showCursorCoordinates}
        showPressureInStatusBar={showPressureInStatusBar}
        modules={statusBarModules}
        hasOpenDocument={hasOpenDocument}
        themePreset={themePreset}
        softProofSettings={softProofSettings}
        valueCheckEnabled={valueCheckEnabled}
        onToggleValueCheck={handleToggleValueCheck}
      />
    );
  }
);
StatusBarContainer.displayName = 'StatusBarContainer';

export interface AppShellProps {
  fileInputRef: React.RefObject<HTMLInputElement | null>;
  pasteFileInputRef: React.RefObject<HTMLInputElement | null>;
  import3DFileInputRef: React.RefObject<HTMLInputElement | null>;
  handleFileInputChange: (e: React.ChangeEvent<HTMLInputElement>) => void;
  handlePasteFileInputChange: (e: React.ChangeEvent<HTMLInputElement>) => void;
  handleImport3DFileInputChange: (e: React.ChangeEvent<HTMLInputElement>) => void;
  // Header props
  canUndo: boolean;
  canRedo: boolean;
  handleUndo: () => void;
  redo: () => void;
  zoom: number;
  zoomIn: () => void;
  zoomOut: () => void;
  resetZoomAndCenter: () => void;
  resetZoomTo100?: () => void;
  rotation: number;
  resetRotation: () => void;
  flipX: boolean;
  flipY: boolean;
  toggleFlipHorizontal: () => void;
  toggleFlipVertical: () => void;
  resetViewFlip: () => void;
  menuSections: MenuSection[];
  handleSelectDocument: (id: string) => void;
  handleCloseDocument: (id: string) => void;
  handleRenameDocument: (id: string, newName: string) => void;
  handleSave: () => void;
  handleSaveIncremental?: () => void;
  handleSaveAs: () => void;
  handleClearActiveLayer: () => void;
  handleMergeDown: (targetLayerId?: string) => void;
  isCollabConnected: boolean;
  isCollabReconnecting?: boolean;
  collabPeerCount: number;
  onOpenCollabModal: () => void;
  collabRoomOverlayProps?: CollabRoomOverlayProps;
  // Welcome props
  handleTriggerOpenFile: () => void;
  handleSelectWelcomeDocument: (doc: RecentDocument) => void;
  handleCreateNewCanvas?: (options: NewCanvasOptions) => void;
  showToast: (msg: string) => void;
  // Canvas & Drawing props
  canvasProps: CanvasAreaContainerProps;
  // RightSidebar props
  historyList: HistoryItemMeta[];
  historyIndex: number;
  jumpToHistoryIndex: (index: number) => void;
  layers: LayerItem[];
  activeLayerId: string;
  selectedLayerIds: string[];
  setActiveLayerId: (id: string) => void;
  toggleLayerSelection: (id: string, isShift: boolean, isCtrl: boolean) => void;
  handleGroupSelectedLayers: () => void;
  handleUngroupSelectedLayers?: (folderId?: string) => void;
  handleMakeCelFromLayers: () => void;
  handleCopyLayers: () => void;
  handlePasteLayers: () => void;
  handleDeleteSelectedLayers: () => void;
  handleAddLayer: (type?: 'raster' | 'folder' | 'vector') => void;
  duplicateLayer: (id: string) => void;
  handleDeleteLayer: (id: string) => void;
  handleToggleVisibility: (id: string) => void;
  soloLayerId?: string | null;
  handleSoloLayer?: (id: string) => void;
  handleExitSoloLayer?: () => void;
  setLayerColorLabel?: (id: string, colorLabel: LayerColorLabel) => void;
  setBackgroundColor?: (id: string, color: string) => void;
  handleSetOpacity: (id: string, opacity: number) => void;
  setBlendMode: (id: string, blendMode: BlendMode, options?: { preview?: boolean }) => void;
  toggleLock: (id: string) => void;
  toggleOwnerLock?: (id: string) => void;
  toggleAlphaLock: (id: string) => void;
  toggleClipping: (id: string) => void;
  toggleCollapse: (id: string) => void;
  handleRenameLayer: (id: string, name: string) => void;
  moveLayer: (id: string, direction: 'up' | 'down') => void;
  moveLayerToFolder: (id: string, targetFolderId: string | null) => void;
  reorderLayers: (draggedId: string, targetId: string, position: 'above' | 'below' | 'inside') => void;
  handleToggleReferenceLayer: (id: string) => void;
  toggleTone: (id: string) => void;
  setToneSettings: (id: string, patch: ToneLayerSettings, isPreview?: boolean) => void;
  toggleLayerColor: (id: string) => void;
  updateLayerStyles?: (id: string, styles: LayerStyles) => void;
  setLayerColor: (id: string, color: string) => void;
  setLayerSubColor: (id: string, color: string) => void;
  setLayerExpressionColor: (id: string, mode: ExpressionColor) => void;
  setLayerMonoThreshold: (id: string, threshold: number) => void;
  setLayerMonoExpressMode: (id: string, expressBlack: boolean, expressWhite: boolean) => void;
  handleApplyExpressionColor: (id: string) => void;
  handleApplyLayerColor: (id: string) => void;
  addLayerMask: (layerId: string, options?: { invert?: boolean }) => void;
  removeLayerMask: (layerId: string, apply?: boolean) => void;
  toggleLayerMask: (layerId: string) => void;
  toggleMaskLinked: (layerId: string) => void;
  handleOpenAdjustmentModal: (
    layerId?: string,
    initialType?: AdjustmentType
  ) => void;
  handleOpenLayerStylesModal: (layerId?: string) => void;
  onEditVectorLayer?: (layer: LayerItem) => void;
  onRasterizeLayer?: (layerId: string) => void;
  onMergeFolder?: (folderId: string) => void;
  onSelectLayerPixels?: (
    layerId: string,
    mode: 'replace' | 'add' | 'subtract' | 'intersect',
    target?: 'layer' | 'mask'
  ) => void;
  onPlayAutoAction?: (action: AutoAction) => void;
  externalFileDropTarget?: ExternalFileDropTarget | null;
  children?: React.ReactNode;
}

export const AppShell: React.FC<AppShellProps> = React.memo(
  ({
    fileInputRef,
    pasteFileInputRef,
    import3DFileInputRef,
    handleFileInputChange,
    handlePasteFileInputChange,
    handleImport3DFileInputChange,
    canUndo,
    canRedo,
    handleUndo,
    redo,
    zoom,
    zoomIn,
    zoomOut,
    resetZoomAndCenter,
    resetZoomTo100,
    rotation,
    resetRotation,
    flipX,
    flipY,
    toggleFlipHorizontal,
    toggleFlipVertical,
    resetViewFlip,
    menuSections,
    handleSelectDocument,
    handleCloseDocument,
    handleRenameDocument,
    handleSave,
    handleSaveIncremental,
    handleSaveAs,
    handleClearActiveLayer,
    handleMergeDown,
    isCollabConnected,
    isCollabReconnecting,
    collabPeerCount,
    onOpenCollabModal,
    collabRoomOverlayProps,
    handleTriggerOpenFile,
    handleSelectWelcomeDocument,
    handleCreateNewCanvas,
    showToast,
    canvasProps,
    historyList,
    historyIndex,
    jumpToHistoryIndex,
    layers,
    activeLayerId,
    selectedLayerIds,
    setActiveLayerId,
    toggleLayerSelection,
    handleGroupSelectedLayers,
    handleUngroupSelectedLayers,
    handleMakeCelFromLayers,
    handleCopyLayers,
    handlePasteLayers,
    handleDeleteSelectedLayers,
    handleAddLayer,
    duplicateLayer,
    handleDeleteLayer,
    handleToggleVisibility,
    soloLayerId = null,
    handleSoloLayer,
    handleExitSoloLayer,
    setLayerColorLabel,
    setBackgroundColor,
    handleSetOpacity,
    setBlendMode,
    toggleLock,
    toggleOwnerLock,
    toggleAlphaLock,
    toggleClipping,
    toggleCollapse,
    handleRenameLayer,
    moveLayer,
    moveLayerToFolder,
    reorderLayers,
    handleToggleReferenceLayer,
    toggleTone,
    setToneSettings,
    toggleLayerColor,
    updateLayerStyles,
    setLayerColor,
    setLayerSubColor,
    setLayerExpressionColor,
    setLayerMonoThreshold,
    setLayerMonoExpressMode,
    handleApplyExpressionColor,
    handleApplyLayerColor,
    addLayerMask,
    removeLayerMask,
    toggleLayerMask,
    toggleMaskLinked,
    handleOpenAdjustmentModal,
    handleOpenLayerStylesModal,
    onEditVectorLayer,
    onRasterizeLayer,
    onMergeFolder,
    onSelectLayerPixels,
    onPlayAutoAction,
    externalFileDropTarget = null,
    children,
  }) => {
    const { t } = useI18n();
    const dimensions = useDocumentStore((s) => s.dimensions);
    const colorMode = useDocumentStore((s) => s.colorMode);
    const documents = useDocumentStore((s) => s.documents);
    const activeDocumentId = useDocumentStore((s) => s.activeDocumentId);
    const hasOpenDocument = useDocumentStore(selectHasOpenDocument);
    const softProofSettings = useDocumentStore((s) => s.softProofSettings);
    const valueCheckEnabled = useDocumentStore((s) => s.valueCheckEnabled);
    const activeEditTarget = useDocumentStore((s) => s.activeEditTarget);

    const appView = useUiStore((s) => s.appView);
    const modernAccent = useUiStore((s) => s.appSettings.modernAccent || 'neutral');
    const themePreset = useUiStore((s) => s.appSettings.themePreset);
    const interfaceScale = useUiStore(
      (s) => s.appSettings.interfaceScale ?? DEFAULT_INTERFACE_SCALE
    );
    const showCheckerboard = useUiStore((s) => s.appSettings.showCheckerboard);
    const isAppearanceStudioOpen = useUiStore((s) => s.isAppearanceStudioOpen);
    const isSearchCommandsOpen = useUiStore((s) => s.isSearchCommandsOpen);
    const searchCommandsShortcutOverride = useUiStore(
      (s) => s.appSettings.shortcuts['app.searchCommands']
    );
    const searchCommandsShortcut = useMemo(
      () =>
        resolveCompactCommandShortcut(
          'app.searchCommands',
          searchCommandsShortcutOverride !== undefined
            ? { 'app.searchCommands': searchCommandsShortcutOverride }
            : undefined
        ),
      [searchCommandsShortcutOverride]
    );
    const showStatusBar = useWorkspaceStore((s) => s.showStatusBar);
    const showDocumentTabs = useWorkspaceStore((s) => s.showDocumentTabs);
    const palettesHidden = useWorkspaceStore((s) => s.palettesHidden);
    const hideHeaderInFocus = useWorkspaceStore((s) => s.focusHud.hideHeaderInFocus);

    const isFocusModeActive = palettesHidden && hasOpenDocument && appView === 'workspace';
    const hideHeaderNow = isFocusModeActive && hideHeaderInFocus;

    useEffect(() => {
      void applyInterfaceScale(interfaceScale);
    }, [interfaceScale]);

    // Failsafe: whenever WelcomeScreen is visible (`appView !== 'workspace'` or `!hasOpenDocument`),
    // strictly hide the Windows DirectComposition canvas visual and restore opaque WebView2 background.
    useEffect(() => {
      if (hasOpenDocument && appView === 'workspace') return;
      if (typeof document !== 'undefined' && document.documentElement) {
        if (typeof document.documentElement.removeAttribute === 'function') {
          document.documentElement.removeAttribute('data-native-canvas');
        } else if (document.documentElement.dataset) {
          delete document.documentElement.dataset.nativeCanvas;
        }
      }
      if (isNativeCanvasActive()) {
        void setNativeViewport({
          xPx: 0,
          yPx: 0,
          widthPx: 0,
          heightPx: 0,
          dpr: getEffectivePhysicalDpr(),
          visible: false,
        });
      }
    }, [hasOpenDocument, appView]);

    const handleToggleFocusMode = useCallback(() => {
      workspaceStoreActions.togglePalettesHidden();
    }, []);

    const pagesProps = useMemo(
      () => ({ onOpenFile: handleTriggerOpenFile }),
      [handleTriggerOpenFile]
    );

    const handleOpenNewCanvas = useCallback(() => {
      uiStoreActions.setNewCanvasModalOpen(true);
    }, []);

    const handleToggleAppearanceStudio = useCallback(() => {
      uiStoreActions.toggleAppearanceStudio();
    }, []);

    const handleOpenSettings = useCallback(() => {
      uiStoreActions.setSettingsModalOpen(true);
    }, []);

    const handleToggleSearchCommands = useCallback(() => {
      uiStoreActions.toggleSearchCommands();
    }, []);

    const handleOpen3DLayer = useCallback(() => {
      toolStoreActions.selectTool('3d');
      uiStoreActions.set3DLayerOpen(true);
    }, []);

    const handleSelectAppView = useCallback(
      (view: 'home' | 'workspace') => {
        uiStoreActions.setAppView(view);
      },
      []
    );

    const handleToggleTransparentColor = useCallback(() => {
      const next = toolStoreActions.toggleTransparentColor();
      showToast(next ? t('Transparent ink mode active') : t('Color ink mode active'));
    }, [showToast, t]);

    const handleSwapColors = useCallback(() => {
      toolStoreActions.swapColors(colorMode);
    }, [colorMode]);

    const handleNewRasterLayer = useCallback(() => {
      handleAddLayer('raster');
    }, [handleAddLayer]);

    const handleDuplicateActiveLayer = useCallback(() => {
      if (activeLayerId) duplicateLayer(activeLayerId);
    }, [activeLayerId, duplicateLayer]);

    const handleZoomActualSize = useCallback(() => {
      if (resetZoomTo100) {
        resetZoomTo100();
      } else {
        canvasProps.navigation.setZoomLive?.(1.0, true);
      }
    }, [resetZoomTo100, canvasProps.navigation]);

    const handleToggleValueCheck = useCallback(() => {
      documentStoreActions.toggleValueCheck();
    }, []);

    // Global touch gesture controller for palettes (2-finger palette tap, 3-finger navigator tap,
    // Limit Touch Operation on palettes, and touch-triggered Clear Layer).
    useTouchPaletteController({
      onUndo: handleUndo,
      onRedo: redo,
      onResetZoom: resetZoomAndCenter,
      onZoomActualSize: handleZoomActualSize,
      onResetRotation: resetRotation,
      onResetViewFlip: resetViewFlip,
      onFlipHorizontal: toggleFlipHorizontal,
      onFlipVertical: toggleFlipVertical,
      onClearLayer: handleClearActiveLayer,
    });

    const commandHandlers = useMemo<WorkspaceCommandHandlers>(
      () => ({
        canUndo: hasOpenDocument && canUndo,
        canRedo: hasOpenDocument && canRedo,
        onUndo: handleUndo,
        onRedo: redo,
        onSave: handleSave,
        onSaveIncremental: handleSaveIncremental,
        onSaveAs: handleSaveAs,
        onNewLayer: handleNewRasterLayer,
        onDuplicateLayer: handleDuplicateActiveLayer,
        onClearLayer: handleClearActiveLayer,
        onMergeDown: handleMergeDown,
        onFlipHorizontal: toggleFlipHorizontal,
        onFlipVertical: toggleFlipVertical,
        flipX,
        flipY,
        onToggleValueCheck: handleToggleValueCheck,
        valueCheckEnabled,
        onResetZoom: resetZoomAndCenter,
        onResetZoomTo100: handleZoomActualSize,
        onResetRotation: resetRotation,
        onTransform: canvasProps.onTransformSelection,
        onDeselect: canvasProps.onDeselect,
        onSwapColors: handleSwapColors,
        onToggleTransparentColor: handleToggleTransparentColor,
        hasOpenDocument,
      }),
      [
        hasOpenDocument,
        canUndo,
        canRedo,
        handleUndo,
        redo,
        handleSave,
        handleSaveIncremental,
        handleSaveAs,
        handleNewRasterLayer,
        handleDuplicateActiveLayer,
        handleClearActiveLayer,
        handleMergeDown,
        toggleFlipHorizontal,
        toggleFlipVertical,
        flipX,
        flipY,
        handleToggleValueCheck,
        valueCheckEnabled,
        resetZoomAndCenter,
        handleZoomActualSize,
        resetRotation,
        canvasProps.onTransformSelection,
        canvasProps.onDeselect,
        handleSwapColors,
        handleToggleTransparentColor,
      ]
    );

    const handleRotateLeft = useCallback(() => {
      canvasProps.navigation.rotateBy?.(-15);
    }, [canvasProps.navigation]);

    const handleRotateRight = useCallback(() => {
      canvasProps.navigation.rotateBy?.(15);
    }, [canvasProps.navigation]);

    const studio3DProps = useMemo(
      () => ({
        hasOpenDocument,
        dimensions,
        onInsertRasterLayer: canvasProps.onInsertRasterLayer,
        showToast,
      }),
      [canvasProps.onInsertRasterLayer, dimensions, hasOpenDocument, showToast]
    );

    const navigatorProps = useMemo(
      () => ({
        viewportRef: canvasProps.viewportRef,
        navigation: canvasProps.navigation,
        dimensions,
        layers: canvasProps.layers,
        showCheckerboard,
        zoom,
        rotation,
        flipX,
        flipY,
        activeLayerId: canvasProps.activeLayerId,
        onZoomIn: zoomIn,
        onZoomOut: zoomOut,
        onFitToScreen: resetZoomAndCenter,
        onZoomActualSize: handleZoomActualSize,
        onRotateLeft: handleRotateLeft,
        onRotateRight: handleRotateRight,
        onResetRotation: resetRotation,
        onToggleFlipHorizontal: toggleFlipHorizontal,
        onToggleFlipVertical: toggleFlipVertical,
      }),
      [
        canvasProps.viewportRef,
        canvasProps.navigation,
        canvasProps.layers,
        canvasProps.activeLayerId,
        dimensions,
        showCheckerboard,
        zoom,
        rotation,
        flipX,
        flipY,
        zoomIn,
        zoomOut,
        resetZoomAndCenter,
        handleZoomActualSize,
        handleRotateLeft,
        handleRotateRight,
        resetRotation,
        toggleFlipHorizontal,
        toggleFlipVertical,
      ]
    );

    const layerSidebarProps = useMemo(
      () => ({
        hasOpenDocument,
        onNewCanvas: handleOpenNewCanvas,
        onOpenFile: handleTriggerOpenFile,
        colorMode,
        historyList: hasOpenDocument ? historyList : [],
        historyIndex: hasOpenDocument ? historyIndex : -1,
        onJumpToHistory: jumpToHistoryIndex,
        canUndo: hasOpenDocument && canUndo,
        canRedo: hasOpenDocument && canRedo,
        onUndo: handleUndo,
        onRedo: redo,
        layers: hasOpenDocument ? layers : [],
        activeLayerId: hasOpenDocument ? activeLayerId : '',
        selectedLayerIds: hasOpenDocument ? selectedLayerIds : [],
        onSelectLayer: setActiveLayerId,
        onToggleLayerSelection: toggleLayerSelection,
        onGroupSelectedLayers: handleGroupSelectedLayers,
        onUngroupLayers: handleUngroupSelectedLayers,
        onMakeCelFromLayers: hasOpenDocument ? handleMakeCelFromLayers : undefined,
        onCopyLayers: hasOpenDocument ? handleCopyLayers : undefined,
        onPasteLayers: hasOpenDocument ? handlePasteLayers : undefined,
        onDeleteSelectedLayers: handleDeleteSelectedLayers,
        onAddLayer: handleAddLayer,
        onOpen3DLayer: hasOpenDocument ? handleOpen3DLayer : undefined,
        onDuplicateLayer: duplicateLayer,
        onDeleteLayer: handleDeleteLayer,
        onToggleVisibility: handleToggleVisibility,
        soloLayerId,
        onSoloLayer: handleSoloLayer,
        onExitSoloLayer: handleExitSoloLayer,
        onSetLayerColorLabel: setLayerColorLabel,
        onSetBackgroundColor: setBackgroundColor,
        onSetOpacity: handleSetOpacity,
        onSetBlendMode: setBlendMode,
        onToggleLock: toggleLock,
        onToggleOwnerLock: toggleOwnerLock,
        isCollabActive: Boolean(isCollabConnected || isCollabReconnecting),
        onToggleAlphaLock: toggleAlphaLock,
        onToggleClipping: toggleClipping,
        onToggleCollapse: toggleCollapse,
        onRenameLayer: handleRenameLayer,
        onMoveLayer: moveLayer,
        onMoveLayerToFolder: moveLayerToFolder,
        onReorderLayers: reorderLayers,
        onToggleReferenceLayer: handleToggleReferenceLayer,
        onToggleTone: toggleTone,
        onSetToneSettings: setToneSettings,
        onCreateToneLayer: canvasProps.onFillScreentone,
        onToggleLayerColor: toggleLayerColor,
        onUpdateLayerStyles: updateLayerStyles,
        onSetLayerColor: setLayerColor,
        onSetLayerSubColor: setLayerSubColor,
        onSetLayerExpressionColor: setLayerExpressionColor,
        onSetLayerMonoThreshold: setLayerMonoThreshold,
        onSetLayerMonoExpressMode: setLayerMonoExpressMode,
        onApplyExpressionColor: handleApplyExpressionColor,
        onApplyLayerColor: handleApplyLayerColor,
        activeEditTarget,
        onSelectEditTarget: documentStoreActions.setActiveEditTarget,
        onAddLayerMask: addLayerMask,
        onRemoveLayerMask: removeLayerMask,
        onToggleLayerMask: toggleLayerMask,
        onToggleMaskLinked: toggleMaskLinked,
        onOpenAdjustmentModal: handleOpenAdjustmentModal,
        onOpenLayerStylesModal: handleOpenLayerStylesModal,
        onEditVectorLayer,
        onRasterizeLayer,
        onMergeFolder,
        onMergeDown: handleMergeDown,
        onSelectLayerPixels,
        onTransformLayer: canvasProps.onTransformSelection,
        externalFileDropIndicator:
          externalFileDropTarget?.zone === 'layers'
            ? {
                active: true,
                targetLayerId: externalFileDropTarget.targetLayerId,
                position: externalFileDropTarget.position,
              }
            : null,
      }),
      [
        hasOpenDocument,
        handleOpenNewCanvas,
        handleTriggerOpenFile,
        colorMode,
        historyList,
        historyIndex,
        jumpToHistoryIndex,
        canUndo,
        canRedo,
        handleUndo,
        redo,
        layers,
        activeLayerId,
        selectedLayerIds,
        setActiveLayerId,
        toggleLayerSelection,
        handleGroupSelectedLayers,
        handleUngroupSelectedLayers,
        handleMakeCelFromLayers,
        handleCopyLayers,
        handlePasteLayers,
        handleDeleteSelectedLayers,
        handleAddLayer,
        handleOpen3DLayer,
        duplicateLayer,
        handleDeleteLayer,
        handleToggleVisibility,
        soloLayerId,
        handleSoloLayer,
        handleExitSoloLayer,
        setLayerColorLabel,
        setBackgroundColor,
        handleSetOpacity,
        setBlendMode,
        toggleLock,
        toggleOwnerLock,
        isCollabConnected,
        isCollabReconnecting,
        toggleAlphaLock,
        toggleClipping,
        toggleCollapse,
        handleRenameLayer,
        moveLayer,
        moveLayerToFolder,
        reorderLayers,
        handleToggleReferenceLayer,
        toggleTone,
        setToneSettings,
        canvasProps.onFillScreentone,
        toggleLayerColor,
        updateLayerStyles,
        setLayerColor,
        setLayerSubColor,
        setLayerExpressionColor,
        setLayerMonoThreshold,
        setLayerMonoExpressMode,
        handleApplyExpressionColor,
        handleApplyLayerColor,
        activeEditTarget,
        addLayerMask,
        removeLayerMask,
        toggleLayerMask,
        toggleMaskLinked,
        handleOpenAdjustmentModal,
        handleOpenLayerStylesModal,
        onEditVectorLayer,
        onRasterizeLayer,
        onMergeFolder,
        handleMergeDown,
        onSelectLayerPixels,
        canvasProps.onTransformSelection,
        externalFileDropTarget,
      ]
    );

    const isTransformActive = Boolean(canvasProps.transformSession?.active);
    const lastTransformBlockedToastRef = useRef<number>(0);

    const handleTransformBlockedInteraction = useCallback(() => {
      const now = Date.now();
      if (now - lastTransformBlockedToastRef.current > 350) {
        lastTransformBlockedToastRef.current = now;
        showToast(t('Finish or cancel the current transform first'));
      }
      if (typeof window !== 'undefined') {
        window.dispatchEvent(new CustomEvent('ink:transform-attention'));
      }
    }, [showToast, t]);

    const handleBlockedBarEvent = useCallback(
      (e: React.SyntheticEvent) => {
        if (!isTransformActive) return;
        e.preventDefault();
        e.stopPropagation();
        handleTransformBlockedInteraction();
      },
      [isTransformActive, handleTransformBlockedInteraction]
    );

    const autoActionProps = useMemo(
      () =>
        onPlayAutoAction
          ? {
              hasOpenDocument,
              onPlayAction: onPlayAutoAction,
              showToast,
            }
          : undefined,
      [hasOpenDocument, onPlayAutoAction, showToast]
    );

    return (
      <div
        className="flex flex-col w-full h-full overflow-hidden bg-ui-void text-ui-primary font-ui-sans gap-px app-root-container"
        data-theme={themePreset}
        data-accent={modernAccent}
        data-focus-mode={String(isFocusModeActive)}
      >
        {/* Hidden File Inputs */}
        <input
          ref={fileInputRef}
          type="file"
          accept={OPEN_FILE_ACCEPT}
          onChange={handleFileInputChange}
          className="hidden"
        />
        <input
          ref={pasteFileInputRef}
          type="file"
          accept={LAYER_FILE_ACCEPT}
          onChange={handlePasteFileInputChange}
          className="hidden"
        />
        <input
          ref={import3DFileInputRef}
          type="file"
          accept={STAGE_FILE_ACCEPT}
          onChange={handleImport3DFileInputChange}
          className="hidden"
        />

        <AppearanceRootSync />
        <LinuxWindowIntegration />
        <MacNativeMenuSync
          menuSections={menuSections}
          isTransformActive={isTransformActive}
          onTransformBlocked={handleTransformBlockedInteraction}
        />

        {/* Consolidated Single Slim 36px Header Bar (retracted in Focus Mode when hideHeaderInFocus is on) */}
        {!hideHeaderNow && (
          <Header
            canUndo={hasOpenDocument && canUndo}
            canRedo={hasOpenDocument && canRedo}
            onUndo={handleUndo}
            onRedo={redo}
            zoom={zoom}
            onZoomIn={zoomIn}
            onZoomOut={zoomOut}
            onResetZoom={resetZoomAndCenter}
            rotation={rotation}
            onResetRotation={resetRotation}
            flipX={flipX}
            flipY={flipY}
            onToggleFlipHorizontal={toggleFlipHorizontal}
            onToggleFlipVertical={toggleFlipVertical}
            onResetViewFlip={resetViewFlip}
            valueCheckEnabled={valueCheckEnabled}
            onToggleValueCheck={handleToggleValueCheck}
            dimensions={dimensions}
            colorMode={colorMode}
            menuSections={menuSections}
            hasOpenDocument={hasOpenDocument}
            documents={documents}
            activeDocumentId={activeDocumentId}
            onSelectDocument={handleSelectDocument}
            onCloseDocument={handleCloseDocument}
            onNewDocument={handleOpenNewCanvas}
            onRenameDocument={handleRenameDocument}
            commandHandlers={commandHandlers}
            isCollabConnected={isCollabConnected}
            isCollabReconnecting={isCollabReconnecting}
            collabPeerCount={collabPeerCount}
            onOpenCollabModal={onOpenCollabModal}
            isFocusMode={isFocusModeActive}
            onToggleFocusMode={handleToggleFocusMode}
            isAppearanceStudioOpen={isAppearanceStudioOpen}
            onToggleAppearanceStudio={handleToggleAppearanceStudio}
            onOpenSettings={handleOpenSettings}
            isSearchCommandsOpen={isSearchCommandsOpen}
            onToggleSearchCommands={handleToggleSearchCommands}
            searchCommandsShortcut={searchCommandsShortcut}
            themePreset={themePreset}
            softProofSettings={softProofSettings}
            appView={appView}
            onSelectAppView={handleSelectAppView}
            isTransformActive={isTransformActive}
            onTransformBlocked={handleTransformBlockedInteraction}
          />
        )}

        {/* Optional Single-Row Contextual Tool Options Bar (retracted in Focus Mode) */}
        {hasOpenDocument && appView === 'workspace' && !palettesHidden && (
          <ToolOptionsBar
            onDeselect={canvasProps.onDeselect}
            onTransformSelection={canvasProps.onTransformSelection}
            onInvertSelection={canvasProps.onInvertSelection}
            onExpandSelection={canvasProps.onExpandSelection}
            onContractSelection={canvasProps.onContractSelection}
            onFeatherSelection={canvasProps.onFeatherSelection}
            onFlipHorizontal={toggleFlipHorizontal}
            onFlipVertical={toggleFlipVertical}
            onResetRotation={resetRotation}
            isTransformActive={isTransformActive}
            onApplyTransform={canvasProps.onApplyTransform}
            onCancelTransform={canvasProps.onCancelTransform}
          />
        )}

        {/* Main Workspace */}
        <div
          data-chrome-workspace-frame="true"
          className="flex flex-1 min-h-0 overflow-hidden relative gap-px bg-ui-void"
        >
          {appView === 'workspace' && !hasOpenDocument ? (
            <EmptyWorkspace onNewDocument={handleOpenNewCanvas} onOpenFile={handleTriggerOpenFile} />
          ) : !hasOpenDocument || appView === 'home' ? (
            <WelcomeScreen
              onNewDocument={handleOpenNewCanvas}
              onCreateQuickCanvas={handleCreateNewCanvas}
              onOpenFile={handleTriggerOpenFile}
              onSelectRecentDocument={handleSelectWelcomeDocument}
              showToast={showToast}
              themePreset={themePreset}
            />
          ) : (
            <DockWorkspace
              themePreset={themePreset}
              colorMode={colorMode}
              commandHandlers={commandHandlers}
              menuSections={menuSections}
              onDeselect={canvasProps.onDeselect}
              onTransformSelection={canvasProps.onTransformSelection}
              onClearSelection={canvasProps.onClearSelection}
              onDeleteOutsideSelection={canvasProps.onDeleteOutsideSelection}
              onCutSelection={canvasProps.onCutSelection}
              onCopySelection={canvasProps.onCopySelection}
              onPasteSelection={canvasProps.onPasteSelection}
              onMoveSelectionToNewLayer={canvasProps.onMoveSelectionToNewLayer}
              onExpandSelection={canvasProps.onExpandSelection}
              onContractSelection={canvasProps.onContractSelection}
              onFeatherSelection={canvasProps.onFeatherSelection}
              onInvertSelection={canvasProps.onInvertSelection}
              onToggleTransparentColor={handleToggleTransparentColor}
              layerSidebarProps={layerSidebarProps}
              navigatorProps={navigatorProps}
              studio3DProps={studio3DProps}
              autoActionProps={autoActionProps}
              pagesProps={pagesProps}
              isTransformActive={isTransformActive}
              onTransformBlocked={handleTransformBlockedInteraction}
              statusBar={
                showStatusBar && !palettesHidden ? (
                  <div
                    aria-disabled={isTransformActive || undefined}
                    onPointerDownCapture={isTransformActive ? handleBlockedBarEvent : undefined}
                    onClickCapture={isTransformActive ? handleBlockedBarEvent : undefined}
                    className={`transition-opacity ${
                      isTransformActive ? 'opacity-45 cursor-not-allowed' : ''
                    }`}
                  >
                    <StatusBarContainer
                      zoom={zoom}
                      rotation={rotation}
                      onResetRotation={resetRotation}
                      onResetZoomTo100={handleZoomActualSize}
                    />
                  </div>
                ) : null
              }
            >
              {showDocumentTabs && !palettesHidden && (
                <div
                  aria-disabled={isTransformActive || undefined}
                  onPointerDownCapture={isTransformActive ? handleBlockedBarEvent : undefined}
                  onClickCapture={isTransformActive ? handleBlockedBarEvent : undefined}
                  className={`transition-opacity ${
                    isTransformActive ? 'opacity-45 cursor-not-allowed' : ''
                  }`}
                >
                  <DocumentTabBar
                    documents={documents}
                    activeDocumentId={activeDocumentId}
                    onSelectDocument={handleSelectDocument}
                    onCloseDocument={handleCloseDocument}
                    onNewDocument={handleOpenNewCanvas}
                    onRenameDocument={handleRenameDocument}
                    themePreset={themePreset}
                  />
                </div>
              )}

              <div
                data-chrome-canvas-stage="true"
                className="flex flex-col flex-1 min-w-0 min-h-0 overflow-hidden relative bg-ui-canvas-matte"
              >
                <CanvasAreaContainer
                  {...canvasProps}
                  commandHandlers={commandHandlers}
                  onResetZoom={resetZoomAndCenter}
                  isExternalFileDropActive={
                    externalFileDropTarget?.zone === 'canvas' ||
                    externalFileDropTarget?.zone === '3d-stage'
                  }
                  externalFileDropKind={
                    externalFileDropTarget?.zone === 'canvas' ||
                    externalFileDropTarget?.zone === '3d-stage'
                      ? externalFileDropTarget.payloadKind
                      : undefined
                  }
                />
                {collabRoomOverlayProps &&
                  (collabRoomOverlayProps.isConnected || collabRoomOverlayProps.isReconnecting) && (
                    <React.Suspense fallback={null}>
                      <LazyCollabRoomOverlay {...collabRoomOverlayProps} />
                    </React.Suspense>
                  )}
              </div>
            </DockWorkspace>
          )}
        </div>

        <AppearanceStudioLazyHost showToast={showToast} />
        <BrushCursorModal />

        <SearchCommandsLazyHost
          menuSections={menuSections}
          onOpenCollabModal={onOpenCollabModal}
          showToast={showToast}
        />

        {children}
      </div>
    );
  }
);

AppShell.displayName = 'AppShell';
