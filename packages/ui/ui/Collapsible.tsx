import { createContext, startTransition, useContext, useEffect, useLayoutEffect, useRef, useState, type ComponentProps, type ReactNode } from 'react';
import { Collapsible as Base } from '@base-ui/react/collapsible';
import { cn, cnState } from './cn';
import { cssTimeVar } from './cssTime';
import { FOLD_MOTION_MS, FoldOpeningContext, markFoldMotion } from './foldMotion';
import { QuietEntranceContext } from './Row';

// Settled transcript content: a panel under `true` mounts its body only while open. Finished turns keep almost all of
// their DOM inside closed folds; mounting it made every session switch lay out the whole history, and keeping a body
// once opened let an expand / collapse pass over a long session pin every fold's DOM for the page's lifetime.
// A closed body is released after the close transition; under `false` (a live turn's unfinished items, see
// `ProcessBlocks`) bodies stay mounted so a closed thought still streams in step.
export const LazyPanelContext = createContext(false);

// Fallback for --dur-close when the variable cannot be read, plus a frame or two for the transition to finish
const DEFAULT_CLOSE_MS = 320;
const RELEASE_SLACK_MS = 80;

// Use minmax(0, 1fr) / minmax(0, 0fr) rather than bare 1fr / 0fr: WebKit skips re-measuring an auto-min flex row
// track on inline-width resizes when its clip carries min-height: 0, clipping wrapped text at the old height.
// The panel clips and the body keeps its full height (items-start). An fr sum below 1 takes that share of the panel's
// height, itself already that share of the body: at half way a stretched body was a quarter tall inside a half-open
// panel, and the rows below slid away from a card that lagged behind them.
const PANEL = 'acp-collapsible-panel grid min-w-0 items-start overflow-clip grid-cols-[minmax(0,1fr)] transition-[grid-template-rows,opacity] duration-(--dur-open) ease-out data-[open]:grid-rows-[minmax(0,1fr)] data-[open]:opacity-100 data-[closed]:grid-rows-[minmax(0,0fr)] data-[closed]:opacity-0 data-[closed]:duration-(--dur-close) data-[closed]:ease-(--ease-close)';

const OpenContext = createContext(false);

// Wrap Base.Root so Panel reads `open` directly through OpenContext instead of mounting Base.Panel, whose layout effect
// calls getComputedStyle + scrollHeight on every panel and triggers forced synchronous layout thrashing across long threads.
function Root({ open: controlled, defaultOpen = false, onOpenChange, children, ...props }: ComponentProps<typeof Base.Root>) {
  const [uncontrolled, setUncontrolled] = useState(defaultOpen);
  const open = controlled ?? uncontrolled;
  const handleOpenChange: NonNullable<ComponentProps<typeof Base.Root>['onOpenChange']> = (next, details) => {
    if (controlled === undefined) setUncontrolled(next);
    onOpenChange?.(next, details);
  };
  return (
    <OpenContext.Provider value={open}>
      <Base.Root {...props} open={open} onOpenChange={handleOpenChange}>{children}</Base.Root>
    </OpenContext.Provider>
  );
}

export type PanelChildren = ReactNode | (() => ReactNode);

function Panel({ children, className, ...props }: Omit<ComponentProps<'div'>, 'children'> & { children?: PanelChildren }) {
  const open = useContext(OpenContext);
  const quiet = useContext(QuietEntranceContext).current;
  return <PanelFrame {...props} open={open} data-quiet={quiet || undefined} className={cn(PANEL, className, quiet && 'transition-none')} data-open={open ? '' : undefined} data-closed={open ? undefined : ''}>{children}</PanelFrame>;
}

// A further part of a root's panel, for a body broken by content that stays visible while it is closed (a steered
// prompt between process segments): each part closes on the panel's own curve, so the visible content slides with
// them instead of being drawn twice. Base UI tracks one panel per root, so a section follows `open` directly.
function Section({ open, className, children }: { open: boolean; className?: string; children?: PanelChildren }) {
  const quiet = useContext(QuietEntranceContext).current;
  return <PanelFrame open={open} data-quiet={quiet || undefined} className={cn(PANEL, className, quiet && 'transition-none')} data-open={open ? '' : undefined} data-closed={open ? undefined : ''}>{children}</PanelFrame>;
}

function PanelFrame({ open, children, ...attributes }: Omit<ComponentProps<'div'>, 'children'> & { open: boolean; 'data-quiet'?: boolean; children?: PanelChildren }) {
  const lazy = useContext(LazyPanelContext);
  const frame = useRef<HTMLDivElement>(null);
  // Preserve the last mounted state through release. A live row can finish while already
  // closed: removing inert then would put its hidden controls back in the Tab order.
  const active = open ? 'open' : lazy ? undefined : 'inert';
  const [kept, setKept] = useState(active);
  // Track whether this panel was unmounted in its settled closed state so reopening animates via @starting-style.
  const wasUnmounted = useRef(!kept);
  // Mount synchronously on open (no empty first frame); the release below waits for the close animation.
  if (active && active !== kept) setKept(active);
  const was = useRef(open);
  useLayoutEffect(() => {
    if (was.current === open) return;
    was.current = open;
    markFoldMotion(frame.current);
  }, [open]);
  useEffect(() => {
    if (open || !lazy || !kept) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // Read in the next frame, not here: this effect runs inside the click that closed the fold, where a style read
    // resolves the whole body's style at once (tens of ms on a long process) before the close can start
    const wait = requestAnimationFrame(() => {
      const el = frame.current;
      // The shipped stylesheet is minified to `.32s`: read the token with its unit (cssTime.ts)
      const close = el ? cssTimeVar(el, '--dur-close', DEFAULT_CLOSE_MS) : DEFAULT_CLOSE_MS;
      timer = setTimeout(() => setKept(undefined), close + RELEASE_SLACK_MS);
    });
    return () => { cancelAnimationFrame(wait); clearTimeout(timer); };
  }, [open, lazy, kept]);
  // An open lazy body closes without adding inert: that would restyle every descendant on the first frame.
  // The ref sits on the body: `attributes` carries Base UI's own ref for the panel element.
  const mounted = active ?? kept;
  if (!mounted) {
    wasUnmounted.current = true;
    return null;
  }
  const enterOpen = open && wasUnmounted.current;
  return <div {...attributes} data-closing={!active || undefined} data-enter-open={enterOpen ? '' : undefined} inert={mounted === 'inert'}>
    <div ref={frame} className="min-w-0"><OpeningScope opening={enterOpen && !attributes['data-quiet']}>{typeof children === 'function' ? children() : children}</OpeningScope></div>
  </div>;
}

// Holds the flag apart from the frame, so its end renders the readers of the context and not the whole body
function OpeningScope({ opening, children }: { opening: boolean; children: ReactNode }) {
  const outer = useContext(FoldOpeningContext);
  const [moving, setMoving] = useState(opening);
  useEffect(() => {
    if (!moving) return;
    const timer = setTimeout(() => startTransition(() => setMoving(false)), FOLD_MOTION_MS);
    return () => clearTimeout(timer);
  }, [moving]);
  return <FoldOpeningContext.Provider value={moving || outer}>{children}</FoldOpeningContext.Provider>;
}

export const Collapsible = { Root, Trigger: Base.Trigger, Panel, Section };
