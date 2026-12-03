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
  generateNaturalTipByProfile,
  getSurfaceTextureDataUrl,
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

  // =========================================================================
  // NATURAL PAINT SECTION (Realistic Impasto, Bristle Ribbon & Pigment Mixing)
  // =========================================================================
  {
    id: 'impasto-bristle-oil',
    category: 'natural-paint',
    name: 'Impasto Bristle Oil',
    badge: 'Oil',
    badgeBg: 'bg-rose-500/15',
    badgeText: 'text-rose-300',
    badgeBorder: 'border-rose-500/30',
    desc: 'Thick Tactile Oil Paint with Pronounced 3D Bristle Ridges, Specular Sheen & Linen Weave Fringes',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('filbert'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('linen-canvas'),
    settings: {
      size: 46,
      minSizeFactor: 0.35,
      flow: 0.94,
      opacity: 1.0,
      hardness: 0.88,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 10,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.15,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'filbert',
        count: 24,
        clumping: 0.56,
        stiffness: 0.64,
        length: 1.0,
        splay: 0.34,
        irregularity: 0.44,
        edgeRidge: 0.32,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'impasto_mix',
      amountOfPaint: 0.88,
      densityOfPaint: 0.96,
      colorStretch: 0.74,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.9,
        paintLoad: 0.88,
        depletionRate: 0.2,
        wetness: 0.54,
        viscosity: 0.68,
        autoClean: true,
        chargePerPressure: 0.52,
        dryBrush: 0.32,
      },
      impasto: {
        enabled: true,
        depth: 0.86,
        bristleRelief: 0.90,
        gloss: 0.50,
        reliefContrast: 0.72,
        lightAzimuth: 225,
        lightElevation: 32,
      },
      surfaceTextureId: 'linen-canvas',
      grainMappingMode: 'canvas-locked',
      grain: 0.46,
      textureDensity: 0.46,
      paperTextureMode: 'compare',
      paperTextureScale: 0.85,
      paperTextureContrast: 24,
      useGpu: true,
    },
  },
  {
    id: 'wet-mixing-filbert',
    category: 'natural-paint',
    name: 'Creamy Oil Filbert',
    badge: 'Oil',
    badgeBg: 'bg-rose-500/15',
    badgeText: 'text-rose-300',
    badgeBorder: 'border-rose-500/30',
    desc: 'Buttery Oil Filbert with Per-Bristle Spatial Color Pickup & Vibrant Multi-Color Curved Streaks',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('filbert'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('linen-canvas'),
    settings: {
      size: 54,
      minSizeFactor: 0.38,
      flow: 0.94,
      opacity: 1.0,
      hardness: 0.86,
      antiAlias: 2,
      spacing: 0.045,
      stabilization: 12,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.25,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'filbert',
        count: 32,
        clumping: 0.36,
        stiffness: 0.56,
        length: 1.15,
        splay: 0.38,
        irregularity: 0.3,
        edgeRidge: 0.22,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'running_color',
      amountOfPaint: 0.76,
      densityOfPaint: 0.94,
      colorStretch: 0.85,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.95,
        paintLoad: 0.76,
        depletionRate: 0.14,
        wetness: 0.82,
        viscosity: 0.4,
        autoClean: true,
        chargePerPressure: 0.48,
        dryBrush: 0.24,
      },
      impasto: {
        enabled: true,
        depth: 0.66,
        bristleRelief: 0.72,
        gloss: 0.56,
        reliefContrast: 0.60,
        lightAzimuth: 225,
        lightElevation: 34,
      },
      surfaceTextureId: 'linen-canvas',
      grainMappingMode: 'canvas-locked',
      grain: 0.36,
      textureDensity: 0.36,
      paperTextureMode: 'compare',
      paperTextureScale: 0.85,
      paperTextureContrast: 20,
      useGpu: true,
    },
  },
  {
    id: 'dry-bristle-rake',
    category: 'natural-paint',
    name: 'Dry Bristle Rake',
    badge: 'Dry',
    badgeBg: 'bg-sky-500/15',
    badgeText: 'text-sky-300',
    badgeBorder: 'border-sky-500/30',
    desc: 'Stiff Separated Bristles with Crisp Parallel Tracks, Paint Exhaustion & Linen Weave Breakup',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('rake'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('linen-canvas'),
    settings: {
      size: 48,
      minSizeFactor: 0.42,
      flow: 0.94,
      opacity: 1.0,
      hardness: 0.94,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 8,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.2,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'rake',
        count: 34,
        clumping: 0.58,
        stiffness: 0.84,
        length: 0.95,
        splay: 0.28,
        irregularity: 0.52,
        edgeRidge: 0.14,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'blend',
      amountOfPaint: 0.9,
      densityOfPaint: 0.97,
      colorStretch: 0.72,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.86,
        paintLoad: 0.9,
        depletionRate: 0.26,
        wetness: 0.42,
        viscosity: 0.68,
        autoClean: true,
        chargePerPressure: 0.5,
        dryBrush: 0.34,
      },
      impasto: {
        enabled: true,
        depth: 0.58,
        bristleRelief: 0.86,
        gloss: 0.34,
        reliefContrast: 0.64,
        lightAzimuth: 225,
        lightElevation: 36,
      },
      surfaceTextureId: 'linen-canvas',
      grainMappingMode: 'canvas-locked',
      grain: 0.38,
      textureDensity: 0.38,
      paperTextureMode: 'compare',
      paperTextureScale: 0.85,
      paperTextureContrast: 26,
      useGpu: true,
    },
  },
  {
    id: 'heavy-body-acrylic',
    category: 'natural-paint',
    name: 'Heavy Body Acrylic',
    badge: 'Acrylic',
    badgeBg: 'bg-orange-500/15',
    badgeText: 'text-orange-300',
    badgeBorder: 'border-orange-500/30',
    desc: 'Opaque Springy Flat Bristle Acrylic with Crisp Edges, Satin Relief & Controlled Wet Blending',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('flat'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('fine-cotton'),
    settings: {
      size: 42,
      minSizeFactor: 0.32,
      flow: 0.95,
      opacity: 1.0,
      hardness: 0.92,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 10,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.1,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'flat',
        count: 30,
        clumping: 0.38,
        stiffness: 0.76,
        length: 0.9,
        splay: 0.25,
        irregularity: 0.3,
        edgeRidge: 0.28,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'blend',
      amountOfPaint: 0.9,
      densityOfPaint: 0.96,
      colorStretch: 0.58,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.85,
        paintLoad: 0.9,
        depletionRate: 0.18,
        wetness: 0.45,
        viscosity: 0.62,
        autoClean: true,
        chargePerPressure: 0.45,
        dryBrush: 0.24,
      },
      impasto: {
        enabled: true,
        depth: 0.62,
        bristleRelief: 0.64,
        gloss: 0.34,
        reliefContrast: 0.58,
        lightAzimuth: 225,
        lightElevation: 36,
      },
      surfaceTextureId: 'fine-cotton',
      grainMappingMode: 'canvas-locked',
      grain: 0.32,
      textureDensity: 0.32,
      paperTextureMode: 'compare',
      paperTextureScale: 0.85,
      paperTextureContrast: 18,
      useGpu: true,
    },
  },
  {
    id: 'palette-knife-impasto',
    category: 'natural-paint',
    name: 'Palette Knife',
    badge: 'Knife',
    badgeBg: 'bg-fuchsia-500/15',
    badgeText: 'text-fuchsia-300',
    badgeBorder: 'border-fuchsia-500/30',
    desc: 'Sharp-Edged Painting Knife with Heavy Border Paint Ridges & Bold Spatial Scraping',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('knife'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('coarse-burlap'),
    settings: {
      size: 56,
      minSizeFactor: 0.45,
      flow: 0.96,
      opacity: 1.0,
      hardness: 0.98,
      antiAlias: 2,
      spacing: 0.045,
      stabilization: 9,
      sharpCorners: true,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.35,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'knife',
        count: 16,
        clumping: 0.05,
        stiffness: 0.96,
        length: 0.65,
        splay: 0.15,
        irregularity: 0.18,
        edgeRidge: 0.92,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'impasto_mix',
      amountOfPaint: 0.85,
      densityOfPaint: 0.98,
      colorStretch: 0.76,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.9,
        paintLoad: 0.85,
        depletionRate: 0.36,
        wetness: 0.68,
        viscosity: 0.78,
        autoClean: true,
        chargePerPressure: 0.58,
        dryBrush: 0.44,
      },
      impasto: {
        enabled: true,
        depth: 0.92,
        bristleRelief: 0.32,
        gloss: 0.68,
        reliefContrast: 0.82,
        lightAzimuth: 225,
        lightElevation: 30,
      },
      surfaceTextureId: 'coarse-burlap',
      grainMappingMode: 'canvas-locked',
      grain: 0.44,
      textureDensity: 0.44,
      paperTextureMode: 'compare',
      paperTextureScale: 0.85,
      paperTextureContrast: 26,
      useGpu: true,
    },
  },
  {
    id: 'velvet-gouache',
    category: 'natural-paint',
    name: 'Velvet Gouache',
    badge: 'Matte',
    badgeBg: 'bg-violet-500/15',
    badgeText: 'text-violet-300',
    badgeBorder: 'border-violet-500/30',
    desc: 'Smooth Matte Opaque Gouache with Gentle Wet Reactivation & Fine Gesso Tooth',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('filbert'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('gesso-board'),
    settings: {
      size: 38,
      minSizeFactor: 0.28,
      flow: 0.94,
      opacity: 1.0,
      hardness: 0.86,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 10,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.0,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'filbert',
        count: 34,
        clumping: 0.18,
        stiffness: 0.48,
        length: 1.05,
        splay: 0.32,
        irregularity: 0.2,
        edgeRidge: 0.08,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'blend',
      amountOfPaint: 0.88,
      densityOfPaint: 0.96,
      colorStretch: 0.55,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.88,
        paintLoad: 0.88,
        depletionRate: 0.14,
        wetness: 0.55,
        viscosity: 0.35,
        autoClean: true,
        chargePerPressure: 0.38,
        dryBrush: 0.18,
      },
      impasto: {
        enabled: true,
        depth: 0.16,
        bristleRelief: 0.22,
        gloss: 0.04,
        reliefContrast: 0.25,
        lightAzimuth: 225,
        lightElevation: 42,
      },
      surfaceTextureId: 'gesso-board',
      grainMappingMode: 'canvas-locked',
      grain: 0.28,
      textureDensity: 0.28,
      paperTextureMode: 'multiply',
      paperTextureScale: 0.9,
      paperTextureContrast: 16,
      useGpu: true,
    },
  },
  {
    id: 'granulating-watercolor',
    category: 'natural-paint',
    name: 'Granulating Watercolor',
    badge: 'Water',
    badgeBg: 'bg-cyan-500/15',
    badgeText: 'text-cyan-300',
    badgeBorder: 'border-cyan-500/30',
    desc: 'Translucent Watercolor Glaze with Wet Edge Rim & Pigment Settling into Cold-Press Valleys',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('round'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('cold-press-watercolor'),
    settings: {
      size: 44,
      minSizeFactor: 0.22,
      flow: 0.58,
      opacity: 0.72,
      hardness: 0.65,
      antiAlias: 2,
      spacing: 0.055,
      stabilization: 10,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.35,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'round',
        count: 28,
        clumping: 0.14,
        stiffness: 0.32,
        length: 1.35,
        splay: 0.52,
        irregularity: 0.22,
        edgeRidge: 0.05,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'blend',
      amountOfPaint: 0.72,
      densityOfPaint: 0.65,
      colorStretch: 0.65,
      wetEdge: 0.58,
      wetEdgeRadius: 3.0,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.92,
        paintLoad: 0.72,
        depletionRate: 0.12,
        wetness: 0.68,
        viscosity: 0.15,
        autoClean: true,
        chargePerPressure: 0.45,
        dryBrush: 0.14,
        granulation: 0.76,
      },
      impasto: {
        enabled: false,
        depth: 0.0,
        bristleRelief: 0.0,
        gloss: 0.0,
        reliefContrast: 0.0,
        lightAzimuth: 225,
        lightElevation: 42,
      },
      surfaceTextureId: 'cold-press-watercolor',
      grainMappingMode: 'canvas-locked',
      grain: 0.56,
      textureDensity: 0.56,
      paperTextureMode: 'multiply',
      paperTextureScale: 0.95,
      paperTextureContrast: 24,
      useGpu: true,
    },
  },
  {
    id: 'oil-bristle-blender',
    category: 'natural-paint',
    name: 'Dry Bristle Blender',
    badge: 'Blend',
    badgeBg: 'bg-teal-500/15',
    badgeText: 'text-teal-300',
    badgeBorder: 'border-teal-500/30',
    desc: 'Zero-Load Physical Fan Bristle Blender — Pulls & Harmonizes Paint with Relief Grooves Intact',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('fan'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('linen-canvas'),
    settings: {
      size: 52,
      minSizeFactor: 0.35,
      flow: 0.9,
      opacity: 1.0,
      hardness: 0.75,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 10,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.2,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'fan',
        count: 32,
        clumping: 0.34,
        stiffness: 0.62,
        length: 1.15,
        splay: 0.42,
        irregularity: 0.35,
        edgeRidge: 0.14,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'smear',
      amountOfPaint: 0.0,
      densityOfPaint: 0.92,
      colorStretch: 0.85,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.92,
        paintLoad: 0.0,
        depletionRate: 0.0,
        wetness: 0.92,
        viscosity: 0.45,
        autoClean: true,
        chargePerPressure: 0.35,
        dryBrush: 0.22,
      },
      impasto: {
        enabled: true,
        depth: 0.45,
        bristleRelief: 0.68,
        gloss: 0.32,
        reliefContrast: 0.48,
        lightAzimuth: 225,
        lightElevation: 36,
      },
      surfaceTextureId: 'linen-canvas',
      grainMappingMode: 'canvas-locked',
      grain: 0.3,
      textureDensity: 0.3,
      paperTextureMode: 'compare',
      paperTextureScale: 0.85,
      useGpu: true,
    },
  },
  {
    id: 'pastel-stick-canvas',
    category: 'natural-paint',
    name: 'Soft Oil Pastel',
    badge: 'Pastel',
    badgeBg: 'bg-amber-500/15',
    badgeText: 'text-amber-300',
    badgeBorder: 'border-amber-500/30',
    desc: 'Creamy Oil Pastel with Broad Stylus Tilt Shading & Crisp Coverage Across Rough Paper Peaks',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('flat'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('rough-pastel'),
    settings: {
      size: 32,
      minSizeFactor: 0.4,
      flow: 0.92,
      opacity: 1.0,
      hardness: 0.88,
      antiAlias: 2,
      spacing: 0.055,
      stabilization: 6,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.85,
      smoothing: true,
      renderMode: 'bristle-hybrid',
      bristle: {
        profile: 'flat',
        count: 26,
        clumping: 0.22,
        stiffness: 0.88,
        length: 0.7,
        splay: 0.55,
        irregularity: 0.48,
        edgeRidge: 0.15,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'blend',
      amountOfPaint: 0.85,
      densityOfPaint: 0.92,
      colorStretch: 0.48,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.86,
        paintLoad: 0.85,
        depletionRate: 0.26,
        wetness: 0.4,
        viscosity: 0.74,
        autoClean: true,
        chargePerPressure: 0.72,
        dryBrush: 0.66,
      },
      impasto: {
        enabled: true,
        depth: 0.38,
        bristleRelief: 0.32,
        gloss: 0.14,
        reliefContrast: 0.52,
        lightAzimuth: 315,
        lightElevation: 45,
      },
      surfaceTextureId: 'rough-pastel',
      grainMappingMode: 'canvas-locked',
      grain: 0.78,
      textureDensity: 0.78,
      paperTextureMode: 'compare',
      paperTextureScale: 0.95,
      paperTextureContrast: 36,
      useGpu: true,
    },
  },
  // Pro Natural Paint additions (wide hog flat, splayed fan, sumi wash, matte casein)
  {
    id: 'wide-hog-flat-oil',
    category: 'natural-paint',
    name: 'Wide Hog-Bristle Flat',
    badge: 'Oil',
    badgeBg: 'bg-rose-500/15',
    badgeText: 'text-rose-300',
    badgeBorder: 'border-rose-500/30',
    desc: 'Broad Chiseled Alla-Prima Hog Flat — Bold Architectural 3D Oil Planes with Crisp Paint Ridges',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('flat'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('linen-canvas'),
    settings: {
      size: 56,
      minSizeFactor: 0.36,
      flow: 0.95,
      opacity: 1.0,
      hardness: 0.92,
      antiAlias: 2,
      spacing: 0.048,
      stabilization: 10,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.2,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'flat',
        count: 38,
        clumping: 0.44,
        stiffness: 0.72,
        length: 0.95,
        splay: 0.3,
        irregularity: 0.36,
        edgeRidge: 0.42,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'impasto_mix',
      amountOfPaint: 0.84,
      densityOfPaint: 0.96,
      colorStretch: 0.72,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.92,
        paintLoad: 0.84,
        depletionRate: 0.24,
        wetness: 0.62,
        viscosity: 0.64,
        autoClean: true,
        chargePerPressure: 0.54,
        dryBrush: 0.38,
      },
      impasto: {
        enabled: true,
        depth: 0.74,
        bristleRelief: 0.8,
        gloss: 0.44,
        reliefContrast: 0.66,
        lightAzimuth: 225,
        lightElevation: 34,
      },
      surfaceTextureId: 'linen-canvas',
      grainMappingMode: 'canvas-locked',
      grain: 0.42,
      textureDensity: 0.42,
      paperTextureMode: 'compare',
      paperTextureScale: 0.86,
      paperTextureContrast: 24,
      useGpu: true,
    },
  },
  {
    id: 'splayed-fan-foliage',
    category: 'natural-paint',
    name: 'Splayed Bristle Fan',
    badge: 'Fan',
    badgeBg: 'bg-emerald-500/15',
    badgeText: 'text-emerald-300',
    badgeBorder: 'border-emerald-500/30',
    desc: 'Wide Splayed Physical Fan Brush — Organic Foliage, Pine Needles, Grass & Expressive Hair Sweeps',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('fan'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('coarse-burlap'),
    settings: {
      size: 64,
      minSizeFactor: 0.4,
      flow: 0.92,
      opacity: 1.0,
      hardness: 0.9,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 8,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.35,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'fan',
        count: 36,
        clumping: 0.64,
        stiffness: 0.78,
        length: 1.25,
        splay: 0.56,
        irregularity: 0.58,
        edgeRidge: 0.16,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'blend',
      amountOfPaint: 0.82,
      densityOfPaint: 0.94,
      colorStretch: 0.64,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.88,
        paintLoad: 0.82,
        depletionRate: 0.3,
        wetness: 0.46,
        viscosity: 0.58,
        autoClean: true,
        chargePerPressure: 0.48,
        dryBrush: 0.48,
      },
      impasto: {
        enabled: true,
        depth: 0.48,
        bristleRelief: 0.78,
        gloss: 0.28,
        reliefContrast: 0.56,
        lightAzimuth: 225,
        lightElevation: 36,
      },
      surfaceTextureId: 'coarse-burlap',
      grainMappingMode: 'canvas-locked',
      grain: 0.46,
      textureDensity: 0.46,
      paperTextureMode: 'compare',
      paperTextureScale: 0.85,
      paperTextureContrast: 26,
      useGpu: true,
    },
  },
  {
    id: 'sumi-ink-wash-natural',
    category: 'natural-paint',
    name: 'Sumi Ink Wash',
    badge: 'Ink',
    badgeBg: 'bg-cyan-500/15',
    badgeText: 'text-cyan-300',
    badgeBorder: 'border-cyan-500/30',
    desc: 'Fluid East Asian Sumi Bristle — Rich Wet-Edge Paper Bloom with Dry Flying-White Exhaustion',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('round'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('cold-press-watercolor'),
    settings: {
      size: 40,
      minSizeFactor: 0.18,
      flow: 0.82,
      opacity: 0.9,
      hardness: 0.76,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 9,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.4,
      smoothing: true,
      renderMode: 'bristle-ribbon',
      bristle: {
        profile: 'round',
        count: 26,
        clumping: 0.32,
        stiffness: 0.42,
        length: 1.4,
        splay: 0.48,
        irregularity: 0.36,
        edgeRidge: 0.08,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'blend',
      amountOfPaint: 0.78,
      densityOfPaint: 0.86,
      colorStretch: 0.68,
      wetEdge: 0.48,
      wetEdgeRadius: 2.5,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.9,
        paintLoad: 0.78,
        depletionRate: 0.34,
        wetness: 0.72,
        viscosity: 0.18,
        autoClean: true,
        chargePerPressure: 0.62,
        dryBrush: 0.42,
        granulation: 0.58,
      },
      impasto: {
        enabled: false,
        depth: 0.0,
        bristleRelief: 0.0,
        gloss: 0.0,
        reliefContrast: 0.0,
        lightAzimuth: 225,
        lightElevation: 42,
      },
      surfaceTextureId: 'cold-press-watercolor',
      grainMappingMode: 'canvas-locked',
      grain: 0.5,
      textureDensity: 0.5,
      paperTextureMode: 'multiply',
      paperTextureScale: 0.92,
      paperTextureContrast: 24,
      useGpu: true,
    },
  },
  {
    id: 'matte-casein-tempera',
    category: 'natural-paint',
    name: 'Matte Casein & Tempera',
    badge: 'Matte',
    badgeBg: 'bg-violet-500/15',
    badgeText: 'text-violet-300',
    badgeBorder: 'border-violet-500/30',
    desc: 'Velvety Zero-Gloss Casein Illustration Paint — Opaque Creamy Coverage & Dry Gesso Scumble',
    icon: 'palette',
    tipGenerator: () => generateNaturalTipByProfile('filbert'),
    paperTextureGenerator: () => getSurfaceTextureDataUrl('gesso-board'),
    settings: {
      size: 42,
      minSizeFactor: 0.3,
      flow: 0.94,
      opacity: 1.0,
      hardness: 0.88,
      antiAlias: 2,
      spacing: 0.05,
      stabilization: 9,
      sharpCorners: false,
      usePressure: true,
      useTilt: true,
      tiltScale: 1.1,
      smoothing: true,
      renderMode: 'bristle-hybrid',
      bristle: {
        profile: 'filbert',
        count: 30,
        clumping: 0.28,
        stiffness: 0.62,
        length: 0.95,
        splay: 0.28,
        irregularity: 0.32,
        edgeRidge: 0.14,
      },
      colorMixing: true,
      perceptualMixing: true,
      mixingMode: 'blend',
      amountOfPaint: 0.86,
      densityOfPaint: 0.96,
      colorStretch: 0.52,
      naturalPaint: {
        enabled: true,
        spatialMixing: true,
        pigmentMixingStrength: 0.92,
        paintLoad: 0.86,
        depletionRate: 0.22,
        wetness: 0.48,
        viscosity: 0.52,
        autoClean: true,
        chargePerPressure: 0.46,
        dryBrush: 0.36,
      },
      impasto: {
        enabled: true,
        depth: 0.24,
        bristleRelief: 0.36,
        gloss: 0.02,
        reliefContrast: 0.34,
        lightAzimuth: 225,
        lightElevation: 42,
      },
      surfaceTextureId: 'gesso-board',
      grainMappingMode: 'canvas-locked',
      grain: 0.36,
      textureDensity: 0.36,
      paperTextureMode: 'compare',
      paperTextureScale: 0.9,
      paperTextureContrast: 20,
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
