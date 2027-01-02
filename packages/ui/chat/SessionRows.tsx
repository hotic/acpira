import { memo, useEffect, useRef, useState, type ComponentType, type DragEvent, type KeyboardEvent, type RefObject } from 'react';
import { Archive, ArchiveRestore, ChevronRight, FolderInput, GitBranch, LoaderCircle, PictureInPicture2, Pin, PinOff, WandSparkles } from 'lucide-react';
import type { AgentId, AgentInfo, SessionCategory, SessionSummary } from '@acpira/shared/transcript';
import type { ExportFormat } from '@acpira/shared/protocol';
import { foreignBrand } from '@acpira/shared/models';
import { cn } from '../ui/cn';
import { useTapActivate } from '../ui/useTapActivate';
import { imeKey } from '../ui/ime';
import { t, useLocale } from '../i18n';
import { shortcutHint } from '../keybindings';
import { AgentMark } from './AgentMark';
import { ModelMark } from './ModelMark';
import { SessionContextMenu, type MoveProject, type SessionCopyKind, type SessionMenuItemsProps } from './SessionMenu';
import { markParts } from './sessionSearch';
import { stripForkPrefix } from './forkBranches';
import { draggable, type MoveTarget } from './sessionTree';
import { rowDone, rowState } from '../chrome/styleClock';
import { ROW_INDENT_CLASS, StateMark, type Mark, type RowIndent } from '../ui/StateMark';

// What a collapsed group still tells about its sessions: the most urgent state inside. A finished reply outranks
// background work, which asks nothing of the user
const STATE_PRIORITY: Record<NonNullable<SessionSummary['state']>, number> = {
  working: 0,
  waiting: 1,
  error: 2,
  unread: 3,
  background: 4,
};
export function aggregate(sessions: SessionSummary[], start = 0): Mark | undefined {
  let best: NonNullable<SessionSummary['state']> | undefined;
  let bestRank = Infinity;
  let backgroundUnread = false;
  for (let i = start; i < sessions.length; i++) {
    const s = sessions[i]!;
    const st = s.state;
    if (!st) continue;
    if (st === 'background' && s.unread) backgroundUnread = true;
    const rank = STATE_PRIORITY[st];
    if (rank < bestRank) {
      bestRank = rank;
      best = st;
      if (rank === 0) return { state: 'working', unread: false };
    }
  }
  return best && { state: best, unread: best === 'background' && backgroundUnread };
}

export function SessionRowAction({ icon: Icon, label, title = label, onClick, action }: {
  icon: ComponentType<{ className?: string; strokeWidth?: number }>; label: string; title?: string; onClick: () => void; action?: string;
}) {
  return <button type="button" data-action={action} title={title} aria-label={label}
    onClick={e => { e.stopPropagation(); onClick(); }}
    className="inline-flex size-lead items-center justify-center rounded-sm text-fg-3 transition-colors hover:bg-active hover:text-fg-1 focus-visible:bg-active focus-visible:text-fg-1">
    <Icon className="size-3" strokeWidth={1.5} />
  </button>;
}

// A header's hover actions: they cross-fade in over its resting count / state, in the same cell, and take clicks only then.
// Keyboard focus (focus-visible) reveals them too, not focus-within: a click focuses the row, which kept them showing after
// the pointer left until a click elsewhere. A focused action is seen through the span's own `:has(>…)` (CONCEAL: its next
// sibling's), never a group-level `:has()`, which restyled the whole shell on every keystroke (docs/dev/webview.md)
export const REVEAL = 'session-reveal pointer-events-none opacity-0 transition-opacity duration-150 group-hover:pointer-events-auto group-hover:opacity-100 group-focus-visible:pointer-events-auto group-focus-visible:opacity-100 has-[>:focus-visible]:pointer-events-auto has-[>:focus-visible]:opacity-100 group-data-[menu-open]:pointer-events-auto group-data-[menu-open]:opacity-100';
// The concealed tail also stops taking the pointer: at opacity 0 it paints (and hit-tests) above the fully opaque actions,
// so once their fade ended the pointer fell through to it, the button lost its hover fill and a click selected the row
export const CONCEAL = 'session-conceal transition-opacity duration-150 group-hover:pointer-events-none group-hover:opacity-0 group-focus-visible:pointer-events-none group-focus-visible:opacity-0 has-[+*>:focus-visible]:pointer-events-none has-[+*>:focus-visible]:opacity-0 group-data-[menu-open]:pointer-events-none group-data-[menu-open]:opacity-0';
// The mark at 90%: sized directly instead of CSS scale-90 so idle session rows do not allocate a transform RenderLayer.
const MARK_SIZE = 'size-[calc(var(--icon)*0.9)]';
// Hold before mounting the 3D flip card (~150ms total with the mount -> armed frame) so fast sweeps allocate nothing.
const FLIP_HOLD_MS = 120;
// Covers the 380ms return flip before tearing down the 3D layers back to a plain icon.
const FLIP_RELEASE_MS = 450;

// The resting tail and the hover actions stacked in one grid cell, so the title's room never changes under the pointer
export const STACK = "grid [grid-template-areas:'x'] *:[grid-area:x]";

interface ItemProps {
  session: SessionSummary;
  agentName: string;
  // The current search: its terms are marked in the title and snippet, the snippet being the conversation hit if any
  terms: string[];
  snippet?: string;
  active: boolean;
  time: string;
  // Folder name of the session's project when it is not this window's; shown faint before the time
  project?: string;
  // The view menu's "model at the row end": the session's model name, faint before the time
  model?: string;
  // Leading inset in the session tree: under a project (`project`), under a category (`category`), or both (`nested`)
  indent?: RowIndent;
  // Rendered inside a single-level `.fork-tree` child list under its root session
  branchChild?: boolean;
  // True only when this session still sits under a live visible branch root (skips fork kind picker)
  inBranch?: boolean;
  // Root row with visible sub-branches: Variant A leading icon toggle + folded trailing count & rollup state
  branchCount?: number;
  branchFolded?: boolean;
  branchTime?: string;
  branchState?: Mark;
  editing: boolean;
  // What the row's controls do; the flags below say which of them it offers. A ref and plain flags, so the memo holds
  // across pushes
  actions: RefObject<RowActions>;
  // Only for a session from another project: re-home it into this window's workspace
  moveHere?: boolean;
  // The menus' "move to project" submenu over `projects`, the other projects
  moveTo?: boolean;
  projects?: MoveProject[];
  exportable?: boolean;
  copyable?: boolean;
  // The menu's "archive" and "mark as unread / read"
  archivable?: boolean;
  // Offer the model-generated title wand button inside inline RenameInput
  suggestible?: boolean;
  markable?: boolean;
  // Offer "Fork" / "Detach branch" in the row's context menu
  forkable?: boolean;
  detachable?: boolean;
  // Child branch row: currently open in a floating side window, or able to open as one from hover actions
  floatingSide?: boolean;
  floatable?: boolean;
  // Native drag: the row may be filed by dragging (not pinned); every row still drags into a composer
  drag?: boolean;
  dragging?: boolean;
  // Offer "Take over on this computer" in the context menu (host-run SSH session whose agent can run here)
  takeOverLocal?: boolean;
  // The "move to category" submenu over `categories` (the session's own project's) and "new category…"
  fileable?: boolean;
  categories?: SessionCategory[];
}

// What a row's controls do: SessionList's handlers of the moment, read through a ref when a control is used
export interface RowActions {
  select: (s: SessionSummary) => void;
  edit: (s?: SessionSummary) => void;
  rename: (s: SessionSummary, title: string, rollback: () => void) => void;
  suggestTitle?: (s: SessionSummary) => Promise<string | undefined>;
  delete: (s: SessionSummary) => void;
  pin: (s: SessionSummary) => void;
  archive: (s: SessionSummary, archived: boolean) => void;
  unread: (s: SessionSummary, unread: boolean) => void;
  fork?: (s: SessionSummary, agent?: AgentId, branch?: boolean) => void;
  forkTargets?: (s: SessionSummary, branch: boolean) => AgentInfo[];
  detachBranch?: (s: SessionSummary) => void;
  floatSide?: (s: SessionSummary) => void;
  toggleBranchFold?: (rootId: string) => void;
  // No target: into this window's workspace ("move here")
  move: (s: SessionSummary, to?: MoveTarget) => void;
  export: (s: SessionSummary, format: ExportFormat) => void;
  copy: (s: SessionSummary, what: SessionCopyKind) => void;
  takeOverLocal?: (s: SessionSummary) => void;
  file: (s: SessionSummary, category: string | null) => void;
  newCategory: (s: SessionSummary) => void;
  // `movable`: the row may also be filed or moved; any row drags into a composer as an attachment
  dragStart: (s: SessionSummary, e: DragEvent, movable: boolean) => void;
  dragEnd: () => void;
}

// One item: the whole row is clickable to select; the tail shows a status dot + time by default, cross-fading to the actions on hover / keyboard focus. Action buttons can't nest inside a button, so the whole row is a div[role=option].
// The hover cluster keeps the quick toggles (move / pin / archive, archive rightmost); rename, export and delete live in the row's
// context menu (right click, not while renaming, where the input keeps the native one). It keeps the cluster alive while
// open — the row tracks menuOpen because a pointer inside the portaled popup is no longer a hover.
// The agent mark rests a notch back from the title and comes forward with the row; when the session's model comes from
// another vendor than its agent (Devin on Claude, OpenCode on GPT), it turns over to that vendor's mark after a short hold
// (`mark-flip`, motion.css), so a pointer sweeping down the list flips nothing.
// Memoized: a push re-renders only the rows whose summary (kept by reference while unchanged, App's reuseById) or
// place-dependent props changed
export const Item = memo(function Item({ session, agentName, terms, snippet, active, time, project, model, indent, branchChild, inBranch, branchCount, branchFolded, branchTime, branchState, editing, actions, moveHere, moveTo, projects, exportable, copyable, archivable, suggestible, markable, forkable, detachable, floatingSide, floatable, takeOverLocal, drag, dragging, fileable, categories }: ItemProps) {
  // Memo / a cached parent can skip this on a language switch: subscribe so the strings follow the new locale
  useLocale();
  // Unrelated pushes and replies to earlier renames must not replace the latest submitted title.
  const [renamed, setRenamed] = useState<{ title: string; waiting: string[] }>();
  const pending = renamed?.waiting.includes(session.title) ? renamed : undefined;
  if (renamed && !pending) setRenamed(undefined);
  const s = pending ? { ...session, title: pending.title } : session;
  const [menuOpen, setMenuOpen] = useState(false);
  const select = () => actions.current.select(s);
  // A finger tap selects too, though the pin it reveals makes WebKit withhold the click
  const tap = useTapActivate(select, !editing);
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); select(); }
  };
  const menu: SessionMenuItemsProps = {
    session: s,
    onTakeOverLocal: takeOverLocal ? () => actions.current.takeOverLocal?.(s) : undefined,
    onRename: () => actions.current.edit(s),
    onPin: () => actions.current.pin(s),
    onUnread: markable ? unread => actions.current.unread(s, unread) : undefined,
    onFork: forkable ? (agent, branch) => actions.current.fork?.(s, agent, branch) : undefined,
    forkTargets: forkable ? branch => actions.current.forkTargets?.(s, branch) ?? [] : undefined,
    inBranch,
    onDetachBranch: detachable ? () => actions.current.detachBranch?.(s) : undefined,
    onArchive: archivable ? archived => actions.current.archive(s, archived) : undefined,
    onMove: moveHere ? () => actions.current.move(s) : undefined,
    projects,
    onMoveTo: moveTo ? cwd => actions.current.move(s, { cwd }) : undefined,
    onExport: exportable ? format => actions.current.export(s, format) : undefined,
    onCopy: copyable ? what => actions.current.copy(s, what) : undefined,
    onDelete: () => actions.current.delete(s),
    categories,
    onFile: fileable ? category => actions.current.file(s, category) : undefined,
    onNewCategory: fileable ? () => actions.current.newCategory(s) : undefined,
  };
  const hasBranches = !!branchCount && branchCount > 0;
  const showCount = hasBranches && branchFolded;
  const details = <>
    {project && <span className="max-w-project truncate text-fg-3/70" title={s.cwd}>{project}</span>}
    {model && <span className="max-w-project truncate text-fg-3/70">{model}</span>}
    {floatingSide && <>
      <PictureInPicture2 data-floating-mark className="size-3 shrink-0 text-fg-2" strokeWidth={1.5} aria-hidden />
      <span className="sr-only">{t('sideChat.floatingOpen')}</span>
    </>}
    {showCount && branchState
      ? <StateMark {...branchState} />
      : s.state && <StateMark state={s.state} unread={s.unread} wakeAt={s.wakeAt} />}
  </>;
  // When a root row carries sub-branches, its leading mark slot morphs into the fold chevron on hover (Variant A)
  // rather than flipping to a secondary vendor mark so the two hover transitions never collide.
  const foreign = hasBranches ? false : foreignBrand(s.agent, s.model);
  // Mount the 3D flip card lazily on hover hold / focus / menu open: idle foreign rows otherwise pin 3 GPU compositor layers
  // each in WebKit (where content-visibility: auto is disabled on [data-session]).
  const [flip, setFlip] = useState<'idle' | 'mount' | 'armed'>('idle');
  const flipHold = useRef<ReturnType<typeof setTimeout>>(undefined);
  const flipRelease = useRef<ReturnType<typeof setTimeout>>(undefined);
  const flipHover = useRef(false);
  const prevMenuOpen = useRef(false);
  const flipMounted = !!foreign && (menuOpen || flip !== 'idle');
  const flipArmed = !!foreign && (menuOpen || flip === 'armed');
  const clearFlipTimers = () => {
    if (flipHold.current !== undefined) { clearTimeout(flipHold.current); flipHold.current = undefined; }
    if (flipRelease.current !== undefined) { clearTimeout(flipRelease.current); flipRelease.current = undefined; }
  };
  useEffect(() => {
    if (!foreign && flip !== 'idle') setFlip('idle');
  }, [foreign, flip]);
  useEffect(() => {
    const closed = prevMenuOpen.current && !menuOpen;
    prevMenuOpen.current = menuOpen;
    if (!closed || flip === 'idle' || flipHover.current) return;
    if (flipRelease.current !== undefined) clearTimeout(flipRelease.current);
    flipRelease.current = setTimeout(() => { flipRelease.current = undefined; setFlip('idle'); }, FLIP_RELEASE_MS);
  }, [menuOpen, flip]);
  useEffect(() => {
    if (flip !== 'mount') return;
    if (typeof requestAnimationFrame !== 'function') { setFlip('armed'); return; }
    let inner = 0;
    const outer = requestAnimationFrame(() => { inner = requestAnimationFrame(() => setFlip('armed')); });
    return () => { cancelAnimationFrame(outer); cancelAnimationFrame(inner); };
  }, [flip]);
  useEffect(() => clearFlipTimers, []);
  const startFlip = () => {
    clearFlipTimers();
    if (flip !== 'idle') return;
    flipHold.current = setTimeout(() => {
      flipHold.current = undefined;
      setFlip('mount');
    }, FLIP_HOLD_MS);
  };
  const stopFlip = () => {
    if (flipHold.current !== undefined) { clearTimeout(flipHold.current); flipHold.current = undefined; }
    if (menuOpen) return;
    if (flip === 'mount') { setFlip('idle'); return; }
    if (flip === 'armed') {
      if (flipRelease.current !== undefined) clearTimeout(flipRelease.current);
      flipRelease.current = setTimeout(() => {
        flipRelease.current = undefined;
        setFlip('idle');
      }, FLIP_RELEASE_MS);
    }
  };
  const onFlipPointerEnter = foreign ? () => { flipHover.current = true; startFlip(); } : undefined;
  const onFlipPointerLeave = foreign ? () => { flipHover.current = false; stopFlip(); } : undefined;
  const onFlipFocus = foreign ? startFlip : undefined;
  const onFlipBlur = foreign ? stopFlip : undefined;
  const row = (
    <div
      role="option"
      aria-selected={active}
      tabIndex={0}
      data-session={s.id}
      data-state={rowState(s)}
      data-done={s.completedAt !== undefined || undefined}
      style={rowDone(s)}
      data-menu-open={menuOpen || undefined}
      draggable={!editing}
      onDragStart={editing ? undefined : e => actions.current.dragStart(s, e, !!drag)}
      onDragEnd={() => actions.current.dragEnd()}
      onPointerEnter={onFlipPointerEnter}
      onPointerLeave={onFlipPointerLeave}
      onFocus={onFlipFocus}
      onBlur={onFlipBlur}
      {...tap}
      onKeyDown={onKey}
      className={cn(
        // A reordered session (especially the focused row on pin) must not pull the sidebar's scroll anchor with it.
        // The row whose context menu is open keeps the hover fill: the popup under the pointer ends the row's :hover
        'group flex min-h-row cursor-pointer items-center gap-gap rounded-md text-2 text-fg-2 transition-colors hover:bg-hover hover:text-fg-1 focus-visible:bg-hover data-[menu-open]:bg-hover data-[menu-open]:text-fg-1 [overflow-anchor:none]',
        branchChild ? 'fork-tree-child-row' : cn('px-2', indent && ROW_INDENT_CLASS[indent]),
        snippet && !editing && 'py-1',
        // Renaming keeps the fill too: the menu that started it has closed and the focused input is not the row's focus-visible
        // select-none as on ui/Row: a drag or double click selected titles, and WebKit keeps a selection when the next click
        // lands on unselectable chrome. Off while renaming: an ancestor's -webkit-user-select: none blocks selecting in the input
        editing ? 'bg-hover text-fg-1' : 'select-none',
        active && 'bg-active text-fg-strong hover:bg-active data-[menu-open]:bg-active data-[menu-open]:text-fg-strong',
        dragging && 'opacity-40',
      )}
    >
      {/* The mark at 90 %: a filled vendor logo carries more ink than the outlined folder above it (picked over 100 / 86 % in
          lab/desk-files.preview, 2026-10-24). Colour alpha avoids an opacity RenderLayer on every row.
          When this row is a branch root, hovering swaps the mark slot to a clickable fold chevron (Variant A); clicking the
          title and rest of the row still opens the root session normally. */}
      {hasBranches ? (
        <button
          type="button"
          data-mark
          data-branch-toggle={s.id}
          aria-expanded={!branchFolded}
          aria-label={branchFolded ? t('session.showMore', { n: branchCount }) : t('session.showLess')}
          title={branchFolded ? t('session.showMore', { n: branchCount }) : t('session.showLess')}
          onPointerDown={e => e.stopPropagation()}
          onClick={e => { e.stopPropagation(); actions.current.toggleBranchFold?.(s.id); }}
          className="fork-mark-toggle -mr-gap-half flex size-lead shrink-0 cursor-pointer items-center justify-center rounded-sm text-fg-3/75 transition-colors duration-150 hover:bg-active hover:text-fg-1 focus-visible:bg-active focus-visible:text-fg-1 group-hover:text-fg-2 group-aria-selected:text-fg-2"
        >
          <span className="fork-mark-agent"><AgentMark id={s.agent} name={agentName} className={MARK_SIZE} /></span>
          <span className="fork-mark-chev">
            <ChevronRight className={cn('size-3.5 transition-transform duration-(--dur-open) ease-out', !branchFolded && 'rotate-90')} strokeWidth={1.75} />
          </span>
        </button>
      ) : (
        <span data-mark className={cn(flipMounted && 'mark-flip', '-mr-gap-half flex size-lead shrink-0 items-center justify-center text-fg-3/75 transition-colors duration-150 group-hover:text-fg-3 group-focus-visible:text-fg-3 group-aria-selected:text-fg-3 group-data-[menu-open]:text-fg-3')}
          title={s.model ? `${agentName}${t('common.metaSep')}${s.model.name}` : agentName}>
          {flipMounted
            ? <span className={cn('mark-flip-card', MARK_SIZE)} data-flip-armed={flipArmed || undefined}>
              <AgentMark id={s.agent} name={agentName} className={MARK_SIZE} />
              <ModelMark family={s.model!.name} brand={foreign} className={MARK_SIZE} />
            </span>
            : <AgentMark id={s.agent} name={agentName} className={MARK_SIZE} />}
        </span>
      )}
      {editing
        ? <RenameInput initial={s.title}
          onSuggest={suggestible ? () => actions.current.suggestTitle?.(s) ?? Promise.resolve(undefined) : undefined}
          onDone={value => {
            actions.current.edit();
            const title = value.trim();
            if (!title || title === s.title) return;
            const waiting = new Set([session.title, ...(pending?.waiting ?? []), s.title]);
            waiting.delete(title);
            const preview = { title, waiting: [...waiting] };
            setRenamed(preview);
            // Only undo this submission. A later rename or an authoritative push may have replaced it.
            actions.current.rename(s, title, () => setRenamed(current => current === preview ? undefined : current));
          }} />
        : (
          <span className="flex min-w-0 flex-1 flex-col">
            <span className="truncate"><Marked text={branchChild ? stripForkPrefix(s.title) : s.title} terms={terms} /></span>
            {snippet && <span className="truncate text-3 text-fg-3"><Marked text={snippet} terms={terms} /></span>}
          </span>
        )}
      {/* Optional marks sit before the count, keeping its right edge still when a branch needs attention. */}
      {!editing && showCount && (project || model || branchState || s.state) && (
        <span className={cn('flex shrink-0 items-center gap-2 -mr-gap-half text-3 text-fg-3 tabular-nums', CONCEAL)}>{details}</span>
      )}
      {!editing && showCount && (
        <button
          type="button"
          data-branch-chip={s.id}
          aria-expanded={false}
          aria-label={t('session.showMore', { n: branchCount })}
          title={t('session.showMore', { n: branchCount })}
          onPointerDown={e => e.stopPropagation()}
          onClick={e => { e.stopPropagation(); actions.current.toggleBranchFold?.(s.id); }}
          className="-mr-gap inline-flex h-4.5 shrink-0 cursor-pointer items-center gap-1 rounded-sm bg-chip px-1.5 text-3 text-fg-2 tabular-nums transition-colors hover:bg-chip-hover hover:text-fg-1 focus-visible:bg-chip-hover focus-visible:text-fg-1"
        >
          <GitBranch className="size-2.5" strokeWidth={1.75} />
          <span>{branchCount}</span>
        </button>
      )}
      {!editing && (
        <span className={cn(STACK, 'shrink-0 items-center text-3 text-fg-3 tabular-nums', showCount ? 'ml-2 [--session-time:none]' : 'ml-auto')}>
          {showCount && <span aria-hidden className="invisible">{branchTime}</span>}
          <span className={cn('flex items-center justify-end gap-2', CONCEAL)}>
            {!showCount && details}
            <span className="min-w-session-time text-right">{time}</span>
          </span>
          {/* Let the actions use the row padding and the gap after the count. Keep their right edge fixed across folds. */}
          <span className={cn('flex items-center justify-end gap-0.5', REVEAL, hasBranches && '-mr-1.5', showCount && '-ml-1.5')}>
            {floatable && <SessionRowAction icon={PictureInPicture2} action="float-side" label={t('sideChat.openFloating')} onClick={() => actions.current.floatSide?.(s)} />}
            {moveHere && <SessionRowAction icon={FolderInput} label={t('session.move')} onClick={() => actions.current.move(s)} />}
            <SessionRowAction icon={s.pinned ? PinOff : Pin} label={s.pinned ? t('common.unpin') : t('common.pin')}
              onClick={() => actions.current.pin(s)} />
            {archivable && (() => {
              const label = t(s.archived ? 'session.unarchive' : 'session.archive');
              const key = active ? shortcutHint('archiveSession') : '';
              return <SessionRowAction icon={s.archived ? ArchiveRestore : Archive} label={label} title={key ? `${label} ${key}` : label}
                onClick={() => actions.current.archive(s, !s.archived)} />;
            })()}
          </span>
        </span>
      )}
    </div>
  );
  return <SessionContextMenu {...menu} editing={editing} onOpenChange={open => {
    setMenuOpen(open);
    if (!open && foreign && flip !== 'idle') {
      if (flipRelease.current !== undefined) clearTimeout(flipRelease.current);
      flipRelease.current = setTimeout(() => { flipRelease.current = undefined; setFlip('idle'); }, FLIP_RELEASE_MS);
    }
  }}>{row}</SessionContextMenu>;
});

// Marks every occurrence of the search terms in brighter, heavier text
function Marked({ text, terms }: { text: string; terms: string[] }) {
  if (!terms.length) return <>{text}</>;
  return <>{markParts(text, terms).map((part, i) => i % 2 ? <mark key={i} className="bg-transparent font-medium text-fg-strong">{part}</mark> : part)}</>;
}

// Inline rename: ⏎ commits, Esc cancels, blur commits; the callback fires only once (the blur right after Esc doesn't count).
// With `onSuggest`, a magic-wand button sits at the right end to fill the field with a model-generated title while staying in edit mode
export function RenameInput({ initial, label = t('session.titleAria'), onDone, onSuggest }: {
  initial: string;
  label?: string;
  onDone: (title: string) => void;
  onSuggest?: () => Promise<string | undefined>;
}) {
  const ref = useRef<HTMLInputElement>(null);
  const done = useRef(false);
  const mounted = useRef(true);
  const generatingRef = useRef(false);
  const [value, setValue] = useState(initial);
  const [generating, setGenerating] = useState(false);
  useEffect(() => {
    mounted.current = true;
    ref.current?.focus();
    ref.current?.select();
    return () => { mounted.current = false; };
  }, []);
  const finish = (v: string) => { if (done.current) return; done.current = true; onDone(v); };
  const runSuggest = async () => {
    if (!onSuggest || generatingRef.current || done.current) return;
    generatingRef.current = true;
    setGenerating(true);
    try {
      const title = await onSuggest();
      if (mounted.current && !done.current && title) {
        setValue(title);
        requestAnimationFrame(() => {
          if (!mounted.current || done.current) return;
          ref.current?.focus();
          ref.current?.select();
        });
      }
    } finally {
      generatingRef.current = false;
      if (mounted.current) {
        setGenerating(false);
        if (!done.current) ref.current?.focus();
      }
    }
  };
  const input = (
    <input
      ref={ref}
      value={value}
      readOnly={generating}
      onChange={e => setValue(e.target.value)}
      onClick={e => e.stopPropagation()}
      onKeyDown={e => {
        e.stopPropagation();
        if (imeKey(e.nativeEvent)) return;
        if (e.key === 'Enter' && !generatingRef.current) finish(value);
        if (e.key === 'Escape') finish(initial);
      }}
      onBlur={() => { if (!generatingRef.current) finish(value); }}
      aria-label={label}
      className={cn('min-w-0 flex-1 bg-transparent px-0 text-2 text-fg-1 outline-none', generating && 'opacity-60')}
    />
  );
  if (!onSuggest) return input;
  const wandLabel = t(generating ? 'session.suggestTitle.generating' : 'session.suggestTitle');
  return (
    <span className="flex min-w-0 flex-1 items-center gap-1" onClick={e => e.stopPropagation()}>
      {input}
      <button
        type="button"
        disabled={generating}
        title={wandLabel}
        aria-label={wandLabel}
        onMouseDown={e => { e.preventDefault(); e.stopPropagation(); }}
        onPointerDown={e => { e.preventDefault(); e.stopPropagation(); }}
        onClick={e => { e.stopPropagation(); void runSuggest(); }}
        className="inline-flex size-lead shrink-0 items-center justify-center rounded-sm text-fg-3 transition-colors hover:bg-active hover:text-fg-1 focus-visible:bg-active focus-visible:text-fg-1 disabled:pointer-events-none"
      >
        {generating
          ? <span className="inline-flex size-3 animate-spin live-spin text-fg-2"><LoaderCircle className="size-full" strokeWidth={2} /></span>
          : <WandSparkles className="size-3" strokeWidth={1.5} />}
      </button>
    </span>
  );
}
