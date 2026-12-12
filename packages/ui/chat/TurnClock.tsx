import { useEffect, useState } from 'react';
import { durationText } from './folding';

// Subscribe only live rows: a visibility change must not render the entire tool history.
// Host timestamps survive a hidden window; read the wall clock once on return, never replay missed ticks.
export function useLiveClock(since: number | undefined, rowId?: string) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (since === undefined) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const sync = () => {
      clearTimeout(timer);
      if (document.hidden) return;
      // Anchor each tick so a late callback never shifts all subsequent ticks. Tool and subagent rows
      // tick from mount; the turn label ticks on whole seconds since the first response.
      const anchor = rowId === undefined ? since : Date.now();
      const tick = () => {
        const at = Date.now();
        setNow(at);
        timer = setTimeout(tick, 1000 - (Math.max(0, at - anchor) % 1000));
      };
      tick();
    };
    sync();
    document.addEventListener('visibilitychange', sync);
    return () => {
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', sync);
    };
  }, [since, rowId]);
  return now;
}

// Running time of a live turn, next to its Working label. A leaf with its own one-second tick, so only this span
// re-renders; the memoized turn above it keeps the stream's render budget. Hide a bare "0s" during the first second.
export function LiveElapsed({ since }: { since: number }) {
  const now = useLiveClock(since);
  if (now - since < 1000) return null;
  return <span className="min-w-0 shrink-0 truncate font-normal text-fg-3 tabular-nums">{durationText(now - since)}</span>;
}
