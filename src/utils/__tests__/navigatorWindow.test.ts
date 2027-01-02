import { describe, expect, it } from 'vitest';
import { closeNavigatorWindow, openNavigatorWindow } from '../../components/NavigatorWindowHost';
import { getNavigatorLayersSig } from '../../components/NavigatorPanel';
import { useWorkspaceStore, workspaceStoreActions } from '../../stores';
import type { LayerItem } from '../../types/editor';
import { parseNavigatorWindowBounds, useNavigatorWindowStore } from '../navigatorWindow';
import { findFloatingPanelLocation, findPanelLocation } from '../workspacePresets';

const layout = () => useWorkspaceStore.getState().layout;
const isInWorkspace = () =>
  Boolean(findPanelLocation(layout(), 'navigator') || findFloatingPanelLocation(layout(), 'navigator'));

describe('Navigator window', () => {
  it('takes the panel out of the workspace and puts it back in the same place', () => {
    workspaceStoreActions.detachPanel('navigator', { x: 420, y: 120, width: 240, height: 220 });
    const find = () => layout().floatingPanels!.find((f) => f.panelIds.includes('navigator'));
    const { x, y, width, height } = find()!;

    openNavigatorWindow();
    expect(useNavigatorWindowStore.getState().isOpen).toBe(true);
    expect(isInWorkspace()).toBe(false);

    closeNavigatorWindow();
    expect(useNavigatorWindowStore.getState().isOpen).toBe(false);
    expect(find()).toMatchObject({ x, y, width, height });
  });

  it('does not add a second panel when one was opened in the meantime', () => {
    openNavigatorWindow();
    workspaceStoreActions.focusOrOpenPanel('navigator');
    const before = JSON.stringify(layout());
    closeNavigatorWindow();
    expect(JSON.stringify(layout())).toBe(before);
  });

  it('ignores damaged bounds', () => {
    const bounds = { x: -1900, y: 20, width: 600, height: 700, maximized: true };
    expect(parseNavigatorWindowBounds(JSON.stringify(bounds))).toEqual(bounds);
    for (const raw of [null, '', 'null', '{"x":1}', JSON.stringify({ ...bounds, width: 0 })]) {
      expect(parseNavigatorWindowBounds(raw)).toBeNull();
    }
  });

  it('asks for a new picture when a layer looks different, not for a new thumbnail', () => {
    const layer = { id: 'a', visible: true, opacity: 1, blendMode: 'normal', type: 'raster' } as unknown as LayerItem;
    const sig = getNavigatorLayersSig([layer]);
    expect(getNavigatorLayersSig([{ ...layer, thumbnailUrl: 'blob:1' } as LayerItem])).toBe(sig);
    expect(getNavigatorLayersSig([{ ...layer, opacity: 0.5 }])).not.toBe(sig);
  });
});
