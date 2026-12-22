import type { ReactNode } from 'react';
import type { SessionSummary } from '@acpira/shared/transcript';
import type { RowIndent } from '../ui/StateMark';
import { CHUNK_ROWS, LEAD_ROWS, MorePageFold, RowChunk } from './SessionListMotion';
import { MORE_PAGE, MoreRow } from './SessionListSections';
import { cutBranches, groupForkBranches, hasAnyBranchLink, type ForkGroup } from './forkBranches';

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
  liveKeep: number;
  needsAttention: (s: SessionSummary) => boolean;
  isLive: (s: SessionSummary) => boolean;
  nameOf: (id: string) => string;
  stepMore: (key: string, total: number) => void;
  renderItem: (s: SessionSummary, inCategory: boolean, branchChild?: boolean) => ReactNode;
}

// How many visible list rows a ForkGroup currently occupies (used to keep RowChunk placeholders exact)
function visibleRowCount(g: ForkGroup, opts: Pick<GroupedCutOptions, 'activeId' | 'editingId' | 'more' | 'needsAttention'>): number {
  if (!g.branches.length) return 1;
  const bExtra = opts.more.get(`branch:${g.root.id}`) ?? 0;
  const { head, rest, late, shown } = cutBranches(g.branches, opts.activeId, bExtra, opts.needsAttention, opts.editingId);
  return 1 + head.length + shown + late.length + (rest.length > 0 ? 1 : 0);
}

// Render one root session and its single-level sub-branches on `.branch-tree.fork-tree`, reusing MoreRow at the trunk tail.
// All visible branch rows live in one flat keyed array so reordering across head/revealed/late never remounts inputs.
export function renderForkGroup(g: ForkGroup, inCategory: boolean, opts: GroupedCutOptions): ReactNode {
  const { indent, activeId, editingId, more, needsAttention, nameOf, stepMore, renderItem } = opts;
  if (!g.branches.length) return renderItem(g.root, inCategory);
  const bKey = `branch:${g.root.id}`;
  const bExtra = more.get(bKey) ?? 0;
  const { head, rest, late, shown } = cutBranches(g.branches, activeId, bExtra, needsAttention, editingId);
  const treeIndent = indent === 'nested' ? 'nested' : indent === 'project' || indent === 'category' ? 'project' : 'none';
  const visible = [...head, ...rest.slice(0, shown), ...late];
  return (
    <ul key={g.root.id} className="branch-tree fork-tree" data-indent={treeIndent}>
      <li>
        {renderItem(g.root, inCategory)}
        <ul>
          {visible.map(s => <li key={s.id}>{renderItem(s, inCategory, true)}</li>)}
          {rest.length > 0 && (
            <li key="more">
              <MoreRow group={bKey} branchChild open={shown >= rest.length} rest={rest} offset={shown} nameOf={nameOf} onToggle={() => stepMore(bKey, rest.length)} />
            </li>
          )}
        </ul>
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
