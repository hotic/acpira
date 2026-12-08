import { useMemo, type CSSProperties, type ReactNode } from 'react';
import { cn } from './cn';

// Matches --shimmer-cycle in styles/tokens.css so synced shimmers anchor to the document timeline via a negative delay
// without calling getAnimations({ subtree: true }) (which forced synchronous style recalculation on mount/remount).
const SHIMMER_CYCLE_MS = 2000;

function syncPhaseStyle(): CSSProperties {
  const raw = typeof document !== 'undefined' ? document.timeline?.currentTime : undefined;
  const now = typeof raw === 'number' && Number.isFinite(raw) ? raw : (typeof performance !== 'undefined' ? performance.now() : 0);
  const phase = ((now % SHIMMER_CYCLE_MS) + SHIMMER_CYCLE_MS) % SHIMMER_CYCLE_MS;
  return { animationDelay: `${-phase}ms` };
}

// Text shimmer for a running verb: both copies stay put while a masked band sweeps across the strong copy (motion.css).
// `active` false renders a plain span, so callers keep one element for both states (pass a real boolean: an explicit
// `undefined` takes the default and shimmers).
export function Shimmer({ active = true, sync = false, className, children }: { active?: boolean; sync?: boolean; className?: string; children: ReactNode }) {
  // Tool headings can remount when a call gains details or joins a group. Compute the phase once per activation
  // so re-renders of a mounted shimmer keep their running animation untouched while remounts continue the same phase.
  const syncStyle = useMemo<CSSProperties | undefined>(() => (active && sync ? syncPhaseStyle() : undefined), [active, sync]);
  if (!active) return <span className={className}>{children}</span>;
  return (
    <span className={cn('shimmer', className)}>
      {children}
      <span className="shimmer-clip" aria-hidden="true"><span className="shimmer-band" style={syncStyle}><span className="shimmer-copy" style={syncStyle}><span>{children}</span></span></span></span>
    </span>
  );
}
