import React, { act } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BrushSettings, CspBrush } from '../../types/editor';
import { ALL_BUILTIN_BRUSHES } from '../presetBrushes';
import {
  ERASER_PRESET_ID,
  getEffectiveBrushSettings,
  getFactoryBrushDefaults,
  resetBrushSettingsCache,
  saveBrushSettingsImmediately,
} from '../brushPresetManager';
import { buildExportableBrush, parseInkbFile, serializeInkbBrush } from '../inkbBrushFormat';
import { buildNativeBrushConfigPayload } from '../nativeEngineBridge';
import {
  CSP_PRESSURE_CURVE_PRESETS,
  DEFAULT_PRESSURE_SMOOTHING,
  pressureSensitivityToGamma,
} from '../pressureCurve';
import {
  PenPressurePanel,
  clearCopiedPenPressureProfile,
} from '../../components/PenPressurePanel';
import { ToolOptionsBar } from '../../components/ToolOptionsBar';
import { BrushStudioModal } from '../../components/BrushStudioModal';
import { ToolPropertyInspector } from '../../components/ToolPropertyInspector';
import {
  toolStoreActions,
  uiStoreActions,
  useToolStore,
  useUiStore,
} from '../../stores';
import { registerJaDictionary, setLanguagePreference } from '../../i18n';
import { JA_DICTIONARY } from '../../i18n/ja';

registerJaDictionary(JA_DICTIONARY);

class MiniText {
  nodeType = 3;
  nodeName = '#text';
  parentNode: MiniEl | null = null;
  constructor(
    public nodeValue: string,
    public ownerDocument: MiniDoc
  ) {}
}

class MiniComment {
  nodeType = 8;
  nodeName = '#comment';
  parentNode: MiniEl | null = null;
  constructor(
    public nodeValue: string,
    public ownerDocument: MiniDoc
  ) {}
}

class MiniStyle {
  private map = new Map<string, string>();
  [key: string]: unknown;

  setProperty(k: string, v: string) {
    this.map.set(k, String(v));
    this[k] = String(v);
  }
  getPropertyValue(k: string): string {
    return this.map.get(k) ?? (typeof this[k] === 'string' ? (this[k] as string) : '');
  }
  removeProperty(k: string) {
    this.map.delete(k);
    delete this[k];
  }
}

class MiniEl extends EventTarget {
  nodeType = 1;
  nodeName: string;
  tagName: string;
  namespaceURI = 'http://www.w3.org/1999/xhtml';
  parentNode: MiniEl | null = null;
  childNodes: Array<MiniEl | MiniText | MiniComment> = [];
  style = new MiniStyle();
  className = '';
  disabled = false;
  type = '';
  checked = false;
  clientWidth = 260;
  clientHeight = 120;
  width = 0;
  height = 0;
  attrs = new Map<string, string>();
  dataset: Record<string, string> = {};
  lang = 'en';
  private _value = '';

  constructor(
    tag: string,
    public ownerDocument: MiniDoc
  ) {
    super();
    this.nodeName = tag.toUpperCase();
    this.tagName = tag.toUpperCase();
  }

  get value(): string {
    return this._value;
  }
  set value(v: string) {
    this._value = String(v);
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get options(): MiniEl[] {
    const out: MiniEl[] = [];
    const visit = (node: MiniEl) => {
      for (const c of node.childNodes) {
        if (c instanceof MiniEl) {
          if (c.tagName === 'OPTION') out.push(c);
          else visit(c);
        }
      }
    };
    visit(this);
    return out;
  }
  selected = false;
  defaultSelected = false;
  get textContent(): string {
    return this.childNodes
      .map((c) => (c instanceof MiniText ? c.nodeValue : c instanceof MiniEl ? c.textContent : ''))
      .join('');
  }
  set textContent(val: string) {
    this.childNodes = val ? [new MiniText(val, this.ownerDocument)] : [];
  }
  getBoundingClientRect() {
    return {
      left: 0,
      top: 0,
      right: this.clientWidth,
      bottom: this.clientHeight,
      width: this.clientWidth,
      height: this.clientHeight,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    };
  }
  getContext() {
    return null;
  }
  setPointerCapture() {}
  releasePointerCapture() {}
  hasPointerCapture() {
    return false;
  }
  focus() {
    this.ownerDocument.activeElement = this;
  }
  blur() {
    if (this.ownerDocument.activeElement === this) {
      this.ownerDocument.activeElement = this.ownerDocument.body;
    }
  }
  select() {}
  scrollIntoView() {}
  appendChild<T extends MiniEl | MiniText | MiniComment>(child: T): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }
  insertBefore<T extends MiniEl | MiniText | MiniComment>(
    child: T,
    ref: MiniEl | MiniText | MiniComment | null
  ): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    if (!ref) {
      this.childNodes.push(child);
      return child;
    }
    const idx = this.childNodes.indexOf(ref);
    if (idx >= 0) this.childNodes.splice(idx, 0, child);
    else this.childNodes.push(child);
    return child;
  }
  removeChild<T extends MiniEl | MiniText | MiniComment>(child: T): T {
    const idx = this.childNodes.indexOf(child);
    if (idx >= 0) this.childNodes.splice(idx, 1);
    child.parentNode = null;
    return child;
  }
  setAttribute(name: string, value: string) {
    const v = String(value);
    this.attrs.set(name, v);
    if (name === 'class') this.className = v;
    if (name === 'type') this.type = v;
    if (name === 'value') this._value = v;
    if (name === 'disabled') this.disabled = true;
  }
  getAttribute(name: string): string | null {
    if (name === 'class') return this.className || this.attrs.get('class') || null;
    return this.attrs.get(name) ?? null;
  }
  removeAttribute(name: string) {
    this.attrs.delete(name);
    if (name === 'class') this.className = '';
    if (name === 'disabled') this.disabled = false;
  }
  hasAttribute(name: string): boolean {
    return this.attrs.has(name);
  }
  contains(target: unknown): boolean {
    if (target === this) return true;
    for (const c of this.childNodes) {
      if (c === target) return true;
      if (c instanceof MiniEl && c.contains(target)) return true;
    }
    return false;
  }
  override dispatchEvent(event: Event): boolean {
    if (!event.target) {
      Object.defineProperty(event, 'target', { value: this, configurable: true });
    }
    let cur: MiniEl | null = this;
    while (cur) {
      Object.defineProperty(event, 'currentTarget', { value: cur, configurable: true });
      EventTarget.prototype.dispatchEvent.call(cur, event);
      if (!event.bubbles || event.cancelBubble) break;
      cur = cur.parentNode;
    }
    return !event.defaultPrevented;
  }
  click() {
    if (this.disabled) return;
    const ev = new Event('click', { bubbles: true, cancelable: true });
    this.dispatchEvent(ev);
  }
}

class MiniDoc extends EventTarget {
  nodeType = 9;
  defaultView: unknown = globalThis;
  documentElement: MiniEl;
  head: MiniEl;
  body: MiniEl;
  activeElement: MiniEl | null = null;

  constructor() {
    super();
    this.documentElement = new MiniEl('html', this);
    this.head = new MiniEl('head', this);
    this.body = new MiniEl('body', this);
    this.documentElement.appendChild(this.head);
    this.documentElement.appendChild(this.body);
    this.activeElement = this.body;
  }
  createElement(tag: string) {
    return new MiniEl(tag, this);
  }
  createElementNS(_ns: string, tag: string) {
    return new MiniEl(tag, this);
  }
  createTextNode(text: string) {
    return new MiniText(text, this);
  }
  createComment(text: string) {
    return new MiniComment(text, this);
  }
  querySelectorAll() {
    return [];
  }
}

function walk(root: MiniEl, predicate: (el: MiniEl) => boolean): MiniEl[] {
  const out: MiniEl[] = [];
  const visit = (node: MiniEl) => {
    if (predicate(node)) out.push(node);
    for (const c of node.childNodes) {
      if (c instanceof MiniEl) visit(c);
    }
  };
  visit(root);
  return out;
}

function byTestId(root: MiniEl, id: string): MiniEl | null {
  return walk(root, (el) => el.getAttribute('data-testid') === id)[0] ?? null;
}

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem: (k: string) => (map.has(k) ? map.get(k)! : null),
    key: (i: number) => Array.from(map.keys())[i] ?? null,
    removeItem: (k: string) => {
      map.delete(k);
    },
    setItem: (k: string, v: string) => {
      map.set(k, String(v));
    },
  };
}

function makeMockBrush(presetId: string): BrushSettings {
  return getEffectiveBrushSettings(presetId) as BrushSettings;
}

describe('Per-Pen Pressure Sensitivity Customization (End-to-End)', () => {
  let doc: MiniDoc;
  let container: MiniEl;
  let winTarget: EventTarget;
  let root: Root | null = null;

  const origDoc = globalThis.document;
  const origWin = globalThis.window;
  const origStorage = globalThis.localStorage;
  const origComputedStyle = globalThis.getComputedStyle;
  const origHTMLElement = (globalThis as Record<string, unknown>).HTMLElement;
  const origHTMLIFrameElement = (globalThis as Record<string, unknown>).HTMLIFrameElement;
  const origNode = (globalThis as Record<string, unknown>).Node;
  const origElement = (globalThis as Record<string, unknown>).Element;
  const origAct = (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT;
  const origRaf = globalThis.requestAnimationFrame;
  const origCaf = globalThis.cancelAnimationFrame;

  beforeEach(() => {
    doc = new MiniDoc();
    container = doc.createElement('div');
    doc.body.appendChild(container);
    winTarget = new EventTarget();
    const mockGetComputedStyle = () => ({
      getPropertyValue: (name: string) => {
        if (name === '--ui-text-primary') return '#F2F4F8';
        if (name === '--ui-text-muted') return '#8E94A0';
        return '';
      },
    });
    class HTMLIFrameElementShim extends MiniEl {}
    const mockWindow = {
      document: doc,
      innerWidth: 1280,
      innerHeight: 800,
      devicePixelRatio: 1,
      HTMLElement: MiniEl,
      HTMLIFrameElement: HTMLIFrameElementShim,
      Node: MiniEl,
      Element: MiniEl,
      addEventListener: winTarget.addEventListener.bind(winTarget),
      removeEventListener: winTarget.removeEventListener.bind(winTarget),
      dispatchEvent: winTarget.dispatchEvent.bind(winTarget),
      getComputedStyle: mockGetComputedStyle,
      requestAnimationFrame: (cb: FrameRequestCallback) => {
        cb(0);
        return 1;
      },
      cancelAnimationFrame: () => {},
    };
    doc.defaultView = mockWindow;

    Object.defineProperty(globalThis, 'document', { value: doc, configurable: true, writable: true });
    Object.defineProperty(globalThis, 'window', {
      value: mockWindow,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'localStorage', {
      value: createMemoryStorage(),
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'getComputedStyle', {
      value: mockGetComputedStyle,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'HTMLElement', {
      value: MiniEl,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'HTMLIFrameElement', {
      value: HTMLIFrameElementShim,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'Node', {
      value: MiniEl,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'Element', {
      value: MiniEl,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'requestAnimationFrame', {
      value: mockWindow.requestAnimationFrame,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'cancelAnimationFrame', {
      value: mockWindow.cancelAnimationFrame,
      configurable: true,
      writable: true,
    });
    (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

    resetBrushSettingsCache();
    clearCopiedPenPressureProfile();
    setLanguagePreference('en');
  });

  afterEach(() => {
    if (root) {
      act(() => {
        root!.unmount();
      });
      root = null;
    }
    setLanguagePreference('en');
    clearCopiedPenPressureProfile();

    Object.defineProperty(globalThis, 'document', {
      value: origDoc,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'window', {
      value: origWin,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'localStorage', {
      value: origStorage,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'getComputedStyle', {
      value: origComputedStyle,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'HTMLElement', {
      value: origHTMLElement,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'HTMLIFrameElement', {
      value: origHTMLIFrameElement,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'Node', {
      value: origNode,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'Element', {
      value: origElement,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'requestAnimationFrame', {
      value: origRaf,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(globalThis, 'cancelAnimationFrame', {
      value: origCaf,
      configurable: true,
      writable: true,
    });
    (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = origAct;
  });

  it('persists independent per-pen pressure settings across built-in pens and eraser', () => {
    const gPenInitial = makeMockBrush('g-pen');
    const realGPenInitial = makeMockBrush('real-g-pen');
    const eraserInitial = makeMockBrush(ERASER_PRESET_ID);

    saveBrushSettingsImmediately('g-pen', {
      ...gPenInitial,
      usePressure: true,
      minSizeFactor: 0.14,
      pressureCurve: CSP_PRESSURE_CURVE_PRESETS['soft'].points,
      pressureCurveGamma: 0.62,
      pressureSmoothing: 0.72,
      pressureInputMin: 0.12,
      pressureInputMax: 0.84,
      ignoreGlobalPressureCurve: true,
      opacitySensor: { usePressure: true, pressureMin: 0.2 },
    });

    saveBrushSettingsImmediately('real-g-pen', {
      ...realGPenInitial,
      usePressure: true,
      minSizeFactor: 0.04,
      pressureCurve: CSP_PRESSURE_CURVE_PRESETS['firm'].points,
      pressureCurveGamma: 1.75,
      pressureSmoothing: 0.1,
      pressureInputMin: 0.0,
      pressureInputMax: 1.0,
      ignoreGlobalPressureCurve: false,
    });

    saveBrushSettingsImmediately(ERASER_PRESET_ID, {
      ...eraserInitial,
      usePressure: false,
      pressureCurveGamma: 1.0,
    });

    // Clear in-memory cache to verify full localStorage round-trip persistence
    resetBrushSettingsCache();

    const gPenLoaded = makeMockBrush('g-pen');
    const realGPenLoaded = makeMockBrush('real-g-pen');
    const eraserLoaded = makeMockBrush(ERASER_PRESET_ID);

    expect(gPenLoaded.pressureCurveGamma).toBeCloseTo(0.62, 3);
    expect(gPenLoaded.pressureSmoothing).toBeCloseTo(0.72, 3);
    expect(gPenLoaded.pressureInputMin).toBeCloseTo(0.12, 3);
    expect(gPenLoaded.pressureInputMax).toBeCloseTo(0.84, 3);
    expect(gPenLoaded.ignoreGlobalPressureCurve).toBe(true);
    expect(gPenLoaded.opacitySensor?.usePressure).toBe(true);

    expect(realGPenLoaded.pressureCurveGamma).toBeCloseTo(1.75, 3);
    expect(realGPenLoaded.pressureSmoothing).toBeCloseTo(0.1, 3);
    expect(realGPenLoaded.ignoreGlobalPressureCurve).toBe(false);

    expect(eraserLoaded.usePressure).toBe(false);
  });

  it('forwards per-pen pressure fields to Rust NativeBrushConfig and honors usePressure=false even when sizeSensor.usePressure=true', async () => {
    const gPen = makeMockBrush('g-pen');
    const disabledPayload = await buildNativeBrushConfigPayload(
      'brush',
      {
        ...gPen,
        usePressure: false,
        sizeSensor: { ...(gPen.sizeSensor || {}), usePressure: true },
      },
      '#000000',
      '#ffffff'
    );
    expect(disabledPayload.usePressure).toBe(false);

    const customPayload = await buildNativeBrushConfigPayload(
      'brush',
      {
        ...gPen,
        usePressure: true,
        pressureCurveGamma: 0.58,
        pressureSmoothing: 0.68,
        pressureInputMin: 0.1,
        pressureInputMax: 0.85,
        ignoreGlobalPressureCurve: true,
        pressureCurve: CSP_PRESSURE_CURVE_PRESETS['soft'].points,
      },
      '#000000',
      '#ffffff'
    );
    expect(customPayload.usePressure).toBe(true);
    expect(customPayload.pressureCurveGamma).toBeCloseTo(0.58, 3);
    expect(customPayload.pressureSmoothing).toBeCloseTo(0.68, 3);
    expect(customPayload.pressureInputMin).toBeCloseTo(0.1, 3);
    expect(customPayload.pressureInputMax).toBeCloseTo(0.85, 3);
    expect(customPayload.ignoreGlobalPressureCurve).toBe(true);
    expect(customPayload.pressureCurve).toEqual(CSP_PRESSURE_CURVE_PRESETS['soft'].points);
  });

  it('preserves all per-pen pressure customization fields across .inkb export/import round-trip', () => {
    const base = makeMockBrush('g-pen');
    const customized: BrushSettings = {
      ...base,
      usePressure: true,
      minSizeFactor: 0.18,
      pressureCurve: [
        [0, 0],
        [0.35, 0.72],
        [1, 1],
      ],
      pressureCurveGamma: 0.68,
      pressureSmoothing: 0.52,
      pressureInputMin: 0.09,
      pressureInputMax: 0.86,
      ignoreGlobalPressureCurve: true,
      opacitySensor: { usePressure: true, pressureMin: 0.22 },
      densitySensor: { usePressure: true, pressureMin: 0.15 },
    };

    const exported = buildExportableBrush('g-pen', [], customized);
    const bytes = serializeInkbBrush(exported);
    const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;

    const parsed = parseInkbFile(buffer, 'g-pen.inkb');
    expect(parsed.pressureCurve).toEqual(customized.pressureCurve);
    expect(parsed.pressureCurveGamma).toBeCloseTo(0.68, 3);
    expect(parsed.pressureSmoothing).toBeCloseTo(0.52, 3);
    expect(parsed.pressureInputMin).toBeCloseTo(0.09, 3);
    expect(parsed.pressureInputMax).toBeCloseTo(0.86, 3);
    expect(parsed.ignoreGlobalPressureCurve).toBe(true);
    expect(parsed.opacitySensor?.usePressure).toBe(true);
    expect(parsed.opacitySensor?.pressureMin).toBeCloseTo(0.22, 3);
    expect(parsed.densitySensor?.usePressure).toBe(true);
  });

  it('PenPressurePanel supports presets, copy/paste across pens, fine calibration, and selective reset', () => {
    let gPen = makeMockBrush('g-pen');
    const toastMessages: string[] = [];

    const renderPanel = (
      bs: BrushSettings,
      presetId: string,
      onPatch: (p: Partial<BrushSettings>) => void
    ) => {
      if (!root) root = createRoot(container as unknown as Element);
      act(() => {
        root!.render(
          <PenPressurePanel
            layout="inspector"
            brushSettings={bs}
            presetId={presetId}
            onPatch={onPatch}
            showToast={(msg) => toastMessages.push(msg)}
          />
        );
      });
    };

    renderPanel(gPen, 'g-pen', (patch) => {
      gPen = { ...gPen, ...patch };
    });

    const softBtn = byTestId(container, 'pressure-preset-soft');
    expect(softBtn).toBeTruthy();
    act(() => {
      softBtn!.click();
    });
    expect(gPen.pressureCurve).toEqual(CSP_PRESSURE_CURVE_PRESETS['soft'].points);
    expect(gPen.sizeSensor?.pressureCurve).toEqual(CSP_PRESSURE_CURVE_PRESETS['soft'].points);

    // Expand fine calibration and toggle Bypass Global Curve
    gPen = {
      ...gPen,
      pressureCurveGamma: pressureSensitivityToGamma(45),
      pressureInputMin: 0.1,
      pressureInputMax: 0.85,
      pressureSmoothing: 0.6,
    };
    renderPanel(gPen, 'g-pen', (patch) => {
      gPen = { ...gPen, ...patch };
    });

    const calToggle = byTestId(container, 'pen-pressure-calibration-toggle');
    expect(calToggle).toBeTruthy();
    act(() => {
      calToggle!.click();
    });

    const bypassToggle = byTestId(container, 'pen-pressure-ignore-global-toggle');
    expect(bypassToggle).toBeTruthy();
    act(() => {
      bypassToggle!.click();
    });
    expect(gPen.ignoreGlobalPressureCurve).toBe(true);

    // Copy profile from G-Pen
    renderPanel(gPen, 'g-pen', (patch) => {
      gPen = { ...gPen, ...patch };
    });
    const copyBtn = byTestId(container, 'pen-pressure-copy-btn');
    act(() => {
      copyBtn!.click();
    });
    expect(toastMessages).toContain('Copied pressure settings');

    // Switch to Real G-Pen (with custom size 37) and Paste Pressure
    let realGPen: BrushSettings = { ...makeMockBrush('real-g-pen'), size: 37 };
    renderPanel(realGPen, 'real-g-pen', (patch) => {
      realGPen = { ...realGPen, ...patch };
    });

    const pasteBtn = byTestId(container, 'pen-pressure-paste-btn');
    expect(pasteBtn).toBeTruthy();
    expect(pasteBtn!.disabled).toBe(false);
    act(() => {
      pasteBtn!.click();
    });
    expect(realGPen.ignoreGlobalPressureCurve).toBe(true);
    expect(realGPen.pressureCurveGamma).toBeCloseTo(pressureSensitivityToGamma(45), 3);
    expect(realGPen.pressureInputMin).toBeCloseTo(0.1, 3);
    expect(realGPen.pressureInputMax).toBeCloseTo(0.85, 3);
    expect(realGPen.size).toBe(37);

    // Selective Reset restores Real G-Pen's factory pressure defaults without touching size
    renderPanel(realGPen, 'real-g-pen', (patch) => {
      realGPen = { ...realGPen, ...patch };
    });
    const resetBtn = byTestId(container, 'pen-pressure-reset-btn');
    expect(resetBtn!.disabled).toBe(false);
    act(() => {
      resetBtn!.click();
    });
    const realFactory = getFactoryBrushDefaults('real-g-pen');
    expect(realGPen.ignoreGlobalPressureCurve).toBe(false);
    expect(realGPen.pressureCurveGamma).toBe(1.0);
    expect(realGPen.pressureSmoothing).toBe(DEFAULT_PRESSURE_SMOOTHING);
    expect(realGPen.pressureInputMin).toBe(0);
    expect(realGPen.pressureInputMax).toBe(1);
    expect(realGPen.minSizeFactor).toBe(realFactory?.minSizeFactor);
    expect(realGPen.size).toBe(37);
  });

  it('ToolOptionsBar toggles synchronized pressure and opens the quick Per-Pen Pressure popover', async () => {
    const gPenDef = ALL_BUILTIN_BRUSHES.find((b) => b.id === 'g-pen')!;
    toolStoreActions.selectTool('brush');
    toolStoreActions.updateBrushSettings({
      ...gPenDef.settings,
      preset: 'g-pen',
      brushName: gPenDef.name,
      usePressure: true,
    });

    root = createRoot(container as unknown as Element);
    await act(async () => {
      root!.render(<ToolOptionsBar forceVisible />);
      await Promise.resolve();
    });

    const toggleBtn = byTestId(container, 'tool-options-pressure-toggle');
    expect(toggleBtn).toBeTruthy();

    act(() => {
      toggleBtn!.click();
    });
    expect(useToolStore.getState().brushSettings.usePressure).toBe(false);
    expect(useToolStore.getState().brushSettings.sizeSensor?.usePressure).toBe(false);

    // Open quick per-pen pressure popover (portaled to doc.body)
    const popoverTrigger = byTestId(container, 'tool-options-pressure-popover-trigger');
    expect(popoverTrigger).toBeTruthy();
    act(() => {
      popoverTrigger!.click();
    });

    const popover = byTestId(doc.body, 'tool-options-pressure-popover');
    expect(popover).toBeTruthy();
    expect(byTestId(popover!, 'pen-pressure-panel')).toBeTruthy();

    // Press Escape to close popover cleanly
    act(() => {
      const escEv = new Event('keydown', { bubbles: true, cancelable: true });
      Object.defineProperty(escEv, 'key', { value: 'Escape' });
      winTarget.dispatchEvent(escEv);
    });
    expect(byTestId(doc.body, 'tool-options-pressure-popover')).toBeNull();
  });

  it('BrushStudioModal opens directly on the dedicated Pressure tab when requested and supports Japanese UI', () => {
    const gPen = makeMockBrush('g-pen');
    toolStoreActions.selectTool('brush');
    toolStoreActions.updateBrushSettings(gPen);
    uiStoreActions.setBrushStudioModalOpen(true, 'pressure');

    root = createRoot(container as unknown as Element);
    act(() => {
      root!.render(<BrushStudioModal isOpen onClose={vi.fn()} />);
    });

    const pressureTab = byTestId(container, 'brush-studio-tab-pressure');
    expect(pressureTab).toBeTruthy();
    expect(pressureTab!.getAttribute('aria-current')).toBe('page');
    expect(byTestId(container, 'pen-pressure-panel')).toBeTruthy();

    // Switch to Japanese and confirm translated studio labels render cleanly
    act(() => {
      setLanguagePreference('ja');
    });
    expect(container.textContent).toContain('ペン別筆圧カーブ');
    expect(container.textContent).toContain('筆圧感度');
    expect(container.textContent).toContain('入力範囲とスムージング');

    act(() => {
      uiStoreActions.setBrushStudioModalOpen(false);
    });
    expect(useUiStore.getState().brushStudioInitialTab).toBeNull();
  });

  it('ToolPropertyInspector renders the dedicated Pen Pressure section and persists custom brush pressure edits', () => {
    const customBrush: CspBrush = {
      id: 'csp-test-custom-pen',
      name: 'My Ink Pen',
      category: 'pen',
      size: 14,
      minSizeFactor: 0.05,
      opacity: 1,
      flow: 0.9,
      spacing: 0.06,
      hardness: 0.95,
      thickness: 1,
      angle: 0,
      smoothing: true,
      stabilization: 10,
      importedAt: Date.now(),
      usePressure: true,
      pressureCurve: [
        [0, 0],
        [1, 1],
      ],
      sizeSensor: { usePressure: true, pressureMin: 0.05 },
    };
    let customList: CspBrush[] = [customBrush];
    const setCustomBrushes: React.Dispatch<React.SetStateAction<CspBrush[]>> = (updater) => {
      customList = typeof updater === 'function' ? updater(customList) : updater;
    };

    toolStoreActions.selectTool('brush');
    toolStoreActions.updateBrushSettings({
      ...makeMockBrush('g-pen'),
      preset: customBrush.id,
      brushName: customBrush.name,
      usePressure: true,
      minSizeFactor: 0.05,
      pressureCurve: [
        [0, 0],
        [1, 1],
      ],
      pressureCurveGamma: 1.0,
      pressureSmoothing: DEFAULT_PRESSURE_SMOOTHING,
      pressureInputMin: 0,
      pressureInputMax: 1,
      ignoreGlobalPressureCurve: false,
      sizeSensor: { usePressure: true, pressureMin: 0.05 },
    });

    root = createRoot(container as unknown as Element);
    act(() => {
      root!.render(
        <ToolPropertyInspector
          width={240}
          customBrushes={customList}
          setCustomBrushes={setCustomBrushes}
        />
      );
    });

    const buttons = walk(container, (el) => el.tagName === 'BUTTON');
    const pressureSectionBtn = buttons.find((b) => b.textContent.includes('Pen Pressure'));
    expect(pressureSectionBtn).toBeTruthy();

    act(() => {
      pressureSectionBtn!.click();
    });

    const panel = byTestId(container, 'pen-pressure-panel');
    expect(panel).toBeTruthy();

    const firmBtn = byTestId(container, 'pressure-preset-firm');
    expect(firmBtn).toBeTruthy();
    act(() => {
      firmBtn!.click();
    });

    expect(customList[0].pressureCurve).toEqual(CSP_PRESSURE_CURVE_PRESETS['firm'].points);
    expect(customList[0].sizeSensor?.pressureCurve).toEqual(
      CSP_PRESSURE_CURVE_PRESETS['firm'].points
    );
  });
});
