import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import {
  Box,
  Camera,
  ChevronDown,
  ChevronUp,
  Grid3x3,
  ImagePlus,
  Layers,
  Palette,
  Redo2,
  RotateCcw,
  Shapes,
  Sun,
  Undo2,
  Upload,
  X,
} from 'lucide-react';
import { CanvasColorMode, CanvasDimensions, LayerItem } from '../../types/editor';
import {
  BUILTIN_STUDIO_3D_MODELS,
  Studio3DInspectorTab,
} from '../../utils/studio3DTypes';
import { importCustom3DModelFile } from '../../utils/studio3DModelStorage';
import { studio3DStoreActions, useStudio3DStore } from '../../stores/useStudio3DStore';
import { subViewStoreActions } from '../../stores/useSubViewStore';
import { uiStoreActions } from '../../stores/useUiStore';
import { acquireWorkspaceInteractionLock } from '../../utils/workspacePointerGuard';
import { isImeComposing, useI18n } from '../../i18n';
import { Studio3DViewport, Studio3DViewportHandle } from './Studio3DViewport';
import { Studio3DInspectorTabs } from './Studio3DInspectorTabs';

export interface Studio3DPanelProps {
  colorMode: CanvasColorMode;
  hasOpenDocument?: boolean;
  dimensions?: CanvasDimensions;
  onInsertRasterLayer?: (layer: LayerItem, canvas: HTMLCanvasElement) => void;
  showToast?: (msg: string) => void;
}

export const Studio3DPanel: React.FC<Studio3DPanelProps> = ({
  colorMode,
  hasOpenDocument = false,
  dimensions,
  onInsertRasterLayer,
  showToast,
}) => {
  const { t, tc, td } = useI18n();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const splitAreaRef = useRef<HTMLDivElement | null>(null);
  const viewportRef = useRef<Studio3DViewportHandle | null>(null);
  const uploadInputRef = useRef<HTMLInputElement | null>(null);
  const sceneImportInputRef = useRef<HTMLInputElement | null>(null);

  const items = useStudio3DStore((s) => s.items);
  const selectedItemId = useStudio3DStore((s) => s.selectedItemId);
  const lighting = useStudio3DStore((s) => s.lighting);
  const material = useStudio3DStore((s) => s.material);
  const camera = useStudio3DStore((s) => s.camera);
  const showGrid = useStudio3DStore((s) => s.showGrid);
  const activeTab = useStudio3DStore((s) => s.activeTab);
  const viewportRatio = useStudio3DStore((s) => s.viewportRatio);
  const inspectorCollapsed = useStudio3DStore((s) => s.inspectorCollapsed);
  const isTheaterOpen = useStudio3DStore((s) => s.isTheaterOpen);
  const customModels = useStudio3DStore((s) => s.customModels);
  const canUndo = useStudio3DStore((s) => s.canUndo);
  const canRedo = useStudio3DStore((s) => s.canRedo);

  // Adaptive compact dock layout when panel is docked inside a short slot (e.g. Navigator dock ~200px)
  const [splitHeight, setSplitHeight] = useState<number>(480);
  const [compactSurface, setCompactSurface] = useState<'viewport' | 'inspector'>('viewport');
  const isCompactDock = splitHeight > 16 && splitHeight < 320;

  useEffect(() => {
    if (isTheaterOpen) return;
    const el = splitAreaRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const updateHeight = (h: number) => {
      if (h > 16) setSplitHeight(h);
    };
    updateHeight(el.getBoundingClientRect().height);
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        updateHeight(entry.contentRect.height);
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [isTheaterOpen]);

  const notify = useCallback(
    (msg: string) => {
      if (showToast) showToast(msg);
      else uiStoreActions.showToast(msg);
    },
    [showToast]
  );

  const selectedItem = useMemo(
    () => items.find((i) => i.id === selectedItemId) ?? items[0] ?? null,
    [items, selectedItemId]
  );

  // Theater modal keyboard handling: Escape closes; Ctrl/Cmd+Z / Y undo & redo 3D Studio cleanly
  useEffect(() => {
    if (!isTheaterOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      const target = e.target as HTMLElement | null;
      const isEditable =
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable);
      if (e.key === 'Escape') {
        if (isEditable) return;
        e.preventDefault();
        e.stopPropagation();
        studio3DStoreActions.setTheaterOpen(false);
        return;
      }
      if (isEditable) return;

      const mod = e.ctrlKey || e.metaKey;
      const key = e.key.toLowerCase();
      if (mod && key === 'z' && !e.shiftKey) {
        e.preventDefault();
        e.stopPropagation();
        studio3DStoreActions.undo();
      } else if (mod && ((key === 'z' && e.shiftKey) || key === 'y')) {
        e.preventDefault();
        e.stopPropagation();
        studio3DStoreActions.redo();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [isTheaterOpen]);

  // Quick shading mode state (PBR | Ink | B&W)
  const quickShadeMode: 'pbr' | 'ink' | 'bw' = lighting.grading.bwMode
    ? 'bw'
    : material.celEnabled || material.outlineEnabled
      ? 'ink'
      : 'pbr';

  const handleQuickShade = (mode: 'pbr' | 'ink' | 'bw') => {
    if (mode === 'bw') {
      studio3DStoreActions.updateGrading({ bwMode: true }, true);
    } else if (mode === 'ink') {
      studio3DStoreActions.updateGrading({ bwMode: false }, false);
      studio3DStoreActions.applyMaterialPreset('cel-ink');
    } else {
      studio3DStoreActions.updateGrading({ bwMode: false }, false);
      studio3DStoreActions.updateMaterial(
        {
          celEnabled: false,
          outlineEnabled: false,
          preset: material.preset === 'cel-ink' ? 'plaster' : material.preset,
        },
        true
      );
    }
  };

  // Upload custom 3D model (.glb / .gltf / .obj)
  const handleTriggerUploadModel = useCallback(() => {
    uploadInputRef.current?.click();
  }, []);

  const handleModelFileSelected = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = Array.from(e.target.files ?? []);
    e.target.value = '';
    if (files.length === 0) return;

    const importedNames: string[] = [];
    const errors: string[] = [];

    for (const file of files) {
      try {
        const meta = await importCustom3DModelFile(file);
        studio3DStoreActions.registerCustomModel(meta, true);
        importedNames.push(meta.name);
      } catch (err) {
        const msg = err instanceof Error ? td(err.message) : t('Failed to upload 3D model.');
        errors.push(files.length > 1 ? `${file.name}: ${msg}` : msg);
      }
    }

    if (importedNames.length > 0) {
      studio3DStoreActions.setActiveTab('stage');
      const successMsg =
        importedNames.length === 1
          ? t('Uploaded 3D model "{name}"', { name: importedNames[0] })
          : t('Uploaded {count} 3D models', { count: importedNames.length });
      notify(errors.length > 0 ? `${successMsg} (${errors[0]})` : successMsg);
    } else if (errors.length > 0) {
      notify(errors[0]);
    }
  };

  // Scene JSON Export / Import
  const handleExportSceneFile = useCallback(() => {
    const json = studio3DStoreActions.exportCurrentSceneJson(selectedItem?.name ?? '3D Studio Scene');
    const blob = new Blob([json], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `inkstudio-3d-scene-${Date.now()}.json`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    notify(t('Exported 3D scene JSON'));
  }, [notify, selectedItem?.name, t]);

  const handleTriggerImportSceneFile = useCallback(() => {
    sceneImportInputRef.current?.click();
  }, []);

  const handleSceneFileSelected = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    try {
      const text = await file.text();
      const res = studio3DStoreActions.importSceneJson(text);
      if (res.ok) {
        notify(t('Imported 3D scene "{name}"', { name: res.scene.name }));
      } else {
        notify(td(res.error));
      }
    } catch {
      notify(t('Failed to read 3D scene file.'));
    }
  };

  // Capture & Send to Canvas Layer / References / PNG
  const handleSendToCanvasLayer = useCallback(
    (transparentBg: boolean) => {
      if (!hasOpenDocument || !onInsertRasterLayer || !dimensions) {
        notify(t('Open a canvas document first to insert a 3D render layer.'));
        return;
      }

      const snap = viewportRef.current?.captureSnapshot({
        width: Math.min(1440, Math.max(512, dimensions.width)),
        height: Math.min(1440, Math.max(512, dimensions.height)),
        transparentBackground: transparentBg,
        hideGrid: true,
      });
      if (!snap) {
        notify(t('Could not capture 3D viewport snapshot.'));
        return;
      }

      // Composite centered inside full canvas dimensions so layer aligns seamlessly with document
      const layerCanvas = document.createElement('canvas');
      layerCanvas.width = Math.max(1, dimensions.width);
      layerCanvas.height = Math.max(1, dimensions.height);
      const thumb = document.createElement('canvas');
      thumb.width = 64;
      thumb.height = 64;
      try {
        const ctx = layerCanvas.getContext('2d');
        if (!ctx) return;

        const scale = Math.min(
          layerCanvas.width / Math.max(1, snap.width),
          layerCanvas.height / Math.max(1, snap.height)
        );
        const drawW = Math.round(snap.width * scale);
        const drawH = Math.round(snap.height * scale);
        const dx = Math.round((layerCanvas.width - drawW) * 0.5);
        const dy = Math.round((layerCanvas.height - drawH) * 0.5);
        ctx.drawImage(snap, dx, dy, drawW, drawH);

        // Compact thumbnail
        const tctx = thumb.getContext('2d');
        tctx?.drawImage(snap, 0, 0, 64, 64);

        const layer: LayerItem = {
          id: `layer-3dstudio-${Date.now().toString(36)}`,
          name: `3D: ${selectedItem?.name ?? 'Studio Render'}`,
          type: 'raster',
          visible: true,
          opacity: 1,
          blendMode: 'normal',
          locked: false,
          collapsed: false,
          parentId: null,
          thumbnailUrl: thumb.toDataURL('image/png'),
        };

        onInsertRasterLayer(layer, layerCanvas);
        notify(t('Inserted 3D Studio render onto new canvas layer'));
      } finally {
        snap.width = 0;
        snap.height = 0;
        layerCanvas.width = 0;
        layerCanvas.height = 0;
        thumb.width = 0;
        thumb.height = 0;
      }
    },
    [dimensions, hasOpenDocument, notify, onInsertRasterLayer, selectedItem?.name, t]
  );

  const handleSendToReferences = useCallback(() => {
    const snap = viewportRef.current?.captureSnapshot({
      width: 900,
      height: 900,
      transparentBackground: false,
      hideGrid: true,
    });
    if (!snap) {
      notify(t('Could not capture 3D reference snapshot.'));
      return;
    }
    try {
      const dataUrl = snap.toDataURL('image/png');
      subViewStoreActions.addImages([
        {
          name: `3D ${selectedItem?.name ?? 'Study'}`,
          src: dataUrl,
          width: snap.width,
          height: snap.height,
        },
      ]);
      notify(t('Sent 3D lighting study to References panel'));
    } finally {
      snap.width = 0;
      snap.height = 0;
    }
  }, [notify, selectedItem?.name, t]);

  const handleDownloadPng = useCallback(
    (transparentBg: boolean) => {
      const snap = viewportRef.current?.captureSnapshot({
        width: 1200,
        height: 1200,
        transparentBackground: transparentBg,
        hideGrid: true,
      });
      if (!snap) {
        notify(t('Could not render PNG snapshot.'));
        return;
      }
      let dataUrl = '';
      try {
        dataUrl = snap.toDataURL('image/png');
      } finally {
        snap.width = 0;
        snap.height = 0;
      }
      const a = document.createElement('a');
      a.href = dataUrl;
      a.download = `3d-studio-${(selectedItem?.name ?? 'render').toLowerCase().replace(/[^a-z0-9]+/g, '-')}.png`;
      a.click();
      notify(t('Saved 3D Studio PNG snapshot'));
    },
    [notify, selectedItem?.name, t]
  );

  // Split resizer between 3D Viewport & Inspector Drawer (docked vertical mode)
  const handleStartSplitResize = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || inspectorCollapsed) return;
    e.preventDefault();
    const container = splitAreaRef.current;
    if (!container) return;
    const rect = container.getBoundingClientRect();
    if (rect.height <= 80) return;

    const releaseLock = acquireWorkspaceInteractionLock('studio3d-split-resize');
    const onMove = (ev: PointerEvent) => {
      const ratio = (ev.clientY - rect.top) / rect.height;
      studio3DStoreActions.setViewportRatio(ratio);
    };
    const onUp = () => {
      releaseLock();
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onUp);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onUp);
  };

  // Current quick-select value for top model switcher
  const currentSelectValue = selectedItem
    ? `${selectedItem.sourceType}:${selectedItem.sourceId}`
    : 'builtin:asaro-male';

  const inspectorTabItems: ReadonlyArray<{
    id: Studio3DInspectorTab;
    label: string;
    icon: React.ReactNode;
  }> = [
    { id: 'stage', label: t('Stage'), icon: <Shapes className="w-3 h-3" /> },
    { id: 'lights', label: t('Lights'), icon: <Sun className="w-3 h-3" /> },
    { id: 'material', label: t('Surface'), icon: <Palette className="w-3 h-3" /> },
    { id: 'camera', label: t('Lens'), icon: <Camera className="w-3 h-3" /> },
  ];

  const renderTopToolbar = (theaterMode: boolean) => (
    <div className="px-1.5 py-1 bg-ui-header border-b border-ui-subtle flex flex-col gap-1 shrink-0">
      {/* Row 1: Model Switcher + Upload + Reset + (Close in Theater) */}
      <div className="flex items-center gap-1 min-w-0">
        <select
          aria-label={t('Select 3D Model')}
          data-testid={theaterMode ? 'studio3d-theater-model-select' : 'studio3d-model-select'}
          value={currentSelectValue}
          onChange={(e) => {
            const [kind, ...rest] = e.target.value.split(':');
            const id = rest.join(':');
            if ((kind === 'builtin' || kind === 'custom') && id) {
              studio3DStoreActions.switchActiveModel(kind, id);
            }
          }}
          className="flex-1 min-w-0 h-6 px-1.5 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-default text-[10.5px] font-medium text-ui-primary outline-none cursor-pointer truncate"
        >
          <optgroup label={t('Asaro Models')}>
            {BUILTIN_STUDIO_3D_MODELS.map((m) => (
              <option
                key={m.id}
                value={`builtin:${m.id}`}
                className="bg-ui-elevated text-ui-primary"
              >
                {td(m.name)}
              </option>
            ))}
          </optgroup>
          {customModels.length > 0 && (
            <optgroup label={t('Uploaded Models')}>
              {customModels.map((cm) => (
                <option
                  key={cm.id}
                  value={`custom:${cm.id}`}
                  className="bg-ui-elevated text-ui-primary"
                >
                  {cm.name}
                </option>
              ))}
            </optgroup>
          )}
        </select>

        <button
          type="button"
          data-testid="studio3d-header-upload-btn"
          onClick={handleTriggerUploadModel}
          title={t('Upload Custom 3D Model (.glb, .gltf, .obj)')}
          aria-label={t('Upload 3D Model')}
          className="w-6 h-6 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-ui-icon-muted hover:text-ui-accent flex items-center justify-center cursor-pointer shrink-0 transition-colors"
        >
          <Upload className="w-3 h-3" />
        </button>

        <button
          type="button"
          data-testid="studio3d-reset-camera-btn"
          onClick={() => studio3DStoreActions.resetCamera()}
          title={t('Reset Camera Angle')}
          aria-label={t('Reset Camera Angle')}
          className="w-6 h-6 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-ui-icon-muted hover:text-ui-primary flex items-center justify-center cursor-pointer shrink-0 transition-colors"
        >
          <RotateCcw className="w-3 h-3" />
        </button>

        {theaterMode && (
          <button
            type="button"
            data-testid="studio3d-theater-close"
            onClick={() => studio3DStoreActions.setTheaterOpen(false)}
            title={t('Close Expanded Studio (Esc)')}
            aria-label={t('Close Expanded Studio')}
            className="w-6 h-6 rounded-ui-xs bg-ui-control hover:bg-ui-danger/20 border border-ui-subtle text-ui-icon-muted hover:text-ui-danger flex items-center justify-center cursor-pointer shrink-0"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        )}
      </div>

      {/* Row 2: Shading Pills | Persp/Ortho | Grid | Undo/Redo | Send */}
      <div className="flex items-center justify-between gap-1 min-w-0">
        <div className="flex items-center gap-1 min-w-0">
          <div
            role="group"
            aria-label={t('Quick Shading Mode')}
            className="h-5 p-0.5 rounded-ui-xs bg-ui-input border border-ui-subtle flex items-center gap-0.5 shrink-0"
          >
            {(
              [
                { id: 'pbr', label: t('PBR') },
                { id: 'ink', label: tc('studio3d', 'Ink') },
                { id: 'bw', label: t('B&W') },
              ] as const
            ).map((opt) => (
              <button
                key={opt.id}
                type="button"
                data-testid={`studio3d-quick-shade-${opt.id}`}
                onClick={() => handleQuickShade(opt.id)}
                className={`h-full px-1.5 rounded-ui-xs text-[9px] font-medium transition-colors cursor-pointer ${
                  quickShadeMode === opt.id
                    ? 'bg-ui-accent text-ui-accent-contrast'
                    : 'text-ui-muted hover:text-ui-primary'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>

          <button
            type="button"
            data-testid="studio3d-projection-toggle"
            onClick={() =>
              studio3DStoreActions.setProjection(
                camera.projection === 'perspective' ? 'orthographic' : 'perspective'
              )
            }
            title={t('Toggle Perspective / Orthographic Camera')}
            className="h-5 px-1.5 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-[9px] font-ui-mono text-ui-secondary hover:text-ui-primary cursor-pointer shrink-0"
          >
            {camera.projection === 'perspective' ? t('Persp') : t('Ortho')}
          </button>

          <button
            type="button"
            data-testid="studio3d-grid-toggle"
            onClick={() => studio3DStoreActions.setShowGrid(!showGrid)}
            title={t('Toggle Studio Floor Grid')}
            aria-pressed={showGrid}
            className={`w-5 h-5 rounded-ui-xs border flex items-center justify-center cursor-pointer shrink-0 transition-colors ${
              showGrid
                ? 'bg-ui-accent-subtle border-ui-accent-border text-ui-accent'
                : 'bg-ui-control hover:bg-ui-control-hover border-ui-subtle text-ui-icon-muted hover:text-ui-primary'
            }`}
          >
            <Grid3x3 className="w-2.5 h-2.5" />
          </button>
        </div>

        <div className="flex items-center gap-0.5 shrink-0">
          <button
            type="button"
            data-testid="studio3d-undo-btn"
            disabled={!canUndo}
            onClick={() => studio3DStoreActions.undo()}
            title={t('Undo 3D Studio Change')}
            aria-label={t('Undo')}
            className="w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-icon-muted hover:text-ui-primary hover:bg-ui-control-hover disabled:opacity-30 disabled:cursor-not-allowed cursor-pointer"
          >
            <Undo2 className="w-2.5 h-2.5" />
          </button>
          <button
            type="button"
            data-testid="studio3d-redo-btn"
            disabled={!canRedo}
            onClick={() => studio3DStoreActions.redo()}
            title={t('Redo 3D Studio Change')}
            aria-label={t('Redo')}
            className="w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-icon-muted hover:text-ui-primary hover:bg-ui-control-hover disabled:opacity-30 disabled:cursor-not-allowed cursor-pointer"
          >
            <Redo2 className="w-2.5 h-2.5" />
          </button>
          <button
            type="button"
            onClick={handleSendToReferences}
            title={t('Send Snapshot to References Panel')}
            aria-label={t('Send to References')}
            className="w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-icon-muted hover:text-ui-accent hover:bg-ui-control-hover cursor-pointer"
          >
            <ImagePlus className="w-2.5 h-2.5" />
          </button>
          <button
            type="button"
            disabled={!hasOpenDocument}
            onClick={() => handleSendToCanvasLayer(true)}
            title={t('Insert 3D Render onto New Canvas Layer')}
            aria-label={t('Insert to Canvas Layer')}
            className="w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-icon-muted hover:text-ui-accent hover:bg-ui-control-hover disabled:opacity-30 disabled:cursor-not-allowed cursor-pointer"
          >
            <Layers className="w-2.5 h-2.5" />
          </button>
        </div>
      </div>
    </div>
  );

  const renderInspectorBar = (showCollapseBtn: boolean) => (
    <div className="px-1.5 py-1 bg-ui-header border-y border-ui-subtle flex items-center gap-1 shrink-0">
      {showCollapseBtn && (
        <button
          type="button"
          data-testid="studio3d-collapse-inspector-btn"
          onClick={() => studio3DStoreActions.setInspectorCollapsed(!inspectorCollapsed)}
          title={inspectorCollapsed ? t('Expand Controls') : t('Collapse Controls')}
          className="w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-icon-muted hover:text-ui-primary hover:bg-ui-control-hover cursor-pointer shrink-0"
        >
          {inspectorCollapsed ? (
            <ChevronUp className="w-3.5 h-3.5" />
          ) : (
            <ChevronDown className="w-3.5 h-3.5" />
          )}
        </button>
      )}

      <div
        role="tablist"
        aria-label={t('3D Studio Controls')}
        className="flex-1 grid grid-cols-4 gap-0.5 min-w-0"
      >
        {inspectorTabItems.map((tab) => {
          const isActive = activeTab === tab.id && (!showCollapseBtn || !inspectorCollapsed);
          return (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={isActive}
              data-testid={`studio3d-tab-btn-${tab.id}`}
              onClick={() => studio3DStoreActions.setActiveTab(tab.id)}
              className={`h-6 px-1 rounded-ui-xs flex items-center justify-center gap-1 text-[9.5px] font-medium transition-colors cursor-pointer min-w-0 ${
                isActive
                  ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border/60'
                  : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover border border-transparent'
              }`}
            >
              <span className="shrink-0">{tab.icon}</span>
              <span className="truncate">{tab.label}</span>
            </button>
          );
        })}
      </div>
    </div>
  );

  const inspectorBody = (
    <Studio3DInspectorTabs
      hasOpenDocument={hasOpenDocument}
      onTriggerUploadModel={handleTriggerUploadModel}
      onFrameModel={(id) => viewportRef.current?.frameScene(id)}
      onSendToCanvasLayer={handleSendToCanvasLayer}
      onSendToReferences={handleSendToReferences}
      onDownloadPng={handleDownloadPng}
      onExportSceneFile={handleExportSceneFile}
      onTriggerImportSceneFile={handleTriggerImportSceneFile}
      onNotify={notify}
    />
  );

  return (
    <div
      ref={rootRef}
      data-testid="studio3d-panel"
      className="h-full w-full flex flex-col bg-ui-panel text-ui-primary overflow-hidden select-none"
    >
      {/* Hidden native file inputs for 3D model upload & scene JSON import */}
      <input
        ref={uploadInputRef}
        type="file"
        accept=".glb,.gltf,.obj"
        multiple
        data-testid="studio3d-file-input"
        onChange={handleModelFileSelected}
        className="hidden"
      />
      <input
        ref={sceneImportInputRef}
        type="file"
        accept=".json"
        onChange={handleSceneFileSelected}
        className="hidden"
      />

      {renderTopToolbar(false)}

      {/* Docked Vertical Split Body (paused placeholder while Theater Modal owns WebGL context) */}
      {isTheaterOpen ? (
        <div className="flex-1 flex flex-col items-center justify-center gap-2 p-4 text-center text-[11px] text-ui-muted">
          <p>{t('3D Studio is open in Expanded View.')}</p>
          <button
            type="button"
            onClick={() => studio3DStoreActions.setTheaterOpen(false)}
            className="h-7 px-3 rounded-ui-sm bg-ui-accent text-ui-accent-contrast text-[10.5px] font-medium cursor-pointer"
          >
            {t('Return to Docked Panel')}
          </button>
        </div>
      ) : (
        <div
          ref={splitAreaRef}
          data-testid={isCompactDock ? 'studio3d-compact-body' : 'studio3d-split-body'}
          className="flex-1 min-h-0 flex flex-col overflow-hidden"
        >
          {/* Stable Live 3D Viewport (kept mounted across compact/split transitions for zero WebGL flicker) */}
          <div
            style={
              isCompactDock
                ? undefined
                : inspectorCollapsed
                  ? { flex: '1 1 0%' }
                  : {
                      height: `${Math.round(viewportRatio * 100)}%`,
                      minHeight: Math.min(140, Math.floor(splitHeight * 0.42)),
                    }
            }
            className={
              isCompactDock
                ? compactSurface === 'viewport'
                  ? 'flex-1 min-h-0 p-1.5 pb-1 flex flex-col'
                  : 'hidden'
                : 'p-1.5 pb-1 shrink-0 min-h-0 flex flex-col'
            }
          >
            <Studio3DViewport
              ref={viewportRef}
              colorMode={colorMode}
              isTheater={false}
              onToggleTheater={() => studio3DStoreActions.setTheaterOpen(true)}
              onNotify={notify}
            />
          </div>

          {isCompactDock ? (
            <>
              {compactSurface === 'inspector' && (
                <div className="flex-1 min-h-0 overflow-y-auto overflow-x-hidden">
                  {inspectorBody}
                </div>
              )}

              {/* Always-visible Compact Dock Bottom Switcher: View | Stage | Lights | Surface | Lens */}
              <div
                role="tablist"
                aria-label={t('3D Studio Controls')}
                className="px-1 py-1 bg-ui-header border-t border-ui-subtle grid grid-cols-5 gap-0.5 shrink-0"
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={compactSurface === 'viewport'}
                  data-testid="studio3d-compact-view-btn"
                  onClick={() => setCompactSurface('viewport')}
                  className={`h-6 px-1 rounded-ui-xs flex items-center justify-center gap-0.5 text-[9px] font-medium transition-colors cursor-pointer min-w-0 ${
                    compactSurface === 'viewport'
                      ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border/60'
                      : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover border border-transparent'
                  }`}
                >
                  <Box className="w-2.5 h-2.5 shrink-0" />
                  <span className="truncate">{t('View')}</span>
                </button>
                {inspectorTabItems.map((tab) => {
                  const isActive = compactSurface === 'inspector' && activeTab === tab.id;
                  return (
                    <button
                      key={tab.id}
                      type="button"
                      role="tab"
                      aria-selected={isActive}
                      data-testid={`studio3d-tab-btn-${tab.id}`}
                      onClick={() => {
                        studio3DStoreActions.setActiveTab(tab.id);
                        setCompactSurface('inspector');
                      }}
                      className={`h-6 px-1 rounded-ui-xs flex items-center justify-center gap-0.5 text-[9px] font-medium transition-colors cursor-pointer min-w-0 ${
                        isActive
                          ? 'bg-ui-control-active text-ui-accent border border-ui-accent-border/60'
                          : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover border border-transparent'
                      }`}
                    >
                      <span className="shrink-0">{tab.icon}</span>
                      <span className="truncate">{tab.label}</span>
                    </button>
                  );
                })}
              </div>
            </>
          ) : (
            <>
              {/* Sleek Drag Handle Resizer between Viewport and Controls */}
              {!inspectorCollapsed && (
                <div
                  role="separator"
                  aria-orientation="horizontal"
                  aria-label={t('Resize 3D Viewport')}
                  onPointerDown={handleStartSplitResize}
                  className="h-2.5 flex items-center justify-center cursor-row-resize group shrink-0"
                >
                  <span className="w-10 h-1 rounded-full bg-ui-default group-hover:bg-ui-accent transition-colors" />
                </div>
              )}

              {/* Inspector Tab Bar */}
              {renderInspectorBar(true)}

              {/* Scrollable Inspector Drawer */}
              {!inspectorCollapsed && (
                <div className="flex-1 min-h-0 overflow-y-auto overflow-x-hidden">
                  {inspectorBody}
                </div>
              )}
            </>
          )}
        </div>
      )}

      {/* Expanded Theater Studio Overlay (Side-by-Side spacious 3D Stage + Inspector) */}
      {isTheaterOpen &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            data-testid="studio3d-theater-modal"
            className="fixed inset-0 z-[1200] bg-ui-overlay backdrop-blur-xs flex items-center justify-center p-4"
            onMouseDown={(e) => {
              if (e.target === e.currentTarget) {
                studio3DStoreActions.setTheaterOpen(false);
              }
            }}
          >
            <div className="w-[min(1160px,94vw)] h-[min(780px,90vh)] rounded-ui-lg bg-ui-panel border border-ui-strong shadow-ui-popover flex flex-col overflow-hidden">
              {renderTopToolbar(true)}

              <div className="flex-1 min-h-0 flex overflow-hidden">
                {/* Left: Expansive 3D Stage */}
                <div className="flex-1 min-w-0 p-2.5 flex flex-col">
                  <Studio3DViewport
                    ref={viewportRef}
                    colorMode={colorMode}
                    isTheater={true}
                    onToggleTheater={() => studio3DStoreActions.setTheaterOpen(false)}
                    onNotify={notify}
                  />
                </div>

                {/* Right: Full Inspector Column */}
                <div className="w-[340px] shrink-0 border-l border-ui-subtle flex flex-col bg-ui-panel overflow-hidden">
                  {renderInspectorBar(false)}
                  <div className="flex-1 min-h-0 overflow-y-auto overflow-x-hidden">
                    {inspectorBody}
                  </div>
                </div>
              </div>
            </div>
          </div>,
          document.body
        )}
    </div>
  );
};
