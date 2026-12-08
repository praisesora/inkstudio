import React, { useCallback, useEffect, useState } from 'react';
import { DOCK_PANEL_META, DockPanelId } from '../types/workspace';
import {
  formatShortcutLabel,
  getDockPanelCommandId,
  resolveCommandShortcut,
  shortcutManager,
} from '../utils/shortcutManager';
import { uiStoreActions, useUiStore } from '../stores';
import { useI18n } from '../i18n';
import { SubToolShortcutModal } from './SubToolShortcutModal';

const OPEN_EVENT = 'inkstudio:open-dock-panel-shortcut';

/** Opens the "Assign Shortcut" recorder for a dock panel's Show/Hide command. */
export function openDockPanelShortcutRecorder(panelId: DockPanelId): void {
  if (typeof window === 'undefined') return;
  window.dispatchEvent(new CustomEvent<DockPanelId>(OPEN_EVENT, { detail: panelId }));
}

/** Current Show/Hide shortcut label for a panel ('' when none is assigned). */
export function useDockPanelShortcutLabel(panelId: DockPanelId | undefined): string {
  const shortcuts = useUiStore((s) => s.appSettings.shortcuts);
  if (!panelId) return '';
  const cmd = shortcutManager.getCommand(getDockPanelCommandId(panelId));
  if (!cmd) return '';
  const bound = resolveCommandShortcut(cmd, shortcuts);
  return bound ? formatShortcutLabel(bound) : '';
}

/** Mounted once by the dock workspace; shows the recorder when a panel menu asks for it. */
export const DockPanelShortcutRecorderHost: React.FC = () => {
  const { t } = useI18n();
  const [panelId, setPanelId] = useState<DockPanelId | null>(null);
  const shortcuts = useUiStore((s) => s.appSettings.shortcuts);

  useEffect(() => {
    const onOpen = (e: Event) => {
      const pid = (e as CustomEvent<DockPanelId>).detail;
      if (pid && DOCK_PANEL_META[pid]) setPanelId(pid);
    };
    window.addEventListener(OPEN_EVENT, onOpen);
    return () => window.removeEventListener(OPEN_EVENT, onOpen);
  }, []);

  const updateShortcut = useCallback(
    (commandId: string, shortcut: string | null, clearConflictIds?: string[]) => {
      const latest = useUiStore.getState().appSettings;
      const nextShortcuts = { ...latest.shortcuts };
      for (const cid of clearConflictIds ?? []) {
        const conflictCmd = shortcutManager.getCommand(cid);
        if (conflictCmd && !conflictCmd.defaultShortcut) {
          delete nextShortcuts[cid];
        } else {
          nextShortcuts[cid] = '';
        }
      }
      if (shortcut === null) delete nextShortcuts[commandId];
      else nextShortcuts[commandId] = shortcut;
      uiStoreActions.updateAppSettings({ ...latest, shortcuts: nextShortcuts });
      uiStoreActions.showToast(
        shortcut
          ? t('Shortcut assigned: {shortcut}', { shortcut: formatShortcutLabel(shortcut) })
          : t('Shortcut cleared')
      );
    },
    [t]
  );

  if (!panelId) return null;
  const commandId = getDockPanelCommandId(panelId);
  const cmd = shortcutManager.getCommand(commandId);
  return (
    <SubToolShortcutModal
      commandId={commandId}
      targetLabel={DOCK_PANEL_META[panelId].title}
      targetKind="panel"
      currentShortcut={cmd ? resolveCommandShortcut(cmd, shortcuts) : ''}
      shortcuts={shortcuts}
      allCommands={shortcutManager.getCommands()}
      onAssign={(cid, shortcut, conflictIds) => updateShortcut(cid, shortcut, conflictIds)}
      onClear={(cid) => updateShortcut(cid, null)}
      onClose={() => setPanelId(null)}
    />
  );
};
