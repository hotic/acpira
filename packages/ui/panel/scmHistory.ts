import type { ScmCommit, ScmReply } from '@acpira/shared/protocol';
import { RecentReplies } from '../context/api';
import { project, sameRead } from './api';

const GRAPH_ROWS = 100;

// Share a visible repo's bounded log read with a click or a remount. A write gets a newer read even if a poll
// is still outstanding; its older answer cannot put the old HEAD back on screen.
export interface GraphPage { dir: string; commits?: ScmCommit[]; error?: string }
interface GraphRead { page?: GraphPage; pending?: Promise<void> }
const graphs = new RecentReplies<GraphRead>(16);
export function graphOf(root: string, dir: string) {
  const key = `${root}\0${dir}`;
  let graph = graphs.get(key);
  if (!graph) graphs.set(key, graph = {});
  return graph;
}
export function readGraph(graph: GraphRead, id: string, dir: string, afterWrite: boolean) {
  if (graph.pending && !afterWrite) return graph.pending;
  const reply = project.scm(id, { op: 'log', repo: dir, limit: GRAPH_ROWS })
    .catch((e: unknown): ScmReply & { error: string } => ({ error: e instanceof Error ? e.message : String(e) }));
  const read = reply.then(r => {
    if (graph.pending !== read) return;
    graph.pending = undefined;
    if (r.commits) {
      if (!sameRead(graph.page?.commits, r.commits) || graph.page?.error) graph.page = { dir, commits: r.commits };
    } else if (!graph.page?.commits) graph.page = { dir, error: r.error ?? 'timeout' };
  });
  return graph.pending = read;
}

// A page of older commits uses the same calendar; constructing a formatter per row stalls its first paint.
export function commitClock(locale: string) {
  let relative: Intl.RelativeTimeFormat | undefined, date: Intl.DateTimeFormat | undefined;
  return (at: number) => {
    const s = Math.max(0, Math.round(Date.now() / 1000 - at));
    if (s >= 86400 * 30) return (date ??= new Intl.DateTimeFormat(locale, { year: 'numeric', month: 'numeric', day: 'numeric' })).format(at * 1000);
    relative ??= new Intl.RelativeTimeFormat(locale, { numeric: 'auto', style: 'narrow' });
    if (s < 3600) return relative.format(-Math.max(1, Math.floor(s / 60)), 'minute');
    if (s < 86400) return relative.format(-Math.floor(s / 3600), 'hour');
    return relative.format(-Math.floor(s / 86400), 'day');
  };
}
