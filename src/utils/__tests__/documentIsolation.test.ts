import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { DocumentStore } from '../documentStore';
import { computeBatchDeleteLayers } from '../../hooks/useLayerManager';
import { LayerItem } from '../../types/editor';

describe('Per-Document Metadata Isolation (Phase 6 Zero-Canvas DocumentStore)', () => {
  let store: DocumentStore;

  beforeEach(() => {
    store = new DocumentStore();
  });

  afterEach(async () => {
    await store.clearAllSessions();
  });

  it('isolates per-document session metadata and switches tabs with zero JS canvas/tile allocation', async () => {
    const docA = store.setActiveDocument('doc-A')!;
    const docB = store.getOrCreateSession('doc-B');

    expect(docA.documentId).toBe('doc-A');
    expect(docA.isActive).toBe(true);
    expect(docB.isActive).toBe(false);
    expect('tileGrid' in docA).toBe(false);
    expect('layerCanvases' in docA).toBe(false);

    store.setActiveDocument('doc-B');
    expect(store.getActiveDocumentId()).toBe('doc-B');
    expect(docA.isActive).toBe(false);
    expect(docB.isActive).toBe(true);

    await store.closeSession('doc-B');
    expect(store.hasSession('doc-B')).toBe(false);
    expect(docB.isDisposed()).toBe(true);
    expect(store.hasSession('doc-A')).toBe(true);
  });

  it('batch-deletes layers cleanly while keeping at least one raster layer alive', () => {
    const layers: LayerItem[] = Array.from({ length: 5 }, (_, i) => ({
      id: `raster-${i}`,
      name: `Layer ${i + 1}`,
      type: 'raster',
      visible: true,
      opacity: 1,
      blendMode: 'normal',
      locked: false,
      parentId: null,
    }));

    const delRes = computeBatchDeleteLayers(layers, ['raster-1', 'raster-2'], 'raster-1');
    expect(delRes.deletedIds).toEqual(['raster-1', 'raster-2']);
    expect(delRes.nextLayers).toHaveLength(3);
  });
});
