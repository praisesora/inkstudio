import {
  BrushCategory,
  BrushPresetId,
  BrushSettings,
  CspSubTip,
} from '../types/editor';
import { CSP_PRESSURE_CURVE_PRESETS } from './brushMath';
import {
  generateRealGPenTip,
  generateRoughPenRibbonTip,
  generateCalligraphyTip,
  getSurfaceTextureGradField,
} from './proceduralBrushTips';

import {
  DECORATION_BRUSHES,
  DECORATION_BRUSH_SECTIONS,
  DEFAULT_DECORATION_PRESET_ID,
  isDecorationCategory,
  isDecorationPresetId,
  resolveStaticBrushAssetUrl,
} from './decorationBrushes';

export {
  DECORATION_BRUSHES,
  DECORATION_BRUSH_SECTIONS,
  DEFAULT_DECORATION_PRESET_ID,
  isDecorationCategory,
  isDecorationPresetId,
  resolveStaticBrushAssetUrl,
};

export interface StaticBrushTip {
  assetPath: string;
  width: number;
  height: number;
  isColor?: boolean;
  isDualToneTip?: boolean;
}

export interface BuiltinBrushDefinition {
  id: BrushPresetId;
  category: BrushCategory;
  name: string;
  badge: string;
  badgeBg: string;
  badgeText: string;
  badgeBorder: string;
  desc: string;
  icon: 'pen' | 'pencil' | 'paintbrush' | 'droplets' | 'palette' | 'sparkles';
  settings: Partial<BrushSettings>;
  tipGenerator?: () => string; // Returns Base64 PNG data URL
  subTipGenerators?: Array<() => string>; // Multi-tip procedural generators (e.g., Rough Pen ribbon)
  subTipDimensions?: { width: number; height: number }; // Explicit dimensions for subTips metadata (default 256x256)
  staticTips?: StaticBrushTip[]; // Pre-extracted static PNG brush tips (e.g., CSP Decoration brushes)
  dualTipGenerator?: () => string; // Optional secondary tip generator for built-in Dual Brushes
  paperTextureGenerator?: () => string; // Returns seamless Base64 PNG data URL
}

export interface BuiltinBrushSection {
  id: BrushCategory;
  label: string;
}

export const BUILTIN_BRUSH_SECTIONS: BuiltinBrushSection[] = [
  { id: 'pen', label: 'Pen' },
  { id: 'sketch', label: 'Sketch' },
  { id: 'brush', label: 'Brush' },
  { id: 'blend', label: 'Blend' },
  { id: 'natural-paint', label: 'Natural Paint' },
  { id: 'texture-fx', label: 'Texture & FX' },
];

export const ALL_BUILTIN_BRUSH_SECTIONS: BuiltinBrushSection[] = [
  ...BUILTIN_BRUSH_SECTIONS,
  ...DECORATION_BRUSH_SECTIONS,
];

const preloadedTipImages = new Map<string, HTMLImageElement>();
export function getPreloadedBuiltinTipImage(dataUrl: string): HTMLImageElement | undefined {
  if (!dataUrl || typeof Image === 'undefined') return undefined;
  const cached = preloadedTipImages.get(dataUrl);
  if (cached) return cached;
  const img = new Image();
  img.crossOrigin = 'anonymous';
  img.src = dataUrl;
  if (typeof img.decode === 'function') {
    img.decode().catch(() => {});
  }
  preloadedTipImages.set(dataUrl, img);
  return img;
}

export const BUILTIN_BRUSHES: BuiltinBrushDefinition[] = [
  // =========================================================================
  // PEN SECTION (PORTED & ADAPTED FROM OFFICIAL CSP PEN BRUSHES)
  // =========================================================================
  {
    id: 'g-pen',
    category: 'pen',
    name: 'G-Pen',
    badge: 'Pen',
    badgeBg: 'bg-indigo-500/15',
    badgeText: 'text-indigo-300',
    badgeBorder: 'border-indigo-500/30',
    desc: 'Classic CSP G-Pen — Razor-Sharp Pressure Taper & Pen Tilt Swell',
    icon: 'pen',
    settings: {
      size: 12,
      minSizeFactor: 0.03,
      flow: 1.0,
      opacity: 1.0,
      hardness: 1.0,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 10,
      sharpCorners: true,
      usePressure: true,
      useTilt: true,
      smoothing: true,
      pressureCurve: [
        [0.0, 0.0],
        [1.0, 1.0],
      ],
      sizeSensor: {
        usePressure: true,
        pressureMin: 0.0,
        pressureCurve: [
          [0.0, 0.0],
          [1.0, 1.0],
        ],
        useTilt: true,
        tiltMin: 1.0,
        tiltMax: 1.5,
        tiltCurve: [
          [0.0, 1.0],
          [0.2455, 0.9273],
          [0.3909, 0.4],
          [0.6545, 0.0],
          [1.0, 0.0],
        ],
      },
      useGpu: true,
    },
  },
  {
    id: 'real-g-pen',
    category: 'pen',
    name: 'Real G-Pen',
    badge: 'Pen',
    badgeBg: 'bg-indigo-500/15',
    badgeText: 'text-indigo-300',
    badgeBorder: 'border-indigo-500/30',
    desc: 'Authentic CSP Dip-Pen Nib — Jagged Porous Mask, Concave J-Curve & Pressure Nib Spread',
    icon: 'pen',
    tipGenerator: generateRealGPenTip,
    settings: {
      size: 10,
      minSizeFactor: 0.02,
      flow: 1.0,
      opacity: 1.0,
      hardness: 1.0,
      antiAlias: 2,
      thickness: 0.85,
      thicknessVertical: false,
      spacing: 0.07,
      stabilization: 9,
      sharpCorners: true,
      usePressure: true,
      useTilt: true,
      smoothing: true,
      customTipAngleDynamics: 'random',
      customTipRotationRandomScale: 1.0,
      pressureCurve: [
        [0.0, 0.0],
        [0.7455, 0.2545],
        [1.0, 1.0],
      ],
      sizeSensor: {
        usePressure: true,
        pressureMin: 0.0,
        pressureCurve: [
          [0.0, 0.0],
          [0.7455, 0.2545],
          [1.0, 1.0],
        ],
        useTilt: true,
        tiltMin: 1.0,
        tiltMax: 1.5,
        tiltCurve: [
          [0.0, 1.0],
          [0.2182, 0.9455],
          [0.4818, 0.2],
          [0.8, 0.0],
          [1.0, 0.0],
        ],
      },
      thicknessSensor: {
        usePressure: true,
        pressureMin: 0.5,
        pressureCurve: [
          [0.0, 0.0],
          [0.3455, 0.0],
          [0.6636, 0.9545],
          [1.0, 1.0],
        ],
      },
      useGpu: true,
    },
  },
  {
    id: 'textured-pen',
    category: 'pen',
    name: 'Textured Pen',
    badge: 'Pen',
    badgeBg: 'bg-indigo-500/15',
    badgeText: 'text-indigo-300',
    badgeBorder: 'border-indigo-500/30',
    desc: 'Authentic CSP Textured Pen — Random-Rotated Elliptical Nib with Compare-Density Edge Tooth',
    icon: 'pen',
    settings: {
      size: 12,
      minSizeFactor: 0.04,
      flow: 1.0,
      opacity: 1.0,
      hardness: 0.6,
      antiAlias: 1,
      thickness: 0.6,
      thicknessVertical: true,
      spacing: 0.1,
      stabilization: 8,
      sharpCorners: true,
      usePressure: true,
      useTilt: false,
      smoothing: true,
      customTipAngleDynamics: 'random',
      customTipRotationRandomScale: 1.0,
      brushCombineMode: 'compare-density',
      pressureCurve: [
        [0.0, 0.0],
        [1.0, 1.0],
      ],
      sizeSensor: {
        usePressure: true,
        pressureMin: 0.0,
        pressureCurve: [
          [0.0, 0.0],
          [1.0, 1.0],
        ],
      },
      useGpu: true,
    },
  },
  {
    id: 'rough-pen',
    category: 'pen',
    name: 'Rough Pen',
    badge: 'Pen',
    badgeBg: 'bg-indigo-500/15',
    badgeText: 'text-indigo-300',
    badgeBorder: 'border-indigo-500/30',
    desc: 'CSP Ribbon Rough Ink Pen — Organic Tiling Ink Strand with Pressure, Tilt & Velocity Dynamics',
    icon: 'pen',
    subTipGenerators: [
      () => generateRoughPenRibbonTip(0),
      () => generateRoughPenRibbonTip(1),
      () => generateRoughPenRibbonTip(2),
    ],
    subTipDimensions: { width: 64, height: 512 },
    settings: {
      size: 11,
      minSizeFactor: 0.04,
      flow: 1.0,
      opacity: 1.0,
      hardness: 1.0,
      antiAlias: 1,
      thickness: 1.5,
      thicknessVertical: true,
      spacing: 0.08,
      stabilization: 8,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      useVelocity: true,
      smoothing: true,
      isRibbon: true,
      subTipOrder: 'random',
      flipH: 'alternate',
      flipV: 'alternate',
      pressureCurve: [
        [0.0, 0.0],
        [1.0, 1.0],
      ],
      sizeSensor: {
        usePressure: true,
        pressureMin: 0.0,
        pressureCurve: [
          [0.0, 0.0],
          [1.0, 1.0],
        ],
        useTilt: true,
        tiltMin: 1.0,
        tiltMax: 2.0,
        tiltCurve: [
          [0.0, 1.0],
          [0.2182, 0.9455],
          [0.5545, 0.0],
          [1.0, 0.0],
        ],
        useVelocity: true,
        velocityMin: 0.5,
        velocityCurve: [
          [0.0, 1.0],
          [1.0, 0.0],
        ],
        useRandom: true,
        randomMin: 0.8,
      },
      thicknessSensor: {
        useVelocity: true,
        velocityMin: 0.5,
        velocityCurve: [
          [0.0, 1.0],
          [1.0, 0.0],
        ],
        useRandom: true,
        randomMin: 0.85,
      },
      useGpu: true,
    },
  },
  {
    id: 'dot-pen',
    category: 'pen',
    name: 'Dot Pen',
    badge: 'Pen',
    badgeBg: 'bg-indigo-500/15',
    badgeText: 'text-indigo-300',
    badgeBorder: 'border-indigo-500/30',
    desc: '1-Bit Pixel Crisp Binary Pen (Zero Anti-Aliasing)',
    icon: 'pen',
    settings: {
      size: 1,
      minSizeFactor: 1.0,
      flow: 1.0,
      opacity: 1.0,
      hardness: 1.0,
      antiAlias: 0,
      spacing: 0.04,
      stabilization: 0,
      sharpCorners: true,
      usePressure: false,
      useTilt: false,
      smoothing: false,
      useGpu: false,
    },
  },
  {
    id: 'calligraphy',
    category: 'pen',
    name: 'Calligraphy',
    badge: 'Pen',
    badgeBg: 'bg-indigo-500/15',
    badgeText: 'text-indigo-300',
    badgeBorder: 'border-indigo-500/30',
    desc: 'Broad-Edge Angled Chisel Nib with Thick/Thin Directional Contrast',
    icon: 'pen',
    tipGenerator: generateCalligraphyTip,
    settings: {
      size: 18,
      minSizeFactor: 0.45,
      flow: 1.0,
      opacity: 1.0,
      hardness: 0.98,
      antiAlias: 2,
      thickness: 0.18,
      customTipAngle: -38,
      customTipAngleDynamics: 'none',
      spacing: 0.04,
      stabilization: 16,
      sharpCorners: true,
      usePressure: true,
      useTilt: false,
      smoothing: true,
      pressureCurve: CSP_PRESSURE_CURVE_PRESETS.firm.points,
      useGpu: true,
    },
  },
];

export const ALL_BUILTIN_BRUSHES: BuiltinBrushDefinition[] = [
  ...BUILTIN_BRUSHES,
  ...DECORATION_BRUSHES,
];

const ALL_BUILTIN_BRUSH_MAP = new Map<string, BuiltinBrushDefinition>(
  ALL_BUILTIN_BRUSHES.map((b) => [b.id, b])
);

export function findBuiltinBrush(presetId: BrushPresetId): BuiltinBrushDefinition | undefined {
  return ALL_BUILTIN_BRUSH_MAP.get(presetId);
}

let _assetsPrewarmed = false;
let _decorationAssetsPrewarmed = false;

function prewarmSingleBuiltinBrush(def: BuiltinBrushDefinition): void {
  if (def.tipGenerator) {
    const url = def.tipGenerator();
    if (url) getPreloadedBuiltinTipImage(url);
  }
  if (def.subTipGenerators && def.subTipGenerators.length > 0) {
    for (let j = 0; j < def.subTipGenerators.length; j++) {
      const url = def.subTipGenerators[j]();
      if (url) getPreloadedBuiltinTipImage(url);
    }
  }
  if (def.dualTipGenerator) {
    const url = def.dualTipGenerator();
    if (url) getPreloadedBuiltinTipImage(url);
  }
  if (def.paperTextureGenerator) {
    const url = def.paperTextureGenerator();
    if (url) getPreloadedBuiltinTipImage(url);
  }
  if (def.settings.surfaceTextureId) {
    getSurfaceTextureGradField(def.settings.surfaceTextureId);
  }
}

/**
 * Decodes all procedural builtin tip and paper PNG images into browser memory once
 * so the very first stroke on any preset hits already-decoded textures with zero latency.
 */
export function prewarmBuiltinBrushAssets(): void {
  if (_assetsPrewarmed || typeof document === 'undefined' || typeof Image === 'undefined') return;
  _assetsPrewarmed = true;
  for (let i = 0; i < BUILTIN_BRUSHES.length; i++) {
    prewarmSingleBuiltinBrush(BUILTIN_BRUSHES[i]);
  }
}

/**
 * Lazily prewarms static PNG tip assets for the Decoration tool group on first use.
 */
export function prewarmDecorationBrushAssets(): void {
  if (_decorationAssetsPrewarmed || typeof Image === 'undefined') return;
  _decorationAssetsPrewarmed = true;
  for (let i = 0; i < DECORATION_BRUSHES.length; i++) {
    const tips = DECORATION_BRUSHES[i].staticTips;
    if (!tips) continue;
    for (let j = 0; j < tips.length; j++) {
      const url = resolveStaticBrushAssetUrl(tips[j].assetPath);
      if (url) getPreloadedBuiltinTipImage(url);
    }
  }
}

// Schedule non-blocking chunked prewarm in browser environments after initial paint
if (typeof window !== 'undefined' && typeof document !== 'undefined') {
  const scheduleWarm =
    typeof (window as unknown as { requestIdleCallback?: (cb: () => void) => number }).requestIdleCallback ===
    'function'
      ? (window as unknown as { requestIdleCallback: (cb: () => void) => number }).requestIdleCallback
      : (cb: () => void) => window.setTimeout(cb, 32);

  let nextWarmIndex = 0;
  const CHUNK_SIZE = 5;
  const runWarmChunk = () => {
    if (_assetsPrewarmed) return;
    const end = Math.min(BUILTIN_BRUSHES.length, nextWarmIndex + CHUNK_SIZE);
    for (let i = nextWarmIndex; i < end; i++) {
      prewarmSingleBuiltinBrush(BUILTIN_BRUSHES[i]);
    }
    nextWarmIndex = end;
    if (nextWarmIndex < BUILTIN_BRUSHES.length) {
      scheduleWarm(runWarmChunk);
    } else {
      _assetsPrewarmed = true;
      prewarmDecorationBrushAssets();
    }
  };
  scheduleWarm(runWarmChunk);
}

/**
 * Returns the full brush settings for a builtin preset (Brush or Decoration).
 */
export function getBuiltinBrushConfig(presetId: BrushPresetId): Partial<BrushSettings> | null {
  const def = ALL_BUILTIN_BRUSH_MAP.get(presetId);
  if (!def) return null;

  let tipDataUrl: string | undefined = undefined;
  let tipImage: HTMLImageElement | undefined = undefined;
  if (def.tipGenerator) {
    tipDataUrl = def.tipGenerator();
    if (tipDataUrl) {
      tipImage = getPreloadedBuiltinTipImage(tipDataUrl);
    }
  }

  let subTips: CspSubTip[] | undefined = undefined;
  let subTipImages: HTMLImageElement[] | undefined = undefined;
  if (def.staticTips && def.staticTips.length > 0) {
    const builtSubTips: CspSubTip[] = [];
    const builtImages: HTMLImageElement[] = [];
    for (let i = 0; i < def.staticTips.length; i++) {
      const st = def.staticTips[i];
      const url = resolveStaticBrushAssetUrl(st.assetPath);
      if (!url) continue;
      builtSubTips.push({
        dataUrl: url,
        width: st.width,
        height: st.height,
        ...(st.isColor ? { isColor: true } : {}),
        ...(st.isDualToneTip ? { isDualToneTip: true } : {}),
      });
      const img = getPreloadedBuiltinTipImage(url);
      if (img) builtImages.push(img);
    }
    if (builtSubTips.length > 0) {
      tipDataUrl = builtSubTips[0].dataUrl;
      tipImage = builtImages[0];
      if (builtSubTips.length > 1) {
        subTips = builtSubTips;
        if (builtImages.length > 0) {
          subTipImages = builtImages;
        }
      }
    }
  } else if (def.subTipGenerators && def.subTipGenerators.length > 0) {
    const stW = def.subTipDimensions?.width ?? 256;
    const stH = def.subTipDimensions?.height ?? 256;
    const builtSubTips: CspSubTip[] = [];
    const builtImages: HTMLImageElement[] = [];
    for (let i = 0; i < def.subTipGenerators.length; i++) {
      const url = def.subTipGenerators[i]();
      if (!url) continue;
      builtSubTips.push({ dataUrl: url, width: stW, height: stH });
      const img = getPreloadedBuiltinTipImage(url);
      if (img) builtImages.push(img);
    }
    if (builtSubTips.length > 0) {
      subTips = builtSubTips;
      if (builtImages.length > 0) {
        subTipImages = builtImages;
      }
      if (!tipDataUrl) {
        tipDataUrl = builtSubTips[0].dataUrl;
        tipImage = builtImages[0];
      }
    }
  }

  let dualTipDataUrl: string | undefined = undefined;
  let dualTipImage: HTMLImageElement | undefined = undefined;
  if (def.dualTipGenerator) {
    dualTipDataUrl = def.dualTipGenerator();
    if (dualTipDataUrl) {
      dualTipImage = getPreloadedBuiltinTipImage(dualTipDataUrl);
    }
  }

  let paperTexture: string | undefined = undefined;
  let paperTextureImage: HTMLImageElement | undefined = undefined;
  if (def.paperTextureGenerator) {
    paperTexture = def.paperTextureGenerator();
    if (paperTexture) {
      paperTextureImage = getPreloadedBuiltinTipImage(paperTexture);
    }
  }

  const resolvedDualBrushConfig = def.settings.dualBrushConfig
    ? {
        ...def.settings.dualBrushConfig,
        tipDataUrl: dualTipDataUrl ?? def.settings.dualBrushConfig.tipDataUrl,
        tipImage: dualTipImage ?? def.settings.dualBrushConfig.tipImage,
      }
    : undefined;

  return {
    preset: def.id,
    brushName: def.name,
    customTipDataUrl: tipDataUrl,
    customTipImage: tipImage,
    subTips,
    subTipImages,
    dualTipDataUrl,
    dualTipImage,
    paperTexture,
    paperTextureImage,
    ...def.settings,
    ...(resolvedDualBrushConfig ? { dualBrushConfig: resolvedDualBrushConfig } : {}),
  };
}
