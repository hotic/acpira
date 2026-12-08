// Lightweight IDataSource backing LazyForEach in SessionList and ChatPage so long session lists and transcripts
// virtualize items instead of building all ListItems up front.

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

  /** Replaces the backing array and notifies LazyForEach only when keys actually changed */
  replace(next: T[], keyOf: (item: T) => string): void {
    const nextKeys: string[] = new Array<string>(next.length);
    let same = next.length === this.items.length;
    for (let i = 0; i < next.length; i++) {
      const k = keyOf(next[i]);
      nextKeys[i] = k;
      if (same && this.keys[i] !== k) {
        same = false;
      }
    }
    this.items = next;
    this.keys = nextKeys;
    if (same) {
      return;
    }
    for (const listener of this.listeners) {
      listener.onDataReloaded();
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
