import type { AgentBlock, AgentTurn, SessionSummary, SessionView, Turn } from './transcript';

// The changes since the session view a page was sent last (mirror of rust/crates/acpira-shared/src/session_patch.rs). The
// page keeps turns[0..keep) of the view at rev `base` and takes `turns` after them; with keepBlocks, turns[0] is the head of
// turn `keep` (its blocks empty) and that turn's blocks are the first keepBlocks of the base turn followed by `blocks`.
// The text delta fields modify the last kept block, which must be text. `view` is the whole view apart from its turns.
export interface SessionPatch {
  id: string;
  base: number;
  view: SessionView;
  keep: number;
  turns: Turn[];
  keepBlocks?: number;
  blocks?: AgentBlock[];
  textAppend?: string;
  // True starts streaming, false removes the field, and 'sealed' sets it to explicit false.
  textStreaming?: boolean | 'sealed';
  // Only stamps a missing endedAt; a rewrite or removal uses a replacement block.
  textEndedAt?: number;
}

// The changes since the observed subagent transcript sent last (rust/crates/acpira-shared/src/subagent_patch.rs).
// Shares the turn/block/text-delta rules with SessionPatch; when the page does not hold `base`, it re-sends `observeSubagent`.
export interface SubagentPatch {
  sessionId: string;
  subagentId: string;
  base: number;
  rev: number;
  running: boolean;
  keep: number;
  turns: Turn[];
  keepBlocks?: number;
  blocks?: AgentBlock[];
  textAppend?: string;
  textStreaming?: boolean | 'sealed';
  textEndedAt?: number;
}

export interface SubagentTranscriptState {
  rev: number;
  running: boolean;
  turns: Turn[];
}

type TextDelta = Pick<SessionPatch, 'textAppend' | 'textStreaming' | 'textEndedAt'>;
type TurnTailPatch = Pick<SessionPatch, 'keep' | 'turns' | 'keepBlocks' | 'blocks' | 'textAppend' | 'textStreaming' | 'textEndedAt'>;

export function hasTextDelta({ textAppend, textStreaming, textEndedAt }: TextDelta): boolean {
  return textAppend !== undefined || textStreaming !== undefined || textEndedAt !== undefined;
}

function applyBlockTail(base: AgentBlock[], keep: number, p: TurnTailPatch): AgentBlock[] | undefined {
  const { blocks: extra, textAppend, textStreaming, textEndedAt } = p;
  if (!Number.isSafeInteger(keep) || keep < 0 || base.length < keep) return undefined;
  const extraLen = extra?.length ?? 0;
  const blocks = new Array<AgentBlock>(keep + extraLen);
  for (let i = 0; i < keep; i++) blocks[i] = base[i]!;
  if (hasTextDelta(p)) {
    const prev = base[keep - 1];
    if (keep === 0 || prev?.type !== 'text' || (textAppend !== undefined && typeof textAppend !== 'string') ||
      (textStreaming !== undefined && typeof textStreaming !== 'boolean' && textStreaming !== 'sealed') ||
      (textEndedAt !== undefined && (prev.endedAt !== undefined || !Number.isSafeInteger(textEndedAt)))) return undefined;
    const next = { ...prev };
    if (textAppend !== undefined) next.markdown += textAppend;
    if (textStreaming === true) next.streaming = true;
    else if (textStreaming === false) delete next.streaming;
    else if (textStreaming === 'sealed') next.streaming = false;
    if (textEndedAt !== undefined) next.endedAt = textEndedAt;
    blocks[keep - 1] = next;
  }
  for (let i = 0; i < extraLen; i++) blocks[keep + i] = extra![i]!;
  return blocks;
}

function applyTurnTail(currentTurns: readonly Turn[], p: TurnTailPatch): Turn[] | undefined {
  if (!Number.isSafeInteger(p.keep) || p.keep < 0 || currentTurns.length < p.keep) return undefined;
  const tailLen = p.turns.length;
  let patchedHead: AgentTurn | undefined;
  if (p.keepBlocks !== undefined) {
    const base = currentTurns[p.keep];
    const head = p.turns[0];
    if (base?.role !== 'agent' || head?.role !== 'agent') return undefined;
    const blocks = applyBlockTail(base.blocks, p.keepBlocks, p);
    if (!blocks) return undefined;
    patchedHead = { ...head, blocks };
  } else if (hasTextDelta(p)) {
    return undefined;
  }
  const turns = new Array<Turn>(p.keep + tailLen);
  for (let i = 0; i < p.keep; i++) turns[i] = currentTurns[i]!;
  if (patchedHead !== undefined) {
    turns[p.keep] = patchedHead;
    for (let i = 1; i < tailLen; i++) turns[p.keep + i] = p.turns[i]!;
  } else {
    for (let i = 0; i < tailLen; i++) turns[p.keep + i] = p.turns[i]!;
  }
  return turns;
}

// The view a patch leads to, or undefined when the page does not hold the view it was computed against
export function applySessionPatch(current: SessionView | undefined, p: SessionPatch): SessionView | undefined {
  if (!current || current.id !== p.id || current.rev !== p.base) return undefined;
  // Loading history moves the window without advancing rev. Patch indices are relative to that window.
  if (current.earlier?.turns !== p.view.earlier?.turns || current.earlier?.blocks !== p.view.earlier?.blocks) return undefined;
  const turns = applyTurnTail(current.turns, p);
  if (!turns) return undefined;
  // Same start, checked above: keep the held `earlier`, whose lead prompt only came with the window (ViewEarlier.prompt)
  return current.earlier ? { ...p.view, earlier: current.earlier, turns } : { ...p.view, turns };
}

// The subagent transcript a patch leads to, or undefined when the page does not hold `base`
export function applySubagentPatch(current: SubagentTranscriptState | undefined, p: SubagentPatch): SubagentTranscriptState | undefined {
  if (!current || current.rev !== p.base) return undefined;
  const turns = applyTurnTail(current.turns, p);
  if (!turns) return undefined;
  return { rev: p.rev, running: p.running, turns };
}

// The list patch fields from protocol.ts, which already depends on this module.
interface SessionsPatch {
  base: number;
  rev: number;
  size: number;
  runs: readonly ([number, number] | SessionSummary)[];
}

// List runs copy the held summaries by reference so unchanged rows can skip rendering.
export function applySessionsPatch(held: readonly SessionSummary[], rev: number, patch: SessionsPatch): { sessions: SessionSummary[]; rev: number } | undefined {
  if (rev !== patch.base || held.length !== patch.size) return undefined;
  const sessions: SessionSummary[] = [];
  for (const run of patch.runs) {
    if (Array.isArray(run)) {
      const [from, count] = run;
      const end = from + count;
      if (run.length !== 2 || !Number.isSafeInteger(from) || !Number.isSafeInteger(count) || from < 0 || count < 0 || end > held.length) return undefined;
      for (let i = from; i < end; i++) sessions.push(held[i]!);
    } else {
      sessions.push(run);
    }
  }
  return { sessions, rev: patch.rev };
}

function mergeTurnTails(a: TurnTailPatch, b: TurnTailPatch): TurnTailPatch | undefined {
  if ([a, b].some(p => hasTextDelta(p) && (p.keepBlocks === undefined || p.keepBlocks < 1))) return undefined;
  // b does not reach into what a changed: a's base view carries it
  if (b.keep < a.keep) return { keep: b.keep, turns: b.turns, keepBlocks: b.keepBlocks, blocks: b.blocks, textAppend: b.textAppend, textStreaming: b.textStreaming, textEndedAt: b.textEndedAt };
  const j = b.keep - a.keep;
  if (j === 0 && b.keepBlocks === undefined) return { keep: b.keep, turns: b.turns };
  if (j === 0 && a.keepBlocks !== undefined && b.keepBlocks !== undefined) {
    if (b.keepBlocks < a.keepBlocks) return { keep: b.keep, turns: b.turns, keepBlocks: b.keepBlocks, blocks: b.blocks, textAppend: b.textAppend, textStreaming: b.textStreaming, textEndedAt: b.textEndedAt };
    // Both target the same block, or b just retains a's text change while changing later blocks.
    if (b.keepBlocks === a.keepBlocks) {
      const textAppend = a.textAppend === undefined ? b.textAppend : a.textAppend + (b.textAppend ?? '');
      if (a.textEndedAt !== undefined && b.textEndedAt !== undefined) return undefined;
      return { keep: b.keep, turns: b.turns, keepBlocks: b.keepBlocks, blocks: b.blocks, textAppend, textStreaming: b.textStreaming ?? a.textStreaming, textEndedAt: b.textEndedAt ?? a.textEndedAt };
    }
    // b's kept tail comes from blocks a supplied, so apply its text change to that tail directly.
    const blocks = applyBlockTail(a.blocks ?? [], b.keepBlocks - a.keepBlocks, b);
    if (!blocks) return undefined;
    return { keep: b.keep, turns: b.turns, keepBlocks: a.keepBlocks, blocks, textAppend: a.textAppend, textStreaming: a.textStreaming, textEndedAt: a.textEndedAt };
  }
  // b keeps some of a's turns, or patches a turn that a supplied whole.
  if (a.turns.length < j) return undefined;
  let turns = b.turns;
  if (b.keepBlocks !== undefined) {
    const from = a.turns[j];
    const head = b.turns[0];
    if (from?.role !== 'agent' || head?.role !== 'agent') return undefined;
    const blocks = applyBlockTail(from.blocks, b.keepBlocks, b);
    if (!blocks) return undefined;
    turns = [{ ...head, blocks }, ...b.turns.slice(1)];
  }
  return {
    keep: a.keep,
    turns: a.turns.slice(0, j).concat(turns),
    keepBlocks: a.keepBlocks,
    blocks: a.blocks,
    textAppend: a.textAppend,
    textStreaming: a.textStreaming,
    textEndedAt: a.textEndedAt,
  };
}

// One patch with the effect of `a` followed by `b` (b computed against the view a leads to), or undefined when they do not
// chain. Lets a queue that is behind hold one patch instead of a growing run of them
export function mergeSessionPatches(a: SessionPatch, b: SessionPatch): SessionPatch | undefined {
  if (a.id !== b.id || b.base !== a.view.rev) return undefined;
  const merged = mergeTurnTails(a, b);
  if (!merged) return undefined;
  return { id: b.id, base: a.base, view: b.view, ...merged };
}

export function mergeSubagentPatches(a: SubagentPatch, b: SubagentPatch): SubagentPatch | undefined {
  if (a.sessionId !== b.sessionId || a.subagentId !== b.subagentId || b.base !== a.rev) return undefined;
  const merged = mergeTurnTails(a, b);
  if (!merged) return undefined;
  return { sessionId: b.sessionId, subagentId: b.subagentId, base: a.base, rev: b.rev, running: b.running, ...merged };
}
