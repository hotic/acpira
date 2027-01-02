import { afterEach, expect, it, vi } from 'vitest';
import type { ScmReply } from '@acpira/shared/protocol';
import { project } from '../panel/api';
import { commitClock, fetchForRefresh, graphOf, isDirtyTreeError, isDivergedError, isRepoDiverged, readGraph, syncCountLabel } from '../panel/scmHistory';

afterEach(() => vi.restoreAllMocks());

it('detects diverged git errors and formats ahead/behind counts', () => {
  expect(isDivergedError('fatal: Not possible to fast-forward, aborting.')).toBe(true);
  expect(isDivergedError('hint: Diverging branches can\'t be fast-forwarded')).toBe(true);
  expect(isDivergedError('! [rejected] main -> main (non-fast-forward)')).toBe(true);
  expect(isDivergedError('! [rejected] main -> main (fetch first)')).toBe(true);
  expect(isDivergedError('fatal: could not read Username for https://example.com')).toBe(false);
  expect(isRepoDiverged({ dir: '/r', name: 'r', behind: 1, ahead: 3 })).toBe(true);
  expect(isRepoDiverged({ dir: '/r', name: 'r', behind: 0, ahead: 3 })).toBe(false);
  expect(syncCountLabel(1, 3)).toBe('↓1 ↑3');
  expect(syncCountLabel(0, 3)).toBe('↑3');
  expect(syncCountLabel(0, 0)).toBe('');
});

it('detects dirty working tree errors including truncated tails', () => {
  expect(isDirtyTreeError('error: Your local changes to the following files would be overwritten by merge:\n\ta.md\nPlease commit your changes or stash them before you merge.\nAborting')).toBe(true);
  expect(isDirtyTreeError('\tscripts/gateway/asgard-gateway.py\nPlease commit your changes or stash them before you merge.\nAborting')).toBe(true);
  expect(isDirtyTreeError('error: The following untracked working tree files would be overwritten by merge:\n\tfoo.txt\nPlease move or remove them before you merge.\nAborting')).toBe(true);
  expect(isDirtyTreeError('error: Your local changes to the following files would be overwritten by checkout:\n\ta.ts\nPlease commit your changes or stash them before you switch branches.\nAborting')).toBe(true);
  expect(isDirtyTreeError('\tfoo.txt\nPlease move or remove them before you switch branches.\nAborting')).toBe(true);
  expect(isDirtyTreeError('error: cannot pull with rebase: You have unstaged changes.\nerror: Please commit or stash them.')).toBe(true);
  expect(isDirtyTreeError('fatal: Not possible to fast-forward, aborting.')).toBe(false);
  expect(isDirtyTreeError('fatal: could not read Username for https://example.com')).toBe(false);
});

it('formats commit timestamps in fixed-width HH:mm, MM/DD and YY/MM/DD forms', () => {
  vi.useFakeTimers();
  try {
    vi.setSystemTime(new Date(2026, 11, 14, 15, 30, 0));
    const fmt = commitClock('zh-CN');
    expect(fmt(Math.floor(new Date(2026, 11, 14, 4, 8, 0).getTime() / 1000))).toBe('04:08');
    expect(fmt(Math.floor(new Date(2026, 11, 13, 21, 5, 0).getTime() / 1000))).toBe('12/13');
    expect(fmt(Math.floor(new Date(2025, 0, 9, 9, 0, 0).getTime() / 1000))).toBe('25/01/09');
  } finally {
    vi.useRealTimers();
  }
});

it('shares a prefetch with the opening click; a late poll cannot undo a checkout', async () => {
  const replies: ((reply: ScmReply) => void)[] = [];
  const ask = vi.spyOn(project, 'scm').mockImplementation(() => new Promise(resolve => replies.push(resolve)));
  const dir = '/repo';
  const graph = graphOf('project', dir);
  const prefetch = readGraph(graph, 's', dir, false);
  expect(readGraph(graph, 's', dir, false)).toBe(prefetch);
  expect(ask).toHaveBeenCalledTimes(1);
  const checkout = readGraph(graph, 's', dir, true);
  const commits = [{ hash: 'b', short: 'b', subject: 'New tip', author: 'Author', time: 1, parents: [], refs: [] }];
  replies[1]!({ commits });
  await checkout;
  replies[0]!({ commits: [] });
  await prefetch;
  expect(graphOf('project', dir).page?.commits).toEqual(commits);
  expect(graphOf('another-host', dir).page).toBeUndefined();
});

it('distinguishes a failed read from an empty repository and keeps the last good page through a failed refresh', async () => {
  const ask = vi.spyOn(project, 'scm').mockResolvedValue({ error: 'timeout' });
  const dir = '/another';
  const graph = graphOf('project', dir);
  await readGraph(graph, 's', dir, false);
  expect(graph.page?.error).toBe('timeout');
  expect(graph.page?.commits).toBeUndefined();
  ask.mockResolvedValueOnce({ commits: [] });
  await readGraph(graph, 's', dir, false);
  const page = graph.page;
  expect(page?.commits).toEqual([]);
  await readGraph(graph, 's', dir, false);
  expect(graph.page).toBe(page);
});

it('deduplicates manual-refresh fetches and waits for local load before applying the reply', async () => {
  let resolveFetch!: (reply: ScmReply) => void;
  const ask = vi.spyOn(project, 'scm').mockImplementation(() => new Promise(resolve => { resolveFetch = resolve; }));
  let resolveLoaded!: () => void;
  const loaded = new Promise<void>(resolve => { resolveLoaded = resolve; });
  const events: string[] = [];
  const first = fetchForRefresh('s', '/repo-fetch', loaded, () => events.push('reply'));
  const second = fetchForRefresh('s', '/repo-fetch', Promise.resolve(), () => events.push('second'));
  expect(second).toBe(first);
  expect(ask).toHaveBeenCalledTimes(1);
  expect(ask).toHaveBeenCalledWith('s', { op: 'fetch', repo: '/repo-fetch' });
  resolveFetch({});
  await Promise.resolve();
  await Promise.resolve();
  expect(events).toEqual([]);
  resolveLoaded();
  await first;
  expect(events).toEqual(['reply']);
  // Once settled, the next manual refresh can fetch again.
  ask.mockResolvedValueOnce({});
  await fetchForRefresh('s', '/repo-fetch', Promise.resolve(), () => events.push('again'));
  expect(ask).toHaveBeenCalledTimes(2);
  expect(events).toEqual(['reply', 'again']);
});
