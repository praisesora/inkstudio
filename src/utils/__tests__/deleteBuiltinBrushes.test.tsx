import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  DELETED_BUILTIN_BRUSHES_LS_KEY,
  deleteBuiltinBrush,
  getDeletedBuiltinBrushIds,
  isBuiltinBrushDeleted,
  restoreAllBuiltinBrushes,
  restoreBuiltinBrush,
  subscribeDeletedBuiltinBrushesChanged,
} from '../brushStorage';
import {
  getActivePresetId,
  getFallbackBrushPresetId,
  saveActivePresetId,
} from '../brushPresetManager';
import {
  getOrderedBrushIdsInBuiltinGroup,
  getOrderedSubToolIdsForTab,
  getValidBrushIdsInCustomGroup,
} from '../subToolGroups';
import { resolveQuickBrush } from '../quickBrushUtils';
import { buildSubToolShortcutCommands } from '../shortcutManager';
import { BUILTIN_BRUSHES } from '../presetBrushes';

class MemoryStorage implements Storage {
  private map = new Map<string, string>();
  get length(): number {
    return this.map.size;
  }
  clear(): void {
    this.map.clear();
  }
  getItem(key: string): string | null {
    return this.map.has(key) ? this.map.get(key)! : null;
  }
  key(index: number): string | null {
    return Array.from(this.map.keys())[index] ?? null;
  }
  removeItem(key: string): void {
    this.map.delete(key);
  }
  setItem(key: string, value: string): void {
    this.map.set(key, String(value));
  }
}

describe('Deleting and restoring default (built-in) brushes', () => {
  const g = globalThis as unknown as Record<string, unknown>;
  const savedLocalStorage = g.localStorage;

  beforeEach(() => {
    g.localStorage = new MemoryStorage();
  });

  afterEach(() => {
    if (savedLocalStorage === undefined) {
      delete g.localStorage;
    } else {
      g.localStorage = savedLocalStorage;
    }
  });

  it('persists deleted default brushes and hides them across subtool groups, quick brushes, and shortcuts', () => {
    let changeEvents = 0;
    const unsub = subscribeDeletedBuiltinBrushesChanged(() => {
      changeEvents += 1;
    });

    expect(isBuiltinBrushDeleted('g-pen')).toBe(false);
    expect(getOrderedBrushIdsInBuiltinGroup('pen', [], [])).toContain('g-pen');
    expect(resolveQuickBrush('g-pen', [])).not.toBeNull();
    expect(buildSubToolShortcutCommands([], []).some((c) => c.subToolPresetId === 'g-pen')).toBe(
      true
    );

    deleteBuiltinBrush('g-pen');

    expect(changeEvents).toBe(1);
    expect(isBuiltinBrushDeleted('g-pen')).toBe(true);
    expect(getDeletedBuiltinBrushIds()).toEqual(['g-pen']);
    expect(JSON.parse(localStorage.getItem(DELETED_BUILTIN_BRUSHES_LS_KEY) || '[]')).toEqual([
      'g-pen',
    ]);

    // Hidden everywhere
    expect(getOrderedBrushIdsInBuiltinGroup('pen', [], [])).not.toContain('g-pen');
    expect(getOrderedSubToolIdsForTab('all', [], [])).not.toContain('g-pen');
    expect(
      getValidBrushIdsInCustomGroup(
        { id: 'grp-1', name: 'Favs', brushIds: ['g-pen', 'real-g-pen'], createdAt: 1 },
        []
      )
    ).toEqual(['real-g-pen']);
    expect(resolveQuickBrush('g-pen', [])).toBeNull();
    expect(buildSubToolShortcutCommands([], []).some((c) => c.subToolPresetId === 'g-pen')).toBe(
      false
    );

    // Restore single brush
    restoreBuiltinBrush('g-pen');
    expect(changeEvents).toBe(2);
    expect(isBuiltinBrushDeleted('g-pen')).toBe(false);
    expect(getOrderedBrushIdsInBuiltinGroup('pen', [], [])).toContain('g-pen');
    expect(resolveQuickBrush('g-pen', [])).not.toBeNull();

    unsub();
  });

  it('falls back to a surviving default brush when the active default brush is deleted and supports restoring all', () => {
    saveActivePresetId('g-pen');
    expect(getActivePresetId()).toBe('g-pen');

    deleteBuiltinBrush('g-pen');

    const activeAfterDelete = getActivePresetId();
    expect(activeAfterDelete).not.toBe('g-pen');
    expect(isBuiltinBrushDeleted(activeAfterDelete)).toBe(false);
    expect(getFallbackBrushPresetId([], 'g-pen')).toBe(activeAfterDelete);

    // Delete every built-in brush and verify clean restoreAllBuiltinBrushes()
    for (const b of BUILTIN_BRUSHES) {
      deleteBuiltinBrush(b.id);
    }
    expect(getOrderedSubToolIdsForTab('all', [], [])).toEqual([]);

    restoreAllBuiltinBrushes();
    expect(getDeletedBuiltinBrushIds()).toEqual([]);
    expect(getOrderedSubToolIdsForTab('all', [], []).length).toBe(BUILTIN_BRUSHES.length);
  });
});
