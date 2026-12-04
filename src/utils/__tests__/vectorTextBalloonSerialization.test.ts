import { describe, it, expect } from 'vitest';
import { LayerItem, TextLayerData } from '../../types/editor';
import { createRectFrame } from '../frameEngine';
import { parseLegacySoraV1Json } from '../legacySoraMigrator';
import { hitTestEditableVectorLayer } from '../vectorLayerRenderer';

describe('Non-Destructive Text & Frame Folder Metadata', () => {
  it('retains text and frame-folder metadata in legacy .sora v1 JSON parser', () => {
    const textData: TextLayerData = {
      x: 240,
      y: 180,
      text: 'NANI?!\nLine 2',
      fontFamily: "'Anime Ace', sans-serif",
      fontSize: 34,
      lineSpacing: 1.45,
      bold: true,
      italic: false,
      align: 'center',
      color: '#111111',
      outline: true,
      outlineColor: '#ffffff',
      outlineWidth: 4,
      writingMode: 'vertical-rl',
    };

    const frame = createRectFrame('frame-folder-1', 60, 60, 1200, 1600, {
      dpi: 600,
      borderWidth: 6,
      gutterVerticalPx: 71,
      gutterHorizontalPx: 118,
    });

    const layers: LayerItem[] = [
      {
        id: 'text-layer-1',
        name: 'NANI?!',
        type: 'text',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
        textData,
      },
      {
        id: 'frame-folder-1',
        name: 'Frame 1',
        type: 'frame-folder',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
        comicFrames: [frame],
      },
      {
        id: 'layer-ink',
        name: 'Inks',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: 'frame-folder-1',
      },
    ];

    const legacyV1 = parseLegacySoraV1Json(
      JSON.stringify({
        app: 'Ink Studio',
        version: '1.2',
        name: 'Chapter 01 Page 05',
        dimensions: { width: 1440, height: 2048, dpi: 600 },
        colorMode: 'monochrome',
        layers,
        canvases: {},
        masks: {},
      })
    );
    expect(legacyV1.layers).toHaveLength(3);
    expect(legacyV1.layers.find((l) => l.id === 'text-layer-1')?.textData).toEqual(textData);
    expect(legacyV1.layers.find((l) => l.id === 'frame-folder-1')?.comicFrames?.[0].polygon).toEqual(frame.polygon);
  });

  it('hit-tests non-destructive text layers after switching layers so they can be re-edited later', () => {
    const textData: TextLayerData = {
      x: 100,
      y: 120,
      text: 'Hello World',
      fontFamily: 'Arial, sans-serif',
      fontSize: 30,
      lineSpacing: 1.25,
      bold: false,
      italic: false,
      align: 'left',
      color: '#000000',
      outline: false,
      outlineColor: '#ffffff',
      outlineWidth: 2,
      writingMode: 'horizontal-tb',
    };

    const layers: LayerItem[] = [
      {
        id: 'layer-brush',
        name: 'Brush Drawing',
        type: 'raster',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
      },
      {
        id: 'text-1',
        name: 'Hello World',
        type: 'text',
        visible: true,
        opacity: 1,
        blendMode: 'normal',
        locked: false,
        parentId: null,
        textData,
      },
    ];

    const visible = (l: LayerItem) => l.visible;

    const hitText = hitTestEditableVectorLayer(layers, { x: 140, y: 135 }, visible);
    expect(hitText?.id).toBe('text-1');
    expect(hitText?.textData?.text).toBe('Hello World');

    const lockedLayers = layers.map((l) => (l.id === 'text-1' ? { ...l, locked: true } : l));
    expect(hitTestEditableVectorLayer(lockedLayers, { x: 140, y: 135 }, visible)).toBeNull();
  });
});
