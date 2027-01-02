import React from 'react';
import {
  Blend,
  BoxSelect,
  Compass,
  Contrast,
  Droplet,
  Eraser,
  Frame,
  Lasso,
  Layers,
  Moon,
  MousePointer2,
  Paintbrush,
  PaintBucket,
  PencilLine,
  PenTool,
  Sparkles,
  Spline,
  Square,
  SquareSplitHorizontal,
  Stamp,
  Sun,
  Waves,
} from '../icons';
import { isSelectionTool } from '../types/editor';
import type { ToolSubToolTarget } from '../utils/toolModes';
import type { ShapeSettings } from '../utils/shapeEngine';
import type { GradientSettings } from '../utils/toolConfigs';
import { LiquifyModeIcon } from './LiquifyModeIcon';
import { SelectionToolIcon } from './SelectionToolIcon';

type IconType = React.ComponentType<{ className?: string }>;

const RETOUCH: Record<Extract<ToolSubToolTarget, { tool: 'retouch' }>['settings']['mode'], IconType> = {
  smudge: Waves,
  blur: Droplet,
  dodge: Sun,
  burn: Moon,
  'clone-stamp': Stamp,
  sponge: Contrast,
  heal: Sparkles,
};

const FILL: Record<Extract<ToolSubToolTarget, { tool: 'fill' }>['settings']['method'], IconType> = {
  'refer-all': Layers,
  'refer-active': PaintBucket,
  'refer-reference': Compass,
  'enclose-and-fill': BoxSelect,
  'paint-unfilled': Paintbrush,
  lasso: Lasso,
  'lasso-erase': Eraser,
};

const EDIT_LINES: Record<
  Extract<ToolSubToolTarget, { tool: 'edit-lines' }>['settings']['mode'],
  IconType
> = {
  points: MousePointer2,
  bend: Spline,
  thickness: PencilLine,
  opacity: Blend,
  smooth: Waves,
};

const FRAME: Record<Extract<ToolSubToolTarget, { tool: 'frame' }>['settings']['mode'], IconType> = {
  create: Frame,
  divide: SquareSplitHorizontal,
  edit: MousePointer2,
};

/** The shape itself, on a 16x16 grid. */
const SHAPES: Record<ShapeSettings['shape'], React.ReactElement> = {
  rectangle: <rect x="1.5" y="3" width="13" height="10" />,
  'rounded-rect': <rect x="1.5" y="3" width="13" height="10" rx="3" />,
  ellipse: <ellipse cx="8" cy="8" rx="6.5" ry="5" />,
  triangle: <path d="M8 2l6.5 11.5h-13z" />,
  polygon: <path d="M4.7 2.3h6.6L14.5 8l-3.2 5.7H4.7L1.5 8z" />,
  star: <path d="M8 1.5l2 4.3 4.7.6-3.5 3.2.9 4.7L8 12l-4.1 2.3.9-4.7L1.3 6.4 6 5.8z" />,
  line: <path d="M2 14L14 2" />,
  arrow: <path d="M2 14L14 2M7.5 2H14v6.5" />,
};

const corner = (to: string, at: string) =>
  `linear-gradient(to ${to}, currentColor, transparent 50%) ${at} / 50% 50% no-repeat`;
const spot = (at: string) => `radial-gradient(circle at ${at}, currentColor, transparent 55%)`;

/** The gradient itself, from the color of the text to nothing. */
const GRADIENTS: Record<GradientSettings['type'], string> = {
  linear: 'linear-gradient(to right, currentColor, transparent)',
  radial: 'radial-gradient(circle, currentColor, transparent 70%)',
  conical: 'conic-gradient(currentColor, transparent)',
  diamond: [
    corner('top left', 'left top'),
    corner('top right', 'right top'),
    corner('bottom left', 'left bottom'),
    corner('bottom right', 'right bottom'),
  ].join(', '),
  mesh: [spot('15% 20%'), spot('90% 35%'), spot('35% 95%')].join(', '),
};

function iconOf(target: ToolSubToolTarget): IconType | null {
  switch (target.tool) {
    case 'retouch':
      return RETOUCH[target.settings.mode];
    case 'fill':
      return FILL[target.settings.method];
    case 'edit-lines':
      return EDIT_LINES[target.settings.mode];
    case 'frame':
      return FRAME[target.settings.mode];
    case 'pen':
      return target.settings.mode === 'draw' ? PenTool : MousePointer2;
    case 'pipette':
      return target.settings.sampleAllLayers ? Layers : Square;
    default:
      return null;
  }
}

/** Shows what a sub tool of the palette does: its shape, its gradient or an icon of its effect. */
export const ToolModeIcon: React.FC<{ target: ToolSubToolTarget }> = ({ target }) => {
  const className = 'w-3.5 h-3.5 shrink-0';
  if (target.tool === 'shape') {
    return (
      <svg
        viewBox="0 0 16 16"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        className={className}
      >
        {SHAPES[target.settings.shape]}
      </svg>
    );
  }
  if (target.tool === 'gradient') {
    return (
      <span
        aria-hidden="true"
        className={`${className} rounded-ui-xs border border-ui-default`}
        style={{ background: GRADIENTS[target.settings.type] }}
      />
    );
  }
  if (target.tool === 'liquify') {
    // Larger than the others: its lines are the picture
    return <LiquifyModeIcon mode={target.settings.mode} className="w-4 h-4 shrink-0" />;
  }
  if (isSelectionTool(target.tool)) {
    return <SelectionToolIcon tool={target.tool} className={className} />;
  }
  const Icon = iconOf(target);
  return Icon && <Icon className={className} />;
};
