import { createContext, createElement, useCallback, useContext, useSyncExternalStore, type ReactNode } from 'react';

// Lets the turn drive the folds of its process items (open while live, closed once done, a manual toggle wins)
// without owning each row's state. The owner writes the whole map during its render, before the rows below it
// render, and notifies after commit, so a memoized row whose block did not change still hears about its own fold
// and nothing else re-renders: a context value would re-render every row of the live turn on each stream chunk.
// Rows outside a provider, or items the owner leaves out, keep their own local state.
export interface AutoFold {
  open: boolean;
  onToggle: (open: boolean) => void;
}

export class AutoFoldStore {
  private folds = new Map<string, boolean>();
  private dirty = new Set<string>();
  private listeners = new Map<string, Set<() => void>>();
  constructor(public toggle: (id: string, open: boolean) => void) {}
  write(next: Map<string, boolean>) {
    for (const id of this.listeners.keys()) {
      if (this.folds.get(id) !== next.get(id)) this.dirty.add(id);
    }
    this.folds = next;
  }
  // A reader's choice only overrides this row. It doesn't change any other row's automatic dwell.
  set(id: string, open: boolean) {
    if (this.folds.get(id) === open) return;
    this.folds.set(id, open);
    this.emit(id);
  }
  private emit(id: string) {
    this.listeners.get(id)?.forEach(listener => listener());
  }
  notify() {
    for (const id of this.dirty) this.emit(id);
    this.dirty.clear();
  }
  get = (id: string | undefined) => (id === undefined ? undefined : this.folds.get(id));
  subscribe(id: string, listener: () => void) {
    let group = this.listeners.get(id);
    if (!group) this.listeners.set(id, group = new Set());
    group.add(listener);
    return () => {
      group.delete(listener);
      if (!group.size) this.listeners.delete(id);
    };
  }
}

export const AutoFoldContext = createContext<AutoFoldStore | undefined>(undefined);
// The process item a row belongs to; nested rows of a group keep their own state
const ItemContext = createContext<string | undefined>(undefined);

export function AutoFoldItem({ id, children }: { id: string; children: ReactNode }) {
  return createElement(ItemContext.Provider, { value: id }, children);
}

const idle = () => {};

export function useAutoFold(): AutoFold | undefined {
  const store = useContext(AutoFoldContext);
  const id = useContext(ItemContext);
  const subscribe = useCallback((listener: () => void) =>
    store && id !== undefined ? store.subscribe(id, listener) : idle, [store, id]);
  const open = useSyncExternalStore(subscribe, () => store?.get(id));
  if (!store || id === undefined || open === undefined) return;
  return { open, onToggle: next => store.toggle(id, next) };
}
