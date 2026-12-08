import type { ToolType } from '../types/editor';

export interface PeerCursorState {
  peerId: string | number;
  x: number;
  y: number;
  isDrawing: boolean;
  /**
   * True when the remote peer explicitly reported that its pointer left the canvas
   * (stylus lifted out of hover range, mouse left the viewport, window lost focus).
   */
  hidden: boolean;
  tool: ToolType;
  lastActive: number;
  /** Local receive timestamp (performance.now() ms) of the latest positional sample. */
  sampleTime: number;
  /** Monotonic counter bumped on every positional sample, so renderers can detect new data cheaply. */
  sampleSeq: number;
}

export interface PeerCursorPatch {
  x?: number;
  y?: number;
  isDrawing?: boolean;
  hidden?: boolean;
  tool?: ToolType;
  lastActive?: number;
}

export type PeerCursorListener = (peerKey: string | null) => void;

export interface PeerCursorStore {
  /** Direct mutable map keyed by `String(peerId)` for zero-allocation reads inside rAF loops. */
  readonly cursors: Map<string, PeerCursorState>;
  get: (peerId: string | number) => PeerCursorState | undefined;
  update: (peerId: string | number, patch: PeerCursorPatch) => PeerCursorState | null;
  /** Marks a peer's cursor as hidden (pointer left the canvas) without forgetting its position. */
  hide: (peerId: string | number) => void;
  delete: (peerId: string | number) => void;
  clear: () => void;
  subscribe: (listener: PeerCursorListener) => () => void;
}

const nowMs = (): number =>
  typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();

/**
 * Lightweight mutable store for high-frequency (40–60 Hz) ephemeral peer cursor kinematics
 * (`x`, `y`, `isDrawing`, `hidden`, `tool`, `lastActive`). Completely decoupled from React state so
 * incoming `CURSOR_MOVE` bursts trigger zero React re-renders.
 */
export function createPeerCursorStore(): PeerCursorStore {
  const cursors = new Map<string, PeerCursorState>();
  const listeners = new Set<PeerCursorListener>();

  const notify = (peerKey: string | null) => {
    listeners.forEach((listener) => {
      listener(peerKey);
    });
  };

  return {
    cursors,

    get(peerId: string | number): PeerCursorState | undefined {
      return cursors.get(String(peerId));
    },

    update(peerId: string | number, patch: PeerCursorPatch): PeerCursorState | null {
      const key = String(peerId);
      const existing = cursors.get(key);
      const hasX = typeof patch.x === 'number' && Number.isFinite(patch.x);
      const hasY = typeof patch.y === 'number' && Number.isFinite(patch.y);
      const hasPos = hasX && hasY;

      if (existing) {
        if (hasPos) {
          existing.x = patch.x!;
          existing.y = patch.y!;
          existing.sampleTime = nowMs();
          existing.sampleSeq += 1;
        }
        if (patch.isDrawing !== undefined) existing.isDrawing = patch.isDrawing;
        if (patch.tool !== undefined) existing.tool = patch.tool;
        if (patch.hidden !== undefined) {
          existing.hidden = patch.hidden;
        } else if (hasPos) {
          // Any fresh positional sample implies the pointer is back over the canvas.
          existing.hidden = false;
        }
        if (existing.hidden) existing.isDrawing = false;
        existing.lastActive = patch.lastActive ?? Date.now();
        notify(key);
        return existing;
      }

      if (!hasPos) {
        return null;
      }

      const hidden = Boolean(patch.hidden);
      const created: PeerCursorState = {
        peerId,
        x: patch.x!,
        y: patch.y!,
        isDrawing: hidden ? false : Boolean(patch.isDrawing),
        hidden,
        tool: patch.tool ?? 'brush',
        lastActive: patch.lastActive ?? Date.now(),
        sampleTime: nowMs(),
        sampleSeq: 1,
      };
      cursors.set(key, created);
      notify(key);
      return created;
    },

    hide(peerId: string | number): void {
      const key = String(peerId);
      const existing = cursors.get(key);
      if (!existing || existing.hidden) return;
      existing.hidden = true;
      existing.isDrawing = false;
      existing.lastActive = Date.now();
      notify(key);
    },

    delete(peerId: string | number): void {
      const key = String(peerId);
      if (cursors.delete(key)) {
        notify(key);
      }
    },

    clear(): void {
      if (cursors.size === 0) return;
      cursors.clear();
      notify(null);
    },

    subscribe(listener: PeerCursorListener): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}
