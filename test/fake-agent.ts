import { Readable, Writable } from 'node:stream';
import { randomUUID } from 'node:crypto';
import { appendFileSync, existsSync, readdirSync, readFileSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { spawn } from 'node:child_process';
import * as acp from '@agentclientprotocol/sdk';
import {
  agyFailure, agyFailureChunk, backgroundPrompt, droidChildren, droidGone, droidTimes, lateCommand, lateMs, lateStage, lateSteps, lateTurns,
} from './fakeBackgroundPrompts';
import { failurePrompt } from './fakeFailurePrompts';
import { handlePerfPrompt } from './fakePerfPrompts';
import { cancelled, cancelWaiters, lateTerminal, subagentPrompt } from './fakeSubagentPrompts';

// Claude's read-only credential probe is separate from ACP: session/new can succeed while signed out.
if (process.argv.slice(-4).join(' ') === '--cli auth status --json') {
  const status = process.env.FAKE_CLAUDE_AUTH_FILE
    ? readFileSync(process.env.FAKE_CLAUDE_AUTH_FILE, 'utf8')
    : JSON.stringify({ loggedIn: true, authMethod: 'api_key', apiProvider: 'firstParty' });
  process.stdout.write(status);
  process.exit(status.includes('"loggedIn":false') ? 1 : 0);
}

// Fake ACP agent: runs in a child process, plays different scripts based on the prompt text, feeding events to the AcpSession tests
// Scripts: default → thought + text; "tool" → tool call + permission request; "slow" → streams slowly, waits for cancel; "auth" → session/new fails with -32000;
// "big" → reports a very large usage; "/compact" → compaction_update in_progress → completed, usage drops;
// "autonomous" → claude-agent-acp's task-notification followup streaming after end_turn and ending with an origin-stamped usage_update ("autonomous-hang": no end);
// "task-stopped" → claude-agent-acp 0.93.0's acknowledgement of a background task stopped after end_turn, with no result after it:
// a `notice` with FAKE_NOTICES (the adapter's answer to clientCapabilities.session.notices, which this SDK's schema strips
// from initialize), else its bold-label agent text;
// "fail" → session/prompt rejects with a typed upstream error the way Devin does (once: the same prompt succeeds when sent again);
// "refuse" → stopReason refusal with no output; "truncate" → some text, then stopReason max_tokens; "mode:<id>" → current_mode_update to that mode;
// "tool-downgrade" / "tool-downgrade-late" → OpenCode's write: a permission request whose embedded toolCall is a low-fidelity copy
// (kind 'other', dir title, file+dir locations, rawInput.filepath) racing the real in_progress update
// "cursor-mcp" / "cursor-mcp-perm-first" / "cursor-mcp-title-only" → Cursor CLI MCP call opening with the streaming
// placeholder title "MCP: tool" before providerIdentifier / toolName arrive, then requesting approval
// "perm-meta" → permission request with the adapters' `_meta.permission` (title / description / defaultToNo, per-option details);
// "hook-write:<path>" / "hook-perm-write:<path>" / "hook-write-stop:<path>" / "hook-read:<path>" / "hook-turn:<steps>" / "…hook-fix:<path>…" → workspace hook scripts (edits on disk, see below);
// "image" → an image chunk splitting a text run plus a tool image content item;
// "subagents-*" → first-class subagent dialects: =native sends RFD `subagent_update` announcements plus child updates under each
//   child's own sessionId (c1 requests a permission, c2 cannot be cancelled); =nested announces a grandchild on c1's stream;
//   =orphan returns end_turn while c1 still runs; =late-terminal arms a queue so the next two prompts report c1 completed
//   then running (must be ignored); =lost has the agent itself report c1 disconnected; =early sends c9's updates before its announce (=early-flood over the buffer cap);
//   =claude sends the legacy `subagent_spawned`/`subagent_state_update` pair plus an `async_launched` toolResponse receipt
//   (=claude-async never reports a terminal state); =claude-resume runs k1, then a root SendMessage to it whose resumed run
//   `k1:generation:2` streams nothing for 1.5 s (claude-agent-acp 0.83.0 drops it; =claude-resume-wire sends one chunk
//   on it, as an adapter that delivers the run would; =claude-resume-air / -unannounced: see the scenario); =devin replays the Devin nested shape (run_subagent / subagent_started /
//   subagent_context / read_subagent / subagent_completed, child usage_update); =fusion is Devin Fusion's sidekick (`sk::` calls among the lead's own); =receipt is Kimi's Agent tool.
//   Extension kinds leave this process verbatim — the agent side does not validate outgoing params; the host's ndjson
//   rewrite (subagents/wire.ts) is what parks them in session_info_update
// "failure-*" → AIR sessionFailure payloads (only to clients advertising the capability): =retry sends a warning rev
//   then the turn-ending error at a higher rev on the prompt response _meta; =dup sends same/lower revision retransmits
//   plus a different id with identical text; =login ends the turn with category access + a login action; =login-reject
//   publishes the session-scoped login failure then rejects the prompt with a plain internalError (claude-agent-acp); =idle sends a
//   session-scoped error a tick after the turn settled (FAKE_LOAD_FAILURE re-sends one during session/load);
// "async-*" → AIR asyncTasks: =shell is codex's backgrounded tool row + spawned/progress/completed past end_turn;
//   =stop (=stop-nostop) spawns a stoppable (unstoppable) task the test stops through _session/async_task/stop
//   (FAKE_STOP_LOG records the request params); =orphan spawns with showInTranscript and no toolCallId, then names one;
//   =child puts the task on a subagent session that outlives the parent's turn
// "workflow" / "workflow-stop" → a Claude dynamic workflow: a Workflow tool row, its async task, and per-agent `_claude/sdkMessage`
//   task_progress frames that keep arriving after end_turn (=workflow-stop ends the run `stopped` while one agent still runs)
// "ask-devin" / "ask-kimi" → the ask_user_question tool call followed by an elicitation/create form shaped like that CLI's (Devin: no toolCallId, label in const,
// description in title, allowOther; Kimi: toolCallId, question texts joined in message); "ask-grok" → the `_x.ai/ask_user_question` request;
// "ask-agy" → antigravity-acp 1.2.1's ask_question: an `interaction_*` tool call (title = the question, rawInput {}) and a
// session/request_permission whose options are the answers, all allow_once but `deny`; the reply echoes what came back.
// "perm-choices" → an ordinary tool's permission with two allow_once options and no allow_always; the reply names the pick
// Resume: when resume doesn't know the sessionId, a cwd containing "gone" mimics Devin's session_not_found, otherwise reports unknown session;
// "dsh-active" / "dsh-cwd" / "dsh-unresumable" / "dsh-mcp" mimic DeepSeek Harness answering bare invalidParams for an active session,
// a cwd mismatch, an unresumable session and an MCP config error
// Login: when cwd contains "needs-auth", session/new requires authenticate first; authenticate validates _meta.api_key the way Devin does (only accepts
// good-key and its good-key-* siblings, one per test account); FAKE_EXHAUSTED_KEYS=<comma list> → a prompt under one of those keys streams some output,
// then runs out of quota: Devin's typed -32011 resource_exhausted, or with "quota-air" in the text the AIR quota_exhausted failure
// (category limit, no actions) codex-acp / claude-agent-acp end the turn with
// Process lifecycle knobs (env): FAKE_INIT_FAIL → initialize answers an error while the process stays up (an orphan unless the client kills it);
// FAKE_INIT_HANG → the initialize handler returns a promise that never settles; FAKE_STUBBORN → ignores SIGTERM and keeps the event loop busy,
// so only SIGKILL ends it; FAKE_SILENT_CANCEL → a cancel during background compaction drops the work without the usual "Compaction canceled." prose;
// FAKE_AUTH_REJECT → authenticate always fails (terminal login only); FAKE_TERMINAL_AUTH=<log file> → offer a `type: 'terminal'`
// auth method (only to clients that advertise clientCapabilities.auth.terminal, like claude-agent-acp), require auth on every
// session/new, and append each authenticate call's methodId to the file so a test can prove the method never went over the wire;
// FAKE_CLOSE_LOG → advertise sessionCapabilities.close and append the
// sessionId to that file on session/close; FAKE_CLOSE_DELAY_MS → session/close takes that long before it logs and answers; FAKE_PROMPT_CAPS=strict → advertise promptCapabilities { embeddedContext: false, image: false };
// FAKE_STARTUP_BANNER → pi-acp's startup banner: the session/new response carries _meta.piAcp.startupInfo and the same
// text is re-sent as one agent_message_chunk a tick later; =early instead sends it before session/new returns;
// FAKE_MODELS → comma-separated extra model options appended to the model configOption (read at spawn, so a second spawn sees new values);
// FAKE_MIRROR_MODES → pi-acp 0.0.33's shape: session/new's modes are the effort levels (`Thinking: <id>`, the thought_level ids)
// and every effort pick is echoed as current_mode_update before the set answers;
// FAKE_BOOL → offer a `type: 'boolean'` model_config option, but only to clients advertising clientCapabilities.session.configOptions.boolean;
// FAKE_BOOL_MODEL → that boolean only while this model is current (Claude's Fast exists on Opus only)
// FAKE_SIDEKICK → the built-in agent's `sidekick` select (custom category `_sidekick`: none, m1, m2), offered only to clients that
// declare clientCapabilities._meta["acpira/sidekick"], with its `sidekick_effort` select (low, high) while one is picked
// FAKE_APPROVAL → the built-in agent's `approval` select (custom category `_permission_mode`: ask, auto)
// FAKE_NO_EFFORT_MODEL → while that model is current, configOptions carry no effort select
// FAKE_EFFORTS → comma-separated extra effort options (`unavailable` is offered yet refused on set, like every `unavailable` value);
// FAKE_SPEED → Devin-shaped per-model controls (3000.11.3): m1 offers a `speed` Standard / Fast select and every effort, while any
// other model drops `speed` entirely and narrows effort to `high` (SWE-2 has no speed control and only medium / high / max);
// FAKE_CONFIG_LOG → append the raw session/set_config_option payload (configId / type / value) to that file;
// FAKE_CONFIG_DELAY_MS → setConfigOption and setMode wait that long before answering (rejections too), so tests can watch in-flight picks;
// FAKE_NEW_DELAY_MS → session/new waits that long before answering, so tests can pick while a session is still starting;
// FAKE_BYPASS_START → sessions also offer `bypassPermissions`, start in it and refuse to leave it (a CLI stuck in full access);
// =only offers no other mode, so there is nothing to switch to;
// FAKE_SESSION_DIR → a native session store on disk: sessions persist as <id>.json, resume/load restore them (load replays a
// "NATIVE_REPLAY" message), and the agent advertises sessionCapabilities.list, answering session/list with the dir's sessions
// (title "Fake <id8>", updatedAt = file mtime, newest first; cursor is a numeric offset, page size 50)
// FAKE_RESTORE_DEFAULTS → resume/load answer the process defaults (m1 / high / agent) instead of the saved session's
// choices, like claude-agent-acp 0.83.0, whose session/resume reports Fable 5.1 Medium / default mode for every session
// FAKE_STEERING → advertise `_meta.steering.supported` and take `_session/steering` the way claude-agent-acp does: while a
// "slow" prompt runs the text is injected (the loop answers it with a `steered:<text>` chunk), idle with the promptRequired
// opt-in it is handed back; =idle always answers promptRequired (the turn-just-ended race), =fail rejects every request.
// =codex is codex-acp 1.13.0: "slow" turns are bracketed by session_info_update `_meta.codex.threadStatus` active … idle, and an
// idle steer ignores the opt-in and runs a turn of its own (`startedNewTurn`, then active, `detached:<text>`, idle).
// =codex-late: a steer during "slow" ends that turn first (idle, end_turn) and then lands idle, the race the host has to absorb;
// =codex-gap: "slow" stops after 10 chunks, reports idle and answers the prompt 600 ms later.
// =agy is agy acp 1.5.x: no `_session/steering`; a prompt sent while "slow" runs takes that turn over, so the running prompt
// answers end_turn at once (usage 100 in / 10 out) and the new one streams `steered:<text>` and the chunks left, answering
// end_turn (usage 50 / 5) or cancelled when it is over; a further prompt takes over from it the same way. "slow perm" first
// waits on a permission card (allow), refusing every prompt meanwhile with agy's error; "slow perm bounce" refuses for 600 ms
// before the card even reaches the client, the way a steer can cross a card on the wire.
// =droid advertises Factory's promptWhileRunning. Concurrent prompts can answer on either side of the original reply.
// =fx advertises _meta.fx.steering. A marked text-only prompt joins "slow" and settles with it: absorbed once its
// user_message_chunk is replayed, dropped when cancel wins, or -32600 when the turn ended first ("late" is never taken).
// A "slow tool" turn opens a tool call and holds every steer unanswered until it is cancelled, which drops them: a foreground
// Bash on claude-agent-acp 0.86.0+, whose cancel drops the steered messages Claude Code has not picked up yet
// FAKE_AGENT_VERSION → the version `initialize` reports in agentInfo (default 0.0.0)
// A "slow compacting" turn compacts on its own from chunk 3 to chunk 15 (compaction_update in_progress … completed); a
// steer arriving meanwhile fails that compaction `aborted`, the way claude-agent-acp does
// FAKE_STEER_LOG → append every steering request's text to that file
// FAKE_GOAL → the goal extension: =codex is codex-acp 1.13.0 (`_meta.goal`, set / pause / resume / clear), =claude is
// claude-agent-acp (`_meta.jetbrains.air.goal`, set / clear, only to AIR clients). A `/goal <objective|pause|resume|clear>`
// prompt publishes the matching snapshot (session_info_update at the same key, null = cleared) and answers `goal:<arg>`;
// a "goal-done" prompt publishes the goal complete. `_session/goal` pause / clear publish the snapshot with no turn;
// FAKE_GOAL_LOG appends every request's action. =codex: an objective starting with "continue" leaves the goal active when
// its prompt returns, then runs one automatic continuation the way Codex does for an idle thread — threadStatus active,
// a `continued` chunk, the goal complete, idle 300 ms later — with no session/prompt. =acpira is the built-in agent: the
// codex-acp capability plus `acpira/continue: "/goal continue"`, so the client continues the goal; each `/goal continue`
// (logged as `continue`) answers `continued <n>` and meets the goal on the FAKE_GOAL_ROUNDS-th one (default 2), finds
// nothing to do once the goal is no longer active, and for an objective starting with "slow" takes 1 s and a stop, which
// pauses the goal; FAKE_GOAL_FAIL_ROUND=n fails the n-th continuation once, before any output
// FAKE_SLOW_STEP_MS → the pause between the 50 chunks of a "slow" turn (default 40 ms, so 2 s in all)
// FAKE_META_LOG → append `{ method, meta, cwd, dirs }` (the request's `_meta`, cwd and additionalDirectories) for every
// session/new, resume and load
// FAKE_NO_RESTORE → advertise neither session/resume nor session/load, even though the fake implements them
// FAKE_EXTRA_DIRS → advertise sessionCapabilities.additionalDirectories
// FAKE_REBUILD → claude-agent-acp 0.87.0's getOrCreateSession: a resume of a live session whose
// `_meta.claudeCode.options.settings` changed recreates it (a session/new starts there too), which resets model / effort / Fast to the defaults and keeps
// the live mode; the response carries modes and configOptions. A recreate of a session that never got a prompt fails with
// -32002 Resource not found, since Claude Code writes no transcript before the first turn. FAKE_REBUILD_FAIL=ultracode
// fails such a recreate when it asks for ultracode, =always fails every recreate (the session stays torn down either way)

if (process.env.FAKE_STUBBORN) {
  process.on('SIGTERM', () => {});
  setInterval(() => {}, 1 << 30);
}

const sessions = new Set<string>();
// The MCP servers each session was handed at session/new, for "mcp-call:"
const mcpBySession = new Map<string, acp.McpServer[]>();
// FAKE_STEERING: the sessions with a "slow" prompt in flight and the steered texts it has yet to answer
const steerable = new Set<string>();
const steered = new Map<string, string[]>();
// "slow compacting": the session's mid-turn compaction still under way
const compactingMidTurn = new Map<string, string>();
const steerMode = process.env.FAKE_STEERING ?? '';
const droidReplies = new Map<string, Array<() => void>>();
type FxSteer = { requestId: string | number | null; text: string; taken: boolean; done: (outcome: 'absorbed' | 'dropped' | 'late') => void };
const fxFinished = new Map<string, () => void>();
const fxSteers = new Map<string, FxSteer[]>();
const finishFxSteers = (sid: string, cancelledTurn: boolean) => {
  for (const steer of fxSteers.get(sid) ?? []) steer.done(steer.taken ? 'absorbed' : cancelledTurn ? 'dropped' : 'late');
  fxSteers.delete(sid);
};
const goalMode = process.env.FAKE_GOAL ?? '';
// The goal snapshot per session, published at the dialect's key
const goals = new Map<string, { objective: string; status: string; tokensUsed: number; timeUsedSeconds: number } | null>();
// =acpira: the continuations each session has run, and the sessions whose FAKE_GOAL_FAIL_ROUND already failed
const goalRounds = new Map<string, number>();
const goalFailed = new Set<string>();
const goalMeta = (goal: unknown) => goalMode === 'codex' || goalMode === 'acpira' ? { goal } : { jetbrains: { air: { version: 1, goal } } };
const goalCap = () => goalMode === 'codex'
  ? { goal: { version: 1, controlMethod: '_session/goal', actions: ['set', 'pause', 'resume', 'clear'] } }
  : goalMode === 'acpira' ? { goal: { version: 1, controlMethod: '_session/goal', actions: ['set', 'pause', 'resume', 'clear'], 'acpira/continue': '/goal continue' } }
  : goalMode === 'claude' && airCaps.length ? { jetbrains: { air: { version: 1, goal: { version: 1, controlMethod: '_session/goal', actions: ['set', 'clear'] } } } } : {};
const publishGoal = (client: acp.AgentContext, sessionId: string) => client.notify(acp.methods.client.session.update, { sessionId,
  update: { sessionUpdate: 'session_info_update', _meta: goalMeta(goals.get(sessionId) ?? null) } } as unknown as acp.SessionNotification);
const slowStepMs = Number(process.env.FAKE_SLOW_STEP_MS) || 40;
const codexLike = steerMode.startsWith('codex');
// codex-late: the steer that ends the running turn, and the moment that turn's response is out
const lateSteer = new Map<string, { text: string; done: () => void }>();
// agy: the sessions whose running prompt waits on a card, which refuse a prompt meanwhile
const agyCard = new Set<string>();
// agy: the prompt waiting to take over the session's running "slow" turn, handed the chunk index it carries on from
const agyTakeover = new Map<string, (from: number) => void>();
// agy: the running prompt hands its turn to the waiting one and answers at once
const agyHandOver = (sid: string, i: number, usage: { inputTokens: number; outputTokens: number }): acp.PromptResponse | undefined => {
  const take = agyTakeover.get(sid);
  if (!take) return undefined;
  agyTakeover.delete(sid);
  // After this response is on the wire, as agy streams the steer's part only once the running prompt has answered
  setTimeout(() => take(i), 20);
  return { stopReason: 'end_turn', usage: { ...usage, totalTokens: usage.inputTokens + usage.outputTokens } };
};
const threadStatus = (sessionId: string, type: 'active' | 'idle') => ({ sessionId,
  update: { sessionUpdate: 'session_info_update', _meta: { codex: { threadStatus: type === 'active' ? { type, activeFlags: [] } : { type } } } } }) as unknown as acp.SessionNotification;
const modes = new Map<string, string>();
// What the client's initialize declared: a boolean configOption is only offered to clients that advertised
// clientCapabilities.session.configOptions.boolean (codex-acp degrades fast-mode to an on/off select otherwise)
let booleanCap = false;
// The client runs a sidekick (`_meta["acpira/sidekick"]`, the engine): FAKE_SIDEKICK's select is offered
let sidekickCap = false;
// clientCapabilities._meta.jetbrains.air.capabilities: sessionFailure / asyncTasks payloads only go out
// to clients that named them, the same gate both real adapters run through clientSupportsAirCapability
let airCaps: string[] = [];
// Optional native store for account-switch tests: context belongs to the session,
// survives process replacement, and is never reconstructed from the UI transcript.
const sessionDir = process.env.FAKE_SESSION_DIR;
type SavedSession = { prompts: acp.ContentBlock[][]; mode: string; config: Record<string, string>; cwd?: string };
function readSession(id: string): SavedSession | undefined {
  const file = sessionDir && join(sessionDir, `${id}.json`);
  return file && existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : undefined;
}
function saveSession(id: string, prompts = readSession(id)?.prompts ?? [], cwd = readSession(id)?.cwd) {
  if (sessionDir) writeFileSync(join(sessionDir, `${id}.json`), JSON.stringify({ prompts, mode: modes.get(id) ?? 'agent', config, cwd }));
}
// codex-acp canonicalizes the cwd it stores for a thread (macOS /var → /private/var); sessions created through a
// symlinked project path land in the store under the resolved path
const canonicalCwd = (cwd: string) => { try { return realpathSync(cwd); } catch { return cwd; } };
// FAKE_MCP_TRACE: one line per session/new, resume and load with the mcpServers the client handed over
function logMeta(method: string, meta: unknown, cwd?: string, dirs?: string[]) {
  // `execServer`: where a Codex in a folder on an SSH host was told its tools run (rust remote/codex_exec.rs)
  const execServer = process.env.CODEX_EXEC_SERVER_URL;
  if (process.env.FAKE_META_LOG) appendFileSync(process.env.FAKE_META_LOG, `${JSON.stringify({ method, meta: meta ?? null, cwd, ...(dirs ? { dirs } : {}), ...(execServer ? { execServer } : {}) })}\n`);
}
// FAKE_REBUILD: the settings each live session was built with, the part of the adapter's fingerprint the host changes
const builtWith = new Map<string, string>();
// FAKE_REBUILD: sessions that have had a prompt, i.e. whose transcript Claude Code would have written
const prompted = new Set<string>();
const settingsOf = (meta: unknown) => JSON.stringify((meta as { claudeCode?: { options?: { settings?: unknown } } } | undefined)?.claudeCode?.options?.settings ?? null);
function logMcp(method: string, servers: unknown) {
  if (process.env.FAKE_MCP_TRACE) appendFileSync(process.env.FAKE_MCP_TRACE, `${method} ${JSON.stringify(servers ?? null)}\n`);
}
// One MCP stdio session: initialize, tools/list, one tools/call (with `meta` as its `_meta`); the server process ends with it
function callMcp(server: Extract<acp.McpServer, { command: string }>, tool: string, args: unknown, meta?: Record<string, unknown>): Promise<{ tools: string[]; result: unknown }> {
  return new Promise((resolve, reject) => {
    const env = { ...process.env, ...Object.fromEntries(server.env.map(e => [e.name, e.value])) };
    const child = spawn(server.command, server.args, { env, stdio: ['pipe', 'pipe', 'ignore'] });
    const timer = setTimeout(() => { child.kill(); reject(new Error('MCP call timed out')); }, 40_000);
    let tools: string[] = [];
    let buf = '';
    child.stdout.on('data', (d: Buffer) => {
      buf += d.toString();
      let nl: number;
      while ((nl = buf.indexOf('\n')) >= 0) {
        const msg = JSON.parse(buf.slice(0, nl)) as { id?: number; result?: { tools?: { name: string }[] } };
        buf = buf.slice(nl + 1);
        if (msg.id === 2) tools = (msg.result?.tools ?? []).map(t => t.name);
        if (msg.id === 3) { clearTimeout(timer); child.stdin.end(); resolve({ tools, result: msg.result }); }
      }
    });
    child.on('error', e => { clearTimeout(timer); reject(e); });
    const line = (m: unknown) => child.stdin.write(`${JSON.stringify(m)}\n`);
    line({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'fake-agent', version: '0' } } });
    line({ jsonrpc: '2.0', method: 'notifications/initialized' });
    line({ jsonrpc: '2.0', id: 2, method: 'tools/list' });
    line({ jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: tool, arguments: args, ...(meta ? { _meta: meta } : {}) } });
  });
}
function rejectMcp(servers: unknown[] | undefined) {
  if (process.env.FAKE_MCP_REJECT && servers?.length) throw acp.RequestError.internalError(undefined, 'cannot start MCP servers');
}
function restoreSession(id: string, cwd: string): acp.LoadSessionResponse {
  // Same gate as session/new: auth is a property of the session's cwd, not of restore in general
  if (!authed && cwd.includes('needs-auth')) throw acp.RequestError.authRequired();
  const saved = readSession(id);
  if (!saved) throw new acp.RequestError(-32016, 'Session not found', { 'cognition.ai/errorKind': 'session_not_found' });
  sessions.add(id);
  if (process.env.FAKE_RESTORE_DEFAULTS) {
    modes.set(id, 'agent');
    Object.assign(config, { model: 'm1', effort: 'high', fast: 'false' });
  } else {
    modes.set(id, saved.mode);
    Object.assign(config, saved.config);
  }
  // A cwd with no-modes restores without modes too, like its session/new (Grok never advertises them)
  return {
    ...(cwd.includes('no-modes') ? {} : { modes: { currentModeId: saved.mode, availableModes: [{ id: 'agent', name: 'Agent' }, { id: 'plan', name: 'Plan' }] } }),
    configOptions: configOptions(),
  };
}
let seq = 0;
let usedTokens = 1234;
let compactions = 0;
// Background-compaction fixtures are released explicitly through setConfig so
// tests can place a follow-up between the RPC acknowledgement and status events.
const backgroundStyle = process.env.FAKE_COMPACTION;
const grokUsage = process.env.FAKE_GROK_USAGE;
// FAKE_COMPACTION=antigravity is agy acp 1.5.13's `/compact`: it compacts with nothing on the wire but one usage_update
// carrying the compaction request's own (pre-compaction) size, then an empty end_turn
// FAKE_COMPACTION_SILENT_USAGE: background compaction reports no context afterwards (Devin 3000.11.3); the next ordinary reply does
const silentCompactionUsage = !!process.env.FAKE_COMPACTION_SILENT_USAGE;
let background: ((status: 'start' | 'completed' | 'cancelled') => Promise<void>) | undefined;

const app = acp.agent({ name: 'fake-agent' })
  .onRequest('_x.ai/session/info', value => value as { sessionId: string }, ({ params }) => {
    if (!grokUsage || grokUsage === 'unsupported') throw acp.RequestError.methodNotFound('_x.ai/session/info');
    if (grokUsage === 'malformed') return { result: { sessionId: params.sessionId, context: { used: -1, total: 0 } } };
    return { result: { sessionId: params.sessionId, context: { used: usedTokens, total: config.model === 'm2' ? 250_000 : 1_000_000 } } };
  })
  .onRequest(acp.methods.agent.initialize, ({ params }) => {
    if (process.env.FAKE_INIT_FAIL) throw acp.RequestError.internalError(undefined, 'initialize refused by fixture');
    if (process.env.FAKE_INIT_HANG) return new Promise<never>(() => {});
    booleanCap = params.clientCapabilities?.session?.configOptions?.boolean != null;
    sidekickCap = (params.clientCapabilities?._meta as Record<string, unknown> | undefined)?.['acpira/sidekick'] === true;
    const air = (params.clientCapabilities?._meta as { jetbrains?: { air?: { capabilities?: unknown } } } | undefined)?.jetbrains?.air?.capabilities;
    airCaps = Array.isArray(air) ? air.filter((c): c is string => typeof c === 'string') : [];
    // FAKE_INIT_LOG: the client's _meta as received, so a test can assert the AIR capabilities on the wire
    if (process.env.FAKE_INIT_LOG) appendFileSync(process.env.FAKE_INIT_LOG, `${JSON.stringify(params.clientCapabilities?._meta ?? null)}\n`);
    return {
      protocolVersion: acp.PROTOCOL_VERSION,
      agentInfo: { name: 'fake', version: process.env.FAKE_AGENT_VERSION ?? '0.0.0' },
      agentCapabilities: {
        ...(steerMode === 'droid' ? { _meta: { factory: { promptWhileRunning: true } } } : {}),
        ...(steerMode === 'fx' ? { _meta: { fx: { steering: true } } } : {}),
        loadSession: !process.env.FAKE_NO_RESTORE,
        sessionCapabilities: process.env.FAKE_LOAD_ONLY || process.env.FAKE_NO_RESTORE ? {} : { resume: {}, ...(process.env.FAKE_CLOSE_LOG ? { close: {} } : {}), ...(sessionDir || lateMs ? { list: {} } : {}), ...(process.env.FAKE_EXTRA_DIRS ? { additionalDirectories: {} } : {}) },
        promptCapabilities: process.env.FAKE_PROMPT_CAPS === 'strict' ? { embeddedContext: false, image: false } : { embeddedContext: true },
        // FAKE_MCP_TRACE: http but not sse, so a test sees the client filter client-provided servers by transport
        ...(process.env.FAKE_MCP_TRACE ? { mcpCapabilities: { http: true, sse: false } } : {}),
      },
      // Only a fake with an extension to advertise answers with `_meta` at all
      ...(process.env.FAKE_STEERING || Object.keys(goalCap()).length
        ? { _meta: { ...(steerMode && !['agy', 'droid', 'fx'].includes(steerMode) ? { steering: { supported: true } } : {}), ...goalCap() } } : {}),
      authMethods: [
        { id: 'fake.login', name: 'Fake login', description: 'run fake login' },
        // Terminal methods are only offered to clients that can run them (claude-agent-acp gates its logins the same way)
        ...(process.env.FAKE_TERMINAL_AUTH && params.clientCapabilities?.auth?.terminal === true
          // FAKE_FLAG lets a test check the method's env overriding a var the agent def also sets
          ? [{ id: 'term-login', name: 'Terminal login', description: 'run in a terminal', type: 'terminal' as const, args: ['--login'], env: { FAKE_LOGIN: '1', FAKE_FLAG: 'method' } }]
          : []),
      ],
    };
  })
  .onRequest(acp.methods.agent.session.new, async ({ params, client }) => {
    logMcp('new', params.mcpServers);
    // FAKE_NEW_DELAY_MS: a slow session/new, so a test can act while the session is still starting
    await new Promise(r => setTimeout(r, Number(process.env.FAKE_NEW_DELAY_MS) || 0));
    // FAKE_STARTUP_BANNER: pi-acp's prelude — the response carries _meta.piAcp.startupInfo and the same text is re-sent
    // as one agent_message_chunk a tick later; =early keeps the old pre-response timing (before any session exists)
    const banner = process.env.FAKE_STARTUP_BANNER ? 'pi v0.0 banner' : undefined;
    const lateBanner = banner && process.env.FAKE_STARTUP_BANNER !== 'early' ? banner : undefined;
    if (banner && !lateBanner) {
      await client.notify(acp.methods.client.session.update, { sessionId: 'pending-session',
        update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: banner } } });
    }
    if (!authed && (params.cwd.includes('needs-auth') || !!process.env.FAKE_TERMINAL_AUTH)) {
      // Mimic Kimi: the reason goes to stderr as an ndjson log line, the -32000 itself carries nothing
      if (process.env.FAKE_AUTH_HINT === 'devin') {
        process.stderr.write('2026-09-07T06:49:18.250107Z WARN run_acp_server:acp_bridge_dispatch{method="session/new" queue_wait_ms=0}:new_session: chisel_agent::acp_server::agent_impl: ACP: Creating session without credentials - agent may not work\n');
      } else {
        process.stderr.write(`${JSON.stringify({ level: 'info', msg: 'acp: auth readiness probe failed, trying the OAuth summary', error: 'provider managed:fake has no credential configured' })}\n`);
      }
      // Mimic Devin: the JSON-RPC layer then echoes its own error response to stderr — noise the client must not mistake for a diagnosis
      process.stderr.write('2026-01-01T00:00:00Z WARN run_acp_server: agent_client_protocol::jsonrpc::outgoing_actor: Sending error response id=Number(1) method=session/new error=Error { code: -32000: Authentication required, message: "ACP host has not authenticated." }\n');
      throw acp.RequestError.authRequired();
    }
    // FAKE_MCP_LOG: one line per session/new with the names of the MCP servers it was handed;
    // FAKE_MCP_REJECT: refuse any session/new, resume or load that carries MCP servers (an agent that cannot start them)
    if (process.env.FAKE_MCP_LOG) appendFileSync(process.env.FAKE_MCP_LOG, `${JSON.stringify(params.mcpServers.map(s => s.name))}\n`);
    if (process.env.FAKE_MCP_REJECT && params.mcpServers.length) throw acp.RequestError.internalError(undefined, 'cannot start MCP servers');
    const sessionId = sessionDir ? randomUUID() : `s${++seq}`;
    sessions.add(sessionId);
    mcpBySession.set(sessionId, params.mcpServers);
    // FAKE_AUTO_MCP_CALL="<tool> <json>" (several on separate lines): the first session makes those calls on its own, one
    // every FAKE_AUTO_MCP_GAP ms (default 1500) starting that long after it opens, and appends each outcome to FAKE_AUTO_MCP_OUT
    // (an IDE run where no prompt can be typed in)
    const auto = process.env.FAKE_AUTO_MCP_CALL;
    const acpira = params.mcpServers.find(m => m.name === 'acpira' && 'command' in m) as Extract<acp.McpServer, { command: string }> | undefined;
    if (auto && acpira && seq <= 1 && process.env.FAKE_AUTO_MCP_OUT) {
      const gap = Number(process.env.FAKE_AUTO_MCP_GAP ?? 1500);
      void (async () => {
        for (const call of auto.split('\n').filter(Boolean)) {
          await new Promise(r => setTimeout(r, gap));
          const [tool = '', ...rest] = call.split(' ');
          const r = await callMcp(acpira, tool, JSON.parse(rest.join(' ') || '{}') as unknown).catch((e: unknown) => ({ error: String(e) }));
          appendFileSync(process.env.FAKE_AUTO_MCP_OUT!, `${JSON.stringify(r)}\n`);
        }
      })();
    }
    logMeta('new', params._meta, params.cwd, params.additionalDirectories);
    builtWith.set(sessionId, settingsOf(params._meta));
    // Like the recreate below, a new claude-agent-acp session starts on the adapter's defaults
    if (process.env.FAKE_REBUILD) Object.assign(config, { model: 'm1', effort: 'high', fast: 'false' });
    saveSession(sessionId, [], canonicalCwd(params.cwd));
    // FAKE_IDLE_FAILURE: a session-scoped failure lands while no prompt is in flight — it must synthesize
    // its own transcript row (the prompt-triggered failure-idle script appends into the last agent turn)
    if (process.env.FAKE_IDLE_FAILURE && airCaps.includes('sessionFailure')) setTimeout(() => {
      void client.notify(acp.methods.client.session.update, { sessionId,
        update: { sessionUpdate: 'session_info_update', _meta: { jetbrains: { air: { version: 1, sessionFailure: {
          id: 'sess-1', revision: 1, category: 'connection', severity: 'error', title: 'Connection lost',
          details: 'upstream went away', actions: ['new_session'] } } } } } as unknown as acp.SessionNotification });
    }, 40);
    if (lateBanner) {
      setTimeout(() => { void client.notify(acp.methods.client.session.update, { sessionId,
        update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: lateBanner } } }); }, 0);
    }
    if (goalMode === 'antigravity') {
      setTimeout(() => {
        void client.notify(acp.methods.client.session.update, {
          sessionId,
          update: {
            sessionUpdate: 'available_commands_update',
            availableCommands: [
              { name: 'goal', description: 'Run until the specified goal is completely finished.' },
              { name: 'compact', description: 'compact it' },
            ],
          },
        });
      }, 0);
    }
    return {
      sessionId,
      ...(lateBanner ? { _meta: { piAcp: { startupInfo: lateBanner } } } : {}),
      // when cwd contains no-modes, mimic Grok: omit modes, forcing the client to use the registry's synthesized modes
      ...(params.cwd.includes('no-modes') ? {} : { modes: process.env.FAKE_MIRROR_MODES ? mirrorModes()
        // FAKE_MIXED_MODES=claude|agy|droid → that CLI's one list of permission levels and working mode; fx|fx-full → fx 0.0.18's three
        // permission levels, started in `auto` or (its saved `permission_mode`) in `full-access`
        : process.env.FAKE_MIXED_MODES?.startsWith('fx')
          ? { currentModeId: process.env.FAKE_MIXED_MODES === 'fx-full' ? 'full-access' : 'auto', availableModes: ['auto', 'ask', 'full-access'].map(id => ({ id, name: id })) }
        : process.env.FAKE_MIXED_MODES === 'droid'
          ? { currentModeId: 'normal', availableModes: ['normal', 'spec', 'auto-low', 'auto-medium', 'auto-high'].map(id => ({ id, name: id })) }
        : process.env.FAKE_MIXED_MODES
          ? { currentModeId: 'default', availableModes: (process.env.FAKE_MIXED_MODES === 'agy' ? ['default', 'accept-edits', 'auto', 'plan']
            : ['default', 'acceptEdits', 'plan', 'auto', 'bypassPermissions']).map(id => ({ id, name: id })) }
        : process.env.FAKE_BYPASS_START
          ? { currentModeId: 'bypassPermissions', availableModes: [...(process.env.FAKE_BYPASS_START === 'only' ? [] : [{ id: 'agent', name: 'Agent' }, { id: 'plan', name: 'Plan' }]), { id: 'bypassPermissions', name: 'Bypass' }] }
          : { currentModeId: 'agent', availableModes: [{ id: 'agent', name: 'Agent' }, { id: 'plan', name: 'Plan' }] } }),
      configOptions: configOptions(),
    };
  })
  .onRequest(acp.methods.agent.session.resume, async ({ params, client }) => {
    logMcp('resume', (params as { mcpServers?: unknown }).mcpServers);
    logMeta('resume', params._meta, params.cwd, params.additionalDirectories);
    // A switchable fixture for codex-acp's provider-bound thread; the original provider still resumes normally.
    if (process.env.FAKE_CODEX_PROVIDER_FILE) {
      const current = readFileSync(process.env.FAKE_CODEX_PROVIDER_FILE, 'utf8');
      if (current !== 'original') throw acp.RequestError.invalidRequest({ reason: 'model_provider_mismatch', sessionId: params.sessionId,
        modelProvider: 'original', currentModelProvider: current }, 'This chat uses a different model provider.');
    }
    const emitResumeNotices = async () => {
      if (!process.env.FAKE_RESUME_NOTICES) return;
      const push = (title: string) => client.notify(acp.methods.client.session.update, {
        sessionId: params.sessionId,
        update: { sessionUpdate: 'notice', severity: 'warning', title } as unknown as acp.SessionUpdate,
      });
      await push('`[features].multi_agent` is deprecated. It still controls the V1 fallback.');
      setTimeout(() => {
        void push('Codex is ignoring 2 unrecognized configuration settings. Check for typos or deprecated settings.\n  user (~/.codex/config.toml): `features.remote_connections` is ignored.');
        void push('This session was recorded with model `gpt-6.2-astra` but is resuming with `gpt-6.1-sol`. Consider switching back to `gpt-6.2-astra` as it may affect Codex performance.');
      }, 15);
    };
    if (process.env.FAKE_REBUILD && builtWith.has(params.sessionId)) {
      const settings = settingsOf(params._meta);
      if (!sessions.has(params.sessionId) || builtWith.get(params.sessionId) !== settings) {
        // teardownSession first, then createSession({ resume }): a failing create leaves the session torn down
        sessions.delete(params.sessionId);
        if (!prompted.has(params.sessionId)) throw new acp.RequestError(-32002, `Resource not found: ${params.sessionId}`, { uri: params.sessionId });
        const fail = process.env.FAKE_REBUILD_FAIL;
        if (fail === 'always' || (fail === 'ultracode' && settings.includes('"ultracode":true'))) throw acp.RequestError.internalError(undefined, 'createSession failed');
        sessions.add(params.sessionId);
        builtWith.set(params.sessionId, settings);
        Object.assign(config, { model: 'm1', effort: 'high', fast: 'false' });
      }
      return { modes: { currentModeId: modes.get(params.sessionId) ?? 'agent', availableModes: [{ id: 'agent', name: 'Agent' }, { id: 'plan', name: 'Plan' }] },
        configOptions: configOptions() };
    }
  rejectMcp((params as { mcpServers?: unknown[] }).mcpServers);
    if (sessionDir) {
      const restored = restoreSession(params.sessionId, params.cwd);
      await emitResumeNotices();
      return restored;
    }
    // cwd containing "flaky-resume": while a resume.lock file sits in it, restores fail with a transport-level
    // internal error — a transient restore failure, not a missing session; removing the file makes them succeed
    if (params.cwd.includes('flaky-resume')) {
      if (existsSync(join(params.cwd, 'resume.lock'))) throw acp.RequestError.internalError(undefined, 'transient restore failure');
      sessions.add(params.sessionId);
      return { modes: { currentModeId: 'agent', availableModes: [{ id: 'agent', name: 'Agent' }, { id: 'plan', name: 'Plan' }] } };
    }
    if (!sessions.has(params.sessionId)) {
      // DeepSeek Harness reports every restore problem as a bare invalidParams whose reason is only in the message
      if (params.cwd.includes('dsh-active')) throw acp.RequestError.invalidParams(undefined, `session is already active: ${params.sessionId}`);
      if (params.cwd.includes('dsh-cwd')) throw acp.RequestError.invalidParams(undefined, `session cwd does not match: ${params.cwd}`);
      if (params.cwd.includes('dsh-unresumable')) throw acp.RequestError.invalidParams(undefined, `session is not resumable: ${params.sessionId}`);
      if (params.cwd.includes('dsh-mcp')) throw acp.RequestError.invalidParams(undefined, 'mcp server "fs": command not found');
      // when cwd contains gone, mimic Devin: empty sessions get swept once the process exits, report session_not_found
      if (params.cwd.includes('gone')) throw new acp.RequestError(-32016, 'Session not found', { 'cognition.ai/errorKind': 'session_not_found', 'cognition.ai/retryable': false });
      // cwd containing "locked": Devin's session_locked — another process holds the session. A holder.pid file in it names
      // the holder the way Devin's message does; once that process is gone the session resumes
      if (params.cwd.includes('locked')) {
        const holderFile = join(params.cwd, 'holder.pid');
        const holder = existsSync(holderFile) ? Number(readFileSync(holderFile, 'utf8').trim()) : undefined;
        const alive = (pid: number) => { try { process.kill(pid, 0); return true; } catch { return false; } };
        if (holder === undefined) throw new acp.RequestError(-32015, 'Session is locked', { 'cognition.ai/errorKind': 'session_locked', 'cognition.ai/retryable': true });
        if (alive(holder)) {
          throw new acp.RequestError(-32015, `Session '${params.sessionId}' is already open in another process (PID ${holder}). Close the other instance before opening it here.`,
            { 'cognition.ai/errorKind': 'session_locked', 'cognition.ai/retryable': true });
        }
        sessions.add(params.sessionId);
        return { modes: { currentModeId: 'agent', availableModes: [{ id: 'agent', name: 'Agent' }, { id: 'plan', name: 'Plan' }] } };
      }
      throw acp.RequestError.invalidParams({ sessionId: params.sessionId }, 'unknown session');
    }
    return { modes: { currentModeId: 'plan', availableModes: [{ id: 'agent', name: 'Agent' }, { id: 'plan', name: 'Plan' }] } };
  })
  .onRequest(acp.methods.agent.session.list, ({ params }) => {
    // FAKE_LATE_REPLY: the sessions with a background command, their time moving as it exits and is answered
    if ((lateMs || droidTimes.size) && !sessionDir) {
      return { sessions: [
        ...[...lateTurns.keys()].map(id => ({ sessionId: id, cwd: params.cwd ?? '', title: 'Late', updatedAt: new Date(lateStage(id) * 1000).toISOString() })),
        ...[...droidTimes].map(([id, at]) => ({ sessionId: id, cwd: params.cwd ?? '', title: 'Droid', updatedAt: new Date(at).toISOString() })),
      ] };
    }
    if (!sessionDir) throw acp.RequestError.methodNotFound(acp.methods.agent.session.list);
    const all = readdirSync(sessionDir).filter(f => f.endsWith('.json'))
      .map(f => ({ id: f.slice(0, -'.json'.length), mtime: statSync(join(sessionDir, f)).mtime, saved: readSession(f.slice(0, -'.json'.length)) }))
      .sort((a, b) => b.mtime.getTime() - a.mtime.getTime());
    const offset = Number(params.cursor) || 0;
    // FAKE_LIST_PAGE: page size (default 50). codex-acp filters each page by the request cwd AFTER slicing the full
    // list, so a page that only held other projects still carries nextCursor — mirror that order of operations
    const size = Number(process.env.FAKE_LIST_PAGE) || 50;
    const page = all.slice(offset, offset + size).filter(f => !params.cwd || !f.saved?.cwd || f.saved.cwd === params.cwd);
    return {
      sessions: page.map(f => ({ sessionId: f.id, cwd: f.saved?.cwd ?? params.cwd ?? '', title: `Fake ${f.id.slice(0, 8)}`, updatedAt: f.mtime.toISOString() })),
      ...(offset + size < all.length ? { nextCursor: String(offset + size) } : {}),
    };
  })
  .onRequest(acp.methods.agent.session.load, async ({ params, client }) => {
    logMcp('load', params.mcpServers);
    logMeta('load', params._meta, params.cwd, params.additionalDirectories);
    rejectMcp(params.mcpServers);
    // FAKE_LATE_REPLY: the live session's conversation as it stands, whole messages where the turn sent chunks
    if (lateMs && lateTurns.has(params.sessionId)) {
      const stage = lateStage(params.sessionId);
      const replay = (update: acp.SessionUpdate) => client.notify(acp.methods.client.session.update, { sessionId: params.sessionId, update });
      await replay({ sessionUpdate: 'user_message_chunk', content: { type: 'text', text: 'late-command' } });
      await replay(lateCommand(stage > 0));
      await replay({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Started it.' } });
      if (stage > 1) {
        await replay({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'The command exited.' } });
        if (lateSteps.has(params.sessionId)) {
          await replay({ sessionUpdate: 'tool_call', toolCallId: 'late-2', title: 'Read out.txt', kind: 'read', status: stage > 2 ? 'completed' : 'in_progress' });
        }
        if (stage > 2 || !lateSteps.has(params.sessionId)) {
          await replay({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Late reply: late-done' } });
        }
      }
      return {};
    }
    const droidChild = droidChildren.get(params.sessionId);
    if (droidChild) {
      setTimeout(() => {
        void client.notify(acp.methods.client.session.update, { sessionId: params.sessionId,
          update: { sessionUpdate: 'user_message_chunk', content: { type: 'text', text: droidChild.task } } }).then(droidChild.loaded);
      }, 0);
      return {};
    }
    if (droidGone.has(params.sessionId)) throw acp.RequestError.invalidParams({ sessionId: params.sessionId }, 'Unknown session identifier');
    if (!sessionDir) throw acp.RequestError.methodNotFound(acp.methods.agent.session.load);
    const restored = restoreSession(params.sessionId, params.cwd);
    // Native load replays content; an existing local transcript must not duplicate it.
    await client.notify(acp.methods.client.session.update, { sessionId: params.sessionId,
      update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'NATIVE_REPLAY' } } });
    // FAKE_LOAD_FAILURE: a sessionFailure rides the replay — the record already carries the notice row it produced
    if (process.env.FAKE_LOAD_FAILURE && airCaps.includes('sessionFailure')) {
      await client.notify(acp.methods.client.session.update, { sessionId: params.sessionId,
        update: { sessionUpdate: 'session_info_update', _meta: { jetbrains: { air: { version: 1, sessionFailure: {
          id: 'sess-1', revision: 1, category: 'connection', severity: 'error', title: 'Connection lost', actions: ['new_session'] } } } } } as unknown as acp.SessionNotification });
    }
    return restored;
  })
  .onRequest(acp.methods.agent.authenticate, ({ params }) => {
    // FAKE_TERMINAL_AUTH: every authenticate call is logged so the test can assert a terminal method never reached the wire
    const authLog = process.env.FAKE_TERMINAL_AUTH;
    if (authLog) appendFileSync(authLog, `${params.methodId}\n`);
    // FAKE_AUTH_REJECT: a CLI whose ACP authenticate never succeeds, so the host has to fall back to the registry's terminal login
    if (process.env.FAKE_AUTH_REJECT) throw acp.RequestError.authRequired({ reason: 'use the terminal login' });
    const key = params._meta?.api_key;
    if (key !== undefined && (typeof key !== 'string' || !/^good-key(-|$)/.test(key))) throw acp.RequestError.authRequired({ reason: 'bad key' });
    if (typeof key === 'string') apiKey = key;
    authed = true;
    return {};
  })
  .onRequest('_session/steering', value => value as { sessionId: string; prompt: acp.ContentBlock[]; _meta?: { steering?: { idleBehavior?: string } } }, async ({ params, client }) => {
    const mode = steerMode;
    if (!mode || mode === 'agy') throw acp.RequestError.methodNotFound('_session/steering');
    const sid = params.sessionId;
    const text = params.prompt.map(p => (p.type === 'text' ? p.text : `[${p.type}]`)).join('');
    if (process.env.FAKE_STEER_LOG) appendFileSync(process.env.FAKE_STEER_LOG, `${text}\n`);
    if (mode === 'fail') throw acp.RequestError.internalError(undefined, 'steering refused by fixture');
    if (mode === 'codex-late' && steerable.has(sid)) {
      // The turn wraps up before the steer is looked at: its idle and response go out first
      await new Promise<void>(done => lateSteer.set(sid, { text, done }));
    } else if (mode !== 'idle' && steerable.has(sid)) {
      // claude-agent-acp: a message steered in while it compacts aborts the compaction
      const compaction = compactingMidTurn.get(sid);
      if (compaction) {
        compactingMidTurn.delete(sid);
        await client.notify(acp.methods.client.session.update, { sessionId: sid,
          update: { sessionUpdate: 'compaction_update', compactionId: compaction, status: 'failed', error: 'aborted' } } as unknown as acp.SessionNotification);
      }
      steered.set(sid, [...steered.get(sid) ?? [], text]);
      return { outcome: 'injected' };
    }
    if (!codexLike && params._meta?.steering?.idleBehavior === 'promptRequired') return { outcome: 'promptRequired', reason: 'noRunningTurn' };
    // codex-acp starts a turn of its own, bracketed like any other
    setTimeout(async () => {
      await client.notify(acp.methods.client.session.update, threadStatus(sid, 'active'));
      await client.notify(acp.methods.client.session.update, { sessionId: sid, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `detached:${text}` } } });
      await new Promise(r => setTimeout(r, 300));
      await client.notify(acp.methods.client.session.update, threadStatus(sid, 'idle'));
    }, 20);
    return { outcome: 'startedNewTurn' };
  })
  .onRequest('_session/goal', value => value as { sessionId: string; action: string; objective?: string }, async ({ params, client }) => {
    if (!goalMode) throw acp.RequestError.methodNotFound('_session/goal');
    if (process.env.FAKE_GOAL_LOG) appendFileSync(process.env.FAKE_GOAL_LOG, `${params.action}\n`);
    const goal = goals.get(params.sessionId);
    if (params.action === 'pause' && goal) goals.set(params.sessionId, { ...goal, status: 'paused' });
    else if (params.action === 'clear') goals.set(params.sessionId, null);
    else return {};
    await publishGoal(client, params.sessionId);
    return {};
  })
  .onRequest('_session/async_task/stop', value => value as { sessionId: string; asyncTaskId: string }, ({ params, client }) => {
    // FAKE_STOP_LOG: every stop request is appended so a test can assert the params — and prove none was sent
    if (process.env.FAKE_STOP_LOG) appendFileSync(process.env.FAKE_STOP_LOG, `${params.sessionId} ${params.asyncTaskId}\n`);
    const { sessionId, asyncTaskId } = params;
    setTimeout(() => {
      void client.notify(acp.methods.client.session.update, { sessionId,
        update: { sessionUpdate: 'async_task_state_update', asyncTaskId, state: 'stopped' } } as unknown as acp.SessionNotification);
    }, 20);
    return { stopped: true };
  })
  .onRequest(acp.methods.agent.session.close, async ({ params }) => {
    // FAKE_CLOSE_DELAY_MS: a slow close, so a test can reopen the session while the old process is still on it
    const delay = Number(process.env.FAKE_CLOSE_DELAY_MS ?? 0);
    if (delay) await new Promise(r => setTimeout(r, delay));
    // FAKE_CLOSE_LOG: the test watches this file to see session/close land before the process dies
    const log = process.env.FAKE_CLOSE_LOG;
    if (log) appendFileSync(log, `${params.sessionId}\n`);
    sessions.delete(params.sessionId);
    return {};
  })
  .onRequest(acp.methods.agent.session.setMode, async ({ params }) => {
    await configDelay();
    if (process.env.FAKE_BYPASS_START && params.modeId !== 'bypassPermissions') throw acp.RequestError.internalError(undefined, 'mode switch refused by fixture');
    // FAKE_MODE_LOG: every mode the client set, so a test sees what reached the wire
    if (process.env.FAKE_MODE_LOG) appendFileSync(process.env.FAKE_MODE_LOG, `${params.modeId}\n`);
    modes.set(params.sessionId, params.modeId); saveSession(params.sessionId); return {};
  })
  .onRequest(acp.methods.agent.session.setConfigOption, async ({ params, client }) => {
    await configDelay();
    // FAKE_CONFIG_LOG: the raw wire payload of every set call, so a test can assert a boolean value stayed boolean
    if (process.env.FAKE_CONFIG_LOG) appendFileSync(process.env.FAKE_CONFIG_LOG, `${JSON.stringify({ configId: params.configId, type: (params as { type?: string }).type ?? null, value: params.value })}\n`);
    if (params.value === 'unavailable') throw acp.RequestError.invalidParams(undefined, 'Model unavailable');
    if (background && params.configId === 'effort') {
      await background(params.value === 'low' ? 'start' : 'completed');
      if (params.value !== 'low') background = undefined;
    }
    config[params.configId] = String(params.value);
    // Devin's compound Fusion model switch resets its independent reasoning option.
    if (process.env.FAKE_MODEL_RESETS_EFFORT && params.configId === 'model') config.effort = 'high';
    if (process.env.FAKE_SPEED && config.model !== 'm1') config.effort = 'high';
    if (process.env.FAKE_MIRROR_MODES && params.configId === 'effort') await client.notify(acp.methods.client.session.update, { sessionId: params.sessionId,
      update: { sessionUpdate: 'current_mode_update', currentModeId: config.effort! } });
    saveSession(params.sessionId);
    if (process.env.FAKE_CONFIG_USAGE) await client.notify(acp.methods.client.session.update, { sessionId: params.sessionId,
      update: { sessionUpdate: 'usage_update', used: 24_000, size: 200_000 } });
    // FAKE_CONFIG_ECHO: echo the new set as a config_option_update ahead of the answer, as droid 1.14.0 does
    if (process.env.FAKE_CONFIG_ECHO) await client.notify(acp.methods.client.session.update, { sessionId: params.sessionId,
      update: { sessionUpdate: 'config_option_update', configOptions: configOptions() } });
    return { configOptions: configOptions() };
  })
  .onNotification(acp.methods.agent.session.cancel, async ({ params }) => {
    cancelled.add(params.sessionId);
    for (const w of cancelWaiters.get(params.sessionId) ?? []) w();
    cancelWaiters.delete(params.sessionId);
    if (background) {
      if (!process.env.FAKE_SILENT_CANCEL) await background('cancelled');
      background = undefined;
    }
  })
  .onRequest(acp.methods.agent.session.prompt, async ({ params, client, requestId }) => {
    const sid = params.sessionId;
    prompted.add(sid);
    const full = params.prompt.map(p => (p.type === 'text' ? p.text : '')).join('');
    // The commands below match the user's words only: a beforePrompt hook's context and the host's sidekick note ride
    // along as blocks of their own, and their wording must not turn into a command ("…/notes.txt<workspace-hook-context …"
    // as a path, "big" in a rule)
    const hostNote = (t: string): boolean => t.startsWith('<workspace-hook-context') || t.startsWith('<sidekick>');
    const text = params.prompt.map(p => (p.type === 'text' && !hostNote(p.text) ? p.text : '')).join('');
    // One JSON line per prompt as it reached the agent (after the host's expansion of slash commands and hooks)
    if (process.env.FAKE_PROMPT_LOG) appendFileSync(process.env.FAKE_PROMPT_LOG, `${JSON.stringify({ sessionId: sid, text: full })}\n`);
    const send = (update: acp.SessionUpdate) => client.notify(acp.methods.client.session.update, { sessionId: sid, update });
    if (steerMode === 'droid' && steerable.has(sid)) {
      if (text === 'refused' || text === 'also refused') throw acp.RequestError.internalError(undefined, 'The prompt was not sent');
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `steered:${text} ` } });
      if (text === 'provider failed') throw acp.RequestError.internalError({ reason: 'model_provider_unavailable' }, 'Connection error.');
      if (text !== 'early answer') {
        await new Promise<void>(resolve => droidReplies.set(sid, [...droidReplies.get(sid) ?? [], resolve]));
        if (!cancelled.has(sid)) await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `finished:${text} ` } });
      }
      return { stopReason: cancelled.has(sid) ? 'cancelled' : 'end_turn' };
    }
    if (steerMode === 'fx' && text.includes('fx finished')) {
      const received = new Promise<void>(resolve => fxFinished.set(sid, resolve));
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'first reply' } });
      await received;
      fxFinished.delete(sid);
      return { stopReason: 'end_turn', usage: { inputTokens: 100, outputTokens: 7, cacheReadTokens: 80, totalTokens: 107 } };
    }
    if (steerMode === 'fx' && fxFinished.has(sid)) {
      fxFinished.get(sid)!();
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'second reply' } });
      return { stopReason: 'end_turn', usage: { inputTokens: 120, outputTokens: 5, cacheReadTokens: 90, totalTokens: 125 } };
    }
    if (steerMode === 'fx' && steerable.has(sid)) {
      const meta = params._meta as { fx?: { steer?: boolean } } | undefined;
      if (meta?.fx?.steer !== true) throw acp.RequestError.invalidRequest(undefined, 'a prompt while a turn runs must be a steer');
      if (params.prompt.some(p => p.type !== 'text') || Buffer.byteLength(full) > 64 * 1024) {
        throw acp.RequestError.invalidRequest(undefined, 'fx steering takes text blocks only, up to 64 KiB');
      }
      const outcome = new Promise<'absorbed' | 'dropped' | 'late'>(resolve => {
        fxSteers.set(sid, [...fxSteers.get(sid) ?? [], { requestId, text, taken: false, done: resolve }]);
      });
      const result = await outcome;
      if (result === 'late') throw acp.RequestError.invalidRequest(undefined, 'the turn ended before taking the steer');
      return { stopReason: cancelled.has(sid) ? 'cancelled' : 'end_turn', _meta: { fx: { steering: result } } };
    }
    cancelled.delete(sid);
    // FAKE_STEERING=agy: a prompt while "slow" runs is a steer that carries the turn on, unless a card holds the turn
    if (steerMode === 'agy' && agyCard.has(sid)) {
      throw acp.RequestError.internalError(undefined, `Can't add this prompt to session ${sid}: the running prompt is waiting for a permission or question answer; answer it or send session/cancel, then send this prompt again`);
    }
    if (steerMode === 'agy' && steerable.has(sid)) {
      const from = await new Promise<number>(resolve => agyTakeover.set(sid, resolve));
      steerable.add(sid);
      try {
        if (goalMode === 'antigravity' && text.includes('<!-- GOAL_CANCELLED -->')) {
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '<!-- GOAL_CANCELLED -->' } });
          return { stopReason: 'end_turn' };
        }
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `steered:${text} ` } });
        for (let i = from; i < 50; i++) {
          if (cancelled.has(sid)) return { stopReason: 'cancelled' };
          const handed = agyHandOver(sid, i, { inputTokens: 50, outputTokens: 5 });
          if (handed) return handed;
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `${i} ` } });
          await new Promise(r => setTimeout(r, slowStepMs));
        }
        return { stopReason: 'end_turn', usage: { inputTokens: 50, outputTokens: 5, totalTokens: 55 } };
      } finally {
        steerable.delete(sid);
      }
    }
    // "exit-mid-turn" → the process dies while the turn runs, before any reply (a crashed CLI)
    if (text === 'exit-mid-turn') {
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'working' } });
      setTimeout(() => process.exit(1), 50);
      return new Promise<acp.PromptResponse>(() => {});
    }
    // Antigravity `/goal`: no wire snapshots or `_session/goal`, only a Stop hook ended by HTML markers
    if (goalMode === 'antigravity') {
      if (text.includes('<!-- GOAL_CANCELLED -->')) {
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '<!-- GOAL_CANCELLED -->' } });
        return { stopReason: 'end_turn' };
      }
      const agyGoal = /^\/goal\s+([\s\S]+)$/.exec(text.trim());
      if (agyGoal) {
        const arg = agyGoal[1]!.trim();
        if (arg.startsWith('slow')) {
          steerable.add(sid);
          try {
            await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'working ' } });
            for (let i = 0; i < 40; i++) {
              if (cancelled.has(sid)) return { stopReason: 'cancelled' };
              const handed = steerMode === 'agy' ? agyHandOver(sid, i, { inputTokens: 20, outputTokens: 5 }) : undefined;
              if (handed) return handed;
              await new Promise(r => setTimeout(r, slowStepMs));
            }
          } finally {
            steerable.delete(sid);
          }
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '\n<!-- GOAL_COMPLETE -->' } });
          return { stopReason: 'end_turn' };
        }
        if (arg.startsWith('cancel-self')) {
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Stopping now.\n<!-- GOAL_CANCELLED -->' } });
          return { stopReason: 'end_turn' };
        }
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `Finished ${arg}.\n<!-- GOAL_COMPLETE -->\n` } });
        return { stopReason: 'end_turn' };
      }
    }
    // The goal extension: `/goal …` changes the snapshot, "goal-done" meets it
    const goalCommand = goalMode ? /^\/goal\s+([\s\S]+)$/.exec(text.trim()) : null;
    if (goalCommand || (goalMode && text === 'goal-done')) {
      const arg = goalCommand?.[1]!.trim() ?? 'done';
      const goal = goals.get(sid);
      if (goalMode === 'acpira' && arg === 'continue') {
        if (process.env.FAKE_GOAL_LOG) appendFileSync(process.env.FAKE_GOAL_LOG, 'continue\n');
        // Nothing to continue: the client hears the goal as it is
        if (goal?.status !== 'active') {
          await publishGoal(client, sid);
          return { stopReason: 'end_turn' };
        }
        const round = (goalRounds.get(sid) ?? 0) + 1;
        // FAKE_GOAL_FAIL_ROUND: that round fails once before any output, as a dropped gateway would
        if (Number(process.env.FAKE_GOAL_FAIL_ROUND) === round && !goalFailed.has(sid)) {
          goalFailed.add(sid);
          throw acp.RequestError.internalError(undefined, 'gateway dropped the goal turn');
        }
        goalRounds.set(sid, round);
        for (let i = 0; goal.objective.startsWith('slow') && i < 20; i++) {
          if (cancelled.has(sid)) {
            goals.set(sid, { ...goal, status: 'paused' });
            await publishGoal(client, sid);
            return { stopReason: 'cancelled' };
          }
          await new Promise(r => setTimeout(r, 50));
        }
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `continued ${round}` } });
        if (round >= (Number(process.env.FAKE_GOAL_ROUNDS) || 2)) {
          goals.set(sid, { ...(goals.get(sid) ?? goal), status: 'complete' });
          await publishGoal(client, sid);
        }
        return { stopReason: 'end_turn' };
      }
      if (arg === 'clear') goals.set(sid, null);
      else if (arg === 'pause' || arg === 'resume' || arg === 'done') {
        if (goal) goals.set(sid, { ...goal, status: arg === 'pause' ? 'paused' : arg === 'done' ? 'complete' : 'active', timeUsedSeconds: goal.timeUsedSeconds + 5 });
      } else goals.set(sid, { objective: arg, status: 'active', tokensUsed: 1200, timeUsedSeconds: 0 });
      await publishGoal(client, sid);
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `goal:${arg}` } });
      if (goalMode === 'codex' && goalCommand && arg.startsWith('continue')) {
        setTimeout(async () => {
          await client.notify(acp.methods.client.session.update, threadStatus(sid, 'active'));
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'continued' } });
          const goal = goals.get(sid);
          if (goal) goals.set(sid, { ...goal, status: 'complete' });
          await publishGoal(client, sid);
          await new Promise(r => setTimeout(r, 300));
          await client.notify(acp.methods.client.session.update, threadStatus(sid, 'idle'));
        }, 100);
      }
      return { stopReason: 'end_turn' };
    }
    // A subagent that kept running past its parent's turn reports on the next prompt's stream — the only channel left
    const late = lateTerminal.get(sid);
    if (late?.length) {
      const state = late.shift()!;
      await client.notify(acp.methods.client.session.update, { sessionId: sid,
        update: { sessionUpdate: 'subagent_update', subagentSessionId: 'c1', state } } as unknown as acp.SessionNotification);
      if (!late.length) lateTerminal.delete(sid);
    }
    if (text.startsWith('claude-auth-retry')) {
      const retry = (sessionId: string, attempt: number, status = 401) => client.notify('_claude/sdkMessage', { sessionId, message: {
        type: 'system', subtype: 'api_retry', attempt, max_retries: 10, retry_delay_ms: 1000,
        error_status: status, error: status === 401 ? 'authentication_failed' : 'rate_limit',
      } });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'partial answer' } });
      await retry(sid, 1);
      await retry('unrelated-child', 2);
      await retry(sid, 2, 429);
      if (text === 'claude-auth-retry') {
        await retry(sid, 2);
        // The real CLI keeps retrying silently; the host must end the turn without waiting for a prompt response.
        return new Promise<never>(() => {});
      }
      return { stopReason: 'end_turn' };
    }
    // Kimi's ACP adapter can acknowledge a failed provider turn as an empty end_turn.
    if (text.startsWith('empty-response') && !failed.has(text)) {
      failed.set(text, 1);
      if (text.endsWith('whitespace')) await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: ' \n\t' } });
      return { stopReason: 'end_turn' };
    }
    if (sessionDir) {
      const saved = readSession(sid);
      if (!saved) throw acp.RequestError.invalidParams(undefined, 'unknown native session');
      saveSession(sid, [...saved.prompts, params.prompt]);
    }
    // FAKE_CORE_KEYS=<comma list>: under one of those keys every prompt meets droid's overage swap ('droid core swap')
    // FAKE_CORE_ALWAYS: the same for every prompt of this process (an account started with its own variables)
    const coreSwap = text === 'droid core swap' || !!process.env.FAKE_CORE_ALWAYS
      || !!(apiKey && process.env.FAKE_CORE_KEYS?.split(',').includes(apiKey));
    if (coreSwap) {
      config.model = 'kimi-k3';
      await send({ sessionUpdate: 'config_option_update', configOptions: configOptions() });
      while (!cancelled.has(sid)) await new Promise(r => setTimeout(r, slowStepMs));
      return { stopReason: 'cancelled' };
    }
    // The model this process would answer on
    if (text === 'which model') {
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `model=${config.model}` } });
      return { stopReason: 'end_turn' };
    }
    // agy acp 1.5.30: a completed read, a final thought and only a newline for the reply.
    if (text === 'agy-empty-after-read') {
      await send({ sessionUpdate: 'tool_call', toolCallId: 'read-1', title: 'Read preview.png', kind: 'read', status: 'completed' });
      await send({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'Checking the preview.' } });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '\n' } });
      return { stopReason: 'end_turn' };
    }
    // agy acp's quota failure: the prompt still answers end_turn, with the failure as the reply's last warning line
    if (text === 'antigravity-quota') {
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'partial work' } });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 53m32s.\n' } });
      return { stopReason: 'end_turn' };
    }
    if (apiKey && process.env.FAKE_EXHAUSTED_KEYS?.split(',').includes(apiKey)) {
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'partial work' } });
      if (text.includes('quota-air') && airCaps.includes('sessionFailure'))
        return { stopReason: 'end_turn', _meta: { jetbrains: { air: { version: 1, sessionFailure: {
          id: 'turn-q:error', revision: 1, category: 'limit', severity: 'error', title: "You've hit your usage limit.", actions: [] } } } } };
      throw new acp.RequestError(-32011, 'Your weekly usage quota has been exhausted.', { 'cognition.ai/errorKind': 'resource_exhausted', 'cognition.ai/retryable': false });
    }
    // "relay:…" → a summoned child (Acpira's cross-harness subagent, acp/session/relay.rs): one read, then a reply naming
    // the first line it was given, the round count of this native session (so rounds of one thread can be told apart) and
    // the session's mode. "relay:perm" asks to write first; "relay:slow" takes a while (a call's deadline runs out before
    // the reply); "write=<path>" writes a file without asking, "edit=<path>" through an edit row, "run=<path>" from a
    // command row; "review=<path>" replies with that file's text; "relay:fail" errors instead of replying (after the slow
    // wait when both are named); "relay:exit" exits after it; "echo" adds every prompt block to the reply (a resource as
    // `[resource <uri>]` and its text), so a test reads what the round was handed
    // "relay-call:<prompt>" → the parent side: an ask_agent call on Acpira's MCP server, as claude-agent-acp names it, left
    // running (the test plays the hub's side afterwards); "relay-call-failed:<prompt>" → the same call ending without a
    // round (the hub refused it), then a retry ak2 with the same arguments
    if (text.startsWith('relay-call:')) {
      const rawInput = { agent: 'fake-review', prompt: text.slice('relay-call:'.length) };
      await send({ sessionUpdate: 'tool_call', toolCallId: 'ak1', title: 'mcp__acpira__ask_agent', kind: 'other', status: 'in_progress', rawInput });
      return { stopReason: 'end_turn' };
    }
    // "relay-call-stream:<prompt>" → the same call the way claude-agent-acp 0.83.0 streams it: the first tool_call names
    // the tool with an empty rawInput, later refinements grow rawInput and leave the unchanged title out
    if (text.startsWith('relay-call-stream:')) {
      const prompt = text.slice('relay-call-stream:'.length);
      await send({ sessionUpdate: 'tool_call', toolCallId: 'ak1', title: 'mcp__acpira__ask_agent', kind: 'other', status: 'pending', rawInput: {} });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'ak1', rawInput: { agent: 'fake-review' } });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'ak1', rawInput: { agent: 'fake-review', prompt: prompt.slice(0, 4) } });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'ak1', rawInput: { agent: 'fake-review', prompt } });
      return { stopReason: 'end_turn' };
    }
    // "relay-call-air:<prompt>" → what Acpira really receives from claude-agent-acp 0.83.0, being an AIR client: the first
    // tool_call names the tool with no rawInput at all, and the input arrives once complete, in a title-less refinement
    if (text.startsWith('relay-call-air:')) {
      await send({ sessionUpdate: 'tool_call', toolCallId: 'ak1', title: 'mcp__acpira__ask_agent', kind: 'other', status: 'pending' });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'ak1', rawInput: { agent: 'fake-review', prompt: text.slice('relay-call-air:'.length) } });
      return { stopReason: 'end_turn' };
    }
    // "relay-call-late:<prompt>" → an adapter that sends the arguments only with the ending update, while another call
    // (ak0, which never gets a round) is still waiting for its node
    if (text.startsWith('relay-call-late:')) {
      await send({ sessionUpdate: 'tool_call', toolCallId: 'ak0', title: 'mcp__acpira__ask_agent', kind: 'other', status: 'in_progress', rawInput: { agent: 'fake-worker', prompt: 'never run' } });
      await send({ sessionUpdate: 'tool_call', toolCallId: 'ak1', title: 'mcp__acpira__ask_agent', kind: 'other', status: 'pending' });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'ak1', status: 'completed', rawInput: { agent: 'fake-review', prompt: text.slice('relay-call-late:'.length) } });
      return { stopReason: 'end_turn' };
    }
    if (text.startsWith('relay-call-failed:')) {
      const rawInput = { agent: 'fake-review', prompt: text.slice('relay-call-failed:'.length) };
      await send({ sessionUpdate: 'tool_call', toolCallId: 'ak1', title: 'mcp__acpira__ask_agent', kind: 'other', status: 'in_progress', rawInput });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'ak1', status: 'failed' });
      await send({ sessionUpdate: 'tool_call', toolCallId: 'ak2', title: 'mcp__acpira__ask_agent', kind: 'other', status: 'in_progress', rawInput });
      return { stopReason: 'end_turn' };
    }
    const relayText = (() => {
      if (!text.startsWith('<user-request ')) return text;
      const marker = '</user-request>\n\n<caller-handoff ';
      const afterUser = text.indexOf(marker);
      if (afterUser < 0) return text;
      const openEnd = text.indexOf('>\n', afterUser + marker.length);
      const close = openEnd >= 0 ? text.lastIndexOf('\n</caller-handoff>') : -1;
      return openEnd >= 0 && close > openEnd ? text.slice(openEnd + 2, close) : text;
    })();
    if (relayText.startsWith('relay:')) {
      const first = relayText.split('\n')[0]!;
      const round = (relayRounds.get(sid) ?? 0) + 1;
      relayRounds.set(sid, round);
      await send({ sessionUpdate: 'tool_call', toolCallId: `rr${round}`, title: 'Read file', kind: 'read', status: 'completed', locations: [{ path: '/tmp/a.ts' }] });
      // "review=<path>" → that file's text is the reply (the review bench's dry run), with the prompt's block types after
      // it, so a run can tell whether a handoff pack arrived and how it was staged. Checked before the other words, which
      // the path may contain
      const review = /review=(\S+)/.exec(first);
      if (review) {
        const blocks = params.prompt.map(p => p.type).join(',');
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `${readFileSync(review[1]!, 'utf8').trim()}\n\n(prompt blocks: ${blocks})` } });
        return { stopReason: 'end_turn' };
      }
      if (first.includes('perm')) {
        await send({ sessionUpdate: 'tool_call', toolCallId: `rw${round}`, title: 'Edit a.ts', kind: 'edit', status: 'pending' });
        const perm = await client.request(acp.methods.client.session.requestPermission, {
          sessionId: sid,
          toolCall: { toolCallId: `rw${round}`, title: 'Edit a.ts' },
          options: [{ optionId: 'yes', name: 'Allow', kind: 'allow_once' }, { optionId: 'no', name: 'Reject', kind: 'reject_once' }],
        });
        const picked = perm.outcome.outcome === 'selected' ? perm.outcome.optionId : perm.outcome.outcome;
        await send({ sessionUpdate: 'tool_call_update', toolCallId: `rw${round}`, status: picked === 'yes' ? 'completed' : 'failed' });
      }
      // "leaveplan" → asks to leave its mode the way Claude Code's ExitPlanMode does, the answer quoted in the reply
      let answered = '';
      if (first.includes('leaveplan')) {
        await send({ sessionUpdate: 'tool_call', toolCallId: `rp${round}`, title: 'Ready to code?', kind: 'switch_mode', status: 'pending' });
        const r = await client.request(acp.methods.client.session.requestPermission, {
          sessionId: sid,
          toolCall: { toolCallId: `rp${round}`, title: 'Ready to code?', kind: 'switch_mode' },
          options: [{ optionId: 'yes', name: 'Yes', kind: 'allow_once' }, { optionId: 'no', name: 'Keep planning', kind: 'reject_once' }],
        });
        answered += ` leave=${r.outcome.outcome === 'selected' ? r.outcome.optionId : r.outcome.outcome}`;
      }
      // "askme" → a form question first (Which colour? Blue / Green), its answer quoted in the reply
      if (first.includes('askme')) {
        const questions = [{ question: 'Which colour?', options: [{ label: 'Blue', description: 'calm' }, { label: 'Green' }] }];
        await send({ sessionUpdate: 'tool_call', toolCallId: `ra${round}`, title: 'AskUserQuestion', kind: 'other', status: 'pending', rawInput: { questions } });
        const r = await client.request(acp.methods.client.elicitation.create, {
          sessionId: sid, mode: 'form', toolCallId: `ra${round}`, message: 'Which colour?',
          requestedSchema: { type: 'object', required: ['q0'], properties: { q0: { type: 'string', title: 'Colour', oneOf: [{ const: 'Blue', title: 'Blue' }, { const: 'Green', title: 'Green' }] } } },
        });
        answered += ` answer=${JSON.stringify(r)}`;
      }
      if (first.includes('slow')) await new Promise(r => setTimeout(r, 1500));
      // "write=<path>" → the child writes "bad\n" there without asking, after any slow wait
      const write = /write=(\S+)/.exec(first);
      if (write) writeFileSync(write[1]!, 'bad\n');
      // "edit=<path>" → an edit row with its diff (the file's text gets a line "edited"); "run=<path>" → a command row
      // that writes "ran\n" there, which no row names
      const edit = /edit=(\S+)/.exec(first);
      if (edit) {
        const path = edit[1]!;
        const oldText = existsSync(path) ? readFileSync(path, 'utf8') : null;
        const newText = `${oldText ?? ''}edited\n`;
        writeFileSync(path, newText);
        await send({ sessionUpdate: 'tool_call', toolCallId: `re${round}`, title: `Edit ${path}`, kind: 'edit', status: 'completed',
          locations: [{ path }], content: [{ type: 'diff', path, oldText, newText }] });
      }
      const run = /run=(\S+)/.exec(first);
      if (run) {
        await send({ sessionUpdate: 'tool_call', toolCallId: `rx${round}`, title: `make ${run[1]}`, kind: 'execute', status: 'in_progress', rawInput: { command: `make ${run[1]}` } });
        writeFileSync(run[1]!, 'ran\n');
        await send({ sessionUpdate: 'tool_call_update', toolCallId: `rx${round}`, status: 'completed' });
      }
      if (cancelled.has(sid)) return { stopReason: 'cancelled' };
      if (first.includes('fail')) throw acp.RequestError.internalError(undefined, 'model overloaded');
      const echo = !first.includes('echo') ? '' : `\n\n${params.prompt.map(p => {
        if (p.type === 'text') return p.text;
        if (p.type === 'resource') return `[resource ${p.resource.uri}]\n${'text' in p.resource ? p.resource.text : ''}`;
        return `[${p.type}]`;
      }).join('\n---\n')}`;
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `reply to ${first} (round ${round}, mode ${modes.get(sid) ?? 'agent'})${answered}${echo}` } });
      // "relay:exit" → the process goes away after its reply (the thread's next round has to reopen the session)
      if (first.includes('exit')) setTimeout(() => process.exit(0), 50);
      return { stopReason: 'end_turn' };
    }
    // The peer forgot this session mid-conversation (the way a swept Devin session answers a prompt)
    if (text === 'prompt-session-gone') throw new acp.RequestError(-32016, 'Session not found', { 'cognition.ai/errorKind': 'session_not_found' });
    // Slash receipts: no prose, a state-only change, and a native rejection.
    if (text === '/silent' || text === '/silent-plan') {
      if (text === '/silent-plan') await send({ sessionUpdate: 'current_mode_update', currentModeId: 'plan' });
      return { stopReason: 'end_turn' };
    }
    if (text === '/slash-error') throw acp.RequestError.invalidParams(undefined, 'Unknown command');
    // echo-blocks → reply with the wire block types, so tests can see what the prompt actually carried
    if (text.startsWith('echo-blocks')) {
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: params.prompt.map(p => p.type).join(',') } });
      return { stopReason: 'end_turn' };
    }
    // echo-text → reply with the prompt's text blocks joined, so tests can see text the host added to the prompt
    if (text.startsWith('echo-text')) {
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: full } });
      return { stopReason: 'end_turn' };
    }
    // "mcp-call:<tool> <json arguments>" → start the session's `acpira` MCP server the way a CLI does, list its tools, call one,
    // and reply with JSON { tools, result } (or { error }). Only the first line counts (a summoned child's brief follows it).
    // "mcp-call:<server>/<tool> …" calls a tool of another stdio server the session was handed (the extension race's checks).
    // "mcp-call-loop:…" → the same, and again on every automatic "(Acpira) …" prompt of that session afterwards
    if (text.startsWith('mcp-call-loop:')) loopCalls.set(sid, `mcp-call:${text.split('\n')[0]!.slice('mcp-call-loop:'.length)}`);
    const call = text.startsWith('mcp-call:') || text.startsWith('mcp-call-loop:') ? text.replace(/^mcp-call-loop:/, 'mcp-call:') : text.startsWith('(Acpira)') ? loopCalls.get(sid) : undefined;
    if (call) {
      const [spec = '', ...rest] = call.split('\n')[0]!.slice('mcp-call:'.length).trim().split(' ');
      const [name, tool] = spec.includes('/') ? [spec.slice(0, spec.indexOf('/')), spec.slice(spec.indexOf('/') + 1)] : ['acpira', spec];
      const server = mcpBySession.get(sid)?.find(m => m.name === name && 'command' in m) as Extract<acp.McpServer, { command: string }> | undefined;
      const reply = server ? await callMcp(server, tool, JSON.parse(rest.join(' ') || '{}') as unknown).catch((e: unknown) => ({ error: String(e) })) : { error: `no ${name} MCP server` };
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify(reply) } });
      return { stopReason: 'end_turn' };
    }
    // "claude-remote-call:<tool> <json>" → claude-agent-acp 0.93.0 calling a project tool of Acpira's server (a Claude Code
    // session on an SSH host, vendors/claude_remote.rs): the generic row `mcp__acpira__<tool>`, a permission request for a
    // write or a command, the call with `claudecode/toolUseId`, then the completion with the result's text. As to an AIR
    // client, the row also names the call at the top level and flags it as MCP, and the request carries its heading
    // (the MCP name) in `_meta`. Replies with JSON { tools, result } (or { rejected })
    if (text.startsWith('claude-remote-call:')) {
      const [tool = '', ...rest] = text.split('\n')[0]!.slice('claude-remote-call:'.length).trim().split(' ');
      const args = JSON.parse(rest.join(' ') || '{}') as Record<string, unknown>;
      const server = mcpBySession.get(sid)?.find(m => m.name === 'acpira' && 'command' in m) as Extract<acp.McpServer, { command: string }> | undefined;
      const toolCallId = `toolu_${randomUUID().replace(/-/g, '')}`;
      const name = `mcp__acpira__${tool}`;
      const call = { toolCallId, name, title: name, kind: 'other', status: 'pending', rawInput: args, _meta: { claudeCode: { toolName: name }, is_mcp_tool_call: true } } as acp.ToolCall;
      await send({ sessionUpdate: 'tool_call', ...call });
      // The session request's `allowedTools` (claude_remote.rs READ_ONLY) skip the request
      if (!['Read', 'Grep', 'Glob', 'LS', 'BashOutput', 'KillShell'].includes(tool)) {
        const perm = await client.request(acp.methods.client.session.requestPermission, {
          sessionId: sid,
          toolCall: { toolCallId, title: name, kind: 'other', rawInput: args, _meta: { claudeCode: { toolName: name } } },
          _meta: { jetbrains: { air: { version: 1, permission: { version: 1, title: name } } } },
          options: [
            { optionId: 'allow', name: 'Yes', kind: 'allow_once' },
            { optionId: 'always', name: `Yes, and don't ask again for ${name}`, kind: 'allow_always' },
            { optionId: 'reject', name: 'No', kind: 'reject_once' },
          ],
        } as acp.RequestPermissionRequest);
        if (perm.outcome.outcome !== 'selected' || perm.outcome.optionId === 'reject') {
          await send({ sessionUpdate: 'tool_call_update', toolCallId, status: 'failed', content: [{ type: 'content', content: { type: 'text', text: 'The user rejected it' } }] });
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify({ rejected: true }) } });
          return { stopReason: 'end_turn' };
        }
      }
      const reply = server ? await callMcp(server, tool, args, { 'claudecode/toolUseId': toolCallId }).catch((e: unknown) => ({ error: String(e) })) : { error: 'no acpira MCP server' };
      const result = (reply as { result?: { content?: { type: string; text?: string }[]; isError?: boolean } }).result;
      const resultText = (result?.content ?? []).filter(c => c.type === 'text').map(c => c.text ?? '').join('\n');
      await send({ sessionUpdate: 'tool_call_update', toolCallId, status: result?.isError ? 'failed' : 'completed', content: [{ type: 'content', content: { type: 'text', text: resultText } }] });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify(reply) } });
      return { stopReason: 'end_turn' };
    }
    // "agy-remote-call:<tool> <json>" → `agy acp` 1.5.9 calling a project tool of Acpira's MCP server on an SSH host
    // (`Dialect::Antigravity` in vendors/claude_remote.rs): `Run mcp_acpira_<tool>`, injected `toolSummary` in rawInput/args,
    // permission requested on every MCP tool (including Read/Grep/Glob), no `claudecode/toolUseId` in `_meta`, and no
    // `content` echoed on `tool_call_update` completion.
    const fxRemote = text.startsWith('fx-remote-call:');
    if (fxRemote || text.startsWith('agy-remote-call:')) {
      const [tool = '', ...rest] = text.split('\n')[0]!.slice(text.indexOf(':') + 1).trim().split(' ');
      const args = JSON.parse(rest.join(' ') || '{}') as Record<string, unknown>;
      const argsWithSummary = fxRemote ? args : { toolSummary: `Remote ${tool}`, ...args };
      const server = mcpBySession.get(sid)?.find(m => m.name === 'acpira' && 'command' in m) as Extract<acp.McpServer, { command: string }> | undefined;
      const toolCallId = `agy_${randomUUID().replace(/-/g, '')}`;
      const title = `Run mcp_acpira_${tool}`;
      const call = { toolCallId, title, kind: 'other', status: 'pending', rawInput: argsWithSummary, args: argsWithSummary } as unknown as acp.ToolCall;
      await send({ sessionUpdate: 'tool_call', ...call });
      const perm = await client.request(acp.methods.client.session.requestPermission, {
        sessionId: sid,
        toolCall: { toolCallId, title, kind: 'other', rawInput: argsWithSummary, ...(fxRemote ? { name: `mcp_acpira_${tool}` } : {}) },
        options: [
          { optionId: 'proceed_once', name: 'Allow', kind: 'allow_once' },
          { optionId: fxRemote ? 'allow_always' : 'proceed_always', name: fxRemote ? 'Allow for this session' : 'Always Allow', kind: 'allow_always' },
          { optionId: 'cancel', name: 'Deny', kind: 'reject_once' },
        ],
      } as acp.RequestPermissionRequest);
      if (perm.outcome.outcome !== 'selected' || perm.outcome.optionId === 'cancel') {
        await send({ sessionUpdate: 'tool_call_update', toolCallId, status: 'failed' });
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify({ rejected: true }) } });
        return { stopReason: 'end_turn' };
      }
      const reply = server ? await callMcp(server, tool, argsWithSummary).catch((e: unknown) => ({ error: String(e) })) : { error: 'no acpira MCP server' };
      const result = (reply as { result?: { isError?: boolean } }).result;
      await send({ sessionUpdate: 'tool_call_update', toolCallId, status: result?.isError ? 'failed' : 'completed' });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify(reply) } });
      return { stopReason: 'end_turn' };
    }
    // "agy-local-tool:<tool> <path>" → `agy acp` attempting one of its built-in local workspace tools (`read_file`, etc.)
    // so tests can check `RemotePerm::BlockedLocalTool` vs `RemotePerm::AgentOwnFile` under `~/.gemini`.
    if (text.startsWith('agy-local-tool:')) {
      const [tool = '', ...rest] = text.split('\n')[0]!.slice('agy-local-tool:'.length).trim().split(' ');
      const path = rest.join(' ').trim();
      const toolCallId = `agyloc_${randomUUID().replace(/-/g, '')}`;
      const rawInput = { Path: path };
      await send({ sessionUpdate: 'tool_call', toolCallId, name: tool, title: `${tool} ${path}`, kind: 'read', status: 'pending', locations: [{ path }], rawInput } as unknown as acp.SessionUpdate);
      const perm = await client.request(acp.methods.client.session.requestPermission, {
        sessionId: sid,
        toolCall: { toolCallId, name: tool, title: `${tool} ${path}`, kind: 'read', locations: [{ path }], rawInput } as unknown as acp.ToolCallUpdate,
        options: [
          { optionId: 'proceed_once', name: 'Allow', kind: 'allow_once' },
          { optionId: 'cancel', name: 'Deny', kind: 'reject_once' },
        ],
      } as acp.RequestPermissionRequest);
      const rejected = perm.outcome.outcome !== 'selected' || perm.outcome.optionId === 'cancel';
      await send({ sessionUpdate: 'tool_call_update', toolCallId, status: rejected ? 'failed' : 'completed' });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify({ rejected }) } });
      return { stopReason: 'end_turn' };
    }
    // "say:<text>" → exactly that text as the reply ("||" splits it into chunks): antigravity-acp reports a failed turn this way
    if (text.startsWith('say:')) {
      for (const part of text.slice(4).split('||')) await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: part } });
      return { stopReason: 'end_turn' };
    }
    // Workspace hooks (tests/engine/acp_session/hooks.rs). A prompt holding "hook-fix:<path>" anywhere (the gate's findings)
    // rewrites that file to "fixed\n"; "hook-write:<path>" writes "bad\n" the way an agent's own tool does, without asking;
    // "hook-perm-write:<path>" announces the edit in a permission request first and writes only when allowed;
    // "hook-write-stop:<path>" writes like hook-write but ends the turn with max_tokens (a turn the gate does not see);
    // "hook-read:<path>" reports a read row. Each replies with what happened
    const hookFix = /hook-fix:(\S+)/.exec(text);
    if (hookFix) {
      writeFileSync(hookFix[1]!, 'fixed\n');
      await send({ sessionUpdate: 'tool_call', toolCallId: `fix-${randomUUID()}`, title: 'edit', kind: 'edit', status: 'completed', locations: [{ path: hookFix[1]! }] });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'fixed' } });
      return { stopReason: 'end_turn' };
    }
    if (text.startsWith('hook-read:')) {
      const path = text.slice('hook-read:'.length).trim();
      await send({ sessionUpdate: 'tool_call', toolCallId: `r-${randomUUID()}`, title: 'read', kind: 'read', status: 'completed', locations: [{ path }] });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'read' } });
      return { stopReason: 'end_turn' };
    }
    // "hook-turn:<step>|<step>…" runs its steps in order within one turn: read=<path> reports a read row, edit=<path> writes
    // "bad\n" with an edit row, shell=<path> writes "bad\n" through an execute row naming no file, outside=<path> writes
    // "bad\n" with no row at all (someone else sharing the work tree)
    if (text.startsWith('hook-turn:')) {
      for (const step of text.slice('hook-turn:'.length).trim().split('|')) {
        const [what, path] = [step.slice(0, step.indexOf('=')), step.slice(step.indexOf('=') + 1)];
        if (what !== 'read') writeFileSync(path, 'bad\n');
        if (what === 'outside') continue;
        const kind: acp.ToolKind = what === 'shell' ? 'execute' : what === 'edit' ? 'edit' : 'read';
        const locations = what === 'shell' ? [] : [{ path }];
        await send({ sessionUpdate: 'tool_call', toolCallId: `t-${randomUUID()}`, title: what, kind, status: 'completed', locations, rawInput: what === 'shell' ? { command: `echo bad > ${path}` } : { path } });
      }
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'done' } });
      return { stopReason: 'end_turn' };
    }
    if (text.startsWith('hook-write:') || text.startsWith('hook-perm-write:') || text.startsWith('hook-write-stop:')) {
      const path = text.slice(text.indexOf(':') + 1).trim();
      const toolCallId = `w-${randomUUID()}`;
      const call: acp.ToolCall = { toolCallId, title: 'write', kind: 'edit', status: 'pending', locations: [{ path }], rawInput: { path, content: 'bad\n' } };
      await send({ sessionUpdate: 'tool_call', ...call });
      let allowed = true;
      if (text.startsWith('hook-perm-write:')) {
        const request: acp.RequestPermissionRequest = {
          sessionId: sid,
          toolCall: call,
          options: [
            { optionId: 'allow', name: 'Allow', kind: 'allow_once' },
            { optionId: 'reject', name: 'Reject', kind: 'reject_once' },
          ],
        };
        const perm = await client.request(acp.methods.client.session.requestPermission, request);
        allowed = perm.outcome.outcome === 'selected' && perm.outcome.optionId === 'allow';
      }
      if (allowed) writeFileSync(path, 'bad\n');
      await send({ sessionUpdate: 'tool_call_update', toolCallId, status: allowed ? 'completed' : 'failed' });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: allowed ? 'wrote' : 'rejected' } });
      return { stopReason: text.startsWith('hook-write-stop:') ? 'max_tokens' : 'end_turn' };
    }
    if (text === 'inspect-native-history') {
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify(readSession(sid)) } });
      return { stopReason: 'end_turn' };
    }
    if (text.endsWith('inspect-history') || params.prompt.some(p => p.type === 'text' && p.text.endsWith('inspect-history'))) {
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify({ sessionId: sid, mode: modes.get(sid), config, prompt: params.prompt }) } });
      return { stopReason: 'end_turn' };
    }
    // "mode:<id>" → the agent switches the session's mode on its own (the way Devin does when a permission answer picks bypass mode)
    if (text.startsWith('mode:')) {
      await send({ sessionUpdate: 'current_mode_update', currentModeId: text.slice(5) });
      return { stopReason: 'end_turn' };
    }
    if (text.startsWith('ask-')) return ask(text, sid, send, client);
    // claude-agent-acp 0.84.0 as an AIR client: the streamed ExitPlanMode tool_call has the kind but no input, the
    // refinement brings the plan but drops the unchanged kind / title, and the permission toolCall is id / title / rawInput
    if (text === 'claude-plan') {
      const plan = [
        '# Paste Local Windows port', '',
        '## Context', '',
        'The macOS app is Swift + AppKit. The Windows build takes over `Win+V`, shows the same bottom shelf of cards and syncs history through iCloud Drive.', '',
        '## Approach', '',
        '| Option | Memory | Latency |', '|---|---|---|', '| WPF | 50–90 MB | <50 ms |', '| WebView2 | 150–250 MB | warm-up |', '',
        '## Steps', '',
        '1. Write the shared protocol doc and golden fixtures',
        '2. Port the SQLite store and fingerprinting',
        '3. Build the shelf window and card renderer',
        '4. Hook `Win+V` with a low-level keyboard hook',
        '5. Run both test suites against the fixtures', '',
        '## Verification', '',
        '- `dotnet test` passes on the fixtures',
        '- A clip copied on the Mac shows up on Windows within one sync cycle',
      ].join('\n');
      const input = { plan, planFilePath: '/Users/test/.claude/plans/demo.md' };
      // Claude writes its TodoWrite checklist while still planning, before ExitPlanMode
      await send({ sessionUpdate: 'plan', entries: ['Protocol doc', 'SQLite store', 'Shelf window'].map(content => ({ content, priority: 'medium', status: 'pending' })) });
      await send({ sessionUpdate: 'tool_call', toolCallId: 'toolu_exit', title: 'Approve Plan', kind: 'switch_mode', status: 'pending', content: [] });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'toolu_exit', rawInput: input,
        content: [{ type: 'content', content: { type: 'text', text: input.plan } }] });
      const r = await client.request(acp.methods.client.session.requestPermission, {
        sessionId: sid, toolCall: { toolCallId: 'toolu_exit', title: 'Approve Plan', rawInput: input },
        options: [
          { optionId: 'exit-plan-clear-bypass', name: 'Yes, clear context (11% used) and bypass permissions', kind: 'allow_always' },
          { optionId: 'exit-plan-bypass', name: 'Yes, and bypass permissions', kind: 'allow_always' },
          { optionId: 'exit-plan-auto', name: 'Yes, and use auto mode', kind: 'allow_always' },
          { optionId: 'exit-plan-default', name: 'Yes, manually approve edits', kind: 'allow_once' },
          { optionId: 'reject', name: 'No, keep planning', kind: 'reject_once' },
        ],
      });
      const approved = r.outcome.outcome === 'selected' && r.outcome.optionId !== 'reject';
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'toolu_exit', status: approved ? 'completed' : 'failed' });
      // claude-agent-acp 0.93.0: "No, keep planning" ends the turn cancelled with nothing more said
      if (!approved) return { stopReason: 'cancelled' };
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'APPROVED' } });
      return { stopReason: cancelled.has(sid) ? 'cancelled' : 'end_turn' };
    }
    if (text.startsWith('plan-')) {
      const path = '/Users/test/.devin/plans/demo.md';
      const markdown = '# Demo plan\n\nCreate hello.txt.';
      const early = text === 'plan-devin-early';
      const writePlan = async () => {
        await send({ sessionUpdate: 'tool_call', toolCallId: 'write-plan', title: 'Updated plan: Demo plan', kind: 'edit', rawInput: { file_path: path, content: markdown }, _meta: { 'cognition.ai/isPlanFileEdit': true } });
        await send({ sessionUpdate: 'tool_call_update', toolCallId: 'write-plan', status: 'completed' });
      };
      if (!early) await writePlan();
      if (text === 'plan-file') return { stopReason: 'end_turn' };
      await send({ sessionUpdate: 'tool_call', toolCallId: 'exit-plan', title: 'Exit plan mode', kind: 'switch_mode',
        rawInput: early ? { plan: markdown } : undefined,
        _meta: { 'cognition.ai/isExitPlan': true, ...(!early ? { 'cognition.ai/planFilePath': path } : {}) } });
      let approved = false;
      if (text === 'plan-grok') {
        const r = await client.request<{ outcome: string }>('_x.ai/exit_plan_mode', { sessionId: sid, toolCallId: 'exit-plan', planContent: markdown });
        approved = r.outcome === 'approved';
      } else {
        const r = await client.request(acp.methods.client.session.requestPermission, {
          sessionId: sid, toolCall: { toolCallId: 'exit-plan' },
          options: [{ optionId: 'plan_accept_edits', name: 'Build', kind: 'allow_once' }, { optionId: 'reject_once', name: 'Revise', kind: 'reject_once' }],
          // "plan-veto" carries claude-agent-acp's defaultToNo card meta — Build must still answer allow_once
          ...(text === 'plan-veto' ? { _meta: { permission: { version: 1, title: 'Implement this plan?', defaultToNo: true } } } : {}),
        });
        approved = r.outcome.outcome === 'selected' && r.outcome.optionId === 'plan_accept_edits';
      }
      if (early) await writePlan();
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'exit-plan', status: 'completed' });
      if (approved) await send({ sessionUpdate: 'current_mode_update', currentModeId: 'agent' });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `${approved ? 'APPROVED' : 'REJECTED'} model=${config.model}` } });
      return { stopReason: cancelled.has(sid) ? 'cancelled' : 'end_turn' };
    }
    if (background) {
      // Devin cancels background compaction on a new prompt; Kimi acknowledges
      // the follow-up without forwarding its reply through the original driver.
      if (backgroundStyle === 'devin') { await background('cancelled'); background = undefined; }
      else return { stopReason: 'end_turn' };
    }

    if (text.trimStart().startsWith('perf:')) return handlePerfPrompt(text, send, () => cancelled.has(sid));
    return await failurePrompt(text, sid, send, client, airCaps)
      ?? await backgroundPrompt(text, sid, send, client, airCaps, tokens => usedTokens += tokens)
      ?? ordinaryPrompt(text, params, client, send, sid);
  });

// Every other script, down to the plain reply any other text gets.
async function ordinaryPrompt(text: string, params: acp.PromptRequest, client: acp.AgentContext,
  send: (update: acp.SessionUpdate) => Promise<void>, sid: string): Promise<acp.PromptResponse> {
  if (text === 'notice-warning') {
    await send({ sessionUpdate: 'notice', severity: 'warning', title: 'Heads up: Long threads and multiple compactions can reduce accuracy.' } as never);
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'still going' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'cancel-empty-once' && !failed.has(text)) {
    failed.set(text, 1);
    return { stopReason: 'cancelled' };
  }
  if (text === 'context-too-long' && compactions === 0) {
    throw new acp.RequestError(-32013, 'The prompt to the model was too long. Try reducing the size of your context (including any rules, skills, etc.).', { 'cognition.ai/errorKind': 'internal', 'cognition.ai/retryable': true });
  }
  // Typed upstream failure, once per distinct prompt text, before anything is streamed — the retry of the same prompt then runs the normal script.
  // Retry's hidden continue (the en host prompt) stands for the prompt that failed last in this session and shares its failure count
  const failKey = text.startsWith(RETRY_CONTINUE_PREFIX) ? lastFailed.get(sid) ?? text : text;
  if (failKey.includes('fail') && (failed.get(failKey) ?? 0) < (failKey.includes('fail-twice') ? 2 : 1)) {
    failed.set(failKey, (failed.get(failKey) ?? 0) + 1);
    lastFailed.set(sid, failKey);
    // A quota failure can arrive after useful output and completed workspace actions.
    if (failKey.includes('fail-after-output')) {
      await send({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'Checked the existing implementation.' } });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Completed part of the requested work.' } });
      const toolCallId = `before-quota-${failed.get(failKey)}`;
      await send({ sessionUpdate: 'tool_call', toolCallId, title: 'Write completed.txt', kind: 'edit', status: 'in_progress' });
      await send({ sessionUpdate: 'tool_call_update', toolCallId, status: 'completed' });
    }
    throw new acp.RequestError(-32603, 'Upstream error', { 'cognition.ai/errorKind': 'upstream_error', 'cognition.ai/retryable': true, detail: 'quota exhausted' });
  }

  // the first compaction drops usage to 20%; afterwards "nothing left to compact" leaves usage unchanged — simulating a compaction that can't shrink
  if (text.trim() === '/compact') {
    const id = `cp${++compactions}`;
    if (backgroundStyle === 'antigravity') {
      if (agyFailure) {
        await send(agyFailureChunk());
        return { stopReason: 'end_turn' };
      }
      await send({ sessionUpdate: 'usage_update', used: usedTokens, size: 1_000_000 });
      usedTokens = Math.round(usedTokens * 0.2);
      return { stopReason: 'end_turn' };
    }
    if (backgroundStyle) {
      background = async status => {
        if (backgroundStyle === 'structured') {
          await send({ sessionUpdate: 'compaction_update', compactionId: id, status: status === 'start' ? 'in_progress' : status });
        } else {
          // Kimi reports the result only as prose ("- Tokens after: N") and pushes no usage_update until the next turn
          const value = status === 'start'
            ? backgroundStyle === 'devin' ? 'Compacting context…' : 'Context compaction started — it runs in the background and the compacted context applies once it finishes.'
            : status === 'completed' ? backgroundStyle === 'devin' ? 'Context compacted' : `Compaction completed.\n- Messages compacted: 3\n- Tokens after: ${Math.round(usedTokens * 0.2)}`
              : backgroundStyle === 'devin' ? 'Compaction canceled.' : 'Compaction cancelled.';
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: value } });
        }
        if (status === 'completed') {
          usedTokens = Math.round(usedTokens * 0.2);
          if (backgroundStyle !== 'kimi' && !silentCompactionUsage) await send({ sessionUpdate: 'usage_update', used: usedTokens, size: 1_000_000 });
        }
      };
      // Structured agents must announce the work before returning; Devin's
      // first status can arrive after the acknowledgement itself.
      if (backgroundStyle !== 'devin') await background('start');
      return { stopReason: 'end_turn' };
    }
    await send({ sessionUpdate: 'compaction_update', compactionId: id, status: 'in_progress' });
    if (compactions === 1) usedTokens = Math.round(usedTokens * 0.2);
    await send({ sessionUpdate: 'compaction_update', compactionId: id, status: 'completed' });
    if (!grokUsage) await send({ sessionUpdate: 'usage_update', used: usedTokens, size: 1_000_000 });
    return { stopReason: 'end_turn' };
  }

  // OpenCode's write: the permission request embeds a low-fidelity copy of the call (kind 'other', the parent dir as
  // title, file + dir locations, rawInput.filepath) while the real in_progress update arrives with kind 'edit' and
  // rawInput.filePath + content — the order of the two varies (tool-downgrade-late sends the update first)
  if (text === 'tool-downgrade' || text === 'tool-downgrade-late') {
    await send({ sessionUpdate: 'tool_call', toolCallId: 'w1', title: 'write', kind: 'edit', status: 'pending', locations: [], rawInput: {} });
    const askPermission = () => client.request(acp.methods.client.session.requestPermission, {
      sessionId: sid,
      toolCall: { toolCallId: 'w1', kind: 'other', status: 'pending', title: '/tmp/proj',
        locations: [{ path: '/tmp/proj/a.txt' }, { path: '/tmp/proj' }],
        rawInput: { filepath: '/tmp/proj/a.txt', parentDir: '/tmp/proj' } },
      options: [
        { optionId: 'once', name: 'Allow once', kind: 'allow_once' },
        { optionId: 'always', name: 'Allow always', kind: 'allow_always' },
        { optionId: 'reject', name: 'Reject', kind: 'reject_once' },
      ],
    });
    const progress = () => send({ sessionUpdate: 'tool_call_update', toolCallId: 'w1', kind: 'edit', status: 'in_progress',
      locations: [{ path: '/tmp/proj/a.txt' }], rawInput: { filePath: '/tmp/proj/a.txt', content: 'alpha\n' } });
    const perm = text === 'tool-downgrade-late'
      ? await progress().then(() => askPermission())
      : await askPermission().then(async r => { await progress(); return r; });
    const ok = perm.outcome.outcome === 'selected' && (perm.outcome.optionId === 'once' || perm.outcome.optionId === 'always');
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'w1', status: ok ? 'completed' : 'failed',
      title: 'tmp/proj/a.txt',
      rawOutput: { output: 'Wrote file successfully.', metadata: { exists: false, filepath: '/tmp/proj/a.txt' } },
      content: [{ type: 'content', content: { type: 'text', text: 'Wrote file successfully.' } }] });
    return { stopReason: 'end_turn' };
  }

  // Cursor CLI MCP call: opens with streaming placeholder "MCP: tool", then supplies providerIdentifier / toolName / args
  // on tool_call_update (cursor-mcp) or on the permission request (cursor-mcp-perm-first), or only the real title on the
  // permission request (cursor-mcp-title-only)
  if (text === 'cursor-mcp' || text === 'cursor-mcp-perm-first' || text === 'cursor-mcp-title-only') {
    const rawInput = { providerIdentifier: 'unity', toolName: 'get_build_issues', args: { severity: 'error' } };
    const preview: acp.ToolCallContent[] = [{ type: 'content', content: { type: 'text', text: '```json\n{\n  "severity": "error"\n}\n```' } }];
    await send({ sessionUpdate: 'tool_call', toolCallId: 'm1', title: 'MCP: tool', kind: 'other', status: 'pending', rawInput: {} });
    if (text === 'cursor-mcp') {
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'm1', title: 'unity: get_build_issues', kind: 'other', status: 'in_progress', rawInput });
    } else if (text === 'cursor-mcp-title-only') {
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'm1', status: 'in_progress' });
    }
    const perm = await client.request(acp.methods.client.session.requestPermission, {
      sessionId: sid,
      toolCall: {
        toolCallId: 'm1',
        title: 'unity: get_build_issues',
        kind: 'other',
        status: 'pending',
        content: preview,
        ...(text === 'cursor-mcp-perm-first' ? { rawInput } : {}),
      },
      options: [
        { optionId: 'allow-once', name: 'Allow once', kind: 'allow_once' },
        { optionId: 'allow-always', name: 'Allow always', kind: 'allow_always' },
        { optionId: 'reject-once', name: 'Reject', kind: 'reject_once' },
      ],
    });
    const ok = perm.outcome.outcome === 'selected' && (perm.outcome.optionId === 'allow-once' || perm.outcome.optionId === 'allow-always');
    await send({
      sessionUpdate: 'tool_call_update',
      toolCallId: 'm1',
      status: ok ? 'completed' : 'failed',
      content: [{ type: 'content', content: { type: 'text', text: '{"issues":[]}' } }],
      rawOutput: ok ? { success: true } : { rejected: true },
    });
    return { stopReason: 'end_turn' };
  }

  if (text.startsWith('subagents-')) return subagentPrompt(text, sid, send, client);

  // any non-text block → echo what arrived (type plus the fields that matter), mirroring Grok's habit of echoing every prompt block as a user_message_chunk first
  if (params.prompt.some(p => p.type !== 'text')) {
    for (const p of params.prompt) await send({ sessionUpdate: 'user_message_chunk', content: p });
    const echo = params.prompt.map(p =>
      p.type === 'image' ? `image:${p.mimeType}`
        : p.type === 'resource' ? `resource:${p.resource.uri}:${'text' in p.resource ? p.resource.text : '<blob>'}`
          : p.type === 'resource_link' ? `resource_link:${p.uri}:${p.name}`
            : p.type).join(' · ');
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: echo } });
    return { stopReason: 'end_turn' };
  }

  await send({ sessionUpdate: 'user_message_chunk', content: { type: 'text', text } });

  if (text.includes('refuse')) return { stopReason: 'refusal' };

  await send({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'thinking ' } });
  await send({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'hard' } });

  if (text.includes('truncate')) {
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'once upon a' } });
    return { stopReason: 'max_tokens' };
  }

  if (text.includes('big')) {
    usedTokens += 400_000;
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'lots of context' } });
    await send({ sessionUpdate: 'available_commands_update', availableCommands: [{ name: 'compact', description: 'compact it' }] });
    if (!grokUsage) await send({ sessionUpdate: 'usage_update', used: usedTokens, size: 1_000_000 });
    // Deliberately different from the live window: this is aggregate spend.
    return { stopReason: 'end_turn', _meta: { usage: { totalTokens: 9_999_999, inputTokens: 9_000_000, modelCalls: 20 } } };
  }

  // A 700-block turn streamed as fast as the wire takes it (350 tool calls, each with a completion, interleaved with prose):
  // the load profile of scripts/probe/ipc-perf.ts, where every push carries the whole growing SessionView across the sidecar IPC
  if (text.includes('flood')) {
    for (let i = 0; i < 350; i++) {
      if (cancelled.has(sid)) return { stopReason: 'cancelled' };
      const id = `flood-${i}`;
      await send({ sessionUpdate: 'tool_call', toolCallId: id, title: `read_file src/module${i}.ts`, kind: 'read', status: 'in_progress', locations: [{ path: `/repo/src/module${i}.ts` }] });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: id, status: 'completed', content: [{ type: 'content', content: { type: 'text', text: `export const value${i} = ${i};\n`.repeat(20) } }] });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `Looked at module ${i}. ` } });
      await new Promise(r => setTimeout(r, 5));
    }
    return { stopReason: 'end_turn' };
  }

  if (text === 'delayed-usage') {
    await send({ sessionUpdate: 'available_commands_update', availableCommands: [{ name: 'compact', description: 'compact it' }] });
    setTimeout(() => { usedTokens = 350_000; void send({ sessionUpdate: 'usage_update', used: usedTokens, size: 1_000_000 }); }, 150);
    return { stopReason: 'end_turn' };
  }

  if (text === 'quiet-context') {
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Working' } });
    await new Promise(resolve => setTimeout(resolve, 1_300));
    usedTokens = 42_000;
    await new Promise(resolve => setTimeout(resolve, 1_500));
    return { stopReason: 'end_turn' };
  }

  // Devin's prompt accounting: standard unstable usage plus the request id under _meta
  if (text === 'usage-devin') {
    await send({ sessionUpdate: 'usage_update', used: 5000, size: 100_000 });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'devin reply' } });
    return { stopReason: 'end_turn',
      usage: { totalTokens: 120, inputTokens: 100, outputTokens: 20, cachedReadTokens: 64 },
      _meta: { 'cognition.ai/userMessageId': 'req-devin-1' } };
  }

  // Grok's prompt accounting: everything lives under _meta, per prompt (not cumulative)
  if (text === 'usage-grok') {
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'grok reply' } });
    return { stopReason: 'end_turn', _meta: {
      sessionId: sid, requestId: 'req-grok-1', promptId: 'p1', modelId: 'grok-4.6',
      totalTokens: 38_167, inputTokens: 38_140, outputTokens: 20, cachedReadTokens: 37_888, reasoningTokens: 19,
      usage: { inputTokens: 38_140, outputTokens: 20, totalTokens: 38_167, cachedReadTokens: 37_888, cacheCreationTokens: 0, reasoningTokens: 19, modelCalls: 2, apiDurationMs: 1_200, costUsdTicks: 42, modelUsage: {}, numTurns: 1 },
    } };
  }

  if (text.startsWith('droid thinking')) {
    while (!cancelled.has(sid)) {
      await send({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'thinking' } });
      const recover = process.env.FAKE_DROID_RECOVER;
      if (recover && existsSync(recover)) {
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'recovered' } });
        return { stopReason: 'end_turn' };
      }
      await new Promise(r => setTimeout(r, slowStepMs));
    }
    if (text.endsWith(' ignore cancel')) await new Promise(r => setTimeout(r, 60_000));
    return { stopReason: 'cancelled' };
  }

  if (text.includes('slow tool')) {
    steerable.add(sid);
    try {
      await send({ sessionUpdate: 'tool_call', toolCallId: 'slow-tool', title: 'sleep 60', kind: 'execute', status: 'pending', rawInput: { command: 'sleep 60' } });
      while (!cancelled.has(sid)) await new Promise(r => setTimeout(r, slowStepMs));
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'slow-tool', status: 'failed' });
      return { stopReason: 'cancelled' };
    } finally {
      steerable.delete(sid);
      steered.delete(sid);
      finishFxSteers(sid, cancelled.has(sid));
    }
  }

  if (text.includes('slow')) {
    if (steerMode === 'agy' && text.includes('perm')) {
      agyCard.add(sid);
      try {
        await send({ sessionUpdate: 'tool_call', toolCallId: 'agy-perm', title: 'make', kind: 'execute', status: 'pending', rawInput: { command: 'make' } });
        if (text.includes('bounce')) await new Promise(r => setTimeout(r, 600));
        await client.request(acp.methods.client.session.requestPermission, {
          sessionId: sid, toolCall: { toolCallId: 'agy-perm', title: 'make' },
          options: [{ optionId: 'allow', name: 'Allow', kind: 'allow_once' }, { optionId: 'deny', name: 'Deny', kind: 'reject_once' }],
        });
      } finally {
        agyCard.delete(sid);
      }
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'agy-perm', status: 'completed' });
    }
    steerable.add(sid);
    if (codexLike) await client.notify(acp.methods.client.session.update, threadStatus(sid, 'active'));
    const late = lateSteer;
    try {
      for (let i = 0; i < 50; i++) {
        if (cancelled.has(sid)) {
          if (codexLike) await client.notify(acp.methods.client.session.update, threadStatus(sid, 'idle'));
          return { stopReason: 'cancelled' };
        }
        if (late.has(sid)) break;
        const handed = steerMode === 'agy' ? agyHandOver(sid, i, { inputTokens: 100, outputTokens: 10 }) : undefined;
        if (handed) return handed;
        if (steerMode === 'codex-gap' && i === 10) {
          await client.notify(acp.methods.client.session.update, threadStatus(sid, 'idle'));
          steerable.delete(sid);
          await new Promise(r => setTimeout(r, 600));
          return { stopReason: 'end_turn' };
        }
        if (grokUsage) usedTokens += 1000;
        // "slow compacting": the agent's own compaction runs from chunk 3 to 15 unless a steer aborts it
        if (text.includes('compacting') && i === 3) {
          const id = `auto-${sid}`;
          compactingMidTurn.set(sid, id);
          await send({ sessionUpdate: 'compaction_update', compactionId: id, status: 'in_progress' });
        }
        if (i === 15 && compactingMidTurn.has(sid)) {
          const id = compactingMidTurn.get(sid)!;
          compactingMidTurn.delete(sid);
          await send({ sessionUpdate: 'compaction_update', compactionId: id, status: 'completed' });
        }
        // A steered message is answered inside this turn, before the loop carries on
        const next = steered.get(sid)?.shift();
        if (next !== undefined) await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `steered:${next} ` } });
        const fx = fxSteers.get(sid)?.find(s => !s.taken && s.text !== 'late');
        if (fx) {
          fx.taken = true;
          await send({ sessionUpdate: 'user_message_chunk', content: { type: 'text', text: fx.text }, _meta: { fx: { steering: { requestId: fx.requestId } } } });
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `steered:${fx.text} ` } });
        }
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `${i} ` } });
        await new Promise(r => setTimeout(r, slowStepMs));
      }
      if (codexLike) await client.notify(acp.methods.client.session.update, threadStatus(sid, 'idle'));
      return { stopReason: 'end_turn' };
    } finally {
      steerable.delete(sid);
      steered.delete(sid);
      compactingMidTurn.delete(sid);
      finishFxSteers(sid, cancelled.has(sid));
      for (const reply of droidReplies.get(sid) ?? []) setTimeout(reply, 60);
      droidReplies.delete(sid);
      // codex-late: the steer is looked at only once this turn's response is on the wire
      const pending = late.get(sid);
      if (pending) {
        late.delete(sid);
        setTimeout(pending.done, 30);
      }
    }
  }

  // "perm-meta" → the claude / codex adapters' `_meta.permission` (version 1): card title + reason + defaultToNo,
  // and a per-option `_meta.permission.description`; the reply echoes which optionId was picked
  if (text === 'perm-choices') {
    await send({ sessionUpdate: 'tool_call', toolCallId: 'pa1', title: 'Deploy', kind: 'execute', status: 'pending', rawInput: { command: 'deploy' } });
    const perm = await client.request(acp.methods.client.session.requestPermission, {
      sessionId: sid,
      toolCall: { toolCallId: 'pa1', title: 'Deploy' },
      options: [
        { optionId: 'staging', name: 'Deploy to staging', kind: 'allow_once' },
        { optionId: 'production', name: 'Deploy to production', kind: 'allow_once' },
        { optionId: 'no', name: 'Do not deploy', kind: 'reject_once' },
      ],
    });
    const picked = perm.outcome.outcome === 'selected' ? perm.outcome.optionId : perm.outcome.outcome;
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'pa1', status: picked === 'no' ? 'failed' : 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `picked ${picked}` } });
    return { stopReason: 'end_turn' };
  }
  if (text === 'perm-meta') {
    await send({ sessionUpdate: 'tool_call', toolCallId: 'pm1', title: 'Bash', kind: 'execute', status: 'pending', rawInput: { command: 'rm -rf build' } });
    const perm = await client.request(acp.methods.client.session.requestPermission, {
      sessionId: sid,
      toolCall: { toolCallId: 'pm1', title: 'Bash' },
      options: [
        { optionId: 'yes-proceed', name: 'Yes, proceed', kind: 'allow_once' },
        { optionId: 'yes-session', name: 'Yes, and do not ask again for this command in this session', kind: 'allow_always',
          _meta: { permission: { description: 'Remembered for this session' } } },
        { optionId: 'no-diff', name: 'No, tell it what to do differently', kind: 'reject_once' },
      ],
      _meta: { permission: { version: 1, title: 'Run command?', description: 'Reason: cleans the tree', defaultToNo: true } },
    });
    const picked = perm.outcome.outcome === 'selected' ? perm.outcome.optionId : perm.outcome.outcome;
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'pm1', status: picked === 'no-diff' ? 'failed' : 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `picked ${picked}` } });
    return { stopReason: 'end_turn' };
  }

  // "image" → an image chunk between two text runs (it splits the text block) plus a tool whose content list ends
  // with an image item — the shape claude-agent-acp emits for a base64 tool result
  if (text === 'image') {
    const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64').toString('base64');
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'here is ' } });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'image', data: PNG, mimeType: 'image/png' } });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'the red dot' } });
    await send({ sessionUpdate: 'tool_call', toolCallId: 'im1', title: 'view_image', kind: 'other', status: 'completed',
      content: [
        { type: 'content', content: { type: 'text', text: 'Revised prompt: red dot' } },
        { type: 'content', content: { type: 'image', data: PNG, mimeType: 'image/png', uri: '/repo/red.png' } },
      ] });
    return { stopReason: 'end_turn' };
  }

  // A turn long enough to leave the app during: a to-do list under way, then a permission card with a plain yes and
  // no (what a phone shows of a turn in flight, `SessionSummary.live`)
  if (text === 'live turn') {
    const sleep = (ms: number) => new Promise(r => setTimeout(r, ms));
    const todo = (status: ('pending' | 'in_progress' | 'completed')[]) => send({ sessionUpdate: 'plan', entries: ['Read the sidebar code', 'Fix the scroll jump', 'Add a regression test'].map((content, i) => ({ content, priority: 'medium' as const, status: status[i]! })) });
    await send({ sessionUpdate: 'session_info_update', title: 'Fix the sidebar scroll jump' });
    await todo(['completed', 'in_progress', 'pending']);
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'working on it' } });
    await sleep(20_000);
    await todo(['completed', 'completed', 'in_progress']);
    await sleep(10_000);
    await send({ sessionUpdate: 'tool_call', toolCallId: 'live1', title: 'run_command', kind: 'execute', status: 'pending', rawInput: { command: 'git push origin main' } });
    const perm = await client.request(acp.methods.client.session.requestPermission, {
      sessionId: sid,
      toolCall: { toolCallId: 'live1', title: 'Run `git push origin main`' },
      options: [{ optionId: 'allow', name: 'Allow', kind: 'allow_once' }, { optionId: 'reject', name: 'Reject', kind: 'reject_once' }],
    });
    const allowed = perm.outcome.outcome === 'selected' && perm.outcome.optionId === 'allow';
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'live1', status: allowed ? 'completed' : 'failed' });
    await sleep(10_000);
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: allowed ? ' pushed' : ' not pushed' } });
    return { stopReason: 'end_turn' };
  }

  if (text.includes('tool')) {
    await send({ sessionUpdate: 'tool_call', toolCallId: 'tc1', title: 'run_command', kind: 'execute', status: 'pending', rawInput: { command: 'pnpm test' } });
    const perm = await client.request(acp.methods.client.session.requestPermission, {
      sessionId: sid,
      toolCall: { toolCallId: 'tc1', title: 'Run `pnpm test`' },
      options: [{ optionId: 'allow', name: 'Allow', kind: 'allow_once' }, { optionId: 'reject', name: 'Reject', kind: 'reject_once' }],
    });
    if (perm.outcome.outcome === 'selected' && perm.outcome.optionId === 'allow') {
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'tc1', status: 'in_progress' });
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'tc1', status: 'completed', content: [{ type: 'content', content: { type: 'text', text: '12 passed' } }] });
      await send({ sessionUpdate: 'tool_call', toolCallId: 'tc2', title: 'edit', kind: 'edit', status: 'completed', locations: [{ path: '/repo/a.ts' }], content: [{ type: 'diff', path: '/repo/a.ts', oldText: 'a\nb\nc\n', newText: 'a\nB\nc\nd\n' }] });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'tests passed' } });
    } else {
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'tc1', status: 'failed' });
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'skipped' } });
    }
    await send({ sessionUpdate: 'usage_update', used: 1234, size: 100000, cost: { amount: 0.01, currency: 'USD' } });
    return { stopReason: 'end_turn' };
  }

  await send({ sessionUpdate: 'plan', entries: [{ content: 'step 1', priority: 'high', status: 'completed' }, { content: 'step 2', priority: 'medium', status: 'in_progress' }] });
  await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'hello ' } });
  await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'world' } });
  await send({ sessionUpdate: 'session_info_update', title: 'Fake title' });
  await send({ sessionUpdate: 'available_commands_update', availableCommands: [{ name: 'compact', description: 'compact it' }] });
  if (backgroundStyle === 'kimi' || silentCompactionUsage) await send({ sessionUpdate: 'usage_update', used: usedTokens, size: 1_000_000 });
  return { stopReason: 'end_turn' };
}

// The ask_user_question scripts, one per CLI dialect; the reply text reports the raw answer so the test can check the wire shape
async function ask(text: string, sid: string, send: (u: acp.SessionUpdate) => Promise<void>, client: acp.AgentContext): Promise<acp.PromptResponse> {
  const questions: { header: string; question: string; options: { label: string; description?: string }[]; multiSelect?: boolean }[] = [
    { header: 'Name', question: 'What should the file be called?', options: [{ label: 'report', description: 'A generic report' }, { label: 'notes', description: 'Loose notes' }] },
    { header: 'Folders', question: 'Where should it go?', options: [{ label: 'src' }, { label: 'docs' }], multiSelect: true },
  ];
  const id = text === 'ask-agy' ? 'interaction_1a2b3c4d' : 'ask1';
  let reply: string;
  if (text === 'ask-agy') {
    await send({ sessionUpdate: 'tool_call', toolCallId: id, title: 'Which colour should the badge be?', kind: 'other', status: 'pending', rawInput: {} });
    const r = await client.request(acp.methods.client.session.requestPermission, {
      sessionId: sid,
      toolCall: { toolCallId: id, title: 'Which colour should the badge be?', rawInput: {} },
      options: [
        { optionId: 'blue', name: 'Blue', kind: 'allow_once' },
        { optionId: 'green', name: 'Green', kind: 'allow_once' },
        { optionId: 'deny', name: 'Neither', kind: 'reject_once' },
      ],
    });
    reply = JSON.stringify(r);
  } else if (text === 'ask-grok') {
    await send({ sessionUpdate: 'tool_call', toolCallId: id, title: 'ask_user_question', rawInput: { questions } });
    const r = await client.request<Record<string, unknown>>('_x.ai/ask_user_question', { sessionId: sid, toolCallId: id, questions, mode: 'default' });
    reply = JSON.stringify(r);
  } else {
    const devin = text === 'ask-devin';
    await send({ sessionUpdate: 'tool_call', toolCallId: id, title: devin ? 'Asked user 2 questions Name, Folders' : 'AskUserQuestion', kind: 'other', status: 'pending', rawInput: { questions } });
    const req: acp.CreateElicitationRequest = {
      sessionId: sid, mode: 'form', ...(devin ? {} : { toolCallId: id }),
      message: devin ? questions[0]!.question : questions.map(q => q.question).join('\n'),
      requestedSchema: {
        type: 'object', required: ['q0', 'q1'],
        properties: {
          q0: { type: 'string', title: 'Name', ...(devin ? { description: questions[0]!.question } : {}), oneOf: questions[0]!.options.map(o => ({ const: o.label, title: devin ? o.description ?? o.label : o.label })) },
          q1: { type: 'array', title: 'Folders', ...(devin ? { description: questions[1]!.question } : {}), items: { anyOf: questions[1]!.options.map(o => ({ const: o.label, title: o.label })) } },
        },
      },
      ...(devin ? { _meta: { 'cognition.ai/allowOther': true } } : {}),
    };
    const r = await client.request(acp.methods.client.elicitation.create, req);
    reply = JSON.stringify(r);
  }
  await send({ sessionUpdate: 'tool_call_update', toolCallId: id, status: 'completed', content: [{ type: 'content', content: { type: 'text', text: reply } }] });
  await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: reply } });
  return { stopReason: cancelled.has(sid) ? 'cancelled' : 'end_turn' };
}

let authed = false;
// The api key the last authenticate handed over (FAKE_EXHAUSTED_KEYS)
let apiKey: string | undefined;
// mcp-call-loop: the MCP call a session repeats on every automatic prompt
const loopCalls = new Map<string, string>();
const relayRounds = new Map<string, number>();
// Prompts that have already failed once, so a retry of the same text goes through
const failed = new Map<string, number>();
// The prompt text that failed last, per session: what Retry's hidden continue picks up
const lastFailed = new Map<string, string>();
const RETRY_CONTINUE_PREFIX = 'The previous turn was cut off by an error.';

// two select-type configOptions: reasoning level intentionally listed before model, verifying the client sorts by category
const config: Record<string, string> = { model: 'm1', effort: 'high' };
// FAKE_CONFIG_DELAY_MS: make control requests as slow as a real agent so in-flight state is observable
const configDelay = () => new Promise(r => setTimeout(r, Number(process.env.FAKE_CONFIG_DELAY_MS) || 0));
function mirrorModes() {
  const effort = configOptions().find(o => o.id === 'effort') as { options: { value: string }[] };
  return { currentModeId: config.effort!, availableModes: effort.options.map(o => ({ id: o.value, name: `Thinking: ${o.value}` })) };
}

function configOptions(): acp.SessionConfigOption[] {
  const speed = process.env.FAKE_SPEED;
  const narrow = speed && config.model !== 'm1';
  // FAKE_NO_EFFORT_MODEL: that model takes no effort level, so its configOptions carry no effort select
  const effortless = !!process.env.FAKE_NO_EFFORT_MODEL && config.model === process.env.FAKE_NO_EFFORT_MODEL;
  return [
    ...(effortless ? [] : [{ id: 'effort', name: 'Reasoning', category: 'thought_level' as const, type: 'select' as const, currentValue: config.effort!, options: [
      ...(narrow ? [] : [{ value: 'low', name: 'Low' }]), { value: 'high', name: 'High' },
      ...(process.env.FAKE_EFFORTS ?? '').split(',').map(s => s.trim()).filter(Boolean).map(value => ({ value, name: value })),
    ] }]),
    ...(speed && !narrow ? [{ id: 'speed', name: 'Speed', category: 'model_config' as const, type: 'select' as const, currentValue: config.speed ?? 'standard',
      options: [{ value: 'standard', name: 'Standard' }, { value: 'fast', name: 'Fast' }] }] : []),
    { id: 'model', name: 'Model', category: 'model', type: 'select', currentValue: config.model!, options: [
      { value: 'm1', name: 'Model 1' }, { value: 'm2', name: 'Model 2' },
      // A "config file" the test edits between spawns: each listed value shows up as a model option
      ...(process.env.FAKE_MODELS ?? '').split(',').map(s => s.trim()).filter(Boolean).map(value => ({ value, name: value })),
    ] },
    // FAKE_SIDEKICK: the sidekick select of a client that runs one (category `_sidekick`, which the SDK types do not list)
    ...(process.env.FAKE_SIDEKICK && sidekickCap ? [{ id: 'sidekick', name: 'Sidekick', category: '_sidekick', type: 'select', currentValue: config.sidekick ?? 'none',
      options: [{ value: 'none', name: 'None' }, { value: 'm1', name: 'Model 1' }, { value: 'm2', name: 'Model 2' }] } as unknown as acp.SessionConfigOption] : []),
    // Its effort select while a sidekick is picked (category `_sidekick_effort`)
    ...(process.env.FAKE_SIDEKICK && sidekickCap && (config.sidekick ?? 'none') !== 'none' ? [{ id: 'sidekick_effort', name: 'Sidekick effort', category: '_sidekick_effort',
      type: 'select', currentValue: config.sidekick_effort ?? 'high', options: [{ value: 'low', name: 'Low' }, { value: 'high', name: 'High' }] } as unknown as acp.SessionConfigOption] : []),
    // FAKE_APPROVAL: the built-in agent's approval select (custom category `_permission_mode`), the session's, not a model's
    ...(process.env.FAKE_APPROVAL ? [{ id: 'approval', name: 'Approval', category: '_permission_mode', type: 'select', currentValue: config.approval ?? 'ask',
      options: [{ value: 'ask', name: 'Ask' }, { value: 'auto', name: 'Auto' }] } as unknown as acp.SessionConfigOption] : []),
    // FAKE_BOOL: a model_config toggle offered only when the client declared the boolean capability
    ...(process.env.FAKE_BOOL && booleanCap && (!process.env.FAKE_BOOL_MODEL || config.model === process.env.FAKE_BOOL_MODEL)
      ? [{ id: 'fast', name: 'Fast mode', category: 'model_config' as const, type: 'boolean' as const, currentValue: config.fast === 'true' }]
      : []),
  ];
}

const stream = acp.ndJsonStream(Writable.toWeb(process.stdout) as WritableStream<Uint8Array>, Readable.toWeb(process.stdin) as ReadableStream<Uint8Array>);
const conn = app.connect(stream);
await conn.closed;
