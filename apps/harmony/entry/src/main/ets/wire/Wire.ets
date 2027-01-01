// The wire the app speaks with the engine: the envelopes of packages/shared/sidecar.ts around the HostMsg / WebviewMsg
// of packages/shared/protocol.ts, and the transcript shapes of packages/shared/transcript.ts. Only the fields this app
// reads are declared; JSON.parse keeps the rest. Same contract as apps/ios AcpiraModels and apps/android :model.

/** Must equal SIDECAR_PROTOCOL_VERSION in packages/shared/sidecar.ts; the engine refuses any other value at hello */
export const SIDECAR_PROTOCOL_VERSION: number = 1;

export interface AgentInfo {
  id: string;
  name: string;
  /** The CLI was found (false greys it out); undefined: not probed yet */
  available?: boolean;
  /** Switched off in the settings: no new sessions start on it */
  disabled?: boolean;
  /** It keeps stored logins (AccountInfo rows carry them) */
  accounts?: boolean;
  /** Minimum seconds between manual quota reads */
  quotaCooldown?: number;
  /** The keychain is locked: stored logins and their quotas cannot be read */
  credentialsLocked?: boolean;
  /** The CLI's own login, for an agent without stored ones */
  localAccount?: LocalAccountInfo;
  /** The engine can run this agent locally against an SSH host folder (`remote.ts` `canRunHere`) */
  sshLocal?: boolean;
}

export interface QuotaWindow {
  id: string;
  /** 0 … 1 */
  remaining: number;
  resetsAt?: string;
}

export interface AccountQuota {
  windows: QuotaWindow[];
  fetchedAt?: string;
  onDemandBalanceUsd?: number;
}

export interface LocalAccountInfo {
  label: string;
  detail?: string;
  /** ready | loading | login_required | … (`quota.status.*`) */
  status: string;
  quota?: AccountQuota;
}

/** A stored login of an agent (transcript.ts AccountInfo) */
export interface AccountInfo {
  id: string;
  agent: string;
  label: string;
  detail?: string;
  quota?: AccountQuota;
  /** Why there are no fresh figures (rate_limited | expired | unavailable); absent while `quota` is fresh */
  quotaIssue?: string;
  quotaRetryAt?: string;
  /** The plugin that lists this account, and its tag shown in place of a plan */
  plugin?: string;
  badge?: string;
}

export interface SessionSummary {
  id: string;
  title: string;
  agent: string;
  cwd: string;
  updatedAt: string;
  pinned?: boolean;
  archived?: boolean;
  /** Root session id when this fork lives as a single-level sub-branch under it in the list */
  branchOf?: string;
  sideChatOf?: string;
  state?: string;
  unread?: boolean;
  /** Only beside `working` and `waiting`: the turn in flight (transcriptCore.ts `SessionLive`) */
  live?: SessionLive;
  /** True when the session lives on a connected SSH host's engine rather than this engine */
  remoteRun?: boolean;
  remoteSideChat?: boolean;
}

export interface SessionLive {
  /** When the turn began, epoch ms */
  since?: number;
  todo?: LiveTodo;
  ask?: LiveAsk;
}

/** The to-do list as its head row reads it; `current` is the entry in progress, else the next pending one */
export interface LiveTodo {
  done: number;
  total: number;
  current?: string;
}

/** The waiting permission card and its allow-once / reject-once options */
export interface LiveAsk {
  blockId: string;
  text: string;
  allow?: string;
  deny?: string;
}

export interface PermissionOption {
  id: string;
  label: string;
  kind: string;
}

/** Every agent block in one shape: `type` says which fields carry it (transcript.ts AgentBlock) */
export interface AgentBlock {
  type: string;
  id?: string;
  // text
  markdown?: string;
  streaming?: boolean;
  endedAt?: number;
  // thought
  text?: string;
  // tool_call
  kind?: string;
  verb?: string;
  target?: string;
  status?: string;
  // permission
  title?: string;
  command?: string;
  description?: string;
  options?: PermissionOption[];
  // composer: the dock reads these (question, plan, plan approval, todo tool)
  planId?: string;
  message?: string;
  questions?: Question[];
  outcome?: string;
  entries?: PlanEntry[];
  verbKey?: string;
  todoEntries?: PlanEntry[];
}

/** A user or agent turn (transcript.ts Turn): `role` says which */
export interface Turn {
  role: string;
  id?: string;
  // user
  text?: string;
  // agent
  blocks?: AgentBlock[];
  stop?: string;
  /** Epoch ms: the turn's start and end, for the fold's duration */
  startedAt?: number;
  endedAt?: number;
  // composer: a prompt's attachments and selections, and why an agent turn stopped short
  attachments?: Attachment[];
  settings?: TurnSettings;
  planId?: string;
  auto?: boolean;
  autoReason?: string;
  goalContinue?: boolean;
  usage?: Object;
  error?: TurnError;
}

/**
 * transcript.ts ViewEarlier: what a windowed view leaves out ahead of `turns[0]`: `turns` whole turns, and the first
 * `blocks` blocks of `turns[0]` itself (an agent turn cut inside its blocks)
 */
export interface ViewEarlier {
  turns: number;
  blocks: number;
  rounds?: number;
  afterUser?: boolean;
}

// Public account metadata of the engine that owns a host-run session; an empty list is authoritative.
export interface RemoteAuth {
  sideChat?: boolean;
  agent: AgentInfo;
  accounts: AccountInfo[];
}

export interface ForkOrigin {
  sessionId: string;
  turnIndex: number;
  agent?: string;
}

/** The shared session's source, separate from the computer running the SSH workspace. */
export interface RunDevice {
  name: string;
  state: string;
}

export interface ViewNote {
  key: string;
  params?: Record<string, string>;
}

export interface SessionView {
  id: string;
  remoteAuth?: RemoteAuth;
  runDevice?: RunDevice;
  standbyCopy?: boolean;
  canTakeOver?: boolean;
  error?: string;
  errorNote?: ViewNote;
  agent: string;
  title: string;
  cwd: string;
  status: string;
  turns: Turn[];
  running: boolean;
  rev?: number;
  /**
   * Set while the view starts at the session's tail (the app says `window` in ready); absent once it is whole. Turn
   * indices on the wire (editTurn, forkSession, a subagent's turnIndex) count from the session's first turn: an index
   * into `turns` plus `earlier.turns` (`earlierTurns`)
   */
  earlier?: ViewEarlier;
  // composer: what the composer's pickers, ring and dock read
  controls?: SessionControls;
  usage?: Usage;
  commands?: SlashCommand[];
  queued?: QueuedPrompt[];
  sideHandoffs?: string[];
  forkedFrom?: ForkOrigin;
  canSteer?: boolean;
  goal?: SessionGoal;
  goalActions?: string[];
  // Transcript (transcript agent): the subagent tree, typed in wire/Blocks.ets SessionViewX
  subagents?: Object[];
}

/** sessionPatch.ts SessionPatch: turns[0..keep) of the view at rev `base` stay, `turns` follow them */
export interface SessionPatch {
  id: string;
  base: number;
  view: SessionView;
  keep: number;
  turns: Turn[];
  keepBlocks?: number;
  blocks?: AgentBlock[];
  textAppend?: string;
  /** true starts streaming, false removes the field, and 'sealed' sets it to explicit false */
  textStreaming?: boolean | string;
  textEndedAt?: number;
}

/** protocol.ts SessionsPatch: runs of the new list, `[from, count]` copied from the held list or a new entry */
export interface SessionsPatch {
  base: number;
  rev: number;
  size: number;
  runs: Array<number[] | SessionSummary>;
}

export interface InitState {
  agents: AgentInfo[];
  accounts?: AccountInfo[];
  sessions: SessionSummary[];
  active?: SessionView;
  home: string;
  categories?: SessionCategories;
  settings?: SettingsView;
  /** Where chats' folders live: a session whose cwd is directly inside is a chat, not a project */
  chats?: string;
}

/** A session the usage rows index into; `cwd` is its project folder (packages/shared/usage.ts) */
export interface UsageSession {
  agent: string;
  cwd: string;
}

/** A model the usage rows index into: wire id and family display name */
export interface UsageModel {
  id: string;
  name: string;
}

/** One session's turns in one model within one UTC clock hour; zero fields omitted */
export interface UsageRow {
  at: number;
  session: number;
  model?: number;
  tokens?: number;
  input?: number;
  output?: number;
  cachedRead?: number;
  turns?: number;
  prompts?: number;
  workMs?: number;
  longestMs?: number;
  tools?: number;
  added?: number;
  removed?: number;
}

/** Usage across every session on the engine (`HostMsg.usage`) */
export interface UsageView {
  sessions: UsageSession[];
  models: UsageModel[];
  rows: UsageRow[];
}

/** Every HostMsg in one shape: `type` says which fields carry it */
export interface HostMsg {
  requestId?: string;
  type: string;
  blob?: string;
  /** projectFile replies echo the request number and carry text or an error. */
  seq?: number;
  error?: string;
  state?: InitState;
  sessions?: SessionSummary[];
  agents?: AgentInfo[];
  accounts?: AccountInfo[];
  session?: SessionView;
  /** Cold session views the engine no longer keeps as patch bases */
  evicted?: string[];
  text?: string;
  /** `sessionUnavailable`: the session picked and the engine's sentence for why it cannot be shown */
  id?: string;
  reason?: string;
  /** `usage`: hour-bucketed usage across every session */
  view?: UsageView;
}

export interface SessionPatchMsg {
  type: string;
  patch: SessionPatch;
}

/**
 * sessionWindow.ts SessionEarlier, the one answer to `loadEarlier`: `blocks` go ahead of the blocks of the held
 * `turns[0]`, then `turns` ahead of the held turns; `earlier` is what is still left out, absent once the view is whole.
 * `from` is the window it was cut for
 */
export interface SessionEarlier {
  id: string;
  from: ViewEarlier;
  turns: Turn[];
  blocks?: AgentBlock[];
  earlier?: ViewEarlier;
}

export interface SessionEarlierMsg {
  type: string;
  chunk: SessionEarlier;
}

export interface SessionsPatchMsg {
  type: string;
  patch: SessionsPatch;
}

/** One envelope from the engine (sidecar.ts SidecarMsg) */
export interface SidecarMsg {
  type: string;
  viewId?: string;
  message?: HostMsg;
  reason?: string;
  protocolVersion?: number;
  features?: string[];
}

// Only a wire text delta proves append-only lineage. A replacement block starts a new stream state.
export class TextLineage {}
const textLineages: WeakMap<AgentBlock, TextLineage> = new WeakMap<AgentBlock, TextLineage>();

export function textLineage(block: AgentBlock): TextLineage {
  let line: TextLineage | undefined = textLineages.get(block);
  if (line === undefined) {
    line = new TextLineage();
    textLineages.set(block, line);
  }
  return line;
}

export function isWireObject(value: Object | undefined | null): boolean {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

export function sessionUpdateId(update: SessionPatch | SessionEarlier | SessionView | undefined): string | undefined {
  if (update === undefined || !isWireObject(update)) return undefined;
  return typeof update.id === 'string' && update.id.length > 0 ? update.id : undefined;
}

function isIndex(value: number): boolean {
  return Number.isSafeInteger(value) && value >= 0;
}

function validWindow(window: ViewEarlier): boolean {
  return isWireObject(window) && isIndex(window.turns) && isIndex(window.blocks);
}

function validBlocks(blocks: AgentBlock[] | undefined): boolean {
  if (blocks === undefined) return true;
  if (!Array.isArray(blocks)) return false;
  for (const item of blocks) {
    if (!isWireObject(item) || typeof item.type !== 'string') return false;
    if (item.type === 'text' && item.markdown !== undefined && typeof item.markdown !== 'string') return false;
  }
  return true;
}

function validTurns(turns: Turn[]): boolean {
  if (!Array.isArray(turns)) return false;
  for (const turn of turns) {
    if (!isWireObject(turn) || typeof turn.role !== 'string' || !validBlocks(turn.blocks)) return false;
  }
  return true;
}

function validViewHead(view: SessionView): boolean {
  return sessionUpdateId(view) !== undefined && typeof view.agent === 'string' && typeof view.title === 'string' &&
    typeof view.cwd === 'string' && typeof view.status === 'string' && typeof view.running === 'boolean' &&
    (view.earlier === undefined || validWindow(view.earlier));
}

export function validSessionView(view: SessionView): boolean {
  return validViewHead(view) && (view.rev === undefined || Number.isSafeInteger(view.rev)) && validTurns(view.turns);
}

function hasTextDelta(p: SessionPatch): boolean {
  return p.textAppend !== undefined || p.textStreaming !== undefined || p.textEndedAt !== undefined;
}

export function validSessionPatch(p: SessionPatch): boolean {
  if (sessionUpdateId(p) === undefined || !Number.isSafeInteger(p.base) || !isIndex(p.keep) ||
    !validViewHead(p.view) || p.view.id !== p.id || !Number.isSafeInteger(p.view.rev) ||
    !validTurns(p.turns) || !validBlocks(p.blocks)) return false;
  if (p.keepBlocks === undefined) return !hasTextDelta(p) && p.blocks === undefined;
  return isIndex(p.keepBlocks) && p.turns[0]?.role === 'agent' &&
    (!hasTextDelta(p) || (p.keepBlocks > 0 &&
      (p.textAppend === undefined || typeof p.textAppend === 'string') &&
      (p.textStreaming === undefined || typeof p.textStreaming === 'boolean' || p.textStreaming === 'sealed') &&
      (p.textEndedAt === undefined || Number.isSafeInteger(p.textEndedAt))));
}

export function validSessionEarlier(chunk: SessionEarlier): boolean {
  return sessionUpdateId(chunk) !== undefined && validWindow(chunk.from) &&
    (chunk.earlier === undefined || validWindow(chunk.earlier)) && validTurns(chunk.turns) && validBlocks(chunk.blocks);
}

/** The view a patch leads to, or undefined for a malformed patch or an incompatible base. */
export function applySessionPatch(current: SessionView | undefined, p: SessionPatch): SessionView | undefined {
  if (!validSessionPatch(p) || current === undefined || !isWireObject(current) || current.id !== p.id ||
    current.rev !== p.base || !Array.isArray(current.turns) || current.turns.length < p.keep) {
    return undefined;
  }
  // Loading history moves the window without advancing rev. An absent window is not an explicit zero window.
  if (current.earlier?.turns !== p.view.earlier?.turns || current.earlier?.blocks !== p.view.earlier?.blocks) {
    return undefined;
  }
  const tail: Turn[] = p.turns.slice();
  const keep: number | undefined = p.keepBlocks;
  if (keep !== undefined) {
    const base: Turn | undefined = current.turns[p.keep];
    const head: Turn | undefined = tail[0];
    if (base?.role !== 'agent' || head?.role !== 'agent') {
      return undefined;
    }
    const kept: AgentBlock[] = base.blocks ?? [];
    if (!Array.isArray(kept) || kept.length < keep) {
      return undefined;
    }
    const blocks: AgentBlock[] = kept.slice(0, keep);
    if (hasTextDelta(p)) {
      const prev: AgentBlock | undefined = kept[keep - 1];
      const append: string | undefined = p.textAppend;
      const streaming: boolean | string | undefined = p.textStreaming;
      const end: number | undefined = p.textEndedAt;
      if (prev?.type !== 'text' || (end !== undefined && prev.endedAt !== undefined)) {
        return undefined;
      }
      const next: AgentBlock = copyOf(prev, streaming === false ? 'streaming' : undefined) as Object as AgentBlock;
      if (append !== undefined) next.markdown = (prev.markdown ?? '') + append;
      if (streaming === true || streaming === 'sealed') next.streaming = streaming === true;
      if (end !== undefined) next.endedAt = end;
      textLineages.set(next, textLineage(prev));
      blocks[keep - 1] = next;
    }
    tail[0] = turnWithBlocks(head, blocks.concat(p.blocks ?? []));
  }
  const view: SessionView = copyOf(p.view) as Object as SessionView;
  // Same window start (checked above): keep the held `earlier`, whose round metadata only rides on full views and chunks.
  if (current.earlier !== undefined) view.earlier = current.earlier;
  view.turns = current.turns.slice(0, p.keep).concat(tail);
  return view;
}

/** Keep all the turn's wire fields and the original patch base when adding blocks, including a local steer. */
export function turnWithBlocks(turn: Turn, blocks: AgentBlock[]): Turn {
  const next = copyOf(turn) as Object as Turn;
  next.blocks = blocks;
  return next;
}

/** Turns the view leaves out ahead of its first: what a row's index adds to count from the session's first turn */
export function earlierTurns(view: SessionView | undefined): number {
  return view?.earlier?.turns ?? 0;
}

/** A parsed wire object's own copy, one level deep, with every field the wire sent (ArkTS has no object spread) */
function copyOf(source: Object, omit?: string): Record<string, Object> {
  const from: Record<string, Object> = source as Record<string, Object>;
  const out: Record<string, Object> = {};
  for (const key of Object.keys(from)) {
    if (key !== omit) out[key] = from[key];
  }
  return out;
}

/**
 * The view with the chunk in front (sessionWindow.ts applySessionEarlier), or undefined when the chunk was cut for
 * another window (a whole view landed since it was asked for): then it is dropped. The rev stays. The held turns keep
 * their objects, so their rows stay (store/Thread.ets turnKey); only a cut first turn that gains its leading blocks is
 * a new object, and its row alone is built again
 */
export function applySessionEarlier(current: SessionView | undefined, c: SessionEarlier): SessionView | undefined {
  if (!validSessionEarlier(c) || current === undefined || !isWireObject(current) || current.id !== c.id ||
    !Array.isArray(current.turns)) {
    return undefined;
  }
  if ((current.earlier?.turns ?? 0) !== c.from.turns || (current.earlier?.blocks ?? 0) !== c.from.blocks) {
    return undefined;
  }
  let held: Turn[] = current.turns;
  const lead: AgentBlock[] = c.blocks ?? [];
  if (lead.length > 0) {
    const first: Turn | undefined = held[0];
    if (first === undefined || first.role !== 'agent') {
      return undefined;
    }
    const kept: AgentBlock[] = first.blocks ?? [];
    if (!Array.isArray(kept)) return undefined;
    const grown = copyOf(first) as Object as Turn;
    grown.blocks = lead.concat(kept);
    const front: Turn[] = [grown];
    held = front.concat(held.slice(1));
  }
  const view = copyOf(current) as Object as SessionView;
  view.earlier = c.earlier;
  view.turns = c.turns.concat(held);
  return view;
}

/** `held` (at revision `heldRev`) with the patch applied; undefined when it does not fit (then ask for the whole list) */
export function applySessionsPatch(held: SessionSummary[], heldRev: number, p: SessionsPatch): SessionSummary[] | undefined {
  if (!isWireObject(p) || !Array.isArray(p.runs) || !Number.isSafeInteger(p.base) || !Number.isSafeInteger(p.rev) ||
    !isIndex(p.size) || !Array.isArray(held) || heldRev !== p.base || held.length !== p.size) {
    return undefined;
  }
  const out: SessionSummary[] = [];
  for (const run of p.runs) {
    if (Array.isArray(run)) {
      const range: number[] = run as number[];
      const from: number = range[0];
      const count: number = range[1];
      if (range.length !== 2 || !isIndex(from) || !isIndex(count) || from > held.length - count) {
        return undefined;
      }
      for (let i = from; i < from + count; i++) {
        out.push(held[i]);
      }
    } else {
      const summary: SessionSummary = run as SessionSummary;
      if (!isWireObject(summary) || typeof summary.id !== 'string' || typeof summary.title !== 'string' ||
        typeof summary.agent !== 'string' || typeof summary.cwd !== 'string' || typeof summary.updatedAt !== 'string') return undefined;
      out.push(summary);
    }
  }
  return out;
}

// Session list, settings, prefs (list agent): the categories, the engine settings and the list's answers

/** One of the desktop app's sections (transcript.ts SessionSection) */
export interface SessionSection {
  id: string;
  name: string;
  projects: string[];
  collapsed?: boolean;
}

/** A project's own name and its folders besides the primary one (transcript.ts ProjectMeta) */
export interface ProjectMeta {
  name?: string;
  extra?: string[];
}

/** transcript.ts SessionCategories: only the project shell's parts the phone reads */
export interface SessionCategories {
  projects?: string[];
  removedProjects?: string[];
  sections?: SessionSection[];
  projectMeta?: Record<string, ProjectMeta>;
}

/** settings.ts SettingsView: the fields the settings pages show */
export interface SettingsView {
  defaultAgent: string;
  agentOrder: string[];
  disabledAgents: string[];
  autoCompact: boolean;
  compactAtTokens: number;
  accountSwitch: string;
  steerQueued: boolean;
  sideHandoffMode?: string;
  planAutoApprove: string[];
  /** agent → control id → hidden model family keys, kept out of the composer menus (settings.ts HiddenMap) */
  hiddenOptions?: Record<string, Record<string, string[]>>;
  /** Cross-harness subagents and their groups, which `@` summons (subagents.ts) */
  subagents?: SubagentPersona[];
  unavailableSubagents?: string[];
  subagentGroups?: SubagentGroup[];
  /** Custom vocabulary terms sent by the paired computer for voice dictation */
  voiceWords?: string[];
}

/** subagents.ts SubagentPersona: only what the `@` list shows */
export interface SubagentPersona {
  id: string;
  name: string;
  agent: string;
  model?: string;
  effort?: string;
  enabled: boolean;
}

/** subagents.ts SubagentGroup: only what the `@` list shows */
export interface SubagentGroup {
  id: string;
  name: string;
  members: string[];
  enabled: boolean;
}

export function defaultSettings(): SettingsView {
  return {
    defaultAgent: 'acpira', agentOrder: [], disabledAgents: [], autoCompact: true, compactAtTokens: 300000,
    accountSwitch: 'off', steerQueued: false, planAutoApprove: []
  };
}

/** protocol.ts SessionFindOptions. Missing criteria impose no restriction. */
export interface SessionFindOptions {
  session?: string;
  folders?: string[];
  agent?: string;
  source?: string;
  matchCase?: boolean;
  wholeWord?: boolean;
  regex?: boolean;
}

export interface SearchLocation {
  turn: number;
  text: string;
  source: string;
}

/** protocol.ts SessionHit: a content match and the text around it */
export interface SessionHit {
  id: string;
  snippet: string;
  location?: SearchLocation;
  summary?: SessionSummary;
  // Only sessionMatches carries these. A matched regex is returned as literal text.
  matched?: string;
  scattered?: boolean;
}

/** The list's HostMsgs: `categories`, `settings`, `sessionHits`, `sessionMarkdown`, `suggestSessionTitleResult` */
export interface ListHostMsg {
  type: string;
  categories?: SessionCategories;
  settings?: SettingsView;
  seq?: number;
  hits?: SessionHit[];
  filtered?: boolean;
  markdown?: string;
  requestId?: string;
  title?: string;
  error?: string;
}

// composer: the shapes the composer and the dock under the thread read (transcript.ts SessionControls, Usage,
// SlashCommand, Attachment, QueuedPrompt, Question, PlanEntry, SessionGoal; protocol.ts Draft, FileHit,
// EditTurnRequest), and the view copy every patch and local change goes through

export interface OptionRef {
  id: string;
  name: string;
}

export interface OptionSource {
  id: string;
  name: string;
  /** `official` / `custom` */
  kind: string;
}

export interface SessionOption {
  id: string;
  name: string;
  description?: string;
  group?: OptionRef;
  source?: OptionSource;
  /** The agent's own classification (`full_access`, `auto_review`); display only */
  kind?: string;
}

export interface ConfigControl {
  id: string;
  name: string;
  /** model / thought_level / model_config / collaboration_mode / _permission_mode / _sidekick… */
  category?: string;
  /** `boolean` for an ACP boolean option; its options are the synthetic Off / On pair */
  type?: string;
  options: SessionOption[];
  value?: string;
}

export interface SessionControls {
  modes: SessionOption[];
  modeId?: string;
  modeConfigId?: string;
  options: ConfigControl[];
}

export interface Usage {
  used: number;
  size: number;
  cost?: number;
  /** A compaction finished and the agent has not reported since: `used` predates it, this is that figure */
  compactedFrom?: number;
}

export interface SlashCommandInput {
  hint: string;
}

export interface SlashCommand {
  name: string;
  description: string;
  input?: SlashCommandInput;
}

export interface TextContext {
  sourceId: string;
  sourceName: string;
  uri?: string;
  comment?: string;
}

/**
 * An attachment in every shape (transcript.ts Attachment, `kind` says which). In the composer an image's or a pasted
 * text's `blob` holds its base64 until the engine stores it and names the blob (`<hash>.<ext>`, which base64 never
 * holds); a file picked on the phone keeps its bytes in `data` (base64), since its path means nothing on the computer
 */
export interface Attachment {
  kind: string;
  blob?: string;
  mimeType?: string;
  name?: string;
  uri?: string;
  startLine?: number;
  endLine?: number;
  text?: string;
  comment?: string;
  context?: TextContext;
  /** The phone's own copy of a picked file, base64 (composer only, never on the wire as an Attachment) */
  data?: string;
  /** A picked photo's local file, for its thumbnail in the strip (composer only) */
  thumb?: string;
}

/** What the composer hands the engine with a prompt (protocol.ts Draft): images and texts carry their payload */
export interface Draft {
  kind: string;
  mimeType?: string;
  data?: string;
  name?: string;
  text?: string;
  uri?: string;
  startLine?: number;
  endLine?: number;
  comment?: string;
  context?: TextContext;
}

export interface QueuedPrompt {
  id: string;
  text: string;
  attachments?: Attachment[];
  sending?: boolean;
}

export interface TurnSettings {
  modeId?: string;
  config: Record<string, string>;
}

export interface TurnError {
  message: string;
  code?: number;
  kind?: string;
  retryable?: boolean;
  /** retry / login / new_session: the remedies an AIR failure declared */
  actions?: string[];
}

export interface QuestionOption {
  id: string;
  label: string;
  description?: string;
}

export interface Question {
  id: string;
  title?: string;
  text: string;
  /** single / multiple / text */
  kind: string;
  options: QuestionOption[];
  other?: boolean;
  numeric?: boolean;
  required?: boolean;
}

export type QuestionAnswer = string | string[];

export interface PlanEntry {
  title: string;
  /** pending / in_progress / completed */
  status: string;
  priority?: string;
}

export interface SessionGoal {
  objective: string;
  /** active / paused / blocked / limited / complete */
  status: string;
  iterations?: number;
  tokenBudget?: number;
  tokensUsed?: number;
  timeUsedSeconds?: number;
}

export interface FileHit {
  uri: string;
  path: string;
}

export interface EditTurnRequest {
  sessionId: string;
  turnIndex: number;
  turnCount: number;
  originalText: string;
  turnId?: string;
  text: string;
  retainedAttachments: number[];
  attachments: Draft[];
  settings: TurnSettings;
}

/** The composer's HostMsg replies: `files` (searchFiles) and `editTurnResult` (editTurn) */
export interface ComposerHostMsg {
  type: string;
  seq?: number;
  files?: FileHit[];
  requestId?: string;
  error?: string;
  /** `controls`: what a new session of `agent` offers (in `cwd` on a remote host) */
  agent?: string;
  controls?: ConfigControl[];
  modeState?: SessionControls;
  shapes?: Record<string, ConfigControl[]>;
  commands?: SlashCommand[];
  cwd?: string;
}

/** `view` with `turns` in place of its own, every other field kept (ArkTS has no object spread) */
export function viewWithTurns(view: SessionView, turns: Turn[]): SessionView {
  const out: SessionView = {
    id: view.id, agent: view.agent, title: view.title, cwd: view.cwd, status: view.status, running: view.running,
    rev: view.rev, turns: turns, controls: view.controls, usage: view.usage, commands: view.commands, queued: view.queued,
    sideHandoffs: view.sideHandoffs, canSteer: view.canSteer, goal: view.goal, goalActions: view.goalActions, subagents: view.subagents,
    earlier: view.earlier, remoteAuth: view.remoteAuth, forkedFrom: view.forkedFrom,
    runDevice: view.runDevice, standbyCopy: view.standbyCopy, canTakeOver: view.canTakeOver,
    error: view.error, errorNote: view.errorNote
  };
  return out;
}
