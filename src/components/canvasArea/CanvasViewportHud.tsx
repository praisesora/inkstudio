import React from 'react';
import { Smartphone, Archive } from 'lucide-react';
import { TipOutline } from '../../utils/brushOutline';
import { toolStoreActions, useNativeDiagnostics, useToolStore } from '../../stores';
import { StraightRulerOverlay } from '../StraightRulerOverlay';
import { PerspectiveRulerOverlay } from '../PerspectiveRulerOverlay';
import { SmartphoneViewportSimulator } from '../SmartphoneViewportSimulator';
import { AnimationTimeline } from '../AnimationTimeline';
import { CanvasAreaProps } from './types';
import { useI18n } from '../../i18n';
import type { NativeEngineDiagnostics } from '../../utils/nativeEngineBridge';

interface NativeGpuPerfHudProps {
  onClearNativeCanvas?: () => void;
}

/**
 * Isolated leaf component that subscribes to 4 Hz `native-engine://diagnostics` updates via
 * `useSyncExternalStore` ONLY while mounted. Keeps `CanvasArea` and `CanvasViewportHud` at
 * zero re-renders during strokes, and omits `data-native-occluder` with fixed-width numeric
 * columns so changing FPS/latency digits never trigger `setNativeOccludedRects` IPC.
 */
const NativeGpuPerfHud: React.FC<NativeGpuPerfHudProps> = React.memo(({ onClearNativeCanvas }) => {
  const { t } = useI18n();
  const nativeDiagnostics = useNativeDiagnostics();

  const renderFpsReadout = () => {
    if (!nativeDiagnostics) {
      return (
        <>
          <span className="inline-block w-[46px] text-right text-ui-primary">-- FPS</span>
          <span className="inline-block w-[38px] text-right text-ui-muted">--</span>
        </>
      );
    }
    const frameMs = nativeDiagnostics.frameTimeMs;
    const safeActiveFps =
      nativeDiagnostics.fps < 15 && frameMs > 0 && frameMs < 20
        ? Math.min(240, Math.round(1000 / Math.max(0.5, frameMs)))
        : Math.round(nativeDiagnostics.fps);
    if (nativeDiagnostics.isIdle) {
      return (
        <>
          <span
            className="inline-block w-[46px] text-right text-ui-muted"
            title={
              safeActiveFps > 0
                ? `On-demand idle (last active: ${safeActiveFps} FPS)`
                : 'On-demand idle'
            }
          >
            Idle
          </span>
          <span className="inline-block w-[38px] text-right text-ui-muted">
            {frameMs > 0 ? `${frameMs.toFixed(1)}ms` : '--'}
          </span>
        </>
      );
    }
    return (
      <>
        <span className="inline-block w-[46px] text-right text-ui-primary">{`${safeActiveFps} FPS`}</span>
        <span className="inline-block w-[38px] text-right text-ui-muted">{`${frameMs.toFixed(1)}ms`}</span>
      </>
    );
  };

  return (
    <div
      data-testid="native-gpu-perf-hud"
      className="pointer-events-none absolute bottom-2.5 right-3 z-40 flex items-center gap-2 px-2.5 py-1 rounded-ui-md bg-ui-floating border border-ui-default shadow-ui-floating text-[10px] font-ui-mono tabular-nums text-ui-secondary select-none"
      title={
        nativeDiagnostics
          ? `${nativeDiagnostics.adapterName} · ${nativeDiagnostics.compositionMode} · ${nativeDiagnostics.presentMode} (latency=${nativeDiagnostics.maxFrameLatency})`
          : 'Native DX12 Engine'
      }
    >
      <span className="inline-flex items-center gap-1 text-ui-primary font-medium">
        <span className="w-1.5 h-1.5 rounded-full bg-ui-success" />
        {nativeDiagnostics?.backend || 'DX12'}
      </span>
      <span className="max-w-[160px] truncate text-ui-muted">
        {nativeDiagnostics?.adapterName || 'Initializing GPU...'}
      </span>
      <span className="text-ui-subtle">|</span>
      {renderFpsReadout()}
      <span className="text-ui-subtle">|</span>
      <span
        className="inline-block w-[68px] text-right text-ui-primary"
        title="Input-to-present latency"
      >
        {nativeDiagnostics
          ? `I2P ${nativeDiagnostics.inputToPresentMs.toFixed(2)}ms`
          : 'I2P --'}
      </span>
      {onClearNativeCanvas && (
        <>
          <span className="text-ui-subtle">|</span>
          <button
            type="button"
            onPointerDown={(e) => e.stopPropagation()}
            onWheel={(e) => e.stopPropagation()}
            onClick={onClearNativeCanvas}
            className="pointer-events-auto px-1.5 py-0.5 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover text-ui-primary border border-ui-subtle transition-colors cursor-pointer"
            title={t('Clear test GPU stroke canvas')}
          >
            {t('Clear')}
          </button>
        </>
      )}
    </div>
  );
});

NativeGpuPerfHud.displayName = 'NativeGpuPerfHud';

export interface CanvasViewportHudProps {
  canvasProps: CanvasAreaProps;
  cursorRingRef: React.RefObject<HTMLDivElement | null>;
  pointerStatRef: React.RefObject<HTMLDivElement | null>;
  livePan: { x: number; y: number };
  liveZoom: number;
  liveRotation: number;
  liveFlipX: boolean;
  liveFlipY: boolean;
  cursorWidth: number;
  cursorHeight: number;
  totalAngleDeg: number;
  isCustomTip: boolean;
  isSquare: boolean;
  isCursorRotating?: boolean;
  cursorOrientationOffsetDeg?: number;
  thicknessRatio?: number;
  tipOutline: TipOutline | null;
  isResizingBrush: boolean;
  liveResizePreview?: { size: number; hardness: number } | null;
  resizePreviewX: number;
  resizePreviewY: number;
  quickPalettePos: { x: number; y: number } | null;
  setQuickPalettePos: React.Dispatch<React.SetStateAction<{ x: number; y: number } | null>>;
  nativeCanvasActive?: boolean;
  nativeDiagnostics?: NativeEngineDiagnostics | null;
  onClearNativeCanvas?: () => void;
}

export const CanvasViewportHud: React.FC<CanvasViewportHudProps> = ({
  canvasProps,
  cursorRingRef,
  pointerStatRef,
  livePan,
  liveZoom,
  liveRotation,
  liveFlipX,
  liveFlipY,
  cursorWidth,
  cursorHeight,
  totalAngleDeg,
  isCustomTip,
  isSquare,
  isCursorRotating = false,
  cursorOrientationOffsetDeg = 0,
  thicknessRatio = 1.0,
  tipOutline,
  isResizingBrush,
  liveResizePreview = null,
  resizePreviewX,
  resizePreviewY,
  quickPalettePos,
  setQuickPalettePos,
  nativeCanvasActive = false,
  onClearNativeCanvas,
}) => {
  const { t } = useI18n();
  const {
    viewportRef,
    dimensions,
    navigation,
    straightRuler = null,
    onUpdateStraightRuler,
    perspectiveRuler = null,
    onUpdatePerspectiveRuler,
    activeLockedAxis = null,
    isDrawing = false,
    tool = 'brush',
    fillSettings,
    liquifySettings,
    retouchSettings,
    brushSettings,
    onUpdateBrushSettings,
    onUndo,
    onRedo,
    onFlipHorizontal,
    isWebtoonMode = false,
    onToggleWebtoonMode,
    onOpenWebtoonExport,
    showCursorCoordinates = false,
    showPressureInStatusBar = false,
    animationTimeline = null,
    onUpdateAnimationTimeline,
    layers,
    onAddAnimationCel,
    onDeleteAnimationCel,
    onSelectCelLayer,
    isExternalFileDropActive = false,
    externalFileDropKind,
  } = canvasProps;

  const showCircleDirectionTick =
    isCursorRotating && !isCustomTip && !isSquare && Math.abs(thicknessRatio - 1) < 0.08;
  const tickLenSvg = Math.max(4, Math.min(28, (7 / Math.max(8, cursorWidth)) * 100));
  const tickHalfSvg = Math.max(3, Math.min(22, (5 / Math.max(8, cursorHeight)) * 100));
  const circleDirectionPath =
    cursorOrientationOffsetDeg === 90
      ? `M ${50 - tickHalfSvg} 0.5 L 50 ${0.5 - tickLenSvg} L ${50 + tickHalfSvg} 0.5`
      : `M 99.5 ${50 - tickHalfSvg} L ${99.5 + tickLenSvg} 50 L 99.5 ${50 + tickHalfSvg}`;

  return (
    <>
      {/* Interactive Straight Ruler Overlay */}
      {straightRuler && straightRuler.enabled && onUpdateStraightRuler && (
        <StraightRulerOverlay
          ruler={straightRuler}
          onUpdateRuler={onUpdateStraightRuler}
          onCloseRuler={() => onUpdateStraightRuler({ ...straightRuler, enabled: false })}
          dimensions={dimensions}
          pan={livePan}
          zoom={liveZoom}
          rotation={liveRotation}
          flipX={liveFlipX}
          flipY={liveFlipY}
          navigation={navigation}
          viewportRef={viewportRef}
        />
      )}

      {/* Interactive Perspective Ruler Overlay Layer (Clip Studio Paint style) */}
      {perspectiveRuler && onUpdatePerspectiveRuler && (
        <PerspectiveRulerOverlay
          ruler={perspectiveRuler}
          onUpdateRuler={onUpdatePerspectiveRuler}
          onRemoveRuler={() => onUpdatePerspectiveRuler(null)}
          dimensions={dimensions}
          pan={livePan}
          zoom={liveZoom}
          rotation={liveRotation}
          flipX={liveFlipX}
          flipY={liveFlipY}
          navigation={navigation}
          viewportRef={viewportRef}
          activeLockedAxis={activeLockedAxis}
          isDrawing={isDrawing}
        />
      )}

      {/* Dynamic Dual-Tone Brush Silhouette Outline Cursor (CSP / Photoshop style) */}
      <div
        ref={cursorRingRef}
        data-cursor-rotating={isCursorRotating ? 'true' : 'false'}
        className="pointer-events-none absolute top-0 left-0 z-30 select-none"
        style={{
          display: 'none',
          width: `${cursorWidth}px`,
          height: `${cursorHeight}px`,
          willChange: 'transform',
          transformOrigin: 'center center',
        }}
      >
        <svg
          viewBox={isCustomTip && tipOutline ? tipOutline.viewBox : '0 0 100 100'}
          preserveAspectRatio="none"
          className="w-full h-full overflow-visible pointer-events-none select-none"
          style={{ display: 'block' }}
        >
          {isCustomTip && tipOutline ? (
            <>
              <path
                d={tipOutline.path}
                fill="none"
                stroke="rgba(255, 255, 255, 0.85)"
                strokeWidth="2.5"
                strokeLinejoin="round"
                strokeLinecap="round"
                vectorEffect="non-scaling-stroke"
              />
              <path
                d={tipOutline.path}
                fill="none"
                stroke="rgba(0, 0, 0, 0.85)"
                strokeWidth="1"
                strokeLinejoin="round"
                strokeLinecap="round"
                vectorEffect="non-scaling-stroke"
              />
            </>
          ) : isSquare ? (
            <>
              <rect
                x="1"
                y="1"
                width="98"
                height="98"
                fill="none"
                stroke="rgba(255, 255, 255, 0.85)"
                strokeWidth="2.5"
                vectorEffect="non-scaling-stroke"
              />
              <rect
                x="1"
                y="1"
                width="98"
                height="98"
                fill="none"
                stroke="rgba(0, 0, 0, 0.85)"
                strokeWidth="1"
                vectorEffect="non-scaling-stroke"
              />
            </>
          ) : (
            <>
              <ellipse
                cx="50"
                cy="50"
                rx="49.5"
                ry="49.5"
                fill="none"
                stroke="rgba(255, 255, 255, 0.85)"
                strokeWidth="2.5"
                vectorEffect="non-scaling-stroke"
              />
              <ellipse
                cx="50"
                cy="50"
                rx="49.5"
                ry="49.5"
                fill="none"
                stroke="rgba(0, 0, 0, 0.85)"
                strokeWidth="1"
                vectorEffect="non-scaling-stroke"
              />
              {showCircleDirectionTick && (
                <>
                  <path
                    d={circleDirectionPath}
                    fill="none"
                    stroke="rgba(255, 255, 255, 0.9)"
                    strokeWidth="2.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    vectorEffect="non-scaling-stroke"
                  />
                  <path
                    d={circleDirectionPath}
                    fill="none"
                    stroke="rgba(0, 0, 0, 0.9)"
                    strokeWidth="1"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    vectorEffect="non-scaling-stroke"
                  />
                </>
              )}
            </>
          )}
        </svg>
      </div>

      {/* Floating Visual Preview for On-Canvas Brush Resizing (Ctrl + Alt + Drag) */}
      {isResizingBrush && (
        <div
          className="pointer-events-none absolute -translate-x-1/2 -translate-y-1/2 z-50 flex items-center justify-center"
          style={{
            left: `${resizePreviewX}px`,
            top: `${resizePreviewY}px`,
            width: `${cursorWidth}px`,
            height: `${cursorHeight}px`,
            transform: `translate(-50%, -50%) rotate(${totalAngleDeg}deg)`,
            transformOrigin: 'center center',
          }}
        >
          {isCustomTip && tipOutline ? (
            <svg
              viewBox={tipOutline.viewBox}
              preserveAspectRatio="none"
              className="w-full h-full overflow-visible pointer-events-none"
              style={{ display: 'block' }}
            >
              <path
                d={tipOutline.path}
                fill="rgba(239, 68, 68, 0.35)"
                stroke="rgba(255, 255, 255, 0.95)"
                strokeWidth="2.5"
                strokeLinejoin="round"
                vectorEffect="non-scaling-stroke"
              />
              <path
                d={tipOutline.path}
                fill="none"
                stroke="rgba(0, 0, 0, 0.9)"
                strokeWidth="1"
                strokeLinejoin="round"
                vectorEffect="non-scaling-stroke"
              />
            </svg>
          ) : (
            <>
              {/* Outer diameter & hardness preview circle */}
              {(() => {
                const previewHardness =
                  liveResizePreview?.hardness ?? brushSettings.hardness ?? 1.0;
                return (
                  <>
                    <div
                      className={`w-full h-full ${isSquare ? 'rounded-none' : 'rounded-full'} border-2 border-white shadow-[0_0_0_1px_rgba(0,0,0,0.8),0_4px_16px_rgba(0,0,0,0.5)] transition-[width,height] duration-75`}
                      style={{
                        background:
                          previewHardness < 0.98
                            ? `radial-gradient(circle, rgba(239, 68, 68, 0.45) 0%, rgba(239, 68, 68, 0.45) ${Math.round(
                                previewHardness * 100
                              )}%, rgba(239, 68, 68, 0.05) 100%)`
                            : 'rgba(239, 68, 68, 0.38)',
                      }}
                    />

                    {/* Inner hardness boundary indicator if soft brush */}
                    {previewHardness < 0.98 && (
                      <div
                        className={`absolute ${isSquare ? 'rounded-none' : 'rounded-full'} border border-dashed border-white/80 pointer-events-none`}
                        style={{
                          width: `${Math.max(2, cursorWidth * previewHardness)}px`,
                          height: `${Math.max(2, cursorHeight * previewHardness)}px`,
                        }}
                      />
                    )}
                  </>
                );
              })()}
            </>
          )}

          {/* Floating HUD Tooltip Card */}
          <div
            className="absolute top-full mt-3 bg-ui-floating border border-ui-default text-ui-primary px-3 py-1.5 rounded-ui-md shadow-ui-floating flex flex-col items-center pointer-events-none whitespace-nowrap min-w-36"
            style={{ zIndex: 60 }}
          >
            <div className="flex items-center gap-2 text-[11px] font-ui-mono tabular-nums font-medium text-ui-primary">
              <span>
                {t('Size {size}px', {
                  size: liveResizePreview
                    ? tool === 'liquify' ||
                      tool === 'retouch' ||
                      (tool === 'fill' && fillSettings?.method === 'paint-unfilled')
                      ? Math.round(liveResizePreview.size)
                      : liveResizePreview.size
                    : tool === 'liquify' && liquifySettings
                      ? liquifySettings.size
                      : tool === 'retouch' && retouchSettings
                        ? retouchSettings.size
                        : tool === 'fill' && fillSettings?.method === 'paint-unfilled'
                          ? Math.round(fillSettings.brushSize ?? 24)
                          : brushSettings.size,
                })}
              </span>
              {!(tool === 'fill' && fillSettings?.method === 'paint-unfilled') &&
                tool !== 'liquify' && (
                  <>
                    <span className="text-ui-muted">·</span>
                    <span>
                      {t('Hard {value}%', {
                        value: liveResizePreview
                          ? Math.round(liveResizePreview.hardness * 100)
                          : tool === 'retouch' && retouchSettings
                            ? retouchSettings.hardness
                            : Math.round((brushSettings.hardness ?? 1.0) * 100),
                      })}
                    </span>
                  </>
                )}
            </div>
          </div>
        </div>
      )}

      {/* Floating Quick Palette Popover (triggered by modifier mapped to 'quick-palette') */}
      {quickPalettePos && (
        <div
          data-native-occluder="true"
          onPointerDown={(e) => e.stopPropagation()}
          onContextMenu={(e) => e.preventDefault()}
          className="absolute z-50 bg-ui-floating border border-ui-default rounded-ui-md shadow-ui-popover p-2.5 w-48 space-y-2 text-[11px] text-ui-primary select-none"
          style={{ left: `${quickPalettePos.x}px`, top: `${quickPalettePos.y}px` }}
        >
          <div className="flex items-center justify-between text-[10px] text-ui-muted uppercase tracking-wider">
            <span>{t('Quick Palette')}</span>
            <button
              type="button"
              onClick={() => setQuickPalettePos(null)}
              className="hover:text-ui-primary cursor-pointer px-1"
            >
              ×
            </button>
          </div>
          <div className="grid grid-cols-6 gap-1">
            {useToolStore.getState().recentColors.slice(0, 12).map((hex) => (
              <button
                key={hex}
                type="button"
                onClick={() => {
                  toolStoreActions.setPrimaryColor(hex);
                  setQuickPalettePos(null);
                }}
                className="w-6 h-6 rounded-ui-xs border border-ui-default hover:border-ui-strong cursor-pointer"
                style={{ backgroundColor: hex }}
                title={hex}
              />
            ))}
          </div>
          <div className="space-y-1">
            <div className="flex items-center justify-between text-[10px] text-ui-muted">
              <span>{t('Size')}</span>
              <span className="font-ui-mono tabular-nums text-ui-primary">{brushSettings.size}px</span>
            </div>
            <input
              type="range"
              min="1"
              max="300"
              value={Math.round(brushSettings.size)}
              onChange={(e) => onUpdateBrushSettings({ size: Number(e.target.value) })}
              className="w-full"
            />
          </div>
          <div className="grid grid-cols-3 gap-1 pt-0.5">
            <button
              type="button"
              onClick={() => {
                onUndo?.();
                setQuickPalettePos(null);
              }}
              className="px-1.5 py-1 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-ui-primary transition-colors cursor-pointer"
            >
              {t('Undo')}
            </button>
            <button
              type="button"
              onClick={() => {
                onRedo?.();
                setQuickPalettePos(null);
              }}
              className="px-1.5 py-1 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-ui-primary transition-colors cursor-pointer"
            >
              {t('Redo')}
            </button>
            <button
              type="button"
              onClick={() => {
                onFlipHorizontal?.();
                setQuickPalettePos(null);
              }}
              className="px-1.5 py-1 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-ui-primary transition-colors cursor-pointer"
            >
              {t('Flip H')}
            </button>
          </div>
        </div>
      )}

      {/* Floating Webtoon Mode Controls (only shown when Webtoon Mode is active) */}
      {isWebtoonMode && (
        <div
          data-native-occluder="true"
          className="absolute top-3 right-3 z-40 flex items-center gap-1.5 select-none"
        >
          <button
            onClick={onToggleWebtoonMode}
            className="px-2.5 py-1 rounded-full text-[11px] font-medium flex items-center gap-1.5 bg-ui-floating hover:bg-ui-control-hover border border-ui-default text-ui-primary shadow-ui-floating transition-colors cursor-pointer"
            title={t('Exit Webtoon Studio Mode')}
          >
            <Smartphone className="w-3.5 h-3.5 text-ui-accent" />
            <span>{t('Exit Webtoon')}</span>
          </button>

          {onOpenWebtoonExport && (
            <button
              onClick={onOpenWebtoonExport}
              className="px-2.5 py-1 rounded-full text-[11px] font-medium bg-ui-floating hover:bg-ui-control-hover border border-ui-default text-ui-primary flex items-center gap-1.5 shadow-ui-floating transition-colors cursor-pointer"
              title={t('Export Chapter Slices (.zip)')}
            >
              <Archive className="w-3.5 h-3.5 text-ui-icon-muted" />
              <span>{t('Export Slices')}</span>
            </button>
          )}
        </div>
      )}

      {/* Subtle Zero-Height Canvas Coordinate / Pressure Readout (only shown if bottom StatusBar is hidden) */}
      {false && (showCursorCoordinates || showPressureInStatusBar) && (
        <div
          ref={pointerStatRef}
          className="pointer-events-none absolute bottom-2 right-3 z-30 text-[10px] font-ui-mono tabular-nums text-ui-muted select-none"
        />
      )}

      {/* Smartphone Viewport Simulator in Webtoon Mode */}
      {isWebtoonMode && (
        <SmartphoneViewportSimulator
          visible={true}
          onToggleVisible={onToggleWebtoonMode || (() => {})}
        />
      )}

      {/* Native Rust + wgpu (DX12) Perf HUD Readout (isolated external store subscriber) */}
      {nativeCanvasActive && <NativeGpuPerfHud onClearNativeCanvas={onClearNativeCanvas} />}

      {/* 2D Frame-by-Frame Animation Timeline Scrubber Dock */}
      {animationTimeline && onUpdateAnimationTimeline && (
        <AnimationTimeline
          timeline={animationTimeline}
          onChangeTimeline={onUpdateAnimationTimeline}
          layers={layers}
          dimensions={dimensions}
          onAddCel={onAddAnimationCel || (() => {})}
          onDeleteCel={onDeleteAnimationCel || (() => {})}
          onSelectCelLayer={onSelectCelLayer}
        />
      )}

      {isExternalFileDropActive && (
        <div
          data-testid="canvas-file-drop-overlay"
          className="pointer-events-none absolute inset-2 z-50 rounded-ui-md border-2 border-dashed border-ui-accent bg-ui-accent-subtle flex items-center justify-center"
        >
          <div className="px-3.5 py-2 rounded-ui-md bg-ui-floating border border-ui-accent-border text-xs font-medium text-ui-primary shadow-ui-popover">
            {externalFileDropKind === '3d-model'
              ? t('Drop 3D model (.glb, .gltf, .obj) to load')
              : externalFileDropKind === 'any-3d'
                ? t('Drop 3D model (.glb, .gltf, .obj) or image')
                : t('Drop image to import as layer')}
          </div>
        </div>
      )}
    </>
  );
};
