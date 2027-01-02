import { createStore } from '../stores/createStore';
import type { CameraTransformState } from '../hooks/useCanvasNavigation';
import type { AppSettings } from '../types/settings';
import type { CanvasDimensions, CanvasTextureSettings } from '../types/editor';
import type { NavigatorPreviewMode } from '../types/workspace';
import { isTauriEnvironment } from './tauriEnv';

/**
 * The Navigator in a window of its own, which can go to another monitor. That window is a page
 * with its own memory: the main window sends it what to show, and it sends back what was clicked.
 */

export const NAVIGATOR_WINDOW_LABEL = 'navigator';
const MAIN_WINDOW_LABEL = 'main';

const OPEN_KEY = 'ink_studio_navigator_window_open';
const BOUNDS_KEY = 'ink_studio_navigator_window_bounds';

export type NavigatorWindowSettings = Pick<
  AppSettings,
  'appearance' | 'themePreset' | 'language' | 'interfaceScale' | 'iconScale'
>;

export interface NavigatorWindowState {
  /** `null` while no canvas is open. */
  docId: string | null;
  dimensions: CanvasDimensions;
  layersSig: string;
  showCheckerboard: boolean;
  canvasTexture: CanvasTextureSettings | null;
  camera: CameraTransformState;
  /** Size of the canvas area in the main window, in its CSS pixels. */
  viewport: { width: number; height: number };
  previewMode: NavigatorPreviewMode;
  splitRatio: number;
  valueCheckEnabled: boolean;
  isStrokeInProgress: boolean;
  settings: NavigatorWindowSettings;
}

export type NavigatorWindowButton =
  | 'zoomIn'
  | 'zoomOut'
  | 'fitToScreen'
  | 'zoomActualSize'
  | 'rotateLeft'
  | 'rotateRight'
  | 'resetRotation'
  | 'flipHorizontal'
  | 'flipVertical'
  | 'valueCheck';

export type NavigatorWindowCommand =
  | { type: 'ready' }
  | { type: 'button'; button: NavigatorWindowButton }
  | { type: 'pan'; pan: { x: number; y: number }; commit: boolean }
  | { type: 'zoom'; zoom: number; commit: boolean }
  | { type: 'commitCamera' }
  | { type: 'previewMode'; mode: NavigatorPreviewMode }
  | { type: 'splitRatio'; ratio: number; persist: boolean };

interface MainToNavigator {
  state: NavigatorWindowState;
  camera: CameraTransformState;
  stroke: boolean;
}

async function listenTo<T>(name: string, cb: (payload: T) => void): Promise<() => void> {
  const { listen } = await import('@tauri-apps/api/event');
  return listen<T>(`navigator-window://${name}`, (event) => cb(event.payload));
}

async function emitTo(label: string, name: string, payload: unknown): Promise<void> {
  try {
    const { emitTo: emit } = await import('@tauri-apps/api/event');
    await emit(label, `navigator-window://${name}`, payload);
  } catch (err) {
    console.warn(`[navigatorWindow] could not send ${name}:`, err);
  }
}

export function sendToNavigator<K extends keyof MainToNavigator>(
  name: K,
  payload: MainToNavigator[K]
): void {
  void emitTo(NAVIGATOR_WINDOW_LABEL, name, payload);
}

export function listenToMain<K extends keyof MainToNavigator>(
  name: K,
  cb: (payload: MainToNavigator[K]) => void
): Promise<() => void> {
  return listenTo(name, cb);
}

export function sendToMain(command: NavigatorWindowCommand): void {
  void emitTo(MAIN_WINDOW_LABEL, 'command', command);
}

export function listenToNavigator(
  cb: (command: NavigatorWindowCommand) => void
): Promise<() => void> {
  return listenTo('command', cb);
}

/** The user closed the window, or it was closed from here. */
export function listenToNavigatorClosed(cb: () => void): Promise<() => void> {
  return listenTo('closed', cb);
}

export interface NavigatorWindowBounds {
  x: number;
  y: number;
  width: number;
  height: number;
  maximized: boolean;
}

export function parseNavigatorWindowBounds(raw: string | null): NavigatorWindowBounds | null {
  if (!raw) return null;
  try {
    const b = JSON.parse(raw) as Partial<NavigatorWindowBounds> | null;
    const numbers = [b?.x, b?.y, b?.width, b?.height];
    if (!b || !numbers.every((n) => Number.isInteger(n))) return null;
    if (b.width! < 100 || b.height! < 100) return null;
    return { x: b.x!, y: b.y!, width: b.width!, height: b.height!, maximized: b.maximized === true };
  } catch {
    return null;
  }
}

function readStorage(key: string): string | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeStorage(key: string, value: string): void {
  try {
    if (typeof localStorage !== 'undefined') localStorage.setItem(key, value);
  } catch {
    // The window opens in its usual place next time
  }
}

export function loadNavigatorWindowBounds(): NavigatorWindowBounds | null {
  return parseNavigatorWindowBounds(readStorage(BOUNDS_KEY));
}

export function saveNavigatorWindowBounds(bounds: NavigatorWindowBounds): void {
  writeStorage(BOUNDS_KEY, JSON.stringify(bounds));
}

/** Only the desktop app can open windows. */
export function canOpenNavigatorWindow(): boolean {
  return isTauriEnvironment();
}

/** Whether the Navigator is in its own window. Remembered for the next start. */
export const useNavigatorWindowStore = createStore<{ isOpen: boolean }>(() => ({
  isOpen: canOpenNavigatorWindow() && readStorage(OPEN_KEY) === '1',
}));

export function setNavigatorWindowOpen(isOpen: boolean): void {
  useNavigatorWindowStore.setState({ isOpen });
  writeStorage(OPEN_KEY, isOpen ? '1' : '0');
}
