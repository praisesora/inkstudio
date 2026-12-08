import type { LayerItem, ToneDotShape } from '../types/editor';
import { SURFACE_TEXTURE_CATALOG } from './proceduralBrushTips';

export interface ToneShapeMeta {
  id: ToneDotShape;
  /** English label (translated through `t()`), following Clip Studio Paint naming. */
  label: string;
}

/** Dot shapes in Clip Studio Paint EX menu order, then InkStudio extras. */
export const TONE_SHAPE_CATALOG: ToneShapeMeta[] = [
  { id: 'circle', label: 'Circle' },
  { id: 'square', label: 'Square' },
  { id: 'diamond', label: 'Lozenge' },
  { id: 'line', label: 'Line' },
  { id: 'cross', label: 'Cross' },
  { id: 'ellipse', label: 'Ellipse' },
  { id: 'noise', label: 'Noise' },
  { id: 'sugar-plum', label: 'Sugar plum' },
  { id: 'asterisk', label: 'Asterisk' },
  { id: 'star', label: 'Star' },
  { id: 'carrot', label: 'Carrot' },
  { id: 'cherry-round', label: 'Cherry (round)' },
  { id: 'cherry-mid', label: 'Cherry (medium)' },
  { id: 'cherry-thin', label: 'Cherry (thin)' },
  { id: 'flower-round', label: 'Flower (round)' },
  { id: 'flower-mid', label: 'Flower (medium)' },
  { id: 'flower-thin', label: 'Flower (thin)' },
  { id: 'clover-round', label: 'Clover (round)' },
  { id: 'clover-thin', label: 'Clover (thin)' },
  { id: 'ninja-star', label: 'Ninja star' },
  { id: 'gem', label: 'Diamond' },
  { id: 'heart', label: 'Heart' },
  { id: 'clubs', label: 'Club' },
  { id: 'spades', label: 'Spade' },
  { id: 'euclidean', label: 'Euclidean' },
  { id: 'texture', label: 'Texture' },
];

const SHAPE_IDS: ReadonlySet<string> = new Set(TONE_SHAPE_CATALOG.map((s) => s.id));

export function isToneDotShape(value: unknown): value is ToneDotShape {
  return typeof value === 'string' && SHAPE_IDS.has(value);
}

/** Shapes the frequency / angle lattice applies to (everything except noise & texture). */
export function toneShapeUsesLattice(shape: ToneDotShape | undefined): boolean {
  return shape !== 'noise' && shape !== 'texture';
}

export interface ToneBuiltinTextureMeta {
  /** Engine texture key: `tone:<id>` or `paper:<id>`. */
  id: string;
  label: string;
  group: 'tone' | 'paper';
}

/** Built-in tone textures (procedural, engine side) followed by the paper surface library. */
export const TONE_BUILTIN_TEXTURES: ToneBuiltinTextureMeta[] = [
  { id: 'tone:pebble', label: 'Pebble leather', group: 'tone' },
  { id: 'tone:coarse-pebble', label: 'Coarse pebble', group: 'tone' },
  { id: 'tone:grain', label: 'Sand grain', group: 'tone' },
  { id: 'tone:rough', label: 'Rough print', group: 'tone' },
  { id: 'tone:cloud', label: 'Cloud', group: 'tone' },
  { id: 'paper:default', label: 'Drawing paper', group: 'paper' },
  ...SURFACE_TEXTURE_CATALOG.map(
    (s): ToneBuiltinTextureMeta => ({ id: `paper:${s.id}`, label: s.label, group: 'paper' })
  ),
];

export const DEFAULT_TONE_TEXTURE_ID = 'tone:pebble';
/** Default texture when dot roughening is first enabled. */
export const DEFAULT_ROUGHEN_TEXTURE_ID = 'tone:rough';

export function builtinToneTextureMeta(id: string | undefined): ToneBuiltinTextureMeta | undefined {
  if (!id) return undefined;
  return TONE_BUILTIN_TEXTURES.find((t) => t.id === id);
}

export const TONE_DEFAULTS = {
  noiseSize: 2,
  noiseFactor: 30,
  textureScale: 100,
  textureMix: 0,
} as const;

/** Clamps / sanitizes the extended tone fields of a layer patch. */
export function sanitizeTonePatch(
  patch: Partial<LayerItem>
): Partial<LayerItem> {
  const out: Partial<LayerItem> = { ...patch };
  const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));
  if (out.toneFrequency !== undefined) out.toneFrequency = clamp(Math.round(out.toneFrequency * 2) / 2, 5, 85);
  if (out.toneAngle !== undefined) out.toneAngle = clamp(Math.round(out.toneAngle), 0, 90);
  if (out.toneDensity !== undefined) out.toneDensity = clamp(Math.round(out.toneDensity), 1, 100);
  if (out.toneNoiseSize !== undefined) out.toneNoiseSize = clamp(out.toneNoiseSize, 0.5, 32);
  if (out.toneNoiseFactor !== undefined) out.toneNoiseFactor = clamp(Math.round(out.toneNoiseFactor), 0, 100);
  if (out.toneTextureScale !== undefined) out.toneTextureScale = clamp(Math.round(out.toneTextureScale), 10, 800);
  if (out.toneTextureMix !== undefined) out.toneTextureMix = clamp(Math.round(out.toneTextureMix), 0, 100);
  if (out.toneOffsetX !== undefined) out.toneOffsetX = Math.round(out.toneOffsetX);
  if (out.toneOffsetY !== undefined) out.toneOffsetY = Math.round(out.toneOffsetY);
  if (out.toneDotShape !== undefined && !isToneDotShape(out.toneDotShape)) delete out.toneDotShape;
  if (out.toneTextureId === '') out.toneTextureId = undefined;
  return out;
}
