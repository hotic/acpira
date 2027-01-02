// Normalized shape of the transcript: host-side normalize.ts reduces ACP session/update into these blocks; the webview only understands these

import type { SubagentSummary } from './subagents';
import type { ModelMemory, ModelShapes } from './modelShapes';
import type { PluginSessionView } from './plugins';
import type { AccountAction, AccountInfo, AgentId, AgentInfo, AgentInstallProgress, AuthMethodInfo, ForkOrigin, GoalAction, QueuedPrompt, SessionControls, SessionGoal, SessionStatus, SlashCommand, Turn, Usage, UserTurn } from './transcriptCore';

export type * from './transcriptCore';

// Public account metadata from the SSH engine that owns a session; secrets never cross the peer wire.
export interface RemoteAuth {
  // Only while the connected peer advertises sideChat.
  sideChat?: boolean;
  agent: AgentInfo;
  // The host's CLI availability for new sessions in this folder; absent on older peers.
  agents?: AgentInfo[];
  accounts: AccountInfo[];
  action?: AccountAction;
  install?: AgentInstallProgress;
}

// Everything a session looks like to the webview: the host pushes the whole thing on every change (the transcript is small, not worth diffing)
// What a windowed view leaves out ahead of its first turn: `turns` whole turns, and the first `blocks` blocks of the first
// turn it does hold (an agent turn)
export interface ViewEarlier {
  turns: number;
  blocks: number;
  // 1-based round state right before `turns[0]` (mirroring Rust TurnCounter), carried on windows and chunks
  // (never patches) so turn numbers stay session-wide even before earlier history is loaded
  rounds?: number;
  afterUser?: boolean;
  // The typed prompt heading the first exchange held, when the window leaves it out (a reply cut inside its blocks, or
  // turns held after their prompt), with its session index and 1-based round: the page shows it as that exchange's head.
  // Only windows and chunks carry it; a patch keeps the window's start and the page keeps the prompt (sessionPatch.ts)
  prompt?: { index: number; round?: number; turn: UserTurn };
}

// Structured dictionary message behind SessionView.error when it is one of Acpira's own notices, so each page renders
// it in its own locale instead of the sending engine's (a remote host may run in another language).
export interface ViewNote {
  key: string;
  params?: Record<string, string>;
}

export interface SessionView {
  id: string;
  remoteAuth?: RemoteAuth;
  agent: AgentId;
  // Bound account (only agents on the account layer have one); a session uses a single account from start to finish
  accountId?: string;
  title: string;
  cwd: string;
  status: SessionStatus;
  error?: string;
  errorNote?: ViewNote;
  // The error is a native session lock held by an agent another Acpira sidecar left running (takeOverSession ends it), or
  // this is a read-only copy of a session another Acpira engine has open (takeOverSession asks it to hand the session over)
  canTakeOver?: boolean;
  authMethods?: AuthMethodInfo[];
  turns: Turn[];
  // Only in a view sent to a page that said `window` in ready (sessionWindow.ts): what it leaves out ahead of turns[0].
  // Turn indices everywhere else (editTurn, forkSession, SubagentSummary.turnIndex, search hits) count from the session's
  // first turn: such a page adds `earlier.turns` to its own
  earlier?: ViewEarlier;
  running: boolean;
  // Monotonic snapshot id for this process. Turns are mutated in place and postMessage clones
  // asynchronously, so an older running:true payload can arrive after settle; the webview drops a
  // lower or equal rev. Not persisted.
  rev?: number;
  controls: SessionControls;
  // The agent's remembered per-model parameters (shared/modelShapes.ts), for the history editor's local model switch
  modelShapes?: ModelShapes;
  // What each option of the sidekick select runs with once picked, keyed by option id: its effort select and Fast switch
  // as they would read, so a sidekick row offers its parameters before it is picked
  sidekickShapes?: ModelShapes;
  // What the user last ran each of this agent's models with (engine prefs): `recent` holds model option ids, newest
  // first; `picks` the values of the model's own parameters (reasoning level, model_config) per model option id
  modelMemory?: ModelMemory;
  usage?: Usage;
  commands: SlashCommand[];
  // Prompts sent while a turn was in progress, in send order; the first goes out when the turn ends
  queued?: QueuedPrompt[];
  sideHandoffs?: string[];
  // A queued prompt can join what runs now; absent on an agent that takes no steers, and during a turn it started on its
  // own that a prompt cannot join
  canSteer?: boolean;
  // A running command row can be stopped on its own (`stopCommand`), the turn going on: the engine finds the command's
  // process under the agent's (macOS / Linux) or cancels the remote call (an SSH workspace)
  canStopCommands?: boolean;
  // The agent's current goal; a completed one stays only until its turn ends
  goal?: SessionGoal;
  // The goal controls the running agent advertises; absent when it has no goal support (or no process yet)
  goalActions?: GoalAction[];
  // Delegated child nodes announced during this session; each carries its own transcript via the `subagent` message
  subagents?: SubagentSummary[];
  // A fork whose copied turns are still in its transcript: the source session, the last copied turn's index, and the
  // source's agent when the fork moved to another one; the thread draws the boundary under that turn
  forkedFrom?: ForkOrigin;
  // Set when this virtual session view is supplied by a plugin runtime (`view/set`), never persisted
  pluginView?: PluginSessionView;
  // True on a standby copy of a session owned by another machine (`AcpSession::standby`): a peer whose agent runs
  // locally takes it over here on send instead of promoting it on the SSH host
  standbyCopy?: boolean;
  // The agent runs on a third machine. The SSH alias in cwd still names the tools and files.
  runDevice?: { name: string; state: 'snapshot' | 'live' | 'control' | 'disconnected' };
  createdAt: string;
  updatedAt: string;
}
