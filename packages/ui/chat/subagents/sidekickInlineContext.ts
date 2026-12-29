import { createContext } from 'react';
import { replyBytes } from '../../context/api';
import { reuse } from '@acpira/shared/reuse';
import { applySubagentPatch, type SubagentPatch } from '@acpira/shared/sessionPatch';
import type { FullDiffSource, Turn } from '@acpira/shared/transcript';

export interface ChildTranscript {
  rev: number;
  running: boolean;
  pendingBlobs?: boolean;
  turns: Turn[];
  catchingUp?: boolean;
  bytes?: number;
}

export type NodeTranscripts = Record<string, ChildTranscript>;
const INACTIVE_NODE_BYTES = 8 * 1024 * 1024;

// Only closing a node prices its transcript. Streaming pinned nodes never walks history for cache accounting,
// and eviction never drops a node that still has active subscribers.
export function parkTranscript(
  current: NodeTranscripts,
  key: string,
  isActive: (id: string) => boolean = () => false,
): NodeTranscripts {
  const closed = current[key];
  if (!closed) return current;
  const bytes = closed.bytes ?? 128 + 2 * key.length + replyBytes(closed.turns);
  const next = { ...current };
  delete next[key];
  if (bytes > INACTIVE_NODE_BYTES) return next;
  // Keys include the parent and a colon, so object insertion order is the order of last use.
  // Settled historical snapshots are immutable and do not need to re-enter catch-up on reopen.
  next[key] = { ...closed, bytes, ...(closed.running ? { catchingUp: true } : {}) };
  let total = 0;
  for (const [id, node] of Object.entries(next)) {
    if (!isActive(id)) total += node.bytes ?? 0;
  }
  for (const id of Object.keys(next)) {
    if (total <= INACTIVE_NODE_BYTES) break;
    if (isActive(id)) continue;
    total -= next[id]!.bytes ?? 0;
    delete next[id];
  }
  return next;
}

// Bounds concurrent one-shot snapshot fetches for settled historical rounds so opening many
// past sidekick relays cannot saturate or evict live observer slots on the engine.
export class SnapshotFetchQueue {
  private inflight = new Map<string, { sessionId: string; subagentId: string }>();
  private waiting = new Map<string, ReturnType<typeof setTimeout>>();
  private queued = new Map<string, { sessionId: string; subagentId: string }>();
  private readonly maxInflight: number;
  private readonly onStart: (sessionId: string, subagentId: string) => void;
  private readonly onStop: (sessionId: string, subagentId: string) => void;

  constructor(
    maxInflight: number,
    onStart: (sessionId: string, subagentId: string) => void,
    onStop: (sessionId: string, subagentId: string) => void,
  ) {
    this.maxInflight = Math.max(1, maxInflight);
    this.onStart = onStart;
    this.onStop = onStop;
  }

  isInflight(key: string): boolean {
    return this.inflight.has(key);
  }

  request(sessionId: string, subagentId: string): void {
    const key = `${sessionId}:${subagentId}`;
    if (this.inflight.has(key) || this.queued.has(key)) return;
    this.queued.set(key, { sessionId, subagentId });
    this.drain();
  }

  // File uploads can trail the final text by minutes. Release a fetch slot but keep a bounded
  // observation for late media. A permanently missing file can be retried on the next open.
  waitForBlobs(key: string): void {
    if (!this.inflight.has(key) || this.waiting.has(key)) return;
    this.waiting.set(key, setTimeout(() => this.complete(key), 210_000));
    this.drain();
  }

  complete(key: string): void {
    const entry = this.inflight.get(key);
    if (!entry) return;
    this.inflight.delete(key);
    clearTimeout(this.waiting.get(key));
    this.waiting.delete(key);
    this.onStop(entry.sessionId, entry.subagentId);
    this.drain();
  }

  cancel(key: string): void {
    if (this.queued.delete(key)) return;
    this.complete(key);
  }

  // Promote a queued/inflight snapshot entry to a live observer without sending an unobserve.
  promote(key: string): boolean {
    this.queued.delete(key);
    if (!this.inflight.delete(key)) return false;
    clearTimeout(this.waiting.get(key));
    this.waiting.delete(key);
    this.drain();
    return true;
  }

  // Adopt an already-sent live observation when the live consumer closes while a snapshot consumer still awaits its reply.
  adopt(sessionId: string, subagentId: string): void {
    const key = `${sessionId}:${subagentId}`;
    this.queued.delete(key);
    this.inflight.set(key, { sessionId, subagentId });
  }

  clear(): void {
    for (const timer of this.waiting.values()) clearTimeout(timer);
    this.waiting.clear();
    this.inflight.clear();
    this.queued.clear();
  }

  private drain(): void {
    while (this.inflight.size < this.maxInflight + Math.min(this.waiting.size, this.maxInflight) && this.queued.size > 0) {
      const next = this.queued.entries().next().value as [string, { sessionId: string; subagentId: string }] | undefined;
      if (!next) break;
      const [key, entry] = next;
      this.queued.delete(key);
      this.inflight.set(key, entry);
      this.onStart(entry.sessionId, entry.subagentId);
    }
  }
}

// Per-key subscription store for observed subagent transcripts so streaming updates on an
// expanded inline SidekickRelay or open SubagentInspector re-render only that subscriber,
// never App, Shell, Thread, or sibling turns.
export class SubagentTranscriptStore {
  private map: Record<string, ChildTranscript> = {};
  private listeners = new Map<string, Set<() => void>>();

  get(key: string): ChildTranscript | undefined {
    return this.map[key];
  }

  subscribe(key: string, listener: () => void): () => void {
    let set = this.listeners.get(key);
    if (!set) {
      set = new Set();
      this.listeners.set(key, set);
    }
    set.add(listener);
    return () => {
      set?.delete(listener);
      if (set?.size === 0) this.listeners.delete(key);
    };
  }

  set(key: string, entry: ChildTranscript): void {
    if (this.map[key] === entry) return;
    this.map = { ...this.map, [key]: entry };
    this.notify(key);
  }

  clear(): void {
    const prev = this.map;
    if (Object.keys(prev).length === 0) return;
    this.map = {};
    for (const key of this.listeners.keys()) {
      if (prev[key] !== undefined) this.notify(key);
    }
  }

  sync(next: Record<string, ChildTranscript> | undefined): void {
    const updated = next ?? {};
    const prev = this.map;
    if (prev === updated) return;
    this.map = updated;
    for (const key of this.listeners.keys()) {
      if (prev[key] !== updated[key]) this.notify(key);
    }
  }

  private notify(key: string): void {
    const set = this.listeners.get(key);
    if (!set) return;
    for (const listener of set) listener();
  }
}

export interface SubagentWholeMessage {
  sessionId: string;
  subagentId: string;
  rev: number;
  running: boolean;
  pendingBlobs?: boolean;
  turns: Turn[];
}

// Coordinates live subagent subscriptions and bounded historical snapshot consumers independently so:
// 1. A snapshot consumer can never decrement or release a sibling live observer (e.g. an open inspector).
// 2. Large (> 8 MiB) historical snapshots stay pinned in the store while an expanded consumer holds them,
//    and are only priced/evicted by `parkTranscript` once the last consumer releases the key.
export class SubagentObserverController {
  readonly store: SubagentTranscriptStore;
  private wire: NodeTranscripts = {};
  private liveCounts = new Map<string, number>();
  private snapshotCounts = new Map<string, number>();
  private resync = new Set<string>();
  private snapshots: SnapshotFetchQueue;
  private readonly sendObserve: (sessionId: string, subagentId: string) => void;
  private readonly sendUnobserve: (sessionId: string, subagentId: string) => void;

  constructor(
    store: SubagentTranscriptStore,
    sendObserve: (sessionId: string, subagentId: string) => void,
    sendUnobserve: (sessionId: string, subagentId: string) => void,
    maxSnapshotInflight = 4,
  ) {
    this.store = store;
    this.sendObserve = sendObserve;
    this.sendUnobserve = sendUnobserve;
    this.snapshots = new SnapshotFetchQueue(maxSnapshotInflight, sendObserve, sendUnobserve);
  }

  private isPinned(key: string): boolean {
    return this.liveCounts.has(key) || this.snapshotCounts.has(key) || this.snapshots.isInflight(key);
  }

  observe(sessionId: string, subagentId: string, options?: { settled?: boolean }): void {
    const key = `${sessionId}:${subagentId}`;
    if (options?.settled) {
      this.snapshotCounts.set(key, (this.snapshotCounts.get(key) ?? 0) + 1);
      if (this.liveCounts.has(key)) return;
      const cached = this.wire[key];
      if (cached && !cached.running && !cached.catchingUp && !cached.pendingBlobs) {
        const { bytes: _, ...pinned } = cached;
        this.wire = { ...this.wire, [key]: pinned };
        this.store.set(key, pinned);
        return;
      }
      this.snapshots.request(sessionId, subagentId);
      return;
    }
    const count = this.liveCounts.get(key) ?? 0;
    this.liveCounts.set(key, count + 1);
    if (count > 0) return;
    const promoted = this.snapshots.promote(key);
    this.resync.delete(key);
    const cached = this.wire[key];
    if (cached) {
      const { bytes: _, ...active } = cached;
      const entry: ChildTranscript = { ...active, catchingUp: true };
      this.wire = { ...this.wire, [key]: entry };
      this.store.set(key, entry);
    }
    if (!promoted) this.sendObserve(sessionId, subagentId);
  }

  unobserve(sessionId: string, subagentId: string, options?: { settled?: boolean }): void {
    const key = `${sessionId}:${subagentId}`;
    if (options?.settled) {
      const count = this.snapshotCounts.get(key) ?? 0;
      if (count > 1) {
        this.snapshotCounts.set(key, count - 1);
        return;
      }
      if (count === 1) {
        this.snapshotCounts.delete(key);
        this.snapshots.cancel(key);
        if (!this.liveCounts.has(key)) {
          this.wire = parkTranscript(this.wire, key, id => this.isPinned(id));
          this.store.sync(this.wire);
        }
      }
      return;
    }
    const count = this.liveCounts.get(key) ?? 0;
    if (count > 1) {
      this.liveCounts.set(key, count - 1);
      return;
    }
    if (count === 1) {
      this.liveCounts.delete(key);
      this.resync.delete(key);
      const cached = this.wire[key];
      if (this.snapshotCounts.has(key) && (!cached || cached.running || cached.catchingUp || cached.pendingBlobs)) {
        // Keep the in-flight server observation alive under the snapshot queue until the reply lands.
        this.snapshots.adopt(sessionId, subagentId);
        if (cached?.pendingBlobs && !cached.running) this.snapshots.waitForBlobs(key);
        return;
      }
      this.sendUnobserve(sessionId, subagentId);
      if (!this.isPinned(key)) {
        this.wire = parkTranscript(this.wire, key, id => this.isPinned(id));
        this.store.sync(this.wire);
      }
    }
  }

  private finishSnapshotIfSettled(key: string, running: boolean): void {
    if (running) return;
    this.snapshots.complete(key);
    // Keep the snapshot pinned in store while any expanded consumer holds it; park only if already released.
    if (!this.isPinned(key)) {
      this.wire = parkTranscript(this.wire, key, id => this.isPinned(id));
      this.store.sync(this.wire);
    }
  }

  receiveWhole(m: SubagentWholeMessage): void {
    const key = `${m.sessionId}:${m.subagentId}`;
    const isLive = this.liveCounts.has(key);
    const isSnap = this.snapshots.isInflight(key);
    if (!isLive && !isSnap) return;
    this.resync.delete(key);
    const prev = this.wire[key];
    if (prev !== undefined && m.rev < prev.rev) return;
    if (prev === undefined || m.rev !== prev.rev || prev.catchingUp) {
      const entry: ChildTranscript = {
        rev: m.rev,
        running: m.running,
        ...(m.pendingBlobs ? { pendingBlobs: true } : {}),
        turns: prev !== undefined ? reuse(prev.turns, m.turns) : m.turns,
      };
      this.wire = { ...this.wire, [key]: entry };
      this.store.set(key, entry);
    }
    if (isSnap && !isLive) {
      if (!m.running && m.pendingBlobs) this.snapshots.waitForBlobs(key);
      else this.finishSnapshotIfSettled(key, m.running);
    }
  }

  receivePatch(p: SubagentPatch): void {
    const key = `${p.sessionId}:${p.subagentId}`;
    const isLive = this.liveCounts.has(key);
    const isSnap = this.snapshots.isInflight(key);
    if (!isLive && !isSnap) return;
    const prev = this.wire[key];
    const next = applySubagentPatch(prev, p);
    if (next) {
      this.resync.delete(key);
      this.wire = { ...this.wire, [key]: next };
      this.store.set(key, next);
      if (isSnap && !isLive) {
        this.finishSnapshotIfSettled(key, next.running);
      }
      return;
    }
    if (prev !== undefined && prev.rev >= p.rev) return;
    if (!this.resync.has(key)) {
      this.resync.add(key);
      queueMicrotask(() => this.sendObserve(p.sessionId, p.subagentId));
    }
  }

  reset(): void {
    this.liveCounts.clear();
    this.snapshotCounts.clear();
    this.snapshots.clear();
    this.resync.clear();
    this.wire = {};
    this.store.clear();
  }
}

export interface SidekickInlineEnv {
  sessionId?: string;
  store: SubagentTranscriptStore;
  observe?: (sessionId: string, subagentId: string, options?: { settled?: boolean }) => void;
  unobserve?: (sessionId: string, subagentId: string, options?: { settled?: boolean }) => void;
  onPermission?: (blockId: string, optionId: string) => void;
  diffSource?: (subagentId: string, toolCallId: string, nth: number) => Promise<FullDiffSource | undefined>;
  stopCommand?: (subagentId: string, toolCallId: string) => void;
  localSsh?: boolean;
  blobUrl?: (blob: string) => string;
}

export const SidekickInlineContext = createContext<SidekickInlineEnv | undefined>(undefined);
