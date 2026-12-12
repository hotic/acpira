import { afterEach, expect, it, vi } from 'vitest';
import type { ScmReply } from '@acpira/shared/protocol';
import { project } from '../panel/api';
import { graphOf, readGraph } from '../panel/scmHistory';

afterEach(() => vi.restoreAllMocks());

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
