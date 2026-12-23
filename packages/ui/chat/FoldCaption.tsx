import { useLayoutEffect, useRef, useState } from 'react';
import { RowLabel, RowTarget } from '../ui/Row';
import { still } from '../ui/Fold';
import { cssTimeVar } from '../ui/cssTime';

interface Caption { label: string; target?: string; mono?: boolean; shimmer: boolean }

function words(caption: Caption, live: boolean) {
  return <><RowLabel shimmer={live && caption.shimmer} syncShimmer>{caption.label}</RowLabel>
    {caption.target && <RowTarget mono={caption.mono}>{caption.target}</RowTarget>}</>;
}

// Only the words swap. The trigger, Orb and elapsed clock keep their identity, even on rapid toggles.
export function FoldCaption({ quiet, ...caption }: Caption & { quiet: boolean }) {
  const [frames, setFrames] = useState<{ current: Caption; previous?: Caption }>({ current: caption });
  if (caption.label !== frames.current.label || caption.target !== frames.current.target) {
    setFrames({ current: caption, previous: quiet ? undefined : frames.current });
  }
  const current = useRef<HTMLSpanElement>(null);
  const previous = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const incoming = current.current, outgoing = previous.current;
    if (!incoming || !outgoing) return;
    const finish = () => setFrames(f => f === frames ? { current: f.current } : f);
    if (quiet || still(incoming)) { finish(); return; }
    const duration = cssTimeVar(incoming, '--dur', 150);
    const enter = incoming.animate([{ opacity: 0 }, { opacity: 1 }], { duration, easing: 'ease-out' });
    const exit = outgoing.animate([{ opacity: 1 }, { opacity: 0 }], { duration, easing: 'ease-out', fill: 'forwards' });
    void exit.finished.then(finish, () => {});
    return () => { enter.cancel(); exit.cancel(); };
  }, [frames, quiet]);
  return <span className="relative inline-flex min-w-0 overflow-hidden">
    {frames.previous && <span aria-hidden="true" ref={previous} className="pointer-events-none absolute inset-0 flex min-w-0 items-baseline gap-2">{words(frames.previous, false)}</span>}
    <span ref={current} className="flex min-w-0 items-baseline gap-2">{words(caption, true)}</span>
  </span>;
}
