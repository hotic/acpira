import { lazy, memo, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type ReactNode } from 'react';
import { Archive, Check, CircleAlert, Folder, Network, Paperclip, Settings2, X } from 'lucide-react';
import type { AccountInfo, AgentBlock, AgentId, AgentInfo, AgentTurn, ConfigControl, ForkOrigin, AuthMethodInfo, CategoryOp, Draft, FailureAction, FullDiffSource, GoalAction, ImageDraft, NativeSessionInfo, PermissionBlock, PlanDocumentBlock, QuestionAnswers, QuestionBlock, QueuedPrompt, SessionCategories, SessionControls, SessionGoal, SessionStatus, SessionSummary, SlashCommand, Turn, Usage } from '@acpira/shared/transcript';
import type { SubagentSummary } from '@acpira/shared/subagents';
import type { ModelMemory, ModelShapes } from '@acpira/shared/modelShapes';
import type { HiddenMap, SessionScope } from '@acpira/shared/settings';
import type { AccountAction, AddAccountVia, AgentInstallProgress, EditTurnRequest, ExportFormat, FileHit, NativeSessionsState, SessionHit } from '@acpira/shared/protocol';
import { isPluginViewId, type PluginSessionView } from '@acpira/shared/plugins';
import { AppearanceContext, appearanceDataAttrs, type Appearance } from '../appearance';
import { lookAttrs, ThemeContext, type ShellLook, type Theme } from '../look';
import { t, useLocale } from '../i18n';
import { ShellLayerContext } from '../ui/Popover';
import { useShellLayer } from '../ui/Overlay';
import { cn } from '../ui/cn';
import { agentUpdates } from '../ui/UpdateDot';
import { DockStack } from '../ui/DockStack';
import { Chip, IconButton } from '../ui/Button';
import { useScrollReveal } from '../ui/useScrollReveal';
import { useStableList } from '../ui/useStableList';
import { Header } from '../chat/Header';
import { SessionList, projectName } from '../chat/SessionList';
import { isChatFolder, type MoveTarget } from '../chat/sessionTree';
import { HistoryComposerContext, HistoryContext } from '../chat/HistoryMessage';
import { QuoteToolbar } from '../chat/QuoteToolbar';
import { Composer, type ComposerProps } from '../chat/Composer';
import type { MentionPersona } from '../chat/Mention';
import { ConnectingNotice, Notice } from '../chat/Notice';
import { Toast } from '../ui/Toast';
import { writeClipboardLater } from '../ui/useCopied';
import { sessionLink } from '@acpira/shared/sessionLinks';
import { sessionLinkBase } from '../chat/sessionLinkBase';
import type { SessionCopyKind } from '../chat/SessionMenu';
import { Alert, isShortStop } from '../chat/Alert';
import { Questions, type OnAnswer } from '../chat/Questions';
import { PlanBar } from '../chat/PlanBar';
import { dockPlan } from '../chat/dockPlan';
import { PlanDocumentContext } from '../chat/PlanDocument';
import { pendingPlanReview, reviseOption } from '../chat/planReview';
import { Queue, type QueueHandlers } from '../chat/Queue';
import { heldPrompt } from '../chat/heldPrompt';
import { compactingNow } from '../chat/usageBreakdown';
import { BUILTIN_AGENT_ID } from '@acpira/shared/providers';
import { composerControls } from '@acpira/shared/composerControls';
import { modelBrand, optionBrand, parseFusionName } from '@acpira/shared/models';
import { imageMimeOf, stagedFileBlob } from '@acpira/shared/attachments';
import { mediaKind, relPath } from '../panel/files';
import { agentsForFolder, launchable, pickFolderAgent } from '@acpira/shared/agentOrder';
import { canRunHere, parseRemoteFolder, sshLocalAgents, type ConnectionView } from '@acpira/shared/remote';
import type { SshLocalMap } from '@acpira/shared/settings';
import { useHostAgentChoicesKey } from '../remote/api';
import { RemoteFolderDialog } from '../remote/RemoteFolderDialog';
import { ProjectDialog } from '../chat/ProjectDialog';
import { COLUMN_HIDDEN_KEY, DesktopContext, desktopOS, desktopShell, pageCaption, postWindowControl, useShellToasts, useWindowLights } from '../desktop';
import { setWebviewState, webviewState } from '../vscodeApi';
import { focusMainComposer, moveDraft } from '../chat/useComposerDraft';
import { ChatFind, type ThreadSearchBridge } from '../chat/ChatFind';
import { QuickOpen } from '../panel/QuickOpen';
import { ProjectPick, StartPicker, usePresence } from '../chat/StartPage';
import { AppMenu, NoProject, ShellToastItems, ShellToasts, TitleRow, TitleSpace, useSessionHistory, type QuickSettings } from './DesktopFrame';
import type { SettingsPage } from '../chrome/settingsPage';
import type { ShellHandlers } from '../chat/shellHandlers';
export type { ShellHandlers };
import { Lightbox } from '../markdown/Lightbox';
import { OpenToolFileContext, AsyncTaskStopContext, CommandStopContext, BlobUrlContext, WidgetPromptContext, DiffSourceContext, FileStagerContext, OpenBlobContext, OpenSessionContext, SessionTitleContext, SkillDescriptionContext, ToolFileActionsContext, resolveSessionPath, type ToolFileActions } from '../markdown/fileLinks';
import { skillDescriptions } from '../chat/slashCommands';
import { TurnActionsContext } from '../chat/TurnActions';
import type { SharePayload } from '../chat/SharePreview';
import { turnShareMeta } from '../chat/turnActionHelpers';
import { InspectorSplitter, capToChat, clamp, fitPaneBounds, usePreferredPaneWidth, type PaneBounds } from '../chat/subagents/InspectorSplitter';
import { markShellResize } from '../panel/api';
import { panel, panelState, usePanelValue } from '../panel/store';
import { terminalView } from '../panel/terminals';
import { useChatPanel } from '../panel/chat';
import type { SubagentGraph } from '../chat/subagents/SubagentGraph';
import { SidekickModelsContext, isSidekick, type SidekickModels } from '../chat/subagents/SidekickRelay';
import { breadcrumb, subagentTitle } from '../chat/subagents/subagentState';
import { ComposerAbove } from '../plugins/ComposerAbove';
import { PluginViewGate } from '../plugins/PluginViewGate';
import { backdropsShown, useSkin } from '../plugins/skin';
import { SessionRail, SlotPieces } from '../plugins/Pieces';
import { registerPanelTabOpener, usePluginPieces } from '../pluginSlots';
import { Thread, isContinue } from './Thread';
import { useShellKeys } from './useShellKeys';
import { useFolderDrop } from './useFolderDrop';
import { useFileStager } from './fileStager';
import { useDrawer } from './useDrawer';
import { paneWidthStyle, useInspectorDock } from './useInspectorDock';
import { useObservedSubagent, type ChildTranscript } from './useObservedSubagent';

export interface ShellProps {
  appearance: Appearance;
  theme: Theme;
  // Rendering preferences from the settings page (fixed theme, font sizes, diff markers, smoothing); the LAB leaves it out
  look?: ShellLook;
  // Lives in the sidebar or the editor area: decides the background level and content width
  host: 'sidebar' | 'editor';
  agent: AgentInfo;
  agents: AgentInfo[];
  // Accounts across all agents; the current session is bound to accountId
  accounts?: AccountInfo[];
  accountId?: string;
  accountAction?: AccountAction;
  agentInstall?: AgentInstallProgress;
  // Another agent currently installing on this engine (blocks starting a second install)
  installingAgent?: string;
  // The session runs in an SSH host's engine (SessionView.remoteAuth): no local terminal can unlock that host's keychain
  remoteAuth?: boolean;
  // That host's CLI availability, kept separate from this machine's settings and install state.
  hostAgents?: AgentInfo[];
  // Option families hidden from the composer menus (acpira.hiddenOptions)
  hidden?: HiddenMap;
  title: string;
  status: SessionStatus;
  error?: string;
  canTakeOver?: boolean;
  authMethods?: AuthMethodInfo[];
  turns: Turn[];
  running: boolean;
  queued?: QueuedPrompt[];
  // A fork's origin while its copied turns are still there (SessionView.forkedFrom): the thread draws the boundary under them
  forkedFrom?: ForkOrigin;
  // The session goal and the controls the agent advertised for it (SessionView.goal / goalActions)
  goal?: SessionGoal;
  goalActions?: GoalAction[];
  // A running command row can be stopped on its own (SessionView.canStopCommands)
  canStopCommands?: boolean;
  controls: SessionControls;
  // Remembered per-model parameters, so a model switch in the history editor shows that model's own
  modelShapes?: ModelShapes;
  // What each sidekick option runs with once picked (SessionView.sidekickShapes)
  sidekickShapes?: ModelShapes;
  // What the user last ran each model with (the model panel's rows)
  modelMemory?: ModelMemory;
  usage?: Usage;
  // The slash commands the agent advertised for this session (available_commands_update): the composer's / menu,
  // and the context panel only gets a compact button when `compact` is among them
  commands?: SlashCommand[];
  compactAt?: number;
  // Settings: the editor's live selection is offered in the main composer
  shareEditorSelection?: boolean;
  // Settings `steerQueued` on an agent that can steer: a queued row's send button steers it into the running turn
  steerQueued?: boolean;
  // Settings `sshLocalAgents`: explicit per-agent overrides for running on this machine in an SSH host folder
  sshLocalAgents?: SshLocalMap;
  // Settings → Subagents, the enabled ones: offered in the composer's @ list and summon menu
  personas?: MentionPersona[];
  sessions: SessionSummary[];
  // The session list's user categories (absent: the list shows no categories)
  categories?: SessionCategories;
  activeSessionId?: string;
  // The session picked while its view is still on the way: the list shows it selected, the last one steps back
  pendingSessionId?: string;
  // Workspace root of the session; attachments are labeled relative to it
  cwd?: string;
  // This window's workspace folder and the list scope setting: the session list filters by them (the LAB leaves both out and shows everything)
  workspace?: string;
  sessionScope?: SessionScope;
  // The import popover's current listing (keyed by the agent it was requested for)
  nativeSessions?: NativeSessionsState;
  // Where attachment blobs are served from (the host's sessions directory as a webview URI); absent in the LAB
  blobBase?: string;
  // Delegated children of this session; their transcripts arrive separately under `${sessionId}:${subagentId}`
  subagents?: SubagentSummary[];
  subagentTranscripts?: Record<string, ChildTranscript>;
  on: ShellHandlers;
  // Opens the settings page (a local view swap, not a host action — hence not part of ShellHandlers), at `page` when given
  onOpenSettings?: (page?: SettingsPage) => void;
  // For replaying the entrance animation: remounts the conversation when it changes
  replayKey?: number | string;
  // The session on screen is a kept copy shown at once on a switch, and the host's reply with what happened while the
  // reader was away has not landed yet: the thread shows that reply in place, without entrances or paced text
  catchingUp?: boolean;
  // The desktop app (packages/ui/desktop.ts): its own window frame, the start page of an empty session, the project registry
  desktop?: boolean;
  // Mounted on the way back from the settings page, whose rail stood where the column does: a column the window keeps
  // folded comes up open and folds away, instead of the sheet jumping to the window's edge
  fromSettings?: boolean;
  // Desktop: the theme and language the gear menu switches in place (chat/DesktopFrame.tsx AppMenu)
  quickSettings?: QuickSettings;
  // Desktop: the engine has no project to show a session of (noSession), so the sheet asks for a folder
  noProject?: boolean;
  // The user's home folder: the start page's project paths shorten it to ~
  home?: string;
  // Desktop: where chats' folders live (InitState.chats); a session in one belongs to no project
  chats?: string;
  // The staged sample session the interface tour plays over (welcome/SampleShell.tsx): its folder is not real, so the tool
  // panel, which would ask the engine about it, stays away
  sample?: boolean;
  // Kept mounted under another full-window view (Settings) so browser tabs and terminals stay alive across settings visits
  viewHidden?: boolean;
  // Metadata of a hosted plugin virtual view (`plugin:<plugin>:<id>`): swaps the composer for a gate or plugin-routed composer
  pluginView?: PluginSessionView;
}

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
const EMPTY_CONTROLS: SessionControls = { modes: [], options: [] };

// Local copies of tiny panel helpers so Shell does not statically pull ToolPanel / FileViewer into the chat entry chunk.
const MOVE_MS = 400;
function projectPath(root: string, path: string): string | undefined {
  if (path === '~' || /^~[\\/]/.test(path)) return undefined;
  if (/^([a-z]:)?[\\/]/i.test(path)) return relPath(parseRemoteFolder(root)?.path ?? root, path);
  const rel = path.replace(/\\/g, '/').replace(/^\.\//, '');
  return rel.startsWith('../') ? undefined : rel;
}
function holdToolPanelWidth(shell: Element | null) {
  const wrap = shell?.querySelector<HTMLElement>(':scope > [data-tool-panel-wrap][data-shown]:not([data-moving])');
  if (!wrap) return;
  const shown = Math.round(wrap.getBoundingClientRect().width);
  const chosen = panelState().width ?? Number.parseFloat(getComputedStyle(wrap).getPropertyValue('--tool-panel-w'));
  if (shown < chosen - 1) panel.setWidth(shown);
}

// Cold desktop panels, inspectors, and modals split out of the initial chat chunk; desktop preloads its active panel eagerly.
const loadToolPanel = () => import('../panel/ToolPanel');
const loadFileViewer = () => import('../panel/FileViewer');
const loadFilesLayout = () => import('./FilesLayout');
const loadSubagentInspector = () => import('../chat/subagents/SubagentInspector');
const loadSubagentGraph = () => import('../chat/subagents/SubagentGraph');
// Kick off the desktop panel chunk at module init so it loads in parallel with engine init (no 1-frame suspense flash).
if (desktopShell()) void loadToolPanel();

const LazyToolPanelDock = lazy(() => loadToolPanel().then(m => ({ default: m.ToolPanelDock })));
const LazyFilesLayout = lazy(() => loadFilesLayout().then(m => ({ default: m.FilesLayout })));
const LazySubagentInspector = lazy(() => loadSubagentInspector().then(m => ({ default: m.SubagentInspector })));
const LazySubagentGraph = lazy(() => loadSubagentGraph().then(m => ({ default: m.SubagentGraph })));
const LazySharePreviewDialog = lazy(() => import('../chat/SharePreview').then(m => ({ default: m.SharePreviewDialog })));

interface TurnExtras {
  blocks: AgentBlock[];
  length: number;
  permissions: PermissionBlock[];
  plans: PlanDocumentBlock[];
  steers: string[];
}

// Per-turn cache keyed by immutable AgentTurn reference so streaming only scans the active turn's blocks.
const turnExtrasCache = new WeakMap<AgentTurn, TurnExtras>();

function turnExtras(turn: AgentTurn): TurnExtras {
  const cached = turnExtrasCache.get(turn);
  if (cached && cached.blocks === turn.blocks && cached.length === turn.blocks.length) return cached;
  const permissions: PermissionBlock[] = [];
  const plans: PlanDocumentBlock[] = [];
  const steers: string[] = [];
  for (const b of turn.blocks) {
    if (b.type === 'permission') permissions.push(b);
    else if (b.type === 'plan_document') plans.push(b);
    else if (b.type === 'steer' && b.text.trim()) steers.push(b.text);
  }
  const entry: TurnExtras = { blocks: turn.blocks, length: turn.blocks.length, permissions, plans, steers };
  turnExtrasCache.set(turn, entry);
  return entry;
}

// Same value semantics as SidekickRelay's useSidekickModels, memoized on [options, agent] so stream pushes skip scanning controls.
function useMemoSidekickModels(options: ConfigControl[], agent?: string): SidekickModels {
  const prev = useRef<{ key: string; value: SidekickModels } | undefined>(undefined);
  return useMemo(() => {
    const { models, sidekick } = composerControls(options);
    const control = models[0];
    const picked = control?.options.find(o => o.id === control.value);
    const pair = picked && parseFusionName(picked.name)?.lead;
    const lead = pair ? { name: pair, brand: modelBrand(pair) } : picked ? { name: picked.name, brand: optionBrand(picked) } : undefined;
    const list = sidekick[0]?.options ?? [];
    const key = [agent, lead?.name, lead?.brand, ...list.flatMap(o => [o.id, o.name])].join('\u0000');
    if (prev.current && prev.current.key === key) return prev.current.value;
    const value: SidekickModels = { lead, names: new Map(list.map(o => [o.id, o.name])), agent };
    prev.current = { key, value };
    return value;
  }, [options, agent]);
}

const sideWidthStyle = (w: number) => `clamp(var(--session-pane-min), ${w}px, calc(100% - var(--session-main-min)))`;
const chatWidthStyle = (w: number) => `clamp(var(--files-chat-min), ${w}px, var(--files-chat-max))`;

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

// Chat and optional session column share one webview. Width determines docking in both host surfaces.
export const Shell = memo(function Shell(p: ShellProps) {
  const { appearance: a, on } = p;
  const wide = p.host === 'editor';
  const root = useRef<HTMLDivElement>(null);
  useShellLayer(root);
  const sessionPanel = useRef<HTMLElement>(null);
  const desktop = !!p.desktop;
  const { shown: skin, leaving: leavingSkin } = useSkin();
  // The desktop app has no position setting (its column folds from the title row), so a value written earlier cannot strand it
  const position = desktop ? 'left' : p.look?.sessionListPosition ?? (a.sessions === 'drawer' ? 'left' : 'hidden');
  const [canDock, setCanDock] = useState(false);
  // Desktop: what the window centres on (acpira.desktopLayout). The files layout (panel/FilesLayout.tsx) needs a project to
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
  // The dock height becomes the transcript's scroll clearance and the toast offset. Both are written
  // onto the consumers themselves: a custom property on their shared ancestor is inherited, so every
  // dock resize — each frame of the fold animation — would restyle the whole transcript.
  const contentRef = useCallback((el: HTMLDivElement | null) => {
    threadContent.current = el;
    if (!el) return;
    // The dock survives a session switch; measure its new contents before the thread's first bottom pin.
    // Waiting for its observer gives the new thread the previous session's clearance for one painted frame.
    dockHeight.current = Math.round(planDock.current?.getBoundingClientRect().height ?? 0);
    el.style.paddingBottom = threadClearance(dockHeight.current);
    toastLayer.current?.style.setProperty('--thread-dock-height', `${dockHeight.current}px`);
  }, []);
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
      dockHeight.current = height;
      const content = threadContent.current;
      if (content) content.style.paddingBottom = threadClearance(height);
      toastLayer.current?.style.setProperty('--thread-dock-height', `${height}px`);
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(dock);
    return () => observer.disconnect();
  }, []);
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
  const [editing, setEditing] = useState<{ sessionId: string; index: number; turnId?: string }>();
  useEffect(() => setEditing(undefined), [p.activeSessionId]);
  // The subagent inspector: one open child at a time, docked beside the column when it is wide enough.
  // The docked pane's width is the user's (drag its left edge), clamped by CSS so the conversation keeps --subagent-main-min.
  const mainColumn = useRef<HTMLDivElement>(null);
  const inspectorPane = useRef<HTMLElement>(null);
  const { canDockInspector, paneWidth, paneBounds, dragPane, cancelPane, resetPane, setPreferredPane } = useInspectorDock(mainColumn, inspectorPane);
  // The session column's drag, on the left of the conversation layout: its right edge borders the chat, so widening takes
  // from the chat as well (unfolding keeps sideBounds, the column may squeeze the tool panel to open at its width)
  const sideDragBounds = useCallback(
    (): PaneBounds => files || position === 'right' ? sideBounds() : capToChat(sideBounds(), sessionPanel.current, mainColumn.current),
    [sideBounds, files, position]);
  // Both edges that border the chat start their drag with the tool panel at the width it shows (panel/ToolPanel.tsx)
  const holdTools = useCallback(() => holdToolPanelWidth(root.current), []);
  // Desktop, files layout: the chat's width is the user's (drag its left edge, over the stage's rim), kept with the tool
  // panel's state; the stage keeps --stage-min of the room the two share
  const chatW = usePanelValue(s => s.chatW);
  const chatWRef = useRef(chatW);
  chatWRef.current = chatW;
  const chatBounds = useCallback((): PaneBounds => {
    const element = mainColumn.current ?? document.documentElement;
    const px = (name: string) => Number.parseFloat(getComputedStyle(element).getPropertyValue(name));
    const stage = root.current?.querySelector<HTMLElement>('[data-stage]');
    return fitPaneBounds(mainColumn.current, { min: px('--files-chat-min'), max: Math.min(px('--files-chat-max'), element.offsetWidth + (stage?.offsetWidth ?? 0) - px('--stage-min')), initial: px('--files-chat-w') }, px('--files-chat-max'));
  }, []);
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
  const [inspect, setInspect] = useState<{ sessionId?: string; id: string }>();
  const [graphOpen, setGraphOpen] = useState(false);
  useEffect(() => setGraphOpen(false), [p.activeSessionId]);
  useEffect(() => setInspect(undefined), [p.activeSessionId]);
  // A summoned thread is one conversation: whichever round's row was clicked, the inspector shows its newest round,
  // whose transcript carries every earlier round, and follows a round started while it is open
  const requestedNode = useMemo(() => {
    if (inspect === undefined || inspect.sessionId !== p.activeSessionId) return undefined;
    const picked = p.subagents?.find(n => n.id === inspect.id);
    const thread = picked?.harness?.thread;
    if (thread === undefined) return picked;
    return p.subagents!.reduce((latest, n) => n.harness?.thread === thread && n.harness.round > latest.harness!.round ? n : latest, picked!);
  }, [inspect, p.subagents, p.activeSessionId]);
  const { node: inspectNode, transcript: inspectTranscript } = useObservedSubagent(p.activeSessionId, requestedNode,
    requestedNode && p.subagentTranscripts?.[`${p.activeSessionId}:${requestedNode.id}`], on) ?? {};
  // Summoned helpers (the graph and its entry: sidekick rounds live in the transcript alone) and whether the lead's
  // sidekick holds the baton right now
  const summoned = useMemo(() => p.subagents?.filter(s => !isSidekick(s)) ?? EMPTY_SUBAGENTS, [p.subagents]);
  const helpers = summoned.length;
  const hasSubagents = !!p.subagents?.length;
  // Preload subagent chunks in the background once a session actually spawns subagents so opening is instant.
  useEffect(() => {
    if (!hasSubagents) return;
    void loadSubagentInspector();
    void loadSubagentGraph();
  }, [hasSubagents]);
  const graphMounted = useRef(false);
  if (graphOpen && helpers > 0) graphMounted.current = true;
  // Rounds Acpira summoned work on after the lead's turn ended; the user's stop still cancels them (`cancel_turn`),
  // so the composer keeps its stop while one runs. Native children are left out: their CLI may not take a stop
  const relayLive = !!p.subagents?.some(s => s.harness && s.state === 'running' && !s.cancelRequested);
  const stoppable = p.running || relayLive;
  const sidekickLive = !!p.subagents?.some(s => isSidekick(s) && s.state === 'running');
  const sidekickModels = useMemoSidekickModels(p.controls.options, p.agent.id);
  // Desktop docking follows the window tier, not the room left after opening another pane.
  // The inspector and the other columns share that room without replacing the main conversation.
  const dockInspector = desktop ? canDock : canDockInspector;
  const overlayInspect = inspectNode !== undefined && !dockInspector;
  // Wide enough: the child docks beside the column. The shell carries it as data-subagent-docked for desktop.css and
  // panel.css: a :has() over the pane's presence kept matching in the desktop app's WKWebView after the pane was
  // removed, which left the header without the pinned panel toggle's room
  const dockedInspect = inspectNode !== undefined && dockInspector && p.activeSessionId !== undefined;
  const needShellW = desktop && dockedInspect;
  needShellWRef.current = needShellW;
  useLayoutEffect(() => {
    const element = root.current;
    if (!element) return;
    if (needShellW) {
      const w = shellWidthRef.current || element.clientWidth;
      if (w > 0 && writtenShellWRef.current !== w) {
        writtenShellWRef.current = w;
        element.style.setProperty('--shell-w', `${w}px`);
      }
    } else if (writtenShellWRef.current !== -1) {
      writtenShellWRef.current = -1;
      element.style.removeProperty('--shell-w');
    }
  }, [needShellW]);
  useEffect(() => { if (inspect !== undefined && requestedNode === undefined) setInspect(undefined); }, [inspect, requestedNode]);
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
    // The link and the folder are written inside the click; the Markdown is handed over as pending text (writeClipboardLater)
    copySession: (id, what) => {
      const cwd = sessionsRef.current.find(s => s.id === id)?.cwd || (id === p.activeSessionId ? cwdRef.current : undefined);
      const write = what === 'link' ? navigator.clipboard.writeText(sessionLink(id, sessionLinkBase()))
        : what === 'cwd' ? (cwd ? navigator.clipboard.writeText(cwd) : Promise.reject(new Error('no working directory')))
        : on.sessionMarkdown ? writeClipboardLater(() => on.sessionMarkdown!(id)) : Promise.reject(new Error('unavailable'));
      copied(write, t(`session.copied.${what}`));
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
  const alertKey = `${p.activeSessionId}:${p.turns.length}`;
  const [dismissedAlert, setDismissedAlert] = useState<string>();
  const alertTurn = !isPluginView && !p.running && p.status === 'ready' && lastTurn?.role === 'agent' && isShortStop(lastTurn) && dismissedAlert !== alertKey ? lastTurn : undefined;
  // The agent's open question card sits above the composer while the turn waits on it; a resolved card stays in the message as the record.
  // A child's open card pins the same slot, tagged with the delegation chain it arrived through
  const rootQuestion = p.running && lastTurn?.role === 'agent' ? lastTurn.blocks.find((b): b is QuestionBlock => b.type === 'question' && !b.outcome) : undefined;
  const childQuestion = p.subagents?.find(n => n.question);
  const question = isPluginView ? undefined : (rootQuestion ?? childQuestion?.question);
  // The session waits on the user: a question, or a permission request in the last reply (what plugin pieces hear)
  const waitingOnUser = !!question || (lastTurn?.role === 'agent' && lastTurn.blocks.some(b => b.type === 'permission'));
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
  const startAgents = useMemo(() => agentsForFolder(p.agents, p.cwd, p.hostAgents, localFor(p.cwd), offersFor(p.cwd)), [p.agents, p.cwd, p.hostAgents, localFor, offersFor]);
  const currentAgent = launchable(p.agents).some(x => x.id === p.agent.id && x.available !== false) ? p.agent.id : undefined;
  const folderAgent = useCallback((dir?: string): AgentId | undefined => (
    pickFolderAgent(p.agents, p.agent.id, dir ?? p.cwd, p.cwd, p.hostAgents, localFor(dir ?? p.cwd), offersFor(dir ?? p.cwd))
  ), [p.agents, p.agent.id, p.cwd, p.hostAgents, localFor, offersFor]);
  const remoteHost = p.remoteAuth && p.cwd ? parseRemoteFolder(p.cwd)?.alias : undefined;
  // A session running in an SSH host's engine whose agent can run on this machine (`canRunHere`): offer to run it here
  // instead, even when `sshLocalAgents` is already on for new sessions. Scan turns lazily on click instead of per chunk.
  const turnsRef = useRef(p.turns);
  turnsRef.current = p.turns;
  const canOfferRunHere = Boolean(on.runHere && p.remoteAuth && p.cwd && parseRemoteFolder(p.cwd) && p.agents.some(a => a.id === p.agent.id && canRunHere(a)));
  const runHere = useMemo(() => {
    if (!canOfferRunHere || !on.runHere || !p.cwd) return undefined;
    const cwd = p.cwd;
    const agentId = p.agent.id;
    const sid = p.activeSessionId;
    return () => {
      let lastReply = -1;
      const turns = turnsRef.current;
      for (let i = turns.length - 1; i >= 0; i--) {
        if (turns[i]?.role === 'agent') { lastReply = i; break; }
      }
      on.runHere!(agentId, cwd, sid && lastReply >= 0 ? { sessionId: sid, turnIndex: lastReply } : undefined);
    };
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
  const focusSearch = () => {
    const focus = () => sessionPanel.current?.querySelector<HTMLInputElement>('input')?.focus();
    // A narrow window has a drawer, not the docked column: the column's folded flag does not apply there
    if (!canDock) { if (drawerOpen) focus(); else openDrawer(); }
    else if (columnHidden) { hideColumn(false); requestAnimationFrame(focus); }
    else focus();
  };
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
      sessions: p.sessions, categories: p.categories, activeSessionId: p.activeSessionId, pendingSessionId: p.pendingSessionId,
      workspace: p.workspace, sessionScope: p.sessionScope, chats: p.chats,
      running: p.running, stoppable, turns: p.turns, subagents: p.subagents, hasQuestion: !!question,
      dismissInspector: overlayInspect || requestedNode?.id !== inspectNode?.id, chatFindOpen: !!chatFind,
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
  const openSession = useCallback((id: string) => { on.selectSession(id); closeDrawer(); }, [on.selectSession, closeDrawer]);
  const sessionsPanel = (
    <SessionList
      fill
      nav={nav}
      onNew={newFromPanel}
      sessions={p.sessions}
      agents={p.agents}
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
      onMove={handlers.moveSession}
      onExport={on.exportSession}
      onCopy={handlers.copySession}
      activeAgent={p.agent.id}
      nativeSessions={p.nativeSessions}
      onListNative={on.listNativeSessions}
      onImportNative={on.importNativeSession}
      onSearch={on.searchSessions}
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

  // A prompt the session itself holds back (starting, replaying remembered controls) shows as sent, not as a queued row
  const held = useMemo(() => heldPrompt(p.turns, p.running, p.status, p.queued), [p.turns, p.running, p.status, p.queued]);
  // With steering on, a message sent mid-turn joins that turn right away; a queued row's button steers the rest
  const steering = !!p.steerQueued && p.running;
  // A plan card waiting on the user turns the composer into its revision box, as Cursor's "Steer the plan": a send answers
  // the card's Revise (Claude, Codex and the built-in agent then end the turn) and queues the words as the next prompt,
  // so they reach the agent after the rejection instead of being steered into a turn that is blocked on the card
  const review = useMemo(() => pendingPlanReview(p.turns), [p.turns]);
  // Plain ids keep the composer props memo stable between stream pushes
  const reviseBlock = review?.id;
  const reviseChoice = review && reviseOption(review)?.id;
  const turnCount = p.turns.length;
  const isCompacting = useMemo(() => compactingNow(p.turns, p.running), [p.turns, p.running]);
  // Enabled persona names for the sent messages' summon pills; memoized so the HistoryMessage memo chain holds
  const summons = useMemo(() => p.personas?.map(x => x.name), [p.personas]);
  const recalledPrompts = useStableList(useMemo(() => {
    const entries: string[] = [];
    for (const turn of p.turns) {
      if (turn.role === 'user') {
        if (!turn.auto && !turn.planId && turn.text.trim()) entries.push(turn.text);
      } else {
        const { steers } = turnExtras(turn);
        for (let i = 0; i < steers.length; i++) entries.push(steers[i]!);
      }
    }
    if (p.queued) {
      for (const prompt of p.queued) if (prompt.text.trim()) entries.push(prompt.text);
    }
    return entries;
  }, [p.turns, p.queued]));
  const dockEntries = useMemo(() => dockPlan(p.turns, p.running), [p.turns, p.running]);
  const composerProps: ComposerProps = useMemo(() => (isPluginView ? {
    running: p.running,
    stoppable: !!pluginComposer?.canStop && p.running,
    steer: false,
    revisePlan: false,
    disabled: !pluginComposer,
    controlsLocked: true,
    theme: p.theme,
    turnCount,
    compacting: false,
    controls: EMPTY_CONTROLS,
    cwd: p.cwd ?? '',
    placeholder: pluginComposer?.placeholder,
    allowAttachments: pluginComposer?.attachments !== false,
    onSend: (text: string, attachments: Draft[], invertSteer?: boolean) => {
      if (p.running && invertSteer) on.send(text, attachments, true);
      else on.send(text, attachments);
    },
    onSearchFiles: on.searchFiles,
    onNotice: notice,
    onStop: on.stop,
    onSetMode: on.setMode,
    onSetConfig: on.setConfig,
    onCompact: on.compact,
  } : {
    // Empty home keeps the chat pane mounted but hidden while no session exists; its composer stays disabled until a session lands
    running: p.running, stoppable, steer: steering, revisePlan: !!reviseChoice, disabled: !!p.noProject || (p.status !== 'ready' && p.status !== 'starting'),
    controlsLocked: p.status !== 'ready',
    theme: p.theme, turnCount, compacting: isCompacting, controls: p.controls, hidden: p.hidden?.[p.agent.id],
    usage: p.usage, commands: p.commands, compactAt: p.compactAt, cwd: p.cwd ?? '',
    onSend: reviseBlock && reviseChoice && p.activeSessionId ? (text: string, attachments: Draft[]) => {
      on.permission(p.activeSessionId!, reviseBlock, reviseChoice);
      on.send(text, attachments);
    } : (text: string, attachments: Draft[], invertSteer?: boolean) => {
      const steerNow = p.running ? (invertSteer ? !steering : steering) : false;
      if (steerNow) on.send(text, attachments, true);
      else on.send(text, attachments);
    }, onSearchFiles: on.searchFiles, onNotice: notice, onStop: on.stop,
    onSetMode: on.setMode, onSetConfig: on.setConfig, onCompact: on.compact, onOpenReport: () => panel.openContext(), personas: p.personas, modelMemory: p.modelMemory, modelShapes: p.modelShapes, sidekickShapes: p.sidekickShapes,
    onAddModel: p.onOpenSettings
      ? (agentId?: string) => {
        const id = agentId ?? p.agent.id;
        p.onOpenSettings!({ kind: 'agent', id, tab: id === BUILTIN_AGENT_ID ? 'sources' : 'models' });
      }
      : undefined,
  }), [isPluginView, pluginComposer, p.running, stoppable, steering, reviseBlock, reviseChoice, p.activeSessionId, on.permission, p.noProject, p.status, p.theme, turnCount, isCompacting, p.controls, p.hidden, p.agent.id, p.usage, p.commands, p.compactAt, p.cwd, on.send, on.searchFiles, notice, on.stop, on.setMode, on.setConfig, on.compact, p.personas, p.onOpenSettings, p.modelMemory, p.modelShapes, p.sidekickShapes]);
  // Context values above the transcript must not change on every stream push: React walks the whole memoized tree for consumers each time
  const permissions = useStableList(useMemo(() => {
    const out: PermissionBlock[] = [];
    for (const turn of p.turns) {
      if (turn.role !== 'agent') continue;
      const list = turnExtras(turn).permissions;
      for (let i = 0; i < list.length; i++) out.push(list[i]!);
    }
    return out;
  }, [p.turns]));
  const plans = useStableList(useMemo(() => {
    const out: PlanDocumentBlock[] = [];
    for (const turn of p.turns) {
      if (turn.role !== 'agent') continue;
      const list = turnExtras(turn).plans;
      for (let i = 0; i < list.length; i++) out.push(list[i]!);
    }
    return out;
  }, [p.turns]));
  const plansRef = useRef(plans);
  plansRef.current = plans;
  // Desktop: a file of the session's project (or a plan document) opens in the tool panel (panel/ToolPanel.tsx) when the
  // built-in Files module is enabled, anything else in the editor
  const panelEnabled = desktop && anyPanelModule && !p.sample;
  const panelRoot = panelEnabled && !p.noProject ? p.cwd : undefined;
  // Eagerly preload the desktop panel chunk so opening or switching layouts never flashes while IDE hosts skip parsing it.
  useEffect(() => {
    if (!panelEnabled) return;
    if (panelRoot && files) void loadFilesLayout();
    else void loadToolPanel();
  }, [panelEnabled, panelRoot, files]);
  useLayoutEffect(() => {
    const sessionId = p.activeSessionId;
    if (!panelRoot || !sessionId || !viewActive) return;
    return registerPanelTabOpener(piece => {
      // A never-opened dock has not mounted its tabs or bound them to the current session yet.
      panel.setContext(sessionId, panelRoot);
      panel.openPlugin(piece.plugin, piece.id, piece.title || piece.plugin);
      closeDrawer();
    });
  }, [panelRoot, p.activeSessionId, viewActive, closeDrawer]);
  const filePanelRoot = filesOn ? panelRoot : undefined;
  useEffect(() => {
    if (filePanelRoot && plans.length) panel.syncPlans(filePanelRoot, plans);
  }, [filePanelRoot, plans]);
  const openPlanInEditor = useMemo(() => p.activeSessionId && on.openPlan
    ? (id: string) => on.openPlan!(p.activeSessionId!, id) : undefined, [p.activeSessionId, on.openPlan]);
  const planDoc = useMemo(() => ({
    controls: p.controls, hidden: p.hidden?.[p.agent.id], running: p.running, ready: p.status === 'ready', theme: p.theme, permissions,
    build: p.activeSessionId && on.buildPlan ? (id: string, model?: { configId: string; value: string }, optionId?: string) => on.buildPlan!(p.activeSessionId!, id, model, optionId) : undefined,
    open: p.activeSessionId && (filePanelRoot || on.openPlan)
      ? (plan: PlanDocumentBlock) => {
          if (filePanelRoot) void loadToolPanel().then(m => m.openPlanInPanel(filePanelRoot, plan));
          else on.openPlan?.(p.activeSessionId!, plan.id);
        }
      : undefined,
  }), [p.controls, p.hidden, p.agent.id, p.running, p.status, p.theme, permissions, p.activeSessionId, on.buildPlan, on.openPlan, filePanelRoot]);
  // Stable across stream pushes (every prompt card subscribes); the composer props go through their own context to the open editor
  // Editable while the agent answers too (the edit stops that turn first); a held prompt's synthetic turn is not in the
  // engine's transcript yet, so nothing is editable while one stands in
  const editable = !isPluginView && !composerProps.disabled && (p.running || !held.running);
  // Drop stale editor state on the exact frame a replacement turn lands (e.g. sessionPatch arriving before editTurnResult)
  const editingTurn = editing && editing.sessionId === p.activeSessionId ? held.turns[editing.index] : undefined;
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
  const locale = useLocale();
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
  const [filePreview, setFilePreview] = useState<{ src: string; name?: string; mimeType?: string; path: string } | null>(null);
  useEffect(() => { setFilePreview(null); }, [p.activeSessionId]);
  const openInEditor = useMemo(() => p.activeSessionId && on.openFile
    ? (path: string, line?: number) => on.openFile!(p.activeSessionId!, path, line) : undefined, [p.activeSessionId, on.openFile]);
  const previewImage = useMemo(() => {
    const sid = p.activeSessionId;
    if (!sid || !blobUrl) return undefined;
    return (path: string, blob?: string, mimeType?: string) => {
      const name = path.split(/[\\/]/).pop() || t('common.image');
      const mime = mimeType ?? imageMimeOf(path);
      const staged = blob ?? stagedFileBlob(path, sid);
      if (staged) {
        setFilePreview({ src: blobUrl(staged), name, mimeType: mime, path });
        return;
      }
      if (!on.imageBlob) {
        on.openFile?.(sid, path);
        return;
      }
      void on.imageBlob(sid, path).then(staged => {
        if (staged) setFilePreview({ src: blobUrl(staged), name, mimeType: mime, path });
        else on.openFile?.(sid, path);
      });
    };
  }, [p.activeSessionId, blobUrl, on.imageBlob, on.openFile]);
  const openToolFile = useMemo(() => {
    const sid = p.activeSessionId;
    if (!sid || (!on.openFile && !filePanelRoot && !previewImage)) return undefined;
    return (path: string, line?: number) => {
      if (line === undefined && previewImage && imageMimeOf(path)) {
        previewImage(path);
        return;
      }
      const resolved = resolveSessionPath(path, undefined, p.home);
      const staged = stagedFileBlob(resolved, sid);
      const kind = staged && mediaKind(staged);
      if (filePanelRoot && staged && kind && blobUrl) {
        panel.openFile(filePanelRoot, resolved, line, { kind, src: blobUrl(staged) });
        return;
      }
      const rel = filePanelRoot ? projectPath(filePanelRoot, resolved) : undefined;
      if (filePanelRoot && rel !== undefined) {
        if (/\.plan\.md$/i.test(rel)) {
          void loadFileViewer().then(m => { m.preferMarkdownPreview(); panel.openFile(filePanelRoot, rel, line); });
        } else {
          panel.openFile(filePanelRoot, rel, line);
        }
        return;
      }
      const plan = filePanelRoot ? plansRef.current.find(b => b.path === path || b.path === resolved) : undefined;
      if (filePanelRoot && plan) { void loadToolPanel().then(m => m.openPlanInPanel(filePanelRoot, plan, line)); return; }
      if (filePanelRoot) {
        if (/\.plan\.md$/i.test(resolved)) {
          void loadFileViewer().then(m => { m.preferMarkdownPreview(); panel.openFile(filePanelRoot, resolved, line); });
        } else {
          panel.openFile(filePanelRoot, resolved, line);
        }
        return;
      }
      on.openFile?.(sid, path, line);
    };
  }, [p.activeSessionId, on.openFile, filePanelRoot, previewImage, p.home, blobUrl]);
  const activeSummary = useMemo(
    () => (p.activeSessionId ? p.sessions.find(s => s.id === p.activeSessionId) : undefined),
    [p.sessions, p.activeSessionId],
  );
  const activeCwdRef = useRef<string | undefined>(undefined);
  activeCwdRef.current = activeSummary?.cwd || p.cwd;
  const onHost = !!activeCwdRef.current && !!parseRemoteFolder(activeCwdRef.current);
  // The panel's context tab: the threshold for its bar, the home folder for its paths, the figure that marks a new request
  const usedTokens = p.usage?.used;
  const contextTab = useMemo(() => ({ compactAt: p.compactAt, home: p.home, used: usedTokens }), [p.compactAt, p.home, usedTokens]);
  const homeRef = useRef(p.home);
  homeRef.current = p.home;
  const toolFileActions = useMemo<ToolFileActions | undefined>(() => {
    const sid = p.activeSessionId;
    if (!sid) return undefined;
    return {
      openInEditor,
      revealInOS: on.openFile ? (path: string) => on.openFile!(sid, path, undefined, true) : undefined,
      download: onHost && on.downloadFile ? (path: string) => on.downloadFile!(sid, path) : undefined,
      copyPath: (path: string) => {
        const raw = activeCwdRef.current ? parseRemoteFolder(activeCwdRef.current)?.path ?? activeCwdRef.current : undefined;
        copied(navigator.clipboard.writeText(resolveSessionPath(path, raw, homeRef.current)), t('session.project.copied'));
      },
      previewImage,
    };
  }, [p.activeSessionId, openInEditor, on.openFile, on.downloadFile, onHost, copied, previewImage]);
  const goalAction = useMemo(() => p.activeSessionId && on.goal
    ? (action: GoalAction) => on.goal!(p.activeSessionId!, action) : undefined, [p.activeSessionId, on.goal]);
  const stopAsyncTask = useMemo(() => p.activeSessionId && on.stopAsyncTask
    ? (taskId: string) => on.stopAsyncTask!(p.activeSessionId!, taskId) : undefined, [p.activeSessionId, on.stopAsyncTask]);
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
  // Per-turn actions (copy / fork / share / stats): memoized like the other contexts so a stream push does not re-render consumers
  const [sharePayload, setSharePayload] = useState<SharePayload>();
  useEffect(() => setSharePayload(undefined), [p.activeSessionId]);
  const shareInputRef = useRef({ title: p.title, agent: p.agent, controls: p.controls, turns: held.turns, shapes: p.modelShapes });
  shareInputRef.current = { title: p.title, agent: p.agent, controls: p.controls, turns: held.turns, shapes: p.modelShapes };

  const shareMetaAt = useCallback((turnIndex?: number) => {
    const { title, agent, controls, turns, shapes } = shareInputRef.current;
    const turn = turnIndex !== undefined ? turns[turnIndex] : undefined;
    let usage = turn?.role === 'agent' ? turn.usage : undefined;
    let settings = turn?.role === 'user' ? turn.settings : undefined;
    if (turn?.role === 'agent' && turnIndex !== undefined) {
      for (let i = turnIndex - 1; i >= 0; i--) {
        const prev = turns[i];
        if (prev?.role === 'user' && !isContinue(prev)) { settings = prev.settings; break; }
      }
    } else if (turn?.role === 'user' && turnIndex !== undefined) {
      const next = turns[turnIndex + 1];
      if (next?.role === 'agent') usage = next.usage;
    }
    return turnShareMeta({ sessionTitle: title, agent, controls, usage, settings, shapes });
  }, []);

  const activeSessionRef = useRef(p.activeSessionId);
  activeSessionRef.current = p.activeSessionId;

  const shareTurn = useCallback((turnIndex: number, messageEl: HTMLElement) => {
    const sid = activeSessionRef.current;
    const meta = shareMetaAt(turnIndex);
    void import('../chat/shareCapture').then(m => {
      if (activeSessionRef.current !== sid || !messageEl.isConnected) return;
      setSharePayload({ meta, node: m.cloneMessageContent(messageEl) });
    });
  }, [shareMetaAt]);

  const shareSelection = useCallback((range: Range) => {
    const sid = activeSessionRef.current;
    // Clone synchronously before the async import so click/focus cleanup cannot collapse the range.
    const frozen = range.cloneRange();
    void import('../chat/shareCapture').then(m => {
      if (activeSessionRef.current !== sid || !frozen.startContainer.isConnected) return;
      const turnIndex = m.turnIndexOfNode(frozen.startContainer) ?? m.turnIndexOfNode(frozen.commonAncestorContainer);
      setSharePayload({ meta: shareMetaAt(turnIndex), node: m.cloneSelectionContent(frozen) });
    });
  }, [shareMetaAt]);

  // Expose live `controls` and `agents` via getters backed by a ref so model/mode switches never invalidate
  // TurnActionsContext and re-render Thread + every mounted TurnActions across the transcript.
  const turnActionsLive = useRef({ controls: p.controls, agents: p.agents });
  turnActionsLive.current = { controls: p.controls, agents: p.agents };
  const turnActions = useMemo(() => p.activeSessionId ? {
    sessionId: p.activeSessionId,
    get controls() { return turnActionsLive.current.controls; },
    get agents() { return turnActionsLive.current.agents; },
    agentId: p.agent.id,
    fork: !isPluginView && on.forkSession
      ? (turnIndex: number, agent: AgentId) => on.forkSession!(p.activeSessionId!, turnIndex, agent === p.agent.id ? undefined : agent) : undefined,
    share: shareTurn,
  } : undefined, [isPluginView, p.activeSessionId, p.agent.id, on.forkSession, shareTurn]);

  const openGraph = useCallback(() => setGraphOpen(true), []);
  const toolbarStart = useMemo(() => (helpers > 0 ? (
    <Chip narrow="icon" caret={false} className="shrink-0" icon={<Network strokeWidth={1.5} />}
      aria-label={`${t('subagents.graph')} · ${t('subagents.entry', { n: helpers })}`}
      title={`${t('subagents.graph')} · ${t('subagents.entry', { n: helpers })}`}
      aria-haspopup="dialog" aria-expanded={graphOpen} onClick={openGraph}>
      {t('subagents.entry', { n: helpers })}
    </Chip>
  ) : false), [helpers, graphOpen, locale, openGraph]);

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
  const queueHandlers = useMemo<QueueHandlers | undefined>(() => {
    const sid = p.activeSessionId;
    if (!sid || !on.dequeue || !on.editQueued) return undefined;
    return {
      remove: id => on.dequeue!(sid, id),
      sendNow: on.sendQueued && (id => on.sendQueued!(sid, id)),
      steer: p.steerQueued && p.running && on.steerQueued ? id => on.steerQueued!(sid, id) : undefined,
      edit: (id, text, kept, drafts) => on.editQueued!(sid, id, text, kept, drafts),
    };
  }, [p.activeSessionId, p.steerQueued, p.running, on.dequeue, on.sendQueued, on.steerQueued, on.editQueued]);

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
            {files && <InspectorSplitter side="right" width={chatWidth} bounds={chatBounds} onDrag={dragChat} onCommit={commitChat} onReset={resetChat} onCancel={cancelChat} />}
            {/* Covered by the overlay inspector: out of the tab order and the accessibility tree meanwhile */}
            <div inert={overlayInspect || undefined} aria-hidden={overlayInspect || undefined} className="contents">
            <Header
              title={desktop && p.noProject ? '' : p.title}
              // Desktop start page: the project after the title is a dropdown that starts the empty session over there
              projectPick={start.shown && p.cwd ? <ProjectPick cwd={p.cwd} projects={startProjects} home={p.home} onPick={cwd => startOver(folderAgent(cwd), cwd)} onOpenOther={on.pickFolder ? addProject : undefined}
                chat={chatHere} chats={p.chats} onChat={p.chats && !chatHere ? startChat : undefined} /> : undefined}
              placeName={chatHere ? t('session.group.chats') : undefined}
              sessions={position === 'hidden' ? p.sessions : EMPTY_SESSIONS}
              activeSession={activeSummary}
              categories={p.categories}
              agent={p.agent}
              agents={startAgents}
              accounts={p.accounts}
              accountId={p.accountId}
              remoteAuth={p.remoteAuth}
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
                  <QuoteToolbar root={threadContent} session={p.activeSessionId} onShare={shareSelection} />
                  <PlanDocumentContext.Provider value={planDoc}>
                    <HistoryContext.Provider value={history}>
                    <HistoryComposerContext.Provider value={history?.editing !== undefined ? composerProps : undefined}>
                      <OpenToolFileContext.Provider value={openToolFile}>
                      <WidgetPromptContext.Provider value={widgetPrompt}>
                        <TurnActionsContext.Provider value={turnActions}>
                          <SidekickModelsContext.Provider value={sidekickModels}>
                          <Thread key={p.activeSessionId} session={p.activeSessionId} fontSizes={p.look && `${p.look.uiFontSize}/${p.look.codeFontSize}`} turns={held.turns} running={held.running} wide={wide} replayKey={p.replayKey} catchingUp={p.catchingUp} blobUrl={blobUrl} contentRef={contentRef} commands={p.commands} summons={summons}
                            subagents={p.subagents} onInspect={onInspect} onFailureAction={failureAction}
                            forkedFrom={p.forkedFrom} agents={p.agents} agentId={p.agent.id}
                            onPermission={onPermission} searchBridge={searchBridge} />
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
                  {question && on.answer && p.activeSessionId && <Questions key={question.id} block={question} subtitle={questionSubtitle} onAnswer={(blockId, answers, skip, images) => on.answer!(p.activeSessionId!, blockId, answers, skip, images)} />}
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
                  {!isPluginView && <MemoNotice
                    status={p.status} error={p.error} agent={p.agent} authMethods={p.authMethods}
                    accounts={noticeAccounts} accountId={p.accountId}
                    accountAction={p.accountAction} remoteAuth={p.remoteAuth} remoteHost={remoteHost} install={p.agentInstall} installingAgent={p.installingAgent}
                    onLogin={on.login} onRetry={on.retry} onNewSession={onNoticeNewSession}
                    onSelectAccount={on.selectAccount} onAddAccount={onNoticeAddAccount}
                    onAddAccountKey={onNoticeAddAccountKey}
                    onUnlock={onNoticeUnlock}
                    onTakeOver={p.canTakeOver ? on.takeOver : undefined}
                    onRunHere={runHere}
                    onInstall={installHere}
                    onCancelInstall={cancelInstallHere}
                    onInstallInTerminal={installTerminalHere}
                    onOpenExternal={on.openExternal}
                  />}
                  {held.queued?.length && p.activeSessionId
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
                    : <Composer resetKey={p.activeSessionId} {...composerProps} draftKey={p.activeSessionId} sessionId={p.activeSessionId} main shareSelection={p.shareEditorSelection}
                        sidekickLive={sidekickLive} promptHistory={recalledPrompts} toolbarStart={helpers > 0 && toolbarStart} />}
                </DockStack>
              </div>
            </div>
            {/* The overlay inspector takes the whole column, header included, so the child's title replaces the session's */}
            {overlayInspect && inspect !== undefined && inspectNode !== undefined && p.activeSessionId !== undefined && (
              <div data-subagent-panel="overlay" className="absolute inset-0 z-20 flex flex-col bg-bg-0">
                {/* Outside the thread's providers: file references in the child's rows open like the thread's own */}
                <OpenToolFileContext.Provider value={openToolFile}>
                <Suspense fallback={null}>
                <LazySubagentInspector
                  mode="overlay"
                  node={inspectNode}
                  transcript={inspectTranscript}
                  onClose={() => setInspect(undefined)}
                  onCancel={inspectNode.controls.cancel && on.cancelSubagent ? () => on.cancelSubagent!(p.activeSessionId!, inspectNode.id) : undefined}
                  onPermission={onPermission}
                  question={inspectNode.question}
                  onAnswer={on.answer ? (blockId, answers, skip, images) => on.answer!(p.activeSessionId!, blockId, answers, skip, images) : undefined}
                  wide={wide}
                  blobUrl={blobUrl}
                  diffSource={fetchSubagentDiffSource}
                  stopCommand={stopSubagentCommand}
                />
                </Suspense>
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
              <Suspense fallback={null}>
              <LazySubagentInspector
                mode="docked"
                node={inspectNode}
                transcript={inspectTranscript}
                onClose={() => setInspect(undefined)}
                onCancel={inspectNode.controls.cancel && on.cancelSubagent ? () => on.cancelSubagent!(p.activeSessionId!, inspectNode.id) : undefined}
                onPermission={onPermission}
                wide={wide}
                blobUrl={blobUrl}
                diffSource={fetchSubagentDiffSource}
                stopCommand={stopSubagentCommand}
              />
              </Suspense>
              </OpenToolFileContext.Provider>
            </aside>
          )}
          {panelEnabled && (
            <Suspense fallback={null}>
              {panelRoot && files
                ? <LazyFilesLayout sessionId={p.activeSessionId!} root={panelRoot} running={p.running} searchFiles={on.searchFiles} openEditor={openInEditor}
                    openPlan={openPlanInEditor} shareSelection={p.shareEditorSelection} foot={gear} sessionsShown={!columnHidden} onToggleSessions={toggleSessions} context={contextTab} active={viewActive} />
                : <LazyToolPanelDock sessionId={p.activeSessionId} cwd={panelRoot} running={p.running} narrow={!canDock} sheet={mainColumn}
                    searchFiles={on.searchFiles} openEditor={openInEditor} openPlan={openPlanInEditor} shareSelection={p.shareEditorSelection} context={contextTab} active={viewActive} />}
            </Suspense>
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
          <Lightbox
            src={filePreview.src}
            name={filePreview.name}
            mimeType={filePreview.mimeType}
            path={filePreview.path}
            openInEditor={openInEditor ? () => openInEditor(filePreview.path) : undefined}
            onClose={() => setFilePreview(null)}
          />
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
        {quickOpen && (
          <QuickOpen
            searchFiles={on.searchFiles}
            onOpenFile={path => {
              if (filePanelRoot) {
                if (/\.plan\.md$/i.test(path)) {
                  void loadFileViewer().then(m => { m.preferMarkdownPreview(); panel.openFile(filePanelRoot, path); });
                } else {
                  panel.openFile(filePanelRoot, path);
                }
              } else if (openToolFile) {
                openToolFile(path);
              }
            }}
            onClose={() => setQuickOpen(false)}
          />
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

// The thread's tail clearance under the floating plan dock: the dock's height on top of the message gap, so the
// last message sits one message gap from the first dock surface whether or not the plan is showing, plus the tail
// room the floating connecting row needs (`--thread-tail-room`, chat.css). Empty falls back to the class
function threadClearance(dockHeight: number) {
  return dockHeight ? `calc(var(--msg-gap) + var(--thread-tail-room) + ${dockHeight}px)` : '';
}

const FRESH_MS = 2400;
