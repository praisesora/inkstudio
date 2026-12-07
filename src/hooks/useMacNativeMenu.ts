import { useEffect, useRef } from 'react';
import type { MenuItem, MenuSection } from '../types/editor';
import { isTauriEnvironment } from '../utils/tauriEnv';
import { detectShortcutPlatform } from '../utils/shortcutManager';
import { openExternalUrl } from '../utils/externalLinks';

/** True in the macOS desktop app, where the app's menus live in the system menu bar. */
export const IS_MAC_DESKTOP = isTauriEnvironment() && detectShortcutPlatform() === 'mac';

type NativeItem = Record<string, unknown>;

/** Mirrors the in-app menu sections into the macOS menu bar (macOS desktop only). */
export function useMacNativeMenu(sections: MenuSection[] | undefined): void {
  const sectionsRef = useRef(sections);
  sectionsRef.current = sections;

  // Rebuild only when something visible changes; clicks read the latest callbacks from the ref.
  const signature = JSON.stringify(
    sections?.map((s) => [s.label, s.items.map(function sig(i: MenuItem): unknown {
      return [i.id, i.label, i.disabled, i.checked, i.divider, i.submenu?.map(sig)];
    })])
  );

  useEffect(() => {
    if (!IS_MAC_DESKTOP || !sections) return;
    let cancelled = false;

    const findItem = (id: string, items: MenuItem[] | undefined): MenuItem | undefined => {
      for (const it of items ?? []) {
        if (it.id === id) return it;
        const hit = findItem(id, it.submenu);
        if (hit) return hit;
      }
      return undefined;
    };
    const run = (id: string) => {
      for (const s of sectionsRef.current ?? []) {
        const it = findItem(id, s.items);
        if (it) {
          if (it.onClick) it.onClick();
          else if (it.href) void openExternalUrl(it.href);
          return;
        }
      }
    };
    const toNative = (it: MenuItem): NativeItem => {
      if (it.divider) return { item: 'Separator' };
      if (it.submenu) return { text: it.label, enabled: !it.disabled, items: it.submenu.map(toNative) };
      const base = { id: it.id, text: it.label, enabled: !it.disabled, action: () => run(it.id) };
      return it.checked === undefined ? base : { ...base, checked: it.checked };
    };

    void (async () => {
      const { Menu } = await import('@tauri-apps/api/menu');
      const items: NativeItem[] = [
        {
          text: 'Ink Studio',
          items: [
            { item: { About: null } },
            { item: 'Separator' },
            { item: 'Services' },
            { item: 'Separator' },
            { item: 'Hide' },
            { item: 'HideOthers' },
            { item: 'ShowAll' },
            { item: 'Separator' },
            { item: 'Quit' },
          ],
        },
        ...sections.map((s) => {
          const sub: NativeItem[] = s.items.map(toNative);
          // Text fields need the standard Cut/Copy/Paste items for Cmd+X/C/V to work on macOS.
          if (s.id === 'edit') {
            sub.push(
              { item: 'Separator' },
              { item: 'Cut', text: 'Cut Text' },
              { item: 'Copy', text: 'Copy Text' },
              { item: 'Paste', text: 'Paste Text' },
              { item: 'SelectAll', text: 'Select All Text' }
            );
          }
          if (s.id === 'window') {
            sub.push({ item: 'Separator' }, { item: 'Minimize' }, { item: 'Fullscreen' });
          }
          return { text: s.label, items: sub };
        }),
      ];
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const menu = await Menu.new({ items: items as any });
      if (!cancelled) await menu.setAsAppMenu();
    })().catch((err) => console.error('Failed to build macOS menu bar:', err));

    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [signature]);
}
