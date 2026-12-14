import { describe, expect, it } from 'vitest';
import type { ScmCommit } from '@acpira/shared/protocol';
import { GRAPH_MAX_LANES, layoutCommitGraph } from '../panel/scmGraphLayout';

const commit = (hash: string, parents: string[] = [], refs: string[] = []): ScmCommit => ({
  hash,
  short: hash.slice(0, 7),
  parents,
  author: 'dev',
  time: 100,
  refs,
  subject: hash,
});

describe('layoutCommitGraph', () => {
  it('lays out linear history on a single lane without stray head or tail segments', () => {
    const { rows, lanes } = layoutCommitGraph([
      commit('c3', ['c2'], ['main']),
      commit('c2', ['c1']),
      commit('c1', []),
    ]);
    expect(lanes).toBe(1);
    expect(rows.map(r => [r.lane, r.inStraight, r.outEdges.length, r.afterLanes.length])).toEqual([
      [0, false, 1, 1],
      [0, true, 1, 1],
      [0, true, 0, 0],
    ]);
  });

  it('forks a merge commit onto a side lane and merges it back into the trunk at the common ancestor', () => {
    // M merges feat (f1) into main (m1), both descending from base
    const { rows, lanes } = layoutCommitGraph([
      commit('M', ['m1', 'f1'], ['main']),
      commit('f1', ['base'], ['feat/x']),
      commit('m1', ['base']),
      commit('base', []),
    ]);
    expect(lanes).toBe(2);
    // M sits on trunk lane 0 and emits two outgoing edges: straight to 0 (m1) and curved to 1 (f1)
    expect(rows[0]!.lane).toBe(0);
    expect(rows[0]!.merge).toBe(true);
    expect(rows[0]!.outEdges.map(e => [e.from, e.to])).toEqual([[0, 0], [0, 1]]);
    expect(rows[0]!.afterLanes.map(l => l.lane)).toEqual([0, 1]);
    // f1 sits on lane 1 while trunk lane 0 passes straight through
    expect(rows[1]!.lane).toBe(1);
    expect(rows[1]!.passThrough.map(l => l.lane)).toEqual([0]);
    // m1 sits on trunk lane 0 while lane 1 passes through toward base
    expect(rows[2]!.lane).toBe(0);
    expect(rows[2]!.passThrough.map(l => l.lane)).toEqual([1]);
    // base anchors on leftmost lane 0 and pulls lane 1 back via mergeIn
    expect(rows[3]!.lane).toBe(0);
    expect(rows[3]!.inStraight).toBe(true);
    expect(rows[3]!.mergeIn.map(c => [c.from, c.to])).toEqual([[1, 0]]);
    expect(rows[3]!.afterLanes).toEqual([]);
  });

  it('separates diverged upstream and local tips onto distinct lanes until their fork point', () => {
    const { rows, lanes } = layoutCommitGraph([
      commit('u2', ['u1'], ['origin/main']),
      commit('u1', ['base']),
      commit('l1', ['base'], ['main']),
      commit('base', ['root']),
      commit('root', []),
    ]);
    expect(lanes).toBe(2);
    expect(rows[0]!.lane).toBe(0);
    expect(rows[1]!.lane).toBe(0);
    // Local tip starts a second lane while lane 0 continues down to base
    expect(rows[2]!.lane).toBe(1);
    expect(rows[2]!.inStraight).toBe(false);
    expect(rows[2]!.passThrough.map(l => l.lane)).toEqual([0]);
    // Both lanes converge cleanly onto base on lane 0
    expect(rows[3]!.lane).toBe(0);
    expect(rows[3]!.mergeIn.map(c => [c.from, c.to])).toEqual([[1, 0]]);
    expect(rows[3]!.afterLanes.map(l => l.lane)).toEqual([0]);
  });

  it('caps reported lane width at GRAPH_MAX_LANES', () => {
    const many = Array.from({ length: 10 }, (_, i) => commit(`tip${i}`, ['base']));
    many.push(commit('base', []));
    const { lanes } = layoutCommitGraph(many);
    expect(lanes).toBe(GRAPH_MAX_LANES);
  });
});
