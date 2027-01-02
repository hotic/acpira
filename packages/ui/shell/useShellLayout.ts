import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { COLUMN_HIDDEN_KEY, useWindowLights } from '../desktop';
import { useShellLayer } from '../ui/Overlay';
import { useScrollReveal } from '../ui/useScrollReveal';
import { capToChat, clamp, fitPaneBounds, usePreferredPaneWidth, type PaneBounds } from '../chat/subagents/InspectorSplitter';
import { markShellResize } from '../panel/api';
import { panel, panelState, usePanelValue } from '../panel/store';
import { usePluginPieces } from '../pluginSlots';
import { setWebviewState, webviewState } from '../vscodeApi';
import { useDrawer } from './useDrawer';
import { useInspectorDock } from './useInspectorDock';
import type { ShellProps } from './ShellProps';

const MOVE_MS = 400;

function holdToolPanelWidth(shell: Element | null) {
  const wrap = shell?.querySelector<HTMLElement>(':scope > [data-tool-panel-wrap][data-shown]:not([data-moving])');
  if (!wrap) return;
  const shown = Math.round(wrap.getBoundingClientRect().width);
  const chosen = panelState().width ?? Number.parseFloat(getComputedStyle(wrap).getPropertyValue('--tool-panel-w'));
  if (shown < chosen - 1) panel.setWidth(shown);
}

export const sideWidthStyle = (w: number) => `clamp(var(--session-fit-min, var(--session-pane-min)), ${w}px, calc(100% - var(--session-main-min)))`;
export const chatWidthStyle = (w: number) => `clamp(var(--chat-fit-min, var(--files-chat-min)), ${w}px, var(--files-chat-max))`;

// In the files layout the stage takes the spare room. Once it hits its minimum, flex shrinks the
// explorer, chat and sessions below their saved widths. Writing just one used width back as a basis
// shrinks it twice: the edge jumps on the first pixel and can then sit still for most of the drag.
export function filesPaneBounds(pane: HTMLElement, sideWidth: number | undefined, commitSide: (width: number) => void): PaneBounds {
  const shell = pane.parentElement!;
  const style = getComputedStyle(pane);
  const px = (name: string) => Number.parseFloat(style.getPropertyValue(name));
  const minWidth = (el: HTMLElement) => Number.parseFloat(getComputedStyle(el).minWidth) || 0;
  const start = pane.offsetWidth;
  const stage = shell.querySelector<HTMLElement>(':scope > [data-stage]');
  let room = start + (stage ? Math.max(0, stage.offsetWidth - minWidth(stage)) : 0);
  const peers: Array<(width: number, commit: boolean) => void> = [];
  const share = (selector: string, preferred: number, save: (width: number) => void, fixed = false) => {
    const el = shell.querySelector<HTMLElement>(`:scope > ${selector}`);
    if (!el || el === pane) return;
    const shown = el.offsetWidth;
    const floor = fixed ? shown : minWidth(el);
    const limit = room;
    room += Math.max(0, shown - floor);
    peers.push((width, commit) => {
      const next = clamp(shown - Math.max(0, width - limit), floor, shown);
      // Keep the preview until release, including a pass back through the starting width.
      el.style.flexBasis = !commit && next !== preferred ? `${next}px` : '';
      if (commit && width !== start && next !== preferred) save(next);
    });
  };
  // Spend stage slack first, then borrow from the chat and explorer. Only the explorer drags its
  // right edge: taking room from sessions for a left edge would leave the handle in place.
  const explorer = pane.hasAttribute('data-explorer');
  const s = panelState();
  share('[data-sheet]', s.chatW ?? px('--files-chat-w'), panel.setChatW);
  share('[data-explorer]:not([data-hidden], [data-moving])', s.explorerW ?? px('--explorer-w'), panel.setExplorerW);
  share('[data-session-panel]:not([data-column-hidden], [data-moving])', sideWidth ?? px('--pop-w-md'), commitSide, !explorer);
  const cap = explorer ? px('--explorer-max') : pane.hasAttribute('data-sheet') ? px('--files-chat-max') : Number.parseFloat(style.maxWidth) || Infinity;
  return {
    min: minWidth(pane), max: Math.max(start, Math.min(room, cap)), initial: start,
    resizePeers: (width, commit) => { for (const resize of peers) resize(width, commit); },
  };
}

// The thread's tail clearance under the floating plan dock: the dock's height on top of the message gap, so the
// last message sits one message gap from the first dock surface whether or not the plan is showing, plus the tail
// room the floating connecting row needs (`--thread-tail-room`, chat.css). Empty falls back to the class
function threadClearance(dockHeight: number) {
  return dockHeight ? `calc(var(--msg-gap) + var(--thread-tail-room) + ${dockHeight}px)` : '';
}

type LayoutProps = Pick<ShellProps,
  'desktop' | 'appearance' | 'look' | 'activeSessionId' | 'cwd' | 'noProject' | 'sample' | 'fromSettings' | 'viewHidden'>;

// The shell's DOM geometry and pane state, independent of the session's streamed content.
export function useShellLayout(p: LayoutProps, hasInspector: boolean) {
  const root = useRef<HTMLDivElement>(null);
  useShellLayer(root);
  const sessionPanel = useRef<HTMLElement>(null);
  const desktop = !!p.desktop;
  const a = p.appearance;
  // The desktop app has no position setting (its column folds from the title row), so a value written earlier cannot strand it
  const position = desktop ? 'left' : p.look?.sessionListPosition ?? (a.sessions === 'drawer' ? 'left' : 'hidden');
  const [canDock, setCanDock] = useState(false);
  // Desktop: what the window centres on (acpira.desktopLayout). The files layout (FilesLayout.tsx) needs a project to
  // show, the built-in Files module enabled, and room for its four columns (--files-layout-min); short of any the window keeps the conversation layout
  const [canFiles, setCanFiles] = useState(false);
  const filesOn = p.look?.panelFiles !== false;
  const pluginTabs = usePluginPieces('panel.tab');
  const anyPanelModule = filesOn || p.look?.panelTerminal !== false || p.look?.panelBrowser !== false || pluginTabs.length > 0;
  const filesLayout = desktop && filesOn && p.look?.desktopLayout === 'files';
  const files = filesLayout && canDock && canFiles && !p.noProject && !!p.cwd && !!p.activeSessionId;
  // Desktop: the column folded away by its title row's button (kept across reloads); `columnMoving` lets its width ease
  // only while it folds, never under the drag that resizes it. The files layout docks it at the right edge, where the
  // settings rail never stands, so coming back from settings it starts folded
  // The sample session always shows its column: the tour's first step lights it
  const [columnHidden, setColumnHidden] = useState(() => desktop && !p.sample && !(p.fromSettings && !filesLayout) && webviewState(COLUMN_HIDDEN_KEY) === true);
  const [columnMoving, setColumnMoving] = useState(0);
  useEffect(() => {
    if (!columnMoving) return;
    const timer = setTimeout(() => setColumnMoving(0), MOVE_MS);
    return () => clearTimeout(timer);
  }, [columnMoving]);
  // Track the shell width without writing `--shell-w` on every resize: only `[data-desktop][data-subagent-docked]` consumes it.
  const shellWidthRef = useRef(0);
  const needShellWRef = useRef(false);
  const writtenShellWRef = useRef(-1);
  // Observe the actual panel, not the browser window: IDE sidebars and split editor tabs resize independently.
  useLayoutEffect(() => {
    const element = root.current;
    if (!element) return;
    const styles = getComputedStyle(element);
    const minWidth = Number.parseFloat(styles.getPropertyValue('--session-dock-min'));
    const filesMin = Number.parseFloat(styles.getPropertyValue('--files-layout-min'));
    let lastW = -1;
    const update = (entries?: ResizeObserverEntry[]) => {
      const w = entries?.[0]?.contentRect.width ?? element.clientWidth;
      // Kept mounted with display: none while Settings covers the window: ignore the 0 width so layouts never flip or unmount
      if (w === 0) return;
      if (lastW >= 0 && Math.abs(w - lastW) > 1.5) markShellResize();
      lastW = w;
      shellWidthRef.current = w;
      if (needShellWRef.current && writtenShellWRef.current !== w) {
        writtenShellWRef.current = w;
        element.style.setProperty('--shell-w', `${w}px`);
        inspectorPane.current?.style.setProperty('--shell-w', `${w}px`);
      }
      setCanDock(w >= minWidth);
      setCanFiles(w >= filesMin);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  const planDock = useRef<HTMLDivElement>(null);
  const dockHeight = useRef(0);
  const threadContent = useRef<HTMLDivElement | null>(null);
  const toastLayer = useRef<HTMLDivElement | null>(null);
  useScrollReveal(root);
  // Keep the connecting fade and toasts above the dock. Write directly to each consumer so folding
  // the plan doesn't restyle the transcript on every frame.
  const applyDockHeight = useCallback((height: number) => {
    dockHeight.current = height;
    const content = threadContent.current;
    if (content) {
      content.style.paddingBottom = threadClearance(height);
      content.closest<HTMLElement>('[data-fade-host]')?.style.setProperty('--thread-dock-height', `${height}px`);
    }
    toastLayer.current?.style.setProperty('--thread-dock-height', `${height}px`);
  }, []);
  const contentRef = useCallback((el: HTMLDivElement | null) => {
    threadContent.current = el;
    if (!el) return;
    // The dock survives a session switch; measure its new contents before the thread's first bottom pin.
    // Waiting for its observer gives the new thread the previous session's clearance for one painted frame.
    applyDockHeight(Math.round(planDock.current?.getBoundingClientRect().height ?? 0));
  }, [applyDockHeight]);
  const toastRef = useCallback((el: HTMLDivElement | null) => {
    toastLayer.current = el;
    if (el) el.style.setProperty('--thread-dock-height', `${dockHeight.current}px`);
  }, []);
  useLayoutEffect(() => {
    const dock = planDock.current;
    if (!dock) return;
    const sync = (entries?: ResizeObserverEntry[]) => {
      const height = Math.round(entries?.[0]?.borderBoxSize?.[0]?.blockSize ?? dock.offsetHeight);
      if (height === dockHeight.current) return;
      applyDockHeight(height);
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(dock);
    return () => observer.disconnect();
  }, [applyDockHeight]);
  // The docked session column's width is the user's (drag its inner edge). CSS clamps it to the room the shell has, so a
  // window resize re-renders nothing; live drag widths go straight to the DOM and commit to state only on release.
  const [preferredSide, setPreferredSide] = usePreferredPaneWidth('sessionPaneW');
  const preferredSideRef = useRef(preferredSide);
  preferredSideRef.current = preferredSide;
  const sideBounds = useCallback((): PaneBounds => {
    const element = root.current ?? document.documentElement;
    const px = (name: string) => Number.parseFloat(getComputedStyle(element).getPropertyValue(name));
    return fitPaneBounds(sessionPanel.current, { min: px('--session-pane-min'), max: element.clientWidth - px('--session-main-min'), initial: px('--pop-w-md') });
  }, []);
  const sideWidth = preferredSide;
  const dragSide = useCallback((w: number) => { sessionPanel.current?.style.setProperty('width', sideWidthStyle(w)); }, []);
  const commitSide = useCallback((w: number) => { setPreferredSide(w); }, [setPreferredSide]);
  const resetSide = useCallback(() => { sessionPanel.current?.style.removeProperty('width'); setPreferredSide(undefined); }, [setPreferredSide]);
  const cancelSide = useCallback(() => {
    const el = sessionPanel.current;
    if (!el) return;
    if (preferredSideRef.current !== undefined) el.style.setProperty('width', sideWidthStyle(preferredSideRef.current));
    else el.style.removeProperty('width');
  }, []);
  const hideColumn = useCallback((hidden: boolean) => {
    // While its width eases, the column's content keeps the width it has open (desktop.css), clipped instead of re-wrapped
    const b = sideBounds();
    const open = hidden ? sessionPanel.current?.offsetWidth : clamp(preferredSide ?? b.initial, b.min, b.max);
    if (open && (!columnMoving || !hidden)) sessionPanel.current?.style.setProperty('--column-w', `${open}px`);
    setColumnMoving(m => m + 1);
    setColumnHidden(hidden);
    setWebviewState(COLUMN_HIDDEN_KEY, hidden || undefined);
  }, [sideBounds, preferredSide, columnMoving]);
  // Back from settings with the column kept folded: it mounted open at the rail's place, and folds once it has painted
  useEffect(() => {
    if (!desktop || !p.fromSettings || filesLayout || webviewState(COLUMN_HIDDEN_KEY) !== true) return;
    let frame = requestAnimationFrame(() => { frame = requestAnimationFrame(() => hideColumn(true)); });
    return () => cancelAnimationFrame(frame);
    // Mount only: later renders keep whatever the title row's toggle chose
  }, []);
  const viewActive = !p.viewHidden;
  const { drawerOpen, drawerMoving, openDrawer, closeDrawer, toggleDrawer } = useDrawer(desktop, canDock, position, root, sessionPanel, viewActive);
  // The subagent inspector: one open child at a time, docked beside the column when it is wide enough.
  // The docked pane's width is the user's (drag its left edge), clamped by CSS so the conversation keeps --subagent-main-min.
  const mainColumn = useRef<HTMLDivElement>(null);
  const inspectorPane = useRef<HTMLElement>(null);
  const { canDockInspector, paneWidth, paneBounds, dragPane, cancelPane, resetPane, setPreferredPane } = useInspectorDock(mainColumn, inspectorPane);
  // The session column's drag, on the left of the conversation layout: its right edge borders the chat, so widening takes
  // from the chat as well (unfolding keeps sideBounds, the column may squeeze the tool panel to open at its width)
  const sideDragBounds = useCallback(
    (): PaneBounds => position === 'right' ? sideBounds() : capToChat(sideBounds(), sessionPanel.current, mainColumn.current),
    [sideBounds, position]);
  // Both edges that border the chat start their drag with the tool panel at the width it shows (panel/ToolPanel.tsx)
  const holdTools = useCallback(() => holdToolPanelWidth(root.current), []);
  // Desktop, files layout: the chat's width is the user's (drag its left edge, over the stage's rim), kept with the tool
  // panel's state; the stage keeps --stage-min of the room the two share
  const chatW = usePanelValue(s => s.chatW);
  const chatWRef = useRef(chatW);
  chatWRef.current = chatW;
  const filesBounds = useCallback((pane: HTMLElement) => filesPaneBounds(pane, preferredSideRef.current, commitSide), [commitSide]);
  const chatWidth = chatW;
  const dragChat = useCallback((w: number) => { mainColumn.current?.style.setProperty('width', chatWidthStyle(w)); }, []);
  const commitChat = useCallback((w: number) => { panel.setChatW(w); }, []);
  const resetChat = useCallback(() => { mainColumn.current?.style.setProperty('width', 'var(--files-chat-w)'); panel.setChatW(undefined); }, []);
  const cancelChat = useCallback(() => {
    mainColumn.current?.style.setProperty('width', chatWRef.current !== undefined ? chatWidthStyle(chatWRef.current) : 'var(--files-chat-w)');
  }, []);
  // Files layout: the title row's toggle folds the explorer, the pinned one at the top-right corner (⌥⌘B) the session column
  const explorerHidden = usePanelValue(s => s.explorerHidden);
  const toggleSessions = useCallback(() => hideColumn(!columnHidden), [hideColumn, columnHidden]);
  // macOS: the traffic lights stay anchored on the cards' line across layouts, panels and width tiers (desktop.css
  // --lights-x); only a density change moves them
  useWindowLights(root, desktop && viewActive, [a.density]);

  const needShellW = desktop && canDock && hasInspector;
  needShellWRef.current = needShellW;
  useLayoutEffect(() => {
    const element = root.current;
    if (!element) return;
    if (needShellW) {
      const w = shellWidthRef.current || element.clientWidth;
      if (w > 0) {
        if (writtenShellWRef.current !== w) {
          writtenShellWRef.current = w;
          element.style.setProperty('--shell-w', `${w}px`);
        }
        // Mirror onto the freshly mounted docked pane so desktop.css resolves max-width locally without --inspector-max: inherit.
        inspectorPane.current?.style.setProperty('--shell-w', `${w}px`);
      }
    } else if (writtenShellWRef.current !== -1) {
      writtenShellWRef.current = -1;
      element.style.removeProperty('--shell-w');
      inspectorPane.current?.style.removeProperty('--shell-w');
    }
  }, [needShellW]);
  return {
    root, sessionPanel, mainColumn, inspectorPane, desktop, position, canDock, filesOn, anyPanelModule, files,
    columnHidden, columnMoving, viewActive, explorerHidden, hideColumn, toggleSessions,
    drawerOpen, drawerMoving, openDrawer, closeDrawer, toggleDrawer,
    sideWidth, sideDragBounds: files ? filesBounds : sideDragBounds, dragSide, commitSide, resetSide, cancelSide, holdTools,
    canDockInspector, paneWidth, paneBounds: files ? filesBounds : paneBounds, dragPane, cancelPane, resetPane, setPreferredPane,
    chatWidth, filesBounds, dragChat, commitChat, resetChat, cancelChat,
    planDock, contentRef, toastRef, threadContent,
  };
}
