import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Crop, X } from 'lucide-react';
import { CanvasNavigationHandle } from '../hooks/useCanvasNavigation';
import { CanvasDimensions } from '../types/editor';
import { getCanvasToViewportMatrix } from '../utils/canvasUtils';
import {
  finishCanvasTipCapture,
  getCanvasTipCaptureSessionId,
  isCanvasTipCaptureActive,
  useCanvasTipCaptureActive,
  viewportBoxToDocumentRect,
} from '../utils/canvasTipCapture';
import { createTipFromRgba } from '../utils/brushTipLibrary';
import { flattenNativeDocument } from '../utils/nativeEngineBridge';
import { uiStoreActions } from '../stores';
import { useI18n } from '../i18n';

export interface CanvasTipCaptureOverlayProps {
  dimensions: CanvasDimensions;
  navigation?: CanvasNavigationHandle | null;
  livePan: { x: number; y: number };
  liveZoom: number;
  liveRotation: number;
  liveFlipX: boolean;
  liveFlipY: boolean;
}

/** Largest edge read back from the engine for a capture (the tip itself is 256px). */
const CAPTURE_MAX_DIM = 1024;

/**
 * Brush Studio "Capture from Canvas": drag a box over the artwork and the boxed pixels become an
 * ink-mask brush tip (dark ink = solid, paper = empty). Blocks native strokes while active.
 */
export const CanvasTipCaptureOverlay: React.FC<CanvasTipCaptureOverlayProps> = React.memo(
  ({ dimensions, navigation, livePan, liveZoom, liveRotation, liveFlipX, liveFlipY }) => {
    const { t } = useI18n();
    const active = useCanvasTipCaptureActive();
    const rootRef = useRef<HTMLDivElement>(null);
    const [box, setBox] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);
    const [busy, setBusy] = useState(false);
    const dragRef = useRef<{ pointerId: number } | null>(null);

    useEffect(
      () => () => {
        if (isCanvasTipCaptureActive()) {
          finishCanvasTipCapture(null);
        }
      },
      []
    );

    useEffect(() => {
      if (!active) {
        setBox(null);
        setBusy(false);
        dragRef.current = null;
        return;
      }
      const onKey = (e: KeyboardEvent) => {
        if (e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
          finishCanvasTipCapture(null);
        }
      };
      window.addEventListener('keydown', onKey, true);
      return () => window.removeEventListener('keydown', onKey, true);
    }, [active]);

    const localPoint = (e: React.PointerEvent) => {
      const r = rootRef.current?.getBoundingClientRect();
      return { x: e.clientX - (r?.left ?? 0), y: e.clientY - (r?.top ?? 0) };
    };

    const capture = useCallback(
      async (finalBox: { x0: number; y0: number; x1: number; y1: number }) => {
        const cam = navigation
          ? navigation.getCameraState()
          : { pan: livePan, zoom: liveZoom, rotation: liveRotation, flipX: liveFlipX, flipY: liveFlipY };
        const m = getCanvasToViewportMatrix(
          cam.pan,
          cam.zoom,
          cam.rotation,
          dimensions,
          1,
          1,
          cam.flipX,
          cam.flipY
        );
        const region = viewportBoxToDocumentRect(finalBox, m, dimensions);
        if (!region) {
          uiStoreActions.showToast(t('Drag a box over the artwork to capture a tip'));
          setBox(null);
          return;
        }
        const sessionId = getCanvasTipCaptureSessionId();
        setBusy(true);
        try {
          const flat = await flattenNativeDocument(null, {
            region,
            maxDim: CAPTURE_MAX_DIM,
            fillWhiteBackground: false,
          });
          if (!isCanvasTipCaptureActive() || getCanvasTipCaptureSessionId() !== sessionId) {
            return;
          }
          if (!flat) {
            uiStoreActions.showToast(t('Canvas capture needs the desktop canvas engine'));
            finishCanvasTipCapture(null, sessionId);
            return;
          }
          const dataUrl = createTipFromRgba(flat.rgba, flat.width, flat.height);
          if (!dataUrl) {
            uiStoreActions.showToast(t('No ink found in that area — try a darker mark'));
            setBox(null);
            setBusy(false);
            return;
          }
          finishCanvasTipCapture(dataUrl, sessionId);
        } catch {
          if (!isCanvasTipCaptureActive() || getCanvasTipCaptureSessionId() !== sessionId) {
            return;
          }
          uiStoreActions.showToast(t('Could not capture the canvas'));
          finishCanvasTipCapture(null, sessionId);
        }
      },
      [navigation, livePan, liveZoom, liveRotation, liveFlipX, liveFlipY, dimensions, t]
    );

    if (!active) return null;

    const rect = box
      ? {
          left: Math.min(box.x0, box.x1),
          top: Math.min(box.y0, box.y1),
          width: Math.abs(box.x1 - box.x0),
          height: Math.abs(box.y1 - box.y0),
        }
      : null;

    return (
      <div
        ref={rootRef}
        data-native-occluder="true"
        data-testid="canvas-tip-capture-overlay"
        className={`absolute inset-0 z-[70] select-none touch-none ${busy ? 'cursor-progress' : 'cursor-crosshair'}`}
        style={{ background: 'rgba(0, 0, 0, 0.12)' }}
        onPointerDown={(e) => {
          if (busy || e.button !== 0) return;
          e.preventDefault();
          e.stopPropagation();
          try {
            e.currentTarget.setPointerCapture(e.pointerId);
          } catch {
            // ignore
          }
          const p = localPoint(e);
          dragRef.current = { pointerId: e.pointerId };
          setBox({ x0: p.x, y0: p.y, x1: p.x, y1: p.y });
        }}
        onPointerMove={(e) => {
          if (!dragRef.current || dragRef.current.pointerId !== e.pointerId) return;
          const p = localPoint(e);
          setBox((prev) => (prev ? { ...prev, x1: p.x, y1: p.y } : prev));
        }}
        onPointerUp={(e) => {
          if (!dragRef.current || dragRef.current.pointerId !== e.pointerId) return;
          dragRef.current = null;
          const p = localPoint(e);
          const finalBox = box ? { ...box, x1: p.x, y1: p.y } : null;
          if (!finalBox || Math.abs(finalBox.x1 - finalBox.x0) < 4 || Math.abs(finalBox.y1 - finalBox.y0) < 4) {
            setBox(null);
            return;
          }
          setBox(finalBox);
          void capture(finalBox);
        }}
        onPointerCancel={() => {
          dragRef.current = null;
          setBox(null);
        }}
      >
        {rect && (
          <div
            className="absolute pointer-events-none border border-dashed border-ui-accent"
            style={{
              left: rect.left,
              top: rect.top,
              width: rect.width,
              height: rect.height,
              boxShadow: '0 0 0 9999px rgba(0, 0, 0, 0.28)',
              background: 'rgba(56, 132, 255, 0.08)',
            }}
          />
        )}
        <div
          className="absolute top-3 left-1/2 -translate-x-1/2 flex items-center gap-2 px-3 py-1.5 rounded-ui-md bg-ui-elevated/95 border border-ui-default shadow-ui-popover text-[11px] text-ui-primary"
          onPointerDown={(e) => e.stopPropagation()}
        >
          <Crop className="w-3.5 h-3.5 text-ui-accent shrink-0" />
          <span>
            {busy
              ? t('Capturing tip...')
              : t('Drag over the canvas to capture a brush tip · Esc to cancel')}
          </span>
          <button
            type="button"
            onClick={() => finishCanvasTipCapture(null)}
            aria-label={t('Cancel capture')}
            className="w-5 h-5 rounded-ui-xs flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover cursor-pointer"
          >
            <X className="w-3 h-3" />
          </button>
        </div>
      </div>
    );
  }
);
CanvasTipCaptureOverlay.displayName = 'CanvasTipCaptureOverlay';
