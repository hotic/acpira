import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { excerptLocator, roundOfTurn, sessionLink } from '@acpira/shared/sessionLinks';
import type { AgentId, AgentInfo, AgentTurn, Turn, ViewEarlier } from '@acpira/shared/transcript';
import { t } from '../i18n';
import { sessionLinkBase } from '../chat/sessionLinkBase';
import type { SharePayload } from '../chat/SharePreview';
import { turnShareMeta } from '../chat/turnActionHelpers';
import { isContinue } from './Thread';
import type { ShellProps } from './ShellProps';

type ShareMetaInput = Pick<ShellProps, 'title' | 'agent' | 'controls' | 'modelShapes'> & { turns: readonly Turn[]; turnOffset: number; earlier?: ViewEarlier };
type SharingProps = Pick<ShellProps, 'on' | 'activeSessionId' | 'title' | 'agent' | 'agents' | 'controls' | 'modelShapes' | 'earlier'>;

function turnIndexOfNode(node: Node): number | undefined {
  const raw = (node instanceof Element ? node : node.parentElement)?.closest<HTMLElement>('[data-turn]')?.dataset.turn;
  const n = raw ? Number(raw) : NaN;
  return Number.isInteger(n) ? n : undefined;
}

function turnSpanOfRange(range: Range): { start?: number; end?: number } {
  const start = turnIndexOfNode(range.startContainer);
  const end = turnIndexOfNode(range.endContainer);
  if (start !== undefined || end !== undefined) return { start: start ?? end, end: end ?? start };
  const common = turnIndexOfNode(range.commonAncestorContainer);
  return { start: common, end: common };
}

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

// What a turn's action row and a text selection share: the capture, link copying, and the fork and share actions.
export function useShellSharing(
  p: SharingProps,
  turns: Turn[],
  isPluginView: boolean,
  forkAgents?: AgentInfo[],
  inBranch = false,
  onCopied?: (write: Promise<unknown>, text: string) => void,
  sideFork?: (agent: AgentId, turnIndex: number) => void,
  turnStart?: (turn: AgentTurn, turnIndex: number, reply: string) => ReactNode,
) {
  const { on } = p;
  // Per-turn actions (copy / link / fork / share / stats): memoized like the other contexts so a stream push does not re-render consumers
  const [sharePayload, setSharePayload] = useState<SharePayload>();
  useEffect(() => setSharePayload(undefined), [p.activeSessionId]);
  const shareInput: ShareMetaInput = { title: p.title, agent: p.agent, controls: p.controls, modelShapes: p.modelShapes, turns, turnOffset: p.earlier?.turns ?? 0, earlier: p.earlier };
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

  const turnLink = useCallback((turnIndex: number): string | undefined => {
    const sid = activeSessionRef.current;
    if (!sid) return undefined;
    const { turns: curTurns, earlier } = shareInputRef.current;
    const round = roundOfTurn(curTurns, turnIndex, earlier);
    // Refuse to degrade a turn link into a bare whole-session link when the round number cannot be resolved
    if (round === undefined) return undefined;
    return sessionLink(sid, sessionLinkBase(), { turn: round });
  }, []);

  const copySelectionLink = useCallback((range: Range, selectedText: string) => {
    const sid = activeSessionRef.current;
    if (!sid) return;
    const { turns: curTurns, earlier } = shareInputRef.current;
    const span = turnSpanOfRange(range);
    const startRound = span.start !== undefined ? roundOfTurn(curTurns, span.start, earlier) : undefined;
    const endRound = span.end !== undefined ? roundOfTurn(curTurns, span.end, earlier) : undefined;
    // Refuse to silently copy a turnless link (which makes read_session fall back to the full session outline)
    if (startRound === undefined) {
      onCopied?.(Promise.reject(new Error(t('code.copyFailed'))), t('session.copied.link'));
      return;
    }
    const locator = excerptLocator(startRound, selectedText);
    if (endRound !== undefined && endRound > startRound) locator.to = endRound;
    const url = sessionLink(sid, sessionLinkBase(), locator);
    const write = navigator.clipboard.writeText(url);
    onCopied?.(write, t('session.copied.link'));
  }, [onCopied]);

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
    start: turnStart,
    fork: !isPluginView && (on.forkSession || sideFork)
      ? (turnIndex: number, agent: AgentId, branch?: boolean) => {
        if (branch && sideFork) sideFork(agent, turnIndex);
        else on.forkSession?.(p.activeSessionId!, turnIndex, agent === p.agent.id ? undefined : agent, branch);
      } : undefined,
    copyLink: !isPluginView ? turnLink : undefined,
    share: shareTurn,
  } : undefined, [isPluginView, p.activeSessionId, p.agent.id, on.forkSession, sideFork, turnStart, turnLink, shareTurn]);
  return { sharePayload, setSharePayload, shareSelection, copySelectionLink, turnActions };
}
