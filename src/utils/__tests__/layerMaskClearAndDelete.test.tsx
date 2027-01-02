import { act } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LayerItem } from '../../types/editor';
import {
  isLayerMaskDisabled,
  isMaskEditTargetActive,
  layerHasMask,
  useLayerManager,
} from '../../hooks/useLayerManager';
import { runGuardedLayerMaskAction } from '../../hooks/layerManager/layerTreeOps';
import { useCollabSync } from '../../hooks/useCollabSync';
import { useDrawingHistory } from '../../hooks/drawing/useDrawingHistory';
import { useAppMenuSections } from '../../hooks/useAppMenuSections';
import { RightSidebar } from '../../components/RightSidebar';
import { getCursorStyle, isToolDisabledOnActiveTarget } from '../../components/canvasArea/types';
import { adaptShortcutTextForPlatform, DEFAULT_COMMANDS, ShortcutManager } from '../shortcutManager';
import { documentStoreActions, useDocumentStore, useUiStore } from '../../stores';
import { multiplayerService } from '../../services/multiplayerService';

const mockNative = vi.hoisted(() => ({
  clearNativeLayer: vi.fn(async () => ({ history: { entries: [], currentIndex: -1 } })),
  removeNativeLayerMask: vi.fn(async () => ({ history: { entries: [], currentIndex: -1 } })),
  updateNativeLayer: vi.fn(async () => null),
  requestNativeThumbnails: vi.fn(async () => {}),
  setNativeActiveLayer: vi.fn(async () => {}),
  deleteNativeLayer: vi.fn(async () => null),
  syncNativeLayers: vi.fn(async () => null),
}));

vi.mock('../../utils/nativeEngineBridge', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../utils/nativeEngineBridge')>();
  return {
    ...actual,
    clearNativeLayer: mockNative.clearNativeLayer,
    removeNativeLayerMask: mockNative.removeNativeLayerMask,
    updateNativeLayer: mockNative.updateNativeLayer,
    requestNativeThumbnails: mockNative.requestNativeThumbnails,
    setNativeActiveLayer: mockNative.setNativeActiveLayer,
    deleteNativeLayer: mockNative.deleteNativeLayer,
    syncNativeLayers: mockNative.syncNativeLayers,
  };
});

class MiniText {
  nodeType = 3;
  nodeName = '#text';
  parentNode: MiniEl | null = null;
  constructor(
    public nodeValue: string,
    public ownerDocument: MiniDoc
  ) {}
}

class MiniEl extends EventTarget {
  nodeType = 1;
  nodeName: string;
  tagName: string;
  namespaceURI = 'http://www.w3.org/1999/xhtml';
  parentNode: MiniEl | null = null;
  childNodes: Array<MiniEl | MiniText> = [];
  style: Record<string, string> = {};
  attributes = new Map<string, string>();
  className = '';
  disabled = false;
  value = '';
  scrollTop = 0;
  clientHeight = 400;
  scrollHeight = 400;

  constructor(
    tagName: string,
    public ownerDocument: MiniDoc
  ) {
    super();
    this.tagName = tagName.toUpperCase();
    this.nodeName = this.tagName;
  }

  get children(): MiniEl[] {
    return this.childNodes.filter((n): n is MiniEl => n instanceof MiniEl);
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get lastChild() {
    return this.childNodes[this.childNodes.length - 1] ?? null;
  }
  get nextSibling(): MiniEl | MiniText | null {
    if (!this.parentNode) return null;
    const i = this.parentNode.childNodes.indexOf(this);
    return i >= 0 ? (this.parentNode.childNodes[i + 1] ?? null) : null;
  }
  get textContent(): string {
    return this.childNodes
      .map((n) => (n instanceof MiniText ? n.nodeValue : n.textContent))
      .join('');
  }
  set textContent(v: string) {
    this.childNodes = [];
    if (v) this.appendChild(new MiniText(String(v), this.ownerDocument));
  }
  appendChild<T extends MiniEl | MiniText>(child: T): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }
  insertBefore<T extends MiniEl | MiniText>(child: T, ref: MiniEl | MiniText | null): T {
    if (!ref) return this.appendChild(child);
    if (child.parentNode) child.parentNode.removeChild(child);
    const i = this.childNodes.indexOf(ref);
    if (i < 0) return this.appendChild(child);
    child.parentNode = this;
    this.childNodes.splice(i, 0, child);
    return child;
  }
  removeChild<T extends MiniEl | MiniText>(child: T): T {
    const i = this.childNodes.indexOf(child);
    if (i >= 0) {
      this.childNodes.splice(i, 1);
      child.parentNode = null;
    }
    return child;
  }
  setAttribute(name: string, val: string) {
    const s = String(val);
    this.attributes.set(name, s);
    if (name === 'class') this.className = s;
    if (name === 'disabled') this.disabled = true;
  }
  getAttribute(name: string): string | null {
    return this.attributes.get(name) ?? null;
  }
  removeAttribute(name: string) {
    this.attributes.delete(name);
    if (name === 'disabled') this.disabled = false;
  }
  contains(other: unknown): boolean {
    if (other === this) return true;
    for (const c of this.childNodes) {
      if (c === other) return true;
      if (c instanceof MiniEl && c.contains(other)) return true;
    }
    return false;
  }
  focus() {}
  blur() {}
  getBoundingClientRect() {
    return { left: 0, top: 0, right: 100, bottom: 24, width: 100, height: 24, x: 0, y: 0 };
  }
  click() {
    if (this.disabled) return;
    const ev = new Event('click', { bubbles: true, cancelable: true });
    Object.defineProperty(ev, 'target', { value: this });
    let cur: MiniEl | MiniDoc | null = this;
    while (cur) {
      cur.dispatchEvent(ev);
      if (cur instanceof MiniEl) {
        cur = cur.parentNode ?? (cur === this.ownerDocument.documentElement ? this.ownerDocument : null);
      } else {
        cur = null;
      }
    }
  }
}

class MiniDoc extends EventTarget {
  nodeType = 9;
  nodeName = '#document';
  body: MiniEl;
  documentElement: MiniEl;
  activeElement: MiniEl | null = null;
  defaultView: unknown = null;
  constructor() {
    super();
    this.documentElement = new MiniEl('html', this);
    this.body = new MiniEl('body', this);
    this.documentElement.appendChild(this.body);
  }
  createElement(tag: string) {
    return new MiniEl(tag, this);
  }
  createElementNS(_ns: string, tag: string) {
    return new MiniEl(tag, this);
  }
  createTextNode(text: string) {
    return new MiniText(text, this);
  }
  createDocumentFragment() {
    return new MiniEl('#fragment', this);
  }
}

function installMiniDom() {
  const g = globalThis as unknown as Record<string, unknown>;
  const prevWin = g.window;
  const prevDoc = g.document;
  const prevNode = g.Node;
  const prevEl = g.Element;
  const prevHtmlEl = g.HTMLElement;
  const prevIFrame = g.HTMLIFrameElement;
  const prevActEnv = g.IS_REACT_ACT_ENVIRONMENT;

  class MiniIFrame extends MiniEl {}
  const doc = new MiniDoc();
  const win = Object.assign(new EventTarget(), {
    document: doc,
    location: { href: 'http://localhost/', origin: 'http://localhost', pathname: '/', search: '', hash: '' },
    Node: MiniEl,
    Element: MiniEl,
    HTMLElement: MiniEl,
    HTMLIFrameElement: MiniIFrame,
    innerWidth: 1280,
    innerHeight: 800,
    devicePixelRatio: 1,
    navigator: { platform: 'Win32', userAgent: 'Mozilla/5.0 (Windows NT 10.0)' },
    requestAnimationFrame: (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0),
    cancelAnimationFrame: (id: number) => clearTimeout(id),
    setTimeout,
    clearTimeout,
    getComputedStyle: () => ({ getPropertyValue: () => '' }),
    matchMedia: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
  });
  doc.defaultView = win;

  g.window = win;
  g.document = doc;
  g.Node = MiniEl;
  g.Element = MiniEl;
  g.HTMLElement = MiniEl;
  g.HTMLIFrameElement = MiniIFrame;
  g.IS_REACT_ACT_ENVIRONMENT = true;

  const container = doc.createElement('div');
  doc.body.appendChild(container);

  return {
    doc,
    win,
    container,
    cleanup: () => {
      g.window = prevWin;
      g.document = prevDoc;
      g.Node = prevNode;
      g.Element = prevEl;
      g.HTMLElement = prevHtmlEl;
      g.HTMLIFrameElement = prevIFrame;
      g.IS_REACT_ACT_ENVIRONMENT = prevActEnv;
    },
  };
}

function findButtons(root: MiniEl): MiniEl[] {
  const out: MiniEl[] = [];
  const walk = (el: MiniEl) => {
    if (el.tagName === 'BUTTON') out.push(el);
    for (const c of el.children) walk(c);
  };
  walk(root);
  return out;
}

function makeLayer(overrides: Partial<LayerItem> & { id: string; name: string }): LayerItem {
  return {
    type: 'raster',
    visible: true,
    opacity: 1,
    blendMode: 'normal',
    locked: false,
    parentId: null,
    thumbnailUrl: '',
    ...overrides,
  };
}

describe('Layer Mask Clear & Delete targeting', () => {
  let dom: ReturnType<typeof installMiniDom>;
  let root: Root | null = null;

  beforeEach(() => {
    dom = installMiniDom();
    vi.clearAllMocks();
    documentStoreActions.setActiveEditTarget('layer');
  });

  afterEach(() => {
    if (root) {
      act(() => {
        root!.unmount();
      });
      root = null;
    }
    documentStoreActions.setActiveEditTarget('layer');
    dom.cleanup();
  });

  it('isMaskEditTargetActive distinguishes single masked layer, unmasked layer, and multi-select', () => {
    const masked = makeLayer({ id: 'l1', name: 'Layer 1', hasMask: true });
    const plain = makeLayer({ id: 'l2', name: 'Layer 2' });

    expect(layerHasMask(masked)).toBe(true);
    expect(layerHasMask(plain)).toBe(false);

    expect(isMaskEditTargetActive('mask', masked, ['l1'])).toBe(true);
    expect(isMaskEditTargetActive('layer', masked, ['l1'])).toBe(false);
    expect(isMaskEditTargetActive('mask', plain, ['l2'])).toBe(false);
    expect(isMaskEditTargetActive('mask', masked, ['l1', 'l2'])).toBe(false);
  });

  it('useLayerManager: toggleLayerSelection resets edit target on multi-select, clearActiveLayer targets mask, removeLayerMask resets target synchronously', () => {
    let api!: ReturnType<typeof useLayerManager>;
    function Harness() {
      api = useLayerManager({
        dimensions: { width: 256, height: 256, dpi: 72 },
        activeSessionId: 'doc-1',
      });
      return null;
    }

    root = createRoot(dom.container as unknown as Element);
    act(() => {
      root!.render(<Harness />);
    });

    const l1 = makeLayer({ id: 'l1', name: 'Layer 1', hasMask: true, maskEnabled: true });
    const l2 = makeLayer({ id: 'l2', name: 'Layer 2', hasMask: true, maskEnabled: true });
    act(() => {
      api.setLayers([l1, l2]);
      api.layersRef.current = [l1, l2];
      api.setActiveLayerId('l1');
      documentStoreActions.setActiveEditTarget('mask');
    });

    // Clear while mask is active passes targetMask = true
    act(() => {
      api.clearActiveLayer();
    });
    expect(mockNative.clearNativeLayer).toHaveBeenLastCalledWith('doc-1', 'l1', true, true);

    // Multi-selecting a second layer resets activeEditTarget back to 'layer'
    act(() => {
      api.toggleLayerSelection('l2', true, false);
    });
    expect(useDocumentStore.getState().activeEditTarget).toBe('layer');

    // Re-focus single layer's mask, then removeLayerMask synchronously resets edit target to 'layer'
    act(() => {
      api.setActiveLayerId('l1');
      documentStoreActions.setActiveEditTarget('mask');
      api.removeLayerMask('l1');
    });
    expect(useDocumentStore.getState().activeEditTarget).toBe('layer');
    expect(mockNative.removeNativeLayerMask).toHaveBeenCalledWith('doc-1', 'l1', false, true);
  });

  it('useCollabSync: Clear Mask preserves vector strokes & skips sendLayerClear; Delete Selected deletes mask instead of layer', () => {
    const clearActiveLayer = vi.fn();
    const deleteLayer = vi.fn();
    const deleteSelectedLayers = vi.fn();
    const removeLayerMask = vi.fn();
    const showToast = vi.fn();
    const sendLayerClearSpy = vi.spyOn(multiplayerService, 'sendLayerClear').mockImplementation(() => {});

    const vecLayer = makeLayer({
      id: 'vec-1',
      name: 'Vector 1',
      type: 'vector',
      hasMask: true,
      vectorStrokes: [{ id: 's1' } as never],
    });

    let collabApi!: ReturnType<typeof useCollabSync>;
    function Harness({ layers, activeLayerId, selectedLayerIds }: { layers: LayerItem[]; activeLayerId: string; selectedLayerIds: string[] }) {
      collabApi = useCollabSync({
        hasOpenDocument: true,
        dimensions: { width: 256, height: 256, dpi: 72 },
        colorMode: 'color',
        layers,
        activeLayerId,
        selectedLayerIds,
        selectiveUndoRef: { current: () => {} },
        resetZoomAndCenter: vi.fn(),
        navigation: {
          zoom: 1,
          rotation: 0,
          flipX: false,
          flipY: false,
          panX: 0,
          panY: 0,
          setPanAndZoom: vi.fn(),
        } as unknown as Parameters<typeof useCollabSync>[0]['navigation'],
        viewportRef: { current: null },
        resetHistory: vi.fn(),
        setLayers: vi.fn(),
        setActiveLayerId: vi.fn(),
        toggleLock: vi.fn(),
        addLayer: vi.fn(() => vecLayer),
        addRemoteLayer: vi.fn(),
        deleteLayer,
        deleteRemoteLayer: vi.fn(),
        applyRemoteLayerUpdate: vi.fn(),
        applyRemoteLayerTree: vi.fn(),
        applyRemoteMaskData: vi.fn(),
        deleteSelectedLayers,
        groupSelectedLayers: vi.fn(),
        syncRemoteDocument: vi.fn(),
        renameLayer: vi.fn(),
        toggleVisibility: vi.fn(),
        setOpacity: vi.fn(),
        clearActiveLayer,
        removeLayerMask,
        updateLayerThumbnail: vi.fn(),
        showToast,
      });
      return null;
    }

    root = createRoot(dom.container as unknown as Element);
    act(() => {
      root!.render(
        <Harness layers={[vecLayer]} activeLayerId="vec-1" selectedLayerIds={['vec-1']} />
      );
      documentStoreActions.setActiveEditTarget('mask');
    });

    // Clear with mask active: calls clearActiveLayer, preserves vectorStrokes, does NOT call sendLayerClear
    act(() => {
      collabApi.handleClearActiveLayer();
    });
    expect(clearActiveLayer).toHaveBeenCalledTimes(1);
    expect(vecLayer.vectorStrokes).toHaveLength(1);
    expect(sendLayerClearSpy).not.toHaveBeenCalled();

    // Delete with mask active: calls removeLayerMask, NOT deleteLayer / deleteSelectedLayers
    act(() => {
      collabApi.handleDeleteSelectedLayers();
    });
    expect(removeLayerMask).toHaveBeenCalledWith('vec-1');
    expect(deleteLayer).not.toHaveBeenCalled();
    expect(deleteSelectedLayers).not.toHaveBeenCalled();

    // Locked ancestor folder blocks mask delete with 'Group is locked'
    const lockedFolder = makeLayer({ id: 'f1', name: 'Folder', type: 'folder', locked: true });
    const child = makeLayer({ id: 'c1', name: 'Child', parentId: 'f1', hasMask: true });
    act(() => {
      root!.render(
        <Harness layers={[lockedFolder, child]} activeLayerId="c1" selectedLayerIds={['c1']} />
      );
      documentStoreActions.setActiveEditTarget('mask');
    });
    removeLayerMask.mockClear();
    act(() => {
      collabApi.handleDeleteSelectedLayers();
    });
    expect(removeLayerMask).not.toHaveBeenCalled();
    expect(showToast).toHaveBeenCalledWith('Group is locked');

    sendLayerClearSpy.mockRestore();
  });

  it('useDrawingHistory.clearCanvas (File > Clear Canvas) clears mask when mask is active and preserves vector strokes', async () => {
    const vecLayer = makeLayer({
      id: 'vec-1',
      name: 'Vector 1',
      type: 'vector',
      hasMask: true,
      vectorStrokes: [{ id: 's1' } as never],
    });
    const layersRef = { current: [vecLayer] as LayerItem[] | undefined };
    const dimsRef = { current: { width: 256, height: 256, dpi: 72 } };
    const activeIdRef = { current: 'vec-1' };
    const colorModeRef = { current: 'color' as const };
    const sendLayerClearSpy = vi.spyOn(multiplayerService, 'sendLayerClear').mockImplementation(() => {});

    let histApi!: ReturnType<typeof useDrawingHistory>;
    function Harness() {
      histApi = useDrawingHistory({
        activeSessionId: 'doc-1',
        activeLayerId: 'vec-1',
        activeLayerLocked: false,
        dimensions: dimsRef.current,
        dimensionsRef: dimsRef,
        activeLayerIdRef: activeIdRef,
        colorModeRef,
        layersRef,
        onUpdateLayerThumbnail: vi.fn(),
        onUpdateMaskThumbnailRef: { current: undefined },
        isDrawingRef: { current: false },
        lastStrokeEndRef: { current: null },
        abortActiveStrokeRef: { current: () => {} },
      });
      return null;
    }

    root = createRoot(dom.container as unknown as Element);
    act(() => {
      root!.render(<Harness />);
      documentStoreActions.setActiveEditTarget('mask');
    });

    await act(async () => {
      histApi.clearCanvas();
      await Promise.resolve();
    });

    expect(mockNative.clearNativeLayer).toHaveBeenLastCalledWith('doc-1', 'vec-1', true, true);
    expect(vecLayer.vectorStrokes).toHaveLength(1);
    expect(sendLayerClearSpy).not.toHaveBeenCalled();
    sendLayerClearSpy.mockRestore();
  });

  it('RightSidebar Trash icon deletes the Layer Mask when mask is active and deletes layer(s) otherwise', () => {
    const onDeleteLayer = vi.fn();
    const onDeleteSelectedLayers = vi.fn();
    const onRemoveLayerMask = vi.fn();

    const onlyLayer = makeLayer({ id: 'layer-1', name: 'Layer 1', hasMask: true, maskEnabled: true });
    const renderSidebar = (
      layers: LayerItem[],
      activeEditTarget: 'layer' | 'mask',
      selectedLayerIds: string[]
    ) => {
      act(() => {
        root!.render(
          <RightSidebar
            dockedMode="layers"
            hideColorPanel
            hasOpenDocument
            layers={layers}
            activeLayerId={layers[layers.length - 1].id}
            selectedLayerIds={selectedLayerIds}
            activeEditTarget={activeEditTarget}
            historyList={[]}
            historyIndex={-1}
            onJumpToHistory={vi.fn()}
            canUndo={false}
            canRedo={false}
            onUndo={vi.fn()}
            onRedo={vi.fn()}
            onSelectLayer={vi.fn()}
            onAddLayer={vi.fn()}
            onDuplicateLayer={vi.fn()}
            onDeleteLayer={onDeleteLayer}
            onDeleteSelectedLayers={onDeleteSelectedLayers}
            onRemoveLayerMask={onRemoveLayerMask}
            onToggleVisibility={vi.fn()}
            onSetOpacity={vi.fn()}
            onSetBlendMode={vi.fn()}
            onToggleLock={vi.fn()}
            onToggleAlphaLock={vi.fn()}
            onToggleClipping={vi.fn()}
            onToggleCollapse={vi.fn()}
            onRenameLayer={vi.fn()}
            onMoveLayerToFolder={vi.fn()}
            onAddLayerMask={vi.fn()}
            onOpenAdjustmentModal={vi.fn()}
            onOpenLayerStylesModal={vi.fn()}
          />
        );
      });
    };

    root = createRoot(dom.container as unknown as Element);

    // 1. Single layer with mask active -> Trash icon says "Delete Layer Mask" and calls onRemoveLayerMask
    renderSidebar([onlyLayer], 'mask', ['layer-1']);
    let trashBtn = findButtons(dom.container).find(
      (b) => b.getAttribute('title') === 'Delete Layer Mask'
    );
    expect(trashBtn).toBeDefined();
    expect(trashBtn?.disabled).toBe(false);
    act(() => {
      trashBtn!.click();
    });
    expect(onRemoveLayerMask).toHaveBeenCalledWith('layer-1');
    expect(onDeleteLayer).not.toHaveBeenCalled();

    // 2. Locked layer with mask active -> Trash icon disabled with "Unlock layer to delete"
    const lockedLayer = makeLayer({ id: 'layer-1', name: 'Layer 1', hasMask: true, locked: true });
    renderSidebar([lockedLayer], 'mask', ['layer-1']);
    trashBtn = findButtons(dom.container).find(
      (b) => b.getAttribute('title') === 'Unlock layer to delete'
    );
    expect(trashBtn).toBeDefined();
    expect(trashBtn?.disabled).toBe(true);

    // 3. Multi-select -> Trash icon targets layers (even if activeEditTarget were still 'mask')
    const l2 = makeLayer({ id: 'layer-2', name: 'Layer 2', hasMask: true });
    onRemoveLayerMask.mockClear();
    renderSidebar([onlyLayer, l2], 'mask', ['layer-1', 'layer-2']);
    trashBtn = findButtons(dom.container).find(
      (b) => b.getAttribute('title') === 'Delete Layer'
    );
    expect(trashBtn).toBeDefined();
    act(() => {
      trashBtn!.click();
    });
    expect(onDeleteSelectedLayers).toHaveBeenCalledTimes(1);
    expect(onRemoveLayerMask).not.toHaveBeenCalled();
  });

  it('useAppMenuSections reuses existing labels and enables Layer > Delete Layer on a single masked layer', () => {
    const removeLayerMask = vi.fn();
    const deleteLayer = vi.fn();
    const onlyLayer = makeLayer({ id: 'layer-1', name: 'Layer 1', hasMask: true });

    let sections!: ReturnType<typeof useAppMenuSections>;
    function Harness() {
      sections = useAppMenuSections({
        hasOpenDocument: true,
        dimensions: { width: 256, height: 256, dpi: 72 },
        layers: [onlyLayer],
        selectedLayerIds: ['layer-1'],
        activeLayer: onlyLayer,
        activeLayerId: 'layer-1',
        selection: null,
        canUndo: false,
        canRedo: false,
        flipX: false,
        flipY: false,
        perspectiveRuler: null,
        changeLayerRulers: vi.fn(),
        softProofSettings: {
          enabled: false,
          standard: 'japan-color-2001',
          gamutWarning: false,
          gamutWarningColor: '#00ff00',
        },
        activeAnimationTimeline: null,
        clearCanvas: vi.fn(),
        handleUndo: vi.fn(),
        redo: vi.fn(),
        handleTriggerOpenFile: vi.fn(),
        handleTriggerImport3DFile: vi.fn(),
        handleSave: vi.fn(),
        handleSaveAs: vi.fn(),
        handleExportImage: vi.fn(),
        handleCutSelection: vi.fn(),
        handleCopySelection: vi.fn(),
        handleMoveSelectionToNewLayer: vi.fn(),
        handleClearSelection: vi.fn(),
        handleDeleteOutsideSelection: vi.fn(),
        handleCopySelectedLayer: vi.fn(),
        handlePasteSelectedLayer: vi.fn(),
        handleTriggerPasteFromFile: vi.fn(),
        handleDeleteSelectedLayer: vi.fn(),
        handleClearActiveLayer: vi.fn(),
        handleStartTransform: vi.fn(),
        handleDeselect: vi.fn(),
        handleFillSelectionColor: vi.fn(),
        handleOpenTonalModal: vi.fn(),
        handleApplyReverseGradient: vi.fn(),
        handleSelectAll: vi.fn(),
        handleInvertSelection: vi.fn(),
        handleExpandSelection: vi.fn(),
        handleContractSelection: vi.fn(),
        handleFeatherSelection: vi.fn(),
        handleAddLayer: vi.fn(),
        handleOpenAdjustmentModal: vi.fn(),
        addLayerMask: vi.fn(),
        removeLayerMask,
        toggleLayerMask: vi.fn(),
        toggleMaskLinked: vi.fn(),
        duplicateLayer: vi.fn(),
        handleMergeDown: vi.fn(),
        handleOpenLayerStylesModal: vi.fn(),
        toggleLayerColor: vi.fn(),
        handleConvertLayer: vi.fn(),
        deleteLayer,
        handleOpenFilter: vi.fn(),
        zoomIn: vi.fn(),
        zoomOut: vi.fn(),
        resetZoomAndCenter: vi.fn(),
        resetZoomTo100: vi.fn(),
        resetRotation: vi.fn(),
        toggleFlipHorizontal: vi.fn(),
        toggleFlipVertical: vi.fn(),
        resetViewFlip: vi.fn(),
        handleUpdateAnimationTimeline: vi.fn(),
        handleAddAnimationCel: vi.fn(),
        showToast: vi.fn(),
      });
      return null;
    }

    root = createRoot(dom.container as unknown as Element);
    act(() => {
      documentStoreActions.setActiveEditTarget('mask');
      root!.render(<Harness />);
    });

    const editMenu = sections.find((s) => s.id === 'edit');
    const editClear = editMenu?.items.find((i) => i.id === 'edit-delete');
    expect(editClear?.label).toBe('Clear Active Layer');

    const layerMenu = sections.find((s) => s.id === 'layer');
    const layerDelete = layerMenu?.items.find((i) => i.id === 'layer-delete');
    expect(layerDelete?.label).toBe('Delete Layer Mask');
    expect(layerDelete?.disabled).toBe(false);

    act(() => {
      layerDelete?.onClick?.();
    });
    expect(removeLayerMask).toHaveBeenCalledWith('layer-1');
    expect(deleteLayer).not.toHaveBeenCalled();
  });

  it('useLayerManager.removeLayerMask(id, true) applies on raster layers and ignores non-raster layers', () => {
    const raster = makeLayer({ id: 'r1', name: 'Raster', type: 'raster', hasMask: true, maskEnabled: true });
    const vector = makeLayer({ id: 'v1', name: 'Vector', type: 'vector', hasMask: true, maskEnabled: true });
    const adj = makeLayer({ id: 'a1', name: 'Adj', type: 'adjustment', hasMask: true, maskEnabled: true });
    let api!: ReturnType<typeof useLayerManager>;

    function Harness() {
      api = useLayerManager({
        dimensions: { width: 256, height: 256, dpi: 72 },
        activeSessionId: 'doc-1',
      });
      return null;
    }

    root = createRoot(dom.container as unknown as Element);
    act(() => {
      root!.render(<Harness />);
    });
    act(() => {
      api.setLayers([raster, vector, adj]);
      api.layersRef.current = [raster, vector, adj];
      api.setActiveLayerId('r1');
      documentStoreActions.setActiveEditTarget('mask');
    });

    // Non-raster layers are ignored when apply === true
    act(() => {
      api.removeLayerMask('v1', true);
      api.removeLayerMask('a1', true);
    });
    expect(mockNative.removeNativeLayerMask).not.toHaveBeenCalled();
    expect(api.layersRef.current.find((l) => l.id === 'v1')?.hasMask).toBe(true);
    expect(api.layersRef.current.find((l) => l.id === 'a1')?.hasMask).toBe(true);

    // Raster layer applies mask, calls native bridge with apply=true, and resets edit target
    act(() => {
      api.removeLayerMask('r1', true);
    });
    expect(useDocumentStore.getState().activeEditTarget).toBe('layer');
    expect(api.layersRef.current.find((l) => l.id === 'r1')?.hasMask).toBeUndefined();
    expect(mockNative.removeNativeLayerMask).toHaveBeenCalledWith('doc-1', 'r1', true, true);
  });

  it('RightSidebar mask context menu places Apply Mask directly above Delete Mask and disables it on non-raster/locked layers', () => {
    const onRemoveLayerMask = vi.fn();
    const raster = makeLayer({ id: 'r1', name: 'Raster 1', type: 'raster', hasMask: true });
    const vector = makeLayer({ id: 'v1', name: 'Vector 1', type: 'vector', hasMask: true });
    const adj = makeLayer({ id: 'a1', name: 'Adj 1', type: 'adjustment', hasMask: true });
    const locked = makeLayer({ id: 'lk1', name: 'Locked 1', type: 'raster', hasMask: true, locked: true });

    root = createRoot(dom.container as unknown as Element);
    const renderAndOpenContextMenu = (layers: LayerItem[], targetId: string) => {
      act(() => {
        root!.render(
          <RightSidebar
            dockedMode="layers"
            hideColorPanel
            hasOpenDocument
            layers={layers}
            activeLayerId={layers[0].id}
            selectedLayerIds={[layers[0].id]}
            activeEditTarget="layer"
            historyList={[]}
            historyIndex={-1}
            onJumpToHistory={vi.fn()}
            canUndo={false}
            canRedo={false}
            onUndo={vi.fn()}
            onRedo={vi.fn()}
            onSelectLayer={vi.fn()}
            onAddLayer={vi.fn()}
            onDuplicateLayer={vi.fn()}
            onDeleteLayer={vi.fn()}
            onToggleVisibility={vi.fn()}
            onToggleLock={vi.fn()}
            onToggleAlphaLock={vi.fn()}
            onToggleClipping={vi.fn()}
            onToggleCollapse={vi.fn()}
            onSetOpacity={vi.fn()}
            onSetBlendMode={vi.fn()}
            onRenameLayer={vi.fn()}
            onMoveLayerToFolder={vi.fn()}
            onRemoveLayerMask={onRemoveLayerMask}
            onToggleLayerMask={vi.fn()}
            onToggleMaskLinked={vi.fn()}
            onAddLayerMask={vi.fn()}
            onOpenAdjustmentModal={vi.fn()}
            onOpenLayerStylesModal={vi.fn()}
          />
        );
      });

      const findByAttr = (node: MiniEl, attr: string, val: string): MiniEl | null => {
        if (node.getAttribute(attr) === val) return node;
        for (const c of node.childNodes) {
          if (c instanceof MiniEl) {
            const hit = findByAttr(c, attr, val);
            if (hit) return hit;
          }
        }
        return null;
      };
      const maskThumbEl = findByAttr(dom.container, 'data-testid', `layer-mask-thumb-${targetId}`);
      expect(maskThumbEl).not.toBeNull();
      act(() => {
        const propsKey = Object.keys(maskThumbEl!).find((k) => k.startsWith('__reactProps$'));
        const onContextMenu = propsKey
          ? (maskThumbEl as unknown as Record<string, { onContextMenu?: (e: unknown) => void }>)[
              propsKey
            ]?.onContextMenu
          : undefined;
        expect(typeof onContextMenu).toBe('function');
        onContextMenu!({
          preventDefault: () => {},
          stopPropagation: () => {},
          clientX: 40,
          clientY: 40,
        });
      });
    };

    // 1. Unlocked raster layer -> Apply Mask sits directly above Delete Mask and calls onRemoveLayerMask(id, true)
    renderAndOpenContextMenu([raster], 'r1');
    const buttons = findButtons(dom.doc.body);
    const applyIdx = buttons.findIndex((b) => b.textContent === 'Apply Mask');
    const deleteIdx = buttons.findIndex((b) => b.textContent === 'Delete Mask');
    expect(applyIdx).toBeGreaterThanOrEqual(0);
    expect(deleteIdx).toBe(applyIdx + 1);
    expect(buttons[applyIdx].disabled).toBe(false);
    act(() => {
      buttons[applyIdx].click();
    });
    expect(onRemoveLayerMask).toHaveBeenCalledWith('r1', true);

    // 2. Vector layer -> Apply Mask disabled with rasterize tooltip
    onRemoveLayerMask.mockClear();
    renderAndOpenContextMenu([vector], 'v1');
    const vecApply = findButtons(dom.doc.body).find((b) => b.textContent === 'Apply Mask');
    expect(vecApply?.disabled).toBe(true);
    expect(vecApply?.getAttribute('title')).toBe('Rasterize layer to apply mask');

    // 3. Adjustment layer -> Apply Mask disabled with raster-only tooltip
    renderAndOpenContextMenu([adj], 'a1');
    const adjApply = findButtons(dom.doc.body).find((b) => b.textContent === 'Apply Mask');
    expect(adjApply?.disabled).toBe(true);
    expect(adjApply?.getAttribute('title')).toBe('Only available on raster layers');

    // 4. Locked raster layer -> Apply Mask disabled with unlock tooltip
    renderAndOpenContextMenu([locked], 'lk1');
    const lockedApply = findButtons(dom.doc.body).find((b) => b.textContent === 'Apply Mask');
    expect(lockedApply?.disabled).toBe(true);
    expect(lockedApply?.getAttribute('title')).toBe('Unlock layer to apply mask');
  });

  it('right-clicking the Layer Mask thumbnail shows only Layer Mask actions, while right-clicking the Layer row keeps Add Layer Mask (disabled when a mask exists)', () => {
    const onSelectLayer = vi.fn();
    const onSelectEditTarget = vi.fn();
    const onAddLayerMask = vi.fn();
    const adj = makeLayer({
      id: 'a1',
      name: 'Hue/Saturation/Luminosity 1',
      type: 'adjustment',
      hasMask: true,
    });
    const plain = makeLayer({
      id: 'p1',
      name: 'Plain Layer',
      type: 'raster',
      hasMask: false,
    });

    root = createRoot(dom.container as unknown as Element);
    act(() => {
      root!.render(
        <RightSidebar
          dockedMode="layers"
          hideColorPanel
          hasOpenDocument
          layers={[plain, adj]}
          activeLayerId="a1"
          selectedLayerIds={['a1']}
          activeEditTarget="layer"
          onSelectEditTarget={onSelectEditTarget}
          historyList={[]}
          historyIndex={-1}
          onJumpToHistory={vi.fn()}
          canUndo={false}
          canRedo={false}
          onUndo={vi.fn()}
          onRedo={vi.fn()}
          onSelectLayer={onSelectLayer}
          onAddLayer={vi.fn()}
          onDuplicateLayer={vi.fn()}
          onDeleteLayer={vi.fn()}
          onToggleVisibility={vi.fn()}
          onToggleLock={vi.fn()}
          onToggleAlphaLock={vi.fn()}
          onToggleClipping={vi.fn()}
          onToggleCollapse={vi.fn()}
          onSetOpacity={vi.fn()}
          onSetBlendMode={vi.fn()}
          onRenameLayer={vi.fn()}
          onMoveLayerToFolder={vi.fn()}
          onSetLayerColorLabel={vi.fn()}
          onSoloLayer={vi.fn()}
          onRemoveLayerMask={vi.fn()}
          onToggleLayerMask={vi.fn()}
          onToggleMaskLinked={vi.fn()}
          onAddLayerMask={onAddLayerMask}
          onOpenAdjustmentModal={vi.fn()}
          onOpenLayerStylesModal={vi.fn()}
        />
      );
    });

    const findByAttr = (node: MiniEl, attr: string, val: string): MiniEl | null => {
      if (node.getAttribute(attr) === val) return node;
      for (const c of node.childNodes) {
        if (c instanceof MiniEl) {
          const hit = findByAttr(c, attr, val);
          if (hit) return hit;
        }
      }
      return null;
    };

    const maskThumb = findByAttr(dom.container, 'data-testid', 'layer-mask-thumb-a1');
    expect(maskThumb).not.toBeNull();
    act(() => {
      const propsKey = Object.keys(maskThumb!).find((k) => k.startsWith('__reactProps$'));
      const onContextMenu = propsKey
        ? (maskThumb as unknown as Record<string, { onContextMenu?: (e: unknown) => void }>)[
            propsKey
          ]?.onContextMenu
        : undefined;
      expect(typeof onContextMenu).toBe('function');
      onContextMenu!({
        preventDefault: () => {},
        stopPropagation: () => {},
        clientX: 60,
        clientY: 60,
      });
    });

    expect(onSelectLayer).toHaveBeenCalledWith('a1');
    expect(onSelectEditTarget).toHaveBeenCalledWith('mask');

    const menuEl = findByAttr(dom.doc.body, 'role', 'menu');
    expect(menuEl).not.toBeNull();
    const menuButtons = findButtons(menuEl!);
    expect(menuButtons.map((b) => b.textContent)).toEqual([
      'Disable Mask',
      'Unlink Mask',
      'Apply Mask',
      'Delete Mask',
    ]);
    expect(findByAttr(menuEl!, 'data-testid', 'context-menu-color-labels')).toBeNull();
    expect(findByAttr(menuEl!, 'data-testid', 'context-menu-solo-btn')).toBeNull();
    expect(menuEl!.textContent).not.toContain('Hue/Saturation/Luminosity 1');
    expect(menuEl!.textContent).not.toContain('Edit Adjustment...');
    expect(menuEl!.textContent).not.toContain('Duplicate');
    expect(menuEl!.textContent).not.toContain('Rename');

    // Right-clicking a masked layer row opens the full Layer context menu with disabled Add Layer Mask (not the 4 mask actions)
    const rowEl = findByAttr(dom.container, 'data-layer-id', 'a1');
    expect(rowEl).not.toBeNull();
    act(() => {
      const propsKey = Object.keys(rowEl!).find((k) => k.startsWith('__reactProps$'));
      const onContextMenu = propsKey
        ? (rowEl as unknown as Record<string, { onContextMenu?: (e: unknown) => void }>)[
            propsKey
          ]?.onContextMenu
        : undefined;
      onContextMenu!({
        preventDefault: () => {},
        stopPropagation: () => {},
        clientX: 60,
        clientY: 60,
      });
    });

    const fullMenuEl = findByAttr(dom.doc.body, 'role', 'menu');
    expect(findByAttr(fullMenuEl!, 'data-testid', 'context-menu-color-labels')).not.toBeNull();
    expect(findByAttr(fullMenuEl!, 'data-testid', 'context-menu-solo-btn')).not.toBeNull();
    expect(fullMenuEl!.textContent).toContain('Edit Adjustment...');
    const maskedLayerButtons = findButtons(fullMenuEl!);
    const disabledAddBtn = maskedLayerButtons.find((b) => b.textContent === 'Add Layer Mask');
    expect(disabledAddBtn).toBeDefined();
    expect(disabledAddBtn?.disabled).toBe(true);
    expect(disabledAddBtn?.getAttribute('title')).toBeNull();
    expect(maskedLayerButtons.map((b) => b.textContent)).not.toContain('Disable Mask');
    expect(maskedLayerButtons.map((b) => b.textContent)).not.toContain('Unlink Mask');
    expect(maskedLayerButtons.map((b) => b.textContent)).not.toContain('Apply Mask');
    expect(maskedLayerButtons.map((b) => b.textContent)).not.toContain('Delete Mask');
    act(() => {
      disabledAddBtn!.click();
    });
    expect(onAddLayerMask).not.toHaveBeenCalled();

    // Right-clicking an unmasked layer row shows an enabled Add Layer Mask button that invokes onAddLayerMask
    const plainRowEl = findByAttr(dom.container, 'data-layer-id', 'p1');
    expect(plainRowEl).not.toBeNull();
    act(() => {
      const propsKey = Object.keys(plainRowEl!).find((k) => k.startsWith('__reactProps$'));
      const onContextMenu = propsKey
        ? (plainRowEl as unknown as Record<string, { onContextMenu?: (e: unknown) => void }>)[
            propsKey
          ]?.onContextMenu
        : undefined;
      onContextMenu!({
        preventDefault: () => {},
        stopPropagation: () => {},
        clientX: 60,
        clientY: 60,
      });
    });

    const plainMenuEl = findByAttr(dom.doc.body, 'role', 'menu');
    const enabledAddBtn = findButtons(plainMenuEl!).find((b) => b.textContent === 'Add Layer Mask');
    expect(enabledAddBtn).toBeDefined();
    expect(enabledAddBtn?.disabled).toBe(false);
    expect(enabledAddBtn?.getAttribute('title')).toBe('Add Layer Mask (Alt+click to invert)');
    act(() => {
      enabledAddBtn!.click();
    });
    expect(onAddLayerMask).toHaveBeenCalledTimes(1);
    expect(onAddLayerMask.mock.calls[0][0]).toBe('p1');
    expect(Boolean(onAddLayerMask.mock.calls[0][1]?.invert)).toBe(false);
  });

  it('RightSidebar context menu renders shortcut hints separately for Transform Folder, Group, and Ungroup, places Ungroup directly under Group for regular folders, and hides it on non-folders/frame-folders', () => {
    const onUngroupLayers = vi.fn();
    const folder = makeLayer({ id: 'f1', name: 'Folder 1', type: 'folder' });
    const lockedFolder = makeLayer({ id: 'f-lock', name: 'Locked Folder', type: 'folder', locked: true });
    const frameFolder = makeLayer({ id: 'ff1', name: 'Frame 1', type: 'frame-folder' });
    const raster = makeLayer({ id: 'r1', name: 'Layer 1', type: 'raster' });

    const allLayers = [folder, lockedFolder, frameFolder, raster];
    root = createRoot(dom.container as unknown as Element);

    const openRowContextMenu = (targetId: string) => {
      act(() => {
        root!.render(
          <RightSidebar
            dockedMode="layers"
            hideColorPanel
            hasOpenDocument
            layers={allLayers}
            activeLayerId={targetId}
            selectedLayerIds={[targetId]}
            activeEditTarget="layer"
            historyList={[]}
            historyIndex={-1}
            onJumpToHistory={vi.fn()}
            canUndo={false}
            canRedo={false}
            onUndo={vi.fn()}
            onRedo={vi.fn()}
            onSelectLayer={vi.fn()}
            onTransformLayer={vi.fn()}
            onGroupSelectedLayers={vi.fn()}
            onUngroupLayers={onUngroupLayers}
            onAddLayer={vi.fn()}
            onDuplicateLayer={vi.fn()}
            onDeleteLayer={vi.fn()}
            onToggleVisibility={vi.fn()}
            onToggleLock={vi.fn()}
            onToggleAlphaLock={vi.fn()}
            onToggleClipping={vi.fn()}
            onToggleCollapse={vi.fn()}
            onSetOpacity={vi.fn()}
            onSetBlendMode={vi.fn()}
            onRenameLayer={vi.fn()}
            onMoveLayerToFolder={vi.fn()}
          />
        );
      });

      const findByAttr = (node: MiniEl, attr: string, val: string): MiniEl | null => {
        if (node.getAttribute(attr) === val) return node;
        for (const c of node.childNodes) {
          if (c instanceof MiniEl) {
            const hit = findByAttr(c, attr, val);
            if (hit) return hit;
          }
        }
        return null;
      };

      const rowEl = findByAttr(dom.container, 'data-layer-id', targetId);
      expect(rowEl).not.toBeNull();
      act(() => {
        const propsKey = Object.keys(rowEl!).find((k) => k.startsWith('__reactProps$'));
        const onContextMenu = propsKey
          ? (rowEl as unknown as Record<string, { onContextMenu?: (e: unknown) => void }>)[
              propsKey
            ]?.onContextMenu
          : undefined;
        onContextMenu!({
          preventDefault: () => {},
          stopPropagation: () => {},
          clientX: 40,
          clientY: 40,
        });
      });

      const menuEl = findByAttr(dom.doc.body, 'role', 'menu');
      expect(menuEl).not.toBeNull();
      return findButtons(menuEl!);
    };

    const getSpans = (btn: MiniEl) =>
      btn.childNodes.filter((c): c is MiniEl => c instanceof MiniEl && c.tagName === 'SPAN');

    // 1. Unlocked regular folder -> Transform Folder, Group, and Ungroup render clean labels + right-aligned shortcut hints
    const folderButtons = openRowContextMenu('f1');
    const transformBtn = folderButtons.find(
      (b) => b.getAttribute('data-testid') === 'context-menu-transform-folder'
    );
    expect(transformBtn).toBeDefined();
    expect(getSpans(transformBtn!).map((s) => s.textContent)).toEqual(['Transform Folder', 'Ctrl+T']);

    const groupIdx = folderButtons.findIndex(
      (b) => b.getAttribute('data-testid') === 'context-menu-group'
    );
    const ungroupIdx = folderButtons.findIndex(
      (b) => b.getAttribute('data-testid') === 'context-menu-ungroup'
    );
    expect(groupIdx).toBeGreaterThanOrEqual(0);
    expect(ungroupIdx).toBe(groupIdx + 1);
    expect(getSpans(folderButtons[groupIdx]).map((s) => s.textContent)).toEqual(['Group', 'Ctrl+G']);
    expect(getSpans(folderButtons[ungroupIdx]).map((s) => s.textContent)).toEqual([
      'Ungroup',
      'Ctrl+Shift+G',
    ]);
    expect(folderButtons[ungroupIdx].disabled).toBe(false);
    act(() => {
      folderButtons[ungroupIdx].click();
    });
    expect(onUngroupLayers).toHaveBeenCalledWith('f1');

    // 2. Locked regular folder -> Ungroup shown as disabled with lock tooltip
    onUngroupLayers.mockClear();
    const lockedButtons = openRowContextMenu('f-lock');
    const lockedUngroup = lockedButtons.find(
      (b) => b.getAttribute('data-testid') === 'context-menu-ungroup'
    );
    expect(lockedUngroup).toBeDefined();
    expect(lockedUngroup?.disabled).toBe(true);
    expect(lockedUngroup?.getAttribute('title')).toBe('Group is locked');

    // 3. Raster layer -> Ungroup hidden
    const rasterButtons = openRowContextMenu('r1');
    expect(
      rasterButtons.find((b) => b.getAttribute('data-testid') === 'context-menu-ungroup')
    ).toBeUndefined();

    // 4. Frame border folder -> Ungroup hidden
    const frameButtons = openRowContextMenu('ff1');
    expect(
      frameButtons.find((b) => b.getAttribute('data-testid') === 'context-menu-ungroup')
    ).toBeUndefined();

    // 5. Shortcut registration check
    const cmd = DEFAULT_COMMANDS.find((c) => c.id === 'layer.ungroup');
    expect(cmd?.category).toBe('Layer');
    expect(cmd?.defaultShortcut).toBe('Ctrl+Shift+G');
  });

  it('Layer > Layer Mask places Apply Layer Mask above Delete Layer Mask and exposes layer.applyMask shortcut defaulting to None', () => {
    const cmd = DEFAULT_COMMANDS.find((c) => c.id === 'layer.applyMask');
    expect(cmd).toBeDefined();
    expect(cmd?.category).toBe('Layer');
    expect(cmd?.label).toBe('Apply Layer Mask');
    expect(cmd?.defaultShortcut).toBe('');

    const mgr = new ShortcutManager(DEFAULT_COMMANDS);
    expect(mgr.getShortcut('layer.applyMask')).toBe('');
    mgr.setOverrides({ 'layer.applyMask': 'Ctrl+Alt+M' });
    expect(mgr.getShortcut('layer.applyMask')).toBe('Ctrl+Alt+M');

    const prevSettings = useUiStore.getState().appSettings;
    useUiStore.setState({
      appSettings: {
        ...prevSettings,
        shortcuts: { ...prevSettings.shortcuts, 'layer.applyMask': 'Ctrl+Alt+M' },
      },
    });
    try {
      const removeLayerMask = vi.fn();
      const raster = makeLayer({ id: 'r1', name: 'Raster 1', type: 'raster', hasMask: true });
      const vector = makeLayer({ id: 'v1', name: 'Vector 1', type: 'vector', hasMask: true });

      let sections!: ReturnType<typeof useAppMenuSections>;
      function Harness({ active }: { active: LayerItem }) {
        sections = useAppMenuSections({
          hasOpenDocument: true,
          dimensions: { width: 256, height: 256, dpi: 72 },
          layers: [raster, vector],
          selectedLayerIds: [active.id],
          activeLayer: active,
          activeLayerId: active.id,
          selection: null,
          canUndo: false,
          canRedo: false,
          flipX: false,
          flipY: false,
          perspectiveRuler: null,
          changeLayerRulers: vi.fn(),
          softProofSettings: {
            enabled: false,
            standard: 'japan-color-2001',
            gamutWarning: false,
            gamutWarningColor: '#00ff00',
          },
          activeAnimationTimeline: null,
          clearCanvas: vi.fn(),
          handleUndo: vi.fn(),
          redo: vi.fn(),
          handleTriggerOpenFile: vi.fn(),
          handleTriggerImport3DFile: vi.fn(),
          handleSave: vi.fn(),
          handleSaveAs: vi.fn(),
          handleExportImage: vi.fn(),
          handleCutSelection: vi.fn(),
          handleCopySelection: vi.fn(),
          handleMoveSelectionToNewLayer: vi.fn(),
          handleClearSelection: vi.fn(),
          handleDeleteOutsideSelection: vi.fn(),
          handleCopySelectedLayer: vi.fn(),
          handlePasteSelectedLayer: vi.fn(),
          handleTriggerPasteFromFile: vi.fn(),
          handleDeleteSelectedLayer: vi.fn(),
          handleClearActiveLayer: vi.fn(),
          handleStartTransform: vi.fn(),
          handleDeselect: vi.fn(),
          handleFillSelectionColor: vi.fn(),
          handleOpenTonalModal: vi.fn(),
          handleApplyReverseGradient: vi.fn(),
          handleSelectAll: vi.fn(),
          handleInvertSelection: vi.fn(),
          handleExpandSelection: vi.fn(),
          handleContractSelection: vi.fn(),
          handleFeatherSelection: vi.fn(),
          handleAddLayer: vi.fn(),
          handleOpenAdjustmentModal: vi.fn(),
          addLayerMask: vi.fn(),
          removeLayerMask,
          toggleLayerMask: vi.fn(),
          toggleMaskLinked: vi.fn(),
          duplicateLayer: vi.fn(),
          handleMergeDown: vi.fn(),
          handleOpenLayerStylesModal: vi.fn(),
          toggleLayerColor: vi.fn(),
          handleConvertLayer: vi.fn(),
          deleteLayer: vi.fn(),
          handleOpenFilter: vi.fn(),
          zoomIn: vi.fn(),
          zoomOut: vi.fn(),
          resetZoomAndCenter: vi.fn(),
          resetZoomTo100: vi.fn(),
          resetRotation: vi.fn(),
          toggleFlipHorizontal: vi.fn(),
          toggleFlipVertical: vi.fn(),
          resetViewFlip: vi.fn(),
          handleUpdateAnimationTimeline: vi.fn(),
          handleAddAnimationCel: vi.fn(),
          showToast: vi.fn(),
        });
        return null;
      }

      root = createRoot(dom.container as unknown as Element);
      act(() => {
        root!.render(<Harness active={raster} />);
      });

      const layerMenu = sections.find((s) => s.id === 'layer');
      const maskSub = layerMenu?.items.find((i) => i.id === 'layer-mask-submenu')?.submenu ?? [];
      expect(maskSub.map((i) => i.id)).toEqual([
        'layer-mask-add',
        'layer-mask-add-inverted',
        'layer-mask-div-1',
        'layer-mask-toggle',
        'layer-mask-link',
        'layer-mask-div-2',
        'layer-mask-apply',
        'layer-mask-delete',
      ]);
      expect(maskSub[2].divider).toBe(true);
      expect(maskSub[5].divider).toBe(true);
      const applyIdx = maskSub.findIndex((i) => i.id === 'layer-mask-apply');
      const deleteIdx = maskSub.findIndex((i) => i.id === 'layer-mask-delete');
      expect(applyIdx).toBeGreaterThanOrEqual(0);
      expect(deleteIdx).toBe(applyIdx + 1);
      expect(maskSub[applyIdx].label).toBe('Apply Layer Mask');
      expect(maskSub[applyIdx].shortcut).toBe(adaptShortcutTextForPlatform('Ctrl+Alt+M'));
      expect(maskSub[applyIdx].disabled).toBe(false);

      act(() => {
        maskSub[applyIdx].onClick?.();
      });
      expect(removeLayerMask).toHaveBeenCalledWith('r1', true);

      // Non-raster vector layer -> Apply Layer Mask disabled, Delete Layer Mask still enabled
      act(() => {
        root!.render(<Harness active={vector} />);
      });
      const vecMaskSub =
        sections.find((s) => s.id === 'layer')?.items.find((i) => i.id === 'layer-mask-submenu')
          ?.submenu ?? [];
      expect(vecMaskSub.find((i) => i.id === 'layer-mask-apply')?.disabled).toBe(true);
      expect(vecMaskSub.find((i) => i.id === 'layer-mask-delete')?.disabled).toBe(false);
    } finally {
      act(() => {
        useUiStore.setState({ appSettings: prevSettings });
      });
    }
  });

  it('blocks clearing a disabled Layer Mask with a toast while still allowing Apply and Delete Layer Mask', () => {
    const enabledMask = makeLayer({ id: 'm1', name: 'Enabled', hasMask: true, maskEnabled: true });
    const disabledMask = makeLayer({ id: 'm2', name: 'Disabled', hasMask: true, maskEnabled: false });
    const noMask = makeLayer({ id: 'm3', name: 'Plain', hasMask: false });

    expect(isLayerMaskDisabled(enabledMask)).toBe(false);
    expect(isLayerMaskDisabled(disabledMask)).toBe(true);
    expect(isLayerMaskDisabled(noMask)).toBe(false);

    let api!: ReturnType<typeof useLayerManager>;
    function Harness() {
      api = useLayerManager({
        dimensions: { width: 256, height: 256, dpi: 72 },
        activeSessionId: 'doc-1',
      });
      return null;
    }

    root = createRoot(dom.container as unknown as Element);
    act(() => {
      root!.render(<Harness />);
    });
    act(() => {
      api.setLayers([disabledMask]);
      api.layersRef.current = [disabledMask];
      api.setActiveLayerId('m2');
      documentStoreActions.setActiveEditTarget('mask');
    });

    // Clear Active Layer on a disabled mask is blocked (does NOT clear mask or layer)
    act(() => {
      api.clearActiveLayer();
    });
    expect(mockNative.clearNativeLayer).not.toHaveBeenCalled();
    expect(useUiStore.getState().toastMessage).toBe('Layer mask is disabled');

    // Apply Layer Mask on a disabled mask still works
    act(() => {
      api.removeLayerMask('m2', true);
    });
    expect(mockNative.removeNativeLayerMask).toHaveBeenCalledWith('doc-1', 'm2', true, true);
    expect(useDocumentStore.getState().activeEditTarget).toBe('layer');
  });

  it('shows blocked (not-allowed) cursor for tools disabled on a disabled Layer Mask while keeping navigation/pipette/selection cursors', () => {
    const disabledMask = makeLayer({ id: 'm-dis', name: 'Disabled', hasMask: true, maskEnabled: false });
    const enabledMask = makeLayer({ id: 'm-en', name: 'Enabled', hasMask: true, maskEnabled: true });

    // Retouch and Easy Fill are ALWAYS blocked on Layer Masks (enabled or disabled)
    expect(isToolDisabledOnActiveTarget({ tool: 'retouch', activeLayer: enabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'retouch', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'easy-fill', activeLayer: enabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'easy-fill', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'retouch', activeLayer: enabledMask, isMaskMode: false })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'easy-fill', activeLayer: enabledMask, isMaskMode: false })).toBe(false);

    // Disabled mask in mask mode blocks all mask-drawing tools
    expect(isToolDisabledOnActiveTarget({ tool: 'brush', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'decoration', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'eraser', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'liquify', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'fill', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'gradient', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'shape', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'pen', activeLayer: disabledMask, isMaskMode: true })).toBe(true);
    expect(isToolDisabledOnActiveTarget({ tool: 'move', activeLayer: disabledMask, isMaskMode: true })).toBe(true);

    // Enabled mask allows Fill, Gradient, Shape, Bézier Pen, and Move
    expect(isToolDisabledOnActiveTarget({ tool: 'fill', activeLayer: enabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'gradient', activeLayer: enabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'shape', activeLayer: enabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'pen', activeLayer: enabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'move', activeLayer: enabledMask, isMaskMode: true })).toBe(false);

    // Selection, pipette, enabled mask, and layer mode are not blocked
    expect(isToolDisabledOnActiveTarget({ tool: 'pipette', activeLayer: disabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'select-rect', activeLayer: disabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'select-pen', activeLayer: disabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'select-eraser', activeLayer: disabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'brush', activeLayer: enabledMask, isMaskMode: true })).toBe(false);
    expect(isToolDisabledOnActiveTarget({ tool: 'brush', activeLayer: disabledMask, isMaskMode: false })).toBe(false);

    const base = {
      isOverCanvas: true,
      isResizingBrush: false,
      heldModifierAction: 'none' as const,
      isZoomDragging: false,
      isRotating: false,
      isRotateModifier: false,
      isPanning: false,
      isSpaceDown: false,
      tool: 'brush' as const,
      isToolDisabled: true,
    };
    expect(getCursorStyle(base)).toEqual({ cursor: 'not-allowed' });
    // Navigation & eyedropper modifiers still take precedence
    expect(getCursorStyle({ ...base, isSpaceDown: true })).toEqual({ cursor: 'grab' });
    expect(getCursorStyle({ ...base, heldModifierAction: 'eyedropper' }).cursor).not.toBe('not-allowed');
  });

  it('allows Enable/Disable Mask on locked layers (and locked-folder children) while disabling all other mask actions', () => {
    const lockedDirect = makeLayer({
      id: 'r-locked',
      name: 'Directly Locked',
      type: 'raster',
      locked: true,
      hasMask: true,
      maskEnabled: true,
      maskLinked: true,
    });
    const lockedFolder = makeLayer({ id: 'f-locked', name: 'Locked Folder', type: 'folder', locked: true });
    const childInLocked = makeLayer({
      id: 'c-in-locked',
      name: 'Child In Locked',
      type: 'raster',
      parentId: 'f-locked',
      locked: false,
      hasMask: true,
      maskEnabled: true,
      maskLinked: true,
    });
    const allLayers = [lockedDirect, lockedFolder, childInLocked];
    const onToggleLayerMask = vi.fn();
    const onToggleMaskLinked = vi.fn();
    const onRemoveLayerMask = vi.fn();
    const onAddLayerMask = vi.fn();

    root = createRoot(dom.container as unknown as Element);
    act(() => {
      root!.render(
        <RightSidebar
          dockedMode="layers"
          hideColorPanel
          hasOpenDocument
          layers={allLayers}
          activeLayerId="c-in-locked"
          selectedLayerIds={['c-in-locked']}
          historyList={[]}
          historyIndex={-1}
          onJumpToHistory={vi.fn()}
          canUndo={false}
          canRedo={false}
          onUndo={vi.fn()}
          onRedo={vi.fn()}
          onSelectLayer={vi.fn()}
          onAddLayer={vi.fn()}
          onDuplicateLayer={vi.fn()}
          onDeleteLayer={vi.fn()}
          onToggleVisibility={vi.fn()}
          onSetOpacity={vi.fn()}
          onSetBlendMode={vi.fn()}
          onReorderLayers={vi.fn()}
          onRenameLayer={vi.fn()}
          onToggleLock={vi.fn()}
          onToggleAlphaLock={vi.fn()}
          onToggleClipping={vi.fn()}
          onToggleCollapse={vi.fn()}
          onMoveLayerToFolder={vi.fn()}
          onAddLayerMask={onAddLayerMask}
          onRemoveLayerMask={onRemoveLayerMask}
          onToggleLayerMask={onToggleLayerMask}
          onToggleMaskLinked={onToggleMaskLinked}
          onSelectEditTarget={vi.fn()}
          activeEditTarget="mask"
        />
      );
    });

    const findByAttr = (node: MiniEl, attr: string, val: string): MiniEl | null => {
      if (node.getAttribute(attr) === val) return node;
      for (const c of node.childNodes) {
        if (c instanceof MiniEl) {
          const hit = findByAttr(c, attr, val);
          if (hit) return hit;
        }
      }
      return null;
    };
    const findButtons = (node: MiniEl): MiniEl[] => {
      const out: MiniEl[] = [];
      if (node.tagName === 'BUTTON') out.push(node);
      for (const c of node.childNodes) {
        if (c instanceof MiniEl) out.push(...findButtons(c));
      }
      return out;
    };

    // Bottom action-bar mask button stays enabled on effectively locked active layer when mask exists
    const actionBarMaskBtn = findButtons(dom.container).find(
      (b) => b.getAttribute('title') === 'Toggle Layer Mask'
    );
    expect(actionBarMaskBtn).toBeDefined();
    expect(actionBarMaskBtn?.disabled).toBe(false);
    act(() => {
      actionBarMaskBtn!.click();
    });
    expect(onToggleLayerMask).toHaveBeenCalledWith('c-in-locked');
    onToggleLayerMask.mockClear();

    // Inline chain link icon between thumbnail and mask is disabled on effectively locked layer
    const inlineLinkBtn = findByAttr(dom.container, 'data-testid', 'layer-mask-link-c-in-locked');
    expect(inlineLinkBtn).not.toBeNull();
    expect(inlineLinkBtn?.disabled).toBe(true);
    act(() => {
      inlineLinkBtn!.click();
    });
    expect(onToggleMaskLinked).not.toHaveBeenCalled();

    // Right-click mask thumbnail: Disable Mask is enabled; Unlink, Apply, Delete are all disabled
    const maskThumb = findByAttr(dom.container, 'data-testid', 'layer-mask-thumb-c-in-locked');
    expect(maskThumb).not.toBeNull();
    act(() => {
      const propsKey = Object.keys(maskThumb!).find((k) => k.startsWith('__reactProps$'));
      const onContextMenu = propsKey
        ? (maskThumb as unknown as Record<string, { onContextMenu?: (e: unknown) => void }>)[
            propsKey
          ]?.onContextMenu
        : undefined;
      onContextMenu!({
        preventDefault: () => {},
        stopPropagation: () => {},
        clientX: 40,
        clientY: 40,
      });
    });

    const menuEl = findByAttr(dom.doc.body, 'role', 'menu');
    expect(menuEl).not.toBeNull();
    const btns = findButtons(menuEl!);
    const toggleBtn = btns.find((b) => b.textContent === 'Disable Mask');
    const linkBtn = btns.find((b) => b.textContent === 'Unlink Mask');
    const applyBtn = btns.find((b) => b.textContent === 'Apply Mask');
    const deleteBtn = btns.find((b) => b.textContent === 'Delete Mask');

    expect(toggleBtn?.disabled).toBe(false);
    expect(linkBtn?.disabled).toBe(true);
    expect(applyBtn?.disabled).toBe(true);
    expect(deleteBtn?.disabled).toBe(true);

    act(() => {
      toggleBtn!.click();
    });
    expect(onToggleLayerMask).toHaveBeenCalledWith('c-in-locked');

    // Top menu bar: Layer -> Layer Mask -> Disable/Enable Layer Mask stays enabled for both
    // directly locked layers and children inside locked folders; all other mask items are disabled
    const menuToggleLayerMask = vi.fn();
    let sections!: ReturnType<typeof useAppMenuSections>;
    function MenuHarness({ active }: { active: LayerItem }) {
      sections = useAppMenuSections({
        hasOpenDocument: true,
        dimensions: { width: 256, height: 256, dpi: 72 },
        layers: allLayers,
        selectedLayerIds: [active.id],
        activeLayer: active,
        activeLayerId: active.id,
        selection: null,
        canUndo: false,
        canRedo: false,
        flipX: false,
        flipY: false,
        perspectiveRuler: null,
        changeLayerRulers: vi.fn(),
        softProofSettings: {
          enabled: false,
          standard: 'japan-color-2001',
          gamutWarning: false,
          gamutWarningColor: '#00ff00',
        },
        activeAnimationTimeline: null,
        clearCanvas: vi.fn(),
        handleUndo: vi.fn(),
        redo: vi.fn(),
        handleTriggerOpenFile: vi.fn(),
        handleTriggerImport3DFile: vi.fn(),
        handleSave: vi.fn(),
        handleSaveAs: vi.fn(),
        handleExportImage: vi.fn(),
        handleCutSelection: vi.fn(),
        handleCopySelection: vi.fn(),
        handleMoveSelectionToNewLayer: vi.fn(),
        handleClearSelection: vi.fn(),
        handleDeleteOutsideSelection: vi.fn(),
        handleCopySelectedLayer: vi.fn(),
        handlePasteSelectedLayer: vi.fn(),
        handleTriggerPasteFromFile: vi.fn(),
        handleDeleteSelectedLayer: vi.fn(),
        handleClearActiveLayer: vi.fn(),
        handleStartTransform: vi.fn(),
        handleDeselect: vi.fn(),
        handleFillSelectionColor: vi.fn(),
        handleOpenTonalModal: vi.fn(),
        handleApplyReverseGradient: vi.fn(),
        handleSelectAll: vi.fn(),
        handleInvertSelection: vi.fn(),
        handleExpandSelection: vi.fn(),
        handleContractSelection: vi.fn(),
        handleFeatherSelection: vi.fn(),
        handleAddLayer: vi.fn(),
        handleOpenAdjustmentModal: vi.fn(),
        addLayerMask: vi.fn(),
        removeLayerMask: vi.fn(),
        toggleLayerMask: menuToggleLayerMask,
        toggleMaskLinked: vi.fn(),
        duplicateLayer: vi.fn(),
        handleMergeDown: vi.fn(),
        handleOpenLayerStylesModal: vi.fn(),
        toggleLayerColor: vi.fn(),
        handleConvertLayer: vi.fn(),
        deleteLayer: vi.fn(),
        handleOpenFilter: vi.fn(),
        zoomIn: vi.fn(),
        zoomOut: vi.fn(),
        resetZoomAndCenter: vi.fn(),
        resetZoomTo100: vi.fn(),
        resetRotation: vi.fn(),
        toggleFlipHorizontal: vi.fn(),
        toggleFlipVertical: vi.fn(),
        resetViewFlip: vi.fn(),
        handleUpdateAnimationTimeline: vi.fn(),
        handleAddAnimationCel: vi.fn(),
        showToast: vi.fn(),
      });
      return null;
    }

    for (const lockedTarget of [lockedDirect, childInLocked]) {
      menuToggleLayerMask.mockClear();
      act(() => {
        root!.render(<MenuHarness active={lockedTarget} />);
      });
      const layerMenu = sections.find((s) => s.id === 'layer');
      const maskSubmenuItem = layerMenu?.items.find((i) => i.id === 'layer-mask-submenu');
      expect(maskSubmenuItem?.disabled).toBe(false);
      const maskSub = maskSubmenuItem?.submenu ?? [];
      const byId = (id: string) => maskSub.find((i) => i.id === id);
      expect(byId('layer-mask-toggle')?.disabled).toBe(false);
      expect(byId('layer-mask-add')?.disabled).toBe(true);
      expect(byId('layer-mask-add-inverted')?.disabled).toBe(true);
      expect(byId('layer-mask-link')?.disabled).toBe(true);
      expect(byId('layer-mask-apply')?.disabled).toBe(true);
      expect(byId('layer-mask-delete')?.disabled).toBe(true);

      act(() => {
        byId('layer-mask-toggle')?.onClick?.();
      });
      expect(menuToggleLayerMask).toHaveBeenCalledWith(lockedTarget.id);
    }

    // Hook layer: toggleLayerMask succeeds on both directly locked layer and locked-folder child,
    // while toggleMaskLinked & removeLayerMask stay blocked
    let api!: ReturnType<typeof useLayerManager>;
    function HookHarness() {
      api = useLayerManager({
        dimensions: { width: 256, height: 256, dpi: 72 },
        activeSessionId: 'doc-locked',
      });
      return null;
    }
    act(() => {
      root!.render(<HookHarness />);
    });
    act(() => {
      api.setLayers(allLayers);
      api.layersRef.current = allLayers;
      api.setActiveLayerId('c-in-locked');
    });
    mockNative.updateNativeLayer.mockClear();
    mockNative.removeNativeLayerMask.mockClear();

    act(() => {
      api.toggleLayerMask('r-locked');
      api.toggleLayerMask('c-in-locked');
    });
    expect(api.layersRef.current.find((l) => l.id === 'r-locked')?.maskEnabled).toBe(false);
    expect(api.layersRef.current.find((l) => l.id === 'c-in-locked')?.maskEnabled).toBe(false);
    expect(mockNative.updateNativeLayer).toHaveBeenCalledWith(
      'doc-locked',
      'r-locked',
      expect.objectContaining({ maskEnabled: false })
    );
    expect(mockNative.updateNativeLayer).toHaveBeenCalledWith(
      'doc-locked',
      'c-in-locked',
      expect.objectContaining({ maskEnabled: false })
    );

    mockNative.updateNativeLayer.mockClear();
    act(() => {
      api.toggleMaskLinked('r-locked');
      api.toggleMaskLinked('c-in-locked');
      api.removeLayerMask('c-in-locked', false);
      api.removeLayerMask('c-in-locked', true);
    });
    expect(api.layersRef.current.find((l) => l.id === 'r-locked')?.maskLinked).toBe(true);
    expect(api.layersRef.current.find((l) => l.id === 'c-in-locked')?.maskLinked).toBe(true);
    expect(mockNative.updateNativeLayer).not.toHaveBeenCalled();
    expect(mockNative.removeNativeLayerMask).not.toHaveBeenCalled();

    // Shared App.tsx guard helper: allowWhenLocked lets toggle proceed on locked targets (while
    // still honoring collab lock); lock-sensitive mask ops remain blocked with the lock toast.
    const guardToast = vi.fn();
    const guardAction = vi.fn();
    expect(
      runGuardedLayerMaskAction({
        layers: allLayers,
        layerId: 'r-locked',
        allowWhenLocked: true,
        checkCollabLayerEdit: () => true,
        showToast: guardToast,
        action: guardAction,
      })
    ).toBe(true);
    expect(
      runGuardedLayerMaskAction({
        layers: allLayers,
        layerId: 'c-in-locked',
        allowWhenLocked: true,
        checkCollabLayerEdit: () => true,
        showToast: guardToast,
        action: guardAction,
      })
    ).toBe(true);
    expect(guardAction).toHaveBeenCalledTimes(2);
    expect(guardToast).not.toHaveBeenCalled();

    guardAction.mockClear();
    expect(
      runGuardedLayerMaskAction({
        layers: allLayers,
        layerId: 'r-locked',
        allowWhenLocked: true,
        checkCollabLayerEdit: () => false,
        showToast: guardToast,
        action: guardAction,
      })
    ).toBe(false);
    expect(guardAction).not.toHaveBeenCalled();

    expect(
      runGuardedLayerMaskAction({
        layers: allLayers,
        layerId: 'r-locked',
        checkCollabLayerEdit: () => true,
        showToast: guardToast,
        action: guardAction,
      })
    ).toBe(false);
    expect(guardToast).toHaveBeenCalledWith('Layer is locked');

    guardToast.mockClear();
    expect(
      runGuardedLayerMaskAction({
        layers: allLayers,
        layerId: 'c-in-locked',
        checkCollabLayerEdit: () => true,
        showToast: guardToast,
        action: guardAction,
      })
    ).toBe(false);
    expect(guardToast).toHaveBeenCalledWith('Group is locked');
    expect(guardAction).not.toHaveBeenCalled();
  });
});
