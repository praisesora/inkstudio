import { act } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NewCanvasModal } from '../NewCanvasModal';
import { CanvasTextureModal } from '../CanvasTextureModal';
import {
  CanvasTextureSettings,
  DEFAULT_CANVAS_TEXTURE_SCALE,
  DEFAULT_CANVAS_TEXTURE_STRENGTH,
  NewCanvasOptions,
  sanitizeCanvasTextureSettings,
} from '../../types/editor';
import {
  documentStoreActions,
  selectIsAnyModalOpen,
  uiStoreActions,
  useDocumentStore,
  useUiStore,
} from '../../stores';

// Minimal DOM harness matching existing component tests in this repository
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
    return this.map.get(k) ?? '';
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
  attrs = new Map<string, string>();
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
  get textContent(): string {
    return this.childNodes
      .map((c) =>
        c instanceof MiniText ? c.nodeValue : c instanceof MiniEl ? c.textContent : ''
      )
      .join('');
  }
  set textContent(val: string) {
    this.childNodes = val ? [new MiniText(val, this.ownerDocument)] : [];
  }
  setAttribute(k: string, v: string) {
    this.attrs.set(k, String(v));
    if (k === 'class') this.className = String(v);
  }
  getAttribute(k: string): string | null {
    return this.attrs.get(k) ?? null;
  }
  removeAttribute(k: string) {
    this.attrs.delete(k);
  }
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
    const idx = ref ? this.childNodes.indexOf(ref) : -1;
    if (idx === -1) this.childNodes.push(child);
    else this.childNodes.splice(idx, 0, child);
    return child;
  }
  removeChild<T extends MiniEl | MiniText | MiniComment>(child: T): T {
    const idx = this.childNodes.indexOf(child);
    if (idx >= 0) {
      this.childNodes.splice(idx, 1);
      child.parentNode = null;
    }
    return child;
  }
  focus() {}
  blur() {}
  closest(selector: string): MiniEl | null {
    let cur: MiniEl | null = this;
    while (cur) {
      if (cur.tagName.toLowerCase() === selector.toLowerCase()) return cur;
      cur = cur.parentNode;
    }
    return null;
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
    this.dispatchEvent(new Event('click', { bubbles: true, cancelable: true }));
  }
  getByTestId(id: string): MiniEl | null {
    if (this.attrs.get('data-testid') === id) return this;
    for (const c of this.childNodes) {
      if (c instanceof MiniEl) {
        const hit = c.getByTestId(id);
        if (hit) return hit;
      }
    }
    return null;
  }
  findButtonByText(label: string): MiniEl | null {
    if (this.tagName === 'BUTTON' && this.textContent.trim() === label) return this;
    for (const c of this.childNodes) {
      if (c instanceof MiniEl) {
        const hit = c.findButtonByText(label);
        if (hit) return hit;
      }
    }
    return null;
  }
}

class MiniDoc extends EventTarget {
  nodeType = 9;
  defaultView: unknown = null;
  documentElement: MiniEl;
  body: MiniEl;
  head: MiniEl;
  constructor() {
    super();
    this.documentElement = new MiniEl('html', this);
    this.head = new MiniEl('head', this);
    this.body = new MiniEl('body', this);
    this.documentElement.appendChild(this.head);
    this.documentElement.appendChild(this.body);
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
}

describe('Canvas & Paper Texture Overlay', () => {
  let miniDoc: MiniDoc;
  let host: MiniEl;
  let root: Root | null = null;
  const prevDoc = globalThis.document;
  const prevWin = globalThis.window;
  const prevHTMLEl = (globalThis as unknown as Record<string, unknown>).HTMLElement;
  const prevEl = (globalThis as unknown as Record<string, unknown>).Element;
  const prevNode = (globalThis as unknown as Record<string, unknown>).Node;
  const prevRaf = globalThis.requestAnimationFrame;
  const prevCaf = globalThis.cancelAnimationFrame;
  const prevReactAct = (globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean })
    .IS_REACT_ACT_ENVIRONMENT;

  beforeEach(() => {
    (globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
      true;
    miniDoc = new MiniDoc();
    class MockIFrame extends MiniEl {}
    const fakeWin = Object.assign(new EventTarget(), {
      document: miniDoc,
      HTMLElement: MiniEl,
      HTMLIFrameElement: MockIFrame,
      HTMLButtonElement: MiniEl,
      Element: MiniEl,
      Node: MiniEl,
      requestAnimationFrame: (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0),
      cancelAnimationFrame: (id: number) => clearTimeout(id),
    });
    miniDoc.defaultView = fakeWin;
    (globalThis as unknown as { document: unknown }).document = miniDoc;
    (globalThis as unknown as { window: unknown }).window = fakeWin;
    (globalThis as unknown as Record<string, unknown>).HTMLElement = MiniEl;
    (globalThis as unknown as Record<string, unknown>).Element = MiniEl;
    (globalThis as unknown as Record<string, unknown>).Node = MiniEl;
    globalThis.requestAnimationFrame = fakeWin.requestAnimationFrame;
    globalThis.cancelAnimationFrame = fakeWin.cancelAnimationFrame;
    host = miniDoc.createElement('div');
    miniDoc.body.appendChild(host);
  });

  afterEach(() => {
    if (root) {
      act(() => {
        root?.unmount();
      });
      root = null;
    }
    uiStoreActions.setCanvasTextureModalOpen(false);
    documentStoreActions.setCanvasTexture(null);
    (globalThis as unknown as { document: unknown }).document = prevDoc;
    (globalThis as unknown as { window: unknown }).window = prevWin;
    (globalThis as unknown as Record<string, unknown>).HTMLElement = prevHTMLEl;
    (globalThis as unknown as Record<string, unknown>).Element = prevEl;
    (globalThis as unknown as Record<string, unknown>).Node = prevNode;
    globalThis.requestAnimationFrame = prevRaf;
    globalThis.cancelAnimationFrame = prevCaf;
    (globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
      prevReactAct;
  });

  it('sanitizes canvas texture settings defensively', () => {
    expect(sanitizeCanvasTextureSettings(null)).toBeNull();
    expect(sanitizeCanvasTextureSettings({ textureId: 'invalid-tex' as never })).toBeNull();
    expect(
      sanitizeCanvasTextureSettings({
        textureId: 'linen-canvas',
        strength: 2.5,
        scale: 0.05,
      })
    ).toEqual({
      textureId: 'linen-canvas',
      strength: 1,
      scale: 0.25,
    });
    expect(
      sanitizeCanvasTextureSettings({
        textureId: 'cold-press-watercolor',
      })
    ).toEqual({
      textureId: 'cold-press-watercolor',
      strength: DEFAULT_CANVAS_TEXTURE_STRENGTH,
      scale: DEFAULT_CANVAS_TEXTURE_SCALE,
    });
  });

  it('allows selecting a real canvas/paper texture in NewCanvasModal and passes it on create', async () => {
    const onCreate = vi.fn<(opts: NewCanvasOptions) => void>();
    const onClose = vi.fn();

    await act(async () => {
      root = createRoot(host as unknown as Element);
      root.render(<NewCanvasModal isOpen onClose={onClose} onCreate={onCreate} />);
    });

    const linenBtn = host.getByTestId('canvas-texture-option-linen-canvas');
    expect(linenBtn).not.toBeNull();

    await act(async () => {
      linenBtn!.click();
    });

    const strengthDisplay = host.getByTestId('canvas-texture-strength-value');
    expect(strengthDisplay?.textContent).toBe('45%');

    const createBtn = host.findButtonByText('Create Canvas');
    expect(createBtn).not.toBeNull();
    await act(async () => {
      createBtn!.click();
    });

    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(onCreate.mock.calls[0][0].canvasTexture).toEqual({
      textureId: 'linen-canvas',
      strength: DEFAULT_CANVAS_TEXTURE_STRENGTH,
      scale: DEFAULT_CANVAS_TEXTURE_SCALE,
    });
    expect(onCreate.mock.calls[0][0].backgroundColor).toBe('#ffffff');
  });

  it('previews, reverts on cancel, and commits on apply in CanvasTextureModal', async () => {
    const initial: CanvasTextureSettings = {
      textureId: 'linen-canvas',
      strength: 0.45,
      scale: 1.0,
    };
    const onPreview = vi.fn();
    const onApply = vi.fn();
    const onClose = vi.fn();

    await act(async () => {
      root = createRoot(host as unknown as Element);
      root.render(
        <CanvasTextureModal
          isOpen
          currentTexture={initial}
          onPreview={onPreview}
          onApply={onApply}
          onClose={onClose}
        />
      );
    });

    // Switch to Cold-Press Paper -> triggers live preview
    const paperBtn = host.getByTestId('canvas-texture-option-cold-press-watercolor');
    expect(paperBtn).not.toBeNull();
    await act(async () => {
      paperBtn!.click();
    });
    expect(onPreview).toHaveBeenLastCalledWith({
      textureId: 'cold-press-watercolor',
      strength: 0.45,
      scale: 1.0,
    });

    // Clicking Cancel reverts to initial texture and does NOT call onApply
    const cancelBtn = host.getByTestId('canvas-texture-cancel');
    expect(cancelBtn).not.toBeNull();
    await act(async () => {
      cancelBtn!.click();
    });
    expect(onPreview).toHaveBeenLastCalledWith(initial);
    expect(onApply).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalledTimes(1);

    // Re-open, select Rough Pastel, and click Apply
    onPreview.mockClear();
    onApply.mockClear();
    onClose.mockClear();

    await act(async () => {
      root!.render(
        <CanvasTextureModal
          isOpen={false}
          currentTexture={initial}
          onPreview={onPreview}
          onApply={onApply}
          onClose={onClose}
        />
      );
    });
    await act(async () => {
      root!.render(
        <CanvasTextureModal
          isOpen
          currentTexture={initial}
          onPreview={onPreview}
          onApply={onApply}
          onClose={onClose}
        />
      );
    });

    const pastelBtn = host.getByTestId('canvas-texture-option-rough-pastel');
    await act(async () => {
      pastelBtn!.click();
    });
    const applyBtn = host.getByTestId('canvas-texture-apply');
    await act(async () => {
      applyBtn!.click();
    });

    expect(onApply).toHaveBeenCalledWith(
      { textureId: 'rough-pastel', strength: 0.45, scale: 1.0 },
      initial
    );
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('tracks canvasTexture at document level without adding a layer and registers modal state', () => {
    documentStoreActions.setDocuments([
      {
        id: 'doc-1',
        name: 'Untitled*',
        dimensions: { width: 1000, height: 1000, dpi: 300 },
        colorMode: 'color',
        layers: [
          {
            id: 'layer-1',
            name: 'Layer 1',
            type: 'raster',
            visible: true,
            opacity: 1,
            blendMode: 'normal',
            locked: false,
            parentId: null,
          },
          {
            id: 'layer-bg',
            name: 'Background',
            type: 'raster',
            visible: true,
            opacity: 1,
            blendMode: 'normal',
            locked: true,
            parentId: null,
          },
        ],
        activeLayerId: 'layer-1',
      },
    ]);
    documentStoreActions.setActiveDocumentId('doc-1');
    documentStoreActions.setCanvasTexture(
      { textureId: 'cold-press-watercolor', strength: 0.55, scale: 1.2 },
      'doc-1'
    );

    const state = useDocumentStore.getState();
    expect(state.canvasTexture).toEqual({
      textureId: 'cold-press-watercolor',
      strength: 0.55,
      scale: 1.2,
    });
    expect(state.documents[0].canvasTexture).toEqual(state.canvasTexture);
    // Texture is strictly invisible in layers
    expect(state.documents[0].layers).toHaveLength(2);

    uiStoreActions.setCanvasTextureModalOpen(true);
    expect(selectIsAnyModalOpen(useUiStore.getState())).toBe(true);
    uiStoreActions.setCanvasTextureModalOpen(false);
    expect(selectIsAnyModalOpen(useUiStore.getState())).toBe(false);
  });
});
