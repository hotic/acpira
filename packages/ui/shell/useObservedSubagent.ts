import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { SubagentSummary } from '@acpira/shared/subagents';
import type { Turn } from '@acpira/shared/transcript';
import { receiptOnly } from '../chat/subagents/subagentState';
import type { ShellHandlers } from '../chat/shellHandlers';

export interface ChildTranscript {
  rev: number;
  running: boolean;
  turns: Turn[];
  catchingUp?: boolean;
}

// Keep the current view during a quick first read. A slow read still opens the inspector with its loading row.
const LOADING_DELAY_MS = 180;

export function useObservedSubagent(sessionId: string | undefined, node: SubagentSummary | undefined,
  transcript: ChildTranscript | undefined, { observeSubagent, unobserveSubagent }: ShellHandlers) {
  const id = node?.id;
  const request = useMemo(() => sessionId && id !== undefined ? { sessionId, id } : undefined, [sessionId, id]);
  useEffect(() => {
    if (!request || !observeSubagent) return;
    observeSubagent(request.sessionId, request.id);
    return () => unobserveSubagent?.(request.sessionId, request.id);
  }, [request, observeSubagent, unobserveSubagent]);

  const waiting = request && node && observeSubagent && !transcript?.turns.length
    && !receiptOnly(node) && !node.question && node.state !== 'disconnected';
  const [slow, setSlow] = useState<typeof request>();
  useEffect(() => {
    if (!waiting) return;
    const timer = setTimeout(() => setSlow(request), LOADING_DELAY_MS);
    return () => clearTimeout(timer);
  }, [request, waiting]);

  const next = useMemo(() => request && node ? { request, node, transcript } : undefined, [request, node, transcript]);
  const last = useRef<typeof next>(undefined);
  // Keep the displayed child and its transcript together when switching: ending its subscription may evict the cache.
  const shown = waiting && slow !== request && last.current?.request !== request
    ? (last.current?.request.sessionId === sessionId ? last.current : undefined) : next;
  useLayoutEffect(() => { last.current = shown; }, [shown]);
  return shown;
}
