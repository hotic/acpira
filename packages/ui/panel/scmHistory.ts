import type { ScmCommit, ScmReply, ScmRepo } from '@acpira/shared/protocol';
import { RecentReplies } from '../context/api';
import { focusMainComposer, mainComposerEmpty, writeMainComposer } from '../chat/useComposerDraft';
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

// Share an in-flight manual-refresh fetch per session/repo and wait for `loaded` before handling the reply so local
// repos discovery cannot overwrite post-fetch ahead/behind counts.
const fetches = new Map<string, Promise<void>>();
export function fetchForRefresh(
  sessionId: string,
  dir: string,
  loaded: Promise<void>,
  onReply: (reply: ScmReply & { error?: string }) => void,
): Promise<void> {
  const key = `${sessionId}\0${dir}`;
  const active = fetches.get(key);
  if (active) return active;
  const run = project.scm(sessionId, { op: 'fetch', repo: dir })
    .then(async fr => {
      await loaded;
      onReply(fr);
    })
    .finally(() => { if (fetches.get(key) === run) fetches.delete(key); });
  fetches.set(key, run);
  return run;
}

const pad2 = (n: number) => String(n).padStart(2, '0');

// Compact fixed-width timestamps for the commit history column: HH:mm for today, MM/DD within the current year,
// and YY/MM/DD for earlier years so every row aligns cleanly in a monospaced column across all locales.
export function commitClock(_locale?: string) {
  return (at: number) => {
    const now = new Date();
    const d = new Date(at * 1000);
    if (Number.isNaN(d.getTime())) return '';
    const sameYear = d.getFullYear() === now.getFullYear();
    if (sameYear && d.getMonth() === now.getMonth() && d.getDate() === now.getDate()) {
      return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
    }
    if (sameYear) return `${pad2(d.getMonth() + 1)}/${pad2(d.getDate())}`;
    return `${pad2(d.getFullYear() % 100)}/${pad2(d.getMonth() + 1)}/${pad2(d.getDate())}`;
  };
}

// Compact localized date and time (2026/12/22 08:19) for the commit card's subtitle: digits stay lighter than a spelled-out
// month next to the relative time
export function commitFullDate(locale: string) {
  let full: Intl.DateTimeFormat | undefined;
  return (at: number) => {
    const d = new Date(at * 1000);
    if (Number.isNaN(d.getTime())) return '';
    return (full ??= new Intl.DateTimeFormat(locale, { dateStyle: 'short', timeStyle: 'short' })).format(d);
  };
}

const AGO_STEPS: [Intl.RelativeTimeFormatUnit, number][] = [['year', 31536000], ['month', 2592000], ['week', 604800], ['day', 86400], ['hour', 3600], ['minute', 60]];

// Localized "3 hours ago" for the commit card, in the largest whole unit; under a minute reads as now. Intl's Chinese and
// Japanese output puts no space between the number and the unit; digits next to Han or kana get one, as the UI spaces them
export function commitAgo(locale: string, at: number, now = Date.now() / 1000): string {
  const diff = Math.round(at - now);
  const rtf = new Intl.RelativeTimeFormat(locale, { numeric: 'auto' });
  const spaced = (s: string) => s.replace(/(\d)(?=[\u3040-\u30ff\u4e00-\u9fff])/g, '$1 ').replace(/([\u3040-\u30ff\u4e00-\u9fff])(?=\d)/g, '$1 ');
  for (const [unit, secs] of AGO_STEPS) {
    if (Math.abs(diff) >= secs) return spaced(rtf.format(Math.trunc(diff / secs), unit));
  }
  return rtf.format(0, 'second');
}

// Which commits only this machine has, and which only the upstream has: walked from the two tips over the rows listed
export function commitSides(commits: ScmCommit[], repo: ScmRepo): { local: Set<string>; incoming: Set<string> } {
  const none = { local: new Set<string>(), incoming: new Set<string>() };
  if (!repo.upstream || !commits.length) return none;
  const byHash = new Map(commits.map(c => [c.hash, c]));
  const reach = (from: ScmCommit | undefined) => {
    const seen = new Set<string>();
    const todo = from ? [from] : [];
    while (todo.length) {
      const c = todo.pop()!;
      if (seen.has(c.hash)) continue;
      seen.add(c.hash);
      for (const p of c.parents) { const parent = byHash.get(p); if (parent) todo.push(parent); }
    }
    return seen;
  };
  const head = reach(commits.find(c => c.refs?.includes(repo.branch ?? '') || c.refs?.includes('HEAD')));
  const up = reach(commits.find(c => c.refs?.includes(repo.upstream!)));
  if (!up.size) return none;
  return { local: new Set([...head].filter(h => !up.has(h))), incoming: new Set([...up].filter(h => !head.has(h))) };
}

// Sort refs so the current branch shows first, followed by local branches, upstream/remotes, and tags
export function orderRefs(refs: readonly string[] | undefined, repo: ScmRepo): string[] {
  if (!refs?.length) return [];
  const head = repo.branch;
  const upstream = repo.upstream;
  return [...refs].sort((a, b) => {
    const rank = (r: string) => (r === head ? 0 : r === upstream ? 1 : r.includes('/') ? 2 : 1);
    return rank(a) - rank(b);
  });
}

const DIVERGED_RE = /not possible to fast-forward|diverg(?:ing|ent) branches|non-fast-forward|fetch first|tip of your current branch is behind|remote contains work that you do/i;
const DIRTY_TREE_RE = /would be overwritten by (?:merge|checkout|switch)|please (?:commit your changes or stash them|move or remove them) before you (?:merge|switch branches)|would lose untracked files|cannot pull with rebase: you have unstaged changes|your index contains uncommitted changes/i;

// Recognize git pull --ff-only and git push rejections caused by local/remote branch divergence.
export function isDivergedError(error: string): boolean {
  return DIVERGED_RE.test(error);
}

// Recognize git pull/merge and git switch/checkout rejections caused by uncommitted or untracked local files.
export function isDirtyTreeError(error: string): boolean {
  return DIRTY_TREE_RE.test(error);
}

export function isRepoDiverged(repo: ScmRepo | undefined): boolean {
  return !!repo && repo.behind > 0 && repo.ahead > 0;
}

export function syncCountLabel(behind: number, ahead: number): string {
  return [behind > 0 ? `↓${behind}` : '', ahead > 0 ? `↑${ahead}` : ''].filter(Boolean).join(' ');
}

// Stage a Git resolution prompt into the main composer without overwriting an existing draft, then focus it so the
// user can review or adjust before pressing Enter.
export function handoffToAgent(sessionId: string, prompt: string) {
  const prefix = mainComposerEmpty() ? '' : '\n';
  writeMainComposer(`${prefix}${prompt}`, false, sessionId);
  focusMainComposer();
}

// Stamp discrete width tiers on [data-scm] from one ResizeObserver instead of CSS @container queries:
// WebKit re-runs interleaved container-query style and layout across the entire subtree on every 1px drag step.
export function observeScmWidthTiers(el: HTMLElement): () => void {
  if (typeof ResizeObserver === 'undefined') return () => {};
  let metrics: { rem: number; padX: number } | undefined;
  let lastWidth = 0;
  const readMetrics = () => {
    const rem = Number.parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
    const sample = el.querySelector<HTMLElement>('[data-section]') ?? (el.firstElementChild as HTMLElement | null);
    let padX = 0;
    if (sample) {
      const style = getComputedStyle(sample);
      padX = (Number.parseFloat(style.paddingLeft) || 0) + (Number.parseFloat(style.paddingRight) || 0);
    }
    return (metrics = { rem, padX });
  };
  const toggle = (name: string, on: boolean) => { if (el.hasAttribute(name) !== on) el.toggleAttribute(name, on); };
  const apply = (outerWidth: number) => {
    if (outerWidth <= 0) return;
    lastWidth = outerWidth;
    const { rem, padX } = metrics ?? readMetrics();
    const innerRem = Math.max(0, outerWidth - padX) / rem;
    toggle('data-scm-xs', innerRem < 12.5);
    toggle('data-scm-narrow', innerRem < 15);
    toggle('data-scm-compact', innerRem < 16);
    toggle('data-scm-no-dir', innerRem < 24);
  };
  const invalidate = () => {
    metrics = undefined;
    if (lastWidth > 0) apply(lastWidth);
  };
  const observer = new ResizeObserver(entries => apply(entries[0]?.contentRect.width ?? el.clientWidth));
  observer.observe(el);
  const shell = el.closest('.acp-shell');
  const styleWatch = typeof MutationObserver !== 'undefined' ? new MutationObserver(invalidate) : null;
  if (styleWatch) {
    styleWatch.observe(document.documentElement, { attributes: true, attributeFilter: ['style', 'class'] });
    if (shell) styleWatch.observe(shell, { attributes: true, attributeFilter: ['data-density', 'data-narrow', 'style', 'class'] });
  }
  return () => {
    observer.disconnect();
    styleWatch?.disconnect();
  };
}
