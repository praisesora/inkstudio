import React, { useEffect, useRef } from 'react';
import type { CollabPeer } from '../../types/multiplayer';
import type { CanvasNavigationHandle } from '../../hooks/useCanvasNavigation';
import type { PeerCursorStore } from '../../utils/peerCursorStore';

/**
 * Remote cursor playback model
 * ----------------------------
 * Remote cursor samples arrive at ~30–60 Hz with network jitter. Chasing the newest sample with
 * an exponential filter (the previous implementation) both lags noticeably AND stutters, because
 * the target only moves when a packet lands. Instead we keep a tiny timestamped sample buffer and
 * play it back slightly in the past (`renderDelay` ≈ one packet interval + jitter), linearly
 * interpolating between the two samples that bracket the playback time. The result is a cursor
 * that moves continuously and traces exactly the path the remote user's brush indicator took.
 */
const MAX_SAMPLES = 12;
const MIN_RENDER_DELAY_MS = 18;
const MAX_RENDER_DELAY_MS = 120;
/** Inter-arrival gaps longer than this are treated as "pointer was idle", not as slow motion. */
const IDLE_GAP_MS = 160;
const DEFAULT_INTERVAL_MS = 20;
const HIDE_FADE_MS = 140;

interface CursorSample {
  t: number;
  x: number;
  y: number;
}

interface CursorAnimState {
  samples: CursorSample[];
  intervalEma: number;
  jitterEma: number;
  lastSeq: number;
  x: number;
  y: number;
  isDrawing: boolean;
  hidden: boolean;
  shown: boolean;
  hideTimer: ReturnType<typeof setTimeout> | null;
}

interface CursorDomNodes {
  root: HTMLDivElement | null;
  counter: HTMLDivElement | null;
  drawingDot: HTMLSpanElement | null;
}

export interface RemotePeerCursorsOverlayProps {
  peers: CollabPeer[];
  peerCursorStore?: PeerCursorStore;
  navigation?: CanvasNavigationHandle;
  liveFlipX: boolean;
  liveFlipY: boolean;
  liveZoom?: number;
  liveRotation?: number;
}

const nowMs = (): number =>
  typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();

/**
 * Inverse of the artboard's rotate+scale so cursor glyphs stay screen-aligned and a constant
 * on-screen size at any zoom / rotation / view flip. Exported for unit tests.
 */
export function formatPeerCursorCounterTransform(
  zoom: number,
  rotationDeg: number,
  flipX: boolean,
  flipY: boolean
): string {
  const z = Number.isFinite(zoom) && zoom > 1e-4 ? zoom : 1;
  const sx = (flipX ? -1 : 1) / z;
  const sy = (flipY ? -1 : 1) / z;
  const r = Number.isFinite(rotationDeg) ? rotationDeg : 0;
  return `scale(${sx}, ${sy}) rotate(${-r}deg)`;
}

/**
 * Returns the interpolated cursor position at `renderT` from a time-ordered sample buffer.
 * Holds at the newest sample when playback catches up (never extrapolates / overshoots).
 * Exported for deterministic unit testing.
 */
export function samplePeerCursorPath(
  samples: readonly CursorSample[],
  renderT: number
): { x: number; y: number; caughtUp: boolean } {
  const n = samples.length;
  if (n === 0) return { x: 0, y: 0, caughtUp: true };
  const last = samples[n - 1];
  if (renderT >= last.t || n === 1) {
    return { x: last.x, y: last.y, caughtUp: true };
  }
  const first = samples[0];
  if (renderT <= first.t) {
    return { x: first.x, y: first.y, caughtUp: false };
  }
  for (let i = n - 1; i > 0; i--) {
    const a = samples[i - 1];
    if (renderT >= a.t) {
      const b = samples[i];
      const span = b.t - a.t;
      const u = span > 1e-3 ? (renderT - a.t) / span : 1;
      return { x: a.x + (b.x - a.x) * u, y: a.y + (b.y - a.y) * u, caughtUp: false };
    }
  }
  return { x: first.x, y: first.y, caughtUp: false };
}

/**
 * Memoized zero-rerender overlay for remote peer ghost cursors.
 * React only reconciles when the low-frequency `peers` roster changes (join/leave/name/color).
 * All cursor motion runs in a single auto-sleeping requestAnimationFrame loop mutating
 * GPU-composited transforms directly on DOM nodes.
 */
export const RemotePeerCursorsOverlay: React.FC<RemotePeerCursorsOverlayProps> = React.memo(
  ({ peers, peerCursorStore, navigation, liveFlipX, liveFlipY, liveZoom, liveRotation }) => {
    const domNodesRef = useRef<Map<string, CursorDomNodes>>(new Map());
    const animStateRef = useRef<Map<string, CursorAnimState>>(new Map());
    const rafIdRef = useRef<number | null>(null);
    const counterTransformRef = useRef<string>(
      formatPeerCursorCounterTransform(liveZoom ?? 1, liveRotation ?? 0, liveFlipX, liveFlipY)
    );

    const getNodes = (key: string): CursorDomNodes => {
      let nodes = domNodesRef.current.get(key);
      if (!nodes) {
        nodes = { root: null, counter: null, drawingDot: null };
        domNodesRef.current.set(key, nodes);
      }
      return nodes;
    };

    const applyCounterTransformAll = (transform: string) => {
      if (counterTransformRef.current === transform) return;
      counterTransformRef.current = transform;
      domNodesRef.current.forEach((nodes) => {
        if (nodes.counter) nodes.counter.style.transform = transform;
      });
    };

    const writePosition = (key: string, anim: CursorAnimState) => {
      const root = domNodesRef.current.get(key)?.root;
      if (root) {
        root.style.transform = `translate3d(${anim.x}px, ${anim.y}px, 0)`;
      }
    };

    const writeDrawingDot = (key: string, anim: CursorAnimState) => {
      const dot = domNodesRef.current.get(key)?.drawingDot;
      if (!dot) return;
      const next = anim.isDrawing ? '' : 'none';
      if (dot.style.display !== next) dot.style.display = next;
    };

    const writeVisibility = (key: string, anim: CursorAnimState) => {
      const root = domNodesRef.current.get(key)?.root;
      if (!root) return;
      if (anim.shown) {
        if (anim.hideTimer !== null) {
          clearTimeout(anim.hideTimer);
          anim.hideTimer = null;
        }
        if (root.style.display === 'none') root.style.display = '';
        if (root.style.opacity !== '1') root.style.opacity = '1';
      } else {
        if (root.style.display === 'none') return;
        root.style.opacity = '0';
        if (anim.hideTimer === null) {
          anim.hideTimer = setTimeout(() => {
            anim.hideTimer = null;
            const r = domNodesRef.current.get(key)?.root;
            if (r && !anim.shown) r.style.display = 'none';
          }, HIDE_FADE_MS);
        }
      }
    };

    const cancelLoop = () => {
      if (rafIdRef.current !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(rafIdRef.current);
      }
      rafIdRef.current = null;
    };

    const stepFrame = () => {
      rafIdRef.current = null;
      const now = nowMs();
      let needsAnotherFrame = false;

      animStateRef.current.forEach((anim, key) => {
        if (!anim.shown || anim.samples.length === 0) return;
        const delay = Math.max(
          MIN_RENDER_DELAY_MS,
          Math.min(MAX_RENDER_DELAY_MS, anim.intervalEma * 1.15 + anim.jitterEma * 2)
        );
        const p = samplePeerCursorPath(anim.samples, now - delay);
        if (p.x !== anim.x || p.y !== anim.y) {
          anim.x = p.x;
          anim.y = p.y;
          writePosition(key, anim);
        }
        if (!p.caughtUp) needsAnotherFrame = true;
      });

      if (needsAnotherFrame) scheduleLoop();
    };

    const scheduleLoop = () => {
      if (rafIdRef.current !== null) return;
      if (typeof requestAnimationFrame === 'function') {
        rafIdRef.current = requestAnimationFrame(stepFrame);
      } else {
        // Headless fallback without requestAnimationFrame: snap to newest sample immediately
        animStateRef.current.forEach((anim, key) => {
          const last = anim.samples[anim.samples.length - 1];
          if (!last) return;
          anim.x = last.x;
          anim.y = last.y;
          writePosition(key, anim);
        });
      }
    };

    const createAnim = (): CursorAnimState => ({
      samples: [],
      intervalEma: DEFAULT_INTERVAL_MS,
      jitterEma: 0,
      lastSeq: -1,
      x: 0,
      y: 0,
      isDrawing: false,
      hidden: true,
      shown: false,
      hideTimer: null,
    });

    const syncPeerFromStore = (key: string) => {
      const entry = peerCursorStore?.cursors.get(key);
      let anim = animStateRef.current.get(key);

      if (!entry || !Number.isFinite(entry.x) || !Number.isFinite(entry.y) || entry.hidden) {
        if (anim) {
          anim.shown = false;
          anim.isDrawing = false;
          anim.samples.length = 0;
          writeVisibility(key, anim);
          writeDrawingDot(key, anim);
        }
        return;
      }

      if (!anim) {
        anim = createAnim();
        animStateRef.current.set(key, anim);
      }

      anim.isDrawing = entry.isDrawing;
      writeDrawingDot(key, anim);

      if (entry.sampleSeq === anim.lastSeq && anim.shown) return;
      anim.lastSeq = entry.sampleSeq;
      const t = entry.sampleTime;

      if (!anim.shown || anim.samples.length === 0) {
        // (Re)appearing: snap straight to the reported position, never sweep across the canvas.
        anim.samples.length = 0;
        anim.samples.push({ t, x: entry.x, y: entry.y });
        anim.x = entry.x;
        anim.y = entry.y;
        anim.shown = true;
        writePosition(key, anim);
        writeVisibility(key, anim);
        return;
      }

      const prev = anim.samples[anim.samples.length - 1];
      const gap = t - prev.t;
      if (gap > IDLE_GAP_MS) {
        // Pointer was idle: glide from the resting point over one nominal interval instead of
        // stretching the motion across the whole idle gap.
        prev.t = t - anim.intervalEma;
      } else if (gap > 0) {
        const dev = Math.abs(gap - anim.intervalEma);
        anim.intervalEma += (Math.min(gap, 100) - anim.intervalEma) * 0.15;
        anim.jitterEma += (Math.min(dev, 60) - anim.jitterEma) * 0.15;
      }
      if (t <= prev.t) {
        // Same-timestamp burst: replace instead of creating a zero-length segment.
        prev.x = entry.x;
        prev.y = entry.y;
      } else {
        anim.samples.push({ t, x: entry.x, y: entry.y });
        if (anim.samples.length > MAX_SAMPLES) anim.samples.shift();
      }
      scheduleLoop();
    };

    // Follow live zero-rerender camera updates (zoom / rotation / view flip / Follow Camera)
    useEffect(() => {
      if (peers.length === 0) return;
      if (!navigation) {
        applyCounterTransformAll(
          formatPeerCursorCounterTransform(liveZoom ?? 1, liveRotation ?? 0, liveFlipX, liveFlipY)
        );
        return;
      }
      const cam = navigation.getCameraState();
      applyCounterTransformAll(
        formatPeerCursorCounterTransform(cam.zoom, cam.rotation, cam.flipX, cam.flipY)
      );
      return navigation.subscribeCamera((nextCam) => {
        applyCounterTransformAll(
          formatPeerCursorCounterTransform(
            nextCam.zoom,
            nextCam.rotation,
            nextCam.flipX,
            nextCam.flipY
          )
        );
      });
    }, [peers.length, navigation, liveZoom, liveRotation, liveFlipX, liveFlipY]);

    // Prune anim states for departed peers & hydrate initial positions for newly mounted peers
    useEffect(() => {
      if (peers.length === 0) {
        cancelLoop();
        animStateRef.current.forEach((anim) => {
          if (anim.hideTimer !== null) clearTimeout(anim.hideTimer);
        });
        animStateRef.current.clear();
        domNodesRef.current.clear();
        return;
      }

      const activeKeys = new Set<string>();
      for (let i = 0; i < peers.length; i++) {
        const peer = peers[i];
        const key = String(peer.id);
        activeKeys.add(key);

        if (peerCursorStore) {
          syncPeerFromStore(key);
        } else if (
          typeof peer.x === 'number' &&
          Number.isFinite(peer.x) &&
          typeof peer.y === 'number' &&
          Number.isFinite(peer.y)
        ) {
          // Legacy fallback when no peerCursorStore is provided (e.g. standalone mocks)
          const anim = animStateRef.current.get(key) ?? createAnim();
          anim.samples = [{ t: nowMs(), x: peer.x, y: peer.y }];
          anim.x = peer.x;
          anim.y = peer.y;
          anim.isDrawing = Boolean(peer.isDrawing);
          anim.shown = true;
          animStateRef.current.set(key, anim);
          writePosition(key, anim);
          writeVisibility(key, anim);
          writeDrawingDot(key, anim);
        }
      }

      for (const [existingKey, anim] of Array.from(animStateRef.current.entries())) {
        if (!activeKeys.has(existingKey)) {
          if (anim.hideTimer !== null) clearTimeout(anim.hideTimer);
          animStateRef.current.delete(existingKey);
          domNodesRef.current.delete(existingKey);
        }
      }
    }, [peers, peerCursorStore]);

    // Subscribe to zero-rerender peerCursorStore updates (only active while peers exist)
    const hasPeers = peers.length > 0;
    useEffect(() => {
      if (!hasPeers || !peerCursorStore) {
        cancelLoop();
        return;
      }

      const unsubscribe = peerCursorStore.subscribe((changedKey) => {
        if (changedKey === null) {
          animStateRef.current.forEach((anim, key) => {
            anim.shown = false;
            anim.isDrawing = false;
            anim.samples.length = 0;
            writeVisibility(key, anim);
            writeDrawingDot(key, anim);
          });
          cancelLoop();
          return;
        }
        syncPeerFromStore(changedKey);
      });

      return () => {
        unsubscribe();
        cancelLoop();
      };
    }, [hasPeers, peerCursorStore]);

    useEffect(() => {
      return () => {
        cancelLoop();
        animStateRef.current.forEach((anim) => {
          if (anim.hideTimer !== null) clearTimeout(anim.hideTimer);
        });
      };
    }, []);

    if (peers.length === 0) {
      return null;
    }

    return (
      <>
        {peers.map((peer) => {
          const key = String(peer.id);
          return (
            <div
              key={`peer-cursor-${key}`}
              data-testid={`peer-cursor-${key}`}
              ref={(el) => {
                const nodes = getNodes(key);
                nodes.root = el;
                if (el) {
                  const anim = animStateRef.current.get(key);
                  if (anim) {
                    writePosition(key, anim);
                    writeVisibility(key, anim);
                  }
                }
              }}
              className="absolute top-0 left-0 pointer-events-none z-25 select-none"
              style={{
                display: 'none',
                opacity: 0,
                transform: 'translate3d(0px, 0px, 0)',
                transition: `opacity ${HIDE_FADE_MS}ms ease-out`,
                willChange: 'transform',
              }}
            >
              {/* Screen-space counter transform: constant size & upright at any zoom/rotation/flip */}
              <div
                ref={(el) => {
                  const nodes = getNodes(key);
                  nodes.counter = el;
                  if (el) el.style.transform = counterTransformRef.current;
                }}
                className="absolute top-0 left-0"
                style={{ transformOrigin: '0 0', transform: counterTransformRef.current }}
              >
                {/* Colored cursor ring centered on exact (x, y) */}
                <div
                  className="absolute w-3.5 h-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white shadow-md"
                  style={{ backgroundColor: peer.color, left: 0, top: 0 }}
                />
                {/* Floating nametag pill */}
                <div
                  data-testid={`peer-cursor-pill-${key}`}
                  className="absolute top-2.5 left-2 px-1.5 py-0.5 rounded text-[10px] font-semibold text-white shadow-lg whitespace-nowrap flex items-center space-x-1 pointer-events-none"
                  style={{ backgroundColor: peer.color }}
                >
                  <span>{peer.name}</span>
                  <span
                    data-testid={`peer-cursor-drawing-dot-${key}`}
                    ref={(el) => {
                      const nodes = getNodes(key);
                      nodes.drawingDot = el;
                      if (el) {
                        const anim = animStateRef.current.get(key);
                        el.style.display = anim?.isDrawing ? '' : 'none';
                      }
                    }}
                    className="w-1.5 h-1.5 rounded-full bg-white animate-pulse"
                    style={{ display: 'none' }}
                  />
                </div>
              </div>
            </div>
          );
        })}
      </>
    );
  }
);

RemotePeerCursorsOverlay.displayName = 'RemotePeerCursorsOverlay';
