import { describe, expect, it } from 'vitest';
import { LIQUIFY_MODE_OPTIONS } from '../../utils/toolParams';
import { LIQUIFY_ICON_NAMES, liquifyGridPaths } from '../liquifyGrid';
import { OLD_ART } from '../oldArt';
import { SOLID_ART } from '../solidArt';

describe('Liquify grid icons', () => {
  it('has a different grid for every mode, drawn in every pack and inside the icon', () => {
    const grids = LIQUIFY_MODE_OPTIONS.map(({ value }) => {
      expect(OLD_ART[LIQUIFY_ICON_NAMES[value]]).toBeTruthy();
      expect(SOLID_ART[LIQUIFY_ICON_NAMES[value]]).toBeTruthy();
      const { lines } = liquifyGridPaths(value, 24, 6);
      const numbers = lines.match(/-?[\d.]+/g)!.map(Number);
      expect([value, Math.min(...numbers) >= 1, Math.max(...numbers) <= 23]).toEqual([value, true, true]);
      return lines;
    });
    expect(new Set(grids).size).toBe(8);
  });
});
