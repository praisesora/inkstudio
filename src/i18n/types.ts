export type AppLanguage = 'auto' | 'en' | 'ja';

export type ResolvedLanguage = 'en' | 'ja';

export type TranslationParams = Record<string, string | number | boolean | null | undefined>;

export type TranslationDictionary = Record<string, string>;

export interface ImeKeyboardEventLike {
  isComposing?: boolean;
  keyCode?: number;
  key?: string;
  nativeEvent?: {
    isComposing?: boolean;
    keyCode?: number;
  };
}
