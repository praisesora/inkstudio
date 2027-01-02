import React, { useEffect, useMemo, useState } from 'react';
import {
  LayoutGrid,
  List,
  Plus,
  Trash2,
  ChevronUp,
  ChevronDown,
  RotateCcw,
  Paintbrush,
  Eraser,
  Pipette,
  PaintBucket,
  PaintRoller,
  BoxSelect,
  Lasso,
  Wand2,
  Type,
  Frame,
  Move,
  Scaling,
  SlidersHorizontal,
  Palette,
  PenTool,
  Spline,
  Shapes,
  Sparkles,
  Search,
  X,
  Compass,
  Images,
  Box,
  Info,
  Layers,
  History,
  Zap,
  Star,
  PanelLeft,
  Sliders,
  SwatchBook,
  Clock,
  Ruler,
  Film,
  FileText,
  Blend,
  MousePointer2,
  Droplets,
  Menu,
  BookOpen,
  PersonStanding,
  Boxes,
  ChevronLeft,
  ChevronRight,
  RefreshCw,
  Settings2,
} from '../icons';
import { CspBrush, MenuItem, MenuSection, ToolType, isBrushLikeTool } from '../types/editor';
import { ThemePreset } from '../types/settings';
import {
  ALL_DOCK_PANEL_IDS,
  COMMAND_CATALOG,
  CommandActionId,
  DOCK_PANEL_META,
  DockPanelId,
  QuickAccessItem,
  QuickAccessPanelTargetId,
  QuickAccessTileSize,
} from '../types/workspace';
import { ALL_BUILTIN_BRUSHES } from '../utils/presetBrushes';
import {
  CUSTOM_BRUSHES_CHANGED_EVENT,
  getCachedCustomBrushes,
  isBuiltinBrushDeleted,
  loadCustomBrushes,
  subscribeDeletedBuiltinBrushesChanged,
} from '../utils/brushStorage';
import { migrateLegacyPresetId } from '../utils/brushPresetManager';
import { activateSubToolPreset } from '../utils/subToolNavigation';
import { listVisiblePanelIds } from '../utils/workspacePresets';
import { useSymmetryRulerState } from '../utils/symmetryRuler';
import {
  toolStoreActions,
  uiStoreActions,
  selectActiveSubToolPresetId,
  useToolStore,
  useUiStore,
  useWorkspaceStore,
  workspaceStoreActions,
} from '../stores';
import {
  SymmetryIcon,
  WorkspaceCommandHandlers,
  executeWorkspaceCommand,
  isCommandActive,
  isCommandDisabled,
  renderCommandIcon,
} from './CommandBar';
import { LiquifyIcon } from './LiquifyIcon';
import { BrushPreview } from './BrushPreview';
import { resolveAppearanceTokens } from '../utils/themeEngine';
import { resolveQuickBrush } from '../utils/quickBrushUtils';
import {
  CustomizeMenu,
  LookEditor,
  MenuAction,
  MenuChoice,
  MenuDivider,
  MenuHeading,
} from './customize/CustomizeMenu';
import { renderLookIcon } from './customize/iconRegistry';
import { useItemReorder } from './customize/useItemReorder';
import { t as translate, useI18n } from '../i18n';
import { SHOW_DECORATION_TOOL } from '../utils/decorationBrushes';

const QUICK_TOOL_CATALOG: Array<{ id: ToolType; label: string }> = [
  { id: 'brush', label: 'Brush' },
  ...(SHOW_DECORATION_TOOL ? [{ id: 'decoration' as ToolType, label: 'Decoration' }] : []),
  { id: 'eraser', label: 'Eraser' },
  { id: 'pipette', label: 'Eyedropper' },
  { id: 'liquify', label: 'Liquify' },
  { id: 'fill', label: 'Fill Bucket' },
  { id: 'easy-fill', label: 'Easy Fill Brush' },
  { id: 'gradient', label: 'Gradient' },
  { id: 'retouch', label: 'Retouch / Blend' },
  { id: 'shape', label: 'Shapes' },
  { id: 'pen', label: 'Pen / Vector' },
  { id: 'edit-lines', label: 'Edit Lines' },
  { id: 'select-rect', label: 'Marquee' },
  { id: 'select-lasso', label: 'Lasso' },
  { id: 'select-wand', label: 'Magic Wand' },
  { id: 'select-pen', label: 'Selection Pen' },
  { id: 'select-eraser', label: 'Selection Eraser' },
  { id: 'move', label: 'Move' },
  { id: 'transform', label: 'Transform' },
  { id: 'text', label: 'Text' },
  { id: 'frame', label: 'Frame Border' },
  { id: 'object', label: 'Object' },
  { id: '3d', label: '3D' },
];

interface QuickPanelCatalogEntry {
  id: QuickAccessPanelTargetId;
  label: string;
}

const QUICK_PANEL_CATALOG: QuickPanelCatalogEntry[] = [
  ...ALL_DOCK_PANEL_IDS.map((pid) => ({
    id: pid as QuickAccessPanelTargetId,
    label: DOCK_PANEL_META[pid].title,
  })),
  { id: 'quick-brush', label: 'Quick-Access Brush Panel' },
  { id: 'appearance-studio', label: 'Appearance Studio' },
  { id: 'brush-studio', label: 'Brush Studio' },
];

interface FlattenedMenuEntry {
  id: string;
  label: string;
  pinnedLabel: string;
  sectionId: string;
  sectionLabel: string;
  trail: string;
  item: MenuItem;
}

function stripTrailingEllipsis(label: string): string {
  return label.replace(/(\.{3}|…)\s*$/, '').trim();
}

function flattenMenuSections(sections: MenuSection[] | undefined): FlattenedMenuEntry[] {
  if (!sections || sections.length === 0) return [];
  const out: FlattenedMenuEntry[] = [];
  const seen = new Set<string>();

  const walk = (
    items: readonly MenuItem[],
    sectionId: string,
    sectionLabel: string,
    parentTrail: string[]
  ) => {
    for (const item of items) {
      if (item.divider) continue;
      // Dock panels live in the dedicated Panels tab with smart toggle behavior
      if (item.id.startsWith('window-panel-')) continue;

      if (item.submenu && item.submenu.length > 0) {
        const groupLabel = stripTrailingEllipsis(item.label);
        walk(item.submenu, sectionId, sectionLabel, [...parentTrail, groupLabel]);
        continue;
      }

      if (!item.onClick) continue;
      if (seen.has(item.id)) continue;
      seen.add(item.id);

      const cleanLabel = stripTrailingEllipsis(item.label);
      const pinnedLabel =
        item.id === 'ruler-symmetry-toggle'
          ? translate('Symmetry Ruler')
          : item.id.startsWith('ruler-symmetry-mode-')
          ? translate('Symmetry: {mode}', { mode: cleanLabel })
          : cleanLabel;

      out.push({
        id: item.id,
        label: cleanLabel,
        pinnedLabel,
        sectionId,
        sectionLabel,
        trail: parentTrail.length > 0 ? `${sectionLabel} › ${parentTrail.join(' › ')}` : sectionLabel,
        item,
      });
    }
  };

  for (const section of sections) {
    walk(section.items, section.id, section.label, []);
  }

  return out;
}

function renderToolIcon(tool: ToolType): React.ReactNode {
  const cls = 'w-3.5 h-3.5 shrink-0';
  switch (tool) {
    case 'brush':
      return <Paintbrush className={cls} />;
    case 'decoration':
      return <Sparkles className={cls} />;
    case 'eraser':
      return <Eraser className={cls} />;
    case 'pipette':
      return <Pipette className={cls} />;
    case 'liquify':
      return <LiquifyIcon className={cls} />;
    case 'fill':
      return <PaintBucket className={cls} />;
    case 'easy-fill':
      return <PaintRoller className={cls} />;
    case 'gradient':
      return <Blend className={cls} />;
    case 'retouch':
      return <Droplets className={cls} />;
    case 'shape':
      return <Shapes className={cls} />;
    case 'pen':
      return <PenTool className={cls} />;
    case 'edit-lines':
      return <Spline className={cls} />;
    case 'select-rect':
      return <BoxSelect className={cls} />;
    case 'select-lasso':
      return <Lasso className={cls} />;
    case 'select-wand':
      return <Wand2 className={cls} />;
    case 'select-pen':
      return <PenTool className={cls} />;
    case 'select-eraser':
      return <Eraser className={cls} />;
    case 'move':
      return <Move className={cls} />;
    case 'transform':
      return <Scaling className={cls} />;
    case 'text':
      return <Type className={cls} />;
    case 'frame':
      return <Frame className={cls} />;
    case 'object':
      return <MousePointer2 className={cls} />;
    case '3d':
      return <Box className={cls} />;
    default:
      return <Paintbrush className={cls} />;
  }
}

function renderPanelIcon(panelId: QuickAccessPanelTargetId): React.ReactNode {
  const cls = 'w-3.5 h-3.5 shrink-0';
  switch (panelId) {
    case 'color':
      return <Palette className={cls} />;
    case 'color-sliders':
      return <Sliders className={cls} />;
    case 'color-sets':
      return <SwatchBook className={cls} />;
    case 'color-history':
      return <Clock className={cls} />;
    case 'tools':
      return <PanelLeft className={cls} />;
    case 'subtool':
      return <Paintbrush className={cls} />;
    case 'tool-property':
      return <SlidersHorizontal className={cls} />;
    case 'brush-size':
      return <Scaling className={cls} />;
    case 'navigator':
      return <Compass className={cls} />;
    case 'sub-view':
      return <Images className={cls} />;
    case 'studio-3d':
      return <Box className={cls} />;
    case 'objects-3d':
      return <Boxes className={cls} />;
    case 'materials-3d':
      return <PersonStanding className={cls} />;
    case 'info':
      return <Info className={cls} />;
    case 'layers':
      return <Layers className={cls} />;
    case 'layer-property':
      return <Settings2 className={cls} />;
    case 'history':
      return <History className={cls} />;
    case 'quick-access':
      return <LayoutGrid className={cls} />;
    case 'auto-actions':
      return <Zap className={cls} />;
    case 'pages':
      return <BookOpen className={cls} />;
    case 'quick-brush':
      return <Star className={cls} />;
    case 'appearance-studio':
      return <Sparkles className={cls} />;
    case 'brush-studio':
      return <SlidersHorizontal className={cls} />;
    default:
      return <PanelLeft className={cls} />;
  }
}

function renderMenuIcon(menuItemId?: string, menuCategory?: string): React.ReactNode {
  const cls = 'w-3.5 h-3.5 shrink-0';
  const id = menuItemId ?? '';
  if (id.includes('symmetry')) return <SymmetryIcon className={cls} />;
  if (id.includes('ruler') || id.includes('grid')) return <Ruler className={cls} />;
  if (id.startsWith('filter-')) return <Sparkles className={cls} />;
  if (id.includes('tonal') || id.includes('adjustment')) return <SlidersHorizontal className={cls} />;
  if (id.startsWith('layer-') || menuCategory === 'layer') return <Layers className={cls} />;
  if (id.startsWith('select-') || menuCategory === 'select') return <BoxSelect className={cls} />;
  if (id.startsWith('anim-') || menuCategory === 'animation') return <Film className={cls} />;
  if (id.startsWith('file-') || menuCategory === 'file') return <FileText className={cls} />;
  if (id.startsWith('window-') || menuCategory === 'window') return <PanelLeft className={cls} />;
  return <Menu className={cls} />;
}

const TILE_LAYOUT: Record<
  QuickAccessTileSize,
  { minWidth: number; height: number; font: number; iconClass: string; stroke: [number, number] }
> = {
  small: { minWidth: 46, height: 44, font: 9, iconClass: '', stroke: [0, 0] },
  medium: {
    minWidth: 76,
    height: 60,
    font: 10,
    iconClass: '[&_svg]:w-5! [&_svg]:h-5!',
    stroke: [60, 22],
  },
  large: {
    minWidth: 128,
    height: 84,
    font: 11,
    iconClass: '[&_svg]:w-7! [&_svg]:h-7!',
    stroke: [108, 38],
  },
};

function isBrushItem(item: QuickAccessItem): boolean {
  return item.kind === 'brush' || item.kind === 'brush-setup';
}

/** Such as "12 px, 80%" */
function describeSetup(item: QuickAccessItem): string {
  if (item.kind !== 'brush-setup') return '';
  const size = Math.round((item.brushSize ?? 0) * 10) / 10;
  return `${size} px, ${Math.round((item.brushOpacity ?? 1) * 100)}%`;
}

type QuickAccessAddTab = 'menu' | 'panel' | 'tool' | 'command' | 'brush';

interface QuickAccessSearchHit {
  key: string;
  label: string;
  subtitle: string;
  icon: React.ReactNode;
  onAdd: () => void;
}

export interface QuickAccessPanelProps {
  handlers: WorkspaceCommandHandlers;
  menuSections?: MenuSection[];
  themePreset?: ThemePreset;
  /** Shows only the buttons in a row, for the dock above the canvas */
  bar?: boolean;
}

export const QuickAccessPanel: React.FC<QuickAccessPanelProps> = React.memo(({
  handlers,
  menuSections,
  themePreset = 'modern',
  bar = false,
}) => {
  const { t, td } = useI18n();
  const items = useWorkspaceStore((s) => s.quickAccessItems);
  const viewMode = useWorkspaceStore((s) => s.quickAccessViewMode);
  const tileSize = useWorkspaceStore((s) => s.quickAccessTileSize);
  const lockMove = useWorkspaceStore((s) => s.workspaceLocks.lockMove);
  const palettesHidden = useWorkspaceStore((s) => s.palettesHidden);
  const quickBrushPanelVisible = useWorkspaceStore((s) => s.quickBrushPanel.visible);
  const workspaceLayout = useWorkspaceStore((s) => s.layout);
  const isAppearanceStudioOpen = useUiStore((s) => s.isAppearanceStudioOpen);
  const isBrushStudioModalOpen = useUiStore((s) => s.isBrushStudioModalOpen);
  // Subscribe so toggle-finger-tools & symmetry states reflect live changes immediately
  useUiStore((s) => s.appSettings.touchGestures.useToolsWithFinger);
  useSymmetryRulerState();

  const activeTool = useToolStore((s) => s.tool);
  const primaryColor = useToolStore((s) => s.pickedPrimaryColor);
  const activePresetId = useToolStore(selectActiveSubToolPresetId);
  const activeBrushName = useToolStore((s) => s.brushSettings.brushName);
  const activeBrushSize = useToolStore((s) => s.brushSettings.size);
  const activeBrushOpacity = useToolStore((s) => s.brushSettings.opacity);
  const appearance = useUiStore((s) => s.appSettings.appearance);
  const previewInkColor = useMemo(
    () => resolveAppearanceTokens(appearance).tokens['--ui-text-primary'],
    [appearance]
  );
  const [menu, setMenu] = useState<{ x: number; y: number; id: string | null } | null>(null);
  /** Where the list of things to add opens in a bar, which has no room for it */
  const [drawerAnchor, setDrawerAnchor] = useState({ x: 0, y: 0 });

  const [isEditing, setIsEditing] = useState(false);
  const [addTab, setAddTab] = useState<QuickAccessAddTab>('menu');
  const [searchQuery, setSearchQuery] = useState('');
  const [, setDeletedBuiltinRev] = useState(0);
  const [customBrushes, setCustomBrushes] = useState<CspBrush[]>(() => getCachedCustomBrushes());

  useEffect(
    () =>
      subscribeDeletedBuiltinBrushesChanged(() => {
        setDeletedBuiltinRev((v) => v + 1);
      }),
    []
  );

  const needsCustomBrushes = isEditing || (tileSize !== 'small' && items.some(isBrushItem));
  useEffect(() => {
    if (!needsCustomBrushes) return;
    let active = true;
    setCustomBrushes([...getCachedCustomBrushes()]);
    void loadCustomBrushes().then((loaded) => {
      if (active) setCustomBrushes(loaded);
    });
    const handleBrushesChanged = () => {
      if (active) setCustomBrushes([...getCachedCustomBrushes()]);
    };
    window.addEventListener(CUSTOM_BRUSHES_CHANGED_EVENT, handleBrushesChanged);
    return () => {
      active = false;
      window.removeEventListener(CUSTOM_BRUSHES_CHANGED_EVENT, handleBrushesChanged);
    };
  }, [needsCustomBrushes]);

  const visiblePanelIds = useMemo(
    () => listVisiblePanelIds(workspaceLayout),
    [workspaceLayout]
  );

  const flattenedMenus = useMemo(
    () => flattenMenuSections(menuSections),
    [menuSections]
  );

  const menuEntryById = useMemo(
    () => new Map(flattenedMenus.map((entry) => [entry.id, entry])),
    [flattenedMenus]
  );

  const isPanelTargetActive = (panelId: QuickAccessPanelTargetId): boolean => {
    if (panelId === 'quick-brush') return quickBrushPanelVisible;
    if (panelId === 'appearance-studio') return isAppearanceStudioOpen;
    if (panelId === 'brush-studio') return isBrushStudioModalOpen;
    return !palettesHidden && visiblePanelIds.has(panelId as DockPanelId);
  };

  const handleActivatePanel = (panelId: QuickAccessPanelTargetId) => {
    if (panelId === 'quick-brush') {
      workspaceStoreActions.toggleQuickBrushPanelVisible();
      return;
    }
    if (panelId === 'appearance-studio') {
      uiStoreActions.toggleAppearanceStudio();
      return;
    }
    if (panelId === 'brush-studio') {
      uiStoreActions.setBrushStudioModalOpen(!useUiStore.getState().isBrushStudioModalOpen);
      return;
    }
    workspaceStoreActions.toggleDockPanelFromShortcut(panelId as DockPanelId);
  };

  const showBrushMissing = () =>
    uiStoreActions.showToast(t('This brush is no longer in the brush list.'));

  const handleActivateItem = (item: QuickAccessItem) => {
    if (item.kind === 'command' && item.commandId) {
      executeWorkspaceCommand(item.commandId, handlers);
      return;
    }
    if (item.kind === 'tool' && item.toolId) {
      toolStoreActions.selectTool(item.toolId);
      if (item.toolId === 'transform') handlers.onTransform?.();
      return;
    }
    if (item.kind === 'color' && item.color) {
      toolStoreActions.setPrimaryColor(item.color, true);
      return;
    }
    if (item.kind === 'brush' && item.brushPresetId) {
      if (!activateSubToolPreset(item.brushPresetId)) showBrushMissing();
      return;
    }
    if (item.kind === 'brush-setup' && item.brushPresetId) {
      const activated = activateSubToolPreset(item.brushPresetId, undefined, {
        size: item.brushSize ?? activeBrushSize,
        opacity: item.brushOpacity ?? activeBrushOpacity,
      });
      if (!activated) showBrushMissing();
      return;
    }
    if (item.kind === 'panel' && item.panelId) {
      handleActivatePanel(item.panelId);
      return;
    }
    if (item.kind === 'menu' && item.menuItemId) {
      const entry = menuEntryById.get(item.menuItemId);
      if (entry && !entry.item.disabled) {
        entry.item.onClick?.();
      }
    }
  };

  const handleAddCurrentColor = () => {
    workspaceStoreActions.addQuickAccessItem({
      id: `qa-color-${Date.now().toString(36)}`,
      kind: 'color',
      label: primaryColor.toUpperCase(),
      color: primaryColor,
    });
  };

  const handleAddCurrentBrush = () => {
    const label = activeBrushName || activePresetId || 'Brush';
    workspaceStoreActions.addQuickAccessItem({
      id: `qa-brush-${Date.now().toString(36)}`,
      kind: 'brush',
      label,
      brushPresetId: activePresetId,
    });
  };

  /** Adds the current brush with its size and opacity, and lets the user name it at once. */
  const handleAddBrushSetup = (x: number, y: number) => {
    const id = `qa-setup-${Date.now().toString(36)}`;
    const size = Math.round(activeBrushSize * 10) / 10;
    const name = td(activeBrushName || activePresetId || 'Brush').slice(0, 24);
    workspaceStoreActions.addQuickAccessItem({
      id,
      kind: 'brush-setup',
      label: `${name} ${size}`,
      brushPresetId: activePresetId,
      brushSize: activeBrushSize,
      brushOpacity: activeBrushOpacity,
    });
    setMenu({ id, x, y });
  };

  const handleAddCommand = (commandId: CommandActionId, label: string) => {
    workspaceStoreActions.addQuickAccessItem({
      id: `qa-cmd-${commandId}-${Date.now().toString(36)}`,
      kind: 'command',
      label,
      commandId,
    });
  };

  const handleAddTool = (toolId: ToolType, label: string) => {
    workspaceStoreActions.addQuickAccessItem({
      id: `qa-tool-${toolId}-${Date.now().toString(36)}`,
      kind: 'tool',
      label,
      toolId,
    });
  };

  const handleAddPanel = (panelId: QuickAccessPanelTargetId, label: string) => {
    workspaceStoreActions.addQuickAccessItem({
      id: `qa-panel-${panelId}-${Date.now().toString(36)}`,
      kind: 'panel',
      label,
      panelId,
    });
  };

  const handleAddMenu = (entry: FlattenedMenuEntry) => {
    workspaceStoreActions.addQuickAccessItem({
      id: `qa-menu-${entry.id}-${Date.now().toString(36)}`,
      kind: 'menu',
      label: entry.pinnedLabel,
      menuItemId: entry.id,
      menuCategory: entry.sectionId,
    });
  };

  const handleAddBrush = (presetId: string, name: string) => {
    workspaceStoreActions.addQuickAccessItem({
      id: `qa-brush-${presetId}-${Date.now().toString(36)}`,
      kind: 'brush',
      label: name,
      brushPresetId: presetId,
    });
  };

  const isItemDisabled = (item: QuickAccessItem): boolean => {
    if (item.kind === 'command' && item.commandId) {
      return isCommandDisabled(item.commandId, handlers);
    }
    if (item.kind === 'menu' && item.menuItemId) {
      const entry = menuEntryById.get(item.menuItemId);
      return entry ? Boolean(entry.item.disabled) : false;
    }
    return false;
  };

  const isItemActive = (item: QuickAccessItem): boolean => {
    if (item.kind === 'command' && item.commandId) {
      return isCommandActive(item.commandId, handlers, palettesHidden, quickBrushPanelVisible, activeTool);
    }
    if (item.kind === 'tool' && item.toolId) {
      return item.toolId === activeTool;
    }
    if (item.kind === 'brush' && item.brushPresetId) {
      return (
        migrateLegacyPresetId(item.brushPresetId) === activePresetId &&
        isBrushLikeTool(activeTool)
      );
    }
    if (item.kind === 'brush-setup' && item.brushPresetId) {
      return (
        migrateLegacyPresetId(item.brushPresetId) === activePresetId &&
        isBrushLikeTool(activeTool) &&
        Math.abs((item.brushSize ?? 0) - activeBrushSize) < 0.05 &&
        Math.abs((item.brushOpacity ?? 0) - activeBrushOpacity) < 0.005
      );
    }
    if (item.kind === 'color' && item.color) {
      return item.color.toLowerCase() === primaryColor.toLowerCase();
    }
    if (item.kind === 'panel' && item.panelId) {
      return isPanelTargetActive(item.panelId);
    }
    if (item.kind === 'menu' && item.menuItemId) {
      const entry = menuEntryById.get(item.menuItemId);
      return Boolean(entry?.item.checked);
    }
    return false;
  };

  const renderItemIcon = (item: QuickAccessItem, compactColor = false): React.ReactNode =>
    renderLookIcon(item, renderDefaultItemIcon(item, compactColor));

  const renderDefaultItemIcon = (
    item: QuickAccessItem,
    compactColor: boolean
  ): React.ReactNode => {
    if (item.kind === 'command' && item.commandId) {
      return renderCommandIcon(item.commandId, palettesHidden);
    }
    if (item.kind === 'tool' && item.toolId) {
      return renderToolIcon(item.toolId);
    }
    if (item.kind === 'color') {
      return (
        <span
          className={`${compactColor ? 'w-3.5 h-3.5' : 'w-4 h-4'} rounded-ui-xs border border-ui-default shrink-0`}
          style={{ backgroundColor: item.color }}
        />
      );
    }
    if (isBrushItem(item)) {
      return <Paintbrush className="w-3.5 h-3.5 shrink-0" />;
    }
    if (item.kind === 'panel' && item.panelId) {
      return renderPanelIcon(item.panelId);
    }
    if (item.kind === 'menu') {
      return renderMenuIcon(item.menuItemId, item.menuCategory);
    }
    return <Sparkles className="w-3.5 h-3.5 shrink-0" />;
  };

  /** A brush shows its stroke when there is room, unless the user chose an icon for it. */
  const renderItemPicture = (item: QuickAccessItem, compactColor = false): React.ReactNode => {
    const { stroke, iconClass } = TILE_LAYOUT[tileSize];
    if (tileSize !== 'small' && isBrushItem(item) && item.brushPresetId && !item.icon) {
      const brush = resolveQuickBrush(item.brushPresetId, customBrushes);
      if (brush) {
        const settings =
          item.kind === 'brush-setup'
            ? { ...brush.previewSettings, opacity: item.brushOpacity }
            : brush.previewSettings;
        return (
          <span
            className="flex items-center justify-center shrink-0 pointer-events-none"
            style={{ color: item.tint ? `var(--ui-tint-${item.tint})` : 'var(--ui-text-primary)' }}
          >
            <BrushPreview
              preset={brush.id}
              settings={settings}
              tool={brush.isEraser ? 'eraser' : 'brush'}
              strokeColor={item.tint ? `var(--ui-tint-${item.tint})` : previewInkColor}
              width={stroke[0]}
              height={stroke[1]}
            />
          </span>
        );
      }
    }
    return (
      <span className={`flex items-center justify-center shrink-0 ${iconClass}`}>
        {renderItemIcon(item, compactColor)}
      </span>
    );
  };

  const reorderProps = useItemReorder({
    isLocked: lockMove,
    onMove: workspaceStoreActions.reorderQuickAccessItem,
    onMenu: (id, x, y) => setMenu({ id, x, y }),
  });

  const trimmedQuery = searchQuery.trim().toLowerCase();

  const searchHits = useMemo<QuickAccessSearchHit[]>(() => {
    if (!isEditing || !trimmedQuery) return [];
    const tokens = trimmedQuery.split(/\s+/).filter(Boolean);
    const matches = (...fields: string[]): boolean => {
      const haystack = fields.join(' ').toLowerCase();
      return tokens.every((tok) => haystack.includes(tok));
    };

    const hits: QuickAccessSearchHit[] = [];

    for (const panel of QUICK_PANEL_CATALOG) {
      const localized = td(panel.label);
      if (matches(panel.label, localized, panel.id, 'panel window palette')) {
        hits.push({
          key: `search-panel-${panel.id}`,
          label: localized,
          subtitle: t('Panel'),
          icon: renderPanelIcon(panel.id),
          onAdd: () => handleAddPanel(panel.id, panel.label),
        });
      }
    }

    for (const entry of flattenedMenus) {
      if (matches(entry.label, entry.pinnedLabel, entry.trail, entry.id)) {
        hits.push({
          key: `search-menu-${entry.id}`,
          label: entry.label,
          subtitle: entry.trail,
          icon: renderMenuIcon(entry.id, entry.sectionId),
          onAdd: () => handleAddMenu(entry),
        });
      }
    }

    for (const tool of QUICK_TOOL_CATALOG) {
      const localized = t(tool.label);
      if (matches(tool.label, localized, tool.id, 'tool')) {
        hits.push({
          key: `search-tool-${tool.id}`,
          label: localized,
          subtitle: t('Tool'),
          icon: renderToolIcon(tool.id),
          onAdd: () => handleAddTool(tool.id, tool.label),
        });
      }
    }

    for (const cmd of COMMAND_CATALOG) {
      const localized = td(cmd.label);
      if (matches(cmd.label, localized, cmd.id, 'command')) {
        hits.push({
          key: `search-cmd-${cmd.id}`,
          label: localized,
          subtitle: t('Command'),
          icon: renderCommandIcon(cmd.id),
          onAdd: () => handleAddCommand(cmd.id, cmd.label),
        });
      }
    }

    for (const b of customBrushes) {
      if (matches(b.name, b.id, 'custom brush')) {
        hits.push({
          key: `search-cbrush-${b.id}`,
          label: b.name,
          subtitle: t('Custom Brush'),
          icon: <Paintbrush className="w-3 h-3 shrink-0" />,
          onAdd: () => handleAddBrush(b.id, b.name),
        });
      }
    }

    for (const b of ALL_BUILTIN_BRUSHES) {
      if (isBuiltinBrushDeleted(b.id)) continue;
      const localized = td(b.name);
      if (matches(b.name, localized, b.id, 'brush')) {
        hits.push({
          key: `search-bbrush-${b.id}`,
          label: localized,
          subtitle: t('Brush'),
          icon: <Paintbrush className="w-3 h-3 shrink-0" />,
          onAdd: () => handleAddBrush(b.id, b.name),
        });
      }
    }

    return hits.slice(0, 60);
  }, [isEditing, trimmedQuery, flattenedMenus, customBrushes, t, td]);

  const addTabs: Array<{ id: QuickAccessAddTab; label: string }> = [
    { id: 'menu', label: t('Menus') },
    { id: 'panel', label: t('Panels') },
    { id: 'tool', label: t('Tools') },
    { id: 'command', label: t('Cmds') },
    { id: 'brush', label: t('Brushes') },
  ];

  const tile = TILE_LAYOUT[tileSize];
  const menuItem = menu?.id ? items.find((item) => item.id === menu.id) : undefined;
  const menuIndex = menuItem ? items.indexOf(menuItem) : -1;
  const closeMenu = () => setMenu(null);

  const drawer = isEditing && (
        <div
          data-testid="quick-access-edit-drawer"
          className="shrink-0 border-t border-ui-default bg-ui-header p-1.5 space-y-1.5"
        >
          {/* Search across all menus, panels, tools, commands, and brushes */}
          <div className="relative flex items-center">
            <Search className="w-3 h-3 text-ui-icon-muted absolute left-1.5 pointer-events-none" />
            <input
              type="text"
              data-testid="quick-access-search-input"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={t('Search menus, panels, tools...')}
              className="w-full h-6 pl-5 pr-5 rounded-ui-xs bg-ui-input border border-ui-subtle focus:border-ui-accent-border text-[10px] text-ui-primary placeholder:text-ui-muted outline-none"
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => setSearchQuery('')}
                title={t('Clear Search')}
                className="absolute right-1 p-0.5 text-ui-icon-muted hover:text-ui-primary cursor-pointer"
              >
                <X className="w-2.5 h-2.5" />
              </button>
            )}
          </div>

          {!trimmedQuery && (
            <div className="flex items-center justify-between gap-1">
              <div className="flex items-center gap-0.5 flex-wrap">
                {addTabs.map((tab) => (
                  <button
                    key={tab.id}
                    type="button"
                    data-testid={`quick-access-tab-${tab.id}`}
                    onClick={() => setAddTab(tab.id)}
                    className={`px-1.5 py-0.5 rounded-ui-xs text-[10px] cursor-pointer transition-colors ${
                      addTab === tab.id
                        ? 'bg-ui-control-active text-ui-primary font-medium'
                        : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
                    }`}
                  >
                    {tab.label}
                  </button>
                ))}
              </div>
              <button
                type="button"
                onClick={() => workspaceStoreActions.resetQuickAccessItems()}
                title={t('Reset Quick Access to defaults')}
                className="p-1 rounded-ui-xs text-ui-icon-muted hover:text-ui-warning hover:bg-ui-control-hover cursor-pointer transition-colors shrink-0"
              >
                <RotateCcw className="w-3 h-3" />
              </button>
            </div>
          )}

          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={handleAddCurrentColor}
              className="flex-1 py-1 px-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-[10px] text-ui-secondary hover:text-ui-primary flex items-center justify-center gap-1 cursor-pointer transition-colors"
            >
              <Palette className="w-3 h-3" />
              <span>{t('+ Color')}</span>
            </button>
            <button
              type="button"
              onClick={handleAddCurrentBrush}
              className="flex-1 py-1 px-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-[10px] text-ui-secondary hover:text-ui-primary flex items-center justify-center gap-1 cursor-pointer transition-colors"
            >
              <Paintbrush className="w-3 h-3" />
              <span>{t('+ Brush')}</span>
            </button>
          </div>

          <div className="max-h-44 overflow-y-auto space-y-0.5">
            {trimmedQuery ? (
              searchHits.length === 0 ? (
                <div className="p-2 text-center text-[10px] text-ui-muted">
                  {t('No matching items')}
                </div>
              ) : (
                searchHits.map((hit) => (
                  <button
                    key={hit.key}
                    type="button"
                    onClick={hit.onAdd}
                    className="w-full flex items-center justify-between gap-1.5 px-1.5 py-1 rounded-ui-xs bg-ui-input hover:bg-ui-control-hover text-[10px] text-ui-secondary hover:text-ui-primary cursor-pointer transition-colors"
                  >
                    <span className="flex items-center gap-1.5 min-w-0">
                      {hit.icon}
                      <span className="min-w-0 flex flex-col text-left">
                        <span className="truncate leading-tight">{hit.label}</span>
                        <span className="text-[9px] text-ui-muted truncate leading-tight">
                          {hit.subtitle}
                        </span>
                      </span>
                    </span>
                    <Plus className="w-3 h-3 text-ui-icon-muted shrink-0" />
                  </button>
                ))
              )
            ) : (
              <>
                {addTab === 'menu' &&
                  (flattenedMenus.length === 0 ? (
                    <div className="p-2 text-center text-[10px] text-ui-muted">
                      {t('No menu commands available')}
                    </div>
                  ) : (
                    flattenedMenus.map((entry) => (
                      <button
                        key={entry.id}
                        type="button"
                        onClick={() => handleAddMenu(entry)}
                        className="w-full flex items-center justify-between gap-1.5 px-1.5 py-1 rounded-ui-xs bg-ui-input hover:bg-ui-control-hover text-[10px] text-ui-secondary hover:text-ui-primary cursor-pointer transition-colors"
                      >
                        <span className="flex items-center gap-1.5 min-w-0">
                          {renderMenuIcon(entry.id, entry.sectionId)}
                          <span className="min-w-0 flex flex-col text-left">
                            <span className="truncate leading-tight">{entry.label}</span>
                            <span className="text-[9px] text-ui-muted truncate leading-tight">
                              {entry.trail}
                            </span>
                          </span>
                        </span>
                        <Plus className="w-3 h-3 text-ui-icon-muted shrink-0" />
                      </button>
                    ))
                  ))}

                {addTab === 'panel' &&
                  QUICK_PANEL_CATALOG.map((panel) => (
                    <button
                      key={panel.id}
                      type="button"
                      onClick={() => handleAddPanel(panel.id, panel.label)}
                      className="w-full flex items-center justify-between px-1.5 py-1 rounded-ui-xs bg-ui-input hover:bg-ui-control-hover text-[10px] text-ui-secondary hover:text-ui-primary cursor-pointer transition-colors"
                    >
                      <span className="flex items-center gap-1.5 truncate">
                        {renderPanelIcon(panel.id)}
                        <span className="truncate">{td(panel.label)}</span>
                      </span>
                      <Plus className="w-3 h-3 text-ui-icon-muted shrink-0" />
                    </button>
                  ))}

                {addTab === 'tool' &&
                  QUICK_TOOL_CATALOG.map((tool) => (
                    <button
                      key={tool.id}
                      type="button"
                      onClick={() => handleAddTool(tool.id, tool.label)}
                      className="w-full flex items-center justify-between px-1.5 py-1 rounded-ui-xs bg-ui-input hover:bg-ui-control-hover text-[10px] text-ui-secondary hover:text-ui-primary cursor-pointer transition-colors"
                    >
                      <span className="flex items-center gap-1.5 truncate">
                        {renderToolIcon(tool.id)}
                        <span className="truncate">{t(tool.label)}</span>
                      </span>
                      <Plus className="w-3 h-3 text-ui-icon-muted shrink-0" />
                    </button>
                  ))}

                {addTab === 'command' &&
                  COMMAND_CATALOG.map((cmd) => (
                    <button
                      key={cmd.id}
                      type="button"
                      onClick={() => handleAddCommand(cmd.id, cmd.label)}
                      className="w-full flex items-center justify-between px-1.5 py-1 rounded-ui-xs bg-ui-input hover:bg-ui-control-hover text-[10px] text-ui-secondary hover:text-ui-primary cursor-pointer transition-colors"
                    >
                      <span className="flex items-center gap-1.5 truncate">
                        {renderCommandIcon(cmd.id)}
                        <span className="truncate">{td(cmd.label)}</span>
                      </span>
                      <Plus className="w-3 h-3 text-ui-icon-muted shrink-0" />
                    </button>
                  ))}

                {addTab === 'brush' && (
                  <>
                    {customBrushes.map((b) => (
                      <button
                        key={`custom-${b.id}`}
                        type="button"
                        onClick={() => handleAddBrush(b.id, b.name)}
                        className="w-full flex items-center justify-between px-1.5 py-1 rounded-ui-xs bg-ui-input hover:bg-ui-control-hover text-[10px] text-ui-secondary hover:text-ui-primary cursor-pointer transition-colors"
                      >
                        <span className="flex items-center gap-1.5 truncate">
                          <Paintbrush className="w-3 h-3 shrink-0" />
                          <span className="truncate">{b.name}</span>
                        </span>
                        <Plus className="w-3 h-3 text-ui-icon-muted shrink-0" />
                      </button>
                    ))}
                    {ALL_BUILTIN_BRUSHES.filter((b) => !isBuiltinBrushDeleted(b.id)).map((b) => (
                      <button
                        key={b.id}
                        type="button"
                        onClick={() => handleAddBrush(b.id, b.name)}
                        className="w-full flex items-center justify-between px-1.5 py-1 rounded-ui-xs bg-ui-input hover:bg-ui-control-hover text-[10px] text-ui-secondary hover:text-ui-primary cursor-pointer transition-colors"
                      >
                        <span className="flex items-center gap-1.5 truncate">
                          <Paintbrush className="w-3 h-3 shrink-0" />
                          <span className="truncate">{td(b.name)}</span>
                        </span>
                        <Plus className="w-3 h-3 text-ui-icon-muted shrink-0" />
                      </button>
                    ))}
                  </>
                )}
              </>
            )}
          </div>
        </div>);

  return (
    <div
      data-testid="quick-access-panel"
      data-theme-preset={themePreset}
      className="flex flex-col h-full min-h-0 select-none text-xs bg-ui-panel text-ui-primary"
    >
      {/* Toolbar: Grid/List + Edit Mode */}
      {!bar && <div className="h-7 px-1.5 flex items-center justify-between shrink-0 bg-ui-header border-b border-ui-subtle">
        <div className="flex items-center gap-0.5">
          <button
            type="button"
            onClick={() => workspaceStoreActions.setQuickAccessViewMode('grid')}
            title={t('Grid View')}
            className={`w-5 h-5 rounded-ui-xs flex items-center justify-center cursor-pointer transition-colors ${
              viewMode === 'grid'
                ? 'bg-ui-control-active text-ui-accent'
                : 'text-ui-icon-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
          >
            <LayoutGrid className="w-3 h-3" />
          </button>
          <button
            type="button"
            onClick={() => workspaceStoreActions.setQuickAccessViewMode('list')}
            title={t('List View')}
            className={`w-5 h-5 rounded-ui-xs flex items-center justify-center cursor-pointer transition-colors ${
              viewMode === 'list'
                ? 'bg-ui-control-active text-ui-accent'
                : 'text-ui-icon-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
          >
            <List className="w-3 h-3" />
          </button>
        </div>

        <div className="flex items-center gap-0.5">
          <button
            type="button"
            data-testid="quick-access-add-setup"
            onClick={(e) => handleAddBrushSetup(e.clientX, e.clientY)}
            title={t('Save Current Brush, Size, and Opacity as a Button')}
            aria-label={t('Save Current Brush, Size, and Opacity as a Button')}
            className="h-5 px-1 rounded-ui-xs flex items-center gap-1 text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover cursor-pointer transition-colors"
          >
            <Paintbrush className="w-3 h-3" />
            <Plus className="w-2.5 h-2.5" />
          </button>
          <button
            type="button"
            onClick={handleAddCurrentColor}
            title={t('Pin Primary Color ({color})', { color: primaryColor })}
            className="h-5 px-1 rounded-ui-xs flex items-center gap-1 text-[10px] text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover cursor-pointer transition-colors"
          >
            <span
              className="w-2.5 h-2.5 rounded-ui-xs border border-ui-default"
              style={{ backgroundColor: primaryColor }}
            />
            <Plus className="w-2.5 h-2.5" />
          </button>

          <button
            type="button"
            data-testid="quick-access-edit-toggle"
            onClick={() => {
              setIsEditing((v) => {
                if (v) setSearchQuery('');
                return !v;
              });
            }}
            title={t('Customize Quick Access')}
            className={`h-5 px-1.5 rounded-ui-xs flex items-center gap-1 text-[10px] border transition-colors cursor-pointer ${
              isEditing
                ? 'bg-ui-accent-subtle text-ui-accent border-ui-accent-border'
                : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover border-transparent'
            }`}
          >
            <SlidersHorizontal className="w-3 h-3" />
            <span>{isEditing ? t('Done') : t('Edit')}</span>
          </button>
        </div>
      </div>}

      {/* Main Items Area */}
      <div
        {...reorderProps}
        data-testid="quick-access-items"
        className={`flex-1 min-h-0 overflow-y-auto ${bar ? 'p-1' : 'p-1.5'}`}
      >
        {items.length === 0 ? (
          <div className="p-3 text-center text-[11px] text-ui-muted">
            {t('No shortcuts. Click Edit to add menus, panels, tools, commands, brushes, or colors.')}
          </div>
        ) : bar || (viewMode === 'grid' && !isEditing) ? (
          <div
            className={bar ? 'flex flex-wrap gap-1' : 'grid gap-1'}
            style={
              bar
                ? undefined
                : { gridTemplateColumns: `repeat(auto-fill, minmax(${tile.minWidth}px, 1fr))` }
            }
          >
            {items.map((item) => {
              const disabled = isItemDisabled(item);
              const active = isItemActive(item);
              const displayLabel = td(item.label);
              const setup = describeSetup(item);

              return (
                <div
                  key={item.id}
                  data-item-id={item.id}
                  className="min-w-0 flex"
                  style={bar ? { width: tile.minWidth } : undefined}
                >
                  <button
                    type="button"
                    disabled={disabled}
                    onClick={() => handleActivateItem(item)}
                    title={setup ? `${displayLabel} — ${setup}` : displayLabel}
                    style={{ height: bar && tileSize === 'small' ? 36 : tile.height }}
                    className={`w-full min-w-0 px-1 rounded-ui-sm flex flex-col items-center justify-center gap-1 transition-colors ${
                      disabled
                        ? 'opacity-35 pointer-events-none bg-ui-input text-ui-disabled border border-ui-subtle'
                        : active
                        ? 'bg-ui-accent-subtle text-ui-accent border border-ui-accent-border cursor-pointer'
                        : 'bg-ui-control hover:bg-ui-control-hover text-ui-secondary hover:text-ui-primary border border-ui-subtle cursor-pointer'
                    }`}
                  >
                    {renderItemPicture(item)}
                    <span
                      style={{ fontSize: tile.font }}
                      className="leading-tight truncate max-w-full"
                    >
                      {displayLabel}
                    </span>
                    {setup && tileSize === 'large' && (
                      <span className="text-[9px] leading-none text-ui-muted truncate max-w-full">
                        {setup}
                      </span>
                    )}
                  </button>
                </div>
              );
            })}
          </div>
        ) : (
          <div className="space-y-0.5">
            {items.map((item, idx) => {
              const disabled = !isEditing ? isItemDisabled(item) : false;
              const active = !isEditing && isItemActive(item);
              const displayLabel = td(item.label);
              const setup = describeSetup(item);

              return (
                <div
                  key={item.id}
                  data-item-id={item.id}
                  className={`flex items-center gap-1 rounded-ui-sm border px-1.5 py-1 transition-colors ${
                    active
                      ? 'bg-ui-accent-subtle text-ui-accent border-ui-accent-border'
                      : 'bg-ui-control hover:bg-ui-control-hover text-ui-secondary hover:text-ui-primary border-ui-subtle'
                  }`}
                >
                  <button
                    type="button"
                    disabled={disabled}
                    onClick={() => !isEditing && handleActivateItem(item)}
                    className={`flex-1 min-w-0 flex items-center gap-2 text-left text-[11px] ${
                      disabled ? 'opacity-35 pointer-events-none' : 'cursor-pointer'
                    }`}
                  >
                    {renderItemPicture(item, true)}
                    <span className="truncate">{displayLabel}</span>
                    {setup && (
                      <span className="ml-auto shrink-0 text-[10px] text-ui-muted">{setup}</span>
                    )}
                  </button>

                  {isEditing && (
                    <div className="flex items-center gap-0.5 shrink-0">
                      <button
                        type="button"
                        disabled={idx === 0}
                        onClick={() => workspaceStoreActions.moveQuickAccessItem(item.id, -1)}
                        title={t('Move Up')}
                        className="p-0.5 text-ui-icon-muted hover:text-ui-primary disabled:opacity-25 cursor-pointer"
                      >
                        <ChevronUp className="w-3 h-3" />
                      </button>
                      <button
                        type="button"
                        disabled={idx === items.length - 1}
                        onClick={() => workspaceStoreActions.moveQuickAccessItem(item.id, 1)}
                        title={t('Move Down')}
                        className="p-0.5 text-ui-icon-muted hover:text-ui-primary disabled:opacity-25 cursor-pointer"
                      >
                        <ChevronDown className="w-3 h-3" />
                      </button>
                      <button
                        type="button"
                        onClick={() => workspaceStoreActions.removeQuickAccessItem(item.id)}
                        title={t('Remove')}
                        className="p-0.5 text-ui-icon-muted hover:text-ui-danger cursor-pointer"
                      >
                        <Trash2 className="w-3 h-3" />
                      </button>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      {!bar && drawer}
      {bar && drawer && (
        <CustomizeMenu
          anchor={drawerAnchor}
          label={t('Customize Quick Access')}
          testId="quick-access-add-menu"
          onClose={() => setIsEditing(false)}
        >
          {drawer}
        </CustomizeMenu>
      )}

      {menu && (
        <CustomizeMenu
          key={`${menu.id}-${menu.x}-${menu.y}`}
          anchor={menu}
          label={t('Customize Quick Access')}
          testId="quick-access-menu"
          onClose={closeMenu}
          onReset={workspaceStoreActions.resetQuickAccessItems}
          resetLabel={t('Reset Quick Access to defaults')}
        >
          {menuItem && (
            <>
              <LookEditor
                look={{ label: td(menuItem.label), icon: menuItem.icon, tint: menuItem.tint }}
                defaultLabel={td(menuItem.label)}
                nameOnly={menuItem.kind === 'color'}
                onChange={(patch) => {
                  if ('label' in patch && !patch.label) return;
                  workspaceStoreActions.updateQuickAccessItem(menuItem.id, patch);
                }}
              />
              {isBrushItem(menuItem) && (
                <MenuAction
                  icon={RefreshCw}
                  label={t('Use Current Brush, Size, and Opacity')}
                  testId="quick-access-update-setup"
                  onClick={() => {
                    closeMenu();
                    workspaceStoreActions.updateQuickAccessItem(menuItem.id, {
                      kind: 'brush-setup',
                      brushPresetId: activePresetId,
                      brushSize: activeBrushSize,
                      brushOpacity: activeBrushOpacity,
                    });
                  }}
                />
              )}
              <MenuAction
                icon={ChevronLeft}
                label={t('Move Earlier')}
                disabled={menuIndex <= 0}
                onClick={() => workspaceStoreActions.moveQuickAccessItem(menuItem.id, -1)}
              />
              <MenuAction
                icon={ChevronRight}
                label={t('Move Later')}
                disabled={menuIndex >= items.length - 1}
                onClick={() => workspaceStoreActions.moveQuickAccessItem(menuItem.id, 1)}
              />
              <MenuAction
                icon={Trash2}
                label={t('Remove')}
                danger
                testId="quick-access-remove"
                onClick={() => {
                  closeMenu();
                  workspaceStoreActions.removeQuickAccessItem(menuItem.id);
                }}
              />
              <MenuDivider />
            </>
          )}
          <MenuHeading>{td('Quick Access')}</MenuHeading>
          <MenuChoice
            label={t('Button Size')}
            value={tileSize}
            testId="quick-access-size"
            options={[
              { value: 'small', label: t('S') },
              { value: 'medium', label: t('M') },
              { value: 'large', label: t('L') },
            ]}
            onChange={workspaceStoreActions.setQuickAccessTileSize}
          />
          <MenuAction
            icon={Paintbrush}
            label={t('Add Current Brush, Size, and Opacity')}
            onClick={() => handleAddBrushSetup(menu.x, menu.y)}
          />
          <MenuAction
            icon={Plus}
            label={t('Add Buttons...')}
            testId="quick-access-add"
            onClick={() => {
              setDrawerAnchor({ x: menu.x, y: menu.y });
              setIsEditing(true);
              closeMenu();
            }}
          />
        </CustomizeMenu>
      )}
    </div>
  );
});

QuickAccessPanel.displayName = 'QuickAccessPanel';
