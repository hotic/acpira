import { useEffect, useRef, type ReactNode } from 'react';
import { cn } from './cn';
import { Collapsible, type PanelChildren } from './Collapsible';

// Rows move and step in through WAAPI, which the stylesheet's kill switches (motion=none, reduced motion) do not reach
export const still = (el: Element) => !!el.closest('[data-motion="none"]') || matchMedia('(prefers-reduced-motion: reduce)').matches;
export const MOVE_EASE = 'cubic-bezier(.2,.7,.2,1)';

// A fold whose rows (the elements matching `rows`) step in one after another as it opens, while the panel grows on
// Collapsible's curve. It wraps the panel rather than sitting in it, so it stays mounted while a lazy panel releases its rows
function FoldRows({ open, rows, children }: { open: boolean; rows: string; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const was = useRef(open);
  useEffect(() => {
    const el = ref.current;
    if (open && !was.current && el && !still(el)) {
      el.querySelectorAll<HTMLElement>(rows).forEach((row, i) => {
        // A row the session list is sliding to a new place (FlipRows) keeps that move
        if (row.getAnimations().some(a => a.id === 'flip')) return;
        row.animate([{ opacity: 0, translate: '0 -4px' }, { opacity: 1, translate: '0 0' }],
          { duration: 220, delay: Math.min(i, 10) * 18, easing: MOVE_EASE, fill: 'backwards' });
      });
    }
    was.current = open;
  }, [open]);
  return <div ref={ref} className="flex flex-col" data-fold data-open={open || undefined}>{children}</div>;
}

// A fold of a list (the session list, the file tree, the context report's tree): the panel on Collapsible's curve
// (released once closed, LazyPanelContext) with its rows stepping in
export function Fold({ open, rows, className, children }: { open: boolean; rows: string; className?: string; children: PanelChildren }) {
  return <FoldRows open={open} rows={rows}><Collapsible.Section open={open}>{() => <div className={cn('flex flex-col', className)}>{typeof children === 'function' ? children() : children}</div>}</Collapsible.Section></FoldRows>;
}
