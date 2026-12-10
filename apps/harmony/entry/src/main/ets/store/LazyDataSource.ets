// Lightweight IDataSource backing LazyForEach in SessionList and ChatPage so long session lists and transcripts
// virtualize items instead of building all ListItems up front.

const CHANGE_LIMIT: number = 8;

// A key reappearing at another position in the changed range is a shuffle, not a row replacement.
function movedKeys(prev: string[], next: string[], first: number, oldEnd: number, newEnd: number, changed: number[]): boolean {
  if (changed.length === 0) return false;
  const replaced: Set<string> = new Set<string>();
  for (const i of changed) replaced.add(prev[i]);
  for (let i: number = Math.max(first, newEnd); i < oldEnd; i++) replaced.add(prev[i]);
  for (const i of changed) {
    if (replaced.has(next[i])) return true;
  }
  for (let i: number = Math.max(first, oldEnd); i < newEnd; i++) {
    if (replaced.has(next[i])) return true;
  }
  return false;
}

export class LazyDataSource<T> implements IDataSource {
  private items: T[] = [];
  private keys: string[] = [];
  private listeners: DataChangeListener[] = [];

  totalCount(): number {
    return this.items.length;
  }

  getData(index: number): T {
    return this.items[index];
  }

  all(): T[] {
    return this.items;
  }

  keyAt(index: number): string {
    return index >= 0 && index < this.keys.length ? this.keys[index] : '';
  }

  /** Keys encode the row content. A new array with identical keys needs no notification. */
  replace(next: T[], keyOf: (item: T) => string): void {
    const prevKeys: string[] = this.keys;
    const nextKeys: string[] = new Array<string>(next.length);
    const common: number = Math.min(prevKeys.length, next.length);
    let first: number = common;
    for (let i: number = 0; i < next.length; i++) {
      const key: string = keyOf(next[i]);
      nextKeys[i] = key;
      if (first === common && i < common && prevKeys[i] !== key) first = i;
    }
    this.items = next;
    this.keys = nextKeys;
    if (this.listeners.length === 0 || (first === common && prevKeys.length === nextKeys.length)) return;

    // Keep the suffix too: loading earlier inserts rows before it (often after a fixed spinner row).
    let oldEnd: number = prevKeys.length;
    let newEnd: number = nextKeys.length;
    while (oldEnd > first && newEnd > first && prevKeys[oldEnd - 1] === nextKeys[newEnd - 1]) {
      oldEnd--;
      newEnd--;
    }
    const overlapEnd: number = Math.min(oldEnd, newEnd);
    const changed: number[] = [];
    for (let i: number = first; i < overlapEnd; i++) {
      if (prevKeys[i] !== nextKeys[i]) changed.push(i);
      if (changed.length > CHANGE_LIMIT) break;
    }
    const shuffled: boolean = changed.length > CHANGE_LIMIT || movedKeys(prevKeys, nextKeys, first, oldEnd, newEnd, changed);
    for (const listener of this.listeners) {
      if (shuffled) {
        listener.onDataReloaded();
      } else {
        for (const i of changed) listener.onDataChange(i);
        // ArkUI shifts held indices at and after each insertion, and after each deletion. Insert at the new
        // positions in ascending order (also for a prepend), delete at the old positions in descending order.
        for (let i: number = oldEnd; i < newEnd; i++) listener.onDataAdd(i);
        for (let i: number = oldEnd - 1; i >= newEnd; i--) listener.onDataDelete(i);
      }
    }
  }

  registerDataChangeListener(listener: DataChangeListener): void {
    if (!this.listeners.includes(listener)) {
      this.listeners.push(listener);
    }
  }

  unregisterDataChangeListener(listener: DataChangeListener): void {
    const at = this.listeners.indexOf(listener);
    if (at >= 0) {
      this.listeners.splice(at, 1);
    }
  }
}
