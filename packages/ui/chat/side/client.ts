import type { HostMsg, SideChatOp, WebviewMsg } from '@acpira/shared/protocol';
import { applySessionPatch } from '@acpira/shared/sessionPatch';
import type { Draft, SessionView } from '@acpira/shared/transcript';
import { restoredStreamText } from '../../markdown/streamMotion';
import { adopt, isPureTextStreamPatch, reusePatch } from '../../sessionViews';
import { dropDraft, moveDraft, writeMainComposer } from '../useComposerDraft';

// Match App.tsx's pure-text stream commit cadence (66 ms motion-on, 100 ms motion-off) so multiple
// streaming side windows share one scheduled UI flush while every patch still lands in order.
export const SIDE_STREAM_COMMIT_ON_MS = 66;
export const SIDE_STREAM_COMMIT_OFF_MS = 100;

const EMPTY_KEYS: readonly string[] = [];

export interface SideOpenMeta {
  open: readonly string[];
  drafts: readonly string[];
}

const EMPTY_META: SideOpenMeta = { open: EMPTY_KEYS, drafts: EMPTY_KEYS };

function isUnpromptedDraft(item: SideView): boolean {
  if (!item.id || !item.visible || item.pending || item.queuedSend) return false;
  const view = item.view;
  if (!view) return true;
  if (view.running || view.queued?.length) return false;
  const start = Math.max(view.earlier?.turns ?? 0, (view.forkedFrom?.turnIndex ?? -1) + 1);
  return view.turns.length + (view.earlier?.turns ?? 0) <= start;
}

export interface SideDockRect {
  token: string;
  x?: number;
  y?: number;
  width?: number;
  height?: number;
  hostW?: number;
  hostH?: number;
}

export interface SideView {
  key: string;
  layout: string;
  parent: string;
  agent?: string;
  id?: string;
  quote?: string;
  turnIndex?: number;
  view?: SessionView;
  // Display only. Patches always apply to the real view, including during a re-attach.
  pending?: { id: string; text: string; attachments: Draft[] };
  // First prompt sent before the backend session id lands: flushed as soon as the initial snapshot arrives.
  queuedSend?: { text: string; attachments: Draft[]; steer?: boolean };
  // Window was hidden while `queuedSend` was still waiting for the backend id; close the subscription once sent.
  closeAfterSend?: boolean;
  // Exact screen-relative rect and token when re-docking from a standalone desktop OS window.
  dockRect?: SideDockRect;
  error?: string;
  visible?: boolean;
  focus: number;
  jump?: number;
}

function sameList(a: readonly string[] | undefined, b: readonly string[]): boolean {
  if (!a || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

// Each window has its own patch base. Never put a child into the page's active-session cache.
export class SideChatClient {
  constructor(readonly post: (m: WebviewMsg) => void) {}
  // Authoritative latest state: every patch applies here synchronously so patch bases stay monotonic.
  private items: SideView[] = [];
  // Committed UI snapshot published to React subscribers (possibly trailing-coalesced for pure text streams).
  private shown: SideView[] = [];
  private shownByKey = new Map<string, SideView>();
  private keysByParent = new Map<string, readonly string[]>();
  private metaByParent = new Map<string, SideOpenMeta>();
  private listeners = new Set<() => void>();
  private keyListeners = new Map<string, Set<() => void>>();
  private metaListeners = new Map<string, Set<() => void>>();
  private itemListeners = new Map<string, Set<() => void>>();
  private handoffWaiters = new Map<string, (error?: string) => void>();
  private serial = 0;
  private paceMs = 0;
  private covered = false;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private lastFlushAt = 0;
  private bufferedText = new Map<string, SessionView>();

  snapshot = () => this.shown;
  subscribe = (cb: () => void) => {
    this.listeners.add(cb);
    return () => { this.listeners.delete(cb); };
  };
  visibleKeys = (parent: string): readonly string[] => this.keysByParent.get(parent) ?? EMPTY_KEYS;
  subscribeKeys = (parent: string, cb: () => void) => {
    let set = this.keyListeners.get(parent);
    if (!set) { set = new Set(); this.keyListeners.set(parent, set); }
    set.add(cb);
    return () => {
      set.delete(cb);
      if (!set.size) this.keyListeners.delete(parent);
    };
  };
  openMeta = (parent: string): SideOpenMeta => this.metaByParent.get(parent) ?? EMPTY_META;
  subscribeMeta = (parent: string, cb: () => void) => {
    let set = this.metaListeners.get(parent);
    if (!set) { set = new Set(); this.metaListeners.set(parent, set); }
    set.add(cb);
    return () => {
      set.delete(cb);
      if (!set.size) this.metaListeners.delete(parent);
    };
  };
  itemSnapshot = (key: string): SideView | undefined => this.shownByKey.get(key);
  subscribeItem = (key: string, cb: () => void) => {
    let set = this.itemListeners.get(key);
    if (!set) { set = new Set(); this.itemListeners.set(key, set); }
    set.add(cb);
    return () => {
      set.delete(cb);
      if (!set.size) this.itemListeners.delete(key);
    };
  };

  configureStream(paceMs: number, covered: boolean) {
    const wasCovered = this.covered;
    this.paceMs = paceMs;
    this.covered = covered;
    if (covered) {
      if (this.timer !== undefined) { clearTimeout(this.timer); this.timer = undefined; }
      return;
    }
    if (wasCovered || (paceMs <= 0 && this.shown !== this.items)) this.flush(wasCovered);
  }

  flush(restoring = false) {
    if (this.timer !== undefined) { clearTimeout(this.timer); this.timer = undefined; }
    if (this.bufferedText.size) {
      if (restoring || this.covered) {
        for (const [key, pending] of this.bufferedText) {
          const next = this.items.find(i => i.key === key)?.view;
          if (!next || pending.id !== next.id) continue;
          const tail = pending.turns.at(-1);
          const turn = next.turns[pending.turns.length - 1];
          if (tail?.role === 'agent' && turn?.role === 'agent') {
            const buffered = tail.blocks.at(-1);
            const block = turn.blocks[tail.blocks.length - 1];
            if (buffered?.type === 'text' && block?.type === 'text'
              && (block === buffered || block.markdown.startsWith(buffered.markdown))) restoredStreamText.add(block);
          }
        }
      }
      this.bufferedText.clear();
    }
    if (this.shown === this.items) return;
    const prevByKey = this.shownByKey;
    const nextByKey = new Map<string, SideView>();
    const changedKeys: string[] = [];
    const nextParents = new Map<string, string[]>();
    const nextOpen = new Map<string, string[]>();
    const nextDrafts = new Map<string, string[]>();
    for (const item of this.items) {
      nextByKey.set(item.key, item);
      if (prevByKey.get(item.key) !== item) changedKeys.push(item.key);
      if (item.visible) {
        let list = nextParents.get(item.parent);
        if (!list) { list = []; nextParents.set(item.parent, list); }
        list.push(item.key);
        if (item.id) {
          let ids = nextOpen.get(item.parent);
          if (!ids) { ids = []; nextOpen.set(item.parent, ids); }
          ids.push(item.id);
          if (isUnpromptedDraft(item)) {
            let drafts = nextDrafts.get(item.parent);
            if (!drafts) { drafts = []; nextDrafts.set(item.parent, drafts); }
            drafts.push(item.id);
          }
        }
      }
    }
    for (const key of prevByKey.keys()) {
      if (!nextByKey.has(key)) changedKeys.push(key);
    }
    const changedParents: string[] = [];
    const allParents = new Set<string>([...this.keysByParent.keys(), ...nextParents.keys()]);
    for (const parent of allParents) {
      const nextKeys = nextParents.get(parent) ?? EMPTY_KEYS;
      if (!sameList(this.keysByParent.get(parent), nextKeys)) {
        if (nextKeys.length) this.keysByParent.set(parent, nextKeys);
        else this.keysByParent.delete(parent);
        changedParents.push(parent);
      }
    }
    const changedMeta: string[] = [];
    const allMetaParents = new Set<string>([...this.metaByParent.keys(), ...nextOpen.keys(), ...nextDrafts.keys()]);
    for (const parent of allMetaParents) {
      const prev = this.metaByParent.get(parent) ?? EMPTY_META;
      const open = nextOpen.get(parent) ?? EMPTY_KEYS;
      const drafts = nextDrafts.get(parent) ?? EMPTY_KEYS;
      if (!sameList(prev.open, open) || !sameList(prev.drafts, drafts)) {
        if (open.length || drafts.length) this.metaByParent.set(parent, { open, drafts });
        else this.metaByParent.delete(parent);
        changedMeta.push(parent);
      }
    }
    this.shown = this.items;
    this.shownByKey = nextByKey;
    this.lastFlushAt = performance.now();
    this.listeners.forEach(cb => cb());
    for (const parent of changedParents) this.keyListeners.get(parent)?.forEach(cb => cb());
    for (const parent of changedMeta) this.metaListeners.get(parent)?.forEach(cb => cb());
    for (const key of changedKeys) this.itemListeners.get(key)?.forEach(cb => cb());
  }

  private publish(items: SideView[]) {
    this.items = items;
    this.flush();
  }
  private send(item: Pick<SideView, 'key' | 'parent'>, op: SideChatOp) {
    this.post({ type: 'sideChat', requestId: item.key, sessionId: item.parent, op });
  }
  create(parent: string, agent: string, quote?: string, turnIndex?: number) {
    const trimmed = quote?.trim();
    const key = crypto.randomUUID();
    // Pop up immediately in draft mode (with the selected quote already staged when started from a selection),
    // while the engine creates and starts the agent in the background.
    if (trimmed) writeMainComposer('', false, key, [{ kind: 'quote', text: quote! }]);
    const item: SideView = {
      parent,
      key,
      layout: key,
      agent,
      ...(turnIndex !== undefined ? { turnIndex } : {}),
      visible: true,
      focus: ++this.serial,
    };
    this.publish([...this.items, item]);
    this.send(item, { action: 'create', agent, ...(turnIndex !== undefined ? { turnIndex } : {}) });
  }
  switchAgent(item: Pick<SideView, 'key'>, nextAgent: string) {
    const current = this.items.find(i => i.key === item.key);
    if (!current || (current.view?.agent ?? current.agent) === nextAgent) return;
    // Keep `layout` constant so Composer never remounts and preserves typed text + quote chips.
    if (current.id) moveDraft(current.id, current.layout);
    this.bufferedText.delete(current.key);
    const nextKey = crypto.randomUUID();
    const nextItem: SideView = {
      parent: current.parent,
      key: nextKey,
      layout: current.layout,
      agent: nextAgent,
      ...(current.turnIndex !== undefined ? { turnIndex: current.turnIndex } : {}),
      visible: true,
      focus: current.focus,
    };
    this.publish(this.items.map(i => i === current ? nextItem : i));
    this.send(current, { action: 'close', discardEmpty: true });
    this.send(nextItem, { action: 'create', agent: nextAgent, ...(current.turnIndex !== undefined ? { turnIndex: current.turnIndex } : {}) });
  }
  open(parent: string, id: string, jump?: number, dockRect?: SideDockRect) {
    const existing = this.items.find(i => i.parent === parent && i.id === id);
    if (existing) {
      this.publish(this.items.map(i => i === existing ? { ...i, focus: ++this.serial, jump, ...(dockRect ? { dockRect } : {}) } : i));
      return;
    }
    const item: SideView = { parent, id, layout: id, key: crypto.randomUUID(), jump, ...(dockRect ? { dockRect } : {}), focus: ++this.serial };
    this.publish([...this.items, item]);
    this.send(item, { action: 'open', id });
  }
  clearDockRect(key: string) {
    const item = this.items.find(i => i.key === key);
    if (!item?.dockRect) return;
    this.publish(this.items.map(i => i === item ? { ...i, dockRect: undefined } : i));
  }
  close(item: SideView, discardEmpty = false) {
    this.bufferedText.delete(item.key);
    if (!discardEmpty && item.queuedSend && !item.id) {
      // Keep the subscription alive in the background until the backend id lands and flushes the first prompt.
      this.publish(this.items.map(i => i === item ? { ...i, visible: false, closeAfterSend: true } : i));
      return;
    }
    if (discardEmpty) {
      dropDraft(item.layout);
      if (item.id) dropDraft(item.id);
    }
    this.publish(this.items.filter(i => i.key !== item.key));
    this.send(item, discardEmpty ? { action: 'close', discardEmpty: true } : { action: 'close' });
  }
  closeParent(parent: string) {
    const owned = this.items.filter(i => i.parent === parent);
    if (!owned.length) return;
    const deferred = new Set<string>();
    const toClose: { item: SideView; discardEmpty: boolean }[] = [];
    for (const item of owned) {
      this.bufferedText.delete(item.key);
      if (item.queuedSend && !item.id) {
        deferred.add(item.key);
        continue;
      }
      const discardEmpty = isUnpromptedDraft(item);
      if (discardEmpty) {
        dropDraft(item.layout);
        if (item.id) dropDraft(item.id);
      }
      toClose.push({ item, discardEmpty });
    }
    const next = this.items
      .filter(i => i.parent !== parent || deferred.has(i.key))
      .map(i => deferred.has(i.key) ? { ...i, visible: false, closeAfterSend: true } : i);
    this.publish(next);
    for (const { item, discardEmpty } of toClose) {
      this.send(item, discardEmpty ? { action: 'close', discardEmpty: true } : { action: 'close' });
    }
  }
  prompt(idOrLayout: string, text: string, attachments: Draft[], steer?: boolean) {
    const item = this.items.find(i => i.id === idOrLayout || i.layout === idOrLayout || i.key === idOrLayout);
    if (!item) return;
    const view = item.view;
    if (item.id) {
      this.post({ type: 'send', sessionId: item.id, text, attachments, steer });
      // The first frame must already contain the bubble when Composer clears the draft. Follow-ups
      // belong to the engine's queue or steering path and must never displace the active reply.
      if (!view || view.running || view.queued?.length || item.pending) return;
      const pending = { id: crypto.randomUUID(), text, attachments };
      this.publish(this.items.map(i => i === item ? { ...i, pending } : i));
      return;
    }
    // User sent before the newly created session's id arrived: hold optimistic bubble and send as soon as it lands.
    if (item.pending || item.queuedSend) return;
    const pending = { id: crypto.randomUUID(), text, attachments };
    const queuedSend = { text, attachments, steer };
    this.publish(this.items.map(i => i === item ? { ...i, pending, queuedSend } : i));
  }
  // No acknowledgement (e.g. a dropped transport). Return the original draft without retrying
  // or replacing anything typed since. A late timeout must not touch a newer prompt.
  restorePending(pending: NonNullable<SideView['pending']>) {
    const item = this.items.find(i => i.pending === pending);
    if (!item) return;
    writeMainComposer(pending.text, false, item.id ?? item.layout, pending.attachments);
    this.publish(this.items.map(i => i === item ? { ...i, pending: undefined, queuedSend: undefined } : i));
  }
  handoff(item: Pick<SideView, 'key' | 'parent' | 'id'>, turnIndex: number, text: string, targetParent = item.parent) {
    if (item.id) this.post({ type: 'sideChat', requestId: item.key, sessionId: targetParent, op: { action: 'handoff', id: item.id, turnIndex, text } });
  }
  // Handoff triggered while viewing a child session in the main window: tracks the engine's ack/error by requestId.
  handoffDirect(targetParent: string, id: string, turnIndex: number, text: string, onResult: (error?: string) => void): string {
    const requestId = `main:${crypto.randomUUID()}`;
    this.handoffWaiters.set(requestId, onResult);
    this.post({ type: 'sideChat', requestId, sessionId: targetParent, op: { action: 'handoff', id, turnIndex, text } });
    return requestId;
  }
  cancelHandoff(requestId: string) {
    this.handoffWaiters.delete(requestId);
  }
  receive(m: Extract<HostMsg, { type: 'sideChat' }>) {
    const waiter = this.handoffWaiters.get(m.requestId);
    if (waiter) {
      this.handoffWaiters.delete(m.requestId);
      waiter(m.error);
      return;
    }
    const item = this.items.find(i => i.key === m.requestId);
    if (!item) return;
    if (item.closeAfterSend && m.error && !m.session && !m.patch) {
      if (item.queuedSend) writeMainComposer(item.queuedSend.text, false, item.id ?? item.layout, item.queuedSend.attachments);
      this.bufferedText.delete(item.key);
      this.publish(this.items.filter(i => i.key !== item.key));
      return;
    }
    const base = item.view;
    let view = m.session ? adopt(base, m.session) : base;
    if (m.patch) {
      const next = applySessionPatch(base, m.patch);
      if (!next && base?.rev != null && base.id === m.patch.id && base.rev >= (m.patch.view.rev ?? 0)) return;
      view = next && base ? reusePatch(base, next, m.patch) : undefined;
    }
    if (!view && m.patch) {
      // Re-attach on a missing base. Keep the initial quote and the jump target.
      this.bufferedText.delete(item.key);
      const fresh = { ...item, id: item.id ?? m.patch.id, key: crypto.randomUUID() };
      this.publish(this.items.map(i => i === item ? fresh : i));
      this.send(item, { action: 'close' });
      this.send(fresh, { action: 'open', id: fresh.id });
      return;
    }
    if (view && item.id && view.id !== item.id) return this.close(item);
    if (view && !item.id) {
      moveDraft(item.layout, view.id);
    }
    if (view && item.quote) {
      writeMainComposer('', false, view.id, [{ kind: 'quote', text: item.quote }]);
    }
    let queuedSend = item.queuedSend;
    if (view && queuedSend) {
      this.post({ type: 'send', sessionId: view.id, text: queuedSend.text, attachments: queuedSend.attachments, steer: queuedSend.steer });
      queuedSend = undefined;
      if (item.closeAfterSend) {
        this.bufferedText.delete(item.key);
        this.publish(this.items.filter(i => i.key !== item.key));
        this.send(item, { action: 'close' });
        return;
      }
    }
    // Show as soon as the window is created or has a view (including `starting`), never blocking on slow CLIs.
    const visible = item.closeAfterSend ? false : (item.visible || !!m.error || !!view);
    let pending = item.pending;
    if (pending && !view && m.error) {
      // A failed create (including a link drop) cannot receive an id. Never replay on a later frame.
      writeMainComposer(pending.text, false, item.layout, pending.attachments);
      queuedSend = undefined;
      pending = undefined;
    }
    if (pending && view) {
      const accepted = view.running || !!view.queued?.length
        || (base ? view.turns.length + (view.earlier?.turns ?? 0) !== base.turns.length + (base.earlier?.turns ?? 0) : false);
      const rejected = m.error || (view.error && view.error !== base?.error) || (view.status !== 'ready' && view.status !== 'starting');
      if (!accepted && rejected) writeMainComposer(pending.text, false, view.id, pending.attachments);
      if (accepted || rejected) pending = undefined;
    }
    const nextId = view?.id ?? item.id;
    const nextAgent = view?.agent ?? item.agent;
    const nextQuote = view ? undefined : item.quote;
    if (view === base && visible === item.visible && pending === item.pending && queuedSend === item.queuedSend
      && nextId === item.id && nextAgent === item.agent && m.error === item.error && nextQuote === item.quote) {
      return;
    }
    const nextItem: SideView = { ...item, view, visible, pending, queuedSend, id: nextId, agent: nextAgent, error: m.error, quote: nextQuote };
    const nextItems = this.items.map(i => i === item ? nextItem : i);
    const benchNoPace = (globalThis as { __acpiraStreamBench?: unknown }).__acpiraStreamBench === 'nopace';
    const canCoalesce = this.paceMs > 0 && !benchNoPace
      && !!m.patch && !m.session && !m.error
      && !!item.visible && visible
      && !item.pending && !pending
      && !item.error && !item.quote
      && !!view && item.id === view.id
      && isPureTextStreamPatch(base, view, m.patch, view.id, false);
    if (!canCoalesce || !view) {
      this.publish(nextItems);
      return;
    }
    this.items = nextItems;
    if (!this.bufferedText.has(item.key)) this.bufferedText.set(item.key, view);
    if (this.covered) return;
    const elapsed = performance.now() - this.lastFlushAt;
    if (elapsed >= this.paceMs) {
      this.flush();
      return;
    }
    this.timer ??= setTimeout(() => {
      this.timer = undefined;
      this.flush();
    }, this.paceMs - elapsed);
  }
}
