import type { LayerItem } from '../types/editor';
import type { CollabRole } from '../types/multiplayer';
import { canEditLayer, canMutateCanvas, type PermissionResult } from './collabPermissions';
import { td, t } from '../i18n';
import { dispatchActionToast } from './nativeEngineBridge';

/**
 * Central collaboration edit guard for every mutating tool.
 *
 * In a collaboration session a `viewer` may not change pixels, and nobody but the lock holder
 * (or the host) may change a layer another participant reserved (`reservedByPeerId`). The
 * server / host relay rejects such edits, so a tool that mutated the local canvas anyway would
 * leave this peer out of sync. Every tool entry point therefore asks this guard BEFORE calling
 * its native Rust command and aborts with a toast when the edit is not allowed.
 *
 * `useCollabSync` installs the checker (it knows the session state, role, peer id and layers).
 * Without a checker (solo editing, tests) everything is allowed.
 */
export type CollabEditChecker = (layerIds: readonly string[]) => PermissionResult;

/** Live session facts the standard checker reads on every call. */
export interface CollabEditSessionState {
  isSessionActive: boolean;
  peerId: string | number;
  role: CollabRole;
  layers: ReadonlyArray<LayerItem>;
}

/**
 * The checker `useCollabSync` installs: outside a session everything is allowed; a viewer may
 * change nothing; otherwise every target layer must pass `canEditLayer` (owner lock /
 * `reservedByPeerId`). An empty id list checks the role only.
 */
export function createCollabSessionEditChecker(
  getState: () => CollabEditSessionState
): CollabEditChecker {
  return (layerIds) => {
    const { isSessionActive, peerId, role, layers } = getState();
    if (!isSessionActive) return { allowed: true };
    if (!canMutateCanvas(role)) {
      return { allowed: false, reason: 'Viewers have read-only access' };
    }
    for (const id of layerIds) {
      const target = layers.find((l) => l.id === id);
      const perm = canEditLayer(target, peerId, role);
      if (!perm.allowed) {
        return { ...perm, blockedLayerId: id, blockedLayerName: target?.name };
      }
    }
    return { allowed: true };
  };
}

let activeChecker: CollabEditChecker | null = null;
let activeNotifier: ((message: string) => void) | null = null;

export function registerCollabEditGuard(
  checker: CollabEditChecker,
  notify?: (message: string) => void
): () => void {
  activeChecker = checker;
  activeNotifier = notify ?? null;
  return () => {
    if (activeChecker === checker) {
      activeChecker = null;
      activeNotifier = null;
    }
  };
}

function normalizeIds(
  layerIds: string | ReadonlyArray<string | null | undefined> | null | undefined
): string[] {
  if (layerIds === null || layerIds === undefined) return [];
  const list = typeof layerIds === 'string' ? [layerIds] : layerIds;
  const out: string[] = [];
  for (const id of list) {
    if (typeof id === 'string' && id.length > 0 && !out.includes(id)) out.push(id);
  }
  return out;
}

/**
 * Whether the local user may mutate `layerIds` (an empty list checks the role only, e.g. for
 * document-wide operations).
 */
export function checkCollabEdit(
  layerIds?: string | ReadonlyArray<string | null | undefined> | null
): PermissionResult {
  if (!activeChecker) return { allowed: true };
  try {
    return activeChecker(normalizeIds(layerIds));
  } catch {
    return { allowed: true };
  }
}

/**
 * {@link checkCollabEdit} plus a toast with the reason when the edit is refused.
 * Returns `true` when the caller may proceed.
 */
export function guardCollabEdit(
  layerIds?: string | ReadonlyArray<string | null | undefined> | null,
  options?: { silent?: boolean }
): boolean {
  const perm = checkCollabEdit(layerIds);
  if (perm.allowed) return true;
  if (!options?.silent) {
    const message = perm.reason ? td(perm.reason) : t('Cannot modify this layer');
    if (activeNotifier) {
      activeNotifier(message);
    } else {
      dispatchActionToast(message, 'tool');
    }
  }
  return false;
}
