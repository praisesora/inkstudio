import React from 'react';
import { LIQUIFY_ICON_NAMES, liquifyGridPaths } from '../icons/liquifyGrid';
import { packIcon, type PackIconComponent } from '../icons/PackIcon';
import type { LiquifyMode } from '../types/editor';

const modeIcon = (mode: LiquifyMode) => {
  const { lines } = liquifyGridPaths(mode, 24, 6);
  const Line: React.FC<{ className?: string }> = ({ className = '' }) => (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={`ui-icon ${className}`}
    >
      <path d={lines} />
    </svg>
  );
  return packIcon(LIQUIFY_ICON_NAMES[mode], Line);
};

const ICONS = Object.fromEntries(
  (Object.keys(LIQUIFY_ICON_NAMES) as LiquifyMode[]).map((mode) => [mode, modeIcon(mode)])
) as Record<LiquifyMode, PackIconComponent>;

/** The grid of the Frame icon after this mode of Liquify went over it. */
export const LiquifyModeIcon: React.FC<{ mode: LiquifyMode; className?: string }> = ({
  mode,
  className,
}) => {
  const Icon = ICONS[mode];
  return <Icon className={className} />;
};
