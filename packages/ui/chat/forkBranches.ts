import { parseRemoteFolder } from '@acpira/shared/remote';
import type { SessionSummary } from '@acpira/shared/transcript';
import { t } from '../i18n';

// Default number of sub-branches shown directly under a root session before folding the rest into a branch MoreRow
export const BRANCH_CAP = 2;

export interface ForkGroup {
  root: SessionSummary;
  branches: SessionSummary[];
  // All sessions in this tree (root first, then branches) for aggregate state / marks and flat navigation
  all: SessionSummary[];
}

export interface GroupForkOptions {
  // Normalize a session's folder to its project key so cross-project active sessions never attach under another project's root
  projectOf?: (cwd: string) => string;
}

// Strip repeated leading fork prefixes ("Fork: ", "分支：", etc.) when a branch is already visually nested under its root
export function stripForkPrefix(title: string): string {
  const localized = t('session.forkTitle', { title: '' }).trim();
  let out = title.trim();
  for (let i = 0; i < 4; i++) {
    const before = out;
    if (localized && out.startsWith(localized)) {
      out = out.slice(localized.length).trimStart();
    }
    out = out.replace(/^(?:Fork:\s*|分支[:：]\s*|フォーク[:：]\s*|포크[:：]\s*|Bifurcación:\s*|Abzweigung:\s*|Bifurcation\s*:\s*|Ответвление:\s*)/i, '').trimStart();
    if (out === before) break;
  }
  return out || title;
}

// An ordinary fork can move between engines. Only an engine that owns both records can subscribe
// to the child alongside its parent, even when a local-run SSH fork shares the exact same cwd.
export function canFloatBranch(child: SessionSummary, parent?: SessionSummary): boolean {
  if (!parent || !!child.remoteRun !== !!parent.remoteRun) return false;
  if (!child.remoteRun) return true;
  const alias = parseRemoteFolder(child.cwd)?.alias;
  return !!child.remoteSideChat && !!parent.remoteSideChat && !!alias && alias === parseRemoteFolder(parent.cwd)?.alias;
}

// Whether `child` and `parent` sit in the same scope boundary (project, category, archive, pin state) and may form a branch link
function sameBranchScope(child: SessionSummary, parent: SessionSummary, projectOf?: (cwd: string) => string): boolean {
  if (!!child.pinned !== !!parent.pinned) return false;
  if (!!child.archived !== !!parent.archived) return false;
  if ((child.category ?? '') !== (parent.category ?? '')) return false;
  if (projectOf && projectOf(child.cwd) !== projectOf(parent.cwd)) return false;
  return true;
}

// True when `session` still attaches to a live ancestor in `list` within the same scope boundary.
// Once the root is deleted, archived, or moved out of scope, an orphaned branch behaves as an independent top-level session.
export function hasLiveBranchRoot(
  session: SessionSummary | undefined,
  list: readonly SessionSummary[],
  projectOf?: (cwd: string) => string,
): boolean {
  if (!session?.branchOf) return false;
  const byId = new Map(list.map(s => [s.id, s]));
  const seen = new Set([session.id]);
  let cur: string | undefined = session.branchOf;
  while (cur) {
    if (seen.has(cur)) return false;
    seen.add(cur);
    const parent = byId.get(cur);
    if (!parent || !sameBranchScope(session, parent, projectOf)) return false;
    if (!parent.branchOf) return true;
    cur = parent.branchOf;
  }
  return false;
}

// Group a bucket's ordered sessions into a single-level forest: sessions with `branchOf` attach under their topmost
// visible ancestor in the same bucket and scope (at most 1 level deep). Orphans (root deleted, archived, pinned, or in
// another project/category) remain ordinary top-level entries. Each tree keeps the rank of its earliest member in `list`.
export function groupForkBranches(list: readonly SessionSummary[], options?: GroupForkOptions): ForkGroup[] {
  if (!list.some(s => s.branchOf)) {
    return list.map(root => ({ root, branches: [], all: [root] }));
  }
  const projectOf = options?.projectOf;
  const byId = new Map(list.map(s => [s.id, s]));
  const rank = new Map(list.map((s, i) => [s.id, i]));
  const children = new Map<string, SessionSummary[]>();
  const roots: SessionSummary[] = [];

  const visibleRoot = (s: SessionSummary): string | undefined => {
    const seen = new Set([s.id]);
    let cur = s.branchOf;
    let top: string | undefined;
    while (cur) {
      const parent = byId.get(cur);
      if (!parent || !sameBranchScope(s, parent, projectOf)) break;
      if (seen.has(cur)) return undefined;
      seen.add(cur);
      top = cur;
      cur = parent.branchOf;
    }
    return top;
  };

  for (const s of list) {
    const rootId = visibleRoot(s);
    if (rootId) {
      const bucket = children.get(rootId);
      if (bucket) bucket.push(s);
      else children.set(rootId, [s]);
    } else {
      roots.push(s);
    }
  }

  return roots
    .map(root => {
      const branches = children.get(root.id) ?? [];
      const all = branches.length ? [root, ...branches] : [root];
      const first = Math.min(...all.map(s => rank.get(s.id) ?? Infinity));
      return { group: { root, branches, all }, first };
    })
    .sort((a, b) => a.first - b.first)
    .map(x => x.group);
}

// True when grouping actually attached at least one sub-branch to a visible root
export function hasAnyBranchLink(groups: readonly ForkGroup[]): boolean {
  return groups.some(g => g.branches.length > 0);
}

// Visual top-to-bottom order matching rendered ForkGroups (for keyboard navigation)
export function flattenForkGroups(groups: readonly ForkGroup[]): SessionSummary[] {
  return groups.flatMap(g => g.all);
}

// Partition a root's sub-branches into always-visible head (`BRANCH_CAP`), late active/attention/editing keep-outs, and
// folded `rest`. Plain working/background branches do not bypass `BRANCH_CAP`; their state rolls up onto the branch MoreRow.
export function cutBranches(
  branches: readonly SessionSummary[],
  activeId: string | undefined,
  extra: number,
  needsAttention: (s: SessionSummary) => boolean,
  keepId?: string,
): { head: SessionSummary[]; rest: SessionSummary[]; late: SessionSummary[]; shown: number } {
  const cut = Math.min(BRANCH_CAP, branches.length);
  const beyond = branches.slice(cut + extra);
  const kept = new Set(beyond.filter(needsAttention));
  const active = beyond.find(s => s.id === activeId);
  if (active) kept.add(active);
  const keptEditing = keepId ? beyond.find(s => s.id === keepId) : undefined;
  if (keptEditing) kept.add(keptEditing);
  const late = beyond.filter(s => kept.has(s));
  const rest = late.length ? branches.slice(cut).filter(s => !kept.has(s)) : branches.slice(cut);
  const shown = Math.min(extra, rest.length);
  return { head: branches.slice(0, cut), rest, late, shown };
}
