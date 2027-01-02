import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { RawAgent, RpcError, type RpcMessage } from '../lib/rawAcp';
import { builtinAgent } from '../lib/sidecarBin';

// Raw-wire `_session/steering` probe: what an adapter really does with a steer, mid-turn and idle. Spends real model calls.
//
//   pnpm exec tsx scripts/probe/steering.ts <claude|codex|…> [--model TEXT] [--idle-wait MS] [--via-prompt | --late] [--steer-meta JSON] [--out FILE]
//
// --model: switch the session's model configOption to the first value whose id or name contains TEXT (case-insensitive)
// --via-prompt: for agents that steer by a second `session/prompt` sent mid-turn (agy acp): the steer goes out that way, during
//   a running tool, during streamed prose, and once more followed by a `session/cancel`; there is no idle phase. Checks which
//   request settles when, which updates land after each answer, and whether the steer is echoed
// --late: agy acp again, steered while it writes on by itself: a background command's exit wakes the model, which then runs a
//   foreground command; the steer goes out as a `session/prompt` during it. Checks that the command finishes, that a second
//   background command survives, that the reply carries both the work and the marker, and which request settles when
// --steer-meta: with --via-prompt, the `_meta` each steer prompt carries (fx: '{"fx":{"steer":true}}'); one more steer then
//   goes out once the session is idle, to see what a steer with no turn to join answers
//
// 1. initialize: prints `_meta.steering`
// 2. mid-turn: a prompt that runs `sleep 10` through the agent's shell tool; once the first tool call shows up, a steer asks the
//    final reply to end with a marker word. Checks: the outcome, that the one `session/prompt` settles once, and whether the
//    reply after the steer carries the marker
// 3. idle: a steer with `idleBehavior: promptRequired` after the turn settled. `promptRequired` is the contract; `startedNewTurn`
//    means the adapter started a turn nobody's `session/prompt` owns, so every update after it is logged with its time
//    (--idle-wait, default 30000) to see whether anything marks that turn's end
// 4. a plain prompt afterwards, to see the session still takes one
//
// The temp cwd is empty; permission requests are allowed once. The JSONL log (strings clipped) lands in ~/.acpira/probe/.

const argv = process.argv.slice(2);
const valued = (f: string) => { const i = argv.indexOf(f); return i >= 0 ? argv[i + 1] : undefined; };
const agentId = argv.find(a => !a.startsWith('--') && ![valued('--idle-wait'), valued('--out'), valued('--model'), valued('--steer-meta')].includes(a)) ?? 'claude';
const steerMeta = valued('--steer-meta') ? JSON.parse(valued('--steer-meta')!) as Record<string, unknown> : undefined;
const model = valued('--model');
const idleWait = Number(valued('--idle-wait') ?? 30_000);
const stamp = new Date().toISOString().replace(/[:.]/g, '-');
const outFile = valued('--out') ?? join(homedir(), '.acpira', 'probe', `steering-${agentId}-${stamp}.jsonl`);
await mkdir(join(outFile, '..'), { recursive: true });
const cwd = await mkdtemp(join(tmpdir(), 'acpira-steer-'));
await writeFile(join(cwd, 'README.md'), '# steering probe\n');

const MARKER = 'PINEAPPLE';
const t0 = Date.now();
const at = () => `${((Date.now() - t0) / 1000).toFixed(2)}s`;
const clip = (v: unknown): unknown => typeof v === 'string' ? (v.length > 200 ? `${v.slice(0, 200)}…` : v)
  : Array.isArray(v) ? v.map(clip) : v && typeof v === 'object' ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, clip(x)])) : v;
const log: string[] = [];
const note = (what: string, extra?: unknown) => {
  console.log(`\x1b[36m[${at()}] ${what}\x1b[0m${extra === undefined ? '' : ` ${JSON.stringify(clip(extra))}`}`);
  log.push(JSON.stringify({ t: Date.now() - t0, note: what, extra: clip(extra) }));
};

// What the root session streamed, split around the steer so the reply to it can be checked on its own
type Phase = 'before' | 'after' | 'idle' | 'final' | 'stream' | 'stream-after' | 'cancel' | 'cancel-after';
let phase = 'before' as Phase;
const text: Record<Phase, string> = { before: '', after: '', idle: '', final: '', stream: '', 'stream-after': '', cancel: '', 'cancel-after': '' };
// answers: how many `session/prompt` requests had settled when the update came (--via-prompt)
let answers = 0;
const updates: { t: number; phase: string; kind: string; answers: number }[] = [];
let firstChunk: (() => void) | undefined;
let firstTool: (() => void) | undefined;
// --late: every root tool call by id, with its command line and each status it went through
const calls = new Map<string, { command: string; statuses: { status: string; t: number }[] }>();
let onCall: (() => void) | undefined;

const def = builtinAgent(agentId);
const agent = new RawAgent(def.spawn!, cwd, def.env ?? {}, {
  onMessage: (dir: '→' | '←', msg: RpcMessage) => log.push(JSON.stringify({ t: Date.now() - t0, dir, msg: clip(msg) })),
  onStderr: l => log.push(JSON.stringify({ t: Date.now() - t0, dir: 'stderr', line: l.slice(0, 300) })),
  onRequest: (method, params) => {
    if (method === 'session/request_permission') {
      const options = (params.options ?? []) as { optionId: string; kind: string }[];
      const allow = options.find(o => o.kind === 'allow_once') ?? options[0];
      note('permission → allow once', (params.toolCall as { title?: string } | undefined)?.title);
      return allow ? { outcome: { outcome: 'selected', optionId: allow.optionId } } : { outcome: { outcome: 'cancelled' } };
    }
    if (method === 'elicitation/create') return { action: 'cancel' };
    throw new RpcError(-32601, `Method not found: ${method}`);
  },
  onNotification: (method, params) => {
    if (method !== 'session/update') return;
    const u = (params.update ?? {}) as Record<string, unknown>;
    const kind = String(u.sessionUpdate);
    updates.push({ t: Date.now() - t0, phase, kind, answers });
    if (kind === 'tool_call' || kind === 'tool_call_update') {
      const id = String(u.toolCallId);
      const call = calls.get(id) ?? { command: '', statuses: [] };
      call.command = (u.rawInput as { CommandLine?: string } | undefined)?.CommandLine ?? (call.command || String(u.title ?? ''));
      if (u.status) call.statuses.push({ status: String(u.status), t: Date.now() - t0 });
      calls.set(id, call);
      onCall?.();
    }
    if (kind === 'agent_message_chunk') {
      const c = u.content as { type?: string; text?: string } | undefined;
      if (c?.type === 'text') { text[phase] += c.text ?? ''; process.stdout.write(c.text ?? ''); }
      firstChunk?.();
      firstChunk = undefined;
    } else if (kind === 'tool_call') {
      note(`tool_call ${String(u.title ?? '')}`);
      firstTool?.();
      firstTool = undefined;
    } else if (kind === 'user_message_chunk') {
      note('user_message_chunk (echo)', (u.content as { text?: string } | undefined)?.text);
    } else if (phase === 'idle' && kind !== 'agent_thought_chunk') {
      note(`idle update ${kind}`, u);
    }
  },
});

const summary: Record<string, unknown> = { agent: agentId, cwd };
async function finish(code: number) {
  const byPhase = (p: string) => updates.filter(u => u.phase === p);
  summary.updateKinds = Object.fromEntries([...new Set(updates.map(u => u.phase))].map(p => [p, [...new Set(byPhase(p).map(u => u.kind))]]));
  summary.lastIdleUpdateAt = byPhase('idle').at(-1)?.t;
  log.push(JSON.stringify({ summary }));
  await writeFile(outFile, `${log.join('\n')}\n`);
  console.log(`\n\n=== summary ===\n${JSON.stringify(summary, null, 2)}\nlog: ${outFile}`);
  await agent.kill();
  process.exit(code);
}
for (const sig of ['SIGINT', 'SIGTERM'] as const) process.once(sig, () => void finish(130));

const viaPrompt = argv.includes('--via-prompt');
const sleep = (ms: number) => new Promise(r => setTimeout(r, ms));
const SLEEP_PROMPT = (secs: number) => `Run exactly this shell command and wait for it to finish: \`sleep ${secs} && echo sleep-done\`. Then reply with one short sentence saying what it printed.`;

// One `session/prompt`, settled into what it answered, when, and how many updates had arrived by then
function prompt(sessionId: string, label: string, message: string, meta?: Record<string, unknown>) {
  const sent = Date.now();
  const settle = (out: Record<string, unknown>) => {
    answers++;
    const at = { ...out, ms: Date.now() - sent, at: Date.now() - t0, updatesBefore: updates.length };
    note(`${label} settled`, at);
    return at;
  };
  return agent.request<Record<string, unknown>>('session/prompt', { sessionId, prompt: [{ type: 'text', text: message }], ...(meta ? { _meta: meta } : {}) })
    .then(r => settle({ result: r }), (e: unknown) => settle({ error: e instanceof RpcError ? { code: e.code, message: e.message } : String(e) }));
}

// Updates of one phase grouped by how many prompts had settled when each came
const kindsByAnswers = (p: Phase) => Object.fromEntries([...new Set(updates.filter(u => u.phase === p).map(u => u.answers))]
  .map(n => [`afterAnswers${n}`, updates.filter(u => u.phase === p && u.answers === n).map(u => u.kind)
    .filter((k, i, a) => a.indexOf(k) === i)]));

async function steerByPrompt(sessionId: string) {
  // During a running tool
  answers = 0;
  const toolSeen = new Promise<void>(resolve => { firstTool = resolve; });
  const p1 = prompt(sessionId, 'prompt 1 (tool)', SLEEP_PROMPT(10));
  await Promise.race([toolSeen, sleep(20_000)]);
  await sleep(1500);
  phase = 'after';
  const p2 = prompt(sessionId, 'steer prompt (tool)', `Additional instruction from the user: end your final reply with the exact word ${MARKER}.`, steerMeta);
  const [a1, a2] = await Promise.all([p1, p2]);
  summary.midTool = { first: a1, steer: a2, kinds: { before: kindsByAnswers('before'), after: kindsByAnswers('after') },
    markerInReplyAfterSteer: text.after.includes(MARKER), replyBeforeSteer: text.before.slice(-300), replyAfterSteer: text.after.slice(-300) };
  await sleep(1500);

  // During streamed prose
  phase = 'stream';
  answers = 0;
  const chunk = new Promise<void>(resolve => { firstChunk = resolve; });
  const p3 = prompt(sessionId, 'prompt 2 (prose)', 'Without using any tools, write the numbers from 1 to 80, one per line, each followed by a fruit name.');
  await Promise.race([chunk, sleep(30_000)]);
  await sleep(800);
  phase = 'stream-after';
  const p4 = prompt(sessionId, 'steer prompt (prose)', `Additional instruction from the user: stop the list now and reply with just the word ${MARKER}-PROSE.`, steerMeta);
  const [a3, a4] = await Promise.all([p3, p4]);
  summary.midProse = { first: a3, steer: a4, kinds: { before: kindsByAnswers('stream'), after: kindsByAnswers('stream-after') },
    markerAfterSteer: text['stream-after'].includes(`${MARKER}-PROSE`), proseBeforeSteerChars: text.stream.length,
    replyAfterSteer: text['stream-after'].slice(-300) };
  await sleep(1500);

  // A cancel after a steer: does it stop both, and does the session take a prompt afterwards
  phase = 'cancel';
  answers = 0;
  const toolSeen2 = new Promise<void>(resolve => { firstTool = resolve; });
  const p5 = prompt(sessionId, 'prompt 3 (cancel)', SLEEP_PROMPT(20));
  await Promise.race([toolSeen2, sleep(20_000)]);
  await sleep(1000);
  phase = 'cancel-after';
  const p6 = prompt(sessionId, 'steer prompt (cancel)', `Additional instruction from the user: end your final reply with the exact word ${MARKER}-CANCEL.`, steerMeta);
  await sleep(2000);
  agent.notify('session/cancel', { sessionId });
  note('session/cancel sent');
  const [a5, a6] = await Promise.all([p5, p6]);
  await sleep(5000);
  summary.cancel = { first: a5, steer: a6, kinds: { before: kindsByAnswers('cancel'), after: kindsByAnswers('cancel-after') },
    textAfterSteer: text['cancel-after'].slice(-300) };

  if (steerMeta) {
    phase = 'idle';
    summary.idle = { steer: await prompt(sessionId, 'steer prompt (idle)', `Reply with just the word IDLE-${MARKER}.`, steerMeta), textAfter: text.idle.slice(-200) };
  }
  phase = 'final';
  const finalSent = Date.now();
  const r = await agent.request<Record<string, unknown>>('session/prompt', { sessionId, prompt: [{ type: 'text', text: 'Reply with just OK.' }] });
  summary.after = { stopReason: r.stopReason, ms: Date.now() - finalSent, text: text.final.slice(-200) };
}

async function steerLateReply(sessionId: string) {
  const callOf = (word: string) => [...calls.values()].find(c => c.command.includes(word));
  const until = async (done: () => boolean, ms: number) => {
    const end = Date.now() + ms;
    while (!done() && Date.now() < end) await Promise.race([new Promise<void>(r => { onCall = r; }), sleep(250)]);
    return done();
  };
  const ended = (word: string) => callOf(word)?.statuses.some(s => ['completed', 'failed', 'cancelled'].includes(s.status)) ?? false;
  const p1 = prompt(sessionId, 'prompt 1 (background)', [
    'Follow these steps exactly.',
    '1. Start two shell commands in the background, each with WaitMsBeforeAsync 500: `sleep 15 && echo alpha-done` and `sleep 100 && echo omega-done`.',
    '2. Reply with just the word STARTED and end your turn without waiting for either.',
    '3. When you are told alpha finished, run `sleep 20 && echo bravo-done` in the foreground with WaitMsBeforeAsync 60000, then reply with one line containing the word BRAVO-REPORTED.',
    'Do nothing when omega finishes.',
  ].join('\n'));
  const woke = await until(() => callOf('bravo-done') !== undefined, 120_000);
  const answersAtWake = answers;
  await sleep(4000);
  const bravoBefore = callOf('bravo-done')?.statuses.at(-1)?.status;
  phase = 'after';
  const sentAt = Date.now() - t0;
  const p2 = prompt(sessionId, 'steer prompt (late reply)', `Additional instruction from the user: also put the exact word ${MARKER} in your next reply. Carry on with what you were doing.`);
  const a2 = await p2;
  const settledAt = Date.now() - t0;
  const omegaAtSettle = callOf('omega-done')?.statuses.at(-1)?.status;
  await until(() => ended('omega-done'), 120_000);
  await sleep(5000);
  summary.late = {
    woke, answersAtWake, bravoBefore, sentAt, steer: a2, settledAt, omegaAtSettle,
    first: await Promise.race([p1, sleep(1000).then(() => 'still open')]),
    calls: [...calls.values()], kinds: { before: kindsByAnswers('before'), after: kindsByAnswers('after') },
    marker: text.after.includes(MARKER), workReported: text.after.includes('BRAVO-REPORTED'),
    textBefore: text.before.slice(-300), textAfter: text.after.slice(-500),
  };
}

const steer = (sessionId: string, message: string) => agent.request<Record<string, unknown>>('_session/steering', {
  sessionId, prompt: [{ type: 'text', text: message }], _meta: { steering: { idleBehavior: 'promptRequired' } },
});

try {
  const init = await agent.request<Record<string, unknown>>('initialize', {
    protocolVersion: 1, clientInfo: { name: 'acpira-probe', version: '0' },
    clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false },
  });
  const info = init.agentInfo as { name?: string; version?: string } | undefined;
  summary.agentInfo = info;
  summary.steeringMeta = (init._meta as { steering?: unknown } | undefined)?.steering ?? null;
  note('initialize', { agentInfo: info, steering: summary.steeringMeta });
  type Option = { id: string; category?: string; currentValue?: unknown; options?: ({ value: string; name: string } | { options: { value: string; name: string }[] })[] };
  const created = await agent.request<{ sessionId: string; configOptions?: Option[] }>('session/new', { cwd, mcpServers: [] });
  const { sessionId } = created;
  const modelOption = created.configOptions?.find(o => o.category === 'model' || o.id === 'model');
  note(`session/new ${sessionId}`, { model: modelOption?.currentValue });
  if (model && modelOption) {
    const values = (modelOption.options ?? []).flatMap(o => ('options' in o ? o.options : [o]));
    const pick = values.find(v => `${v.value} ${v.name}`.toLowerCase().includes(model.toLowerCase()));
    if (!pick) throw new Error(`no model matching ${model}: ${values.map(v => v.value).join(', ')}`);
    await agent.request('session/set_config_option', { sessionId, configId: modelOption.id, value: pick.value });
    note(`model → ${pick.value}`);
  }
  summary.model = model ?? modelOption?.currentValue;
  if (viaPrompt) {
    await steerByPrompt(sessionId);
    await finish(0);
  }
  if (argv.includes('--late')) {
    await steerLateReply(sessionId);
    await finish(0);
  }

  // Mid-turn
  const toolSeen = new Promise<void>(resolve => { firstTool = resolve; });
  const promptSent = Date.now();
  let prompts = 0;
  const running = agent.request<Record<string, unknown>>('session/prompt', { sessionId, prompt: [{ type: 'text', text:
    'Run exactly this shell command and wait for it to finish: `sleep 10 && echo sleep-done`. Then reply with one short sentence saying what it printed.' }] })
    .then(r => { prompts++; note('session/prompt answered', r); return r; });
  running.catch(() => {});
  await Promise.race([toolSeen, new Promise(r => setTimeout(r, 20_000))]);
  await new Promise(r => setTimeout(r, 1500));
  phase = 'after';
  const steerSent = Date.now();
  const mid = await steer(sessionId, `Additional instruction from the user: end your final reply with the exact word ${MARKER}.`)
    .catch((e: unknown) => ({ error: e instanceof RpcError ? { code: e.code, message: e.message } : String(e) }));
  const steerAnsweredMs = Date.now() - steerSent;
  note('mid-turn steer answered', mid);
  const r1 = await running;
  summary.midTurn = {
    steerOutcome: mid,
    steerAnsweredMs,
    stopReason: r1.stopReason,
    promptMs: Date.now() - promptSent,
    promptResponses: prompts,
    markerInReplyAfterSteer: text.after.includes(MARKER),
    replyAfterSteer: text.after.slice(-300),
  };

  // Idle
  await new Promise(r => setTimeout(r, 1500));
  phase = 'idle';
  const idle = await steer(sessionId, `Reply with just the word IDLE-${MARKER}.`)
    .catch((e: unknown) => ({ error: e instanceof RpcError ? { code: e.code, message: e.message } : String(e) }));
  note('idle steer answered', idle);
  await new Promise(r => setTimeout(r, (idle as { outcome?: string }).outcome === 'startedNewTurn' ? idleWait : 3000));
  summary.idle = { steerOutcome: idle, textAfter: text.idle.slice(-300), updates: updates.filter(u => u.phase === 'idle').length };

  // The session afterwards
  phase = 'final';
  const finalSent = Date.now();
  const r2 = await agent.request<Record<string, unknown>>('session/prompt', { sessionId, prompt: [{ type: 'text', text: 'Reply with just OK.' }] });
  summary.after = { stopReason: r2.stopReason, ms: Date.now() - finalSent, text: text.final.slice(-200) };
  await finish(0);
} catch (e) {
  console.error('\nprobe failed', e);
  summary.failure = String(e);
  await finish(1);
}
