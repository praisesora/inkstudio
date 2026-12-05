import React, { useEffect, useState } from 'react';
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
  BoxSelect,
  Lasso,
  Wand2,
  Type,
  Frame,
  Scaling,
  SlidersHorizontal,
  Palette,
  PenTool,
  Shapes,
  Sparkles,
} from 'lucide-react';
import { ToolType, isPaintTool } from '../types/editor';
import { ThemePreset } from '../types/settings';
import { COMMAND_CATALOG, CommandActionId, QuickAccessItem } from '../types/workspace';
import { ALL_BUILTIN_BRUSHES } from '../utils/presetBrushes';
import {
  isBuiltinBrushDeleted,
  subscribeDeletedBuiltinBrushesChanged,
} from '../utils/brushStorage';
import { migrateLegacyPresetId } from '../utils/brushPresetManager';
import { activateSubToolPreset } from '../utils/subToolNavigation';
import {
  toolStoreActions,
  useToolStore,
  useWorkspaceStore,
  workspaceStoreActions,
} from '../stores';
import {
  WorkspaceCommandHandlers,
  executeWorkspaceCommand,
  isCommandActive,
  isCommandDisabled,
  renderCommandIcon,
} from './CommandBar';
import { LiquifyIcon } from './LiquifyIcon';
import { useI18n } from '../i18n';
import { SHOW_DECORATION_TOOL } from '../utils/decorationBrushes';

const QUICK_TOOL_CATALOG: Array<{ id: ToolType; label: string }> = [
  { id: 'brush', label: 'Brush' },
  ...(SHOW_DECORATION_TOOL ? [{ id: 'decoration' as ToolType, label: 'Decoration' }] : []),
  { id: 'eraser', label: 'Eraser' },
  { id: 'pipette', label: 'Eyedropper' },
  { id: 'liquify', label: 'Liquify' },
  { id: 'fill', label: 'Fill Bucket' },
  { id: 'shape', label: 'Shapes' },
  { id: 'select-rect', label: 'Marquee' },
  { id: 'select-lasso', label: 'Lasso' },
  { id: 'select-wand', label: 'Magic Wand' },
  { id: 'select-pen', label: 'Selection Pen' },
  { id: 'transform', label: 'Transform' },
  { id: 'text', label: 'Text' },
  { id: 'frame', label: 'Frame Border' },
];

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
    case 'shape':
      return <Shapes className={cls} />;
    case 'select-rect':
      return <BoxSelect className={cls} />;
    case 'select-lasso':
      return <Lasso className={cls} />;
    case 'select-wand':
      return <Wand2 className={cls} />;
    case 'select-pen':
    case 'select-eraser':
      return <PenTool className={cls} />;
    case 'transform':
      return <Scaling className={cls} />;
    case 'text':
      return <Type className={cls} />;
    case 'frame':
      return <Frame className={cls} />;
    default:
      return <Paintbrush className={cls} />;
  }
}

export interface QuickAccessPanelProps {
  handlers: WorkspaceCommandHandlers;
  themePreset?: ThemePreset;
}

export const QuickAccessPanel: React.FC<QuickAccessPanelProps> = React.memo(({
  handlers,
  themePreset = 'modern',
}) => {
  const { t, td } = useI18n();
  const items = useWorkspaceStore((s) => s.quickAccessItems);
  const viewMode = useWorkspaceStore((s) => s.quickAccessViewMode);
  const palettesHidden = useWorkspaceStore((s) => s.palettesHidden);
  const quickBrushPanelVisible = useWorkspaceStore((s) => s.quickBrushPanel.visible);

  const activeTool = useToolStore((s) => s.tool);
  const primaryColor = useToolStore((s) => s.primaryColor);
  const activePresetId = useToolStore((s) => s.activePresetId);
  const activeBrushName = useToolStore((s) => s.brushSettings.brushName);

  const [isEditing, setIsEditing] = useState(false);
  const [addTab, setAddTab] = useState<'command' | 'tool' | 'brush'>('command');
  const [, setDeletedBuiltinRev] = useState(0);

  useEffect(
    () =>
      subscribeDeletedBuiltinBrushesChanged(() => {
        setDeletedBuiltinRev((v) => v + 1);
      }),
    []
  );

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
      activateSubToolPreset(item.brushPresetId);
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

  return (
    <div
      data-testid="quick-access-panel"
      data-theme-preset={themePreset}
      className="flex flex-col h-full min-h-0 select-none text-xs bg-ui-panel text-ui-primary"
    >
      {/* Toolbar: Grid/List + Edit Mode */}
      <div className="h-7 px-1.5 flex items-center justify-between shrink-0 bg-ui-header border-b border-ui-subtle">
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
            onClick={() => setIsEditing((v) => !v)}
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
      </div>

      {/* Main Items Area */}
      <div className="flex-1 min-h-0 overflow-y-auto p-1.5">
        {items.length === 0 ? (
          <div className="p-3 text-center text-[11px] text-ui-muted">
            {t('No shortcuts. Click Edit to add tools, commands, brushes, or colors.')}
          </div>
        ) : viewMode === 'grid' && !isEditing ? (
          <div className="grid grid-cols-[repeat(auto-fill,minmax(46px,1fr))] gap-1">
            {items.map((item) => {
              const disabled =
                item.kind === 'command' && item.commandId
                  ? isCommandDisabled(item.commandId, handlers)
                  : false;
              const active =
                (item.kind === 'command' &&
                  item.commandId &&
                  isCommandActive(item.commandId, handlers, palettesHidden, quickBrushPanelVisible)) ||
                (item.kind === 'tool' && item.toolId === activeTool) ||
                (item.kind === 'brush' &&
                  item.brushPresetId &&
                  migrateLegacyPresetId(item.brushPresetId) === activePresetId &&
                  isPaintTool(activeTool)) ||
                (item.kind === 'color' && item.color?.toLowerCase() === primaryColor.toLowerCase());
              const displayLabel = td(item.label);

              return (
                <button
                  key={item.id}
                  type="button"
                  disabled={disabled}
                  onClick={() => handleActivateItem(item)}
                  title={displayLabel}
                  className={`h-11 px-1 rounded-ui-sm flex flex-col items-center justify-center gap-1 transition-colors ${
                    disabled
                      ? 'opacity-35 cursor-not-allowed bg-ui-input text-ui-disabled border border-ui-subtle'
                      : active
                      ? 'bg-ui-accent-subtle text-ui-accent border border-ui-accent-border cursor-pointer'
                      : 'bg-ui-control hover:bg-ui-control-hover text-ui-secondary hover:text-ui-primary border border-ui-subtle cursor-pointer'
                  }`}
                >
                  {item.kind === 'command' && item.commandId && renderCommandIcon(item.commandId, palettesHidden)}
                  {item.kind === 'tool' && item.toolId && renderToolIcon(item.toolId)}
                  {item.kind === 'color' && (
                    <span
                      className="w-4 h-4 rounded-ui-xs border border-ui-default"
                      style={{ backgroundColor: item.color }}
                    />
                  )}
                  {item.kind === 'brush' && <Paintbrush className="w-3.5 h-3.5 shrink-0" />}
                  <span className="text-[9px] leading-tight truncate max-w-full">
                    {displayLabel}
                  </span>
                </button>
              );
            })}
          </div>
        ) : (
          <div className="space-y-0.5">
            {items.map((item, idx) => {
              const disabled =
                !isEditing && item.kind === 'command' && item.commandId
                  ? isCommandDisabled(item.commandId, handlers)
                  : false;
              const active =
                !isEditing &&
                ((item.kind === 'command' &&
                  item.commandId &&
                  isCommandActive(item.commandId, handlers, palettesHidden, quickBrushPanelVisible)) ||
                  (item.kind === 'tool' && item.toolId === activeTool) ||
                  (item.kind === 'brush' &&
                  item.brushPresetId &&
                  migrateLegacyPresetId(item.brushPresetId) === activePresetId &&
                  isPaintTool(activeTool)) ||
                  (item.kind === 'color' && item.color?.toLowerCase() === primaryColor.toLowerCase()));
              const displayLabel = td(item.label);

              return (
                <div
                  key={item.id}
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
                      disabled ? 'opacity-35 cursor-not-allowed' : 'cursor-pointer'
                    }`}
                  >
                    {item.kind === 'command' && item.commandId && renderCommandIcon(item.commandId, palettesHidden)}
                    {item.kind === 'tool' && item.toolId && renderToolIcon(item.toolId)}
                    {item.kind === 'color' && (
                      <span
                        className="w-3.5 h-3.5 rounded-ui-xs border border-ui-default shrink-0"
                        style={{ backgroundColor: item.color }}
                      />
                    )}
                    {item.kind === 'brush' && <Paintbrush className="w-3.5 h-3.5 shrink-0" />}
                    <span className="truncate">{displayLabel}</span>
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

      {/* Add-Item Drawer when Editing */}
      {isEditing && (
        <div className="shrink-0 border-t border-ui-default bg-ui-header p-1.5 space-y-1.5">
          <div className="flex items-center justify-between gap-1">
            <div className="flex items-center gap-0.5">
              {(['command', 'tool', 'brush'] as const).map((tab) => (
                <button
                  key={tab}
                  type="button"
                  onClick={() => setAddTab(tab)}
                  className={`px-1.5 py-0.5 rounded-ui-xs text-[10px] capitalize cursor-pointer transition-colors ${
                    addTab === tab
                      ? 'bg-ui-control-active text-ui-primary font-medium'
                      : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
                  }`}
                >
                  {t(`${tab}s`)}
                </button>
              ))}
            </div>
            <button
              type="button"
              onClick={() => workspaceStoreActions.resetQuickAccessItems()}
              title={t('Reset Quick Access to defaults')}
              className="p-1 rounded-ui-xs text-ui-icon-muted hover:text-ui-warning hover:bg-ui-control-hover cursor-pointer transition-colors"
            >
              <RotateCcw className="w-3 h-3" />
            </button>
          </div>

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

          <div className="max-h-28 overflow-y-auto space-y-0.5">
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

            {addTab === 'brush' &&
              ALL_BUILTIN_BRUSHES.filter((b) => !isBuiltinBrushDeleted(b.id)).map((b) => (
                <button
                  key={b.id}
                  type="button"
                  onClick={() =>
                    workspaceStoreActions.addQuickAccessItem({
                      id: `qa-brush-${b.id}-${Date.now().toString(36)}`,
                      kind: 'brush',
                      label: b.name,
                      brushPresetId: b.id,
                    })
                  }
                  className="w-full flex items-center justify-between px-1.5 py-1 rounded-ui-xs bg-ui-input hover:bg-ui-control-hover text-[10px] text-ui-secondary hover:text-ui-primary cursor-pointer transition-colors"
                >
                  <span className="flex items-center gap-1.5 truncate">
                    <Paintbrush className="w-3 h-3 shrink-0" />
                    <span className="truncate">{td(b.name)}</span>
                  </span>
                  <Plus className="w-3 h-3 text-ui-icon-muted shrink-0" />
                </button>
              ))}
          </div>
        </div>
      )}
    </div>
  );
});

QuickAccessPanel.displayName = 'QuickAccessPanel';
