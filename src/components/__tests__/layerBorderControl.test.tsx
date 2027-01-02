import { Children, isValidElement, type ComponentProps, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, expect, it, vi } from 'vitest';
import type { LayerItem, LayerStyles } from '../../types/editor';

const shown = vi.hoisted(() => ({
  width: null as null | { value: number; max: number; disabled?: boolean; onChange: (value: number) => void },
}));
vi.mock('../ui', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  ScrubSlider: (props: { label?: string } & NonNullable<typeof shown.width>) => {
    if (props.label === 'Width') shown.width = props;
    return null;
  },
}));
const native = vi.hoisted(() => ({ update: vi.fn(async (..._args: unknown[]) => null) }));
vi.mock('../../utils/nativeEngineBridge', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  updateNativeLayer: native.update,
}));

import { useLayerPropertiesAndMasks } from '../../hooks/layerManager/useLayerPropertiesAndMasks';
import {
  WORKSPACE_STORAGE_KEY,
  createDefaultPersistedWorkspace,
  loadWorkspaceState,
} from '../../utils/workspacePresets';
import { LayerPropertyPanel } from '../LayerPropertyPanel';

interface ButtonProps {
  'data-testid'?: string;
  active: boolean;
  disabled?: boolean;
  onClick: () => void;
  children?: ReactNode;
}

const layer = (type: LayerItem['type'], styles?: LayerStyles): LayerItem => ({
  id: 'layer',
  name: 'layer',
  type,
  visible: true,
  opacity: 1,
  blendMode: 'normal',
  locked: false,
  parentId: null,
  styles,
});

/** The markup of the panel and its Border Effect button, for a click. */
const show = (layers: LayerItem[], onUpdateLayerStyles = vi.fn()) => {
  shown.width = null;
  const props = { layers, activeLayerId: 'layer', onUpdateLayerStyles } as unknown as ComponentProps<
    typeof LayerPropertyPanel
  >;
  let tree: ReactNode = null;
  const Probe = () => (tree = LayerPropertyPanel(props) as ReactNode);
  const html = renderToStaticMarkup(<Probe />);
  const find = (node: ReactNode): ButtonProps | null => {
    for (const child of Children.toArray(node)) {
      if (!isValidElement<ButtonProps>(child)) continue;
      if (child.props['data-testid'] === 'layer-effect-border') return child.props;
      const found = find(child.props.children);
      if (found) return found;
    }
    return null;
  };
  return { html, button: find(tree), onUpdateLayerStyles };
};

beforeEach(() => {
  native.update.mockClear();
});

it('changes the stroke and keeps the other styles', () => {
  const outerGlow = { enabled: true, color: '#ffe600', opacity: 1, blur: 5, spread: 0 };
  const off = show([layer('raster', { outerGlow })]);
  expect([off.button!.active, shown.width]).toEqual([false, null]);
  off.button!.onClick();
  const on: LayerStyles = off.onUpdateLayerStyles.mock.lastCall![1];
  expect(on).toEqual({
    outerGlow,
    stroke: { enabled: true, size: 4, color: '#ffffff', position: 'outside', opacity: 1 },
  });

  const inside: LayerStyles = { ...on, stroke: { ...on.stroke!, size: 11.8, position: 'inside' } };
  const shownOn = show([layer('raster', inside)]);
  expect(shownOn.button!.active).toBe(true);
  expect(shownOn.html).toContain('value="#ffffff"');
  expect([shown.width!.value, shown.width!.max]).toEqual([11.8, 100]);
  shown.width!.onChange(20.04);
  expect(shownOn.onUpdateLayerStyles.mock.lastCall).toEqual([
    'layer',
    { outerGlow, stroke: { ...inside.stroke, size: 20 } },
  ]);
  shownOn.button!.onClick();
  expect(shownOn.onUpdateLayerStyles.mock.lastCall![1].stroke).toEqual({
    ...inside.stroke,
    enabled: false,
  });
});

it.each([
  ['raster', true, true],
  ['text', true, true],
  ['folder', true, false],
  ['frame-folder', true, false],
  ['adjustment', false, true],
] as const)('offers the effects of a %s layer: border %s, colors %s', (type, border, colors) => {
  const { html, button } = show([layer(type)]);
  expect(button !== null).toBe(border);
  for (const id of ['layer-effect-tone', 'layer-effect-tint', 'aria-label="Expression Color"'])
    expect(html.includes(id)).toBe(colors);
});

it('is off for a locked layer and for a layer in a locked folder', () => {
  const styles: LayerStyles = {
    stroke: { enabled: true, size: 4, color: '#ffffff', position: 'outside', opacity: 1 },
  };
  const folder = { ...layer('folder'), id: 'group' };
  const disabled = (layers: LayerItem[]) => {
    const { button } = show(layers);
    return [button!.disabled, shown.width!.disabled];
  };
  const art = layer('raster', styles);
  expect(disabled([art])).toEqual([false, false]);
  expect(disabled([{ ...art, locked: true }])).toEqual([true, true]);
  expect(disabled([{ ...folder, locked: true }, { ...art, parentId: 'group' }])).toEqual([true, true]);
});

it('joins the layers as a tab in a workspace saved before it existed', () => {
  const saved = createDefaultPersistedWorkspace();
  const store = new Map<string, string>();
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => void store.set(key, value),
    removeItem: (key: string) => void store.delete(key),
  });
  const without = JSON.parse(JSON.stringify(saved), (key, value) =>
    Array.isArray(value) && (key === 'panelIds' || key === 'migratedPanels')
      ? value.filter((id) => id !== 'layer-property')
      : value
  );
  store.set(WORKSPACE_STORAGE_KEY, JSON.stringify(without));
  const { layout } = loadWorkspaceState();
  vi.unstubAllGlobals();
  const group = [...layout.leftDocks, ...layout.rightDocks]
    .flatMap((col) => col.groups)
    .find((g) => g.panelIds.includes('layers'))!;
  expect(group.panelIds).toContain('layer-property');
  expect(group.activePanelId).toBe('layers');
});

it.each([
  ['raster', 1],
  ['folder', 1],
  ['frame-folder', 1],
  ['adjustment', 0],
] as const)('stores the styles of a %s layer', (type, updates) => {
  const layersRef = { current: [layer(type)] };
  let api!: ReturnType<typeof useLayerPropertiesAndMasks>;
  const Harness = () => {
    const context = { layersRef, activeSessionIdRef: { current: 'doc' }, setLayers: vi.fn() };
    api = useLayerPropertiesAndMasks(
      context as unknown as Parameters<typeof useLayerPropertiesAndMasks>[0],
      { updateLayerThumbnail: vi.fn() }
    );
    return null;
  };
  renderToStaticMarkup(<Harness />);
  const styles = { stroke: { enabled: true, size: 4, color: '#ff0000', position: 'outside', opacity: 1 } } as const;
  api.updateLayerStyles('layer', styles);
  expect(layersRef.current[0].styles).toEqual(updates ? styles : undefined);
  expect(native.update).toHaveBeenCalledTimes(updates);
  if (updates) expect(native.update.mock.calls[0][2]).toMatchObject({ styles, recordHistory: true });
});
