import { reuse } from '@acpira/shared/reuse';
import { applySessionPatch, hasTextDelta, type SessionPatch } from '@acpira/shared/sessionPatch';
import { applySessionEarlier, type SessionEarlier } from '@acpira/shared/sessionWindow';
import type { AgentTurn, SessionSummary, SessionView } from '@acpira/shared/transcript';

// An idle foreign standby reports ready because the engine can promote it on send. That is still a saved copy,
// not a transfer of control: present the same explicit takeover as its live feed, without altering the wire/patch base.
export function sessionAccess(view?: Pick<SessionView, 'status' | 'standbyCopy' | 'runDevice' | 'canTakeOver' | 'errorNote'>) {
  const status = view?.status ?? 'starting';
  const copyNote = view?.errorNote?.key === 'host.sessionCopy' && status === 'readonly';
  const runDevice = view?.runDevice ?? (view?.standbyCopy || copyNote
    ? { name: view?.errorNote?.params?.machine ?? '', state: 'snapshot' as const } : undefined);
  const idleCopy = status === 'ready' && view?.standbyCopy === true && view.runDevice?.state === 'snapshot';
  return { runDevice, status: idleCopy ? 'readonly' as const : status, canTakeOver: view?.canTakeOver ?? (idleCopy || undefined) };
}

// Sessions whose last view the page keeps after switching away. At least the host's SENT_VIEWS_MAX
// (rust/crates/acpira-shared/src/session_patch.rs): the host only patches against views it sent within its own bound, so
// every view it may patch against is still here. Fewer would cost a resync round trip and a whole view
export const VIEW_CACHE_ENTRIES = 12;

// A reply can have grown while the reader was away, even in a session left idle.
export function mayHaveGrown(kept: SessionView, summary?: SessionSummary): boolean {
  return kept.running || summary?.state === 'working' || summary?.state === 'waiting'
    || summary?.state === 'unread' || !!summary?.unread;
}

// What the page shows plus the last view of each recent session. Switching back to a kept session arrives as a patch
// against the kept view (only what changed since), not as the whole transcript again: over Remote-SSH a long session's
// view took seconds to cross, and every switch paid it.
// A whole view (init, `session`) is always taken: the host sends one only when the page holds nothing it can patch, in
// order, and already drops a view older than the one on screen within the same epoch (session_patch.rs `SentViews`). The
// page sees no epoch, so it must not compare revs across them: a session that moved to another engine is followed here
// with revs from -2^40, a reopened instance or a restarted engine counts from 0 again, and gating those on rev froze the
// page on its old copy while every later patch was dropped as stale
export class SessionViews {
  // Least recently shown first; the view on screen is in here too
  private views = new Map<string, SessionView>();
  // More than one switch can be in flight. Keep updating those bases without undoing the latest click.
  private leaving = new Set<string>();
  // Uncached picks superseded before their whole view landed; unlike `leaving`, ordinary streaming patches on the
  // current session must not clear these, or a late response for the abandoned pick would hijack the screen.
  private abandoned = new Set<string>();
  // The kept session put on screen by `select`, until the host's first reply for it lands. That reply carries what
  // happened while the reader was away, which the thread shows in place instead of playing it as live output
  catchingUp: string | undefined;
  current: SessionView | undefined;

  // `init`: the host starts its record of what the page holds over, so the page does too
  init(active: SessionView | undefined): SessionView | undefined {
    const cur = this.current;
    this.views.clear();
    this.deselect();
    return active ? this.show(adopt(cur, active)) : undefined;
  }

  deselect(): void {
    this.leaving.clear();
    this.abandoned.clear();
    this.catchingUp = undefined;
    this.current = undefined;
  }

  // Optimistically switch to a kept session on click so the UI updates at once without waiting on the IPC round trip;
  // the host's patch (or whole view) that follows updates it in place, keeping unchanged references.
  select(id: string): SessionView | undefined {
    this.abandoned.delete(id);
    if (this.current?.id === id) return this.current;
    // A rapid switch back can pick the session whose last in-flight patch we were ignoring. Its next patch is wanted.
    this.leaving.delete(id);
    const kept = this.views.get(id);
    if (!kept) return undefined;
    if (this.current) this.leaving.add(this.current.id);
    this.catchingUp = id;
    this.current = kept;
    return kept;
  }

  // A whole view, taken whatever its rev: the kept copy (on screen after an optimistic `select`, too) must not win on rev
  whole(next: SessionView): SessionView {
    if (this.current && this.abandoned.has(next.id)) {
      this.views.set(next.id, adopt(this.views.get(next.id), next));
      return this.current;
    }
    if (this.current && this.leaving.has(next.id)) {
      this.views.set(next.id, adopt(this.views.get(next.id), next));
      return this.current;
    }
    this.leaving.clear();
    this.catchingUp = undefined;
    return this.show(adopt(this.current, next));
  }

  // The view to show, 'stale' for a patch older than the view on screen, or undefined when the page does not hold the view
  // the patch was computed against (the caller asks for the whole view; the kept copy is dropped as unknown)
  patch(p: SessionPatch): SessionView | 'stale' | undefined {
    if (this.leaving.has(p.id) || this.abandoned.has(p.id)) {
      const base = this.views.get(p.id);
      const updated = applySessionPatch(base, p);
      if (updated && base) this.views.set(p.id, reusePatch(base, updated, p));
      else this.views.delete(p.id);
      return 'stale';
    }
    const cur = this.current;
    const onScreen = cur?.id === p.id;
    const next = applySessionPatch(onScreen ? cur : this.views.get(p.id), p);
    if (next) {
      this.leaving.clear();
      this.catchingUp = undefined;
      return this.show(onScreen ? reusePatch(cur, next, p) : next);
    }
    if (onScreen && cur.rev != null && cur.rev >= (p.view.rev ?? 0)) return 'stale';
    this.views.delete(p.id);
    return undefined;
  }

  // A refused pick has no confirming view. Restore the last accepted session, including any late patches.
  unavailable(id: string): SessionView | undefined {
    if (this.catchingUp !== id) return this.current;
    this.views.delete(id);
    const previous = [...this.leaving].at(-1);
    this.deselect();
    this.current = previous ? this.views.get(previous) : undefined;
    return this.current;
  }

  // Mark an abandoned in-flight selection so a late whole view caches silently without hijacking the screen,
  // even if ordinary streaming patches arrive on the current session in between.
  leave(id: string): void {
    if (id && id !== this.current?.id) this.abandoned.add(id);
  }

  // Drop an uncommitted preview pick when a newer click targets an uncached session: keep the abandoned pick in
  // `leaving` so its in-flight reply updates the cache silently without flashing on screen or clearing `pending`.
  abandon(shownId: string | undefined): void {
    if (!this.catchingUp) return;
    const abandoned = this.current?.id;
    if (abandoned && abandoned !== shownId) this.leaving.add(abandoned);
    this.catchingUp = undefined;
    if (shownId !== undefined) {
      this.leaving.delete(shownId);
      this.current = this.views.get(shownId);
    } else {
      this.current = undefined;
    }
  }

  // A chunk grows the held view in place, even if the reader switched away while it was in flight.
  // It changes neither the cache order nor the catch-up state. A chunk for a different window is dropped.
  earlier(chunk: SessionEarlier): SessionView | 'stale' {
    const onScreen = this.current?.id === chunk.id;
    const next = applySessionEarlier(onScreen ? this.current : this.views.get(chunk.id), chunk);
    if (!next) return 'stale';
    if (this.views.has(chunk.id)) this.views.set(chunk.id, next);
    if (!onScreen) return 'stale';
    this.current = next;
    return next;
  }

  // Drop cold views the host already evicted from SentViews so the page stops holding copies it can no longer patch.
  evict(ids: readonly string[] | undefined): void {
    if (!ids?.length) return;
    for (const id of ids) {
      if (id === this.current?.id) continue;
      this.views.delete(id);
      this.leaving.delete(id);
    }
  }

  // Ids kept, least recently shown first (tests)
  kept(): string[] {
    return [...this.views.keys()];
  }

  private show(view: SessionView): SessionView {
    this.views.delete(view.id);
    this.views.set(view.id, view);
    for (const id of this.views.keys()) {
      if (this.views.size <= VIEW_CACHE_ENTRIES) break;
      this.views.delete(id);
    }
    this.current = view;
    return view;
  }
}

// Replies carry a session id, not a request id. A chunk or a fresh view settles the wait; an engine that
// already considers the view whole may never reply. A timeout permits the next gesture to try again.
export class EarlierRequests {
  private pending = new Map<string, ReturnType<typeof setTimeout>>();

  constructor(private readonly send: (id: string) => void) {}

  ask(id: string): boolean {
    if (this.pending.has(id)) return false;
    this.pending.set(id, setTimeout(() => this.pending.delete(id), 15_000));
    this.send(id);
    return true;
  }

  settle(id: string) {
    clearTimeout(this.pending.get(id));
    this.pending.delete(id);
  }

  clear() {
    for (const timer of this.pending.values()) clearTimeout(timer);
    this.pending.clear();
  }
}

// The host's whole view in place of what the page holds: unchanged subtrees of the same session keep their references
// (memoized turns skip re-rendering), with no rev check (see the class comment)
export function adopt(current: SessionView | undefined, next: SessionView): SessionView {
  return current?.id === next.id ? reuse(current, next) : next;
}

// applySessionPatch already copied the kept prefixes by reference. Compare only the incoming tails and metadata.
export function reusePatch(base: SessionView, next: SessionView, patch: SessionPatch): SessionView {
  if (base.id !== next.id) return next;
  if (next.rev != null && base.rev != null && next.rev <= base.rev) return base;
  const turns = next.turns;
  const keep = turns.length - patch.turns.length;
  let same = base.turns.length === turns.length;
  for (let i = keep; i < turns.length; i++) {
    const previous = base.turns[i];
    const turn = turns[i]!;
    let kept = turn;
    if (i === keep && patch.keepBlocks !== undefined && previous?.role === 'agent' && turn.role === 'agent') {
      // A delta can change the last kept block even when its markdown did not grow.
      kept = reuseBlockTail(previous, turn, patch.keepBlocks - Number(hasTextDelta(patch)));
    } else if (previous !== undefined) {
      kept = reuse(previous, turn);
    }
    turns[i] = kept;
    if (kept !== previous) same = false;
  }
  next.turns = base.turns;
  const view = reuse(base, next);
  if (same) return view;
  if (view === base) return { ...view, turns };
  view.turns = turns;
  return view;
}

function reuseBlockTail(base: AgentTurn, next: AgentTurn, keep: number): AgentTurn {
  const blocks = next.blocks;
  let same = base.blocks.length === blocks.length;
  for (let i = keep; i < blocks.length; i++) {
    const previous = base.blocks[i];
    const kept = previous === undefined ? blocks[i]! : reuse(previous, blocks[i]!);
    blocks[i] = kept;
    if (kept !== previous) same = false;
  }
  next.blocks = base.blocks;
  const turn = reuse(base, next);
  if (same) return turn;
  if (turn === base) return { ...turn, blocks };
  turn.blocks = blocks;
  return turn;
}

// True only for an in-place text append on an already-running, already-non-empty tail text block with no block
// additions/removals, no turn header or metadata changes, and no top-level session field changes.
export function isPureTextStreamPatch(
  base: SessionView | undefined,
  next: SessionView,
  p: SessionPatch,
  committedId?: string,
  wasCatchingUp = false,
): boolean {
  if (wasCatchingUp || !base || base.id !== next.id || base.id !== p.id) return false;
  if (committedId !== undefined && committedId !== next.id) return false;
  if (base.rev !== p.base || !base.running || !next.running) return false;
  if (!p.textAppend || p.textStreaming !== undefined || p.textEndedAt !== undefined) return false;
  if (p.blocks?.length || p.turns.length !== 1) return false;
  const lastTurnIdx = base.turns.length - 1;
  if (lastTurnIdx < 0 || p.keep !== lastTurnIdx || next.turns.length !== base.turns.length) return false;
  const prevTurn = base.turns[lastTurnIdx];
  const nextTurn = next.turns[lastTurnIdx];
  if (prevTurn?.role !== 'agent' || nextTurn?.role !== 'agent') return false;
  // Require exact block count preservation so removing a trailing permission, question or tool block flushes immediately.
  if (p.keepBlocks !== prevTurn.blocks.length || p.keepBlocks < 1 || nextTurn.blocks.length !== prevTurn.blocks.length) return false;
  const prevBlock = prevTurn.blocks[p.keepBlocks - 1];
  const nextBlock = nextTurn.blocks[p.keepBlocks - 1];
  // First visible text into an empty or whitespace-only block commits immediately (Prose hides whitespace-only text).
  if (prevBlock?.type !== 'text' || nextBlock?.type !== 'text' || !/\S/.test(prevBlock.markdown)) return false;
  if (prevBlock.streaming !== nextBlock.streaming || prevBlock.endedAt !== nextBlock.endedAt || prevBlock.images !== nextBlock.images) return false;
  if (
    prevTurn.observation !== nextTurn.observation
    || prevTurn.usage !== nextTurn.usage
    || prevTurn.startedAt !== nextTurn.startedAt
    || prevTurn.respondedAt !== nextTurn.respondedAt
    || prevTurn.endedAt !== nextTurn.endedAt
    || prevTurn.idleMs !== nextTurn.idleMs
    || prevTurn.activity !== nextTurn.activity
    || prevTurn.stop !== nextTurn.stop
    || prevTurn.error !== nextTurn.error
    || prevTurn.command !== nextTurn.command
    || prevTurn.retry !== nextTurn.retry
    || prevTurn.pluginCards !== nextTurn.pluginCards
  ) return false;
  return base.remoteAuth === next.remoteAuth
    && base.agent === next.agent
    && base.accountId === next.accountId
    && base.title === next.title
    && base.cwd === next.cwd
    && base.status === next.status
    && base.error === next.error
    && base.errorNote === next.errorNote
    && base.canTakeOver === next.canTakeOver
    && base.authMethods === next.authMethods
    && base.earlier === next.earlier
    && base.controls === next.controls
    && base.modelShapes === next.modelShapes
    && base.sidekickShapes === next.sidekickShapes
    && base.modelMemory === next.modelMemory
    && base.usage === next.usage
    && base.commands === next.commands
    && base.queued === next.queued
    && base.canSteer === next.canSteer
    && base.canStopCommands === next.canStopCommands
    && base.goal === next.goal
    && base.goalActions === next.goalActions
    && base.subagents === next.subagents
    && base.forkedFrom === next.forkedFrom
    && base.pluginView === next.pluginView
    && base.standbyCopy === next.standbyCopy
    && base.runDevice === next.runDevice
    && base.createdAt === next.createdAt
    && base.updatedAt === next.updatedAt;
}
