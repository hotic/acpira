import { useMemo } from 'react';
import type { AgentBlock, AgentTurn, PermissionBlock, PlanDocumentBlock } from '@acpira/shared/transcript';
import { useStableList } from '../ui/useStableList';
import { dockPlan } from '../chat/dockPlan';
import { heldPrompt } from '../chat/heldPrompt';
import type { ShellProps } from './ShellProps';

interface TurnExtras {
  blocks: AgentBlock[];
  length: number;
  permissions: PermissionBlock[];
  plans: PlanDocumentBlock[];
  steers: string[];
}

// Per-turn cache keyed by immutable AgentTurn reference so streaming only scans the active turn's blocks.
const turnExtrasCache = new WeakMap<AgentTurn, TurnExtras>();

function turnExtras(turn: AgentTurn): TurnExtras {
  const cached = turnExtrasCache.get(turn);
  if (cached && cached.blocks === turn.blocks && cached.length === turn.blocks.length) return cached;
  const permissions: PermissionBlock[] = [];
  const plans: PlanDocumentBlock[] = [];
  const steers: string[] = [];
  for (const b of turn.blocks) {
    if (b.type === 'permission') permissions.push(b);
    else if (b.type === 'plan_document') plans.push(b);
    else if (b.type === 'steer' && b.text.trim()) steers.push(b.text);
  }
  const entry: TurnExtras = { blocks: turn.blocks, length: turn.blocks.length, permissions, plans, steers };
  turnExtrasCache.set(turn, entry);
  return entry;
}

type TranscriptProps = Pick<ShellProps, 'turns' | 'running' | 'status' | 'queued'>;

// What the shell reads off the transcript besides the thread's own rows.
export function useShellTranscript(p: TranscriptProps) {
  // A prompt the session itself holds back (starting, replaying remembered controls) shows as sent, not as a queued row
  const held = useMemo(() => heldPrompt(p.turns, p.running, p.status, p.queued), [p.turns, p.running, p.status, p.queued]);
  const recalledPrompts = useStableList(useMemo(() => {
    const entries: string[] = [];
    for (const turn of p.turns) {
      if (turn.role === 'user') {
        if (!turn.auto && !turn.planId && turn.text.trim()) entries.push(turn.text);
      } else {
        const { steers } = turnExtras(turn);
        for (let i = 0; i < steers.length; i++) entries.push(steers[i]!);
      }
    }
    if (p.queued) {
      for (const prompt of p.queued) if (prompt.text.trim()) entries.push(prompt.text);
    }
    return entries;
  }, [p.turns, p.queued]));
  const dockEntries = useMemo(() => dockPlan(p.turns, p.running), [p.turns, p.running]);
  // Context values above the transcript must not change on every stream push: React walks the whole memoized tree for consumers each time
  const permissions = useStableList(useMemo(() => {
    const out: PermissionBlock[] = [];
    for (const turn of p.turns) {
      if (turn.role !== 'agent') continue;
      const list = turnExtras(turn).permissions;
      for (let i = 0; i < list.length; i++) out.push(list[i]!);
    }
    return out;
  }, [p.turns]));
  const plans = useStableList(useMemo(() => {
    const out: PlanDocumentBlock[] = [];
    for (const turn of p.turns) {
      if (turn.role !== 'agent') continue;
      const list = turnExtras(turn).plans;
      for (let i = 0; i < list.length; i++) out.push(list[i]!);
    }
    return out;
  }, [p.turns]));
  return { held, recalledPrompts, dockEntries, permissions, plans };
}
