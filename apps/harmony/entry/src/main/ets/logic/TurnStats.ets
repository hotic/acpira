import { t } from '../store/L10n';
import { Block, TurnUsage, TurnX } from '../wire/Blocks';
import { ConfigControl, SessionControls, SessionOption, TurnSettings } from '../wire/Wire';
import { groupedNumber } from './Composing';
import { commandDuration, durationText, tp } from './Folding';
import { ModelCatalog } from './ModelCatalog';

// apps/ios Logic/TurnStats.swift (chat/turnActionHelpers.ts and TurnActions.tsx StatsCard): what a reply's statistics
// card lists, only the rows the peer reported: the timing tiles, the token lines, the context it left.

/**
 * modelLabel: the model that answered. The peer's own id when it reported one, else the selection captured on the
 * prompt, named through the model control's options as its family (effort, Thinking, Fast and 1M left out; a Fusion pair
 * keeps its whole name); an unknown id shows as is
 */
export function modelLabel(usage: TurnUsage | undefined, settings: TurnSettings | undefined, controls: SessionControls | undefined): string | undefined {
  const control = (controls?.options ?? []).find((c: ConfigControl) => c.category === 'model');
  const id: string | undefined = usage?.model ?? (control !== undefined ? settings?.config[control.id] : undefined);
  if (id === undefined) {
    return undefined;
  }
  const name = control?.options.find((o: SessionOption) => o.id === id)?.name;
  if (name === undefined) {
    return id;
  }
  const parsed = ModelCatalog.parse(name);
  return parsed.lead === undefined ? parsed.family : name;
}

/** A tile's time: tenths under ten seconds, then at most two units ("5m 35s", "1h 5m") */
function tileDuration(ms: number): string {
  return ms < 10_000 ? commandDuration(ms) : durationText(ms);
}

/**
 * turnDuration: the whole reply, from the prompt going out to its end, so it is never shorter than the first-token time
 * beside it (the fold head counts from the first block instead)
 */
export function turnDuration(turn: TurnX): string | undefined {
  if (turn.startedAt === undefined || turn.endedAt === undefined) {
    return undefined;
  }
  return tileDuration(turn.endedAt - turn.startedAt);
}

/** turnTtft: from the prompt going out to the first streamed block; imported history has neither stamp */
export function turnTtft(turn: TurnX): string | undefined {
  if (turn.startedAt === undefined || turn.respondedAt === undefined || turn.respondedAt < turn.startedAt) {
    return undefined;
  }
  return tileDuration(turn.respondedAt - turn.startedAt);
}

/**
 * The turn's generated tokens: `output` already holds `reasoning` on OpenAI-style peers (input + output = total), while
 * peers that count thoughts apart report reasoning above output, or input + output + reasoning = total
 */
function generatedTokens(u: TurnUsage): number | undefined {
  if (u.output === undefined) {
    return undefined;
  }
  const r = u.reasoning ?? 0;
  if (r <= 0) {
    return u.output;
  }
  if (r > u.output) {
    return u.output + r;
  }
  if (u.total !== undefined && u.input !== undefined &&
    Math.abs(u.input + u.output + r - u.total) < Math.abs(u.input + u.output - u.total)) {
    return u.output + r;
  }
  return u.output;
}

/** The foreground tool runs inside `[from, to]`, as spans; a background call runs beside the model, not instead of it */
function foregroundSpans(turn: TurnX, from: number, to: number): number[][] {
  const spans: number[][] = [];
  for (const b of (turn.blocks ?? []) as Block[]) {
    if (b.type !== 'tool_call' || b.background === true || b.startedAt === undefined || b.endedAt === undefined) {
      continue;
    }
    const start = Math.max(from, b.startedAt);
    const end = Math.min(to, b.endedAt);
    if (end > start) {
      spans.push([start, end]);
    }
  }
  return spans;
}

/** Foreground tool time inside the window, overlapping parallel calls merged so they count once */
function foregroundToolMs(turn: TurnX, from: number, to: number): number {
  const spans = foregroundSpans(turn, from, to).sort((a: number[], b: number[]) => a[0] - b[0]);
  let total = 0;
  let covered = from;
  for (const span of spans) {
    total += Math.max(0, span[1] - Math.max(covered, span[0]));
    covered = Math.max(covered, span[1]);
  }
  return total;
}

/**
 * tallyIsLastCall: the tally covers only the turn's last model call (Devin reports the last request's own usage: its
 * input + output matches the end-of-turn context), unless the peer said how many calls it counted
 */
function tallyIsLastCall(u: TurnUsage): boolean {
  if (u.modelCalls !== undefined) {
    return u.modelCalls === 1;
  }
  if (u.context === undefined || u.context.used <= 0 || u.input === undefined || u.output === undefined) {
    return false;
  }
  return Math.abs((u.total ?? u.input + u.output) - u.context.used) <= u.context.used * 0.02;
}

/**
 * turnOutputTps: output speed. An agent that timed its own streaming (`decodeMs`) is taken at its word, one first token
 * per call left out. Otherwise the tokens are divided by the model's whole time: from the prompt going out to the end,
 * foreground tool time and the engine's background waits (`idleMs`) taken out. The first block cannot open the window:
 * Claude's thought summary lands only once the thinking is over. A tally of the last call alone is timed from the last
 * foreground tool's end. Left out below 5 tokens or a 200 ms window
 */
export function turnOutputTps(turn: TurnX): number | undefined {
  const usage = turn.usage;
  const tokens = usage !== undefined ? generatedTokens(usage) : undefined;
  if (usage === undefined || tokens === undefined || tokens < 5) {
    return undefined;
  }
  let counted = tokens;
  let active = 0;
  if (usage.decodeMs !== undefined) {
    counted = tokens - (usage.modelCalls ?? 1);
    active = usage.decodeMs;
  } else {
    if (turn.startedAt === undefined || turn.respondedAt === undefined || turn.endedAt === undefined) {
      return undefined;
    }
    const ended: number = turn.endedAt;
    const ends = tallyIsLastCall(usage) ? foregroundSpans(turn, turn.startedAt, ended).map((s: number[]) => s[1]) : [];
    active = ends.length > 0 ? ended - Math.max(...ends)
      : ended - turn.startedAt - foregroundToolMs(turn, turn.startedAt, ended) - (turn.idleMs ?? 0);
  }
  if (active < 200) {
    return undefined;
  }
  const tps = Math.round(counted * 1000 / active);
  return tps > 0 ? tps : undefined;
}

/** One timing tile (duration, first token, output speed) or one token line; `chip` is the share riding beside the value */
export class StatLine {
  label: string = '';
  value: string = '';
  chip: string = '';

  constructor(label: string, value: string, chip: string = '') {
    this.label = label;
    this.value = value;
    this.chip = chip;
  }
}

/** The context the turn left: its share as the chip, then used over size */
export class StatContext {
  share: string = '';
  used: string = '';
  size: string = '';
}

/**
 * What the card shows, only what the peer reported: the timing tiles, the token lines with the cache share as a chip on
 * the input line, then the post-turn context
 */
export class TurnStatsContent {
  tiles: StatLine[] = [];
  tokens: StatLine[] = [];
  context: StatContext | undefined = undefined;

  get empty(): boolean {
    return this.tiles.length === 0 && this.tokens.length === 0 && this.context === undefined;
  }
}

/** Floored, so a 99.6% hit never reads as a full 100% */
function share(part: number, whole: number): string {
  return `${Math.floor(part / whole * 100)}%`;
}

export function turnStatsContent(turn: TurnX): TurnStatsContent {
  const out = new TurnStatsContent();
  const duration = turnDuration(turn);
  if (duration !== undefined) {
    out.tiles.push(new StatLine(t('stats.duration'), duration));
  }
  const ttft = turnTtft(turn);
  if (ttft !== undefined) {
    out.tiles.push(new StatLine(t('stats.firstToken'), ttft));
  }
  const tps = turnOutputTps(turn);
  if (tps !== undefined) {
    out.tiles.push(new StatLine(t('stats.outputShort'), `${groupedNumber(tps)} tok/s`));
  }
  const u = turn.usage;
  if (u === undefined) {
    return out;
  }
  // A stopped turn whose counts are all zero reported nothing (claude-agent-acp answers a cancel with zeros)
  const counted = [u.input, u.output, u.cachedRead, u.cachedWrite, u.reasoning].some((n: number | undefined) => (n ?? 0) > 0);
  if (turn.stop !== 'cancelled' || counted) {
    // input / output whenever reported, 0 included; cache write / reasoning only above zero (Grok reports a 0 write on
    // every turn); the cache read is the input line's chip, not a line of its own
    if (u.input !== undefined) {
      const hit = u.input > 0 && (u.cachedRead ?? 0) > 0 ? tp('stats.cacheHit', 'pct', share(u.cachedRead ?? 0, u.input)) : '';
      out.tokens.push(new StatLine(t('stats.input'), groupedNumber(u.input), hit));
    }
    if ((u.cachedWrite ?? 0) > 0) {
      out.tokens.push(new StatLine(t('stats.cachedWrite'), groupedNumber(u.cachedWrite ?? 0)));
    }
    if (u.output !== undefined) {
      out.tokens.push(new StatLine(t('stats.output'), groupedNumber(u.output)));
    }
    if ((u.reasoning ?? 0) > 0) {
      out.tokens.push(new StatLine(t('stats.reasoning'), groupedNumber(u.reasoning ?? 0)));
    }
  }
  if (u.context !== undefined && u.context.size > 0) {
    const context = new StatContext();
    context.share = share(u.context.used, u.context.size);
    context.used = groupedNumber(u.context.used);
    context.size = groupedNumber(u.context.size);
    out.context = context;
  }
  return out;
}

/** A run of a tile's figure: the digits large, the unit words between them small ("2 分钟 24 秒", "33 tok/s") */
export class FigureRun {
  text: string = '';
  digits: boolean = false;

  constructor(text: string, digits: boolean) {
    this.text = text;
    this.digits = digits;
  }
}

export function figureRuns(text: string): FigureRun[] {
  return text.split(/(\d(?:[\d.,]*\d)?)/).filter((s: string) => s.length > 0)
    .map((s: string) => new FigureRun(s, /^\d/.test(s)));
}
