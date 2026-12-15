import { memo, useEffect, useMemo, useState, type CSSProperties, type ReactNode } from 'react';
import type { GitMark, ScmChange, ScmCommit, ScmMark, ScmRepo } from '@acpira/shared/protocol';
import { FileDiff, FileText, LoaderCircle } from 'lucide-react';
import { t } from '../i18n';
import { IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { Collapsible, LazyPanelContext } from '../ui/Collapsible';
import { Row } from '../ui/Row';
import { TREE_ROW } from './FileTree';
import { useNearBlocks } from './nearBlocks';
import { FileGlyph, MARK_TEXT, dirOf, nameOf } from './files';
import { GRAPH_MAX_LANES, layoutCommitGraph, type CommitGraphRow, type LaneSegment } from './scmGraphLayout';
import type { CommitReviewRef } from './store';

// Lane 0 aligns its centre with the explorer's leading icon centre (pl-0.5 + 5px = 7px from --tree-lead); compact
// 10px steps keep multi-branch rails tidy without pushing commit subjects off to the right.
const LANE_START = 5;
const LANE_STEP = 10;
// Every commit node (regular, merge, hollow) shares one exact outer diameter so the graph reads as one uniform rhythm.
const NODE_SIZE = 7;
const GRAPH_VIEW_H = 24;
const GRAPH_MID_Y = 12;
// Chunk the commit list near the scroller viewport so off-screen rows and SVGs stay unmounted during sidebar drags.
const COMMIT_BLOCK = 16;

// Keep aligned with Scm.tsx CHANGE_END and PRESS
const CHANGE_END = 'flex w-ctl shrink-0 items-center justify-center';
const PRESS = 'enabled:active:scale-[0.95] transition-[color,background-color,border-color,transform] duration-(--dur)';
// Stack resting time and hover commit-diff action in one cell so hovering never shifts refs or commit subjects.
// Reveal on hover or keyboard focus-visible only (not focus-within, which stays lit after a click expands the row).
const TAIL_STACK = "grid [grid-template-areas:'x'] items-center *:[grid-area:x]";
const TAIL_HIDE = 'transition-opacity duration-150 group-hover/commit:pointer-events-none group-hover/commit:opacity-0 group-focus-visible/commit:pointer-events-none group-focus-visible/commit:opacity-0 has-[+*>:focus-visible]:pointer-events-none has-[+*>:focus-visible]:opacity-0';
const TAIL_SHOW = 'pointer-events-none opacity-0 transition-opacity duration-150 group-hover/commit:pointer-events-auto group-hover/commit:opacity-100 group-focus-visible/commit:pointer-events-auto group-focus-visible/commit:opacity-100 has-[>:focus-visible]:pointer-events-auto has-[>:focus-visible]:opacity-100';

const laneColor = (index: number) => `var(--graph-${index})`;
const laneX = (lane: number) => LANE_START + Math.min(lane, GRAPH_MAX_LANES - 1) * LANE_STEP;
const graphWidth = (lanes: number) => LANE_START * 2 + Math.max(0, Math.min(lanes, GRAPH_MAX_LANES) - 1) * LANE_STEP;

const tone = (mark: ScmMark): GitMark => (mark === 'R' ? 'A' : mark === 'C' ? 'D' : mark);

// Render the multi-lane bezier paths for one commit row. Using preserveAspectRatio="none" with non-scaling-stroke
// keeps vertical rails flush across compact, default and airy row heights without gaps, while the node dot stays circular.
function GraphCell({ row, width, hollow, active }: { row: CommitGraphRow; width: number; hollow: boolean; active: boolean }) {
  const cx = laneX(row.lane);
  const stroke = laneColor(row.color);
  const dotStyle: CSSProperties = {
    left: cx,
    width: NODE_SIZE,
    height: NODE_SIZE,
    // Centre via negative half-size margins instead of CSS translate(-50%, -50%) so idle commit dots avoid a transform RenderLayer.
    marginLeft: -NODE_SIZE / 2,
    marginTop: -NODE_SIZE / 2,
    borderColor: stroke,
    borderWidth: hollow ? 1.5 : 0,
    borderStyle: hollow ? 'solid' : 'none',
    backgroundColor: hollow ? 'var(--panel-bg)' : stroke,
    boxShadow: '0 0 0 1.5px var(--panel-bg)',
  };
  return (
    <span aria-hidden className="relative shrink-0 self-stretch" style={{ width }}>
      <svg className="block size-full overflow-visible" viewBox={`0 0 ${width} ${GRAPH_VIEW_H}`} preserveAspectRatio="none">
        {row.passThrough.map(seg => {
          const x = laneX(seg.lane);
          return <line key={`p:${seg.lane}`} x1={x} y1={0} x2={x} y2={GRAPH_VIEW_H} stroke={laneColor(seg.color)} strokeWidth={1.5} vectorEffect="non-scaling-stroke" />;
        })}
        {row.inStraight && (
          <line x1={cx} y1={0} x2={cx} y2={GRAPH_MID_Y} stroke={stroke} strokeWidth={1.5} vectorEffect="non-scaling-stroke" />
        )}
        {row.mergeIn.map((curve, idx) => {
          const x1 = laneX(curve.from);
          const x2 = laneX(curve.to);
          return (
            <path key={`mi:${idx}`} d={`M ${x1} 0 C ${x1} 6, ${x2} 6, ${x2} ${GRAPH_MID_Y}`}
              fill="none" stroke={laneColor(curve.color)} strokeWidth={1.5} strokeLinecap="round" vectorEffect="non-scaling-stroke" />
          );
        })}
        {row.outEdges.map((edge, idx) => {
          const x1 = laneX(edge.from);
          const x2 = laneX(edge.to);
          if (x1 === x2) {
            return <line key={`oe:${idx}`} x1={x1} y1={GRAPH_MID_Y} x2={x2} y2={GRAPH_VIEW_H} stroke={laneColor(edge.color)} strokeWidth={1.5} vectorEffect="non-scaling-stroke" />;
          }
          return (
            <path key={`oe:${idx}`} d={`M ${x1} ${GRAPH_MID_Y} C ${x1} 18, ${x2} 18, ${x2} ${GRAPH_VIEW_H}`}
              fill="none" stroke={laneColor(edge.color)} strokeWidth={1.5} strokeLinecap="round" vectorEffect="non-scaling-stroke" />
          );
        })}
      </svg>
      <span
        style={dotStyle}
        className={cn(
          'pointer-events-none absolute top-1/2 rounded-full transition-transform',
          active && 'scale-110',
        )}
      />
    </span>
  );
}

// Continue active lane rails behind an expanded commit's file rows so the graph stays unbroken
function GraphRails({ lanes, width, fadeEnd }: { lanes: LaneSegment[]; width: number; fadeEnd?: boolean }) {
  if (!lanes.length) return null;
  return (
    <span aria-hidden className={cn('pointer-events-none absolute inset-y-0 left-0.5 z-1', fadeEnd && 'opacity-50')} style={{ width }}>
      <svg className="block size-full overflow-visible" viewBox={`0 0 ${width} ${GRAPH_VIEW_H}`} preserveAspectRatio="none">
        {lanes.map(seg => {
          const x = laneX(seg.lane);
          return <line key={seg.lane} x1={x} y1={0} x2={x} y2={GRAPH_VIEW_H} stroke={laneColor(seg.color)} strokeWidth={1.5} vectorEffect="non-scaling-stroke" />;
        })}
      </svg>
    </span>
  );
}

// Keep the commit body clip, GraphRails SVG and Collapsible grid unmounted on collapsed rows until expanded,
// releasing them after the close transition finishes so idle commit graphs allocate no hidden RenderLayers or SVGs.
const COMMIT_CLOSE_RELEASE_MS = 420;
function CommitBody({ open, lanes, width, fadeEnd, children }: {
  open: boolean; lanes: LaneSegment[]; width: number; fadeEnd: boolean; children: ReactNode;
}) {
  const [mounted, setMounted] = useState(open);
  const [shown, setShown] = useState(open);
  if (open && !mounted) setMounted(true);
  useEffect(() => {
    if (open) {
      if (shown) return;
      if (typeof requestAnimationFrame !== 'function') { setShown(true); return; }
      let inner = 0;
      const outer = requestAnimationFrame(() => { inner = requestAnimationFrame(() => setShown(true)); });
      return () => { cancelAnimationFrame(outer); cancelAnimationFrame(inner); };
    }
    if (shown) setShown(false);
    if (!mounted) return;
    const timer = setTimeout(() => setMounted(false), COMMIT_CLOSE_RELEASE_MS);
    return () => clearTimeout(timer);
  }, [open, mounted, shown]);
  if (!mounted) return null;
  return (
    <div className="relative overflow-hidden">
      <GraphRails lanes={lanes} width={width} fadeEnd={fadeEnd} />
      <Collapsible.Section open={shown}>{children}</Collapsible.Section>
    </div>
  );
}

// Sort refs so the current branch shows first, followed by local branches, upstream/remotes, and tags
function orderRefs(refs: readonly string[] | undefined, repo: ScmRepo): string[] {
  if (!refs?.length) return [];
  const head = repo.branch;
  const upstream = repo.upstream;
  return [...refs].sort((a, b) => {
    const rank = (r: string) => (r === head ? 0 : r === upstream ? 1 : r.includes('/') ? 2 : 1);
    return rank(a) - rank(b);
  });
}

export interface CommitHistoryListProps {
  commits: readonly ScmCommit[];
  repo: ScmRepo;
  side?: { local: Set<string>; incoming: Set<string> };
  expandedCommits: ReadonlySet<string>;
  commitFiles: ReadonlyMap<string, ScmChange[]>;
  memoryCommitFiles: ReadonlyMap<string, ScmChange[]>;
  loadingCommits: ReadonlySet<string>;
  activeCommit?: { repo: string; hash: string; file?: string };
  ctxKey?: string;
  ago: (at: number) => string;
  fullDate?: (at: number) => string;
  onToggleCommit: (c: ScmCommit) => void;
  onOpenCommitFile: (c: ScmCommit, f: ScmChange) => void;
  onOpenCommitReview?: (commit: CommitReviewRef) => void;
  onOpenWorkFile: (relPath: string) => void;
  onFileContextMenu: (key: string, c: ScmCommit, f: ScmChange) => void;
}

export const CommitHistoryList = memo(function CommitHistoryList({
  commits,
  repo,
  side,
  expandedCommits,
  commitFiles,
  memoryCommitFiles,
  loadingCommits,
  activeCommit,
  ctxKey,
  ago,
  fullDate,
  onToggleCommit,
  onOpenCommitFile,
  onOpenCommitReview,
  onOpenWorkFile,
  onFileContextMenu,
}: CommitHistoryListProps) {
  const layout = useMemo(() => layoutCommitGraph(commits), [commits]);
  const width = graphWidth(layout.lanes);
  // Pre-format timestamps once and size the column to the widest monospaced entry so refs and times form straight edges
  const { times, timeCh } = useMemo(() => {
    const formatted = commits.map(c => ago(c.time));
    let max = 5;
    for (const s of formatted) if (s.length > max) max = s.length;
    return { times: formatted, timeCh: max };
  }, [commits, ago]);
  const timeStyle: CSSProperties = useMemo(() => ({ width: `${timeCh}ch` }), [timeCh]);
  // Align expanded file rows directly under the commit subject text (pl-0.5 + graph width + gap-1.5)
  const fileLead: CSSProperties = useMemo(() => ({ paddingLeft: `${2 + width + 6}px` }), [width]);
  const { near, watch } = useNearBlocks('[data-scm-graph]', 2, true);
  const [focusBlock, setFocusBlock] = useState<number>();
  const activeBlock = useMemo(() => {
    if (!activeCommit || activeCommit.repo !== repo.dir) return -1;
    const idx = commits.findIndex(c => c.hash === activeCommit.hash);
    return idx >= 0 ? Math.floor(idx / COMMIT_BLOCK) : -1;
  }, [activeCommit, repo.dir, commits]);
  const menuBlock = useMemo(() => {
    if (!ctxKey?.startsWith('commitFile:')) return -1;
    const hash = ctxKey.slice('commitFile:'.length, ctxKey.indexOf(':', 'commitFile:'.length));
    const idx = commits.findIndex(c => c.hash === hash);
    return idx >= 0 ? Math.floor(idx / COMMIT_BLOCK) : -1;
  }, [ctxKey, commits]);
  // Keep blocks containing expanded commits mounted so their taller file lists never collapse into 1-row placeholders.
  const expandedBlocks = useMemo(() => {
    const out = new Set<number>();
    if (!expandedCommits.size) return out;
    for (let i = 0; i < commits.length; i++) {
      if (expandedCommits.has(commits[i]!.hash)) out.add(Math.floor(i / COMMIT_BLOCK));
    }
    return out;
  }, [commits, expandedCommits]);

  const renderCommit = (i: number) => {
    const c = commits[i]!;
    const row = layout.rows[i]!;
    const incoming = !!side?.incoming.has(c.hash);
    const local = !!side?.local.has(c.hash);
    const cacheKey = `${repo.dir}\0${c.hash}`;
    const expanded = expandedCommits.has(c.hash);
    const files = commitFiles.get(cacheKey) ?? memoryCommitFiles.get(cacheKey);
    const isLoading = loadingCommits.has(cacheKey);
    const hasBody = expanded && (files !== undefined || isLoading);
    const commitReviewActive = activeCommit?.repo === repo.dir && activeCommit?.hash === c.hash && activeCommit.file === undefined;
    const isLast = i === commits.length - 1;
    const refs = orderRefs(c.refs, repo);
    const shownRefs = refs.slice(0, 2);
    const extraRefs = refs.length - shownRefs.length;
    const dateLabel = fullDate ? fullDate(c.time) : times[i];
    const color = laneColor(row.color);

    return (
      <div key={c.hash} data-commit role="treeitem" aria-expanded={expanded}>
        <div
          tabIndex={0}
          role="button"
          aria-expanded={expanded}
          aria-selected={commitReviewActive || undefined}
          title={`${c.short} · ${c.author}${dateLabel ? ` · ${dateLabel}` : ''}${refs.length ? ` · ${refs.join(', ')}` : ''}\n${c.subject}`}
          onClick={() => onToggleCommit(c)}
          onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); onToggleCommit(c); } }}
          className={cn(
            'tree-row group/commit flex min-h-row cursor-pointer select-none items-center gap-1.5 rounded-md pr-2 pl-0.5 outline-none focus-visible:ring-1 focus-visible:ring-focus hover:text-fg-1',
            (expanded || commitReviewActive) && 'text-fg-1',
          )}>
          <GraphCell row={row} width={width} hollow={incoming || local} active={expanded || commitReviewActive} />
          <span className={cn('min-w-0 flex-1 truncate', incoming || local || expanded ? 'text-fg-1' : 'text-fg-2')}>{c.subject}</span>
          {shownRefs.length > 0 && (
            <span className="flex min-w-0 shrink items-center gap-1 overflow-hidden">
              {shownRefs.map((r, idx) => {
                const current = r === repo.branch;
                const badgeStyle: CSSProperties = {
                  maxWidth: '16ch',
                  color: current ? color : undefined,
                  backgroundColor: `color-mix(in srgb, ${color} ${current ? '16%' : '10%'}, transparent)`,
                  borderColor: `color-mix(in srgb, ${color} ${current ? '34%' : '22%'}, transparent)`,
                };
                return (
                  <span
                    key={r}
                    title={r}
                    style={badgeStyle}
                    className={cn(
                      'inline-flex h-4 min-w-0 shrink-0 items-center rounded-xs border px-1.5 font-mono text-4 leading-none group-data-[scm-compact]/scm:shrink',
                      current ? 'font-medium' : 'text-fg-2',
                      idx > 0 && 'group-data-[scm-compact]/scm:hidden',
                    )}>
                    <span className="min-w-0 truncate">{r}</span>
                  </span>
                );
              })}
              {extraRefs > 0 && <span className="shrink-0 font-mono text-4 text-fg-3 tabular-nums group-data-[scm-compact]/scm:hidden">+{extraRefs}</span>}
            </span>
          )}
          <span className={cn(TAIL_STACK, 'shrink-0 justify-items-end', !isLoading && 'group-data-[scm-compact]/scm:hidden')}>
            <span style={timeStyle} className={cn('text-right font-mono text-3 text-fg-3 tabular-nums', (isLoading || onOpenCommitReview) && TAIL_HIDE, isLoading && 'opacity-0')}>
              {times[i]}
            </span>
            {isLoading && (
              <span className="inline-flex size-icon shrink-0 items-center justify-center animate-spin live-spin text-fg-3">
                <LoaderCircle className="size-full!" strokeWidth={1.5} />
              </span>
            )}
            {!isLoading && onOpenCommitReview && (
              <span className={cn('flex shrink-0 items-center', TAIL_SHOW)} onClick={e => e.stopPropagation()}>
                <IconButton size="sm" className={PRESS} title={t('scm.openCommitChanges')} aria-label={t('scm.openCommitChanges')}
                  onClick={() => onOpenCommitReview({ repo: repo.dir, hash: c.hash, short: c.short, subject: c.subject })}>
                  <FileDiff strokeWidth={1.5} />
                </IconButton>
              </span>
            )}
          </span>
        </div>
        {/* Keep GraphRails outside Collapsible.Section's opacity fade so the branch rail stays unbroken during expand/collapse */}
        <CommitBody open={hasBody} lanes={row.afterLanes} width={width} fadeEnd={isLast}>
            <div className="flex flex-col">
              {isLoading && <Row role="status" style={fileLead} className="text-3 text-fg-3">{t('attach.loading')}</Row>}
              {files && !files.length && (
                <div data-commit-file style={fileLead} className="flex min-h-row items-center pr-2 text-3 text-fg-3">
                  {t('scm.noCommitChanges')}
                </div>
              )}
              {files?.map(f => {
                const fileActive = activeCommit?.repo === repo.dir && activeCommit?.hash === c.hash && activeCommit?.file === f.path;
                const mkey = `commitFile:${c.hash}:${f.path}`;
                return (
                  <Row key={f.path} role="treeitem" data-commit-file data-scm-menu="" data-menu-open={ctxKey === mkey || undefined} aria-selected={fileActive || undefined}
                    title={f.from ? `${f.from} → ${f.path}` : f.path}
                    onClick={() => onOpenCommitFile(c, f)}
                    onContextMenu={() => onFileContextMenu(mkey, c, f)}
                    style={fileLead}
                    className={cn(TREE_ROW, 'pr-0', fileActive ? 'text-fg-1' : 'hover:text-fg-1')}
                    lead={<FileGlyph name={f.path} />}
                    trailing={
                      <span className="flex shrink-0 items-center gap-0.5">
                        {f.mark !== 'D' && (
                          <span className="hidden items-center gap-0.5 group-hover/row:flex focus-within:flex" onClick={e => e.stopPropagation()}>
                            <IconButton size="sm" className={PRESS} title={t('scm.openFile')} aria-label={t('scm.openFile')}
                              onClick={() => onOpenWorkFile(f.path)}>
                              <FileText strokeWidth={1.5} />
                            </IconButton>
                          </span>
                        )}
                        <span className={CHANGE_END}><span className={MARK_TEXT[tone(f.mark)]}>{f.mark}</span></span>
                      </span>
                    }>
                    <span className={cn('min-w-0 truncate', f.mark === 'D' && 'line-through')}>{nameOf(f.path)}</span>
                    <span className="min-w-0 flex-1 truncate text-3 text-fg-3 group-data-[scm-no-dir]/scm:hidden" dir="rtl"><bdi>{dirOf(f.path)}</bdi></span>
                  </Row>
                );
              })}
            </div>
        </CommitBody>
      </div>
    );
  };

  return (
    <LazyPanelContext.Provider value={true}>
      {Array.from({ length: Math.ceil(commits.length / COMMIT_BLOCK) }, (_, b) => {
        const from = b * COMMIT_BLOCK;
        const rows = Math.min(COMMIT_BLOCK, commits.length - from);
        const mount = near.has(b) || b === focusBlock || b === activeBlock || b === menuBlock || expandedBlocks.has(b);
        return (
          <div key={b} ref={watch} data-block={b} data-pending={!mount || undefined} className="tree-block"
            style={{ '--tree-block-rows': rows } as CSSProperties}
            onFocus={() => setFocusBlock(b)}
            onBlur={e => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setFocusBlock(undefined); }}>
            {mount && Array.from({ length: rows }, (_, i) => renderCommit(from + i))}
          </div>
        );
      })}
    </LazyPanelContext.Provider>
  );
});
