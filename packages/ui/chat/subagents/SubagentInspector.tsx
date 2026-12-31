import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ArrowLeft, Square, Unplug, X } from 'lucide-react';
import type { SubagentSummary } from '@acpira/shared/subagents';
import type { FullDiffSource, QuestionBlock, TextBlock, Turn, TurnSettings, UserTurn } from '@acpira/shared/transcript';
import { useAppearance } from '../../appearance';
import { t, useLocale } from '../../i18n';
import { cn } from '../../ui/cn';
import { IconButton } from '../../ui/Button';
import { QuietEntranceContext, Row } from '../../ui/Row';
import { Shimmer } from '../../ui/Shimmer';
import { AgentMessage, UserMessage } from '../Turns';
import { Questions, type OnAnswer } from '../Questions';
import { Prose, StaticProseScrollContext } from '../../markdown/Prose';
import { HistoryContext } from '../HistoryMessage';
import { TurnActionsContext } from '../TurnActions';
import { FollowContext, useBottomFollow } from '../useBottomFollow';
import { SkipContext, useExchangeSkip } from '../exchangeSkip';
import { RecyclePauseContext, useExchangeRecycle } from '../exchangeRecycle';
import { captureSliceScroll, landSlice } from '../sliceScroll';
import { showsTurnActions } from '../turnOutcome';
import { CommandStopContext, DiffSourceContext } from '../../markdown/fileLinks';
import { receiptOnly, resumedAgent, secondLine, subagentTitle } from './subagentState';
import { macOS, useDesktop } from '../../desktop';

interface InspectorProps {
  node: SubagentSummary;
  // The observed child's transcript; absent until the host answers observeSubagent
  transcript?: { turns: Turn[]; running: boolean; rev: number; catchingUp?: boolean };
  onClose: () => void;
  onCancel?: () => void;
  onPermission: (blockId: string, optionId: string) => void;
  // The child's open question card — the overlay makes the main thread inert, so the card renders here too
  question?: QuestionBlock;
  questionKey?: string;
  onAnswer?: OnAnswer;
  mode: 'docked' | 'overlay';
  // Editor panel: the column caps at --content-w like the main thread
  wide?: boolean;
  blobUrl?: (blob: string) => string;
  // Full diff texts from this child's transcript. Replaces the session's lookup for everything inside the inspector
  // (undefined included), so a tool call id the child shares with its parent never resolves to the parent's diff
  diffSource?: (toolCallId: string, nth: number) => Promise<FullDiffSource | undefined>;
  // A running command row here stops that child's own process. Replaces the session's CommandStopContext (undefined
  // included), so a child's row never targets the parent's process or collides with its tool call ids
  stopCommand?: (toolCallId: string) => void;
}

// Read-only drill-down for one delegated child: the parent's delegation row opens this, and nothing
// inside it steers the session except cancelling the child or stopping one of its running commands.
export const SubagentInspector = memo(function SubagentInspector(p: InspectorProps) {
  useLocale();
  const { node, mode } = p;
  const desktop = useDesktop();
  const root = useRef<HTMLDivElement>(null);
  // Captured at render time: child effects (the question card) run before ours and steal focus,
  // so by mount time activeElement is already inside this pane.
  const opener = useRef<Element | null>(document.activeElement);
  useEffect(() => { root.current?.focus({ preventScroll: true }); }, [node.id]);
  useEffect(() => () => {
    const el = opener.current;
    // The inert ancestor clears in the same commit — the next frame is the first moment focus can land
    if (el instanceof HTMLElement && el.isConnected) requestAnimationFrame(() => el.focus({ preventScroll: true }));
  }, []);
  const title = subagentTitle(node, t);
  const cancelable = node.state === 'running' && node.controls.cancel && p.onCancel !== undefined;
  const cancelLabel = t(node.cancelRequested ? 'subagents.cancelling' : 'subagents.cancel');
  // The overlay's back arrow always leads; the docked pane's close follows the platform like the tool panel's tabs
  // (ToolPanel TabButton): leading on macOS, trailing elsewhere
  const closeAtEnd = mode === 'docked' && !macOS;
  const close = (
    <IconButton className={closeAtEnd ? '-mr-1.5' : '-ml-1.5'} onClick={p.onClose} aria-label={t('subagents.back')} title={t('subagents.back')}>
      {mode === 'overlay' ? <ArrowLeft strokeWidth={1.5} /> : <X strokeWidth={1.5} />}
    </IconButton>
  );
  return (
    <div
      ref={root}
      tabIndex={-1}
      className="flex h-full min-h-0 flex-col outline-none"
      onKeyDown={e => {
        if (e.key === 'Escape' && !e.defaultPrevented) { e.stopPropagation(); p.onClose(); }
      }}
    >
      {/* Same shape as the main Header, which the overlay covers: back / close, the child's title, cancel on the right
          (the docked close trails after cancel off macOS).
          Ancestry and the graph live behind the composer's subagent entry. The icon bites into the page margin like the
          Header's trailing icons, so the arrow sits on the column edge */}
      {/* Desktop: the window's header line, without its rule, dragging the window like the sheet's header. The overlay is
          that header (data-sheet-header: the title row's and the corner toggle's room); the docked pane's ends come from
          desktop.css (--pane-lead / --pane-trail on the pane) */}
      <div data-sheet-header={(desktop && mode === 'overlay') || undefined} data-drag-region={desktop || undefined}
        className={cn('flex h-hdr shrink-0 items-center gap-gap pt-(--hdr-drop)',
          !desktop ? 'px-page shadow-[inset_0_-1px_0_0_var(--line)]'
            : mode === 'overlay' ? 'pr-(--sheet-trail) pl-(--sheet-lead)' : 'pr-(--pane-trail) pl-(--pane-lead)')}>
        {!closeAtEnd && close}
        <span className="min-w-0 flex-1 truncate text-2 font-medium text-fg-strong" title={title}>{title}</span>
        {cancelable && (
          <IconButton onClick={p.onCancel} disabled={node.cancelRequested} aria-label={cancelLabel} title={cancelLabel}
            className="disabled:cursor-not-allowed disabled:opacity-50">
            <Square strokeWidth={1.5} />
          </IconButton>
        )}
        {closeAtEnd && close}
      </div>
      <DiffSourceContext.Provider value={p.diffSource}>
        <CommandStopContext.Provider value={p.stopCommand}>
          <SessionTab key={node.id} node={node} transcript={p.transcript} wide={p.wide} blobUrl={p.blobUrl}
            onPermission={p.onPermission} question={p.question} questionKey={p.questionKey} onAnswer={p.question ? p.onAnswer : undefined} />
        </CommandStopContext.Provider>
      </DiffSourceContext.Provider>
    </div>
  );
});

const captureInspectorProseScroll = (scroller: HTMLElement) => {
  const kept = captureSliceScroll(scroller, false);
  return kept ? () => { landSlice(kept); } : undefined;
};

// Recycle settled earlier rounds once a multi-round child has more than three exchanges.
const INSPECTOR_RECYCLE_MIN = 4;

function canRecycleInspectorExchanges(count: number): boolean {
  return count >= INSPECTOR_RECYCLE_MIN
    && typeof requestAnimationFrame === 'function'
    && !/jsdom/i.test(globalThis.navigator?.userAgent ?? '');
}

interface InspectorTurnItem {
  ti: number;
  turn: Turn;
  settings: TurnSettings | undefined;
}

interface InspectorExchangeSlot {
  key: number;
  items: InspectorTurnItem[];
}

interface InspectorLayout {
  turns: Turn[];
  slots: InspectorExchangeSlot[];
  starts: number[];
}

// Group child turns into per-round exchanges while preserving untouched earlier slot references across subagentPatch ticks.
function layoutInspectorExchanges(turns: Turn[], before?: InspectorLayout): InspectorLayout {
  if (before && before.turns === turns) return before;
  let first = 0;
  let resume = -1;
  if (before) {
    const limit = Math.min(turns.length, before.turns.length);
    while (first < limit && turns[first] === before.turns[first]) first++;
    if (first === turns.length && first === before.turns.length) return before;
    for (let k = before.starts.length - 1; k >= 0; k--) {
      if (before.starts[k]! <= Math.max(0, first - 1)) {
        resume = k;
        break;
      }
    }
  }
  const slots = before && resume > 0 ? before.slots.slice(0, resume) : [];
  let slot: InspectorExchangeSlot | undefined;
  for (let ti = before?.slots[resume]?.key ?? 0; ti < turns.length; ti++) {
    const turn = turns[ti]!;
    if (turn.role === 'user' && turn.auto) continue;
    if (!slot || turn.role === 'user') {
      slot = { key: ti, items: [] };
      slots.push(slot);
    }
    slot.items.push({ ti, turn, settings: turn.role === 'agent' ? previousSettings(turns, ti) : undefined });
  }
  const oldStarts = before?.starts;
  const starts = oldStarts?.length === slots.length && slots.every((s, k) => s.key === oldStarts[k]) ? oldStarts : slots.map(s => s.key);
  return { turns, slots, starts };
}

function QuietRemount({ active, children }: { active: boolean; children: ReactNode }) {
  const outer = useContext(QuietEntranceContext);
  const mounting = useRef(active);
  const [quiet] = useState(() => ({ get current() { return mounting.current || outer.current; } }));
  useLayoutEffect(() => { mounting.current = false; }, []);
  return <QuietEntranceContext.Provider value={quiet}>{children}</QuietEntranceContext.Provider>;
}

interface InspectorExchangeSectionProps {
  slot: InspectorExchangeSlot;
  nodeId: string;
  leadTask?: string;
  running: boolean;
  lastAgent: number;
  lastTurn: number;
  hasFollowing: boolean;
  blobUrl?: (blob: string) => string;
  onPermission: (blockId: string, optionId: string) => void;
  exchangeRef: ReturnType<typeof useExchangeSkip>;
  watchExchange: (key: number, el: HTMLElement | null) => void;
  recycledHeight?: number;
  remounted?: boolean;
}

const InspectorExchangeSection = memo(function InspectorExchangeSection({
  slot, nodeId, leadTask, running, lastAgent, lastTurn, hasFollowing, blobUrl, onPermission,
  exchangeRef, watchExchange, recycledHeight, remounted,
}: InspectorExchangeSectionProps) {
  const recycled = recycledHeight !== undefined;
  const sectionEl = useRef<HTMLElement | null>(null);
  const sectionRef = useCallback((el: HTMLElement | null) => {
    sectionEl.current = el;
    watchExchange(slot.key, el);
    return () => {
      if (sectionEl.current === el) sectionEl.current = null;
      watchExchange(slot.key, null);
    };
  }, [watchExchange, slot.key]);
  useLayoutEffect(() => {
    const el = sectionEl.current;
    if (recycled || !el) return;
    return exchangeRef(el) || undefined;
  }, [recycled, exchangeRef]);
  const lastItem = slot.items.at(-1);
  const endsWithActions = hasFollowing
    && lastItem?.turn.role === 'agent'
    && !(running && lastItem.ti === lastAgent)
    && showsTurnActions(lastItem.turn, false);
  const messages: ReactNode[] = [];
  if (!recycled) {
    if (leadTask !== undefined) messages.push(<TaskCard key="task" task={leadTask} />);
    for (const { ti, turn, settings } of slot.items) {
      if (turn.role === 'agent') {
        messages.push(
          <AgentMessage
            key={ti}
            turn={turn}
            index={ti}
            running={running && ti === lastAgent}
            onPermission={onPermission}
            memoryKey={`sub:${nodeId}:${ti}`}
            turnIndex={ti}
            last={ti === lastTurn}
            settings={settings}
          />,
        );
      } else {
        messages.push(
          <div key={ti} data-part="user-message" data-turn={ti} className="flex min-w-0 flex-col">
            <UserMessage turn={turn} index={ti} blobUrl={blobUrl} />
          </div>,
        );
      }
    }
  }
  return (
    <section
      ref={sectionRef}
      data-exchange
      data-exchange-start={slot.key}
      data-ends-actions={endsWithActions || undefined}
      data-recycled={recycled || undefined}
      style={recycled ? { height: `${recycledHeight}px` } : undefined}
      className="relative -ml-hit -mr-hit-end -mb-hit flex min-w-0 flex-col gap-msg pl-hit pr-hit-end pb-hit contain-paint data-[ends-actions]:-mb-[calc(var(--spacing-hit)+var(--msg-gap)-var(--spacing-turn-actions-below))]"
    >
      {!recycled && (remounted ? <QuietRemount active>{messages}</QuietRemount> : messages)}
    </section>
  );
});

const EMPTY_TURNS: Turn[] = [];

// A parent stream update leaves the observed child's history alone, including the user's scroll position.
const SessionTab = memo(function SessionTab({ node, transcript, onPermission, question, questionKey, onAnswer, wide, blobUrl }: Pick<InspectorProps, 'node' | 'transcript' | 'onPermission' | 'question' | 'questionKey' | 'onAnswer' | 'wide' | 'blobUrl'>) {
  const locale = useLocale();
  const appearance = useAppearance();
  const scroll = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  // Like Thread: the first transcript and the first reply after re-observing a cached child are restored history.
  // Children read the flag before this layout effect clears it, so only later live updates play entrances/text pacing.
  const opening = useRef(true);
  useLayoutEffect(() => { opening.current = transcript === undefined || transcript.turns.length === 0 || !!transcript.catchingUp; });
  // Stick to the bottom while the child streams, exactly like the main thread; scrolling up releases the follow
  const follow = useBottomFollow(scroll, body, undefined, [transcript?.turns, transcript?.running]);
  // Exchanges and process chunks out of sight skip style, layout and paint once laid out at their real size
  const exchangeRef = useExchangeSkip(appearance, locale, undefined, follow.rewrap, follow.setStale);
  // Edge fades (pane-fade): the top while rows sit scrolled under the header, the bottom while the reader left the tail.
  // The bottom keys off the follow state like the main thread's, so streamed chunks never flash it.
  // Defer `scrollTop` reads until after paint so streaming scroll events never force synchronous layout on dirty frames.
  useEffect(() => {
    const el = scroll.current;
    if (!el) return;
    let lastAbove: boolean | undefined;
    let lastBelow: boolean | undefined;
    let scheduled = false;
    let cancelAbove: (() => void) | undefined;
    const syncAbove = () => {
      scheduled = false;
      cancelAbove = undefined;
      const above = el.scrollTop > 1;
      if (above === lastAbove) return;
      lastAbove = above;
      el.toggleAttribute('data-more-above', above);
      if (el.parentElement?.hasAttribute('data-fade-host')) el.parentElement.toggleAttribute('data-more-above', above);
    };
    const scheduleAbove = () => {
      if (scheduled) return;
      scheduled = true;
      const cancel = afterInspectorPaint(syncAbove);
      if (scheduled) cancelAbove = cancel;
    };
    const syncBelow = () => {
      const below = !follow.value;
      if (below === lastBelow) return;
      lastBelow = below;
      el.toggleAttribute('data-more-below', below);
      if (el.parentElement?.hasAttribute('data-fade-host')) el.parentElement.toggleAttribute('data-more-below', below);
    };
    syncBelow();
    scheduleAbove();
    el.addEventListener('scroll', scheduleAbove, { passive: true });
    const unsubscribe = follow.subscribe(syncBelow);
    return () => {
      cancelAbove?.();
      scheduled = false;
      cancelAbove = undefined;
      el.removeEventListener('scroll', scheduleAbove);
      unsubscribe();
    };
  }, [follow]);
  const turns = transcript?.turns ?? EMPTY_TURNS;
  const lastAgent = turns.reduce((at, turn, i) => (turn.role === 'agent' ? i : at), -1);
  // Until the snapshot arrives the summary is the only prompt on screen. Once a summoned or resumed thread
  // supplies its own user turns, those replace the preview in the right round order.
  const threaded = node.harness !== undefined || resumedAgent(node) !== undefined;
  const taskInTurns = threaded && turns[0]?.role === 'user';
  // Keep Prose's block prop stable across transcript/status updates while the result text is unchanged.
  const resultBlock = useMemo(() => node.result !== undefined ? textOf(node.result) : undefined, [node.result]);
  const receipt = receiptOnly(node);
  const result = receipt || node.visibility === 'nested' ? resultBlock : undefined;
  const hasHistory = !receipt && turns.length > 0;
  const layoutRef = useRef<InspectorLayout>(undefined);
  const layout = hasHistory ? layoutInspectorExchanges(turns, layoutRef.current) : undefined;
  useLayoutEffect(() => { layoutRef.current = layout; }, [layout]);
  const slots = layout?.slots;
  // Pin the tail exchanges and the live exchange so streaming never recycles what the reader follows.
  const pinnedRef = useRef<Set<number> | undefined>(undefined);
  const pinnedExchanges = useMemo(() => {
    const pinned = new Set<number>();
    if (slots?.length) {
      for (let k = Math.max(0, slots.length - 2); k < slots.length; k++) pinned.add(slots[k]!.key);
      if (transcript?.running && lastAgent >= 0) {
        const starts = layout!.starts;
        for (let k = starts.length - 1; k >= 0; k--) {
          if (starts[k]! <= lastAgent) {
            pinned.add(slots[k]!.key);
            break;
          }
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
  }, [slots, layout, transcript?.running, lastAgent]);
  const metricKey = `${locale}|${appearance.density}|${appearance.font}|${appearance.chatWidth}|${appearance.fold}`;
  const recycler = useExchangeRecycle(scroll, body, {
    enabled: canRecycleInspectorExchanges(slots?.length ?? 0),
    pause: false,
    pinned: pinnedExchanges,
    metricKey,
    rewrap: follow.rewrap,
  });
  const hasFooter = Boolean(result) || node.state === 'disconnected';
  const lastTurn = turns.length - 1;
  return (
    <QuietEntranceContext.Provider value={opening}>
      {/* The main thread's column: share its dock margins, scrollbar gutter, row keylines, prompt spacing and containment */}
      <div data-fade-host className="pane-fade relative z-0 flex min-h-0 min-w-0 flex-1 flex-col [contain:size_layout]">
        <div ref={scroll} data-subagent-thread className="scroll-stable relative z-0 flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto pl-dock pr-dock-gutter [overflow-anchor:none]">
        <div ref={body} className={cn('pt-(--pad-y) flex w-full shrink-0 min-w-0 flex-col gap-msg pb-msg', wide ? 'thread-column' : 'mx-auto')}>
          {!hasHistory && node.task !== undefined && !taskInTurns && <TaskCard task={node.task} />}
          {!hasHistory && !result && (!receipt || !node.task) && node.state !== 'disconnected' && (
            <SummaryRow node={node} pending={!receipt && !transcript} />
          )}
          {hasHistory && slots && (
            // No action context: the reply row under a settled child turn offers copy and stats, never fork
            <TurnActionsContext.Provider value={undefined}>
              <HistoryContext.Provider value={undefined}>
                <FollowContext.Provider value={follow}>
                  <SkipContext.Provider value={exchangeRef}>
                    <RecyclePauseContext.Provider value={false}>
                      <StaticProseScrollContext.Provider value={captureInspectorProseScroll}>
                        {slots.map((slot, k) => {
                          const recycledHeight = recycler.recycled.get(slot.key);
                          return (
                            <InspectorExchangeSection
                              key={slot.key}
                              slot={slot}
                              nodeId={node.id}
                              leadTask={k === 0 && node.task !== undefined && !taskInTurns ? node.task : undefined}
                              running={!!transcript?.running}
                              lastAgent={lastAgent}
                              lastTurn={lastTurn}
                              hasFollowing={k < slots.length - 1 || hasFooter}
                              blobUrl={blobUrl}
                              onPermission={onPermission}
                              exchangeRef={exchangeRef}
                              watchExchange={recycler.watch}
                              recycledHeight={recycledHeight}
                              remounted={recycledHeight === undefined && recycler.wasRecycled(slot.key)}
                            />
                          );
                        })}
                      </StaticProseScrollContext.Provider>
                    </RecyclePauseContext.Provider>
                  </SkipContext.Provider>
                </FollowContext.Provider>
              </HistoryContext.Provider>
            </TurnActionsContext.Provider>
          )}
          {result && (
            <section className="flex min-w-0 flex-col gap-1 px-pad">
              <div className="text-3 text-fg-3">{t('subagents.result')}</div>
              <Prose block={result} />
            </section>
          )}
          {node.state === 'disconnected' && (
            <Row lead={<Unplug className="size-icon" strokeWidth={1.5} />} className="px-pad text-fg-3">
              <span className="min-w-0">{t('subagents.disconnectedNote')}</span>
            </Row>
          )}
        </div>
      </div>
      </div>
      {question !== undefined && onAnswer !== undefined && <div className="pb-gap-half"><Questions key={questionKey ?? question.id} draftKey={questionKey} block={question} onAnswer={onAnswer} /></div>}
    </QuietEntranceContext.Provider>
  );
});

// The parent already knows what the child is doing. Prefer that to a loading label, including across a slow link.
function SummaryRow({ node, pending }: { node: SubagentSummary; pending?: boolean }) {
  const loading = pending && node.state === 'running' && !node.activity && !node.idle && !node.question && !node.permissions?.length;
  return <Row className="px-pad text-fg-3">{loading ? <Shimmer>{t('subagents.loading')}</Shimmer>
    : <span className="truncate">{secondLine(node, t)}</span>}</Row>;
}

let inspectorPaintChannel: MessageChannel | undefined;
const inspectorPaintQueue: (() => void)[] = [];

// Run a DOM read right after the browser finishes Style/Layout/Paint so scroll events during streaming do not trigger
// synchronous forced layouts. Falls back to synchronous execution outside browser environments (jsdom/SSR).
function afterInspectorPaint(fn: () => void): () => void {
  let cancelled = false;
  if (typeof requestAnimationFrame !== 'function' || typeof MessageChannel !== 'function') {
    fn();
    return () => {};
  }
  const raf = requestAnimationFrame(() => {
    if (cancelled) return;
    if (!inspectorPaintChannel) {
      inspectorPaintChannel = new MessageChannel();
      inspectorPaintChannel.port1.onmessage = () => {
        const batch = inspectorPaintQueue.splice(0);
        for (const run of batch) run();
      };
    }
    inspectorPaintQueue.push(() => { if (!cancelled) fn(); });
    inspectorPaintChannel.port2.postMessage(0);
  });
  return () => { cancelled = true; cancelAnimationFrame(raf); };
}

// The prompt settings of the user turn right before an agent turn, which the stats card reads the model from
function previousSettings(turns: Turn[], index: number): TurnSettings | undefined {
  const previous = turns[index - 1];
  return previous?.role === 'user' ? previous.settings : undefined;
}

function textOf(markdown: string): TextBlock {
  return { type: 'text', markdown };
}

// The delegated task is the child's prompt, so it is the main thread's user message with no caption above it:
// long briefs scroll inside the same capped, fading card instead of growing a toggle
function TaskCard({ task }: { task: string }) {
  const turn = useMemo<UserTurn>(() => ({ role: 'user', text: task }), [task]);
  return (
    <section data-part="user-message" className="flex min-w-0 flex-col" aria-label={t('subagents.task')}>
      <UserMessage turn={turn} index={0} />
    </section>
  );
}
