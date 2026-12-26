import type { AgentTurn, NoticeBlock } from '@acpira/shared/transcript';
import { translate, type Locale } from '@acpira/shared/i18n/core';

const NO_NOTICES: NoticeBlock[] = [];

// A turn that ended on its own session/prompt error (no AIR failure id behind it) already names the cause, and the
// Notice / Alert cards own the remedy. Error-severity notices on that turn are earlier symptoms of the same failure
// (claude-agent-acp: "The connection to Claude was lost." with `new_session`, then -32000 Authentication required),
// so they join the outcome row as detail lines instead of standing as separate warnings with remedies of their own
export function absorbedNotices(turn: AgentTurn): NoticeBlock[] {
  if (turn.stop !== 'error' || !turn.error || turn.error.failureId !== undefined || !Array.isArray(turn.blocks)) return NO_NOTICES;
  const found = turn.blocks.filter((b): b is NoticeBlock => b?.type === 'notice' && b.severity === 'error');
  return found.length ? found : NO_NOTICES;
}

// Copy / fork / stats only mean something for a turn that produced something beyond failure notices and goal milestones
export function hasTurnContent(turn: AgentTurn): boolean {
  return Array.isArray(turn.blocks) && turn.blocks.some(b => b && b.type !== 'notice' && b.type !== 'goal');
}

// The stats card follows the content, except for a stop pressed before anything streamed: that turn still took time
// and may have spent tokens or moved the context, so it keeps its card
export function hasTurnStats(turn: AgentTurn): boolean {
  if (hasTurnContent(turn)) return true;
  return turn.stop === 'cancelled' && ((turn.startedAt !== undefined && turn.endedAt !== undefined) || turn.usage !== undefined);
}

// Whether a settled, non-compacting agent turn renders its action row (TurnActions):
// either it carries stats/content, or a contentless error turn offers Fork when the shell wires one.
export function showsTurnActions(turn: AgentTurn, canFork: boolean): boolean {
  return hasTurnStats(turn) || (turn.stop === 'error' && canFork);
}

// Choosing a plan card's Revise ends the turn as cancelled on claude-agent-acp 0.93.0 ("No, keep planning"), with
// nothing else to show. The card already says the plan awaits changes, so that end reads as a normal one: no
// "stopped" row and no stop glyph on the fold head. A stop pressed by hand leaves the plan as it was, never rejected
export function revisedPlanEnd(turn: AgentTurn): boolean {
  return turn.stop === 'cancelled' && Array.isArray(turn.blocks) && turn.blocks.some(b => b?.type === 'plan_document' && b.status === 'rejected');
}

// An empty ACP completion is a receipt, not proof that a command took effect.
// Errors/cancellation always win; actual prose and tool results stand on their own.
export function turnOutcome(turn: AgentTurn, locale: Locale): string | undefined {
  const t = (key: Parameters<typeof translate>[1], params?: Parameters<typeof translate>[2]) => translate(locale, key, params);
  if (turn.observation === 'unknown') return t('observation.unknownTurn');
  switch (turn.stop) {
    case 'error': return t('turns.stop.error');
    case 'refusal': return t('turns.stop.refusal');
    case 'max_tokens': return t('turns.stop.maxTokens');
    case 'max_turn_requests': return t('turns.stop.maxTurns');
    case 'cancelled': return t('turns.stop.cancelled');
    default: {
      if (turn.stop !== 'end_turn' || turn.blocks.some(b => b.type !== 'text' || b.markdown.trim())) return undefined;
      if (!turn.command) return t('turns.stop.empty');
      const { mode, options } = turn.command;
      const changes = [mode ? t('turns.command.mode', { mode }) : '',
        ...(options ?? []).map(o => t('turns.command.option', o))].filter(Boolean);
      return changes.length ? changes.join(t('common.listSep')) : t('turns.command.empty');
    }
  }
}
