import { describe, it, expect, beforeEach } from 'vitest';
import {
  CSP_PRESSURE_CURVE_PRESETS,
  DEFAULT_PRESSURE_SMOOTHING,
  applyPenPressureInputCalibration,
  applyPenPressureProfile,
  buildPenMinSizePatch,
  buildPenPressureCurvePatch,
  buildPenPressureTogglePatch,
  buildResetPenPressurePatch,
  calculatePressureOpacity,
  clampPressureGamma,
  clampPressureSmoothing,
  createPressureCurvePreset,
  detectMatchingPressurePreset,
  evaluateGlobalPressureCurve,
  evaluatePenPressureCurve,
  extractPenPressureProfile,
  hasCustomPenPressure,
  isLinearPressureCurve,
  pressureGammaToSensitivity,
  pressureSensitivityToGamma,
  resolveEffectiveBrushPressureCurve,
  samplePenPressureCurve,
  samplePressureCurve,
  sanitizePressureCurvePoints,
  sanitizePressureInputRange,
} from '../pressureCurve';
import { calculateStrokeWidth } from '../canvasUtils';
import {
  DEFAULT_APP_SETTINGS,
  PressureCurveSettings,
  loadAppSettings,
  saveAppSettings,
} from '../../types/settings';
import type { BrushSettings } from '../../types/editor';

describe('Global Pen Pressure Curve Interpolation', () => {
  beforeEach(() => {
    const storage: Record<string, string> = {};
    (globalThis as any).localStorage = {
      getItem: (k: string) => storage[k] ?? null,
      setItem: (k: string, v: string) => {
        storage[k] = String(v);
      },
      removeItem: (k: string) => {
        delete storage[k];
      },
      clear: () => {
        Object.keys(storage).forEach((k) => delete storage[k]);
      },
    };
  });

  it('sanitizes control points by clamping, sorting, deduplicating, and pinning endpoints', () => {
    const clean = sanitizePressureCurvePoints([
      [0.8, 1.5],
      [0.2, -0.2],
      [0.205, 0.4],
      [0.5, 0.6],
    ]);
    expect(clean[0][0]).toBe(0);
    expect(clean[clean.length - 1][0]).toBe(1);
    for (let i = 1; i < clean.length; i++) {
      expect(clean[i][0]).toBeGreaterThan(clean[i - 1][0]);
    }
    for (const [x, y] of clean) {
      expect(x).toBeGreaterThanOrEqual(0);
      expect(x).toBeLessThanOrEqual(1);
      expect(y).toBeGreaterThanOrEqual(0);
      expect(y).toBeLessThanOrEqual(1);
    }
  });

  it('evaluates Linear, Soft, and Hard presets monotonically within [0, 1]', () => {
    const linear = createPressureCurvePreset('linear');
    const soft = createPressureCurvePreset('soft');
    const hard = createPressureCurvePreset('hard');

    expect(isLinearPressureCurve(linear.points)).toBe(true);
    expect(isLinearPressureCurve(soft.points)).toBe(false);
    expect(isLinearPressureCurve(hard.points)).toBe(false);

    // Mid-pressure comparison: Soft > Linear > Hard
    const midSoft = evaluateGlobalPressureCurve(0.4, soft);
    const midLinear = evaluateGlobalPressureCurve(0.4, linear);
    const midHard = evaluateGlobalPressureCurve(0.4, hard);

    expect(midLinear).toBeCloseTo(0.4, 4);
    expect(midSoft).toBeGreaterThan(midLinear + 0.15);
    expect(midHard).toBeLessThan(midLinear - 0.15);

    // Monotonicity & bounds check across all presets
    for (const curve of [linear, soft, hard]) {
      const samples = samplePressureCurve(curve, 50);
      expect(samples[0][1]).toBeCloseTo(0, 3);
      expect(samples[samples.length - 1][1]).toBeCloseTo(1, 3);
      for (let i = 1; i < samples.length; i++) {
        expect(samples[i][1]).toBeGreaterThanOrEqual(samples[i - 1][1] - 1e-4);
        expect(samples[i][1]).toBeLessThanOrEqual(1);
      }
    }
  });

  it('bypasses custom points when curve is disabled', () => {
    const disabledSoft: PressureCurveSettings = {
      ...createPressureCurvePreset('soft'),
      enabled: false,
    };
    expect(evaluateGlobalPressureCurve(0.35, disabledSoft)).toBeCloseTo(0.35, 5);
  });

  it('alters both stroke thickness and opacity across Soft, Linear, and Hard curves', () => {
    const soft = createPressureCurvePreset('soft');
    const linear = createPressureCurvePreset('linear');
    const hard = createPressureCurvePreset('hard');

    const rawP = 0.4;
    const pSoft = evaluateGlobalPressureCurve(rawP, soft);
    const pLinear = evaluateGlobalPressureCurve(rawP, linear);
    const pHard = evaluateGlobalPressureCurve(rawP, hard);

    const wSoft = calculateStrokeWidth(40, pSoft, 0.1, true, 'pen');
    const wLinear = calculateStrokeWidth(40, pLinear, 0.1, true, 'pen');
    const wHard = calculateStrokeWidth(40, pHard, 0.1, true, 'pen');

    expect(wSoft).toBeGreaterThan(wLinear);
    expect(wLinear).toBeGreaterThan(wHard);

    const opSoft = calculatePressureOpacity(1.0, rawP, true, 0.1, soft);
    const opLinear = calculatePressureOpacity(1.0, rawP, true, 0.1, linear);
    const opHard = calculatePressureOpacity(1.0, rawP, true, 0.1, hard);

    expect(opSoft).toBeGreaterThan(opLinear);
    expect(opLinear).toBeGreaterThan(opHard);
  });

  it('persists custom pressure curve points in AppSettings', () => {
    const customCurve: PressureCurveSettings = {
      enabled: true,
      preset: 'custom',
      points: [
        [0, 0.05],
        [0.3, 0.6],
        [0.7, 0.9],
        [1, 1],
      ],
    };
    saveAppSettings({ ...DEFAULT_APP_SETTINGS, pressureCurve: customCurve });
    const loaded = loadAppSettings();
    expect(loaded.pressureCurve).toEqual(customCurve);
  });
});

describe('Per-Pen Pressure Sensitivity Calibration & Helpers', () => {
  it('sanitizes input pressure range with guaranteed minimum span', () => {
    expect(sanitizePressureInputRange(undefined, undefined)).toEqual({
      inputMin: 0,
      inputMax: 1,
    });
    expect(sanitizePressureInputRange(-0.4, 1.8)).toEqual({
      inputMin: 0,
      inputMax: 1,
    });
    const narrow = sanitizePressureInputRange(0.7, 0.72);
    expect(narrow.inputMin).toBeCloseTo(0.7, 5);
    expect(narrow.inputMax).toBeCloseTo(0.75, 5);
    const extreme = sanitizePressureInputRange(0.99, 0.1);
    expect(extreme.inputMin).toBeCloseTo(0.95, 5);
    expect(extreme.inputMax).toBeCloseTo(1.0, 5);
  });

  it('maps sensitivity [-100, +100] symmetrically to gamma [2.5, 0.4] and round-trips', () => {
    expect(pressureSensitivityToGamma(0)).toBe(1.0);
    expect(pressureGammaToSensitivity(1.0)).toBe(0);
    expect(pressureSensitivityToGamma(100)).toBeCloseTo(0.4, 3);
    expect(pressureSensitivityToGamma(-100)).toBeCloseTo(2.5, 3);
    expect(pressureGammaToSensitivity(0.4)).toBe(100);
    expect(pressureGammaToSensitivity(2.5)).toBe(-100);

    for (const s of [-90, -50, -25, 0, 25, 50, 90]) {
      const g = pressureSensitivityToGamma(s);
      expect(pressureGammaToSensitivity(g)).toBe(s);
    }

    expect(clampPressureGamma(0.01)).toBe(0.4);
    expect(clampPressureGamma(99)).toBe(2.5);
    expect(clampPressureSmoothing(undefined)).toBe(DEFAULT_PRESSURE_SMOOTHING);
    expect(clampPressureSmoothing(-1)).toBe(0);
    expect(clampPressureSmoothing(2)).toBe(1);
  });

  it('applies deadzone, ceiling saturation, and sensitivity gamma accurately', () => {
    // Identity at defaults
    for (const p of [0, 0.25, 0.5, 0.75, 1]) {
      expect(applyPenPressureInputCalibration(p, 0, 1, 1.0)).toBeCloseTo(p, 6);
    }
    // Deadzone [0.2, 0.8] -> below 0.2 is 0, midpoint 0.5 is 0.5, above 0.8 is 1
    expect(applyPenPressureInputCalibration(0.15, 0.2, 0.8, 1.0)).toBe(0);
    expect(applyPenPressureInputCalibration(0.2, 0.2, 0.8, 1.0)).toBeCloseTo(0, 6);
    expect(applyPenPressureInputCalibration(0.5, 0.2, 0.8, 1.0)).toBeCloseTo(0.5, 6);
    expect(applyPenPressureInputCalibration(0.85, 0.2, 0.8, 1.0)).toBe(1);

    // Sensitivity gamma: soft (gamma < 1) boosts mid pressure, firm (gamma > 1) suppresses it
    const soft = applyPenPressureInputCalibration(0.4, 0, 1, 0.55);
    const firm = applyPenPressureInputCalibration(0.4, 0, 1, 1.85);
    expect(soft).toBeGreaterThan(0.55);
    expect(firm).toBeLessThan(0.22);
  });

  it('composes global curve, per-pen calibration, and bypass flag in evaluatePenPressureCurve', () => {
    const globalHard = createPressureCurvePreset('hard');
    const penSoft = {
      pressureCurve: CSP_PRESSURE_CURVE_PRESETS['soft'].points,
      pressureCurveGamma: 0.75,
      pressureInputMin: 0.05,
      pressureInputMax: 0.9,
      ignoreGlobalPressureCurve: false,
    };

    const withGlobal = evaluatePenPressureCurve(0.4, penSoft, globalHard);
    const bypassingGlobal = evaluatePenPressureCurve(
      0.4,
      { ...penSoft, ignoreGlobalPressureCurve: true },
      globalHard
    );

    // Bypassing a hard global curve yields noticeably higher pressure output at 0.4
    expect(bypassingGlobal).toBeGreaterThan(withGlobal + 0.15);

    const sampled = samplePenPressureCurve(penSoft, 40);
    expect(sampled.length).toBe(41);
    expect(sampled[0][1]).toBe(0);
    expect(sampled[sampled.length - 1][1]).toBe(1);
    for (let i = 1; i < sampled.length; i++) {
      expect(sampled[i][1]).toBeGreaterThanOrEqual(sampled[i - 1][1] - 1e-4);
    }

    // calculateStrokeWidth composes gamma + input range ON TOP of a custom curve
    const wDefault = calculateStrokeWidth(
      40,
      0.4,
      0.05,
      true,
      'pen',
      1.0,
      1.0,
      CSP_PRESSURE_CURVE_PRESETS['g-pen'].points,
      0,
      1
    );
    const wSensitive = calculateStrokeWidth(
      40,
      0.4,
      0.05,
      true,
      'pen',
      0.55,
      1.0,
      CSP_PRESSURE_CURVE_PRESETS['g-pen'].points,
      0,
      0.85
    );
    expect(wSensitive).toBeGreaterThan(wDefault + 4);
  });

  it('detects presets, syncs sizeSensor patches, and copies/pastes/resets pressure profiles cleanly', () => {
    expect(detectMatchingPressurePreset(CSP_PRESSURE_CURVE_PRESETS['g-pen'].points, 'pen')).toBe(
      'g-pen'
    );
    expect(detectMatchingPressurePreset(CSP_PRESSURE_CURVE_PRESETS['firm'].points, 'pen')).toBe(
      'firm'
    );
    expect(detectMatchingPressurePreset([[0, 0], [0.4, 0.85], [1, 1]], 'pen')).toBe('custom');

    const penA: Partial<BrushSettings> = {
      size: 18,
      usePressure: true,
      minSizeFactor: 0.12,
      pressureCurve: CSP_PRESSURE_CURVE_PRESETS['soft'].points,
      pressureCurveGamma: 0.65,
      pressureSmoothing: 0.55,
      pressureInputMin: 0.08,
      pressureInputMax: 0.88,
      ignoreGlobalPressureCurve: true,
      sizeSensor: {
        usePressure: true,
        pressureMin: 0.12,
        pressureCurve: CSP_PRESSURE_CURVE_PRESETS['soft'].points,
        useTilt: true,
        tiltMin: 0.5,
      },
      opacitySensor: { usePressure: true, pressureMin: 0.25 },
      densitySensor: { usePressure: true, pressureMin: 0.3 },
    };

    const toggleOff = buildPenPressureTogglePatch(penA, false);
    expect(toggleOff.usePressure).toBe(false);
    expect(toggleOff.sizeSensor?.usePressure).toBe(false);
    expect(toggleOff.sizeSensor?.useTilt).toBe(true);

    const minPatch = buildPenMinSizePatch(penA, 0.33);
    expect(minPatch.minSizeFactor).toBeCloseTo(0.33, 4);
    expect(minPatch.sizeSensor?.pressureMin).toBeCloseTo(0.33, 4);

    const curvePatch = buildPenPressureCurvePatch(penA, CSP_PRESSURE_CURVE_PRESETS['firm'].points);
    expect(resolveEffectiveBrushPressureCurve(curvePatch)).toEqual(
      sanitizePressureCurvePoints(CSP_PRESSURE_CURVE_PRESETS['firm'].points)
    );
    expect(curvePatch.sizeSensor?.pressureCurve).toEqual(curvePatch.pressureCurve);

    // Copy profile from penA -> paste onto penB without clobbering penB's tilt sensor or size
    const penB: Partial<BrushSettings> = {
      size: 42,
      usePressure: true,
      minSizeFactor: 0.02,
      sizeSensor: { usePressure: true, pressureMin: 0.02, useVelocity: true, velocityMin: 0.4 },
    };
    const profile = extractPenPressureProfile(penA);
    const pasted = applyPenPressureProfile(penB, profile);
    expect(pasted.pressureCurveGamma).toBeCloseTo(0.65, 3);
    expect(pasted.pressureSmoothing).toBeCloseTo(0.55, 3);
    expect(pasted.pressureInputMin).toBeCloseTo(0.08, 3);
    expect(pasted.pressureInputMax).toBeCloseTo(0.88, 3);
    expect(pasted.ignoreGlobalPressureCurve).toBe(true);
    expect(pasted.opacitySensor?.usePressure).toBe(true);
    expect(pasted.opacitySensor?.pressureMin).toBeCloseTo(0.25, 3);
    expect(pasted.densitySensor?.usePressure).toBe(true);
    expect(pasted.sizeSensor?.useVelocity).toBe(true);
    expect((pasted as Partial<BrushSettings>).size).toBeUndefined();

    const factoryDefaults: Partial<BrushSettings> = {
      usePressure: true,
      minSizeFactor: 0.02,
      pressureCurve: CSP_PRESSURE_CURVE_PRESETS['g-pen'].points,
      pressureCurveGamma: 1.0,
      pressureSmoothing: DEFAULT_PRESSURE_SMOOTHING,
      pressureInputMin: 0,
      pressureInputMax: 1,
      ignoreGlobalPressureCurve: false,
      sizeSensor: {
        usePressure: true,
        pressureMin: 0.02,
        pressureCurve: CSP_PRESSURE_CURVE_PRESETS['g-pen'].points,
      },
    };
    const mergedB = { ...penB, ...pasted };
    expect(hasCustomPenPressure(mergedB, factoryDefaults)).toBe(true);

    const resetPatch = buildResetPenPressurePatch(mergedB, factoryDefaults);
    const resetB = { ...mergedB, ...resetPatch };
    expect(hasCustomPenPressure(resetB, factoryDefaults)).toBe(false);
    expect(resetB.size).toBe(42);
  });
});
