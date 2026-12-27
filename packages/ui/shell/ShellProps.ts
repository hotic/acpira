import type { RefObject } from 'react';
import type { AccountInfo, AgentInfo, AuthMethodInfo, ForkOrigin, GoalAction, QueuedPrompt, SessionCategories, SessionControls, SessionGoal, SessionStatus, SessionSummary, SessionView, SlashCommand, Turn, Usage, ViewEarlier, ViewNote } from '@acpira/shared/transcript';
import type { SessionEarlier } from '@acpira/shared/sessionWindow';
import type { SubagentSummary } from '@acpira/shared/subagents';
import type { ModelMemory, ModelShapes } from '@acpira/shared/modelShapes';
import type { HiddenMap, SessionScope, SideHandoffMode, SshLocalMap } from '@acpira/shared/settings';
import type { AccountAction, AgentInstallProgress, NativeSessionsState } from '@acpira/shared/protocol';
import type { PluginSessionView } from '@acpira/shared/plugins';
import type { Appearance } from '../appearance';
import type { ShellLook, Theme } from '../look';
import type { MentionPersona } from '../chat/Mention';
import type { SettingsPage } from '../chrome/settingsPage';
import type { ShellHandlers } from '../chat/shellHandlers';
import type { QuickSettings } from './DesktopFrame';
import type { ChildTranscript } from './useObservedSubagent';
import type { SubagentTranscriptStore } from '../chat/subagents/sidekickInlineContext';
import type { SessionLinkTarget } from '../chat/linkJump';

export type BeforeHistoryPrepend = (chunk: SessionEarlier) => void;

export interface ShellProps {
  sideChats?: import('../chat/side/client').SideChatClient;
  sideHandoffs?: string[];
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
  remoteSideChat?: boolean;
  // That host's CLI availability, kept separate from this machine's settings and install state.
  hostAgents?: AgentInfo[];
  // Option families hidden from the composer menus (acpira.hiddenOptions)
  hidden?: HiddenMap;
  title: string;
  status: SessionStatus;
  error?: string;
  errorNote?: ViewNote;
  runDevice?: SessionView['runDevice'];
  canTakeOver?: boolean;
  authMethods?: AuthMethodInfo[];
  turns: Turn[];
  earlier?: ViewEarlier;
  // True when sent. The thread only spends its initial fill allowance on requests that go out.
  onLoadEarlier?: (id: string) => boolean;
  // The mounted thread measures its old scroll position before an on-screen chunk commits.
  beforePrepend?: RefObject<BeforeHistoryPrepend | undefined>;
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
  // Settings `sideHandoffMode`: whether side-chat handoff sends directly or stages a text chip in the parent composer
  sideHandoffMode?: SideHandoffMode;
  // Settings `sshLocalAgents`: explicit per-agent overrides for running on this machine in an SSH host folder
  sshLocalAgents?: SshLocalMap;
  // Settings → Subagents, the enabled ones: offered in the composer's @ list and summon menu
  personas?: MentionPersona[];
  sessions: SessionSummary[];
  // The session list's user categories (absent: the list shows no categories)
  categories?: SessionCategories;
  activeSessionId?: string;
  // The session picked while its view is still on the way: the list shows it selected, the last one steps back.
  // Also a blank draft still listed while the session replacing it is on its way (chat/draftSwap.ts)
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
  // Per-key store pushed directly by App so subagent chunks never re-render App, Shell, or Thread
  subagentStore?: SubagentTranscriptStore;
  on: ShellHandlers;
  // Opens the settings page (a local view swap, not a host action — hence not part of ShellHandlers), at `page` when given
  onOpenSettings?: (page?: SettingsPage) => void;
  // Replay the transcript without replacing its scrollport.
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
  // Pending deep-link target (turn / excerpt) to scroll and highlight once loaded
  linkTarget?: SessionLinkTarget;
  // Kept mounted under another full-window view (Settings) so browser tabs and terminals stay alive across settings visits
  viewHidden?: boolean;
  // Metadata of a hosted plugin virtual view (`plugin:<plugin>:<id>`): swaps the composer for a gate or plugin-routed composer
  pluginView?: PluginSessionView;
}
