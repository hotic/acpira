import { useEffect, useRef, type RefObject } from 'react';
import type { Turn } from '@acpira/shared/transcript';
import { publishSessionOutline, setScrollToExchange } from '../pluginSlots';
import type { ExchangeOutline, SessionOutline } from '../chrome/sessionOutline';
export type { ExchangeOutline, SessionOutline };

// One pass over the turns; `starts` are the exchanges' first transcript indices, in order
export function outlineOf(turns: readonly Turn[], starts: readonly number[]): ExchangeOutline[] {
  const out: ExchangeOutline[] = [];
  for (let e = 0; e < starts.length; e++) {
    const from = starts[e]!;
    const to = starts[e + 1] ?? turns.length;
    const files = new Set<string>();
    const x: ExchangeOutline = { turn: from, edits: { files: 0, add: 0, del: 0 }, runs: 0, reads: 0, tools: 0, failed: 0 };
    for (let ti = from; ti < to; ti++) {
      const turn = turns[ti];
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

// How often the outline is rebuilt while a reply streams; the frame posts only what changed
const OUTLINE_EVERY_MS = 250;
// Frames to wait for an exchange the thread was just asked to mount (`mount`): a render and a layout, with room to spare
const SCROLL_WAIT_FRAMES = 30;

// The thread's side: builds the outline (at most every OUTLINE_EVERY_MS; a piece may arrive any time), tracks which exchanges are in view,
// and serves acpira.scrollTo. Exchanges carry `data-exchange-start` with their first transcript index. `mount` makes the
// thread mount an exchange it has not reached yet (a long session mounts earlier ones progressively); `release` stops the
// bottom follow first, which would otherwise take the view straight back
export function useSessionOutline(scroller: RefObject<HTMLElement | null>, session: string | undefined, turns: readonly Turn[], starts: readonly number[], running: boolean,
  nav: { mount: (turn: number) => void; release: () => void }) {
  const live = useRef({ turns, starts, running, session, nav });
  live.current = { turns, starts, running, session, nav };
  const seen = useRef<[number, number] | undefined>(undefined);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const publish = useRef(() => {
    timer.current = undefined;
    const { turns, starts, running, session } = live.current;
    if (!session) return;
    publishSessionOutline({ session, running, exchanges: outlineOf(turns, starts), ...(seen.current ? { seen: seen.current } : {}) });
  });
  const schedule = () => { if (timer.current === undefined) timer.current = setTimeout(publish.current, OUTLINE_EVERY_MS); };
  const startsKey = starts.join(',');
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(schedule, [turns, running, startsKey, session]);
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    let frame = 0;
    const measure = () => {
      frame = 0;
      // Thread lays exchanges and the optional fork boundary out in order as direct children. Find the viewport
      // without querying the transcript's descendants or reading every earlier exchange's geometry on each scroll.
      const rows = el.firstElementChild?.children;
      if (!rows) return;
      const box = el.getBoundingClientRect();
      let low = 0, high = rows.length;
      while (low < high) {
        const mid = Math.floor((low + high) / 2);
        if (rows[mid]!.getBoundingClientRect().bottom <= box.top) low = mid + 1;
        else high = mid;
      }
      let first: number | undefined;
      let last: number | undefined;
      for (let i = low; i < rows.length; i++) {
        const row = rows[i]!;
        if (row.getBoundingClientRect().top >= box.bottom) break;
        const turn = row.getAttribute('data-exchange-start');
        if (turn === null) continue;
        const n = Number(turn);
        first ??= n;
        last = n;
      }
      const next: [number, number] | undefined = first !== undefined && last !== undefined ? [first, last] : undefined;
      if (next?.[0] === seen.current?.[0] && next?.[1] === seen.current?.[1]) return;
      seen.current = next;
      schedule();
    };
    const onScroll = () => { if (!frame) frame = requestAnimationFrame(measure); };
    el.addEventListener('scroll', onScroll, { passive: true });
    const sized = new ResizeObserver(onScroll);
    sized.observe(el);
    const go = (turn: number) => {
      if (!live.current.starts.includes(turn)) return;
      live.current.nav.release();
      live.current.nav.mount(turn);
      let tries = 0;
      const find = () => {
        const target = el.querySelector<HTMLElement>(`[data-exchange-start="${turn}"]`);
        if (target) target.scrollIntoView({ block: 'start', behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
        else if (++tries < SCROLL_WAIT_FRAMES) requestAnimationFrame(find);
      };
      find();
    };
    setScrollToExchange(go);
    return () => {
      el.removeEventListener('scroll', onScroll);
      sized.disconnect();
      cancelAnimationFrame(frame);
      clearTimeout(timer.current);
      timer.current = undefined;
      setScrollToExchange(undefined, go);
      publishSessionOutline(undefined);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scroller]);
}
