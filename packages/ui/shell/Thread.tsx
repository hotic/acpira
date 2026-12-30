import { Fragment, memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { flushSync } from 'react-dom';
import type { AgentId, AgentInfo, AgentTurn, ForkOrigin, FailureAction, SlashCommand, Turn, UserTurn, ViewEarlier } from '@acpira/shared/transcript';
import type { SubagentSummary } from '@acpira/shared/subagents';
import { useAppearance } from '../appearance';
import { useLocale } from '../i18n';
import { cn } from '../ui/cn';
import { SectionBoundary } from '../ui/SectionBoundary';
import { useMergedRefs } from '../ui/mergeRefs';
import { QuietEntranceContext } from '../ui/Row';
import { FollowContext, useBottomFollow } from '../chat/useBottomFollow';
import { captureSliceScroll, landSlice, markSelfScroll, peekSelfScroll, readerScrolling, resetReaderScroll, type SliceScroll } from '../chat/sliceScroll';
import { overflowYOf, scrollerUsable, SCROLL_INTENT_MS, tailPrompt, type IndexedPrompt } from '../chat/promptStuck';
import { SkipContext, useExchangeSkip } from '../chat/exchangeSkip';
import { RecyclePauseContext, useExchangeRecycle } from '../chat/exchangeRecycle';
import { AgentMessage } from '../chat/Turns';
import { HistoryMessage, shownReports } from '../chat/HistoryMessage';
import { planExecutionId } from '@acpira/shared/planExecution';
import { type ThreadSearchBridge } from '../chat/ChatFind';
import { TurnActionsContext } from '../chat/TurnActions';
import { showsTurnActions } from '../chat/turnOutcome';
import { ForkBoundary } from '../chat/ForkBoundary';
import { nodesByTurn, scopeSubagentsByTurn } from '../chat/subagents/subagentState';
import { PromptActions } from '../plugins/MessageActions';
import { useSessionOutline } from '../plugins/outline';
import { useReportLink } from '../chat/reportLink';
import { useLinkJump, type SessionLinkTarget } from '../chat/linkJump';
import { StaticProseScrollContext } from '../markdown/Prose';
import type { ShellProps } from './ShellProps';

interface ThreadProps extends Pick<ShellProps, 'earlier' | 'onLoadEarlier' | 'beforePrepend'> {
  // The session shown, for what plugin frames hear of it (plugins/outline.ts)
  session?: string;
  // The settings' UI / code font sizes: they set the text metrics through CSS variables, not the appearance context
  fontSizes?: string;
  turns: Turn[];
  running: boolean;
  wide: boolean;
  replayKey?: number | string;
  catchingUp?: boolean;
  blobUrl?: (blob: string) => string;
  contentRef?: (el: HTMLDivElement | null) => void;
  // Advertised slash commands: sent user messages paint their `/name` tokens like the composer does
  commands?: SlashCommand[];
  // Enabled subagent persona names: sent user messages paint their `@name` tokens like the composer does
  summons?: readonly string[];
  subagents?: SubagentSummary[];
  // The fork boundary: drawn after the exchange holding the last copied turn
  forkedFrom?: ForkOrigin;
  agents: AgentInfo[];
  agentId: AgentId;
  onInspect?: (id: string) => void;
  onPermission: (blockId: string, optionId: string) => void;
  onFailureAction?: (action: FailureAction) => void;
  // Floating transcripts navigate independently and never own the page's plugin outline.
  focus?: number;
  jump?: number;
  linkTarget?: SessionLinkTarget;
  viewActive?: boolean;
  searchBridge?: RefObject<ThreadSearchBridge | undefined>;
}

// Entrance stagger caps out at the 12th block, so long sessions don't take seconds
const STAGGER_CAP = 12;

// Long transcripts mount the tail exchanges first so the viewport paints within one frame on session switch,
// then prepend earlier exchanges in frame slices while keeping the scroll position anchored. Cap both Frame 1
// and each background slice by exchange count and text bytes so a few large turns (even inside a wire window
// smaller than EXCHANGE_WINDOW_THRESHOLD) never stall the opening paint or subsequent frames.
const EXCHANGE_WINDOW_THRESHOLD = 10;
const INITIAL_EXCHANGES = 8;
const MIN_INITIAL_EXCHANGES = 2;
const INITIAL_EXCHANGE_BYTES = 24 * 1024;
const EXCHANGE_SLICE = 6;
const SLICE_EXCHANGE_BYTES = 24 * 1024;

function exchangeTextBytes(slot: ExchangeSlot): number {
  let bytes = 0;
  for (const { turn } of slot.items) {
    if (turn.role === 'user') bytes += turn.text.length;
    else for (const b of turn.blocks) if (b.type === 'text') bytes += b.markdown.length;
  }
  return bytes;
}

function canWindowExchanges(count: number): boolean {
  return count > EXCHANGE_WINDOW_THRESHOLD
    && typeof requestAnimationFrame === 'function'
    && !/jsdom/i.test(globalThis.navigator?.userAgent ?? '');
}

function initialExchangeStart(slots: readonly ExchangeSlot[]): number {
  if (typeof requestAnimationFrame !== 'function' || /jsdom/i.test(globalThis.navigator?.userAgent ?? '')) return 0;
  if (slots.length <= MIN_INITIAL_EXCHANGES) return 0;
  let bytes = 0;
  let kept = 0;
  for (let i = slots.length - 1; i >= 0 && kept < INITIAL_EXCHANGES; i--) {
    const size = exchangeTextBytes(slots[i]!);
    if (kept >= MIN_INITIAL_EXCHANGES && bytes + size > INITIAL_EXCHANGE_BYTES) break;
    bytes += size;
    kept++;
  }
  const candidate = slots.length - kept;
  if (candidate <= 0) return 0;
  return slots.length > EXCHANGE_WINDOW_THRESHOLD
    || bytes + exchangeTextBytes(slots[candidate - 1]!) > INITIAL_EXCHANGE_BYTES
    ? candidate
    : 0;
}

function clampExchangeStart(count: number, start: number): number {
  return start > 0 ? Math.min(start, Math.max(0, count - MIN_INITIAL_EXCHANGES)) : 0;
}

// A replacement tail window (e.g. a reopened session after idle release) can shrink `slots` before the next slice
// lands; clamp to the current mounted boundary so we never index past the end or recount already-mounted slots.
export function prevExchangeSlice(slots: readonly ExchangeSlot[], cur: number): number {
  const from = clampExchangeStart(slots.length, cur);
  let bytes = 0;
  let next = from;
  while (next > 0 && from - next < EXCHANGE_SLICE) {
    const size = exchangeTextBytes(slots[next - 1]!);
    if (next < from && bytes + size > SLICE_EXCHANGE_BYTES) break;
    bytes += size;
    next--;
  }
  return next;
}

export function useExchangeWindow(
  slots: readonly ExchangeSlot[],
  scrollerRef: RefObject<HTMLDivElement | null>,
  follow: { readonly value: boolean },
  opening: { readonly current: boolean },
) {
  const slotsRef = useRef(slots);
  slotsRef.current = slots;
  const [start, setStart] = useState(() => initialExchangeStart(slots));
  const effectiveStart = clampExchangeStart(slots.length, start);
  // Keep `start` clamped when a replacement window shrinks `slots`, so a later append never hides already-mounted exchanges.
  if (start > effectiveStart) setStart(effectiveStart);
  const startRef = useRef(effectiveStart);
  startRef.current = effectiveStart;
  const slicing = useRef(false);
  const [quiet] = useState(() => ({ get current() { return opening.current || slicing.current; } }));
  const before = useRef<SliceScroll | undefined>(undefined);
  const capture = useCallback(() => {
    const scroller = scrollerRef.current;
    before.current = scroller && scrollerUsable(scroller) ? captureSliceScroll(scroller, follow.value) : undefined;
    slicing.current = true;
  }, [scrollerRef, follow]);

  useEffect(() => {
    if (effectiveStart <= 0) return;
    let frame2 = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const land = () => {
      const scroller = scrollerRef.current;
      // A scroll the reader has in flight would not survive the offset moving under it: wait with a coarse timer
      // instead of spinning rAF on every high-refresh display tick while scrolling continues.
      if (scroller && readerScrolling(scroller)) {
        timer = setTimeout(land, 60);
        return;
      }
      if (clampExchangeStart(slotsRef.current.length, startRef.current) <= 0) {
        setStart(0);
        return;
      }
      flushSync(() => { capture(); setStart(cur => prevExchangeSlice(slotsRef.current, cur)); });
    };
    // Listening from the mount on, so a wheel turned before the first slice holds it too
    if (scrollerRef.current) readerScrolling(scrollerRef.current);
    // Wait until the first frame has painted before prepending earlier slices so the switch paint is never delayed by background mounts.
    const frame1 = requestAnimationFrame(() => {
      frame2 = requestAnimationFrame(() => { timer = setTimeout(land, 0); });
    });
    return () => {
      cancelAnimationFrame(frame1);
      if (frame2) cancelAnimationFrame(frame2);
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [effectiveStart, scrollerRef, capture]);

  useLayoutEffect(() => {
    slicing.current = false;
    const kept = before.current;
    before.current = undefined;
    if (!kept) return;
    landSlice(kept);
    const top = kept.scroller.scrollTop;
    if (top !== kept.top) markSelfScroll(kept.scroller, top);
  });

  // Mount every exchange from `k` on now (a plugin's scrollTo an exchange not reached yet)
  const showFrom = useCallback((k: number) => { if (k >= 0) setStart(cur => Math.min(cur, k)); }, []);
  const prepend = useCallback(() => {
    capture();
    setStart(0);
  }, [capture]);
  return { start: effectiveStart, quiet, showFrom, prepend };
}

const EARLIER_TOP_ZONE = 80;

function threadTakesUpwardScroll(scroller: HTMLElement, target: EventTarget | null): boolean {
  for (let el = target as HTMLElement | null; el && el !== scroller; el = el.parentElement) {
    if (el.scrollHeight <= el.clientHeight || !['auto', 'scroll'].includes(overflowYOf(el))) continue;
    const chaining = getComputedStyle(el).overscrollBehaviorY;
    if (el.scrollTop > 0 || chaining === 'contain' || chaining === 'none') return false;
  }
  return true;
}

// Native scroll events also fire for programmatic writes. Pair them with directional input and reject clamps and
// anchor corrections. A wheel or a touch pull at the edge can ask even when the browser has no scroll to report.
export function watchEarlierScroll(el: HTMLElement, load: () => void, rewrapping: () => boolean) {
  const listeners = new AbortController();
  const passive = { passive: true, signal: listeners.signal };
  let until = -Infinity;
  let thumb = false;
  let touch: { x: number; y: number; pulled: boolean } | undefined;
  let top = 0, height = 0, viewport = 0, width = 0;
  const reset = () => { until = -Infinity; thumb = false; };
  const ask = () => { reset(); load(); };
  const up = (pull: boolean) => {
    if (!scrollerUsable(el)) return;
    top = el.scrollTop;
    height = el.scrollHeight;
    viewport = el.clientHeight;
    width = el.clientWidth;
    until = performance.now() + SCROLL_INTENT_MS;
    if (pull && top <= EARLIER_TOP_ZONE) ask();
  };
  el.addEventListener('wheel', e => {
    if (!e.isTrusted) return;
    reset();
    if (!e.defaultPrevented && !e.ctrlKey && e.deltaY < 0 && -e.deltaY >= Math.abs(e.deltaX) && threadTakesUpwardScroll(el, e.target)) up(true);
  }, passive);
  el.addEventListener('touchstart', e => {
    if (!e.isTrusted) return;
    reset();
    const t = e.touches.length === 1 ? e.touches[0] : undefined;
    touch = t && { x: t.clientX, y: t.clientY, pulled: false };
  }, passive);
  el.addEventListener('touchmove', e => {
    if (!e.isTrusted || e.defaultPrevented || !touch || e.touches.length !== 1) { reset(); touch = undefined; return; }
    const { clientX: x, clientY: y } = e.touches[0]!;
    const dy = y - touch.y, dx = x - touch.x;
    if (Math.max(Math.abs(dx), Math.abs(dy)) < 4) return;
    touch.x = x;
    touch.y = y;
    reset();
    if (dy <= 0 || dy < Math.abs(dx) || !threadTakesUpwardScroll(el, e.target)) return;
    const pull = el.scrollTop <= 0 && !touch.pulled;
    if (pull) touch.pulled = true;
    up(pull);
  }, passive);
  el.addEventListener('touchend', () => { touch = undefined; }, passive);
  el.addEventListener('touchcancel', () => { touch = undefined; reset(); }, passive);
  el.addEventListener('keydown', e => {
    if (!e.isTrusted) return;
    reset();
    if (e.target === el && !e.defaultPrevented && !e.ctrlKey && !e.metaKey && !e.altKey
      && (['ArrowUp', 'PageUp', 'Home'].includes(e.key) || (e.key === ' ' && e.shiftKey))) up(true);
  }, passive);
  el.addEventListener('pointerdown', e => {
    if (!e.isTrusted) return;
    reset();
    // Only a press on the scrollport itself can be a scrollbar drag, never a press opening a fold or a menu.
    if (e.target === el && e.pointerType === 'mouse' && e.button === 0 && scrollerUsable(el)) { up(false); thumb = true; }
  }, passive);
  for (const type of ['pointerup', 'pointercancel'] as const) window.addEventListener(type, () => { if (thumb) reset(); }, passive);
  el.addEventListener('scroll', e => {
    if (e.target !== el || !e.isTrusted) return;
    const now = performance.now();
    if (!thumb && now >= until) return;
    if (peekSelfScroll(el) !== undefined || rewrapping() || el.scrollHeight !== height || el.clientHeight !== viewport || el.clientWidth !== width) {
      reset();
      return;
    }
    const next = el.scrollTop;
    if (next > top && !thumb) reset();
    else if (next < top) {
      if (next <= EARLIER_TOP_ZONE) ask();
      else until = now + SCROLL_INTENT_MS;
    }
    top = next;
  }, { ...passive, capture: true });
  return { reset, dispose: () => listeners.abort() };
}

// A short opening fills itself until the viewport overflows. Finished steps can stay folded as more blocks land,
// so cap even fills adding no height; local desktop IPC handles a few megabytes of folded chunks in milliseconds.
export const OPENING_PARTS = 12;
export class OpeningHistoryFill {
  remaining = OPENING_PARTS;
  private earlier: ThreadProps['earlier'];

  // A large change can replace a running transcript with a shorter tail in the same session (sometimes just
  // the automatic /compact). Only a cut moving forward gets a fresh budget, never a prepend into a closed fold.
  windowMoved(earlier: ThreadProps['earlier']) {
    const prev = this.earlier;
    this.earlier = earlier;
    if (earlier && (!prev || earlier.turns > prev.turns || (earlier.turns === prev.turns && earlier.blocks > prev.blocks))) {
      this.remaining = OPENING_PARTS;
    }
  }

  stop() { this.remaining = 0; }

  laidOut(el: Pick<HTMLElement, 'clientHeight' | 'clientWidth' | 'scrollHeight'>, load: () => boolean) {
    if (!this.remaining || !scrollerUsable(el)) return;
    if (el.scrollHeight > el.clientHeight) this.stop();
    else if (load()) this.remaining--;
  }
}

function hasUnmountedStaticHead(scroller: HTMLElement): boolean {
  const firstExchange = scroller.querySelector?.('[data-thread-body] > [data-exchange]');
  return !!firstExchange?.querySelector('[data-static-more]');
}

// Measure on open and when the window moves, never on arbitrary layout or scroll events.
function useEarlierReach(scroller: RefObject<HTMLDivElement | null>, headMounted: boolean, rewrapping: () => boolean, { session, earlier, catchingUp, onLoadEarlier }: ThreadProps) {
  const [fill] = useState(() => new OpeningHistoryFill());
  const watching = useRef<ReturnType<typeof watchEarlierScroll>>(undefined);
  const ready = !!session && !!earlier && !!onLoadEarlier && headMounted;
  useLayoutEffect(() => { fill.windowMoved(earlier); }, [fill, earlier]);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!ready || !el || !session || !onLoadEarlier) return;
    const watch = watching.current = watchEarlierScroll(el, () => {
      // Let an oversized static block at the head mount its own earlier slices before pulling older turns above it.
      if (hasUnmountedStaticHead(el)) return;
      fill.stop();
      onLoadEarlier(session);
    }, rewrapping);
    return () => { watch.dispose(); watching.current = undefined; };
  }, [ready, scroller, rewrapping, session, onLoadEarlier, fill]);
  useLayoutEffect(() => {
    // Fill immediately once the viewport has geometry so a short tail does not paint an empty gap for a frame.
    if (!ready || catchingUp || !session || !onLoadEarlier || !fill.remaining) return;
    const el = scroller.current;
    if (el && scrollerUsable(el)) {
      fill.laidOut(el, () => onLoadEarlier(session));
      return;
    }
    const frame = requestAnimationFrame(() => {
      const cur = scroller.current;
      if (cur) fill.laidOut(cur, () => onLoadEarlier(session));
    });
    return () => cancelAnimationFrame(frame);
  }, [scroller, ready, catchingUp, session, earlier?.turns, earlier?.blocks, onLoadEarlier, fill]);
  return useCallback(() => watching.current?.reset(), []);
}

const captureStaticProseScroll = (scroller: HTMLElement) => {
  const kept = captureSliceScroll(scroller, false);
  return kept ? () => { landSlice(kept); } : undefined;
};

export const Thread = memo(function Thread(props: ThreadProps) {
  // Replacing the scrollport detaches its WebKit tile backing on every switch. Key only the transcript so it gets
  // fresh follow, windowing and recycle state without replacing the scroll layer.
  // The right padding gives the scrollbar gutter back, aligning the transcript with the header and dock.
  // Focusable so a press takes focus from the composer: VS Code refocuses the last focused element before ⌘C
  // when the body has focus (pre/index.html, 1.143), which moved the selection into the composer and copied nothing.
  // Size and layout containment makes the host a layout boundary: its box is the column's to give, never the content's.
  // Without it every layout in here started at the root, and WebKit repainted the sheet and the window behind it too.
  return (
    <div data-fade-host className="thread-fade relative z-0 flex min-h-0 min-w-0 flex-1 flex-col [contain:size_layout]">
      <div data-thread tabIndex={-1} className="scroll-stable relative z-0 flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto overscroll-y-none pl-dock pr-dock-gutter outline-none [overflow-anchor:none]">
        <Fragment key={props.session}>
          <SectionBoundary name="thread" resetKey={props.session} className="m-auto max-w-(--chat-w)">
            <ThreadContent key={props.replayKey} {...props} />
          </SectionBoundary>
        </Fragment>
      </div>
    </div>
  );
});

// Conversation flow: stick-to-bottom following happens on transcript changes (new content / streaming growth) and on async growth
// (images, diagrams) until the user touches the thread; user actions like expand / collapse never touch the scroll position —
// the toggle under the mouse stays put while the content below it moves. Scrolling away from the bottom releases the follow; scrolling back to the bottom restores it
function ThreadContent(props: ThreadProps) {
  const { session, fontSizes, turns, earlier, beforePrepend, running, wide, replayKey, catchingUp, blobUrl, contentRef, commands, summons, subagents, forkedFrom, agents, agentId, onInspect, onPermission, onFailureAction, searchBridge } = props;
  const turnOffset = earlier?.turns ?? 0;
  const locale = useLocale();
  const appearance = useAppearance();
  const ref = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  // The parent DOM node exists by this ref callback; a ref on the parent itself would attach after the first bottom pin.
  const attachScroller = useCallback((el: HTMLDivElement | null) => {
    ref.current = (el?.parentElement ?? null) as HTMLDivElement | null;
  }, []);
  const bodyRef = useMergedRefs(contentRef, body, attachScroller);
  useLayoutEffect(() => {
    if (ref.current) resetReaderScroll(ref.current);
  }, []);
  const lastPromptRef = useRef<IndexedPrompt | undefined>(undefined);
  const lastPrompt = useMemo(() => {
    const next = tailPrompt(turns, turnOffset, earlier, lastPromptRef.current);
    lastPromptRef.current = next;
    return next?.turn;
  }, [turns, turnOffset, earlier]);
  const follow = useBottomFollow(ref, body, replayKey, [turns, running], lastPrompt, catchingUp);
  // Exchanges out of sight skip style, layout and paint once laid out at their real size (chat/exchangeSkip.ts)
  const exchangeRef = useExchangeSkip(appearance, locale, fontSizes, follow.rewrap, follow.setStale);
  // Fade the lower edge while the reader is scrolled away from the bottom (thread-fade): text leaving the view above a
  // borderless dock row (the connecting notice) dissolves instead of being cut off flat. Driven by the follow state rather
  // than useScrollFade, whose content observer would flash the fade for a frame on every streamed chunk before the re-pin
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const sync = () => {
      const more = !follow.value;
      el.toggleAttribute('data-more-below', more);
      const host = el.parentElement;
      if (host?.hasAttribute('data-fade-host')) host.toggleAttribute('data-more-below', more);
    };
    sync();
    return follow.subscribe(sync);
  }, [follow]);
  // The transcript's first commit restores what the session already holds: its rows appear in place, without entrances.
  // A switch back to a kept session mounts the kept copy first, and the host's catch-up for the time away lands a round
  // trip later: that commit is still quiet. The flag is read during render, before this effect of the same commit runs,
  // so the commit in which `catchingUp` turns false still sees it set; anything after that animates as live output
  const opening = useRef(true);
  useLayoutEffect(() => { opening.current = !!catchingUp; });

  // Group the session's subagent nodes by the turn that announced them; unchanged arrays keep their
  // reference so memoized turns do not re-render on an unrelated child update
  const byTurnRef = useRef<Map<number, SubagentSummary[]> | undefined>(undefined);
  const byTurn = useMemo(() => {
    const groups = nodesByTurn(subagents ?? [], byTurnRef.current);
    byTurnRef.current = groups;
    return groups;
  }, [subagents]);
  const scopedAllRef = useRef<Map<number, SubagentSummary[]> | undefined>(undefined);
  const scopedAllByTurn = useMemo(() => {
    const scoped = scopeSubagentsByTurn(subagents ?? [], byTurn, scopedAllRef.current);
    scopedAllRef.current = scoped;
    return scoped;
  }, [subagents, byTurn]);

  const layoutRef = useRef<ExchangeLayout>(undefined);
  const layout = layoutExchanges(turns, turnOffset, layoutRef.current);
  useLayoutEffect(() => { layoutRef.current = layout; }, [layout]);
  const { slots: exchangeSlots, starts } = layout;
  const slotsRef = useRef(exchangeSlots);
  slotsRef.current = exchangeSlots;
  const window = useExchangeWindow(exchangeSlots, ref, follow, opening);
  const rewrapping = useCallback(() => follow.inRewrap(), [follow]);
  const resetEarlierIntent = useEarlierReach(ref, window.start === 0, rewrapping, props);
  const releaseFollow = useCallback(() => {
    resetEarlierIntent();
    // An explicit jump can move by exactly the height of the page just prepended. Don't let the
    // Chromium wheel-override guard in landSlice mistake that jump for a lost scroll correction.
    if (ref.current) resetReaderScroll(ref.current);
    follow.release();
  }, [resetEarlierIntent, follow]);
  const [finding, setFinding] = useState(false);
  const [findTarget, setFindTarget] = useState<SessionLinkTarget>();
  const findSeq = useRef(0);

  // Per-exchange subagent slices reused by slot key so ticks on one turn's subagents never invalidate historical exchanges.
  const exchangeSubagentsRef = useRef<Map<number, ExchangeSubagents> | undefined>(undefined);
  const exchangeSubagents = useMemo(() => {
    const next = new Map<number, ExchangeSubagents>();
    if (!byTurn.size) {
      exchangeSubagentsRef.current = next;
      return next;
    }
    const prev = exchangeSubagentsRef.current;
    for (const [ti, nodes] of byTurn) {
      const k = exchangeAt(starts, ti);
      if (k < 0) continue;
      const slot = exchangeSlots[k];
      if (!slot) continue;
      let map = next.get(slot.key) as Map<number, { nodes: SubagentSummary[]; all: SubagentSummary[] }> | undefined;
      if (!map) { map = new Map(); next.set(slot.key, map); }
      map.set(ti, { nodes, all: scopedAllByTurn.get(ti) ?? nodes });
    }
    if (prev) {
      for (const [slotKey, map] of next) {
        const old = prev.get(slotKey);
        if (old && old.size === map.size) {
          let same = true;
          for (const [ti, entry] of map) {
            const prevEntry = old.get(ti);
            if (!prevEntry || prevEntry.nodes !== entry.nodes || prevEntry.all !== entry.all) {
              same = false;
              break;
            }
          }
          if (same) next.set(slotKey, old);
        }
      }
    }
    exchangeSubagentsRef.current = next;
    return next;
  }, [byTurn, scopedAllByTurn, starts, exchangeSlots]);
  // A submitted prompt may already be visible below the active /compact turn.
  const lastTurn = turnOffset + turns.length - 1;
  let activeTurn = running ? lastTurn : -1;
  while (activeTurn >= turnOffset && turns[activeTurn - turnOffset]?.role !== 'agent') activeTurn--;
  if (activeTurn < turnOffset) activeTurn = -1;
  const activeExchange = exchangeAt(starts, activeTurn);
  const lastExchange = exchangeSlots.length - 1;

  // Keep the tail exchanges, the active exchange, and any exchange with running subagents mounted.
  // Stabilize the Set reference by key equality so streaming chunks do not re-trigger the recycler effect.
  const pinnedRef = useRef<Set<number> | undefined>(undefined);
  const pinnedExchanges = useMemo(() => {
    const pinned = new Set<number>();
    const tailFrom = Math.max(0, exchangeSlots.length - 4);
    for (let k = tailFrom; k < exchangeSlots.length; k++) pinned.add(exchangeSlots[k]!.key);
    if (activeExchange >= 0 && exchangeSlots[activeExchange]) pinned.add(exchangeSlots[activeExchange]!.key);
    if (subagents?.length) {
      for (const [ti, list] of byTurn) {
        if (list.some(s => s.state === 'running')) {
          const k = exchangeAt(starts, ti);
          if (k >= 0 && exchangeSlots[k]) pinned.add(exchangeSlots[k]!.key);
        }
      }
    }
    const prev = pinnedRef.current;
    if (prev && prev.size === pinned.size) {
      let same = true;
      for (const key of pinned) if (!prev.has(key)) { same = false; break; }
      if (same) return prev;
    }
    pinnedRef.current = pinned;
    return pinned;
  }, [exchangeSlots, activeExchange, subagents, byTurn, starts]);
  const metricKey = `${locale}|${fontSizes ?? ''}|${appearance.density}|${appearance.font}|${appearance.chatWidth}|${appearance.fold}`;
  const recycler = useExchangeRecycle(ref, body, {
    enabled: canWindowExchanges(exchangeSlots.length),
    pause: finding,
    pinned: pinnedExchanges,
    metricKey,
    rewrap: follow.rewrap,
  });
  const { showFrom, prepend } = window;
  const { reveal, recycled } = recycler;
  const firstKey = exchangeSlots[0]?.key;
  useLayoutEffect(() => {
    if (!beforePrepend) return;
    beforePrepend.current = chunk => {
      if (chunk.id !== session || chunk.from.turns !== earlier?.turns || chunk.from.blocks !== earlier.blocks) return;
      resetEarlierIntent();
      prepend();
      // A reader may have moved away from the head while the request was in flight. Its cut exchange
      // must not retain a placeholder measured before the blocks (or their prompt) landed.
      if (firstKey !== undefined && recycled.has(firstKey)) reveal([firstKey]);
    };
    return () => { beforePrepend.current = undefined; };
  }, [beforePrepend, session, earlier?.turns, earlier?.blocks, prepend, resetEarlierIntent, firstKey, recycled, reveal]);
  const revealExchange = useCallback((k: number, endK = k) => {
    showFrom(k);
    if (k < 0) return;
    const slots = slotsRef.current;
    const hi = Math.min(slots.length - 1, Math.max(k, endK) + 1);
    const keys: number[] = [];
    for (let i = Math.max(0, k - 1); i <= hi; i++) {
      keys.push(slots[i]!.key);
    }
    if (keys.length) reveal(keys);
  }, [showFrom, reveal]);
  if (searchBridge) {
    searchBridge.current = {
      seek: (search, ordinal) => {
        setFindTarget(search && session ? { sessionId: session, seq: --findSeq.current, locator: search, search, ordinal } : undefined);
      },
      mountAll: () => { window.showFrom(0); recycler.revealAll(); },
      setFinding,
      releaseFollow,
    };
  }
  const { focus, jump } = props;
  const focused = useRef<number>(undefined);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || focus === undefined || focused.current === focus) return;
    if (jump !== undefined) {
      const k = exchangeAt(starts, jump);
      if (k < 0 || jump > lastTurn) return;
      releaseFollow();
      // The target can still be outside the opening slice or replaced by a recycled spacer.
      if (k < window.start || recycled.has(starts[k]!)) {
        revealExchange(k);
        return;
      }
      el.querySelector<HTMLElement>(`[data-turn="${jump}"]`)?.scrollIntoView({ block: 'center' });
    } else if (focused.current !== undefined) el.scrollTop = el.scrollHeight;
    focused.current = focus;
  }, [focus, jump, starts, lastTurn, window.start, recycled, revealExchange, releaseFollow]);
  useSessionOutline(ref, session, turns, starts, turnOffset, running, { mount: turn => revealExchange(starts.indexOf(turn)), release: releaseFollow }, focus === undefined);
  // The context report's hover or pick lights its calls' rows here and dims the rest (chat/reportLink.ts)
  useReportLink(ref, body, { session, enabled: appearance.reportLink !== 'off', turns, turnOffset, starts, showFrom: revealExchange, release: releaseFollow });
  useLinkJump(ref, body, {
    session,
    // The find bar owns palette targets, including cancellation on query change or Escape.
    target: findTarget ?? (props.linkTarget?.search ? undefined : props.linkTarget),
    active: props.viewActive,
    turns,
    earlier,
    catchingUp,
    starts,
    windowStart: window.start,
    recycled,
    revealExchange,
    releaseFollow,
    onLoadEarlier: props.onLoadEarlier,
  });

  const canFork = Boolean(useContext(TurnActionsContext)?.fork);
  const forkAfter = forkedFrom && forkedFrom.turnIndex <= lastTurn ? exchangeAt(starts, forkedFrom.turnIndex) : -1;
  // The boundary is a sibling so the exchange's spacing still keys off its reply's action row.
  const boundary = useMemo(() => forkedFrom && <ForkBoundary origin={forkedFrom} agents={agents} agentId={agentId} />,
    [forkedFrom, agents, agentId]);
  const tailEndsWithActions = lastExchange !== forkAfter && endsWithTurnActions(exchangeSlots[lastExchange], activeTurn, canFork);
  // A window that leaves out its first exchange's prompt carries it (ViewEarlier.prompt): that exchange shows it as its
  // head, so the prompt sticks over a reply cut at the tail before loadEarlier reaches it
  const firstTurn = exchangeSlots[0]?.items[0]?.turn;
  const lead = earlier?.prompt && !(firstTurn?.role === 'user' && !firstTurn.auto) ? earlier.prompt : undefined;
  const renderedExchanges: ReactNode[] = [];
  for (let k = window.start; k < exchangeSlots.length; k++) {
    const slot = exchangeSlots[k]!;
    const recycledHeight = recycler.recycled.get(slot.key);
    renderedExchanges.push(<ExchangeSection key={slot.key} slot={slot} lead={k === 0 ? lead : undefined} partialTurn={k === 0 && earlier?.blocks ? turnOffset : undefined} exchangeRef={exchangeRef} watchExchange={recycler.watch}
      recycledHeight={recycledHeight} remounted={recycledHeight === undefined && recycler.wasRecycled(slot.key)}
      session={session} replayKey={replayKey}
      blobUrl={blobUrl} commands={commands} summons={summons} activeTurn={k === activeExchange ? activeTurn : -1}
      lastTurn={k === lastExchange ? lastTurn : -1} canFork={canFork} boundary={k === forkAfter ? boundary : undefined}
      subagents={exchangeSubagents.get(slot.key)} onInspect={onInspect}
      onPermission={onPermission} onFailureAction={k === lastExchange ? onFailureAction : undefined} />);
  }
  // The tail clearance equals the message gap, so the last message sits as far from the composer as from the message above it,
  // plus the floating connecting row's room when the tail holds no action row (`--thread-tail-room`, chat.css)
  return (
    <div ref={bodyRef} data-thread-body data-tail-actions={tailEndsWithActions || undefined} className={cn('pt-(--pad-y) flex w-full shrink-0 flex-col gap-msg pb-[calc(var(--msg-gap)+var(--thread-tail-room))]', wide ? 'thread-column' : 'mx-auto')}><FollowContext.Provider value={follow}><SkipContext.Provider value={exchangeRef}><RecyclePauseContext.Provider value={finding || !!findTarget}><StaticProseScrollContext.Provider value={captureStaticProseScroll}><QuietEntranceContext.Provider value={window.quiet}>
      {renderedExchanges}
    </QuietEntranceContext.Provider></StaticProseScrollContext.Provider></RecyclePauseContext.Provider></SkipContext.Provider></FollowContext.Provider></div>
  );
}

interface ExchangeTurn {
  ti: number;
  index: number;
  turn: Turn;
  previous: Turn | undefined;
  next: Turn | undefined;
}

interface ExchangeSlot {
  key: number;
  items: ExchangeTurn[];
}

interface ExchangeLayout {
  turns: Turn[];
  turnOffset: number;
  slots: ExchangeSlot[];
  starts: number[];
}

// Find the exchange containing a transcript index, including hidden turns between visible messages.
function exchangeAt(starts: number[], turn: number): number {
  let from = 0;
  let to = starts.length;
  while (from < to) {
    const mid = Math.floor((from + to) / 2);
    if (starts[mid]! <= turn) from = mid + 1;
    else to = mid;
  }
  return from - 1;
}

export function layoutExchanges(turns: Turn[], turnOffset: number, before?: ExchangeLayout): ExchangeLayout {
  let first = 0;
  let resume = -1;
  if (before?.turnOffset === turnOffset) {
    if (turns === before.turns) return before;
    const limit = Math.min(turns.length, before.turns.length);
    while (first < limit && turns[first] === before.turns[first]) first++;
    if (first === turns.length && first === before.turns.length) return before;
    // The exchange ending just before the change may join the next turn.
    resume = exchangeAt(before.starts, turnOffset + first - 1);
  }
  const slots = before && resume > 0 ? before.slots.slice(0, resume) : [];
  const end = turnOffset + turns.length;
  let suffixExchange = -1;
  if (before && end === before.turnOffset + before.turns.length) {
    // A prepend, including blocks of a cut turn, leaves a reference-identical suffix at the same session indices.
    // Only the seam can regroup. A typed prompt still starts its own exchange unless it now follows an executing plan.
    let suffix = end;
    const lower = Math.max(turnOffset + first, before.turnOffset);
    while (suffix > lower && turns[suffix - 1 - turnOffset] === before.turns[suffix - 1 - before.turnOffset]) suffix--;
    if (suffix < end) {
      const k = exchangeAt(before.starts, suffix);
      const local = suffix - turnOffset;
      const turn = turns[local]!;
      suffixExchange = k + 1;
      if (before.starts[k] === suffix && turn.role === 'user' && !turn.auto && !planExecutionId(turn, turns[local - 1])) suffixExchange = k;
    }
  }
  const reuseAt = before?.slots[suffixExchange]?.key;
  let index = 0;
  let slot: ExchangeSlot | undefined;
  for (let ti = before?.slots[resume]?.key ?? turnOffset; ti < end; ti++) {
    if (before && ti === reuseAt) {
      for (let k = suffixExchange; k < before.slots.length; k++) slots.push(before.slots[k]!);
      break;
    }
    const local = ti - turnOffset;
    const turn = turns[local]!;
    const previous = turns[local - 1];
    if (planExecutionId(turn, previous)) continue;
    // A typed prompt sticks within its own exchange. Automatic commands stay in the preceding exchange.
    if (!slot || (turn.role === 'user' && !turn.auto)) {
      slot = { key: ti, items: [] };
      slots.push(slot);
      index = 0;
    }
    slot.items.push({ ti, index, turn, previous: turn.role === 'agent' ? previous : undefined, next: turn.role === 'agent' ? turns[local + 1] : undefined });
    index = Math.min(index + (turn.role === 'agent' ? turn.blocks.length + 1 : 1), STAGGER_CAP);
  }
  const oldStarts = before?.starts;
  const starts = oldStarts?.length === slots.length && slots.every((s, k) => s.key === oldStarts[k]) ? oldStarts : slots.map(s => s.key);
  return { turns, turnOffset, slots, starts };
}

type ExchangeSubagents = ReadonlyMap<number, { nodes: SubagentSummary[]; all: SubagentSummary[] }>;

interface ExchangeSectionProps extends Pick<ThreadProps, 'session' | 'replayKey' | 'blobUrl' | 'commands' | 'summons' | 'onInspect' | 'onPermission' | 'onFailureAction'> {
  slot: ExchangeSlot;
  // The typed prompt the window left out ahead of this exchange, shown as its head
  lead?: ViewEarlier['prompt'];
  activeTurn: number;
  lastTurn: number;
  canFork: boolean;
  subagents?: ExchangeSubagents;
  partialTurn?: number;
  exchangeRef: ReturnType<typeof useExchangeSkip>;
  watchExchange: (key: number, el: HTMLElement | null) => void;
  recycledHeight?: number;
  remounted?: boolean;
  boundary?: ReactNode;
}

function QuietRemount({ active, children }: { active: boolean; children: ReactNode }) {
  const outer = useContext(QuietEntranceContext);
  const mounting = useRef(active);
  const [quiet] = useState(() => ({ get current() { return mounting.current || outer.current; } }));
  useLayoutEffect(() => { mounting.current = false; }, []);
  return <QuietEntranceContext.Provider value={quiet}>{children}</QuietEntranceContext.Provider>;
}

const ExchangeSection = memo(function ExchangeSection({ slot, lead, partialTurn, exchangeRef, watchExchange, recycledHeight, remounted, session, replayKey, blobUrl, commands, summons,
  activeTurn, lastTurn, canFork, subagents, onInspect, onPermission, onFailureAction, boundary }: ExchangeSectionProps) {
  const recycled = recycledHeight !== undefined;
  const sectionEl = useRef<HTMLElement | null>(null);
  // Keep the recycler's ref stable across recycled toggles so React does not detach and drop its measured height.
  const sectionRef = useCallback((el: HTMLElement | null) => {
    sectionEl.current = el;
    watchExchange(slot.key, el);
    return () => {
      if (sectionEl.current === el) sectionEl.current = null;
      watchExchange(slot.key, null);
    };
  }, [watchExchange, slot.key]);
  // Only apply content-visibility skipping while mounted; recycling clears data-seen without detaching sectionRef.
  useLayoutEffect(() => {
    const el = sectionEl.current;
    if (recycled || !el) return;
    return exchangeRef(el) || undefined;
  }, [recycled, exchangeRef]);
  const messages: ReactNode[] = [];
  let endsWithActions = false;
  if (lead && !recycled) {
    messages.push(<HistoryMessage key={lead.index} turn={lead.turn} turnIndex={lead.index} index={0} blobUrl={blobUrl} commands={commands} summons={summons} />);
    messages.push(<PromptActions key={`actions${lead.index}`} session={session} turn={lead.index} text={lead.turn.text} />);
  }
  for (const { ti, index, turn, previous, next } of slot.items) {
    if (turn.role === 'user') {
      if (clearsActions(turn)) endsWithActions = false;
      if (!recycled) {
        // Key by slot index so an edited prompt finishes its height glide even when its id changes.
        messages.push(<HistoryMessage key={ti} turn={turn} turnIndex={ti} index={index} blobUrl={blobUrl} commands={commands} summons={summons} />);
        // Plugin buttons under a typed prompt (the prompt.actions slot); nothing renders without one.
        if (!turn.auto) messages.push(<PromptActions key={`actions${ti}`} session={session} turn={ti} text={turn.text} />);
      }
      continue;
    }
    const compacting = isCompacting(previous);
    // A continued reply drops its action row, including when it is woken by summoned agents' reports.
    const switchedAway = joinsReply(next);
    const switchedIn = joinsReply(previous);
    const afterRows = switchedIn && previous.autoReason === 'subagents' && !isContinue(previous);
    // The engine's /compact row hugs the reply's action row instead of getting a message gap.
    const afterActions = compacting && previous.auto === true && endsWithActions;
    const running = ti === activeTurn && !turn.stop;
    endsWithActions = hasActions(turn, switchedAway, running, compacting, canFork);
    if (recycled) continue;
    const last = ti === lastTurn;
    const entry = subagents?.get(ti);
    // Key the fold memory by session, position and start time. A replacement reply gets a new React key.
    const memoryKey = replayKey !== undefined ? `${replayKey}:${ti}:${turn.startedAt ?? ''}` : undefined;
    const agentKey = previous?.role === 'user' && previous.id ? `a:${ti}:${previous.id}` : `a:${ti}:${turn.startedAt ?? ''}`;
    messages.push(<AgentMessage key={agentKey} turn={turn} index={index} compacting={compacting} running={running} onPermission={onPermission} memoryKey={memoryKey}
      turnIndex={ti} last={last} partial={ti === partialTurn} settings={previous?.role === 'user' ? previous.settings : undefined} actions={!switchedAway} joined={afterRows || afterActions ? 'rows' : switchedIn}
      subagents={entry?.nodes} allSubagents={entry?.all} onInspect={onInspect} onFailureAction={last ? onFailureAction : undefined} />);
  }
  // Paint containment keeps fold changes local. The clip extends to the row hit areas and card shadows,
  // and the top stays put for the sticky-prompt sentinel. The action row pulls the next exchange up.
  return (
    <Fragment>
      <section ref={sectionRef} data-exchange data-exchange-start={slot.key} data-ends-actions={endsWithActions || undefined} data-recycled={recycled || undefined}
        style={recycled ? { height: `${recycledHeight}px` } : undefined}
        className="relative -ml-hit -mr-hit-end -mb-hit flex min-w-0 flex-col gap-msg pl-hit pr-hit-end pb-hit contain-paint data-[ends-actions]:-mb-[calc(var(--spacing-hit)+var(--msg-gap)-var(--spacing-turn-actions-below))]">
        {!recycled && (remounted ? <QuietRemount active>{messages}</QuietRemount> : messages)}
      </section>
      {boundary}
    </Fragment>
  );
});

function isCompacting(turn: Turn | undefined): turn is UserTurn {
  return turn?.role === 'user' && typeof turn.text === 'string' && /^\/compact(?:\s|$)/.test(turn.text.trim());
}

function joinsReply(turn: Turn | undefined): turn is UserTurn {
  return turn?.role === 'user' && (isContinue(turn) || turn.autoReason === 'subagents');
}

function clearsActions(turn: UserTurn): boolean {
  return !turn.auto || !!turn.id?.startsWith('side:') || (turn.autoReason === 'subagents' && typeof turn.text === 'string' && shownReports(turn.text).length > 0);
}

function hasActions(turn: AgentTurn, switchedAway: boolean, running: boolean, compacting: boolean, canFork: boolean): boolean {
  return !switchedAway && !running && !compacting && showsTurnActions(turn, canFork);
}

// Whether any turn in `turns` can currently be forked (mirrors rust `session_manager::fork::last_forkable_turn`).
export function hasForkableTurn(turns: readonly Turn[], running: boolean): boolean {
  const activeTurn = running ? turns.length - 1 : -1;
  for (let i = turns.length - 1; i >= 0; i--) {
    const turn = turns[i];
    if (!turn || turn.role !== 'agent') continue;
    if (hasActions(turn, joinsReply(turns[i + 1]), i === activeTurn && !turn.stop, isCompacting(turns[i - 1]), true)) return true;
  }
  return false;
}

// WKWebView does not invalidate the tail spacing when a sibling is appended after an action row.
function endsWithTurnActions(slot: ExchangeSlot | undefined, activeTurn: number, canFork: boolean): boolean {
  if (!slot) return false;
  for (let i = slot.items.length - 1; i >= 0; i--) {
    const { ti, turn, previous, next } = slot.items[i]!;
    if (turn.role === 'agent') return hasActions(turn, joinsReply(next), ti === activeTurn && !turn.stop, isCompacting(previous), canFork);
    if (clearsActions(turn)) return false;
  }
  return false;
}

// A hidden turn that carries the turn before it on (after an account switch, Retry after a failure with output, the
// workspace gate sending its findings back, an active goal's next turn, or the sidekick's reply alone coming back: its
// relay's handback row already shows the return)
export function isContinue(turn: UserTurn): boolean {
  return turn.auto === true && (turn.autoReason === 'accountSwitch' || turn.autoReason === 'retry' || turn.autoReason === 'gate' || (turn.autoReason === 'goal' && turn.goalContinue === true)
    || (turn.autoReason === 'subagents' && !turn.id?.startsWith('side:') && typeof turn.text === 'string' && shownReports(turn.text).length === 0));
}
