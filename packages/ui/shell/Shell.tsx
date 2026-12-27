import { lazy, memo, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ComponentProps, type ReactNode } from 'react';
import { Archive, Check, CircleAlert, Folder, Network, Paperclip, Settings2, X } from 'lucide-react';
import type { AgentId, ConfigControl, FailureAction, GoalAction, QuestionBlock, SessionSummary } from '@acpira/shared/transcript';
import type { SubagentSummary } from '@acpira/shared/subagents';
import type { AddAccountVia } from '@acpira/shared/protocol';
import { isPluginViewId } from '@acpira/shared/plugins';
import { AppearanceContext, appearanceDataAttrs } from '../appearance';
import { lookAttrs, ThemeContext } from '../look';
import { t, useLocale } from '../i18n';
import { ShellLayerContext } from '../ui/Popover';
import { useStableList } from '../ui/useStableList';
import { cn } from '../ui/cn';
import { agentUpdates } from '../ui/UpdateDot';
import { DockStack } from '../ui/DockStack';
import { Chip, IconButton } from '../ui/Button';
import { safeT, SectionBoundary } from '../ui/SectionBoundary';
import { Header } from '../chat/Header';
import { SessionList, projectName } from '../chat/SessionList';
import { isChatFolder } from '../chat/sessionTree';
import { HistoryComposerContext, HistoryContext } from '../chat/HistoryMessage';
import { SideSourceContext } from '../chat/side/Receipt';
import { useSideChat } from './useSideChat';
import { QuoteToolbar } from '../chat/QuoteToolbar';
import { Composer } from '../chat/Composer';
import { ConnectingNotice, Notice, WatchStatus } from '../chat/Notice';
import { Toast } from '../ui/Toast';
import { writeClipboardLater } from '../ui/useCopied';
import { sessionLink, type SessionLocator } from '@acpira/shared/sessionLinks';
import { sessionLinkBase } from '../chat/sessionLinkBase';
import { Alert, isShortStop } from '../chat/Alert';
import { Questions } from '../chat/Questions';
import { questionDraftKey } from '../chat/questionDraft';
import { PlanBar } from '../chat/PlanBar';
import { PlanDocumentContext } from '../chat/PlanDocument';
import { Queue, useQueueHandlers } from '../chat/Queue';
import { composerControls } from '@acpira/shared/composerControls';
import { modelBrand, optionBrand, parseFusionName } from '@acpira/shared/models';
import { agentsForFolder, launchable, pickFolderAgent } from '@acpira/shared/agentOrder';
import { canRunHere, parseRemoteFolder, sshLocalAgents, type ConnectionView } from '@acpira/shared/remote';
import { useHostAgentChoicesKey } from '../remote/api';
import { RemoteFolderDialog } from '../remote/RemoteFolderDialog';
import { ProjectDialog } from '../chat/ProjectDialog';
import { DesktopContext, desktopOS, desktopShell, pageCaption, postWindowControl, useShellToasts } from '../desktop';
import { focusMainComposer, moveDraft } from '../chat/useComposerDraft';
import { ChatFind, type ThreadSearchBridge } from '../chat/ChatFind';
import { SessionFindDialog, type SessionFindDraft } from '../chat/SessionFindDialog';
import { QuickOpen } from '../panel/QuickOpen';
import { ProjectPick, StartPicker, usePresence } from '../chat/StartPage';
import { AppMenu, NoProject, ShellToastItems, ShellToasts, TitleRow, TitleSpace, useSessionHistory } from './DesktopFrame';
import type { ShellHandlers } from '../chat/shellHandlers';
export type { ShellHandlers };
import { Lightbox } from '../markdown/Lightbox';
import { OpenToolFileContext, AsyncTaskStopContext, CommandStopContext, BlobUrlContext, WidgetPromptContext, DiffSourceContext, FileStagerContext, OpenBlobContext, OpenSessionContext, SessionTitleContext, SkillDescriptionContext, ToolFileActionsContext } from '../markdown/fileLinks';
import { skillDescriptions } from '../chat/slashCommands';
import { PromptMarksContext } from '../chat/Turns';
import { TurnActionsContext } from '../chat/TurnActions';
import { InspectorSplitter } from '../chat/subagents/InspectorSplitter';
import { SubagentInspector } from '../chat/subagents/SubagentInspector';
import { panel, panelState } from '../panel/store';
import { terminalView } from '../panel/terminals';
import { useChatPanel } from '../panel/chat';
import type { SubagentGraph } from '../chat/subagents/SubagentGraph';
import { SidekickModelsContext, isSidekick, type SidekickModels } from '../chat/subagents/SidekickRelay';
import { SidekickInlineContext, SubagentTranscriptStore, type SidekickInlineEnv } from '../chat/subagents/sidekickInlineContext';
import { breadcrumb, subagentTitle } from '../chat/subagents/subagentState';
import { ComposerAbove } from '../plugins/ComposerAbove';
import { PluginViewGate } from '../plugins/PluginViewGate';
import { backdropsShown, setBackdropCovered, useSkin } from '../plugins/skin';
import { SessionRail, SlotPieces } from '../plugins/Pieces';
import { hasForkableTurn, Thread } from './Thread';
import { hasLiveBranchRoot } from '../chat/forkBranches';
import { projectOf as projectOfMeta } from '../chat/sessionTree';
import { useShellKeys } from './useShellKeys';
import { useFolderDrop } from './useFolderDrop';
import { useFileStager } from './fileStager';
import { paneWidthStyle } from './useInspectorDock';
import { useObservedSubagent } from './useObservedSubagent';
import { useShellLayout, chatWidthStyle, sideWidthStyle } from './useShellLayout';
import { loadFilesLayout, loadFileViewer, loadToolPanel, useShellFiles } from './useShellFiles';
import { useShellComposer } from './useShellComposer';
import { useShellTranscript } from './useShellTranscript';
import { useShellSharing } from './useShellSharing';
import type { ShellProps } from './ShellProps';
export type { ShellProps };

// A toast: text plus an optional undo; each dismisses itself, several can stack (an attachment notice must not take the undo of a deletion with it)
interface ToastState {
  key: string;
  text: string;
  icon?: ReactNode;
  undo?: () => void;
  ttl?: number;
}

const EMPTY_SUBAGENTS: SubagentSummary[] = [];
const EMPTY_SESSIONS: SessionSummary[] = [];
// Panels, the graph and modals split out of the chat chunk. The inspector shares the thread's renderers
// and opens in the click commit: even a preloaded dynamic import would suspend on the first open.
const loadSubagentGraph = () => import('../chat/subagents/SubagentGraph');
// Kick off the desktop panel chunk at module init so it loads in parallel with engine init (no 1-frame suspense flash).
if (desktopShell()) void loadToolPanel();

const LazyToolPanelDock = lazy(() => loadToolPanel().then(m => ({ default: m.ToolPanelDock })));
const LazyFilesLayout = lazy(() => loadFilesLayout().then(m => ({ default: m.FilesLayout })));
const LazySubagentGraph = lazy(() => loadSubagentGraph().then(m => ({ default: m.SubagentGraph })));
const LazySharePreviewDialog = lazy(() => import('../chat/SharePreview').then(m => ({ default: m.SharePreviewDialog })));

// Same value semantics as SidekickRelay's useSidekickModels, memoized on [options, agent] so stream pushes skip scanning controls.
function useMemoSidekickModels(options: ConfigControl[], agent?: string): SidekickModels {
  const prev = useRef<{ key: string; value: SidekickModels } | undefined>(undefined);
  return useMemo(() => {
    const { models, sidekick } = composerControls(options);
    const control = models[0];
    const picked = control?.options.find(o => o.id === control.value);
    const pair = picked && parseFusionName(picked.name)?.lead;
    const lead = pair ? { name: pair, brand: modelBrand(pair, undefined, agent) } : picked ? { name: picked.name, brand: optionBrand(picked, agent) } : undefined;
    const list = sidekick[0]?.options ?? [];
    const key = [agent, lead?.name, lead?.brand, ...list.flatMap(o => [o.id, o.name])].join('\u0000');
    if (prev.current && prev.current.key === key) return prev.current.value;
    const value: SidekickModels = { lead, names: new Map(list.map(o => [o.id, o.name])), agent };
    prev.current = { key, value };
    return value;
  }, [options, agent]);
}

// Memoized wrappers keep chrome/dialog subtrees out of streaming commits while subscribing to locale switches.
const MemoTitleRow = memo(function MemoTitleRow(props: ComponentProps<typeof TitleRow>) {
  useLocale();
  return <TitleRow {...props} />;
});
const MemoSubagentGraph = memo(function MemoSubagentGraph(props: ComponentProps<typeof SubagentGraph>) {
  useLocale();
  return <LazySubagentGraph {...props} />;
});
const MemoNotice = memo(function MemoNotice(props: ComponentProps<typeof Notice>) {
  useLocale();
  return <Notice {...props} />;
});
const MemoQueue = memo(function MemoQueue(props: ComponentProps<typeof Queue>) {
  useLocale();
  return <Queue {...props} />;
});

const GraphEntry = memo(function GraphEntry({ helpers, graphOpen, openGraph }: { helpers: number; graphOpen: boolean; openGraph: () => void }) {
  useLocale();
  return (
    <Chip narrow="icon" caret={false} className="shrink-0" icon={<Network strokeWidth={1.5} />}
      aria-label={`${t('subagents.graph')} · ${t('subagents.entry', { n: helpers })}`}
      title={`${t('subagents.graph')} · ${t('subagents.entry', { n: helpers })}`}
      aria-haspopup="dialog" aria-expanded={graphOpen} onClick={openGraph}>
      {t('subagents.entry', { n: helpers })}
    </Chip>
  );
});

function openQuickFile(path: string, filePanelRoot?: string, openToolFile?: (path: string) => void) {
  if (filePanelRoot) {
    if (/\.plan\.md$/i.test(path)) {
      void loadFileViewer().then(m => { m.preferMarkdownPreview(); panel.openFile(filePanelRoot, path); });
    } else {
      panel.openFile(filePanelRoot, path);
    }
  } else if (openToolFile) {
    openToolFile(path);
  }
}

// Chat and optional session column share one webview. Width determines docking in both host surfaces.
export const Shell = memo(function Shell(p: ShellProps) {
  const { appearance: a, on } = p;
  const turnOffset = p.earlier?.turns ?? 0;
  const wide = p.host === 'editor';
  const { shown: skin, leaving: leavingSkin } = useSkin();
  const [editing, setEditing] = useState<{ sessionId: string; index: number; turnId?: string }>();
  useEffect(() => setEditing(undefined), [p.activeSessionId]);
  const [inspect, setInspect] = useState<{ sessionId?: string; id: string }>();
  const [graphOpen, setGraphOpen] = useState(false);
  useEffect(() => setGraphOpen(false), [p.activeSessionId]);
  useEffect(() => setInspect(undefined), [p.activeSessionId]);
  // A summoned thread is one conversation: whichever round's row was clicked, the inspector shows its newest round,
  // whose transcript carries every earlier round, and follows a round started while it is open
  const inspectNode = useMemo(() => {
    if (inspect === undefined || inspect.sessionId !== p.activeSessionId) return undefined;
    const picked = p.subagents?.find(n => n.id === inspect.id);
    const thread = picked?.harness?.thread;
    if (thread === undefined) return picked;
    return p.subagents!.reduce((latest, n) => n.harness?.thread === thread && n.harness.round > latest.harness!.round ? n : latest, picked!);
  }, [inspect, p.subagents, p.activeSessionId]);
  useObservedSubagent(p.activeSessionId, inspectNode?.id, on);
  // Per-key transcript store: uses App's direct store when present, or a local synced store for LAB previews
  const [fallbackSubagentStore] = useState(() => new SubagentTranscriptStore());
  const subagentStore = p.subagentStore ?? fallbackSubagentStore;
  useLayoutEffect(() => {
    if (!p.subagentStore) fallbackSubagentStore.sync(p.subagentTranscripts);
  }, [p.subagentStore, fallbackSubagentStore, p.subagentTranscripts]);
  const inspectKey = inspectNode && p.activeSessionId ? `${p.activeSessionId}:${inspectNode.id}` : undefined;
  const subscribeInspect = useCallback((listener: () => void) => (
    inspectKey ? subagentStore.subscribe(inspectKey, listener) : () => {}
  ), [subagentStore, inspectKey]);
  const getInspectSnapshot = useCallback(() => (
    inspectKey ? subagentStore.get(inspectKey) : undefined
  ), [subagentStore, inspectKey]);
  const inspectTranscript = useSyncExternalStore(subscribeInspect, getInspectSnapshot, () => undefined);
  // Summoned helpers (the graph and its entry: sidekick rounds live in the transcript alone) and whether the lead's
  // sidekick holds the baton right now
  const summoned = useMemo(() => p.subagents?.filter(s => !isSidekick(s)) ?? EMPTY_SUBAGENTS, [p.subagents]);
  const helpers = summoned.length;
  const hasSubagents = !!p.subagents?.length;
  // Preload the graph only for a session with children.
  useEffect(() => {
    if (!hasSubagents) return;
    void loadSubagentGraph();
  }, [hasSubagents]);
  const graphMounted = useRef(false);
  if (graphOpen && helpers > 0) graphMounted.current = true;
  // Rounds Acpira summoned work on after the lead's turn ended; the user's stop still cancels them (`cancel_turn`),
  // so the composer keeps its stop while one runs. Native children are left out: their CLI may not take a stop
  const relayLive = !!p.subagents?.some(s => s.harness && s.state === 'running' && !s.cancelRequested);
  const watching = !!p.runDevice && p.status === 'readonly';
  const stoppable = !watching && (p.running || relayLive);
  const sidekickLive = !!p.subagents?.some(s => isSidekick(s) && s.state === 'running');
  const sidekickModels = useMemoSidekickModels(p.controls.options, p.agent.id);
  const {
    root, sessionPanel, mainColumn, inspectorPane, desktop, position, canDock, filesOn, anyPanelModule, files,
    columnHidden, columnMoving, viewActive, explorerHidden, hideColumn, toggleSessions,
    drawerOpen, drawerMoving, openDrawer, closeDrawer, toggleDrawer,
    sideWidth, sideDragBounds, dragSide, commitSide, resetSide, cancelSide, holdTools,
    canDockInspector, paneWidth, paneBounds, dragPane, cancelPane, resetPane, setPreferredPane,
    chatWidth, filesBounds, dragChat, commitChat, resetChat, cancelChat,
    planDock, contentRef, toastRef, threadContent,
  } = useShellLayout(p, inspectNode !== undefined && p.activeSessionId !== undefined);
  // Desktop docking follows the window tier, not the room left after opening another pane.
  // The inspector and the other columns share that room without replacing the main conversation.
  const dockInspector = desktop ? canDock : canDockInspector;
  const overlayInspect = inspectNode !== undefined && !dockInspector;
  // Wide enough: the child docks beside the column. The shell carries it as data-subagent-docked for desktop.css and
  // panel.css: a :has() over the pane's presence kept matching in the desktop app's WKWebView after the pane was
  // removed, which left the header without the pinned panel toggle's room
  const dockedInspect = inspectNode !== undefined && dockInspector && p.activeSessionId !== undefined;
  useEffect(() => { if (inspect !== undefined && inspectNode === undefined) setInspect(undefined); }, [inspect, inspectNode]);
  // Consume each deep-link target once so the user can reopen the subagent overlay freely after the jump finishes
  const dismissedLinkSeq = useRef<number>(undefined);
  useEffect(() => {
    const seq = p.linkTarget?.seq;
    if (seq === undefined || dismissedLinkSeq.current === seq || p.linkTarget?.sessionId !== p.activeSessionId) return;
    dismissedLinkSeq.current = seq;
    setInspect(undefined);
  }, [p.linkTarget, p.activeSessionId]);
  const onInspect = useCallback((id: string) => setInspect({ sessionId: p.activeSessionId, id }), [p.activeSessionId]);
  // Only this request's completion can offer undo: another engine's list change is not a deletion receipt.
  // Refused deletions show the host's error instead. Refused attachments share this stack.
  const [toasts, setToasts] = useState<ToastState[]>([]);
  const [deleting] = useState(() => new Set<string>());
  // The desktop shell's own toasts share the stack (packages/ui/desktop.ts)
  const shellToasts = useShellToasts();
  const dropToast = useCallback((key: string) => setToasts(ts => ts.filter(t => t.key !== key)), []);
  const pushToast = useCallback((t: ToastState) => setToasts(ts => [...ts.filter(x => x.key !== t.key), t]), []);
  useEffect(() => () => deleting.clear(), [deleting]);
  const notice = useCallback((text: string) => pushToast({ key: `n${Date.now()}`, text, icon: <Paperclip className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} /> }), [pushToast]);
  // A copy's confirmation, or why it failed. One toast slot: a fresh key per copy restarts the toast's timer and the
  // previous confirmation goes
  const copied = useCallback((write: Promise<unknown>, text: string) => {
    const show = (toast: Omit<ToastState, 'key'>) => setToasts(ts => [...ts.filter(x => !x.key.startsWith('copy:')), { key: `copy:${Date.now()}`, ...toast }]);
    void write.then(
      () => show({ text, icon: <Check className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} />, ttl: 2000 }),
      (e: unknown) => show({ text: t('session.copyFailed', { detail: e instanceof Error ? e.message : String(e) }), icon: <CircleAlert className="size-icon shrink-0 text-danger" strokeWidth={1.5} /> }),
    );
  }, []);
  // Keep click-time lookups behind refs so background session updates do not recreate handlers passed to SessionList / Header.
  const sessionsRef = useRef(p.sessions);
  sessionsRef.current = p.sessions;
  const cwdRef = useRef(p.cwd);
  cwdRef.current = p.cwd;
  const workspaceRef = useRef(p.workspace);
  workspaceRef.current = p.workspace;
  // A peer session on an SSH host has no terminal on that host's security session (`remote.md`), so only a local session
  // can run the keychain unlock command from here
  const canUnlock = !p.remoteAuth;
  const handlers = useMemo<ShellHandlers>(() => ({
    ...on,
    unlockCredentials: canUnlock ? on.unlockCredentials : undefined,
    deleteSession: async id => {
      if (deleting.has(id)) return false;
      const target = sessionsRef.current.find(s => s.id === id);
      deleting.add(id);
      try {
        const undo = await on.deleteSession(id) === true;
        // An unsent, unlisted session has no saved record to undo. Unmounting also discards the pending toast.
        if (undo && target && deleting.has(id)) {
          const title = target.title || t('session.fallbackTitle');
          pushToast({ key: id, text: t('session.deleted', { title }), undo: () => { on.restoreSession(id); dropToast(id); } });
        }
        return undo;
      } finally {
        deleting.delete(id);
      }
    },
    // Copy transcript exports as pending text so the clipboard write starts inside the click, before the host replies.
    copySession: (id, what) => {
      const cwd = sessionsRef.current.find(s => s.id === id)?.cwd || (id === p.activeSessionId ? cwdRef.current : undefined);
      const write = what === 'link' ? navigator.clipboard.writeText(sessionLink(id, sessionLinkBase()))
        : what === 'cwd' ? (cwd ? navigator.clipboard.writeText(cwd) : Promise.reject(new Error('no working directory')))
        : on.sessionMarkdown ? writeClipboardLater(() => on.sessionMarkdown!(id, what)) : Promise.reject(new Error('unavailable'));
      copied(write, what === 'text' ? t('code.copied') : t(`session.copied.${what}`));
    },
    // Model-generated title suggestion: errors surface as a toast while leaving the rename input open
    suggestSessionTitle: on.suggestSessionTitle && (async id => {
      try {
        return await on.suggestSessionTitle!(id);
      } catch (e) {
        pushToast({ key: 'suggest-title', text: e instanceof Error ? e.message : String(e) });
        return undefined;
      }
    }),
    // An archived session leaves the list at once; the toast takes it back
    archiveSession: on.archiveSession && ((id, archived) => {
      on.archiveSession!(id, archived);
      if (!archived) { dropToast(`a${id}`); return; }
      const title = sessionsRef.current.find(s => s.id === id)?.title || t('session.fallbackTitle');
      pushToast({ key: `a${id}`, text: t('session.archived', { title }), icon: <Archive className="text-fg-3" strokeWidth={1.5} />, undo: () => { on.archiveSession!(id, false); dropToast(`a${id}`); } });
    }),
    // A moved session leaves a "this project" list at once (or changes group under "all"); the toast says where it went
    moveSession: on.moveSession && ((id, to) => {
      const title = sessionsRef.current.find(s => s.id === id)?.title ?? t('session.fallbackTitle');
      on.moveSession!(id, to);
      pushToast({ key: `m${id}`, text: to && to.cwd !== workspaceRef.current ? t('session.movedTo', { title, project: projectName(to.cwd) }) : t('session.moved', { title }), icon: <Folder className="text-fg-3" strokeWidth={1.5} /> });
    }),
  }), [on, canUnlock, deleting, p.activeSessionId, pushToast, dropToast, copied]);
  const blobUrl = useMemo(() => (p.blobBase && p.activeSessionId ? (blob: string) => `${p.blobBase}/${p.activeSessionId}/${blob}` : undefined), [p.blobBase, p.activeSessionId]);
  // Child transcripts share the root session's blob store, so both contexts live above Thread and the inspector
  const openBlob = useMemo(() => p.activeSessionId && on.openBlob ? (name: string) => on.openBlob!(p.activeSessionId!, name) : undefined, [p.activeSessionId, on.openBlob]);
  const isPluginView = !!p.pluginView;
  const pluginComposer = p.pluginView?.composer?.enabled ? p.pluginView.composer : undefined;
  // A widget's acpira.sendPrompt in the main thread: a message like one typed in the composer, queued behind a running turn.
  // Only where the composer could send it too (not an imported session, a sample, a read-only plugin view or a session that is not up)
  const canSend = !p.sample && !!p.activeSessionId && (isPluginView ? !!pluginComposer : (p.status === 'ready' || p.status === 'starting'));
  const widgetPrompt = useMemo(() => canSend ? (text: string) => on.send(text, []) : undefined, [canSend, on.send]);
  const fileStager = useFileStager(p.activeSessionId, on.imageBlob, blobUrl);
  // The card for a turn that stopped short stands until dismissed or until the transcript moves on; the key ties the dismissal to that one turn.
  // While the session isn't ready the Notice has the floor (a login problem after a failed prompt is its business)
  const lastTurn = p.turns[p.turns.length - 1];
  const lastTurnIndex = turnOffset + p.turns.length - 1;
  const alertKey = `${p.activeSessionId}:${lastTurnIndex}`;
  const [dismissedAlert, setDismissedAlert] = useState<string>();
  const alertTurn = !isPluginView && !p.running && p.status === 'ready' && lastTurn?.role === 'agent' && isShortStop(lastTurn) && dismissedAlert !== alertKey ? lastTurn : undefined;
  // The agent's open question card sits above the composer while the turn waits on it; a resolved card stays in the message as the record.
  // A child's open card pins the same slot, tagged with the delegation chain it arrived through
  const lastBlocks = lastTurn?.role === 'agent' && Array.isArray(lastTurn.blocks) ? lastTurn.blocks : undefined;
  const rootQuestion = p.running && lastBlocks ? lastBlocks.find((b): b is QuestionBlock => b?.type === 'question' && !b.outcome) : undefined;
  const childQuestion = p.subagents?.find(n => n.question);
  const question = isPluginView ? undefined : (rootQuestion ?? childQuestion?.question);
  const questionOwner = rootQuestion && lastTurn?.role === 'agent' ? (lastTurn.startedAt ?? lastTurnIndex + 1) : childQuestion?.id;
  const questionKey = question && p.activeSessionId && questionOwner !== undefined
    ? questionDraftKey(p.activeSessionId, question.id, questionOwner)
    : undefined;
  // The session waits on the user: a question, or a permission request in the last reply (what plugin pieces hear)
  const waitingOnUser = !!question || !!lastBlocks?.some(b => b?.type === 'permission');
  const questionSubtitle = !rootQuestion && childQuestion
    ? t('subagents.provenance', { path: breadcrumb(childQuestion.id, p.subagents ?? []).map(n => subagentTitle(n, t)).join(' › ') })
    : undefined;
  // The desktop app's project shell. "New session" opens the start page in a project (the one on screen by default)
  // with the agent last used; a folder picked in the dialog or dropped on the column joins the projects and opens there.
  // The start page shows while the session on screen has not said a word
  const startPage = desktop && !p.noProject && !isPluginView && !!p.activeSessionId && !p.turns.length && !p.queued?.length;
  // Each SSH host's own say on where agents run (`ConnectionView.localAgents`), which outranks the setting. Selected via
  // a cached key so periodic RTT pings do not re-render Shell.
  const choicesKey = useHostAgentChoicesKey();
  const hosts = useMemo(() => new Map<string, Pick<ConnectionView, 'localAgents' | 'launchableAgents'>>(JSON.parse(choicesKey)), [choicesKey]);
  const hostFor = useCallback((folder?: string) => folder ? hosts.get(parseRemoteFolder(folder)?.alias ?? '') : undefined, [hosts]);
  const localFor = useCallback((folder?: string) => sshLocalAgents(p.agents, p.sshLocalAgents, hostFor(folder)?.localAgents), [p.agents, p.sshLocalAgents, hostFor]);
  // Before the connection list arrives, offer no unconfirmed host binary. A known older engine can still
  // supply its registry via the session's remoteAuth instead.
  const offersFor = useCallback((folder?: string) => { const host = hostFor(folder); return host ? host.launchableAgents : []; }, [hostFor]);
  const agentsForCwd = useCallback(
    (folder?: string, hostSide = false) => {
      const registry = folder && p.cwd && parseRemoteFolder(folder)?.alias === parseRemoteFolder(p.cwd)?.alias ? p.hostAgents : undefined;
      // A side chat stays with its parent. A parallel fork still honors each agent's local-run preference.
      if (hostSide) return launchable(agentsForFolder(p.agents, folder, registry, [], hostFor(folder)?.launchableAgents ?? (registry ? undefined : [])));
      return agentsForFolder(p.agents, folder, registry, localFor(folder), offersFor(folder));
    },
    [p.agents, p.cwd, p.hostAgents, localFor, offersFor, hostFor],
  );
  const startAgents = useMemo(() => agentsForCwd(p.cwd), [agentsForCwd, p.cwd]);
  const sessionPanelVisible = position !== 'hidden' && canDock && !(desktop && columnHidden);
  const sideAgents = useMemo(() => p.remoteAuth ? agentsForCwd(p.cwd, true) : startAgents, [p.remoteAuth, p.cwd, agentsForCwd, startAgents]);
  const sideEnabled = canSend && !isPluginView && (!p.remoteAuth || !!p.remoteSideChat);
  const side = useSideChat(p, handlers, sideAgents, sideEnabled, !sessionPanelVisible);
  const currentAgent = launchable(p.agents).some(x => x.id === p.agent.id && x.available !== false) ? p.agent.id : undefined;
  const folderAgent = useCallback((dir?: string): AgentId | undefined => (
    pickFolderAgent(p.agents, p.agent.id, dir ?? p.cwd, p.cwd, p.hostAgents, localFor(dir ?? p.cwd), offersFor(dir ?? p.cwd))
  ), [p.agents, p.agent.id, p.cwd, p.hostAgents, localFor, offersFor]);
  const remoteHost = p.remoteAuth && p.cwd ? parseRemoteFolder(p.cwd)?.alias : undefined;
  // A session running in an SSH host's engine whose agent can run on this machine (`canRunHere`): offer to take it over
  // locally with the same id, even when `sshLocalAgents` is already on for new sessions.
  const localCapableHere = Boolean(p.remoteAuth && p.cwd && parseRemoteFolder(p.cwd) && p.agents.some(a => a.id === p.agent.id && canRunHere(a)));
  const canOfferRunHere = Boolean(on.runHere && localCapableHere);
  const canTakeOverLocal = Boolean(on.takeOverLocal && localCapableHere && p.activeSessionId && p.runDevice?.state !== 'disconnected');
  const takeOver = useMemo(() => {
    if (!p.canTakeOver) return undefined;
    const id = p.activeSessionId;
    return p.runDevice && canTakeOverLocal && id ? () => on.takeOverLocal!(id) : on.takeOver;
  }, [p.canTakeOver, p.activeSessionId, p.runDevice, canTakeOverLocal, on.takeOverLocal, on.takeOver]);
  const locale = useLocale();
  // Snapshots, live pushes and disconnects are views of the same remote session; keep its draft field mounted.
  const draftOnly = useMemo(() => {
    if (!watching || isPluginView || !p.runDevice) return undefined;
    return {
      placeholder: t(takeOver ? 'composer.placeholder.takeOver' : 'composer.placeholder.draft'),
      toolbar: <WatchStatus device={p.runDevice} onTakeOver={takeOver} />,
    };
  }, [watching, isPluginView, p.runDevice, takeOver, locale]);
  const runHere = useMemo(() => {
    if (!canOfferRunHere || !on.runHere || !p.cwd) return undefined;
    const cwd = p.cwd;
    const agentId = p.agent.id;
    const sid = p.activeSessionId;
    return () => on.runHere!(agentId, cwd, sid);
  }, [canOfferRunHere, on.runHere, p.cwd, p.agent.id, p.activeSessionId]);
  const installHere = useMemo(() => on.installAgent ? (installNode?: boolean) => on.installAgent!(p.agent.id, installNode) : undefined, [on.installAgent, p.agent.id]);
  const cancelInstallHere = useMemo(() => on.cancelInstall ? () => on.cancelInstall!(p.agent.id) : undefined, [on.cancelInstall, p.agent.id]);
  const installTerminalHere = useMemo(() => on.installInTerminal ? () => on.installInTerminal!(p.agent.id) : undefined, [on.installInTerminal, p.agent.id]);
  const [fresh, setFresh] = useState<string>();
  useEffect(() => {
    if (!fresh) return;
    const timer = setTimeout(() => setFresh(undefined), FRESH_MS);
    return () => clearTimeout(timer);
  }, [fresh]);
  // A folded project opens, so the session starting there stays in sight
  const unfold = useCallback((cwd: string) => { if (p.categories?.collapsedProjects.includes(cwd)) on.categoryOp?.({ op: 'collapseProject', cwd, collapsed: false }); }, [p.categories, on.categoryOp]);
  const openProject = useCallback((cwd: string) => {
    on.categoryOp?.({ op: 'addProject', cwd });
    unfold(cwd);
    on.newSession(folderAgent(cwd), undefined, cwd);
    setFresh(cwd);
    closeDrawer();
  }, [on.categoryOp, on.newSession, unfold, folderAgent, closeDrawer]);
  const addProject = useCallback(() => { void on.pickFolder?.().then(dir => { if (dir) openProject(dir); }); }, [on.pickFolder, openProject]);
  // The column's "remote folder" entries: a folder on that host through the remote folder picker, or a new host on the
  // settings page
  const [remotePick, setRemotePick] = useState<string>();
  // The project whose name and folders the edit dialog shows (desktop, from a project header's menu)
  const [editingProject, setEditingProject] = useState<string>();
  const openSettingsPage = p.onOpenSettings;
  const addRemote = useCallback((alias?: string) => {
    closeDrawer();
    if (alias) setRemotePick(alias);
    else openSettingsPage?.({ kind: 'connections' });
  }, [closeDrawer, openSettingsPage]);
  // A chat: a session in a folder of its own that belongs to no project. On a chat's start page already, the composer
  // takes the focus instead
  const chatHere = desktop && isChatFolder(p.chats, p.cwd);
  // An empty chat's folder is no use in the tool panel: fold it there (panel/chat.ts)
  useChatPanel(desktop ? p.chats : undefined, chatHere, p.activeSessionId);
  const newChat = useCallback(() => {
    closeDrawer();
    if (startPage && chatHere) { root.current?.querySelector<HTMLTextAreaElement>('[data-start-dock] textarea')?.focus(); return; }
    on.newSession(currentAgent, undefined, undefined, true);
  }, [closeDrawer, startPage, chatHere, on.newSession, currentAgent]);
  // "New session": in the given project, else the one on screen; from a chat it is another chat, and with no project at
  // all a chat too where the engine makes them, the folder dialog elsewhere
  const newIn = useCallback((cwd?: string) => {
    const dir = cwd ?? p.cwd;
    if (!cwd && (chatHere || (!dir && p.chats))) { newChat(); return; }
    closeDrawer();
    if (!dir) { addProject(); return; }
    // Already on that project's start page: the composer takes the focus instead
    if (startPage && dir === p.cwd) { root.current?.querySelector<HTMLTextAreaElement>('[data-start-dock] textarea')?.focus(); return; }
    unfold(dir);
    on.newSession(folderAgent(dir), undefined, dir);
  }, [p.cwd, p.chats, chatHere, newChat, closeDrawer, addProject, startPage, unfold, on.newSession, folderAgent]);
  const newHere = useCallback(() => newIn(), [newIn]);
  // The start page starts its empty session over with another agent or in another project (the engine drops the empty one
  // it leaves); what was typed there moves to the new one before its composer mounts
  const carry = useRef<string | undefined>(undefined);
  const startOver = (agent?: AgentId, cwd = p.cwd) => {
    carry.current = p.activeSessionId;
    // A chat starts over as a new chat: the engine takes the empty one's folder away with it
    if (chatHere && cwd === p.cwd) { on.newSession(agent, undefined, undefined, true); return; }
    if (cwd) unfold(cwd);
    on.newSession(agent, undefined, cwd);
  };
  const startChat = () => { carry.current = p.activeSessionId; on.newSession(currentAgent, undefined, undefined, true); };
  if (carry.current && p.activeSessionId && carry.current !== p.activeSessionId) {
    if (!p.turns.length) {
      moveDraft(carry.current, p.activeSessionId);
      panel.moveSession(carry.current, p.activeSessionId);
    }
    carry.current = undefined;
  }
  const start = usePresence(startPage);
  // The start page's projects: the column's registered ones, and the folder on screen if it is not among them
  const startProjects = useMemo(() => {
    const list = p.categories?.projects ?? [];
    return p.cwd && !chatHere && !list.includes(p.cwd) ? [...list, p.cwd] : list;
  }, [p.categories, p.cwd, chatHere]);
  const copyPath = useCallback((path: string) => copied(navigator.clipboard.writeText(path), t('session.project.copied')), [copied]);
  const newFromPanel = useCallback((agent?: AgentId) => { on.newSession(agent); closeDrawer(); }, [on.newSession, closeDrawer]);
  const newInCat = useCallback((category: string, cwd?: string) => { on.newSession(folderAgent(cwd ?? p.cwd), category, cwd); closeDrawer(); }, [on.newSession, folderAgent, p.cwd, closeDrawer]);
  const trail = useSessionHistory(desktop ? p.activeSessionId : undefined, id => isPluginViewId(id) || sessionsRef.current.some(s => s.id === id), id => on.selectSession(id));
  const trailRef = useRef(trail);
  trailRef.current = trail;
  const hasBack = !!trail.back;
  const hasForward = !!trail.forward;
  const stableBack = useCallback(() => { trailRef.current.back?.(); }, []);
  const stableForward = useCallback(() => { trailRef.current.forward?.(); }, []);
  const titleBack = hasBack ? stableBack : undefined;
  const titleForward = hasForward ? stableForward : undefined;
  const [findOpen, setFindOpen] = useState(false);
  const lastFind = useRef<SessionFindDraft | undefined>(undefined);
  const focusSearch = useCallback(() => {
    setQuickOpen(false);
    setFindOpen(true);
    root.current?.querySelector<HTMLInputElement>('[data-session-find] input')?.select();
  }, [root]);
  // ⌘N new session, ⌘K search, ⌘B the left column, ⌘O open a folder, ⌘, settings, ⌘[ / ⌘] back and forward (Ctrl elsewhere); the latest
  // closures through a ref. A narrow window's title row has no back and forward buttons, so the keys are their way there
  // ⌥⌘B: the tool panel, or the session column at the right edge in the files layout
  const rightSide = files ? toggleSessions : () => panel.toggle();
  // ⌘B: the column at the left edge. The explorer in the files layout, else the session column (a narrow window's drawer)
  const leftSide = files ? () => panel.toggleExplorer() : () => (canDock ? hideColumn(!columnHidden) : drawerOpen ? closeDrawer() : openDrawer());
  const leftSideRef = useRef(leftSide);
  leftSideRef.current = leftSide;
  const toggleLeftSide = useCallback(() => { leftSideRef.current(); }, []);
  const titleColumnOpen = files ? !explorerHidden : canDock ? !columnHidden : drawerOpen;
  const titleColumnDrawer = files ? false : !canDock;
  const titleColumn = useMemo(
    () => ({ open: titleColumnOpen, drawer: titleColumnDrawer, onToggle: toggleLeftSide }),
    [titleColumnOpen, titleColumnDrawer, toggleLeftSide],
  );
  const searchBridge = useRef<ThreadSearchBridge | undefined>(undefined);
  const [chatFind, setChatFind] = useState<{ seq: number; query?: string }>();
  const [quickOpen, setQuickOpen] = useState(false);
  useEffect(() => setQuickOpen(false), [p.activeSessionId]);
  const openChatFind = useCallback(() => {
    if (p.noProject || startPage || !p.turns.length) return;
    const sel = window.getSelection();
    const raw = sel && !sel.isCollapsed && threadContent.current?.contains(sel.anchorNode) ? sel.toString().trim() : '';
    const query = raw && !raw.includes('\n') ? raw : undefined;
    setChatFind(cur => ({ seq: (cur?.seq ?? 0) + 1, query: query ?? cur?.query }));
  }, [p.noProject, startPage, p.turns.length]);
  const panelCwd = p.noProject || p.sample ? undefined : p.cwd;
  const toggleTerminal = useCallback(() => {
    if (!panelCwd) return;
    const s = panelState();
    if (!s.terminal) return;
    const active = s.tabs.find(t => t.id === s.tab);
    if ((s.open || files) && active?.kind === 'terminal') {
      if (!document.activeElement?.closest('.xterm')) terminalView(active.id)?.focus();
      else if (!files) { panel.toggle(false); focusMainComposer(); }
      else focusMainComposer();
      return;
    }
    const existing = s.tabs.find(t => t.kind === 'terminal');
    if (existing) panel.select(existing.id);
    else panel.openTerminal(panelCwd);
  }, [panelCwd, files]);
  const openChanges = useCallback(() => {
    if (panelCwd && filesOn) panel.openReview(panelCwd);
  }, [panelCwd, filesOn]);
  const toggleBrowser = useCallback(() => {
    if (panelCwd) panel.toggleBrowser(files);
  }, [panelCwd, files]);
  const toggleQuickOpen = useCallback(() => {
    if (!p.noProject && !p.sample && p.activeSessionId) setQuickOpen(o => !o);
  }, [p.noProject, p.sample, p.activeSessionId]);
  const closePanelOrWindow = useCallback(() => {
    if (!panel.closeActive(files)) postWindowControl('close');
  }, [files]);
  const openSettings = p.onOpenSettings;
  useShellKeys({
    desktop, sample: p.sample, enabled: viewActive, pickFolder: on.pickFolder, openSettings, setChatFind, setInspect, dropToast, pushToast,
    actions: {
      newIn, addProject, focusSearch, leftSide, rightSide, back: trail.back, forward: trail.forward,
      toggleTerminal, openChanges, toggleBrowser, toggleQuickOpen, closePanelOrWindow,
    },
    state: {
      sessions: side.sessions, categories: p.categories, activeSessionId: p.activeSessionId, pendingSessionId: p.pendingSessionId,
      workspace: p.workspace, sessionScope: p.sessionScope, chats: p.chats,
      running: !watching && p.running, stoppable, turns: p.turns, subagents: p.subagents, hasQuestion: !!question,
      dismissInspector: overlayInspect, chatFindOpen: !!chatFind,
      selectSession: (id: string) => { on.selectSession(id); closeDrawer(); },
      archiveSession: handlers.archiveSession,
      stop: on.stop, permission: on.permission, openChatFind, focusSearch, openSettings,
      hasSessionPanel: position !== 'hidden',
    },
  });
  const { folderOver, folderDrop } = useFolderDrop(desktop, on.categoryOp, openProject);

  // Beside the chat the column is the app's navigation (Codex / Claude desktop) on either side: new session and search
  // lead it, settings sit at its foot, and the chat header drops its own plus and settings while the column is
  // docked. The files layout docks it at the right edge with the same rows and keeps the gear at the bottom-left, under
  // the explorer. Only the header's history popover keeps the compact panel layout
  const nav = position !== 'hidden';
  // A boolean, so a pushed agent list that changes nothing here keeps the cached gear
  const agentUpdate = agentUpdates(p.agents);
  const gear = useMemo(() => (desktop && p.onOpenSettings
    ? <AppMenu onOpenSettings={p.onOpenSettings} onOpenExternal={on.openExternal} quick={p.quickSettings} agentUpdate={agentUpdate} />
    : undefined), [desktop, p.onOpenSettings, on.openExternal, p.quickSettings, agentUpdate]);
  const openSession = useCallback((id: string, locator?: SessionLocator) => { on.selectSession(id, locator); closeDrawer(); }, [on.selectSession, closeDrawer]);
  const forkFromList = useMemo(
    () => (on.forkSession ? (id: string, agent?: AgentId, branch?: boolean) => {
      const row = p.sessions.find(s => s.id === id);
      if (branch && side.createForSession && (!row?.remoteRun || row.remoteSideChat)) {
        side.createForSession(id, agent ?? row?.agent ?? p.agent.id);
      } else on.forkSession!(id, undefined, agent, branch);
      closeDrawer();
    } : undefined),
    [on.forkSession, p.sessions, p.agent.id, side.createForSession, closeDrawer],
  );
  const floatFromList = useMemo(
    () => (side.floatSession ? (id: string) => { side.floatSession!(id); closeDrawer(); } : undefined),
    [side.floatSession, closeDrawer],
  );
  const sessionsPanel = (
    <SessionList
      fill
      nav={nav}
      onNew={newFromPanel}
      sessions={side.sessions}
      agents={p.agents}
      forkAgentsFor={agentsForCwd}
      activeId={p.pendingSessionId ?? p.activeSessionId}
      workspace={p.workspace}
      // A project shell lists every project (the engine reads its scope as `all` too)
      scope={desktop ? 'all' : p.sessionScope}
      onSelect={openSession}
      onRename={on.renameSession}
      onSuggestTitle={handlers.suggestSessionTitle}
      onDelete={handlers.deleteSession}
      onPin={on.pinSession}
      onArchive={handlers.archiveSession}
      onUnread={on.setSessionUnread}
      onFork={forkFromList}
      onDetachBranch={on.detachBranch ? id => on.detachBranch!(id) : undefined}
      onFloatSideChat={floatFromList}
      floatingSideIds={side.floatingIds}
      onMove={handlers.moveSession}
      onExport={on.exportSession}
      onCopy={handlers.copySession}
      onTakeOverLocal={on.takeOverLocal}
      activeAgent={p.agent.id}
      nativeSessions={p.nativeSessions}
      onListNative={on.listNativeSessions}
      onImportNative={on.importNativeSession}
      onOpenSearch={focusSearch}
      categories={p.categories}
      onFile={on.setSessionCategory}
      onCategoryOp={on.categoryOp}
      onNewInCategory={newInCat}
      onNewIn={desktop ? newIn : undefined}
      onAddProject={desktop && on.pickFolder ? addProject : undefined}
      onAddRemote={desktop ? addRemote : undefined}
      onEditProject={desktop && on.categoryOp ? setEditingProject : undefined}
      onRevealPath={on.revealPath}
      onCopyPath={copyPath}
      fresh={fresh}
      onMarkAllRead={on.markAllRead}
      chats={desktop ? p.chats : undefined}
      onNewChat={desktop && p.chats ? newChat : undefined}
    />
  );

  const { held, recalledPrompts, dockEntries, permissions, plans } = useShellTranscript(p);
  const composerProps = useShellComposer(p, stoppable, notice);
  // Enabled persona names for the sent messages' summon pills; stabilized so stream pushes and unrelated persona metadata
  // updates keep the HistoryMessage memo chain and PromptMarksContext identity intact
  const summons = useStableList(useMemo(() => p.personas?.map(x => x.name) ?? [], [p.personas]));
  const promptMarks = useMemo(() => ({ commands: p.commands, summons }), [p.commands, summons]);
  const subagentPromptMarks = useMemo(() => ({ summons }), [summons]);
  const activeSummary = useMemo(
    () => (p.activeSessionId ? p.sessions.find(s => s.id === p.activeSessionId) : undefined),
    [p.sessions, p.activeSessionId],
  );
  const activeInBranch = useMemo(
    () => hasLiveBranchRoot(activeSummary, p.sessions, folder => projectOfMeta(p.categories?.projectMeta, folder)),
    [activeSummary, p.sessions, p.categories?.projectMeta],
  );
  const {
    panelEnabled, panelRoot, scmFoldersKey, filePanelRoot, openPlanInEditor, planDoc, filePreview, setFilePreview,
    openInEditor, openToolFile, toolFileActions,
  } = useShellFiles(p, {
    desktop, sessionCwd: activeSummary?.cwd || p.cwd, anyPanelModule, files, filesOn, viewActive, closeDrawer, blobUrl, copied, plans, permissions,
  });
  useEffect(() => {
    setBackdropCovered(files);
    return () => setBackdropCovered(false);
  }, [files]);
  // The panel's context tab: the threshold for its bar, the home folder for its paths, the figure that marks a new request
  const usedTokens = p.usage?.used;
  const contextTab = useMemo(() => ({ compactAt: p.compactAt, home: p.home, used: usedTokens }), [p.compactAt, p.home, usedTokens]);
  // Stable across stream pushes (every prompt card subscribes); the composer props go through their own context to the open editor
  // A held prompt or a staging preview adds a turn the engine cannot edit yet. Once the agent turn opens, an edit
  // can stop it and replace the prompt as usual.
  const editable = !isPluginView && p.runDevice?.state !== 'control' && !composerProps.disabled && (!held.running || (p.running && p.turns.at(-1)?.role !== 'user'));
  // Drop stale editor state on the exact frame a replacement turn lands (e.g. sessionPatch arriving before editTurnResult)
  const editingTurn = editing && editing.sessionId === p.activeSessionId
    ? (p.earlier?.prompt?.index === editing.index ? p.earlier.prompt.turn : held.turns[editing.index - turnOffset])
    : undefined;
  const activeEditing = editing && editingTurn?.role === 'user' && editingTurn.id === editing.turnId ? editing.index : undefined;
  useEffect(() => {
    if (editing && editing.sessionId === p.activeSessionId && activeEditing === undefined) setEditing(undefined);
  }, [editing, p.activeSessionId, activeEditing]);
  const history = useMemo(() => on.editTurn && p.activeSessionId ? {
    sessionId: p.activeSessionId, edit: on.editTurn, editable, shapes: p.modelShapes,
    editing: activeEditing,
    select: (index: number | undefined, turnId?: string) => setEditing(current => index === undefined
      ? current?.sessionId === p.activeSessionId ? undefined : current
      : { sessionId: p.activeSessionId!, index, turnId }),
  } : undefined, [on.editTurn, p.activeSessionId, editable, activeEditing, p.modelShapes]);
  // Session tool rows name the session they read by its title: keyed by id and by the agent's own session id. An untitled
  // one reads in the current language, so the map is rebuilt when it changes; a ref keeps the context callback stable
  // when unread/running flags change on the session list.
  const titlesRef = useRef<Map<string, string> | undefined>(undefined);
  titlesRef.current = useMemo(() => {
    const titles = new Map<string, string>();
    for (const s of p.sessions) {
      const title = s.title || t('session.fallbackTitle');
      titles.set(s.id, title);
      if (s.acpSessionId && !titles.has(s.acpSessionId)) titles.set(s.acpSessionId, title);
    }
    return titles;
  }, [p.sessions, locale]);
  const sessionTitle = useCallback((ref: string) => titlesRef.current?.get(ref), []);
  // Skill rows read what a skill does from the commands this session advertised
  const skillDescription = useMemo(() => skillDescriptions(p.commands), [p.commands]);
  const goalAction = useMemo(() => p.activeSessionId && on.goal
    ? (action: GoalAction) => on.goal!(p.activeSessionId!, action) : undefined, [p.activeSessionId, on.goal]);
  const stopAsyncTask = useMemo(() => !watching && p.activeSessionId && on.stopAsyncTask
    ? (taskId: string) => on.stopAsyncTask!(p.activeSessionId!, taskId) : undefined, [watching, p.activeSessionId, on.stopAsyncTask]);
  const stopCommand = useMemo(() => p.activeSessionId && p.canStopCommands && on.stopCommand
    ? (toolCallId: string) => on.stopCommand!(p.activeSessionId!, toolCallId) : undefined, [p.activeSessionId, p.canStopCommands, on.stopCommand]);
  // Diff sources of the session on screen; the inspector's diffs are looked up in the inspected subagent's transcript,
  // since a child may reuse its parent's tool call ids
  const fetchDiffSource = useMemo(() => p.activeSessionId && on.diffSource
    ? (toolCallId: string, nth: number) => on.diffSource!(p.activeSessionId!, toolCallId, nth) : undefined, [p.activeSessionId, on.diffSource]);
  const inspectId = inspectNode?.id;
  const fetchSubagentDiffSource = useMemo(() => p.activeSessionId && on.diffSource && inspectId !== undefined
    ? (toolCallId: string, nth: number) => on.diffSource!(p.activeSessionId!, toolCallId, nth, inspectId) : undefined,
  [p.activeSessionId, on.diffSource, inspectId]);
  // On a local-run ssh:// folder, canStopCommands only covers Claude's remote MCP calls; a summoned built-in agent runs
  // bash on the remote helper, outside the local process tree
  const localSshSummoned = Boolean(!p.remoteAuth && p.cwd && parseRemoteFolder(p.cwd) && inspectNode?.harness);
  const stopSubagentCommand = useMemo(() => p.activeSessionId && p.canStopCommands && on.stopCommand && inspectId !== undefined && !localSshSummoned
    ? (toolCallId: string) => on.stopCommand!(p.activeSessionId!, toolCallId, inspectId) : undefined,
  [p.activeSessionId, p.canStopCommands, on.stopCommand, inspectId, localSshSummoned]);
  // An AIR failure notice's actions map onto existing session actions: a real turn retries the prompt,
  // a session-scoped row (no live start) reconnects instead; the other two are the Notice's own verbs
  const lastTurnStarted = lastTurn?.role === 'agent' && lastTurn.startedAt !== undefined;
  const failureAction = useMemo(() => p.activeSessionId ? (action: FailureAction) => {
    if (action === 'login') on.login();
    else if (action === 'new_session') on.newSession(folderAgent());
    else (lastTurnStarted ? on.retryTurn : on.retry)();
  } : undefined, [p.activeSessionId, folderAgent, on.login, on.newSession, on.retryTurn, on.retry, lastTurnStarted]);
  const onPermission = useCallback((blockId: string, optionId: string) => {
    if (p.activeSessionId) on.permission(p.activeSessionId, blockId, optionId);
  }, [p.activeSessionId, on.permission]);
  const localSshFolder = Boolean(!p.remoteAuth && p.cwd && parseRemoteFolder(p.cwd));
  const sidekickInline = useMemo<SidekickInlineEnv>(() => ({
    sessionId: p.activeSessionId,
    store: subagentStore,
    observe: on.observeSubagent,
    unobserve: on.unobserveSubagent,
    onPermission,
    diffSource: p.activeSessionId && on.diffSource
      ? (subagentId, toolCallId, nth) => on.diffSource!(p.activeSessionId!, toolCallId, nth, subagentId) : undefined,
    stopCommand: p.activeSessionId && p.canStopCommands && on.stopCommand
      ? (subagentId, toolCallId) => on.stopCommand!(p.activeSessionId!, toolCallId, subagentId) : undefined,
    localSsh: localSshFolder,
    blobUrl,
  }), [p.activeSessionId, subagentStore, on.observeSubagent, on.unobserveSubagent, onPermission, on.diffSource, on.stopCommand, p.canStopCommands, localSshFolder, blobUrl]);
  const { sharePayload, setSharePayload, shareSelection, turnActions } = useShellSharing(
    p, held.turns, isPluginView, startAgents, activeInBranch, side.mainTurnStart,
  );

  const openGraph = useCallback(() => setGraphOpen(true), []);
  const toolbarStart = useMemo(
    () => (helpers > 0 ? <GraphEntry helpers={helpers} graphOpen={graphOpen} openGraph={openGraph} /> : false),
    [helpers, graphOpen, openGraph],
  );
  const mainToolbarStart = useMemo(
    () => (side.entry ? <>{side.entry}{toolbarStart}</> : toolbarStart),
    [side.entry, toolbarStart],
  );

  const noticeAccounts = useMemo(() => p.accounts?.filter(x => x.agent === p.agent.id), [p.accounts, p.agent.id]);
  const onNoticeNewSession = useCallback(() => on.newSession(folderAgent(cwdRef.current)), [on.newSession, folderAgent]);
  const onNoticeAddAccount = useCallback((via: AddAccountVia) => on.addAccount(p.agent.id, via), [on.addAccount, p.agent.id]);
  const onNoticeAddAccountKey = useMemo(
    () => (on.addAccountKey ? (key: string) => on.addAccountKey!(p.agent.id, key) : undefined),
    [on.addAccountKey, p.agent.id],
  );
  const onNoticeUnlock = useMemo(
    () => (canUnlock && on.unlockCredentials ? () => on.unlockCredentials?.(p.agent.id) : undefined),
    [canUnlock, on.unlockCredentials, p.agent.id],
  );
  const queueHandlers = useQueueHandlers(on, p.activeSessionId, !!p.steerQueued && p.running);

  return (
    <DesktopContext.Provider value={desktop}>
    <AppearanceContext.Provider value={a}>
      <ThemeContext.Provider value={p.theme}>
      <OpenSessionContext.Provider value={openSession}>
      <SessionTitleContext.Provider value={sessionTitle}>
      <SkillDescriptionContext.Provider value={skillDescription}>
      <ShellLayerContext.Provider value={root}>
      <BlobUrlContext.Provider value={blobUrl}>
      <OpenBlobContext.Provider value={openBlob}>
      <FileStagerContext.Provider value={fileStager}>
      <ToolFileActionsContext.Provider value={toolFileActions}>
      <AsyncTaskStopContext.Provider value={stopAsyncTask}>
      <CommandStopContext.Provider value={stopCommand}>
      <DiffSourceContext.Provider value={fetchDiffSource}>
        <div
          ref={root}
          inert={p.viewHidden || undefined}
          aria-hidden={p.viewHidden || undefined}
          className={cn('acp-shell relative flex h-full min-h-0 w-full overflow-clip', wide && 'acp-wide', p.viewHidden && 'hidden')}
          data-theme={p.theme}
          data-surface-host={p.host}
          data-agent={p.agent.id}
          {...appearanceDataAttrs(a)}
          {...lookAttrs(p.look)}
          // The desktop frame (desktop.css): the OS for the traffic lights' room, whether a docked column sits beside the sheet
          data-desktop={desktop || undefined}
          // The files layout (desktop.css, panel.css): explorer | stage | chat | session column
          data-layout={files ? 'files' : undefined}
          data-os={desktop ? desktopOS : undefined}
          data-caption={desktop && pageCaption ? '' : undefined}
          // A docked column beside the chat, open: on its left, or at the window's right edge in the files layout
          data-column={(desktop && position === 'left' && canDock && !columnHidden) || undefined}
          data-column-moving={columnMoving || undefined}
          // The docked subagent pane is open beside the chat (its sheet joint, header room)
          data-subagent-docked={dockedInspect || undefined}
          // A narrow window (below --session-dock-min): its list is a page over the whole window, the title row keeps only
          // the column's toggle and the header centres its title
          data-narrow={(desktop && !canDock) || undefined}
          data-drawer-open={(desktop && !canDock && drawerOpen) || undefined}
          // Narrow only, so the render that widens the window past the tier drops the transition with the transform: the docked
          // column lands in place, where a close moments before used to slide it in from the left (the smoke, 2026-10-23)
          data-drawer-moving={(desktop && !canDock && drawerMoving > 0) || undefined}
          // A plugin skin (styles/skin.css): its tokens come in the plugins' theme layer, its glass lets the backdrop through
          data-skin={skin?.plugin}
          data-glass={skin || leavingSkin ? (skin ?? leavingSkin!.skin).glass ?? 'veil' : undefined}
          // Not in the files layout: its panes derive their own surfaces from the canvas, which a backdrop would empty. A
          // backdrop leaving in a reveal without View Transitions keeps the surfaces clear until it is gone
          data-backdrop={((skin?.backdrop || leavingSkin) && backdropsShown && !files) || undefined}
        >
          {position !== 'hidden' && (
            <>
              {/* The theme clears Tailwind's own palette, so the scrim takes the dialogs' token, lighter (bg-black/20 drew nothing).
                  Desktop: the list page covers the window, and the sheet under it dims itself (data-sheet-dim) */}
              {!canDock && drawerOpen && !desktop && <div aria-hidden="true" className="absolute inset-0 z-10 bg-scrim/45" onClick={() => closeDrawer()} />}
              {/* The folded flag belongs to the docked column: a narrow window's drawer opens whatever it says */}
              <aside ref={sessionPanel} aria-label={t('session.listAria')} inert={canDock ? desktop && columnHidden : !drawerOpen}
                data-session-panel={position} data-docked={canDock} data-column-hidden={(desktop && canDock && columnHidden) || undefined}
                // On the column itself too: React writes a child's attributes before its parent's, so a flag only on the root
                // could land after the width changed and the width would jump
                data-moving={columnMoving || undefined}
                {...folderDrop}
                // Consumed, so no host takes the key as well (the macOS menu bar in Electron, VS Code's own Esc bindings)
                onKeyDown={e => { if (e.key === 'Escape' && !e.defaultPrevented && !canDock) { e.preventDefault(); e.stopPropagation(); closeDrawer(); } }}
                style={canDock && sideWidth !== undefined ? { width: sideWidthStyle(sideWidth) } : undefined}
                className={cn(
                  'flex min-h-0 flex-col',
                  // Files layout: last, at the window's right edge, a hairline from the chat beside it; it gives way to the
                  // stage's room down to its narrowest (desktop.css)
                  files ? 'order-5 shrink border-l border-line' : desktop && dockedInspect ? 'shrink' : 'shrink-0',
                  position === 'right' && 'order-last',
                  // Desktop: the column has no fill or rule of its own, it lies on the window's canvas (desktop.css)
                  !desktop && cn('bg-bg-0 border-line', position === 'right' ? 'border-l' : 'border-r'),
                  // Desktop, narrow: a page over the whole window, laid out while closed so it can slide (desktop.css)
                  canDock ? 'relative w-pop-md' : desktop ? 'absolute inset-0 z-20' : 'absolute inset-y-0 z-20 w-pop-lg max-w-[calc(100%-var(--ctl))] shadow-pop',
                  !canDock && !desktop && (position === 'right' ? 'right-0' : 'left-0'),
                  !canDock && !drawerOpen && !desktop && 'hidden',
                  // A folder from the OS over the column: the list's drop frame, drawn inset
                  folderOver && 'ring-1 ring-inset ring-fg-1/70',
                )}>
                {canDock && (
                  <InspectorSplitter side={position === 'right' || files ? 'right' : 'left'} bounds={sideDragBounds} width={sideWidth}
                    onStart={files || position === 'right' ? undefined : holdTools} onDrag={dragSide} onCommit={commitSide} onReset={resetSide} onCancel={cancelSide} />
                )}
                {desktop && <TitleSpace />}
                {!desktop && (!nav || !canDock) && (
                  <div className="flex h-hdr shrink-0 items-center justify-between gap-gap-half border-b border-line px-pad">
                    <span className="text-2 font-medium text-fg-strong">{t('session.history')}</span>
                    {!canDock && <IconButton onClick={() => closeDrawer()} aria-label={t('common.close')} title={t('common.close')}><X strokeWidth={1.5} /></IconButton>}
                  </div>
                )}
                {/* Docked nav: the first action row is centred on the chat header's line (desktop: the title row holds that line) */}
                <div className={cn('flex min-h-0 flex-1 flex-col px-column-pad py-gap-half', nav && canDock && !desktop && 'pt-[calc((var(--hdr)-var(--row))/2)]', desktop && 'pb-0')}>{sessionsPanel}</div>
                {/* Plugin pieces at the column's foot (plugins/Pieces.tsx), full width, above the settings gear */}
                <SlotPieces slot="sidebar" className="flex shrink-0 flex-col gap-gap-half px-column-pad pt-gap-half" pieceClassName="w-full" />
                {!files && gear}
                {!desktop && nav && p.onOpenSettings && (
                  <div className="shrink-0 border-t border-line p-gap-half">
                    <button type="button" onClick={() => p.onOpenSettings!()}
                      className="flex min-h-row w-full items-center gap-gap rounded-md px-2 text-left text-2 text-fg-1 transition-colors hover:bg-hover focus-visible:bg-hover">
                      <span className="flex size-lead shrink-0 items-center justify-center text-fg-2"><Settings2 className="size-icon" strokeWidth={1.5} /></span>
                      <span className="min-w-0 truncate">{t('session.settings')}</span>
                    </button>
                  </div>
                )}
              </aside>
            </>
          )}
          {/* Desktop, narrow: out of reach while the list page covers it */}
          <div ref={mainColumn} data-sheet={desktop || undefined} inert={(desktop && !canDock && drawerOpen) || undefined}
            // Files layout: the chat lies on the canvas right of the stage (desktop.css), as wide as the user made it. Beside
            // the docked tool panel, panel.css sets its basis without re-rendering Shell on each toggle.
            className={cn('relative flex flex-col', desktop && dockedInspect ? 'min-w-(--chat-fit-min)' : files ? 'min-w-(--files-chat-min)' : 'min-w-0', files ? 'order-3 shrink' : cn(desktop ? 'grow' : 'flex-1', dockedInspect && 'basis-(--tool-main-min)'))}
            style={files ? { width: chatWidth !== undefined ? chatWidthStyle(chatWidth) : 'var(--files-chat-w)' } : undefined}>
            {files && <InspectorSplitter side="right" width={chatWidth} bounds={filesBounds} onDrag={dragChat} onCommit={commitChat} onReset={resetChat} onCancel={cancelChat} />}
            {/* Covered by the overlay inspector: out of the tab order and the accessibility tree meanwhile */}
            <div inert={overlayInspect || undefined} aria-hidden={overlayInspect || undefined} className="contents">
            <Header
              title={desktop && p.noProject ? '' : p.title}
              // Desktop start page: the project after the title is a dropdown that starts the empty session over there
              projectPick={start.shown && p.cwd ? <ProjectPick cwd={p.cwd} projects={startProjects} home={p.home} onPick={cwd => startOver(folderAgent(cwd), cwd)} onOpenOther={on.pickFolder ? addProject : undefined}
                chat={chatHere} chats={p.chats} onChat={p.chats && !chatHere ? startChat : undefined} /> : undefined}
              placeName={chatHere ? t('session.group.chats') : undefined}
              sessions={position === 'hidden' ? side.sessions : EMPTY_SESSIONS}
              activeSession={activeSummary}
              activeInBranch={activeInBranch}
              categories={p.categories}
              agent={p.agent}
              agents={startAgents}
              forkAgentsFor={agentsForCwd}
              accounts={p.accounts}
              accountId={p.accountId}
              remoteAuth={p.remoteAuth}
              runDevice={p.runDevice}
              canTakeOverLocal={canTakeOverLocal}
              canFork={!isPluginView && !!on.forkSession && (!!p.earlier || hasForkableTurn(held.turns, held.running))}
              activeSessionId={p.activeSessionId}
              workspace={p.workspace}
              sessionScope={desktop ? 'all' : p.sessionScope}
              nativeSessions={p.nativeSessions}
              on={handlers}
              onToggleDrawer={toggleDrawer}
              drawerOpen={drawerOpen}
              narrow={desktop && !canDock}
              sessionPanel={position}
              sessionPanelDocked={canDock && !(desktop && columnHidden)}
              sessionNav={nav && canDock && !(desktop && columnHidden)}
              // Files layout: the gear stands under the explorer, so settings come to the header while that is folded
              gearDocked={files ? !explorerHidden : undefined}
              onOpenSettings={p.onOpenSettings}
              cwd={p.noProject ? undefined : p.cwd}
              onNewIn={desktop ? newHere : undefined}
              pluginView={p.pluginView}
              onFloatSideChat={side.floatActive}
              onForkSideChat={side.createForSession ? (a, sid) => (sid ? side.createForSession!(sid, a) : side.create?.(a)) : side.create}
              onFloatSession={side.floatSession}
              floatingSideIds={side.floatingIds}
            />
            </div>
            <div className="relative flex min-h-0 flex-1 flex-col">
              {desktop && p.noProject && <NoProject onOpen={on.pickFolder ? addProject : undefined} onChat={p.chats ? newChat : undefined} />}
              {/* The thread's toast stack is hidden with the thread: the start page shows the shell's own (an unknown session link) */}
              {desktop && p.noProject && <ShellToasts open={on.revealPath} />}
              {/* The overlay inspector replaces this block visually; it stays mounted (scroll + draft survive) but inert */}
              <div inert={overlayInspect || (desktop && p.noProject) || undefined} aria-hidden={overlayInspect || (desktop && p.noProject) || undefined} className={cn('flex min-h-0 flex-1 flex-col', desktop && p.noProject && 'hidden')}>
                <div className="relative flex min-h-0 flex-1 flex-col">
                  {chatFind && (
                    <ChatFind
                      root={threadContent}
                      sessionId={p.activeSessionId}
                      initialQuery={chatFind.query}
                      focusSeq={chatFind.seq}
                      bridge={searchBridge}
                      onClose={() => setChatFind(undefined)}
                    />
                  )}
                  <QuoteToolbar root={threadContent} session={p.activeSessionId} onShare={shareSelection} extra={side.extra} />
                  <PlanDocumentContext.Provider value={planDoc}>
                    <HistoryContext.Provider value={history}>
                    <HistoryComposerContext.Provider value={history?.editing !== undefined ? composerProps : undefined}>
                      <OpenToolFileContext.Provider value={openToolFile}>
                      <WidgetPromptContext.Provider value={widgetPrompt}>
                        <TurnActionsContext.Provider value={turnActions}>
                          <SidekickModelsContext.Provider value={sidekickModels}>
                          <SidekickInlineContext.Provider value={sidekickInline}>
                          <PromptMarksContext.Provider value={promptMarks}>
                          <SideSourceContext.Provider value={side.sources}>
                          <Thread session={p.activeSessionId} fontSizes={p.look && `${p.look.uiFontSize}/${p.look.codeFontSize}`} turns={held.turns} running={held.running} wide={wide} replayKey={p.replayKey} catchingUp={p.catchingUp} blobUrl={blobUrl} contentRef={contentRef} commands={p.commands} summons={summons}
                            subagents={p.subagents} onInspect={onInspect} onFailureAction={failureAction}
                            forkedFrom={p.forkedFrom} agents={p.agents} agentId={p.agent.id}
                            onPermission={onPermission} searchBridge={searchBridge} linkTarget={p.linkTarget} viewActive={viewActive && !overlayInspect}
                            earlier={p.earlier} beforePrepend={p.beforePrepend} onLoadEarlier={viewActive && !overlayInspect ? p.onLoadEarlier : undefined} />
                          </SideSourceContext.Provider>
                          </PromptMarksContext.Provider>
                          </SidekickInlineContext.Provider>
                          </SidekickModelsContext.Provider>
                        </TurnActionsContext.Provider>
                      </WidgetPromptContext.Provider>
                      </OpenToolFileContext.Provider>
                    </HistoryComposerContext.Provider>
                    </HistoryContext.Provider>
                  </PlanDocumentContext.Provider>
                  <div
                    data-plan-dock
                    className={cn('pointer-events-none absolute inset-x-0 bottom-0 z-10', wide && a.composer === 'island' && 'mx-auto w-full max-w-[calc(var(--chat-w)+2*var(--page))]')}
                  >
                    {/* A held prompt already owns a Working row. A switch between starting sessions restarts the notice's delay. */}
                    {!isPluginView && !held.running && <ConnectingNotice key={p.activeSessionId} status={p.status} agent={p.agent} />}
                    <div ref={planDock}>
                      {/* Plugin pieces on the dock's top edge (plugins/ComposerAbove.tsx): over the plan card when there
                          is one, else over the question, the queue or the composer, never on top of their controls. Inside
                          the measured dock, so the transcript's clearance keeps the last reply's actions clear of them */}
                      <ComposerAbove running={p.running} waiting={waitingOnUser} />
                      {/* The session goal heads the floating to-do card, so the dock keeps one silhouette */}
                      <PlanBar key={`plan:${p.activeSessionId}`} entries={dockEntries} running={p.running} catchingUp={p.catchingUp}
                        goal={p.goal} goalActions={p.goalActions} onGoalAction={goalAction} />
                    </div>
                  </div>
                  {/* Plugin rails in the margin beside the conversation column, only while it has room (plugins/Pieces.tsx) */}
                  <SessionRail />
                  {(toasts.length > 0 || shellToasts.length > 0) && (
                    <div ref={toastRef} className="pointer-events-none absolute inset-x-0 bottom-[calc(var(--gap)+var(--thread-dock-height,0px))] z-10 flex flex-col items-center gap-1 px-page">
                      {toasts.map(t => <Toast key={t.key} text={t.text} icon={t.icon} ttl={t.ttl} onUndo={t.undo} onClose={() => dropToast(t.key)} />)}
                      {/* The desktop's host toasts, and on every host what the page raises itself (a plugin button failing) */}
                      <ShellToastItems open={on.revealPath} />
                    </div>
                  )}
                </div>
                {/* Every surface under the thread (question, alert, notice, queue, composer) shares the DockStack rhythm; none carries its own outer margin */}
                <DockStack className={cn(wide && a.composer === 'island' && 'mx-auto w-full max-w-[calc(var(--chat-w)+2*var(--page))]')} data-start-dock={desktop || undefined}>
                  {/* Pick who answers before handling that agent's notice. Keep it mounted across empty-session switches. */}
                  {start.mounted && <StartPicker open={start.shown} agents={startAgents} current={p.agent.id} onPick={agent => startOver(agent)} />}
                  {!watching && question && on.answer && questionKey && <Questions key={questionKey} draftKey={questionKey} block={question} subtitle={questionSubtitle}
                    onAnswer={(blockId, answers, skip, images) => on.answer!(p.activeSessionId!, blockId, answers, skip, images)} />}
                  {alertTurn && (
                    <Alert
                      turn={alertTurn}
                      onRetry={on.retryTurn}
                      onCompact={p.commands?.some(c => c.name === 'compact') ? on.compact : undefined}
                      onContinue={() => on.send(t('alert.continueText'), [])}
                      onDismiss={() => setDismissedAlert(alertKey)}
                      onNewSession={() => on.newSession(folderAgent(p.cwd))}
                    />
                  )}
                  {!isPluginView && !draftOnly && <MemoNotice
                    status={p.status} error={p.error} errorNote={p.errorNote} agent={p.agent} authMethods={p.authMethods}
                    accounts={noticeAccounts} accountId={p.accountId}
                    accountAction={p.accountAction} remoteAuth={p.remoteAuth} remoteHost={remoteHost} install={p.agentInstall} installingAgent={p.installingAgent}
                    onLogin={on.login} onRetry={on.retry} onNewSession={onNoticeNewSession}
                    onSelectAccount={on.selectAccount} onAddAccount={onNoticeAddAccount}
                    onAddAccountKey={onNoticeAddAccountKey}
                    onUnlock={onNoticeUnlock}
                    onTakeOver={takeOver}
                    onRunHere={runHere}
                    onInstall={installHere}
                    onCancelInstall={cancelInstallHere}
                    onInstallInTerminal={installTerminalHere}
                    onOpenExternal={on.openExternal}
                  />}
                  {!watching && held.queued?.length && p.activeSessionId
                    ? <MemoQueue key={`queue:${p.activeSessionId}`} items={held.queued} composer={composerProps} blobUrl={blobUrl} on={queueHandlers} />
                    : null}
                  {/* Sibling keys include the component role; duplicate session-only keys leave stale queue rows after reconciliation. */}
                  {/* The sidekick is the lead's own second hand: the model chip lights its half while it works, and only
                      summoned helpers count towards the graph's entry */}
                  {isPluginView
                    ? (pluginComposer
                      ? <Composer resetKey={p.activeSessionId} {...composerProps} draftKey={p.activeSessionId} sessionId={p.activeSessionId} main shareSelection={false}
                          sidekickLive={false} promptHistory={recalledPrompts} toolbarStart={false} />
                      : p.pluginView?.gate ? <PluginViewGate pluginView={p.pluginView} /> : null)
                    : <Composer resetKey={p.activeSessionId} {...composerProps} draftOnly={draftOnly} draftKey={p.activeSessionId} sessionId={p.activeSessionId} main shareSelection={p.shareEditorSelection}
                        sidekickLive={sidekickLive} promptHistory={recalledPrompts} toolbarStart={mainToolbarStart} />}
                </DockStack>
                {side.windows}
              </div>
            </div>
            {/* The overlay inspector takes the whole column, header included, so the child's title replaces the session's */}
            {overlayInspect && inspect !== undefined && inspectNode !== undefined && p.activeSessionId !== undefined && (
              <div data-subagent-panel="overlay" className="absolute inset-0 z-20 flex flex-col bg-bg-0">
                {/* Outside the thread's providers: file references in the child's rows open like the thread's own */}
                <OpenToolFileContext.Provider value={openToolFile}>
                <PromptMarksContext.Provider value={subagentPromptMarks}>
                <SectionBoundary name="subagent-inspector" resetKey={inspectNode.id} action={{ label: safeT('common.close', 'Close'), onClick: () => setInspect(undefined) }}>
                  <SubagentInspector mode="overlay" node={inspectNode} transcript={inspectTranscript} onClose={() => setInspect(undefined)}
                    onCancel={!watching && inspectNode.controls.cancel && on.cancelSubagent ? () => on.cancelSubagent!(p.activeSessionId!, inspectNode.id) : undefined}
                    onPermission={onPermission} question={watching ? undefined : inspectNode.question}
                    questionKey={inspectNode.question && questionDraftKey(p.activeSessionId, inspectNode.question.id, inspectNode.id)}
                    onAnswer={on.answer ? (blockId, answers, skip, images) => on.answer!(p.activeSessionId!, blockId, answers, skip, images) : undefined}
                    wide={wide} blobUrl={blobUrl} diffSource={fetchSubagentDiffSource} stopCommand={stopSubagentCommand} />
                </SectionBoundary>
                </PromptMarksContext.Provider>
                </OpenToolFileContext.Provider>
              </div>
            )}
            {/* Desktop, narrow: the sheet dims as the list page slides over it, the dim moving with the sheet (its corners) */}
            {desktop && !canDock && <div data-sheet-dim aria-hidden="true" className="pointer-events-none absolute inset-0 z-40 bg-scrim/45" />}
          </div>
          {dockedInspect && inspect !== undefined && (
            // Desktop: its card (beside the sheet) or its place on the canvas (files layout) comes from desktop.css
            <aside ref={inspectorPane} data-subagent-panel="docked" className={cn('relative flex w-subagent-pane shrink-0 flex-col', !desktop && 'border-l border-line bg-bg-0', files ? 'order-4' : 'order-last')}
              style={paneWidth !== undefined ? { width: paneWidthStyle(paneWidth) } : undefined}>
              <InspectorSplitter width={paneWidth} bounds={paneBounds} onStart={holdTools}
                onDrag={dragPane} onCommit={setPreferredPane} onReset={resetPane} onCancel={cancelPane} />
              <OpenToolFileContext.Provider value={openToolFile}>
              <PromptMarksContext.Provider value={subagentPromptMarks}>
              <SectionBoundary name="subagent-inspector" resetKey={inspectNode?.id} action={{ label: safeT('common.close', 'Close'), onClick: () => setInspect(undefined) }}>
                <SubagentInspector mode="docked" node={inspectNode} transcript={inspectTranscript} onClose={() => setInspect(undefined)}
                  onCancel={!watching && inspectNode.controls.cancel && on.cancelSubagent ? () => on.cancelSubagent!(p.activeSessionId!, inspectNode.id) : undefined}
                  onPermission={onPermission} wide={wide} blobUrl={blobUrl} diffSource={fetchSubagentDiffSource} stopCommand={stopSubagentCommand} />
              </SectionBoundary>
              </PromptMarksContext.Provider>
              </OpenToolFileContext.Provider>
            </aside>
          )}
          {panelEnabled && (
            <SectionBoundary name="tool-panel" resetKey={`${files ? 'files' : 'dock'}:${panelRoot ?? ''}`}>
              <Suspense fallback={null}>
                {panelRoot && files
                  ? <LazyFilesLayout sessionId={p.activeSessionId!} root={panelRoot} scmFoldersKey={scmFoldersKey} running={p.running} searchFiles={on.searchFiles} openEditor={openInEditor} bounds={filesBounds}
                      openPlan={openPlanInEditor} shareSelection={p.shareEditorSelection} foot={gear} sessionsShown={!columnHidden} onToggleSessions={toggleSessions} context={contextTab} active={viewActive} />
                  : <LazyToolPanelDock sessionId={p.activeSessionId} cwd={panelRoot} scmFoldersKey={scmFoldersKey} running={p.running} narrow={!canDock} sheet={mainColumn}
                      searchFiles={on.searchFiles} openEditor={openInEditor} openPlan={openPlanInEditor} shareSelection={p.shareEditorSelection} context={contextTab} active={viewActive} />}
              </Suspense>
            </SectionBoundary>
          )}
          {/* Last, so it stays over the drawer of a narrow window. The files layout's left column is the explorer */}
          {desktop && <MemoTitleRow onBack={titleBack} onForward={titleForward} active={viewActive} column={titleColumn} />}
        </div>
        {graphMounted.current && (
          <Suspense fallback={null}>
            <MemoSubagentGraph nodes={summoned} sessionTitle={p.title} open={graphOpen && helpers > 0} onOpenChange={setGraphOpen} onInspect={onInspect} selectedId={inspectNode?.id} />
          </Suspense>
        )}
        {filePreview && (
          <Lightbox src={filePreview.src} name={filePreview.name} mimeType={filePreview.mimeType} path={filePreview.path}
            openInEditor={openInEditor ? () => openInEditor(filePreview.path) : undefined} onClose={() => setFilePreview(null)} />
        )}
        {sharePayload && (
          <Suspense fallback={null}>
            <LazySharePreviewDialog payload={sharePayload} onClose={() => setSharePayload(undefined)} />
          </Suspense>
        )}
        {remotePick && <RemoteFolderDialog alias={remotePick} onClose={() => setRemotePick(undefined)}
          onAdd={folder => { setRemotePick(undefined); openProject(folder); }} />}
        {editingProject && on.categoryOp && <ProjectDialog cwd={editingProject} meta={p.categories?.projectMeta?.[editingProject]} home={p.home}
          onPickFolder={on.pickFolder} onSave={op => on.categoryOp?.(op)} onRemove={() => on.categoryOp?.({ op: 'removeProject', cwd: editingProject })}
          onClose={() => setEditingProject(undefined)} />}
        {findOpen && <SessionFindDialog sessions={side.sessions} agents={p.agents} activeId={p.pendingSessionId ?? p.activeSessionId}
          cwd={p.cwd ?? p.workspace} categories={p.categories} chats={p.chats} initial={lastFind.current}
          search={on.findSessions} onSelect={openSession} onClose={draft => { lastFind.current = draft; setFindOpen(false); }} />}
        {quickOpen && (
          <QuickOpen searchFiles={on.searchFiles} onOpenFile={path => openQuickFile(path, filePanelRoot, openToolFile)} onClose={() => setQuickOpen(false)} />
        )}
      </DiffSourceContext.Provider>
      </CommandStopContext.Provider>
      </AsyncTaskStopContext.Provider>
      </ToolFileActionsContext.Provider>
      </FileStagerContext.Provider>
      </OpenBlobContext.Provider>
      </BlobUrlContext.Provider>
      </ShellLayerContext.Provider>
      </SkillDescriptionContext.Provider>
      </SessionTitleContext.Provider>
      </OpenSessionContext.Provider>
      </ThemeContext.Provider>
    </AppearanceContext.Provider>
    </DesktopContext.Provider>
  );
});

const FRESH_MS = 2400;
