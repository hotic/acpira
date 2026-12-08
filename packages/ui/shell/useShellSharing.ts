import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { AgentId, Turn } from '@acpira/shared/transcript';
import type { SharePayload } from '../chat/SharePreview';
import { turnShareMeta } from '../chat/turnActionHelpers';
import { isContinue } from './Thread';
import type { ShellProps } from './ShellProps';

type SharingProps = Pick<ShellProps, 'on' | 'activeSessionId' | 'title' | 'agent' | 'agents' | 'controls' | 'modelShapes'>;

// What a turn's action row and a text selection share: the capture, and the fork and share actions.
export function useShellSharing(p: SharingProps, turns: Turn[], isPluginView: boolean) {
  const { on } = p;
  // Per-turn actions (copy / fork / share / stats): memoized like the other contexts so a stream push does not re-render consumers
  const [sharePayload, setSharePayload] = useState<SharePayload>();
  useEffect(() => setSharePayload(undefined), [p.activeSessionId]);
  const shareInputRef = useRef({ title: p.title, agent: p.agent, controls: p.controls, turns, shapes: p.modelShapes });
  shareInputRef.current = { title: p.title, agent: p.agent, controls: p.controls, turns, shapes: p.modelShapes };

  const shareMetaAt = useCallback((turnIndex?: number) => {
    const { title, agent, controls, turns, shapes } = shareInputRef.current;
    const turn = turnIndex !== undefined ? turns[turnIndex] : undefined;
    let usage = turn?.role === 'agent' ? turn.usage : undefined;
    let settings = turn?.role === 'user' ? turn.settings : undefined;
    if (turn?.role === 'agent' && turnIndex !== undefined) {
      for (let i = turnIndex - 1; i >= 0; i--) {
        const prev = turns[i];
        if (prev?.role === 'user' && !isContinue(prev)) { settings = prev.settings; break; }
      }
    } else if (turn?.role === 'user' && turnIndex !== undefined) {
      const next = turns[turnIndex + 1];
      if (next?.role === 'agent') usage = next.usage;
    }
    return turnShareMeta({ sessionTitle: title, agent, controls, usage, settings, shapes });
  }, []);

  const activeSessionRef = useRef(p.activeSessionId);
  activeSessionRef.current = p.activeSessionId;

  const shareTurn = useCallback((turnIndex: number, messageEl: HTMLElement) => {
    const sid = activeSessionRef.current;
    const meta = shareMetaAt(turnIndex);
    void import('../chat/shareCapture').then(m => {
      if (activeSessionRef.current !== sid || !messageEl.isConnected) return;
      setSharePayload({ meta, node: m.cloneMessageContent(messageEl) });
    });
  }, [shareMetaAt]);

  const shareSelection = useCallback((range: Range) => {
    const sid = activeSessionRef.current;
    // Clone synchronously before the async import so click/focus cleanup cannot collapse the range.
    const frozen = range.cloneRange();
    void import('../chat/shareCapture').then(m => {
      if (activeSessionRef.current !== sid || !frozen.startContainer.isConnected) return;
      const turnIndex = m.turnIndexOfNode(frozen.startContainer) ?? m.turnIndexOfNode(frozen.commonAncestorContainer);
      setSharePayload({ meta: shareMetaAt(turnIndex), node: m.cloneSelectionContent(frozen) });
    });
  }, [shareMetaAt]);

  // Expose live `controls` and `agents` via getters backed by a ref so model/mode switches never invalidate
  // TurnActionsContext and re-render Thread + every mounted TurnActions across the transcript.
  const turnActionsLive = useRef({ controls: p.controls, agents: p.agents });
  turnActionsLive.current = { controls: p.controls, agents: p.agents };
  const turnActions = useMemo(() => p.activeSessionId ? {
    sessionId: p.activeSessionId,
    get controls() { return turnActionsLive.current.controls; },
    get agents() { return turnActionsLive.current.agents; },
    agentId: p.agent.id,
    fork: !isPluginView && on.forkSession
      ? (turnIndex: number, agent: AgentId) => on.forkSession!(p.activeSessionId!, turnIndex, agent === p.agent.id ? undefined : agent) : undefined,
    share: shareTurn,
  } : undefined, [isPluginView, p.activeSessionId, p.agent.id, on.forkSession, shareTurn]);
  return { sharePayload, setSharePayload, shareSelection, turnActions };
}
