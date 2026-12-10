import { applySessionEarlier, applySessionPatch, SessionEarlier, SessionPatch, SessionSummary, SessionView } from './Wire';

// packages/ui/sessionViews.ts. Keep at least the engine's SENT_VIEWS_MAX so a switch back can start with a patch.
export const VIEW_CACHE_ENTRIES: number = 12;

export class SessionViews {
  private readonly views: Map<string, SessionView> = new Map<string, SessionView>();
  private current: SessionView | undefined = undefined;
  /** The cached preview remains in catch-up until the engine replies for this selection. */
  catchingUp: string | undefined = undefined;
  // The session whose in-flight patches are still valid for the cache after an optimistic switch away.
  private leaving: string | undefined = undefined;
  private resyncing: string | undefined = undefined;

  reset(active: SessionView | undefined): SessionView | undefined {
    this.views.clear();
    this.leave();
    return active === undefined ? undefined : this.whole(active);
  }

  /** No view on screen, but the engine still holds the patch bases for recent sessions. */
  leave(): void {
    this.current = undefined;
    this.catchingUp = undefined;
    this.leaving = undefined;
    this.resyncing = undefined;
  }

  select(id: string, summary?: SessionSummary): SessionView | undefined {
    if (id === this.leaving) this.leaving = undefined;
    if (id !== this.resyncing) this.resyncing = undefined;
    const kept: SessionView | undefined = this.views.get(id);
    // A partial reply is a patch base only. Don't lay out a stale tail and pin the reader to it before catch-up.
    const state: string | undefined = summary?.state;
    if (kept === undefined || kept.running || summary?.unread === true ||
      state === 'running' || state === 'working' || state === 'waiting' || state === 'unread') {
      this.leave();
      return undefined;
    }
    if (id !== this.current?.id) this.leaving = this.current?.id;
    this.current = kept;
    this.catchingUp = id;
    return kept;
  }

  /** A whole view wins even with a lower rev: a new session epoch can start at zero or at a mirror revision. */
  whole(next: SessionView, present: boolean = true): SessionView {
    if (this.resyncing === next.id) this.resyncing = undefined;
    if (present) {
      this.leaving = undefined;
      this.catchingUp = undefined;
    }
    return this.remember(next, present);
  }

  /** 'stale' leaves the screen alone; undefined means there is no usable patch base and the app must resync. */
  patch(p: SessionPatch, present: boolean = true): SessionView | string | undefined {
    const onScreen: SessionView | undefined = this.current?.id === p.id ? this.current : undefined;
    const base: SessionView | undefined = onScreen ?? this.views.get(p.id);
    const next: SessionView | undefined = applySessionPatch(base, p);
    if (!present || (p.id === this.leaving && onScreen === undefined)) {
      if (next !== undefined) {
        const updated: SessionView = newer(base, next);
        this.views.set(p.id, updated);
        if (onScreen !== undefined) this.current = updated;
      } else {
        this.views.delete(p.id);
        if (onScreen !== undefined) this.current = undefined;
      }
      return 'stale';
    }
    this.leaving = undefined;
    if (this.catchingUp === p.id) this.catchingUp = undefined;
    if (next !== undefined) return this.remember(newer(onScreen, next), true);
    const rev: number | undefined = onScreen?.rev;
    if (rev !== undefined && rev >= (p.view.rev ?? 0)) return 'stale';
    this.views.delete(p.id);
    return undefined;
  }

  /** An in-flight history chunk also grows an off-screen view, without changing its LRU position. */
  earlier(chunk: SessionEarlier): SessionView | undefined {
    const onScreen: boolean = this.current?.id === chunk.id;
    const next: SessionView | undefined = applySessionEarlier(onScreen ? this.current : this.views.get(chunk.id), chunk);
    if (next === undefined) return undefined;
    if (this.views.has(chunk.id)) this.views.set(chunk.id, next);
    if (!onScreen) return undefined;
    this.current = next;
    return next;
  }

  evict(ids: string[] | undefined): void {
    if (ids === undefined) return;
    for (const id of ids) {
      if (id === this.current?.id) continue;
      this.views.delete(id);
      if (id === this.leaving) this.leaving = undefined;
    }
  }

  requestResync(id: string): boolean {
    if (this.resyncing === id) return false;
    this.resyncing = id;
    return true;
  }

  private remember(view: SessionView, present: boolean): SessionView {
    this.views.delete(view.id);
    this.views.set(view.id, view);
    if (this.views.size > VIEW_CACHE_ENTRIES) {
      const oldest: string = this.views.keys().next().value;
      this.views.delete(oldest);
    }
    if (present || this.current?.id === view.id) this.current = view;
    return view;
  }
}

function newer(base: SessionView | undefined, next: SessionView): SessionView {
  return base !== undefined && base.rev !== undefined && next.rev !== undefined && next.rev <= base.rev ? base : next;
}

/** A chunk or a whole view settles the wait. If no reply arrives, the next gesture can retry after the timeout. */
@ObservedV2
export class EarlierRequests {
  @Trace private waiting: string[] = [];
  private readonly timers: Map<string, number> = new Map<string, number>();

  pending(id: string | undefined): boolean {
    return id !== undefined && this.waiting.includes(id);
  }

  ask(id: string): boolean {
    if (this.pending(id)) return false;
    this.waiting = this.waiting.concat(id);
    this.timers.set(id, setTimeout((): void => this.settle(id), 15000));
    return true;
  }

  settle(id: string): void {
    const timer: number | undefined = this.timers.get(id);
    if (timer === undefined) return;
    clearTimeout(timer);
    this.timers.delete(id);
    this.waiting = this.waiting.filter((held: string): boolean => held !== id);
  }

  clear(): void {
    for (const timer of this.timers.values()) clearTimeout(timer);
    this.timers.clear();
    this.waiting = [];
  }
}
