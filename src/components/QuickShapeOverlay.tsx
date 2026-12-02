import React from 'react';
import type { CanvasDimensions } from '../types/editor';
import type { QuickShapePreviewState } from '../utils/quickShapeEngine';
import { useI18n } from '../i18n';

export interface QuickShapeOverlayProps {
  dimensions: CanvasDimensions;
  zoom: number;
  rotation: number;
  flipX: boolean;
  flipY: boolean;
  preview: QuickShapePreviewState;
}

export const QuickShapeOverlay: React.FC<QuickShapeOverlayProps> = React.memo(
  ({ dimensions, zoom, rotation, flipX, flipY, preview }) => {
    const { td } = useI18n();
    const invZoom = 1 / Math.max(0.05, zoom);
    const crossArm = 5 * invZoom;
    const handleR = 4.5 * invZoom;
    const activeR = 6 * invZoom;
    const cornerSize = 8 * invZoom;
    const activeCornerSize = 10 * invZoom;

    const fx = flipX ? -1 : 1;
    const fy = flipY ? -1 : 1;

    return (
      <>
        <svg
          data-testid="quick-shape-overlay-svg"
          className="absolute inset-0 w-full h-full pointer-events-none z-35 overflow-visible"
          viewBox={`0 0 ${dimensions.width} ${dimensions.height}`}
        >
          {/* Optional auxiliary guide line (chord for arc, radius for circle) */}
          {preview.guideLine && (
            <line
              x1={preview.guideLine.x1}
              y1={preview.guideLine.y1}
              x2={preview.guideLine.x2}
              y2={preview.guideLine.y2}
              stroke="#38bdf8"
              strokeOpacity={0.45}
              strokeWidth={1.1 * invZoom}
              strokeDasharray={`${4 * invZoom} ${3 * invZoom}`}
            />
          )}

          {/* Dual-contrast crisp geometric guide outline */}
          {preview.svgPath && (
            <>
              <path
                d={preview.svgPath}
                fill="none"
                stroke="rgba(0, 0, 0, 0.55)"
                strokeWidth={2.6 * invZoom}
                strokeLinejoin="round"
                strokeLinecap="round"
              />
              <path
                d={preview.svgPath}
                fill="none"
                stroke="#38bdf8"
                strokeOpacity={0.9}
                strokeWidth={1.35 * invZoom}
                strokeDasharray={`${5 * invZoom} ${3.5 * invZoom}`}
                strokeLinejoin="round"
                strokeLinecap="round"
              />
            </>
          )}

          {/* Subtle center crosshair */}
          {preview.centerMarker && (
            <g opacity={0.75}>
              <line
                x1={preview.centerMarker.x - crossArm}
                y1={preview.centerMarker.y}
                x2={preview.centerMarker.x + crossArm}
                y2={preview.centerMarker.y}
                stroke="#000000"
                strokeWidth={2.4 * invZoom}
              />
              <line
                x1={preview.centerMarker.x}
                y1={preview.centerMarker.y - crossArm}
                x2={preview.centerMarker.x}
                y2={preview.centerMarker.y + crossArm}
                stroke="#000000"
                strokeWidth={2.4 * invZoom}
              />
              <line
                x1={preview.centerMarker.x - crossArm}
                y1={preview.centerMarker.y}
                x2={preview.centerMarker.x + crossArm}
                y2={preview.centerMarker.y}
                stroke="#38bdf8"
                strokeWidth={1.2 * invZoom}
              />
              <line
                x1={preview.centerMarker.x}
                y1={preview.centerMarker.y - crossArm}
                x2={preview.centerMarker.x}
                y2={preview.centerMarker.y + crossArm}
                stroke="#38bdf8"
                strokeWidth={1.2 * invZoom}
              />
            </g>
          )}

          {/* Interactive handles & corners */}
          {preview.handles.map((h) => {
            const isActive = Boolean(h.active);
            const isCorner = h.kind === 'corner';
            const fill = isActive ? '#38bdf8' : '#000000';
            const stroke = '#ffffff';
            const sw = (isActive ? 2 : 1.5) * invZoom;

            return (
              <g key={h.id} data-quickshape-handle={h.id} data-active={isActive ? 'true' : 'false'}>
                {isActive && (
                  <circle
                    cx={h.x}
                    cy={h.y}
                    r={11 * invZoom}
                    fill="rgba(56, 189, 248, 0.18)"
                    stroke="#38bdf8"
                    strokeOpacity={0.65}
                    strokeWidth={1.1 * invZoom}
                  />
                )}
                {isCorner ? (
                  <rect
                    x={h.x - (isActive ? activeCornerSize : cornerSize) * 0.5}
                    y={h.y - (isActive ? activeCornerSize : cornerSize) * 0.5}
                    width={isActive ? activeCornerSize : cornerSize}
                    height={isActive ? activeCornerSize : cornerSize}
                    rx={1.5 * invZoom}
                    fill={fill}
                    stroke={stroke}
                    strokeWidth={sw}
                  />
                ) : (
                  <circle
                    cx={h.x}
                    cy={h.y}
                    r={isActive ? activeR : handleR}
                    fill={fill}
                    stroke={stroke}
                    strokeWidth={sw}
                  />
                )}
              </g>
            );
          })}
        </svg>

        {/* Compact floating HUD badge showing recognized QuickShape & live dimensions */}
        <div
          data-testid="quick-shape-hud-badge"
          className="absolute pointer-events-none z-35 px-2 py-1 rounded-ui-sm bg-ui-floating border border-ui-default shadow-ui-floating text-ui-primary whitespace-nowrap flex items-center gap-1.5"
          style={{
            left: `${preview.anchorPos.x}px`,
            top: `${preview.anchorPos.y}px`,
            transform: `translate(${14 * invZoom}px, ${-28 * invZoom}px) scale(${invZoom}) scale(${fx}, ${fy}) rotate(${-rotation}deg)`,
            transformOrigin: 'top left',
          }}
        >
          <span className="w-1.5 h-1.5 rounded-full bg-ui-accent shrink-0" />
          <span className="text-[10px] font-semibold tracking-tight text-ui-primary">
            {td(preview.label)}
          </span>
          {preview.readout && (
            <>
              <span className="text-[10px] text-ui-muted">·</span>
              <span className="font-ui-mono tabular-nums text-[10px] text-ui-secondary">{preview.readout}</span>
            </>
          )}
          {preview.hint && (
            <>
              <span className="text-[10px] text-ui-muted">·</span>
              <span className="text-[9px] text-ui-muted">{td(preview.hint)}</span>
            </>
          )}
        </div>
      </>
    );
  }
);

QuickShapeOverlay.displayName = 'QuickShapeOverlay';
