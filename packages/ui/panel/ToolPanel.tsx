import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import type { FileHit, ProjectBase, ProjectChange } from '@acpira/shared/protocol';
import { ArrowRightToLine, ChartBarStacked, Folder, GitBranch, GitCommitHorizontal, Globe, Layers, LayoutGrid, ListX, PanelRight, Plus, Puzzle, SquareTerminal, X, type LucideIcon } from 'lucide-react';
import { parseRemoteFolder } from '@acpira/shared/remote';
import { useAppearance } from '../appearance';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { revealInline, useRoving } from '../ui/roving';
import { macOS } from '../desktop';
import { hitShortcut } from '../keybindings';
import { vscodeApi } from '../vscodeApi';
import { fileUriOf } from '../chat/drafts';
import { sameRange, selectionDraft, setEditorSelection } from '../chat/editorContext';
import { updateMainComposer } from '../chat/useComposerDraft';
import { InspectorSplitter, clamp, fitPaneBounds, type PaneBounds } from '../chat/subagents/InspectorSplitter';
import { lastRead, project, sameRead, shellResizeIdleIn, type GitStatus } from './api';
import { registerBrowserFrame } from './browserTabs';
import { FileGlyph, absPath, dirOf, markIndex, mediaKind, mediaUrl, nameOf, relPath } from './files';
import { FileTree, ancestors, fileTabMenuItems, menuItem, menuRule } from './FileTree';
import { RowContextMenu } from '../chat/SessionMenu';
import { heldSession } from '../plugins/heldSession';
import { FileViewer, preferMarkdownPreview } from './FileViewer';
import { CommitReviewView, ReviewView } from './ReviewView';
import { NewTab, type TabPick } from './NewTab';
import { PluginFrame } from '../plugins/PluginFrame';
import { ContextTab, type ContextTabInfo } from '../context/ContextTab';
import { ScmTab } from './Scm';
import { pieceKey, pluginPiece, usePluginPieces } from '../pluginSlots';
import { takeArrival } from '../plugins/arrivals';
import { flyStandIn } from '../plugins/Pieces';
import { motionOff } from '../effects/magic';
import { playWhoosh } from '../effects/whoosh';
import { useDocumentHidden } from '../chrome/motion';
import { FILES_TAB, allLiveTabs, anyTab, isCommitReview, isFileView, panel, panelState, sameView, scopedRoot, usePanel, viewKey, type LineRange, type PanelTab, type PanelView, type TabGroup } from './store';
import { TerminalFrame } from './TerminalFrame';
import { useTabDrag } from './tabDrag';

// The desktop app's tool panel (picked in the LAB, lab/desk-panel.preview, 2026-10-23): right of the chat sheet on the
// window canvas, closed until something asks for it (a file link or edit row, ⌥⌘B, its toggle, open_browser). Its tabs sit
// on the window's title line: Files (a viewer beside the project's tree), terminals the engine runs, and browser tabs,
// each the browser page in a frame

export const TOGGLE_KEY = macOS ? '⌥⌘B' : 'Ctrl+Alt+B';
// The open and close ease, as long as the session column's fold (desktop.css)
export const MOVE_MS = 400;

// A path a tool call names, relative to the project when inside it (undefined outside). A folder on an SSH host is named
// by its path there, as the agent's tools name its files
export function projectPath(root: string, path: string): string | undefined {
  if (path === '~' || /^~[\\/]/.test(path)) return undefined;
  if (/^([a-z]:)?[\\/]/i.test(path)) return relPath(parseRemoteFolder(root)?.path ?? root, path);
  const rel = path.replace(/\\/g, '/').replace(/^\.\//, '');
  return rel.startsWith('../') ? undefined : rel;
}

// `target` (as a Markdown file wrote it) joined to the file's folder, `.` and `..` resolved; undefined above the project
function joinFrom(dir: string, target: string): string | undefined {
  const parts: string[] = dir ? dir.split('/') : [];
  for (const part of target.replace(/\\/g, '/').split('/')) {
    if (part === '' || part === '.') continue;
    if (part !== '..') parts.push(part);
    else if (!parts.pop()) return;
  }
  return parts.join('/') || undefined;
}

// A link clicked in a Markdown preview. A relative one names a file from the file's folder, as Markdown does; when
// nothing is there it is taken from the project folder, where docs often name paths from (`src/a.ts` in inline code)
async function openMarkdownLink(f: ProjectFiles, from: string, target: string, line: number | undefined, openEditor?: (path: string, line?: number) => void) {
  const show = (rel: string) => { f.reveal(rel); panel.showView(f.key, { path: rel, ...(line !== undefined ? { line } : {}) }, f.tab); };
  if (/^([a-z]:)?[\\/]/i.test(target)) {
    const rel = relPath(f.root, target);
    if (rel !== undefined) show(rel);
    else openEditor?.(target, line);
    return;
  }
  const near = joinFrom(dirOf(from), target);
  const fromRoot = projectPath(f.root, target);
  if (near !== undefined && near !== fromRoot && fromRoot !== undefined && (await project.file(f.sessionId, near)).error === 'missing') show(fromRoot);
  else if (near !== undefined) show(near);
  else if (fromRoot !== undefined) show(fromRoot);
}

export interface ToolPanelDockProps {
  sessionId?: string;
  // The session's project folder; without one the panel has nothing to show and stays away
  cwd?: string;
  running: boolean;
  // A narrow window: the open panel is a page over the window
  narrow: boolean;
  // The chat sheet, whose room the panel's width is carved from
  sheet: RefObject<HTMLDivElement | null>;
  searchFiles: (query: string) => Promise<FileHit[]>;
  openEditor?: (path: string, line?: number) => void;
  openPlan?: (planId: string) => void;
  // The composer offers a picked range as the live selection (the shell's "share editor selection" setting)
  shareSelection?: boolean;
  // What the context tab reads beside the agent's report
  context?: ContextTabInfo;
  // False while another full-window view (Settings) sits over the chat: pauses shortcuts and hides frames without unmounting them
  active?: boolean;
}

// The open panel's width as chosen, clamped to the room beside the chat
const panelWidth = (w: number) => `clamp(var(--tool-panel-min), ${w}px, calc(100% - var(--tool-main-min)))`;
const commitWidth = (w: number) => panel.setWidth(w);

// Before a drag of a pane beside the chat: a docked panel squeezed under its chosen width (flex-shrink 1000, panel.css)
// takes back any room that drag frees ahead of the chat, so its far edge moved while the dragged edge stayed. Keeping the
// width it shows as its choice leaves the chat the only side that gives and takes
export function holdToolPanelWidth(shell: Element | null) {
  const wrap = shell?.querySelector<HTMLElement>(':scope > [data-tool-panel-wrap][data-shown]:not([data-moving])');
  if (!wrap) return;
  const shown = Math.round(wrap.getBoundingClientRect().width);
  const chosen = panelState().width ?? Number.parseFloat(getComputedStyle(wrap).getPropertyValue('--tool-panel-w'));
  if (shown < chosen - 1) panel.setWidth(shown);
}

// The panel beside the sheet and its toggle pinned at the window's top-right corner
export const ToolPanelDock = memo(function ToolPanelDock(p: ToolPanelDockProps) {
  // Memo / a cached parent can skip this on a language switch: subscribe so the strings follow the new locale
  useLocale();
  const s = usePanel();
  // Re-rendered when a plugin's tab piece comes or goes, which can be all the panel has
  const tabPieces = usePluginPieces('panel.tab');
  // A tab piece applied from a card flies onto the panel's toggle, then opens as a tab (plugins/arrivals.ts)
  // One flight per piece: another piece arriving leaves it alone, the piece going (an Undo mid-flight) ends it, and the
  // landing opens the tab only if that very version is still in effect
  const toggle = useRef<HTMLButtonElement>(null);
  const flights = useRef(new Map<string, AbortController>());
  useEffect(() => () => { for (const f of flights.current.values()) f.abort(); }, []);
  useEffect(() => {
    const at = toggle.current;
    const live = new Set(tabPieces.map(p => pieceKey(p.plugin, p.id)));
    for (const [key, f] of flights.current) if (!live.has(key)) { f.abort(); flights.current.delete(key); }
    for (const piece of tabPieces) {
      const from = takeArrival(piece.plugin, 'panel.tab');
      if (!from || !at) continue;
      const key = pieceKey(piece.plugin, piece.id);
      flights.current.get(key)?.abort();
      const flight = new AbortController();
      flights.current.set(key, flight);
      // The same whoosh as a piece landing in its slot (Pieces.tsx useArrival)
      if (!motionOff()) playWhoosh('piece');
      flyStandIn(from, at, () => at.getBoundingClientRect(), () => {
        flights.current.delete(key);
        if (pluginPiece(piece.plugin, piece.id)?.html === piece.html) panel.openPlugin(piece.plugin, piece.id, piece.title || piece.plugin);
      }, flight.signal);
    }
  }, [tabPieces]);
  const anyEnabled = anyTab(s);
  const aside = useRef<HTMLElement>(null);
  const shown = anyEnabled && s.open && !!p.cwd && !!p.sessionId;
  const [moving, setMoving] = useState(0);
  // A drag writes the width straight onto the aside: a state update per frame re-rendered the dock and every panel tab
  // under it. The release commits it to the store, whose render writes the same value
  const dragTo = useCallback((w: number) => { aside.current?.style.setProperty('width', panelWidth(w)); }, []);
  // A drag that ended where it started committed nothing, so the default comes back through the style as well
  const resetWidth = useCallback(() => { aside.current?.style.setProperty('width', 'var(--tool-panel-w)'); panel.setWidth(undefined); }, []);
  const bounds = useCallback((): PaneBounds => {
    const element = aside.current ?? document.documentElement;
    const px = (name: string) => Number.parseFloat(getComputedStyle(element).getPropertyValue(name));
    const sheet = p.sheet.current;
    const inset = sheet ? Number.parseFloat(getComputedStyle(sheet).marginRight) || 0 : 0;
    const room = (sheet?.offsetWidth ?? 0) + (aside.current?.offsetWidth ?? 0) + inset;
    return fitPaneBounds(aside.current, { min: px('--tool-panel-min'), max: room - px('--tool-main-min'), initial: px('--tool-panel-w') });
  }, [p.sheet]);
  // Opening or closing eases the width; meanwhile the content keeps the width it has open, clipped instead of re-wrapped
  const wasShown = useRef(shown);
  if (wasShown.current !== shown) {
    wasShown.current = shown;
    if (!p.narrow) {
      const el = aside.current;
      const open = shown
        ? (() => { const b = bounds(); return clamp(s.width ?? b.initial, b.min, b.max); })()
        : el ? el.getBoundingClientRect().width || el.offsetWidth : undefined;
      // A reversal keeps the full content width instead of freezing it at a half-open frame.
      if (open && (!moving || shown)) el?.style.setProperty('--tool-panel-open', `${open}px`);
      // Docked open, flex-shrink: 1000 can squeeze the aside below its computed CSS width. Flush the rendered width
      // before data-shown drops flex-shrink and starts the transition to 0, or closing animates from the un-shrunk
      // width and widens past the room on frame 0 (getComputedStyle returns the used width, so flush unconditionally).
      if (!shown && el && open) {
        if (moving) el.style.transitionProperty = 'opacity';
        el.style.setProperty('width', `${open}px`, moving ? 'important' : '');
        void el.offsetWidth;
        if (moving) {
          el.style.transitionProperty = '';
          el.style.setProperty('width', `${open}px`);
        }
      }
      setMoving(m => m + 1);
    }
  }
  // View report: the panel eases out to most of the room it shares with the chat, unless it is that wide already. Before
  // paint, so a panel opening by the same click eases straight to the wider width
  const widenSeen = useRef(s.widen);
  useLayoutEffect(() => {
    if (s.widen === widenSeen.current) return;
    widenSeen.current = s.widen;
    if (p.narrow || !shown) return;
    const b = bounds();
    const now = clamp(s.width ?? b.initial, b.min, b.max);
    // The most the panel may take plus what the chat keeps is the room they share; the report takes most of it, so the
    // parts it opens below the map read without scrolling
    const mainMin = Number.parseFloat(getComputedStyle(aside.current ?? document.documentElement).getPropertyValue('--tool-main-min')) || 0;
    const target = clamp(Math.round((b.max + mainMin) * 0.6), b.min, b.max);
    if (target <= now) return;
    aside.current?.style.setProperty('--tool-panel-open', `${target}px`);
    setMoving(m => m + 1);
    panel.setWidth(target);
  }, [s.widen, s.width, shown, p.narrow, bounds]);
  useEffect(() => {
    if (!moving) return;
    const timer = setTimeout(() => setMoving(0), MOVE_MS);
    return () => clearTimeout(timer);
  }, [moving]);
  // ⌥⌘B, VS Code's secondary side bar key (⌘B stays with the session column)
  const active = p.active !== false;
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.defaultPrevented || !hitShortcut(e, 'toggleToolPanel')) return;
      e.preventDefault();
      panel.toggle();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [active]);
  const width = s.width;
  // Mounted from the first opening on, so a closed panel (or a temporary switch to a project-less chat) keeps its browser
  // pages, terminals and scroll positions alive instead of closing their proxies and shells
  const [opened, setOpened] = useState(shown);
  if (shown && !opened) setOpened(true);
  const lastTarget = useRef<{ sessionId: string; cwd: string }>(undefined);
  if (p.cwd && p.sessionId) lastTarget.current = { sessionId: p.sessionId, cwd: p.cwd };
  const target = p.cwd && p.sessionId ? { sessionId: p.sessionId, cwd: p.cwd } : lastTarget.current;
  if (!anyEnabled) return null;
  const label = shown ? t('panel.hide') : t('panel.show');
  return (
    <>
      <aside ref={aside} aria-label={t('panel.label')} inert={!shown} data-tool-panel-wrap data-moving={moving || undefined} data-shown={shown || undefined}
        // How it shrinks beside the chat lives in panel.css
        className={cn('relative flex min-h-0 flex-col', p.narrow ? cn('absolute inset-0 z-30', !shown && 'hidden') : 'order-last', !shown && 'overflow-hidden')}
        style={p.narrow ? undefined : { width: shown ? (width !== undefined ? panelWidth(width) : 'var(--tool-panel-w)') : 0 }}>
        {shown && !p.narrow && !moving && (
          <InspectorSplitter width={width} bounds={bounds} onDrag={dragTo} onCommit={commitWidth} onReset={resetWidth} />
        )}
        {target && opened && (
          <ToolPanel sessionId={target.sessionId} root={target.cwd} running={p.running} panelShown={shown && active} searchFiles={p.searchFiles} openEditor={p.openEditor} openPlan={p.openPlan} shareSelection={p.shareSelection} context={p.context} />
        )}
      </aside>
      {p.cwd && p.sessionId && (
        <div data-panel-toggle className="pointer-events-none absolute top-0 right-0 z-40 flex h-[calc(var(--hdr)+var(--title-top))] items-center pt-[calc(var(--title-top)+var(--hdr-drop,0px))] pr-[calc(var(--sheet-inset)+var(--line-end)+var(--caps-w,0px))]">
          <IconButton ref={toggle} className="pointer-events-auto" title={`${label} ${TOGGLE_KEY}`} aria-label={t('panel.label')} aria-pressed={shown} onClick={() => panel.toggle()}>
            <PanelRight strokeWidth={1.5} />
          </IconButton>
        </div>
      )}
    </>
  );
});

export const TAB_ICON: Record<PanelTab['kind'], LucideIcon> = { files: Folder, new: LayoutGrid, terminal: SquareTerminal, browser: Globe, plugin: Puzzle, context: ChartBarStacked };
const hostOf = (url: string) => { try { return new URL(url).host; } catch { return url; } };
export function tabLabel(tab: PanelTab): string {
  switch (tab.kind) {
    case 'files': return t('panel.files');
    case 'new': return t('panel.newTab');
    // The process in its foreground, as the engine names it (zsh, node, vim …)
    case 'terminal': return tab.title || t('panel.terminal');
    case 'browser': return tab.title || (tab.url ? hostOf(tab.url) : t('panel.browser'));
    case 'plugin': return tab.title || tab.plugin;
    case 'context': return t('usage.title');
  }
}
// A tab's tooltip: a terminal's folder, a plugin piece's plugin, else its label
export const tabTitle = (tab: PanelTab) => (tab.kind === 'terminal' ? `${tabLabel(tab)} — ${tab.cwd}` : tab.kind === 'plugin' ? `${tabLabel(tab)} — ${tab.plugin}` : undefined);

// As tall as the hover fill of the icon buttons on its line (the new-tab plus, the chat header's actions), with its corner
// An end that holds a glyph (the icon, the close button) is padded so the glyph sits in a square cap (pl-tab-cap): the
// close button's hover box is then as far from the tab's side as from its top and bottom. The width cap is a plain length:
// a percentage in it (min(cap, 100%)) is dropped when the tab list sizes itself to its tabs, so a long title widened the
// list to the whole name while the tab stopped at the cap, leaving a gap before "+". A narrow list still shrinks the tab
// A tab held in a drag (`data-dragging`, panel/tabDrag.ts) lies over the tabs it passes, its title at full strength
const TAB = 'group/tab inline-flex h-ctl-fill max-w-(--panel-tab-max) shrink items-center gap-1.5 rounded-ctl-fill pl-tab-cap text-2 transition-colors data-dragging:z-10 data-dragging:text-fg-1';

// Both desktop layouts shrink tab titles before scrolling. Keep the selected tab whole when
// its container resizes, without scrollIntoView moving any of the shell's ancestor scrollports.
// `onMove`: its tabs drag along it to reorder (panel/tabDrag.ts), `split` keeping the tabs before that index apart from the rest
export function PanelTabList({ children, onMove, split }: { children: ReactNode; onMove?: (from: number, to: number) => void; split?: number }) {
  // Arrows move the focus only: a tab here can hold a terminal or a page, so Enter / Space opens it
  const { ref, onKeyDown } = useRoving<HTMLDivElement>();
  const drag = useTabDrag(ref, onMove, split);
  const { font, density } = useAppearance();
  const locale = useLocale();
  const reveal = useCallback(() => {
    const list = ref.current;
    if (!list) return;
    // Compare fractional boxes: at 110% page zoom WebKit reports scrollWidth 26 and clientWidth 25 for a whole "文件".
    const text = document.createRange();
    const textWidth = (label: HTMLElement) => {
      text.selectNodeContents(label);
      return text.getBoundingClientRect().width;
    };
    const active = list.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
    // Cap the selected tab's floor at its natural width, so a short title neither gains blank room nor squeezes its neighbours.
    // Set it before measuring which labels actually need to hide below.
    const label = active?.querySelector<HTMLElement>('[data-tab-label]');
    const last = active?.lastElementChild;
    if (active && label && last) {
      const end = last.getBoundingClientRect().right + parseFloat(getComputedStyle(last).marginRight) + parseFloat(getComputedStyle(active).paddingRight);
      const fit = end - active.getBoundingClientRect().left - label.getBoundingClientRect().width + textWidth(label);
      const floor = `${fit}px`;
      if (active.style.getPropertyValue('--tab-fit') !== floor) active.style.setProperty('--tab-fit', floor);
    }
    // Hide only truly clipped titles with less than two letters' room. Opacity keeps their measured width unchanged.
    // Batch all layout/style reads before any opacity writes (all tab labels share the same font size).
    const titles = list.querySelectorAll<HTMLElement>('[data-tab-label]');
    if (titles.length) {
      const minWidth = 2 * parseFloat(getComputedStyle(titles[0]!).fontSize);
      const opacities = new Array<string>(titles.length);
      for (let i = 0; i < titles.length; i++) {
        const title = titles[i]!;
        const width = title.getBoundingClientRect().width;
        const squeezed = width < minWidth && textWidth(title) - width > 0.5;
        opacities[i] = squeezed ? '0' : '';
      }
      for (let i = 0; i < titles.length; i++) {
        const title = titles[i]!;
        const opacity = opacities[i]!;
        if (title.style.opacity !== opacity) title.style.opacity = opacity;
      }
    }
    if (active) revealInline(list, active);
  }, [ref]);
  useLayoutEffect(reveal, [reveal, font, density, locale]);
  useLayoutEffect(() => {
    const list = ref.current;
    if (!list) return;
    const observer = new ResizeObserver(reveal);
    observer.observe(list);
    // Watch the tab DOM, not every parent commit. Excluding style also excludes our own fit and opacity writes.
    const tabs = new MutationObserver(reveal);
    tabs.observe(list, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ['aria-selected', 'class'] });
    const shell = list.closest<HTMLElement>('.acp-shell');
    let size = shell?.style.getPropertyValue('--ui-font-size');
    const sizes = new MutationObserver(() => {
      const next = shell?.style.getPropertyValue('--ui-font-size');
      if (size !== next) { size = next; reveal(); }
    });
    if (shell) sizes.observe(shell, { attributes: true, attributeFilter: ['style'] });
    document.fonts?.addEventListener('loadingdone', reveal);
    return () => {
      observer.disconnect();
      tabs.disconnect();
      sizes.disconnect();
      document.fonts?.removeEventListener('loadingdone', reveal);
    };
  }, [reveal]);
  return <div ref={ref} role="tablist" aria-label={t('panel.label')} onKeyDown={onKeyDown} {...drag} className={cn('flex min-w-0 items-center gap-1 overflow-x-auto [scrollbar-width:none]', onMove && 'select-none')}>{children}</div>;
}

// A tab "+" just made sits under the pointer, its icon where the close button would show: it keeps the icon until the
// pointer leaves it (or rests on it a second), so a double click on "+" does not close what the first click opened
export function useFreshTab() {
  const [fresh, setFresh] = useState<{ id: string; at: number }>();
  return {
    made: (id: string) => setFresh({ id, at: performance.now() }),
    guard: (id: string): TabGuard | undefined => (fresh?.id === id ? {
      leave: () => setFresh(undefined),
      move: () => { if (performance.now() - fresh.at > 1000) setFresh(undefined); },
    } : undefined),
  };
}

interface TabGuard { leave: () => void; move: () => void }

// One tab on the window's title line. Where its close button sits follows the platform's own tabs:
// - macOS: the icon turns into the close button on hover, so no room is kept for one beside the title, which spread the
//   inactive tabs apart (the LAB, 2026-10-23)
// - Windows and Linux: at the tab's end, in room kept for it, shown on the selected tab and on hover (Edge, VS Code,
//   Windows Terminal), with no setting to flip it
// `data-part="tab"` / `"tab-close"` are plugin style hooks (STYLE_HOOKS), so a skin can restyle or move them
// A session row held over a plugin tab that takes drops opens it after this pause, so the row can go on into its frame
const SPRING_MS = 600;

export function TabButton({ label, title, icon, on, closable, guard, closeAt = macOS ? 'start' : 'end', group, menu, spring, onSelect, onClose }: {
  label: string;
  title?: string;
  // The icon drawn with the classes given (they fade it for the close button)
  icon: (className: string) => ReactNode;
  on: boolean;
  closable: boolean;
  guard?: TabGuard;
  // Overridden only by the LAB, to show the other platform's tab
  closeAt?: 'start' | 'end';
  group?: TabGroup;
  // Additional menu items for the file under this tab.
  menu?: () => ReactNode;
  // A plugin tab whose piece takes dropped sessions (`drop`): a held session row hovering on it selects it
  spring?: boolean;
  onSelect: () => void;
  onClose: () => void;
}) {
  // dragleave fires on every move between the tab's own children, so hovering is told by dragover still coming in
  const hover = useRef<{ timer?: ReturnType<typeof setTimeout>; last: number }>({ last: 0 });
  const springOver = spring && !on ? () => {
    if (!heldSession()) return;
    const h = hover.current;
    h.last = performance.now();
    h.timer ??= setTimeout(() => {
      h.timer = undefined;
      if (heldSession() && performance.now() - h.last < SPRING_MS / 3) onSelect();
    }, SPRING_MS);
  } : undefined;
  useEffect(() => () => clearTimeout(hover.current.timer), []);
  const atStart = closable && closeAt === 'start';
  const atEnd = closable && closeAt === 'end';
  const close = (shown: string) => (
    <span role="button" tabIndex={-1} data-part="tab-close" aria-label={t('panel.closeTab')} title={t('panel.closeTab')} onClick={e => { e.stopPropagation(); onClose(); }}
      className={cn('absolute -inset-0.5 flex items-center justify-center rounded-tab-close text-fg-2 opacity-0 transition-opacity hover:bg-active hover:text-fg-1', guard ? 'pointer-events-none' : shown)}>
      <X strokeWidth={1.5} className="size-3.5" />
    </span>
  );
  const button = (
    <button type="button" role="tab" data-part="tab" title={title ?? label} aria-selected={on} onClick={onSelect}
      onDragEnter={springOver} onDragOver={springOver}
      onAuxClick={e => { if (closable && e.button === 1) onClose(); }}
      onPointerLeave={guard?.leave} onPointerMove={guard?.move}
      className={cn(TAB, atEnd ? 'pr-tab-cap' : 'pr-2', on ? 'min-w-[min(var(--panel-tab-on-min),var(--tab-fit,var(--panel-tab-on-min)),100%)] bg-active text-fg-1' : 'min-w-[min(var(--panel-tab-min),100%)] text-fg-2 hover:bg-hover hover:text-fg-1')}>
      <span className="relative flex size-icon shrink-0 items-center justify-center">
        {icon(cn('size-icon transition-opacity', atStart && !guard && 'group-hover/tab:opacity-0'))}
        {atStart && close('group-hover/tab:opacity-100')}
      </span>
      <span data-tab-label className="min-w-0 truncate">{label}</span>
      {atEnd && <span className="relative flex size-icon shrink-0">{close(on ? 'opacity-100' : 'group-hover/tab:opacity-100')}</span>}
    </button>
  );
  if (!closable) return button;
  return <RowContextMenu items={() => <>
    {menuItem('close', X, t('common.close'), onClose)}
    {menuItem('others', ListX, t('panel.closeOthers'), () => group && panel.closeSiblings(group, 'others'), !group || group.tabs.length < 2)}
    {menuItem('right', ArrowRightToLine, t('panel.closeRight'), () => group && panel.closeSiblings(group, 'right'), !group || group.index === group.tabs.length - 1)}
    {menu && <>{menuRule('file-actions')}{menu()}</>}
  </>}>{button}</RowContextMenu>;
}

// A file (relative to the project, or absolute) or the project folder (an empty path) as a mention in the main composer
export function mentionFile(root: string, path: string) {
  const full = absPath(parseRemoteFolder(root)?.path ?? root, path);
  const uri = fileUriOf(full) ?? full;
  updateMainComposer(d => (d.some(x => x.kind === 'file' && x.uri === uri) ? d : [...d, { kind: 'file', uri, name: path || nameOf(root) }]), true);
}

// A file tab's right-click menu; none for the review, a commit review, or a plan shown from its Markdown with no file of its own
export function fileTabMenu(view: PanelView | null | undefined, root: string, openEditor?: (path: string) => void, terminal?: boolean, sessionId?: string, filesLayout = false): (() => ReactNode) | undefined {
  if (!isFileView(view) || (view.planId && !/^([a-z]:)?[\\/]/i.test(view.path))) return undefined;
  const path = view.path;
  return () => fileTabMenuItems({
    root, sessionId, path, openEditor, terminal,
    onMention: rel => mentionFile(root, rel),
    onRevealInTree: rel => panel.revealFile(root, rel, filesLayout),
  });
}

// What "+" made becomes in its place: a terminal, a browser tab or a plugin's piece; Files and Source Control focus
// the singleton explorer instead of spawning duplicate tabs
export function pickNewTab(tab: string, choice: TabPick, root: string) {
  if (choice.kind === 'browser') panel.openBrowser(choice.url, tab);
  else if (choice.kind === 'terminal') panel.openTerminal(root, tab);
  else if (choice.kind === 'plugin') panel.openPlugin(choice.plugin, choice.piece, choice.title, tab);
  else if (choice.kind === 'scm') panel.openScm(tab);
  else panel.openFiles(tab);
}

// A path a terminal printed (absolute): a file of the project opens in the viewer (`reveal`: and shows in the files
// layout's explorer), any other in the editor
export function terminalPathOpener(root: string, openEditor?: (path: string, line?: number) => void, reveal?: (path: string) => void) {
  return (path: string, line?: number) => {
    if (!panelState().files) { openEditor?.(path, line); return; }
    const rel = projectPath(root, path);
    if (rel === undefined) { openEditor?.(path, line); return; }
    reveal?.(rel);
    panel.openFile(root, rel, line);
  };
}

// A plan document opened on the desktop: in the tool panel's Markdown viewer, as a project file when its path lies inside
// `root`, else with the plan's own Markdown
export function openPlanInPanel(root: string, plan: { id: string; path?: string; markdown: string }, line?: number) {
  preferMarkdownPreview();
  const rel = plan.path ? projectPath(root, plan.path) : undefined;
  if (rel !== undefined) {
    panel.openFile(root, rel, line);
    return;
  }
  const path = plan.path ? plan.path.replace(/\\/g, '/') : 'plan.md';
  panel.openPlan(root, { path, text: plan.markdown, planId: plan.id, ...(line !== undefined ? { line } : {}) });
}

interface ToolPanelProps {
  sessionId: string;
  root: string;
  running: boolean;
  panelShown: boolean;
  searchFiles: (query: string) => Promise<FileHit[]>;
  openEditor?: (path: string, line?: number) => void;
  openPlan?: (planId: string) => void;
  shareSelection?: boolean;
  context?: ContextTabInfo;
}

// Below this panel width the right-side explorer opens as an overlay drawer so code keeps readable room
const SPLIT_MIN = 540;
const DEFAULT_PANEL_W = 560;

function ToolPanel(p: ToolPanelProps) {
  panel.setContext(p.sessionId, p.root);
  const s = usePanel();
  const fresh = useFreshTab();
  const bodyRef = useRef<HTMLDivElement>(null);
  const [panelW, setPanelW] = useState(() => s.width ?? DEFAULT_PANEL_W);
  useEffect(() => {
    const el = bodyRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(entries => {
      const w = entries[0]?.contentRect.width ?? 0;
      if (w > 0) setPanelW(Math.round(w));
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const livePages = allLiveTabs(s);
  const pluginTabs = usePluginPieces('panel.tab');
  const pages = s.tabs.filter(tab => tab.kind !== 'files');
  const onFiles = s.tabs.find(tab => tab.id === s.tab)?.kind === 'files';
  const r = scopedRoot(p.root, p.sessionId);
  const f = useProjectFiles({
    sessionId: p.sessionId,
    root: p.root,
    running: p.running,
    shareSelection: p.shareSelection,
    shown: p.panelShown && s.files && (onFiles || s.treeOpen),
    reviewByDefault: onFiles && pages.length === 0,
  });
  const opened = s.opened[r] ?? [];
  const views = s.files ? (f.view && !opened.some(v => sameView(v, f.view!)) ? [...opened, f.view] : opened) : [];
  const shown = onFiles ? f.view : undefined;
  const hasContent = views.length > 0 || pages.length > 0;
  const tabs = [...views, ...pages];
  const groupAt = (index: number) => ({ tabs, index, stageKey: r });
  // Dragging keeps file views and tool pages in separate groups, matching the files layout
  const moveTab = (from: number, to: number) => {
    const view = views[from];
    if (view !== undefined) {
      panel.moveView(r, views, from, to);
      panel.showView(r, view);
      return;
    }
    const page = pages[from - views.length];
    if (!page) return;
    panel.moveTab(page.id, pages[to - views.length]!.id);
    panel.select(page.id);
  };
  const canSplit = panelW >= SPLIT_MIN;
  const fullNav = s.files && !hasContent;
  const sideNavShown = s.files && !fullNav && s.treeOpen;
  const splitNav = sideNavShown && canSplit;
  const overlayNav = s.files && !fullNav && !canSplit;
  const explorerVisible = p.panelShown && (fullNav || sideNavShown);
  const scm = s.explorerTab === 'scm';
  const [scmMounted, setScmMounted] = useState(scm);
  if (scm && !scmMounted) setScmMounted(true);
  const filesLit = (fullNav || sideNavShown) && !scm;
  const scmLit = (fullNav || sideNavShown) && scm;
  const activeFile = isFileView(shown) && shown.text === undefined && !shown.commit ? shown.path : undefined;
  const activeCommit = isFileView(shown) && shown.commit
    ? { repo: shown.commit.repo, hash: shown.commit.hash, file: shown.commit.file }
    : isCommitReview(shown)
      ? { repo: shown.commitReview.repo, hash: shown.commitReview.hash }
      : undefined;
  // Dragged explorer width in split mode; double-clicking the splitter restores the responsive token share
  const [dragW, setDragW] = useState<number>();
  const treeW = dragW ?? s.treeW;
  const treeBounds = useCallback((): PaneBounds => {
    const element = bodyRef.current ?? document.documentElement;
    const px = (name: string) => Number.parseFloat(getComputedStyle(element).getPropertyValue(name));
    const room = element.clientWidth;
    return { min: px('--tree-min'), max: room - px('--viewer-min'), initial: clamp(room * px('--tree-share') / 100, px('--tree-min'), px('--tree-max')) };
  }, []);
  // Picking a file in overlay mode auto-dismisses the drawer so code immediately takes full width
  const openFromNav = (path: string) => {
    f.open(path);
    if (!canSplit) panel.toggleTree(false);
  };
  const openCommitFileFromNav = (path: string, commit: Parameters<typeof panel.openCommitFile>[2]) => {
    panel.openCommitFile(p.root, path, commit);
    if (!canSplit) panel.toggleTree(false);
  };
  const openCommitReviewFromNav = (commit: Parameters<typeof panel.openCommitReview>[1]) => {
    panel.openCommitReview(p.root, commit);
    if (!canSplit) panel.toggleTree(false);
  };
  return (
    <div className="flex min-h-0 flex-1 flex-col pt-[var(--title-top)]" data-tool-panel data-split-nav={splitNav || undefined}>
      {/* The tabs on the window's title line: open file views and pages on the left, singleton explorer toggles on the right
          directly above the right-edge explorer, separated by a hairline from the pinned outer panel toggle */}
      <div data-drag-region data-panel-tabs data-has-nav={s.files || undefined}
        className="flex h-hdr shrink-0 items-center gap-1 pt-(--hdr-drop) pr-(--panel-tabs-trail) pl-[var(--tabs-lead,var(--start-x))]">
        <PanelTabList onMove={moveTab} split={views.length}>
          {views.map((v, index) => (v === 'review'
            ? <TabButton key="review" label={t('panel.allChanges')} on={!!shown && sameView(shown, v)} closable group={groupAt(index)}
                icon={className => <Layers strokeWidth={1.5} className={className} />}
                onSelect={() => panel.showView(r, v)} onClose={() => panel.closeView(p.root, v)} />
            : isCommitReview(v)
              ? <TabButton key={`commit:${v.commitReview.repo}:${v.commitReview.hash}`}
                  label={`${v.commitReview.short} ${v.commitReview.subject}`} title={`${v.commitReview.short} ${v.commitReview.subject}`}
                  on={!!shown && sameView(shown, v)} closable group={groupAt(index)}
                  icon={className => <GitCommitHorizontal strokeWidth={1.5} className={className} />}
                  onSelect={() => panel.showView(r, v)} onClose={() => panel.closeView(p.root, v)} />
              : <TabButton key={`file:${v.commit ? `${v.commit.hash}:` : ''}${v.path}`}
                  label={v.commit ? `${nameOf(v.path)} (${v.commit.short})` : nameOf(v.path)}
                  title={v.commit ? `${v.path} @ ${v.commit.short}${v.commit.subject ? ` — ${v.commit.subject}` : ''}` : v.path}
                  on={!!shown && sameView(shown, v)} closable group={groupAt(index)}
                  icon={className => <FileGlyph name={v.path} className={className} />}
                  menu={fileTabMenu(v, p.root, p.openEditor, s.terminal, p.sessionId)}
                  onSelect={() => panel.showView(r, v)} onClose={() => panel.closeView(p.root, v)} />))}
          {pages.map((tab, index) => {
            const Icon = TAB_ICON[tab.kind];
            return (
              <TabButton key={tab.id} label={tabLabel(tab)} title={tabTitle(tab)} on={tab.id === s.tab} closable guard={fresh.guard(tab.id)} group={groupAt(views.length + index)}
                spring={tab.kind === 'plugin' && !!pluginPiece(tab.plugin, tab.piece)?.drop}
                icon={className => <Icon strokeWidth={1.5} className={className} />}
                onSelect={() => panel.select(tab.id)} onClose={() => panel.close(tab.id)} />
            );
          })}
        </PanelTabList>
        {(s.terminal || s.browser || pluginTabs.length > 0) && (
          <IconButton data-part="tab-new" title={t('panel.newTab')} aria-label={t('panel.newTab')} onClick={() => fresh.made(panel.newTab())}><Plus strokeWidth={1.5} /></IconButton>
        )}
        {s.files && (
          <div className="ml-auto flex shrink-0 items-center gap-0.5 pl-2">
            <IconButton title={t('panel.files')} aria-label={t('panel.files')} aria-pressed={filesLit}
              className={cn(filesLit && 'bg-active text-fg-1')} onClick={() => panel.toggleNav('files', hasContent)}>
              <Folder strokeWidth={1.5} />
            </IconButton>
            <IconButton title={t('panel.scm')} aria-label={t('panel.scm')} aria-pressed={scmLit}
              className={cn(scmLit && 'bg-active text-fg-1')} onClick={() => panel.toggleNav('scm', hasContent)}>
              <GitBranch strokeWidth={1.5} />
            </IconButton>
            <span aria-hidden className="mx-1 h-4 w-px shrink-0 bg-line" />
          </div>
        )}
      </div>
      <div ref={bodyRef} className="relative flex min-h-0 flex-1 overflow-hidden">
        {/* Stage surface: stays mounted in place so live browser/terminal/plugin frames never reload */}
        <div className={cn('relative flex min-h-0 min-w-0 flex-1 flex-col', fullNav && 'hidden')}>
          {s.files && onFiles && shown && (
            <ViewPane f={f} shown={p.panelShown && onFiles} openEditor={p.openEditor} openPlan={p.openPlan} />
          )}
          {pages.map(tab => {
            if (tab.kind === 'new' && tab.id === s.tab) {
              return <NewTab key={tab.id} onPick={choice => pickNewTab(tab.id, choice, p.root)} />;
            }
            if (tab.kind === 'context') {
              return <ContextTab key={tab.id} sessionId={p.sessionId} root={p.root} running={p.running} shown={p.panelShown && s.tab === tab.id} info={p.context ?? NO_INFO} onOpenProjectFile={(root, rel) => panel.openFile(root, rel)} />;
            }
            return null;
          })}
          {livePages.map(tab => {
            const active = p.panelShown && pages.some(t => t.id === tab.id) && s.tab === tab.id;
            if (tab.kind === 'browser') return s.browser ? <BrowserFrame key={tab.id} tab={tab} shown={active} /> : null;
            if (tab.kind === 'terminal') return s.terminal ? <TerminalFrame key={tab.id} tab={tab} shown={active} openPath={terminalPathOpener(p.root, p.openEditor, f.reveal)} /> : null;
            if (tab.kind === 'plugin') return <PluginFrame key={tab.id} plugin={tab.plugin} piece={tab.piece} shown={active} />;
            return null;
          })}
        </div>
        {/* Overlay backdrop scrim when panel is narrower than SPLIT_MIN */}
        {overlayNav && (
          <div data-panel-nav-scrim aria-hidden onClick={() => panel.toggleTree(false)}
            className={cn('absolute inset-0 z-20 bg-scrim/30', sideNavShown ? 'opacity-100' : 'pointer-events-none opacity-0')} />
        )}
        {/* Singleton shared explorer (FileTree + ScmTab): one mounted container across full-width, split and overlay modes */}
        {s.files && (
          <aside aria-label={scm ? t('panel.scm') : t('panel.files')}
            data-panel-nav-overlay={overlayNav || undefined}
            data-closed={overlayNav && !sideNavShown ? '' : undefined}
            className={cn(
              'flex min-h-0 flex-col',
              fullNav
                ? 'relative w-full'
                : splitNav
                  ? 'relative shrink-0 border-l border-line'
                  : overlayNav
                    ? 'absolute inset-y-0 right-0 z-30 border-l border-line-strong shadow-pop'
                    : 'hidden',
            )}
            style={
              fullNav
                ? undefined
                : splitNav
                  ? { width: treeW !== undefined ? `clamp(var(--tree-min), ${treeW}px, calc(100% - var(--viewer-min)))` : 'clamp(var(--tree-min), var(--tree-share), var(--tree-max))' }
                  : overlayNav
                    ? { width: 'clamp(var(--tree-min), var(--tree-overlay-w), var(--tree-overlay-max))' }
                    : undefined
            }>
            {splitNav && (
              <InspectorSplitter width={treeW} bounds={treeBounds} onDrag={setDragW}
                onCommit={w => { setDragW(undefined); panel.setTreeW(w); }} onReset={() => { setDragW(undefined); panel.setTreeW(undefined); }} />
            )}
            <div className={cn('flex min-h-0 flex-1 flex-col', scm && 'hidden')} data-files-tab>
              <FileTree key={p.root} sessionId={p.sessionId} root={p.root} shown={explorerVisible && !scm} refresh={f.refresh} mark={f.mark} active={activeFile}
                reveal={s.treeReveal?.root === p.root ? s.treeReveal : undefined}
                expanded={f.expanded} setExpanded={f.setExpanded} onOpen={openFromNav} onMention={f.mention} search={p.searchFiles}
                onChanged={f.reload} openEditor={p.openEditor} terminal={s.terminal} />
            </div>
            {scmMounted && (
              <div className={cn('relative min-h-0 flex-1', !scm && 'hidden')}>
                <ScmTab sessionId={p.sessionId} root={p.root} running={p.running} shown={explorerVisible && scm}
                  onOpen={openFromNav} onOpenCommitFile={openCommitFileFromNav} onOpenCommitReview={openCommitReviewFromNav}
                  onMention={f.mention} openEditor={p.openEditor} onChanged={f.reload}
                  active={activeFile} activeCommit={activeCommit} review={shown === 'review'} />
              </div>
            )}
          </aside>
        )}
      </div>
    </div>
  );
}

const NO_INFO: ContextTabInfo = {};

// Background tabs (another tab selected, collapsed panel, another project) keep their page alive for a generous grace
// window so switching away does not drop WebSockets or in-memory state, then sleep to free GPU/DOM memory. An active
// browser tab never unmounts when the window loses focus or is occluded: `display: none` already halts rAF and
// compositing while occluded without breaking stateful pages
export const BROWSER_SLEEP_MS = 30 * 60_000;

export function browserSleepDelay(shown: boolean): number | undefined {
  return shown ? undefined : BROWSER_SLEEP_MS;
}

// One browser tab: the browser page in a frame of this page's origin (panel/browserTabs.ts). The shell opens the tab's relay
// as it mounts and navigates it each time the tab is asked to show a page (`nav`); it closes the relay when the tab goes.
// `stage`: the tab sits on the files layout's stage, so the page keeps a window's plain surface (browser/BrowserPanel.tsx).
// Each tab carries its own SSH `folder` (panel/store.ts), so switching to another project or session never retargets it
export function BrowserFrame({ tab, shown, stage }: { tab: Extract<PanelTab, { kind: 'browser' }>; shown: boolean; stage?: boolean }) {
  const ref = useCallback((el: HTMLIFrameElement | null) => registerBrowserFrame(tab.id, el), [tab.id]);
  const hidden = useDocumentHidden();
  const delay = browserSleepDelay(shown);
  // Out of sight (another tab, closed panel, another project) for its grace window, the tab drops its frame to reclaim
  // memory while keeping its relay; active again, the frame loads anew, says browserReady and the shell resends the page
  const [slept, setSlept] = useState(false);
  useEffect(() => {
    if (delay === undefined) {
      if (slept) setSlept(false);
      return;
    }
    if (slept) return;
    const timer = setTimeout(() => setSlept(true), delay);
    return () => clearTimeout(timer);
  }, [delay, slept]);
  const folder = tab.folder && parseRemoteFolder(tab.folder) ? tab.folder : undefined;
  useEffect(() => () => vscodeApi().postMessage({ type: 'panelBrowserClose', tab: tab.id }), [tab.id]);
  useEffect(() => {
    vscodeApi().postMessage({ type: 'panelBrowserOpen', tab: tab.id, ...(tab.url ? { url: tab.url } : {}), ...(folder ? { folder } : {}) });
    // Only a new ask (or another host) navigates: the page naming its own address (titled) must not reload it
  }, [tab.id, tab.nav, folder]);
  const src = `${location.origin}/index.html?host=browser&tab=${encodeURIComponent(tab.id)}${stage ? '&stage' : ''}`;
  if (slept && delay !== undefined) return null;
  const hide = !shown || hidden;
  // `hidden` (display: none) when not shown or when the window is occluded/minimized so WebKit suspends the iframe's
  // requestAnimationFrame and layer compositing immediately without tearing down its document or WebSockets
  return <iframe ref={ref} title={tab.title || t('panel.browser')} src={src} aria-hidden={hide || undefined} className={cn('absolute inset-0 size-full border-0 bg-transparent', hide && 'hidden')} />;
}

interface ProjectFilesInput {
  sessionId: string;
  root: string;
  running: boolean;
  shareSelection?: boolean;
  // In sight again (the panel reopened): what it shows is read again
  shown: boolean;
  // With nothing picked, the session's review when it changed files (the tool panel's first Files tab) or nothing (a Files
  // tab from "+", the files layout's stage)
  reviewByDefault: boolean;
  // The Files tab whose view this is (`FILES_TAB` when absent, which the files layout shows)
  tab?: string;
}

export type ProjectFiles = ReturnType<typeof useProjectFiles>;

const NO_STATUS: GitStatus = { marks: {} };
const NO_CHANGES: ProjectChange[] = [];

// A Files view of the session's project: its git marks and this session's changes, read again when a turn ends or the view
// comes back, what the viewer shows and the actions the tree and the viewer share. The tool panel's Files tab and the files
// layout's explorer and stage both run on it
export function useProjectFiles({ sessionId, root, running, shareSelection, shown, reviewByDefault, tab = FILES_TAB }: ProjectFilesInput) {
  const s = usePanel();
  const key = viewKey(tab, root, sessionId);
  const [refresh, setRefresh] = useState(0);
  const [previous, setPrevious] = useState({ sessionId, running, shown });
  if (previous.sessionId !== sessionId || previous.running !== running || previous.shown !== shown) {
    setPrevious({ sessionId, running, shown });
    // Publish the new revision in the same render as reopening, so effects read the current scope once.
    if (shown && (!previous.shown || (previous.sessionId === sessionId && previous.running && !running))) setRefresh(r => r + 1);
  }
  // Each kept with what it belongs to: the panel keeps this hook across session switches, and until the new
  // session's answers arrive it shows the last ones read for that project and session, never the previous session's
  const [git, setGit] = useState(() => ({ root, status: lastRead.status.get(root) ?? NO_STATUS }));
  const [own, setOwn] = useState(() => ({ sessionId, files: lastRead.changes.get(sessionId) ?? NO_CHANGES }));
  const status = git.root === root ? git.status : lastRead.status.get(root) ?? NO_STATUS;
  const changes = own.sessionId === sessionId ? own.files : lastRead.changes.get(sessionId) ?? NO_CHANGES;
  const sessionRef = useRef(sessionId);
  sessionRef.current = sessionId;
  // Project-wide git status belongs to `root`, so switching conversations inside the same project does not re-run `git status`
  // unless `root` or `refresh` changed (or the initial read for an empty start-page session came back without a project root)
  useEffect(() => {
    if (!shown) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const askStatus = (sid: string) => {
      if (!live) return;
      void project.status(sid).then(x => {
        if (!live) return;
        if (!x.root && !Object.keys(x.marks).length) {
          if (sessionRef.current !== sid) askStatus(sessionRef.current);
          return;
        }
        lastRead.status.set(root, x);
        setGit(g => (g.root === root && sameRead(g.status, x) ? g : { root, status: x }));
      });
    };
    const wait = lastRead.status.has(root) ? shellResizeIdleIn() : 0;
    if (wait > 0) timer = setTimeout(() => askStatus(sessionRef.current), wait);
    else askStatus(sessionRef.current);
    return () => { live = false; if (timer !== undefined) clearTimeout(timer); };
  }, [root, refresh, shown]);
  useEffect(() => {
    if (!shown) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const run = () => {
      if (!live) return;
      void project.changes(sessionId).then(x => {
        if (!live) return;
        const files = x.length ? x : NO_CHANGES;
        lastRead.changes.set(sessionId, files);
        setOwn(o => (o.sessionId === sessionId && sameRead(o.files, files) ? o : { sessionId, files }));
      });
    };
    const wait = lastRead.changes.has(sessionId) ? shellResizeIdleIn() : 0;
    if (wait > 0) timer = setTimeout(run, wait);
    else run();
    return () => { live = false; if (timer !== undefined) clearTimeout(timer); };
  }, [sessionId, refresh, shown]);
  const mark = useMemo(() => markIndex(status.marks), [status]);
  const changed = useMemo(() => new Set(changes.map(c => c.path)), [changes]);
  const picked = s.views[key];
  const view = picked === null ? undefined : picked ?? (reviewByDefault && changes.length ? 'review' : undefined);
  const file = isFileView(view) ? view : undefined;
  const expanded = s.expanded[root] ?? [];
  const setExpanded = useCallback((fn: (open: string[]) => string[]) => panel.setExpanded(root, fn), [root]);
  const reveal = (path: string) => {
    const rel = projectPath(root, path);
    if (rel !== undefined) setExpanded(open => [...new Set([...open, ...ancestors(rel)])]);
  };
  // Shown on this Files tab (the files layout's stage), whatever tab was up
  const open = (path: string) => {
    if (/\.plan\.md$/i.test(path)) preferMarkdownPreview();
    reveal(path);
    panel.showView(key, { path }, tab);
  };
  // The base a file's changes are measured against: this session's when it edited the file, else the last commit
  const base: ProjectBase = file && changed.has(file.path) ? 'session' : 'head';
  // A folder on an SSH host: its files by their path there, as the agent's tools name them
  const hostRoot = parseRemoteFolder(root)?.path ?? root;
  const uriOf = (path: string) => fileUriOf(absPath(hostRoot, path)) ?? absPath(hostRoot, path);
  const select = (r: LineRange | undefined) => file && panel.setView(key, {
    path: file.path,
    ...(file.text !== undefined ? { text: file.text } : {}),
    ...(file.planId !== undefined ? { planId: file.planId } : {}),
    ...(file.line !== undefined ? { line: file.line } : {}),
    ...(file.commit ? { commit: file.commit } : {}),
    ...(r ? { selection: r } : {}),
  });
  // A picked range is the live editor selection the composer offers, like an IDE editor's
  const liveSelection = useCallback((r: LineRange | undefined, text: string) => {
    if (!shareSelection) return;
    setEditorSelection(r && file ? { uri: uriOf(file.path), startLine: r.start, endLine: r.end, text } : undefined);
  }, [shareSelection, file?.path, root]);
  const addRange = (r: LineRange, text: string) => {
    if (!file) return;
    const draft = selectionDraft({ uri: uriOf(file.path), startLine: r.start, endLine: r.end, text }, root);
    updateMainComposer(d => (d.some(x => sameRange(x, draft)) ? d : [...d, draft]), true);
    select(undefined);
  };
  const mention = (path: string) => mentionFile(root, path);
  // The tree changed the project itself: everything shown is read again
  const reload = () => setRefresh(r => r + 1);
  return { sessionId, root, key, tab, refresh, reload, changes, mark, changed, view, file, expanded, setExpanded, reveal, open, base, select, liveSelection, addRange, mention };
}

// What the viewer side shows: the session's review, or a file of the project with its changes against a base. `onClose`
// (the tool panel's Files tab, which has no file tabs to close): a × on the viewer's bar gives the tab back to the tree.
// `actionsSlot` (the files layout, whose tabs name the file): a file's actions go there and its viewer has no bar
export function ViewPane({ f, shown = true, openEditor, openPlan, treeOpen, onToggleTree, onClose, actionsSlot }: {
  f: ProjectFiles;
  shown?: boolean;
  openEditor?: (path: string, line?: number) => void;
  openPlan?: (planId: string) => void;
  treeOpen?: boolean;
  onToggleTree?: () => void;
  onClose?: () => void;
  actionsSlot?: HTMLElement | null;
}) {
  const { file, root } = f;
  if (f.view === 'review') {
    return <ReviewView sessionId={f.sessionId} changes={f.changes} refresh={f.refresh} shown={shown} onOpen={path => f.open(projectPath(root, path) ?? path)} treeOpen={treeOpen} onToggleTree={onToggleTree} onClose={onClose} />;
  }
  if (isCommitReview(f.view)) {
    const commit = f.view.commitReview;
    const base = parseRemoteFolder(root)?.path ?? root;
    return (
      <CommitReviewView key={`${commit.repo}:${commit.hash}`} sessionId={f.sessionId} commit={commit} shown={shown}
        onOpenFile={c => {
          const full = `${commit.repo.replace(/[\\/]+$/, '')}/${c.path}`;
          const path = relPath(base, full) ?? full;
          panel.openCommitFile(root, path, { repo: commit.repo, hash: commit.hash, short: commit.short, file: c.path, ...(c.from ? { from: c.from } : {}), subject: commit.subject });
        }}
        treeOpen={treeOpen} onToggleTree={onToggleTree} onClose={onClose} />
    );
  }
  if (!file) return null;
  const inProject = !file.media && file.text === undefined && projectPath(root, file.path) !== undefined;
  const openInEditor = file.planId && (openPlan || openEditor)
    ? (line?: number) => {
        if (line !== undefined && openEditor && /^([a-z]:)?[\\/]/i.test(file.path)) openEditor(file.path, line);
        else if (openPlan) openPlan(file.planId!);
        else if (openEditor && /^([a-z]:)?[\\/]/i.test(file.path)) openEditor(file.path, line);
      }
    : openEditor && ((line?: number) => openEditor(absPath(parseRemoteFolder(root)?.path ?? root, file.path), line));
  // A file on this machine: media loads from the shell by its path, and anything the viewer cannot show opens in the
  // system's own app. A file on an SSH host or a historical commit diff has neither
  const local = !file.commit && !file.media && file.text === undefined && !parseRemoteFolder(root) ? absPath(root, file.path) : undefined;
  const kind = local !== undefined ? mediaKind(file.path) : undefined;
  const src = kind && mediaUrl(local!);
  return (
    <FileViewer key={file.commit ? `${file.commit.hash}:${file.path}` : file.path} sessionId={f.sessionId} path={file.path} text={file.text} commit={file.commit} base={f.base} shown={shown}
      media={file.media ?? (kind && src ? { kind, src } : undefined)}
      onOpenDefault={local !== undefined ? () => vscodeApi().postMessage({ type: 'openPath', path: local }) : undefined}
      refresh={f.refresh} line={file.line} selection={file.selection}
      onSelect={f.select} onSelectionText={f.liveSelection} onAdd={f.addRange}
      onReveal={inProject ? () => panel.revealFile(root, file.path, !!actionsSlot) : undefined}
      onOpenEditor={file.media ? undefined : openInEditor}
      onOpenLink={(target, line) => void openMarkdownLink(f, inProject ? file.path : '', target, line, openEditor)}
      treeOpen={treeOpen} onToggleTree={onToggleTree} onClose={onClose} actionsSlot={actionsSlot} />
  );
}
