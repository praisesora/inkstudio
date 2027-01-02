import { BrushPresetId } from '../types/editor';
import { AppearanceConfig } from '../types/appearance';
import {
  DockColumn,
  HorizontalDockSide,
  ItemLook,
  QuickAccessTileSize,
  ToolStripConfig,
  WorkspaceInterfaceSetup,
  BuiltInWorkspacePresetId,
  CommandActionId,
  HeaderButtonId,
  DEFAULT_STATUS_BAR_MODULES,
  QUIET_HIDDEN_MODULES,
  DEFAULT_WORKSPACE_LOCKS,
  DockPanelId,
  FocusHudConfig,
  FocusHudPoint,
  FocusHudWidgetId,
  LayerActionBarPosition,
  NavigatorPreviewMode,
  PersistedWorkspaceState,
  QuickAccessItem,
  QuickAccessViewMode,
  QuickBrushPanelOrientation,
  QuickBrushPanelState,
  SavedWorkspaceProfile,
  StatusBarModuleId,
  StatusBarModulesConfig,
  WORKSPACE_PRESET_LABELS,
  WorkspaceLayout,
  WorkspaceLockKey,
  WorkspaceLocks,
  WorkspacePresetId,
} from '../types/workspace';
import {
  clampNavigatorSplitRatio,
  DEFAULT_NAVIGATOR_SPLIT_RATIO,
  nextNavigatorPreviewMode,
} from '../utils/valueCheck';
import {
  DEFAULT_COMMAND_BAR_IDS,
  DEFAULT_HEADER_BUTTON_IDS,
  DEFAULT_FOCUS_QUICK_ACTION_IDS,
  DEFAULT_QUICK_ACCESS_ITEMS,
  DEFAULT_QUICK_BRUSH_IDS,
  DetachPanelOptions,
  MovePanelTarget,
  bringFloatingPanelToFrontInLayout,
  cloneLayout,
  closeFloatingPanelInLayout,
  createDefaultFocusHudConfig,
  createDefaultQuickBrushPanelState,
  createFocusHudPresetPatch,
  detachPanelToFloatingInLayout,
  dockFloatingPanelInLayout,
  findFloatingPanelLocation,
  findPanelLocation,
  getHorizontalDock,
  isToolsOnlyColumn,
  sanitizeInterfaceSetup,
  getPresetDefaultToolOptionsBar,
  isQuietPreset,
  getPresetLayout,
  loadWorkspaceState,
  mergePanelIntoFloatingInLayout,
  clampFloatingRect,
  FLOATING_MIN_Y,
  mirrorWorkspaceLayout,
  moveFloatingPanelInLayout,
  movePanelInLayout,
  parseWorkspaceBundle,
  resizeBottomDockInLayout,
  resizeCellSplitInLayout,
  resizeColumnInLayout,
  resizeFloatingPanelInLayout,
  resizeGroupSplitInLayout,
  sanitizeStatusBarModules,
  sanitizeWorkspaceLocks,
  saveWorkspaceState,
  serializeWorkspaceBundle,
  setFloatingActivePanelInLayout,
  setGroupActivePanelInLayout,
  toggleBottomDockCollapsedInLayout,
  toggleColumnCollapsedInLayout,
  toggleFloatingCollapsedInLayout,
  setFloatingShowInFocusModeInLayout,
  toggleGroupCollapsedInLayout,
  togglePanelInLayout,
} from '../utils/workspacePresets';
import {
  EXTRA_TOOL_STRIP_ITEMS,
  createDefaultToolStripConfig,
  getToolColumnWidth,
  moveIdBefore,
  moveVisibleIdBefore,
  patchItemLooks,
} from '../utils/interfaceCustomization';
import { migrateLegacyPresetId } from '../utils/brushPresetManager';
import {
  DockPanelSlot,
  captureDockPanelSlot,
  isDockPanelOnScreen,
  resolveDockedRestoreTarget,
} from '../utils/dockPanelToggle';
import { centerOnCursor, type CursorPoint } from '../utils/cursorPosition';
import { useProjectStore } from './useProjectStore';
import { createStore } from './createStore';
import { t } from '../i18n';
import { uiStoreActions, useUiStore } from './useUiStore';

export interface WorkspaceStoreState {
  activePreset: WorkspacePresetId;
  activeSavedWorkspaceId: string | null;
  layout: WorkspaceLayout;
  savedCustomLayout: WorkspaceLayout | null;
  savedWorkspaces: SavedWorkspaceProfile[];
  leftHandedMode: boolean;
  palettesHidden: boolean;
  openPopover: { colId: string; panelId: DockPanelId } | null;
  quickAccessItems: QuickAccessItem[];
  quickAccessViewMode: QuickAccessViewMode;
  quickAccessTileSize: QuickAccessTileSize;
  toolStrip: ToolStripConfig;
  /** Shows names next to the icons of the command bar */
  commandBarLabels: boolean;
  commandLooks: Record<string, ItemLook>;
  panelLooks: Partial<Record<DockPanelId, ItemLook>>;
  /** Whether the last change of the interface can be taken back */
  canUndoInterface: boolean;
  quickBrushPanel: QuickBrushPanelState;
  focusHud: FocusHudConfig;
  commandBarIds: CommandActionId[];
  headerButtonIds: HeaderButtonId[];
  showStatusBar: boolean;
  showDocumentTabs: boolean;
  showCommandBar: boolean;
  showToolOptionsBar: boolean;
  quietPanels: boolean;
  statusBarModules: StatusBarModulesConfig;
  workspaceLocks: WorkspaceLocks;
  navigatorPreviewMode: NavigatorPreviewMode;
  navigatorSplitRatio: number;
  layerActionBarPosition: LayerActionBarPosition;
  migratedPanels?: DockPanelId[];
  migratedQuickBrushDefaults?: boolean;
  migratedCommandBarSaveIncremental?: boolean;
  migratedCommandBarFrequentDefaults?: boolean;
}

const createInitialWorkspaceState = (): WorkspaceStoreState => {
  const loaded = loadWorkspaceState();
  return {
    activePreset: loaded.activePreset,
    activeSavedWorkspaceId: loaded.activeSavedWorkspaceId ?? null,
    layout: loaded.layout,
    savedCustomLayout: loaded.savedCustomLayout,
    savedWorkspaces: loaded.savedWorkspaces ?? [],
    leftHandedMode: Boolean(loaded.leftHandedMode),
    palettesHidden: false,
    openPopover: null,
    quickAccessItems: loaded.quickAccessItems,
    quickAccessViewMode: loaded.quickAccessViewMode,
    quickAccessTileSize: loaded.quickAccessTileSize ?? 'small',
    toolStrip: loaded.toolStrip ?? createDefaultToolStripConfig(),
    commandBarLabels: Boolean(loaded.commandBarLabels),
    commandLooks: loaded.commandLooks ?? {},
    panelLooks: loaded.panelLooks ?? {},
    canUndoInterface: false,
    quickBrushPanel: loaded.quickBrushPanel ?? createDefaultQuickBrushPanelState(),
    focusHud: loaded.focusHud ?? createDefaultFocusHudConfig(),
    commandBarIds: loaded.commandBarIds,
    headerButtonIds: loaded.headerButtonIds ?? [...DEFAULT_HEADER_BUTTON_IDS],
    showStatusBar: loaded.showStatusBar,
    showDocumentTabs: loaded.showDocumentTabs,
    showCommandBar: loaded.showCommandBar,
    showToolOptionsBar: Boolean(loaded.showToolOptionsBar),
    quietPanels: Boolean(loaded.quietPanels),
    statusBarModules: sanitizeStatusBarModules(loaded.statusBarModules),
    workspaceLocks: sanitizeWorkspaceLocks(loaded.workspaceLocks),
    navigatorPreviewMode: loaded.navigatorPreviewMode ?? 'color',
    navigatorSplitRatio: loaded.navigatorSplitRatio ?? DEFAULT_NAVIGATOR_SPLIT_RATIO,
    layerActionBarPosition: loaded.layerActionBarPosition === 'top' ? 'top' : 'bottom',
    migratedPanels: loaded.migratedPanels,
    migratedQuickBrushDefaults: loaded.migratedQuickBrushDefaults ?? true,
    migratedCommandBarSaveIncremental: loaded.migratedCommandBarSaveIncremental ?? true,
    migratedCommandBarFrequentDefaults: true,
  };
};

export const useWorkspaceStore = createStore<WorkspaceStoreState>(createInitialWorkspaceState);

/**
 * Quiet panels take the size and opacity strip off the canvas, but only while the Tool Property
 * panel or the tool options bar shows the same values.
 */
export function isSizeStripQuiet(s: WorkspaceStoreState): boolean {
  return (
    s.quietPanels &&
    (s.showToolOptionsBar || isDockPanelOnScreen(s.layout, 'tool-property', s.palettesHidden))
  );
}

/** What "Undo interface change" brings back. */
const UNDO_KEYS = [
  'layout',
  'leftHandedMode',
  'quickAccessItems',
  'quickAccessViewMode',
  'quickAccessTileSize',
  'toolStrip',
  'commandBarLabels',
  'commandLooks',
  'panelLooks',
  'quickBrushPanel',
  'focusHud',
  'commandBarIds',
  'headerButtonIds',
  'showStatusBar',
  'showDocumentTabs',
  'showCommandBar',
  'showToolOptionsBar',
  'quietPanels',
  'statusBarModules',
  'layerActionBarPosition',
] as const satisfies readonly (keyof WorkspaceStoreState)[];

type InterfaceSnapshot = Pick<WorkspaceStoreState, (typeof UNDO_KEYS)[number]>;

const MAX_INTERFACE_UNDO = 30;
/** Steps of one drag come closer together than this and are undone at once */
const UNDO_MERGE_MS = 500;

function takeInterfaceSnapshot(): InterfaceSnapshot {
  const s = useWorkspaceStore.getState();
  return Object.fromEntries(UNDO_KEYS.map((key) => [key, s[key]])) as InterfaceSnapshot;
}

/** The layout without what changes while people simply use it: open tabs and window order. */
function describeArrangement(layout: WorkspaceLayout): string {
  return JSON.stringify(layout, (key, value: unknown) =>
    key === 'activePanelId' || key === 'zIndex' ? undefined : value
  );
}

let undoStack: InterfaceSnapshot[] = [];
let lastSnapshot = takeInterfaceSnapshot();
let lastChange = { key: '', at: 0 };

function recordInterfaceChange(): void {
  const next = takeInterfaceSnapshot();
  const prev = lastSnapshot;
  lastSnapshot = next;
  const changed = UNDO_KEYS.filter((key) =>
    key === 'layout'
      ? prev.layout !== next.layout &&
        describeArrangement(prev.layout) !== describeArrangement(next.layout)
      : prev[key] !== next[key]
  );
  if (changed.length === 0) return;
  const key = changed.join();
  const now = Date.now();
  const isSameDrag = key === lastChange.key && now - lastChange.at < UNDO_MERGE_MS;
  lastChange = { key, at: now };
  if (isSameDrag && undoStack.length > 0) return;
  undoStack = [...undoStack.slice(1 - MAX_INTERFACE_UNDO), prev];
  useWorkspaceStore.setState({ canUndoInterface: true });
}

/** The user's current buttons, bars and sizes, in the form workspaces and files store them. */
function captureInterfaceSetup(): WorkspaceInterfaceSetup {
  const s = useWorkspaceStore.getState();
  return {
    toolStrip: s.toolStrip,
    commandBarIds: s.commandBarIds,
    commandBarLabels: s.commandBarLabels,
    commandLooks: s.commandLooks,
    headerButtonIds: s.headerButtonIds,
    quickAccessItems: s.quickAccessItems,
    quickAccessViewMode: s.quickAccessViewMode,
    quickAccessTileSize: s.quickAccessTileSize,
    quickBrushPanel: s.quickBrushPanel,
    focusHud: s.focusHud,
    layerActionBarPosition: s.layerActionBarPosition,
    layerThumbSize: useUiStore.getState().appSettings.appearance.layerThumbSize,
    panelLooks: s.panelLooks,
  };
}

function persistCurrentWorkspace(): void {
  recordInterfaceChange();
  const s = useWorkspaceStore.getState();
  const payload: PersistedWorkspaceState = {
    version: 1,
    activePreset: s.activePreset,
    activeSavedWorkspaceId: s.activeSavedWorkspaceId,
    layout: s.layout,
    savedCustomLayout: s.savedCustomLayout,
    savedWorkspaces: s.savedWorkspaces,
    leftHandedMode: s.leftHandedMode,
    quickAccessItems: s.quickAccessItems,
    quickAccessViewMode: s.quickAccessViewMode,
    quickAccessTileSize: s.quickAccessTileSize,
    toolStrip: s.toolStrip,
    commandBarLabels: s.commandBarLabels,
    commandLooks: s.commandLooks,
    panelLooks: s.panelLooks,
    quickBrushPanel: s.quickBrushPanel,
    focusHud: s.focusHud,
    commandBarIds: s.commandBarIds,
    headerButtonIds: s.headerButtonIds,
    showStatusBar: s.showStatusBar,
    showDocumentTabs: s.showDocumentTabs,
    showCommandBar: s.showCommandBar,
    showToolOptionsBar: s.showToolOptionsBar,
    quietPanels: s.quietPanels,
    statusBarModules: s.statusBarModules,
    workspaceLocks: s.workspaceLocks,
    navigatorPreviewMode: s.navigatorPreviewMode,
    navigatorSplitRatio: s.navigatorSplitRatio,
    layerActionBarPosition: s.layerActionBarPosition,
    migratedPanels: s.migratedPanels,
    migratedQuickBrushDefaults: s.migratedQuickBrushDefaults ?? true,
    migratedCommandBarSaveIncremental: s.migratedCommandBarSaveIncremental ?? true,
    migratedHeaderCollabButton: true,
  };
  saveWorkspaceState(payload);
}

/**
 * Keeps the page list of an open project on screen when another layout takes over. `isMirrored`:
 * the new layout is for the other hand.
 */
function withPagesPanel(
  current: WorkspaceLayout,
  next: WorkspaceLayout,
  isMirrored = false
): WorkspaceLayout {
  if (!useProjectStore.getState().project) return next;
  if (findPanelLocation(next, 'pages') || findFloatingPanelLocation(next, 'pages')) return next;

  const prev = isMirrored ? mirrorWorkspaceLayout(current) : current;
  const floating = prev.floatingPanels?.find((f) => f.panelIds.includes('pages'));
  if (floating) {
    const others = next.floatingPanels ?? [];
    const isTaken = others.some((f) => f.id === floating.id);
    let { id } = floating;
    while (others.some((f) => f.id === id)) id += '-pages';
    // Not exactly on the window it was in
    const offset = isTaken ? 24 : 0;
    const { width, height } = floating;
    const own = {
      ...floating,
      ...clampFloatingRect(floating.x + offset, floating.y + offset, width, height, ['pages']),
      id,
      panelIds: ['pages' as const],
      activePanelId: 'pages' as const,
      zIndex: Math.max(0, ...others.map((f) => f.zIndex)) + 1,
    };
    return { ...next, floatingPanels: [...others, own] };
  }
  const loc = findPanelLocation(prev, 'pages');
  if (!loc) return next;
  const moved = movePanelInLayout(next, 'pages', { side: loc.side });

  // A place of its own keeps its size
  if (loc.side === 'bottom' || loc.side === 'top') {
    const key = loc.side === 'top' ? 'topDock' : 'bottomDock';
    const prevDock = prev[key];
    const movedDock = moved[key];
    if (!prevDock || !movedDock) return moved;
    const isOwn = prevDock.cells.every((c) => c.panelIds.every((id) => id === 'pages'));
    // Closed only if the page list was not in sight before either
    const collapsed = prevDock.collapsed && (next[key]?.collapsed ?? true);
    const { height } = isOwn && !next[key] ? prevDock : movedDock;
    return { ...moved, [key]: { ...movedDock, height, collapsed } };
  }
  const own = [...prev.leftDocks, ...prev.rightDocks].find((c) => c.id === loc.colId);
  const colId = findPanelLocation(moved, 'pages')?.colId;
  if (!own || !colId || !own.groups.every((g) => g.panelIds.every((id) => id === 'pages'))) {
    return moved;
  }
  const resized = resizeColumnInLayout(moved, colId, own.width);
  const withState = (columns: DockColumn[]) =>
    columns.map((c) => (c.id === colId ? { ...c, collapsed: own.collapsed } : c));
  return {
    ...resized,
    leftDocks: withState(resized.leftDocks),
    rightDocks: withState(resized.rightDocks),
  };
}

/** Quiet panels switch modules of the status bar off and later bring back only those. */
function withQuietPanels(
  modules: StatusBarModulesConfig,
  quietPanels: boolean
): Pick<WorkspaceStoreState, 'quietPanels' | 'statusBarModules'> {
  const { hiddenByQuiet = [], ...statusBarModules }: StatusBarModulesConfig = modules;
  for (const id of hiddenByQuiet) statusBarModules[id] = true;
  if (!quietPanels) return { quietPanels, statusBarModules };
  const hidden = QUIET_HIDDEN_MODULES.filter((id) => statusBarModules[id]);
  for (const id of hidden) statusBarModules[id] = false;
  return { quietPanels, statusBarModules: { ...statusBarModules, hiddenByQuiet: hidden } };
}

let savedWorkspaceSeq = 1;
function makeSavedWorkspaceId(): string {
  savedWorkspaceSeq += 1;
  return `ws-${Date.now().toString(36)}-${savedWorkspaceSeq}`;
}

/** In-memory spots of panels hidden via their Show/Hide shortcut (restored on the next press). */
const hiddenDockPanelSlots = new Map<DockPanelId, DockPanelSlot>();

export const workspaceStoreActions = {
  applyPreset(preset: WorkspacePresetId): void {
    const prev = useWorkspaceStore.getState();
    const rawLayout =
      preset === 'custom'
        ? cloneLayout(prev.savedCustomLayout ?? prev.layout)
        : getPresetLayout(preset);
    const nextLayout = withPagesPanel(
      prev.layout,
      preset !== 'custom' && prev.leftHandedMode ? mirrorWorkspaceLayout(rawLayout) : rawLayout
    );
    const nextShowToolOptionsBar =
      preset === 'custom' ? prev.showToolOptionsBar : getPresetDefaultToolOptionsBar(preset);
    const quietPanels = preset === 'custom' ? prev.quietPanels : isQuietPreset(preset);

    useWorkspaceStore.setState({
      activePreset: preset,
      activeSavedWorkspaceId: null,
      layout: nextLayout,
      showToolOptionsBar: nextShowToolOptionsBar,
      // Choosing the same kind of workspace again keeps modules that were switched on by hand
      ...(quietPanels !== prev.quietPanels && withQuietPanels(prev.statusBarModules, quietPanels)),
      openPopover: null,
      palettesHidden: false,
    });
    useUiStore.setState({ isLeftPanelHidden: false, isRightSidebarHidden: false });
    persistCurrentWorkspace();
  },

  resetWorkspace(): void {
    const prev = useWorkspaceStore.getState();
    const basePreset: BuiltInWorkspacePresetId =
      prev.activePreset === 'custom' ? 'default-illustration' : prev.activePreset;
    const nextLayout = withPagesPanel(
      prev.layout,
      getPresetLayout(basePreset),
      prev.leftHandedMode
    );
    useWorkspaceStore.setState({
      activePreset: basePreset,
      activeSavedWorkspaceId: null,
      layout: nextLayout,
      leftHandedMode: false,
      openPopover: null,
      palettesHidden: false,
      showStatusBar: true,
      showDocumentTabs: true,
      showCommandBar: true,
      showToolOptionsBar: getPresetDefaultToolOptionsBar(basePreset),
      ...withQuietPanels(DEFAULT_STATUS_BAR_MODULES, isQuietPreset(basePreset)),
      workspaceLocks: { ...DEFAULT_WORKSPACE_LOCKS },
      toolStrip: createDefaultToolStripConfig(),
      panelLooks: {},
    });
    useUiStore.setState({ isLeftPanelHidden: false, isRightSidebarHidden: false });
    persistCurrentWorkspace();
  },

  saveAsCustomPreset(): void {
    const prev = useWorkspaceStore.getState();
    useWorkspaceStore.setState({
      activePreset: 'custom',
      savedCustomLayout: cloneLayout(prev.layout),
    });
    persistCurrentWorkspace();
  },

  setLeftHandedMode(enabled: boolean): boolean {
    const prev = useWorkspaceStore.getState();
    if (prev.leftHandedMode === enabled) return prev.leftHandedMode;
    const mirroredLayout = mirrorWorkspaceLayout(prev.layout);
    useWorkspaceStore.setState({
      leftHandedMode: enabled,
      layout: mirroredLayout,
      savedCustomLayout:
        prev.activePreset === 'custom' ? cloneLayout(mirroredLayout) : prev.savedCustomLayout,
      openPopover: null,
    });
    persistCurrentWorkspace();
    return enabled;
  },

  toggleLeftHandedMode(): boolean {
    const next = !useWorkspaceStore.getState().leftHandedMode;
    return workspaceStoreActions.setLeftHandedMode(next);
  },

  saveCustomWorkspace(
    rawName: string,
    options?: { includeAppearance?: boolean; appearance?: AppearanceConfig }
  ): SavedWorkspaceProfile {
    const prev = useWorkspaceStore.getState();
    const trimmedName = rawName.trim().slice(0, 48) || t('Workspace {n}', { n: prev.savedWorkspaces.length + 1 });
    const nowIso = new Date().toISOString();
    const bundledAppearance = options?.includeAppearance
      ? options.appearance ?? useUiStore.getState().appSettings.appearance
      : undefined;

    const existingIdx = prev.savedWorkspaces.findIndex(
      (ws) => ws.name.trim().toLowerCase() === trimmedName.toLowerCase()
    );

    const profile: SavedWorkspaceProfile = {
      id: existingIdx >= 0 ? prev.savedWorkspaces[existingIdx].id : makeSavedWorkspaceId(),
      name: trimmedName,
      createdAt: existingIdx >= 0 ? prev.savedWorkspaces[existingIdx].createdAt : nowIso,
      updatedAt: nowIso,
      layout: cloneLayout(prev.layout),
      leftHandedMode: prev.leftHandedMode,
      showToolOptionsBar: prev.showToolOptionsBar,
      quietPanels: prev.quietPanels,
      showStatusBar: prev.showStatusBar,
      showDocumentTabs: prev.showDocumentTabs,
      showCommandBar: prev.showCommandBar,
      statusBarModules: { ...prev.statusBarModules },
      workspaceLocks: { ...prev.workspaceLocks },
      ...sanitizeInterfaceSetup(captureInterfaceSetup()),
      ...(bundledAppearance ? { appearance: { ...bundledAppearance } } : {}),
    };

    const nextList =
      existingIdx >= 0
        ? prev.savedWorkspaces.map((ws, i) => (i === existingIdx ? profile : ws))
        : [...prev.savedWorkspaces, profile];

    useWorkspaceStore.setState({
      activePreset: 'custom',
      activeSavedWorkspaceId: profile.id,
      savedCustomLayout: cloneLayout(prev.layout),
      savedWorkspaces: nextList,
    });
    persistCurrentWorkspace();
    return profile;
  },

  loadCustomWorkspace(
    id: string,
    options?: { applyAppearance?: boolean }
  ): SavedWorkspaceProfile | null {
    const prev = useWorkspaceStore.getState();
    const profile = prev.savedWorkspaces.find((ws) => ws.id === id);
    if (!profile) return null;

    const nextLayout = withPagesPanel(
      prev.layout,
      cloneLayout(profile.layout),
      prev.leftHandedMode !== profile.leftHandedMode
    );
    const { layerThumbSize, ...setup } = sanitizeInterfaceSetup(profile);
    useWorkspaceStore.setState({
      activePreset: 'custom',
      activeSavedWorkspaceId: profile.id,
      layout: nextLayout,
      savedCustomLayout: cloneLayout(nextLayout),
      leftHandedMode: profile.leftHandedMode,
      showToolOptionsBar: profile.showToolOptionsBar,
      quietPanels: Boolean(profile.quietPanels),
      showStatusBar: profile.showStatusBar,
      showDocumentTabs: profile.showDocumentTabs,
      showCommandBar: profile.showCommandBar,
      statusBarModules: profile.statusBarModules
        ? sanitizeStatusBarModules(profile.statusBarModules)
        : withQuietPanels(prev.statusBarModules, Boolean(profile.quietPanels)).statusBarModules,
      workspaceLocks: profile.workspaceLocks
        ? sanitizeWorkspaceLocks(profile.workspaceLocks)
        : { ...DEFAULT_WORKSPACE_LOCKS },
      ...setup,
      openPopover: null,
      palettesHidden: false,
    });
    useUiStore.setState({ isLeftPanelHidden: false, isRightSidebarHidden: false });

    if (profile.appearance && options?.applyAppearance !== false) {
      uiStoreActions.replaceAppearance(profile.appearance, { persist: true });
    }
    if (layerThumbSize) uiStoreActions.updateAppearance({ layerThumbSize });

    persistCurrentWorkspace();
    return profile;
  },

  renameCustomWorkspace(id: string, nextName: string): boolean {
    const trimmed = nextName.trim().slice(0, 48);
    if (!trimmed) return false;
    const prev = useWorkspaceStore.getState();
    if (!prev.savedWorkspaces.some((ws) => ws.id === id)) return false;
    const nowIso = new Date().toISOString();
    useWorkspaceStore.setState({
      savedWorkspaces: prev.savedWorkspaces.map((ws) =>
        ws.id === id ? { ...ws, name: trimmed, updatedAt: nowIso } : ws
      ),
    });
    persistCurrentWorkspace();
    return true;
  },

  deleteCustomWorkspace(id: string): boolean {
    const prev = useWorkspaceStore.getState();
    if (!prev.savedWorkspaces.some((ws) => ws.id === id)) return false;
    useWorkspaceStore.setState({
      savedWorkspaces: prev.savedWorkspaces.filter((ws) => ws.id !== id),
      activeSavedWorkspaceId:
        prev.activeSavedWorkspaceId === id ? null : prev.activeSavedWorkspaceId,
    });
    persistCurrentWorkspace();
    return true;
  },

  exportWorkspaceBundleJson(options?: {
    profileId?: string;
    name?: string;
    includeAppearance?: boolean;
    author?: string;
  }): string {
    const s = useWorkspaceStore.getState();
    const targetProfile = options?.profileId
      ? s.savedWorkspaces.find((ws) => ws.id === options.profileId)
      : undefined;

    if (targetProfile) {
      const appearance =
        options?.includeAppearance === false
          ? undefined
          : targetProfile.appearance ??
            (options?.includeAppearance ? useUiStore.getState().appSettings.appearance : undefined);
      return serializeWorkspaceBundle({
        name: options?.name?.trim() || targetProfile.name,
        author: options?.author,
        createdAt: targetProfile.createdAt,
        layout: targetProfile.layout,
        leftHandedMode: targetProfile.leftHandedMode,
        showToolOptionsBar: targetProfile.showToolOptionsBar,
        quietPanels: targetProfile.quietPanels,
        showStatusBar: targetProfile.showStatusBar,
        showDocumentTabs: targetProfile.showDocumentTabs,
        showCommandBar: targetProfile.showCommandBar,
        statusBarModules: targetProfile.statusBarModules,
        workspaceLocks: targetProfile.workspaceLocks,
        ...sanitizeInterfaceSetup(targetProfile),
        appearance,
      });
    }

    const activeSaved = s.activeSavedWorkspaceId
      ? s.savedWorkspaces.find((ws) => ws.id === s.activeSavedWorkspaceId)
      : undefined;
    const defaultName =
      options?.name?.trim() ||
      activeSaved?.name ||
      WORKSPACE_PRESET_LABELS[s.activePreset] ||
      'Custom Workspace';

    return serializeWorkspaceBundle({
      name: defaultName,
      author: options?.author,
      layout: s.layout,
      leftHandedMode: s.leftHandedMode,
      showToolOptionsBar: s.showToolOptionsBar,
      quietPanels: s.quietPanels,
      showStatusBar: s.showStatusBar,
      showDocumentTabs: s.showDocumentTabs,
      showCommandBar: s.showCommandBar,
      statusBarModules: s.statusBarModules,
      workspaceLocks: s.workspaceLocks,
      ...captureInterfaceSetup(),
      appearance: options?.includeAppearance
        ? useUiStore.getState().appSettings.appearance
        : undefined,
    });
  },

  importWorkspaceBundleJson(
    rawJson: string,
    options?: { applyNow?: boolean; applyAppearance?: boolean }
  ):
    | { ok: true; profile: SavedWorkspaceProfile; warnings: string[] }
    | { ok: false; error: string } {
    const parsed = parseWorkspaceBundle(rawJson);
    if (!parsed.ok) {
      return { ok: false, error: parsed.error };
    }
    const { bundle, warnings } = parsed;
    const prev = useWorkspaceStore.getState();
    const nowIso = new Date().toISOString();

    // Ensure unique friendly name if a saved profile with the same name already exists
    let uniqueName = bundle.name.slice(0, 48);
    const existingNames = new Set(prev.savedWorkspaces.map((ws) => ws.name.trim().toLowerCase()));
    if (existingNames.has(uniqueName.toLowerCase())) {
      let suffix = 2;
      while (existingNames.has(`${uniqueName} (${suffix})`.toLowerCase()) && suffix < 100) {
        suffix += 1;
      }
      uniqueName = `${uniqueName.slice(0, 42)} (${suffix})`;
    }

    const profile: SavedWorkspaceProfile = {
      id: makeSavedWorkspaceId(),
      name: uniqueName,
      createdAt: bundle.createdAt ?? nowIso,
      updatedAt: nowIso,
      layout: cloneLayout(bundle.layout),
      leftHandedMode: bundle.leftHandedMode,
      showToolOptionsBar: bundle.showToolOptionsBar,
      quietPanels: bundle.quietPanels,
      showStatusBar: bundle.showStatusBar,
      showDocumentTabs: bundle.showDocumentTabs,
      showCommandBar: bundle.showCommandBar,
      ...(bundle.statusBarModules
        ? { statusBarModules: sanitizeStatusBarModules(bundle.statusBarModules) }
        : {}),
      ...(bundle.workspaceLocks
        ? { workspaceLocks: sanitizeWorkspaceLocks(bundle.workspaceLocks) }
        : {}),
      ...sanitizeInterfaceSetup(bundle),
      ...(bundle.appearance ? { appearance: { ...bundle.appearance } } : {}),
    };

    useWorkspaceStore.setState({
      savedWorkspaces: [...prev.savedWorkspaces, profile],
    });

    if (options?.applyNow !== false) {
      workspaceStoreActions.loadCustomWorkspace(profile.id, {
        applyAppearance: options?.applyAppearance,
      });
    } else {
      persistCurrentWorkspace();
    }

    return { ok: true, profile, warnings };
  },

  movePanel(panelId: DockPanelId, target: MovePanelTarget): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = movePanelInLayout(prev.layout, panelId, target);
      return {
        layout: nextLayout,
        activePreset: 'custom',
        savedCustomLayout: cloneLayout(nextLayout),
        openPopover: null,
      };
    });
    persistCurrentWorkspace();
  },

  setGroupActivePanel(
    colId: string,
    groupId: string,
    panelId: DockPanelId,
    cellId?: string
  ): void {
    useWorkspaceStore.setState((prev) => ({
      layout: setGroupActivePanelInLayout(prev.layout, colId, groupId, panelId, cellId),
    }));
    persistCurrentWorkspace();
  },

  toggleGroupCollapsed(colId: string, groupId: string, forceValue?: boolean): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = toggleGroupCollapsedInLayout(prev.layout, colId, groupId, forceValue);
      return {
        layout: nextLayout,
        activePreset: 'custom',
        savedCustomLayout: cloneLayout(nextLayout),
      };
    });
    persistCurrentWorkspace();
  },

  detachPanel(panelId: DockPanelId, options?: DetachPanelOptions): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = detachPanelToFloatingInLayout(prev.layout, panelId, options);
      return {
        layout: nextLayout,
        activePreset: 'custom',
        savedCustomLayout: cloneLayout(nextLayout),
        openPopover: prev.openPopover?.panelId === panelId ? null : prev.openPopover,
      };
    });
    persistCurrentWorkspace();
  },

  dockFloatingPanel(floatingId: string, target?: MovePanelTarget): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = dockFloatingPanelInLayout(prev.layout, floatingId, target);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        activePreset: 'custom',
        savedCustomLayout: cloneLayout(nextLayout),
        openPopover: null,
      };
    });
    persistCurrentWorkspace();
  },

  mergePanelIntoFloating(panelId: DockPanelId, targetFloatingId: string): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = mergePanelIntoFloatingInLayout(prev.layout, panelId, targetFloatingId);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        activePreset: 'custom',
        savedCustomLayout: cloneLayout(nextLayout),
        openPopover: prev.openPopover?.panelId === panelId ? null : prev.openPopover,
      };
    });
    persistCurrentWorkspace();
  },

  moveFloatingPanel(floatingId: string, x: number, y: number, persist = true): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = moveFloatingPanelInLayout(prev.layout, floatingId, x, y);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    if (persist) persistCurrentWorkspace();
  },

  /** Centers the floating window of a panel on the cursor; docked panels and locked layouts stay. */
  moveFloatingPanelToCursor(panelId: DockPanelId, cursor: CursorPoint): void {
    const { layout, workspaceLocks } = useWorkspaceStore.getState();
    const loc = findFloatingPanelLocation(layout, panelId);
    const fp = layout.floatingPanels?.find((f) => f.id === loc?.floatingId);
    if (!fp || workspaceLocks.lockMove) return;
    const viewport = { width: window.innerWidth, height: window.innerHeight };
    const { x, y } = centerOnCursor(cursor, fp, viewport, FLOATING_MIN_Y);
    workspaceStoreActions.moveFloatingPanel(fp.id, x, y);
  },

  resizeFloatingPanel(
    floatingId: string,
    rect: { x?: number; y?: number; width: number; height: number },
    persist = true
  ): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = resizeFloatingPanelInLayout(prev.layout, floatingId, rect);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    if (persist) persistCurrentWorkspace();
  },

  toggleFloatingCollapsed(floatingId: string, forceValue?: boolean): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = toggleFloatingCollapsedInLayout(prev.layout, floatingId, forceValue);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    persistCurrentWorkspace();
  },

  /** Keeps a floating window visible (or not) while Focus Mode hides the palettes. */
  setFloatingShowInFocusMode(floatingId: string, forceValue?: boolean): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = setFloatingShowInFocusModeInLayout(prev.layout, floatingId, forceValue);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    persistCurrentWorkspace();
  },

  setFloatingActivePanel(floatingId: string, panelId: DockPanelId): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = setFloatingActivePanelInLayout(prev.layout, floatingId, panelId);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    persistCurrentWorkspace();
  },

  bringFloatingPanelToFront(floatingId: string): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = bringFloatingPanelToFrontInLayout(prev.layout, floatingId);
      if (nextLayout === prev.layout) return prev;
      return { layout: nextLayout };
    });
  },

  closeFloatingPanel(floatingId: string): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = closeFloatingPanelInLayout(prev.layout, floatingId);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        activePreset: 'custom',
        savedCustomLayout: cloneLayout(nextLayout),
      };
    });
    persistCurrentWorkspace();
  },

  toggleColumnCollapsed(colId: string, forceValue?: boolean): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = toggleColumnCollapsedInLayout(prev.layout, colId, forceValue);
      return {
        layout: nextLayout,
        activePreset: 'custom',
        savedCustomLayout: cloneLayout(nextLayout),
        openPopover: prev.openPopover?.colId === colId ? null : prev.openPopover,
      };
    });
    persistCurrentWorkspace();
  },

  resizeColumn(colId: string, width: number): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = resizeColumnInLayout(prev.layout, colId, width);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    persistCurrentWorkspace();
  },

  resizeGroupSplit(
    colId: string,
    topGroupId: string,
    bottomGroupId: string,
    topRatio: number,
    bottomRatio: number
  ): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = resizeGroupSplitInLayout(
        prev.layout,
        colId,
        topGroupId,
        bottomGroupId,
        topRatio,
        bottomRatio
      );
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    persistCurrentWorkspace();
  },

  resizeCellSplit(
    colId: string,
    rowId: string,
    leftCellId: string,
    rightCellId: string,
    leftRatio: number,
    rightRatio: number,
    persist = true
  ): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = resizeCellSplitInLayout(
        prev.layout,
        colId,
        rowId,
        leftCellId,
        rightCellId,
        leftRatio,
        rightRatio
      );
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    if (persist) persistCurrentWorkspace();
  },

  resizeBottomDock(height: number, persist = true, side: HorizontalDockSide = 'bottom'): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = resizeBottomDockInLayout(prev.layout, height, side);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    if (persist) persistCurrentWorkspace();
  },

  toggleBottomDockCollapsed(forceValue?: boolean, side: HorizontalDockSide = 'bottom'): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = toggleBottomDockCollapsedInLayout(prev.layout, forceValue, side);
      if (nextLayout === prev.layout) return prev;
      return {
        layout: nextLayout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(nextLayout) : prev.savedCustomLayout,
      };
    });
    persistCurrentWorkspace();
  },

  // Granular Workspace Locks (Width / Height / Move)
  setWorkspaceLock(key: WorkspaceLockKey, locked: boolean): void {
    useWorkspaceStore.setState((prev) => {
      if (prev.workspaceLocks[key] === locked) return prev;
      return {
        workspaceLocks: {
          ...prev.workspaceLocks,
          [key]: locked,
        },
      };
    });
    persistCurrentWorkspace();
  },

  setWorkspaceLocks(patch: Partial<WorkspaceLocks>): void {
    useWorkspaceStore.setState((prev) => ({
      workspaceLocks: {
        ...prev.workspaceLocks,
        ...patch,
      },
    }));
    persistCurrentWorkspace();
  },

  toggleWorkspaceLock(key: WorkspaceLockKey): boolean {
    const next = !useWorkspaceStore.getState().workspaceLocks[key];
    workspaceStoreActions.setWorkspaceLock(key, next);
    return next;
  },

  toggleLockAllWorkspace(): boolean {
    const cur = useWorkspaceStore.getState().workspaceLocks;
    const allLocked = cur.lockWidth && cur.lockHeight && cur.lockMove;
    const next = !allLocked;
    workspaceStoreActions.setWorkspaceLocks({
      lockWidth: next,
      lockHeight: next,
      lockMove: next,
    });
    return next;
  },

  togglePanelVisibility(panelId: DockPanelId): void {
    useWorkspaceStore.setState((prev) => {
      const nextLayout = togglePanelInLayout(prev.layout, panelId, prev.leftHandedMode);
      return {
        layout: nextLayout,
        activePreset: 'custom',
        savedCustomLayout: cloneLayout(nextLayout),
        openPopover: prev.openPopover?.panelId === panelId ? null : prev.openPopover,
      };
    });
    persistCurrentWorkspace();
  },

  /**
   * Opens a panel if hidden, reveals palettes if Focus Mode is active, uncollapses
   * its dock/group/floating container if collapsed, activates its tab, and brings
   * floating windows to the front — matching Photoshop's Search Commands panel navigation.
   */
  focusOrOpenPanel(panelId: DockPanelId): void {
    const state = useWorkspaceStore.getState();
    if (state.palettesHidden) {
      workspaceStoreActions.setPalettesHidden(false);
    }

    const latest = useWorkspaceStore.getState();
    const floatingLoc = findFloatingPanelLocation(latest.layout, panelId);
    if (floatingLoc) {
      const fp = latest.layout.floatingPanels?.find((f) => f.id === floatingLoc.floatingId);
      if (fp?.collapsed) {
        workspaceStoreActions.toggleFloatingCollapsed(floatingLoc.floatingId, false);
      }
      if (fp?.activePanelId !== panelId) {
        workspaceStoreActions.setFloatingActivePanel(floatingLoc.floatingId, panelId);
      }
      workspaceStoreActions.bringFloatingPanelToFront(floatingLoc.floatingId);
      return;
    }

    const dockedLoc = findPanelLocation(latest.layout, panelId);
    if (dockedLoc) {
      if (dockedLoc.side === 'bottom' || dockedLoc.side === 'top') {
        if (getHorizontalDock(latest.layout, dockedLoc.side)?.collapsed) {
          workspaceStoreActions.toggleBottomDockCollapsed(false, dockedLoc.side);
        }
        workspaceStoreActions.setGroupActivePanel(
          dockedLoc.colId,
          dockedLoc.groupId,
          panelId,
          dockedLoc.cellId
        );
      } else {
        const cols = dockedLoc.side === 'left' ? latest.layout.leftDocks : latest.layout.rightDocks;
        const col = cols.find((c) => c.id === dockedLoc.colId);
        const grp = col?.groups.find((g) => g.id === dockedLoc.groupId);
        if (col?.collapsed) {
          workspaceStoreActions.toggleColumnCollapsed(dockedLoc.colId, false);
        }
        if (grp?.collapsed) {
          workspaceStoreActions.toggleGroupCollapsed(dockedLoc.colId, dockedLoc.groupId, false);
        }
        workspaceStoreActions.setGroupActivePanel(
          dockedLoc.colId,
          dockedLoc.groupId,
          panelId,
          dockedLoc.cellId
        );
      }
      return;
    }

    // Panel is currently absent from layout -> add/dock it in its default slot
    workspaceStoreActions.togglePanelVisibility(panelId);
  },

  /** Takes a panel off the workspace and remembers its place for `restoreHiddenPanel`. */
  hidePanelKeepingSlot(panelId: DockPanelId): void {
    const slot = captureDockPanelSlot(useWorkspaceStore.getState().layout, panelId);
    if (!slot) return;
    hiddenDockPanelSlots.set(panelId, slot);
    workspaceStoreActions.togglePanelVisibility(panelId);
  },

  /** Puts a hidden panel back where it was, or in its default place. */
  restoreHiddenPanel(panelId: DockPanelId): void {
    const { layout } = useWorkspaceStore.getState();
    if (findFloatingPanelLocation(layout, panelId) || findPanelLocation(layout, panelId)) return;
    workspaceStoreActions.toggleDockPanelFromShortcut(panelId);
  },

  /**
   * Show/Hide shortcut for one dock panel. Hides the panel when it is on screen (remembering
   * where it was); otherwise brings it back to that same spot (floating window, dock group or
   * default slot) and makes it the active, expanded tab.
   */
  toggleDockPanelFromShortcut(panelId: DockPanelId): 'hidden' | 'shown' {
    const state = useWorkspaceStore.getState();
    if (isDockPanelOnScreen(state.layout, panelId, state.palettesHidden)) {
      const slot = captureDockPanelSlot(state.layout, panelId);
      if (slot) hiddenDockPanelSlots.set(panelId, slot);
      workspaceStoreActions.togglePanelVisibility(panelId);
      return 'hidden';
    }

    const floatingLoc = findFloatingPanelLocation(state.layout, panelId);
    if (floatingLoc) {
      const fp = state.layout.floatingPanels?.find((f) => f.id === floatingLoc.floatingId);
      // Preserve Focus Mode when revealing a collapsed or inactive tab inside a Focus-Mode floating window
      if (state.palettesHidden && fp?.showInFocusMode) {
        if (fp.collapsed) {
          workspaceStoreActions.toggleFloatingCollapsed(floatingLoc.floatingId, false);
        }
        if (fp.activePanelId !== panelId) {
          workspaceStoreActions.setFloatingActivePanel(floatingLoc.floatingId, panelId);
        }
        workspaceStoreActions.bringFloatingPanelToFront(floatingLoc.floatingId);
        return 'shown';
      }
      workspaceStoreActions.focusOrOpenPanel(panelId);
      return 'shown';
    }

    const dockedLoc = findPanelLocation(state.layout, panelId);
    if (dockedLoc) {
      workspaceStoreActions.focusOrOpenPanel(panelId);
      return 'shown';
    }

    const slot = hiddenDockPanelSlots.get(panelId);
    hiddenDockPanelSlots.delete(panelId);
    if (slot?.kind === 'floating') {
      const floatingStillThere = (state.layout.floatingPanels ?? []).some(
        (fp) => fp.id === slot.floatingId
      );
      if (floatingStillThere) {
        workspaceStoreActions.mergePanelIntoFloating(panelId, slot.floatingId);
      } else {
        workspaceStoreActions.detachPanel(panelId, {
          x: slot.x,
          y: slot.y,
          width: slot.width,
          height: slot.height,
        });
        const loc = findFloatingPanelLocation(useWorkspaceStore.getState().layout, panelId);
        if (loc && slot.showInFocusMode) {
          workspaceStoreActions.setFloatingShowInFocusMode(loc.floatingId, true);
        }
      }
      const latest = useWorkspaceStore.getState();
      const loc = findFloatingPanelLocation(latest.layout, panelId);
      const fp = loc ? latest.layout.floatingPanels?.find((f) => f.id === loc.floatingId) : null;
      if (latest.palettesHidden && fp && !fp.showInFocusMode) {
        workspaceStoreActions.setPalettesHidden(false);
      }
      if (loc) workspaceStoreActions.bringFloatingPanelToFront(loc.floatingId);
      return 'shown';
    }

    const target = slot?.kind === 'docked' ? resolveDockedRestoreTarget(state.layout, slot) : null;
    if (target) {
      workspaceStoreActions.movePanel(panelId, target);
    }
    // Reveals palettes, expands containers and activates the tab (or adds it to its default slot).
    workspaceStoreActions.focusOrOpenPanel(panelId);
    return 'shown';
  },

  setPalettesHidden(hidden: boolean): void {
    useWorkspaceStore.setState({ palettesHidden: hidden, openPopover: null });
    useUiStore.setState({ isLeftPanelHidden: hidden, isRightSidebarHidden: hidden });
  },

  togglePalettesHidden(): boolean {
    const next = !useWorkspaceStore.getState().palettesHidden;
    workspaceStoreActions.setPalettesHidden(next);
    return next;
  },

  togglePopover(colId: string, panelId: DockPanelId): void {
    useWorkspaceStore.setState((prev) => {
      if (prev.openPopover && prev.openPopover.colId === colId && prev.openPopover.panelId === panelId) {
        return { openPopover: null };
      }
      return { openPopover: { colId, panelId } };
    });
  },

  closePopover(): void {
    if (useWorkspaceStore.getState().openPopover !== null) {
      useWorkspaceStore.setState({ openPopover: null });
    }
  },

  // Quick Access customization
  addQuickAccessItem(item: QuickAccessItem): void {
    useWorkspaceStore.setState((prev) => ({
      quickAccessItems: [...prev.quickAccessItems, item],
    }));
    persistCurrentWorkspace();
  },

  removeQuickAccessItem(id: string): void {
    useWorkspaceStore.setState((prev) => ({
      quickAccessItems: prev.quickAccessItems.filter((item) => item.id !== id),
    }));
    persistCurrentWorkspace();
  },

  moveQuickAccessItem(id: string, direction: -1 | 1): void {
    useWorkspaceStore.setState((prev) => {
      const idx = prev.quickAccessItems.findIndex((item) => item.id === id);
      const nextIdx = idx + direction;
      if (idx < 0 || nextIdx < 0 || nextIdx >= prev.quickAccessItems.length) return prev;
      const copy = [...prev.quickAccessItems];
      const [moved] = copy.splice(idx, 1);
      copy.splice(nextIdx, 0, moved);
      return { quickAccessItems: copy };
    });
    persistCurrentWorkspace();
  },

  updateQuickAccessItem(id: string, patch: Partial<Omit<QuickAccessItem, 'id'>>): void {
    useWorkspaceStore.setState((prev) => ({
      quickAccessItems: prev.quickAccessItems.map((item) =>
        item.id === id ? { ...item, ...patch } : item
      ),
    }));
    persistCurrentWorkspace();
  },

  reorderQuickAccessItem(id: string, beforeId: string | null): void {
    useWorkspaceStore.setState((prev) => {
      const byId = new Map(prev.quickAccessItems.map((item) => [item.id, item]));
      return {
        quickAccessItems: moveIdBefore([...byId.keys()], id, beforeId).map((x) => byId.get(x)!),
      };
    });
    persistCurrentWorkspace();
  },

  setQuickAccessTileSize(size: QuickAccessTileSize): void {
    useWorkspaceStore.setState({ quickAccessTileSize: size });
    persistCurrentWorkspace();
  },

  // Tool strip customization
  /** Changes the toolbar. A column that holds only the toolbar follows the size of its buttons. */
  updateToolStrip(patch: Partial<ToolStripConfig>): void {
    useWorkspaceStore.setState((prev) => {
      const toolStrip = { ...prev.toolStrip, ...patch };
      const width = getToolColumnWidth(toolStrip);
      if (width === getToolColumnWidth(prev.toolStrip)) return { toolStrip };
      const col = [...prev.layout.leftDocks, ...prev.layout.rightDocks].find(isToolsOnlyColumn);
      if (!col) return { toolStrip };
      const layout = resizeColumnInLayout(prev.layout, col.id, width);
      return {
        toolStrip,
        layout,
        savedCustomLayout:
          prev.activePreset === 'custom' ? cloneLayout(layout) : prev.savedCustomLayout,
      };
    });
    persistCurrentWorkspace();
  },

  moveTool(id: string, beforeId: string | null): void {
    const { toolStrip } = useWorkspaceStore.getState();
    workspaceStoreActions.updateToolStrip({
      order: moveVisibleIdBefore(toolStrip.order, toolStrip.hidden, id, beforeId),
    });
  },

  setToolVisible(id: string, visible: boolean): void {
    const { order, hidden } = useWorkspaceStore.getState().toolStrip;
    if (EXTRA_TOOL_STRIP_ITEMS.includes(id)) {
      if (order.includes(id) === visible) return;
      const next = visible
        ? order.flatMap((x) => (x === 'selection' ? [x, id] : [x]))
        : order.filter((x) => x !== id);
      workspaceStoreActions.updateToolStrip({ order: next });
      return;
    }
    if (hidden.includes(id) !== visible) return;
    workspaceStoreActions.updateToolStrip({
      hidden: visible ? hidden.filter((x) => x !== id) : [...hidden, id],
    });
  },

  setToolLook(id: string, look: ItemLook): void {
    const { looks } = useWorkspaceStore.getState().toolStrip;
    workspaceStoreActions.updateToolStrip({ looks: patchItemLooks(looks, id, look) });
  },

  resetToolStrip(): void {
    workspaceStoreActions.updateToolStrip(createDefaultToolStripConfig());
  },

  setPanelLook(panelId: DockPanelId, look: ItemLook): void {
    useWorkspaceStore.setState((prev) => ({
      panelLooks: patchItemLooks(prev.panelLooks, panelId, look),
    }));
    persistCurrentWorkspace();
  },

  setCommandLook(commandId: CommandActionId, look: ItemLook): void {
    useWorkspaceStore.setState((prev) => ({
      commandLooks: patchItemLooks(prev.commandLooks, commandId, look),
    }));
    persistCurrentWorkspace();
  },

  setCommandBarLabels(show: boolean): void {
    useWorkspaceStore.setState({ commandBarLabels: show });
    persistCurrentWorkspace();
  },

  reorderCommandBarItem(id: CommandActionId, beforeId: CommandActionId | null): void {
    useWorkspaceStore.setState((prev) => ({
      commandBarIds: moveIdBefore(prev.commandBarIds, id, beforeId),
    }));
    persistCurrentWorkspace();
  },

  /** Takes back the last change of panels, bars, or buttons. */
  undoInterfaceChange(): boolean {
    const snapshot = undoStack.pop();
    if (!snapshot) return false;
    useWorkspaceStore.setState((prev) => ({
      ...snapshot,
      savedCustomLayout:
        prev.activePreset === 'custom' ? cloneLayout(snapshot.layout) : prev.savedCustomLayout,
      openPopover: null,
      canUndoInterface: undoStack.length > 0,
    }));
    lastSnapshot = takeInterfaceSnapshot();
    lastChange = { key: '', at: 0 };
    persistCurrentWorkspace();
    return true;
  },

  setQuickAccessViewMode(mode: QuickAccessViewMode): void {
    useWorkspaceStore.setState({ quickAccessViewMode: mode });
    persistCurrentWorkspace();
  },

  resetQuickAccessItems(): void {
    useWorkspaceStore.setState({
      quickAccessItems: DEFAULT_QUICK_ACCESS_ITEMS.map((x) => ({ ...x })),
    });
    persistCurrentWorkspace();
  },

  setLayerActionBarPosition(position: LayerActionBarPosition): void {
    const next: LayerActionBarPosition = position === 'top' ? 'top' : 'bottom';
    useWorkspaceStore.setState({ layerActionBarPosition: next });
    persistCurrentWorkspace();
  },

  toggleLayerActionBarPosition(): LayerActionBarPosition {
    const current = useWorkspaceStore.getState().layerActionBarPosition;
    const next: LayerActionBarPosition = current === 'top' ? 'bottom' : 'top';
    useWorkspaceStore.setState({ layerActionBarPosition: next });
    persistCurrentWorkspace();
    return next;
  },

  // Command Bar customization
  toggleCommandBarItem(commandId: CommandActionId): void {
    useWorkspaceStore.setState((prev) => {
      const exists = prev.commandBarIds.includes(commandId);
      const next = exists
        ? prev.commandBarIds.filter((id) => id !== commandId)
        : [...prev.commandBarIds, commandId];
      return { commandBarIds: next };
    });
    persistCurrentWorkspace();
  },

  moveCommandBarItem(commandId: CommandActionId, direction: -1 | 1): void {
    useWorkspaceStore.setState((prev) => {
      const idx = prev.commandBarIds.indexOf(commandId);
      const nextIdx = idx + direction;
      if (idx < 0 || nextIdx < 0 || nextIdx >= prev.commandBarIds.length) return prev;
      const copy = [...prev.commandBarIds];
      const [moved] = copy.splice(idx, 1);
      copy.splice(nextIdx, 0, moved);
      return { commandBarIds: copy };
    });
    persistCurrentWorkspace();
  },

  resetCommandBar(): void {
    useWorkspaceStore.setState({
      commandBarIds: [...DEFAULT_COMMAND_BAR_IDS],
      headerButtonIds: [...DEFAULT_HEADER_BUTTON_IDS],
      commandBarLabels: false,
      commandLooks: {},
    });
    persistCurrentWorkspace();
  },

  toggleHeaderButton(buttonId: HeaderButtonId): void {
    useWorkspaceStore.setState((prev) => ({
      headerButtonIds: prev.headerButtonIds.includes(buttonId)
        ? prev.headerButtonIds.filter((id) => id !== buttonId)
        : [...prev.headerButtonIds, buttonId],
    }));
    persistCurrentWorkspace();
  },

  setShowStatusBar(show: boolean): void {
    useWorkspaceStore.setState({ showStatusBar: show });
    persistCurrentWorkspace();
  },

  setShowDocumentTabs(show: boolean): void {
    useWorkspaceStore.setState({ showDocumentTabs: show });
    persistCurrentWorkspace();
  },

  setShowCommandBar(show: boolean): void {
    useWorkspaceStore.setState({ showCommandBar: show });
    persistCurrentWorkspace();
  },

  setShowToolOptionsBar(show: boolean): void {
    useWorkspaceStore.setState({ showToolOptionsBar: show });
    persistCurrentWorkspace();
  },

  setQuietPanels(quiet: boolean): void {
    if (useWorkspaceStore.getState().quietPanels === quiet) return;
    useWorkspaceStore.setState((prev) => withQuietPanels(prev.statusBarModules, quiet));
    persistCurrentWorkspace();
  },

  toggleToolOptionsBar(): boolean {
    const next = !useWorkspaceStore.getState().showToolOptionsBar;
    workspaceStoreActions.setShowToolOptionsBar(next);
    return next;
  },

  setStatusBarModule(moduleId: StatusBarModuleId, visible: boolean): void {
    useWorkspaceStore.setState((prev) => ({
      statusBarModules: {
        ...prev.statusBarModules,
        [moduleId]: visible,
        hiddenByQuiet: prev.statusBarModules.hiddenByQuiet?.filter((id) => id !== moduleId),
      },
    }));
    // Keep legacy AppSettings flags in sync for cursorCoords & pressureMeter
    if (moduleId === 'cursorCoords' || moduleId === 'pressureMeter') {
      const appSettings = useUiStore.getState().appSettings;
      const legacyKey =
        moduleId === 'cursorCoords' ? 'showCursorCoordinates' : 'showPressureInStatusBar';
      if (appSettings[legacyKey] !== visible) {
        uiStoreActions.updateAppSettings({
          ...appSettings,
          [legacyKey]: visible,
        });
      }
    }
    persistCurrentWorkspace();
  },

  toggleStatusBarModule(moduleId: StatusBarModuleId): boolean {
    const next = !useWorkspaceStore.getState().statusBarModules[moduleId];
    workspaceStoreActions.setStatusBarModule(moduleId, next);
    return next;
  },

  resetStatusBarModules(): void {
    useWorkspaceStore.setState({
      statusBarModules: { ...DEFAULT_STATUS_BAR_MODULES },
    });
    const appSettings = useUiStore.getState().appSettings;
    if (!appSettings.showCursorCoordinates || !appSettings.showPressureInStatusBar) {
      uiStoreActions.updateAppSettings({
        ...appSettings,
        showCursorCoordinates: true,
        showPressureInStatusBar: true,
      });
    }
    persistCurrentWorkspace();
  },

  setNavigatorPreviewMode(mode: NavigatorPreviewMode): void {
    useWorkspaceStore.setState({ navigatorPreviewMode: mode });
    persistCurrentWorkspace();
  },

  cycleNavigatorPreviewMode(): NavigatorPreviewMode {
    const next = nextNavigatorPreviewMode(useWorkspaceStore.getState().navigatorPreviewMode);
    useWorkspaceStore.setState({ navigatorPreviewMode: next });
    persistCurrentWorkspace();
    return next;
  },

  setNavigatorSplitRatio(ratio: number, persist = true): void {
    const clamped = clampNavigatorSplitRatio(ratio);
    useWorkspaceStore.setState({ navigatorSplitRatio: clamped });
    if (persist) persistCurrentWorkspace();
  },

  // Quick-Access Brush Panel customization & persistence
  setQuickBrushPanelVisible(visible: boolean): void {
    useWorkspaceStore.setState((prev) => ({
      quickBrushPanel: { ...prev.quickBrushPanel, visible },
    }));
    persistCurrentWorkspace();
  },

  toggleQuickBrushPanelVisible(): boolean {
    const next = !useWorkspaceStore.getState().quickBrushPanel.visible;
    workspaceStoreActions.setQuickBrushPanelVisible(next);
    return next;
  },

  updateQuickBrushPanelSettings(
    patch: Partial<Omit<QuickBrushPanelState, 'brushIds'>>
  ): void {
    useWorkspaceStore.setState((prev) => {
      const merged: QuickBrushPanelState = {
        ...prev.quickBrushPanel,
        ...patch,
      };
      if (patch.opacity !== undefined) {
        merged.opacity = Math.max(0.4, Math.min(1, Math.round(patch.opacity * 100) / 100));
      }
      if (patch.title !== undefined) {
        merged.title = patch.title.slice(0, 28);
      }
      // Keep focusHud.keepQuickBrushPanel synchronized cleanly
      const nextFocusHud =
        patch.keepVisibleWhenPalettesHidden !== undefined &&
        prev.focusHud.keepQuickBrushPanel !== patch.keepVisibleWhenPalettesHidden
          ? {
              ...prev.focusHud,
              preset: 'custom' as const,
              keepQuickBrushPanel: patch.keepVisibleWhenPalettesHidden,
            }
          : prev.focusHud;
      return { quickBrushPanel: merged, focusHud: nextFocusHud };
    });
    persistCurrentWorkspace();
  },

  setQuickBrushPanelPosition(
    position: { x: number; y: number } | null,
    persist = true
  ): void {
    useWorkspaceStore.setState((prev) => ({
      quickBrushPanel: {
        ...prev.quickBrushPanel,
        position: position ? { x: Math.round(position.x), y: Math.round(position.y) } : null,
      },
    }));
    if (persist) persistCurrentWorkspace();
  },

  toggleQuickBrushPanelLocked(): boolean {
    const next = !useWorkspaceStore.getState().quickBrushPanel.locked;
    workspaceStoreActions.updateQuickBrushPanelSettings({ locked: next });
    return next;
  },

  toggleQuickBrushPanelOrientation(): QuickBrushPanelOrientation {
    const current = useWorkspaceStore.getState().quickBrushPanel.orientation;
    const next: QuickBrushPanelOrientation = current === 'vertical' ? 'horizontal' : 'vertical';
    workspaceStoreActions.updateQuickBrushPanelSettings({ orientation: next });
    return next;
  },

  addQuickBrush(presetId: BrushPresetId): boolean {
    const resolved = migrateLegacyPresetId(presetId);
    if (!resolved) return false;
    const existing = useWorkspaceStore.getState().quickBrushPanel.brushIds;
    if (existing.includes(resolved)) return false;
    useWorkspaceStore.setState((prev) => ({
      quickBrushPanel: {
        ...prev.quickBrushPanel,
        brushIds: [...prev.quickBrushPanel.brushIds, resolved],
      },
    }));
    persistCurrentWorkspace();
    return true;
  },

  removeQuickBrush(presetId: BrushPresetId): void {
    const resolved = migrateLegacyPresetId(presetId);
    useWorkspaceStore.setState((prev) => ({
      quickBrushPanel: {
        ...prev.quickBrushPanel,
        brushIds: prev.quickBrushPanel.brushIds.filter(
          (id) => id !== presetId && id !== resolved
        ),
      },
    }));
    persistCurrentWorkspace();
  },

  toggleQuickBrush(presetId: BrushPresetId): boolean {
    const resolved = migrateLegacyPresetId(presetId);
    const existing = useWorkspaceStore.getState().quickBrushPanel.brushIds;
    if (existing.includes(resolved) || existing.includes(presetId)) {
      workspaceStoreActions.removeQuickBrush(resolved);
      return false;
    }
    workspaceStoreActions.addQuickBrush(resolved);
    return true;
  },

  moveQuickBrush(presetId: BrushPresetId, direction: -1 | 1): void {
    const resolved = migrateLegacyPresetId(presetId);
    useWorkspaceStore.setState((prev) => {
      const list = prev.quickBrushPanel.brushIds;
      const idx = list.indexOf(resolved);
      const nextIdx = idx + direction;
      if (idx < 0 || nextIdx < 0 || nextIdx >= list.length) return prev;
      const copy = [...list];
      const [moved] = copy.splice(idx, 1);
      copy.splice(nextIdx, 0, moved);
      return {
        quickBrushPanel: { ...prev.quickBrushPanel, brushIds: copy },
      };
    });
    persistCurrentWorkspace();
  },

  reorderQuickBrush(draggedId: BrushPresetId, targetId: BrushPresetId): void {
    const fromId = migrateLegacyPresetId(draggedId);
    const toId = migrateLegacyPresetId(targetId);
    if (!fromId || !toId || fromId === toId) return;
    useWorkspaceStore.setState((prev) => {
      const list = prev.quickBrushPanel.brushIds;
      const fromIdx = list.indexOf(fromId);
      const toIdx = list.indexOf(toId);
      if (fromIdx < 0 || toIdx < 0) return prev;
      const copy = [...list];
      const [moved] = copy.splice(fromIdx, 1);
      copy.splice(toIdx, 0, moved);
      return {
        quickBrushPanel: { ...prev.quickBrushPanel, brushIds: copy },
      };
    });
    persistCurrentWorkspace();
  },

  clearQuickBrushes(): void {
    useWorkspaceStore.setState((prev) => ({
      quickBrushPanel: { ...prev.quickBrushPanel, brushIds: [] },
    }));
    persistCurrentWorkspace();
  },

  resetQuickBrushPanelItems(): void {
    useWorkspaceStore.setState((prev) => ({
      quickBrushPanel: {
        ...prev.quickBrushPanel,
        brushIds: [...DEFAULT_QUICK_BRUSH_IDS],
      },
    }));
    persistCurrentWorkspace();
  },

  resetQuickBrushPanel(): void {
    const defaults = createDefaultQuickBrushPanelState();
    useWorkspaceStore.setState((prev) => ({
      quickBrushPanel: defaults,
      focusHud: {
        ...prev.focusHud,
        keepQuickBrushPanel: defaults.keepVisibleWhenPalettesHidden,
      },
    }));
    persistCurrentWorkspace();
  },

  // Focus Mode & Floating Micro-HUD customization
  applyFocusHudPreset(preset: 'atelier-hud' | 'pure-canvas'): void {
    const patch = createFocusHudPresetPatch(preset);
    useWorkspaceStore.setState((prev) => ({
      focusHud: {
        ...prev.focusHud,
        ...patch,
      },
      quickBrushPanel: {
        ...prev.quickBrushPanel,
        keepVisibleWhenPalettesHidden: patch.keepQuickBrushPanel,
      },
    }));
    persistCurrentWorkspace();
  },

  updateFocusHud(
    patch: Partial<Omit<FocusHudConfig, 'hudPositions' | 'quickActionIds'>>
  ): void {
    useWorkspaceStore.setState((prev) => {
      const affectsPresetWidgets =
        patch.showToolRail !== undefined ||
        patch.showBrushSlidersHud !== undefined ||
        patch.showQuickActionDock !== undefined ||
        patch.showFloatingColorWheel !== undefined ||
        patch.keepQuickBrushPanel !== undefined ||
        patch.hideHeaderInFocus !== undefined;
      const nextPreset =
        patch.preset !== undefined
          ? patch.preset
          : affectsPresetWidgets
            ? ('custom' as const)
            : prev.focusHud.preset;
      const nextFocusHud: FocusHudConfig = {
        ...prev.focusHud,
        ...patch,
        preset: nextPreset,
      };
      const nextQuickBrushPanel =
        patch.keepQuickBrushPanel !== undefined &&
        prev.quickBrushPanel.keepVisibleWhenPalettesHidden !== patch.keepQuickBrushPanel
          ? {
              ...prev.quickBrushPanel,
              keepVisibleWhenPalettesHidden: patch.keepQuickBrushPanel,
            }
          : prev.quickBrushPanel;
      return {
        focusHud: nextFocusHud,
        quickBrushPanel: nextQuickBrushPanel,
      };
    });
    persistCurrentWorkspace();
  },

  setFocusHudPosition(
    widgetId: FocusHudWidgetId,
    position: FocusHudPoint | null,
    persist = true
  ): void {
    useWorkspaceStore.setState((prev) => {
      const nextPositions = { ...prev.focusHud.hudPositions };
      if (position) {
        nextPositions[widgetId] = { x: Math.round(position.x), y: Math.round(position.y) };
      } else {
        delete nextPositions[widgetId];
      }
      return {
        focusHud: {
          ...prev.focusHud,
          hudPositions: nextPositions,
        },
      };
    });
    if (persist) persistCurrentWorkspace();
  },

  resetFocusHudPositions(): void {
    useWorkspaceStore.setState((prev) => ({
      focusHud: {
        ...prev.focusHud,
        hudPositions: {},
      },
    }));
    persistCurrentWorkspace();
  },

  toggleFocusQuickAction(commandId: CommandActionId): void {
    useWorkspaceStore.setState((prev) => {
      const list = prev.focusHud.quickActionIds;
      const exists = list.includes(commandId);
      const next = exists ? list.filter((id) => id !== commandId) : [...list, commandId];
      return {
        focusHud: {
          ...prev.focusHud,
          quickActionIds: next,
        },
      };
    });
    persistCurrentWorkspace();
  },

  moveFocusQuickAction(commandId: CommandActionId, direction: -1 | 1): void {
    useWorkspaceStore.setState((prev) => {
      const list = prev.focusHud.quickActionIds;
      const idx = list.indexOf(commandId);
      const nextIdx = idx + direction;
      if (idx < 0 || nextIdx < 0 || nextIdx >= list.length) return prev;
      const copy = [...list];
      const [moved] = copy.splice(idx, 1);
      copy.splice(nextIdx, 0, moved);
      return {
        focusHud: {
          ...prev.focusHud,
          quickActionIds: copy,
        },
      };
    });
    persistCurrentWorkspace();
  },

  resetFocusQuickActions(): void {
    useWorkspaceStore.setState((prev) => ({
      focusHud: {
        ...prev.focusHud,
        quickActionIds: [...DEFAULT_FOCUS_QUICK_ACTION_IDS],
      },
    }));
    persistCurrentWorkspace();
  },

  resetFocusHud(): void {
    const defaults = createDefaultFocusHudConfig();
    useWorkspaceStore.setState((prev) => ({
      focusHud: defaults,
      quickBrushPanel: {
        ...prev.quickBrushPanel,
        keepVisibleWhenPalettesHidden: defaults.keepQuickBrushPanel,
      },
    }));
    persistCurrentWorkspace();
  },
};
