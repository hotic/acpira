import { presentCommand } from '@acpira/shared/commandPresentation';
import type { Locale } from '@acpira/shared/i18n/core';
import type { SlashCommand } from '@acpira/shared/transcript';

// Pure helpers behind the / command completion (Slash.tsx renders them; a lowercase `slash.ts` would clash with it on a case-insensitive disk); kept DOM-free so the host tsconfig can type-check their tests

// Some adapters expose the goal extension without listing /goal. Its set action takes the same prompt.
export function composerCommands(commands: SlashCommand[] | undefined, canSetGoal: boolean): SlashCommand[] | undefined {
  if (!canSetGoal || commands?.some(c => c.name === 'goal')) return commands;
  return [...(commands ?? []), { name: 'goal', description: '' }];
}

// Only an agent command can qualify the whole draft. A plugin with the same spelling owns its own arguments.
export type PromptCommand = 'goal' | 'swarm';
export function promptCommand(c: SlashCommand): PromptCommand | undefined {
  return !c.plugin && (c.name === 'goal' || c.name === 'swarm') ? c.name : undefined;
}

// What may sit right before an `@` / `/` sigil for it to count: whitespace, or CJK text and its full-width punctuation,
// which Chinese / Japanese / Korean prose writes without spaces (`问问@GPT`, `然后/review`), so a sigil typed into the
// middle of an existing sentence still opens its list. Latin letters, digits and ASCII punctuation keep `a@b.com`,
// `a/b` and `https://` plain. Rust `skills::sigil_lead` in the built-in agent uses the same ranges
const LEAD_CLASS = String.raw`[\s\u1100-\u11ff\u2e80-\u2fdf\u3000-\u30ff\u3130-\u318f\u31f0-\u31ff\u3400-\u4dbf\u4e00-\u9fff\uac00-\ud7af\uf900-\ufaff\uff00-\uffef\u{20000}-\u{323af}]`;
// `(^|lead)`, captured so a match can tell where its sigil starts
export const SIGIL_LEAD = `(^|${LEAD_CLASS})`;
const LEAD_BEFORE = new RegExp(`${LEAD_CLASS}$`, 'u');

// Whether a sigil at `index` in `text` counts: at the start, or after a character `SIGIL_LEAD` accepts
export function sigilLeads(text: string, index: number): boolean {
  return index === 0 || LEAD_BEFORE.test(text.slice(Math.max(0, index - 2), index));
}

// A / command token under the caret: the `/` sits at the start, after whitespace or after CJK text (`SIGIL_LEAD`), and the
// query runs up to the caret without whitespace (the same shape as the `@` mention). `query` is what has been typed after
// the slash, `start` the index of the `/`. A `/` inside a Latin word (`a/b`, `https://`) is plain text
export interface SlashSpan {
  start: number;
  query: string;
}

const SLASH_TOKEN = new RegExp(String.raw`${SIGIL_LEAD}\/(\S*)$`, 'u');

export function commandAt(text: string, caret: number): SlashSpan | undefined {
  const m = SLASH_TOKEN.exec(text.slice(0, caret));
  return m ? { start: caret - m[2]!.length - 1, query: m[2]! } : undefined;
}

// An @ token under the caret: where it starts in the text and what has been typed after it
export interface MentionSpan {
  start: number;
  query: string;
}

// The @ needs the same lead as a `/` (`SIGIL_LEAD`); anything else is a plain @ (emails, decorators). The query runs up to
// the caret without whitespace or sentence punctuation: Chinese prose has no spaces, so `只需要@一个小组就行了，对吧` would
// otherwise stay one open query to the end of the message
const MENTION_TOKEN = new RegExp(String.raw`${SIGIL_LEAD}@([^\s@，。！？；：、…]*)$`, 'u');

export function mentionAt(text: string, caret: number): MentionSpan | undefined {
  const m = MENTION_TOKEN.exec(text.slice(0, caret));
  return m ? { start: caret - m[2]!.length - 1, query: m[2]! } : undefined;
}

// The prompt after picking `name` for the span under the caret: the token becomes `/name ` (whatever follows the caret inside
// it goes too) and the text after it is kept as the arguments
export function completeCommand(text: string, span: SlashSpan, caret: number, name: string): { text: string; caret: number } {
  const head = `${text.slice(0, span.start)}/${name} `;
  return { text: head + text.slice(caret).replace(/^\S*/, '').trimStart(), caret: head.length };
}

// Picking a mode or a prompt command consumes only the token under the caret. Keep both sides of the draft,
// including line breaks and indentation after it.
export function removeCommand(text: string, span: SlashSpan, caret: number): string {
  const head = text.slice(0, span.start);
  const tail = text.slice(caret).replace(/^\S*/, '');
  return head + (!head || /\s$/.test(head) ? tail.replace(/^ /, '') : tail);
}

// Commands matching the typed query, best tier first: the name starts with it, the name without its CLI's skill prefix does (`git` finds
// Codex's `$git-commit`), the name contains it, only a description word starts with it. Each tier keeps the agent's order. Case-insensitive so `/Comp` still finds `compact`. Descriptions match by word start, not substring, so a path typed at the
// start of a prompt (`/tmp/…`) does not keep hitting the middle of unrelated words
export function matchCommands(commands: readonly SlashCommand[], query: string, locale: Locale = 'en'): SlashCommand[] {
  const q = query.toLowerCase();
  if (!q) return mergeSkillCopies([...commands]);
  const wordStart = (s: string) => s.toLowerCase().split(/[^\p{L}\p{N}]+/u).some(w => w.startsWith(q));
  const tiers: SlashCommand[][] = [[], [], [], []];
  for (const c of commands) {
    const name = c.name.toLowerCase();
    if (name.startsWith(q)) tiers[0]!.push(c);
    else if (name.replace(SKILL_SPELLING, '').startsWith(q)) tiers[1]!.push(c);
    else if (name.includes(q)) tiers[2]!.push(c);
    else if (wordStart(c.description) || wordStart(presentCommand(c, locale).description)) tiers[3]!.push(c);
  }
  return mergeSkillCopies(tiers.flat());
}

// Devin lists a skill found in both `~/.agents/skills` and `~/.claude/skills` twice (`agents:dig`, `claude:dig`). The list keeps
// the first copy in ranking order, so `/claude:` still surfaces the claude copies; the picked name is sent verbatim
const SKILL_SCOPE = /^(?:agents|claude):/;

// A skill's command under each CLI's spelling (Codex `$dig`, Kimi `skill:dig`, Devin `agents:dig` / `claude:dig`) → its
// description, for the rows that load a skill by its bare name; the / list ranks by the bare name too
const SKILL_SPELLING = /^(?:\$|skill:|agents:|claude:)/;

export function skillDescriptions(commands: readonly SlashCommand[] | undefined): (name: string) => string | undefined {
  const byName = new Map<string, string>();
  for (const c of commands ?? []) {
    const name = c.name.replace(SKILL_SPELLING, '');
    if (c.description && !byName.has(name)) byName.set(name, c.description);
  }
  return name => byName.get(name);
}

function mergeSkillCopies(commands: SlashCommand[]): SlashCommand[] {
  const seen = new Set<string>();
  return commands.filter(c => {
    if (!SKILL_SCOPE.test(c.name)) return true;
    const base = c.name.replace(SKILL_SCOPE, '');
    return !seen.has(base) && !!seen.add(base);
  });
}

// The command the prompt names when its last token is `/name` (optionally followed by whitespace), wherever that token sits,
// for showing its input hint while the arguments are still empty. Anything typed after the name means the user is past the hint
export function commandHint(commands: readonly SlashCommand[], text: string, locale: Locale = 'en'): string | undefined {
  const m = /(^|\s)\/(\S+)\s*$/.exec(text);
  const command = m ? commands.find(c => c.name === m[2]) : undefined;
  return command ? presentCommand(command, locale).input?.hint : undefined;
}

export interface CommandMark {
  start: number;
  name: string;
  // `@` marks a summoned subagent persona (`@name`); absent means a `/name` command
  sigil?: '@';
}

// Every token in the text that names an advertised command, for the composer mirror to paint: `/` at the start or after
// whitespace / CJK text (`SIGIL_LEAD`), the name running to whitespace or the end — the same boundary rules as `commandName`,
// so `a/b`, `/tmp/x` and partial names stay plain. A Codex skill also counts under the `$` older messages spell it with (`/$dig`). A mid-sentence command gets the same pill as a leading one, like Cursor's composer
const COMMAND_TOKEN = new RegExp(String.raw`${SIGIL_LEAD}\/(\$?[\p{L}\p{N}][\p{L}\p{N}_.:-]*)(?=\s|$)`, 'gu');

export function commandMarks(commands: readonly SlashCommand[], text: string): CommandMark[] {
  if (!commands.length || !text.includes('/')) return [];
  const marks: CommandMark[] = [];
  for (const m of text.matchAll(COMMAND_TOKEN))
    if (commands.some(c => c.name === m[2] || `$${c.name}` === m[2])) marks.push({ start: m.index + m[1]!.length, name: m[2]! });
  return marks;
}

// Characters that may continue a name, so `@code` inside `@code-review` or `@a/b` never counts as a summon of `code` / `a`
const NAME_TAIL = /[\p{L}\p{N}_.:/@-]/u;

// Every `@name` token naming a persona the ask_agent tool can summon (settings → Subagents), painted like a command. The `@`
// sits at the start or after whitespace / CJK text, like the mention list's trigger; the name must match exactly and end at
// whitespace, the end or punctuation, so `@审查，` lights up while `@审查员` (a different name) does not. Persona names may contain
// spaces, so the names are tried longest first instead of tokenising the text
export function summonMarks(names: readonly string[], text: string): CommandMark[] {
  if (!names.length || !text.includes('@')) return [];
  const sorted = [...new Set(names)].filter(Boolean).sort((a, b) => b.length - a.length);
  const marks: CommandMark[] = [];
  for (let i = text.indexOf('@'); i >= 0; i = text.indexOf('@', i + 1)) {
    if (!sigilLeads(text, i)) continue;
    const name = sorted.find(n => text.startsWith(n, i + 1) && !NAME_TAIL.test(text[i + 1 + n.length] ?? ''));
    if (name) { marks.push({ start: i, name, sigil: '@' }); i += name.length; }
  }
  return marks;
}

// The composer mirror's and the sent message's marks: commands and summons together, in text order
export function promptMarks(commands: readonly SlashCommand[], summons: readonly string[], text: string): CommandMark[] {
  const summoned = summonMarks(summons, text);
  const commanded = commandMarks(commands, text);
  if (!summoned.length) return commanded;
  // A summon owns its whole span; a `/name` inside a persona name (`@a /b` named "a /b") is not painted twice
  const free = commanded.filter(c => !summoned.some(s => c.start > s.start && c.start <= s.start + s.name.length));
  return [...summoned, ...free].sort((a, b) => a.start - b.start);
}

// How far a mark's pill may reach past its text on each side, as a CSS length for `--mark-room` (`.prompt-mark`).
// The pill's background overhangs by margin / padding that cancel out, so the composer mirror keeps every glyph where the
// textarea has it; that overhang must fit in the whitespace beside the mark or the pill touches its neighbour (one space
// is narrower than two full overhangs). Each side's room is the whitespace run there (`--mark-space` per character) minus
// `--mark-clear`, halved when another mark shares it; a text edge or a line break leaves the full `--mark-overhang`.
// The pill keeps the smaller side on both, so a run of marks reads as even pills with even gaps.
// Undefined when neither side is limited.
export function markRoom(text: string, marks: readonly CommandMark[], i: number): string | undefined {
  const m = marks[i]!;
  const end = m.start + m.name.length + 1;
  const prev = marks[i - 1];
  const next = marks[i + 1];
  const sides = [
    side(text.slice(prev ? prev.start + prev.name.length + 1 : 0, m.start), 'before', !!prev),
    side(text.slice(end, next ? next.start : text.length), 'after', !!next),
  ].filter((x): x is string => x !== undefined);
  return sides.length ? `min(var(--mark-overhang), ${sides.join(', ')})` : undefined;
}

// One side's room: the whitespace touching the mark in `gap` (the text up to the neighbouring mark or the text's edge)
function side(gap: string, at: 'before' | 'after', markBeyond: boolean): string | undefined {
  const run = (at === 'before' ? /[^\S\n]*$/ : /^[^\S\n]*/).exec(gap)![0];
  const edge = gap.length === run.length && !markBeyond;
  // The text's edge or a line break beyond the whitespace: nothing to touch on this line
  const broken = at === 'before' ? gap[gap.length - run.length - 1] === '\n' : gap[run.length] === '\n';
  if (edge || broken) return undefined;
  const shared = markBeyond && gap.length === run.length;
  const room = `${run.length} * var(--mark-space) - var(--mark-clear)`;
  return shared ? `calc((${room}) / 2)` : `calc(${room})`;
}
