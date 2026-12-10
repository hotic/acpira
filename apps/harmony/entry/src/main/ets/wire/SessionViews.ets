import {
  applySessionEarlier, applySessionPatch, SessionEarlier, SessionPatch, SessionSummary, sessionUpdateId, SessionView,
  validSessionEarlier, validSessionPatch
} from './Wire';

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
  leave(keepResync: boolean = false): void {
    this.current = undefined;
    this.catchingUp = undefined;
    this.leaving = undefined;
    if (!keepResync) this.resyncing = undefined;
  }

  select(id: string, summary?: SessionSummary): SessionView | undefined {
    if (id === this.leaving) this.leaving = undefined;
    if (id !== this.resyncing) this.resyncing = undefined;
    const kept: SessionView | undefined = this.views.get(id);
    // A partial reply is a patch base only. Don't lay out a stale tail and pin the reader to it before catch-up.
    const state: string | undefined = summary?.state;
    if (kept === undefined || kept.running || summary?.unread === true ||
      state === 'running' || state === 'working' || state === 'waiting' || state === 'unread') {
      this.leave(true);
      return undefined;
    }
    if (id !== this.current?.id) this.leaving = this.current?.id;
    this.current = kept;
    this.catchingUp = id;
    return kept;
  }

  /** A whole view wins even with a lower rev: a new session epoch can start at zero or at a mirror revision. */
  whole(next: SessionView, present: boolean = true): SessionView {
    if (present || this.resyncing === next.id) this.resyncing = undefined;
    if (present) {
      this.leaving = undefined;
      this.catchingUp = undefined;
    }
    return this.remember(next, present);
  }

  /** 'stale' leaves the screen alone; undefined asks for a full snapshot of the selected session. */
  patch(p: SessionPatch, present: boolean = true): SessionView | string | undefined {
    const id: string | undefined = sessionUpdateId(p);
    if (id === undefined) return this.invalidate(id, present);
    const onScreen: SessionView | undefined = this.current?.id === id ? this.current : undefined;
    const base: SessionView | undefined = onScreen ?? this.views.get(id);
    const next: SessionView | undefined = applySessionPatch(base, p);
    if (!present || (id === this.leaving && onScreen === undefined)) {
      if (next === undefined) return this.invalidate(id, false);
      const updated: SessionView = newer(base, next);
      this.views.set(id, updated);
      if (onScreen !== undefined) this.current = updated;
      return 'stale';
    }
    this.leaving = undefined;
    if (next !== undefined) {
      if (this.catchingUp === id) this.catchingUp = undefined;
      return this.remember(newer(onScreen, next), true);
    }
    const rev: number | undefined = onScreen?.rev;
    if (validSessionPatch(p) && rev !== undefined && rev >= (p.view.rev ?? 0)) return 'stale';
    return this.invalidate(id, true);
  }

  /** A valid chunk for a different window is stale; malformed data invalidates the patch base. */
  earlier(chunk: SessionEarlier, present: boolean = true): SessionView | string | undefined {
    const id: string | undefined = sessionUpdateId(chunk);
    if (id === undefined) return this.invalidate(id, present);
    const onScreen: boolean = this.current?.id === id;
    const next: SessionView | undefined = applySessionEarlier(onScreen ? this.current : this.views.get(id), chunk);
    if (next === undefined) return validSessionEarlier(chunk) ? 'stale' : this.invalidate(id, present);
    if (this.views.has(id)) this.views.set(id, next);
    if (onScreen) this.current = next;
    return present && onScreen ? next : 'stale';
  }

  invalidate(id: string | undefined, present: boolean): string | undefined {
    if (id !== undefined) {
      this.views.delete(id);
      if (!present && this.current?.id === id) this.current = undefined;
    }
    return present ? undefined : 'stale';
  }

  evict(ids: string[] | undefined): void {
    if (ids === undefined || !Array.isArray(ids)) return;
    for (const id of ids) {
      if (typeof id !== 'string' || id === this.current?.id) continue;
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
