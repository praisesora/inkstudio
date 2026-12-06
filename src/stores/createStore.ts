import { useRef, useSyncExternalStore } from 'react';

export type StoreListener = () => void;
export type StateUpdater<T> = Partial<T> | ((prev: T) => Partial<T>);
export type EqualityFn<U> = (a: U, b: U) => boolean;

export interface StoreApi<T> {
  getState: () => T;
  setState: (partial: StateUpdater<T>) => void;
  subscribe: (listener: StoreListener) => () => void;
  reset: () => void;
}

export interface UseBoundStore<T> extends StoreApi<T> {
  (): T;
  <U>(selector: (state: T) => U, equalityFn?: EqualityFn<U>): U;
}

export function shallowEqual<T>(a: T, b: T): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== 'object' || a === null || typeof b !== 'object' || b === null) {
    return false;
  }
  const keysA = Object.keys(a as Record<string, unknown>);
  const keysB = Object.keys(b as Record<string, unknown>);
  if (keysA.length !== keysB.length) return false;
  for (let i = 0; i < keysA.length; i++) {
    const key = keysA[i];
    if (
      !Object.prototype.hasOwnProperty.call(b, key) ||
      !Object.is((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key])
    ) {
      return false;
    }
  }
  return true;
}

export function createStore<T extends object>(initializer: () => T): UseBoundStore<T> {
  let state: T = initializer();
  const listeners = new Set<StoreListener>();

  const getState = (): T => state;

  const setState = (partial: StateUpdater<T>): void => {
    const patch = typeof partial === 'function' ? partial(state) : partial;
    if (!patch || Object.is(patch, state)) return;

    let changed = false;
    for (const key in patch) {
      if (
        Object.prototype.hasOwnProperty.call(patch, key) &&
        !Object.is(state[key as keyof T], patch[key as keyof T])
      ) {
        changed = true;
        break;
      }
    }
    if (!changed) return;

    state = { ...state, ...patch };
    listeners.forEach((listener) => listener());
  };

  const subscribe = (listener: StoreListener): (() => void) => {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  };

  const reset = (): void => {
    state = initializer();
    listeners.forEach((listener) => listener());
  };

  function useStore(): T;
  function useStore<U>(selector: (state: T) => U, equalityFn?: EqualityFn<U>): U;
  function useStore<U>(
    selector?: (state: T) => U,
    equalityFn: EqualityFn<U> = Object.is
  ): T | U {
    const selectorRef = useRef(selector);
    selectorRef.current = selector;

    const equalityRef = useRef(equalityFn);
    equalityRef.current = equalityFn;

    const snapshotRef = useRef<{
      hasValue: boolean;
      lastState: T | undefined;
      lastSelector: ((state: T) => U) | undefined;
      value: T | U;
    }>({
      hasValue: false,
      lastState: undefined,
      lastSelector: undefined,
      value: undefined as unknown as T,
    });

    const getSnapshotRef = useRef<(() => T | U) | null>(null);
    if (!getSnapshotRef.current) {
      getSnapshotRef.current = (): T | U => {
        const currentState = getState();
        const sel = selectorRef.current;
        const snap = snapshotRef.current;
        if (snap.hasValue && Object.is(currentState, snap.lastState) && Object.is(sel, snap.lastSelector)) {
          return snap.value;
        }
        const next = sel ? sel(currentState) : currentState;
        if (snap.hasValue) {
          const prev = snap.value;
          if (sel ? equalityRef.current(prev as U, next as U) : Object.is(prev, next)) {
            snap.lastState = currentState;
            snap.lastSelector = sel;
            return prev;
          }
        }
        snap.hasValue = true;
        snap.lastState = currentState;
        snap.lastSelector = sel;
        snap.value = next;
        return next;
      };
    }

    return useSyncExternalStore(subscribe, getSnapshotRef.current, getSnapshotRef.current);
  }

  return Object.assign(useStore, {
    getState,
    setState,
    subscribe,
    reset,
  });
}
