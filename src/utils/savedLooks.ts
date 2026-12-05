/**
 * "My Looks" — personal Appearance Studio snapshots the user saves by name and re-applies in one click.
 * Stored locally (not in app settings) so they survive Reset and never bloat the settings payload.
 */
import { AppearanceConfig, sanitizeAppearanceConfig } from '../types/appearance';
import { safeLocalStorageGetItem, safeLocalStorageSetItem } from './safeStorage';

export const SAVED_LOOKS_STORAGE_KEY = 'ink_studio_saved_looks';
export const MAX_SAVED_LOOKS = 12;
export const MAX_SAVED_LOOK_NAME_LENGTH = 40;

export interface SavedLook {
  id: string;
  name: string;
  createdAt: string;
  appearance: AppearanceConfig;
}

function makeId(): string {
  return `look-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

export function normalizeSavedLookName(raw: string): string {
  return raw.replace(/\s+/g, ' ').trim().slice(0, MAX_SAVED_LOOK_NAME_LENGTH);
}

export function loadSavedLooks(): SavedLook[] {
  const raw = safeLocalStorageGetItem(SAVED_LOOKS_STORAGE_KEY);
  if (!raw) return [];
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const looks: SavedLook[] = [];
    for (const entry of parsed) {
      if (!entry || typeof entry !== 'object') continue;
      const e = entry as Record<string, unknown>;
      const name = typeof e.name === 'string' ? normalizeSavedLookName(e.name) : '';
      if (!name || !e.appearance || typeof e.appearance !== 'object') continue;
      looks.push({
        id: typeof e.id === 'string' && e.id ? e.id : makeId(),
        name,
        createdAt: typeof e.createdAt === 'string' ? e.createdAt : '',
        appearance: sanitizeAppearanceConfig(e.appearance),
      });
      if (looks.length >= MAX_SAVED_LOOKS) break;
    }
    return looks;
  } catch {
    return [];
  }
}

export function persistSavedLooks(looks: readonly SavedLook[]): boolean {
  return safeLocalStorageSetItem(
    SAVED_LOOKS_STORAGE_KEY,
    JSON.stringify(looks.slice(0, MAX_SAVED_LOOKS)),
    'saved looks'
  );
}

/**
 * Returns the next list with `appearance` saved under `name`. A look with the same name
 * (case-insensitive) is overwritten in place; otherwise the new look is added first and the
 * oldest is dropped past `MAX_SAVED_LOOKS`.
 */
export function upsertSavedLook(
  looks: readonly SavedLook[],
  name: string,
  appearance: AppearanceConfig
): SavedLook[] {
  const cleanName = normalizeSavedLookName(name);
  if (!cleanName) return [...looks];
  const snapshot = sanitizeAppearanceConfig(appearance);
  const existingIdx = looks.findIndex((l) => l.name.toLowerCase() === cleanName.toLowerCase());
  if (existingIdx >= 0) {
    const next = [...looks];
    next[existingIdx] = { ...next[existingIdx], name: cleanName, appearance: snapshot };
    return next;
  }
  const entry: SavedLook = {
    id: makeId(),
    name: cleanName,
    createdAt: new Date().toISOString(),
    appearance: snapshot,
  };
  return [entry, ...looks].slice(0, MAX_SAVED_LOOKS);
}

export function removeSavedLook(looks: readonly SavedLook[], id: string): SavedLook[] {
  return looks.filter((l) => l.id !== id);
}
