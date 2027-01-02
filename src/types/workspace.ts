import { BrushPresetId, ToolType } from './editor';
import type { AppearanceConfig, LayerThumbSize } from './appearance';

export type DockPanelId =
  | 'tools'
  | 'subtool'
  | 'tool-property'
  | 'brush-size'
  | 'navigator'
  | 'sub-view'
  | 'studio-3d'
  | 'materials-3d'
  | 'info'
  | 'color'
  | 'color-sliders'
  | 'color-sets'
  | 'color-history'
  | 'layers'
  | 'layer-property'
  | 'objects-3d'
  | 'history'
  | 'quick-access'
  | 'auto-actions'
  | 'pages';

/** Docks that run along the canvas and lay their panels out side by side */
export type HorizontalDockSide = 'top' | 'bottom';
export type DockSide = 'left' | 'right' | HorizontalDockSide;

export const BOTTOM_DOCK_COL_ID = 'dock-bottom' as const;
export const TOP_DOCK_COL_ID = 'dock-top' as const;
export const BOTTOM_DOCK_MIN_HEIGHT = 96;
export const BOTTOM_DOCK_MAX_HEIGHT = 420;
export const BOTTOM_DOCK_DEFAULT_HEIGHT = 184;

export interface WorkspaceLocks {
  /** Disables horizontal column width and side-by-side split width resizers */
  lockWidth: boolean;
  /** Disables vertical row/group split height and bottom dock height resizers */
  lockHeight: boolean;
  /** Disables tab dragging, docking drops, and floating panel movement */
  lockMove: boolean;
}

export type WorkspaceLockKey = keyof WorkspaceLocks;

export const DEFAULT_WORKSPACE_LOCKS: WorkspaceLocks = {
  lockWidth: false,
  lockHeight: false,
  lockMove: false,
};

export type BuiltInWorkspacePresetId =
  | 'default-illustration'
  | 'photoshop-studio'
  | 'clip-studio'
  | 'animate-studio'
  | 'toonz-studio'
  | 'manga-studio'
  | 'minimalist-tablet';

export type WorkspacePresetId = BuiltInWorkspacePresetId | 'custom';

export const BUILT_IN_WORKSPACE_PRESET_IDS: readonly BuiltInWorkspacePresetId[] = [
  'default-illustration',
  'photoshop-studio',
  'clip-studio',
  'animate-studio',
  'toonz-studio',
  'manga-studio',
  'minimalist-tablet',
] as const;

export interface StatusBarModulesConfig {
  toolInfo: boolean;
  canvasInfo: boolean;
  valueCheck: boolean;
  cursorCoords: boolean;
  pressureMeter: boolean;
  rotationZoom: boolean;
  /** Switched off by quiet panels and not by hand, so they come back without them */
  hiddenByQuiet?: StatusBarModuleId[];
}

export type StatusBarModuleId =
  | 'toolInfo'
  | 'canvasInfo'
  | 'valueCheck'
  | 'cursorCoords'
  | 'pressureMeter'
  | 'rotationZoom';

export const DEFAULT_STATUS_BAR_MODULES: StatusBarModulesConfig = {
  toolInfo: true,
  canvasInfo: true,
  valueCheck: true,
  cursorCoords: true,
  pressureMeter: true,
  rotationZoom: true,
};

/** The Navigator and Info panels show these as well. */
export const QUIET_HIDDEN_MODULES: StatusBarModuleId[] = [
  'valueCheck',
  'cursorCoords',
  'pressureMeter',
];

export type UiTint = 'red' | 'orange' | 'yellow' | 'green' | 'teal' | 'blue' | 'purple' | 'pink';

/** What the user changed about one button or panel tab: its name, icon, and icon color */
export interface ItemLook {
  label?: string;
  /** An id of the icon registry in `components/customize/iconRegistry` */
  icon?: string;
  tint?: UiTint;
}

export type ToolButtonSize = 'compact' | 'standard' | 'large' | 'huge';
export type ToolLabelMode = 'off' | 'below' | 'beside';

export interface ToolStripConfig {
  /** Tools in the order the user gave them. A tool that is missing here keeps its default place. */
  order: string[];
  hidden: string[];
  size: ToolButtonSize;
  labels: ToolLabelMode;
  /** Shows the shortcut next to the name */
  showShortcuts: boolean;
  /** Tools with a dividing line after them */
  dividers: string[];
  /** Shows the color swatches */
  showColors: boolean;
  looks: Record<string, ItemLook>;
}

export type QuickAccessTileSize = 'small' | 'medium' | 'large';

/**
 * Everything the user arranged besides the dock layout. Files and workspaces from before these
 * settings do not have them, and opening one of those leaves the current settings alone.
 */
export interface WorkspaceInterfaceSetup {
  toolStrip?: ToolStripConfig;
  commandBarIds?: CommandActionId[];
  commandBarLabels?: boolean;
  commandLooks?: Record<string, ItemLook>;
  headerButtonIds?: HeaderButtonId[];
  quickAccessItems?: QuickAccessItem[];
  quickAccessViewMode?: QuickAccessViewMode;
  quickAccessTileSize?: QuickAccessTileSize;
  quickBrushPanel?: QuickBrushPanelState;
  focusHud?: FocusHudConfig;
  layerActionBarPosition?: LayerActionBarPosition;
  layerThumbSize?: LayerThumbSize;
  panelLooks?: Partial<Record<DockPanelId, ItemLook>>;
}

export interface SavedWorkspaceProfile extends WorkspaceInterfaceSetup {
  id: string;
  name: string;
  createdAt: string;
  updatedAt: string;
  layout: WorkspaceLayout;
  leftHandedMode: boolean;
  showToolOptionsBar: boolean;
  /** Panels and bars show a value or button only once */
  quietPanels?: boolean;
  showStatusBar: boolean;
  showDocumentTabs: boolean;
  showCommandBar: boolean;
  statusBarModules?: StatusBarModulesConfig;
  workspaceLocks?: WorkspaceLocks;
  /** Optional bundled Appearance Studio preset */
  appearance?: AppearanceConfig;
}

export const INK_WORKSPACE_FORMAT_ID = 'ink-studio-workspace' as const;
export const INK_WORKSPACE_SCHEMA_VERSION = 1 as const;

export interface InkWorkspaceBundleFile extends WorkspaceInterfaceSetup {
  format: typeof INK_WORKSPACE_FORMAT_ID;
  version: typeof INK_WORKSPACE_SCHEMA_VERSION;
  name: string;
  author?: string;
  createdAt?: string;
  layout: WorkspaceLayout;
  leftHandedMode: boolean;
  showToolOptionsBar: boolean;
  /** Panels and bars show a value or button only once */
  quietPanels?: boolean;
  showStatusBar: boolean;
  showDocumentTabs: boolean;
  showCommandBar: boolean;
  statusBarModules?: StatusBarModulesConfig;
  workspaceLocks?: WorkspaceLocks;
  appearance?: AppearanceConfig;
}

export type ParseWorkspaceBundleResult =
  | { ok: true; bundle: InkWorkspaceBundleFile; warnings: string[] }
  | { ok: false; error: string };

export interface DockSplitCell {
  id: string;
  panelIds: DockPanelId[];
  activePanelId: DockPanelId;
  /** Horizontal width share within its equal-height split row or bottom dock (normalized to sum ~1) */
  widthRatio: number;
  /** Optional cell-level collapsed state */
  collapsed?: boolean;
}

export interface DockGroup {
  id: string;
  panelIds: DockPanelId[];
  activePanelId: DockPanelId;
  heightRatio: number;
  /** When true, the docked group/row collapses to its header bar */
  collapsed?: boolean;
  /**
   * Optional horizontal side-by-side cells (2, 3, or more) sharing this row's exact equal height.
   * When absent (legacy/single-cell groups), the group renders as one full-width cell.
   */
  splitCells?: DockSplitCell[];
}

export interface DockColumn {
  id: string;
  width: number;
  collapsed: boolean;
  groups: DockGroup[];
}

export interface DockBottomZone {
  height: number;
  collapsed: boolean;
  cells: DockSplitCell[];
}

export interface FloatingPanelLastDock {
  side: DockSide;
  colId?: string;
  groupId?: string;
  cellId?: string;
}

export interface FloatingPanelState {
  id: string;
  panelIds: DockPanelId[];
  activePanelId: DockPanelId;
  x: number;
  y: number;
  width: number;
  height: number;
  /** When true, hides the panel body leaving only the floating title bar (CSP shade mode) */
  collapsed: boolean;
  zIndex: number;
  lastDock?: FloatingPanelLastDock;
  /** When true, this floating window stays visible while Focus Mode hides the other palettes */
  showInFocusMode?: boolean;
}

export interface WorkspaceLayout {
  leftDocks: DockColumn[];
  rightDocks: DockColumn[];
  /** Optional bottom dock zone beneath the canvas viewport (supports side-by-side split palettes) */
  bottomDock?: DockBottomZone;
  /** Optional dock zone above the canvas viewport, built the same way as the bottom one */
  topDock?: DockBottomZone;
  floatingPanels?: FloatingPanelState[];
}

export type HeaderButtonId =
  | 'flip-h'
  | 'flip-v'
  | 'value-check'
  | 'collab'
  | 'focus-mode'
  | 'appearance';

export type CommandActionId =
  | 'undo'
  | 'redo'
  | 'save'
  | 'save-incremental'
  | 'save-as'
  | 'new-layer'
  | 'duplicate-layer'
  | 'clear-layer'
  | 'merge-down'
  | 'flip-h'
  | 'flip-v'
  | 'value-check'
  | 'reset-zoom'
  | 'zoom-100'
  | 'reset-rotation'
  | 'transform'
  | 'deselect'
  | 'toggle-palettes'
  | 'toggle-quick-brushes'
  | 'toggle-finger-tools'
  | 'swap-colors'
  | 'transparent-ink'
  | 'eyedropper'
  | 'selection'
  | 'symmetry'
  | 'fullscreen';

export type FocusHudPresetId = 'atelier-hud' | 'pure-canvas' | 'custom';

export type FocusHudWidgetId = 'brushSliders' | 'quickActionDock' | 'colorWheel' | 'toolRail';

export interface FocusHudPoint {
  x: number;
  y: number;
}

export type FocusHudPositions = Partial<Record<FocusHudWidgetId, FocusHudPoint>>;

export interface FocusHudConfig {
  preset: FocusHudPresetId;
  /** Slim single-column floating/edge tool strip (respects leftHandedMode) */
  showToolRail: boolean;
  /** Draggable floating matte card with Brush Size, Opacity, Flow/Ink + Undo/Redo/Brush/Eraser */
  showBrushSlidersHud: boolean;
  /** Bottom-center draggable horizontal quick action capsule customizable from COMMAND_CATALOG */
  showQuickActionDock: boolean;
  /** Draggable & collapsible floating Color Wheel card */
  showFloatingColorWheel: boolean;
  /** Keep Quick Brush Panel visible during Focus Mode (synced with quickBrushPanel.keepVisibleWhenPalettesHidden) */
  keepQuickBrushPanel: boolean;
  /** Hide top Header bar when Focus Mode is active for full-bleed canvas */
  hideHeaderInFocus: boolean;
  /** Gently dims floating HUDs to 0.22 opacity during active stylus strokes without pointer blocking */
  autoFadeWhileDrawing: boolean;
  /** Ordered command IDs displayed in FocusQuickActionDock */
  quickActionIds: CommandActionId[];
  /** Custom dragged viewport coordinates per Focus HUD widget */
  hudPositions: FocusHudPositions;
}

export type NavigatorPreviewMode = 'color' | 'bw' | 'split';

export type LayerActionBarPosition = 'bottom' | 'top';

export type QuickAccessPanelTargetId =
  | DockPanelId
  | 'quick-brush'
  | 'appearance-studio'
  | 'brush-studio';

export const EXTRA_QUICK_ACCESS_PANEL_IDS: readonly Exclude<
  QuickAccessPanelTargetId,
  DockPanelId
>[] = ['quick-brush', 'appearance-studio', 'brush-studio'] as const;

export type QuickAccessItemKind =
  | 'command'
  | 'tool'
  | 'color'
  | 'brush'
  | 'brush-setup'
  | 'panel'
  | 'menu';

export interface QuickAccessItem {
  id: string;
  kind: QuickAccessItemKind;
  label: string;
  commandId?: CommandActionId;
  toolId?: ToolType;
  color?: string;
  brushPresetId?: BrushPresetId;
  panelId?: QuickAccessPanelTargetId;
  menuItemId?: string;
  menuCategory?: string;
  /** Size and opacity that a `brush-setup` button puts on its brush */
  brushSize?: number;
  brushOpacity?: number;
  /** Icon and icon color chosen by the user */
  icon?: string;
  tint?: UiTint;
}

export type QuickAccessViewMode = 'grid' | 'list';

export type QuickBrushPanelOrientation = 'vertical' | 'horizontal';
export type QuickBrushTileSize = 'compact' | 'medium' | 'large';
export type QuickBrushPreviewStyle = 'tip' | 'stroke';

export interface QuickBrushPanelState {
  visible: boolean;
  orientation: QuickBrushPanelOrientation;
  /** Fixed viewport coordinates once dragged, or null for automatic canvas-edge anchoring */
  position: { x: number; y: number } | null;
  locked: boolean;
  /** Keep visible when all other palettes are hidden via Tab */
  keepVisibleWhenPalettesHidden: boolean;
  tileSize: QuickBrushTileSize;
  /** Number of columns (vertical mode) or rows (horizontal mode) */
  columns: 1 | 2;
  previewStyle: QuickBrushPreviewStyle;
  showNames: boolean;
  showTitle: boolean;
  title: string;
  showCategoryColors: boolean;
  /** Panel surface opacity between 0.4 and 1.0 */
  opacity: number;
  /** Show an extra quick Hide/Show All UI (Tab) button directly on the quick brush bar */
  showHideUiButton: boolean;
  brushIds: BrushPresetId[];
}

export interface PersistedWorkspaceState {
  version: 1;
  activePreset: WorkspacePresetId;
  activeSavedWorkspaceId?: string | null;
  layout: WorkspaceLayout;
  savedCustomLayout: WorkspaceLayout | null;
  savedWorkspaces?: SavedWorkspaceProfile[];
  leftHandedMode?: boolean;
  quickAccessItems: QuickAccessItem[];
  quickAccessViewMode: QuickAccessViewMode;
  quickAccessTileSize?: QuickAccessTileSize;
  toolStrip?: ToolStripConfig;
  commandBarLabels?: boolean;
  commandLooks?: Record<string, ItemLook>;
  panelLooks?: Partial<Record<DockPanelId, ItemLook>>;
  quickBrushPanel?: QuickBrushPanelState;
  focusHud?: FocusHudConfig;
  commandBarIds: CommandActionId[];
  headerButtonIds?: HeaderButtonId[];
  showStatusBar: boolean;
  showDocumentTabs: boolean;
  showCommandBar: boolean;
  showToolOptionsBar?: boolean;
  quietPanels?: boolean;
  statusBarModules?: StatusBarModulesConfig;
  workspaceLocks?: WorkspaceLocks;
  navigatorPreviewMode?: NavigatorPreviewMode;
  navigatorSplitRatio?: number;
  layerActionBarPosition?: LayerActionBarPosition;
  migratedPanels?: DockPanelId[];
  migratedQuickBrushDefaults?: boolean;
  migratedCommandBarSaveIncremental?: boolean;
  migratedCommandBarFrequentDefaults?: boolean;
  migratedHeaderCollabButton?: boolean;
}

export interface DockPanelMeta {
  id: DockPanelId;
  title: string;
  shortTitle: string;
  defaultSide: DockSide;
  defaultWidth: number;
  maxWidth: number;
  defaultFloatWidth: number;
  defaultFloatHeight: number;
  minFloatHeight: number;
}

export const ALL_DOCK_PANEL_IDS: DockPanelId[] = [
  'tools',
  'subtool',
  'tool-property',
  'brush-size',
  'navigator',
  'sub-view',
  'studio-3d',
  'materials-3d',
  'info',
  'color',
  'color-sliders',
  'color-sets',
  'color-history',
  'layers',
  'layer-property',
  'objects-3d',
  'history',
  'quick-access',
  'auto-actions',
  'pages',
];

export const DOCK_PANEL_META: Record<DockPanelId, DockPanelMeta> = {
  tools: {
    id: 'tools',
    title: 'Tool',
    shortTitle: 'Tool',
    defaultSide: 'left',
    defaultWidth: 46,
    maxWidth: 96,
    defaultFloatWidth: 108,
    defaultFloatHeight: 380,
    minFloatHeight: 160,
  },
  subtool: {
    id: 'subtool',
    title: 'Sub Tool',
    shortTitle: 'Sub',
    defaultSide: 'left',
    defaultWidth: 196,
    maxWidth: 340,
    defaultFloatWidth: 240,
    defaultFloatHeight: 340,
    minFloatHeight: 160,
  },
  'tool-property': {
    id: 'tool-property',
    title: 'Tool Property',
    shortTitle: 'Prop',
    defaultSide: 'left',
    defaultWidth: 196,
    maxWidth: 340,
    defaultFloatWidth: 256,
    defaultFloatHeight: 380,
    minFloatHeight: 160,
  },
  'brush-size': {
    id: 'brush-size',
    title: 'Brush Size',
    shortTitle: 'Size',
    defaultSide: 'left',
    defaultWidth: 196,
    maxWidth: 340,
    defaultFloatWidth: 236,
    defaultFloatHeight: 280,
    minFloatHeight: 150,
  },
  navigator: {
    id: 'navigator',
    title: 'Navigator',
    shortTitle: 'Nav',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 380,
    defaultFloatWidth: 268,
    defaultFloatHeight: 250,
    minFloatHeight: 170,
  },
  'sub-view': {
    id: 'sub-view',
    title: 'References',
    shortTitle: 'Refs',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 440,
    defaultFloatWidth: 360,
    defaultFloatHeight: 380,
    minFloatHeight: 180,
  },
  'studio-3d': {
    id: 'studio-3d',
    title: '3D Studio',
    shortTitle: '3D',
    defaultSide: 'right',
    defaultWidth: 280,
    maxWidth: 540,
    defaultFloatWidth: 360,
    defaultFloatHeight: 620,
    minFloatHeight: 340,
  },
  'objects-3d': {
    id: 'objects-3d',
    title: '3D Layers',
    shortTitle: '3D Layers',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 440,
    defaultFloatWidth: 260,
    defaultFloatHeight: 320,
    minFloatHeight: 120,
  },
  'materials-3d': {
    id: 'materials-3d',
    title: '3D Materials',
    shortTitle: 'Materials',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 440,
    defaultFloatWidth: 280,
    defaultFloatHeight: 420,
    minFloatHeight: 170,
  },
  info: {
    id: 'info',
    title: 'Info',
    shortTitle: 'Info',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 380,
    defaultFloatWidth: 248,
    defaultFloatHeight: 220,
    minFloatHeight: 140,
  },
  color: {
    id: 'color',
    title: 'Color Wheel',
    shortTitle: 'Color',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 360,
    defaultFloatWidth: 264,
    defaultFloatHeight: 320,
    minFloatHeight: 200,
  },
  'color-sliders': {
    id: 'color-sliders',
    title: 'Color Sliders',
    shortTitle: 'Sliders',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 380,
    defaultFloatWidth: 264,
    defaultFloatHeight: 272,
    minFloatHeight: 184,
  },
  'color-sets': {
    id: 'color-sets',
    title: 'Color Sets',
    shortTitle: 'Sets',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 400,
    defaultFloatWidth: 248,
    defaultFloatHeight: 300,
    minFloatHeight: 150,
  },
  'color-history': {
    id: 'color-history',
    title: 'Color History',
    shortTitle: 'Recent',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 380,
    defaultFloatWidth: 236,
    defaultFloatHeight: 240,
    minFloatHeight: 130,
  },
  layers: {
    id: 'layers',
    title: 'Layer',
    shortTitle: 'Layer',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 380,
    defaultFloatWidth: 272,
    defaultFloatHeight: 420,
    minFloatHeight: 200,
  },
  'layer-property': {
    id: 'layer-property',
    title: 'Layer Property',
    shortTitle: 'Layer Prop',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 380,
    defaultFloatWidth: 256,
    defaultFloatHeight: 320,
    minFloatHeight: 120,
  },
  history: {
    id: 'history',
    title: 'History',
    shortTitle: 'Hist',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 340,
    defaultFloatWidth: 248,
    defaultFloatHeight: 320,
    minFloatHeight: 160,
  },
  'quick-access': {
    id: 'quick-access',
    title: 'Quick Access',
    shortTitle: 'Quick',
    defaultSide: 'right',
    defaultWidth: 184,
    maxWidth: 320,
    defaultFloatWidth: 228,
    defaultFloatHeight: 300,
    minFloatHeight: 150,
  },
  'auto-actions': {
    id: 'auto-actions',
    title: 'Auto Action',
    shortTitle: 'Actions',
    defaultSide: 'right',
    defaultWidth: 224,
    maxWidth: 360,
    defaultFloatWidth: 256,
    defaultFloatHeight: 310,
    minFloatHeight: 160,
  },
  pages: {
    id: 'pages',
    title: 'Pages',
    shortTitle: 'Pages',
    defaultSide: 'left',
    defaultWidth: 160,
    maxWidth: 440,
    defaultFloatWidth: 280,
    defaultFloatHeight: 480,
    minFloatHeight: 220,
  },
};

export interface CommandCatalogEntry {
  id: CommandActionId;
  label: string;
  shortLabel: string;
  shortcut?: string;
}

export const COMMAND_CATALOG: CommandCatalogEntry[] = [
  { id: 'save', label: 'Save', shortLabel: 'Save', shortcut: 'Ctrl+S' },
  {
    id: 'save-incremental',
    label: 'Save Incremental',
    shortLabel: 'Save +',
    shortcut: 'Ctrl+Alt+S',
  },
  { id: 'save-as', label: 'Save As', shortLabel: 'Save As', shortcut: 'Ctrl+Shift+S' },
  { id: 'undo', label: 'Undo', shortLabel: 'Undo', shortcut: 'Ctrl+Z' },
  { id: 'redo', label: 'Redo', shortLabel: 'Redo', shortcut: 'Ctrl+Y' },
  { id: 'flip-h', label: 'Flip Horizontal', shortLabel: 'Flip H', shortcut: 'Shift+H' },
  { id: 'flip-v', label: 'Flip Vertical', shortLabel: 'Flip V', shortcut: 'Shift+V' },
  { id: 'value-check', label: 'Value Check (Live B/W)', shortLabel: 'Value', shortcut: 'Shift+Y' },
  { id: 'clear-layer', label: 'Clear Layer', shortLabel: 'Clear' },
  { id: 'merge-down', label: 'Merge Down', shortLabel: 'Merge' },
  { id: 'new-layer', label: 'New Layer', shortLabel: 'New Lyr', shortcut: 'Ctrl+Shift+N' },
  { id: 'duplicate-layer', label: 'Duplicate Layer', shortLabel: 'Dup Lyr', shortcut: 'Ctrl+J' },
  { id: 'transform', label: 'Free Transform', shortLabel: 'Transf', shortcut: 'Ctrl+T' },
  { id: 'deselect', label: 'Deselect', shortLabel: 'Desel', shortcut: 'Ctrl+D' },
  { id: 'reset-zoom', label: 'Reset Zoom', shortLabel: 'Fit', shortcut: 'Ctrl+0' },
  { id: 'zoom-100', label: 'Reset Zoom to 100%', shortLabel: '100%', shortcut: 'Ctrl+1' },
  { id: 'reset-rotation', label: 'Reset Rotation', shortLabel: '0°', shortcut: 'Ctrl+Alt+0' },
  { id: 'swap-colors', label: 'Swap Colors', shortLabel: 'Swap', shortcut: 'X' },
  { id: 'transparent-ink', label: 'Transparent Ink', shortLabel: 'Transp', shortcut: 'C' },
  { id: 'eyedropper', label: 'Eyedropper', shortLabel: 'Pick', shortcut: 'I' },
  { id: 'selection', label: 'Lasso Selection', shortLabel: 'Select', shortcut: 'L' },
  { id: 'symmetry', label: 'Symmetry Ruler', shortLabel: 'Symm' },
  { id: 'fullscreen', label: 'Toggle Fullscreen', shortLabel: 'Full', shortcut: 'F11' },
  { id: 'toggle-palettes', label: 'Focus Mode (Hide Palettes)', shortLabel: 'Focus', shortcut: 'Tab' },
  { id: 'toggle-quick-brushes', label: 'Quick Brush Panel', shortLabel: 'Brushes', shortcut: 'Shift+B' },
  { id: 'toggle-finger-tools', label: 'Use Tools with Finger', shortLabel: 'Finger' },
];

export const WORKSPACE_PRESET_LABELS: Record<WorkspacePresetId, string> = {
  'default-illustration': 'Default Illustration',
  'photoshop-studio': 'Photoshop Studio',
  'clip-studio': 'Clip Studio',
  'animate-studio': 'Animate Studio',
  'toonz-studio': 'Toonz Studio',
  'manga-studio': 'Manga Studio',
  'minimalist-tablet': 'Minimalist Tablet',
  custom: 'Custom',
};

export const WORKSPACE_PRESET_DESCRIPTIONS: Record<BuiltInWorkspacePresetId, string> = {
  'default-illustration': 'Brushes on the left, color and layers on the right',
  'photoshop-studio': 'Slim left tool rail, right Color/Brushes/Layers stack & top Options Bar',
  'clip-studio': 'Classic CSP SubTool / Property / Color left + Navigator / Layers right',
  'animate-studio': 'Everything on the right like in Adobe Animate: tools at the edge, properties next to them',
  'toonz-studio': 'Like OpenToonz: tools left, options on top, color and palette right',
  'manga-studio': 'Inking-first panels with dedicated Quick Access & Brush Size stack',
  'minimalist-tablet': 'Collapsed icon rails for maximum pen-display canvas space',
};
