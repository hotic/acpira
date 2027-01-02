import type { SessionSummary } from '@acpira/shared/transcript';

// Only the requesting page hides a row early. Keep the host list intact: patches refer to it,
// and a refusal must reveal its latest summary rather than a copy from before the click.
export class SessionDeletes {
  private waits = new Map<string, { id: string; finish: (undo: boolean, deleted: boolean) => void }>();
  private hidden = new Set<string>();
  private rows: SessionSummary[] = [];

  constructor(private show: (rows: SessionSummary[]) => void, private send: (id: string, requestId: string) => void) {}

  private publish() {
    this.show(this.hidden.size ? this.rows.filter(s => !this.hidden.has(s.id)) : this.rows);
  }

  list(rows: SessionSummary[]) {
    this.rows = rows;
    // A receipt can beat its list push. Release a committed id only once the host drops it, so an undo can re-add it.
    if (this.hidden.size) {
      const pending = new Set(Array.from(this.waits.values(), w => w.id));
      for (const id of this.hidden) if (!pending.has(id) && !rows.some(s => s.id === id)) this.hidden.delete(id);
    }
    this.publish();
  }

  remove = (id: string, done?: (deleted: boolean) => void): Promise<boolean> => {
    if (this.hidden.has(id)) return Promise.resolve(false);
    const requestId = crypto.randomUUID();
    return new Promise(resolve => {
      this.waits.set(requestId, { id, finish: (undo, deleted) => { done?.(deleted); resolve(undo); } });
      this.hidden.add(id);
      this.publish();
      this.send(id, requestId);
    });
  };

  settle(requestId: string, undo: boolean, deleted: boolean) {
    const wait = this.waits.get(requestId);
    if (!wait) return;
    this.waits.delete(requestId);
    if (!deleted || !this.rows.some(s => s.id === wait.id)) this.hidden.delete(wait.id);
    if (!deleted) this.publish();
    wait.finish(deleted && undo, deleted);
  }

  // Undo can overtake the list without the row. Let the next host list show the restored id even if that gap is coalesced.
  restoring(id: string) {
    this.hidden.delete(id);
  }

  // A fresh init owns a new list. Old requests can no longer prove a deletion or offer undo.
  reset() {
    for (const wait of this.waits.values()) wait.finish(false, false);
    this.waits.clear();
    this.hidden.clear();
  }
}
