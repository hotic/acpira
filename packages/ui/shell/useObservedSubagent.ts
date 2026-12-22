import { useEffect } from 'react';
import type { ShellHandlers } from '../chat/shellHandlers';
export type { ChildTranscript } from '../chat/subagents/sidekickInlineContext';

// The selection and its summary are already local. Only the transcript waits for the host.
export function useObservedSubagent(sessionId: string | undefined, id: string | undefined,
  { observeSubagent, unobserveSubagent }: ShellHandlers) {
  useEffect(() => {
    if (!sessionId || id === undefined || !observeSubagent) return;
    observeSubagent(sessionId, id);
    return () => unobserveSubagent?.(sessionId, id);
  }, [sessionId, id, observeSubagent, unobserveSubagent]);
}
