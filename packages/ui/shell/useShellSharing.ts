import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { AgentId, AgentInfo, Turn } from '@acpira/shared/transcript';
import type { SharePayload } from '../chat/SharePreview';
import { turnShareMeta } from '../chat/turnActionHelpers';
import { isContinue } from './Thread';
import type { ShellProps } from './ShellProps';

type ShareMetaInput = Pick<ShellProps, 'title' | 'agent' | 'controls' | 'modelShapes'> & { turns: readonly Turn[]; turnOffset: number };
type SharingProps = Pick<ShellProps, 'on' | 'activeSessionId' | 'title' | 'agent' | 'agents' | 'controls' | 'modelShapes' | 'earlier'>;

export function shareMetaAt({ title, agent, controls, turns, turnOffset, modelShapes }: ShareMetaInput, turnIndex?: number) {
  const local = turnIndex === undefined ? -1 : turnIndex - turnOffset;
  const turn = Number.isInteger(local) && local >= 0 && local < turns.length ? turns[local] : undefined;
  let usage = turn?.role === 'agent' ? turn.usage : undefined;
  let settings = turn?.role === 'user' ? turn.settings : undefined;
  if (turn?.role === 'agent') {
    for (let i = local - 1; i >= 0; i--) {
      const prev = turns[i];
      if (prev?.role === 'user' && !isContinue(prev)) { settings = prev.settings; break; }
    }
  } else if (turn?.role === 'user') {
    const next = turns[local + 1];
    if (next?.role === 'agent') usage = next.usage;
  }
  return turnShareMeta({ sessionTitle: title, agent, controls, usage, settings, shapes: modelShapes });
}

// What a turn's action row and a text selection share: the capture, and the fork and share actions.
export function useShellSharing(p: SharingProps, turns: Turn[], isPluginView: boolean, forkAgents?: AgentInfo[], inBranch = false) {
  const { on } = p;
  // Per-turn actions (copy / fork / share / stats): memoized like the other contexts so a stream push does not re-render consumers
  const [sharePayload, setSharePayload] = useState<SharePayload>();
  useEffect(() => setSharePayload(undefined), [p.activeSessionId]);
  const shareInput: ShareMetaInput = { title: p.title, agent: p.agent, controls: p.controls, modelShapes: p.modelShapes, turns, turnOffset: p.earlier?.turns ?? 0 };
  const shareInputRef = useRef(shareInput);
  shareInputRef.current = shareInput;

  const activeSessionRef = useRef(p.activeSessionId);
  activeSessionRef.current = p.activeSessionId;

  const shareTurn = useCallback((turnIndex: number, messageEl: HTMLElement) => {
    const sid = activeSessionRef.current;
    const meta = shareMetaAt(shareInputRef.current, turnIndex);
    void import('../chat/shareCapture').then(m => {
      if (activeSessionRef.current !== sid || !messageEl.isConnected) return;
      setSharePayload({ meta, node: m.cloneMessageContent(messageEl) });
    });
  }, []);

  const shareSelection = useCallback((range: Range) => {
    const sid = activeSessionRef.current;
    // Clone synchronously before the async import so click/focus cleanup cannot collapse the range.
    const frozen = range.cloneRange();
    void import('../chat/shareCapture').then(m => {
      if (activeSessionRef.current !== sid || !frozen.startContainer.isConnected) return;
      const turnIndex = m.turnIndexOfNode(frozen.startContainer) ?? m.turnIndexOfNode(frozen.commonAncestorContainer);
      setSharePayload({ meta: shareMetaAt(shareInputRef.current, turnIndex), node: m.cloneSelectionContent(frozen) });
    });
  }, []);

  // Expose live `controls`, `agents` and `inBranch` via getters backed by a ref so model/mode switches never invalidate
  // TurnActionsContext and re-render Thread + every mounted TurnActions across the transcript.
  const turnActionsLive = useRef({ controls: p.controls, agents: forkAgents ?? p.agents, inBranch });
  turnActionsLive.current = { controls: p.controls, agents: forkAgents ?? p.agents, inBranch };
  const turnActions = useMemo(() => p.activeSessionId ? {
    sessionId: p.activeSessionId,
    get controls() { return turnActionsLive.current.controls; },
    get agents() { return turnActionsLive.current.agents; },
    get inBranch() { return turnActionsLive.current.inBranch; },
    agentId: p.agent.id,
    fork: !isPluginView && on.forkSession
      ? (turnIndex: number, agent: AgentId, branch?: boolean) => on.forkSession!(p.activeSessionId!, turnIndex, agent === p.agent.id ? undefined : agent, branch) : undefined,
    share: shareTurn,
  } : undefined, [isPluginView, p.activeSessionId, p.agent.id, on.forkSession, shareTurn]);
  return { sharePayload, setSharePayload, shareSelection, turnActions };
}
