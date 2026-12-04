import type { BrushSettings, CspSensorConfig } from '../types/editor';
import {
  PRESSURE_CURVE_PRESETS,
  PressureCurvePoint,
  PressureCurvePreset,
  PressureCurveSettings,
} from '../types/settings';
import { CSP_PRESSURE_CURVE_PRESETS, evaluateFastSpline } from './brushMath';

export { PRESSURE_CURVE_PRESETS, CSP_PRESSURE_CURVE_PRESETS };

const MIN_POINT_SPACING_X = 0.02;

export const DEFAULT_PRESSURE_SMOOTHING = 0.35;
export const MIN_PRESSURE_GAMMA = 0.4;
export const MAX_PRESSURE_GAMMA = 2.5;
const SENSITIVITY_GAMMA_BASE = 2.5;

export const PEN_PRESSURE_PRESET_IDS = ['linear', 'soft', 'g-pen', 'firm', 'chisel'] as const;
export type PenPressurePresetId = (typeof PEN_PRESSURE_PRESET_IDS)[number] | 'custom';

export interface PenPressureCalibration {
  pressureCurve?: readonly PressureCurvePoint[] | null;
  pressureCurveGamma?: number;
  pressureInputMin?: number;
  pressureInputMax?: number;
  ignoreGlobalPressureCurve?: boolean;
}

export interface PenPressureProfile {
  usePressure: boolean;
  minSizeFactor: number;
  pressureCurve: PressureCurvePoint[];
  pressureCurveGamma: number;
  pressureSmoothing: number;
  pressureInputMin: number;
  pressureInputMax: number;
  ignoreGlobalPressureCurve: boolean;
  opacityPressureEnabled: boolean;
  opacityPressureMin: number;
  densityPressureEnabled: boolean;
  densityPressureMin: number;
}

/**
 * Clamps, sorts, and deduplicates pressure curve control points while pinning endpoints at x=0 and x=1.
 */
export function sanitizePressureCurvePoints(
  points?: readonly PressureCurvePoint[] | null
): PressureCurvePoint[] {
  if (!Array.isArray(points) || points.length < 2) {
    return [
      [0, 0],
      [1, 1],
    ];
  }

  const clamped: PressureCurvePoint[] = points
    .filter(
      (p) =>
        Array.isArray(p) &&
        p.length >= 2 &&
        typeof p[0] === 'number' &&
        typeof p[1] === 'number' &&
        Number.isFinite(p[0]) &&
        Number.isFinite(p[1])
    )
    .map(([x, y]) => [
      Math.max(0, Math.min(1, x)),
      Math.max(0, Math.min(1, y)),
    ]);

  if (clamped.length < 2) {
    return [
      [0, 0],
      [1, 1],
    ];
  }

  clamped.sort((a, b) => a[0] - b[0]);

  const dedup: PressureCurvePoint[] = [clamped[0]];
  for (let i = 1; i < clamped.length; i++) {
    const prev = dedup[dedup.length - 1];
    if (clamped[i][0] - prev[0] >= MIN_POINT_SPACING_X) {
      dedup.push(clamped[i]);
    } else if (i === clamped.length - 1) {
      dedup[dedup.length - 1] = clamped[i];
    }
  }

  if (dedup.length < 2) {
    return [
      [0, dedup[0][1]],
      [1, dedup[0][1]],
    ];
  }

  // Ensure endpoints span [0, 1]
  if (dedup[0][0] > 0.001) {
    dedup.unshift([0, dedup[0][1]]);
  } else {
    dedup[0] = [0, dedup[0][1]];
  }
  const lastIdx = dedup.length - 1;
  if (dedup[lastIdx][0] < 0.999) {
    dedup.push([1, dedup[lastIdx][1]]);
  } else {
    dedup[lastIdx] = [1, dedup[lastIdx][1]];
  }

  return dedup;
}

/**
 * Normalizes a potentially missing, legacy, or malformed PressureCurveSettings object.
 */
export function normalizePressureCurve(
  settings?: Partial<PressureCurveSettings> | null
): PressureCurveSettings {
  const validPresets: readonly PressureCurvePreset[] = ['linear', 'soft', 'hard', 'custom'];
  const preset: PressureCurvePreset =
    settings && typeof settings.preset === 'string' && validPresets.includes(settings.preset)
      ? settings.preset
      : 'linear';
  const enabled = typeof settings?.enabled === 'boolean' ? settings.enabled : true;
  const points = sanitizePressureCurvePoints(settings?.points);
  return { enabled, preset, points };
}

/**
 * Fast identity check to avoid unnecessary LUT lookups on default linear curve.
 */
export function isLinearPressureCurve(points?: readonly PressureCurvePoint[] | null): boolean {
  if (!Array.isArray(points) || points.length < 2) return true;
  if (points.length !== 2) return false;
  const p0 = points[0];
  const p1 = points[1];
  if (
    !Array.isArray(p0) ||
    !Array.isArray(p1) ||
    p0.length < 2 ||
    p1.length < 2 ||
    !Number.isFinite(p0[0]) ||
    !Number.isFinite(p0[1]) ||
    !Number.isFinite(p1[0]) ||
    !Number.isFinite(p1[1])
  ) {
    return true;
  }
  return (
    Math.abs(p0[0]) < 1e-4 &&
    Math.abs(p0[1]) < 1e-4 &&
    Math.abs(p1[0] - 1) < 1e-4 &&
    Math.abs(p1[1] - 1) < 1e-4
  );
}

/**
 * Evaluates the global stylus pressure curve in O(1) via precompiled 256-entry PCHIP spline LUT.
 * Input & output are clamped to [0, 1].
 */
export function evaluateGlobalPressureCurve(
  rawPressure: number,
  settings?: PressureCurveSettings | null
): number {
  if (!Number.isFinite(rawPressure) || rawPressure <= 0) return 0;
  const clamped = rawPressure >= 1 ? 1 : rawPressure;
  if (!settings || !settings.enabled || isLinearPressureCurve(settings.points)) {
    return clamped;
  }
  return evaluateFastSpline(clamped, settings.points);
}

/**
 * Samples the curve into N+1 points for SVG/Canvas plotting.
 */
export function samplePressureCurve(
  settings?: PressureCurveSettings | null,
  steps: number = 64
): PressureCurvePoint[] {
  const n = Math.max(2, Math.floor(steps));
  const out: PressureCurvePoint[] = new Array(n + 1);
  for (let i = 0; i <= n; i++) {
    const x = i / n;
    out[i] = [x, evaluateGlobalPressureCurve(x, settings)];
  }
  return out;
}

/**
 * Creates a fresh preset PressureCurveSettings object.
 */
export function createPressureCurvePreset(
  preset: Exclude<PressureCurvePreset, 'custom'>,
  enabled: boolean = true
): PressureCurveSettings {
  const pts = PRESSURE_CURVE_PRESETS[preset] ?? PRESSURE_CURVE_PRESETS.linear;
  return {
    enabled,
    preset: PRESSURE_CURVE_PRESETS[preset] ? preset : 'linear',
    points: pts.map(([x, y]) => [x, y] as PressureCurvePoint),
  };
}

/**
 * Computes effective stroke/dab opacity modulated by pressure and optional global pressure curve.
 */
export function calculatePressureOpacity(
  baseOpacity: number,
  pressure: number,
  usePressure: boolean,
  minOpacityFactor: number = 0.0,
  globalCurve?: PressureCurveSettings | null
): number {
  const safeBase = Math.max(0, Math.min(1, Number.isFinite(baseOpacity) ? baseOpacity : 1));
  if (!usePressure) return safeBase;
  const p = globalCurve
    ? evaluateGlobalPressureCurve(pressure, globalCurve)
    : Math.max(0, Math.min(1, Number.isFinite(pressure) ? pressure : 0));
  const minFloor = Math.max(0, Math.min(1, minOpacityFactor));
  return Math.max(0, Math.min(1, safeBase * (minFloor + (1 - minFloor) * p)));
}

/**
 * Clamps and validates a pen's input pressure activation threshold (`inputMin`) and saturation ceiling (`inputMax`).
 * Guarantees `0 <= inputMin <= 0.95` and `inputMin + 0.05 <= inputMax <= 1.0`.
 */
export function sanitizePressureInputRange(
  inputMin?: number | null,
  inputMax?: number | null
): { inputMin: number; inputMax: number } {
  const lo =
    typeof inputMin === 'number' && Number.isFinite(inputMin)
      ? Math.max(0, Math.min(0.95, inputMin))
      : 0;
  const rawHi =
    typeof inputMax === 'number' && Number.isFinite(inputMax)
      ? Math.max(0.05, Math.min(1, inputMax))
      : 1;
  const hi = Math.max(lo + 0.05, Math.min(1, rawHi));
  return { inputMin: lo, inputMax: hi };
}

/**
 * Clamps a pen's pressure sensitivity gamma to `[0.4, 2.5]` (neutral `1.0`).
 */
export function clampPressureGamma(gamma?: number | null): number {
  if (typeof gamma !== 'number' || !Number.isFinite(gamma)) return 1.0;
  return Math.max(MIN_PRESSURE_GAMMA, Math.min(MAX_PRESSURE_GAMMA, gamma));
}

/**
 * Converts a pen's pressure gamma (`0.4` soft .. `1.0` neutral .. `2.5` firm)
 * to a symmetric user-facing Sensitivity value in `[-100, +100]`:
 * - `+100` = softest / most sensitive to light touches (`gamma = 0.4`)
 * - `0`    = balanced / neutral (`gamma = 1.0`)
 * - `-100` = firmest / requires heavier pressure (`gamma = 2.5`)
 */
export function pressureGammaToSensitivity(gamma?: number | null): number {
  const g = clampPressureGamma(gamma);
  const raw = (-Math.log(g) / Math.log(SENSITIVITY_GAMMA_BASE)) * 100;
  const rounded = Math.max(-100, Math.min(100, Math.round(raw)));
  return rounded === 0 ? 0 : rounded;
}

/**
 * Converts a user-facing Sensitivity value in `[-100, +100]` to a gamma in `[0.4, 2.5]`.
 */
export function pressureSensitivityToGamma(sensitivity: number): number {
  if (typeof sensitivity !== 'number' || !Number.isFinite(sensitivity)) return 1.0;
  const clamped = Math.max(-100, Math.min(100, sensitivity));
  if (Math.abs(clamped) < 1e-4) return 1.0;
  const gamma = Math.pow(SENSITIVITY_GAMMA_BASE, -clamped / 100);
  return Math.round(clampPressureGamma(gamma) * 1000) / 1000;
}

/**
 * Clamps per-pen 1-Euro pressure smoothing intensity (`0..1`, default `0.35`).
 */
export function clampPressureSmoothing(smoothing?: number | null): number {
  if (typeof smoothing !== 'number' || !Number.isFinite(smoothing)) {
    return DEFAULT_PRESSURE_SMOOTHING;
  }
  return Math.max(0, Math.min(1, smoothing));
}

/**
 * Applies per-pen input range remap (`[inputMin, inputMax] -> [0, 1]`) and sensitivity gamma (`p^gamma`).
 * Exact identity when `inputMin=0`, `inputMax=1`, and `gamma=1.0`.
 */
export function applyPenPressureInputCalibration(
  pressure: number,
  inputMin?: number | null,
  inputMax?: number | null,
  gamma?: number | null
): number {
  if (!Number.isFinite(pressure) || pressure <= 0) return 0;
  const clamped = pressure >= 1 ? 1 : pressure;
  const { inputMin: lo, inputMax: hi } = sanitizePressureInputRange(inputMin, inputMax);
  const ranged =
    lo > 1e-4 || hi < 1 - 1e-4
      ? Math.max(0, Math.min(1, (clamped - lo) / (hi - lo)))
      : clamped;
  const g =
    typeof gamma === 'number' && Number.isFinite(gamma)
      ? Math.max(0.2, Math.min(5.0, gamma))
      : 1.0;
  if (Math.abs(g - 1.0) > 1e-4) {
    return Math.max(0, Math.min(1, Math.pow(ranged, g)));
  }
  return ranged;
}

/**
 * Evaluates the full effective pressure response for a specific pen:
 * 1. Optional Global Pen Pressure Curve (skipped when `ignoreGlobalPressureCurve` is true)
 * 2. Per-pen input range `[inputMin, inputMax]` + sensitivity `gamma`
 * 3. Per-pen PCHIP spline `pressureCurve`
 */
export function evaluatePenPressureCurve(
  rawPressure: number,
  calibration?: PenPressureCalibration | null,
  globalCurve?: PressureCurveSettings | null
): number {
  if (!Number.isFinite(rawPressure) || rawPressure <= 0) return 0;
  const clamped = rawPressure >= 1 ? 1 : rawPressure;
  const afterGlobal =
    calibration?.ignoreGlobalPressureCurve || !globalCurve
      ? clamped
      : evaluateGlobalPressureCurve(clamped, globalCurve);
  const calibrated = applyPenPressureInputCalibration(
    afterGlobal,
    calibration?.pressureInputMin,
    calibration?.pressureInputMax,
    calibration?.pressureCurveGamma
  );
  const pts = calibration?.pressureCurve;
  if (Array.isArray(pts) && pts.length >= 2 && !isLinearPressureCurve(pts)) {
    return Math.max(0, Math.min(1, evaluateFastSpline(calibrated, pts)));
  }
  return calibrated;
}

/**
 * Samples a pen's combined pressure response (input range + sensitivity gamma + control spline)
 * into `steps + 1` points for live curve plotting.
 */
export function samplePenPressureCurve(
  calibration?: PenPressureCalibration | null,
  steps: number = 64
): PressureCurvePoint[] {
  const n = Math.max(2, Math.floor(steps));
  const out: PressureCurvePoint[] = new Array(n + 1);
  const localCal: PenPressureCalibration = {
    ...calibration,
    ignoreGlobalPressureCurve: true,
  };
  for (let i = 0; i <= n; i++) {
    const x = i / n;
    out[i] = [x, evaluatePenPressureCurve(x, localCal, null)];
  }
  return out;
}

export function arePressureCurvesEqual(
  a?: readonly PressureCurvePoint[] | null,
  b?: readonly PressureCurvePoint[] | null,
  eps: number = 0.015
): boolean {
  const sa = sanitizePressureCurvePoints(a);
  const sb = sanitizePressureCurvePoints(b);
  if (sa.length !== sb.length) return false;
  for (let i = 0; i < sa.length; i++) {
    if (Math.abs(sa[i][0] - sb[i][0]) > eps || Math.abs(sa[i][1] - sb[i][1]) > eps) {
      return false;
    }
  }
  return true;
}

/**
 * Detects whether a set of pressure curve control points matches a built-in global or pen preset.
 */
export function detectMatchingPressurePreset(
  points?: readonly PressureCurvePoint[] | null,
  mode: 'global' | 'pen' = 'global'
): string {
  const clean = sanitizePressureCurvePoints(points);
  if (mode === 'global') {
    for (const id of ['linear', 'soft', 'hard'] as const) {
      if (arePressureCurvesEqual(clean, PRESSURE_CURVE_PRESETS[id])) {
        return id;
      }
    }
    return 'custom';
  }
  for (const id of PEN_PRESSURE_PRESET_IDS) {
    const preset = CSP_PRESSURE_CURVE_PRESETS[id];
    if (preset && arePressureCurvesEqual(clean, preset.points)) {
      return id;
    }
  }
  return 'custom';
}

/**
 * Resolves the effective per-pen pressure curve control points from BrushSettings
 * (prefers `pressureCurve`, falls back to `sizeSensor.pressureCurve`, then linear `[[0,0],[1,1]]`).
 */
export function resolveEffectiveBrushPressureCurve(
  bs?: Partial<BrushSettings> | null
): PressureCurvePoint[] {
  if (Array.isArray(bs?.pressureCurve) && bs.pressureCurve.length >= 2) {
    return sanitizePressureCurvePoints(bs.pressureCurve);
  }
  if (Array.isArray(bs?.sizeSensor?.pressureCurve) && bs.sizeSensor.pressureCurve.length >= 2) {
    return sanitizePressureCurvePoints(bs.sizeSensor.pressureCurve);
  }
  return [
    [0, 0],
    [1, 1],
  ];
}

/**
 * Builds a unified patch for toggling pen pressure on a brush so top-level `usePressure`
 * and `sizeSensor.usePressure` never drift out of sync.
 */
export function buildPenPressureTogglePatch(
  bs: Partial<BrushSettings>,
  enabled: boolean
): Partial<BrushSettings> {
  if (bs.sizeSensor) {
    return {
      usePressure: enabled,
      sizeSensor: {
        ...bs.sizeSensor,
        usePressure: enabled,
      },
    };
  }
  return { usePressure: enabled };
}

/**
 * Builds a unified patch for updating a pen's minimum size at zero pressure, keeping
 * `minSizeFactor` and `sizeSensor.pressureMin` synchronized.
 */
export function buildPenMinSizePatch(
  bs: Partial<BrushSettings>,
  minSizeFactor: number
): Partial<BrushSettings> {
  const clamped = Math.max(0, Math.min(1, Number.isFinite(minSizeFactor) ? minSizeFactor : 0));
  if (bs.sizeSensor) {
    return {
      minSizeFactor: clamped,
      sizeSensor: {
        ...bs.sizeSensor,
        pressureMin: clamped,
      },
    };
  }
  return { minSizeFactor: clamped };
}

/**
 * Builds a unified patch for updating a pen's pressure curve, keeping
 * `pressureCurve` and `sizeSensor.pressureCurve` synchronized across Stamp, Ribbon, and Bristle engines.
 */
export function buildPenPressureCurvePatch(
  bs: Partial<BrushSettings>,
  points: readonly PressureCurvePoint[]
): Partial<BrushSettings> {
  const clean = sanitizePressureCurvePoints(points);
  if (bs.sizeSensor) {
    return {
      pressureCurve: clean,
      sizeSensor: {
        ...bs.sizeSensor,
        pressureCurve: clean,
      },
    };
  }
  return { pressureCurve: clean };
}

/**
 * Extracts a portable snapshot of a pen's pressure sensitivity configuration for Copy/Paste between pens.
 */
export function extractPenPressureProfile(bs: Partial<BrushSettings>): PenPressureProfile {
  const { inputMin, inputMax } = sanitizePressureInputRange(
    bs.pressureInputMin,
    bs.pressureInputMax
  );
  return {
    usePressure: bs.usePressure !== false,
    minSizeFactor: Math.max(0, Math.min(1, bs.minSizeFactor ?? bs.sizeSensor?.pressureMin ?? 0.05)),
    pressureCurve: resolveEffectiveBrushPressureCurve(bs),
    pressureCurveGamma: clampPressureGamma(bs.pressureCurveGamma),
    pressureSmoothing: clampPressureSmoothing(bs.pressureSmoothing),
    pressureInputMin: inputMin,
    pressureInputMax: inputMax,
    ignoreGlobalPressureCurve: Boolean(bs.ignoreGlobalPressureCurve),
    opacityPressureEnabled: Boolean(bs.opacitySensor?.usePressure),
    opacityPressureMin: Math.max(0, Math.min(1, bs.opacitySensor?.pressureMin ?? 0)),
    densityPressureEnabled: Boolean(bs.densitySensor?.usePressure),
    densityPressureMin: Math.max(0, Math.min(1, bs.densitySensor?.pressureMin ?? 0)),
  };
}

/**
 * Applies a copied `PenPressureProfile` onto a target brush without overwriting its tip,
 * size, color, stabilization, or non-pressure sensors (tilt, velocity, distance, random).
 */
export function applyPenPressureProfile(
  targetBs: Partial<BrushSettings>,
  profile: PenPressureProfile
): Partial<BrushSettings> {
  const cleanCurve = sanitizePressureCurvePoints(profile.pressureCurve);
  const { inputMin, inputMax } = sanitizePressureInputRange(
    profile.pressureInputMin,
    profile.pressureInputMax
  );
  const nextOpacitySensor: CspSensorConfig | undefined =
    profile.opacityPressureEnabled || targetBs.opacitySensor
      ? {
          ...(targetBs.opacitySensor || {}),
          usePressure: profile.opacityPressureEnabled,
          pressureMin: Math.max(0, Math.min(1, profile.opacityPressureMin)),
        }
      : undefined;
  const nextDensitySensor: CspSensorConfig | undefined =
    profile.densityPressureEnabled || targetBs.densitySensor
      ? {
          ...(targetBs.densitySensor || {}),
          usePressure: profile.densityPressureEnabled,
          pressureMin: Math.max(0, Math.min(1, profile.densityPressureMin)),
        }
      : undefined;

  return {
    usePressure: profile.usePressure,
    minSizeFactor: Math.max(0, Math.min(1, profile.minSizeFactor)),
    pressureCurve: cleanCurve,
    pressureCurveGamma: clampPressureGamma(profile.pressureCurveGamma),
    pressureSmoothing: clampPressureSmoothing(profile.pressureSmoothing),
    pressureInputMin: inputMin,
    pressureInputMax: inputMax,
    ignoreGlobalPressureCurve: Boolean(profile.ignoreGlobalPressureCurve),
    ...(targetBs.sizeSensor
      ? {
          sizeSensor: {
            ...targetBs.sizeSensor,
            usePressure: profile.usePressure,
            pressureMin: Math.max(0, Math.min(1, profile.minSizeFactor)),
            pressureCurve: cleanCurve,
          },
        }
      : {}),
    opacitySensor: nextOpacitySensor,
    densitySensor: nextDensitySensor,
  };
}

/**
 * Builds a patch that resets ONLY the pressure sensitivity properties of a pen back to its
 * factory defaults while preserving the user's brush size, opacity, stabilization, color, etc.
 */
export function buildResetPenPressurePatch(
  currentBs: Partial<BrushSettings>,
  factoryDefaults?: Partial<BrushSettings> | null
): Partial<BrushSettings> {
  const defUsePressure = factoryDefaults?.usePressure ?? true;
  const defMinSize = factoryDefaults?.minSizeFactor ?? 0.05;
  const defCurve = factoryDefaults
    ? resolveEffectiveBrushPressureCurve(factoryDefaults)
    : ([
        [0, 0],
        [1, 1],
      ] as PressureCurvePoint[]);
  const defGamma = clampPressureGamma(factoryDefaults?.pressureCurveGamma);
  const defSmooth = clampPressureSmoothing(factoryDefaults?.pressureSmoothing);
  const { inputMin: defInMin, inputMax: defInMax } = sanitizePressureInputRange(
    factoryDefaults?.pressureInputMin,
    factoryDefaults?.pressureInputMax
  );
  const defIgnoreGlobal = Boolean(factoryDefaults?.ignoreGlobalPressureCurve);

  const patch: Partial<BrushSettings> = {
    usePressure: defUsePressure,
    minSizeFactor: defMinSize,
    pressureCurve: defCurve,
    pressureCurveGamma: defGamma,
    pressureSmoothing: defSmooth,
    pressureInputMin: defInMin,
    pressureInputMax: defInMax,
    ignoreGlobalPressureCurve: defIgnoreGlobal,
  };

  if (factoryDefaults?.sizeSensor) {
    patch.sizeSensor = {
      ...(currentBs.sizeSensor || {}),
      usePressure: factoryDefaults.sizeSensor.usePressure ?? defUsePressure,
      pressureMin: factoryDefaults.sizeSensor.pressureMin ?? defMinSize,
      pressureCurve: factoryDefaults.sizeSensor.pressureCurve
        ? sanitizePressureCurvePoints(factoryDefaults.sizeSensor.pressureCurve)
        : defCurve,
    };
  } else if (currentBs.sizeSensor) {
    patch.sizeSensor = {
      ...currentBs.sizeSensor,
      usePressure: defUsePressure,
      pressureMin: defMinSize,
      pressureCurve: defCurve,
    };
  }

  if (factoryDefaults?.opacitySensor) {
    patch.opacitySensor = {
      ...(currentBs.opacitySensor || {}),
      usePressure: factoryDefaults.opacitySensor.usePressure,
      pressureMin: factoryDefaults.opacitySensor.pressureMin ?? 0,
      pressureCurve: factoryDefaults.opacitySensor.pressureCurve
        ? sanitizePressureCurvePoints(factoryDefaults.opacitySensor.pressureCurve)
        : undefined,
    };
  } else if (currentBs.opacitySensor) {
    patch.opacitySensor = {
      ...currentBs.opacitySensor,
      usePressure: false,
      pressureMin: 0,
      pressureCurve: undefined,
    };
  }

  if (factoryDefaults?.densitySensor) {
    patch.densitySensor = {
      ...(currentBs.densitySensor || {}),
      usePressure: factoryDefaults.densitySensor.usePressure,
      pressureMin: factoryDefaults.densitySensor.pressureMin ?? 0,
      pressureCurve: factoryDefaults.densitySensor.pressureCurve
        ? sanitizePressureCurvePoints(factoryDefaults.densitySensor.pressureCurve)
        : undefined,
    };
  } else if (currentBs.densitySensor) {
    patch.densitySensor = {
      ...currentBs.densitySensor,
      usePressure: false,
      pressureMin: 0,
      pressureCurve: undefined,
    };
  }

  return patch;
}

/**
 * Returns true if the pen's pressure sensitivity differs meaningfully from its factory defaults
 * (or from default neutral settings when no factory defaults are supplied).
 */
export function hasCustomPenPressure(
  bs: Partial<BrushSettings>,
  factoryDefaults?: Partial<BrushSettings> | null
): boolean {
  const defUsePressure = factoryDefaults?.usePressure ?? true;
  if ((bs.usePressure !== false) !== defUsePressure) return true;

  const curGamma = clampPressureGamma(bs.pressureCurveGamma);
  const defGamma = clampPressureGamma(factoryDefaults?.pressureCurveGamma);
  if (Math.abs(curGamma - defGamma) > 0.02) return true;

  const curSmooth = clampPressureSmoothing(bs.pressureSmoothing);
  const defSmooth = clampPressureSmoothing(factoryDefaults?.pressureSmoothing);
  if (Math.abs(curSmooth - defSmooth) > 0.02) return true;

  const curRange = sanitizePressureInputRange(bs.pressureInputMin, bs.pressureInputMax);
  const defRange = sanitizePressureInputRange(
    factoryDefaults?.pressureInputMin,
    factoryDefaults?.pressureInputMax
  );
  if (
    Math.abs(curRange.inputMin - defRange.inputMin) > 0.01 ||
    Math.abs(curRange.inputMax - defRange.inputMax) > 0.01
  ) {
    return true;
  }

  if (Boolean(bs.ignoreGlobalPressureCurve) !== Boolean(factoryDefaults?.ignoreGlobalPressureCurve)) {
    return true;
  }

  const curCurve = resolveEffectiveBrushPressureCurve(bs);
  const defCurve = factoryDefaults
    ? resolveEffectiveBrushPressureCurve(factoryDefaults)
    : ([
        [0, 0],
        [1, 1],
      ] as PressureCurvePoint[]);
  if (!arePressureCurvesEqual(curCurve, defCurve, 0.015)) return true;

  const curOp = Boolean(bs.opacitySensor?.usePressure);
  const defOp = Boolean(factoryDefaults?.opacitySensor?.usePressure);
  if (curOp !== defOp) return true;

  const curDens = Boolean(bs.densitySensor?.usePressure);
  const defDens = Boolean(factoryDefaults?.densitySensor?.usePressure);
  if (curDens !== defDens) return true;

  if (factoryDefaults?.minSizeFactor !== undefined) {
    const curMin = bs.minSizeFactor ?? factoryDefaults.minSizeFactor;
    if (Math.abs(curMin - factoryDefaults.minSizeFactor) > 0.015) return true;
  }

  return false;
}
