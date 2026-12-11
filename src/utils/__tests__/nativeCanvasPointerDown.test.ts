import { afterEach, describe, expect, it, vi } from 'vitest';
import { handleNativeCanvasPointerDown, isTextEntryElement } from '../nativeCanvasPointerDown';
import { buildScaledResizeZones, RESIZE_ZONES } from '../../components/LinuxWindowIntegration';
import { applyInterfaceScale, resetInterfaceScaleState } from '../interfaceScale';

vi.mock('@tauri-apps/api/webview', () => ({
  getCurrentWebview: () => ({ setZoom: async () => {} }),
}));

class FakeEvent {
  constructor(
    public type: string,
    public init: Record<string, unknown>
  ) {}
}

function fakeElement(tagName: string, attrs: Record<string, string> = {}, isContentEditable = false) {
  return {
    tagName,
    isContentEditable,
    getAttribute: (k: string) => (k in attrs ? attrs[k] : null),
    blur: vi.fn(),
  };
}

function fakeDocument(active: unknown) {
  const dispatched: FakeEvent[] = [];
  const doc = {
    activeElement: active,
    body: { dispatchEvent: (e: FakeEvent) => dispatched.push(e) },
    defaultView: { PointerEvent: FakeEvent, MouseEvent: FakeEvent },
  };
  return { doc: doc as unknown as Document, dispatched };
}

describe('native canvas pointer-down bridge (Linux)', () => {
  afterEach(() => {
    resetInterfaceScaleState();
    vi.unstubAllGlobals();
  });

  it('recognizes text-entry elements only', () => {
    expect(isTextEntryElement(fakeElement('INPUT') as unknown as Element)).toBe(true);
    expect(isTextEntryElement(fakeElement('INPUT', { type: 'number' }) as unknown as Element)).toBe(true);
    expect(isTextEntryElement(fakeElement('INPUT', { type: 'checkbox' }) as unknown as Element)).toBe(false);
    expect(isTextEntryElement(fakeElement('INPUT', { type: 'range' }) as unknown as Element)).toBe(false);
    expect(isTextEntryElement(fakeElement('TEXTAREA') as unknown as Element)).toBe(true);
    expect(isTextEntryElement(fakeElement('DIV', {}, true) as unknown as Element)).toBe(true);
    expect(isTextEntryElement(fakeElement('DIV', { contenteditable: 'false' }) as unknown as Element)).toBe(false);
    expect(isTextEntryElement(fakeElement('BUTTON') as unknown as Element)).toBe(false);
    expect(isTextEntryElement(null)).toBe(false);
  });

  it('blurs a focused text field and dispatches pointerdown + mousedown from body', () => {
    vi.stubGlobal('window', { devicePixelRatio: 2 });
    const input = fakeElement('INPUT');
    const { doc, dispatched } = fakeDocument(input);
    handleNativeCanvasPointerDown({ physX: 300, physY: 120 }, doc);
    expect(input.blur).toHaveBeenCalledTimes(1);
    expect(dispatched.map((e) => e.type)).toEqual(['pointerdown', 'mousedown']);
    for (const e of dispatched) {
      expect(e.init.bubbles).toBe(true);
      expect(e.init.clientX).toBe(150);
      expect(e.init.clientY).toBe(60);
      expect(e.init.button).toBe(0);
    }
    expect(dispatched[0].init.pointerType).toBe('mouse');
  });

  it('keeps focus on non-text elements and converts with the WebKitGTK zoom', async () => {
    vi.stubGlobal('navigator', {
      userAgent: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko)',
      platform: 'Linux x86_64',
    });
    vi.stubGlobal('window', { devicePixelRatio: 1, __TAURI_INTERNALS__: {} });
    await applyInterfaceScale(125);
    const button = fakeElement('BUTTON');
    const { doc, dispatched } = fakeDocument(button);
    handleNativeCanvasPointerDown({ physX: 250, physY: 125 }, doc);
    expect(button.blur).not.toHaveBeenCalled();
    expect(dispatched[0].init.clientX).toBe(200);
    expect(dispatched[0].init.clientY).toBe(100);
  });
});

describe('frameless window resize zones (Linux)', () => {
  it('has the 8 edges and corners, each a native occluder target', () => {
    const dirs = RESIZE_ZONES.map((z) => z.direction).sort();
    expect(dirs).toEqual(['East', 'North', 'NorthEast', 'NorthWest', 'South', 'SouthEast', 'SouthWest', 'West']);
    for (const z of RESIZE_ZONES) {
      // Every zone touches the window border it resizes.
      if (z.direction.startsWith('North')) expect(z.style.top).toBe(0);
      if (z.direction.startsWith('South')) expect(z.style.bottom).toBe(0);
      if (z.direction.endsWith('West')) expect(z.style.left).toBe(0);
      if (z.direction.endsWith('East')) expect(z.style.right).toBe(0);
    }
  });

  it('shrinks resize hit borders inversely at 125%–150% UI scale so WindowControls stay clickable', () => {
    const scaled = buildScaledResizeZones(1.5);
    const north = scaled.find((z) => z.direction === 'North')!;
    const ne = scaled.find((z) => z.direction === 'NorthEast')!;
    expect(Number(north.style.height)).toBeLessThanOrEqual(3);
    expect(Number(ne.style.width)).toBeLessThanOrEqual(3);
    expect(Number(ne.style.height)).toBeLessThanOrEqual(3);
  });
});
