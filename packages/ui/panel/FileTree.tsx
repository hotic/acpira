import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type DragEvent as ReactDragEvent, type MouseEvent as ReactMouseEvent, type ReactNode } from 'react';
import { ContextMenu } from '@base-ui/react/context-menu';
import type { FileHit, GitMark, ProjectEdit, ProjectEntry } from '@acpira/shared/protocol';
import { parseRemoteFolder } from '@acpira/shared/remote';
import { AtSign, ChevronRight, ChevronsDownUp, Copy, CopySlash, Crosshair, Download, FilePlus, Folder, FolderOpen, FolderPlus, FolderSearch, FolderTree, Pencil, Plus, RotateCw, Search, SquareArrowOutUpRight, SquareTerminal, Trash2, X } from 'lucide-react';
import type { MsgKey } from '@acpira/shared/i18n/core';
import { t, useLocale } from '../i18n';
import { Button, IconButton } from '../ui/Button';
import { DropdownMenu } from '../ui/DropdownMenu';
import { OptionContent } from '../ui/Panel';
import { StableText } from '../ui/StableText';
import { imeKey } from '../ui/ime';
import { Row } from '../ui/Row';
import { cn } from '../ui/cn';
import { useScrollFade } from '../ui/useScrollFade';
import { fileUriOf, folderUriOf, nameOf as uriName } from '../chat/drafts';
import { carryDrafts } from '../chat/pageDrag';
import { contextMenuCollision } from '../chat/SessionMenu';
import { macOS, pushShellToast, windowsOS } from '../desktop';
import { vscodeApi } from '../vscodeApi';
import { lastRead, project, sameRead, shellResizeIdleIn, type DirListing } from './api';
import { FileGlyph, MARK_DOT, MARK_TEXT, absPath, buildTree, dirOf, nameOf, projectPath, type MarkLookup, type TreeNode } from './files';
import { panel } from './store';
import { useNearBlocks } from './nearBlocks';
import { isChatRoot } from './chat';
import { NAV_ROW } from '../chat/NavRows';

// The Files tab's tree (picked in the LAB, 2026-10-23): a filter over the project's folders, open folders sticking under
// their ancestors, git marks at rest and an @ on hover. What changed is the source control tab's (Scm.tsx): the tree is
// the files, as an editor's explorer is. Folders are listed
// one at a time as they open (projectDir); the filter searches the whole project with the composer's @ index

// The fill is one tint over a base (panel.css .tree-row): hover and selection only change the tint. The lead glyph sits a
// pixel low: centred on the line box it rode high beside the names' lowercase letters (as the session list's project folder),
// and a step brighter than a row's own: the glyphs are the tree's left line, the chevrons before them stay dim.
// Top padding (pt-0.5 inside the 20px border-box lead) shifts the centred icon down by 1px without allocating a CSS transform
// RenderLayer per row; only folder rows add `relative` / `sticky` for their absolute chevron.
export const TREE_ROW = 'tree-row group/row cursor-pointer gap-1.5 rounded-md pr-2 [&>.row-lead]:w-icon [&>.row-lead]:pt-0.5 [&>.row-lead]:text-fg-2';
// Share the indent and sticky offsets among all rows at the same depth.
const depthStyles = new Map<number, { row: CSSProperties; chevron: CSSProperties; sticky: CSSProperties }>();
export function stylesAt(depth: number) {
  let styles = depthStyles.get(depth);
  if (!styles) {
    const row = { paddingLeft: `calc(var(--gap) / 2 + var(--tree-chevron) + ${depth} * var(--tree-indent))` };
    styles = {
      row,
      chevron: { left: `calc(var(--gap) / 2 + ${depth} * var(--tree-indent))` },
      sticky: { ...row, top: `calc(${depth} * var(--row) - var(--tree-clipped, 0px))`, zIndex: STUCK_Z - depth },
    };
    depthStyles.set(depth, styles);
  }
  return styles;
}

function Highlighted({ text, query }: { text: string; query: string }) {
  const at = query ? text.toLowerCase().indexOf(query) : -1;
  if (at < 0) return <>{text}</>;
  return <>{text.slice(0, at)}<span className="rounded-xs bg-focus/25 text-fg-strong">{text.slice(at, at + query.length)}</span>{text.slice(at + query.length)}</>;
}

const FOLD_OPEN: CSSProperties = { gridTemplateRows: 'minmax(0, 1fr)', opacity: 1 };
const FOLD_CLOSED: CSSProperties = { gridTemplateRows: 'minmax(0, 0fr)', opacity: 0 };

// One column that may shrink (a track sized to its content let long names push past the pane), clipped rather than hidden
// (a hidden box would become the scroll container of the sticky rows inside)
function Fold({ open, children }: { open: boolean; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[minmax(0,1fr)] items-start overflow-clip transition-[grid-template-rows,opacity] duration-(--dur-open) ease-out" style={open ? FOLD_OPEN : FOLD_CLOSED}>
      <div className="min-w-0">{children}</div>
    </div>
  );
}

// What the tree's menu was opened on: a row, or the project folder itself (an empty path) for the space around the rows
interface MenuTarget { path: string; dir: boolean }
// The name being typed in the tree: a row's new one, or that of a new entry in the folder `parent`
type Editing = { kind: 'rename'; path: string } | { kind: 'create'; parent: string; dir: boolean };

// A name typed in place of a row's: ⏎ or leaving it commits, Esc gives up (undefined). A file's extension starts unselected
function NameInput({ initial, file, onDone }: { initial: string; file: boolean; onDone: (name: string | undefined) => void }) {
  const ref = useRef<HTMLInputElement>(null);
  const done = useRef(false);
  const [value, setValue] = useState(initial);
  useEffect(() => {
    const dot = file ? initial.lastIndexOf('.') : -1;
    ref.current?.focus();
    ref.current?.setSelectionRange(0, dot > 0 ? dot : initial.length);
  }, []);
  const finish = (v: string | undefined) => {
    if (done.current) return;
    done.current = true;
    // Release the block's focus pin before Enter or Escape removes the input.
    ref.current?.blur();
    onDone(v);
  };
  return (
    <input ref={ref} value={value} spellCheck={false} aria-label={t('panel.edit.name')}
      onChange={e => setValue(e.target.value)}
      onClick={e => e.stopPropagation()}
      // The field keeps the system's own menu
      onContextMenu={e => e.stopPropagation()}
      onKeyDown={e => {
        e.stopPropagation();
        if (imeKey(e.nativeEvent)) return;
        if (e.key === 'Enter') finish(value);
        if (e.key === 'Escape') finish(undefined);
      }}
      onBlur={() => finish(value)}
      className="min-w-0 flex-1 bg-transparent px-0 text-2 text-fg-1 outline-none" />
  );
}

// Successful listings belong to the project. A transient read error belongs only to the session that received it.
type TreeDirs = Record<string, (DirListing & { failedSession?: string }) | undefined>;

interface RowActions {
  toggle: (path: string, row: HTMLElement) => void;
  open: (path: string) => void;
  // Starts a row's drag into a composer
  drag: (path: string, dir: boolean, e: ReactDragEvent<HTMLElement>) => void;
  commit: (name: string | undefined) => void;
  // Starts typing a new file's name at the root
  create: () => void;
  // Reads a folder whose listing failed again
  retry: (dir: string) => void;
}

interface BranchCtx {
  dirs: TreeDirs;
  sessionId: string;
  expanded: Set<string>;
  // Folders opened at least once keep their rows mounted, so closing them can animate
  seen: Set<string>;
  mark: MarkLookup;
  active?: string;
  query: string;
  actions: RowActions;
  // An empty chat offers its first file in the explorer and explains the empty folder in the tool panel.
  emptyChat?: 'explorer' | 'panel';
  // The row whose menu is open keeps its hover fill, as does one whose name is being typed
  menu?: string;
  editing?: Editing;
}

// Stuck folders stack with the outer ones on top: a deeper folder whose rows have scrolled by is pushed up out of its
// slot and has to slide under its ancestors (an equal z-index painted it over them, later in the DOM, in reverse order)
const STUCK_Z = 50;
// Only the outer levels stick: every open folder of a deep path stuck left a few rows of the list free, and the middle
// of the list, where a revealed file goes, lay under them
const STUCK_MAX = 7;

// A folder holding nothing but one folder shares its row with it (`main/kotlin/com`), as far down as that goes: a package
// path otherwise costs a level, and a stuck row, per segment. The row is the last folder's (its path, mark and menu) and
// only opening and closing go to the first one. Known as far as the folders were read, so FileTree reads on down the chain
const CHAIN_MAX = 12;
const onlyFolder = (l: DirListing | undefined) => (l && !l.error && l.entries.length === 1 && l.entries[0]!.dir ? l.entries[0]!.name : undefined);
function chainEnd(path: string, dirs: Record<string, DirListing | undefined>): string {
  // The cap ends a folder that links to itself
  for (let n = 1, only = onlyFolder(dirs[path]); only !== undefined && n < CHAIN_MAX; n++, only = onlyFolder(dirs[path])) path = `${path}/${only}`;
  return path;
}

// Why a folder was not listed, in the reader's words; anything unnamed is the engine's own message
const listError = (error: string) => (error === 'timeout' ? t('panel.error.timeout') : error === 'missing' ? t('panel.error.folderMissing') : t('panel.error.other', { error }));

const FOLDER_CLOSED = <Folder strokeWidth={1.5} className="size-icon" />;
const FOLDER_OPEN = <FolderOpen strokeWidth={1.5} className="size-icon" />;

// `name` is what the row reads: a folder sharing its row with the ones above it (chainEnd) is named from `head`, the first
// of them, down to itself
const TreeRow = memo(function TreeRow({ name, path, dir, head, depth, open, mark, selected, renaming, menuOpen, query, actions }: {
  name: string; path: string; dir: boolean; head?: string; depth: number; open: boolean; mark?: GitMark;
  selected: boolean; renaming: boolean; menuOpen: boolean; query: string; actions: RowActions;
}) {
  useLocale();
  const ignored = mark === 'I';
  const stuck = dir && open && depth < STUCK_MAX;
  const styles = stylesAt(depth);
  const slash = name.lastIndexOf('/');
  const parts = !renaming && slash !== -1 ? name.split('/') : undefined;
  return (
    <Row role="treeitem" aria-expanded={dir ? open : undefined} aria-selected={selected} data-path={path} data-dir={dir || undefined} data-depth={depth} data-sticky={stuck || undefined}
      data-menu-open={menuOpen || renaming || undefined}
      draggable={!renaming}
      onDragStart={renaming ? undefined : e => actions.drag(path, dir, e)}
      style={stuck ? styles.sticky : styles.row}
      onClick={e => { if (!dir) actions.open(path); else if (head !== undefined) actions.toggle(head, e.currentTarget); }}
      // `sticky` as a class: the rows' `relative` utility outranks a position set in panel.css's components layer, which
      // left open folders relative and pushed each one down by its own sticky offset over its first child. An ignored row
      // dims its content, not itself: a stuck one has to stay opaque over the rows scrolling under it
      // A marked row ends in the mark's slot, which stands under the section's last action: the slot is the row's end
      className={cn(TREE_ROW, dir && !stuck && 'relative', mark && !ignored && 'pr-0', stuck && 'sticky', selected ? 'text-fg-1' : 'hover:text-fg-1', ignored && '*:opacity-50')}
      lead={dir ? (open ? FOLDER_OPEN : FOLDER_CLOSED) : <FileGlyph name={name} />}
      trailing={
        // The git mark; a row reaches the composer by dragging it there or through its menu
        mark && !ignored ? (
          <span className="flex w-ctl-sm items-center justify-center">
            {dir
              ? <span title={t(`panel.mark.${mark}` as MsgKey)} className={cn('size-1.5 rounded-full opacity-80', MARK_DOT[mark])} />
              : <span title={t(`panel.mark.${mark}` as MsgKey)} className={MARK_TEXT[mark]}>{mark}</span>}
          </span>
        ) : undefined
      }>
      {dir && (
        // The chevron fills its slot from the leading side, pulled out by its own blank margin: an open one's ink starts on
        // the line the section labels' rows put their glyphs on
        <span aria-hidden className="absolute inset-y-0 -ml-0.5 flex w-tree-chevron items-center text-fg-3" style={styles.chevron}>
          <ChevronRight strokeWidth={1.5} className={cn('size-4 transition-transform duration-(--dur-open) ease-out', open && 'rotate-90')} />
        </span>
      )}
      {stuck && <span aria-hidden data-stuck-edge className="pointer-events-none absolute inset-x-0 -bottom-px h-px bg-line opacity-0" />}
      {/* A shared row renames its last folder: the ones above it stay beside the field */}
      {renaming && slash !== -1 && <span className="shrink-0 text-fg-3">{name.slice(0, slash + 1)}</span>}
      {renaming
        ? <NameInput initial={name.slice(slash + 1)} file={!dir} onDone={actions.commit} />
        : <span className={cn('min-w-0 truncate', mark && !dir && !ignored && MARK_TEXT[mark], mark === 'D' && 'line-through')}>
            {parts ? parts.map((part, i) => <Fragment key={i}>{i > 0 && <span className="text-fg-3">/</span>}<Highlighted text={part} query={query} /></Fragment>)
              : <Highlighted text={name} query={query} />}
          </span>}
    </Row>
  );
});

// File rows in a large directory are chunked so off-screen files skip layout and paint while keeping exact height, and a
// block gets its rows only near the visible part of the tree (nearBlocks.ts): opening a folder of 3000 files built every
// row at once, a quarter-second frame
const TREE_BLOCK = 20;

const treeBlockStyles = Array.from({ length: TREE_BLOCK + 1 }, (_, rows) => ({ '--tree-block-rows': rows } as CSSProperties));

interface ListedFile { name: string; path: string }

// Scrolling a new block into range only mounts its rows. Scalar active/rename/menu props isolate row updates.
const FileRows = memo(function FileRows({ files, depth, active, rename, menu, query, mark, actions }: {
  files: ListedFile[]; depth: number; active?: string; rename?: string; menu?: string;
  query: string; mark: MarkLookup; actions: RowActions;
}) {
  return <>{files.map(({ name, path }) => <TreeRow key={path} name={name} path={path} dir={false} depth={depth} open={false}
    mark={mark(path, false)} selected={active === path} renaming={rename === path} menuOpen={menu === path} query={query} actions={actions} />)}</>;
});

// The project as listed so far: a folder's rows once it was opened, loaded on demand
function Branch({ dir, depth, ctx }: { dir: string; depth: number; ctx: BranchCtx }) {
  const { near, watch } = useNearBlocks('[role="tree"]', 3, true);
  const [focusedBlock, setFocusedBlock] = useState<number>();
  const listing = ctx.dirs[dir];
  const { folders, fileBlocks, fileBlockAt } = useMemo(() => {
    const folders: ProjectEntry[] = [];
    const fileBlocks: ListedFile[][] = [];
    const fileBlockAt = new Map<string, number>();
    for (const entry of listing?.entries ?? []) {
      if (entry.dir) { folders.push(entry); continue; }
      let block = fileBlocks.at(-1);
      if (!block || block.length === TREE_BLOCK) { block = []; fileBlocks.push(block); }
      const path = joinPath(dir, entry.name);
      block.push({ name: entry.name, path });
      if (!fileBlockAt.has(path)) fileBlockAt.set(path, fileBlocks.length - 1);
    }
    return { folders, fileBlocks, fileBlockAt };
  }, [listing, dir]);
  // A reveal needs its row before it scrolls. A menu or rename keeps its target even if the reader scrolls away.
  const activeBlock = ctx.active && dirOf(ctx.active) === dir ? fileBlockAt.get(ctx.active) ?? -1 : -1;
  const rename = ctx.editing?.kind === 'rename' ? ctx.editing.path : undefined;
  const renameBlock = rename === undefined ? undefined : fileBlockAt.get(rename);
  const menuBlock = ctx.menu === undefined ? undefined : fileBlockAt.get(ctx.menu);
  // The first action and its input follow the navigation rows above the divider, without a disclosure gutter.
  const solo = ctx.emptyChat === 'explorer';
  const createRow = solo ? `${NAV_ROW} tree-row cursor-pointer [&>.row-lead]:-mr-gap-half` : TREE_ROW;
  const createStyle = solo ? undefined : stylesAt(depth).row;
  const creating = ctx.editing?.kind === 'create' && ctx.editing.parent === dir
    ? <Row role="treeitem" data-menu-open="" className={cn(createRow, 'text-fg-1')} style={createStyle} lead={ctx.editing.dir ? FOLDER_CLOSED : <FileGlyph name="" />}>
        <NameInput initial="" file={!ctx.editing.dir} onDone={ctx.actions.commit} />
      </Row>
    : null;
  if (!listing || (listing.failedSession !== undefined && listing.failedSession !== ctx.sessionId)) return creating;
  if (listing.error || !listing.entries.length) {
    if (creating) return creating;
    // A failed read is a row too: what went wrong beside the glyph that reads it again. The
    // engine's own message can outrun the column, so the title carries all of it
    if (listing.error) {
      const why = listError(listing.error);
      return (
        <Row role="treeitem" data-read-failed onClick={() => ctx.actions.retry(dir)} title={why} className={cn(TREE_ROW, 'text-fg-3 hover:text-fg-1 [&>.row-lead]:text-inherit')} style={stylesAt(depth).row}
          lead={<RotateCw strokeWidth={1.5} className="size-icon" aria-label={t('common.retry')} />}>
          <span className="truncate">{why}</span>
        </Row>
      );
    }
    // Empty subfolders stay quiet when expanded (VS Code style): the open chevron and folder icon speak for themselves
    if (dir) return null;
    // Empty root matches SCM's centered empty pane so switching tabs keeps one visual grammar
    return (
      <div data-empty-root className="flex flex-1 flex-col items-center justify-center gap-gap px-pad pb-12 text-center text-3 text-fg-3">
        <span aria-hidden className="opacity-60"><FolderOpen strokeWidth={1.5} className="size-5" /></span>
        <span>{t(ctx.emptyChat ? 'panel.chatEmpty' : 'panel.emptyFolder')}</span>
        {ctx.emptyChat !== 'panel' && (
          <Button size="sm" variant="secondary" onClick={ctx.actions.create}>
            <Plus strokeWidth={1.5} className="size-icon" />{t('panel.menu.newFile')}
          </Button>
        )}
      </div>
    );
  }
  return <>
    {creating}
    {folders.map(e => {
      const path = joinPath(dir, e.name);
      const open = ctx.expanded.has(path);
      const end = chainEnd(path, ctx.dirs);
      const listed = !!ctx.dirs[end];
      const selected = ctx.active === end || (ctx.active !== undefined && chainEnd(ctx.active, ctx.dirs) === end);
      return (
        <div key={path}>
          <TreeRow name={end.slice(path.length - e.name.length)} path={end} dir head={path} depth={depth} open={open}
            mark={ctx.mark(end, true)} selected={selected} renaming={rename === end} menuOpen={ctx.menu === end} query={ctx.query} actions={ctx.actions} />
          <Fold open={open && listed}>{(open || ctx.seen.has(path)) && <Branch dir={end} depth={depth + 1} ctx={ctx} />}</Fold>
        </div>
      );
    })}
    {fileBlocks.map((block, bi) => {
      const style = treeBlockStyles[block.length];
      const mounted = near.has(bi) || bi === activeBlock || bi === menuBlock || bi === renameBlock || bi === focusedBlock;
      return (
        <div key={`b:${bi}`} ref={watch} data-block={bi} data-pending={!mounted || undefined} className="tree-block" style={style}
          onFocus={() => setFocusedBlock(bi)} onBlur={() => setFocusedBlock(undefined)}>
          {mounted && <FileRows files={block} depth={depth} active={bi === activeBlock ? ctx.active : undefined}
            rename={bi === renameBlock ? rename : undefined} menu={bi === menuBlock ? ctx.menu : undefined}
            query={ctx.query} mark={ctx.mark} actions={ctx.actions} />}
        </div>
      );
    })}
  </>;
}

// The filter's matches with the folders above them, all open
function Matches({ nodes, depth, ctx }: { nodes: TreeNode[]; depth: number; ctx: BranchCtx }) {
  return <>{nodes.map(n => {
    // Folders with one folder among the matches share a row, as in the tree
    let end = n;
    while (end.dir && end.children.length === 1 && end.children[0]!.dir) end = end.children[0]!;
    return (
      <Fragment key={n.path}>
        <TreeRow name={end.path.slice(n.path.length - n.name.length)} path={end.path} dir={n.dir} depth={depth} open={n.dir}
          mark={ctx.mark(end.path, n.dir)} selected={!n.dir && ctx.active === end.path}
          renaming={ctx.editing?.kind === 'rename' && ctx.editing.path === end.path} menuOpen={ctx.menu === end.path} query={ctx.query} actions={ctx.actions} />
        {n.dir && <Matches nodes={end.children} depth={depth + 1} ctx={ctx} />}
      </Fragment>
    );
  })}</>;
}

// Revealing a row follows the folds above it until the list's height holds for this many frames, for at most this long
const REVEAL_CALM_FRAMES = 3;
const REVEAL_MAX_MS = 1000;
// Tracks the last consumed external reveal request so remounting the tree never replays an old reveal
let handledRevealSeq = 0;

// A section's label stands on the leading edge of the boxes around it (the filter, the rows' fills), drawn in by a
// quarter of their radius as bare text over a box is
// The section's actions are drawn a step under the rows' glyphs: beside a small dim label a full-size closed glyph (the
// locate ring) outweighed everything on its line
export const SECTION_ICON = '[&_svg]:size-3';
const SECTION = 'group/section flex min-h-row shrink-0 items-center gap-gap pr-2 pl-0.5 text-3 text-fg-3';

export interface FileTreeProps {
  explorer?: boolean;
  sessionId: string;
  root: string;
  shown?: boolean;
  // Bumped when the project may have changed on disk (a turn ended): listed folders are read again
  refresh: number;
  mark: MarkLookup;
  active?: string;
  // External reveal request (chat link, tab menu, SCM) scoped to this root
  reveal?: { path: string; seq: number };
  expanded: string[];
  setExpanded: (fn: (open: string[]) => string[]) => void;
  onOpen: (path: string) => void;
  onMention: (path: string) => void;
  search?: (query: string) => Promise<FileHit[]>;
  // The tree changed the project (a new entry, a rename, a delete): what is shown is read again
  onChanged: () => void;
  // Opens an absolute path in the editor of choice
  openEditor?: (path: string) => void;
  // The panel has terminals: a folder can open one
  terminal?: boolean;
}

// The OS file manager's own name for showing an entry, and for where a deleted one goes
const revealLabel = () => t(macOS ? 'session.project.revealFinder' : windowsOS ? 'session.project.revealExplorer' : 'session.project.revealFolder');
const trashLabel = () => t(windowsOS ? 'panel.menu.recycle' : 'panel.menu.trash');
const joinPath = (dir: string, name: string) => (dir ? `${dir}/${name}` : name);
const under = (path: string, dir: string) => path === dir || path.startsWith(`${dir}/`);

export const menuItem = (key: string, Icon: typeof Copy, label: string, run: () => void, disabled?: boolean) => (
  <DropdownMenu.Item key={key} disabled={disabled} onClick={run}><OptionContent icon={<Icon strokeWidth={1.5} />}>{label}</OptionContent></DropdownMenu.Item>
);
export const menuRule = (key: string) => <DropdownMenu.Separator key={key} className="my-1 h-px bg-line" />;

export interface FileTabMenu {
  root: string;
  sessionId?: string;
  // As the view names it: relative to the project, or absolute for a file outside it (a plan under ~/.agents/plans)
  path: string;
  openEditor?: (path: string) => void;
  terminal?: boolean;
  onMention: (path: string) => void;
  onRevealInTree?: (rel: string) => void;
}

// A file tab's right-click menu: the tree's own entries for that file, minus what needs the tree in place (new entries,
// renaming, deleting). A file outside the project keeps the ones that only need its absolute path
export function fileTabMenuItems(m: FileTabMenu): ReactNode[] {
  const host = parseRemoteFolder(m.root);
  const base = host?.path ?? m.root;
  const rel = projectPath(m.root, m.path);
  const abs = absPath(base, m.path);
  const folder = rel !== undefined ? dirOf(rel) : dirOf(abs);
  // The tree's cwd for a project folder; a folder outside the project only on this computer
  const cwd = rel !== undefined ? (folder ? absPath(m.root, folder) : m.root) : host ? undefined : folder;
  const top: ReactNode[] = [
    ...m.openEditor ? [menuItem('editor', SquareArrowOutUpRight, t('panel.openFile'), () => m.openEditor!(abs))] : [],
    ...rel !== undefined && m.onRevealInTree ? [menuItem('reveal-tree', FolderTree, t('file.revealInTree'), () => m.onRevealInTree!(rel))] : [],
    // A host's files are not on this computer's disk; offer Download instead of OS reveal
    ...(!host ? [menuItem('reveal', FolderSearch, revealLabel(), () => vscodeApi().postMessage({ type: 'openPath', path: abs, reveal: true }))] : []),
    ...(host && m.sessionId ? [menuItem('download', Download, t('file.download'), () => vscodeApi().postMessage({ type: 'openFile', sessionId: m.sessionId!, path: abs, download: true }))] : []),
    ...m.terminal && cwd ? [menuItem('terminal', SquareTerminal, t('panel.menu.terminal'), () => panel.openTerminal(cwd))] : [],
  ];
  return [
    ...top,
    ...top.length ? [menuRule('sep-copy')] : [],
    menuItem('mention', AtSign, t('panel.mention'), () => m.onMention(m.path)),
    menuItem('path', Copy, t('panel.menu.copyPath'), () => void navigator.clipboard.writeText(abs)),
    ...rel !== undefined ? [menuItem('rel', CopySlash, t('panel.menu.copyRelPath'), () => void navigator.clipboard.writeText(rel))] : [],
  ];
}


export function FileTree(p: FileTreeProps) {
  // Seeded with what this project's tree showed last; every folder is still read again below
  const [dirs, setDirs] = useState<TreeDirs>(() => lastRead.dirs.get(p.root) ?? {});
  const expanded = useMemo(() => new Set(p.expanded), [p.expanded]);
  const [seen, setSeen] = useState(() => new Set(p.expanded));
  const [query, setQuery] = useState('');
  const q = query.trim().toLowerCase();
  const [hits, setHits] = useState<string[]>();
  const list = useRef<HTMLDivElement>(null);
  // The tree runs down to the column's foot, as the session list does: it fades out there instead of being cut by the gear
  const fade = useScrollFade<HTMLDivElement>();
  const treeRef = useCallback((el: HTMLDivElement | null) => { list.current = el; return fade(el); }, [fade]);
  const asked = useRef(new Set<string>());
  const pending = useRef(new Map<string, Promise<DirListing>>());
  const shown = p.shown ?? true;
  const visible = useRef(shown);
  visible.current = shown;
  const lastRefresh = useRef<number | undefined>(p.refresh);
  const sessionRef = useRef(p.sessionId);
  sessionRef.current = p.sessionId;
  useEffect(() => () => { pending.current.clear(); asked.current.clear(); }, []);

  // The project folder itself, and every open folder not read yet in this mount. A listing equal to the shown one (the
  // cached one after a session switch, or an unchanged folder after a turn) leaves the tree alone
  const load = (dir: string) => {
    asked.current.add(dir);
    const root = p.root;
    const sid = sessionRef.current;
    const request = project.dir(sid, dir);
    pending.current.set(dir, request);
    void request.then(l => {
      if (pending.current.get(dir) !== request) return;
      pending.current.delete(dir);
      // A read nobody answered, or one for an empty session the start page already replaced, is not kept; if the panel has
      // moved on to another session in this project, ask that session instead of flashing an error
      if (l.error === 'timeout' || l.error === 'noProject') {
        asked.current.delete(dir);
        if (!visible.current) return;
        if (sessionRef.current !== sid) load(dir);
        else setDirs(d => {
          const previous = d[dir];
          return previous && previous.failedSession === undefined ? d : { ...d, [dir]: { ...l, failedSession: sid } };
        });
        return;
      }
      lastRead.dirs.set(root, { ...lastRead.dirs.get(root), [dir]: l });
      setDirs(d => (sameRead(d[dir], l) ? d : { ...d, [dir]: l }));
    });
  };
  useEffect(() => {
    if (!shown) { lastRefresh.current = undefined; return; }
    // Keep the cached listing on screen while refreshing it once, including after a hidden session switch.
    if (lastRefresh.current !== p.refresh) for (const dir of asked.current) load(dir);
    lastRefresh.current = p.refresh;
    const missing = ['', ...p.expanded].filter(dir => !asked.current.has(dir));
    if (!missing.length) return;
    const wait = missing.every(dir => dirs[dir] && dirs[dir].failedSession === undefined) ? shellResizeIdleIn() : 0;
    if (wait > 0) {
      const timer = setTimeout(() => { for (const dir of missing) if (!asked.current.has(dir)) load(dir); }, wait);
      return () => clearTimeout(timer);
    }
    for (const dir of missing) load(dir);
  }, [p.expanded, p.sessionId, p.refresh, shown]);
  // A folder read here that holds only a folder shares its row with it (chainEnd): that one is read too, and so on down
  useEffect(() => {
    if (!shown) return;
    // How many folders above `dir` already share its row
    const above = (dir: string) => { let n = 0; for (let at = dir; at && onlyFolder(dirs[dirOf(at)]) !== undefined; at = dirOf(at)) n++; return n; };
    for (const [dir, l] of Object.entries(dirs)) {
      const only = onlyFolder(l);
      if (only === undefined || !asked.current.has(dir)) continue;
      const child = joinPath(dir, only);
      if (!asked.current.has(child) && above(dir) < CHAIN_MAX - 1) load(child);
    }
  }, [dirs, shown]);
  useEffect(() => { setSeen(s => (p.expanded.some(x => !s.has(x)) ? new Set([...s, ...p.expanded]) : s)); }, [p.expanded]);

  // The filter asks the project's file index (the composer's @ list), a beat after the last key
  useEffect(() => {
    if (!q || !p.search) { setHits(undefined); return; }
    let live = true;
    const timer = setTimeout(() => {
      void p.search!(query.trim()).then(found => { if (live) setHits(found.map(h => uriName(h.uri, p.root))); });
    }, 120);
    return () => { live = false; clearTimeout(timer); };
  }, [q]);

  // Switching files follows the selection only when its row is off screen. Explicit reveals and Locate center it even
  // when it is already visible. Clear the request when handled so later relistings leave the scroll alone.
  const targetRef = useRef<{ path: string; explicit?: true } | undefined>(p.active ? { path: p.active } : undefined);
  const [locateSeq, setLocateSeq] = useState(0);
  const [revealed, setRevealed] = useState<string>();
  const prevActive = useRef(p.active);
  if (prevActive.current !== p.active) {
    prevActive.current = p.active;
    if (p.active) targetRef.current = { path: p.active };
    else if (!targetRef.current?.explicit) targetRef.current = undefined;
    if (revealed !== undefined) setRevealed(undefined);
  }
  useEffect(() => {
    if (!shown || !p.reveal || p.reveal.seq === handledRevealSeq) return;
    handledRevealSeq = p.reveal.seq;
    setQuery('');
    setRevealed(p.reveal.path || undefined);
    targetRef.current = p.reveal.path ? { path: p.reveal.path, explicit: true } : undefined;
    if (p.reveal.path) setLocateSeq(n => n + 1);
    else if (list.current) list.current.scrollTop = 0;
  }, [shown, p.reveal]);
  useEffect(() => {
    const el = list.current;
    const request = targetRef.current;
    if (!request || !el || !shown) return;
    const { path: targetPath, explicit } = request;
    // The folders above it are still unfolding (Fold eases their height), so at first the list is too short to scroll the
    // row to the middle and the scroll is cut short: it is put there frame after frame until the height holds still
    let frame = 0, calm = 0, lastH = -1;
    const end = performance.now() + REVEAL_MAX_MS;
    const step = () => {
      if (targetRef.current !== request) return;
      const row = el.querySelector<HTMLElement>(`[data-path="${CSS.escape(targetPath)}"]`)
        ?? (dirs[targetPath] ? el.querySelector<HTMLElement>(`[data-path="${CSS.escape(chainEnd(targetPath, dirs))}"]`) : null);
      // Not listed yet: the folders above it are still being read, `dirs` runs this again as they arrive
      if (!row) return;
      const box = el.getBoundingClientRect();
      const at = row.getBoundingClientRect();
      if (!explicit) {
        let visibleTop = box.top;
        // A closed branch keeps its rows mounted. Open ancestors can cover a row with their sticky headings.
        for (let branch = row.parentElement; branch && branch !== el; branch = branch.parentElement) {
          const heading = branch.firstElementChild;
          if (heading?.getAttribute('aria-expanded') === 'false') {
            targetRef.current = undefined;
            return;
          }
          if (heading?.hasAttribute('data-sticky')) visibleTop = Math.max(visibleTop, heading.getBoundingClientRect().bottom);
        }
        if (at.bottom > visibleTop && at.top < box.bottom) {
          targetRef.current = undefined;
          return;
        }
      }
      // The middle is that of what the sticky folders above the file leave free.
      const cover = Math.min(Number(row.dataset.depth), STUCK_MAX) * row.offsetHeight;
      el.scrollTop += at.top - box.top - (el.clientHeight + cover) / 2 + row.offsetHeight / 2;
      calm = el.scrollHeight === lastH ? calm + 1 : 0;
      lastH = el.scrollHeight;
      if (calm < REVEAL_CALM_FRAMES && performance.now() < end) frame = requestAnimationFrame(step);
      else targetRef.current = undefined;
    };
    step();
    return () => cancelAnimationFrame(frame);
  }, [p.active, locateSeq, dirs, shown]);
  // VS Code's "reveal active file": the folders above the open file open, the filter clears, its row comes to the middle
  const locate = () => {
    const at = p.active;
    if (!at) return;
    setQuery('');
    setRevealed(undefined);
    p.setExpanded(open => [...new Set([...open, ...ancestors(at)])]);
    targetRef.current = { path: at, explicit: true };
    setLocateSeq(n => n + 1);
  };

  // A folder opened halfway under the sticky stack keeps the visible part of its heading under the pointer.
  // Its descendants share the inset. Scrolling in either direction gives it back pixel for pixel.
  const clipped = useRef(new Map<HTMLElement, { scroll: number; inset: number }>());
  const scrollTree = (tree: HTMLElement) => {
    for (const [branch, { scroll, inset }] of clipped.current) {
      const left = inset - Math.abs(tree.scrollTop - scroll);
      if (left > 0 && tree.contains(branch)) branch.style.setProperty('--tree-clipped', `${left}px`);
      else {
        branch.style.removeProperty('--tree-clipped');
        clipped.current.delete(branch);
      }
    }
  };
  const toggle = (path: string, row: HTMLElement) => {
    setRevealed(undefined);
    const tree = list.current;
    const branch = row.parentElement;
    const depth = Number(row.dataset.depth);
    if (tree && branch && depth < STUCK_MAX) {
      const box = row.getBoundingClientRect();
      if (expanded.has(path)) {
        // A pinned heading returns to its place in the branch on close. Keep that place at the pressed row.
        const pinned = box.top - branch.getBoundingClientRect().top;
        if (pinned > 0) tree.scrollTop -= pinned;
        branch.style.removeProperty('--tree-clipped');
        clipped.current.delete(branch);
      } else {
        const inset = tree.getBoundingClientRect().top + depth * box.height - box.top;
        if (inset > 0) {
          clipped.current.set(branch, { scroll: tree.scrollTop, inset });
          branch.style.setProperty('--tree-clipped', `${inset}px`);
        }
      }
    }
    if (!asked.current.has(path)) load(path);
    setSeen(s => new Set(s).add(path));
    p.setExpanded(open => (open.includes(path) ? open.filter(x => x !== path) : [...open, path]));
  };
  const chat = isChatRoot(p.root);

  // The menu (Explorer's essentials): one root for the whole tree rather than one per row, told on the way down which
  // row the right-click landed on
  const [menu, setMenu] = useState<MenuTarget>();
  const [menuOpen, setMenuOpen] = useState(false);
  const [editing, setEditing] = useState<Editing>();
  // A delete on an SSH host is final (no trash there): its row asks for a second click
  const [sure, setSure] = useState(false);
  const host = parseRemoteFolder(p.root);
  const abs = (path: string) => (path ? absPath(host?.path ?? p.root, path) : host?.path ?? p.root);
  // A row dragged into a composer attaches as its @ action does, a folder as a folder link. Outside the page a local
  // entry drops as its path (and as a file URI where a uri-list is read); an SSH entry as its path only
  const drag = (path: string, dir: boolean, e: ReactDragEvent<HTMLElement>) => {
    const full = abs(path);
    const uri = (dir ? folderUriOf(full) : fileUriOf(full)) ?? full;
    carryDrafts(e, [{ kind: 'file', uri, name: path || nameOf(p.root) }], full, host ? undefined : [uri]);
    e.dataTransfer.effectAllowed = 'copy';
  };
  const target = (e: ReactMouseEvent<HTMLElement>) => {
    const row = (e.target as Element).closest<HTMLElement>('[data-path]');
    setMenu(row ? { path: row.dataset.path!, dir: row.dataset.dir !== undefined } : { path: '', dir: true });
    setSure(false);
  };
  const edit = async (change: ProjectEdit, then?: () => void) => {
    const error = await project.edit(p.sessionId, change);
    if (error) {
      const name = nameOf(change.op === 'rename' ? change.to : change.path);
      const text = error === 'exists' ? t('panel.edit.exists', { name })
        : t('panel.edit.failed', { name, error: error === 'missing' || error === 'outside' ? t(`panel.error.${error}`) : error });
      pushShellToast({ type: 'toast', level: 'error', text });
      return;
    }
    then?.();
    p.onChanged();
  };
  const create = (at: MenuTarget, dir: boolean) => {
    const parent = at.dir ? at.path : dirOf(at.path);
    setQuery('');
    if (parent) {
      if (!asked.current.has(parent)) load(parent);
      setSeen(s => new Set(s).add(parent));
      p.setExpanded(open => [...new Set([...open, ...ancestors(parent), parent])]);
    }
    setEditing({ kind: 'create', parent, dir });
  };
  const commit = (typed: string | undefined) => {
    const e = editing;
    const name = typed?.trim();
    setEditing(undefined);
    if (!e || !name) return;
    if (e.kind === 'create') {
      const path = joinPath(e.parent, name);
      void edit({ op: 'create', path, ...(e.dir ? { dir: true } : {}) }, () => { if (!e.dir) p.onOpen(path); });
      return;
    }
    const from = e.path, to = joinPath(dirOf(from), name);
    if (to === from) return;
    void edit({ op: 'rename', path: from, to }, () => {
      // Folders open under the old name stay open under the new one, and the open file is followed
      p.setExpanded(open => open.map(x => (under(x, from) ? to + x.slice(from.length) : x)));
      if (p.active && under(p.active, from)) p.onOpen(to + p.active.slice(from.length));
    });
  };
  const remove = (path: string) => void edit({ op: 'delete', path }, () => p.setExpanded(open => open.filter(x => !under(x, path))));
  const menuItems = (at: MenuTarget) => {
    const folder = at.dir ? at.path : dirOf(at.path);
    const item = menuItem, rule = menuRule;
    const top: ReactNode[] = [
      ...!at.dir && p.openEditor ? [item('editor', SquareArrowOutUpRight, t('panel.openFile'), () => p.openEditor!(abs(at.path)))] : [],
      // A host's files are not on this computer's disk; offer Download for files instead
      ...(!host ? [item('reveal', FolderSearch, revealLabel(), () => vscodeApi().postMessage({ type: 'openPath', path: abs(at.path), reveal: true }))] : []),
      ...(host && !at.dir ? [item('download', Download, t('file.download'), () => vscodeApi().postMessage({ type: 'openFile', sessionId: p.sessionId, path: abs(at.path), download: true }))] : []),
      ...p.terminal ? [item('terminal', SquareTerminal, t('panel.menu.terminal'), () => panel.openTerminal(folder ? absPath(p.root, folder) : p.root))] : [],
    ];
    return [
      ...top,
      ...top.length ? [rule('sep-copy')] : [],
      ...!at.dir ? [item('mention', AtSign, t('panel.mention'), () => p.onMention(at.path))] : [],
      item('path', Copy, t('panel.menu.copyPath'), () => void navigator.clipboard.writeText(abs(at.path))),
      ...at.path ? [item('rel', CopySlash, t('panel.menu.copyRelPath'), () => void navigator.clipboard.writeText(at.path))] : [],
      rule('sep-new'),
      item('file', FilePlus, t('panel.menu.newFile'), () => create(at, false)),
      item('folder', FolderPlus, t('panel.menu.newFolder'), () => create(at, true)),
      ...at.path ? [
        rule('sep-change'),
        item('rename', Pencil, t('common.rename'), () => { setQuery(''); setEditing({ kind: 'rename', path: at.path }); }),
        host
          ? <DropdownMenu.Item key="delete" className="text-danger" closeOnClick={false} onClick={() => { if (!sure) { setSure(true); return; } setMenuOpen(false); remove(at.path); }}>
              <OptionContent icon={<Trash2 strokeWidth={1.5} />}>
                <StableText current={sure ? 'sure' : 'ask'} items={[{ key: 'ask', text: t('session.deleteForever') }, { key: 'sure', text: t('panel.menu.deleteConfirm') }]} />
              </OptionContent>
            </DropdownMenu.Item>
          : <DropdownMenu.Item key="delete" className="text-danger" onClick={() => remove(at.path)}><OptionContent icon={<Trash2 strokeWidth={1.5} />}>{trashLabel()}</OptionContent></DropdownMenu.Item>,
      ] : [],
    ];
  };

  // The callers recreate their handlers when a file opens. Rows keep the wrappers but call the current handlers.
  const handlers = { toggle, open: (path: string) => { setRevealed(undefined); p.onOpen(path); }, drag, commit, create: () => create({ path: '', dir: true }, false), retry: load };
  const latest = useRef(handlers);
  latest.current = handlers;
  const [actions] = useState<RowActions>(() => ({
    toggle: (path, row) => latest.current.toggle(path, row),
    open: path => latest.current.open(path),
    drag: (path, dir, e) => latest.current.drag(path, dir, e),
    commit: name => latest.current.commit(name),
    create: () => latest.current.create(),
    retry: dir => latest.current.retry(dir),
  }));
  const matches = useMemo(() => (hits ? buildTree(hits) : undefined), [hits]);
  // Keep the heading and filter out of the explorer until the first read, too, so they don't flash over the action.
  const root = dirs[''];
  const bare = !query && (root ? !root.entries.length : chat && p.explorer);
  const emptyChat = chat && bare && !root?.error ? (p.explorer ? 'explorer' : 'panel') : undefined;
  const emptyPane = bare && !root?.error && !editing;
  const ctx: BranchCtx = { dirs, sessionId: p.sessionId, expanded, seen, mark: p.mark, active: revealed ?? p.active, query: q, actions, emptyChat, menu: menuOpen ? menu?.path || undefined : undefined, editing };

  return (
    <ContextMenu.Root open={menuOpen} onOpenChange={setMenuOpen}>
    <ContextMenu.Trigger render={<div className={cn('flex min-h-0 flex-1 flex-col', emptyChat === 'explorer'
      ? '[--tree-lead:var(--column-pad,var(--spacing-gap-half))] [--tree-trail:var(--tree-lead)]'
      : '[--row:var(--row-dense)]')} data-tree onContextMenuCapture={target} />}>
      {/* The side insets are the tool panel's when the tree sits in it (panel.css --tree-lead / --tree-trail): the filter, the
          sections and the rows share its edge lines, and the filter starts at the tab's top there (--tree-top). No rule under it, a stuck folder
          draws its own edge once the tree scrolls */}
      {/* The filter keeps the system's menu: only the project's own rows are entries */}
      {!emptyPane && <div onContextMenu={e => e.stopPropagation()} className="flex shrink-0 items-center pt-[var(--tree-top,var(--gap))] pb-gap-half pl-[var(--tree-lead,var(--spacing-gap))] pr-[var(--tree-trail,var(--spacing-gap))]">
        {!bare && <label className="flex h-ctl min-w-0 flex-1 items-center gap-1.5 rounded-md border border-line bg-chip px-2 text-2 focus-within:border-line-strong">
          <Search strokeWidth={1.5} className="size-3.5 shrink-0 text-fg-3" />
          <input value={query} onChange={e => setQuery(e.target.value)} placeholder={t('panel.filter')} spellCheck={false}
            onKeyDown={e => { if (e.key === 'Escape' && query) { e.preventDefault(); e.stopPropagation(); setQuery(''); } }}
            className="min-w-0 flex-1 border-0 bg-transparent text-2 text-fg-1 outline-none placeholder:text-fg-3" />
          {query && <button type="button" onClick={() => setQuery('')} aria-label={t('panel.clear')} title={t('panel.clear')} className="text-fg-3 hover:text-fg-1"><X strokeWidth={1.5} className="size-3.5" /></button>}
        </label>}
      </div>}
      {/* Its actions end on the fills' edge: the last one stands over the rows' marks */}
      {!emptyPane && emptyChat !== 'explorer' && <div className={cn(SECTION, 'mr-[var(--tree-trail,var(--spacing-gap-half))] ml-[var(--tree-lead,var(--spacing-gap-half))] pr-0')}>
        {/* Titled for what it holds: the folder's own name is the window's, the project row's and the tab's business, and
            a chat's is a date and random */}
        <span className="truncate">{t(chat ? 'panel.chatFiles' : 'panel.tree')}</span>
        <span className="flex-1" />
        {!bare && <span className="flex items-center gap-0.5 opacity-0 transition-opacity group-hover/section:opacity-100 focus-within:opacity-100">
          {p.active && !/^([a-z]:)?[\\/]/i.test(p.active) && <IconButton size="sm" title={t('panel.locate')} aria-label={t('panel.locate')}
            onClick={locate} className={SECTION_ICON}><Crosshair strokeWidth={1.5} /></IconButton>}
          <IconButton size="sm" title={t('panel.collapseAll')} aria-label={t('panel.collapseAll')} onClick={() => p.setExpanded(() => [])} className={SECTION_ICON}><ChevronsDownUp strokeWidth={1.5} /></IconButton>
        </span>}
      </div>}
      <div data-fade-host className="list-fade relative z-0 flex min-h-0 flex-1 flex-col">
        <div ref={treeRef} role="tree" aria-label={t('panel.tree')} onScroll={e => scrollTree(e.currentTarget)} className={cn('scroll-thin scroll-stable relative z-0 min-h-0 flex-1 overflow-x-hidden pb-gap pl-[var(--tree-lead,var(--spacing-gap-half))] pr-[max(0px,calc(var(--tree-trail,var(--spacing-gap-half))-var(--scrollbar-thin)))]', emptyPane && 'flex flex-col')}>
          {matches
            ? matches.length ? <Matches nodes={matches} depth={0} ctx={ctx} /> : <div className="flex min-h-row items-center pl-0.5 text-3 text-fg-3">{t('panel.noMatch', { query: query.trim() })}</div>
            : <Branch dir="" depth={0} ctx={ctx} />}
        </div>
      </div>
    </ContextMenu.Trigger>
    {/* Portaled, but React events still bubble up the component tree: a menu click is not one on the tree */}
    <DropdownMenu.Portal><DropdownMenu.Positioner className="w-max min-w-pop-sm" collisionAvoidance={contextMenuCollision}><DropdownMenu.Popup finalFocus={false} onClick={e => e.stopPropagation()} onKeyDown={e => e.stopPropagation()} onContextMenu={e => e.stopPropagation()}>
      {menuOpen && menu && menuItems(menu)}
    </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </ContextMenu.Root>
  );
}

// The folders above a relative path, outermost first
export function ancestors(path: string): string[] {
  const parts = path.split('/');
  return parts.slice(0, -1).map((_, i) => parts.slice(0, i + 1).join('/'));
}
