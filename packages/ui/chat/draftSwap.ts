import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { SessionSummary } from '@acpira/shared/transcript';

// A blank draft has no agent of its own to change: picking another one asks the engine for a new session, which
// replaces the empty one under another id. The list and the session on screen arrive in separate pushes, in either
// order, so applied as they come the draft's row left, the rows under it closed the gap and the new row opened it
// again. While the replacement is on its way the list keeps the draft's row, selected, and holds back rows it did not
// have; both then change in one commit, where the new row takes the old one's place (FlipRows)
export interface DraftSwap {
  from: string;
  held: SessionSummary;
  // Where the draft sat, for a push that drops it before its replacement is on screen
  at: number;
  before: ReadonlySet<string>;
}

// The engine answers within a host round trip; past this the list shows what it was sent (a refused request leaves
// the draft as it was and says so in a toast only)
const SWAP_MS = 3000;

export function startSwap(sessions: SessionSummary[], from: string): DraftSwap | undefined {
  const at = sessions.findIndex(s => s.id === from);
  return at < 0 ? undefined : { from, held: sessions[at]!, at, before: new Set(sessions.map(s => s.id)) };
}

// The list to show while the swap is under way; undefined once another listed session is on screen (or none is)
export function swapList(swap: DraftSwap, sessions: SessionSummary[], activeId: string | undefined): SessionSummary[] | undefined {
  if (activeId === undefined || (activeId !== swap.from && sessions.some(s => s.id === activeId))) return undefined;
  const kept = sessions.filter(s => swap.before.has(s.id));
  if (kept.some(s => s.id === swap.from)) return kept.length === sessions.length ? sessions : kept;
  kept.splice(Math.min(swap.at, kept.length), 0, swap.held);
  return kept;
}

// `sessions` and `activeId` as pushed; `blank`: the session on screen has not said a word. `begin` goes right before
// a new session is asked for. `activeId` comes back only while the draft's row stands in for the session on screen
export function useDraftSwap(sessions: SessionSummary[], activeId: string | undefined, blank: boolean) {
  const [swap, setSwap] = useState<DraftSwap>();
  const latest = useRef({ sessions, activeId, blank });
  latest.current = { sessions, activeId, blank };
  const begin = useCallback(() => {
    const cur = latest.current;
    // A second pick before the first one landed keeps the row already held
    setSwap(prev => (prev && swapList(prev, cur.sessions, cur.activeId)
      ? prev
      : cur.blank && cur.activeId ? startSwap(cur.sessions, cur.activeId) : undefined));
  }, []);
  const held = useMemo(() => swap && swapList(swap, sessions, activeId), [swap, sessions, activeId]);
  const over = !held;
  useEffect(() => {
    if (!swap) return;
    if (over) { setSwap(undefined); return; }
    const timer = setTimeout(() => setSwap(undefined), SWAP_MS);
    return () => clearTimeout(timer);
  }, [swap, over]);
  return { sessions: held ?? sessions, activeId: held ? swap!.from : undefined, begin };
}
