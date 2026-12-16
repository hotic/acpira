import { useSyncExternalStore } from 'react';
import { parseRemoteFolder } from '@acpira/shared/remote';
import { PANEL_SCOPES, type PanelScope } from '@acpira/shared/settings';
import { pieceKey, pluginPieces } from '../pluginSlots';
import { setWebviewState, webviewState } from '../vscodeApi';
import type { MediaKind } from './files';

// The desktop tool panel's state, one per window: whether it is open, how it scopes its tabs and views (per project, per
// session, or shared across all projects), its width and the tree's, and what each Files tab shows. The files layout
// (Shell's `desktopLayout: 'files'`) lays the same state out as an explorer column and a stage of tabs, and adds the files
// open as tabs, the explorer's width and fold and the chat's width. Module state like the composer drafts, so a file link in
// the transcript, the shell's open_browser and the menu bar all reach it without threading props. The tabs and widths
// survive a reload through the webview state; the panel starts closed in a fresh window (it opens on a file link, ⌥⌘B, the
// toggle, open_browser)

export interface LineRange { start: number; end: number }

export type PanelTab =
  // Internal slot for open file / review / commit views (`opened[r]`, `views[r]`); rendered as individual file tabs in
  // both desktop layouts rather than as a morphing tab of its own
  | { id: string; kind: 'files' }
  // What "+" opens: turns into a terminal, a browser or a plugin tab (picking Files / Source Control opens the shared explorer)
  | { id: string; kind: 'new' }
  // A terminal the engine runs (panel/terminals.ts; the id is the engine's), a login shell started in `cwd`; `title` the
  // process in its foreground as the engine last named it
  | { id: string; kind: 'terminal'; cwd: string; title?: string }
  // `url` as asked for or as the page last named it (absent: an empty one on its address bar); `title` once the page named
  // itself; `nav` counts the openings asked of the shell, so a title naming the page's own address never reloads it;
  // `folder` pins the tab to the SSH host folder it was opened for (absent: local loopback), so switching sessions never retargets it
  | { id: string; kind: 'browser'; url?: string; title?: string; nav?: number; folder?: string }
  // A plugin's `panel.tab` piece (contributes.ui), in a sandboxed frame; `title` the piece's as last seen, for the tab
  // while the plugin's pieces have not arrived yet
  | { id: string; kind: 'plugin'; plugin: string; piece: string; title?: string }
  // The context report of the session the panel is on (context/ContextTab.tsx), opened from the composer ring's card
  | { id: string; kind: 'context' };

// A file viewed at a git commit (diff against its first parent)
export interface CommitFileRef {
  repo: string;
  hash: string;
  short: string;
  // Relative to `repo`, as git names it
  file: string;
  from?: string;
  subject?: string;
}

// All changed files of a git commit shown together as review cards
export interface CommitReviewRef {
  repo: string;
  hash: string;
  short: string;
  subject: string;
}

// What a Files tab shows: a file (scrolled to `line`, with `selection` picked; `text` / `planId` for a plan outside the
// project folder; `commit` for a historical commit diff), a commit's full review, the session's whole review, or nothing
// (the tree takes the tab)
export type PanelView =
  | { path: string; line?: number; selection?: LineRange; text?: string; planId?: string; media?: { kind: MediaKind; src: string }; commit?: CommitFileRef }
  | { commitReview: CommitReviewRef }
  | 'review';

export const isFileView = (v: PanelView | null | undefined): v is Extract<PanelView, { path: string }> =>
  !!v && v !== 'review' && 'path' in v;

export const isCommitReview = (v: PanelView | null | undefined): v is Extract<PanelView, { commitReview: CommitReviewRef }> =>
  !!v && v !== 'review' && 'commitReview' in v;

// The same file (or commit diff, or review), wherever it is scrolled to
export const sameView = (a: PanelView, b: PanelView) => {
  if (a === 'review' || b === 'review') return a === b;
  if ('commitReview' in a || 'commitReview' in b) {
    return 'commitReview' in a && 'commitReview' in b
      && a.commitReview.repo === b.commitReview.repo
      && a.commitReview.hash === b.commitReview.hash;
  }
  return a.path === b.path && a.commit?.hash === b.commit?.hash && a.commit?.repo === b.commit?.repo;
};

export interface TabGroup {
  tabs: readonly (PanelTab | PanelView)[];
  index: number;
  // Only the files layout puts individual views on the tab strip, ahead of the panel tabs.
  stageKey?: string;
}

const isPanelTab = (item: PanelTab | PanelView): item is PanelTab => item !== 'review' && 'id' in item;

export interface PanelSlot {
  tabs: PanelTab[];
  tab: string;
  // A page arrived while the slot was off screen (`openBrowserFor`): the panel opens when the slot is next shown
  reveal?: boolean;
}

export interface PanelModules {
  files: boolean;
  terminal: boolean;
  browser: boolean;
}

interface SavedSlot { tabs?: PanelTab[]; tab?: string; filesClosed?: boolean }

interface Saved {
  open?: boolean;
  files?: boolean;
  terminal?: boolean;
  browser?: boolean;
  scope?: PanelScope;
  tabs?: PanelTab[];
  tab?: string;
  // The first Files tab was closed (it is not saved with the tabs, so restoring would bring it back)
  filesClosed?: boolean;
  slots?: Record<string, SavedSlot | undefined>;
  width?: number;
  treeW?: number;
  explorerHidden?: boolean;
  explorerW?: number;
  chatW?: number;
  explorerTab?: 'scm';
  scmTree?: boolean;
  scmGraphH?: number;
  codeZoom?: number;
}

export interface PanelState {
  open: boolean;
  // Which built-in tool panel modules are enabled (`acpira.panelFiles`, `acpira.panelTerminal`, `acpira.panelBrowser`)
  files: boolean;
  terminal: boolean;
  browser: boolean;
  scope: PanelScope;
  sessionId?: string;
  root?: string;
  tabs: PanelTab[];
  tab: string;
  slots: Record<string, PanelSlot | undefined>;
  // The panel's and the tree's dragged widths (undefined: the token default); `treeOpen` shows the tree beside an open file
  width?: number;
  treeW?: number;
  treeOpen: boolean;
  // In a narrow panel the last explicit navigation wins. Picking a tab does not undock the explorer.
  navPage: boolean;
  // Per Files tab and project folder (`viewKey`); null: the viewer was closed by hand, so the tree takes the tab even where the session's review
  // would show by default
  views: Record<string, PanelView | null | undefined>;
  expanded: Record<string, string[] | undefined>;
  // The files layout: per project folder (or session in `session` scope) the views open as tabs on the stage, in tab order (a file without its scroll)
  opened: Record<string, PanelView[] | undefined>;
  // The files layout: the explorer column folded away, its and the chat's dragged widths (undefined: the token default)
  explorerHidden: boolean;
  explorerW?: number;
  chatW?: number;
  // The files layout's explorer shows the project's tree or its source control; source control lists changes under
  // their folders (`scmTree`) or one row a file
  explorerTab: 'files' | 'scm';
  scmTree: boolean;
  // Dragged height of the SCM commit history pane (undefined: CSS default)
  scmGraphH?: number;
  // Bumped by each View report: the dock widens the panel to read the report (not saved, a counter so every ask counts)
  widen?: number;
  // Path to reveal and scroll into view in FileTree (not saved; `seq` lets the same path be revealed again)
  treeReveal?: { root: string; path: string; seq: number };
  // The file viewer's code size, in pixels over the code font's own (Ctrl / ⌘ + wheel over the code; undefined: none)
  codeZoom?: number;
}

const KEY = 'toolPanel';
export const FILES_TAB = 'files';
const FILES: PanelTab = { id: FILES_TAB, kind: 'files' };
const ALL_MODULES: PanelModules = { files: true, terminal: true, browser: true };

// Whether the panel has anything to show: a built-in module switched on or a plugin's tab piece in effect
export const anyModule = (m: PanelModules) => m.files || m.terminal || m.browser || pluginPieces('panel.tab').length > 0;
// Whether the panel can open: a module, or a context tab, which needs none
export const anyTab = (s: PanelState) => anyModule(s) || s.tabs.some(t => t.kind === 'context');
const isPluginTab = (t: PanelTab): t is Extract<PanelTab, { kind: 'plugin' }> => t.kind === 'plugin';

const remoteFolderOf = (root: string | undefined) => (root && parseRemoteFolder(root) ? root : undefined);
const remoteHostOf = (root: string | undefined) => (root ? parseRemoteFolder(root)?.alias : undefined);

// Backfills `folder` on persisted browser tabs saved before each tab recorded its own SSH host folder
function bindBrowserFolder(tabs: PanelTab[], folder: string | undefined): PanelTab[] {
  if (!folder) return tabs;
  return tabs.some(t => t.kind === 'browser' && t.folder === undefined)
    ? tabs.map(t => (t.kind === 'browser' && t.folder === undefined ? { ...t, folder } : t))
    : tabs;
}

function validTabs(raw: unknown, m: PanelModules = ALL_MODULES, filesClosed = false, slotFolder?: string): PanelTab[] {
  const list = Array.isArray(raw)
    ? raw.filter((t): t is PanelTab => !!t && typeof t.id === 'string' && (
        (m.browser && t.kind === 'browser')
        || t.kind === 'new'
        // Drop legacy secondary Files tabs and standalone SCM tabs: the explorer is a singleton beside the stage
        || (m.files && t.kind === 'files' && t.id === FILES_TAB)
        || (m.terminal && t.kind === 'terminal' && typeof t.cwd === 'string')
        || (t.kind === 'plugin' && typeof t.plugin === 'string' && typeof t.piece === 'string')
        || t.kind === 'context'
      )).map(t => {
        if (t.kind !== 'browser') return t;
        const folder = remoteFolderOf(typeof t.folder === 'string' ? t.folder : slotFolder);
        if (folder) return { ...t, folder };
        const { folder: _drop, ...rest } = t;
        return rest;
      })
    : [];
  // The first Files tab is saved only where it was dragged off the front (`savedTabs`); else it is implied there
  if (m.files && !filesClosed && !list.some(t => t.id === FILES_TAB)) return [FILES, ...list];
  return list.length ? list : [m.files ? FILES : { id: nextId('new'), kind: 'new' }];
}

// The tabs as saved: the first Files tab only where a drag left it after another tab; at the front (or closed) it goes
// unsaved, as before tabs could move, so a state saved either way restores the same
const savedTabs = (tabs: PanelTab[]) => (tabs.findIndex(t => t.id === FILES_TAB) > 0 ? tabs : tabs.filter(t => t.id !== FILES_TAB));
const hasFiles = (tabs: PanelTab[]) => tabs.some(t => t.id === FILES_TAB);

function validSlot(raw: SavedSlot | undefined, m: PanelModules = ALL_MODULES, slotFolder?: string): PanelSlot {
  const tabs = validTabs(raw?.tabs, m, raw?.filesClosed === true, slotFolder);
  return { tabs, tab: tabs.some(t => t.id === raw?.tab) ? raw!.tab! : tabs[0]!.id };
}

// The slot's tabs for the modules switched on. The first Files tab stays closed once closed, unless `ensureFiles` (the
// Files module just switched on) or nothing else is left
function normalizeSlot(slot: PanelSlot, m: PanelModules, ensureFiles = false): PanelSlot {
  const kept = slot.tabs.filter(t => {
    if (t.kind === 'files') return m.files && t.id === FILES_TAB;
    if (t.kind === 'terminal') return m.terminal;
    if (t.kind === 'browser') return m.browser;
    if (t.kind === 'plugin' || t.kind === 'context') return true;
    // A lone new-tab page gives way to the Files tab coming back
    return !(ensureFiles && m.files && slot.tabs.length === 1);
  });
  const addFiles = m.files && !kept.some(t => t.id === FILES_TAB) && (ensureFiles || !kept.length);
  const tabs: PanelTab[] = addFiles ? [FILES, ...kept] : kept.length ? kept : [{ id: nextId('new'), kind: 'new' }];
  return { tabs, tab: tabs.some(t => t.id === slot.tab) ? slot.tab : tabs[0]!.id };
}

export function slotKeyOf(scope: PanelScope, sessionId?: string, root?: string): string {
  if (scope === 'global') return '*';
  if (scope === 'session') return sessionId ? `s:${sessionId}` : root ? `p:${root}` : '*';
  return root ? `p:${root}` : sessionId ? `s:${sessionId}` : '*';
}

// The key under which open files (`views`, `opened`) are stored for `root`: per session in `session` scope, per project
// folder in `project` and `global` scopes
export function scopedRoot(root: string, sessionId?: string): string {
  const s = current();
  const sid = sessionId ?? s.sessionId;
  return s.scope === 'session' && sid ? `${sid}\t${root}` : root;
}

// The key a Files tab keeps its view under: the first Files tab (which the files layout shows too) by the scoped root
// alone, one opened from "+" by its id as well
export const viewKey = (tab: string, root: string, sessionId?: string) => {
  const r = scopedRoot(root, sessionId);
  return tab === FILES_TAB ? r : `${tab}\n${r}`;
};

// First-seen mount order per live tab id: React moves a keyed child whose position shifts via insertBefore /
// appendChild, which detaches and reloads an iframe (wiping its browsing context, WebSockets and SandboxFrame window)
const liveOrder = new Map<string, number>();
let liveSeq = 0;

// Every browser, terminal and plugin tab alive across all scopes, so switching projects or sessions hides background tabs
// in place instead of unmounting their iframes or killing their shells
const live = (t: PanelTab) => t.kind === 'browser' || t.kind === 'terminal' || t.kind === 'plugin';
export function allLiveTabs(s: PanelState = current()): PanelTab[] {
  const byId = new Map<string, PanelTab>();
  for (const slot of Object.values(s.slots)) {
    if (!slot) continue;
    for (const t of slot.tabs) if (live(t) && !byId.has(t.id)) byId.set(t.id, t);
  }
  // Active slot's copies overwrite metadata in place without moving already-seen entries to the front
  for (const t of s.tabs) if (live(t)) byId.set(t.id, t);
  for (const id of byId.keys()) if (!liveOrder.has(id)) liveOrder.set(id, ++liveSeq);
  if (s === state) {
    for (const id of liveOrder.keys()) if (!byId.has(id)) liveOrder.delete(id);
  }
  return [...byId.values()].sort((a, b) => liveOrder.get(a.id)! - liveOrder.get(b.id)!);
}

// How far the viewer's code shrinks and grows from the code font's own size, in pixels
const CODE_ZOOM_MIN = -4;
const CODE_ZOOM_MAX = 20;
const clampCodeZoom = (px: number) => Math.max(CODE_ZOOM_MIN, Math.min(CODE_ZOOM_MAX, Math.round(px)));

function restore(): PanelState {
  const saved = webviewState(KEY) as Saved | undefined;
  const m: PanelModules = {
    files: saved?.files !== false,
    terminal: saved?.terminal !== false,
    browser: saved?.browser !== false,
  };
  const scope: PanelScope = saved?.scope && PANEL_SCOPES.includes(saved.scope) ? saved.scope : 'project';
  const main = validSlot({ tabs: saved?.tabs, tab: saved?.tab, filesClosed: saved?.filesClosed }, m);
  const slots: Record<string, PanelSlot | undefined> = {};
  if (saved?.slots && typeof saved.slots === 'object') {
    for (const [k, v] of Object.entries(saved.slots)) {
      if (v && typeof v === 'object') {
        const slotFolder = k.startsWith('p:') ? remoteFolderOf(k.slice(2)) : undefined;
        slots[k] = validSlot(v, m, slotFolder);
      }
    }
  }
  return {
    open: saved?.open === true && (m.files || m.terminal || m.browser || main.tabs.some(isPluginTab)),
    ...m,
    scope,
    tabs: main.tabs,
    tab: main.tab,
    slots,
    ...(typeof saved?.width === 'number' ? { width: saved.width } : {}),
    ...(typeof saved?.treeW === 'number' ? { treeW: saved.treeW } : {}),
    treeOpen: false,
    navPage: false,
    views: {},
    expanded: {},
    opened: {},
    explorerHidden: saved?.explorerHidden === true,
    ...(typeof saved?.explorerW === 'number' ? { explorerW: saved.explorerW } : {}),
    ...(typeof saved?.chatW === 'number' ? { chatW: saved.chatW } : {}),
    explorerTab: saved?.explorerTab === 'scm' ? 'scm' : 'files',
    scmTree: saved?.scmTree === true,
    ...(typeof saved?.scmGraphH === 'number' && saved.scmGraphH > 0 ? { scmGraphH: saved.scmGraphH } : {}),
    ...(typeof saved?.codeZoom === 'number' && saved.codeZoom ? { codeZoom: clampCodeZoom(saved.codeZoom) } : {}),
  };
}

let state: PanelState | undefined;
const listeners = new Set<() => void>();
const current = () => (state ??= restore());

function persist(s: PanelState) {
  const { open, files, terminal, browser, scope, tabs, tab, slots, width, treeW, explorerHidden, explorerW, chatW, explorerTab, scmTree, scmGraphH, codeZoom } = s;
  const savedSlots: Record<string, SavedSlot> = {};
  for (const [k, v] of Object.entries(slots)) {
    if (!v) continue;
    const rest = savedTabs(v.tabs);
    const closed = files && !hasFiles(v.tabs);
    if (rest.length || v.tab !== FILES_TAB || closed) savedSlots[k] = { tabs: rest, tab: v.tab, ...(closed ? { filesClosed: true } : {}) };
  }
  const mainTabs = savedTabs(tabs);
  setWebviewState(KEY, {
    open,
    ...(files ? {} : { files: false }),
    ...(terminal ? {} : { terminal: false }),
    ...(browser ? {} : { browser: false }),
    scope,
    tabs: mainTabs,
    tab,
    ...(files && !hasFiles(tabs) ? { filesClosed: true } : {}),
    ...(Object.keys(savedSlots).length ? { slots: savedSlots } : {}),
    width,
    treeW,
    explorerHidden: explorerHidden || undefined,
    explorerW,
    chatW,
    ...(explorerTab === 'scm' ? { explorerTab } : {}),
    scmTree: scmTree || undefined,
    scmGraphH,
    codeZoom: codeZoom || undefined,
  } satisfies Saved);
}

function update(next: Partial<PanelState>) {
  const prev = current();
  const merged: PanelState = { ...prev, ...next };
  // Explorer commands can also replace a transient new-tab page, so their destination takes priority.
  if (next.treeOpen !== undefined) merged.navPage = next.treeOpen;
  else if (next.tab !== undefined) merged.navPage = false;
  // Keep the active slot's record in step whenever `tabs` or `tab` changes
  if (next.tabs !== undefined || next.tab !== undefined) {
    const key = slotKeyOf(merged.scope, merged.sessionId, merged.root);
    merged.slots = { ...merged.slots, [key]: { tabs: merged.tabs, tab: merged.tab } };
  }
  state = merged;
  persist(state);
  for (const l of listeners) l();
}

const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l); }; };

// Any change of the state, for what keeps up with the tabs outside React (the terminals the engine runs for them)
export const onPanelChange = subscribe;

export function usePanel(): PanelState {
  return useSyncExternalStore(subscribe, current);
}

export function panelState(): PanelState {
  return current();
}

// One value of the state, re-rendering only when it changes (Shell reads the explorer's fold for the title row's toggle)
export function usePanelValue<T extends string | number | boolean | undefined>(pick: (s: PanelState) => T): T {
  return useSyncExternalStore(subscribe, () => pick(current()));
}

function tabEntry(view: Exclude<PanelView, 'review'>): Exclude<PanelView, 'review'> {
  if ('commitReview' in view) return { commitReview: view.commitReview };
  return {
    path: view.path,
    ...(view.text !== undefined ? { text: view.text } : {}),
    ...(view.planId !== undefined ? { planId: view.planId } : {}),
    ...(view.media ? { media: view.media } : {}),
    ...(view.commit ? { commit: view.commit } : {}),
  };
}

// The first Files tab back at the front when `tab` asks for it after it was closed (a file link, the files layout's stage)
const withFiles = (s: PanelState, tab: string): Partial<PanelState> =>
  (tab === FILES_TAB && s.files && !s.tabs.some(t => t.id === FILES_TAB) ? { tabs: [FILES, ...s.tabs] } : {});

const openedKeyOf = (key: string) => (key.includes('\n') ? key.slice(key.indexOf('\n') + 1) : key);

function withoutTabViews(s: PanelState, closed: Set<string>) {
  const views = { ...s.views };
  for (const key of Object.keys(views)) {
    const split = key.indexOf('\n');
    if (split >= 0 && closed.has(key.slice(0, split))) delete views[key];
  }
  if (closed.has(FILES_TAB) && s.root) views[scopedRoot(s.root)] = null;
  return views;
}

// `view` among the project's open tabs: a file opened again keeps its tab, a new one goes last
function withOpened(s: PanelState, rootKey: string, view: PanelView | null | undefined): Record<string, PanelView[] | undefined> {
  if (!view) return s.opened;
  const r = openedKeyOf(rootKey);
  const list = s.opened[r] ?? [];
  const entry = view === 'review' ? view : tabEntry(view);
  if (list.some(v => sameView(v, view))) {
    return isFileView(view) && (view.text !== undefined || view.media)
      ? { ...s.opened, [r]: list.map(v => (sameView(v, view) ? entry : v)) }
      : s.opened;
  }
  return { ...s.opened, [r]: [...list, entry] };
}

// `list` with the item at `from` moved to `to` (a tab dragged along its strip)
export function moveAt<T>(list: readonly T[], from: number, to: number): T[] {
  const next = [...list];
  const [item] = next.splice(from, 1);
  if (item !== undefined) next.splice(to, 0, item);
  return next;
}

let ids = 0;
const nextId = (kind: string) => `${kind}-${Date.now().toString(36)}-${++ids}`;
// A terminal's id names it in the engine, which every window shares: unique across windows, not only in this one
const terminalId = () => (typeof crypto?.randomUUID === 'function' ? `terminal-${crypto.randomUUID()}` : nextId('terminal'));

const originOf = (url: string | undefined) => { try { return url ? new URL(url).origin : undefined; } catch { return undefined; } };

// Focuses the singleton explorer (`files` or `scm`) and drops a transient new-tab page when picked from "+"
function openExplorer(explorerTab: 'files' | 'scm', replace?: string): string {
  const s = current();
  if (!s.files) return s.tab;
  const rawRest = replace ? s.tabs.filter(t => t.id !== replace) : s.tabs;
  const at = replace ? s.tabs.findIndex(t => t.id === replace) : -1;
  const next = replace
    ? normalizeSlot({ tabs: rawRest, tab: s.tab === replace ? (rawRest[Math.max(0, at - 1)]?.id ?? '') : s.tab }, s)
    : { tabs: s.tabs, tab: s.tab };
  update({ open: true, explorerTab, explorerHidden: false, treeOpen: true, ...next });
  return FILES_TAB;
}

export const panel = {
  toggle(open = !current().open) {
    const s = current();
    if (!anyTab(s)) { if (s.open) update({ open: false }); return; }
    update({ open });
  },
  select(tab: string) { update({ tab, open: true, ...withFiles(current(), tab) }); },
  // Binds the panel to the session and project folder currently on screen. Under `project` scope, switching sessions in the
  // same project keeps the slot; switching to another project swaps to that project's tabs and active tab
  setContext(sessionId: string | undefined, root: string | undefined) {
    const s = current();
    if (s.sessionId === sessionId && s.root === root) return;
    const firstBind = s.sessionId === undefined && s.root === undefined;
    const prevKey = slotKeyOf(s.scope, s.sessionId, s.root);
    const nextKey = slotKeyOf(s.scope, sessionId, root);
    const slots = { ...s.slots, [prevKey]: { tabs: s.tabs, tab: s.tab } };
    if (nextKey === prevKey) {
      state = { ...s, sessionId, root, slots };
      return;
    }
    const existing: PanelSlot | undefined = slots[nextKey];
    const nextSlot = existing
      ? normalizeSlot(existing, s)
      : (firstBind ? { tabs: bindBrowserFolder(s.tabs, remoteFolderOf(root)), tab: s.tab } : normalizeSlot({ tabs: [], tab: '' }, s));
    slots[nextKey] = nextSlot;
    state = { ...s, sessionId, root, tabs: nextSlot.tabs, tab: nextSlot.tab, slots, ...(existing?.reveal ? { open: true } : {}) };
    persist(state);
    for (const l of listeners) l();
  },
  // Hot-plugs or unplugs the built-in File Tree, Terminal and Browser modules
  setModules(next: Partial<PanelModules>) {
    const s = current();
    const m: PanelModules = {
      files: next.files ?? s.files,
      terminal: next.terminal ?? s.terminal,
      browser: next.browser ?? s.browser,
    };
    if (s.files === m.files && s.terminal === m.terminal && s.browser === m.browser) return;
    const ensureFiles = !s.files && m.files;
    const main = normalizeSlot({ tabs: s.tabs, tab: s.tab }, m, ensureFiles);
    const slots: Record<string, PanelSlot | undefined> = {};
    for (const [k, v] of Object.entries(s.slots)) {
      if (v) slots[k] = normalizeSlot(v, m, ensureFiles);
    }
    const key = slotKeyOf(s.scope, s.sessionId, s.root);
    slots[key] = main;
    state = { ...s, ...m, open: anyModule(m) ? s.open : false, tabs: main.tabs, tab: main.tab, slots };
    persist(state);
    for (const l of listeners) l();
  },
  setFiles(files: boolean) { panel.setModules({ files }); },
  // Changes how the panel scopes its tabs and open files (`project`, `session` or `global`). An unvisited target slot
  // inherits the tabs currently on screen so switching the setting never blanks what the user is looking at
  setScope(scope: PanelScope) {
    const s = current();
    if (!PANEL_SCOPES.includes(scope) || s.scope === scope) return;
    const prevKey = slotKeyOf(s.scope, s.sessionId, s.root);
    const nextKey = slotKeyOf(scope, s.sessionId, s.root);
    const slots = { ...s.slots, [prevKey]: { tabs: s.tabs, tab: s.tab } };
    const existing = slots[nextKey];
    const nextSlot = existing && (existing.tabs.length > 1 || existing.tab !== FILES_TAB)
      ? existing
      : { tabs: s.tabs, tab: s.tab };
    slots[nextKey] = nextSlot;
    const views = { ...s.views };
    const opened = { ...s.opened };
    if (s.root && s.sessionId) {
      const oldRoot = s.scope === 'session' ? `${s.sessionId}\t${s.root}` : s.root;
      const newRoot = scope === 'session' ? `${s.sessionId}\t${s.root}` : s.root;
      if (oldRoot !== newRoot) {
        if (views[newRoot] === undefined && views[oldRoot] !== undefined) views[newRoot] = views[oldRoot];
        if (opened[newRoot] === undefined && opened[oldRoot] !== undefined) opened[newRoot] = opened[oldRoot];
      }
    }
    state = { ...s, scope, tabs: nextSlot.tabs, tab: nextSlot.tab, slots, views, opened };
    persist(state);
    for (const l of listeners) l();
  },
  // Carries an empty start-page session's panel state over when the user picks another agent on the start page
  moveSession(fromId: string, toId: string) {
    if (!fromId || !toId || fromId === toId) return;
    const s = current();
    const fromSlot = `s:${fromId}`, toSlot = `s:${toId}`;
    const slots = { ...s.slots };
    if (slots[fromSlot] && !slots[toSlot]) {
      slots[toSlot] = slots[fromSlot];
      delete slots[fromSlot];
    }
    const prefix = `${fromId}\t`;
    const views = { ...s.views };
    for (const [k, v] of Object.entries(views)) {
      if (k.startsWith(prefix)) {
        views[`${toId}\t${k.slice(prefix.length)}`] = v;
      } else if (k.includes(`\n${prefix}`)) {
        views[k.replace(`\n${prefix}`, `\n${toId}\t`)] = v;
      }
    }
    const opened = { ...s.opened };
    for (const [k, v] of Object.entries(opened)) {
      if (k.startsWith(prefix)) opened[`${toId}\t${k.slice(prefix.length)}`] = v;
    }
    state = { ...s, ...(s.sessionId === fromId ? { sessionId: toId } : {}), slots, views, opened };
  },
  // A file of `root` (relative path), from a file link, an edit row or a terminal: opens as a tab on the shared file stage
  openFile(root: string, path: string, line?: number, media?: Extract<PanelView, { path: string }>['media']) {
    const s = current();
    const r = scopedRoot(root);
    const view: PanelView = { path, ...(line !== undefined ? { line } : {}), ...(media ? { media } : {}) };
    update({ open: true, tab: FILES_TAB, ...withFiles(s, FILES_TAB), ...(s.open ? {} : { treeOpen: false }), views: { ...s.views, [r]: view }, opened: withOpened(s, r, view) });
  },
  // A file at a git commit (diff against its first parent): opens as its own view/tab
  openCommitFile(root: string, path: string, commit: CommitFileRef) {
    const s = current();
    const r = scopedRoot(root);
    const view: PanelView = { path, commit };
    update({ open: true, tab: FILES_TAB, ...withFiles(s, FILES_TAB), ...(s.open ? {} : { treeOpen: false }), views: { ...s.views, [r]: view }, opened: withOpened(s, r, view) });
  },
  // All changed files of a git commit in a scrollable review view
  openCommitReview(root: string, commitReview: CommitReviewRef) {
    const s = current();
    if (!s.files) return;
    const r = scopedRoot(root);
    const view: PanelView = { commitReview };
    update({ open: true, tab: FILES_TAB, ...withFiles(s, FILES_TAB), ...(s.open ? {} : { treeOpen: false }), views: { ...s.views, [r]: view }, opened: withOpened(s, r, view) });
  },
  // A plan whose file is outside `root` (or only in memory): shown in the viewer with its markdown text
  openPlan(root: string, view: { path: string; text?: string; planId?: string; line?: number }) {
    const s = current();
    const r = scopedRoot(root);
    update({ open: true, tab: FILES_TAB, ...withFiles(s, FILES_TAB), ...(s.open ? {} : { treeOpen: false }), views: { ...s.views, [r]: view }, opened: withOpened(s, r, view) });
  },
  // Keeps an open plan view's text in step when the agent revises the plan
  syncPlans(root: string, plans: { id: string; markdown: string }[]) {
    const s = current();
    const r = scopedRoot(root);
    let changed = false;
    const views = { ...s.views };
    for (const [k, v] of Object.entries(views)) {
      if (!isFileView(v) || !v.planId || !(k === r || k.endsWith(`\n${r}`) || k === root || k.endsWith(`\n${root}`))) continue;
      const plan = plans.find(p => p.id === v.planId);
      if (plan && v.text !== plan.markdown) {
        views[k] = { ...v, text: plan.markdown };
        changed = true;
      }
    }
    const list = s.opened[r];
    const opened = list?.some(v => isFileView(v) && v.planId && plans.some(p => p.id === v.planId && p.markdown !== v.text))
      ? { ...s.opened, [r]: list.map(v => {
          if (!isFileView(v) || !v.planId) return v;
          const plan = plans.find(p => p.id === v.planId);
          return plan && plan.markdown !== v.text ? { ...v, text: plan.markdown } : v;
        }) }
      : s.opened;
    if (changed || opened !== s.opened) update({ views, opened });
  },
  // Shows the session's All Changes review on the shared file stage
  openReview(root: string) {
    const s = current();
    if (!s.files) return;
    const r = scopedRoot(root);
    update({ open: true, tab: FILES_TAB, ...withFiles(s, FILES_TAB), views: { ...s.views, [r]: 'review' }, opened: withOpened(s, r, 'review') });
  },
  // Toggles a browser tab: brings an existing browser tab forward (or folds the panel if already on it in chat layout), else opens one
  toggleBrowser(filesLayout = false): string | undefined {
    const s = current();
    if (!s.browser) return undefined;
    const existing = s.tabs.find(t => t.kind === 'browser');
    if (existing) {
      if (!filesLayout && s.open && s.tab === existing.id) {
        update({ open: false });
        return undefined;
      }
      update({ open: true, tab: existing.id });
      return existing.id;
    }
    return panel.openBrowser();
  },
  // Closes the active panel tab (a file view or a page tab); in the chat layout, closing the last active tab folds the panel
  closeActive(filesLayout = false): boolean {
    const s = current();
    if (!filesLayout && !s.open) return false;
    if (s.tab === FILES_TAB) {
      const r = s.root ? scopedRoot(s.root) : undefined;
      const shown = r ? s.views[r] : undefined;
      if (shown && s.root) {
        panel.closeView(s.root, shown, !filesLayout);
        return true;
      }
      if (!filesLayout) {
        update({ open: false, treeOpen: false });
        return true;
      }
      return false;
    }
    if (!s.tabs.some(t => t.id === s.tab)) return false;
    panel.close(s.tab);
    return true;
  },
  // `key`: a project's scoped root (`scopedRoot`)
  setView(key: string, view: PanelView | null | undefined) {
    const s = current();
    update({ views: { ...s.views, [key]: view }, opened: withOpened(s, key, view) });
  },
  // A file (or the review) shown on the shared stage
  showView(key: string, view: PanelView, tab = FILES_TAB) {
    const s = current();
    const now = s.views[key];
    const next = now && sameView(now, view)
      ? (isFileView(now) && isFileView(view) && (view.text !== undefined || view.media)
        ? { ...now, ...(view.text !== undefined ? { text: view.text } : {}), ...(view.planId !== undefined ? { planId: view.planId } : {}), ...(view.media ? { media: view.media } : {}) } : now)
      : view;
    update({ tab, ...withFiles(s, tab), views: { ...s.views, [key]: next }, opened: withOpened(s, key, view) });
  },
  // Opens the singleton file tree explorer (never spawns a duplicate Files tab); drops the `replace` new-tab page when picked from "+"
  openFiles(replace?: string): string {
    return openExplorer('files', replace);
  },
  // Closes a file's (or review's) tab; focus passes to its neighbour, then to any open page, or leaves the stage empty (folding the panel when `collapseIfEmpty`)
  closeView(root: string, view: PanelView, collapseIfEmpty = false) {
    const s = current();
    const r = scopedRoot(root);
    const list = s.opened[r] ?? [];
    const at = list.findIndex(v => sameView(v, view));
    const rest = list.filter(v => !sameView(v, view));
    const now = s.views[r];
    const closingActive = (view === 'review' && now === undefined) || (!!now && sameView(now, view));
    const nextView = closingActive ? (rest[Math.min(Math.max(at, 0), rest.length - 1)] ?? null) : now;
    const otherPage = closingActive && !nextView && s.tab === FILES_TAB
      ? s.tabs.find(t => t.kind !== 'files')
      : undefined;
    const fold = collapseIfEmpty && closingActive && !nextView && !otherPage;
    update({
      ...(fold ? { open: false, treeOpen: false } : {}),
      ...(otherPage ? { tab: otherPage.id } : {}),
      views: { ...s.views, [r]: nextView },
      opened: { ...s.opened, [r]: rest },
    });
  },
  // The stage's file tabs `views` (as shown, the one open but never listed included) in the order a drag left them
  moveView(key: string, views: readonly PanelView[], from: number, to: number) {
    if (from === to) return;
    const s = current();
    update({ opened: { ...s.opened, [openedKeyOf(key)]: moveAt(views, from, to).map(v => (v === 'review' ? v : tabEntry(v))) } });
  },
  setExpanded(root: string, fn: (open: string[]) => string[]) {
    const s = current();
    update({ expanded: { ...s.expanded, [root]: fn(s.expanded[root] ?? []) } });
  },
  // Reveals `path` (relative to `root`) in the singleton file tree: unfolds the explorer and ancestor folders without disturbing open tabs
  revealFile(root: string, path: string, filesLayout = false) {
    const s = current();
    if (!s.files) return;
    const clean = path.replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/+$/, '');
    const parts = clean ? clean.split('/') : [];
    const parents = parts.slice(0, -1).map((_, i) => parts.slice(0, i + 1).join('/'));
    const prev = s.expanded[root] ?? [];
    const expanded = parents.some(d => !prev.includes(d)) ? { ...s.expanded, [root]: [...new Set([...prev, ...parents])] } : s.expanded;
    const treeReveal = { root, path: clean, seq: (s.treeReveal?.seq ?? 0) + 1 };
    if (filesLayout) {
      update({ explorerHidden: false, explorerTab: 'files', expanded, treeReveal });
      return;
    }
    update({ open: true, explorerTab: 'files', treeOpen: true, expanded, treeReveal });
  },
  // The tab `id` dragged to where the tab `to` stands, the tabs between stepping aside
  moveTab(id: string, to: string) {
    const s = current();
    const from = s.tabs.findIndex(t => t.id === id);
    const at = s.tabs.findIndex(t => t.id === to);
    if (from < 0 || at < 0 || from === at) return;
    update({ tabs: moveAt(s.tabs, from, at) });
  },
  // A new-tab page; its id, so the "+" that made it can keep the pointer from closing it
  newTab(): string {
    const s = current();
    if (!s.files && s.tabs.length === 1 && s.tabs[0]?.kind === 'new') {
      const id = s.tabs[0].id;
      update({ open: true, tab: id });
      return id;
    }
    const id = nextId('new');
    update({ open: true, tabs: [...s.tabs, { id, kind: 'new' }], tab: id });
    return id;
  },
  // A browser tab on `url`: the tab already on that site and host takes it, else a new one. The id of the tab, for the shell
  openBrowser(url?: string, replace?: string, root?: string): string {
    const s = current();
    const folder = remoteFolderOf(root ?? s.root);
    const host = remoteHostOf(folder);
    const origin = originOf(url);
    const same = origin ? s.tabs.find(t => t.kind === 'browser' && originOf(t.url) === origin && remoteHostOf(t.folder) === host) : undefined;
    if (same?.kind === 'browser') {
      update({ open: true, tab: same.id, tabs: s.tabs.map(t => (t.id === same.id ? { ...same, url, ...(folder ? { folder } : {}), nav: (same.nav ?? 0) + 1 } : t)) });
      return same.id;
    }
    const tab: PanelTab = { id: replace ?? nextId('browser'), kind: 'browser', ...(url ? { url } : {}), ...(folder ? { folder } : {}), nav: 1 };
    const tabs = replace ? s.tabs.map(t => (t.id === replace ? tab : t)) : [...s.tabs, tab];
    update({ open: true, tabs, tab: tab.id });
    return tab.id;
  },
  // open_browser from the session `sessionId` in `root`: the page joins that session's slot. On screen it comes forward
  // like any tab (`tab`: the one the shell already navigated). In another project or session the slot takes it in the
  // background and the panel opens when the slot is next shown, so nothing moves under the session being read. Whether
  // the slot is the one on screen
  openBrowserFor(sessionId: string | undefined, root: string | undefined, url: string, tab?: string): boolean {
    const s = current();
    const folder = remoteFolderOf(root);
    const host = remoteHostOf(folder);
    const key = sessionId || root ? slotKeyOf(s.scope, sessionId, root) : undefined;
    if (!key || key === slotKeyOf(s.scope, s.sessionId, s.root)) {
      if (!(tab && panel.showBrowser(tab, url))) panel.openBrowser(url, undefined, root);
      return true;
    }
    const slot = normalizeSlot(s.slots[key] ?? { tabs: [], tab: '' }, s);
    const origin = originOf(url);
    const at = slot.tabs.find(t => t.kind === 'browser' && (t.id === tab || (!!origin && originOf(t.url) === origin && remoteHostOf(t.folder) === host)));
    // The shell navigated `tab` itself; any other tab on the site is asked to (`nav`)
    const next: PanelTab = at?.kind === 'browser'
      ? { ...at, url, ...(folder ? { folder } : {}), ...(at.id === tab ? {} : { nav: (at.nav ?? 0) + 1 }) }
      : { id: nextId('browser'), kind: 'browser', url, ...(folder ? { folder } : {}), nav: 1 };
    const lone = slot.tabs.length === 1 && slot.tabs[0]!.kind === 'new';
    const tabs = at ? slot.tabs.map(t => (t.id === at.id ? next : t)) : lone ? [next] : [...slot.tabs, next];
    update({ slots: { ...s.slots, [key]: { tabs, tab: next.id, reveal: true } } });
    return false;
  },
  // A terminal in `cwd`, as a new tab or in place of the new-tab page `replace`. The id of the tab
  openTerminal(cwd: string, replace?: string): string {
    const s = current();
    const tab: PanelTab = { id: terminalId(), kind: 'terminal', cwd };
    const tabs = replace ? s.tabs.map(t => (t.id === replace ? tab : t)) : [...s.tabs, tab];
    update({ open: true, tabs, tab: tab.id });
    return tab.id;
  },
  // A plugin's tab piece: the tab already showing it takes the selection, else a new one (or the new-tab page `replace`)
  openPlugin(plugin: string, piece: string, title: string, replace?: string): string {
    const s = current();
    const same = s.tabs.find(t => t.kind === 'plugin' && t.plugin === plugin && t.piece === piece);
    if (same) {
      update({ open: true, tab: same.id, tabs: replace ? s.tabs.filter(t => t.id !== replace) : s.tabs });
      return same.id;
    }
    const tab: PanelTab = { id: nextId('plugin'), kind: 'plugin', plugin, piece, title };
    const tabs = replace ? s.tabs.map(t => (t.id === replace ? tab : t)) : [...s.tabs, tab];
    update({ open: true, tabs, tab: tab.id });
    return tab.id;
  },
  // The context tab: the one this slot has takes the selection, else a new one at the end; the panel widens to read it
  openContext(): string {
    const s = current();
    const widen = (s.widen ?? 0) + 1;
    const same = s.tabs.find(t => t.kind === 'context');
    if (same) { update({ open: true, tab: same.id, widen }); return same.id; }
    const tab: PanelTab = { id: nextId('context'), kind: 'context' };
    update({ open: true, tabs: [...s.tabs, tab], tab: tab.id, widen });
    return tab.id;
  },
  // Opens the singleton Source Control explorer (never spawns a standalone tab); drops the `replace` new-tab page when picked from "+"
  openScm(replace?: string): string {
    return openExplorer('scm', replace);
  },
  // Only a visible explorer with a content tab to return to can be manually collapsed.
  toggleNav(explorerTab: 'files' | 'scm', canCollapse: boolean) {
    const s = current();
    if (!s.files) return;
    if (canCollapse && s.treeOpen && s.explorerTab === explorerTab) {
      update({ treeOpen: false });
    } else {
      update({ open: true, explorerTab, treeOpen: true });
    }
  },
  setExplorerTab(explorerTab: 'files' | 'scm') { update({ explorerTab }); },
  setScmTree(scmTree: boolean) { update({ scmTree }); },
  setScmGraphHeight(scmGraphH: number | undefined) { update({ scmGraphH }); },
  // The plugins' pieces in effect changed: tabs of pieces gone close everywhere, the rest keep their piece's title
  syncPlugins() {
    const s = current();
    const pieces = new Map(pluginPieces('panel.tab').map(p => [pieceKey(p.plugin, p.id), p]));
    let changed = false;
    const fix = (slot: PanelSlot): PanelSlot => {
      if (!slot.tabs.some(isPluginTab)) return slot;
      const tabs: PanelTab[] = [];
      for (const t of slot.tabs) {
        if (!isPluginTab(t)) { tabs.push(t); continue; }
        const p = pieces.get(pieceKey(t.plugin, t.piece));
        if (!p) { changed = true; continue; }
        if (p.title && p.title !== t.title) { changed = true; tabs.push({ ...t, title: p.title }); } else tabs.push(t);
      }
      return tabs.length === slot.tabs.length && tabs.every((t, i) => t === slot.tabs[i]) ? slot : normalizeSlot({ tabs, tab: slot.tab }, s);
    };
    const main = fix({ tabs: s.tabs, tab: s.tab });
    const slots: Record<string, PanelSlot | undefined> = {};
    for (const [k, v] of Object.entries(s.slots)) if (v) slots[k] = fix(v);
    if (!changed) return;
    const key = slotKeyOf(s.scope, s.sessionId, s.root);
    slots[key] = main;
    state = { ...s, open: anyModule(s) ? s.open : false, tabs: main.tabs, tab: main.tab, slots };
    persist(state);
    for (const l of listeners) l();
  },
  // The engine named the process in a terminal's foreground
  terminalTitled(tab: string, title: string) {
    const s = current();
    let changed = false;
    const mapTab = (t: PanelTab) => {
      if (t.id !== tab || t.kind !== 'terminal' || t.title === title) return t;
      changed = true;
      return { ...t, title };
    };
    const tabs = s.tabs.map(mapTab);
    const slots: Record<string, PanelSlot | undefined> = {};
    for (const [k, slot] of Object.entries(s.slots)) {
      if (slot) slots[k] = { ...slot, tabs: slot.tabs.map(mapTab) };
    }
    if (changed) update({ tabs, slots });
  },
  // The shell navigated a tab of this window itself (open_browser on a site a tab shows)
  showBrowser(tab: string, url: string) {
    const s = current();
    if (!s.tabs.some(t => t.id === tab)) return false;
    update({ open: true, tab, tabs: s.tabs.map(t => (t.id === tab && t.kind === 'browser' ? { ...t, url } : t)) });
    return true;
  },
  titled(tab: string, url: string, title: string) {
    const s = current();
    let changed = false;
    const mapTab = (t: PanelTab) => {
      if (t.id !== tab || t.kind !== 'browser' || (t.url === url && t.title === title)) return t;
      changed = true;
      return { ...t, url, title };
    };
    const tabs = s.tabs.map(mapTab);
    const slots: Record<string, PanelSlot | undefined> = {};
    for (const [k, slot] of Object.entries(s.slots)) {
      if (slot) slots[k] = { ...slot, tabs: slot.tabs.map(mapTab) };
    }
    if (changed) update({ tabs, slots });
  },
  // Closes a page tab (terminal, browser, plugin, context, new). When it was the last tab and no file view survives, folds
  // the panel unless the shared explorer was open or a new-tab launcher was dismissed
  close(tab: string) {
    const s = current();
    const at = s.tabs.findIndex(t => t.id === tab);
    if (at < 0) return;
    const closing = s.tabs[at]!;
    const rawRest = s.tabs.filter(t => t.id !== tab);
    const next = normalizeSlot({
      tabs: rawRest,
      tab: s.tab === tab ? (rawRest[Math.max(0, at - 1)]?.id ?? '') : s.tab,
    }, s);
    const r = s.root ? scopedRoot(s.root) : undefined;
    const openedList = r ? (s.opened[r] ?? []) : [];
    const curView = r ? s.views[r] : undefined;
    const hasViews = openedList.length > 0 || !!curView;
    const hasPages = rawRest.some(t => t.kind !== 'files');
    const views = withoutTabViews(s, new Set([tab]));
    // Returning from a closed page tab to the file stage with open files but no active view selects the last open file
    if (tab !== FILES_TAB && next.tab === FILES_TAB && r && !views[r] && openedList.length > 0) {
      views[r] = openedList[openedList.length - 1];
    }
    const shouldFold = !rawRest.length || (tab !== FILES_TAB && !hasPages && !hasViews && closing.kind !== 'new' && !s.treeOpen);
    update({ ...(shouldFold ? { open: false, treeOpen: false } : {}), ...next, views });
  },
  closeSiblings({ tabs, index, stageKey }: TabGroup, side: 'others' | 'right') {
    const anchor = tabs[index];
    if (anchor === undefined) return;
    const keep = side === 'others' ? [anchor] : tabs.slice(0, index + 1);
    if (keep.length === tabs.length) return;
    const closing = side === 'others' ? tabs.filter((_, i) => i !== index) : tabs.slice(index + 1);
    const closed = new Set(closing.filter(isPanelTab).map(t => t.id));
    const s = current();
    const remaining = s.tabs.filter(t => !closed.has(t.id));
    const views = closed.size ? withoutTabViews(s, closed) : s.views;
    if (stageKey === undefined) {
      if (isPanelTab(anchor)) update({ tabs: remaining, views, tab: closed.has(s.tab) ? anchor.id : s.tab });
      return;
    }

    const files = keep.filter((t): t is PanelView => !isPanelTab(t));
    const now = s.views[stageKey];
    const keptView = now && files.some(v => sameView(v, now)) ? now : undefined;
    const activeKept = s.tab === FILES_TAB ? !!keptView : remaining.some(t => t.id === s.tab);
    const tab = activeKept ? s.tab : isPanelTab(anchor) ? anchor.id : FILES_TAB;
    // If the active page closed, bring the clicked file forward, even if a different file was last shown.
    const pick = activeKept || isPanelTab(anchor) ? keptView : anchor;
    const view = pick && now && sameView(pick, now) ? now : pick;
    update({
      tabs: tab === FILES_TAB && !remaining.some(t => t.id === FILES_TAB) ? [FILES, ...remaining] : remaining,
      tab, views: { ...views, [stageKey]: view }, opened: { ...s.opened, [stageKey]: files },
    });
  },
  // The × on a Files tab's viewer: the first Files tab gives its place back to the tree and steps aside (the panel closes
  // when it is the only tab); another Files tab closes
  closeViewer(tab: string) {
    if (tab !== FILES_TAB) { panel.close(tab); return; }
    const s = current();
    const r = s.root ? scopedRoot(s.root) : undefined;
    const views = r ? { ...s.views, [r]: null } : s.views;
    const other = s.tabs.find(t => t.id !== FILES_TAB);
    if (!other) {
      update({ open: false, treeOpen: false, views });
      return;
    }
    update({ tab: s.tab === FILES_TAB ? other.id : s.tab, views });
  },
  setWidth(width: number | undefined) { update({ width }); },
  setTreeW(treeW: number | undefined) { update({ treeW }); },
  toggleTree(treeOpen = !current().treeOpen) { update({ treeOpen }); },
  toggleExplorer(hidden = !current().explorerHidden) { update({ explorerHidden: hidden }); },
  setExplorerW(explorerW: number | undefined) { update({ explorerW }); },
  setChatW(chatW: number | undefined) { update({ chatW }); },
  setCodeZoom(px: number) {
    const codeZoom = clampCodeZoom(px) || undefined;
    if (codeZoom !== current().codeZoom) update({ codeZoom });
  },
};
