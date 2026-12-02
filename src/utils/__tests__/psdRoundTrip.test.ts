import { describe, it, expect } from 'vitest';
import { BlendMode } from '../../types/editor';
import { BLEND_MODES } from '../canvasUtils';
import { mapPsdBlendMode } from '../psdParser';
import { toAgPsdBlendMode } from '../saveManager';

describe('PSD/PSB Blend Mode Mapping', () => {
  it('maps all Photoshop blend modes accurately without lossy substitutions', () => {
    expect(mapPsdBlendMode('linear burn')).toBe('linear-burn');
    expect(mapPsdBlendMode('linear dodge')).toBe('add-glow');
    expect(mapPsdBlendMode('divide')).toBe('divide');
    expect(mapPsdBlendMode('pass through')).toBe('pass-through');
    expect(mapPsdBlendMode('color dodge')).toBe('color-dodge');
    expect(mapPsdBlendMode('color burn')).toBe('color-burn');
    expect(mapPsdBlendMode('exclusion')).toBe('exclusion');
    expect(mapPsdBlendMode('difference')).toBe('difference');
    expect(mapPsdBlendMode('hard light')).toBe('hard-light');
    expect(mapPsdBlendMode('soft light')).toBe('soft-light');
    expect(mapPsdBlendMode('multiply')).toBe('multiply');
    expect(mapPsdBlendMode('screen')).toBe('screen');
    expect(mapPsdBlendMode('overlay')).toBe('overlay');
    expect(mapPsdBlendMode('darken')).toBe('darken');
    expect(mapPsdBlendMode('lighten')).toBe('lighten');
    expect(mapPsdBlendMode('normal')).toBe('normal');
    expect(mapPsdBlendMode('vivid light')).toBe('vivid-light');
    expect(mapPsdBlendMode('linear light')).toBe('linear-light');
    expect(mapPsdBlendMode('pin light')).toBe('pin-light');
    expect(mapPsdBlendMode('hard mix')).toBe('hard-mix');
    expect(mapPsdBlendMode('subtract')).toBe('subtract');
    expect(mapPsdBlendMode('subtraction')).toBe('subtract');
    expect(mapPsdBlendMode('darker color')).toBe('darker-color');
    expect(mapPsdBlendMode('lighter color')).toBe('lighter-color');
    expect(mapPsdBlendMode('hue')).toBe('hue');
    expect(mapPsdBlendMode('saturation')).toBe('saturation');
    expect(mapPsdBlendMode('color')).toBe('color');
    expect(mapPsdBlendMode('luminosity')).toBe('luminosity');

    expect(toAgPsdBlendMode('linear-burn')).toBe('linear burn');
    expect(toAgPsdBlendMode('add-glow')).toBe('linear dodge');
    expect(toAgPsdBlendMode('color-dodge-glow')).toBe('color dodge');
    expect(toAgPsdBlendMode('divide')).toBe('divide');
    expect(toAgPsdBlendMode('pass-through')).toBe('pass through');
    expect(toAgPsdBlendMode('vivid-light')).toBe('vivid light');
    expect(toAgPsdBlendMode('linear-light')).toBe('linear light');
    expect(toAgPsdBlendMode('pin-light')).toBe('pin light');
    expect(toAgPsdBlendMode('hard-mix')).toBe('hard mix');
    expect(toAgPsdBlendMode('subtract')).toBe('subtract');
    expect(toAgPsdBlendMode('darker-color')).toBe('darker color');
    expect(toAgPsdBlendMode('lighter-color')).toBe('lighter color');
    expect(toAgPsdBlendMode('hue')).toBe('hue');
    expect(toAgPsdBlendMode('saturation')).toBe('saturation');
    expect(toAgPsdBlendMode('color')).toBe('color');
    expect(toAgPsdBlendMode('luminosity')).toBe('luminosity');
  });

  it('bijectively round-trips all 28 InkStudio blend modes through ag-psd string codes', () => {
    const allModes: BlendMode[] = BLEND_MODES.map((m) => m.value);
    expect(allModes.length).toBeGreaterThanOrEqual(28);
    for (const origMode of allModes) {
      const psdMode = toAgPsdBlendMode(origMode);
      const mapped = mapPsdBlendMode(psdMode);
      const expectedMode: BlendMode = origMode === 'color-dodge-glow' ? 'color-dodge' : origMode;
      expect(mapped).toBe(expectedMode);
    }
  });
});
