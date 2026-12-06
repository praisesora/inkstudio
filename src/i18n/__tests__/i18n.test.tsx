import { act } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  DEFAULT_APP_LANGUAGE,
  detectSystemLanguage,
  formatLocaleDate,
  formatRelativeTime,
  getLanguagePreference,
  getLocaleTag,
  getResolvedLanguage,
  isImeComposing,
  registerEsDictionary,
  registerJaDictionary,
  resolveLanguage,
  sanitizeAppLanguage,
  setLanguagePreference,
  t,
  tc,
  td,
} from '../index';
import { JA_DICTIONARY, JA_DICTIONARY_DOMAINS } from '../ja';
import { ES_DICTIONARY, ES_DICTIONARY_DOMAINS } from '../es';

registerJaDictionary(JA_DICTIONARY);
registerEsDictionary(ES_DICTIONARY);
import { DEFAULT_APP_SETTINGS, loadAppSettings, saveAppSettings } from '../../types/settings';
import { DEFAULT_APPEARANCE_CONFIG } from '../../types/appearance';
import { resolveAppearanceTokens } from '../../utils/themeEngine';
import { computeMangaTextLayout } from '../../utils/mangaTextEngine';
import { TEXT_FONT_PRESETS } from '../../utils/textSettings';
import { uiStoreActions } from '../../stores';
import { SettingsModal } from '../../components/SettingsModal';
import { WelcomeScreen } from '../../components/WelcomeScreen';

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
  lang = '';
  dataset: Record<string, string> = {};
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
    if (k === 'lang') this.lang = String(v);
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
    if (idx !== -1) this.childNodes.splice(idx, 1);
    child.parentNode = null;
    return child;
  }
  contains(node: unknown): boolean {
    if (node === this) return true;
    for (const c of this.childNodes) {
      if (c === node) return true;
      if (c instanceof MiniEl && c.contains(node)) return true;
    }
    return false;
  }
  findAll(predicate: (el: MiniEl) => boolean): MiniEl[] {
    const out: MiniEl[] = [];
    if (predicate(this)) out.push(this);
    for (const c of this.childNodes) {
      if (c instanceof MiniEl) out.push(...c.findAll(predicate));
    }
    return out;
  }
  getByTestId(id: string): MiniEl | null {
    return this.findAll((el) => el.getAttribute('data-testid') === id)[0] ?? null;
  }
  focus() {
    this.ownerDocument.activeElement = this;
  }
  blur() {
    if (this.ownerDocument.activeElement === this) this.ownerDocument.activeElement = null;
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
}

class MiniDoc extends EventTarget {
  nodeType = 9;
  documentElement: MiniEl;
  body: MiniEl;
  head: MiniEl;
  activeElement: MiniEl | null = null;
  defaultView: unknown;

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

describe('Native Japanese Language Support (i18n)', () => {
  const prevLang = getLanguagePreference();

  afterEach(() => {
    setLanguagePreference(prevLang);
  });

  describe('Language resolution, sanitization & persistence', () => {
    it('sanitizes language codes safely', () => {
      expect(sanitizeAppLanguage('auto')).toBe('auto');
      expect(sanitizeAppLanguage('en')).toBe('en');
      expect(sanitizeAppLanguage('ja')).toBe('ja');
      expect(sanitizeAppLanguage('ja-JP')).toBe('ja');
      expect(sanitizeAppLanguage('Japanese')).toBe('ja');
      expect(sanitizeAppLanguage('en-US')).toBe('en');
      expect(sanitizeAppLanguage('es')).toBe('es');
      expect(sanitizeAppLanguage('es-MX')).toBe('es');
      expect(sanitizeAppLanguage('Español')).toBe('es');
      expect(sanitizeAppLanguage('spanish')).toBe('es');
      expect(sanitizeAppLanguage('castellano')).toBe('es');
      expect(sanitizeAppLanguage('invalid')).toBe(DEFAULT_APP_LANGUAGE);
      expect(sanitizeAppLanguage(null)).toBe(DEFAULT_APP_LANGUAGE);
    });

    it('detects Japanese system locales when navigator languages start with ja', () => {
      expect(detectSystemLanguage(['ja-JP', 'en-US'])).toBe('ja');
      expect(detectSystemLanguage(['ja'])).toBe('ja');
      expect(detectSystemLanguage(['fr-FR', 'ja-JP'])).toBe('ja');
      expect(detectSystemLanguage(['en-US', 'ja-JP'])).toBe('en');
      expect(detectSystemLanguage(['de-DE'])).toBe('en');
      expect(resolveLanguage('ja', ['en-US'])).toBe('ja');
      expect(resolveLanguage('en', ['ja-JP'])).toBe('en');
      expect(resolveLanguage('auto', ['ja-JP'])).toBe('ja');
    });

    it('detects Spanish system locales when navigator languages start with es', () => {
      expect(detectSystemLanguage(['es-MX', 'en-US'])).toBe('es');
      expect(detectSystemLanguage(['es'])).toBe('es');
      expect(detectSystemLanguage(['fr-FR', 'es-ES'])).toBe('es');
      expect(detectSystemLanguage(['en-US', 'es-ES'])).toBe('en');
      expect(resolveLanguage('es', ['en-US'])).toBe('es');
      expect(resolveLanguage('auto', ['es-MX'])).toBe('es');
    });

    it('persists language preference cleanly in AppSettings', () => {
      const store = new Map<string, string>();
      const prevStorage = globalThis.localStorage;
      (globalThis as unknown as { localStorage: Storage }).localStorage = {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => {
          store.set(k, v);
        },
        removeItem: (k: string) => {
          store.delete(k);
        },
        clear: () => store.clear(),
        key: (i: number) => Array.from(store.keys())[i] ?? null,
        get length() {
          return store.size;
        },
      };
      try {
        saveAppSettings({ ...DEFAULT_APP_SETTINGS, language: 'ja' });
        const loaded = loadAppSettings();
        expect(loaded.language).toBe('ja');
      } finally {
        (globalThis as unknown as { localStorage: Storage }).localStorage = prevStorage;
      }
    });
  });

  describe('Dictionary integrity, native terminology & homonym disambiguation', () => {
    it('has zero cross-domain conflicting Japanese values across all domain files', () => {
      const seen = new Map<string, { domain: string; value: string }>();
      const conflicts: string[] = [];

      for (const [domain, dict] of Object.entries(JA_DICTIONARY_DOMAINS)) {
        for (const [key, value] of Object.entries(dict)) {
          expect(value.trim().length, `Empty JA value in ${domain} for "${key}"`).toBeGreaterThan(0);
          const prev = seen.get(key);
          if (prev && prev.value !== value) {
            conflicts.push(
              `"${key}": [${prev.domain}]="${prev.value}" vs [${domain}]="${value}"`
            );
          } else {
            seen.set(key, { domain, value });
          }
        }
      }

      expect(conflicts).toEqual([]);
      expect(Object.keys(JA_DICTIONARY).length).toBeGreaterThan(4000);
    });

    it('maintains 100% {placeholder} parity between English keys and Japanese translations', () => {
      const re = /\{([a-zA-Z0-9_]+)\}/g;
      const getVars = (s: string) =>
        Array.from(new Set(Array.from(s.matchAll(re), (m) => m[1]))).sort();

      const mismatches: string[] = [];
      for (const [key, value] of Object.entries(JA_DICTIONARY)) {
        const cleanKey = key.includes('::') ? key.split('::').slice(1).join('::') : key;
        const expected = getVars(cleanKey);
        const actual = getVars(value);
        if (expected.join(',') !== actual.join(',')) {
          mismatches.push(`"${key}" => "${value}" (expected [${expected}], got [${actual}])`);
        }
      }
      expect(mismatches).toEqual([]);
    });

    it('uses authentic CLIP STUDIO PAINT / Photoshop JP terminology and disambiguates homonyms', () => {
      setLanguagePreference('ja');
      expect(getResolvedLanguage()).toBe('ja');

      // Blend modes
      expect(tc('blendMode', 'Normal')).toBe('通常');
      expect(tc('blendMode', 'Multiply')).toBe('乗算');
      expect(tc('blendMode', 'Screen')).toBe('スクリーン');
      expect(tc('blendMode', 'Color Dodge')).toBe('覆い焼きカラー');
      expect(tc('blendMode', 'Hard Light')).toBe('ハードライト');

      // Homonym disambiguations
      expect(t('Feather')).toBe('ぼかし');
      expect(td('Feather', 'brushName')).toBe('羽根');
      expect(td('Chrome', 'gradientPreset')).toBe('クローム');
      expect(tc('appearanceTab', 'Chrome')).toBe('UIスタイル');
      expect(tc('bristleTip', 'Flat')).toBe('平筆');
      expect(tc('chromeStyle', 'Flat')).toBe('フラット');
      expect(tc('dpiPreset', 'Screen')).toBe('画面用');
      expect(tc('menu', 'Empty')).toBe('項目なし');
      expect(tc('fillOption', 'Empty')).toBe('塗りなし');
      expect(tc('window', 'Restore')).toBe('元に戻す（縮小）');
      expect(t('Restore')).toBe('復元');
      expect(tc('shortcut', 'Replace')).toBe('上書き');
      expect(t('Replace')).toBe('置き換え');
      expect(tc('subView', 'Reference')).toBe('資料');
      expect(t('Reference')).toBe('参照');
      expect(tc('expressionColor', 'Mono')).toBe('モノクロ');
      expect(t('Mono')).toBe('等幅');
      expect(tc('transformMode', 'Free')).toBe('自由変形');
      expect(tc('aspectRatio', 'Free')).toBe('フリー');
      expect(tc('subView', 'Full')).toBe('全体');
      expect(tc('timelapse', 'Full')).toBe('フル');
      expect(t('Full')).toBe('全画面');

      // Natural SOV interpolation
      expect(t('Imported brush "{name}"', { name: 'リアルGペン' })).toBe(
        'ブラシ「リアルGペン」を読み込みました'
      );

      // English parity
      setLanguagePreference('en');
      expect(t('Feather')).toBe('Feather');
      expect(td('Feather', 'brushName')).toBe('Feather');
      expect(t('Imported brush "{name}"', { name: 'Real G-Pen' })).toBe(
        'Imported brush "Real G-Pen"'
      );
    });
  });

  describe('Spanish (es) dictionary integrity', () => {
    it('keeps the exact same keys and placeholders as the Japanese baseline', () => {
      const re = /\{([a-zA-Z0-9_]+)\}/g;
      const getVars = (s: string) =>
        Array.from(new Set(Array.from(String(s).matchAll(re), (m) => m[1]))).sort();

      const mismatches: string[] = [];
      for (const [key, jaValue] of Object.entries(JA_DICTIONARY)) {
        const esValue = ES_DICTIONARY[key];
        expect(esValue, `Missing ES translation for "${key}"`).toBeDefined();
        expect(esValue.trim().length, `Empty ES value for "${key}"`).toBeGreaterThan(0);
        const cleanKey = key.includes('::') ? key.split('::').slice(1).join('::') : key;
        if (getVars(cleanKey).join(',') !== getVars(esValue).join(',')) {
          mismatches.push(`"${key}" => "${esValue}" (${getVars(jaValue).join(',')})`);
        }
      }
      expect(mismatches).toEqual([]);
      expect(Object.keys(ES_DICTIONARY).length).toBe(Object.keys(JA_DICTIONARY).length);
    });

    it('has zero cross-domain conflicting Spanish values', () => {
      const seen = new Map<string, { domain: string; value: string }>();
      const conflicts: string[] = [];
      for (const [domain, dict] of Object.entries(ES_DICTIONARY_DOMAINS)) {
        for (const [key, value] of Object.entries(dict)) {
          expect(value.trim().length, `Empty ES value in ${domain} for "${key}"`).toBeGreaterThan(0);
          const prev = seen.get(key);
          if (prev && prev.value !== value) {
            conflicts.push(
              `"${key}": [${prev.domain}]="${prev.value}" vs [${domain}]="${value}"`
            );
          } else {
            seen.set(key, { domain, value });
          }
        }
      }
      expect(conflicts).toEqual([]);
    });

    it('translates core drawing terminology into Spanish', () => {
      setLanguagePreference('es');
      expect(getResolvedLanguage()).toBe('es');
      expect(getLocaleTag()).toBe('es-ES');

      expect(t('Cancel')).toBe('Cancelar');
      expect(t('Save')).toBe('Guardar');
      expect(tc('blendMode', 'Multiply')).toBe('Multiplicar');
      expect(tc('blendMode', 'Normal')).toBe('Normal');

      setLanguagePreference('en');
      expect(t('Cancel', undefined, 'en')).toBe('Cancel');
      expect(tc('blendMode', 'Multiply', undefined, 'en')).toBe('Multiply');
    });
  });

  describe('Locale formatting, Japanese typography, vertical lettering & IME safety', () => {
    it('formats relative times and dates in Japanese and English', () => {
      const now = Date.now();
      expect(formatRelativeTime(now - 5_000, 'ja')).toBe('たった今');
      expect(formatRelativeTime(now - 5 * 60_000, 'ja')).toBe('5分前');
      expect(formatRelativeTime(now - 2 * 3_600_000, 'ja')).toBe('2時間前');
      expect(formatRelativeTime(now - 25 * 3_600_000, 'ja')).toBe('昨日');
      expect(formatRelativeTime(now - 5_000, 'en')).toBe('Just now');
      expect(formatLocaleDate('2026-04-01T00:00:00Z', { year: 'numeric', month: 'numeric', day: 'numeric' }, 'ja')).toMatch(/2026/);
    });

    it('includes native Japanese Gothic fallbacks in all Appearance font profiles', () => {
      for (const fontProfile of ['system', 'humanist', 'technical'] as const) {
        const resolved = resolveAppearanceTokens({
          ...DEFAULT_APPEARANCE_CONFIG,
          fontProfile,
        });
        expect(resolved.tokens['--ui-font-sans']).toContain('Yu Gothic');
        expect(resolved.tokens['--ui-font-sans']).toContain('Hiragino');
        expect(resolved.tokens['--ui-font-sans']).toContain('Noto Sans JP');
      }
    });

    it('rotates Japanese prolonged sound mark (ー) & wave dash (〜) and shifts small kana in vertical-rl manga text', () => {
      const layout = computeMangaTextLayout('ドーン〜ちょっと', {
        fontSize: 24,
        fontFamily: 'sans-serif',
        writingMode: 'vertical-rl',
      });
      const choonpu = layout.glyphs.find((g) => g.char === 'ー');
      const wave = layout.glyphs.find((g) => g.char === '〜');
      const regular = layout.glyphs.find((g) => g.char === 'ド');
      const smallTsu = layout.glyphs.find((g) => g.char === 'っ');

      expect(choonpu?.rotateDeg).toBe(90);
      expect(wave?.rotateDeg).toBe(90);
      expect(regular?.rotateDeg).toBe(0);
      expect(smallTsu).toBeDefined();
      expect(smallTsu!.x).toBeGreaterThan(regular!.x);
    });

    it('includes curated Japanese Gothic, Mincho, and Manga presets in TEXT_FONT_PRESETS', () => {
      const labels = TEXT_FONT_PRESETS.map((p) => p.label);
      expect(labels.some((l) => l.includes('游ゴシック'))).toBe(true);
      expect(labels.some((l) => l.includes('游明朝'))).toBe(true);
    });

    it('accurately detects active IME composition events', () => {
      expect(isImeComposing({ isComposing: true, key: 'Enter' })).toBe(true);
      expect(isImeComposing({ keyCode: 229, key: 'Enter' })).toBe(true);
      expect(isImeComposing({ key: 'Process' })).toBe(true);
      expect(isImeComposing({ nativeEvent: { isComposing: true } })).toBe(true);
      expect(isImeComposing({ isComposing: false, keyCode: 13, key: 'Enter' })).toBe(false);
    });
  });

  describe('Live React component switching (SettingsModal & WelcomeScreen)', () => {
    let miniDoc: MiniDoc;
    let host: MiniEl;
    let root: Root | null = null;
    const prevDoc = globalThis.document;
    const prevWin = globalThis.window;
    const prevHTMLEl = (globalThis as unknown as Record<string, unknown>).HTMLElement;
    const prevEl = (globalThis as unknown as Record<string, unknown>).Element;
    const prevNode = (globalThis as unknown as Record<string, unknown>).Node;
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
        Element: MiniEl,
        Node: MiniEl,
        localStorage: {
          getItem: () => null,
          setItem: () => {},
          removeItem: () => {},
        },
        navigator: { userAgent: 'Mozilla/5.0', platform: 'Win32', language: 'en-US' },
        matchMedia: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
        requestAnimationFrame: (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0),
        cancelAnimationFrame: (id: number) => clearTimeout(id),
      });
      miniDoc.defaultView = fakeWin;
      (globalThis as unknown as { document: unknown }).document = miniDoc;
      (globalThis as unknown as { window: unknown }).window = fakeWin;
      (globalThis as unknown as Record<string, unknown>).HTMLElement = MiniEl;
      (globalThis as unknown as Record<string, unknown>).Element = MiniEl;
      (globalThis as unknown as Record<string, unknown>).Node = MiniEl;
      host = miniDoc.createElement('div');
      miniDoc.body.appendChild(host);
      setLanguagePreference('en');
    });

    afterEach(() => {
      if (root) {
        act(() => {
          root?.unmount();
        });
        root = null;
      }
      setLanguagePreference('en');
      (globalThis as unknown as { document: unknown }).document = prevDoc;
      (globalThis as unknown as { window: unknown }).window = prevWin;
      (globalThis as unknown as Record<string, unknown>).HTMLElement = prevHTMLEl;
      (globalThis as unknown as Record<string, unknown>).Element = prevEl;
      (globalThis as unknown as Record<string, unknown>).Node = prevNode;
      (globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
        prevReactAct;
    });

    it('switches SettingsModal and WelcomeScreen live between English and Japanese', async () => {
      const onUpdateSettings = vi.fn((next) => {
        uiStoreActions.updateAppSettings(next);
      });
      const onShowToast = vi.fn();

      await act(async () => {
        root = createRoot(host as unknown as Element);
        root.render(
          <SettingsModal
            isOpen
            onClose={() => {}}
            settings={{ ...DEFAULT_APP_SETTINGS, language: 'en' }}
            onUpdateSettings={onUpdateSettings}
            onShowToast={onShowToast}
          />
        );
        await Promise.resolve();
      });

      expect(host.textContent).toContain('Preferences');
      expect(host.textContent).toContain('Language / 言語');
      expect(miniDoc.documentElement.lang).toBe('en');

      const jaBtn = host.getByTestId('settings-lang-ja');
      expect(jaBtn).not.toBeNull();

      await act(async () => {
        jaBtn!.click();
        await Promise.resolve();
      });

      expect(getResolvedLanguage()).toBe('ja');
      expect(miniDoc.documentElement.lang).toBe('ja');
      expect(host.textContent).toContain('環境設定');
      expect(host.textContent).toContain('言語 (Language');
      expect(host.textContent).toContain('ブラシ・筆圧');
      expect(host.textContent).toContain('ショートカット');
      expect(host.textContent).toContain('修飾キー');
      expect(onShowToast).toHaveBeenCalledWith('表示言語を日本語に変更しました');

      // Render WelcomeScreen in Japanese and toggle back to English
      await act(async () => {
        root!.render(
          <WelcomeScreen
            userName="Sora"
            onNewDocument={() => {}}
            onOpenFile={() => {}}
            showToast={onShowToast}
          />
        );
        await new Promise((r) => setTimeout(r, 0));
      });

      expect(host.textContent).toContain('新規キャンバス');
      expect(host.textContent).toContain('ファイルを開く');

      const toggleBtn = host.getByTestId('welcome-language-toggle');
      expect(toggleBtn).not.toBeNull();
      expect(toggleBtn!.textContent).toContain('EN');

      await act(async () => {
        toggleBtn!.click();
        await Promise.resolve();
      });

      expect(getResolvedLanguage()).toBe('en');
      expect(miniDoc.documentElement.lang).toBe('en');
      expect(host.textContent).toContain('New Canvas');
      expect(host.textContent).toContain('Open File');

      // Spanish: cycle the welcome toggle once more (English -> Spanish)
      await act(async () => {
        host.getByTestId('welcome-language-toggle')!.click();
        await Promise.resolve();
      });

      expect(getResolvedLanguage()).toBe('es');
      expect(miniDoc.documentElement.lang).toBe('es');
      expect(host.textContent).toContain('Nuevo lienzo');
      expect(host.textContent).toContain('Abrir archivo');
      expect(onShowToast).toHaveBeenCalledWith('Idioma cambiado a Español');
    });
  });
});
