import type { AgentBlock, AgentTurn, PlanEntry, Turn } from '@acpira/shared/transcript';
import { toolTodoEntries } from '@acpira/shared/todoTools';

interface TurnPlanSummary {
  blocks: AgentBlock[];
  length: number;
  entries?: PlanEntry[];
  unbuiltPlanDoc: boolean;
}

// Per-turn cache keyed by immutable AgentTurn identity (with blocks/length guard against in-place test mutations).
const turnPlanCache = new WeakMap<AgentTurn, TurnPlanSummary>();

function isValidPlanEntry(entry: unknown): entry is PlanEntry {
  return !!entry && typeof entry === 'object'
    && typeof (entry as PlanEntry).status === 'string'
    && typeof (entry as PlanEntry).title === 'string';
}

// Keep the original array reference when every entry is valid (preserves memo stability);
// allocate a filtered copy only when malformed entries are present.
export function sanitizePlanEntries(raw: unknown): PlanEntry[] | undefined {
  if (!Array.isArray(raw)) return undefined;
  let allValid = true;
  for (let i = 0; i < raw.length; i++) {
    if (!isValidPlanEntry(raw[i])) {
      allValid = false;
      break;
    }
  }
  return allValid ? (raw as PlanEntry[]) : raw.filter(isValidPlanEntry);
}

function summarizeTurnPlan(turn: AgentTurn): TurnPlanSummary {
  const blocks = Array.isArray(turn.blocks) ? turn.blocks : [];
  const cached = turnPlanCache.get(turn);
  if (cached && cached.blocks === blocks && cached.length === blocks.length) return cached;
  let entries: PlanEntry[] | undefined;
  let todos: PlanEntry[] | undefined;
  let unbuiltPlanDoc = false;
  for (let j = blocks.length - 1; j >= 0; j--) {
    const b = blocks[j];
    if (!b) continue;
    if (!entries && b.type === 'plan') entries = sanitizePlanEntries(b.entries);
    else if (!entries && !todos && b.type === 'tool_call') todos = sanitizePlanEntries(toolTodoEntries(b));
    else if (!unbuiltPlanDoc && b.type === 'plan_document' && b.status !== 'approved' && b.status !== 'executing') unbuiltPlanDoc = true;
  }
  const summary: TurnPlanSummary = {
    blocks,
    length: blocks.length,
    entries: entries ?? todos,
    unbuiltPlanDoc,
  };
  turnPlanCache.set(turn, summary);
  return summary;
}

// Open entries stay in the dock across turns. A finished list stays only while
// its own turn is still running, so a later prompt does not resurrect it.
export function dockPlan(turns: Turn[], running: boolean): PlanEntry[] | undefined {
  const found = latestPlan(turns);
  if (!found) return undefined;
  // A list written while planning is part of the plan, not work under way: the dock waits until that turn's plan is
  // built (approved / executing), as Cursor's to-dos appear with Build. A drafted, pending or revised plan keeps it hidden
  const turn = turns[found.index];
  if (turn?.role !== 'agent' || summarizeTurnPlan(turn).unbuiltPlanDoc) return undefined;
  if (!Array.isArray(found.entries) || found.entries.length === 0) return undefined;
  if (found.entries.some(entry => entry.status !== 'completed')) return found.entries;
  // The session starts running while the next prompt is staged, before it replaces the settled tail.
  if (running && found.index === turns.length - 1 && !turn.stop && turn.endedAt === undefined) return found.entries;
  return undefined;
}

// The most recent list the agent reported: every update replaces the whole list, so only the newest turn's list
// matters. Agents report it as an ACP `plan` update, as a todo tool's result (the built-in agent, OpenCode), or both
// (Grok). A turn's `plan` block is updated in place and so always holds that turn's newest plan, wherever it sits
// among the rows; it wins over the turn's todo rows, which only stand in when the agent sends no plan at all.
export function latestPlan(turns: Turn[]): { entries: PlanEntry[]; index: number } | undefined {
  for (let i = turns.length - 1; i >= 0; i--) {
    const turn = turns[i];
    if (turn?.role !== 'agent') continue;
    const { entries } = summarizeTurnPlan(turn);
    if (entries) return { entries, index: i };
  }
  return undefined;
}
