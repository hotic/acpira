import { describe, expect, it, vi } from 'vitest';
import type { AgentBlock, AgentTurn, SessionView, Turn } from '@acpira/shared/transcript';
import type { SessionPatch } from '@acpira/shared/sessionPatch';
import { SessionViews, VIEW_CACHE_ENTRIES } from '../sessionViews';

const user = (id: string): Turn => ({ role: 'user', id, text: id });
function view(id: string, rev: number, turns: Turn[]): SessionView {
  return { id, agent: 'fake', title: 't', cwd: '/w', status: 'ready', running: false, rev, createdAt: 'a', updatedAt: 'b', commands: [], controls: { modes: [], options: [] }, turns };
}
const ids = (v: SessionView) => v.turns.map(t => t.role === 'user' ? t.id : '');
// A patch that keeps the base's turns and appends `turns`
const patch = (id: string, base: number, rev: number, keep: number, turns: Turn[]): SessionPatch => ({ id, base, view: view(id, rev, []), keep, turns });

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
