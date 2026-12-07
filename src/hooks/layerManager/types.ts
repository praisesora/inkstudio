import { Dispatch, MutableRefObject, SetStateAction } from 'react';
import {
  CanvasDimensions,
  HistoryActionType,
  LayerItem,
  LayerTreeDelta,
  TileDelta,
} from '../../types/editor';
import type { PushHistoryStepFn } from '../drawing/types';

export interface UseLayerManagerProps {
  dimensions: CanvasDimensions;
  activeSessionId?: string | null;
  pushHistoryStepRef?: MutableRefObject<PushHistoryStepFn | null | undefined>;
}

export interface LayerManagerContext {
  dimensions: CanvasDimensions;
  dimensionsRef: MutableRefObject<CanvasDimensions>;
  activeSessionIdRef: MutableRefObject<string | null>;
  layersSessionIdRef?: MutableRefObject<string | null>;
  setLayersSessionId?: (docId: string | null) => void;
  defaultToneFrequencyRef: MutableRefObject<number>;
  thumbDebounceTimersRef: MutableRefObject<Map<string, ReturnType<typeof setTimeout>>>;
  layers: LayerItem[];
  setLayers: Dispatch<SetStateAction<LayerItem[]>>;
  layersRef: MutableRefObject<LayerItem[]>;
  activeLayerId: string;
  setActiveLayerId: (id: string) => void;
  activeLayerIdRef: MutableRefObject<string>;
  selectedLayerIds: string[];
  setSelectedLayerIds: (ids: string[] | ((prev: string[]) => string[])) => void;
  selectedLayerIdsRef: MutableRefObject<string[]>;
  suppressHistoryDepthRef: MutableRefObject<number>;
  recordLayerHistory: (
    label: string,
    targetLayerId: string,
    layerTreeDelta?: LayerTreeDelta,
    tileDeltas?: TileDelta[],
    actionType?: HistoryActionType
  ) => void;
}

export interface LayerCanvasRegistryApi {
  updateLayerThumbnail: (id: string, immediate?: boolean) => void;
}
