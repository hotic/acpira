import { memo, useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import type { FileHit } from '@acpira/shared/protocol';
import { Folder, GitBranch, Layers, PanelRight, Plus } from 'lucide-react';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { hitShortcut } from '../keybindings';
import { TitleSpace } from './DesktopFrame';
import { InspectorSplitter, clamp, fitPaneBounds, type PaneBounds } from '../chat/subagents/InspectorSplitter';
import { FileTree } from '../panel/FileTree';
import { ScmTab } from '../panel/Scm';
import { FileGlyph, nameOf } from '../panel/files';
import { NewTab, type TabPick } from '../panel/NewTab';
import { FILES_TAB, allLiveTabs, panel, sameView, scopedRoot, usePanel } from '../panel/store';
import { ContextTab, type ContextTabInfo } from '../context/ContextTab';
import { TerminalFrame } from '../panel/TerminalFrame';
import { PluginFrame } from '../plugins/PluginFrame';
import { pluginPiece, usePluginPieces } from '../pluginSlots';
import { BrowserFrame, MOVE_MS, TAB_ICON, TOGGLE_KEY, PanelTabList, TabButton, ViewPane, fileTabMenu, pickNewTab, tabLabel, tabTitle, terminalPathOpener, useFreshTab, useProjectFiles } from '../panel/ToolPanel';

// The desktop app's files layout (acpira.desktopLayout = files, picked in the LAB, lab/desk-ide.preview, 2026-10-24): the
// conversation layout flipped, the raised sheet moved from the chat to what the session works on. Shell lays the chat on
// the canvas and docks the session column at the window's right edge; this lays the tool panel's state out left of the
// chat as two items of the shell's row: the project's explorer on the canvas with the gear at its foot, then the stage, the
// one raised sheet, with the files and pages open as tabs on the window's title line. The title row's toggle folds the
// explorer, the toggle pinned at the top-right corner (⌥⌘B) the session column

export interface FilesLayoutProps {
  sessionId: string;
  root: string;
  running: boolean;
  searchFiles: (query: string) => Promise<FileHit[]>;
  openEditor?: (path: string, line?: number) => void;
  openPlan?: (planId: string) => void;
  shareSelection?: boolean;
  // The gear menu, at the explorer's foot: bottom-left in both layouts
  foot?: ReactNode;
  // The session column at the window's right edge: whether it shows, and its fold
  sessionsShown: boolean;
  onToggleSessions: () => void;
  // What the context tab reads beside the agent's report
  context?: ContextTabInfo;
  // False while Settings covers the window: pauses shortcuts and hides frames without unmounting them
  active?: boolean;
}

export const FilesLayout = memo(function FilesLayout(p: FilesLayoutProps) {
  // Memo / a cached parent can skip this on a language switch: subscribe so the strings follow the new locale
  useLocale();
  const { root } = p;
  panel.setContext(p.sessionId, root);
  const s = usePanel();
  const onFiles = s.tabs.find(tab => tab.id === s.tab)?.kind === 'files';
  const f = useProjectFiles({ sessionId: p.sessionId, root, running: p.running, shareSelection: p.shareSelection, shown: !s.explorerHidden || onFiles, reviewByDefault: false });
  // The explorer holds the project's tree or its source control, as an editor's side bar does: the conversation layout's
  // two panel tabs, here on a row of their own at the column's top
  const scm = s.files && s.explorerTab === 'scm';
  const aside = useRef<HTMLElement>(null);
  const hidden = s.explorerHidden;
  const explorerWRef = useRef(s.explorerW);
  explorerWRef.current = s.explorerW;
  const explorerStyle = (w: number | undefined) => (w !== undefined ? `clamp(var(--explorer-min), ${w}px, var(--explorer-max))` : 'var(--explorer-w)');
  // Write live drag width directly to the aside element so dragging never re-renders the file tree or stage.
  const dragExplorer = useCallback((w: number) => { aside.current?.style.setProperty('width', explorerStyle(w)); }, []);
  const commitExplorer = useCallback((w: number) => { panel.setExplorerW(w); }, []);
  const resetExplorer = useCallback(() => { aside.current?.style.setProperty('width', 'var(--explorer-w)'); panel.setExplorerW(undefined); }, []);
  const cancelExplorer = useCallback(() => { aside.current?.style.setProperty('width', explorerStyle(explorerWRef.current)); }, []);
  const bounds = useCallback((): PaneBounds => {
    const px = (name: string) => Number.parseFloat(getComputedStyle(aside.current ?? document.documentElement).getPropertyValue(name));
    return fitPaneBounds(aside.current, { min: px('--explorer-min'), max: px('--explorer-max'), initial: px('--explorer-w') }, px('--explorer-max'));
  }, []);
  // Folding and unfolding ease the width, the explorer's content keeping its open width meanwhile, as the session column does
  const [moving, setMoving] = useState(0);
  const wasHidden = useRef(hidden);
  if (wasHidden.current !== hidden) {
    wasHidden.current = hidden;
    const b = bounds();
    const open = hidden ? aside.current?.offsetWidth : clamp(s.explorerW ?? b.initial, b.min, b.max);
    if (open && (!moving || !hidden)) aside.current?.style.setProperty('--explorer-open', `${open}px`);
    setMoving(m => m + 1);
  }
  useEffect(() => {
    if (!moving) return;
    const timer = setTimeout(() => setMoving(0), MOVE_MS);
    return () => clearTimeout(timer);
  }, [moving]);
  // ⌥⌘B folds the session column here, the key the tool panel takes in the conversation layout
  const active = p.active !== false;
  const toggleSessions = useRef(p.onToggleSessions);
  toggleSessions.current = p.onToggleSessions;
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.defaultPrevented || !hitShortcut(e, 'toggleToolPanel')) return;
      e.preventDefault();
      toggleSessions.current();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [active]);
  const fresh = useFreshTab();
  const width = s.explorerW;
  // On the stage: the project's files open as tabs (the one shown among them even if it never was), then the pages
  // A Files tab the conversation layout opened from "+" has no place here: the stage shows the first one's files, and the
  // first one takes the selection so a file link lands where this layout shows it
  useEffect(() => { if (onFiles && s.tab !== FILES_TAB) panel.select(FILES_TAB); }, [onFiles, s.tab]);
  // A source control tab the conversation layout opened is the explorer's here: the stage keeps the files
  const onScm = s.tabs.find(tab => tab.id === s.tab)?.kind === 'scm';
  useEffect(() => { if (onScm) { panel.setExplorerTab('scm'); panel.select(FILES_TAB); } }, [onScm]);
  const shown = onFiles ? f.view : undefined;
  const r = scopedRoot(root, p.sessionId);
  const opened = s.opened[r] ?? [];
  const views = f.view && !opened.some(v => sameView(v, f.view!)) ? [...opened, f.view] : opened;
  const pages = s.tabs.filter(tab => tab.kind !== 'files' && tab.kind !== 'scm');
  const livePages = allLiveTabs(s);
  const pluginTabs = usePluginPieces('panel.tab');
  const sessionsLabel = p.sessionsShown ? t('desktop.hideSessions') : t('desktop.showSessions');
  // A pick on the stage: Files unfolds the explorer (the project's tree) and gives the stage back to the files; a terminal
  // or a page in place of the new tab `tab` (none: the stage's empty state)
  const pick = (choice: TabPick, tab?: string) => {
    if (choice.kind === 'scm') {
      panel.setExplorerTab('scm');
      panel.toggleExplorer(false);
      if (tab) { panel.select(FILES_TAB); panel.close(tab); }
      return;
    }
    if (choice.kind !== 'files') {
      if (tab) pickNewTab(tab, choice, root);
      else if (choice.kind === 'terminal') panel.openTerminal(root);
      else if (choice.kind === 'plugin') panel.openPlugin(choice.plugin, choice.piece, choice.title);
      else panel.openBrowser(choice.url);
      return;
    }
    // The explorer is this layout's one tree: no Files tab of its own here
    panel.setExplorerTab('files');
    panel.toggleExplorer(false);
    if (tab) { panel.select(FILES_TAB); panel.close(tab); }
  };
  return (
    <>
      <aside ref={aside} aria-label={t('panel.files')} inert={hidden} data-explorer data-hidden={hidden || undefined} data-moving={moving || undefined}
        className="relative order-1 flex min-h-0 shrink flex-col"
        style={{ width: hidden ? 0 : width !== undefined ? `clamp(var(--explorer-min), ${width}px, var(--explorer-max))` : 'var(--explorer-w)' }}>
        {!hidden && !moving && (
          <InspectorSplitter side="left" width={width} bounds={bounds} onDrag={dragExplorer}
            onCommit={commitExplorer} onReset={resetExplorer} onCancel={cancelExplorer} />
        )}
        <div className="flex min-h-0 flex-1 flex-col">
          <TitleSpace />
          {/* One tree per project: its listings and filter belong to that root (the tree caches folders it was asked for, so
              a session in another project kept the last project's tree). A switch paints the project's cached tree */}
          {s.files && (
            // The tabs' fills stand on the column's edge line, as the rows under them do
            <div data-explorer-tabs className="flex shrink-0 items-center pr-[var(--tree-trail,var(--spacing-gap-half))] pl-[var(--tree-lead,var(--spacing-gap-half))]">
              <PanelTabList>
                <TabButton label={t('panel.files')} on={!scm} closable={false} icon={className => <Folder strokeWidth={1.5} className={className} />} onSelect={() => panel.setExplorerTab('files')} onClose={() => {}} />
                <TabButton label={t('panel.scm')} on={scm} closable={false} icon={className => <GitBranch strokeWidth={1.5} className={className} />} onSelect={() => panel.setExplorerTab('scm')} onClose={() => {}} />
              </PanelTabList>
            </div>
          )}
          <div className={cn('flex min-h-0 flex-1 flex-col', scm && 'hidden')}>
            <FileTree key={root} sessionId={p.sessionId} root={root} shown={!hidden && !scm} refresh={f.refresh} mark={f.mark} active={shown && shown !== 'review' && shown.text === undefined ? shown.path : undefined}
              expanded={f.expanded} setExpanded={f.setExpanded} onOpen={f.open}
              onMention={f.mention} search={p.searchFiles} onChanged={f.reload} openEditor={p.openEditor} terminal={s.terminal} />
          </div>
          {scm && <div className="relative min-h-0 flex-1"><ScmTab sessionId={p.sessionId} root={root} running={p.running} shown={!hidden} explorer onOpen={f.open} onChanged={f.reload}
            active={shown && shown !== 'review' && shown.text === undefined ? shown.path : undefined} review={shown === 'review'} /></div>}
          {p.foot}
        </div>
      </aside>
      {/* At the window's left edge while the explorer is folded: the pinned title row sits over its tabs' start */}
      <div data-stage data-edge={hidden || undefined} data-moving={moving || undefined} className="relative order-2 flex min-w-(--stage-fit-min) flex-1 flex-col">
        <div data-drag-region data-stage-tabs
          className={cn('flex h-hdr shrink-0 items-center gap-1 pt-(--hdr-drop) pr-gap', hidden ? 'pl-[calc(var(--title-w)-var(--sheet-inset))]' : 'pl-gap-half')}>
          <PanelTabList>
            {views.map(v => (v === 'review'
              ? <TabButton key="review" label={t('panel.allChanges')} on={!!shown && sameView(shown, v)} closable
                  icon={className => <Layers strokeWidth={1.5} className={className} />} onSelect={() => panel.showView(r, v)} onClose={() => panel.closeView(root, v)} />
              : <TabButton key={`file:${v.path}`} label={nameOf(v.path)} title={v.path} on={!!shown && sameView(shown, v)} closable
                  icon={className => <FileGlyph name={v.path} className={className} />} menu={fileTabMenu(v, root, p.openEditor, s.terminal)} onSelect={() => panel.showView(r, v)} onClose={() => panel.closeView(root, v)} />))}
            {pages.map(tab => {
              const Icon = TAB_ICON[tab.kind];
              return (
                <TabButton key={tab.id} label={tabLabel(tab)} title={tabTitle(tab)} on={tab.id === s.tab} closable guard={fresh.guard(tab.id)}
                  spring={tab.kind === 'plugin' && !!pluginPiece(tab.plugin, tab.piece)?.drop}
                  icon={className => <Icon strokeWidth={1.5} className={className} />} onSelect={() => panel.select(tab.id)} onClose={() => panel.close(tab.id)} />
              );
            })}
          </PanelTabList>
          {(s.terminal || s.browser || pluginTabs.length > 0) && (
            <IconButton data-part="tab-new" title={t('panel.newTab')} aria-label={t('panel.newTab')} onClick={() => fresh.made(panel.newTab())}><Plus strokeWidth={1.5} /></IconButton>
          )}
        </div>
        <div data-stage-body className="relative min-h-0 flex-1 border-t border-[var(--stage-rule,var(--line))]">
          {onFiles && (shown
            ? <div className="absolute inset-0 flex"><div className="flex min-w-0 flex-1 flex-col"><ViewPane f={f} openEditor={p.openEditor} openPlan={p.openPlan} /></div></div>
            // Nothing open: what to open, this session's changed files first; the chat never moves back to the middle
            : <NewTab focus={false} changes={{ files: f.changes, onOpen: f.open }} onPick={choice => pick(choice)} />)}
          {pages.map(tab => {
            if (tab.kind === 'new' && tab.id === s.tab) return <NewTab key={tab.id} onPick={choice => pick(choice, tab.id)} />;
            if (tab.kind === 'context') return <ContextTab key={tab.id} sessionId={p.sessionId} root={root} running={p.running} shown={s.tab === tab.id} info={p.context ?? {}} onOpenProjectFile={(r, rel) => panel.openFile(r, rel)} />;
            return null;
          })}
          {livePages.map(tab => {
            const tabActive = active && pages.some(t => t.id === tab.id) && s.tab === tab.id;
            if (tab.kind === 'browser') return s.browser ? <BrowserFrame key={tab.id} tab={tab} shown={tabActive} stage /> : null;
            if (tab.kind === 'terminal') return s.terminal ? <TerminalFrame key={tab.id} tab={tab} shown={tabActive} openPath={terminalPathOpener(root, p.openEditor, f.reveal)} /> : null;
            if (tab.kind === 'plugin') return <PluginFrame key={tab.id} plugin={tab.plugin} piece={tab.piece} shown={tabActive} />;
            return null;
          })}
        </div>
      </div>
      {/* Pinned at the window's top-right corner, where the tool panel's toggle sits in the conversation layout */}
      <div data-panel-toggle className="pointer-events-none absolute top-0 right-0 z-40 flex h-[calc(var(--hdr)+var(--title-top))] items-center pt-[calc(var(--title-top)+var(--hdr-drop,0px))] pr-[calc(var(--sheet-inset)+var(--line-end)+var(--caps-w,0px))]">
        <IconButton className="pointer-events-auto" title={`${sessionsLabel} ${TOGGLE_KEY}`} aria-label={t('desktop.sessionList')} aria-pressed={p.sessionsShown} onClick={p.onToggleSessions}>
          <PanelRight strokeWidth={1.5} />
        </IconButton>
      </div>
    </>
  );
});
