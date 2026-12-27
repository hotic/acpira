import { cloneElement, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent, type ReactElement, type ReactNode } from 'react';
import { ContextMenu } from '@base-ui/react/context-menu';
import { AppWindow, Archive, ArchiveRestore, ChevronRight, Copy, CornerDownRight, FileDown, FileJson, FileText, Folder, FolderInput, GitBranch, Inbox, Laptop, Layers, LetterText, Link, Mail, MailCheck, Pencil, Pin, PinOff, Puzzle, SquareArrowOutUpRight, Trash2, Undo2 } from 'lucide-react';
import type { ExportFormat } from '@acpira/shared/protocol';
import type { AgentId, AgentInfo, SessionCategory, SessionSummary } from '@acpira/shared/transcript';
import { t } from '../i18n';
import { DropdownMenu } from '../ui/DropdownMenu';
import { OptionContent } from '../ui/Panel';
import { AgentMark } from './AgentMark';
import { BranchDetachIcon } from './BranchDetachIcon';
import { CategoryAddIcon } from './CategoryIcon';
import { useDesktop } from '../desktop';
import type { PluginSlot } from '@acpira/shared/plugins';
import { sessionDropPieces } from '../pluginSlots';
import { sendSession } from '../plugins/SessionDrop';

// A project a session can be moved into: its folder, the folder's display name, and whether it is the window's own
export interface MoveProject {
  cwd: string;
  name: string;
  current: boolean;
  // The SSH host's name for a project on one; a local project has none
  hint?: string;
  // The user section (SessionSection) this project sits in, when one exists
  sectionId?: string;
  sectionName?: string;
}

export interface SessionMenuItemsProps {
  session: SessionSummary;
  // Header only: open the session in an editor tab
  onOpenInEditor?: () => void;
  // SSH host session whose agent can run locally: move it onto this computer with the same id
  onTakeOverLocal?: () => void;
  // Row only: starts the inline RenameInput
  onRename?: () => void;
  onPin: () => void;
  // "Mark as unread", or "mark as read" while the session carries the mark
  onUnread?: (unread: boolean) => void;
  // Fork from the session's last forkable reply; `forkTargets` supplies the agent submenu when more than one is offered.
  // `inBranch`: true only when the session currently sits under a live visible branch root (skips kind choice and spawns a peer).
  onFork?: (agent?: AgentId, branch?: boolean) => void;
  forkTargets?: (branch: boolean) => AgentInfo[];
  inBranch?: boolean;
  // Detach a sub-branch or side chat from its parent tree so it stands as an independent top-level conversation
  onDetachBranch?: () => void;
  // "Archive", or "unarchive" for an archived session; sits beside delete as its keeping alternative
  onArchive?: (archived: boolean) => void;
  // "Move to this project", only when the row offers it and there is no "move to project" submenu (which lists this project)
  onMove?: () => void;
  // "Move to project": every other project the list knows (the window's first), the pick re-homes the session there
  projects?: MoveProject[];
  onMoveTo?: (cwd: string) => void;
  onExport?: (format: ExportFormat) => void;
  // "Copy": the session's link, its transcript as Markdown or plain text, or its working directory (when known)
  onCopy?: (what: SessionCopyKind) => void;
  onDelete: () => void;
  // "Move to category": the categories of the session's own project, the pick (null = take it out) and "new category…".
  // Offered only with onFile. A pinned session gets it too: filing unpins in the engine, so one pick does both
  categories?: SessionCategory[];
  onFile?: (category: string | null) => void;
  onNewCategory?: () => void;
}

export type SessionCopyKind = 'link' | 'markdown' | 'text' | 'cwd';

export interface SessionMenuProps extends SessionMenuItemsProps {
  // The button that opens the menu (an IconButton); aria-label belongs on it
  trigger: ReactElement;
  align?: 'start' | 'end';
  onOpenChange?: (open: boolean) => void;
  // Rows above the session's own, set apart by a rule (a narrow desktop window's header puts the account and settings here)
  lead?: ReactElement[];
}

const separator = (key: string) => <DropdownMenu.Separator key={key} className="my-1 h-px bg-line" />;

// A nested menu row: the trigger with its chevron (and the current value, when it names one), the popup opening beside
// the parent menu
// `side`: where the nested menu opens (the desktop column's menus open to its right, over the chat)
export function Submenu({ icon, label, value, side = 'inline-start', children }: { icon: ReactElement; label: string; value?: string; side?: 'inline-start' | 'inline-end'; children: ReactElement[] }) {
  return (
    <DropdownMenu.SubmenuRoot>
      <DropdownMenu.SubmenuTrigger>
        <OptionContent icon={icon}>{label}</OptionContent>
        {/* At most half the row: the label's own box has no width of its own to keep (flex-1), so a long value would take it all */}
        {value && <span className="min-w-0 max-w-1/2 shrink truncate text-3 text-fg-3">{value}</span>}
        <ChevronRight className="size-3 shrink-0 text-fg-3" strokeWidth={1.5} />
      </DropdownMenu.SubmenuTrigger>
      <DropdownMenu.Portal><DropdownMenu.Positioner side={side} align="start" width="md"><DropdownMenu.Popup>
        <div className="scroll-none flex max-h-pop min-h-0 flex-col overflow-y-auto">{children}</div>
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.SubmenuRoot>
  );
}

// Whether the list shows the session's unread mark (a background session carries it beside its ring)
export const isUnread = (s: SessionSummary) => s.state === 'unread' || !!s.unread;

// The session menu's rows (Cursor's shape): session actions, copy / export / fork, archive and delete. Shared by the "…" dropdown of the list row and the
// header and by the row's right-click menu; Base UI's context menu is built from the same Menu parts, so the rows are one set.
// An item only renders when its handler exists; a separator only between two non-empty groups
// `inWindow`: the desktop app, where "open in editor" opens the session in a window of its own
function sessionMenuItems({ session, onOpenInEditor, onTakeOverLocal, onRename, onPin, onUnread, onFork, forkTargets, inBranch, onDetachBranch, onArchive, onMove, projects = [], onMoveTo, onExport, onCopy, onDelete, categories = [], onFile, onNewCategory }: SessionMenuItemsProps, inWindow = false): ReactElement[] {
  const subSide = inWindow ? 'inline-end' : 'inline-start';
  const top: ReactElement[] = [];
  if (onOpenInEditor) {
    top.push(<DropdownMenu.Item key="editor" onClick={onOpenInEditor}><OptionContent icon={inWindow ? <AppWindow strokeWidth={1.5} /> : <SquareArrowOutUpRight strokeWidth={1.5} />}>{t(inWindow ? 'session.openInWindow' : 'session.openInEditor')}</OptionContent></DropdownMenu.Item>);
  }
  if (onRename) top.push(<DropdownMenu.Item key="rename" onClick={onRename}><OptionContent icon={<Pencil strokeWidth={1.5} />}>{t('common.rename')}</OptionContent></DropdownMenu.Item>);
  top.push(<DropdownMenu.Item key="pin" onClick={onPin}><OptionContent icon={session.pinned ? <PinOff strokeWidth={1.5} /> : <Pin strokeWidth={1.5} />}>{session.pinned ? t('common.unpin') : t('common.pin')}</OptionContent></DropdownMenu.Item>);
  if (onUnread) {
    const unread = isUnread(session);
    top.push(<DropdownMenu.Item key="unread" onClick={() => onUnread(!unread)}><OptionContent icon={unread ? <MailCheck strokeWidth={1.5} /> : <Mail strokeWidth={1.5} />}>{t(unread ? 'session.markRead' : 'session.markUnread')}</OptionContent></DropdownMenu.Item>);
  }
  if (onFile) {
    // A pinned session sits in no category, whatever id its record still carries
    const filed = !session.pinned && categories.some(c => c.id === session.category);
    top.push(<Submenu key="file" side={subSide} icon={<Inbox strokeWidth={1.5} />} label={t('session.category.moveTo')}>{[
      ...categories.map(c => (
        <DropdownMenu.Item key={c.id} onClick={() => onFile(c.id)}>
          <OptionContent icon={<Inbox strokeWidth={1.5} />} checked={c.id === session.category} checkSlot={filed}>{c.name}</OptionContent>
        </DropdownMenu.Item>
      )),
      ...categories.length > 0 ? [separator('sep')] : [],
      ...onNewCategory ? [<DropdownMenu.Item key="new" onClick={onNewCategory}><OptionContent icon={<CategoryAddIcon />}>{t('session.category.newEllipsis')}</OptionContent></DropdownMenu.Item>] : [],
      ...filed ? [<DropdownMenu.Item key="remove" onClick={() => onFile(null)}><OptionContent icon={<Undo2 strokeWidth={1.5} />}>{t('session.category.remove')}</OptionContent></DropdownMenu.Item>] : [],
    ]}</Submenu>);
  }
  // Each project is a one-line row like every other menu option: folder name, and at the row's end the host's name for an
  // SSH project and "current" as quiet text; the full path is the tooltip. Projects filed into custom sections gather
  // under each section's own submenu first, followed by unsectioned projects
  if (onMoveTo && projects.length) {
    const projectItem = (p: MoveProject) => (
      <DropdownMenu.Item key={p.cwd} title={p.cwd} onClick={() => onMoveTo(p.cwd)}>
        <OptionContent icon={<Folder strokeWidth={1.5} />}>
          {p.name}
        </OptionContent>
        {/* Right-aligned plain text, like the host on an SSH project's header in the list: the host, then "current" */}
        {(p.hint || p.current) && (
          <span className="flex min-w-0 max-w-1/2 shrink-0 items-center gap-gap text-3 text-fg-3/70">
            {p.hint && <span className="truncate">{p.hint}</span>}
            {p.current && <span className="shrink-0">{t('session.project.current')}</span>}
          </span>
        )}
      </DropdownMenu.Item>
    );
    const bySection = new Map<string, { id: string; name: string; items: MoveProject[] }>();
    const loose: MoveProject[] = [];
    for (const p of projects) {
      if (p.sectionId) {
        let group = bySection.get(p.sectionId);
        if (!group) {
          group = { id: p.sectionId, name: p.sectionName || t('session.section.untitled'), items: [] };
          bySection.set(p.sectionId, group);
        }
        group.items.push(p);
      } else {
        loose.push(p);
      }
    }
    const groups = [...bySection.values()];
    const items = groups.length
      ? [
        ...groups.map(g => (
          <Submenu key={`sec:${g.id}`} side={subSide} icon={<Layers strokeWidth={1.5} />} label={g.name} value={String(g.items.length)}>
            {g.items.map(projectItem)}
          </Submenu>
        )),
        ...(loose.length ? [separator('sep-project-sec'), ...loose.map(projectItem)] : []),
      ]
      : projects.map(projectItem);
    top.push(<Submenu key="project" side={subSide} icon={<FolderInput strokeWidth={1.5} />} label={t('session.moveToProject')}>{items}</Submenu>);
  } else if (onMove) {
    top.push(<DropdownMenu.Item key="move" onClick={onMove}><OptionContent icon={<FolderInput strokeWidth={1.5} />}>{t('session.move')}</OptionContent></DropdownMenu.Item>);
  }
  // Keep local takeover below project moves so opening the menu does not trigger an accidental handover
  if (onTakeOverLocal) {
    top.push(<DropdownMenu.Item key="takeOverLocal" onClick={onTakeOverLocal}><OptionContent icon={<Laptop strokeWidth={1.5} />}>{t('session.takeOverLocal')}</OptionContent></DropdownMenu.Item>);
  }
  const middle: ReactElement[] = [];
  // Copy: link and folder are written inside the click, transcript formats are fetched
  if (onCopy) {
    middle.push(<Submenu key="copy" side={subSide} icon={<Copy strokeWidth={1.5} />} label={t('session.copy')}>{[
      <DropdownMenu.Item key="link" onClick={() => onCopy('link')}><OptionContent icon={<Link strokeWidth={1.5} />}>{t('session.copy.link')}</OptionContent></DropdownMenu.Item>,
      <DropdownMenu.Item key="markdown" onClick={() => onCopy('markdown')}><OptionContent icon={<FileText strokeWidth={1.5} />}>{t('session.copy.markdown')}</OptionContent></DropdownMenu.Item>,
      <DropdownMenu.Item key="text" title={t('session.export.textHint')} onClick={() => onCopy('text')}><OptionContent icon={<LetterText strokeWidth={1.5} />}>{t('session.export.text')}</OptionContent></DropdownMenu.Item>,
      ...session.cwd ? [<DropdownMenu.Item key="cwd" title={session.cwd} onClick={() => onCopy('cwd')}><OptionContent icon={<Folder strokeWidth={1.5} />}>{t('session.copy.cwd')}</OptionContent></DropdownMenu.Item>] : [],
    ]}</Submenu>);
  }
  // Export: one submenu like Copy; plain text keeps only what was said (prompts and replies, no tools or thinking)
  if (onExport) {
    middle.push(<Submenu key="export" side={subSide} icon={<FileDown strokeWidth={1.5} />} label={t('session.export')}>{[
      <DropdownMenu.Item key="md" onClick={() => onExport('markdown')}><OptionContent icon={<FileText strokeWidth={1.5} />}>{t('session.export.markdown')}</OptionContent></DropdownMenu.Item>,
      <DropdownMenu.Item key="json" onClick={() => onExport('json')}><OptionContent icon={<FileJson strokeWidth={1.5} />}>{t('session.export.json')}</OptionContent></DropdownMenu.Item>,
      <DropdownMenu.Item key="text" title={t('session.export.textHint')} onClick={() => onExport('text')}><OptionContent icon={<LetterText strokeWidth={1.5} />}>{t('session.export.text')}</OptionContent></DropdownMenu.Item>,
    ]}</Submenu>);
  }
  // Fork sits with copy and export: actions that derive from or carry the transcript out, separate from list management above.
  // Top-level sessions choose sub-branch vs parallel session; an existing sub-branch can only spawn a peer branch under the same root, so it picks the agent directly.
  if (onFork) {
    const branches = forkTargets?.(true) ?? [];
    const nested = inBranch ?? Boolean(session.branchOf);
    const agentItems = (agents: AgentInfo[], branch: boolean) => agents.map(a => (
      <DropdownMenu.Item key={a.id} disabled={a.available === false} title={a.available === false ? t('agent.notInstalled') : undefined}
        onClick={() => onFork(a.id === session.agent ? undefined : a.id, branch)}>
        <OptionContent icon={<AgentMark id={a.id} name={a.name} />}>{a.name}</OptionContent>
      </DropdownMenu.Item>
    ));
    if (nested) {
      const agents = branches;
      if (agents.length > 1) {
        middle.push(<Submenu key="fork" side={subSide} icon={<GitBranch strokeWidth={1.5} />} label={t('session.fork')}>{agentItems(agents, true)}</Submenu>);
      } else {
        const only = agents[0];
        middle.push(
          <DropdownMenu.Item key="fork" disabled={!only || only.available === false} title={only?.available === false ? t('agent.notInstalled') : undefined}
            onClick={() => only && onFork(only.id !== session.agent ? only.id : undefined, true)}>
            <OptionContent icon={<GitBranch strokeWidth={1.5} />}>{t('session.fork')}</OptionContent>
          </DropdownMenu.Item>,
        );
      }
    } else {
      const forkKind = (branch: boolean, label: string, icon: ReactElement): ReactElement => {
        const agents = branch ? branches : forkTargets?.(false) ?? [];
        if (agents.length > 1) {
          return <Submenu key={branch ? 'branch' : 'sibling'} side={subSide} icon={icon} label={label}>{agentItems(agents, branch)}</Submenu>;
        }
        const only = agents[0];
        return (
          <DropdownMenu.Item key={branch ? 'branch' : 'sibling'} disabled={!only || only.available === false} title={only?.available === false ? t('agent.notInstalled') : undefined}
            onClick={() => only && onFork(only.id !== session.agent ? only.id : undefined, branch)}>
            <OptionContent icon={icon}>{label}</OptionContent>
          </DropdownMenu.Item>
        );
      };
      middle.push(<Submenu key="fork" side={subSide} icon={<GitBranch strokeWidth={1.5} />} label={t('session.fork')}>{[
        forkKind(true, t('session.fork.branch'), <CornerDownRight strokeWidth={1.5} />),
        forkKind(false, t('session.fork.sibling'), <GitBranch strokeWidth={1.5} />),
      ]}</Submenu>);
    }
  }
  if (onDetachBranch && ((inBranch ?? Boolean(session.branchOf)) || Boolean(session.sideChatOf))) {
    middle.push(
      <DropdownMenu.Item key="detach" onClick={onDetachBranch}>
        <OptionContent icon={<BranchDetachIcon />}>{t('session.detachBranch')}</OptionContent>
      </DropdownMenu.Item>,
    );
  }
  // Plugin pieces that take a dropped session (`drop`): the same call as dragging the row onto them, for the keyboard, a
  // touch screen, or a piece whose tab is not open. One piece is an item, more gather under a submenu
  const targets = sessionDropPieces();
  const sendItem = (p: PluginSlot, label: string) => (
    <DropdownMenu.Item key={`send:${p.plugin}/${p.id}`} onClick={() => sendSession(p, session.id)}><OptionContent icon={<Puzzle strokeWidth={1.5} />}>{label}</OptionContent></DropdownMenu.Item>
  );
  if (targets.length === 1) middle.push(sendItem(targets[0]!, t('session.sendToPiece', { name: targets[0]!.title || targets[0]!.plugin })));
  else if (targets.length > 1) {
    middle.push(<Submenu key="send" side={subSide} icon={<Puzzle strokeWidth={1.5} />} label={t('session.sendTo')}>{targets.map(p => sendItem(p, p.title || p.plugin))}</Submenu>);
  }
  return [
    ...top,
    ...top.length > 0 && middle.length > 0 ? [separator('sep-top')] : [],
    ...middle,
    separator('sep-delete'),
    // Archive keeps the session (the list's archived filter shows it again); delete is the one with no way back once its undo is gone
    ...onArchive ? [<DropdownMenu.Item key="archive" onClick={() => onArchive(!session.archived)}><OptionContent icon={session.archived ? <ArchiveRestore strokeWidth={1.5} /> : <Archive strokeWidth={1.5} />}>{t(session.archived ? 'session.unarchive' : 'session.archive')}</OptionContent></DropdownMenu.Item>] : [],
    <DropdownMenu.Item key="delete" className="text-danger" onClick={onDelete}><OptionContent icon={<Trash2 strokeWidth={1.5} />}>{t(onArchive ? 'session.deleteForever' : 'common.delete')}</OptionContent></DropdownMenu.Item>,
  ];
}

// The portal mounts this only while it is on screen. Keep its items through the exit transition:
// removing them on close flashes an empty strip over the session list.
function MenuItems({ items }: { items: ReactNode | (() => ReactNode) }) {
  return typeof items === 'function' ? items() : items;
}

// The session "…" menu, opened from its trigger button
export function SessionMenu({ trigger, align = 'start', onOpenChange, lead, ...items }: SessionMenuProps) {
  const desktop = useDesktop();
  return (
    <DropdownMenu.Root onOpenChange={onOpenChange}>
      <DropdownMenu.Trigger render={trigger} />
      <DropdownMenu.Portal><DropdownMenu.Positioner side="bottom" align={align} width="md"><DropdownMenu.Popup>
        {lead?.length ? [...lead, separator('sep-lead')] : null}
        <MenuItems items={() => sessionMenuItems(items, desktop)} />
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

// The same menu on right-click (or long press) of a list row, replacing the webview's native Cut / Copy / Paste. The row itself
// becomes the trigger (no wrapper element), and the menu opens at the pointer. Like a native context menu it is as wide as its
// rows (at least the small popup width) and flips to the other side of the pointer when it does not fit. At the fixed popup width
// a narrow session column left no room, so the align shift pinned the menu to the same spot wherever the row was clicked.
// Shifting stays as the fallback when neither side fits.
// `editing`: the row is being renamed. A menu already mounted stays mounted but disabled (the input keeps the native menu),
// so the row element is not remounted. Closing never returns focus: a context menu has no trigger button to return to, and returning
// focus to the row (or to a row right-clicked earlier) either stole focus from the fresh rename input or left the row's
// focus-within action cluster showing without a hover fill
export const contextMenuCollision = { side: 'flip', align: 'flip', fallbackAxisSide: 'none' } as const;
export function SessionContextMenu({ children, onOpenChange, editing, ...items }: SessionMenuItemsProps & { children: ReactElement<Record<string, unknown>>; onOpenChange?: (open: boolean) => void; editing?: boolean }) {
  const desktop = useDesktop();
  return <RowContextMenu items={() => sessionMenuItems(items, desktop)} disabled={editing} onOpenChange={onOpenChange}>{children}</RowContextMenu>;
}

// Any list row's right-click menu, built like the session row's above: project and category headers open the rows of their
// "…" menu here. `disabled` while the row is being renamed.
// The menu's root (positioning, dismissal, list navigation, typeahead, a document listener) mounts on the row's first
// right-click rather than with the row: a list mounts hundreds of rows at a time (a search's first letter, every page of a
// project), and a root per row was most of that work. Arming puts the row under the trigger, a new element: it is created
// with the open menu's look, so no hover fill fades in under the pointer, and the right-click is replayed on it, so the
// menu opens where it was asked. An armed row keeps its root, so a rename picked from the menu never remounts it
export function RowContextMenu({ children, items, disabled, onOpenChange }: { children: ReactElement<Record<string, unknown>>; items: ReactNode | (() => ReactNode); disabled?: boolean; onOpenChange?: (open: boolean) => void }) {
  // undefined until the first right-click; then where it landed, until it is replayed on the trigger; then null
  const [armed, setArmed] = useState<{ x: number; y: number } | null>();
  const row = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!armed) return;
    row.current?.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: armed.x, clientY: armed.y, button: 2, buttons: 2 }));
    setArmed(null);
  }, [armed]);
  if (armed === undefined) {
    const own = children.props.onContextMenu as ((e: ReactMouseEvent<HTMLElement>) => void) | undefined;
    return cloneElement(children, {
      onContextMenu: (e: ReactMouseEvent<HTMLElement>) => {
        own?.(e);
        // Renaming: the input keeps the native menu
        if (disabled || e.defaultPrevented) return;
        e.preventDefault();
        e.stopPropagation();
        setArmed({ x: e.clientX, y: e.clientY });
      },
    });
  }
  return (
    <ContextMenu.Root disabled={disabled} onOpenChange={onOpenChange}>
      <ContextMenu.Trigger ref={row} render={armed ? cloneElement(children, { 'data-menu-open': '' }) : children} />
      {/* Portaled, but React events still bubble up the component tree: a menu click must not reach the row and select it */}
      <DropdownMenu.Portal><DropdownMenu.Positioner className="w-max min-w-pop-sm" collisionAvoidance={contextMenuCollision}><DropdownMenu.Popup finalFocus={false} onClick={e => e.stopPropagation()} onKeyDown={e => e.stopPropagation()}>
        <MenuItems items={items} />
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </ContextMenu.Root>
  );
}
