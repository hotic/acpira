import { describe, expect, it, vi } from 'vitest';
import type { WebviewMsg } from '@acpira/shared/protocol';
import type { SessionView, Turn } from '@acpira/shared/transcript';
import { SideChatClient } from '../chat/side/client';
import { SideWindowStore } from '../chat/side/windows';
import { deliverSideChatHandoff, pendingPopoutPrepare, subscribeSideChatHandoff } from '../desktop';
import { appendSessionDraft, dropDraft, parkedDraft, restoreStashedDraft, stashDraft, writeMainComposer } from '../chat/useComposerDraft';
import { buildSideHandoffDraft, resolveHandoffMode, sameSideHandoffDraft, SIDE_HANDOFF_SOURCE_ID } from '../chat/side/handoff';
import { restoredStreamText } from '../markdown/streamMotion';

function view(rev: number, turns: Turn[] = []): SessionView {
  return { id: 'side', agent: 'fake', title: 'child', cwd: '/w', status: 'ready', running: false, rev,
    createdAt: 'a', updatedAt: 'b', commands: [], controls: { modes: [], options: [] }, earlier: { turns: 42, blocks: 0 }, turns };
}

function open(session = view(1)) {
  const sent: WebviewMsg[] = [];
  const client = new SideChatClient(msg => sent.push(msg));
  client.open('main', 'side', 43);
  const current = () => client.snapshot()[0]!;
  const frame = { type: 'sideChat', requestId: current().key } as const;
  client.receive({ ...frame, session });
  return { client, sent, current, frame };
}

describe('side chat subscription', () => {
  it('keeps a local prompt out of the patch base until the engine queues or stages it', () => {
    const { client, sent, current, frame } = open();
    const quote = { kind: 'quote', text: 'excerpt' } as const;
    client.prompt('side', 'next', [quote]);
    const pending = current().pending!;
    expect(sent.at(-1)).toMatchObject({ type: 'send', sessionId: 'side', text: 'next', attachments: [quote] });
    expect(pending).toMatchObject({ text: 'next', attachments: [quote] });
    expect(current().view?.turns).toEqual([]);
    client.receive({ ...frame, patch: { id: 'side', base: 1, view: { ...view(2), status: 'starting' }, keep: 0, turns: [] } });
    expect(current().pending).toBe(pending);
    const queued = [{ ...pending, id: 'server' }];
    client.receive({ ...frame, patch: { id: 'side', base: 2, view: { ...view(3), queued }, keep: 0, turns: [] } });
    expect(current().pending).toBeUndefined();
    expect(current().view?.queued).toEqual(queued);
    client.receive({ ...frame, patch: { id: 'side', base: 3, view: { ...view(4), running: true }, keep: 0, turns: [{ role: 'user', ...queued[0]! }] } });
    expect(current().view?.turns).toHaveLength(1);
    client.prompt('side', 'steer', [], true);
    expect(sent.at(-1)).toMatchObject({ sessionId: 'side', steer: true });
    expect(current().pending).toBeUndefined();
  });

  it('restores an unacknowledged draft once and leaves new typing in place', () => {
    const { client, current, frame } = open();
    const quote = { kind: 'quote', text: 'excerpt' } as const;
    try {
      client.prompt('side', 'first', [quote]);
      const pending = current().pending!;
      writeMainComposer('new ', true, 'side');
      client.restorePending(pending);
      client.prompt('side', 'second', []);
      client.restorePending(pending);
      expect(current().pending?.text).toBe('second');
      expect(parkedDraft('side')).toEqual({ text: 'new first', drafts: [quote] });
      client.receive({ ...frame, error: 'unavailable' });
      expect(parkedDraft('side')?.text).toBe('new firstsecond');
      expect(current().pending).toBeUndefined();
    } finally {
      dropDraft('side');
    }
  });

  it('restores a failed SSH create before its first frame without replaying the queued prompt', () => {
    const sent: WebviewMsg[] = [];
    const client = new SideChatClient(msg => sent.push(msg));
    client.create('main', 'codex');
    const { key, layout } = client.snapshot()[0]!;
    try {
      client.prompt(layout, 'first question', []);
      client.receive({ type: 'sideChat', requestId: key, error: 'disconnected' });
      expect(parkedDraft(layout)?.text).toBe('first question');
      expect(client.snapshot()[0]?.pending).toBeUndefined();
      client.closeParent('main');
      client.receive({ type: 'sideChat', requestId: key, session: view(1) });
      expect(client.snapshot()).toEqual([]);
      expect(sent.some(m => m.type === 'send')).toBe(false);
    } finally {
      dropDraft(layout);
    }
  });

  it('reuses unchanged turns and metadata across full views and window-relative text deltas', () => {
    const initial = view(1, [{ role: 'user', text: 'ask' }, { role: 'agent', blocks: [{ type: 'text', markdown: 'a' }] }]);
    const { client, current, frame, sent } = open(initial);
    client.receive({ ...frame, session: structuredClone(initial) });
    expect(current().view).toBe(initial);
    const patch = { id: 'side', base: 1, view: view(2), keep: 1, turns: [{ role: 'agent' as const, blocks: [] }], keepBlocks: 1, textAppend: 'b' };
    client.receive({ ...frame, patch });
    const next = current();
    expect(next.view?.turns[0]).toBe(initial.turns[0]);
    expect(next.view?.turns[1]).toMatchObject({ blocks: [{ markdown: 'ab' }] });
    expect(next.view?.controls).toBe(initial.controls);
    expect(next.view?.commands).toBe(initial.commands);
    client.receive({ ...frame, patch });
    expect(current()).toBe(next);
    client.receive({ ...frame, patch: { ...patch, base: 4, view: view(5) } });
    expect(sent.slice(-2)).toMatchObject([{ op: { action: 'close' } }, { op: { action: 'open', id: 'side' } }]);
    expect(current()).toMatchObject({ jump: 43, layout: next.layout, view: next.view });
    client.receive({ type: 'sideChat', requestId: current().key, session: view(1) });
    expect(current().view?.rev).toBe(1);
  });

  it('isolates per-window subscriptions and coalesces concurrent pure-text streams', () => {
    vi.useFakeTimers();
    try {
      const client = new SideChatClient(() => {});
      const runningView = (id: string, rev: number, text: string): SessionView => ({
        ...view(rev, [
          { role: 'user', text: 'ask' },
          { role: 'agent', blocks: [{ type: 'text', markdown: text, streaming: true }] },
        ]),
        id,
        running: true,
      });
      client.open('main', 'side-a');
      client.open('main', 'side-b');
      const [itemA, itemB] = client.snapshot();
      client.receive({ type: 'sideChat', requestId: itemA!.key, session: runningView('side-a', 1, 'a') });
      client.receive({ type: 'sideChat', requestId: itemB!.key, session: runningView('side-b', 1, 'x') });
      client.configureStream(66, false);

      let keysHits = 0;
      let aHits = 0;
      let bHits = 0;
      client.subscribeKeys('main', () => { keysHits++; });
      client.subscribeItem(itemA!.key, () => { aHits++; });
      client.subscribeItem(itemB!.key, () => { bHits++; });

      // Rapid pure-text deltas on window A coalesce into one flush and never notify keys or window B.
      const delta = (id: string, base: number, textAppend: string) => ({
        id,
        base,
        view: runningView(id, base + 1, ''),
        keep: 1,
        turns: [{ role: 'agent' as const, blocks: [] }],
        keepBlocks: 1,
        textAppend,
      });
      client.receive({ type: 'sideChat', requestId: itemA!.key, patch: delta('side-a', 1, '1') });
      client.receive({ type: 'sideChat', requestId: itemA!.key, patch: delta('side-a', 2, '2') });
      client.receive({ type: 'sideChat', requestId: itemA!.key, patch: delta('side-a', 3, '3') });
      expect(aHits).toBe(0);
      expect(bHits).toBe(0);
      expect(keysHits).toBe(0);

      // Concurrent delta on window B shares the same scheduled flush.
      client.receive({ type: 'sideChat', requestId: itemB!.key, patch: delta('side-b', 1, 'y') });
      vi.advanceTimersByTime(66);
      expect(keysHits).toBe(0);
      expect(aHits).toBe(1);
      expect(bHits).toBe(1);
      expect(client.itemSnapshot(itemA!.key)?.view?.turns[1]).toMatchObject({ blocks: [{ markdown: 'a123' }] });
      expect(client.itemSnapshot(itemB!.key)?.view?.turns[1]).toMatchObject({ blocks: [{ markdown: 'xy' }] });

      // Non-text structural change (turn end) flushes immediately without waiting for the timer.
      client.receive({
        type: 'sideChat',
        requestId: itemA!.key,
        patch: { id: 'side-a', base: 4, view: { ...runningView('side-a', 5, ''), running: false }, keep: 1, turns: [{ role: 'agent', stop: 'end_turn', blocks: [{ type: 'text', markdown: 'a123', streaming: false }] }] },
      });
      expect(aHits).toBe(2);
      expect(bHits).toBe(1);

      // Covered pages hold pure-text notifications until visible again, marking restored text to skip replay animation.
      client.configureStream(66, true);
      client.receive({ type: 'sideChat', requestId: itemB!.key, patch: delta('side-b', 2, 'z') });
      vi.advanceTimersByTime(200);
      expect(bHits).toBe(1);
      client.configureStream(66, false);
      expect(bHits).toBe(2);
      const bTurn = client.itemSnapshot(itemB!.key)?.view?.turns[1];
      expect(bTurn?.role === 'agent' && bTurn.blocks[0]?.type === 'text' && restoredStreamText.has(bTurn.blocks[0])).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('side window layout store', () => {
  it('notifies only panes whose geometry or z-order changed', () => {
    const store = new SideWindowStore();
    store.open('a');
    store.open('b');
    store.open('c');
    let aHits = 0, bHits = 0, cHits = 0;
    store.subscribe('a', () => { aHits++; });
    store.subscribe('b', () => { bHits++; });
    store.subscribe('c', () => { cHits++; });

    // Raising the already-front pane is a no-op.
    store.raise('c');
    expect([aHits, bHits, cHits]).toEqual([0, 0, 0]);

    // Moving pane A only notifies pane A.
    store.position('a', { x: 100, y: 80 });
    expect([aHits, bHits, cHits]).toEqual([1, 0, 0]);

    // Raising pane B over C shifts only B and C; A stays untouched.
    store.raise('b');
    expect([aHits, bHits, cHits]).toEqual([1, 1, 1]);
    expect(store.get('b').level).toBeGreaterThan(store.get('c').level);
    expect(store.get('a').level).toBe(2);
  });
});

describe('instant side-chat draft & agent switch', () => {
  it('opens immediately with staged quote, switches agent preserving layout/draft, and flushes early send', () => {
    const sent: WebviewMsg[] = [];
    const client = new SideChatClient(msg => sent.push(msg));
    try {
      client.create('main', 'antigravity', 'selected excerpt');
      const created = client.snapshot()[0]!;
      expect(created.visible).toBe(true);
      expect(created.agent).toBe('antigravity');
      expect(parkedDraft(created.layout)).toEqual({ text: '', drafts: [{ kind: 'quote', text: 'selected excerpt' }] });

      // User types while Antigravity is still starting, then switches to Codex in StartPicker.
      writeMainComposer('why?', false, created.layout);
      client.switchAgent(created, 'codex');
      const switched = client.snapshot()[0]!;
      expect(switched.layout).toBe(created.layout);
      expect(switched.key).not.toBe(created.key);
      expect(switched.agent).toBe('codex');
      expect(switched.visible).toBe(true);
      expect(parkedDraft(switched.layout)).toEqual({ text: 'why?', drafts: [{ kind: 'quote', text: 'selected excerpt' }] });
      expect(sent.slice(-2)).toMatchObject([
        { type: 'sideChat', requestId: created.key, op: { action: 'close', discardEmpty: true } },
        { type: 'sideChat', requestId: switched.key, op: { action: 'create', agent: 'codex' } },
      ]);

      // User presses Enter before the new session's id arrives; prompt queues and flushes once snapshot lands.
      client.prompt(switched.layout, 'why?', [{ kind: 'quote', text: 'selected excerpt' }]);
      expect(client.snapshot()[0]?.pending?.text).toBe('why?');
      expect(sent.some(m => m.type === 'send')).toBe(false);

      client.receive({ type: 'sideChat', requestId: switched.key, session: { ...view(1), id: 'codex-1', agent: 'codex', status: 'starting' } });
      expect(sent.at(-1)).toMatchObject({ type: 'send', sessionId: 'codex-1', text: 'why?' });
      expect(client.snapshot()[0]?.visible).toBe(true);
    } finally {
      for (const item of client.snapshot()) {
        dropDraft(item.layout);
        if (item.id) dropDraft(item.id);
      }
    }
  });

  it('stashes and restores unsent draft + quotes across popout/dock handoff', () => {
    const store = new Map<string, string>();
    const prevStorage = globalThis.localStorage;
    Object.defineProperty(globalThis, 'localStorage', {
      configurable: true,
      value: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => { store.set(k, v); },
        removeItem: (k: string) => { store.delete(k); },
      },
    });
    try {
      const quote = { kind: 'quote', text: 'excerpt' } as const;
      writeMainComposer('unsent question', true, 'side-pop', [quote]);
      stashDraft('side-pop');
      expect(parkedDraft('side-pop')).toBeUndefined();
      restoreStashedDraft('side-pop');
      expect(parkedDraft('side-pop')).toEqual({ text: 'unsent question', drafts: [quote], command: undefined });
      // Non-destructive stash keeps the source draft intact if a pop-out handoff cancels.
      writeMainComposer('keep on cancel', true, 'side-pop', [quote]);
      stashDraft('side-pop', false);
      expect(parkedDraft('side-pop')?.text).toBe('keep on cancel');
      dropDraft('side-pop');
      restoreStashedDraft('side-pop');
      expect(parkedDraft('side-pop')?.text).toBe('keep on cancel');
    } finally {
      dropDraft('side-pop');
      Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: prevStorage });
    }
  });

  it('tracks Option C dock rect and popout handoff prepare/commit phases', () => {
    const sent: WebviewMsg[] = [];
    const client = new SideChatClient(msg => sent.push(msg));
    const dock = { token: 'tok-dock', x: 320, y: 180, width: 540, height: 368, hostW: 1200, hostH: 800 };
    client.open('main', 'side-c', undefined, dock);
    const opened = client.snapshot()[0]!;
    expect(opened.dockRect).toEqual(dock);
    client.clearDockRect(opened.key);
    expect(client.snapshot()[0]?.dockRect).toBeUndefined();

    const seen: string[] = [];
    const unsub = subscribeSideChatHandoff(e => seen.push(`${e.role}:${e.phase}:${e.token}`));
    try {
      deliverSideChatHandoff({ sessionId: 'side-c', token: 'tok-pop', phase: 'prepare', role: 'popout' });
      expect(pendingPopoutPrepare()?.token).toBe('tok-pop');
      deliverSideChatHandoff({ sessionId: 'side-c', token: 'tok-pop', phase: 'commit', role: 'popout' });
      expect(pendingPopoutPrepare()).toBeUndefined();
      deliverSideChatHandoff({ sessionId: 'side-c', token: 'tok-dock', phase: 'reveal', role: 'dock' });
      deliverSideChatHandoff({ sessionId: 'side-c', token: 'tok-dock', phase: 'commit', role: 'dock' });
      expect(seen).toEqual(['popout:prepare:tok-pop', 'popout:commit:tok-pop', 'dock:reveal:tok-dock', 'dock:commit:tok-dock']);
    } finally {
      unsub();
    }
  });

  it('creates quoteless turn-anchored side chats and tracks open/draft meta without firing on text streams', () => {
    const sent: WebviewMsg[] = [];
    const client = new SideChatClient(msg => sent.push(msg));
    let metaHits = 0;
    const unsub = client.subscribeMeta('main', () => { metaHits++; });
    try {
      client.create('main', 'codex', undefined, 3);
      const created = client.snapshot()[0]!;
      expect(created.turnIndex).toBe(3);
      expect(sent.at(-1)).toMatchObject({ type: 'sideChat', sessionId: 'main', op: { action: 'create', agent: 'codex', turnIndex: 3 } });

      // Switching agents before the session settles preserves turnIndex.
      client.switchAgent(created, 'antigravity');
      const switched = client.snapshot()[0]!;
      expect(switched.turnIndex).toBe(3);
      expect(sent.at(-1)).toMatchObject({ type: 'sideChat', sessionId: 'main', op: { action: 'create', agent: 'antigravity', turnIndex: 3 } });

      // Receiving an empty branch snapshot marks it as both open and an unprompted draft.
      const emptyView: SessionView = {
        ...view(1, []),
        id: 'side-turn3',
        earlier: { turns: 4, blocks: 0 },
        forkedFrom: { sessionId: 'main', turnIndex: 3 },
      };
      client.receive({ type: 'sideChat', requestId: switched.key, session: emptyView });
      expect(client.openMeta('main')).toEqual({ open: ['side-turn3'], drafts: ['side-turn3'] });
      const hitsAfterDraft = metaHits;

      // Prompting moves it out of unprompted drafts into a regular floating session.
      client.prompt('side-turn3', 'follow-up', []);
      expect(client.openMeta('main')).toEqual({ open: ['side-turn3'], drafts: [] });
      expect(metaHits).toBe(hitsAfterDraft + 1);

      // Streaming text deltas never trigger meta notifications.
      client.receive({
        type: 'sideChat',
        requestId: switched.key,
        patch: {
          id: 'side-turn3',
          base: 1,
          view: { ...emptyView, rev: 2, running: true },
          keep: 0,
          turns: [
            { role: 'user', text: 'follow-up' },
            { role: 'agent', blocks: [{ type: 'text', markdown: 'hi', streaming: true }] },
          ],
        },
      });
      const hitsAfterStart = metaHits;
      client.receive({
        type: 'sideChat',
        requestId: switched.key,
        patch: {
          id: 'side-turn3',
          base: 2,
          view: { ...emptyView, rev: 3, running: true },
          keep: 1,
          turns: [{ role: 'agent', blocks: [] }],
          keepBlocks: 1,
          textAppend: ' there',
        },
      });
      expect(metaHits).toBe(hitsAfterStart);
    } finally {
      unsub();
      for (const item of client.snapshot()) {
        dropDraft(item.layout);
        if (item.id) dropDraft(item.id);
      }
    }
  });

  it('resolves handoff mode with Option/Alt override and stages deduped text attachment blocks in parent composer', () => {
    expect(resolveHandoffMode(undefined, false)).toBe('composer');
    expect(resolveHandoffMode(undefined, true)).toBe('send');
    expect(resolveHandoffMode('send', false)).toBe('send');
    expect(resolveHandoffMode('send', true)).toBe('composer');
    expect(resolveHandoffMode('composer', false)).toBe('composer');
    expect(resolveHandoffMode('composer', true)).toBe('send');

    const parent = 'parent-handoff-test';
    const sampleTurns: Turn[] = [
      { role: 'user', text: 'q1' },
      { role: 'agent', blocks: [{ type: 'text', markdown: 'a1' }] },
      { role: 'user', text: 'q2' },
      { role: 'agent', blocks: [{ type: 'text', markdown: 'a2' }] },
    ];
    try {
      const draft = buildSideHandoffDraft({ sessionId: 'side-9', title: 'Cache invalidation', turnIndex: 1, turns: sampleTurns, text: 'Use epoch versioning.' });
      expect(draft).toMatchObject({
        kind: 'text',
        name: 'Cache invalidation',
        text: 'Use epoch versioning.',
        context: {
          sourceId: SIDE_HANDOFF_SOURCE_ID,
          uri: 'acpira://session/side-9?turn=1',
        },
      });
      appendSessionDraft(parent, draft, sameSideHandoffDraft);
      appendSessionDraft(parent, draft, sameSideHandoffDraft);
      // Cross-window pluginComposer path (`writeMainComposer`) also dedupes identical side-handoff chips.
      writeMainComposer('', false, parent, [draft]);
      expect(parkedDraft(parent)?.drafts).toHaveLength(1);
      const second = buildSideHandoffDraft({ sessionId: 'side-9', title: 'Cache invalidation', turnIndex: 3, turns: sampleTurns, text: 'Add a regression test.' });
      expect(second.kind === 'text' ? second.context?.uri : '').toBe('acpira://session/side-9?turn=2');
      appendSessionDraft(parent, second, sameSideHandoffDraft);
      expect(parkedDraft(parent)?.drafts).toHaveLength(2);
    } finally {
      dropDraft(parent);
    }
  });

  it('delivers the first prompt before closing when hidden right after sending, and routes direct handoff ack/error', () => {
    const sent: WebviewMsg[] = [];
    const client = new SideChatClient(msg => sent.push(msg));
    try {
      client.create('main', 'codex');
      const created = client.snapshot()[0]!;
      client.prompt(created.layout, 'quick question', []);
      // Hide immediately before the backend session id arrives.
      client.close(client.snapshot()[0]!, false);
      expect(client.visibleKeys('main')).toEqual([]);
      expect(sent.some(m => m.type === 'sideChat' && m.op.action === 'close')).toBe(false);

      // Once the initial snapshot lands, queuedSend must flush before closing the subscription.
      client.receive({ type: 'sideChat', requestId: created.key, session: { ...view(1), id: 'side-fast', agent: 'codex' } });
      expect(sent.slice(-2)).toMatchObject([
        { type: 'send', sessionId: 'side-fast', text: 'quick question' },
        { type: 'sideChat', requestId: created.key, op: { action: 'close' } },
      ]);
      expect(client.snapshot()).toEqual([]);

      // Direct handoff routes both ack (error undefined) and error callbacks cleanly.
      const outcomes: (string | undefined)[] = [];
      const okReq = client.handoffDirect('main', 'side-fast', 2, 'answer', err => outcomes.push(err));
      client.receive({ type: 'sideChat', requestId: okReq });
      const errReq = client.handoffDirect('main', 'side-fast', 2, 'answer', err => outcomes.push(err));
      client.receive({ type: 'sideChat', requestId: errReq, error: 'Parent busy' });
      expect(outcomes).toEqual([undefined, 'Parent busy']);

      // Leaving the parent discards unprompted empty drafts.
      client.create('main', 'codex');
      const draftItem = client.snapshot()[0]!;
      client.receive({
        type: 'sideChat',
        requestId: draftItem.key,
        session: { ...view(1, []), id: 'side-empty', earlier: { turns: 2, blocks: 0 }, forkedFrom: { sessionId: 'main', turnIndex: 1 } },
      });
      client.closeParent('main');
      expect(sent.at(-1)).toMatchObject({ type: 'sideChat', requestId: draftItem.key, op: { action: 'close', discardEmpty: true } });
    } finally {
      for (const item of client.snapshot()) {
        dropDraft(item.layout);
        if (item.id) dropDraft(item.id);
      }
    }
  });
});
