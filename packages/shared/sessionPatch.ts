import type { AgentBlock, AgentTurn, SessionSummary, SessionView, Turn } from './transcript';

// The changes since the session view a page was sent last (mirror of rust/crates/acpira-shared/src/session_patch.rs). The
// page keeps turns[0..keep) of the view at rev `base` and takes `turns` after them; with keepBlocks, turns[0] is the head of
// turn `keep` (its blocks empty) and that turn's blocks are the first keepBlocks of the base turn followed by `blocks`.
// `view` is the whole view apart from its turns
export interface SessionPatch {
  id: string;
  base: number;
  view: SessionView;
  keep: number;
  turns: Turn[];
  keepBlocks?: number;
  blocks?: AgentBlock[];
}

// The view a patch leads to, or undefined when the page does not hold the view it was computed against
export function applySessionPatch(current: SessionView | undefined, p: SessionPatch): SessionView | undefined {
  if (!current || current.id !== p.id || current.rev !== p.base || current.turns.length < p.keep) return undefined;
  // Loading history moves the window without advancing rev. Patch indices are relative to that window.
  if (current.earlier?.turns !== p.view.earlier?.turns || current.earlier?.blocks !== p.view.earlier?.blocks) return undefined;
  const tailLen = p.turns.length;
  let patchedHead: AgentTurn | undefined;
  if (p.keepBlocks !== undefined) {
    const base = current.turns[p.keep];
    const head = p.turns[0];
    if (base?.role !== 'agent' || head?.role !== 'agent' || base.blocks.length < p.keepBlocks) return undefined;
    const extra = p.blocks;
    const extraLen = extra ? extra.length : 0;
    const blocks = new Array<AgentBlock>(p.keepBlocks + extraLen);
    for (let i = 0; i < p.keepBlocks; i++) blocks[i] = base.blocks[i]!;
    for (let i = 0; i < extraLen; i++) blocks[p.keepBlocks + i] = extra![i]!;
    patchedHead = { ...head, blocks };
  }
  const turns = new Array<Turn>(p.keep + tailLen);
  for (let i = 0; i < p.keep; i++) turns[i] = current.turns[i]!;
  if (patchedHead !== undefined) {
    turns[p.keep] = patchedHead;
    for (let i = 1; i < tailLen; i++) turns[p.keep + i] = p.turns[i]!;
  } else {
    for (let i = 0; i < tailLen; i++) turns[p.keep + i] = p.turns[i]!;
  }
  return { ...p.view, turns };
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

// One patch with the effect of `a` followed by `b` (b computed against the view a leads to), or undefined when they do not
// chain. Lets a queue that is behind hold one patch instead of a growing run of them
export function mergeSessionPatches(a: SessionPatch, b: SessionPatch): SessionPatch | undefined {
  if (a.id !== b.id || b.base !== a.view.rev) return undefined;
  // b does not reach into what a changed: a's base view carries it
  if (b.keep < a.keep) return { ...b, base: a.base };
  if (b.keep === a.keep) {
    if (b.keepBlocks === undefined) return { ...b, base: a.base };
    const head = a.turns[0];
    if (head?.role !== 'agent') return undefined;
    // a sent turn `keep` whole: b's kept blocks are a's
    if (a.keepBlocks === undefined) {
      if (head.blocks.length < b.keepBlocks) return undefined;
      return { ...b, base: a.base, keepBlocks: undefined, blocks: undefined, turns: [{ ...b.turns[0] as AgentTurn, blocks: head.blocks.slice(0, b.keepBlocks).concat(b.blocks ?? []) }, ...b.turns.slice(1)] };
    }
    // both kept blocks of the base turn: the shorter run is what the base still has to supply
    if (b.keepBlocks <= a.keepBlocks) return { ...b, base: a.base };
    const extra = b.keepBlocks - a.keepBlocks;
    if ((a.blocks ?? []).length < extra) return undefined;
    return { ...b, base: a.base, keepBlocks: a.keepBlocks, blocks: (a.blocks ?? []).slice(0, extra).concat(b.blocks ?? []) };
  }
  // b keeps some of a's turns: those come from a's tail, whose first entry may still lean on the base view
  const j = b.keep - a.keep;
  if (a.turns.length < j) return undefined;
  let turns = b.turns;
  if (b.keepBlocks !== undefined) {
    const from = a.turns[j];
    const head = b.turns[0];
    if (from?.role !== 'agent' || head?.role !== 'agent' || from.blocks.length < b.keepBlocks) return undefined;
    turns = [{ ...head, blocks: from.blocks.slice(0, b.keepBlocks).concat(b.blocks ?? []) }, ...b.turns.slice(1)];
  }
  return { id: b.id, base: a.base, view: b.view, keep: a.keep, turns: a.turns.slice(0, j).concat(turns), keepBlocks: a.keepBlocks, blocks: a.blocks };
}
