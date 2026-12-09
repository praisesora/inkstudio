export type {
  SavedFileInfo,
  SaveProgress,
  SaveDocumentData,
  InkProjectManifest,
  ParsedInkProject,
  TimelapsePersistenceFrameMeta,
  TimelapsePersistenceSnapshot,
  TimelapsePersistenceProvider,
  ExportImageOptions,
  ExportImageResult,
  CompositeCanvasOptions,
  GpuTilePlanEntry,
  TileFormat,
} from './saveManager/types';

export {
  PRIMARY_PROJECT_EXTENSION,
  INK_DEFAULT_TILE_EXPORT_SIZE,
  isInkProjectBytes,
  canvasToBlob,
} from './saveManager/types';

export { toAgPsdBlendMode, buildPsdLayerTree } from './saveManager/psdExport';

export {
  exportImage,
  serializeDocument,
  downloadFile,
  promptSaveAs,
  saveToExistingHandle,
  promptExportPngImage,
} from './saveManager/fileActions';

export {
  KNOWN_DOCUMENT_EXTENSIONS,
  normalizeExtension,
  stripDocumentExtensions,
  sanitizeDocumentStem,
  buildCleanFileName,
  normalizeSavedFileName,
  buildNextIncrementalStem,
  buildNextIncrementalFileName,
  getParentDirectory,
} from './saveManager/fileNameUtils';
