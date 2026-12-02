import { describe, it, expect } from 'vitest';
import {
  SPECTRAL_STATE_SIZE,
  encodePigmentOverWhiteOut,
  mixSubtractivePigments,
  mixPigmentsWithStrength,
  mixPigmentRgbOut,
  parseColorToRgb,
  spectralStateToSrgbOut,
  srgbToSpectralStateOut,
} from '../pigmentMath';
import { buildPigmentPreviewGradient } from '../../components/PigmentBlendControl';

function compositeOverWhite(px: readonly [number, number, number, number]): [number, number, number] {
  const a = px[3] / 255;
  const inv = 1 - a;
  return [
    Math.round(px[0] * a + 255 * inv),
    Math.round(px[1] * a + 255 * inv),
    Math.round(px[2] * a + 255 * inv),
  ];
}

describe('Physical Kubelka-Munk Pigment Blending Engine', () => {
  it('mixes Cobalt Blue + Hansa Yellow and Cyan-Blue + Yellow into vibrant Green (vs muddy gray/olive in Regular RGB)', () => {
    const pairs = [
      { blue: { r: 0, g: 33, b: 133 }, yellow: { r: 252, g: 211, b: 0 } },
      { blue: { r: 0, g: 136, b: 255 }, yellow: { r: 255, g: 244, b: 0 } },
    ];

    for (const { blue, yellow } of pairs) {
      const pigment = mixSubtractivePigments(blue, yellow, 0.5);
      const regular = mixPigmentsWithStrength(blue, yellow, 0.5, 0);

      const pigGreenDom = pigment.g - Math.max(pigment.r, pigment.b);
      const regGreenDom = regular.g - Math.max(regular.r, regular.b);
      expect(pigGreenDom).toBeGreaterThan(55);
      expect(pigGreenDom).toBeGreaterThan(regGreenDom + 45);
    }
  });

  it('dilutes dark pigments over white into luminous cerulean, rose-magenta, turquoise, royal blue & violet', () => {
    const white = { r: 255, g: 255, b: 255 };

    const phthaloBlue = { r: 13, g: 27, b: 68 };
    const pbPig = mixSubtractivePigments(phthaloBlue, white, 0.5);
    const pbReg = mixPigmentsWithStrength(phthaloBlue, white, 0.5, 0);
    expect(pbPig.b - pbPig.r).toBeGreaterThan(130);
    expect(pbPig.g - pbPig.r).toBeGreaterThan(60);
    expect(pbReg.b - pbReg.r).toBeLessThan(35);

    const quinMagenta = { r: 128, g: 2, b: 46 };
    const qmPig = mixSubtractivePigments(quinMagenta, white, 0.5);
    const qmReg = mixPigmentsWithStrength(quinMagenta, white, 0.5, 0);
    expect(qmPig.r - qmPig.g).toBeGreaterThan(100);
    expect(qmPig.b - qmPig.g).toBeGreaterThan(55);
    expect(qmReg.b - qmReg.g).toBeLessThan(30);

    const phthaloGreen = { r: 0, g: 60, b: 50 };
    const pgPig = mixSubtractivePigments(phthaloGreen, white, 0.5);
    const pgReg = mixPigmentsWithStrength(phthaloGreen, white, 0.5, 0);
    expect(pgPig.g - pgPig.r).toBeGreaterThan(65);
    expect(pgPig.b - pgPig.r).toBeGreaterThan(60);
    expect(pgReg.g - pgReg.r).toBeLessThan(35);

    const ultramarine = { r: 25, g: 0, b: 89 };
    const umPig = mixSubtractivePigments(ultramarine, white, 0.5);
    expect(umPig.b - umPig.r).toBeGreaterThan(90);

    const cobaltViolet = { r: 78, g: 0, b: 66 };
    const cvPig = mixSubtractivePigments(cobaltViolet, white, 0.5);
    expect(cvPig.r - cvPig.g).toBeGreaterThan(75);
    expect(cvPig.b - cvPig.g).toBeGreaterThan(75);
  });

  it('mixes Green + Magenta into warm amber-ochre and Red + Yellow/Blue into Orange and Violet', () => {
    const green = { r: 40, g: 255, b: 0 };
    const magenta = { r: 255, g: 0, b: 170 };
    const amber = mixSubtractivePigments(green, magenta, 0.5);
    expect(amber.r).toBeGreaterThan(amber.b + 70);
    expect(amber.g).toBeGreaterThan(amber.b + 35);

    const red = { r: 235, g: 20, b: 20 };
    const yellow = { r: 255, g: 240, b: 0 };
    const blue = { r: 15, g: 60, b: 240 };

    const orange = mixSubtractivePigments(red, yellow, 0.5);
    expect(orange.r).toBeGreaterThan(220);
    expect(orange.g).toBeGreaterThan(100);
    expect(orange.g).toBeGreaterThan(orange.b + 55);
    expect(orange.b).toBeLessThan(45);

    const violet = mixSubtractivePigments(red, blue, 0.5);
    expect(violet.r).toBeGreaterThan(violet.g + 55);
    expect(violet.b).toBeGreaterThan(violet.g + 55);
  });

  it('keeps Black + White strictly neutral gray, preserves self-mix invariance, and returns exact RGB at strength=0', () => {
    const gray50 = mixSubtractivePigments({ r: 0, g: 0, b: 0 }, { r: 255, g: 255, b: 255 }, 0.5);
    expect(Math.abs(gray50.r - gray50.g)).toBeLessThan(1.5);
    expect(Math.abs(gray50.g - gray50.b)).toBeLessThan(1.5);

    const testColors = [
      { r: 0, g: 33, b: 133 },
      { r: 252, g: 211, b: 0 },
      { r: 13, g: 27, b: 68 },
      { r: 128, g: 2, b: 46 },
      { r: 0, g: 60, b: 50 },
      { r: 0, g: 0, b: 0 },
      { r: 255, g: 255, b: 255 },
    ];
    const out = { r: 0, g: 0, b: 0 };
    for (const c of testColors) {
      mixPigmentRgbOut(c.r, c.g, c.b, c.r, c.g, c.b, 0.5, 1.0, out);
      expect(Math.abs(out.r - c.r)).toBeLessThan(1.5);
      expect(Math.abs(out.g - c.g)).toBeLessThan(1.5);
      expect(Math.abs(out.b - c.b)).toBeLessThan(1.5);
    }

    mixPigmentRgbOut(0, 33, 133, 252, 211, 0, 0.5, 0, out);
    expect(out.r).toBeCloseTo(126, 0);
    expect(out.g).toBeCloseTo(122, 0);
    expect(out.b).toBeCloseTo(66.5, 0);
  });

  it('encodePigmentOverWhiteOut reconstructs exact physical pigment dilution over white across alphas', () => {
    const darkPigments = [
      [13, 27, 68],
      [128, 2, 46],
      [0, 60, 50],
      [25, 0, 89],
    ] as const;
    const enc: [number, number, number, number] = [0, 0, 0, 0];

    for (const [r, g, b] of darkPigments) {
      for (const alpha of [0.15, 0.35, 0.5, 0.75]) {
        const expected = mixSubtractivePigments({ r: 255, g: 255, b: 255 }, { r, g, b }, alpha);
        encodePigmentOverWhiteOut(r, g, b, alpha, 1.0, enc);
        const [vr, vg, vb] = compositeOverWhite(enc);
        expect(Math.abs(vr - expected.r)).toBeLessThanOrEqual(2);
        expect(Math.abs(vg - expected.g)).toBeLessThanOrEqual(2);
        expect(Math.abs(vb - expected.b)).toBeLessThanOrEqual(2);
      }
    }
  });

  it('encodes and decodes 12-float spectral Kubelka-Munk state accurately', () => {
    const state = new Float32Array(SPECTRAL_STATE_SIZE);
    const out = { r: 0, g: 0, b: 0 };
    const samples = [
      [0, 33, 133],
      [252, 211, 0],
      [13, 27, 68],
      [128, 2, 46],
      [255, 255, 255],
      [0, 0, 0],
    ] as const;

    for (const [r, g, b] of samples) {
      srgbToSpectralStateOut(r, g, b, state, 0);
      expect(state[8]).toBeGreaterThan(0);
      spectralStateToSrgbOut(state, 0, out);
      expect(Math.abs(out.r - r)).toBeLessThan(1.0);
      expect(Math.abs(out.g - g)).toBeLessThan(1.0);
      expect(Math.abs(out.b - b)).toBeLessThan(1.0);
    }
  });

  it('PigmentBlendControl preview gradient visually distinguishes Regular vs Pigment midpoints', () => {
    const regGrad = buildPigmentPreviewGradient('#002185', '#fcd300', false, 1.0);
    const pigGrad = buildPigmentPreviewGradient('#002185', '#fcd300', true, 1.0);
    expect(regGrad).not.toBe(pigGrad);

    const regMidMatch = regGrad.match(/(#[0-9a-f]{6}) 50%/i);
    const pigMidMatch = pigGrad.match(/(#[0-9a-f]{6}) 50%/i);
    expect(regMidMatch).toBeTruthy();
    expect(pigMidMatch).toBeTruthy();

    const regMid = parseColorToRgb(regMidMatch![1]);
    const pigMid = parseColorToRgb(pigMidMatch![1]);
    expect(pigMid.g - Math.max(pigMid.r, pigMid.b)).toBeGreaterThan(
      regMid.g - Math.max(regMid.r, regMid.b) + 45
    );
  });
});
