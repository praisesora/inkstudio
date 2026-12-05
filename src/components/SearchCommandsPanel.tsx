import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Keyboard, Search, X } from 'lucide-react';
import { CspBrush, MenuSection } from '../types/editor';
import {
  DEFAULT_COMMANDS,
  matchesKeyboardEvent,
  parseShortcut,
  resolveCommandShortcut,
  shortcutManager,
} from '../utils/shortcutManager';
import {
  RankedSearchCommand,
  buildSearchCommandCatalog,
  formatCompactShortcut,
  loadRecentSearchCommandIds,
  rankSearchCommands,
  recordRecentSearchCommandId,
} from '../utils/searchCommands';
import {
  CUSTOM_BRUSHES_CHANGED_EVENT,
  getCachedCustomBrushes,
  loadCustomBrushes,
} from '../utils/brushStorage';
import { listVisiblePanelIds } from '../utils/workspacePresets';
import { notifyOccludersDirty } from './focus/focusHudUtils';
import {
  selectHasOpenDocument,
  uiStoreActions,
  useDocumentStore,
  useSubToolGroupStore,
  useUiStore,
  useWorkspaceStore,
} from '../stores';
import { isImeComposing, useI18n } from '../i18n';

const MAX_RENDERED_RESULTS = 80;
const SEARCH_COMMANDS_DEF = DEFAULT_COMMANDS.find((c) => c.id === 'app.searchCommands');

export interface SearchCommandsPanelProps {
  menuSections: MenuSection[];
  onOpenCollabModal?: () => void;
  showToast?: (msg: string) => void;
}

function renderHighlightedLabel(
  label: string,
  ranges: ReadonlyArray<[number, number]>
): React.ReactNode {
  if (!ranges || ranges.length === 0) return label;
  const parts: React.ReactNode[] = [];
  let cursor = 0;
  for (let i = 0; i < ranges.length; i += 1) {
    const [rawStart, rawEnd] = ranges[i];
    const start = Math.max(cursor, Math.min(label.length, rawStart));
    const end = Math.max(start, Math.min(label.length, rawEnd));
    if (start > cursor) {
      parts.push(label.slice(cursor, start));
    }
    if (end > start) {
      parts.push(
        <mark
          key={`${start}-${end}`}
          className="bg-transparent text-ui-accent font-semibold"
        >
          {label.slice(start, end)}
        </mark>
      );
    }
    cursor = end;
  }
  if (cursor < label.length) {
    parts.push(label.slice(cursor));
  }
  return parts;
}

export const SearchCommandsPanel: React.FC<SearchCommandsPanelProps> = React.memo(
  ({ menuSections, onOpenCollabModal, showToast }) => {
    const { t, lang } = useI18n();
    const isOpen = useUiStore((s) => s.isSearchCommandsOpen);
    const shortcuts = useUiStore((s) => s.appSettings.shortcuts);
    const isAppearanceStudioOpen = useUiStore((s) => s.isAppearanceStudioOpen);
    const hasOpenDocument = useDocumentStore(selectHasOpenDocument);
    const workspaceLayout = useWorkspaceStore((s) => s.layout);
    const quickBrushPanelVisible = useWorkspaceStore((s) => s.quickBrushPanel.visible);
    const customSubToolGroups = useSubToolGroupStore((s) => s.groups);

    const [query, setQuery] = useState('');
    const [selectedIndex, setSelectedIndex] = useState(0);
    const [recentIds, setRecentIds] = useState<string[]>([]);
    const [customBrushes, setCustomBrushes] = useState<CspBrush[]>(() => getCachedCustomBrushes());

    const inputRef = useRef<HTMLInputElement>(null);
    const panelRef = useRef<HTMLDivElement>(null);
    const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
    const lastPointerPosRef = useRef<{ x: number; y: number } | null>(null);

    const visiblePanelIds = useMemo(
      () => listVisiblePanelIds(workspaceLayout),
      [workspaceLayout]
    );

    const activeRawHotkey = useMemo(() => {
      if (!SEARCH_COMMANDS_DEF) return 'Ctrl+F';
      return resolveCommandShortcut(SEARCH_COMMANDS_DEF, shortcuts);
    }, [shortcuts]);

    const compactHotkeyLabel = useMemo(
      () => formatCompactShortcut(activeRawHotkey),
      [activeRawHotkey]
    );

    const closePanel = useCallback(() => {
      uiStoreActions.setSearchCommandsOpen(false);
    }, []);

    // Refresh recent list, custom brushes, focus search input & notify DX12 occluders on open
    useEffect(() => {
      if (!isOpen) return;

      setQuery('');
      setSelectedIndex(0);
      setRecentIds(loadRecentSearchCommandIds());
      lastPointerPosRef.current = null;

      let active = true;
      setCustomBrushes([...getCachedCustomBrushes()]);
      void loadCustomBrushes().then((loaded) => {
        if (active) setCustomBrushes(loaded);
      });
      const handleBrushesChanged = () => {
        if (active) setCustomBrushes([...getCachedCustomBrushes()]);
      };
      window.addEventListener(CUSTOM_BRUSHES_CHANGED_EVENT, handleBrushesChanged);

      notifyOccludersDirty();
      const rafId = window.requestAnimationFrame(() => {
        inputRef.current?.focus();
      });

      return () => {
        active = false;
        window.cancelAnimationFrame(rafId);
        window.removeEventListener(CUSTOM_BRUSHES_CHANGED_EVENT, handleBrushesChanged);
        notifyOccludersDirty();
      };
    }, [isOpen]);

    const catalog = useMemo(() => {
      if (!isOpen) return [];
      return buildSearchCommandCatalog({
        menuSections,
        shortcuts,
        hasOpenDocument,
        visiblePanelIds,
        quickBrushPanelVisible,
        isAppearanceStudioOpen,
        customBrushes,
        customSubToolGroups,
        onExecuteShortcutCommand: (cmdId) => shortcutManager.executeCommand(cmdId),
        onOpenCollabModal,
        onShowToast: showToast,
      });
    }, [
      isOpen,
      menuSections,
      shortcuts,
      hasOpenDocument,
      visiblePanelIds,
      quickBrushPanelVisible,
      isAppearanceStudioOpen,
      customBrushes,
      customSubToolGroups,
      onOpenCollabModal,
      showToast,
      lang,
    ]);

    const rankedResults = useMemo<RankedSearchCommand[]>(() => {
      if (!isOpen) return [];
      return rankSearchCommands(catalog, query, recentIds);
    }, [isOpen, catalog, query, recentIds]);

    const visibleResults = useMemo(
      () => rankedResults.slice(0, MAX_RENDERED_RESULTS),
      [rankedResults]
    );

    // Keep selectedIndex valid whenever the result list updates
    useEffect(() => {
      if (!isOpen) return;
      if (visibleResults.length === 0) {
        setSelectedIndex(-1);
      } else {
        setSelectedIndex(0);
      }
    }, [isOpen, query, visibleResults.length]);

    // Scroll active row into view when navigating via keyboard
    useEffect(() => {
      if (!isOpen || selectedIndex < 0) return;
      const el = itemRefs.current[selectedIndex];
      if (el && typeof el.scrollIntoView === 'function') {
        el.scrollIntoView({ block: 'nearest' });
      }
    }, [isOpen, selectedIndex]);

    const executeItem = useCallback(
      (item: RankedSearchCommand | undefined) => {
        if (!item || item.entry.disabled) return;
        const nextRecent = recordRecentSearchCommandId(item.entry.id);
        setRecentIds(nextRecent);
        closePanel();
        item.entry.execute();
      },
      [closePanel]
    );

    const handleOpenHotkeySettings = useCallback(() => {
      closePanel();
      uiStoreActions.setSettingsModalOpen(true, 'shortcuts', t('Search Commands'));
    }, [closePanel, t]);

    // Global capture listener while open: Escape closes, bound modifier/F-key hotkey toggles closed
    useEffect(() => {
      if (!isOpen) return;

      const parsedHotkey = parseShortcut(activeRawHotkey);
      const canToggleWhileTyping = Boolean(
        parsedHotkey &&
          (parsedHotkey.ctrl ||
            parsedHotkey.alt ||
            parsedHotkey.meta ||
            /^F([1-9]|1[0-2])$/.test(parsedHotkey.code))
      );

      const handleWindowKeyDown = (e: KeyboardEvent) => {
        if (isImeComposing(e)) return;

        if (e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
          closePanel();
          return;
        }

        if (
          canToggleWhileTyping &&
          activeRawHotkey &&
          !e.repeat &&
          matchesKeyboardEvent(e, activeRawHotkey)
        ) {
          e.preventDefault();
          e.stopPropagation();
          closePanel();
        }
      };

      window.addEventListener('keydown', handleWindowKeyDown, true);
      return () => {
        window.removeEventListener('keydown', handleWindowKeyDown, true);
      };
    }, [isOpen, activeRawHotkey, closePanel]);

    const moveSelection = useCallback(
      (delta: number) => {
        const len = visibleResults.length;
        if (len === 0) return;
        setSelectedIndex((prev) => {
          if (prev < 0) return delta > 0 ? 0 : len - 1;
          return (prev + delta + len) % len;
        });
      },
      [visibleResults.length]
    );

    const handleInputKeyDown = useCallback(
      (e: React.KeyboardEvent<HTMLInputElement>) => {
        if (isImeComposing(e)) return;

        if (e.key === 'ArrowDown') {
          e.preventDefault();
          moveSelection(1);
          return;
        }
        if (e.key === 'ArrowUp') {
          e.preventDefault();
          moveSelection(-1);
          return;
        }
        if (e.key === 'PageDown') {
          e.preventDefault();
          if (visibleResults.length > 0) {
            setSelectedIndex((prev) =>
              Math.min(visibleResults.length - 1, Math.max(0, prev) + 8)
            );
          }
          return;
        }
        if (e.key === 'PageUp') {
          e.preventDefault();
          if (visibleResults.length > 0) {
            setSelectedIndex((prev) => Math.max(0, prev - 8));
          }
          return;
        }
        if (e.key === 'Enter') {
          e.preventDefault();
          if (selectedIndex >= 0 && selectedIndex < visibleResults.length) {
            executeItem(visibleResults[selectedIndex]);
          }
          return;
        }
        if (e.key === 'Escape') {
          e.preventDefault();
          closePanel();
        }
      },
      [moveSelection, visibleResults, selectedIndex, executeItem, closePanel]
    );

    if (!isOpen || typeof document === 'undefined') return null;

    const activeOptionId =
      selectedIndex >= 0 && selectedIndex < visibleResults.length
        ? `search-cmd-opt-${selectedIndex}`
        : undefined;

    return createPortal(
      <div
        data-testid="search-commands-backdrop"
        onPointerDown={(e) => {
          if (e.target === e.currentTarget) {
            e.preventDefault();
            closePanel();
          }
        }}
        className="search-commands-backdrop-enter fixed inset-0 z-[9995] flex items-start justify-center pt-[46px] px-3 bg-black/25 select-none"
      >
        <div
          ref={panelRef}
          role="dialog"
          aria-modal="true"
          aria-label={t('Search Commands')}
          data-testid="search-commands-panel"
          data-native-occluder="true"
          className="search-commands-enter w-full max-w-[600px] bg-ui-elevated border border-ui-strong/75 rounded-ui-lg shadow-ui-popover overflow-hidden flex flex-col text-ui-primary"
        >
          {/* Top Search Field */}
          <div className="h-12 px-4 flex items-center gap-3 border-b border-ui-default/80 shrink-0">
            <Search
              className="w-4 h-4 text-ui-muted shrink-0 pointer-events-none"
              aria-hidden="true"
            />
            <input
              ref={inputRef}
              type="text"
              role="combobox"
              aria-expanded="true"
              aria-controls="search-commands-listbox"
              aria-activedescendant={activeOptionId}
              aria-autocomplete="list"
              aria-label={t('Search commands, tools and panels...')}
              data-testid="search-commands-input"
              autoComplete="off"
              spellCheck={false}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={handleInputKeyDown}
              placeholder={t('Search commands, tools and panels...')}
              className="flex-1 min-w-0 !bg-transparent !border-0 !rounded-none !p-0 text-[14px] leading-snug text-ui-primary placeholder:text-ui-muted focus:!shadow-none focus:outline-none"
            />
            {query.length > 0 && (
              <button
                type="button"
                data-testid="search-commands-clear-btn"
                onClick={() => {
                  setQuery('');
                  inputRef.current?.focus();
                }}
                aria-label={t('Clear search')}
                title={t('Clear search')}
                className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer shrink-0"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            )}
          </div>

          {/* Scrollable Command / Tool / Panel List */}
          <div
            id="search-commands-listbox"
            role="listbox"
            aria-label={t('Search Commands')}
            data-testid="search-commands-list"
            className="max-h-[min(446px,calc(100vh-164px))] overflow-y-auto px-2 py-2 space-y-0.5"
          >
            {visibleResults.length === 0 ? (
              <div
                data-testid="search-commands-empty"
                className="py-10 px-4 text-center flex flex-col items-center gap-1.5"
              >
                <span className="text-[13px] font-medium text-ui-secondary">
                  {t('No matching commands found')}
                </span>
                <span className="text-[11px] text-ui-muted">
                  {t('Try searching for a tool, panel, filter, brush, or shortcut key')}
                </span>
              </div>
            ) : (
              visibleResults.map((item, idx) => {
                const { entry, labelMatchRanges } = item;
                const isSelected = idx === selectedIndex;
                const isDisabled = Boolean(entry.disabled);

                return (
                  <button
                    key={entry.id}
                    ref={(el) => {
                      itemRefs.current[idx] = el;
                    }}
                    id={`search-cmd-opt-${idx}`}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    aria-disabled={isDisabled || undefined}
                    data-testid={`search-cmd-item-${entry.id}`}
                    data-selected={isSelected ? 'true' : 'false'}
                    onMouseMove={(e) => {
                      const prev = lastPointerPosRef.current;
                      if (prev && prev.x === e.clientX && prev.y === e.clientY) return;
                      lastPointerPosRef.current = { x: e.clientX, y: e.clientY };
                      if (selectedIndex !== idx) {
                        setSelectedIndex(idx);
                      }
                    }}
                    onMouseDown={(e) => {
                      // Prevent input blur flicker before click executes
                      e.preventDefault();
                    }}
                    onClick={() => executeItem(item)}
                    className={`w-full flex items-center justify-between gap-4 px-3 py-[7px] rounded-ui-md text-left transition-colors duration-75 ${
                      isDisabled
                        ? isSelected
                          ? 'bg-ui-control-hover/45 text-ui-disabled opacity-60 cursor-not-allowed'
                          : 'text-ui-disabled opacity-50 cursor-not-allowed'
                        : isSelected
                          ? entry.danger
                            ? 'bg-ui-danger/15 text-ui-danger ring-1 ring-inset ring-ui-danger/30 cursor-pointer'
                            : 'bg-ui-control-active text-ui-primary ring-1 ring-inset ring-ui-default/80 cursor-pointer'
                          : entry.danger
                            ? 'text-ui-danger/90 hover:bg-ui-danger/10 cursor-pointer'
                            : 'text-ui-primary/95 hover:bg-ui-control-hover/55 cursor-pointer'
                    }`}
                  >
                    {/* Left: Flush-aligned Title + Optional Active Dot / Subtle Sub-path */}
                    <span className="flex items-center gap-2 min-w-0 flex-1">
                      <span className="text-[13px] font-medium leading-snug truncate">
                        {renderHighlightedLabel(entry.label, labelMatchRanges)}
                      </span>
                      {entry.checked && (
                        <span
                          className="w-1.5 h-1.5 rounded-full bg-ui-accent shrink-0"
                          aria-label={t('Active')}
                          title={t('Active')}
                        />
                      )}
                      {entry.subtitle && (
                        <span className="text-[11px] text-ui-muted truncate hidden sm:inline">
                          {entry.subtitle}
                        </span>
                      )}
                    </span>

                    {/* Right: Aligned Category & Far-Right Compact Shortcut */}
                    <span className="flex items-center justify-end gap-3 shrink-0">
                      <span
                        className={`text-[12px] whitespace-nowrap ${
                          isDisabled
                            ? 'text-ui-disabled'
                            : isSelected
                              ? 'text-ui-secondary'
                              : 'text-ui-muted'
                        }`}
                      >
                        {entry.category}
                      </span>
                      <span
                        className={`min-w-[68px] text-right font-ui-mono tabular-nums text-[11.5px] whitespace-nowrap ${
                          isDisabled
                            ? 'text-ui-disabled'
                            : isSelected
                              ? 'text-ui-secondary'
                              : 'text-ui-muted'
                        }`}
                      >
                        {entry.shortcut || ''}
                      </span>
                    </span>
                  </button>
                );
              })
            )}
          </div>

          {/* Footer Hints + Quick Hotkey Reassignment Link */}
          <div className="px-4 py-2 border-t border-ui-subtle bg-ui-panel/60 flex items-center justify-between gap-3 text-[11px] text-ui-muted shrink-0">
            <div className="flex items-center gap-3.5 min-w-0 truncate">
              <span className="inline-flex items-center gap-1">
                <span className="text-ui-secondary font-ui-mono text-[10.5px]">↑↓</span>
                <span>{t('navigate')}</span>
              </span>
              <span className="inline-flex items-center gap-1">
                <span className="text-ui-secondary font-ui-mono text-[10.5px]">Enter</span>
                <span>{t('run')}</span>
              </span>
              <span className="inline-flex items-center gap-1">
                <span className="text-ui-secondary font-ui-mono text-[10.5px]">esc</span>
                <span>{t('close')}</span>
              </span>
            </div>

            <div className="flex items-center gap-2 shrink-0">
              {query.trim().length > 0 && rankedResults.length > 0 && (
                <span className="text-[10.5px] font-ui-mono tabular-nums text-ui-muted">
                  {rankedResults.length}
                </span>
              )}
              <button
                type="button"
                data-testid="search-commands-hotkey-btn"
                onClick={handleOpenHotkeySettings}
                title={t('Change Search Commands hotkey in Settings')}
                className="inline-flex items-center gap-1.5 px-1.5 py-0.5 rounded-ui-xs text-[10.5px] text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
              >
                <Keyboard className="w-3 h-3 shrink-0" />
                <span className="font-ui-mono tabular-nums">
                  {compactHotkeyLabel || t('Set hotkey')}
                </span>
              </button>
            </div>
          </div>
        </div>
      </div>,
      document.body
    );
  }
);

SearchCommandsPanel.displayName = 'SearchCommandsPanel';
