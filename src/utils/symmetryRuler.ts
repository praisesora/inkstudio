import { useCallback, useEffect, useRef, useState } from 'react';
import {
  SYMMETRY_RULER_CHANGE_EVENT,
  SYMMETRY_RULER_STORAGE_KEY,
  type NativeSymmetryMode,
} from './nativeEngineBridge';

export type SymmetryRulerMode = NativeSymmetryMode;

export interface SymmetryRulerState {
  enabled: boolean;
  visible: boolean;
  mode: SymmetryRulerMode;
  /** Normalized horizontal center in `[0..1]` of document width. */
  centerX: number;
  /** Normalized vertical center in `[0..1]` of document height. */
  centerY: number;
  /** Axis rotation angle in degrees `[-180..180]`. */
  angleDeg: number;
  /** Sector count for Radial / Kaleidoscope modes `[2..16]`. */
  radialCount: number;
  /** When true, on-canvas center/rotation handles are hidden & frozen for painting. */
  locked?: boolean;
}

export { SYMMETRY_RULER_STORAGE_KEY, SYMMETRY_RULER_CHANGE_EVENT };

export const DEFAULT_SYMMETRY_RULER: SymmetryRulerState = {
  enabled: false,
  visible: true,
  mode: 'vertical',
  centerX: 0.5,
  centerY: 0.5,
  angleDeg: 0,
  radialCount: 6,
  locked: false,
};

export const SYMMETRY_MODE_OPTIONS: ReadonlyArray<{
  id: Exclude<SymmetryRulerMode, 'off'>;
  label: string;
  shortLabel: string;
}> = [
  { id: 'vertical', label: 'Vertical', shortLabel: 'V' },
  { id: 'horizontal', label: 'Horizontal', shortLabel: 'H' },
  { id: 'quadrant', label: 'Quadrant', shortLabel: '4×' },
  { id: 'radial', label: 'Radial', shortLabel: 'Rad' },
  { id: 'kaleidoscope', label: 'Kaleidoscope', shortLabel: 'Kal' },
];

const VALID_SYMMETRY_MODES = new Set<SymmetryRulerMode>([
  'off',
  'vertical',
  'horizontal',
  'quadrant',
  'radial',
  'kaleidoscope',
]);

export function normalizeSymmetryAngleDeg(deg: number): number {
  if (!Number.isFinite(deg)) return 0;
  let a = ((deg + 180) % 360 + 360) % 360 - 180;
  if (a === -180) a = 180;
  return Math.max(-180, Math.min(180, Math.round(a)));
}

export function sanitizeSymmetryRulerState(raw: unknown): SymmetryRulerState {
  if (!raw || typeof raw !== 'object') return { ...DEFAULT_SYMMETRY_RULER };
  const obj = raw as Partial<SymmetryRulerState>;
  const mode =
    typeof obj.mode === 'string' && VALID_SYMMETRY_MODES.has(obj.mode as SymmetryRulerMode)
      ? (obj.mode as SymmetryRulerMode)
      : DEFAULT_SYMMETRY_RULER.mode;
  const cx = Number.isFinite(obj.centerX)
    ? Math.round(Math.max(0, Math.min(1, Number(obj.centerX))) * 10000) / 10000
    : 0.5;
  const cy = Number.isFinite(obj.centerY)
    ? Math.round(Math.max(0, Math.min(1, Number(obj.centerY))) * 10000) / 10000
    : 0.5;
  const angle = Number.isFinite(obj.angleDeg)
    ? Math.max(-180, Math.min(180, Math.round(Number(obj.angleDeg))))
    : 0;
  const count = Number.isFinite(obj.radialCount)
    ? Math.max(2, Math.min(16, Math.round(Number(obj.radialCount))))
    : 6;
  return {
    enabled: Boolean(obj.enabled),
    visible: obj.visible !== false,
    mode,
    centerX: cx,
    centerY: cy,
    angleDeg: angle,
    radialCount: count,
    locked: Boolean(obj.locked),
  };
}

export function readSymmetryRulerState(): SymmetryRulerState {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem(SYMMETRY_RULER_STORAGE_KEY);
      if (raw) return sanitizeSymmetryRulerState(JSON.parse(raw));
    }
  } catch {
    // Ignore storage read errors
  }
  return { ...DEFAULT_SYMMETRY_RULER };
}

export function writeSymmetryRulerState(next: SymmetryRulerState): SymmetryRulerState {
  const clean = sanitizeSymmetryRulerState(next);
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(SYMMETRY_RULER_STORAGE_KEY, JSON.stringify(clean));
    }
  } catch {
    // Ignore storage write errors
  }
  if (typeof window !== 'undefined' && typeof CustomEvent === 'function') {
    window.dispatchEvent(new CustomEvent(SYMMETRY_RULER_CHANGE_EVENT, { detail: { ...clean } }));
  }
  return clean;
}

export function updateSymmetryRulerState(
  patch: Partial<SymmetryRulerState>,
  base?: SymmetryRulerState
): SymmetryRulerState {
  const current = base ?? readSymmetryRulerState();
  const merged: SymmetryRulerState = { ...current, ...patch };
  if (merged.enabled && merged.mode === 'off') {
    merged.mode = 'vertical';
  }
  return writeSymmetryRulerState(merged);
}

export function useSymmetryRulerState(): [
  SymmetryRulerState,
  (patch: Partial<SymmetryRulerState>) => SymmetryRulerState,
] {
  const [symmetry, setSymmetry] = useState<SymmetryRulerState>(readSymmetryRulerState);
  const symmetryRef = useRef<SymmetryRulerState>(symmetry);
  symmetryRef.current = symmetry;

  useEffect(() => {
    if (typeof window === 'undefined') return;
    const handleEvent = (ev: Event) => {
      const detail = (ev as CustomEvent<SymmetryRulerState>).detail;
      if (detail && typeof detail === 'object') {
        const clean = sanitizeSymmetryRulerState(detail);
        symmetryRef.current = clean;
        setSymmetry(clean);
      }
    };
    const handleStorage = () => {
      const next = readSymmetryRulerState();
      symmetryRef.current = next;
      setSymmetry(next);
    };
    window.addEventListener(SYMMETRY_RULER_CHANGE_EVENT, handleEvent);
    window.addEventListener('storage', handleStorage);
    return () => {
      window.removeEventListener(SYMMETRY_RULER_CHANGE_EVENT, handleEvent);
      window.removeEventListener('storage', handleStorage);
    };
  }, []);

  const updateSymmetry = useCallback((patch: Partial<SymmetryRulerState>) => {
    const clean = updateSymmetryRulerState(patch, symmetryRef.current);
    symmetryRef.current = clean;
    setSymmetry(clean);
    return clean;
  }, []);

  return [symmetry, updateSymmetry];
}
