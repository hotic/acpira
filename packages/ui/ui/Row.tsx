import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type HTMLAttributes, type ReactNode, type Ref, type RefObject } from 'react';
import { cn } from './cn';
import { useMergedRefs } from './mergeRefs';
import { cva } from 'class-variance-authority';
import { Shimmer } from './Shimmer';

// Scope entrance effects to live transcript rows; menus and restored history stay still.
export const RowEntranceContext = createContext(false);

// Identities whose rows already entered. A tool changes component shape as it progresses (a running read is a
// ToolCall, a completed one joins a ReadGroup), and the remounted rows replayed their entrance mid-turn
const entered = new Set<string>();
const ENTERED_CAP = 4000;
// The live turn and its name, set once per message: `RowEntranceContext` gets narrowed below by EntranceOnce,
// and agents may number tool calls per session, so ids alone repeat across turns
export const EntranceScopeContext = createContext<{ live: boolean; scope: string }>({ live: false, scope: '' });
// True while a commit mounts rows that were already there before the reader saw them: a thread's first commit (a
// session opened mid-turn) or a live turn's earlier items mounted after its tail (`chat/tailWindow.ts`). Those rows
// skip their entrance. Opening a 700-block live turn used to start one entrance per row, and every row then queried
// the animations of its whole list, which held the main thread for ~4 s
export const QuietEntranceContext = createContext<{ readonly current: boolean }>({ current: false });

// Rows under `id` enter only with the first mount of that identity in a live turn. Rows that mount later under
// the same instance (a branch that changes shape as the tool progresses) stay still; content that genuinely
// appears later gets its own EntranceOnce
export function EntranceOnce({ id, children, skip }: { id: string; children: ReactNode; skip?: boolean }) {
  const { live, scope } = useContext(EntranceScopeContext);
  const quiet = useContext(QuietEntranceContext);
  const [enter, setEnter] = useState(() => {
    const key = `${scope}\u0000${id}`;
    const fresh = !entered.has(key);
    if (entered.size >= ENTERED_CAP) entered.clear();
    entered.add(key);
    return live && fresh && !skip && !quiet.current;
  });
  // Rows read the context once, at their own mount: the ones mounted with this commit keep their entrance
  useEffect(() => { if (enter) setEnter(false); }, [enter]);
  return <RowEntranceContext.Provider value={enter}>{children}</RowEntranceContext.Provider>;
}

// Rows of one result list (`.tool-results`) that enter in the same commit tick in one after another: each gets its
// place in that batch as `--row-enter-step`, which motion.css turns into a delay and ConnectedRail reads to draw the
// segment leading to the row just ahead of it. Steps reset once the commit is done, so a row appended on its own
// (the next call joining a read group) enters at once instead of waiting behind rows that entered earlier
let listSteps: Map<Element, number> | undefined;
function nextListStep(list: Element): number {
  if (!listSteps) {
    listSteps = new Map();
    queueMicrotask(() => { listSteps = undefined; });
  }
  const step = listSteps.get(list) ?? 0;
  listSteps.set(list, step + 1);
  return step;
}

// True while the page draws no frames (occluded window, background tab). Absent `document` (tests without a DOM) counts as visible
export const pageHidden = () => typeof document !== 'undefined' && document.visibilityState === 'hidden';

// Schedule a callback after the current frame has painted (when style & layout are clean), avoiding forced recalcs.
function afterPaint(fn: () => void): () => void {
  if (typeof requestAnimationFrame !== 'function') {
    fn();
    return () => {};
  }
  let cancelled = false;
  let channel: MessageChannel | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const frame = requestAnimationFrame(() => {
    if (cancelled) return;
    if (typeof MessageChannel !== 'undefined') {
      channel = new MessageChannel();
      channel.port1.onmessage = () => {
        if (channel) { channel.port1.onmessage = null; channel.port1.close(); channel.port2.close(); channel = undefined; }
        if (!cancelled) fn();
      };
      channel.port2.postMessage(undefined);
    } else {
      timer = setTimeout(() => { if (!cancelled) fn(); }, 0);
    }
  });
  return () => {
    cancelled = true;
    cancelAnimationFrame(frame);
    if (channel) { channel.port1.onmessage = null; channel.port1.close(); channel.port2.close(); }
    if (timer !== undefined) clearTimeout(timer);
  };
}

// Ends an entrance that is not Row's own (the sidekick relay, a command's outcome) once the named CSS animations under
// `ref` have finished or were cancelled, at once when none run (motion off, reduced motion) and as soon as the page goes
// hidden, for the reasons Row drops its own: a flag left behind replays the entrance on every return to the window
export function useEntranceEnd(on: boolean, ref: RefObject<Element | null>, names: readonly string[], end: () => void) {
  const latest = useRef(end);
  latest.current = end;
  useEffect(() => {
    if (!on) return;
    const finish = () => latest.current();
    if (pageHidden() || (ref.current && rowMotionDisabled(ref.current))) { finish(); return; }
    let disposed = false;
    const onVisibility = () => { if (pageHidden() && !disposed) finish(); };
    document.addEventListener('visibilitychange', onVisibility);
    // Defer getAnimations() until after paint so style is already clean instead of forcing a full-document recalc.
    const cancelPaint = afterPaint(() => {
      if (disposed) return;
      if (pageHidden() || (ref.current && rowMotionDisabled(ref.current))) { finish(); return; }
      const pending = ref.current?.getAnimations?.({ subtree: true })
        .filter(a => a instanceof CSSAnimation && names.includes(a.animationName) && a.playState !== 'finished') ?? [];
      if (!pending.length) { finish(); return; }
      void Promise.allSettled(pending.map(a => a.finished)).then(() => { if (!disposed) finish(); });
    });
    return () => {
      disposed = true;
      cancelPaint();
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [on]);
}

// Defaults matching styles/tokens.css (--row-enter-*); refreshed lazily once per .acp-shell root so Row entrances
// drop their class after the animation finishes without calling getAnimations() (which forced full-document style recalcs).
interface RowEnterTimings {
  duration: number;
  part: number;
  file: number;
  stagger: number;
  staggerMax: number;
  listDuration: number;
}
const DEFAULT_ROW_TIMINGS: RowEnterTimings = {
  duration: 460,
  part: 65,
  file: 180,
  stagger: 60,
  staggerMax: 600,
  listDuration: 220,
};
const rowTimingsCache = new WeakMap<Element, RowEnterTimings>();

function parseMs(raw: string, fallback: number): number {
  const trimmed = raw.trim();
  if (!trimmed) return fallback;
  const n = Number.parseFloat(trimmed);
  if (!Number.isFinite(n)) return fallback;
  return trimmed.endsWith('ms') ? n : trimmed.endsWith('s') ? n * 1000 : n;
}

function readRowTimings(el: Element): RowEnterTimings {
  const scope = el.closest('.acp-shell') ?? (typeof document !== 'undefined' ? document.documentElement : null);
  if (!scope || typeof getComputedStyle !== 'function') return DEFAULT_ROW_TIMINGS;
  const cached = rowTimingsCache.get(scope);
  if (cached) return cached;
  const css = getComputedStyle(scope);
  const timings: RowEnterTimings = {
    duration: parseMs(css.getPropertyValue('--row-enter-duration'), DEFAULT_ROW_TIMINGS.duration),
    part: parseMs(css.getPropertyValue('--row-enter-part'), DEFAULT_ROW_TIMINGS.part),
    file: parseMs(css.getPropertyValue('--row-enter-file'), DEFAULT_ROW_TIMINGS.file),
    stagger: parseMs(css.getPropertyValue('--row-enter-stagger'), DEFAULT_ROW_TIMINGS.stagger),
    staggerMax: parseMs(css.getPropertyValue('--row-enter-stagger-max'), DEFAULT_ROW_TIMINGS.staggerMax),
    listDuration: parseMs(css.getPropertyValue('--row-enter-list-duration'), DEFAULT_ROW_TIMINGS.listDuration),
  };
  rowTimingsCache.set(scope, timings);
  return timings;
}

function rowMotionDisabled(el: Element): boolean {
  return !!el.closest('[data-motion="none"]')
    || (typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches);
}

// Shared visibility listener & rAF starter across all concurrently entering rows so mounting 60 rows in one batch
// registers 1 visibilitychange listener and 1 rAF callback instead of 60 each.
const activeRowEntrances = new Set<() => void>();
const pendingRowStarters = new Set<() => void>();
let pendingRowFrame: number | undefined;

function onRowVisibility() {
  if (!pageHidden()) return;
  for (const drop of [...activeRowEntrances]) drop();
}

function addActiveRowEntrance(drop: () => void) {
  if (!activeRowEntrances.size && typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', onRowVisibility);
  }
  activeRowEntrances.add(drop);
}

function removeActiveRowEntrance(drop: () => void) {
  activeRowEntrances.delete(drop);
  if (!activeRowEntrances.size && typeof document !== 'undefined') {
    document.removeEventListener('visibilitychange', onRowVisibility);
  }
}

function scheduleRowStart(start: () => void) {
  if (typeof requestAnimationFrame !== 'function') { start(); return; }
  pendingRowStarters.add(start);
  if (pendingRowFrame !== undefined) return;
  pendingRowFrame = requestAnimationFrame(() => {
    pendingRowFrame = undefined;
    const batch = [...pendingRowStarters];
    pendingRowStarters.clear();
    for (const fn of batch) fn();
  });
}

// False where rows drop their lead icon (Appearance `stepIcons` off, set around a turn's process): a row then renders
// as one given no lead, and a Disclosure neither indents its body nor draws a rail
export const RowLeadsContext = createContext(true);

// The one shared "row": thought / plan / tool / status / session items all grow on this row.
// Row height --row; lead slot --lead (icon 14 or Orb 20 centered); label area gap --gap, or the scope's --row-gap
// (the transcript's tighter step, chat.css); trailing meta right-aligned.
export interface RowProps extends Omit<HTMLAttributes<HTMLElement>, 'children'> {
  ref?: Ref<HTMLElement>;
  lead?: ReactNode;
  trailing?: ReactNode;
  children?: ReactNode;
  interactive?: boolean;
  as?: 'div' | 'button';
  className?: string;
  dense?: boolean;
  tone?: 'action';
}

const rowVariants = cva('flex items-center gap-(--row-gap,var(--gap)) text-2 text-fg-2 select-none list-none text-left', {
  variants: {
    tone: { action: 'action-row' },
    dense: { true: 'min-h-row-dense', false: 'min-h-row' },
    interactive: { true: '-mx-hit px-hit cursor-pointer rounded-md hover:bg-hover hover:text-fg-1 focus-visible:bg-hover focus-visible:text-fg-1 transition-colors' },
    enter: { true: 'process-row-enter' },
  },
});

export function Row({ lead: given, trailing, children, interactive, as = 'div', className, dense, tone, ref, ...rest }: RowProps) {
  const Tag = as;
  const lead = useContext(RowLeadsContext) || given === undefined ? given : <span className="row-bead" />;
  const live = useContext(RowEntranceContext);
  const quiet = useContext(QuietEntranceContext);
  // A row mounted while the page is hidden (window occluded or behind another app, a background tab) gets no
  // entrance: no frame is drawn while hidden, so its animation would only start on return and every row that
  // arrived in the meantime faded in at once, while the prose beside it appeared already in place
  const [enter, setEnter] = useState(() => live && !quiet.current && !pageHidden());
  const self = useRef<HTMLElement>(null);
  const stepRef = useRef<number | null>(null);
  const merged = useMergedRefs(self, ref);
  // Layout effects run children first, so every row of the batch is numbered before the rail around it measures
  // Only the mount enters: `enter` goes false afterwards and never back
  useLayoutEffect(() => {
    const row = self.current;
    const list = enter ? row?.closest('.tool-results') : null;
    if (row && list) {
      const step = nextListStep(list);
      stepRef.current = step;
      row.style.setProperty('--row-enter-step', String(step));
    }
  }, []);
  // Drop the entrance class once it has played: a hidden webview (display: none) restarts every CSS animation when
  // it is shown again, so a class left behind replays the fade on each return to the window. The rail segment
  // beside the row shares the keyframes, so the timer covers its delay too. Timed from the animation-start frame
  // via cached CSS tokens instead of parentElement.getAnimations({ subtree: true }) (which forced a full-container
  // style recalc per mounted row).
  useEffect(() => {
    if (!enter) return;
    const row = self.current;
    if (!row || pageHidden() || rowMotionDisabled(row)) { setEnter(false); return; }
    const timings = readRowTimings(row);
    const step = stepRef.current;
    let maxEnd: number;
    if (step !== null) {
      const delay = timings.file + Math.min(step * timings.stagger, timings.staggerMax);
      maxEnd = delay + timings.listDuration + timings.part * 2;
    } else {
      const rowEnd = timings.duration + timings.part * 2;
      const railEnd = row.parentElement?.classList.contains('connected-rail') ? timings.duration + timings.file : 0;
      maxEnd = Math.max(rowEnd, railEnd);
    }
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const finish = () => {
      if (disposed) return;
      disposed = true;
      if (timer !== undefined) { clearTimeout(timer); timer = undefined; }
      removeActiveRowEntrance(finish);
      setEnter(false);
    };
    const startTimer = () => {
      if (disposed) return;
      if (pageHidden()) { finish(); return; }
      timer = setTimeout(finish, maxEnd + 48);
    };
    addActiveRowEntrance(finish);
    scheduleRowStart(startTimer);
    return () => {
      disposed = true;
      pendingRowStarters.delete(startTimer);
      if (timer !== undefined) clearTimeout(timer);
      removeActiveRowEntrance(finish);
    };
  }, [enter]);
  return (
    <Tag
      ref={merged as Ref<HTMLButtonElement & HTMLDivElement>}
      {...(as === 'button' ? { type: 'button' } : {})}
      className={cn(
        rowVariants({ dense: !!dense, interactive, enter, tone }),
        className,
      )}
      {...rest}
    >
      <span className={cn('row-lead size-lead shrink-0 items-center justify-center text-fg-3', lead === undefined ? 'row-lead-empty hidden' : 'flex')}>{lead}</span>
      <span className="row-content flex min-w-0 flex-1 items-baseline gap-2">{children}</span>
      {trailing !== undefined && <span className="row-trailing ml-auto flex shrink-0 items-center gap-2 text-3 text-fg-3 tabular-nums">{trailing}</span>}
    </Tag>
  );
}

// Keep short labels intact; the adjacent target gives up space and truncates first. `shimmer` marks the running verb.
export function RowLabel({ children, className, shimmer, syncShimmer }: { children: ReactNode; className?: string; shimmer?: boolean; syncShimmer?: boolean }) {
  return <Shimmer active={!!shimmer} sync={syncShimmer} className={cn('shrink-0 whitespace-nowrap', className)}>{children}</Shimmer>;
}

// Collapse newlines to spaces: in macOS WebKit under -apple-system, literal \n inside a single-line ellipsis-truncated
// span shifts WebKit's cut-offset calculation and paints trailing glyphs on top of the ellipsis.
export function singleLineTarget(text: string): string {
  return text.includes('\n') || text.includes('\r') ? text.replace(/[\r\n]+/g, ' ') : text;
}

// Target text within a row (file name / command), one step brighter than the verb
export function RowTarget({ children, mono, className }: { children: ReactNode; mono?: boolean; className?: string }) {
  const shown = typeof children === 'string' ? singleLineTarget(children) : children;
  return <span className={cn('row-target truncate text-fg-1/85', mono && 'font-mono text-mono', className)}>{shown}</span>;
}
