import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import type { AccountAction, AgentInstallProgress, DetectedAgent, EditTurnRequest, ExportFormat, FileHit, HostMsg, InitState, NativeSessionsState, SessionFindOptions, SessionHit, SessionMatch, WebviewMsg } from '@acpira/shared/protocol';
import type { AccountInfo, AgentId, AgentInfo, ConfigControl, FullDiffSource, SessionCategories, SessionControls, SessionSummary, SessionView, Turn } from '@acpira/shared/transcript';
import type { ModelShapes } from '@acpira/shared/modelShapes';
import type { HiddenMap, PanelScope, SettingKey, SettingsView, SshLocalMap } from '@acpira/shared/settings';
import { parseRemoteFolder, runsHereOnSsh, setSshLocal } from '@acpira/shared/remote';
import type { AgentInventory } from '@acpira/shared/inventory';
import { isLocale, resolveLocale, type Locale } from '@acpira/shared/i18n/core';
import { reuseById } from '@acpira/shared/reuse';
import { SideChatClient, type SideDockRect } from './chat/side/client';
import { applySessionsPatch } from '@acpira/shared/sessionPatch';
import type { SessionLocator } from '@acpira/shared/sessionLinks';
import { effortLabel } from '@acpira/shared/composerControls';
import { makeSessionLinkTarget, type SessionLinkTarget } from './chat/linkJump';
import { EarlierRequests, isPureTextStreamPatch, mayHaveGrown, sessionAccess, SessionViews } from './sessionViews';
import { restoredStreamText } from './markdown/streamMotion';
import type { BeforeHistoryPrepend } from './shell/ShellProps';
import { BASE_APPEARANCE, type Appearance } from './appearance';
import { LocaleContext, setLocale, t, whenLocale } from './i18n';
import { loadLocale } from '@acpira/shared/i18n/load';
import { Shell, type ShellHandlers } from './shell/Shell';
import { SubagentObserverController, SubagentTranscriptStore } from './chat/subagents/sidekickInlineContext';
import { setAgentMarks } from './chat/AgentMark';
import { setProviderMarks } from './chrome/marks';
import { setPauseMotionOnBlur } from './chrome/motion';
import { setProviderBrands } from '@acpira/shared/models';
import { lookFromSettings, resolveTheme } from './look';
import { useVsCodeTheme } from './useVsCodeTheme';
import { settleProject, settleScm } from './panel/api';
import { settleContext } from './context/api';
import { deliverToBrowserTab, installBrowserTabs, setRecentPages } from './panel/browserTabs';
import { panel, panelState } from './panel/store';
import { deliverTerminal, startTerminals, terminalsConnected } from './panel/terminals';
import { vscodeApi } from './vscodeApi';
import { requestTable } from './requestTable';
import { deliverSideChatHandoff, desktopShell, postWindowControl, pushShellToast, receiveDictation, runShellCommand, setDesktopMenu, setUpdateState, setWindowMaximized, setWindowPinned } from './desktop';
import { setActiveKeybindings } from './keybindings';
import { syncImageRendering } from './markdown/imageRendering';
import { connectionOp, deliverRemote, getConnections, subscribeConnections, watchConnections } from './remote/api';
import { deliverRemoteAccess, watchRemoteAccess } from './remote/access';
import type { QuickSettings } from './shell/DesktopFrame';
import type { SettingsHandlers } from './settings/SettingsShell';
import type { UsageView } from '@acpira/shared/usage';
import { useDraftSwap } from './chat/draftSwap';
import { contextDrafts, sameContext, sameRange, selectionDraft, setContextSelection, setEditorCopy, setEditorSelection } from './chat/editorContext';
import { focusMainComposer, restoreStashedDraft, updateMainComposer, writeMainComposer } from './chat/useComposerDraft';
import { playChime } from './effects/chime';
import { setWhooshOn } from './effects/whoosh';
import { probeUrl } from './probeUrl';
import { isWidgetFrame } from './chat/AgentWidget';
import { receivePluginBackdrop, receivePluginTheme, setPluginsView, useSkin } from './plugins/skin';
import { SkinBackdrop } from './plugins/SkinBackdrop';
import { safeT, SectionBoundary } from './ui/SectionBoundary';
import { deliverPluginCalled, deliverPluginPost, setPluginSlots } from './pluginSlots';
import { setPluginRows } from './plugins/pluginSurfaces';
import type { SettingsPage } from './settings/Nav';
import type { SharedState } from './settings/SharedPage';
import type { StorageState } from './settings/StoragePage';
import type { ProvidersState } from './settings/ProvidersSection';
import { ProviderWrites } from './settings/providerWrites';
import type { WelcomeMode } from './welcome/Welcome';

// Cold routes split out of the chat bundle so normal startups skip parsing settings, usage, and onboarding code.
const loadSettingsShell = () => import('./settings/SettingsShell');
const SettingsShell = lazy(() => loadSettingsShell().then(m => ({ default: m.SettingsShell })));
const StandaloneSideShell = lazy(() => import('./shell/StandaloneSideShell').then(m => ({ default: m.StandaloneSideShell })));
const SampleShell = lazy(() => import('./welcome/SampleShell').then(m => ({ default: m.SampleShell })));
const Welcome = lazy(() => import('./welcome/Welcome').then(m => ({ default: m.Welcome })));

declare global {
  // `font`: the configured UI face, for fontPreload.ts (VS Code only says so; other hosts get the default).
  // `sessionLinkBase`: the clickable session-link base the VS Code shell injects (chat/sessionLinkBase.ts).
  // `host: 'browser'`: the browser panel's webview (main.tsx renders browser/BrowserPanel there).
  // `shell: 'desktop'`: the standalone desktop app (rust/crates/acpira-desktop/src/page.rs), which turns on the desktop layout
  // `tab`: a browser page shown as a tab of the desktop tool panel (rust/crates/acpira-desktop/src/page.rs), whose transport comes from the chat
  // `remote`: the page offers SSH hosts without being the desktop app (the browser harness, test/host-preview/shim.js)
  // `fileBase`: where the tool panel loads a local media file by absolute path (the desktop app's /file route)
  // `firstRun`: desktop welcome is required while data is missing or the desktop profile is new. `home` means the
  // engine waits for folder consent; without it, shared data exists and the intro and tour need no consent
  // `tourPage`: VS Code's tab of the interface tour (openTour), which has no engine view at all
  // `opensTour`: the shell plays the tour in a tab of its own when the General page asks (VS Code)
  // `imageCopy`: the shell answers copyImage with copiedImage, putting an image on the system clipboard (VS Code, local)
  // `imageSave`: the shell answers saveImage with savedImage via the host's save dialog (VS Code)
  interface Window { __acpira?: { host: 'sidebar' | 'editor' | 'browser' | 'side'; font?: Appearance['font']; sessionLinkBase?: string; shell?: 'desktop'; platform?: 'mac' | 'win' | 'linux'; tab?: string; remote?: boolean; fileBase?: string; firstRun?: { home?: string; locale: string }; tourPage?: { locale: string }; opensTour?: boolean; imageCopy?: boolean; imageSave?: boolean } }
}

// Always through the memo: acquireVsCodeApi() throws when called twice, and other components (Link) reach the api via vscodeApi()
const vscode = vscodeApi();
const post = (m: WebviewMsg) => vscode.postMessage(m);
const sideChats = new SideChatClient(post);
// The desktop app's page (rust/crates/acpira-desktop/src/page.rs): its frame, start page and project registry (Shell's `desktop`)
const desktop = desktopShell();
const standaloneSide = window.__acpira?.host === 'side';
// Before any engine (the first run, VS Code's tour tab) the shell's language is the page's until init brings the setting's
const firstRun = window.__acpira?.firstRun;
const tourPage = window.__acpira?.tourPage;
const bootTag = (firstRun ?? tourPage)?.locale;
const bootLocale: Locale | undefined = bootTag === undefined ? undefined : isLocale(bootTag) ? bootTag : resolveLocale(undefined, bootTag);
if (bootLocale) setLocale(bootLocale);
// main.tsx renders once the boot language's dictionary is in, so a first-run page never shows en first
export const bootReady: Promise<void> = bootLocale ? loadLocale(bootLocale) : Promise.resolve();

// What the tour's steps light: the sample shell's root (welcome/SampleShell.tsx)
const sampleScope = () => document.querySelector<HTMLElement>('[data-sample-shell] .acp-shell');

// Whether a message came from a frame nested anywhere inside this page; a cross-origin WindowProxy still allows
// `length` and indexed access, so the walk covers frames of every origin
function isOwnFrame(source: MessageEventSource | null, parent: Window = window): boolean {
  if (!source || source === window) return false;
  for (let i = 0; i < parent.length; i++) {
    const child = parent[i];
    if (child === source || isOwnFrame(source, child)) return true;
  }
  return false;
}

// Replies return to the originating webview. Drafts survive a rejected edit.
const editWaits = new Map<string, { resolve: () => void; reject: (error: Error) => void }>();
const editTurn = (edit: EditTurnRequest) => new Promise<void>((resolve, reject) => {
  const requestId = crypto.randomUUID();
  editWaits.set(requestId, { resolve, reject });
  post({ type: 'editTurn', requestId, edit });
});

// A slow agent start can delay deletion indefinitely; only its completion may settle the undo, not a timer or list push.
const deleteWaits = new Map<string, (undo: boolean) => void>();
const deleteSession = (id: string) => new Promise<boolean>(resolve => {
  const requestId = crypto.randomUUID();
  deleteWaits.set(requestId, resolve);
  post({ type: 'deleteSession', id, requestId });
});

// Model-generated title suggestion for an inline rename
const suggestTitleWaits = new Map<string, { resolve: (title: string) => void; reject: (error: Error) => void }>();
const suggestSessionTitle = (id: string) => new Promise<string>((resolve, reject) => {
  const requestId = crypto.randomUUID();
  suggestTitleWaits.set(requestId, { resolve, reject });
  post({ type: 'suggestSessionTitle', requestId, id });
});

// Request/response pairs over postMessage (requestTable.ts): file search for @ mentions and the history list's
// conversation search, a diff's whole files, an image staged as a blob, a session's export content
const fileRequests = requestTable<FileHit[]>(5000, []);
const searchFiles = (query: string) => fileRequests.ask(seq => post({ type: 'searchFiles', query, seq }));
// The first conversation search reads every saved record, so it gets more time than a file lookup
const sessionRequests = requestTable<SessionHit[]>(15000, []);
const searchSessions = (query: string) => sessionRequests.ask(seq => post({ type: 'searchSessions', query, seq }));
const findRequests = requestTable<{ hits: SessionMatch[]; filtered?: boolean }>(15000, { hits: [] });
const findSessions = (query: string, find: SessionFindOptions) => findRequests.ask(seq => post({ type: 'findInSessions', query, seq, find }));

// The whole files behind a diff, which page views leave out: asked for when a diff's source is copied
const diffRequests = requestTable<FullDiffSource | undefined>(10000, undefined);
const diffSource = (sessionId: string, toolCallId: string, nth: number, subagentId?: string) =>
  diffRequests.ask(seq => post({ type: 'diffSource', sessionId, toolCallId, nth, ...(subagentId !== undefined ? { subagentId } : {}), seq }));

// Stage an image file path into the session's blob store when a file reference is clicked for preview
const imageBlobRequests = requestTable<string | undefined>(10000, undefined);
const imageBlob = (sessionId: string, path: string, shown?: boolean) =>
  imageBlobRequests.ask(seq => post({ type: 'imageBlob', sessionId, path, seq, ...(shown ? { shown } : {}) }));

// The engine renders the requested export format; an error or no answer rejects so the clipboard write can fail visibly.
const markdownRequests = requestTable<{ markdown?: string; error?: string }>(15000, { error: 'timed out' });
const sessionMarkdown = async (id: string, format: ExportFormat = 'markdown') => {
  const r = await markdownRequests.ask(seq => post({ type: 'sessionMarkdown', id, seq, ...(format !== 'markdown' ? { format } : {}) }));
  if (r.markdown === undefined) throw new Error(r.error ?? 'no reply');
  return r.markdown;
};

type InitEnv = Pick<InitState, 'host' | 'home' | 'cwd' | 'blobBase' | 'chats' | 'openDefaultApp'>;

const EMPTY_TURNS: Turn[] = [];
const EMPTY_CONTROLS: SessionControls = { modes: [], options: [] };

function syncPanelScope(incoming: SettingsView): SettingsView {
  setActiveKeybindings(incoming.keybindings);
  syncImageRendering(incoming.imageRendering);
  panel.setModules({
    files: incoming.panelFiles !== false,
    terminal: incoming.panelTerminal !== false,
    browser: incoming.panelBrowser !== false,
  });
  if (incoming.panelScope) {
    panel.setScope(incoming.panelScope);
    return incoming;
  }
  return { ...incoming, panelScope: panelState().scope };
}

// Root of the real webview: consumes the whole state pushed by the host, posts actions back via postMessage unchanged.
// The settings page is a local view swap over the chat (Codex-style), not a separate webview
// How long a picked session's row stays selected with no view of it landing
const PENDING_MS = 20_000;
// A rAF requested during input can run before even a local patch gets its message task.
const PREVIEW_GRACE_MS = 16;
// Pure live streaming text appends are trailing-coalesced to match Prose's reveal cadence (66 ms motion-on, 100 ms
// motion-off) so incoming 30-35 ms bridge patches do not force throwaway full-shell React renders between reveals.
const STREAM_COMMIT_ON_MS = 66;
const STREAM_COMMIT_OFF_MS = 100;

export function App() {
  // Only the environment fields of `init` are kept: holding the whole message would pin its `active` session view (and
  // every other list in it) for the page's lifetime, after the session has been switched away and the lists replaced
  const [init, setInit] = useState<InitEnv>();
  const [appearance, setAppearance] = useState<Appearance>(BASE_APPEARANCE);
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  // Patches can arrive back to back, before React commits the rendered list.
  const wireSessionsRef = useRef<SessionSummary[]>([]);
  const wireSessionsRevRef = useRef(0);
  const [categories, setCategories] = useState<SessionCategories>();
  const [accounts, setAccounts] = useState<AccountInfo[]>([]);
  const [accountActions, setAccountActions] = useState<AccountAction[]>([]);
  // In-app agent installs, host-owned: every panel shows the same run
  const [agentInstalls, setAgentInstalls] = useState<AgentInstallProgress[]>([]);
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  // Marks agents bring themselves (a plugin's agent) reach every AgentMark from here
  useEffect(() => setAgentMarks(agents), [agents]);
  const [hidden, setHidden] = useState<HiddenMap>({});
  const [view, setView] = useState<'chat' | 'settings'>('chat');
  const [standaloneHandoffResult, setStandaloneHandoffResult] = useState<{ requestId: string; error?: string }>();
  const pendingDockSideRef = useRef<{ parentId: string; sessionId: string; dock?: SideDockRect } | undefined>(undefined);
  const lastView = useRef(view);
  const [session, setSession] = useState<SessionView>();
  const committedSessionRef = useRef<SessionView | undefined>(undefined);
  const pendingStreamViewRef = useRef<SessionView | undefined>(undefined);
  const streamCommitTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const lastStreamCommitRef = useRef(0);
  const motionRef = useRef(appearance.motion);
  motionRef.current = appearance.motion;
  const cancelStreamTimer = useCallback(() => {
    clearTimeout(streamCommitTimerRef.current);
    streamCommitTimerRef.current = undefined;
  }, []);
  const chatCovered = useCallback(() => document.hidden || lastView.current !== 'chat', []);
  const previewTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const previewPending = useRef<string | undefined>(undefined);
  const cancelPreviewTimer = useCallback(() => {
    clearTimeout(previewTimer.current);
    previewTimer.current = undefined;
    previewPending.current = undefined;
  }, []);
  useEffect(() => cancelPreviewTimer, [cancelPreviewTimer]);
  const commitSessionNow = useCallback((next: SessionView | undefined, restoring = false) => {
    cancelPreviewTimer();
    cancelStreamTimer();
    // A tool or turn end can seal the buffered text before the reader comes back. Show that
    // snapshot in place too, even if the text is no longer the last block in the turn.
    const pending = pendingStreamViewRef.current;
    if (pending && next && pending.id === next.id && (restoring || chatCovered())) {
      const tail = pending.turns.at(-1);
      const turn = next.turns[pending.turns.length - 1];
      if (tail?.role === 'agent' && turn?.role === 'agent') {
        const buffered = tail.blocks.at(-1);
        const block = turn.blocks[tail.blocks.length - 1];
        // A replacement window or rewrite can put unrelated text at the same index.
        if (buffered?.type === 'text' && block?.type === 'text'
          && (block === buffered || block.markdown.startsWith(buffered.markdown))) restoredStreamText.add(block);
      }
    }
    pendingStreamViewRef.current = undefined;
    committedSessionRef.current = next;
    lastStreamCommitRef.current = performance.now();
    setSession(next);
  }, [cancelPreviewTimer, cancelStreamTimer, chatCovered]);
  const flushStreamCommit = useCallback((restoring = false) => {
    const latest = pendingStreamViewRef.current;
    if (!latest) return;
    if (chatCovered()) cancelStreamTimer();
    else commitSessionNow(latest, restoring);
  }, [cancelStreamTimer, chatCovered, commitSessionNow]);
  const scheduleStreamCommit = useCallback((next: SessionView) => {
    // Keep applying every patch to SessionViews. Only the pure-text paint waits for visibility;
    // a switch, tool, permission or turn end supersedes it immediately via commitSessionNow.
    pendingStreamViewRef.current = next;
    if (chatCovered()) return;
    const benchNoPace = (globalThis as { __acpiraStreamBench?: unknown }).__acpiraStreamBench === 'nopace';
    const interval = benchNoPace ? 0 : (motionRef.current === 'none' ? STREAM_COMMIT_OFF_MS : STREAM_COMMIT_ON_MS);
    const elapsed = performance.now() - lastStreamCommitRef.current;
    if (elapsed >= interval) { commitSessionNow(next); return; }
    streamCommitTimerRef.current ??= setTimeout(flushStreamCommit, interval - elapsed);
  }, [chatCovered, commitSessionNow, flushStreamCommit]);
  useEffect(() => {
    const onVisibility = () => flushStreamCommit(true);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      document.removeEventListener('visibilitychange', onVisibility);
      cancelStreamTimer();
    };
  }, [flushStreamCommit, cancelStreamTimer]);
  // `views.catchingUp` mirrored into state: a catch-up reply that brings nothing new hands back the view already on
  // screen, so `setSession` renders nothing, and a flag read off the cache during render stayed set. The thread then
  // kept treating every commit as restored history (no fold transitions, no entrances) until the next real change
  const [catchingUp, setCatchingUp] = useState<string>();
  // A project shell (the desktop app) with no project to show a session of: init came without one, or noSession
  const [noProject, setNoProject] = useState(false);
  // The session picked while its view is on the way: the page holds no current preview, and a long one read from disk (or
  // sent whole from an SSH host) takes a moment. Its row is selected at once; any session landing ends the wait, and so
  // does PENDING_MS, since a pick the host turns down (a record it cannot read) answers with a toast only
  const [pending, setPendingState] = useState<string>();
  const pendingRef = useRef<string | undefined>(undefined);
  const setPending = useCallback((next?: string) => { pendingRef.current = next; setPendingState(next); }, []);
  useEffect(() => setPending(undefined), [session?.id, setPending]);
  useEffect(() => {
    if (!pending) return;
    const t = setTimeout(() => setPending(undefined), PENDING_MS);
    return () => clearTimeout(t);
  }, [pending, setPending]);
  // A blank draft given another agent is replaced by a new session: its row stays until that one can take its place
  const draftSwap = useDraftSwap(sessions, session?.id, !!session && !session.turns.length && !session.queued?.length);
  const beginSwap = draftSwap.begin;
  // The desktop shell's folder / file dialogs under way, settled by pickedFolder / pickedFile (a newer request settles the older one empty)
  const folderPick = useRef<(path?: string) => void>(undefined);
  const filePick = useRef<(path?: string) => void>(undefined);
  // Observed subagent transcripts keyed `${sessionId}:${subagentId}`; pushed into a per-key store so chunks never re-render App or Shell
  const [subagentStore] = useState(() => new SubagentTranscriptStore());
  const [subagentObserver] = useState(() => new SubagentObserverController(
    subagentStore,
    (sessionId, subagentId) => post({ type: 'observeSubagent', sessionId, subagentId }),
    (sessionId, subagentId) => post({ type: 'unobserveSubagent', sessionId, subagentId }),
  ));
  const observationEpoch = useRef(0);
  // The session the view is showing right now, readable inside the stable handler object: every session action
  // carries it so a click rendered for one conversation can never be applied to another after a fast switch
  const activeId = useRef<string | undefined>(undefined);
  // A whole view was asked for after a session patch did not fit; cleared when one lands
  const resyncAsked = useRef(false);
  // The view on screen and the last view of each recent session, kept in step with the host's record of them
  const [views] = useState(() => new SessionViews());
  const [earlierRequests] = useState(() => new EarlierRequests(sessionId => post({ type: 'loadEarlier', sessionId })));
  const beforePrepend = useRef<BeforeHistoryPrepend>(undefined);
  const loadEarlier = useCallback((id: string) => {
    const held = views.current;
    return held?.id === id && !!held.earlier && earlierRequests.ask(id);
  }, [views, earlierRequests]);
  const linkSeq = useRef(0);
  const [linkTarget, setLinkTarget] = useState<SessionLinkTarget>();
  const selectSession = useCallback((id: string, locator?: SessionLocator) => {
    const target = makeSessionLinkTarget(id, locator, () => ++linkSeq.current);
    setLinkTarget(target);
    // Only skip IPC on a same-session jump when no other switch is pending or catching up
    if (target && committedSessionRef.current?.id === id && views.current?.id === id && !pendingRef.current && !views.catchingUp) return;
    if (pendingRef.current && pendingRef.current !== id) views.leave(pendingRef.current);
    const delayed = previewPending.current;
    cancelPreviewTimer();
    const kept = views.select(id);
    if (!kept && delayed !== undefined) views.abandon(committedSessionRef.current?.id);
    setCatchingUp(views.catchingUp);
    post({ type: 'selectSession', id });
    if (kept && views.catchingUp === id && committedSessionRef.current?.id !== id
      && mayHaveGrown(kept, wireSessionsRef.current.find(s => s.id === id))) {
      previewPending.current = id;
      setPending(id);
      previewTimer.current = setTimeout(() => {
        previewTimer.current = undefined;
        previewPending.current = undefined;
        if (views.catchingUp !== id || views.current?.id !== id) return;
        flushSync(() => { setNoProject(false); commitSessionNow(views.current); setPending(undefined); });
      }, PREVIEW_GRACE_MS);
      return;
    }
    if (kept) { setNoProject(false); commitSessionNow(kept); }
    setPending(kept ? undefined : id);
  }, [views, cancelPreviewTimer, commitSessionNow, setPending]);
  const detachBranch = useCallback((id: string, select?: boolean) => {
    if (!select) { post({ type: 'detachBranch', id }); return; }
    if (pendingRef.current && pendingRef.current !== id) views.leave(pendingRef.current);
    const delayed = previewPending.current;
    cancelPreviewTimer();
    const kept = views.select(id);
    if (!kept && delayed !== undefined) views.abandon(committedSessionRef.current?.id);
    setCatchingUp(views.catchingUp);
    post({ type: 'detachBranch', id, select: true });
    if (kept) { setNoProject(false); commitSessionNow(kept); }
    setPending(kept ? undefined : id);
  }, [views, cancelPreviewTimer, commitSessionNow, setPending]);
  activeId.current = session?.id;
  // Where an editor range pinned by "Add to chat" is labeled relative to
  const cwdRef = useRef<string>('');
  // Settings covers the mounted chat. Catch up before painting it again.
  const fromSettings = view === 'chat' && lastView.current === 'settings';
  useLayoutEffect(() => {
    lastView.current = view;
    flushStreamCommit(true);
  }, [view, flushStreamCommit]);
  const [settings, setSettings] = useState<SettingsView>();
  // The arrival whoosh follows the chime's switch
  const notifySound = settings?.notifySound;
  useEffect(() => { if (notifySound !== undefined) setWhooshOn(notifySound); }, [notifySound]);
  const [locale, setLoc] = useState<Locale>(bootLocale ?? 'en');
  // Missing data always starts the desktop's full welcome, even for a returning profile. A new desktop profile
  // with shared data plays the intro and tour without consent; only VS Code's sidebar uses the card alone
  const [welcome, setWelcome] = useState<{ mode: WelcomeMode; ended: boolean } | undefined>(() => {
    if (tourPage) return { mode: 'replay', ended: false };
    if (!firstRun) return undefined;
    const mode = !desktop ? 'consent' : firstRun.home === undefined ? 'replay' : 'first';
    return { mode, ended: false };
  });
  const [detected, setDetected] = useState<DetectedAgent[]>();
  const [firstRunError, setFirstRunError] = useState<string>();
  const [inventories, setInventories] = useState<Partial<Record<AgentId, AgentInventory>>>({});
  const [shared, setShared] = useState<SharedState>();
  const [providers, setProviders] = useState<ProvidersState>();
  const [providerWrites] = useState(() => new ProviderWrites(action => post({ type: 'providerAction', action }), () => post({ type: 'providers' })));
  const [storage, setStorage] = useState<StorageState>();
  // Settings → Usage's last view (usage/UsagePage.tsx); each visit asks the engine for a fresh one
  const [usageView, setUsageView] = useState<UsageView>();
  const [controls, setControls] = useState<Partial<Record<AgentId, ConfigControl[]>>>({});
  // Each agent's remembered per-model parameters, answered with its controls (the persona page's effort list per model)
  const [modelShapes, setModelShapes] = useState<Partial<Record<AgentId, ModelShapes>>>({});
  const [controlsAsked] = useState(() => new Set<string>());
  // The import popover's listing; `agent` ties it to the request it answers so a stale reply can't overwrite a newer request
  const [nativeSessions, setNativeSessions] = useState<NativeSessionsState>();
  const [page, setPage] = useState<SettingsPage>({ kind: 'general' });
  // Agents whose refresh button is waiting on the probe; their cached inventory / controls stay on screen until the reply replaces them
  const [refreshing, setRefreshing] = useState<ReadonlySet<AgentId>>(() => new Set());
  const refreshingRef = useRef(refreshing);
  refreshingRef.current = refreshing;
  // The agents list as last received, for spotting availability flips inside the message handler
  const lastAgents = useRef<AgentInfo[]>([]);
  const hostTheme = useVsCodeTheme();
  // The theme setting resolved against the host; the document carries it too so color-scheme reaches native controls outside the shell
  // A skin fixes the scheme it was made for (its base); the setting is back once it goes
  const skinBase = useSkin().shown?.base;
  const theme = skinBase ?? resolveTheme(settings?.theme ?? 'auto', hostTheme).theme;
  const look = useMemo(() => settings && lookFromSettings(settings), [settings]);
  // Settings → Orchestration, the enabled subagents as the composer offers them (name, CLI logo, CLI name and model), then
  // the enabled groups with an enabled member, their members' names in place of a CLI, joined with the language's list
  // separator (hence the locale among the deps)
  const subagents = settings?.subagents;
  const unavailableSubagents = settings?.unavailableSubagents;
  const subagentGroups = settings?.subagentGroups;
  const personas = useMemo(() => {
    if (!subagents) return undefined;
    const on = subagents.filter(p => p.enabled && !unavailableSubagents?.includes(p.id));
    const groups = (subagentGroups ?? []).flatMap(g => {
      const names = g.members.flatMap(m => on.find(p => p.id === m)?.name ?? []);
      return g.enabled && names.length ? [{ id: g.id, name: g.name, agent: '', cli: names.join(t('common.listSep')), group: true }] : [];
    });
    // The model reads as its CLI names it once that CLI's cached controls arrive (as on the subagents page), the id until then
    const modelName = (agent: AgentId, id: string) =>
      controls[agent]?.find(c => c.category === 'model' || c.id === 'model')?.options.find(o => o.id === id)?.name ?? id;
    return [...on.map(p => ({
      id: p.id, name: p.name, agent: p.agent,
      cli: agents.find(a => a.id === p.agent)?.name ?? p.agent, model: p.model ? modelName(p.agent, p.model) : undefined,
      effort: p.effort ? effortLabel({ id: p.effort, name: p.effort }) : undefined,
    })), ...groups];
  }, [subagents, unavailableSubagents, subagentGroups, agents, controls, locale]);

  useEffect(() => { document.documentElement.lang = locale; }, [locale]);
  useEffect(() => { document.documentElement.dataset.theme = theme; }, [theme]);
  useEffect(() => { setPauseMotionOnBlur(appearance.motion === 'none' || appearance.pauseMotionOnBlur !== 'off'); }, [appearance.motion, appearance.pauseMotionOnBlur]);

  // VS Code passes this webview state to the panel serializer after a window reload. Keep the active editor session
  // alongside the other local UI preferences so a revived tab attaches to the same conversation.
  useEffect(() => {
    if (!session?.id || !vscode.setState) return;
    const previous = vscode.getState?.();
    const state = { ...(previous && typeof previous === 'object' ? previous as Record<string, unknown> : {}), acpiraSessionId: session.id };
    if ((previous as { acpiraSessionId?: unknown } | undefined)?.acpiraSessionId !== session.id) vscode.setState(state);
  }, [session?.id]);

  useEffect(() => {
    // The tool panel's browser tabs and terminals live in the desktop app only
    if (window.__acpira?.shell === 'desktop') { installBrowserTabs(); startTerminals(); }
    const setWireSessions = (next: SessionSummary[], rev: number) => {
      wireSessionsRef.current = next;
      wireSessionsRevRef.current = rev;
      setSessions(next);
    };
    const onMsg = (e: MessageEvent<HostMsg>) => {
      // A widget frame (show_widget) runs an agent's page: whatever it posts is never a host message
      if (isWidgetFrame(e.source)) return;
      // A frame inside this page (a plugin piece, a thumbnail, a browser tab) never speaks as the host. The host is not
      // matched by identity: VS Code's webview script sets `window.parent = window`, so its relaying frame is neither
      // `window` nor `window.parent` (browser/BrowserPanel.tsx)
      if (isOwnFrame(e.source)) return;
      const m = e.data;
      const previousCatchUp = views.catchingUp;
      switch (m.type) {
        case 'editTurnResult': {
          const wait = editWaits.get(m.requestId);
          editWaits.delete(m.requestId);
          if (m.error) wait?.reject(new Error(m.error)); else wait?.resolve();
          break;
        }
        case 'deleteSessionResult': {
          const settle = deleteWaits.get(m.requestId);
          deleteWaits.delete(m.requestId);
          settle?.(!m.error && m.undo);
          break;
        }
        case 'suggestSessionTitleResult': {
          const wait = suggestTitleWaits.get(m.requestId);
          suggestTitleWaits.delete(m.requestId);
          if (m.error || !m.title) wait?.reject(new Error(m.error || 'Failed to generate title'));
          else wait?.resolve(m.title);
          break;
        }
        // A sidecar that came back answers nothing it was asked before: pending controls requests go out again
        case 'init': {
          const s = m.state;
          earlierRequests.clear();
          observationEpoch.current++;
          subagentObserver.reset();
          controlsAsked.clear();
          setInit({ host: s.host, home: s.home, cwd: s.cwd, blobBase: s.blobBase, chats: s.chats, openDefaultApp: s.openDefaultApp });
          setAppearance(s.appearance);
          lastAgents.current = s.agents;
          setAgents(s.agents);
          setWireSessions(s.sessions, 0);
          setCategories(s.categories);
          setAccounts(s.accounts);
          setAccountActions(s.accountActions ?? []);
          setAgentInstalls(s.agentInstalls ?? []);
          setHidden(s.hidden);
          commitSessionNow(views.init(s.active));
          setNoProject(!s.active);
          whenLocale(s.locale, () => { setSettings(syncPanelScope(s.settings)); setLocale(s.locale); setLoc(s.locale); });
          terminalsConnected(s.home);
          watchConnections();
          watchRemoteAccess();
          break;
        }
        case 'appearance': setAppearance(m.appearance); break;
        // An agent whose executable appeared or vanished, or whose adapter was just updated, has a stale inventory (binary path,
        // version); drop it so the page rescans
        case 'agents': {
          const flipped = m.agents.filter(a => {
            const was = lastAgents.current.find(p => p.id === a.id);
            return was?.available !== a.available || was?.update !== a.update || was?.nativeMissing !== a.nativeMissing;
          }).map(a => a.id);
          lastAgents.current = m.agents;
          setAgents(m.agents);
          if (flipped.length) setInventories(inv => { const next = { ...inv }; for (const id of flipped) delete next[id]; return next; });
          break;
        }
        // Unchanged entries keep their references, so the list's memoized rows skip the ones a push did not touch
        case 'sessions': setWireSessions(reuseById(wireSessionsRef.current, m.sessions), 0); break;
        case 'sessionsPatch': {
          const next = applySessionsPatch(wireSessionsRef.current, wireSessionsRevRef.current, m.patch);
          if (next) setWireSessions(next.sessions, next.rev);
          else post({ type: 'resyncSessions' });
          break;
        }
        case 'categories': setCategories(m.categories); break;
        case 'accounts': setAccounts(m.accounts); break;
        case 'accountActions': setAccountActions(m.actions); break;
        case 'agentInstalls': setAgentInstalls(m.installs); break;
        case 'hidden': setHidden(m.hidden); break;
        // Keep unchanged turns / blocks by reference so memoized history skips re-rendering during streaming
        case 'sideChat':
          if (standaloneSide && (m.requestId === 'standalone' || m.requestId.startsWith('standalone:'))) setStandaloneHandoffResult({ requestId: m.requestId, error: m.error });
          else sideChats.receive(m);
          break;
        case 'session': {
          earlierRequests.settle(m.session.id);
          const next = views.whole(m.session);
          views.evict(m.evicted);
          if (next.id !== m.session.id) break;
          resyncAsked.current = false;
          setNoProject(false);
          commitSessionNow(next);
          break;
        }
        case 'sessionEarlier': {
          earlierRequests.settle(m.chunk.id);
          const next = views.earlier(m.chunk);
          if (next !== 'stale') flushSync(() => {
            beforePrepend.current?.(m.chunk);
            commitSessionNow(next);
          });
          break;
        }
        case 'sessionUnavailable':
          if (pendingRef.current === m.id) setPending(undefined);
          setLinkTarget(cur => (cur?.sessionId === m.id ? undefined : cur));
          if (views.catchingUp === m.id) {
            commitSessionNow(views.unavailable(m.id));
            post({ type: 'resync' });
          }
          break;
        case 'noSession': setNoProject(true); views.deselect(); commitSessionNow(undefined); break;
        case 'pickedFolder': { const settle = folderPick.current; folderPick.current = undefined; settle?.(m.path); break; }
        case 'pickedFile': { const settle = filePick.current; filePick.current = undefined; settle?.(m.path); break; }
        case 'toast': pushShellToast(m); break;
        case 'detectedAgents': setDetected(m.agents); break;
        case 'firstRunError': setFirstRunError(m.error); break;
        // The skin and its reveal (plugins/skin.ts); the plugins view, which in-chat plugin cards read their state from
        case 'pluginTheme': receivePluginTheme(m); break;
        // An action from the plugin page that failed (a dynamic check, a theme not in effect) says why
        case 'plugins': setPluginsView(m.view); if (m.error) pushShellToast({ type: 'toast', level: 'error', text: m.error }); break;
        case 'pluginBackdrop': receivePluginBackdrop(m); break;
        // Plugins' interface pieces and their frames' traffic (pluginSlots.ts); the tool panel closes tabs of pieces gone
        case 'pluginUi': setPluginSlots(m.slots); panel.syncPlugins(); break;
        case 'pluginRows': setPluginRows(m.groups); break;
        case 'pluginCalled': deliverPluginCalled(m); break;
        case 'pluginPost': deliverPluginPost(m); break;
        case 'pluginComposer': writeMainComposer(m.text, m.replace, m.session, m.attachments); break;
        case 'pluginOpen': {
          if (!document.hasFocus()) break;
          selectSession(m.session);
          setView('chat');
          break;
        }
        case 'updateState': setUpdateState(m.state); break;
        case 'dictation': receiveDictation(m); break;
        case 'desktopMenu': setDesktopMenu(m.menus); break;
        case 'windowState':
          setWindowMaximized(m.maximized);
          if (m.pinned !== undefined) setWindowPinned(m.pinned);
          break;
        case 'openSideChat': {
          restoreStashedDraft(m.sessionId);
          setView('chat');
          const dock = m.token ? { token: m.token, x: m.x, y: m.y, width: m.width, height: m.height, hostW: m.hostW, hostH: m.hostH } : undefined;
          if (views.current?.id === m.parentId && !views.catchingUp) {
            const auth = views.current.remoteAuth;
            if (!auth || auth.sideChat) sideChats.open(m.parentId, m.sessionId, undefined, dock);
          } else {
            pendingDockSideRef.current = { parentId: m.parentId, sessionId: m.sessionId, dock };
            selectSession(m.parentId);
          }
          break;
        }
        case 'sideChatHandoff': deliverSideChatHandoff(m); break;
        // The menu bar: settings is this page's switch, the rest are the chat's shortcuts (queued while settings is up)
        case 'shellCommand':
          if (m.command === 'settings') { setView('settings'); break; }
          if (m.command === 'about') { setPage({ kind: 'about' }); setView('settings'); break; }
          if (m.command === 'close' && lastView.current !== 'chat') { postWindowControl('close'); break; }
          // The View menu's layout picks: written like the gear's, the page they reach stays up
          if (m.command === 'layoutChat' || m.command === 'layoutFiles') {
            if (m.command === 'layoutFiles') {
              panel.setFiles(true);
              setSettings(s => (s ? { ...s, panelFiles: true, desktopLayout: 'files' } : s));
              post({ type: 'setSetting', key: 'panelFiles', value: true });
            }
            post({ type: 'setSetting', key: 'desktopLayout', value: m.command === 'layoutFiles' ? 'files' : 'chat' });
            break;
          }
          setView('chat');
          runShellCommand(m.command);
          break;
        // Only the changed tail of the transcript comes over; kept turns stay the same objects, so reuse skips them at once.
        // Switching back to a recently shown session is a patch against the view kept from then (sessionViews.ts).
        // A patch that does not fit the held view asks for the whole view (once, until it lands); a stale one is dropped
        case 'sessionPatch': {
          const patchBase = views.current;
          const next = views.patch(m.patch);
          views.evict(m.evicted);
          if (next === 'stale') break;
          if (next) {
            setNoProject(false);
            if (isPureTextStreamPatch(patchBase, next, m.patch, committedSessionRef.current?.id, !!previousCatchUp)) scheduleStreamCommit(next);
            else commitSessionNow(next);
            break;
          }
          if (!resyncAsked.current) { resyncAsked.current = true; queueMicrotask(() => post({ type: 'resync' })); }
          break;
        }
        case 'subagent': subagentObserver.receiveWhole(m); break;
        case 'subagentPatch': subagentObserver.receivePatch(m.patch); break;
        // Nothing renders before settings, so holding them for the dictionary's read shows no en first
        case 'settings': whenLocale(m.locale, () => { setSettings(syncPanelScope(m.settings)); setLocale(m.locale); setLoc(m.locale); }); break;
        case 'inventory': setInventories(inv => ({ ...inv, [m.agent]: m.inventory })); break;
        case 'shared': setShared({ view: m.view, error: m.error }); break;
        // A reply without the review lists (a plain refresh) keeps the ones already shown: a review always re-asks on open
        case 'storage': setStorage(s => ({ outcome: m.outcome, error: m.error, view: { ...m.view, sessions: m.view.sessions ?? s?.view.sessions, residue: m.view.residue ?? s?.view.residue } })); break;
        case 'usage': setUsageView(m.view); break;
        case 'providerMarks':
          if (!setProviderMarks(m.marks)) break;
          setProviderBrands(m.marks.map(x => x.id));
          // A private provider's logo may change a model's brand key (the provider registered after the list was first
          // grouped): nudge every agent's controls so ModelPicker re-groups with the new key
          // A new object (not the old) makes every memo over controls re-run; the arrays themselves stay as they are
          setControls(c => ({ ...c }));
          break;
        case 'providers': {
          const settled = providerWrites.receive();
          const { drafts, picks } = providerWrites;
          setProviders(s => ({ view: m.view, error: m.error, probes: s?.probes, drafts, picks, settled }));
          break;
        }
        case 'providerProbed': setProviders(s => s && ({ ...s, probes: { ...s.probes, [m.id]: m.outcome } })); break;
        case 'controls':
          controlsAsked.delete(m.agent);
          setControls(c => ({ ...c, [m.agent]: m.controls }));
          setModelShapes(s => ({ ...s, [m.agent]: m.shapes }));
          setRefreshing(r => { if (!r.has(m.agent)) return r; const next = new Set(r); next.delete(m.agent); return next; });
          break;
        // A reply for an agent the popover has since moved away from is dropped; the effect re-requested the new one already
        case 'nativeSessions': setNativeSessions(cur => cur?.agent === m.agent ? { agent: m.agent, sessions: m.sessions, error: m.error, loading: false } : cur); break;
        case 'files': fileRequests.settle(m.seq, m.files); break;
        case 'sessionHits': sessionRequests.settle(m.seq, m.hits); break;
        case 'sessionMatches': findRequests.settle(m.seq, m); break;
        case 'diffSource': diffRequests.settle(m.seq, m.source); break;
        case 'imageBlob': imageBlobRequests.settle(m.seq, m.blob); break;
        case 'projectDir': case 'projectStatus': case 'projectFile': case 'projectEdit': case 'sessionChanges': case 'stagedFile': settleProject(m); break;
        case 'scm': settleScm(m); break;
        case 'sessionContext': case 'sessionContextItem': case 'sessionContextRaw': settleContext(m); break;
        case 'terminalOutput': case 'terminalState': deliverTerminal(m); break;
        // SSH hosts: the pushed list, the ~/.ssh/config hosts and the remote folder picker's listings (remote/api.ts)
        case 'connections': case 'sshHosts': case 'remoteDir': deliverRemote(m); break;
        // Paired devices: the pushed view (remote/access.ts)
        case 'remoteAccess': deliverRemoteAccess(m); break;
        // The desktop tool panel (packages/ui/panel): its browser tabs' messages, the new-tab page's history, open_browser
        case 'panelBrowser': deliverToBrowserTab(m.tab, m.msg); break;
        case 'panelHistory': setRecentPages({ pages: m.pages, running: m.running }); break;
        case 'panelOpenBrowser':
          if (!panelState().browser) { if (m.url) post({ type: 'openExternal', url: m.url }); break; }
          // The page joins the asking session's tabs; only one that is on screen brings the chat view forward
          if (panel.openBrowserFor(m.sessionId ?? undefined, m.cwd ?? undefined, m.url, m.tab)) setView('chat');
          break;
        case 'sessionMarkdown': markdownRequests.settle(m.seq, { markdown: m.markdown, error: m.error }); break;
        case 'editorSelection': setEditorSelection(m.selection); break;
        case 'editorCopy': setEditorCopy(m.selection); break;
        case 'contextSelection': setContextSelection(m.source, m.items); break;
        case 'addContext': {
          const pinned = contextDrafts(m.source, m.items);
          setView('chat');
          // Pinning the same context again replaces it in place, so a second pick of an element with a comment (or without one)
          // takes over the earlier chip instead of being dropped as a duplicate
          updateMainComposer(d => [
            ...d.map(y => pinned.find(x => sameContext(x, y)) ?? y),
            ...pinned.filter(x => !d.some(y => sameContext(x, y))),
          ], true);
          break;
        }
        case 'chime': playChime(); break;
        case 'probeUrl': { const { id, url } = m; void probeUrl(url).then(r => post({ type: 'probeResult', id, ...r })); break; }
        case 'focusComposer': setView('chat'); focusMainComposer(m.session); break;
        case 'showSession': {
          restoreStashedDraft(m.id);
          if (m.detach) { setLinkTarget(makeSessionLinkTarget(m.id, m, () => ++linkSeq.current)); detachBranch(m.id, true); }
          else selectSession(m.id, m);
          setView('chat');
          break;
        }
        case 'addSelection': {
          const draft = selectionDraft(m.selection, cwdRef.current);
          setView('chat');
          updateMainComposer(d => (d.some(x => sameRange(x, draft)) ? d : [...d, draft]), true);
          break;
        }
      }
      // Even a same-value dispatch after a session commit can run App again on the next chunk.
      if (previousCatchUp !== views.catchingUp) {
        setCatchingUp(views.catchingUp);
        if (previousCatchUp && pendingRef.current === previousCatchUp) setPending(undefined);
      }
    };
    window.addEventListener('message', onMsg);
    post({ type: 'ready', patches: true, listPatches: true, textAppends: true, window: true, subagentPatches: true });
    // The intro's agent row: the shell looks on PATH itself, there being no engine yet
    if (firstRun?.home !== undefined && desktop) post({ type: 'detectAgents' });
    // The shell routes "Add to Chat" to the chat used last; a click into an already visible view changes no visibility it could see
    const onFocus = () => post({ type: 'viewFocus' });
    window.addEventListener('focus', onFocus);
    return () => { window.removeEventListener('message', onMsg); window.removeEventListener('focus', onFocus); earlierRequests.clear(); };
  }, [selectSession, detachBranch, earlierRequests, setPending]);

  // Observed transcripts belong to the session they streamed from
  const sessionId = session?.id;
  useLayoutEffect(() => {
    subagentObserver.reset();
  }, [sessionId, subagentObserver]);

  // The model lists of an agent page come from the configOptions of its latest session (the built-in agent's from its
  // settings, pushed again on every save). The personas' CLIs are asked for wherever the view is: the subagents page
  // picks their models, and the composer's summon menu names them (a cached read in the engine, no CLI is started).
  // Each visit to the settings asks once more, so a list a newer session changed does not stay as first read
  // Requests in flight are not sent twice while another agent's reply re-runs the effect
  const personaAgents = useMemo(() => [...new Set(settings?.subagents.map(p => p.agent))].sort().join('\n'), [settings?.subagents]);
  const [askedThisVisit] = useState(() => new Set<string>());
  useEffect(() => {
    const visiting = view === 'settings';
    if (!visiting) askedThisVisit.clear();
    const wanted = personaAgents ? personaAgents.split('\n') : [];
    if (visiting && page.kind === 'agent') wanted.push(page.id);
    for (const agent of wanted) {
      const current = controls[agent] !== undefined && (!visiting || askedThisVisit.has(agent));
      if (current || controlsAsked.has(agent)) continue;
      controlsAsked.add(agent);
      askedThisVisit.add(agent);
      post({ type: 'controls', agent });
    }
  }, [view, page, controls, personaAgents, askedThisVisit, controlsAsked]);


  // "Run it on this computer" from a session in a folder on an SSH host: update `sshLocalAgents` (or that host's own
  // say, where it keeps the agent on itself), then start a new session in the same folder once the engine's settings
  // and host list say so, since it routes new sessions by them
  const sshLocal = useRef<SshLocalMap>(undefined);
  sshLocal.current = settings?.sshLocalAgents;
  const agentsRef = useRef<AgentInfo[]>([]);
  agentsRef.current = agents;
  const hostSay = (cwd: string) => {
    const alias = parseRemoteFolder(cwd)?.alias;
    return alias ? { alias, say: getConnections()?.find(c => c.alias === alias)?.localAgents } : undefined;
  };
  // "Use this machine's agent" on a host session updates local-run routing and takes over that session in place with
  // the same id (`takeOverSession` with `local: true`). A blank session only when no session id is present
  type RunHere = { agent: string; cwd: string };
  const startHere = (want: RunHere) => {
    beginSwap();
    post({ type: 'newSession', agent: want.agent, cwd: want.cwd });
  };
  const runHerePending = useRef<RunHere>(undefined);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const tryRunHere = useCallback(() => {
    const want = runHerePending.current;
    const currentSettings = settingsRef.current;
    if (!want || !currentSettings) return;
    const info = agentsRef.current.find(a => a.id === want.agent);
    if (!info || !runsHereOnSsh(info, currentSettings.sshLocalAgents, hostSay(want.cwd)?.say)) return;
    runHerePending.current = undefined;
    startHere(want);
  }, []);
  useEffect(() => { tryRunHere(); }, [settings, agents, tryRunHere]);
  // Listen imperatively to connection updates so periodic SSH RTT pings never re-render the root App tree.
  useEffect(() => subscribeConnections(tryRunHere), [tryRunHere]);

  // A new engine must get a fresh observe even if the inspector stays open on exactly the same node.
  const epoch = observationEpoch.current;
  const observeSubagent = useCallback((sessionId: string, subagentId: string, options?: { settled?: boolean }) => {
    if (epoch !== observationEpoch.current) return;
    subagentObserver.observe(sessionId, subagentId, options);
  }, [epoch, subagentObserver]);
  const unobserveSubagent = useCallback((sessionId: string, subagentId: string, options?: { settled?: boolean }) => {
    subagentObserver.unobserve(sessionId, subagentId, options);
  }, [subagentObserver]);
  const on = useMemo<ShellHandlers>(() => ({
    editTurn,
    send: (text, attachments, steer) => post({ type: 'send', sessionId: activeId.current, text, ...(attachments.length ? { attachments } : {}), ...(steer ? { steer } : {}) }),
    searchFiles,
    searchSessions,
    findSessions,
    diffSource,
    stop: () => post({ type: 'stop', sessionId: activeId.current }),
    permission: (sessionId, blockId, optionId) => post({ type: 'permission', sessionId, blockId, optionId }),
    answer: (sessionId, blockId, answers, skip, images) => post({ type: 'answer', sessionId, blockId, answers, ...(skip ? { skip } : {}), ...(images ? { images } : {}) }),
    buildPlan: (sessionId, planId, model, optionId) => post({ type: 'buildPlan', sessionId, planId, model, optionId }),
    openPlan: (sessionId, planId) => post({ type: 'openPlan', sessionId, planId }),
    openFile: (sessionId, path, line, reveal) => post({ type: 'openFile', sessionId, path, ...(line !== undefined ? { line } : {}), ...(reveal ? { reveal } : {}) }),
    openDefaultApp: init?.openDefaultApp ? (sessionId, path) => post({ type: 'openFile', sessionId, path, defaultApp: true }) : undefined,
    downloadFile: (sessionId, path) => post({ type: 'openFile', sessionId, path, download: true }),
    imageBlob,
    openBlob: (sessionId, name) => post({ type: 'openBlob', sessionId, name }),
    setMode: id => post({ type: 'setMode', sessionId: activeId.current, id }),
    setConfig: (configId, value, also) => post({ type: 'setConfig', sessionId: activeId.current, configId, value, ...(also && Object.keys(also).length ? { also } : {}) }),
    selectSession,
    newSession: (agent, category, cwd, chat) => {
      beginSwap();
      post({ type: 'newSession', ...(agent ? { agent } : {}), ...(category ? { category } : {}), ...(cwd ? { cwd } : {}), ...(chat ? { chat } : {}) });
    },
    renameSession: (id, title) => post({ type: 'renameSession', id, title }),
    suggestSessionTitle,
    deleteSession,
    restoreSession: id => post({ type: 'restoreSession', id }),
    pinSession: (id, pinned) => post({ type: 'pinSession', id, pinned }),
    archiveSession: (id, archived) => post({ type: 'archiveSession', id, archived }),
    setSessionUnread: (id, unread) => post({ type: 'setSessionUnread', id, unread }),
    moveSession: (id, to) => post({ type: 'moveSession', id, ...to }),
    setSessionCategory: (id, category) => post({ type: 'setSessionCategory', id, category }),
    categoryOp: (op, file) => post({ type: 'categoryOp', ...op, ...(file ? { file } : {}) }),
    markAllRead: () => post({ type: 'markAllRead' }),
    selectAccount: id => post({ type: 'selectAccount', sessionId: activeId.current, id }),
    addAccount: (agent, via) => post({ type: 'addAccount', sessionId: activeId.current, agent, via }),
    // To this page's own engine, which binds the viewer's current session once the key is stored
    addAccountKey: (agent, key) => post({ type: 'addAccountKey', agent, key }),
    removeAccount: id => post({ type: 'removeAccount', sessionId: activeId.current, id }),
    refreshQuota: (agent, manual) => post({ type: 'refreshQuota', sessionId: activeId.current, agent, ...(manual ? { manual: true } : {}) }),
    unlockCredentials: agent => post({ type: 'unlockCredentials', sessionId: activeId.current, agent }),
    runHere: (agent, cwd, sessionId) => {
      const info = agentsRef.current.find(a => a.id === agent) ?? { id: agent };
      const host = hostSay(cwd);
      const alreadyLocal = runsHereOnSsh(info, sshLocal.current, host?.say);
      if (!alreadyLocal) {
        // A host that keeps this agent on itself outranks the agent's own setting: its say is the one to change, and
        // the agent's setting stays as it is for every other host
        if (host?.say && Object.hasOwn(host.say, agent)) connectionOp({ op: 'setLocalAgent', alias: host.alias, agent, on: true });
        else post({ type: 'setSetting', key: 'sshLocalAgents', value: setSshLocal(sshLocal.current, info, true) });
      }
      if (sessionId) {
        post({ type: 'takeOverSession', sessionId, local: true });
        return;
      }
      if (alreadyLocal) {
        startHere({ agent, cwd });
        return;
      }
      runHerePending.current = { agent, cwd };
    },
    takeOverLocal: id => post({ type: 'takeOverSession', sessionId: id, local: true }),
    compact: () => post({ type: 'compact', sessionId: activeId.current }),
    login: methodId => post({ type: 'login', sessionId: activeId.current, methodId }),
    installAgent: (agent, installNode) => post({ type: 'installAgent', sessionId: activeId.current, agent, ...(installNode ? { installNode: true } : {}) }),
    cancelInstall: agent => post({ type: 'cancelInstall', sessionId: activeId.current, agent }),
    installInTerminal: agent => post({ type: 'installInTerminal', sessionId: activeId.current, agent }),
    retry: () => post({ type: 'retry', sessionId: activeId.current }),
    retryTurn: () => post({ type: 'retryTurn', sessionId: activeId.current }),
    takeOver: () => post({ type: 'takeOverSession', sessionId: activeId.current }),
    dequeue: (sessionId, id) => post({ type: 'dequeue', sessionId, id }),
    sendQueued: (sessionId, id) => post({ type: 'sendQueued', sessionId, id }),
    steerQueued: (sessionId, id) => post({ type: 'steerQueued', sessionId, id }),
    editQueued: (sessionId, id, text, retainedAttachments, attachments) => post({ type: 'editQueued', sessionId, id, text, retainedAttachments, attachments }),
    forkSession: (sessionId, turnIndex, agent, branch) => post({ type: 'forkSession', sessionId, ...(turnIndex !== undefined ? { turnIndex } : {}), ...(agent ? { agent } : {}), ...(branch ? { branch: true } : {}) }),
    detachBranch,
    exportSession: (id, format) => post({ type: 'exportSession', id, format }),
    sessionMarkdown,
    openInEditor: sessionId => post({ type: 'openInEditor', sessionId }),
    listNativeSessions: agent => { setNativeSessions({ agent, loading: true, sessions: [] }); post({ type: 'listNativeSessions', agent }); },
    importNativeSession: (agent, s) => post({ type: 'importNativeSession', agent, sessionId: s.sessionId, cwd: s.cwd, title: s.title, updatedAt: s.updatedAt }),
    observeSubagent,
    unobserveSubagent,
    cancelSubagent: (sessionId, subagentId) => post({ type: 'cancelSubagent', sessionId, subagentId }),
    stopAsyncTask: (sessionId, taskId) => post({ type: 'stopAsyncTask', sessionId, taskId }),
    stopCommand: (sessionId, toolCallId, subagentId) => post({ type: 'stopCommand', sessionId, toolCallId, ...(subagentId !== undefined ? { subagentId } : {}) }),
    goal: (sessionId, action, objective) => post({ type: 'goal', sessionId, action, ...(objective !== undefined ? { objective } : {}) }),
    // A directory's openPath reveals it in the OS file manager (every shell has revealInOS); `reveal` does so for a file too
    revealPath: (path, reveal) => post({ type: 'openPath', path, ...(reveal ? { reveal } : {}) }),
    openExternal: url => post({ type: 'openExternal', url }),
    pickFolder: desktop ? () => new Promise<string | undefined>(resolve => {
      folderPick.current?.(undefined);
      folderPick.current = resolve;
      post({ type: 'pickFolder' });
    }) : undefined,
  }), [observeSubagent, unobserveSubagent, beginSwap, selectSession, detachBranch, init?.openDefaultApp]);

  const [probedThisVisit] = useState(() => new Set<string>());
  const [probedLive] = useState(() => new Set<string>());
  const clearProbed = useCallback(() => { probedThisVisit.clear(); probedLive.clear(); }, [probedThisVisit, probedLive]);

  const settingsOn = useMemo<SettingsHandlers>(() => ({
    setSetting: (key, value) => {
      if (key === 'panelScope') panel.setScope(value as PanelScope);
      if (key === 'panelFiles') panel.setModules({ files: value as boolean });
      if (key === 'panelTerminal') panel.setModules({ terminal: value as boolean });
      if (key === 'panelBrowser') panel.setModules({ browser: value as boolean });
      if (key === 'keybindings') setActiveKeybindings(value as SettingsView['keybindings']);
      if (key === 'imageRendering') syncImageRendering(value as SettingsView['imageRendering']);
      setSettings(s => (s ? { ...s, [key]: value } : s));
      post({ type: 'setSetting', key, value });
    },
    saveSubagents: (base, personas) => post({ type: 'setSetting', key: 'subagents', value: { base, personas } }),
    saveSubagentGroups: (base, groups) => post({ type: 'setSetting', key: 'subagents', value: { baseGroups: base, groups } }),
    setAppearance: (axis, value) => post({ type: 'setAppearance', axis, value }),
    openPath: (path, reveal) => post({ type: 'openPath', path, ...(reveal ? { reveal } : {}) }),
    // Drop the cached copy first so the page shows the scanning shimmer until the reply lands
    refreshInventory: agent => { setInventories(inv => { const { [agent]: _drop, ...rest } = inv; return rest; }); post({ type: 'inventory', agent }); },
    // The refresh button keeps the cached page visible: the file scan answers first, the probe process (a cold CLI start) replaces
    // controls and then inventory again with the live version; quotas refresh alongside. A second click while probing is ignored
    refreshAgent: agent => {
      if (refreshingRef.current.has(agent)) return;
      setRefreshing(r => new Set(r).add(agent));
      post({ type: 'inventory', agent });
      post({ type: 'controls', agent, fresh: true });
      post({ type: 'refreshQuota', agent });
    },
    selectAccount: id => { clearProbed(); post({ type: 'selectAccount', id }); },
    addAccount: agent => { clearProbed(); post({ type: 'addAccount', agent, via: 'auto' }); },
    addAccountKey: (agent, key) => { clearProbed(); post({ type: 'addAccountKey', agent, key }); },
    removeAccount: id => { clearProbed(); post({ type: 'removeAccount', id }); },
    refreshQuota: (agent, manual) => post({ type: 'refreshQuota', agent, ...(manual ? { manual: true } : {}) }),
    unlockCredentials: agent => post({ type: 'unlockCredentials', agent }),
    installAgent: (agent, installNode) => post({ type: 'installAgent', agent, ...(installNode ? { installNode: true } : {}) }),
    cancelInstall: agent => post({ type: 'cancelInstall', agent }),
    installInTerminal: agent => post({ type: 'installInTerminal', agent }),
    setAgentBinary: (agent, path) => post({ type: 'setAgentBinary', agent, ...(path ? { path } : {}) }),
    pickFile: desktop ? () => new Promise<string | undefined>(resolve => {
      filePick.current?.(undefined);
      filePick.current = resolve;
      post({ type: 'pickFile' });
    }) : undefined,
    openExternal: url => post({ type: 'openExternal', url }),
    shared: () => post({ type: 'shared' }),
    sharedAction: action => post({ type: 'sharedAction', action }),
    storage: (detail, fresh) => post({ type: 'storage', detail, fresh }),
    storageAction: (action, detail) => post({ type: 'storageAction', action, detail }),
    usage: () => post({ type: 'usage' }),
    // Reopening settings while a write is pending uses the cached draft, not a read that could overtake its reply.
    providers: () => providerWrites.refresh(),
    providerAction: (action, optimistic) => {
      providerWrites.push(action, optimistic);
      const { drafts, picks } = providerWrites;
      setProviders(s => s && ({ ...s, drafts, picks }));
    },
    providerProbe: (id, probe) => post({ type: 'providerProbe', id, probe }),
  }), [clearProbed]);

  // An open agent or persona dialog probes an empty model list once per visit, and refreshes a cached disk snapshot once per window.
  const personaAgent = page.kind === 'subagents' && page.persona ? settings?.subagents.find(p => p.id === page.persona)?.agent : undefined;
  useEffect(() => {
    if (view !== 'settings') { probedThisVisit.clear(); return; }
    const id = page.kind === 'agent' ? page.id : personaAgent;
    if (!id || id === 'acpira' || controls[id] === undefined) return;
    const empty = controls[id]!.length === 0;
    const info = agents.find(a => a.id === id);
    if (!info || info.disabled || info.available === false || (empty ? probedThisVisit.has(id) : probedLive.has(id))) return;
    probedThisVisit.add(id); probedLive.add(id);
    if (empty && page.kind === 'agent') settingsOn.refreshAgent(id); else post({ type: 'controls', agent: id, fresh: true });
  }, [view, page, personaAgent, controls, agents, settingsOn, probedThisVisit, probedLive]);

  const openSettings = useCallback((target?: SettingsPage) => {
    void loadSettingsShell();
    if (target) setPage(target);
    setView('settings');
  }, []);

  // Settings' interface tour: the desktop plays it here over the sample session and comes back to the chat; VS Code opens
  // a tab of its own for it (opensTour), the sidebar being too narrow
  const startTour = useCallback(() => {
    if (!desktop) { post({ type: 'openTour' }); return; }
    setView('chat');
    setWelcome({ mode: 'replay', ended: false });
  }, []);

  // Desktop: the gear menu's theme, language, layout and panel-scope switches write the same settings the settings page does
  const quickTheme = settings?.theme, quickLanguage = settings?.language, quickLayout = settings?.desktopLayout, quickScope = settings?.panelScope;
  const quickFiles = settings?.panelFiles, quickTerminal = settings?.panelTerminal, quickBrowser = settings?.panelBrowser;
  const quickSettings = useMemo<QuickSettings | undefined>(() => desktop && quickTheme && quickLanguage
    ? {
        theme: quickTheme,
        language: quickLanguage,
        layout: quickLayout ?? 'chat',
        panelScope: quickScope ?? 'project',
        panelFiles: quickFiles !== false,
        anyPanelModule: quickFiles !== false || quickTerminal !== false || quickBrowser !== false,
        set: (key, value) => {
          if (key === 'panelScope') panel.setScope(value as PanelScope);
          setSettings(s => (s ? { ...s, [key]: value } : s));
          post({ type: 'setSetting', key, value });
        },
      }
    : undefined, [quickTheme, quickLanguage, quickLayout, quickScope, quickFiles, quickTerminal, quickBrowser]);

  const agent = session?.remoteAuth?.agent ?? agents.find(a => a.id === session?.agent) ?? agents[0];
  const agentId = agent?.id;
  const remoteAuth = session?.remoteAuth;
  // Memoized before early returns so hidden <Shell> skips re-rendering while Settings state changes.
  const shellAccountAction = useMemo(
    () => (remoteAuth ? remoteAuth.action : agentId ? accountActions.find(action => action.agent === agentId) : undefined),
    [remoteAuth, accountActions, agentId],
  );
  const shellAgentInstall = useMemo(
    () => (remoteAuth ? remoteAuth.install : agentId ? agentInstalls.find(install => install.agent === agentId) : undefined),
    [remoteAuth, agentInstalls, agentId],
  );
  const shellInstallingAgent = useMemo(() => {
    if (remoteAuth || !agentId) return undefined;
    const other = agentInstalls.find(i => i.status === 'running' && i.agent !== agentId);
    return other ? (agents.find(a => a.id === other.agent)?.name ?? other.agent) : undefined;
  }, [remoteAuth, agentInstalls, agents, agentId]);

  cwdRef.current = session?.cwd ?? init?.cwd ?? '';
  // The first-run flow / tour layer sits beside whatever shell is under it (the second child below, in every branch),
  // so it outlives the swap from the sample shell to the real one. Folder consent waits for init; the intro and tour
  // without consent finish only on the user's action, even when init arrives behind them
  const ready = !!init && !!settings;
  const hasAgent = !!agent;
  // Open a side chat docked back from a standalone desktop window once its parent session finishes loading.
  useEffect(() => {
    const req = pendingDockSideRef.current;
    if (!req || !ready || !hasAgent || sessionId !== req.parentId || catchingUp === sessionId) return;
    pendingDockSideRef.current = undefined;
    if (!remoteAuth || remoteAuth.sideChat) sideChats.open(req.parentId, req.sessionId, undefined, req.dock);
  }, [ready, hasAgent, sessionId, catchingUp, remoteAuth]);
  const layer = welcome && (
    <LocaleContext.Provider value={locale}>
      <Suspense fallback={null}>
        <Welcome mode={welcome.mode} scope={sampleScope} home={firstRun?.home ?? ''}
          agents={detected ?? (ready ? agents.filter(a => a.available && a.id !== 'acpira') : undefined)} error={firstRunError}
          closing={welcome.mode === 'replay' ? welcome.ended : ready} appearance={appearance} theme={theme} look={look}
          onCreate={() => { setFirstRunError(undefined); post({ type: 'createDataHome' }); }}
          onEnd={() => { setWelcome(w => w && { ...w, ended: true }); if (tourPage || desktop) post({ type: 'tourDone' }); }}
          onGone={() => setWelcome(undefined)} />
      </Suspense>
    </LocaleContext.Provider>
  );
  // VS Code's tour tab only ever shows the sample; elsewhere it gives way once a replay ended or the engine is in
  if (welcome && (tourPage || (welcome.mode === 'replay' ? !welcome.ended : !ready))) {
    const host = init?.host ?? (window.__acpira?.host === 'sidebar' ? 'sidebar' : 'editor');
    return <>
      <LocaleContext.Provider value={locale}><Suspense fallback={null}><SampleShell appearance={appearance} theme={theme} settings={settings} host={host} desktop={desktop} locale={locale} /></Suspense></LocaleContext.Provider>
      {layer}
    </>;
  }
  if (!init || !settings || !agent) return <>{null}{layer}</>;
  // A locale change re-renders in place: t() reads module state, and what memo or a cache would keep (rows, joined
  // names) reads the locale from LocaleContext. Remounting on key={locale} replayed every mount animation, closed open
  // menus and reset scroll positions, which read as the window blinking
  // The skin's backdrop, first in both branches below so React keeps it across the swap (plugins/SkinBackdrop.tsx)
  const backdrop = <SectionBoundary name="skin-backdrop" silent><SkinBackdrop paused={view === 'settings'} motion={appearance.motion} /></SectionBoundary>;
  if (standaloneSide) {
    return <>
      {backdrop}
      <LocaleContext.Provider value={locale}>
        <Suspense fallback={null}>
          <StandaloneSideShell
            appearance={appearance} theme={theme} look={look} agent={agent} agents={remoteAuth?.agents ?? agents}
            accounts={session?.remoteAuth?.accounts ?? accounts} accountId={session?.accountId} hidden={hidden}
            title={session?.title ?? t('session.untitled')} status={sessionAccess(session).status}
            error={session?.error} errorNote={session?.errorNote} authMethods={session?.authMethods}
            turns={session?.turns ?? EMPTY_TURNS} earlier={session?.earlier} running={session?.running ?? false}
            queued={session?.queued} canStopCommands={session?.canStopCommands} forkedFrom={session?.forkedFrom}
            controls={session?.controls ?? EMPTY_CONTROLS} commands={session?.commands}
            steerQueued={settings.steerQueued && !!session?.canSteer} sideHandoffMode={settings.sideHandoffMode} personas={personas}
            activeSessionId={session?.id} sessions={sessions} cwd={session?.cwd} blobBase={init.blobBase}
            subagents={session?.subagents} on={on} session={session} post={post} handoffResult={standaloneHandoffResult}
          />
        </Suspense>
      </LocaleContext.Provider>
    </>;
  }
  return <>
    {backdrop}
    <LocaleContext.Provider value={locale}>
    {view === 'settings' && (
      <SectionBoundary name="settings" resetKey={view} centered theme={theme} action={{ label: safeT('common.back', 'Back'), onClick: () => setView('chat') }}>
        <Suspense fallback={null}>
          <SettingsShell
            appearance={appearance} theme={theme} look={look} host={init.host} locale={locale}
            settings={settings} agents={agents} accounts={accounts} installs={agentInstalls}
            accountActions={accountActions} inventories={inventories} shared={shared} providers={providers}
            storage={storage} usage={usageView} chats={init.chats} projects={categories?.projects}
            controls={controls} modelShapes={modelShapes} refreshing={refreshing}
            env={{ home: init.home, cwd: session?.cwd ?? init.cwd }}
            page={page} onPage={setPage} onBack={() => setView('chat')}
            desktop={desktop} on={settingsOn} onTour={desktop || window.__acpira?.opensTour ? startTour : undefined}
          />
        </Suspense>
      </SectionBoundary>
    )}
    <Shell
      viewHidden={view === 'settings'}
      fromSettings={fromSettings}
      quickSettings={quickSettings}
      appearance={appearance}
      theme={theme}
      look={look}
      host={init.host}
      agent={agent}
      agents={agents}
      accounts={session?.remoteAuth?.accounts ?? accounts}
      accountId={session?.accountId}
      accountAction={shellAccountAction}
      agentInstall={shellAgentInstall}
      installingAgent={shellInstallingAgent}
      remoteAuth={!!session?.remoteAuth}
      remoteSideChat={session?.remoteAuth?.sideChat}
      {...sessionAccess(session)}
      hostAgents={session?.remoteAuth?.agents}
      hidden={hidden}
      title={session?.title ?? t('session.untitled')}
      error={session?.error}
      errorNote={session?.errorNote}
      authMethods={session?.authMethods}
      turns={session?.turns ?? EMPTY_TURNS}
      earlier={session?.earlier}
      onLoadEarlier={loadEarlier}
      beforePrepend={beforePrepend}
      running={session?.running ?? false}
      sideChats={sideChats} sideHandoffs={session?.sideHandoffs}
      queued={session?.queued}
      goal={session?.goal}
      goalActions={session?.goalActions}
      canStopCommands={session?.canStopCommands}
      forkedFrom={session?.forkedFrom}
      controls={session?.controls ?? EMPTY_CONTROLS}
      modelShapes={session?.modelShapes}
      sidekickShapes={session?.sidekickShapes}
      modelMemory={session?.modelMemory}
      usage={session?.usage}
      commands={session?.commands}
      compactAt={settings.autoCompact && settings.compactAtTokens > 0 ? settings.compactAtTokens : undefined}
      shareEditorSelection={settings.shareEditorSelection}
      steerQueued={settings.steerQueued && !!session?.canSteer} sideHandoffMode={settings.sideHandoffMode}
      sshLocalAgents={settings.sshLocalAgents}
      personas={personas}
      sessions={draftSwap.sessions}
      categories={categories}
      activeSessionId={session?.id} pendingSessionId={pending ?? draftSwap.activeId}
      cwd={session?.cwd} workspace={init.cwd} sessionScope={settings.sessionScope}
      nativeSessions={nativeSessions} blobBase={init.blobBase}
      subagents={session?.subagents} subagentStore={subagentStore}
      on={on}
      replayKey={session?.id}
      catchingUp={!!session && catchingUp === session.id}
      onOpenSettings={openSettings}
      desktop={desktop}
      noProject={desktop && noProject}
      home={init.home}
      chats={init.chats}
      pluginView={session?.pluginView}
      linkTarget={linkTarget}
    />
    </LocaleContext.Provider>
    {layer}
  </>;
}
