import type { AgentId, AgentInfo, AgentTurn, SessionControls, TurnSettings, TurnUsage } from '@acpira/shared/transcript';
import { launchable } from '@acpira/shared/agentOrder';
import { FUSION, modelBrand, optionBrand, parseModelName } from '@acpira/shared/models';
import { isModelControl, offeredModel, type ModelShapes } from '@acpira/shared/modelShapes';
import { openTurnControls } from '@acpira/shared/turnSettings';
import { commandDuration } from './commandDuration';
import { durationText, splitCodexBlocks } from './folding';

// The reply text the copy action hands out: what renders outside the process fold (commentary before a tool call is
// process history, not part of the reply). A turn whose tail heuristic finds nothing falls back to its plain text blocks.
export function replyMarkdown(turn: AgentTurn): string {
  const reply = splitCodexBlocks(turn.blocks).reply.map(b => b.markdown).join('\n\n').trim();
  if (reply) return reply;
  return turn.blocks.filter(b => b.type === 'text').map(b => b.markdown).join('\n\n').trim();
}

// The model that answered: the peer's own id when it reported one (Grok _meta.modelId), else the selection captured on
// the user turn. Resolved through the model control's option list for the display name; an unknown id shows as-is
export function modelLabel(usage: TurnUsage | undefined, settings: TurnSettings | undefined, controls: SessionControls): string | undefined {
  const control = controls.options.find(c => c.category === 'model');
  const id = usage?.model ?? (control ? settings?.config[control.id] : undefined);
  if (!id) return undefined;
  const name = control?.options.find(o => o.id === id)?.name;
  // No control to resolve it (a subagent's transcript, a session not attached yet): drop the `source/` prefix of a
  // built-in agent ref so an opaque source id ("1/Qwen…") never reaches the card
  if (!name) return id.slice(id.lastIndexOf('/') + 1) || id;
  // The family alone: effort, Thinking, Fast and 1M are the prompt's settings, not the model; a Fusion pair keeps its name
  const { family } = parseModelName(name);
  return family === FUSION ? name : family;
}

// A tile's time: tenths under ten seconds, then at most two units ("5m 35s", "1h 5m").
const tileDuration = (ms: number): string => ms < 10_000 ? commandDuration(ms) : durationText(ms);

// The whole reply, from sending the prompt to its end, so it is never shorter than the first-token time beside it. The
// turn's fold head counts from the first block instead (`clockStart`).
export function turnDuration(turn: AgentTurn): string | undefined {
  if (turn.startedAt === undefined || turn.endedAt === undefined) return undefined;
  return tileDuration(turn.endedAt - turn.startedAt);
}

// Time from sending the prompt to the first streamed block (TTFT). Only live-streamed turns carry both timestamps;
// replayed / imported history has neither, and a failed turn that never streamed has no `respondedAt`.
export function turnTtft(turn: AgentTurn): string | undefined {
  if (turn.startedAt === undefined || turn.respondedAt === undefined || turn.respondedAt < turn.startedAt) return undefined;
  return tileDuration(turn.respondedAt - turn.startedAt);
}

// Total generated tokens for the turn: `output` already includes `reasoning` on OpenAI-style endpoints (`input + output === total`),
// while peers that report `thoughtTokens` separately have `reasoning > output` or `input + output + reasoning === total`.
function generatedTokens(u: TurnUsage | undefined): number | undefined {
  if (!u || u.output === undefined) return undefined;
  const r = u.reasoning ?? 0;
  if (r <= 0) return u.output;
  if (r > u.output) return u.output + r;
  if (u.total !== undefined && u.input !== undefined && Math.abs(u.input + u.output + r - u.total) < Math.abs(u.input + u.output - u.total)) {
    return u.output + r;
  }
  return u.output;
}

// Foreground tool execution time inside `[from, to]`, with overlapping parallel tool runs merged so concurrent calls
// are subtracted once rather than per call.
function foregroundToolMs(turn: AgentTurn, from: number, to: number): number {
  const spans: [number, number][] = [];
  for (const b of turn.blocks) {
    if (b.type !== 'tool_call' || b.background || b.startedAt === undefined || b.endedAt === undefined) continue;
    const s = Math.max(from, b.startedAt);
    const e = Math.min(to, b.endedAt);
    if (e > s) spans.push([s, e]);
  }
  if (spans.length === 0) return 0;
  spans.sort((a, b) => a[0] - b[0]);
  let total = 0;
  let [curS, curE] = spans[0]!;
  for (let i = 1; i < spans.length; i++) {
    const [s, e] = spans[i]!;
    if (s <= curE) curE = Math.max(curE, e);
    else { total += curE - curS; curS = s; curE = e; }
  }
  return total + (curE - curS);
}

// End of the last foreground tool run inside `[from, to]`, or undefined when none ran there.
function lastForegroundToolEnd(turn: AgentTurn, from: number, to: number): number | undefined {
  let last: number | undefined;
  for (const b of turn.blocks) {
    if (b.type !== 'tool_call' || b.background || b.startedAt === undefined || b.endedAt === undefined) continue;
    const e = Math.min(to, b.endedAt);
    if (e > from && (last === undefined || e > last)) last = e;
  }
  return last;
}

// Whether the tally covers only the turn's last model call rather than the whole turn. Devin's prompt usage is the last
// request's own (its input matches the end-of-turn context exactly, output is just the final reply), while a per-turn
// tally over several calls re-counts the context once per call and lands far above it. A peer's explicit
// `modelCalls === 1` settles it either way.
const SINGLE_CALL_TOLERANCE = 0.02;

function tallyIsLastCall(u: TurnUsage): boolean {
  if (u.modelCalls !== undefined) return u.modelCalls === 1;
  if (!u.context || u.context.used <= 0 || u.input === undefined || u.output === undefined) return false;
  const total = u.total ?? u.input + u.output;
  return Math.abs(total - u.context.used) <= u.context.used * SINGLE_CALL_TOLERANCE;
}

// Output speed. An agent that times its own streaming (`usage.decodeMs`, the built-in agent) is taken at its word, one
// first token per call left out. Otherwise the tokens are divided by the model's whole time: from the send
// (`startedAt`) to `endedAt` minus foreground tool execution and the engine's background waits (`idleMs`). The first
// block cannot open the window: Claude's thought summary lands only once the thinking is over, so its tokens would count
// without their time and a short reply would read twice as fast. Per-call prefill therefore reads it a little low. When
// the tally covers only the last model call, the window shrinks to that call: from the last foreground tool's end to
// `endedAt`. Omitted for turns that never streamed live, fewer than 5 tokens or a window under 200 ms.
const MIN_TPS_TOKENS = 5;
const MIN_WINDOW_MS = 200;

export function turnOutputTps(turn: AgentTurn): number | undefined {
  const tokens = generatedTokens(turn.usage);
  if (tokens === undefined || tokens < MIN_TPS_TOKENS) return undefined;
  const usage = turn.usage!;
  if (usage.decodeMs !== undefined) {
    if (usage.decodeMs < MIN_WINDOW_MS) return undefined;
    const tps = Math.round(((tokens - (usage.modelCalls ?? 1)) * 1000) / usage.decodeMs);
    return tps > 0 ? tps : undefined;
  }
  if (turn.startedAt === undefined || turn.respondedAt === undefined || turn.endedAt === undefined) return undefined;
  const lastToolEnd = tallyIsLastCall(usage) ? lastForegroundToolEnd(turn, turn.startedAt, turn.endedAt) : undefined;
  const activeMs = lastToolEnd !== undefined
    ? turn.endedAt - lastToolEnd
    : turn.endedAt - turn.startedAt - foregroundToolMs(turn, turn.startedAt, turn.endedAt) - (turn.idleMs ?? 0);
  if (activeMs < MIN_WINDOW_MS) return undefined;
  const tps = Math.round((tokens * 1000) / activeMs);
  return tps > 0 ? tps : undefined;
}

// The fork menu's agents: the ones the plus menu offers, in its order, with the session's own agent first (forking
// onto it is the plain fork). An agent the list no longer has (switched off or uninstalled since) is still offered first
export function forkTargets(agents: AgentInfo[], current: AgentId): AgentInfo[] {
  const open = launchable(agents);
  const own = open.find(a => a.id === current) ?? agents.find(a => a.id === current);
  return own ? [own, ...open.filter(a => a.id !== current)] : open;
}

export interface ShareMeta {
  sessionTitle: string;
  agentId: AgentId;
  agentName: string;
  model?: string;
  brand?: string;
}

// Metadata for the screenshot watermark footer: session title and the model family + vendor mark resolved from the turn's
// captured settings (with learned model shapes) or the live session controls
export function turnShareMeta(opts: {
  sessionTitle: string;
  agent: Pick<AgentInfo, 'id' | 'name'>;
  controls: SessionControls;
  usage?: TurnUsage;
  settings?: TurnSettings;
  shapes?: ModelShapes;
}): ShareMeta {
  const { sessionTitle, agent, controls, usage, settings, shapes } = opts;
  const resolved = openTurnControls(controls, settings, shapes);
  const modelControl = resolved.options.find(isModelControl);
  const modelId = usage?.model ?? (modelControl ? (settings?.config[modelControl.id] ?? modelControl.value) : undefined);
  // The reported id may spell the option differently (`fable[1m]` for the offered `fable`): match it like the chip does
  const optionId = modelControl ? offeredModel(modelControl, modelId) : undefined;
  const option = optionId ? modelControl?.options.find(o => o.id === optionId) : undefined;

  let model: string | undefined;
  let brand: string | undefined;

  if (option) {
    const parsed = parseModelName(option.name);
    model = parsed.family === FUSION ? option.name : parsed.family;
    brand = optionBrand(option, agent.id);
  } else if (modelId) {
    model = modelId;
    brand = modelBrand(modelId, undefined, agent.id);
  }

  return {
    sessionTitle,
    agentId: agent.id,
    agentName: agent.name,
    ...(model ? { model } : {}),
    ...(brand ? { brand } : {}),
  };
}
