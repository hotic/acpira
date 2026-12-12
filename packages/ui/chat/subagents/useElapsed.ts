import type { SubagentSummary } from '@acpira/shared/subagents';
import { t } from '../../i18n';
import { useLiveClock } from '../TurnClock';
import { elapsedText } from './subagentState';

// Host timestamps survive remounts; only an actively running child needs a local tick, same cadence as useToolSeconds
export function useElapsed(node: SubagentSummary): string {
  const live = node.state === 'running' && !node.idle && node.endedAt === undefined;
  const now = useLiveClock(live ? node.announcedAt : undefined, node.id);
  return elapsedText(node, now, t);
}
