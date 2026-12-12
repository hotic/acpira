import { Component, createRef, Fragment, memo, useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type MouseEvent as ReactMouseEvent, type ReactNode } from 'react';
import { ContextMenu } from '@base-ui/react/context-menu';
import type { GitMark, ProjectChange, ScmAsk, ScmBranch, ScmChange, ScmCommit, ScmMark, ScmRepo, ScmStatus } from '@acpira/shared/protocol';
import { parseRemoteFolder } from '@acpira/shared/remote';
import { ArrowDown, ArrowDownToLine, ArrowUp, ArrowUpFromLine, AtSign, BookMarked, Check, ChevronDown, ChevronRight, CloudDownload, Copy, CopySlash, Download, Ellipsis, FileDiff, FileText, Folder, FolderOpen, Folders, FolderSearch, FolderTree, GitBranch, Layers, List, ListTree, LoaderCircle, Minus, Pencil, Plus, RefreshCw, SquareArrowOutUpRight, SquareTerminal, Undo2, WandSparkles } from 'lucide-react';
import { getLocale, t, useLocale } from '../i18n';
import { Button, CARET_TURN, IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { Collapsible } from '../ui/Collapsible';
import { Command } from '../ui/Command';
import { Dialog } from '../ui/Dialog';
import { DropdownMenu } from '../ui/DropdownMenu';
import { Fold, MOVE_EASE, still } from '../ui/Fold';
import { OptionContent } from '../ui/Panel';
import { Popover } from '../ui/Popover';
import { Row } from '../ui/Row';
import { useScrollFade } from '../ui/useScrollFade';
import { macOS, pushShellToast, windowsOS } from '../desktop';
import { contextMenuCollision } from '../chat/SessionMenu';
import { DiffStat } from '../chat/ToolCall';
import { vscodeApi } from '../vscodeApi';
import { lastRead, project, sameRead } from './api';
import { commitClock, graphOf, readGraph, type GraphPage } from './scmHistory';
import { SECTION_ICON, TREE_ROW, stylesAt } from './FileTree';
import { useNearBlocks } from './nearBlocks';
import { FileGlyph, MARK_DOT, MARK_TEXT, buildTree, dirOf, markIndex, nameOf, relPath, type TreeNode } from './files';
import { panel, usePanelValue, type CommitFileRef, type CommitReviewRef } from './store';

// The tool panel's source control tab (the conversation layout's panel, the files layout's explorer), picked in the LAB
// (lab/scm.preview, 2026-12): the project's repositories as rows at the top (the picked one's fill is the tab's first
// box, as the filter is in the Files tab), then the picked one's work (the message, the commit, staged and unstaged
// changes as a list or a tree), its graph folded at the foot. Every read and change is the engine's (scm.rs), asked per
// session: the engine resolves the session's project folders and runs the user's own git there

// The commit menu's square sets the centre line for trailing controls, counts, dots and letters down the tab.
const CHANGE_END = 'flex w-ctl shrink-0 items-center justify-center';
const END_ALIGN = 'mr-[calc((var(--ctl)-var(--ctl-sm))/2)]';
// The rule between panes, fading at both ends (chat/SessionListSections.tsx PinDivider)
const RULE = 'h-px shrink-0 bg-linear-to-r from-transparent via-line to-transparent';
// Every section of the tab shares the Files tab's outer keylines (--tree-lead / --tree-trail) so switching tabs never
// shifts the column, while leaving room in the trailing gutter for the stable list scrollbar.
const SIDES = 'pl-[var(--tree-lead,var(--spacing-gap))] pr-[max(var(--scrollbar-thin),var(--tree-trail,var(--spacing-gap)))]';
const EDGE = { '--edge-left': '0px', '--edge-right': '0px' } as CSSProperties;
// Aligns an expanded commit's files with its subject (pl-2 + w-icon + gap-1.5) and its vertical rail with its dot
const COMMIT_FILE_LEAD: CSSProperties = { paddingLeft: 'calc(var(--spacing) * 2 + var(--spacing-icon) + var(--spacing) * 1.5)' };
const COMMIT_RAIL_LEFT: CSSProperties = { left: 'calc(var(--spacing) * 2 + var(--spacing-icon) / 2)' };
// While a turn runs the agent is changing files: the lists follow it
const POLL_MS = 4000;
// Minimum spin duration for manual refresh so fast local git status still gives clear feedback
const REFRESH_MIN_MS = 500;
// Brief completion tick after remote / branch actions so fast pushes visibly confirm
const DONE_FLASH_MS = 900;
// Tactile press feedback on interactive controls; disabled controls stay still
const PRESS = 'enabled:active:scale-[0.95] transition-[color,background-color,border-color,transform] duration-(--dur)';

// Wrapped in a span rather than spinning the SVG directly so Blink keeps the transform on the compositor;
// size-full! overrides parent IconButton [&_svg]:size-icon rules so the rotating box and SVG share one centre
const Spin = ({ className = 'size-icon', strokeWidth = 1.75 }: { className?: string; strokeWidth?: number }) => (
  <span className={cn('inline-flex shrink-0 items-center justify-center animate-spin live-spin', className)}>
    <LoaderCircle className="size-full!" strokeWidth={strokeWidth} />
  </span>
);

const DoneTick = ({ className = 'size-3' }: { className?: string }) => (
  <span className={cn('fade-in inline-flex shrink-0 items-center justify-center text-ok', className)}>
    <Check className="size-full!" strokeWidth={2.25} />
  </span>
);

// Empty state aligned to the icon-led rows of SessionChanges and the commit graph
const EmptyRow = ({ children }: { children: ReactNode }) => (
  <div className="flex min-h-row items-center gap-1.5 px-2 text-2 text-fg-3">
    <span aria-hidden className="w-icon shrink-0" />
    {children}
  </div>
);

interface BusyOp { op: ScmAsk['op'] | 'sync'; repo?: string }
interface DoneOp { op: 'pull' | 'push' | 'sync' | 'fetch' | 'checkout'; repo: string }

type ScmMenuTarget =
  | { kind: 'change'; key: string; change: ScmChange; staged: boolean }
  | { kind: 'dir'; key: string; path: string; staged: boolean; paths: string[] }
  | { kind: 'group'; key: string; staged: boolean }
  | { kind: 'commitFile'; key: string; commit: ScmCommit; change: ScmChange };

const revealLabel = () => t(macOS ? 'session.project.revealFinder' : windowsOS ? 'session.project.revealExplorer' : 'session.project.revealFolder');
const ctxItem = (key: string, Icon: typeof Copy, label: string, run: () => void, { disabled, danger }: { disabled?: boolean; danger?: boolean } = {}) => (
  <DropdownMenu.Item key={key} disabled={disabled} className={danger ? 'text-danger' : undefined} onClick={run}>
    <OptionContent icon={<Icon strokeWidth={1.5} />}>{label}</OptionContent>
  </DropdownMenu.Item>
);
const ctxRule = (key: string) => <DropdownMenu.Separator key={key} className="my-1 h-px bg-line" />;

// FLIP animation for staging, unstaging, discarding, and committing within the same repository and view mode:
// rows that change position slide smoothly (including across Staged / Unstaged), while newly appearing groups or rows
// fade in. Skips animations inside closed folds and respects motion=none / prefers-reduced-motion
type FlipSnap = { tops: Map<string, number>; known: Set<string>; openFolds: Set<Element> };
const SCM_ROWS = '[data-scm-row]';

function inSkippedFold(el: HTMLElement, openFolds?: Set<Element>): boolean {
  for (let fold = el.closest('[data-fold]'); fold; fold = fold.parentElement?.closest('[data-fold]') ?? null) {
    if (!fold.hasAttribute('data-open')) return true;
    if (openFolds && !openFolds.has(fold)) return true;
  }
  return false;
}

class ScmFlip extends Component<{ scope: string; layout: string; children: ReactNode }> {
  box = createRef<HTMLDivElement>();
  active = new Map<HTMLElement, Animation>();
  private track(el: HTMLElement, anim: Animation | undefined) {
    if (!anim) return;
    this.active.set(el, anim);
    const drop = () => { if (this.active.get(el) === anim) this.active.delete(el); };
    anim.addEventListener?.('finish', drop, { once: true });
    anim.addEventListener?.('cancel', drop, { once: true });
  }
  componentWillUnmount() {
    for (const a of this.active.values()) a.cancel();
    this.active.clear();
  }
  getSnapshotBeforeUpdate(prev: Readonly<{ scope: string; layout: string }>): FlipSnap | null {
    const box = this.box.current;
    if (prev.scope !== this.props.scope || prev.layout === this.props.layout || !box || still(box)) return null;
    const rows = box.querySelectorAll<HTMLElement>(SCM_ROWS);
    if (!rows.length) return null;
    const tops = new Map<string, number>();
    const known = new Set<string>();
    for (let i = 0; i < rows.length; i++) {
      const el = rows[i]!;
      const key = el.dataset.scmRow;
      if (!key) continue;
      known.add(key);
      if (inSkippedFold(el)) continue;
      const r = el.getBoundingClientRect();
      if (r.width === 0 && r.height === 0) continue;
      tops.set(key, r.top);
    }
    return { tops, known, openFolds: new Set(box.querySelectorAll('[data-fold][data-open]')) };
  }
  componentDidUpdate(_prev: unknown, _state: unknown, snap: FlipSnap | null) {
    const box = this.box.current;
    if (!snap || !box) return;
    if (this.active.size) {
      for (const a of this.active.values()) a.cancel();
      this.active.clear();
    }
    const rows = box.querySelectorAll<HTMLElement>(SCM_ROWS);
    const slides: [HTMLElement, number][] = [];
    const entries: HTMLElement[] = [];
    for (let i = 0; i < rows.length; i++) {
      const el = rows[i]!;
      const key = el.dataset.scmRow;
      if (!key || inSkippedFold(el, snap.openFolds)) continue;
      const r = el.getBoundingClientRect();
      if (r.width === 0 && r.height === 0) continue;
      const was = snap.tops.get(key);
      if (was !== undefined) {
        if (Math.abs(was - r.top) > 0.5) slides.push([el, was - r.top]);
      } else if (!snap.known.has(key)) {
        entries.push(el);
      }
    }
    for (const [el, dy] of slides) this.track(el, el.animate([{ translate: `0 ${dy}px` }, { translate: '0 0' }], { duration: 240, easing: MOVE_EASE }));
    for (const el of entries) this.track(el, el.animate([{ opacity: 0, translate: '0 -4px' }, { opacity: 1, translate: '0 0' }], { duration: 200, easing: MOVE_EASE }));
  }
  // The pane is the width of the form. An overlay scrollbar leaves extra space in the scrollport.
  render() { return <div ref={this.box} className="max-w-[100cqw]">{this.props.children}</div>; }
}

// R and C borrow the colours of the marks they are closest to: a rename is new under its name, a conflict needs a hand
const tone = (mark: ScmMark): GitMark => (mark === 'R' ? 'A' : mark === 'C' ? 'D' : mark);

// What a tab remembers across remounts (a session switch remounts the panel), per project root: the picked repository,
// the last answers painted at once and refreshed behind, each repository's unsent message, and cached commit file lists
interface Memory { picked?: string; repos?: ScmRepo[]; status: Map<string, ScmStatus>; drafts: Map<string, string>; commitFiles: Map<string, ScmChange[]> }
const memories = new Map<string, Memory>();
const memoryOf = (root: string) => {
  let m = memories.get(root);
  if (!m) memories.set(root, m = { status: new Map(), drafts: new Map(), commitFiles: new Map() });
  return m;
};

const Chevron = ({ open, depth }: { open: boolean; depth: number }) => (
  <span aria-hidden className="absolute inset-y-0 -ml-0.5 flex w-tree-chevron items-center text-fg-3" style={stylesAt(depth).chevron}>
    <ChevronRight strokeWidth={1.5} className={cn('size-4 transition-transform duration-(--dur-open) ease-out', open && 'rotate-90')} />
  </span>
);

// A pane's title, the app's own section label: its words on the leading edge of the boxes under it, its chevron after
// them under the pointer, its actions ending on the boxes' trailing edge. Keeps one Collapsible.Section tree even when
// `grow` toggles (e.g. folding Changes while Graph is open) so open/close transitions never drop on remount
function Pane({ label, open, onToggle, actions, children, grow, bodyClassName }: { label: string; open: boolean; onToggle: () => void; actions?: ReactNode; children?: ReactNode; grow?: boolean; bodyClassName?: string }) {
  return (
    <section className={cn('@container/pane flex min-h-0 flex-col', grow && 'flex-1')}>
      <div className="group/section flex min-h-row shrink-0 items-center pl-0.5 text-3" data-section>
        <button type="button" aria-expanded={open} onClick={onToggle} className="flex shrink-0 items-center gap-1 text-fg-3 transition-colors hover:text-fg-1">
          <span className="truncate">{label}</span>
          <ChevronRight strokeWidth={1.5} className={cn('size-3 shrink-0 opacity-0 transition-[rotate,opacity] duration-(--dur-open) group-hover/section:opacity-100 [:focus-visible>&]:opacity-100', open && 'rotate-90')} />
        </button>
        <span className="flex-1" />
        {actions && <span className="flex items-center gap-0.5">{actions}</span>}
      </div>
      <Collapsible.Section open={open} className={cn(grow && 'min-h-0 flex-1 [&>div]:flex [&>div]:min-h-0 [&>div]:flex-col', bodyClassName)}>
        <div className={cn('flex flex-col', grow && 'min-h-0 flex-1')}>{children}</div>
      </Collapsible.Section>
    </section>
  );
}

// A group of changes, a row of the list as a tree's folder is: its count at its end where the files' letters stand, its
// actions before the count under the pointer
function Group({ id, label, count, open, onToggle, actions, menuOpen, onContextMenu, children }: {
  id: string; label: string; count: number; open: boolean; onToggle: () => void; actions?: ReactNode;
  menuOpen?: boolean; onContextMenu?: () => void; children?: ReactNode;
}) {
  return (
    <div role="group" aria-label={label}>
      <Row role="treeitem" aria-expanded={open} data-group data-scm-menu="" data-menu-open={menuOpen || undefined} data-scm-row={`group:${id}`}
        onClick={onToggle} onContextMenu={onContextMenu} style={stylesAt(0).row} className={cn(TREE_ROW, 'pr-0 hover:text-fg-1')}
        trailing={
          <span className="flex shrink-0 items-center gap-0.5">
            <span className="hidden items-center gap-0.5 group-hover/row:flex focus-within:flex" onClick={e => e.stopPropagation()}>{actions}</span>
            <span className={cn(CHANGE_END, 'text-center text-3 text-fg-3 tabular-nums')}>{count}</span>
          </span>
        }>
        <Chevron open={open} depth={0} />
        <span className="min-w-0 truncate">{label}</span>
      </Row>
      <Fold open={open} rows="[data-file], [data-dir]">{children}</Fold>
    </div>
  );
}

// Commits to bring in and to send out, read as one word each: a glyph as tall and as heavy as its digit
function Counts({ behind, ahead }: { behind: number; ahead: number }) {
  const one = (Icon: typeof ArrowDown, n: number, title: string) => (
    <span title={title} className="inline-flex items-center tabular-nums"><Icon className="size-3" strokeWidth={2.25} />{n}</span>
  );
  return <span className="flex items-center gap-1">{behind > 0 && one(ArrowDown, behind, t('scm.behind', { n: behind }))}{ahead > 0 && one(ArrowUp, ahead, t('scm.ahead', { n: ahead }))}</span>;
}

type Act = (ask: ScmAsk, then?: ScmAsk) => Promise<boolean>;

// The branch a repository is on, a word at its row's end: its list opens under it, typed letters filter it, and a name
// that is no branch yet offers to make one
function BranchPick({ sessionId, repo, act, busy, done, className }: { sessionId: string; repo: ScmRepo; act: Act; busy?: boolean; done?: boolean; className?: string }) {
  const [open, setOpen] = useState(false);
  const [branches, setBranches] = useState<ScmBranch[]>();
  const [query, setQuery] = useState('');
  useEffect(() => {
    if (!open) return;
    let live = true;
    setQuery('');
    void project.scm(sessionId, { op: 'branches', repo: repo.dir }).then(r => { if (live) setBranches(r.branches ?? []); });
    return () => { live = false; };
  }, [open, sessionId, repo.dir]);
  const name = query.trim();
  const items = useMemo(() => {
    const list: (ScmBranch & { create?: boolean })[] = branches ?? [];
    return name && !list.some(b => b.name === name) ? [...list, { name, create: true }] : list;
  }, [branches, name]);
  const pick = (b: ScmBranch & { create?: boolean }) => {
    setOpen(false);
    if (!b.current) void act({ op: 'checkout', repo: repo.dir, branch: b.name, ...(b.create ? { create: true } : {}) });
  };
  const label = repo.branch ?? repo.head ?? '';
  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger render={
        <button type="button" title={t('scm.checkout')} className={cn(className, 'data-[popup-open]:bg-active data-[popup-open]:text-fg-1')}>
          {busy ? <Spin className="size-3" /> : done ? <DoneTick /> : <GitBranch className="size-3 shrink-0" strokeWidth={1.75} />}<span className="truncate">{label}{repo.dirty ? '*' : ''}</span>
        </button>} />
      <Popover.Portal><Popover.Positioner width="md" align="end"><Popover.Popup aria-label={t('scm.checkout')}>
        <Command.Root<ScmBranch & { create?: boolean }> items={items} itemToStringValue={b => b.name} inputValue={query} onInputValueChange={setQuery}>
          <Command.Input placeholder={t('scm.branchName')} aria-label={t('scm.branchName')} />
          <Command.Empty />
          <Command.List searchable aria-label={t('scm.checkout')}>
            {(b: ScmBranch & { create?: boolean }) => (
              <Command.Item key={`${b.create ? '+' : ''}${b.name}`} value={b} title={b.name} onClick={() => pick(b)}>
                <OptionContent icon={b.create ? <Plus strokeWidth={1.5} /> : <GitBranch strokeWidth={1.5} />} checked={b.current} checkSlot>
                  {b.create ? t('scm.newBranch', { name: b.name }) : b.name}
                </OptionContent>
              </Command.Item>
            )}
          </Command.List>
        </Command.Root>
      </Popover.Popup></Popover.Positioner></Popover.Portal>
    </Popover.Root>
  );
}

// A repository's own menu, from its row's end: what moves commits, then where else to look at the folder. Always shown:
// hidden until hover, the column under the pane's actions stands empty on every row but the picked one
function RepoMenu({ repo, act, terminal, busy, spinning, done, narrowSpin }: { repo: ScmRepo; act: Act; terminal: boolean; busy: boolean; spinning?: boolean; done?: boolean; narrowSpin?: boolean }) {
  const item = (Icon: typeof Check, label: string, run: () => void, trail?: number, lock = false) => (
    <DropdownMenu.Item disabled={lock && busy} onClick={run}><OptionContent icon={<Icon strokeWidth={1.5} />} trail={trail ? <span className="shrink-0 text-3 text-fg-3 tabular-nums">{trail}</span> : undefined}>{label}</OptionContent></DropdownMenu.Item>
  );
  const at = { repo: repo.dir };
  return (
    <DropdownMenu.Root>
      <DropdownMenu.Trigger render={
        <IconButton size="sm" title={t('scm.more')} aria-label={t('scm.more')} className={cn('ml-0.5 shrink-0 data-[popup-open]:bg-active', END_ALIGN, PRESS)}>
          {spinning ? <Spin className="size-3" />
            : done ? <DoneTick />
            : narrowSpin ? (
              <>
                <span className="hidden @max-[15rem]/repos:inline-flex"><Spin className="size-3" /></span>
                <Ellipsis strokeWidth={1.5} className="@max-[15rem]/repos:hidden" />
              </>
            )
            : <Ellipsis strokeWidth={1.5} />}
        </IconButton>
      } />
      <DropdownMenu.Portal><DropdownMenu.Positioner side="bottom" align="end" width="sm"><DropdownMenu.Popup aria-label={t('scm.more')}>
        {item(ArrowDownToLine, t('scm.pull'), () => void act({ op: 'pull', ...at }), repo.behind, true)}
        {item(ArrowUpFromLine, t('scm.push'), () => void act({ op: 'push', ...at }), repo.ahead, true)}
        {item(RefreshCw, t('scm.sync'), () => void act({ op: 'pull', ...at }, { op: 'push', ...at }), undefined, true)}
        {item(CloudDownload, t('scm.fetch'), () => void act({ op: 'fetch', ...at }), undefined, true)}
        {terminal && <>
          <DropdownMenu.Separator className="my-1 h-px bg-line" />
          {item(SquareTerminal, t('panel.menu.terminal'), () => { panel.openTerminal(repo.dir); })}
        </>}
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

// Cap the trailing group so long branch names leave room for the repository name. Only the branch and counts
// shrink inside the group: the menu always keeps its slot on the same line as the pane's other actions.
function RepoRow({ sessionId, repo, depth, picked, onPick, act, terminal, busyOp, doneOp }: { sessionId: string; repo: ScmRepo; depth: number; picked: boolean; onPick: () => void; act: Act; terminal: boolean; busyOp: BusyOp | null; doneOp: DoneOp | null }) {
  const Icon = repo.worktree ? Folders : BookMarked;
  const WORD = cn('inline-flex h-ctl-sm min-w-0 items-center gap-1 rounded-md px-1 text-3 text-fg-2 disabled:pointer-events-none hover:bg-active hover:text-fg-1', PRESS);
  const here = busyOp?.repo === repo.dir ? busyOp.op : undefined;
  const doneHere = doneOp?.repo === repo.dir ? doneOp.op : undefined;
  const syncing = here === 'pull' || here === 'push' || here === 'sync' || here === 'fetch';
  const synced = doneHere === 'pull' || doneHere === 'push' || doneHere === 'sync' || doneHere === 'fetch';
  const hasCounts = repo.behind > 0 || repo.ahead > 0;
  // One nested in another (a work tree too) starts under its parent's name: one icon and one gap in
  const lead: CSSProperties | undefined = depth ? { paddingLeft: `calc(${depth} * (var(--spacing-icon) + var(--spacing-gap-half)) + var(--spacing-gap-half) + 2px)` } : undefined;
  return (
    <Row role="treeitem" aria-selected={picked} data-repo title={repo.dir} onClick={onPick} style={lead}
      className={cn(TREE_ROW, 'pr-0 pl-2 [&>.row-trailing]:min-w-ctl [&>.row-trailing]:max-w-1/2 [&>.row-trailing]:justify-end', picked ? 'text-fg-1' : 'hover:text-fg-1')}
      lead={<Icon strokeWidth={1.5} className="size-icon" />}
      trailing={
        <span className="flex min-w-0 items-center" onClick={e => e.stopPropagation()}>
          <BranchPick sessionId={sessionId} repo={repo} act={act} busy={here === 'checkout'} done={doneHere === 'checkout'} className={cn(WORD, 'shrink-[3] overflow-hidden @max-[12.5rem]/repos:hidden')} />
          {hasCounts && (
            <button type="button" disabled={busyOp !== null} title={t('scm.sync')} onClick={() => void act({ op: 'pull', repo: repo.dir }, { op: 'push', repo: repo.dir })} className={cn(WORD, 'relative overflow-hidden @max-[15rem]/repos:hidden', syncing && 'bg-active text-fg-1')}>
              <span className={cn('inline-flex items-center transition-opacity', syncing && 'opacity-0')}><Counts behind={repo.behind} ahead={repo.ahead} /></span>
              {syncing && <span className="absolute inset-0 flex items-center justify-center"><Spin className="size-3" /></span>}
            </button>
          )}
          <RepoMenu repo={repo} act={act} terminal={terminal} busy={busyOp !== null} spinning={syncing && !hasCounts} done={synced} narrowSpin={syncing && hasCounts} />
        </span>
      }>
      <span className="min-w-0 truncate">{repo.name}</span>
    </Row>
  );
}

interface RowActs {
  open: (c: ScmChange) => void;
  stage: (paths: string[]) => void;
  unstage: (paths: string[]) => void;
  discard: (paths: string[]) => void;
  menu: (target: ScmMenuTarget) => void;
  menuKey?: string;
}

// What a changed row holds at its end: under the pointer, put the change back or move it across the staging line; always,
// its letter (a folder's dot)
function RowEnd({ mark, dir, staged, paths, acts }: { mark?: ScmMark; dir?: boolean; staged: boolean; paths: string[]; acts: RowActs }) {
  return (
    <span className="flex shrink-0 items-center gap-0.5">
      {/* Room only under the pointer: a narrow column keeps the names whole at rest */}
      <span className="hidden items-center gap-0.5 group-hover/row:flex focus-within:flex" onClick={e => e.stopPropagation()}>
        {!staged && <IconButton size="sm" className={PRESS} title={t('scm.discard')} aria-label={t('scm.discard')} onClick={() => acts.discard(paths)}><Undo2 strokeWidth={1.5} /></IconButton>}
        <IconButton size="sm" className={PRESS} title={staged ? t('scm.unstage') : t('scm.stage')} aria-label={staged ? t('scm.unstage') : t('scm.stage')} onClick={() => (staged ? acts.unstage(paths) : acts.stage(paths))}>
          {staged ? <Minus strokeWidth={1.5} /> : <Plus strokeWidth={1.5} />}
        </IconButton>
      </span>
      {mark && (
        <span className={CHANGE_END}>
          {dir ? <span className={cn('size-1.5 rounded-full opacity-80', MARK_DOT[tone(mark)])} /> : <span className={MARK_TEXT[tone(mark)]}>{mark}</span>}
        </span>
      )}
    </span>
  );
}

// A file present in only one group shares its FLIP identity across Staged / Unstaged so staging slides it there;
// a partially staged file appearing in both groups keeps a per-group key so neither copy steals the other's origin
const fileFlipKey = (path: string, staged: boolean, both: Set<string>) => (both.has(path) ? `file:${staged ? 's' : 'u'}:${path}` : `file:${path}`);

// Only mount nearby rows in a large change set. WKWebView re-lays even the off-screen rows on every splitter move.
// Use the file tree's fixed-height placeholders; the context-menu target and keyboard focus must survive scrolling away.
const SCM_BLOCK = 20;
const WINDOW_CHANGES = 100;
function ChangeBlocks({ count, render, menuIndex }: { count: number; render: (index: number) => ReactNode; menuIndex: number }) {
  const { near, watch } = useNearBlocks('[data-scm-scroll]', 2, true);
  const [focus, setFocus] = useState<number>();
  return Array.from({ length: Math.ceil(count / SCM_BLOCK) }, (_, b) => {
    const from = b * SCM_BLOCK, rows = Math.min(SCM_BLOCK, count - from);
    const mount = near.has(b) || b === focus || b === Math.floor(menuIndex / SCM_BLOCK);
    return <div key={b} ref={watch} data-block={b} data-pending={!mount || undefined} className="tree-block"
      style={{ '--tree-block-rows': rows } as CSSProperties} onFocus={() => setFocus(b)} onBlur={() => setFocus(undefined)}>
      {mount && Array.from({ length: rows }, (_, i) => render(from + i))}
    </div>;
  });
}

// The changes one row a file: its name then its folder, quiet, giving way first; file icons align with the group label
function ChangeList({ changes, staged, label, acts, both }: { changes: ScmChange[]; staged: boolean; label: string; acts: RowActs; both: Set<string> }) {
  const sorted = useMemo(() => [...changes].sort((a, b) => nameOf(a.path).localeCompare(nameOf(b.path)) || a.path.localeCompare(b.path)), [changes]);
  const menuPrefix = `change:${staged ? 's' : 'u'}:`;
  const draw = (c: ScmChange) => {
    const mkey = menuPrefix + c.path;
    return (
      <Row key={c.path} role="treeitem" title={c.from ? `${c.from} → ${c.path}` : c.path} data-file data-scm-menu="" data-menu-open={acts.menuKey === mkey || undefined}
        data-scm-row={fileFlipKey(c.path, staged, both)} onClick={() => acts.open(c)}
        onContextMenu={() => acts.menu({ kind: 'change', key: mkey, change: c, staged })}
        style={stylesAt(0).row} className={cn(TREE_ROW, 'pr-0 hover:text-fg-1')}
        lead={<FileGlyph name={c.path} />} trailing={<RowEnd mark={c.mark} staged={staged} paths={[c.path]} acts={acts} />}>
        <span className={cn('min-w-0 truncate', c.mark === 'D' && 'line-through')}>{nameOf(c.path)}</span>
        <span className="min-w-0 flex-1 truncate text-3 text-fg-3 @max-sm:hidden" dir="rtl"><bdi>{dirOf(c.path)}</bdi></span>
      </Row>
    );
  };
  // A column too narrow for a useful folder drops it: a name and a letter read better than a name and "…t"
  return <div role="tree" aria-label={label} className="@container">
    {sorted.length <= WINDOW_CHANGES ? sorted.map(draw) : <ChangeBlocks count={sorted.length} render={i => draw(sorted[i]!)}
      menuIndex={acts.menuKey?.startsWith(menuPrefix) ? sorted.findIndex(c => menuPrefix + c.path === acts.menuKey) : -1} />}
  </div>;
}

// A folder holding nothing but one folder shares its row with it (FileTree's chainEnd)
function chain(n: TreeNode): TreeNode {
  let at = n, name = n.name;
  while (at.children.length === 1 && at.children[0]!.dir) { at = at.children[0]!; name = `${name}/${at.name}`; }
  return { ...at, name };
}

// The same changes under their folders, drawn as the Files tab's tree (its chevron gutter and its steps)
function ChangeTree({ changes, staged, label, acts, both }: { changes: ScmChange[]; staged: boolean; label: string; acts: RowActs; both: Set<string> }) {
  const byPath = useMemo(() => new Map(changes.map(c => [c.path, c])), [changes]);
  const tree = useMemo(() => buildTree(changes.map(c => c.path)), [changes]);
  const look = useMemo(() => markIndex(Object.fromEntries(changes.map(c => [c.path, tone(c.mark)]))), [changes]);
  const [closed, setClosed] = useState<Set<string>>(new Set());
  const flip = (path: string) => setClosed(s => { const next = new Set(s); if (!next.delete(path)) next.add(path); return next; });
  // Large trees window the visible outline across folder boundaries, including a root with thousands of small folders.
  // Small trees keep their nested folds and their opening animation.
  const flat = useMemo(() => {
    if (changes.length <= WINDOW_CHANGES) return undefined;
    const out: { node: TreeNode; depth: number }[] = [];
    const visit = (nodes: TreeNode[], depth: number) => {
      for (const raw of nodes) {
        const node = raw.dir ? chain(raw) : raw;
        out.push({ node, depth });
        if (node.dir && !closed.has(node.path)) visit(node.children, depth + 1);
      }
    };
    visit(tree, 1);
    return out;
  }, [changes.length, tree, closed]);
  const keyFor = (n: TreeNode) => `${n.dir ? 'dir' : 'change'}:${staged ? 's' : 'u'}:${n.path}`;
  const draw = (n: TreeNode, depth: number) => {
    const change = n.dir ? undefined : byPath.get(n.path);
    const open = !closed.has(n.path);
    const parts = n.name.split('/');
    // A folder's actions take every change under it
    const paths = n.dir ? changes.filter(c => c.path.startsWith(`${n.path}/`)).map(c => c.path) : [n.path];
    const mkey = keyFor(n);
    return (
      <Row key={n.path} role="treeitem" aria-level={depth} aria-expanded={n.dir ? open : undefined}
        data-file={n.dir ? undefined : ''}
        data-dir={n.dir ? '' : undefined}
        data-scm-menu=""
        data-menu-open={acts.menuKey === mkey || undefined}
        data-scm-row={n.dir ? `dir:${staged ? 's' : 'u'}:${n.path}` : fileFlipKey(n.path, staged, both)}
        title={change?.from ? `${change.from} → ${n.path}` : undefined} style={stylesAt(depth).row}
        className={cn(TREE_ROW, 'pr-0 hover:text-fg-1')} onClick={n.dir ? () => flip(n.path) : () => change && acts.open(change)}
        onContextMenu={() => {
          if (n.dir) acts.menu({ kind: 'dir', key: mkey, path: n.path, staged, paths });
          else if (change) acts.menu({ kind: 'change', key: mkey, change, staged });
        }}
        lead={n.dir ? (open ? <FolderOpen strokeWidth={1.5} className="size-icon" /> : <Folder strokeWidth={1.5} className="size-icon" />) : <FileGlyph name={n.name} />}
        trailing={<RowEnd mark={n.dir ? (look(n.path, true) as ScmMark | undefined) : change?.mark} dir={n.dir} staged={staged} paths={paths} acts={acts} />}>
        {n.dir && <Chevron open={open} depth={depth} />}
        <span className={cn('min-w-0 truncate', change?.mark === 'D' && 'line-through')}>
          {parts.map((part, i) => <Fragment key={i}>{i > 0 && <span className="text-fg-3">/</span>}{part}</Fragment>)}
        </span>
      </Row>
    );
  };
  const rows = (nodes: TreeNode[], depth: number): ReactNode => nodes.map(raw => {
    const n = raw.dir ? chain(raw) : raw;
    return (
      <div key={n.path}>
        {draw(n, depth)}
        {n.dir && <Fold open={!closed.has(n.path)} rows="[data-file], [data-dir]">{rows(n.children, depth + 1)}</Fold>}
      </div>
    );
  });
  return <div role="tree" aria-label={label}>
    {flat ? <ChangeBlocks count={flat.length} render={i => draw(flat[i]!.node, flat[i]!.depth)}
      menuIndex={acts.menuKey ? flat.findIndex(r => keyFor(r.node) === acts.menuKey) : -1} /> : rows(tree, 1)}
  </div>;
}

// Which commits only this machine has, and which only the upstream has: walked from the two tips over the rows listed
function sides(commits: ScmCommit[], repo: ScmRepo): { local: Set<string>; incoming: Set<string> } {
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

// The commit button's other ways, from its arrow
function CommitMenu({ disabled, onPick }: { disabled: boolean; onPick: (mode: 'commit' | 'push' | 'sync' | 'amend') => void }) {
  const item = (Icon: typeof Check, label: string, mode: 'commit' | 'push' | 'sync' | 'amend', off = disabled) => (
    <DropdownMenu.Item disabled={off} onClick={() => onPick(mode)}><OptionContent icon={<Icon strokeWidth={1.5} />}>{label}</OptionContent></DropdownMenu.Item>
  );
  return (
    <DropdownMenu.Root>
      <DropdownMenu.Trigger render={<Button variant="primary" aria-label={t('scm.commitMore')} title={t('scm.commitMore')} className={cn('group/chip -ml-px w-ctl justify-center rounded-l-none px-0 data-[popup-open]:bg-active', PRESS)} />}>
        <ChevronDown strokeWidth={1.5} className={cn('size-icon', CARET_TURN)} />
      </DropdownMenu.Trigger>
      <DropdownMenu.Portal><DropdownMenu.Positioner side="bottom" align="end" width="sm"><DropdownMenu.Popup aria-label={t('scm.commitMore')}>
        {item(Check, t('scm.commit'), 'commit')}
        {item(ArrowUp, t('scm.commitPush'), 'push')}
        {item(RefreshCw, t('scm.commitSync'), 'sync')}
        <DropdownMenu.Separator className="my-1 h-px bg-line" />
        {item(Pencil, t('scm.amend'), 'amend', false)}
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

// What this session's edits left changed, whatever git makes of them: every file against what it held before the
// session's first edit, and the review of them all on the first row (panel/ToolPanel.tsx ReviewView). The whole of the
// tab in a folder that is no repository
function SessionChanges({ changes, root, active, review, onOpen }: { changes: ProjectChange[]; root: string; active?: string; review?: boolean; onOpen: (path: string) => void }) {
  const add = changes.reduce((n, c) => n + c.add, 0), del = changes.reduce((n, c) => n + c.del, 0);
  if (!changes.length) return <EmptyRow>{t('scm.sessionClean')}</EmptyRow>;
  return (
    <div role="tree" aria-label={t('panel.changes')}>
      <Row role="treeitem" aria-selected={review} onClick={() => panel.openReview(root)} className={cn(TREE_ROW, 'px-2', review ? 'text-fg-1' : 'hover:text-fg-1')}
        lead={<Layers strokeWidth={1.5} className="size-icon" />} trailing={<><DiffStat add={add} del={del} /><span>{t('panel.fileCount', { n: changes.length })}</span></>}>
        <span className="truncate">{t('panel.allChanges')}</span>
      </Row>
      {changes.map(c => {
        const on = active === c.path && !review;
        return (
          <Row key={c.path} role="treeitem" aria-selected={on} onClick={() => onOpen(c.path)} title={c.path}
            className={cn(TREE_ROW, 'px-2', on ? 'text-fg-1' : 'hover:text-fg-1', c.gone && 'line-through decoration-fg-3')}
            lead={<FileGlyph name={c.path} />} trailing={c.gone && !c.del ? t('panel.mark.D') : <DiffStat add={c.add} del={c.del} />}>
            {/* The folder gives way first (no basis), then the name truncates instead of running under the counts */}
            <span className="min-w-0 truncate">{nameOf(c.path)}</span>
            <span className="min-w-0 flex-1 truncate text-3 text-fg-3" dir="rtl"><bdi>{dirOf(c.path)}</bdi></span>
          </Row>
        );
      })}
    </div>
  );
}

export interface ScmTabProps {
  sessionId: string;
  root: string;
  // The tab is on screen: reads wait until it is
  shown: boolean;
  running: boolean;
  // The files layout's explorer rather than a panel tab
  explorer?: boolean;
  // A change picked: the project's path of its file (absolute for one outside the project folder)
  onOpen: (path: string) => void;
  // A file picked inside a historical commit: opens its diff at that commit
  onOpenCommitFile?: (path: string, commit: CommitFileRef) => void;
  // All changed files of a historical commit opened together as review cards
  onOpenCommitReview?: (commit: CommitReviewRef) => void;
  // Attach a changed file to the composer as an @ mention
  onMention?: (path: string) => void;
  // Open an absolute path in the user's editor
  openEditor?: (path: string) => void;
  // The work tree changed under the Files tab's marks
  onChanged?: () => void;
  // What the viewer shows, lit in the session's own list: a file's path, or the review of them all
  active?: string;
  // Active historical commit (or file inside it), lit in the graph
  activeCommit?: { repo: string; hash: string; file?: string };
  review?: boolean;
}

export const ScmTab = memo(function ScmTab({ sessionId, root, shown, running, explorer, onOpen, onOpenCommitFile, onOpenCommitReview, onMention, openEditor, onChanged, active, activeCommit, review }: ScmTabProps) {
  useLocale();
  const memory = memoryOf(root);
  const tree = usePanelValue(s => s.scmTree);
  const terminal = usePanelValue(s => s.terminal);
  const [repos, setRepos] = useState(memory.repos);
  const [picked, setPicked] = useState(memory.picked);
  const cur = repos?.find(r => r.dir === picked) ?? repos?.[0];
  const [status, setStatus] = useState(() => (cur ? memory.status.get(cur.dir) : undefined));
  const [drawnGraph, setDrawnGraph] = useState<GraphPage>();
  const [reposError, setReposError] = useState<string>();
  const [expandedCommits, setExpandedCommits] = useState<Set<string>>(() => new Set());
  const [commitFiles, setCommitFiles] = useState<Map<string, ScmChange[]>>(() => new Map(memory.commitFiles));
  const [loadingCommits, setLoadingCommits] = useState<Set<string>>(() => new Set());
  const [fold, setFold] = useState({ work: true, staged: true, changes: true, graph: false });
  const flip = (key: keyof typeof fold) => setFold(f => ({ ...f, [key]: !f[key] }));
  const [text, setText] = useState(() => (cur ? memory.drafts.get(cur.dir) ?? '' : ''));
  const [busyOp, setBusyOp] = useState<BusyOp | null>(null);
  const busy = busyOp !== null;
  const [doneOp, setDoneOp] = useState<DoneOp | null>(null);
  const doneTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const [refreshing, setRefreshing] = useState(false);
  const refreshTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => {
    if (refreshTimer.current !== undefined) clearTimeout(refreshTimer.current);
    if (doneTimer.current !== undefined) clearTimeout(doneTimer.current);
  }, []);
  const [mine, setMine] = useState<ProjectChange[]>(() => lastRead.changes.get(sessionId) ?? []);
  const [asking, setAsking] = useState<string[] | undefined>();
  // Cross-fade only when toggling tree vs list view, never on first paint, unrelated toggles, or repo switches
  const [viewSwitched, setViewSwitched] = useState(false);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const fadeList = useScrollFade<HTMLDivElement>(), fadeGraph = useScrollFade<HTMLDivElement>();
  const curDir = cur?.dir;
  // Read the cache in the opening render. Keep already drawn rows for the closing transition, but a
  // prefetch in a folded graph need not mount any of the commit rows.
  const graph = curDir && fold.graph ? graphOf(root, curDir).page : drawnGraph?.dir === curDir ? drawnGraph : undefined;
  const commits = graph?.commits;
  const live = useRef({ sessionId, curDir, graph: fold.graph });
  live.current = { sessionId, curDir, graph: fold.graph };

  // A status answers for the repository's row too: its branch, its counts and its star
  const take = useCallback((next: ScmStatus) => {
    memory.status.set(next.repo.dir, next);
    setStatus(now => (live.current.curDir !== next.repo.dir ? now : sameRead(now, next) ? now : next));
    setRepos(list => {
      const merged = list?.map(r => (r.dir === next.repo.dir ? { ...r, ...next.repo, name: r.name, worktree: r.worktree, parent: r.parent } : r));
      const out = sameRead(list, merged) ? list : merged;
      memory.repos = out;
      return out;
    });
  }, [memory]);
  const loadLog = useCallback(async (dir: string, afterWrite = false) => {
    const id = live.current.sessionId;
    const log = graphOf(root, dir);
    await readGraph(log, id, dir, afterWrite);
    if (live.current.sessionId === id && live.current.curDir === dir && live.current.graph) setDrawnGraph(log.page);
  }, [root]);
  const loadStatus = useCallback(async (id: string, dir: string) => {
    const r = await project.scm(id, { op: 'status', repo: dir });
    if (r.status && live.current.sessionId === id) take(r.status);
  }, [take]);
  const load = useCallback(async (list = false) => {
    const { sessionId: id, curDir: dir, graph: open } = live.current;
    const changes = project.changes(id).then(files => {
      if (live.current.sessionId !== id) return;
      lastRead.changes.set(id, files);
      setMine(now => (sameRead(now, files) ? now : files));
    });
    const discover = (list || !dir) && project.scm(id, { op: 'repos' }).then(r => {
      if (live.current.sessionId !== id) return;
      setReposError(r.repos ? undefined : r.error ?? 'timeout');
      if (!r.repos) return;
      memory.repos = r.repos;
      setRepos(now => (sameRead(now, r.repos) ? now : r.repos));
    });
    // A known repo need not wait for rediscovery of every worktree. A newly discovered selection reads below.
    await Promise.all([changes, discover, dir && loadStatus(id, dir), dir && open && loadLog(dir)]);
  }, [memory, loadStatus, loadLog]);

  // Read when the tab comes on screen and the session changes, again when a turn ends and when the window takes the
  // focus back (a commit made in a terminal), and on a clock while a turn runs
  useEffect(() => { if (shown) void load(true); }, [shown, sessionId, running, load]);
  useEffect(() => {
    if (!shown) return;
    const onFocus = () => void load(true);
    window.addEventListener('focus', onFocus);
    let inFlight = false;
    const timer = running ? setInterval(() => {
      // Skip overlapping ticks while a slow remote status/changes read is still in flight
      if (inFlight) return;
      inFlight = true;
      void load().finally(() => { inFlight = false; });
    }, POLL_MS) : undefined;
    return () => { window.removeEventListener('focus', onFocus); clearInterval(timer); };
  }, [shown, running, sessionId, load]);
  // Another repository picked: its last answer at once, its own message, a fresh read behind them
  const syncRepoState = (dir: string) => {
    memory.picked = dir;
    setStatus(memory.status.get(dir));
    setText(memory.drafts.get(dir) ?? '');
    setExpandedCommits(prev => (prev.size ? new Set() : prev));
  };
  const previousDir = useRef(curDir);
  useEffect(() => {
    const changed = previousDir.current !== curDir;
    previousDir.current = curDir;
    if (!curDir) return;
    syncRepoState(curDir);
    if (shown && changed) void loadStatus(sessionId, curDir);
  }, [curDir]);
  const pickRepo = (dir: string) => {
    if (dir === cur?.dir) return;
    setViewSwitched(false);
    setPicked(dir);
    syncRepoState(dir);
  };
  useEffect(() => {
    if (shown && curDir && (fold.graph || !graphOf(root, curDir).page?.commits)) void loadLog(curDir);
  }, [shown, fold.graph, curDir, root, loadLog]);

  const refresh = useCallback(() => {
    setRefreshing(true);
    if (refreshTimer.current !== undefined) clearTimeout(refreshTimer.current);
    const minSpin = new Promise<void>(resolve => { refreshTimer.current = setTimeout(resolve, REFRESH_MIN_MS); });
    void Promise.all([load(true), minSpin]).finally(() => {
      refreshTimer.current = undefined;
      setRefreshing(false);
    });
  }, [load]);

  const act: Act = useCallback(async (ask, then) => {
    const op = then ? 'sync' : ask.op;
    const repo = 'repo' in ask ? ask.repo : undefined;
    setBusyOp({ op, repo });
    try {
      for (const one of then ? [ask, then] : [ask]) {
        const r = await project.scm(live.current.sessionId, one);
        if (r.error) {
          pushShellToast({ type: 'toast', level: 'error', text: r.error === 'timeout' ? t('scm.timeout') : r.error });
          void load(true);
          return false;
        }
        if (r.status) take(r.status);
      }
      if (repo && (op === 'pull' || op === 'push' || op === 'sync' || op === 'fetch' || op === 'checkout')) {
        setDoneOp({ op, repo });
        if (doneTimer.current !== undefined) clearTimeout(doneTimer.current);
        doneTimer.current = setTimeout(() => { doneTimer.current = undefined; setDoneOp(null); }, DONE_FLASH_MS);
      }
      if (repo && (op === 'commit' || op === 'pull' || op === 'push' || op === 'sync' || op === 'fetch' || op === 'checkout')) void loadLog(repo, true);
      onChanged?.();
      return true;
    } finally {
      setBusyOp(null);
    }
  }, [load, loadLog, take, onChanged]);

  const staged = status?.staged ?? [], changes = status?.changes ?? [];
  const both = useMemo(() => {
    if (!staged.length || !changes.length) return new Set<string>();
    const s = new Set(staged.map(c => c.path));
    return new Set(changes.filter(c => s.has(c.path)).map(c => c.path));
  }, [staged, changes]);
  const listScope = `${curDir ?? ''}|${tree ? 't' : 'l'}`;
  const listLayout = useMemo(
    () => `${status ? '1' : '0'}|${staged.map(c => c.path).join('\0')}|${changes.map(c => c.path).join('\0')}`,
    [status, staged, changes],
  );
  const write = (value: string) => { setText(value); if (curDir) memory.drafts.set(curDir, value); };
  const commit = async (mode: 'commit' | 'push' | 'sync' | 'amend') => {
    if (!curDir || busy) return;
    const at = { repo: curDir };
    // Nothing staged: the commit takes everything, as an editor's does
    const ask: ScmAsk = { op: 'commit', ...at, message: text.trim(), ...(mode === 'amend' ? { amend: true } : staged.length ? {} : { all: true }) };
    if (!(await act(ask))) return;
    write('');
    if (mode === 'push') void act({ op: 'push', ...at });
    else if (mode === 'sync') void act({ op: 'pull', ...at }, { op: 'push', ...at });
  };
  const generating = busyOp?.op === 'commitMessage' && busyOp.repo === curDir;
  const generateMessage = async () => {
    if (!curDir || busy) return;
    const repo = curDir;
    setBusyOp({ op: 'commitMessage', repo });
    try {
      const r = await project.scm(live.current.sessionId, { op: 'commitMessage', repo });
      if (r.error) {
        pushShellToast({ type: 'toast', level: 'error', text: r.error === 'timeout' ? t('scm.timeout') : r.error });
        return;
      }
      if (r.message) {
        memory.drafts.set(repo, r.message);
        if (live.current.curDir === repo) {
          setText(r.message);
          inputRef.current?.focus();
        }
      }
    } finally {
      setBusyOp(null);
    }
  };
  const canCommit = !busy && !!text.trim() && staged.length + changes.length > 0;
  const repoFilePath = useCallback((rel: string) => {
    const dir = curDir ?? '';
    const base = parseRemoteFolder(root)?.path ?? root;
    const file = `${dir.replace(/[\\/]+$/, '')}/${rel}`;
    return relPath(base, file) ?? file;
  }, [curDir, root]);
  const toggleCommit = useCallback((c: ScmCommit) => {
    if (!curDir) return;
    const hash = c.hash;
    const dir = curDir;
    const cacheKey = `${dir}\0${hash}`;
    const opening = !expandedCommits.has(hash);
    setExpandedCommits(prev => {
      const next = new Set(prev);
      if (!next.delete(hash)) next.add(hash);
      return next;
    });
    if (!opening || memory.commitFiles.has(cacheKey) || loadingCommits.has(cacheKey)) return;
    setLoadingCommits(prev => { const next = new Set(prev); next.add(cacheKey); return next; });
    void project.scm(live.current.sessionId, { op: 'commitFiles', repo: dir, hash }).then(r => {
      setLoadingCommits(prev => { const next = new Set(prev); next.delete(cacheKey); return next; });
      if (r.error) {
        if (live.current.curDir !== dir) return;
        pushShellToast({ type: 'toast', level: 'error', text: r.error === 'timeout' ? t('scm.timeout') : r.error });
        setExpandedCommits(prev => { const next = new Set(prev); next.delete(hash); return next; });
        return;
      }
      const files = [...(r.files ?? [])].sort((a, b) => nameOf(a.path).localeCompare(nameOf(b.path)) || a.path.localeCompare(b.path));
      memory.commitFiles.set(cacheKey, files);
      setCommitFiles(prev => { const next = new Map(prev); next.set(cacheKey, files); return next; });
    });
  }, [curDir, expandedCommits, loadingCommits, memory]);
  const openCommitFile = useCallback((c: ScmCommit, f: ScmChange) => {
    if (!curDir) return;
    const path = repoFilePath(f.path);
    if (onOpenCommitFile) {
      onOpenCommitFile(path, { repo: curDir, hash: c.hash, short: c.short, file: f.path, ...(f.from ? { from: f.from } : {}), subject: c.subject });
    } else {
      onOpen(path);
    }
  }, [curDir, repoFilePath, onOpenCommitFile, onOpen]);
  const [ctxMenu, setCtxMenu] = useState<ScmMenuTarget>();
  const [ctxOpen, setCtxOpen] = useState(false);
  const ctxKey = ctxOpen ? ctxMenu?.key : undefined;
  const host = parseRemoteFolder(root);
  const absOf = useCallback((rel: string) => {
    const dir = (curDir ?? '').replace(/[\\/]+$/, '');
    return rel ? `${dir}/${rel}` : dir;
  }, [curDir]);
  const graphGrows = !fold.work && fold.graph;
  const acts: RowActs = useMemo(() => {
    const dir = curDir ?? '';
    return {
      open: c => onOpen(repoFilePath(c.path)),
      stage: paths => void act({ op: 'stage', repo: dir, paths }),
      unstage: paths => void act({ op: 'unstage', repo: dir, paths }),
      discard: paths => setAsking(paths),
      menu: setCtxMenu,
      menuKey: ctxKey,
    };
  }, [curDir, repoFilePath, act, onOpen, ctxKey]);
  const onMenuCapture = useCallback((e: ReactMouseEvent<HTMLElement>) => {
    if (!(e.target as Element).closest('[data-scm-menu]')) {
      setCtxMenu(undefined);
      setCtxOpen(false);
      e.stopPropagation();
    }
  }, []);
  const renderCtxMenu = (target: ScmMenuTarget): ReactNode[] => {
    if (target.kind === 'group') {
      return target.staged
        ? [ctxItem('unstage-all', Minus, t('scm.unstageAll'), () => acts.unstage([]))]
        : [
            ctxItem('stage-all', Plus, t('scm.stageAll'), () => acts.stage([])),
            ctxItem('discard-all', Undo2, t('scm.discardAll'), () => setAsking([]), { danger: true }),
          ];
    }
    const sysItems = (abs: string, termDir: string, proj: string, gone = false, dir = false): ReactNode[] => {
      const items: ReactNode[] = [
        ...(!gone && !/^([a-z]:)?[\\/]/i.test(proj) ? [ctxItem('reveal-tree', FolderTree, t('file.revealInTree'), () => panel.revealFile(root, proj, !!explorer))] : []),
        ...(!host ? [ctxItem('reveal', FolderSearch, revealLabel(), () => vscodeApi().postMessage({ type: 'openPath', path: abs, reveal: true }), { disabled: gone })] : []),
        ...(host && !gone && !dir ? [ctxItem('download', Download, t('file.download'), () => vscodeApi().postMessage({ type: 'openFile', sessionId, path: abs, download: true }))] : []),
        ...(terminal && !host ? [ctxItem('terminal', SquareTerminal, t('panel.menu.terminal'), () => panel.openTerminal(termDir))] : []),
      ];
      return items.length ? [ctxRule('sep-sys'), ...items] : [];
    };
    if (target.kind === 'dir') {
      const abs = absOf(target.path);
      return [
        target.staged
          ? ctxItem('unstage', Minus, t('scm.unstage'), () => acts.unstage(target.paths))
          : ctxItem('stage', Plus, t('scm.stage'), () => acts.stage(target.paths)),
        ...(!target.staged ? [ctxItem('discard', Undo2, t('scm.discard'), () => acts.discard(target.paths), { danger: true })] : []),
        ctxRule('sep-copy'),
        ctxItem('path', Copy, t('panel.menu.copyPath'), () => void navigator.clipboard.writeText(abs)),
        ctxItem('rel', CopySlash, t('panel.menu.copyRelPath'), () => void navigator.clipboard.writeText(target.path)),
        ...sysItems(abs, abs, repoFilePath(target.path), false, true),
      ];
    }
    const { change } = target;
    const gone = change.mark === 'D';
    const abs = absOf(change.path);
    const folderAbs = absOf(dirOf(change.path));
    const projPath = repoFilePath(change.path);
    if (target.kind === 'commitFile') {
      return [
        ctxItem('open-diff', FileDiff, t('scm.openChanges'), () => openCommitFile(target.commit, change)),
        ...(!gone ? [ctxItem('open-file', FileText, t('scm.openFile'), () => onOpen(projPath))] : []),
        ...(!gone && openEditor ? [ctxItem('editor', SquareArrowOutUpRight, t('panel.openFile'), () => openEditor(abs))] : []),
        ctxRule('sep-copy'),
        ...(!gone && onMention ? [ctxItem('mention', AtSign, t('panel.mention'), () => onMention(projPath))] : []),
        ctxItem('path', Copy, t('panel.menu.copyPath'), () => void navigator.clipboard.writeText(abs)),
        ctxItem('rel', CopySlash, t('panel.menu.copyRelPath'), () => void navigator.clipboard.writeText(change.path)),
        ...sysItems(abs, folderAbs, projPath, gone),
      ];
    }
    // Working tree / staged file change
    return [
      ctxItem('open', FileDiff, t('scm.openChanges'), () => acts.open(change)),
      ...(!gone && openEditor ? [ctxItem('editor', SquareArrowOutUpRight, t('panel.openFile'), () => openEditor(abs))] : []),
      ctxRule('sep-git'),
      target.staged
        ? ctxItem('unstage', Minus, t('scm.unstage'), () => acts.unstage([change.path]))
        : ctxItem('stage', Plus, t('scm.stage'), () => acts.stage([change.path])),
      ...(!target.staged ? [ctxItem('discard', Undo2, t('scm.discard'), () => acts.discard([change.path]), { danger: true })] : []),
      ctxRule('sep-copy'),
      ...(!gone && onMention ? [ctxItem('mention', AtSign, t('panel.mention'), () => onMention(projPath))] : []),
      ctxItem('path', Copy, t('panel.menu.copyPath'), () => void navigator.clipboard.writeText(abs)),
      ctxItem('rel', CopySlash, t('panel.menu.copyRelPath'), () => void navigator.clipboard.writeText(change.path)),
      ...sysItems(abs, folderAbs, projPath, gone),
    ];
  };
  const Changes = tree ? ChangeTree : ChangeList;
  const depthOf = (r: ScmRepo) => { let d = 0; for (let p = r.parent; p && d < 4; p = repos?.find(x => x.dir === p)?.parent) d++; return d; };
  const side = useMemo(() => (commits && cur ? sides(commits, { ...cur, ...status?.repo }) : undefined), [commits, cur, status]);
  const key = macOS ? '⌘⏎' : 'Ctrl+Enter';
  const messageLabel = t('scm.messageLabel');
  const locale = getLocale();
  const ago = useMemo(() => commitClock(locale), [locale]);

  return (
    <ContextMenu.Root open={ctxOpen} onOpenChange={open => { if (!open) setCtxMenu(undefined); setCtxOpen(open); }}>
    <ContextMenu.Trigger render={
      <div data-files-tab={explorer ? undefined : ''} data-tree data-scm aria-busy={busy || undefined} onContextMenuCapture={onMenuCapture}
        className={cn('absolute inset-0 flex flex-col pt-[var(--tree-top,var(--spacing-gap))] text-2 text-fg-2 [--row:var(--row-dense)]', !shown && 'invisible')} />
    }>
      {repos === undefined && <div className={SIDES}><EmptyRow>
        {reposError ? <><span className="truncate">{reposError === 'timeout' ? t('scm.timeout') : reposError}</span>
          <button type="button" onClick={refresh}>{t('common.retry')}</button></>
          : <span role="status">{nameOf(root)} · {t('settings.loading')}</span>}
      </EmptyRow></div>}
      {/* No repository here: the session's own changes are still worth the tab */}
      {repos && !repos.length && (
        <div className={cn('flex min-h-0 flex-1 flex-col', SIDES)}>
          {/* Untitled, as the repositories are: rows open the tab, not bare words over nothing */}
          {mine.length > 0
            ? <div ref={fadeList} style={EDGE} className="list-fade scroll-thin min-h-0 flex-1 overflow-auto pb-gap"><SessionChanges changes={mine} root={root} active={active} review={review} onOpen={onOpen} /></div>
            : <EmptyRow>{t('scm.noRepo')}</EmptyRow>}
        </div>
      )}
      {/* Untitled, the repositories open the tab as rows: the first thing under the tabs is a box (the picked row's fill),
          as the filter is in the Files tab. A folder with one repository keeps its row: the branch and the menu live there */}
      {!!repos?.length && (
        <div className={cn('shrink-0', SIDES)}>
          <div role="tree" aria-label={t('scm.repos')} className={cn('@container/repos scroll-thin', repos.length > 6 && 'max-h-[calc(6*var(--row))] overflow-y-auto')}>
            {repos.map(r => <RepoRow key={r.dir} sessionId={sessionId} repo={r} depth={depthOf(r)} picked={r.dir === cur?.dir} onPick={() => pickRepo(r.dir)} act={act} terminal={terminal} busyOp={busyOp} doneOp={doneOp} />)}
          </div>
          {/* The Pane title row below centres 12px glyphs in --row, adding ~7px optical slack above its ink; mt-gap balances the solid row edge above the rule against that slack below it. */}
          <div role="presentation" className={cn(RULE, 'mt-gap')} />
        </div>
      )}
      {/* The picked repository's work: the pane shows one repository at a time, so it is titled for what it holds. The
          message and the commit, then the changes in two groups */}
      {cur && (
        <div className={cn('flex min-h-0 flex-col', !graphGrows && 'flex-1', SIDES)}>
          {/* Put the list's scrollbar in the side inset, beyond the shared edge of the form and row fills. */}
          <Pane label={t('scm.changes')} open={fold.work} onToggle={() => flip('work')} grow={!graphGrows} bodyClassName="-mr-(--scrollbar-thin)"
            actions={<>
              <IconButton size="sm" className={cn(SECTION_ICON, PRESS, 'text-fg-3')} title={tree ? t('scm.viewList') : t('scm.viewTree')} aria-label={tree ? t('scm.viewList') : t('scm.viewTree')} onClick={() => { setViewSwitched(true); panel.setScmTree(!tree); }}>
                <span key={tree ? 'list' : 'tree'} className={cn('inline-flex', viewSwitched && 'fade-in')}>{tree ? <List strokeWidth={1.5} /> : <ListTree strokeWidth={1.5} />}</span>
              </IconButton>
              <IconButton size="sm" className={cn(SECTION_ICON, PRESS, END_ALIGN, 'text-fg-3')} title={t('common.refresh')} aria-label={t('common.refresh')} onClick={refresh}>
                <span className={cn('inline-flex items-center justify-center', refreshing && 'animate-spin live-spin')}><RefreshCw strokeWidth={1.5} /></span>
              </IconButton>
            </>}>
            {/* The title row's action boxes nearly fill --row, so pt-chip-gap keeps their hover fill off the message box by the
                same step that binds message + commit into one form (gap-chip-gap); pb-gap separates the form from the file list below. */}
            <div className="flex max-w-[100cqw] shrink-0 flex-col gap-chip-gap pt-chip-gap pb-gap">
              <div className="flex min-h-ctl items-start rounded-md border border-line bg-chip transition-colors focus-within:border-line-strong">
                {/* Keep the empty field one line at any width; only the draft can grow it. */}
                <textarea ref={inputRef} value={text} readOnly={generating} onChange={e => write(e.target.value)} rows={1} spellCheck={false}
                  placeholder={messageLabel} aria-label={messageLabel} title={t('scm.message', { key, branch: cur.branch ?? cur.head ?? '' })}
                  onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.nativeEvent.isComposing && canCommit) { e.preventDefault(); void commit(e.shiftKey ? 'push' : 'commit'); } }}
                  className={cn('block min-h-[calc(var(--ctl)-2px)] min-w-0 flex-1 resize-none bg-transparent py-[calc((var(--ctl)-2px-1lh)/2)] pr-0 pl-2 text-2 text-fg-1 outline-none [field-sizing:content] placeholder-shown:truncate placeholder:text-fg-3 transition-opacity', generating && 'opacity-50')} />
                <IconButton size="sm" disabled={busy || !(staged.length + changes.length)}
                  title={t(generating ? 'scm.generatingMessage' : 'scm.generateMessage')}
                  aria-label={t(generating ? 'scm.generatingMessage' : 'scm.generateMessage')}
                  onClick={() => void generateMessage()}
                  className={cn(SECTION_ICON, PRESS, 'my-[calc((var(--ctl)-2px-var(--ctl-sm))/2)] mr-[calc((var(--ctl)-2px-var(--ctl-sm))/2)] shrink-0 rounded-sm text-fg-3 hover:text-fg-1')}>
                  {generating ? <Spin className="size-3" /> : <WandSparkles strokeWidth={1.5} />}
                </IconButton>
              </div>
              <div className="flex items-stretch">
                <Button variant="primary" disabled={!canCommit} title={staged.length ? undefined : t('scm.commitAllHint')} onClick={() => void commit('commit')} className={cn('min-w-0 flex-1 justify-center rounded-r-none', PRESS)}>
                  {busyOp?.op === 'commit' ? <Spin /> : <Check strokeWidth={1.75} className="size-icon" />}{t('scm.commit')}
                </Button>
                <CommitMenu disabled={!canCommit} onPick={mode => void commit(mode)} />
              </div>
            </div>
            <div key={`list:${listScope}`} ref={fadeList} data-scm-scroll style={EDGE} onAnimationEnd={() => setViewSwitched(false)} className={cn('list-fade scroll-thin scroll-stable min-h-0 flex-1 overflow-auto pb-gap', viewSwitched && 'fade-in')}>
              <ScmFlip scope={listScope} layout={listLayout}>
                {staged.length > 0 && (
                  <Group id="staged" label={t('scm.staged')} count={staged.length} open={fold.staged} onToggle={() => flip('staged')}
                    menuOpen={ctxKey === 'group:staged'} onContextMenu={() => setCtxMenu({ kind: 'group', key: 'group:staged', staged: true })}
                    actions={<IconButton size="sm" className={PRESS} title={t('scm.unstageAll')} aria-label={t('scm.unstageAll')} onClick={() => acts.unstage([])}><Minus strokeWidth={1.5} /></IconButton>}>
                    <Changes changes={staged} staged label={t('scm.staged')} acts={acts} both={both} />
                  </Group>
                )}
                {changes.length > 0 && (
                  <Group id="changes" label={t('scm.unstaged')} count={changes.length} open={fold.changes} onToggle={() => flip('changes')}
                    menuOpen={ctxKey === 'group:changes'} onContextMenu={() => setCtxMenu({ kind: 'group', key: 'group:changes', staged: false })}
                    actions={<>
                      <IconButton size="sm" className={PRESS} title={t('scm.discardAll')} aria-label={t('scm.discardAll')} onClick={() => setAsking([])}><Undo2 strokeWidth={1.5} /></IconButton>
                      <IconButton size="sm" className={PRESS} title={t('scm.stageAll')} aria-label={t('scm.stageAll')} onClick={() => acts.stage([])}><Plus strokeWidth={1.5} /></IconButton>
                    </>}>
                    <Changes changes={changes} staged={false} label={t('scm.unstaged')} acts={acts} both={both} />
                  </Group>
                )}
                {status?.cut && <div style={stylesAt(0).row} className="flex min-h-row items-center text-3 text-fg-3">{t('scm.cut')}</div>}
                {/* A clean work tree still answers in the list, or the view switch above seems to do nothing */}
                {status && !status.cut && !staged.length && !changes.length && <EmptyRow>{t('scm.clean')}</EmptyRow>}
              </ScmFlip>
            </div>
          </Pane>
        </div>
      )}
      {/* The graph stays at the foot, folded until asked for, under a rule that fades at both ends */}
      {cur && (
        <div className={cn('flex min-h-0 flex-col pb-gap-half', graphGrows ? 'flex-1' : 'shrink-0', SIDES)}>
          <div role="presentation" className={RULE} />
          <Pane label={t('scm.graph')} open={fold.graph} onToggle={() => flip('graph')} grow={graphGrows}
            actions={<>
              <IconButton size="sm" title={t('scm.pull')} aria-label={t('scm.pull')} disabled={busy} onClick={() => void act({ op: 'pull', repo: cur.dir })} className={cn(SECTION_ICON, PRESS, 'text-fg-3 @max-[11rem]/pane:hidden')}>
                {busyOp?.op === 'pull' && busyOp.repo === cur.dir ? <Spin className="size-3" /> : doneOp?.op === 'pull' && doneOp.repo === cur.dir ? <DoneTick /> : <ArrowDownToLine strokeWidth={1.5} />}
              </IconButton>
              <IconButton size="sm" title={t('scm.push')} aria-label={t('scm.push')} disabled={busy} onClick={() => void act({ op: 'push', repo: cur.dir })} className={cn(SECTION_ICON, PRESS, END_ALIGN, 'text-fg-3 @max-[11rem]/pane:hidden')}>
                {busyOp?.op === 'push' && busyOp.repo === cur.dir ? <Spin className="size-3" /> : doneOp?.op === 'push' && doneOp.repo === cur.dir ? <DoneTick /> : <ArrowUpFromLine strokeWidth={1.5} />}
              </IconButton>
            </>}>
            <div key={cur.dir} ref={fadeGraph} style={EDGE} role="tree" aria-label={t('scm.graph')}
              className={cn(
                '@container/graph list-fade scroll-thin overflow-auto',
                // Opening a commit grows its files inside the scroller, never the whole graph upwards into Changes.
                graphGrows ? 'min-h-0 flex-1' : 'h-[calc(8*var(--row))] shrink-0',
              )}>
              {fold.graph && !commits && <EmptyRow>{graph?.error ? <>
                <span className="truncate">{graph.error === 'timeout' ? t('scm.timeout') : graph.error}</span>
                <button type="button" onClick={() => void loadLog(cur.dir)}>{t('common.retry')}</button>
              </> : <span role="status">{[cur.branch ?? cur.head, t('attach.loading')].filter(Boolean).join(' · ')}</span>}</EmptyRow>}
              {commits?.map((c, i) => {
                const incoming = side?.incoming.has(c.hash), local = side?.local.has(c.hash);
                const cacheKey = `${cur.dir}\0${c.hash}`;
                const expanded = expandedCommits.has(c.hash);
                const files = commitFiles.get(cacheKey) ?? memory.commitFiles.get(cacheKey);
                const isLoading = loadingCommits.has(cacheKey);
                const hasBody = expanded && (files !== undefined || isLoading);
                const commitReviewActive = activeCommit?.repo === cur.dir && activeCommit?.hash === c.hash && activeCommit.file === undefined;
                const isLast = i === commits.length - 1;
                return (
                  <div key={c.hash} data-commit role="treeitem" aria-expanded={expanded}>
                    <div
                      tabIndex={0}
                      role="button"
                      aria-expanded={expanded}
                      aria-selected={commitReviewActive || undefined}
                      title={`${c.short} ${c.author}\n${c.subject}`}
                      onClick={() => toggleCommit(c)}
                      onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); toggleCommit(c); } }}
                      className={cn(
                        'tree-row group/commit flex min-h-row cursor-pointer items-center gap-1.5 rounded-md pr-2 pl-2 outline-none focus-visible:ring-1 focus-visible:ring-focus hover:text-fg-1',
                        (expanded || commitReviewActive) && 'text-fg-1',
                      )}>
                      {/* The commit's dot stands in the icon column, the line through it joins the rows */}
                      <span className="relative flex w-icon shrink-0 justify-center self-stretch">
                        <i className={cn('absolute left-1/2 w-px -translate-x-1/2 bg-line-strong',
                          i === 0 ? (commits.length === 1 && !hasBody ? 'hidden' : 'top-1/2 bottom-0')
                          : (isLast && !hasBody) ? 'top-0 bottom-1/2'
                          : 'inset-y-0')} />
                        <i className={cn('relative my-auto size-[7px] rounded-full transition-colors',
                          incoming ? 'border-[1.5px] border-info bg-(--panel-bg)'
                          : local ? 'border-[1.5px] border-fg-2 bg-(--panel-bg)'
                          : expanded ? 'bg-fg-1' : 'bg-fg-3')} />
                      </span>
                      <span className={cn('min-w-0 truncate', incoming || local || expanded ? 'text-fg-1' : 'text-fg-2')}>{c.subject}</span>
                      <span className="flex-1" />
                      {c.refs?.slice(0, 2).map(r => <span key={r} className="max-w-[12ch] shrink-0 truncate rounded-sm bg-chip px-1 text-3 text-fg-2 @max-[17rem]/graph:hidden">{r}</span>)}
                      {isLoading && <Spin className="size-3 text-fg-3" />}
                      {!isLoading && onOpenCommitReview && (
                        <span className="hidden shrink-0 items-center group-hover/commit:flex focus-within:flex" onClick={e => e.stopPropagation()}>
                          <IconButton size="sm" className={PRESS} title={t('scm.openCommitChanges')} aria-label={t('scm.openCommitChanges')}
                            onClick={() => onOpenCommitReview({ repo: cur.dir, hash: c.hash, short: c.short, subject: c.subject })}>
                            <FileDiff strokeWidth={1.5} />
                          </IconButton>
                        </span>
                      )}
                      <span className="shrink-0 text-3 text-fg-3 tabular-nums @max-[12rem]/graph:hidden">{ago(c.time)}</span>
                    </div>
                    <Fold open={hasBody} rows="[data-commit-file]">
                      <div className="relative">
                        <i aria-hidden style={COMMIT_RAIL_LEFT}
                          className={cn('pointer-events-none absolute z-[1] w-px -translate-x-1/2 bg-line-strong', isLast ? 'top-0 bottom-2 opacity-60' : 'inset-y-0')} />
                        {isLoading && <Row role="status" style={COMMIT_FILE_LEAD} className="text-3 text-fg-3">{t('attach.loading')}</Row>}
                        {files && !files.length && (
                          <div data-commit-file style={COMMIT_FILE_LEAD} className="flex min-h-row items-center pr-2 text-3 text-fg-3">
                            {t('scm.noCommitChanges')}
                          </div>
                        )}
                        {files?.map(f => {
                          const fileActive = activeCommit?.repo === cur.dir && activeCommit?.hash === c.hash && activeCommit?.file === f.path;
                          const mkey = `commitFile:${c.hash}:${f.path}`;
                          return (
                            <Row key={f.path} role="treeitem" data-commit-file data-scm-menu="" data-menu-open={ctxKey === mkey || undefined} aria-selected={fileActive || undefined}
                              title={f.from ? `${f.from} → ${f.path}` : f.path}
                              onClick={() => openCommitFile(c, f)}
                              onContextMenu={() => setCtxMenu({ kind: 'commitFile', key: mkey, commit: c, change: f })}
                              style={COMMIT_FILE_LEAD}
                              className={cn(TREE_ROW, 'pr-0', fileActive ? 'text-fg-1' : 'hover:text-fg-1')}
                              lead={<FileGlyph name={f.path} />}
                              trailing={
                                <span className="flex shrink-0 items-center gap-0.5">
                                  {f.mark !== 'D' && (
                                    <span className="hidden items-center gap-0.5 group-hover/row:flex focus-within:flex" onClick={e => e.stopPropagation()}>
                                      <IconButton size="sm" className={PRESS} title={t('scm.openFile')} aria-label={t('scm.openFile')}
                                        onClick={() => onOpen(repoFilePath(f.path))}>
                                        <FileText strokeWidth={1.5} />
                                      </IconButton>
                                    </span>
                                  )}
                                  <span className={CHANGE_END}><span className={MARK_TEXT[tone(f.mark)]}>{f.mark}</span></span>
                                </span>
                              }>
                              <span className={cn('min-w-0 truncate', f.mark === 'D' && 'line-through')}>{nameOf(f.path)}</span>
                              <span className="min-w-0 flex-1 truncate text-3 text-fg-3 @max-sm/graph:hidden" dir="rtl"><bdi>{dirOf(f.path)}</bdi></span>
                            </Row>
                          );
                        })}
                      </div>
                    </Fold>
                  </div>
                );
              })}
              {commits && !commits.length && <EmptyRow>{t('scm.noCommits')}</EmptyRow>}
            </div>
          </Pane>
        </div>
      )}
      {/* Putting a tracked file back cannot be undone: asked first, with how many files it takes */}
      {asking && (
        <Dialog.Root open onOpenChange={open => { if (!open) setAsking(undefined); }} modal>
          <Dialog.Portal>
            <Dialog.Popup onScrimClick={() => setAsking(undefined)} className="absolute inset-0 z-40 flex items-center justify-center bg-scrim p-pad">
              <div className="flex w-full max-w-(--confirm-w,22rem) flex-col gap-gap rounded-lg border border-line bg-bg-1 p-pad shadow-pop">
                <Dialog.Title className="m-0 text-2 font-medium text-fg-1">{t('scm.discardTitle')}</Dialog.Title>
                <Dialog.Description className="m-0 text-2 text-fg-2">{t('scm.discardBody', { n: asking.length || changes.length })}</Dialog.Description>
                <div className="flex justify-end gap-gap-half">
                  <Button onClick={() => setAsking(undefined)}>{t('common.cancel')}</Button>
                  <Button variant="primary" onClick={() => { const paths = asking; setAsking(undefined); if (curDir) void act({ op: 'discard', repo: curDir, paths }); }}>{t('scm.discardConfirm')}</Button>
                </div>
              </div>
            </Dialog.Popup>
          </Dialog.Portal>
        </Dialog.Root>
      )}
    </ContextMenu.Trigger>
    <DropdownMenu.Portal><DropdownMenu.Positioner className="w-max min-w-pop-sm" collisionAvoidance={contextMenuCollision}><DropdownMenu.Popup finalFocus={false} onClick={e => e.stopPropagation()} onKeyDown={e => e.stopPropagation()} onContextMenu={e => e.stopPropagation()}>
      {ctxOpen && ctxMenu && renderCtxMenu(ctxMenu)}
    </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </ContextMenu.Root>
  );
});
