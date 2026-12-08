import { Fragment, memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { flushSync } from 'react-dom';
import type { AgentId, AgentInfo, AgentTurn, ForkOrigin, FailureAction, SlashCommand, Turn, UserTurn } from '@acpira/shared/transcript';
import type { SubagentSummary } from '@acpira/shared/subagents';
import { useAppearance } from '../appearance';
import { useLocale } from '../i18n';
import { cn } from '../ui/cn';
import { useMergedRefs } from '../ui/mergeRefs';
import { QuietEntranceContext } from '../ui/Row';
import { FollowContext, useBottomFollow } from '../chat/useBottomFollow';
import { captureSliceScroll, landSlice, readerScrolling, resetReaderScroll, type SliceScroll } from '../chat/sliceScroll';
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

interface ThreadProps {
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
  // Offers "Set as goal" under the last typed prompt (absent: no goal can be set now)
  // The button is expected once the starting agent reports its goal capability: keep its room meanwhile
  searchBridge?: RefObject<ThreadSearchBridge | undefined>;
}

// Entrance stagger caps out at the 12th block, so long sessions don't take seconds
const STAGGER_CAP = 12;

// Long transcripts mount the tail exchanges first so the viewport paints within one frame on session switch,
// then prepend earlier exchanges in frame slices while keeping the scroll position anchored. A slice is a count of
// exchanges, and in the largest transcripts one exchange can hold hundreds of KB of tool output: 14 at a time made the
// frames after a switch to a 13 MB session take ~45 ms in WebKit, 6 keep them near 25 ms
const EXCHANGE_WINDOW_THRESHOLD = 10;
const INITIAL_EXCHANGES = 8;
const EXCHANGE_SLICE = 6;

function canWindowExchanges(count: number): boolean {
  return count > EXCHANGE_WINDOW_THRESHOLD
    && typeof requestAnimationFrame === 'function'
    && !/jsdom/i.test(globalThis.navigator?.userAgent ?? '');
}

function useExchangeWindow(
  count: number,
  scrollerRef: RefObject<HTMLDivElement | null>,
  follow: { readonly value: boolean },
  opening: { readonly current: boolean },
) {
  const [start, setStart] = useState(() => canWindowExchanges(count) ? count - INITIAL_EXCHANGES : 0);
  const slicing = useRef(false);
  const [quiet] = useState(() => ({ get current() { return opening.current || slicing.current; } }));
  const before = useRef<SliceScroll | undefined>(undefined);

  useEffect(() => {
    if (start <= 0) return;
    let frame2 = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const land = () => {
      const scroller = scrollerRef.current;
      // A scroll the reader has in flight would not survive the offset moving under it: look again next frame
      if (scroller && readerScrolling(scroller)) {
        frame2 = requestAnimationFrame(() => { timer = setTimeout(land, 0); });
        return;
      }
      before.current = scroller ? captureSliceScroll(scroller, follow.value) : undefined;
      slicing.current = true;
      flushSync(() => setStart(cur => Math.max(0, cur - EXCHANGE_SLICE)));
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
  }, [start, scrollerRef, follow]);

  useLayoutEffect(() => {
    slicing.current = false;
    const kept = before.current;
    before.current = undefined;
    if (!kept) return;
    landSlice(kept);
  }, [start]);

  const effectiveStart = start > 0 ? Math.min(start, Math.max(0, count - INITIAL_EXCHANGES)) : 0;
  // Mount every exchange from `k` on now (a plugin's scrollTo an exchange not reached yet)
  const showFrom = useCallback((k: number) => { if (k >= 0) setStart(cur => Math.min(cur, k)); }, []);
  return { start: effectiveStart, quiet, showFrom };
}

export const Thread = memo(function Thread(props: ThreadProps) {
  // Replacing the scrollport detaches its WebKit tile backing on every switch. Key only the transcript so it gets
  // fresh follow, windowing and recycle state without replacing the scroll layer.
  // The right padding gives the scrollbar gutter back, aligning the transcript with the header and dock.
  // Focusable so a press takes focus from the composer: VS Code refocuses the last focused element before ⌘C
  // when the body has focus (pre/index.html, 1.143), which moved the selection into the composer and copied nothing.
  return (
    <div data-thread tabIndex={-1} className="thread-fade scroll-stable flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto pl-dock pr-dock-gutter outline-none [overflow-anchor:none]">
      <Fragment key={props.session}>
        <ThreadContent key={props.replayKey} {...props} />
      </Fragment>
    </div>
  );
});

// Conversation flow: stick-to-bottom following happens on transcript changes (new content / streaming growth) and on async growth
// (images, diagrams) until the user touches the thread; user actions like expand / collapse never touch the scroll position —
// the toggle under the mouse stays put while the content below it moves. Scrolling away from the bottom releases the follow; scrolling back to the bottom restores it
function ThreadContent({ session, fontSizes, turns, running, wide, replayKey, catchingUp, blobUrl, contentRef, commands, summons, subagents, forkedFrom, agents, agentId, onInspect, onPermission, onFailureAction, searchBridge }: ThreadProps) {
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
  const lastPrompt = useMemo(() => {
    for (let i = turns.length - 1; i >= 0; i--) if (turns[i]!.role === 'user') return turns[i];
    return undefined;
  }, [turns]);
  const follow = useBottomFollow(ref, body, replayKey, [turns, running], lastPrompt);
  // Exchanges out of sight skip style, layout and paint once laid out at their real size (chat/exchangeSkip.ts)
  const exchangeRef = useExchangeSkip(appearance, locale, fontSizes, follow.rewrap, follow.setStale);
  // Fade the lower edge while the reader is scrolled away from the bottom (thread-fade): text leaving the view above a
  // borderless dock row (the connecting notice) dissolves instead of being cut off flat. Driven by the follow state rather
  // than useScrollFade, whose content observer would flash the fade for a frame on every streamed chunk before the re-pin
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const sync = () => el.toggleAttribute('data-more-below', !follow.value);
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
  const layout = layoutExchanges(turns, layoutRef.current);
  useLayoutEffect(() => { layoutRef.current = layout; }, [layout]);
  const { slots: exchangeSlots, starts } = layout;
  const slotsRef = useRef(exchangeSlots);
  slotsRef.current = exchangeSlots;
  const window = useExchangeWindow(exchangeSlots.length, ref, follow, opening);
  const [finding, setFinding] = useState(false);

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
  const lastTurn = turns.length - 1;
  let activeTurn = running ? lastTurn : -1;
  while (activeTurn >= 0 && turns[activeTurn]?.role !== 'agent') activeTurn--;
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
  const { showFrom } = window;
  const { reveal } = recycler;
  const revealExchange = useCallback((k: number) => {
    showFrom(k);
    if (k < 0) return;
    const slots = slotsRef.current;
    const keys: number[] = [];
    for (let i = Math.max(0, k - 1); i <= Math.min(slots.length - 1, k + 1); i++) {
      keys.push(slots[i]!.key);
    }
    if (keys.length) reveal(keys);
  }, [showFrom, reveal]);
  if (searchBridge) {
    searchBridge.current = {
      mountAll: () => { window.showFrom(0); recycler.revealAll(); },
      setFinding,
      releaseFollow: () => follow.release(),
    };
  }
  useSessionOutline(ref, session, turns, starts, running, { mount: turn => revealExchange(starts.indexOf(turn)), release: () => follow.release() });
  // The context report's hover or pick lights its calls' rows here and dims the rest (chat/reportLink.ts)
  useReportLink(ref, body, { session, enabled: appearance.reportLink !== 'off', turns, starts, showFrom: revealExchange, release: () => follow.release() });

  const canFork = Boolean(useContext(TurnActionsContext)?.fork);
  const forkAfter = forkedFrom ? exchangeAt(starts, forkedFrom.turnIndex) : -1;
  // The boundary is a sibling so the exchange's spacing still keys off its reply's action row.
  const boundary = useMemo(() => forkedFrom && <ForkBoundary origin={forkedFrom} agents={agents} agentId={agentId} />,
    [forkedFrom, agents, agentId]);
  const tailEndsWithActions = lastExchange !== forkAfter && endsWithTurnActions(exchangeSlots[lastExchange], activeTurn, canFork);
  const renderedExchanges: ReactNode[] = [];
  for (let k = window.start; k < exchangeSlots.length; k++) {
    const slot = exchangeSlots[k]!;
    const recycledHeight = recycler.recycled.get(slot.key);
    renderedExchanges.push(<ExchangeSection key={slot.key} slot={slot} exchangeRef={exchangeRef} watchExchange={recycler.watch}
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
    <div ref={bodyRef} data-thread-body data-tail-actions={tailEndsWithActions || undefined} className={cn('pt-(--pad-y) flex w-full shrink-0 flex-col gap-msg pb-[calc(var(--msg-gap)+var(--thread-tail-room))]', wide ? 'thread-column' : 'mx-auto')}><FollowContext.Provider value={follow}><SkipContext.Provider value={exchangeRef}><RecyclePauseContext.Provider value={finding}><QuietEntranceContext.Provider value={window.quiet}>
      {renderedExchanges}
    </QuietEntranceContext.Provider></RecyclePauseContext.Provider></SkipContext.Provider></FollowContext.Provider></div>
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

function layoutExchanges(turns: Turn[], before?: ExchangeLayout): ExchangeLayout {
  if (turns === before?.turns) return before;
  let first = 0;
  if (before) {
    const limit = Math.min(turns.length, before.turns.length);
    while (first < limit && turns[first] === before.turns[first]) first++;
    if (first === turns.length && first === before.turns.length) return before;
  }
  // Rebuild the exchange ending just before the change too: its final reply may join the next turn.
  const resume = before ? exchangeAt(before.starts, first - 1) : -1;
  const oldSlot = before?.slots[resume];
  const slots = before && resume > 0 ? before.slots.slice(0, resume) : [];
  let index = oldSlot?.items[0]?.index ?? 0;
  let slot: ExchangeSlot | undefined;
  for (let ti = oldSlot?.key ?? 0; ti < turns.length; ti++) {
    const turn = turns[ti]!;
    const previous = turns[ti - 1];
    if (planExecutionId(turn, previous)) continue;
    // A typed prompt sticks within its own exchange. Automatic commands stay in the preceding exchange.
    if (!slot || (turn.role === 'user' && !turn.auto)) {
      slot = { key: ti, items: [] };
      slots.push(slot);
    }
    slot.items.push({ ti, index, turn, previous, next: turns[ti + 1] });
    index = Math.min(index + (turn.role === 'agent' ? turn.blocks.length + 1 : 1), STAGGER_CAP);
  }
  let k = Math.max(0, resume);
  while (k < slots.length && slots[k]!.key === before?.starts[k]) k++;
  const starts = before && k === slots.length && k === before.starts.length ? before.starts : slots.map(s => s.key);
  return { turns, slots, starts };
}

type ExchangeSubagents = ReadonlyMap<number, { nodes: SubagentSummary[]; all: SubagentSummary[] }>;

interface ExchangeSectionProps extends Pick<ThreadProps, 'session' | 'replayKey' | 'blobUrl' | 'commands' | 'summons' | 'onInspect' | 'onPermission' | 'onFailureAction'> {
  slot: ExchangeSlot;
  activeTurn: number;
  lastTurn: number;
  canFork: boolean;
  subagents?: ExchangeSubagents;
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

const ExchangeSection = memo(function ExchangeSection({ slot, exchangeRef, watchExchange, recycledHeight, remounted, session, replayKey, blobUrl, commands, summons,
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
      turnIndex={ti} last={last} settings={previous?.role === 'user' ? previous.settings : undefined} actions={!switchedAway} joined={afterRows || afterActions ? 'rows' : switchedIn}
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
  return turn?.role === 'user' && /^\/compact(?:\s|$)/.test(turn.text.trim());
}

function joinsReply(turn: Turn | undefined): turn is UserTurn {
  return turn?.role === 'user' && (isContinue(turn) || turn.autoReason === 'subagents');
}

function clearsActions(turn: UserTurn): boolean {
  return !turn.auto || (turn.autoReason === 'subagents' && shownReports(turn.text).length > 0);
}

function hasActions(turn: AgentTurn, switchedAway: boolean, running: boolean, compacting: boolean, canFork: boolean): boolean {
  return !switchedAway && !running && !compacting && showsTurnActions(turn, canFork);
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
    || (turn.autoReason === 'subagents' && shownReports(turn.text).length === 0));
}
