import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import type { GitMark, ProjectChange, ScmAsk, ScmBranch, ScmChange, ScmCommit, ScmMark, ScmRepo, ScmStatus } from '@acpira/shared/protocol';
import { parseRemoteFolder } from '@acpira/shared/remote';
import { ArrowDown, ArrowDownToLine, ArrowUp, ArrowUpFromLine, BookMarked, Check, ChevronDown, ChevronRight, CloudDownload, Ellipsis, Folder, FolderOpen, Folders, GitBranch, Layers, List, ListTree, MessageSquare, Minus, Pencil, Plus, RefreshCw, SquareTerminal, Undo2 } from 'lucide-react';
import { getLocale, t, useLocale } from '../i18n';
import { Button, IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { Command } from '../ui/Command';
import { Dialog } from '../ui/Dialog';
import { DropdownMenu } from '../ui/DropdownMenu';
import { OptionContent } from '../ui/Panel';
import { Popover } from '../ui/Popover';
import { Row } from '../ui/Row';
import { useScrollFade } from '../ui/useScrollFade';
import { macOS, pushShellToast } from '../desktop';
import { DiffStat } from '../chat/ToolCall';
import { lastRead, project, sameRead } from './api';
import { SECTION_ICON, TREE_ROW, stylesAt } from './FileTree';
import { FileGlyph, MARK_DOT, MARK_TEXT, buildTree, dirOf, markIndex, nameOf, relPath, type TreeNode } from './files';
import { panel, usePanelValue } from './store';

// The tool panel's source control tab (the conversation layout's panel, the files layout's explorer), picked in the LAB
// (lab/scm.preview, 2026-12): the project's repositories as rows at the top (the picked one's fill is the tab's first
// box, as the filter is in the Files tab), then the picked one's work (the message, the commit, staged and unstaged
// changes as a list or a tree), its graph folded at the foot. Every read and change is the engine's (scm.rs), asked per
// session: the engine resolves the session's project folders and runs the user's own git there

// A row's last slot is a small control's box ending on the fill's edge: a letter, a dot, a count or a button in it share
// one centre line down the tab, under the pane's own actions
const END = 'flex w-ctl-sm shrink-0 items-center justify-center';
// The rule between panes, fading at both ends (chat/SessionListSections.tsx PinDivider)
const RULE = 'h-px shrink-0 bg-linear-to-r from-transparent via-line to-transparent';
// The Files tab's insets in the tool panel; the explorer's own in the files layout (FileTree's fallbacks)
const SIDES = 'pr-[var(--tree-trail,var(--spacing-gap-half))] pl-[var(--tree-lead,var(--spacing-gap-half))]';
const EDGE = { '--edge-left': '0px', '--edge-right': '0px' } as CSSProperties;
// While a turn runs the agent is changing files: the lists follow it
const POLL_MS = 4000;
const GRAPH_ROWS = 100;

// R and C borrow the colours of the marks they are closest to: a rename is new under its name, a conflict needs a hand
const tone = (mark: ScmMark): GitMark => (mark === 'R' ? 'A' : mark === 'C' ? 'D' : mark);

// What a tab remembers across remounts (a session switch remounts the panel), per project root: the picked repository,
// the last answers painted at once and refreshed behind, and each repository's unsent message
interface Memory { picked?: string; repos?: ScmRepo[]; status: Map<string, ScmStatus>; drafts: Map<string, string>; session?: boolean }
const memories = new Map<string, Memory>();
const memoryOf = (root: string) => {
  let m = memories.get(root);
  if (!m) memories.set(root, m = { status: new Map(), drafts: new Map() });
  return m;
};

const Chevron = ({ open, depth }: { open: boolean; depth: number }) => (
  <span aria-hidden className="absolute inset-y-0 -ml-0.5 flex w-tree-chevron items-center text-fg-3" style={stylesAt(depth).chevron}>
    <ChevronRight strokeWidth={1.5} className={cn('size-4 transition-transform duration-(--dur-open) ease-out', open && 'rotate-90')} />
  </span>
);

// A pane's title, the app's own section label: its words on the leading edge of the boxes under it, its chevron after
// them under the pointer, its actions ending on the boxes' trailing edge
function Pane({ label, open, onToggle, actions, children, grow }: { label: string; open: boolean; onToggle: () => void; actions?: ReactNode; children?: ReactNode; grow?: boolean }) {
  return (
    <section className={cn('@container/pane flex min-h-0 flex-col', grow && open && 'flex-1')}>
      <div className="group/section flex min-h-row shrink-0 items-center pl-0.5 text-3" data-section>
        <button type="button" aria-expanded={open} onClick={onToggle} className="flex shrink-0 items-center gap-1 text-fg-3 transition-colors hover:text-fg-1">
          <span className="truncate">{label}</span>
          <ChevronRight strokeWidth={1.5} className={cn('size-3 shrink-0 opacity-0 transition-[rotate,opacity] duration-(--dur-open) group-hover/section:opacity-100 [:focus-visible>&]:opacity-100', open && 'rotate-90')} />
        </button>
        <span className="flex-1" />
        {actions && <span className="flex items-center gap-0.5">{actions}</span>}
      </div>
      {open && children}
    </section>
  );
}

// A group of changes, a row of the list as a tree's folder is: its count at its end where the files' letters stand, its
// actions before the count under the pointer
function Group({ label, count, open, onToggle, actions, children }: { label: string; count: number; open: boolean; onToggle: () => void; actions?: ReactNode; children?: ReactNode }) {
  return (
    <div role="group" aria-label={label}>
      <Row role="treeitem" aria-expanded={open} data-group onClick={onToggle} style={stylesAt(0).row} className={cn(TREE_ROW, 'pr-0 hover:text-fg-1')}
        trailing={
          <span className="flex shrink-0 items-center gap-0.5">
            <span className="hidden items-center gap-0.5 group-hover/row:flex focus-within:flex" onClick={e => e.stopPropagation()}>{actions}</span>
            <span className={cn(END, 'text-center text-3 text-fg-3 tabular-nums')}>{count}</span>
          </span>
        }>
        <Chevron open={open} depth={0} />
        <span className="min-w-0 truncate">{label}</span>
      </Row>
      {open && children}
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
function BranchPick({ sessionId, repo, act, className }: { sessionId: string; repo: ScmRepo; act: Act; className?: string }) {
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
        <button type="button" title={t('scm.checkout')} className={className}>
          <GitBranch className="size-3 shrink-0" strokeWidth={1.75} /><span className="truncate">{label}{repo.dirty ? '*' : ''}</span>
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
function RepoMenu({ repo, act, terminal }: { repo: ScmRepo; act: Act; terminal: boolean }) {
  const item = (Icon: typeof Check, label: string, run: () => void, trail?: number) => (
    <DropdownMenu.Item onClick={run}><OptionContent icon={<Icon strokeWidth={1.5} />} trail={trail ? <span className="shrink-0 text-3 text-fg-3 tabular-nums">{trail}</span> : undefined}>{label}</OptionContent></DropdownMenu.Item>
  );
  const at = { repo: repo.dir };
  return (
    <DropdownMenu.Root>
      <DropdownMenu.Trigger render={<IconButton size="sm" title={t('scm.more')} aria-label={t('scm.more')} className="ml-0.5 shrink-0 data-[popup-open]:bg-active"><Ellipsis strokeWidth={1.5} /></IconButton>} />
      <DropdownMenu.Portal><DropdownMenu.Positioner side="bottom" align="end" width="sm"><DropdownMenu.Popup aria-label={t('scm.more')}>
        {item(ArrowDownToLine, t('scm.pull'), () => void act({ op: 'pull', ...at }), repo.behind)}
        {item(ArrowUpFromLine, t('scm.push'), () => void act({ op: 'push', ...at }), repo.ahead)}
        {item(RefreshCw, t('scm.sync'), () => void act({ op: 'pull', ...at }, { op: 'push', ...at }))}
        {item(CloudDownload, t('scm.fetch'), () => void act({ op: 'fetch', ...at }))}
        {terminal && <>
          <DropdownMenu.Separator className="my-1 h-px bg-line" />
          {item(SquareTerminal, t('panel.menu.terminal'), () => { panel.openTerminal(repo.dir); })}
        </>}
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

// A repository: its name, then what it is on at the row's end (the branch with a star for uncommitted work, what waits
// to come in and go out, the row's menu). Short of room the row end gives way first, down to a floor it never spills
// past: the branch truncates, then the counts go, then the branch, and the name has the row
function RepoRow({ sessionId, repo, depth, picked, onPick, act, terminal }: { sessionId: string; repo: ScmRepo; depth: number; picked: boolean; onPick: () => void; act: Act; terminal: boolean }) {
  const Icon = repo.worktree ? Folders : BookMarked;
  const WORD = 'inline-flex h-ctl-sm min-w-0 items-center gap-1 rounded-md px-1 text-3 text-fg-2 transition-colors hover:bg-active hover:text-fg-1';
  // One nested in another (a work tree too) starts under its parent's name: one icon and one gap in
  const lead: CSSProperties | undefined = depth ? { paddingLeft: `calc(${depth} * (var(--spacing-icon) + var(--spacing-gap-half)) + var(--spacing-gap-half) + 2px)` } : undefined;
  return (
    <Row role="treeitem" aria-selected={picked} data-repo title={repo.dir} onClick={onPick} style={lead}
      className={cn(TREE_ROW, 'pr-0 pl-2 [&>.row-content]:min-w-[6ch] [&>.row-content]:flex-[0_1_auto] [&>.row-trailing]:min-w-0 [&>.row-trailing]:shrink-[3]', picked ? 'text-fg-1' : 'hover:text-fg-1')}
      lead={<Icon strokeWidth={1.5} className="size-icon" />}
      trailing={
        <span className="flex min-w-0 items-center" onClick={e => e.stopPropagation()}>
          <BranchPick sessionId={sessionId} repo={repo} act={act} className={cn(WORD, 'min-w-[calc(var(--spacing-icon)+5ch)] shrink @max-[12.5rem]/repos:hidden')} />
          {(repo.behind > 0 || repo.ahead > 0) && (
            <button type="button" title={t('scm.sync')} onClick={() => void act({ op: 'pull', repo: repo.dir }, { op: 'push', repo: repo.dir })} className={cn(WORD, 'shrink-0 @max-[15rem]/repos:hidden')}>
              <Counts behind={repo.behind} ahead={repo.ahead} />
            </button>
          )}
          <RepoMenu repo={repo} act={act} terminal={terminal} />
        </span>
      }>
      <span className="min-w-0 truncate">{repo.name}</span>
    </Row>
  );
}

interface RowActs { open: (c: ScmChange) => void; stage: (paths: string[]) => void; unstage: (paths: string[]) => void; discard: (paths: string[]) => void }

// What a changed row holds at its end: under the pointer, put the change back or move it across the staging line; always,
// its letter (a folder's dot)
function RowEnd({ mark, dir, staged, paths, acts }: { mark?: ScmMark; dir?: boolean; staged: boolean; paths: string[]; acts: RowActs }) {
  return (
    <span className="flex shrink-0 items-center gap-0.5">
      {/* Room only under the pointer: a narrow column keeps the names whole at rest */}
      <span className="hidden items-center gap-0.5 group-hover/row:flex focus-within:flex" onClick={e => e.stopPropagation()}>
        {!staged && <IconButton size="sm" title={t('scm.discard')} aria-label={t('scm.discard')} onClick={() => acts.discard(paths)}><Undo2 strokeWidth={1.5} /></IconButton>}
        <IconButton size="sm" title={staged ? t('scm.unstage') : t('scm.stage')} aria-label={staged ? t('scm.unstage') : t('scm.stage')} onClick={() => (staged ? acts.unstage(paths) : acts.stage(paths))}>
          {staged ? <Minus strokeWidth={1.5} /> : <Plus strokeWidth={1.5} />}
        </IconButton>
      </span>
      {mark && (
        <span className={END}>
          {dir ? <span className={cn('size-1.5 rounded-full opacity-80', MARK_DOT[tone(mark)])} /> : <span className={MARK_TEXT[tone(mark)]}>{mark}</span>}
        </span>
      )}
    </span>
  );
}

// The changes one row a file: its name then its folder, quiet, giving way first; a step inside their group
function ChangeList({ changes, staged, label, acts }: { changes: ScmChange[]; staged: boolean; label: string; acts: RowActs }) {
  const sorted = useMemo(() => [...changes].sort((a, b) => nameOf(a.path).localeCompare(nameOf(b.path)) || a.path.localeCompare(b.path)), [changes]);
  return (
    // A column too narrow for a useful folder drops it: a name and a letter read better than a name and "…t"
    <div role="tree" aria-label={label} className="@container">
      {sorted.map(c => (
        <Row key={c.path} role="treeitem" title={c.from ? `${c.from} → ${c.path}` : c.path} data-file onClick={() => acts.open(c)} style={stylesAt(1).row} className={cn(TREE_ROW, 'pr-0 hover:text-fg-1')}
          lead={<FileGlyph name={c.path} />} trailing={<RowEnd mark={c.mark} staged={staged} paths={[c.path]} acts={acts} />}>
          <span className={cn('min-w-0 truncate', c.mark === 'D' && 'line-through')}>{nameOf(c.path)}</span>
          <span className="min-w-0 flex-1 truncate text-3 text-fg-3 @max-sm:hidden" dir="rtl"><bdi>{dirOf(c.path)}</bdi></span>
        </Row>
      ))}
    </div>
  );
}

// A folder holding nothing but one folder shares its row with it (FileTree's chainEnd)
function chain(n: TreeNode): TreeNode {
  let at = n, name = n.name;
  while (at.children.length === 1 && at.children[0]!.dir) { at = at.children[0]!; name = `${name}/${at.name}`; }
  return { ...at, name };
}

// The same changes under their folders, drawn as the Files tab's tree (its chevron gutter and its steps)
function ChangeTree({ changes, staged, label, acts }: { changes: ScmChange[]; staged: boolean; label: string; acts: RowActs }) {
  const byPath = useMemo(() => new Map(changes.map(c => [c.path, c])), [changes]);
  const tree = useMemo(() => buildTree(changes.map(c => c.path)), [changes]);
  const look = useMemo(() => markIndex(Object.fromEntries(changes.map(c => [c.path, tone(c.mark)]))), [changes]);
  const [closed, setClosed] = useState<Set<string>>(new Set());
  const flip = (path: string) => setClosed(s => { const next = new Set(s); if (!next.delete(path)) next.add(path); return next; });
  const rows = (nodes: TreeNode[], depth: number): ReactNode => nodes.map(raw => {
    const n = raw.dir ? chain(raw) : raw;
    const change = n.dir ? undefined : byPath.get(n.path);
    const open = !closed.has(n.path);
    const parts = n.name.split('/');
    // A folder's actions take every change under it
    const paths = n.dir ? changes.filter(c => c.path.startsWith(`${n.path}/`)).map(c => c.path) : [n.path];
    return (
      <Fragment key={n.path}>
        <Row role="treeitem" aria-expanded={n.dir ? open : undefined} data-file={n.dir ? undefined : ''} title={change?.from ? `${change.from} → ${n.path}` : undefined} style={stylesAt(depth).row}
          className={cn(TREE_ROW, 'pr-0 hover:text-fg-1')} onClick={n.dir ? () => flip(n.path) : () => change && acts.open(change)}
          lead={n.dir ? (open ? <FolderOpen strokeWidth={1.5} className="size-icon" /> : <Folder strokeWidth={1.5} className="size-icon" />) : <FileGlyph name={n.name} />}
          trailing={<RowEnd mark={n.dir ? (look(n.path, true) as ScmMark | undefined) : change?.mark} dir={n.dir} staged={staged} paths={paths} acts={acts} />}>
          {n.dir && <Chevron open={open} depth={depth} />}
          <span className={cn('min-w-0 truncate', change?.mark === 'D' && 'line-through')}>
            {parts.map((part, i) => <Fragment key={i}>{i > 0 && <span className="text-fg-3">/</span>}{part}</Fragment>)}
          </span>
        </Row>
        {n.dir && open && rows(n.children, depth + 1)}
      </Fragment>
    );
  });
  return <div role="tree" aria-label={label}>{rows(tree, 1)}</div>;
}

function ago(at: number, locale: string): string {
  const s = Math.max(0, Math.round(Date.now() / 1000 - at));
  const rtf = new Intl.RelativeTimeFormat(locale, { numeric: 'auto', style: 'narrow' });
  if (s < 3600) return rtf.format(-Math.max(1, Math.floor(s / 60)), 'minute');
  if (s < 86400) return rtf.format(-Math.floor(s / 3600), 'hour');
  if (s < 86400 * 30) return rtf.format(-Math.floor(s / 86400), 'day');
  return new Intl.DateTimeFormat(locale, { year: 'numeric', month: 'numeric', day: 'numeric' }).format(at * 1000);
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
      <DropdownMenu.Trigger render={<Button variant="primary" aria-label={t('scm.commitMore')} title={t('scm.commitMore')} className="-ml-px w-ctl justify-center rounded-l-none px-0 data-[popup-open]:bg-active" />}>
        <ChevronDown strokeWidth={1.5} className="size-icon" />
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
  if (!changes.length) return <div className="flex min-h-row items-center pl-0.5 text-3 text-fg-3">{t('scm.sessionClean')}</div>;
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
  // The work tree changed under the Files tab's marks
  onChanged?: () => void;
  // What the viewer shows, lit in the session's own list: a file's path, or the review of them all
  active?: string;
  review?: boolean;
}

export const ScmTab = memo(function ScmTab({ sessionId, root, shown, running, explorer, onOpen, onChanged, active, review }: ScmTabProps) {
  useLocale();
  const memory = memoryOf(root);
  const tree = usePanelValue(s => s.scmTree);
  const terminal = usePanelValue(s => s.terminal);
  const [repos, setRepos] = useState(memory.repos);
  const [picked, setPicked] = useState(memory.picked);
  const cur = repos?.find(r => r.dir === picked) ?? repos?.[0];
  const [status, setStatus] = useState(() => (cur ? memory.status.get(cur.dir) : undefined));
  const [commits, setCommits] = useState<ScmCommit[]>();
  const [fold, setFold] = useState({ work: true, staged: true, changes: true, graph: false });
  const flip = (key: keyof typeof fold) => setFold(f => ({ ...f, [key]: !f[key] }));
  const [text, setText] = useState(() => (cur ? memory.drafts.get(cur.dir) ?? '' : ''));
  const [busy, setBusy] = useState(false);
  // The session's own changes instead of the repository's: the list the Files tab used to pin over its tree
  const [session, setSession] = useState(memory.session === true);
  const [mine, setMine] = useState<ProjectChange[]>(() => lastRead.changes.get(sessionId) ?? []);
  const [asking, setAsking] = useState<string[] | undefined>();
  const fadeList = useScrollFade<HTMLDivElement>(), fadeGraph = useScrollFade<HTMLDivElement>();
  const curDir = cur?.dir;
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
  const loadLog = useCallback(async (dir: string) => {
    const r = await project.scm(live.current.sessionId, { op: 'log', repo: dir, limit: GRAPH_ROWS });
    if (live.current.curDir === dir) setCommits(now => (sameRead(now, r.commits) ? now : r.commits ?? []));
  }, []);
  const load = useCallback(async (list = false) => {
    const { sessionId: id } = live.current;
    void project.changes(id).then(files => {
      if (live.current.sessionId !== id) return;
      lastRead.changes.set(id, files);
      setMine(now => (sameRead(now, files) ? now : files));
    });
    let dir = live.current.curDir;
    if (list || !dir) {
      const r = await project.scm(id, { op: 'repos' });
      // An engine from before this message, or one that went away: what is shown stays
      if (!r.repos || live.current.sessionId !== id) return;
      memory.repos = r.repos;
      setRepos(now => (sameRead(now, r.repos) ? now : r.repos));
      dir = r.repos.find(x => x.dir === dir)?.dir ?? r.repos[0]?.dir;
    }
    if (!dir) return;
    const r = await project.scm(id, { op: 'status', repo: dir });
    if (r.status && live.current.sessionId === id) take(r.status);
    if (live.current.graph) void loadLog(dir);
  }, [memory, take, loadLog]);

  // Read when the tab comes on screen and the session changes, again when a turn ends and when the window takes the
  // focus back (a commit made in a terminal), and on a clock while a turn runs
  useEffect(() => { if (shown) void load(true); }, [shown, sessionId, running, load]);
  useEffect(() => {
    if (!shown) return;
    const onFocus = () => void load(true);
    window.addEventListener('focus', onFocus);
    const timer = running ? setInterval(() => void load(), POLL_MS) : undefined;
    return () => { window.removeEventListener('focus', onFocus); clearInterval(timer); };
  }, [shown, running, load]);
  // Another repository picked: its last answer at once, its own message, a fresh read behind them
  useEffect(() => {
    if (!curDir) return;
    memory.picked = curDir;
    setStatus(memory.status.get(curDir));
    setText(memory.drafts.get(curDir) ?? '');
    setCommits(undefined);
    if (shown) void load();
  }, [curDir]);
  useEffect(() => { if (shown && fold.graph && curDir) void loadLog(curDir); }, [shown, fold.graph, curDir, loadLog]);

  const act: Act = useCallback(async (ask, then) => {
    setBusy(true);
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
      if (live.current.graph && 'repo' in ask) void loadLog(ask.repo);
      onChanged?.();
      return true;
    } finally {
      setBusy(false);
    }
  }, [load, loadLog, take, onChanged]);

  const staged = status?.staged ?? [], changes = status?.changes ?? [];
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
  const canCommit = !busy && !!text.trim() && staged.length + changes.length > 0;
  const acts: RowActs = useMemo(() => {
    const dir = curDir ?? '';
    const base = parseRemoteFolder(root)?.path ?? root;
    return {
      open: c => {
        const file = `${dir.replace(/[\\/]+$/, '')}/${c.path}`;
        onOpen(relPath(base, file) ?? file);
      },
      stage: paths => void act({ op: 'stage', repo: dir, paths }),
      unstage: paths => void act({ op: 'unstage', repo: dir, paths }),
      discard: paths => setAsking(paths),
    };
  }, [curDir, root, act, onOpen]);
  const Changes = tree ? ChangeTree : ChangeList;
  const depthOf = (r: ScmRepo) => { let d = 0; for (let p = r.parent; p && d < 4; p = repos?.find(x => x.dir === p)?.parent) d++; return d; };
  const side = useMemo(() => (commits && cur ? sides(commits, { ...cur, ...status?.repo }) : undefined), [commits, cur, status]);
  const key = macOS ? '⌘⏎' : 'Ctrl+Enter';
  const locale = getLocale();

  return (
    <div data-files-tab={explorer ? undefined : ''} data-tree data-scm aria-busy={busy || undefined}
      className={cn('absolute inset-0 flex flex-col pt-[var(--tree-top,var(--spacing-gap))] text-2 text-fg-2 [--row:var(--row-dense)]', !shown && 'invisible')}>
      {/* No repository here: the session's own changes are still worth the tab */}
      {repos && !repos.length && (
        <div className={cn('flex min-h-0 flex-1 flex-col', SIDES)}>
          {/* Untitled, as the repositories are: rows open the tab, not bare words over nothing */}
          {mine.length > 0
            ? <div ref={fadeList} style={EDGE} className="list-fade scroll-thin min-h-0 flex-1 overflow-auto pb-gap"><SessionChanges changes={mine} root={root} active={active} review={review} onOpen={onOpen} /></div>
            : <div className="flex min-h-row items-center pl-0.5 text-3 text-fg-3">{t('scm.noRepo')}</div>}
        </div>
      )}
      {/* Untitled, the repositories open the tab as rows: the first thing under the tabs is a box (the picked row's fill),
          as the filter is in the Files tab. A folder with one repository keeps its row: the branch and the menu live there */}
      {!!repos?.length && (
        <div className={cn('shrink-0 pb-gap-half', SIDES)}>
          <div role="tree" aria-label={t('scm.repos')} className="@container/repos scroll-thin max-h-[calc(6*var(--row))] overflow-auto">
            {repos.map(r => <RepoRow key={r.dir} sessionId={sessionId} repo={r} depth={depthOf(r)} picked={r.dir === cur?.dir} onPick={() => setPicked(r.dir)} act={act} terminal={terminal} />)}
          </div>
          <div role="presentation" className={cn(RULE, 'mt-gap-half')} />
        </div>
      )}
      {/* The picked repository's work: the pane shows one repository at a time, so it is titled for what it holds. The
          message and the commit, then the changes in two groups */}
      {cur && (
        <div className={cn('flex min-h-0 flex-1 flex-col', SIDES)}>
          <Pane label={t('scm.changes')} open={fold.work} onToggle={() => flip('work')} grow
            actions={<>
              <IconButton size="sm" className={cn(SECTION_ICON, 'aria-pressed:bg-active aria-pressed:text-fg-1')} title={t('scm.sessionOnly')} aria-label={t('scm.sessionOnly')} aria-pressed={session}
                onClick={() => { memory.session = !session; setSession(!session); }}><MessageSquare strokeWidth={1.5} /></IconButton>
              <IconButton size="sm" className={SECTION_ICON} title={tree ? t('scm.viewList') : t('scm.viewTree')} aria-label={tree ? t('scm.viewList') : t('scm.viewTree')} onClick={() => panel.setScmTree(!tree)}>
                {tree ? <List strokeWidth={1.5} /> : <ListTree strokeWidth={1.5} />}
              </IconButton>
              <IconButton size="sm" className={SECTION_ICON} title={t('common.refresh')} aria-label={t('common.refresh')} onClick={() => void load(true)}><RefreshCw strokeWidth={1.5} /></IconButton>
            </>}>
            {session && <div ref={fadeList} style={EDGE} className="list-fade scroll-thin min-h-0 flex-1 overflow-auto py-gap-half"><SessionChanges changes={mine} root={root} active={active} review={review} onOpen={onOpen} /></div>}
            {!session && <div className="flex shrink-0 flex-col gap-gap-half py-gap-half">
              <textarea value={text} onChange={e => write(e.target.value)} rows={1} spellCheck={false} placeholder={t('scm.message', { key, branch: cur.branch ?? cur.head ?? '' })} aria-label={t('scm.messageLabel')}
                onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.nativeEvent.isComposing && canCommit) { e.preventDefault(); void commit(e.shiftKey ? 'push' : 'commit'); } }}
                className="block min-h-ctl w-full resize-none rounded-md border border-line bg-chip px-2 py-[calc((var(--ctl)-2px-1lh)/2)] text-2 text-fg-1 outline-none [field-sizing:content] placeholder:text-fg-3 focus:border-line-strong" />
              <div className="flex items-stretch">
                <Button variant="primary" disabled={!canCommit} title={staged.length ? undefined : t('scm.commitAllHint')} onClick={() => void commit('commit')} className="min-w-0 flex-1 justify-center rounded-r-none">
                  <Check strokeWidth={1.75} className="size-icon" />{t('scm.commit')}
                </Button>
                <CommitMenu disabled={!canCommit} onPick={mode => void commit(mode)} />
              </div>
            </div>}
            {!session && <div ref={fadeList} style={EDGE} className="list-fade scroll-thin min-h-0 flex-1 overflow-auto pb-gap">
              {staged.length > 0 && (
                <Group label={t('scm.staged')} count={staged.length} open={fold.staged} onToggle={() => flip('staged')}
                  actions={<IconButton size="sm" title={t('scm.unstageAll')} aria-label={t('scm.unstageAll')} onClick={() => acts.unstage([])}><Minus strokeWidth={1.5} /></IconButton>}>
                  <Changes changes={staged} staged label={t('scm.staged')} acts={acts} />
                </Group>
              )}
              {changes.length > 0 && (
                <Group label={t('scm.unstaged')} count={changes.length} open={fold.changes} onToggle={() => flip('changes')}
                  actions={<>
                    <IconButton size="sm" title={t('scm.discardAll')} aria-label={t('scm.discardAll')} onClick={() => setAsking([])}><Undo2 strokeWidth={1.5} /></IconButton>
                    <IconButton size="sm" title={t('scm.stageAll')} aria-label={t('scm.stageAll')} onClick={() => acts.stage([])}><Plus strokeWidth={1.5} /></IconButton>
                  </>}>
                  <Changes changes={changes} staged={false} label={t('scm.unstaged')} acts={acts} />
                </Group>
              )}
              {status && !staged.length && !changes.length && <div className="flex min-h-row items-center pl-0.5 text-3 text-fg-3">{t('scm.clean')}</div>}
              {status?.cut && <div className="flex min-h-row items-center pl-0.5 text-3 text-fg-3">{t('scm.cut')}</div>}
            </div>}
          </Pane>
        </div>
      )}
      {/* The graph stays at the foot, folded until asked for, under a rule that fades at both ends */}
      {cur && (
        <div className={cn('shrink-0 pb-gap-half', SIDES)}>
          <div role="presentation" className={cn(RULE, 'mb-gap-half')} />
          <Pane label={t('scm.graph')} open={fold.graph} onToggle={() => flip('graph')}
            actions={<>
              <IconButton size="sm" title={t('scm.pull')} aria-label={t('scm.pull')} disabled={busy} onClick={() => void act({ op: 'pull', repo: cur.dir })} className={cn(SECTION_ICON, '@max-[11rem]/pane:hidden')}><ArrowDownToLine strokeWidth={1.5} /></IconButton>
              <IconButton size="sm" title={t('scm.push')} aria-label={t('scm.push')} disabled={busy} onClick={() => void act({ op: 'push', repo: cur.dir })} className={cn(SECTION_ICON, '@max-[11rem]/pane:hidden')}><ArrowUpFromLine strokeWidth={1.5} /></IconButton>
            </>}>
            <div ref={fadeGraph} style={EDGE} role="list" aria-label={t('scm.graph')} className="@container/graph list-fade scroll-thin max-h-[calc(8*var(--row))] overflow-auto">
              {commits?.map((c, i) => {
                const incoming = side?.incoming.has(c.hash), local = side?.local.has(c.hash);
                return (
                  <div key={c.hash} role="listitem" title={`${c.short} ${c.author}\n${c.subject}`} className="tree-row flex min-h-row items-center gap-1.5 rounded-md px-2 hover:text-fg-1">
                    {/* The commit's dot stands in the icon column, the line through it joins the rows */}
                    <span className="relative flex w-icon shrink-0 justify-center self-stretch">
                      <i className={cn('absolute left-1/2 w-px -translate-x-1/2 bg-line-strong', i === 0 ? 'top-1/2 bottom-0' : i === commits.length - 1 ? 'top-0 bottom-1/2' : 'inset-y-0', commits.length === 1 && 'hidden')} />
                      <i className={cn('relative my-auto size-[7px] rounded-full', incoming ? 'border-[1.5px] border-info bg-(--panel-bg)' : local ? 'border-[1.5px] border-fg-2 bg-(--panel-bg)' : 'bg-fg-3')} />
                    </span>
                    <span className={cn('min-w-0 truncate', incoming || local ? 'text-fg-1' : 'text-fg-2')}>{c.subject}</span>
                    <span className="flex-1" />
                    {c.refs?.slice(0, 2).map(r => <span key={r} className="max-w-[12ch] shrink-0 truncate rounded-sm bg-chip px-1 text-3 text-fg-2 @max-[17rem]/graph:hidden">{r}</span>)}
                    <span className="shrink-0 text-3 text-fg-3 tabular-nums @max-[12rem]/graph:hidden">{ago(c.time, locale)}</span>
                  </div>
                );
              })}
              {commits && !commits.length && <div className="flex min-h-row items-center pl-0.5 text-3 text-fg-3">{t('scm.noCommits')}</div>}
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
    </div>
  );
});
