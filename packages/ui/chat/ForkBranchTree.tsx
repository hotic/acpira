import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import type { SessionSummary } from '@acpira/shared/transcript';
import { t } from '../i18n';
import { setWebviewState, webviewState } from '../vscodeApi';
import { Collapsible } from '../ui/Collapsible';
import type { Mark, RowIndent } from '../ui/StateMark';
import { CHUNK_ROWS, Fold, LEAD_ROWS, MorePageFold, RowChunk } from './SessionListMotion';
import { MORE_PAGE, MoreRow } from './SessionListSections';
import { aggregate } from './SessionRows';
import { cutBranches, groupForkBranches, hasAnyBranchLink, type ForkGroup } from './forkBranches';

// Persisted root IDs whose single-level fork branch groups are manually folded closed
const FOLDED_BRANCHES_KEY = 'acpira.foldedBranches';
const FRESH_BRANCH_MS = 480;

function storedFoldedBranches(): Set<string> {
  const raw = webviewState(FOLDED_BRANCHES_KEY);
  return Array.isArray(raw) ? new Set(raw.filter((x): x is string => typeof x === 'string')) : new Set();
}

// Per-window branch fold state (persisted across reloads) + one-shot reveal tracking for newly spawned sub-branches.
// Restored history sessions present on first non-empty mount never trigger NewBranchReveal.
export function useForkBranchState(sessions: readonly SessionSummary[], activeId?: string, editingId?: string) {
  const [foldedBranches, setFoldedBranches] = useState<Set<string>>(storedFoldedBranches);
  const toggleBranchFold = useCallback((rootId: string) => {
    setFoldedBranches(prev => {
      const next = new Set(prev);
      if (next.has(rootId)) next.delete(rootId);
      else next.add(rootId);
      setWebviewState(FOLDED_BRANCHES_KEY, [...next]);
      return next;
    });
  }, []);
  const unfoldBranchRoot = useCallback((rootId: string) => {
    setFoldedBranches(prev => {
      if (!prev.has(rootId)) return prev;
      const next = new Set(prev);
      next.delete(rootId);
      setWebviewState(FOLDED_BRANCHES_KEY, [...next]);
      return next;
    });
  }, []);
  const seenSessionsRef = useRef<Set<string> | null>(null);
  const [freshBranches, setFreshBranches] = useState<Set<string>>(() => new Set());
  const freshTimers = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());
  useEffect(() => () => { for (const timer of freshTimers.current.values()) clearTimeout(timer); }, []);
  useEffect(() => {
    if (!sessions.length) return;
    const seen = seenSessionsRef.current;
    if (!seen) {
      seenSessionsRef.current = new Set(sessions.map(s => s.id));
      return;
    }
    const added: SessionSummary[] = [];
    for (const s of sessions) {
      if (!seen.has(s.id)) {
        seen.add(s.id);
        if (s.branchOf) added.push(s);
      }
    }
    if (!added.length) return;
    for (const s of added) {
      if (s.branchOf) unfoldBranchRoot(s.branchOf);
    }
    setFreshBranches(prev => {
      const next = new Set(prev);
      for (const s of added) next.add(s.id);
      return next;
    });
    for (const s of added) {
      const prevTimer = freshTimers.current.get(s.id);
      if (prevTimer !== undefined) clearTimeout(prevTimer);
      freshTimers.current.set(s.id, setTimeout(() => {
        freshTimers.current.delete(s.id);
        setFreshBranches(prev => {
          if (!prev.has(s.id)) return prev;
          const next = new Set(prev);
          next.delete(s.id);
          return next;
        });
      }, FRESH_BRANCH_MS));
    }
  }, [sessions, unfoldBranchRoot]);
  // Unfold a folded root automatically when navigation switches into one of its hidden sub-branches (or renames one).
  const prevActiveIdRef = useRef<string | undefined>(activeId);
  useEffect(() => {
    if (prevActiveIdRef.current === activeId) return;
    prevActiveIdRef.current = activeId;
    if (!activeId) return;
    const active = sessions.find(s => s.id === activeId);
    if (active?.branchOf) unfoldBranchRoot(active.branchOf);
  }, [activeId, sessions, unfoldBranchRoot]);
  useEffect(() => {
    if (!editingId) return;
    const target = sessions.find(s => s.id === editingId);
    if (target?.branchOf) unfoldBranchRoot(target.branchOf);
  }, [editingId, sessions, unfoldBranchRoot]);
  return { foldedBranches, freshBranches, toggleBranchFold };
}

export interface BranchRootMeta {
  count: number;
  folded: boolean;
  state?: Mark;
}

export interface GroupedCutOptions {
  key: string;
  list: SessionSummary[];
  indent?: RowIndent;
  desktop: boolean;
  per: number;
  activeId?: string;
  editingId?: string;
  keepSession?: (s: SessionSummary) => boolean;
  projectOf?: (cwd: string) => string;
  more: Map<string, number>;
  closingMore: Map<string, number>;
  foldedBranches?: ReadonlySet<string>;
  freshBranches?: ReadonlySet<string>;
  toggleBranchFold?: (rootId: string) => void;
  liveKeep: number;
  needsAttention: (s: SessionSummary) => boolean;
  isLive: (s: SessionSummary) => boolean;
  nameOf: (id: string) => string;
  stepMore: (key: string, total: number) => void;
  renderItem: (s: SessionSummary, inCategory: boolean, branchChild?: boolean, branchRoot?: BranchRootMeta) => ReactNode;
}

// Smooth height + subtle slide-in reveal when a brand-new sub-branch is spawned into an open tree.
// Restored history sessions never pass `fresh: true`, keeping initial mount instantaneous.
function NewBranchReveal({ fresh, children }: { fresh: boolean; children: ReactNode }) {
  const instant = !fresh || typeof requestAnimationFrame !== 'function' || typeof matchMedia !== 'function'
    || matchMedia('(prefers-reduced-motion: reduce)').matches;
  const [open, setOpen] = useState(instant);
  useEffect(() => {
    if (instant || open) return;
    const raf = requestAnimationFrame(() => setOpen(true));
    return () => cancelAnimationFrame(raf);
  }, [instant, open]);
  if (instant) return <>{children}</>;
  return (
    <Collapsible.Section open={open}>
      <div className="transition-transform duration-(--dur-open) ease-out" style={{ transform: open ? 'translateY(0)' : 'translateY(-4px)' }}>
        {children}
      </div>
    </Collapsible.Section>
  );
}

// How many visible list rows a ForkGroup currently occupies (used to keep RowChunk placeholders exact)
function visibleRowCount(g: ForkGroup, opts: Pick<GroupedCutOptions, 'activeId' | 'editingId' | 'more' | 'needsAttention' | 'foldedBranches'>): number {
  if (!g.branches.length || opts.foldedBranches?.has(g.root.id)) return 1;
  const bExtra = opts.more.get(`branch:${g.root.id}`) ?? 0;
  const { head, rest, late, shown } = cutBranches(g.branches, opts.activeId, bExtra, opts.needsAttention, opts.editingId);
  return 1 + head.length + shown + late.length + (rest.length > 0 ? 1 : 0);
}

// Render one root session and its single-level sub-branches on `.branch-tree.fork-tree`:
// - Variant A root mark morphs into a fold chevron on hover; folded roots show a trailing `⑂ N` chip + rollup state.
// - One continuous 2px vertical rail (`.fork-tree-body::before`) spans the whole body without inter-row 1px seams
//   and doubles as a clickable fold rail (`.fork-rail-hit`) so long trees can be folded from anywhere along the trunk.
// - Whole-tree collapse uses `<Fold>`, inner "more" pages reuse `<MorePageFold>`, and newly spawned branches animate in.
export function renderForkGroup(g: ForkGroup, inCategory: boolean, opts: GroupedCutOptions): ReactNode {
  const { indent, activeId, editingId, more, closingMore, foldedBranches, freshBranches, toggleBranchFold, needsAttention, nameOf, stepMore, renderItem } = opts;
  if (!g.branches.length) return renderItem(g.root, inCategory);
  const bKey = `branch:${g.root.id}`;
  const bExtra = more.get(bKey) ?? 0;
  const { head, rest, late, shown } = cutBranches(g.branches, activeId, bExtra, needsAttention, editingId);
  const folded = !!foldedBranches?.has(g.root.id);
  const treeIndent = indent === 'nested' ? 'nested' : indent === 'project' || indent === 'category' ? 'project' : 'none';
  const activePages = Math.ceil(shown / MORE_PAGE);
  const mountedPages = Math.min(Math.ceil(rest.length / MORE_PAGE), Math.max(activePages, closingMore.get(bKey) ?? 0));
  const rootMeta: BranchRootMeta = {
    count: g.branches.length,
    folded,
    state: folded ? aggregate(g.all, 0) : undefined,
  };
  const drawBranch = (s: SessionSummary) => (
    <li key={s.id}>
      <NewBranchReveal fresh={!!freshBranches?.has(s.id)}>
        {renderItem(s, inCategory, true)}
      </NewBranchReveal>
    </li>
  );
  return (
    <ul key={g.root.id} className="branch-tree fork-tree" data-indent={treeIndent}>
      <li>
        {renderItem(g.root, inCategory, false, rootMeta)}
        <Fold open={!folded}>
          {() => (
            <ul className="fork-tree-body flex flex-col">
              {toggleBranchFold && (
                <button
                  type="button"
                  data-branch-rail={g.root.id}
                  aria-label={t('session.showLess')}
                  title={t('session.showLess')}
                  className="fork-rail-hit"
                  onClick={() => toggleBranchFold(g.root.id)}
                />
              )}
              {head.map(drawBranch)}
              {Array.from({ length: mountedPages }, (_, i) => {
                const part = rest.slice(i * MORE_PAGE, (i + 1) * MORE_PAGE);
                return (
                  <li key={`bfold:${i}`}>
                    <MorePageFold open={i < activePages}>
                      {() => part.map(s => (
                        <NewBranchReveal key={s.id} fresh={!!freshBranches?.has(s.id)}>
                          {renderItem(s, inCategory, true)}
                        </NewBranchReveal>
                      ))}
                    </MorePageFold>
                  </li>
                );
              })}
              {late.map(drawBranch)}
              {rest.length > 0 && (
                <li key="more">
                  <MoreRow group={bKey} branchChild open={shown >= rest.length} rest={rest} offset={shown} nameOf={nameOf} onToggle={() => stepMore(bKey, rest.length)} />
                </li>
              )}
            </ul>
          )}
        </Fold>
      </li>
    </ul>
  );
}

// Chunk a long run of ForkGroups with RowChunk so large projects and flat lists keep lazy mounting
function renderTreeChunks(groups: readonly ForkGroup[], run: string, inCategory: boolean, opts: GroupedCutOptions): ReactNode[] {
  const draw = (g: ForkGroup) => renderForkGroup(g, inCategory, opts);
  const counts = groups.map(g => visibleRowCount(g, opts));
  const totalRows = counts.reduce((sum, n) => sum + n, 0);
  if (totalRows <= LEAD_ROWS + CHUNK_ROWS) return groups.map(draw);

  const out: ReactNode[] = [];
  let idx = 0;
  let leadRows = 0;
  while (idx < groups.length && (leadRows === 0 || leadRows + counts[idx]! <= LEAD_ROWS)) {
    out.push(draw(groups[idx]!));
    leadRows += counts[idx]!;
    idx++;
  }

  let chunkIndex = 0;
  while (idx < groups.length) {
    const part: ForkGroup[] = [];
    let partRows = 0;
    while (idx < groups.length && (partRows === 0 || partRows + counts[idx]! <= CHUNK_ROWS)) {
      part.push(groups[idx]!);
      partRows += counts[idx]!;
      idx++;
    }
    const keep = !!opts.keepSession && part.some(g => g.all.some(opts.keepSession!));
    out.push(
      <RowChunk key={`${run}:${chunkIndex}`} count={partRows} first={chunkIndex === 0} keep={keep}>
        {() => part.map(draw)}
      </RowChunk>,
    );
    chunkIndex++;
  }
  return out;
}

// Render a flat (time / agent / ungrouped) bucket with single-level fork trees when any valid root-branch link exists;
// returns undefined when no tree link formed so callers fall back directly to plain `rowsOf()`.
export function renderFlatForkGroups(opts: GroupedCutOptions): ReactNode[] | undefined {
  if (!opts.list.some(s => s.branchOf)) return undefined;
  const groups = groupForkBranches(opts.list, { projectOf: opts.projectOf });
  if (!hasAnyBranchLink(groups)) return undefined;
  return renderTreeChunks(groups, `flat:${opts.key}`, false, opts);
}

// Whole-tree outer cut: roots and their sub-branches stay together across the project/category MoreRow.
// Returns undefined when no valid branch link exists so callers stay on the plain row path without extra overhead.
export function renderGroupedCut(opts: GroupedCutOptions): ReactNode[] | undefined {
  const { key, list, indent, desktop, per, activeId, more, closingMore, liveKeep, needsAttention, isLive, nameOf, stepMore, projectOf } = opts;
  const groups = groupForkBranches(list, { projectOf });
  if (!hasAnyBranchLink(groups)) return undefined;
  const inCategory = indent === 'category' || indent === 'nested';
  const cut = desktop && per ? per : groups.length;
  const extra = more.get(key) ?? 0;
  const beyond = groups.slice(cut + extra);
  const groupNeedsAttention = (g: ForkGroup) => g.all.some(needsAttention);
  const groupIsLive = (g: ForkGroup) => g.all.some(isLive) && !groupNeedsAttention(g);
  const live = beyond.filter(groupIsLive);
  const kept = new Set(beyond.filter(groupNeedsAttention));
  if (live.length <= liveKeep) for (const g of live) kept.add(g);
  const active = beyond.find(g => g.all.some(s => s.id === activeId));
  if (active) kept.add(active);
  const late = beyond.filter(g => kept.has(g));
  const restGroups = late.length ? groups.slice(cut).filter(g => !kept.has(g)) : groups.slice(cut);
  const shown = Math.min(extra, restGroups.length);
  const activePages = Math.ceil(shown / MORE_PAGE);
  const mountedPages = Math.min(Math.ceil(restGroups.length / MORE_PAGE), Math.max(activePages, closingMore.get(key) ?? 0));
  const restHidden = restGroups.slice(shown).flatMap(g => g.all);
  const draw = (g: ForkGroup) => renderForkGroup(g, inCategory, opts);
  const foldPages: ReactNode[] = [];
  for (let i = 0; i < mountedPages; i++) {
    const part = restGroups.slice(i * MORE_PAGE, (i + 1) * MORE_PAGE);
    foldPages.push(
      <MorePageFold key={`fold:${i}`} open={i < activePages}>
        {() => part.map(draw)}
      </MorePageFold>,
    );
  }
  return [
    ...renderTreeChunks(groups.slice(0, cut), `cut:${key}`, inCategory, opts),
    ...foldPages,
    ...late.map(draw),
    restGroups.length > 0 && <MoreRow key="more" group={key} indent={indent} open={shown >= restGroups.length} rest={restHidden} nameOf={nameOf} onToggle={() => stepMore(key, restGroups.length)} />,
  ];
}
