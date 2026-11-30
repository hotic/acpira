import { describe, expect, it } from 'vitest';
import type { SessionsPatch } from './protocol';
import { applySessionsPatch } from './sessionPatch';
import type { SessionSummary } from './transcript';

const summary = (id: string): SessionSummary => ({ id, title: id, agent: 'codex', cwd: '/w', updatedAt: 't' });

describe('session list patches', () => {
  it('moves, updates, removes and adds entries while keeping reused references', () => {
    const held = [summary('a'), summary('b'), summary('c'), summary('d'), summary('e')];
    const updated = { ...held[1]!, title: 'renamed' };
    const fresh = summary('f');
    const patch: SessionsPatch = { base: 4, rev: 5, size: 5, runs: [[2, 2], updated, [0, 1], fresh] };

    const next = applySessionsPatch(held, 4, patch);
    expect(next?.sessions.map(s => s.id)).toEqual(['c', 'd', 'b', 'a', 'f']);
    expect(next?.sessions[0]).toBe(held[2]);
    expect(next?.sessions[1]).toBe(held[3]);
    expect(next?.sessions[2]).toBe(updated);
    expect(next?.sessions[3]).toBe(held[0]);
    expect(next?.sessions[4]).toBe(fresh);
    expect(next?.rev).toBe(5);
    expect(held[1]?.title).toBe('b');
  });

  it('accepts an empty replacement and a zero-count keep at the end', () => {
    expect(applySessionsPatch([summary('a')], 0, { base: 0, rev: 1, size: 1, runs: [] })).toEqual({ sessions: [], rev: 1 });
    expect(applySessionsPatch([], 1, { base: 1, rev: 2, size: 0, runs: [[0, 0]] })).toEqual({ sessions: [], rev: 2 });
  });

  it('refuses a wrong revision or list size', () => {
    const held = [summary('a'), summary('b')];
    const patch: SessionsPatch = { base: 4, rev: 5, size: 2, runs: [[1, 1]] };
    expect(applySessionsPatch(held, 3, patch)).toBeUndefined();
    expect(applySessionsPatch(held.slice(0, 1), 4, patch)).toBeUndefined();
  });

  it.each<[number, number]>([[1, 5], [3, 0], [-1, 1], [0, -1], [0, 1.5], [Number.MAX_SAFE_INTEGER, 1]])(
    'refuses an invalid keep from %s with count %s', (from, count) => {
      expect(applySessionsPatch([summary('a'), summary('b')], 0, { base: 0, rev: 1, size: 2, runs: [[from, count]] })).toBeUndefined();
    },
  );
});
