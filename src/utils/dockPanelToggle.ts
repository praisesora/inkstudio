import {
  BOTTOM_DOCK_COL_ID,
  DockPanelId,
  DockSide,
  WorkspaceLayout,
} from '../types/workspace';
import {
  MovePanelTarget,
  findFloatingPanelLocation,
  findPanelLocation,
  isFloatingPanelShown,
} from './workspacePresets';

/**
 * Where a panel was when its show/hide shortcut hid it, so the next press can put it back in the
 * same spot instead of the panel's default dock slot.
 */
export type DockPanelSlot =
  | {
      kind: 'floating';
      floatingId: string;
      x: number;
      y: number;
      width: number;
      height: number;
      showInFocusMode: boolean;
    }
  | {
      kind: 'docked';
      side: DockSide;
      colId: string;
      groupId: string;
      cellId?: string;
      groupIndex: number;
    };

/**
 * True when the panel's content is actually visible right now: it is the active tab of an
 * expanded container, and Focus Mode is not hiding it.
 */
export function isDockPanelOnScreen(
  layout: WorkspaceLayout,
  panelId: DockPanelId,
  palettesHidden: boolean
): boolean {
  const floatingLoc = findFloatingPanelLocation(layout, panelId);
  if (floatingLoc) {
    const fp = (layout.floatingPanels ?? []).find((f) => f.id === floatingLoc.floatingId);
    return Boolean(
      fp && isFloatingPanelShown(fp, palettesHidden) && !fp.collapsed && fp.activePanelId === panelId
    );
  }
  if (palettesHidden) return false;
  const loc = findPanelLocation(layout, panelId);
  if (!loc) return false;
  if (loc.side === 'bottom') {
    const bottom = layout.bottomDock;
    const cell = bottom?.cells.find((c) => c.id === loc.cellId);
    return Boolean(bottom && !bottom.collapsed && cell && cell.activePanelId === panelId);
  }
  const cols = loc.side === 'left' ? layout.leftDocks : layout.rightDocks;
  const col = cols.find((c) => c.id === loc.colId);
  const grp = col?.groups.find((g) => g.id === loc.groupId);
  if (!col || !grp || col.collapsed || grp.collapsed) return false;
  if (loc.cellId) {
    const cell = grp.splitCells?.find((c) => c.id === loc.cellId);
    return Boolean(cell && !cell.collapsed && cell.activePanelId === panelId);
  }
  return grp.activePanelId === panelId;
}

export function captureDockPanelSlot(
  layout: WorkspaceLayout,
  panelId: DockPanelId
): DockPanelSlot | null {
  const floatingLoc = findFloatingPanelLocation(layout, panelId);
  if (floatingLoc) {
    const fp = (layout.floatingPanels ?? []).find((f) => f.id === floatingLoc.floatingId);
    if (!fp) return null;
    return {
      kind: 'floating',
      floatingId: fp.id,
      x: fp.x,
      y: fp.y,
      width: fp.width,
      height: fp.height,
      showInFocusMode: Boolean(fp.showInFocusMode),
    };
  }
  const loc = findPanelLocation(layout, panelId);
  if (!loc) return null;
  let groupIndex = 0;
  if (loc.side !== 'bottom') {
    const cols = loc.side === 'left' ? layout.leftDocks : layout.rightDocks;
    const col = cols.find((c) => c.id === loc.colId);
    groupIndex = Math.max(0, col?.groups.findIndex((g) => g.id === loc.groupId) ?? 0);
  }
  return {
    kind: 'docked',
    side: loc.side,
    colId: loc.colId,
    groupId: loc.groupId,
    ...(loc.cellId ? { cellId: loc.cellId } : {}),
    groupIndex,
  };
}

/**
 * Picks the dock target that best matches a remembered docked slot in the current layout.
 * Returns `null` when the remembered slot cannot be used (caller falls back to the default slot).
 */
export function resolveDockedRestoreTarget(
  layout: WorkspaceLayout,
  slot: Extract<DockPanelSlot, { kind: 'docked' }>
): MovePanelTarget | null {
  if (slot.side === 'bottom') {
    const cell = layout.bottomDock?.cells.find((c) => c.id === slot.cellId);
    return cell
      ? { side: 'bottom', targetColId: BOTTOM_DOCK_COL_ID, targetGroupId: cell.id, targetCellId: cell.id }
      : { side: 'bottom' };
  }
  const cols = slot.side === 'left' ? layout.leftDocks : layout.rightDocks;
  const col = cols.find((c) => c.id === slot.colId);
  // Its column is gone (the panel was alone in it): give it a fresh column on the same side.
  if (!col) return { side: slot.side };
  const grp = col.groups.find((g) => g.id === slot.groupId);
  if (grp) {
    const cellExists = Boolean(slot.cellId && grp.splitCells?.some((c) => c.id === slot.cellId));
    return {
      side: slot.side,
      targetColId: col.id,
      targetGroupId: grp.id,
      ...(cellExists ? { targetCellId: slot.cellId } : {}),
    };
  }
  return {
    side: slot.side,
    targetColId: col.id,
    insertGroupIndex: Math.min(slot.groupIndex, col.groups.length),
  };
}
