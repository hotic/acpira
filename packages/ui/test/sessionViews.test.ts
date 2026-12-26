import { describe, expect, it, vi } from 'vitest';
import type { AgentBlock, AgentTurn, SessionSummary, SessionView, Turn } from '@acpira/shared/transcript';
import type { SessionPatch } from '@acpira/shared/sessionPatch';
import type { SessionEarlier } from '@acpira/shared/sessionWindow';
import { EarlierRequests, isPureTextStreamPatch, mayHaveGrown, sessionAccess, SessionViews, VIEW_CACHE_ENTRIES } from '../sessionViews';

const user = (id: string): Turn => ({ role: 'user', id, text: id });
function view(id: string, rev: number, turns: Turn[]): SessionView {
  return { id, agent: 'fake', title: 't', cwd: '/w', status: 'ready', running: false, rev, createdAt: 'a', updatedAt: 'b', commands: [], controls: { modes: [], options: [] }, turns };
}
const ids = (v: SessionView) => v.turns.map(t => t.role === 'user' ? t.id : '');
// A patch that keeps the base's turns and appends `turns`
const patch = (id: string, base: number, rev: number, keep: number, turns: Turn[]): SessionPatch => ({ id, base, view: view(id, rev, []), keep, turns });

describe('remote composer access', () => {
  const snapshot = { name: 'Laptop', state: 'snapshot' } as const;
  const live = { name: 'Laptop', state: 'live' } as const;

  it('keeps draft access through live → idle disk copy → live; only control or takeover enables send', () => {
    const watching = { status: 'readonly', runDevice: live, canTakeOver: true } as const;
    const idle = { status: 'ready', runDevice: snapshot, standbyCopy: true } as const;
    for (const frame of [watching, idle, { ...idle, status: 'readonly', canTakeOver: true } as const, watching]) {
      expect(sessionAccess(frame)).toMatchObject({ status: 'readonly', canTakeOver: true });
    }
    expect(sessionAccess({ ...idle, status: 'auth_required' }).status).toBe('auth_required');
    expect(sessionAccess({ ...idle, canTakeOver: false }).canTakeOver).toBe(false);
    expect(sessionAccess({ status: 'ready', runDevice: { ...live, state: 'control' } }).status).toBe('ready');
    expect(sessionAccess({ status: 'ready' })).toMatchObject({ status: 'ready', runDevice: undefined });
  });

  it('recognizes the older foreign-copy note without turning ordinary readonly history into a watched session', () => {
    expect(sessionAccess({ status: 'readonly', errorNote: { key: 'host.sessionCopy', params: { machine: 'Laptop' } } }).runDevice).toEqual(snapshot);
    expect(sessionAccess({ status: 'readonly' }).runDevice).toBeUndefined();
  });
});

describe('page session view cache', () => {
  it('switching back to a kept session applies the patch against its kept view', () => {
    const v = new SessionViews();
    v.whole(view('a', 3, [user('a1')]));
    v.whole(view('b', 1, [user('b1')]));
    const back = v.patch(patch('a', 3, 4, 1, [user('a2')]));
    expect(back).not.toBe('stale');
    expect(ids(back as SessionView)).toEqual(['a1', 'a2']);
    expect(v.current?.id).toBe('a');
    expect(v.kept()).toEqual(['b', 'a']);
  });

  it('previews a running reply and quietly patches it when it finished while away', () => {
    const v = new SessionViews();
    const prompt = user('question');
    const partial = v.whole({ ...view('a', 3, [prompt, { role: 'agent', blocks: [{ type: 'text', markdown: 'part', streaming: true }] }]), running: true });
    const other = v.whole(view('b', 1, []));
    expect(v.select('a')).toBe(partial);
    expect(mayHaveGrown(partial)).toBe(true);
    expect(v.catchingUp).toBe('a');
    const reply: AgentTurn = { role: 'agent', stop: 'end_turn', blocks: [{ type: 'text', markdown: 'part two' }] };
    const fresh = v.patch(patch('a', 3, 4, 1, [reply])) as SessionView;
    expect(fresh.turns).toEqual([prompt, reply]);
    expect(fresh.turns[0]).toBe(prompt);
    expect(v.catchingUp).toBeUndefined();
    v.whole(other);
    expect(v.select('a')).toBe(fresh);
  });

  it('takes a patch for a reselected session if its list row reports a new turn', () => {
    const v = new SessionViews();
    v.whole(view('a', 1, []));
    v.whole(view('b', 2, []));
    v.select('a'); // its confirmation has not landed yet
    const summary: SessionSummary = { id: 'b', title: 't', agent: 'fake', cwd: '/w', updatedAt: 'b', state: 'background', unread: true };
    const back = v.select('b')!;
    expect(mayHaveGrown(back, summary)).toBe(true);
    expect(v.current).toBe(back);
    const fresh = v.patch(patch('b', 2, 3, 0, [user('new')])) as SessionView;
    expect(ids(fresh)).toEqual(['new']);
    expect(v.current).toBe(fresh);
  });

  it('keeps a rapid third pick through earlier confirmations and a missing patch base until resync', () => {
    const v = new SessionViews();
    const c = v.whole({ ...view('c', 1, []), running: true });
    v.whole(view('b', 2, []));
    v.whole(view('a', 1, []));
    v.select('b');
    v.select('c');
    expect(v.patch(patch('a', 1, 2, 0, [user('late')]))).toBe('stale');
    expect(v.whole(view('b', 0, [user('reopened')]))).toBe(c);
    expect(v.patch(patch('c', 3, 4, 0, []))).toBeUndefined();
    expect(v.catchingUp).toBe('c');
    expect(v.whole(view('c', 0, [user('fresh')])).rev).toBe(0);
    expect(v.catchingUp).toBeUndefined();
    expect(ids(v.select('b')!)).toEqual(['reopened']);
    expect(ids(v.select('a')!)).toEqual(['late']);
  });

  it('restores the previous live session with in-flight changes when a cached pick is refused', () => {
    const v = new SessionViews();
    v.whole({ ...view('a', 3, []), running: true });
    v.whole(view('b', 1, []));
    v.select('a');
    v.patch(patch('b', 1, 2, 0, [user('late')]));
    expect(ids(v.unavailable('a')!)).toEqual(['late']);
    expect(v.catchingUp).toBeUndefined();
    expect(v.select('a')).toBeUndefined();
  });

  it('abandons an uncommitted cached preview when switching to an uncached session without dropping late cache updates', () => {
    const v = new SessionViews();
    v.whole({ ...view('b', 2, []), running: true });
    const a = v.whole(view('a', 1, [user('shown')]));
    v.select('b');
    expect(v.select('c')).toBeUndefined();
    v.abandon('a');
    expect(v.current).toBe(a);
    expect(v.catchingUp).toBeUndefined();
    expect(v.patch(patch('b', 2, 3, 0, [user('late-b')]))).toBe('stale');
    expect(v.whole(view('b', 0, [user('reopened-b')]))).toBe(a);
    expect(ids(v.whole(view('c', 1, [user('fresh-c')])))).toEqual(['fresh-c']);
    expect(ids(v.select('b')!)).toEqual(['reopened-b']);
  });

  it('copies the kept turn and block prefixes once and reuses equal entries in the incoming tail', () => {
    const v = new SessionViews();
    const history = user('a1');
    const prefix: AgentBlock = { type: 'text', markdown: 'kept' };
    const echo: AgentBlock = { type: 'text', markdown: 'also kept' };
    const last = user('a2');
    const live: AgentTurn = { role: 'agent', blocks: [prefix, echo, { type: 'text', markdown: 'before' }] };
    const base = view('a', 1, [history, live, last]);
    const readTurn = vi.fn(() => history);
    const readBlock = vi.fn(() => prefix);
    Object.defineProperty(base.turns, 0, { get: readTurn });
    Object.defineProperty(live.blocks, 0, { get: readBlock });
    v.whole(base);

    const p = patch('a', 1, 2, 1, [{ role: 'agent', blocks: [] }, structuredClone(last)]);
    p.keepBlocks = 1;
    p.blocks = [structuredClone(echo), { type: 'text', markdown: 'after' }];
    const next = v.patch(p) as SessionView;
    expect(readTurn).toHaveBeenCalledTimes(1);
    expect(readBlock).toHaveBeenCalledTimes(1);
    expect(next.controls).toBe(base.controls);
    expect(next.turns[0]).toBe(history);
    expect(next.turns[2]).toBe(last);
    const updated = next.turns[1] as AgentTurn;
    expect(updated.blocks[0]).toBe(prefix);
    expect(updated.blocks[1]).toBe(echo);
    expect(updated.blocks[2]).toEqual({ type: 'text', markdown: 'after' });
  });

  it('keeps the turns array across metadata-only and equal block patches', () => {
    const v = new SessionViews();
    const live: AgentTurn = { role: 'agent', blocks: [{ type: 'text', markdown: 'kept' }] };
    const base = v.whole(view('a', 1, [user('a1'), live]));
    const metadata = v.patch(patch('a', 1, 2, 2, [])) as SessionView;
    expect(metadata.turns).toBe(base.turns);

    const p = patch('a', 2, 3, 1, [{ role: 'agent', blocks: [] }]);
    p.keepBlocks = 0;
    p.blocks = structuredClone(live.blocks);
    const next = v.patch(p) as SessionView;
    expect(next.rev).toBe(3);
    expect(next.turns).toBe(base.turns);
  });

  it('a whole view of another session is taken even at a lower rev than its kept copy', () => {
    const v = new SessionViews();
    v.whole(view('a', 9, [user('old')]));
    v.whole(view('b', 1, []));
    // a reopened instance counts its revs from 0 again
    const next = v.whole(view('a', 0, [user('new')]));
    expect(next.rev).toBe(0);
    expect(ids(next)).toEqual(['new']);
  });

  // The session moved to another engine (followed here with revs from -2^40) or was reopened while the page switched away:
  // the kept copy the click put on screen must not outrank the host's view, or every later patch is dropped as stale
  it('a whole view replaces the kept copy an optimistic select put on screen, whatever its rev', () => {
    const v = new SessionViews();
    const a1 = user('a1');
    v.whole(view('a', 50, [a1]));
    v.whole(view('b', 1, []));
    v.select('a');
    const follower = -(2 ** 40);
    const next = v.whole(view('a', follower, [user('a1'), user('a2')]));
    expect(next.rev).toBe(follower);
    expect(ids(next)).toEqual(['a1', 'a2']);
    // unchanged turns keep their references
    expect(next.turns[0]).toBe(a1);
    const streamed = v.patch(patch('a', follower, follower + 1, 2, [user('a3')]));
    expect(streamed !== 'stale' && streamed && ids(streamed)).toEqual(['a1', 'a2', 'a3']);
  });

  // The thread shows the host's first reply after an optimistic switch in place: it holds what happened while away
  it('marks a kept session as catching up from the click until the host replies for it', () => {
    const v = new SessionViews();
    v.whole(view('a', 3, [user('a1')]));
    v.whole(view('b', 1, [user('b1')]));
    expect(v.catchingUp).toBeUndefined();
    v.select('a');
    expect(v.catchingUp).toBe('a');
    // a late patch of the session left behind does not end it
    expect(v.patch(patch('b', 1, 2, 1, [user('b2')]))).toBe('stale');
    expect(v.catchingUp).toBe('a');
    v.patch(patch('a', 3, 4, 1, [user('a2')]));
    expect(v.catchingUp).toBeUndefined();
    // a whole view ends it too, and a session the page does not hold never starts it
    v.select('b');
    v.whole(view('b', 2, [user('b1'), user('b2')]));
    expect(v.catchingUp).toBeUndefined();
    expect(v.select('c')).toBeUndefined();
    expect(v.catchingUp).toBeUndefined();
  });

  it('a whole view of the session on screen is taken at a lower rev', () => {
    const v = new SessionViews();
    v.whole(view('a', 50, [user('old')]));
    expect(ids(v.whole(view('a', -(2 ** 40), [user('new')])))).toEqual(['new']);
  });

  it('a patch against a view the page does not hold drops the kept copy and asks for the whole view', () => {
    const v = new SessionViews();
    v.whole(view('a', 3, [user('a1')]));
    v.whole(view('b', 1, []));
    expect(v.patch(patch('a', 5, 6, 1, [user('a2')]))).toBeUndefined();
    expect(v.kept()).toEqual(['b']);
    expect(v.current?.id).toBe('b');
    expect(v.patch(patch('c', 0, 1, 0, []))).toBeUndefined();
  });

  it('a patch older than the view on screen is stale', () => {
    const v = new SessionViews();
    v.whole(view('a', 5, [user('a1')]));
    expect(v.patch(patch('a', 3, 4, 1, [user('x')]))).toBe('stale');
    expect(v.current?.rev).toBe(5);
  });

  it('keeps the most recently shown sessions within its bound', () => {
    const v = new SessionViews();
    for (let i = 0; i <= VIEW_CACHE_ENTRIES; i++) v.whole(view(`s${i}`, 1, []));
    expect(v.kept()).toHaveLength(VIEW_CACHE_ENTRIES);
    expect(v.kept()[0]).toBe('s1');
    expect(v.current?.id).toBe(`s${VIEW_CACHE_ENTRIES}`);
  });

  it('leave ignores a late whole view and subsequent patches for an abandoned uncached pick', () => {
    const v = new SessionViews();
    v.whole(view('a', 1, [user('a1')]));
    expect(v.select('b')).toBeUndefined();
    v.leave('b');
    // Normal streaming patches on A must not drop the abandoned guard for B
    const patched = v.patch(patch('a', 1, 2, 1, [user('a2')]));
    expect(patched !== 'stale' && patched && patched.id).toBe('a');
    const kept = v.whole(view('b', 1, [user('b1')]));
    expect(kept.id).toBe('a');
    expect(v.current?.id).toBe('a');
    expect(v.kept()).toContain('b');
    // A streaming patch for B arriving right after its late whole view must stay silent and update B's cache only
    expect(v.patch(patch('b', 1, 2, 1, [user('b2')]))).toBe('stale');
    expect(v.current?.id).toBe('a');
    // Explicitly picking B afterward clears the guard and shows the patched content
    const pickedB = v.select('b');
    expect(pickedB?.id).toBe('b');
    expect(ids(pickedB!)).toEqual(['b1', 'b2']);
  });

  it('init starts the cache over with the active view', () => {
    const v = new SessionViews();
    v.whole(view('a', 1, []));
    v.whole(view('b', 1, []));
    expect(v.init(view('c', 0, []))?.id).toBe('c');
    expect(v.kept()).toEqual(['c']);
    expect(v.init(undefined)).toBeUndefined();
    expect(v.current).toBeUndefined();
  });

  // A restarted engine reopens the session on screen, whose revs count from 0 again
  it('init takes the active view even at a lower rev than the one on screen', () => {
    const v = new SessionViews();
    v.whole(view('a', 50, [user('a1')]));
    const next = v.init(view('a', 2, [user('a1'), user('a2')]));
    expect(next?.rev).toBe(2);
    expect(next && ids(next)).toEqual(['a1', 'a2']);
    expect(v.patch(patch('a', 2, 3, 2, [user('a3')]))).not.toBe('stale');
  });

  it('optimistically selects a kept session and absorbs an in-flight patch of the previous session in the background', () => {
    const v = new SessionViews();
    const a1 = user('a1');
    const b1 = user('b1');
    v.whole(view('a', 3, [a1]));
    v.whole(view('b', 1, [b1]));

    // Optimistic switch back to 'a' returns its kept view at once.
    const selected = v.select('a');
    expect(selected?.id).toBe('a');
    expect(v.current?.id).toBe('a');

    // A late streaming patch for 'b' (the session just left) updates 'b' in the cache without flipping the screen back.
    expect(v.patch(patch('b', 1, 2, 1, [user('b2')]))).toBe('stale');
    expect(v.current?.id).toBe('a');

    // When the host's patch for 'a' lands, kept turns preserve their object references.
    const confirmed = v.patch(patch('a', 3, 3, 1, [])) as SessionView;
    expect(confirmed.id).toBe('a');
    expect(confirmed.turns[0]).toBe(a1);

    // Switching back to 'b' later sees the background patch that was absorbed.
    const backToB = v.select('b');
    expect(backToB && ids(backToB)).toEqual(['b1', 'b2']);
  });

  it('prepends the earlier turns at the same rev and takes subsequent patches in the enlarged window', () => {
    const views = new SessionViews();
    const a1 = user('a1'), a2 = user('a2'), a3 = user('a3');
    const earlier = { turns: 2, blocks: 0 };
    const tail = views.whole({ ...view('a', 1, [a3]), earlier });
    const chunk: SessionEarlier = { id: 'a', from: earlier, turns: [a2], earlier: { turns: 1, blocks: 0 } };
    const next = views.earlier(chunk) as SessionView;
    expect(views.current).toBe(next);
    expect(next.rev).toBe(tail.rev);
    expect(next.earlier).toBe(chunk.earlier);
    expect(next.turns).toEqual([a2, a3]);
    expect(next.turns[1]).toBe(a3);
    expect(tail.turns).toEqual([a3]);
    expect(views.earlier(chunk)).toBe('stale');
    const p = patch('a', 1, 2, 2, [user('a4')]);
    p.view.earlier = next.earlier;
    const patched = views.patch(p) as SessionView;
    expect(patched.rev).toBe(2);
    const whole = views.earlier({ id: 'a', from: chunk.earlier!, turns: [a1] }) as SessionView;
    expect(whole).not.toHaveProperty('earlier');
    expect(whole.turns).toEqual([a1, ...patched.turns]);
    expect(whole.turns[2]).toBe(a3);
  });

  it('copies only the cut turn when earlier blocks land', () => {
    const views = new SessionViews();
    const first: AgentTurn = { role: 'agent', blocks: [{ type: 'text', markdown: 'kept' }] };
    const later = user('next');
    const older: AgentBlock = { type: 'text', markdown: 'older' };
    const earlier = { turns: 3, blocks: 5 };
    views.init({ ...view('a', 7, [first, later]), earlier });
    const next = views.earlier({ id: 'a', from: earlier, turns: [], blocks: [older], earlier: { turns: 3, blocks: 4 } }) as SessionView;
    expect(next.earlier).toEqual({ turns: 3, blocks: 4 });
    expect(next.turns[0]).not.toBe(first);
    expect((next.turns[0] as AgentTurn).blocks).toEqual([older, ...first.blocks]);
    expect((next.turns[0] as AgentTurn).blocks[1]).toBe(first.blocks[0]);
    expect(first.blocks).toHaveLength(1);
    expect(next.turns[1]).toBe(later);
  });

  it('takes an off-screen chunk without changing which view is shown or its catch-up state', () => {
    const views = new SessionViews();
    const a = views.whole(view('a', 1, []));
    const b2 = user('b2');
    const from = { turns: 1, blocks: 0 };
    views.whole({ ...view('b', 2, [b2]), earlier: from });
    views.select('a');
    const chunk = { id: 'b', from, turns: [user('b1')] };
    expect(views.earlier(chunk)).toBe('stale');
    expect(views.kept()).toEqual(['a', 'b']);
    expect(views.current).toBe(a);
    expect(views.catchingUp).toBe('a');
    expect(views.select('b')?.turns).toEqual([...chunk.turns, b2]);
    expect(views.current?.turns[1]).toBe(b2);
  });

  it('drops late chunks for a replaced, evicted or unknown window', () => {
    const views = new SessionViews();
    const from = { turns: 1, blocks: 0 };
    const chunk = { id: 'a', from, turns: [user('a1')] };
    views.whole({ ...view('a', 1, [user('a2')]), earlier: from });
    const fresh = views.whole(view('a', 0, [user('different epoch')]));
    expect(views.earlier(chunk)).toBe('stale');
    expect(views.current).toBe(fresh);
    views.whole(view('b', 1, []));
    views.evict(['a']);
    expect(views.earlier(chunk)).toBe('stale');
    expect(views.earlier({ ...chunk, id: 'unknown' })).toBe('stale');
    expect(views.kept()).toEqual(['b']);
  });

  it('evicts cold views reported by the host without dropping the session on screen', () => {
    const v = new SessionViews();
    v.whole(view('a', 1, [user('a1')]));
    v.whole(view('b', 1, [user('b1')]));
    v.whole(view('c', 1, [user('c1')]));
    v.evict(['a', 'c']);
    expect(v.kept()).toEqual(['b', 'c']);
    expect(v.current?.id).toBe('c');
    expect(v.select('a')).toBeUndefined();
  });
});

describe('loadEarlier requests', () => {
  it('deduplicates per session, reopens on a reply, and clears all on init', () => {
    vi.useFakeTimers();
    try {
      const send = vi.fn();
      const asks = new EarlierRequests(send);
      expect(asks.ask('a')).toBe(true);
      expect(asks.ask('a')).toBe(false);
      expect(asks.ask('b')).toBe(true);
      asks.settle('a');
      expect(asks.ask('a')).toBe(true);
      expect(asks.ask('b')).toBe(false);
      expect(send.mock.calls).toEqual([['a'], ['b'], ['a']]);
      asks.clear();
      expect(vi.getTimerCount()).toBe(0);
      expect(asks.ask('b')).toBe(true);
      asks.clear();
    } finally { vi.useRealTimers(); }
  });

  it('allows a new gesture after the safety timeout without starting any automatic retries', () => {
    vi.useFakeTimers();
    try {
      const send = vi.fn();
      const asks = new EarlierRequests(send);
      asks.ask('a');
      vi.advanceTimersByTime(14_999);
      expect(asks.ask('a')).toBe(false);
      vi.advanceTimersByTime(1);
      expect(send).toHaveBeenCalledTimes(1);
      expect(asks.ask('a')).toBe(true);
      expect(send).toHaveBeenCalledTimes(2);
      asks.clear();
    } finally { vi.useRealTimers(); }
  });
});

describe('isPureTextStreamPatch', () => {
  const runningBase = (blocks: AgentBlock[], turnExtra: Partial<AgentTurn> = {}): SessionView => ({
    ...view('s', 10, [user('u1'), { role: 'agent', blocks, ...turnExtra }]),
    running: true,
  });

  const makeTextPatch = (
    baseRev: number,
    keepBlocks: number,
    textAppend: string,
    turnHead: Partial<AgentTurn> = {},
    viewExtra: Partial<SessionView> = {},
    patchExtra: Partial<SessionPatch> = {},
  ): SessionPatch => ({
    id: 's',
    base: baseRev,
    view: { ...view('s', baseRev + 1, []), running: true, ...viewExtra },
    keep: 1,
    turns: [{ role: 'agent', blocks: [], ...turnHead }],
    keepBlocks,
    textAppend,
    ...patchExtra,
  });

  it('accepts a pure in-place append on an already non-empty tail text block', () => {
    const views = new SessionViews();
    const base = views.whole(runningBase([{ type: 'text', markdown: 'hello', streaming: true }]));
    const p = makeTextPatch(10, 1, ' world');
    const next = views.patch(p) as SessionView;
    expect(isPureTextStreamPatch(base, next, p, 's', false)).toBe(true);
  });

  it('rejects patches that drop a trailing permission card while appending text', () => {
    const views = new SessionViews();
    const perm: AgentBlock = { type: 'permission', id: 'perm-1', title: 'Run?', options: [] };
    const base = views.whole(runningBase([{ type: 'text', markdown: 'hello', streaming: true }, perm]));
    const p = makeTextPatch(10, 1, ' world');
    const next = views.patch(p) as SessionView;
    expect((next.turns[1] as AgentTurn).blocks).toHaveLength(1);
    expect(isPureTextStreamPatch(base, next, p, 's', false)).toBe(false);
  });

  it('rejects patches that alter turn header metadata or append into an empty text block', () => {
    const views = new SessionViews();
    const base = views.whole(runningBase([{ type: 'text', markdown: 'hello', streaming: true }]));
    const headerPatch = makeTextPatch(10, 1, ' world', { activity: { kind: 'read', label: 'Reading' } });
    const nextHeader = views.patch(headerPatch) as SessionView;
    expect(isPureTextStreamPatch(base, nextHeader, headerPatch, 's', false)).toBe(false);

    const views2 = new SessionViews();
    const emptyBase = views2.whole(runningBase([{ type: 'text', markdown: '', streaming: true }]));
    const firstChunk = makeTextPatch(10, 1, 'H');
    const nextFirst = views2.patch(firstChunk) as SessionView;
    expect(isPureTextStreamPatch(emptyBase, nextFirst, firstChunk, 's', false)).toBe(false);

    // Whitespace-only previous block has no visible content yet (Prose hides it), so first visible text commits immediately.
    const viewsWs = new SessionViews();
    const wsBase = viewsWs.whole(runningBase([{ type: 'text', markdown: ' \n', streaming: true }]));
    const firstVisible = makeTextPatch(10, 1, 'Hi');
    const nextWs = viewsWs.patch(firstVisible) as SessionView;
    expect(isPureTextStreamPatch(wsBase, nextWs, firstVisible, 's', false)).toBe(false);

    // Top-level updatedAt or standbyCopy change alongside text append must flush immediately.
    const viewsUpd = new SessionViews();
    const updBase = viewsUpd.whole(runningBase([{ type: 'text', markdown: 'hello', streaming: true }]));
    const updPatch = makeTextPatch(10, 1, ' world', {}, { updatedAt: 'c' });
    const nextUpd = viewsUpd.patch(updPatch) as SessionView;
    expect(isPureTextStreamPatch(updBase, nextUpd, updPatch, 's', false)).toBe(false);

    const viewsStandby = new SessionViews();
    const sbBase = viewsStandby.whole(runningBase([{ type: 'text', markdown: 'hello', streaming: true }]));
    const sbPatch = makeTextPatch(10, 1, ' world', {}, { standbyCopy: true });
    const nextSb = viewsStandby.patch(sbPatch) as SessionView;
    expect(isPureTextStreamPatch(sbBase, nextSb, sbPatch, 's', false)).toBe(false);
  });

  it('rejects block additions, turn completion, catch-up replies, and session identity mismatches', () => {
    const views = new SessionViews();
    const base = views.whole(runningBase([{ type: 'text', markdown: 'hello', streaming: true }]));
    const addBlock = makeTextPatch(10, 1, '!', {}, {}, { blocks: [{ type: 'permission', id: 'perm-2', title: 'Approve?', options: [] }] });
    const nextAdd = views.patch(addBlock) as SessionView;
    expect(isPureTextStreamPatch(base, nextAdd, addBlock, 's', false)).toBe(false);

    const views2 = new SessionViews();
    const base2 = views2.whole(runningBase([{ type: 'text', markdown: 'hello', streaming: true }]));
    const endTurn = makeTextPatch(10, 1, '!', {}, { running: false });
    const nextEnd = views2.patch(endTurn) as SessionView;
    expect(isPureTextStreamPatch(base2, nextEnd, endTurn, 's', false)).toBe(false);

    const views3 = new SessionViews();
    const base3 = views3.whole(runningBase([{ type: 'text', markdown: 'hello', streaming: true }]));
    const p = makeTextPatch(10, 1, '!');
    const next3 = views3.patch(p) as SessionView;
    expect(isPureTextStreamPatch(base3, next3, p, 's', true)).toBe(false);
    expect(isPureTextStreamPatch(base3, next3, p, 'other', false)).toBe(false);
  });
});
