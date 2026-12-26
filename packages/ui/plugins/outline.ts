import { useLayoutEffect, useRef, type RefObject } from 'react';
import type { Turn } from '@acpira/shared/transcript';
import { publishSessionOutline, registerSessionOutlineProvider, setScrollToExchange, subscribeSessionOutlineConsumers } from '../pluginSlots';
import type { ExchangeOutline, SessionOutline } from '../chrome/sessionOutline';
export type { ExchangeOutline, SessionOutline };

interface OutlineStats {
  turns: readonly Turn[];
  turnOffset: number;
  starts: readonly number[];
  exchanges: ExchangeOutline[];
}

// The view cache preserves unchanged turn references. Only changed exchanges need their blocks scanned.
export function outlineOf(turns: readonly Turn[], starts: readonly number[], turnOffset: number, previous?: OutlineStats): ExchangeOutline[] {
  const out: ExchangeOutline[] = [];
  let p = 0;
  for (let e = 0; e < starts.length; e++) {
    const from = starts[e]!;
    const to = starts[e + 1] ?? turnOffset + turns.length;
    while (previous && p < previous.starts.length && previous.starts[p]! < from) p++;
    const cached = previous?.exchanges[p];
    if (previous && cached?.turn === from && (previous.starts[p + 1] ?? previous.turnOffset + previous.turns.length) === to) {
      let ti = from;
      while (ti < to && turns[ti - turnOffset] === previous.turns[ti - previous.turnOffset]) ti++;
      if (ti === to) {
        out.push(cached);
        continue;
      }
    }
    const files = new Set<string>();
    const x: ExchangeOutline = { turn: from, edits: { files: 0, add: 0, del: 0 }, runs: 0, reads: 0, tools: 0, failed: 0 };
    for (let ti = from; ti < to; ti++) {
      const turn = turns[ti - turnOffset];
      if (turn?.role !== 'agent') continue;
      for (const b of turn.blocks) {
        if (b.type !== 'tool_call') continue;
        x.tools++;
        if (b.status === 'failed') x.failed++;
        if (b.kind === 'execute') x.runs++;
        else if (b.kind === 'read' || b.kind === 'search') x.reads++;
        if (b.diffStat) {
          x.edits.add += b.diffStat.add;
          x.edits.del += b.diffStat.del;
          // Only counted, never sent: the path names a file of the user's
          files.add(b.locations?.[0]?.path ?? b.id);
        }
      }
    }
    x.edits.files = files.size;
    out.push(x);
  }
  return out;
}

// Thread renders its exchanges in vertical order as direct children, with an optional fork boundary between them.
function visibleExchanges(scroller: HTMLElement): SessionOutline['seen'] {
  const nodes = scroller.firstElementChild?.children;
  if (!nodes?.length) return;
  const box = scroller.getBoundingClientRect();
  let first = 0;
  let end = nodes.length;
  while (first < end) {
    const mid = (first + end) >> 1;
    if (nodes[mid]!.getBoundingClientRect().bottom <= box.top) first = mid + 1;
    else end = mid;
  }
  let after = first;
  end = nodes.length;
  while (after < end) {
    const mid = (after + end) >> 1;
    if (nodes[mid]!.getBoundingClientRect().top < box.bottom) after = mid + 1;
    else end = mid;
  }
  while (first < after && !nodes[first]!.hasAttribute('data-exchange-start')) first++;
  while (first < after && !nodes[after - 1]!.hasAttribute('data-exchange-start')) after--;
  if (first < after) return [Number(nodes[first]!.getAttribute('data-exchange-start')), Number(nodes[after - 1]!.getAttribute('data-exchange-start'))];
}

const OUTLINE_EVERY_MS = 250;
// Wait for the requested exchange to mount before scrolling to it.
const SCROLL_WAIT_FRAMES = 30;

export function useSessionOutline(scroller: RefObject<HTMLElement | null>, session: string | undefined, turns: readonly Turn[], starts: readonly number[], turnOffset: number, running: boolean,
  nav: { mount: (turn: number) => void; release: () => void }, enabled = true) {
  const live = useRef({ turns, starts, turnOffset, running, session, nav });
  const schedule = useRef<(() => void) | undefined>(undefined);
  useLayoutEffect(() => {
    const previous = live.current;
    live.current = { turns, starts, turnOffset, running, session, nav };
    if (schedule.current && (turns !== previous.turns || running !== previous.running || session !== previous.session
      || turnOffset !== previous.turnOffset || starts !== previous.starts)) schedule.current();
  });
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!enabled || !el) return;
    let stats: OutlineStats | undefined;
    const provide = (seen: SessionOutline['seen']): SessionOutline | undefined => {
      const { turns, starts, turnOffset, running, session } = live.current;
      if (!session) return;
      if (stats?.turns !== turns || stats.starts !== starts || stats.turnOffset !== turnOffset) {
        stats = { turns, starts, turnOffset, exchanges: outlineOf(turns, starts, turnOffset, stats) };
      }
      return { session, running, exchanges: stats.exchanges, ...(seen ? { seen } : {}) };
    };
    const unregister = registerSessionOutlineProvider(() => provide(visibleExchanges(el)));
    let stop: (() => void) | undefined;
    const unsubscribe = subscribeSessionOutlineConsumers(active => {
      if (!active) {
        stop?.();
        stop = undefined;
        stats = undefined;
        return;
      }
      let seen: SessionOutline['seen'];
      let frame = 0;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const publish = () => {
        timer = undefined;
        if (frame) cancelAnimationFrame(frame);
        frame = 0;
        seen = visibleExchanges(el);
        publishSessionOutline(provide(seen));
      };
      const queue = () => {
        if (timer === undefined) timer = setTimeout(publish, OUTLINE_EVERY_MS);
      };
      const measure = () => {
        frame = 0;
        const next = visibleExchanges(el);
        if (next?.[0] === seen?.[0] && next?.[1] === seen?.[1]) return;
        seen = next;
        queue();
      };
      const onScroll = () => { if (!frame) frame = requestAnimationFrame(measure); };
      el.addEventListener('scroll', onScroll, { passive: true });
      const sized = new ResizeObserver(onScroll);
      sized.observe(el);
      schedule.current = queue;
      stop = () => {
        el.removeEventListener('scroll', onScroll);
        sized.disconnect();
        cancelAnimationFrame(frame);
        clearTimeout(timer);
        schedule.current = undefined;
      };
      publish();
    });
    let scrollFrame = 0;
    const go = (turn: number) => {
      if (!live.current.starts.includes(turn)) return;
      cancelAnimationFrame(scrollFrame);
      live.current.nav.release();
      live.current.nav.mount(turn);
      let tries = 0;
      const find = () => {
        scrollFrame = 0;
        const target = el.querySelector<HTMLElement>(`[data-exchange-start="${turn}"]`);
        if (target) target.scrollIntoView({ block: 'start', behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
        else if (++tries < SCROLL_WAIT_FRAMES) scrollFrame = requestAnimationFrame(find);
      };
      find();
    };
    setScrollToExchange(go);
    return () => {
      // A queued jump must not find the same turn index in the next transcript in this scrollport.
      cancelAnimationFrame(scrollFrame);
      unsubscribe();
      stop?.();
      setScrollToExchange(undefined, go);
      unregister();
    };
  }, [scroller, enabled]);
}
