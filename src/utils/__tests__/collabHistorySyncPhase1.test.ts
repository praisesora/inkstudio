import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LayerItem } from '../../types/editor';
import type { TileStreamMessage } from '../../types/multiplayer';
import { TILE_CODEC_EMPTY, TILE_CODEC_LZ4, TILE_CODEC_SUBRECT_LZ4 } from '../collabTileCodec';

// `useLayerCollabSync` only uses `useCallback`; make it the identity so the hook's callbacks can
// be exercised directly without a React renderer.
vi.mock('react', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react')>();
  return { ...actual, useCallback: <T>(fn: T) => fn };
});

const mockMp = vi.hoisted(() => ({
  connected: true,
  role: 'editor' as string,
  streamNativeLayerTiles: vi.fn(),
  streamNativeDirtyRectTiles: vi.fn(),
  sendNativeLayerMask: vi.fn(),
  markStrokeTileCommit: vi.fn(),
  sendLayerClear: vi.fn(),
}));

vi.mock('../../services/multiplayerService', () => ({
  multiplayerService: {
    isConnected: () => mockMp.connected,
    getLocalRole: () => mockMp.role,
    canSendMutation: () => mockMp.connected && mockMp.role !== 'viewer',
    streamNativeLayerTiles: (...a: unknown[]) => mockMp.streamNativeLayerTiles(...a),
    streamNativeDirtyRectTiles: (...a: unknown[]) => mockMp.streamNativeDirtyRectTiles(...a),
    sendNativeLayerMask: (...a: unknown[]) => mockMp.sendNativeLayerMask(...a),
    markStrokeTileCommit: (...a: unknown[]) => mockMp.markStrokeTileCommit(...a),
    sendLayerClear: (...a: unknown[]) => mockMp.sendLayerClear(...a),
  },
}));

const bridgeLog = vi.hoisted(() => ({ calls: [] as string[] }));
const mockBridge = vi.hoisted(() => ({
  createNativeDocument: vi.fn(),
  syncNativeLayers: vi.fn(),
  addNativeLayerMask: vi.fn(),
  ingestNativeDirtyRect: vi.fn(),
  addNativeLayer: vi.fn(),
  deleteNativeLayer: vi.fn(),
}));

vi.mock('../nativeEngineBridge', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../nativeEngineBridge')>();
  return {
    ...actual,
    createNativeDocument: (...a: unknown[]) => mockBridge.createNativeDocument(...a),
    syncNativeLayers: (...a: unknown[]) => mockBridge.syncNativeLayers(...a),
    addNativeLayerMask: (...a: unknown[]) => mockBridge.addNativeLayerMask(...a),
    ingestNativeDirtyRect: (...a: unknown[]) => mockBridge.ingestNativeDirtyRect(...a),
    addNativeLayer: (...a: unknown[]) => mockBridge.addNativeLayer(...a),
    deleteNativeLayer: (...a: unknown[]) => mockBridge.deleteNativeLayer(...a),
    nativeRasterizeVectorLayer: async () => null,
    requestNativeThumbnails: async () => {},
  };
});

import {
  buildDocumentTileGridCoords,
  coalesceIncomingTile,
  evaluateIncomingTileOrder,
  PendingTileBatchEntry,
} from '../../hooks/useMultiplayer';
import { syncNativeHistoryResultToPeers } from '../../hooks/drawing/useDrawingHistory';
import { syncCommittedNativeStroke } from '../../hooks/drawing/useBrushStrokeSession';
import { useLayerCollabSync } from '../../hooks/layerManager/useLayerCollabSync';
import type { LayerManagerContext } from '../../hooks/layerManager/types';
import {
  NativeHistoryMutationResult,
  runSerializedNativeCollabOp,
  whenNativeCollabOpsIdle,
} from '../nativeEngineBridge';
import { buildDocumentStateChecksumFromNative, diffStateChecksums } from '../collabDiagnostics';

function tile(partial: Partial<TileStreamMessage>): TileStreamMessage {
  return {
    type: 'BINARY_TILE',
    layerId: 'L',
    tileX: 0,
    tileY: 0,
    format: 'color-32bit',
    version: 1,
    data: null,
    ...partial,
  } as TileStreamMessage;
}

function deferred<T = void>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

function historyResult(partial: Partial<NativeHistoryMutationResult>): NativeHistoryMutationResult {
  return {
    doc: { id: 'doc-1', layers: [] },
    layersChanged: false,
    dimensionsChanged: false,
    changedLayerIds: [],
    ...partial,
  } as unknown as NativeHistoryMutationResult;
}

beforeEach(() => {
  mockMp.connected = true;
  mockMp.role = 'editor';
  bridgeLog.calls.length = 0;
  for (const fn of Object.values(mockBridge)) fn.mockReset();
  mockBridge.createNativeDocument.mockImplementation(async () => null);
  mockBridge.syncNativeLayers.mockImplementation(async () => null);
  mockBridge.addNativeLayerMask.mockImplementation(async () => null);
  mockBridge.ingestNativeDirtyRect.mockImplementation(async () => null);
  mockBridge.addNativeLayer.mockImplementation(async () => null);
  mockBridge.deleteNativeLayer.mockImplementation(async () => null);
});

afterEach(async () => {
  await whenNativeCollabOpsIdle();
  vi.clearAllMocks();
});

describe('incoming tile ordering gate', () => {
  it('recognises an EMPTY tombstone by codec even though native mode never decodes data', () => {
    const auth = new Map();
    const versions = new Map<string, number>();
    // Unsequenced relay, peer B sends v5 pixels then a native tombstone with an older counter.
    expect(
      evaluateIncomingTileOrder(
        tile({ senderId: 'B', version: 5, codec: TILE_CODEC_LZ4 }),
        auth,
        versions
      )
    ).toBe(true);
    // A native LZ4 tile (data === null, no subRect) with a stale version must NOT be mistaken for
    // a tombstone and slip through the gate...
    expect(
      evaluateIncomingTileOrder(
        tile({ senderId: 'B', version: 4, codec: TILE_CODEC_LZ4 }),
        auth,
        versions
      )
    ).toBe(false);
    // ...while a real tombstone is always accepted and resets the per-sender counter.
    expect(
      evaluateIncomingTileOrder(
        tile({ senderId: 'B', version: 3, codec: TILE_CODEC_EMPTY }),
        auth,
        versions
      )
    ).toBe(true);
    expect(
      evaluateIncomingTileOrder(
        tile({ senderId: 'B', version: 1, codec: TILE_CODEC_LZ4 }),
        auth,
        versions
      )
    ).toBe(true);
  });

  it('accepts a resync frame with a fresh seq and drops a verbatim replay of the old seq', () => {
    const auth = new Map();
    const versions = new Map<string, number>();
    expect(evaluateIncomingTileOrder(tile({ seq: 10, senderId: 'host' }), auth, versions)).toBe(true);
    expect(evaluateIncomingTileOrder(tile({ seq: 20, senderId: 'host' }), auth, versions)).toBe(true);
    // Old server behaviour: the stored frame re-sent with its original seq is dropped as stale.
    expect(evaluateIncomingTileOrder(tile({ seq: 10, senderId: 'host' }), auth, versions)).toBe(false);
    // Fixed server: resync carries a fresh seq and is applied (incl. EMPTY tombstones).
    expect(
      evaluateIncomingTileOrder(
        tile({ seq: 21, senderId: 'host', codec: TILE_CODEC_EMPTY }),
        auth,
        versions
      )
    ).toBe(true);
  });
});

describe('per-frame tile coalescing', () => {
  it('a native full tile and a SUBRECT patch in the same frame do not clobber each other', () => {
    const pending = new Map<string, PendingTileBatchEntry>();
    const enqueued: Array<{ layerId: string; packet: Uint8Array }> = [];
    const enqueue = (layerId: string, packet: Uint8Array) => enqueued.push({ layerId, packet });
    const fullPacket = new Uint8Array([1, 2, 3]);
    const patchPacket = new Uint8Array([4, 5, 6]);

    coalesceIncomingTile(
      pending,
      tile({ version: 1, codec: TILE_CODEC_LZ4, rawPacket: fullPacket }),
      enqueue
    );
    // Native mode: subRect is NOT decoded, only the codec says this is a patch.
    coalesceIncomingTile(
      pending,
      tile({ version: 2, codec: TILE_CODEC_SUBRECT_LZ4, rawPacket: patchPacket }),
      enqueue
    );

    // The full tile went to the ordered apply queue first...
    expect(enqueued).toEqual([{ layerId: 'L', packet: fullPacket }]);
    // ...and the patch is still pending, to be applied after it.
    const entry = pending.get('L:0:0');
    expect(entry?.kind).toBe('subrects');
    expect(entry?.kind === 'subrects' && entry.patches.map((p) => p.rawPacket)).toEqual([
      patchPacket,
    ]);

    // A second patch stacks; a later full tile supersedes everything pending.
    coalesceIncomingTile(pending, tile({ version: 3, codec: TILE_CODEC_SUBRECT_LZ4 }), enqueue);
    expect(pending.get('L:0:0')?.kind === 'subrects' && (pending.get('L:0:0') as any).patches.length).toBe(2);
    const tomb = tile({ version: 4, codec: TILE_CODEC_EMPTY });
    coalesceIncomingTile(pending, tomb, enqueue);
    expect(pending.get('L:0:0')).toEqual({ kind: 'full', msg: tomb });
    expect(enqueued).toHaveLength(1);
  });
});

describe('serialized native collab ops', () => {
  it('runs ops strictly FIFO and a failing op does not block the next one', async () => {
    const order: string[] = [];
    const gate = deferred();
    const a = runSerializedNativeCollabOp(async () => {
      await gate.promise;
      order.push('a');
    });
    const b = runSerializedNativeCollabOp(async () => {
      order.push('b');
      throw new Error('boom');
    });
    const c = runSerializedNativeCollabOp(() => {
      order.push('c');
      return 42;
    });
    await Promise.resolve();
    expect(order).toEqual([]);
    gate.resolve();
    await a;
    await expect(b).rejects.toThrow('boom');
    await expect(c).resolves.toBe(42);
    expect(order).toEqual(['a', 'b', 'c']);
  });
});

function makeCtx(layers: LayerItem[]) {
  const layersRef = { current: layers };
  const ctx = {
    dimensionsRef: { current: { width: 512, height: 512, dpi: 72 } },
    activeSessionIdRef: { current: 'doc-1' as string | null },
    setLayersSessionId: () => {},
    thumbDebounceTimersRef: { current: new Map() },
    layersRef,
    setLayers: (v: LayerItem[] | ((prev: LayerItem[]) => LayerItem[])) => {
      layersRef.current = typeof v === 'function' ? v(layersRef.current) : v;
    },
    activeLayerIdRef: { current: 'l1' },
    setActiveLayerId: () => {},
    setSelectedLayerIds: () => {},
  } as unknown as LayerManagerContext;
  return { ctx, layersRef };
}

const rasterLayer = (id: string, extra: Partial<LayerItem> = {}) =>
  ({
    id,
    name: id,
    type: 'raster',
    visible: true,
    opacity: 1,
    blendMode: 'normal',
    locked: false,
    ...extra,
  }) as unknown as LayerItem;

describe('remote document sync queue', () => {
  it('DOC_SYNC_RESPONSE followed immediately by BINARY_TILE: tiles wait for doc + layers', async () => {
    const createGate = deferred();
    mockBridge.createNativeDocument.mockImplementation(async (params: { colorMode: string }) => {
      bridgeLog.calls.push(`create:${params.colorMode}`);
      await createGate.promise;
    });
    mockBridge.syncNativeLayers.mockImplementation(async () => {
      bridgeLog.calls.push('syncLayers');
    });
    const { ctx } = makeCtx([]);
    const sync = useLayerCollabSync(ctx);

    sync.syncRemoteDocument(
      [rasterLayer('l1')] as any,
      'l1',
      'doc-1',
      { width: 512, height: 512, dpi: 72 },
      undefined,
      'grayscale'
    );
    // The tile pump enqueues on the same FIFO right after the doc sync message.
    const applied = runSerializedNativeCollabOp(async () => {
      bridgeLog.calls.push('applyTiles');
    });

    await Promise.resolve();
    await Promise.resolve();
    expect(bridgeLog.calls).toEqual(['create:grayscale']);
    createGate.resolve();
    await applied;
    expect(bridgeLog.calls).toEqual(['create:grayscale', 'syncLayers', 'applyTiles']);
  });

  it('a partial remote mask delta patches the existing mask instead of re-initialising it', async () => {
    const { ctx } = makeCtx([rasterLayer('l1', { hasMask: true } as Partial<LayerItem>)]);
    const sync = useLayerCollabSync(ctx);
    const msg = {
      type: 'BINARY_MASK',
      layerId: 'l1',
      x: 10,
      y: 10,
      width: 2,
      height: 2,
      isFullReplace: false,
      data: new Uint8Array(4),
    } as any;
    sync.applyRemoteMaskData(msg);
    await whenNativeCollabOpsIdle();
    expect(mockBridge.addNativeLayerMask).not.toHaveBeenCalled();
    expect(mockBridge.ingestNativeDirtyRect).toHaveBeenCalledTimes(1);

    sync.applyRemoteMaskData({ ...msg, isFullReplace: true });
    await whenNativeCollabOpsIdle();
    expect(mockBridge.addNativeLayerMask).toHaveBeenCalledTimes(1);
    expect(mockBridge.ingestNativeDirtyRect).toHaveBeenCalledTimes(2);
  });

  it('the first mask packet on a mask-less layer creates the mask', async () => {
    const { ctx } = makeCtx([rasterLayer('l1')]);
    const sync = useLayerCollabSync(ctx);
    sync.applyRemoteMaskData({
      type: 'BINARY_MASK',
      layerId: 'l1',
      x: 0,
      y: 0,
      width: 1,
      height: 1,
      isFullReplace: false,
      data: new Uint8Array(1),
    } as any);
    await whenNativeCollabOpsIdle();
    const order = [
      mockBridge.addNativeLayerMask.mock.invocationCallOrder[0],
      mockBridge.ingestNativeDirtyRect.mock.invocationCallOrder[0],
    ];
    expect(order[0]).toBeLessThan(order[1]);
  });
});

describe('history results mirrored to peers', () => {
  it('streams exactly the changed tiles (incl. emptied ones) with the capture id, and masks', () => {
    const res = historyResult({
      changedLayerIds: ['l1', 'l2'],
      changedTiles: {
        l1: [
          { tx: 0, ty: 0 },
          { tx: 3, ty: 1 },
        ],
      },
      changedMaskLayerIds: ['l2', 'l3'],
      collabCaptureId: 77,
      doc: {
        id: 'doc-1',
        layers: [
          { id: 'l1' },
          { id: 'l2', hasMask: true },
          // l3's mask was removed by this step (`hasMask` omitted) -> must not be re-sent.
          { id: 'l3' },
        ],
      } as any,
    });
    const out = syncNativeHistoryResultToPeers(res, 'doc-1');
    expect(out.synced).toBe(true);
    expect(out.conflictNotice).toBeUndefined();
    expect(mockMp.streamNativeLayerTiles).toHaveBeenCalledTimes(1);
    expect(mockMp.streamNativeLayerTiles).toHaveBeenCalledWith('l1', {
      coords: [
        { tx: 0, ty: 0 },
        { tx: 3, ty: 1 },
      ],
      docId: 'doc-1',
      captureId: 77,
    });
    expect(mockMp.sendNativeLayerMask).toHaveBeenCalledTimes(1);
    expect(mockMp.sendNativeLayerMask).toHaveBeenCalledWith('l2', undefined, undefined, 'doc-1');
  });

  it('reports a conflict notice when collaborators’ pixels were kept', () => {
    const out = syncNativeHistoryResultToPeers(
      historyResult({ changedTiles: {}, contestedTileCount: 3, preservedPeerEdits: true }),
      'doc-1'
    );
    expect(out.conflictNotice).toContain('3');
  });

  it('falls back to whole-layer streaming for an engine without exact coords', () => {
    syncNativeHistoryResultToPeers(historyResult({ changedLayerIds: ['l1'] }), 'doc-1');
    expect(mockMp.streamNativeLayerTiles).toHaveBeenCalledWith('l1', { docId: 'doc-1' });
  });

  it('viewers and offline sessions send nothing', () => {
    mockMp.role = 'viewer';
    const res = historyResult({ changedTiles: { l1: [{ tx: 0, ty: 0 }] } });
    expect(syncNativeHistoryResultToPeers(res, 'doc-1').synced).toBe(false);
    mockMp.role = 'editor';
    mockMp.connected = false;
    expect(syncNativeHistoryResultToPeers(res, 'doc-1').synced).toBe(false);
    expect(mockMp.streamNativeLayerTiles).not.toHaveBeenCalled();
  });
});

describe('stroke commit sync', () => {
  const dirtyRect = { x: 0, y: 0, width: 10, height: 10 };

  it('streams exactly the touched coords with the commit capture', () => {
    const onQueued = vi.fn();
    syncCommittedNativeStroke(
      {
        layerId: 'l1',
        dirtyRect,
        isMask: false,
        touchedCoords: [{ tx: 2, ty: 5 }],
        collabCaptureId: 9,
      } as any,
      'stroke-1',
      'doc-1',
      onQueued
    );
    expect(mockMp.streamNativeLayerTiles).toHaveBeenCalledWith('l1', {
      coords: [{ tx: 2, ty: 5 }],
      strokeId: 'stroke-1',
      docId: 'doc-1',
      captureId: 9,
      onQueued,
    });
    expect(mockMp.streamNativeDirtyRectTiles).not.toHaveBeenCalled();
  });

  it('a mask stroke is sent as a mask, never as color tiles', () => {
    syncCommittedNativeStroke(
      { layerId: 'l1', dirtyRect, isMask: true, touchedCoords: [] } as any,
      'stroke-m',
      'doc-1'
    );
    expect(mockMp.sendNativeLayerMask).toHaveBeenCalledWith('l1', undefined, undefined, 'doc-1');
    expect(mockMp.markStrokeTileCommit).toHaveBeenCalledWith('stroke-m', 0, 'l1');
    expect(mockMp.streamNativeLayerTiles).not.toHaveBeenCalled();
  });

  it('an engine without touched coords falls back to the dirty rect', () => {
    syncCommittedNativeStroke({ layerId: 'l1', dirtyRect } as any, 'stroke-2', 'doc-1');
    expect(mockMp.streamNativeDirtyRectTiles).toHaveBeenCalledWith('l1', dirtyRect, {
      strokeId: 'stroke-2',
      docId: 'doc-1',
      onQueued: undefined,
    });
  });
});

describe('exact native state checksum', () => {
  const layers = [rasterLayer('a'), rasterLayer('b')];
  const native = (aDigests: Record<string, number>, aHash: number) => ({
    docHash: 1,
    layers: [
      { layerId: 'a', hash: aHash, tileCount: Object.keys(aDigests).length, tileDigests: aDigests },
      { layerId: 'b', hash: 5, tileCount: 1, tileDigests: { '0:0': 9 } },
    ],
  });

  it('a phantom tile on one layer marks only that tile, not every layer', () => {
    const host = buildDocumentStateChecksumFromNative(layers, native({ '0:0': 1 }, 100));
    const guest = buildDocumentStateChecksumFromNative(
      layers,
      native({ '0:0': 1, '4:4': 2 }, 101)
    );
    const diff = diffStateChecksums(guest, host);
    expect(diff.matches).toBe(false);
    expect(diff.needsFullDocSync).toBe(false);
    expect(diff.mismatchedTileKeys).toEqual(['a:4:4']);
    expect(diff.mismatchedLayerIds).toEqual([]);
  });

  it('identical native state matches', () => {
    const x = buildDocumentStateChecksumFromNative(layers, native({ '0:0': 1 }, 100));
    const y = buildDocumentStateChecksumFromNative(layers, native({ '0:0': 1 }, 100));
    expect(diffStateChecksums(x, y).matches).toBe(true);
  });

  it('a metadata-only mismatch is still caught after an earlier layer had tile mismatches', () => {
    const host = {
      docHash: 1,
      layers: [
        { layerId: 'a', hash: 1, tileCount: 1, tileDigests: { '0:0': 1 } },
        { layerId: 'b', hash: 2, tileCount: 1, tileDigests: { '0:0': 7 } },
      ],
    };
    const guest = {
      docHash: 2,
      layers: [
        { layerId: 'a', hash: 3, tileCount: 1, tileDigests: { '0:0': 99 } },
        // Same tiles, different layer hash (e.g. opacity) -> needs a doc sync.
        { layerId: 'b', hash: 4, tileCount: 1, tileDigests: { '0:0': 7 } },
      ],
    };
    expect(diffStateChecksums(guest, host).needsFullDocSync).toBe(true);
  });

  it('builds the whole-layer resync grid for tombstones', () => {
    expect(buildDocumentTileGridCoords({ width: 300, height: 256 })).toEqual([
      { tx: 0, ty: 0 },
      { tx: 1, ty: 0 },
    ]);
    expect(buildDocumentTileGridCoords({ width: 256 * 100, height: 256 * 100 })).toBeNull();
  });
});
