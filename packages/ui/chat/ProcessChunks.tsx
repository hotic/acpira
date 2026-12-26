import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentType } from 'react';
import { useLocale } from '../i18n';
import { useMergedRefs } from '../ui/mergeRefs';
import { QuietEntranceContext } from '../ui/Row';
import { hasPinnedDom, RecyclePauseContext, selectionSpans } from './exchangeRecycle';
import { SkipContext } from './exchangeSkip';
import { AutoFoldContext } from './autoFold';
import { chunkItems, itemCalls, itemExact, itemRows, itemSettled, type FoldPart, type ItemChunk, type ProcessItem } from './processGroups';
import { observeNear, readerScrolling } from './sliceScroll';
import { scrollerOf } from './tailWindow';
import { FollowContext } from './useBottomFollow';
import { flushFrozenIn, isPaneResizing } from '../ui/paneResize';

// A turn can run for hours and leave hundreds of steps in one process (700 steps were 21k nodes: over two seconds of
// mounting when its fold opened, and a restyle of them all whenever the fold's `inert` flipped). Its items are cut into
// chunks, and a chunk gets its rows only once it comes within NEAR of the visible part of its scroller; until then it
// is an empty box of the height its rows will take (`itemRows`). Settled chunks that drift far past FAR (without active
// selection, focus, expanded folds, or media) are recycled back to a measured box so single-turn mega-sessions release
// their DOM subtrees.
// A chunk whose height cannot be known (narrative text, a card) gets its rows ahead of the reader instead, one chunk at a
// time while the page is idle and the reader is not scrolling: rows that land taller than their box above the reader
// move the scroll offset, and no engine keeps a scroll in flight through that write (sliceScroll.ts)
const CHUNK_ROWS = 24;
const NEAR = '100% 0px';
const FAR = '250% 0px';
const RECYCLE_IDLE_MS = 180;
// An idle callback waits for a quiet main thread; a streaming turn rarely has one
const AHEAD_TIMEOUT_MS = 250;
// The shortest a process row gets, to fill a tall window from the first commit
const MIN_ROW_PX = 20;

interface Near { near: ReadonlySet<string>; known: ReadonlySet<string> }
interface MeasuredBox { height: number; width: number }

const windowed = () => typeof IntersectionObserver !== 'undefined' && typeof window !== 'undefined';

// Parts leave the viewport together. Read their boxes in one task so React can batch the removals.
const pendingSweeps = new Set<() => void>();
let sweepTimer: ReturnType<typeof setTimeout> | undefined;
function queueSweep(sweep: () => void) {
  pendingSweeps.add(sweep);
  sweepTimer ??= setTimeout(() => {
    sweepTimer = undefined;
    const batch = [...pendingSweeps];
    pendingSweeps.clear();
    for (const run of batch) run();
  }, RECYCLE_IDLE_MS);
}

// A steer or result splits one live process into parts, but the pinned reader sees just one screen
// across them. Each item takes at least a row. Ignore the cards' own height to err on the safe side.
export function firstTailPart(parts: readonly FoldPart[]): number {
  if (!windowed()) return 0;
  let rows = Math.ceil(window.innerHeight / MIN_ROW_PX);
  for (let i = parts.length - 1; i > 0; i--) {
    const part = parts[i]!;
    if (part.type === 'items') rows -= part.items.length;
    if (rows <= 0) return i;
  }
  return 0;
}

// A fold opens downward from its head. A restored live tail starts pinned to the end, so its offscreen
// head can use the same boxes and near observer as the middle of the process.
function firstNear(chunks: ItemChunk[], tail: boolean, restore?: 'above' | 'tail'): Near {
  const known = new Set(chunks.map(chunk => chunk.id));
  if (!windowed()) return { near: known, known };
  const want = Math.ceil(window.innerHeight / MIN_ROW_PX);
  const near = new Set<string>();
  const take = (from: ItemChunk[]) => {
    let rows = 0;
    for (const chunk of from) {
      near.add(chunk.id);
      rows += chunk.items.reduce((n, item) => n + itemRows(item, false), 0);
      if (rows >= want) break;
    }
  };
  if (!restore) take(chunks);
  if (tail && restore !== 'above') take([...chunks].reverse());
  return { near, known };
}

// The far chunk of unknown height nearest the chunks that have their rows
function nextAhead(chunks: ItemChunk[], near: ReadonlySet<string>, measured: ReadonlyMap<string, MeasuredBox>): string | undefined {
  const reach = chunks.map(() => Infinity);
  for (let i = 0, d = Infinity; i < chunks.length; i++) { d = near.has(chunks[i]!.id) ? 0 : d + 1; reach[i] = d; }
  for (let i = chunks.length - 1, d = Infinity; i >= 0; i--) { d = near.has(chunks[i]!.id) ? 0 : d + 1; reach[i] = Math.min(reach[i]!, d); }
  let pick: number | undefined;
  chunks.forEach((chunk, i) => {
    if (reach[i]! > 0 && !measured.has(chunk.id) && (pick === undefined || reach[i]! < reach[pick]!) && !chunk.items.every(itemExact)) pick = i;
  });
  return pick === undefined ? undefined : chunks[pick]!.id;
}

// `renderRows` renders a run of items (their rows as direct children, as `.process-content` expects). `open`: the fold
// around them shows them; a closed one that stays mounted (a working turn's) gains no rows ahead. `growing`: the turn is
// still adding rows to the end of these items (the working turn's last part; a steered prompt closes the part before it).
// A chunk with a call still running keeps changing too, in any part
export const ProcessChunks = memo(function ProcessChunks({ items, open, tail, growing, restore, continuing, renderRows }: {
  items: ProcessItem[];
  open: boolean;
  tail: boolean;
  growing: boolean;
  restore?: 'above' | 'tail';
  continuing?: string;
  renderRows: ComponentType<{ items: ProcessItem[]; continuing?: string }>;
}) {
  useLocale();
  const prevChunks = useRef<ItemChunk[] | undefined>(undefined);
  const chunks = useMemo(() => {
    const next = chunkItems(items, CHUNK_ROWS, prevChunks.current);
    prevChunks.current = next;
    return next;
  }, [items]);
  const folds = useContext(AutoFoldContext);
  const follow = useContext(FollowContext);
  const pause = useContext(RecyclePauseContext);
  const [state, setState] = useState(() => firstNear(chunks, tail, restore));
  // A chunk the process grew by has its rows when the one before it does: the reader is at that end
  if (chunks.some(chunk => !state.known.has(chunk.id))) {
    const near = new Set(state.near);
    const known = new Set(state.known);
    chunks.forEach((chunk, at) => {
      if (known.has(chunk.id)) return;
      known.add(chunk.id);
      if (!windowed() || pause || at === 0 || near.has(chunks[at - 1]!.id)) near.add(chunk.id);
    });
    setState({ near, known });
  }
  const [store] = useState(() => ({
    // Chunks drawn empty so far: their rows were part of the process before the reader saw them
    empty: new Set<string>(),
    // Net flow dimensions, excluding the extra padding for row hover and shadow paint.
    measured: new Map<string, MeasuredBox>(),
    mountedEls: new Map<string, HTMLElement>(),
    outside: new Set<string>(),
  }));
  const observer = useRef<ReturnType<typeof observeNear> | null>(null);
  const farObserver = useRef<IntersectionObserver | null>(null);
  const scroller = useRef<HTMLElement | undefined>(undefined);
  const liveFlags = useRef({ pause, open });
  liveFlags.current = { pause, open };

  const { sweep, scheduleSweep } = useMemo(() => {
    const scheduleSweep = () => queueSweep(sweep);
    function sweep() {
      // FAR is measured from the scrollport. A steer or a result card splits one long turn into many
      // short parts, so a minimum chunk count per part would keep the whole turn mounted.
      const { pause: paused, open: isOpen } = liveFlags.current;
      if (paused || !isOpen || !windowed() || !store.outside.size) return;
      if (isPaneResizing() || (scroller.current && readerScrolling(scroller.current))) {
        scheduleSweep();
        return;
      }
      const view = scroller.current;
      const root = view ?? store.mountedEls.values().next().value?.parentElement ?? null;
      // A downward wheel can reattach directly to the bottom, skipping the near observer's
      // prefetch range. Keep the last screen ready even while reading older steps.
      const tailTop = view ? view.getBoundingClientRect().top + view.clientTop + view.scrollHeight - view.scrollTop - view.clientHeight : Infinity;
      const selected = selectionSpans(root, 'data-chunk');
      const drop: string[] = [];
      for (const id of store.outside) {
        if (selected.has(id)) continue;
        const el = store.mountedEls.get(id);
        if (!el?.isConnected) continue;
        const rect = el.getBoundingClientRect();
        if (rect.bottom > tailTop) {
          // This part can stay outside FAR while later parts move it off the last screen.
          follow?.onNextResize.add(scheduleSweep);
          continue;
        }
        if (hasPinnedDom(el, '[aria-expanded="true"]')) continue;
        // aria-expanded flips at the start of a close. Wait for the body to finish shrinking.
        if (el.querySelector('[data-closing]')) {
          scheduleSweep();
          continue;
        }
        const style = getComputedStyle(el);
        const height = rect.height - parseFloat(style.paddingBottom);
        const width = rect.width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
        if (!(height > 0 && width > 0)) continue;
        store.measured.set(id, { height, width });
        store.empty.add(id);
        drop.push(id);
      }
      if (!drop.length) return;
      for (const id of drop) store.outside.delete(id);
      setState(current => {
        let changed = false;
        const near = new Set(current.near);
        for (const id of drop) if (near.delete(id)) changed = true;
        return changed ? { ...current, near } : current;
      });
    }
    return { sweep, scheduleSweep };
  }, [store, follow]);

  useEffect(() => () => {
    pendingSweeps.delete(sweep);
    follow?.onNextResize.delete(scheduleSweep);
    observer.current?.disconnect();
    farObserver.current?.disconnect();
  }, [follow, sweep, scheduleSweep]);

  const pauseChunks = pause ? chunks : null;
  // Mount every chunk while in-thread search pauses recycling; resume sweeping once search closes.
  useEffect(() => {
    if (pauseChunks) {
      flushFrozenIn(scroller.current);
      pendingSweeps.delete(sweep);
      follow?.onNextResize.delete(scheduleSweep);
      setState(current => {
        if (pauseChunks.every(chunk => current.near.has(chunk.id))) return current;
        return { ...current, near: new Set(pauseChunks.map(chunk => chunk.id)) };
      });
      return;
    }
    if (store.outside.size) scheduleSweep();
  }, [pauseChunks, scheduleSweep, store, sweep, follow]);

  // The ref of an empty chunk: watched until it comes near
  const watch = useCallback((el: HTMLElement | null) => {
    if (!el) return;
    scroller.current ??= scrollerOf(el);
    const io = observer.current ??= observeNear(scroller.current ?? null, NEAR, entries => {
      const came: string[] = [];
      let needsRewrap = false;
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const id = (entry.target as HTMLElement).dataset.chunk!;
        came.push(id);
        const box = store.measured.get(id);
        if (!box || Math.abs(box.width - entry.boundingClientRect.width) > 0.5) needsRewrap = true;
      }
      if (!came.length) return;
      // Same-width restores normally cause no resize. Waiting for one would pull the next
      // programmatic scroll back to the old reading position.
      if (needsRewrap) follow?.rewrap();
      setState(current => ({ ...current, near: new Set([...current.near, ...came]) }));
    });
    io.observe(el);
    return () => io.unobserve(el);
  }, [follow, store]);

  // The ref of a mounted settled chunk: watched so chunks far out of view can be recycled.
  const watchFar = useCallback((id: string, el: HTMLElement | null) => {
    const prev = store.mountedEls.get(id);
    if (prev && prev !== el) {
      farObserver.current?.unobserve(prev);
      store.mountedEls.delete(id);
    }
    if (!el) {
      store.outside.delete(id);
      return;
    }
    scroller.current ??= scrollerOf(el);
    if (scroller.current) readerScrolling(scroller.current);
    store.mountedEls.set(id, el);
    if (!windowed()) return;
    const io = farObserver.current ??= new IntersectionObserver(entries => {
      let left = false;
      for (const entry of entries) {
        const chunkId = (entry.target as HTMLElement).dataset.chunk;
        if (!chunkId) continue;
        if (entry.isIntersecting) {
          store.outside.delete(chunkId);
        } else {
          store.outside.add(chunkId);
          left = true;
        }
      }
      if (left) scheduleSweep();
    }, { root: scroller.current ?? null, rootMargin: FAR });
    io.observe(el);
  }, [scheduleSweep, store]);

  const ahead = open && !pause && windowed() ? nextAhead(chunks, state.near, store.measured) : undefined;
  useEffect(() => {
    if (ahead === undefined) return;
    const idle = typeof requestIdleCallback === 'function';
    let pending = 0;
    const wait = () => { pending = idle ? requestIdleCallback(mount, { timeout: AHEAD_TIMEOUT_MS }) : window.setTimeout(mount, AHEAD_TIMEOUT_MS); };
    const mount = () => {
      if (scroller.current && readerScrolling(scroller.current)) return wait();
      follow?.rewrap();
      setState(current => ({ ...current, near: new Set(current.near).add(ahead) }));
    };
    wait();
    return () => { if (idle) cancelIdleCallback(pending); else clearTimeout(pending); };
  }, [ahead, follow]);
  return chunks.map((chunk, at) => {
    if (state.near.has(chunk.id)) {
      const chunkContinuing = continuing !== undefined && chunk.items.at(-1)?.id === continuing ? continuing : undefined;
      return <ChunkRows key={chunk.id} chunk={chunk} late={store.empty.has(chunk.id)} live={(growing && at === chunks.length - 1) || !chunk.items.every(itemSettled)} watchFar={watchFar} continuing={chunkContinuing} renderRows={renderRows} />;
    }
    store.empty.add(chunk.id);
    const savedHeight = store.measured.get(chunk.id)?.height;
    const rows = savedHeight === undefined ? chunk.items.reduce((n, item) => n + itemRows(item, folds?.get(item.id) ?? false), 0) : 0;
    // Its calls ride on the box, so the context report finds a row that is not mounted (chat/reportLink.ts)
    return <div key={chunk.id} ref={watch} data-chunk={chunk.id} data-calls={chunk.items.flatMap(itemCalls).join(' ') || undefined} className="shrink-0"
      style={{ height: savedHeight !== undefined ? `${savedHeight}px` : `calc(${rows} * max(var(--row), var(--text-2-lh)) + ${chunk.items.length - 1} * var(--process-row-gap)${chunk.afterText ? ' + var(--process-prose-gap) - var(--process-row-gap)' : ''})` }} />;
  });
});

// The rows of a chunk, spaced like the list around them. `late`: mounted after their box was drawn empty, so they are
// restored history and skip their entrance (QuietEntranceContext).
// Out of sight, a chunk of the main thread skips style, layout and paint like an exchange (exchangeSkip.ts), unless it is
// `live` (still changing: skipped, it would keep the height it had). Only those: every part's last chunk once kept out
// too was laid out again in each frame of a drag beside a long steered turn. The containment skipping brings clips its
// paint, so the box reaches out by --hit on the sides (a row's hover fill) and below (a card's shadow), its padding
// taking the same back
const ChunkRows = memo(function ChunkRows({ chunk, late, live, watchFar, continuing, renderRows: Rows }: {
  chunk: ItemChunk;
  late: boolean;
  live: boolean;
  watchFar: (id: string, el: HTMLElement | null) => void;
  continuing?: string;
  renderRows: ComponentType<{ items: ProcessItem[]; continuing?: string }>;
}) {
  useLocale();
  const outer = useContext(QuietEntranceContext);
  const skip = useContext(SkipContext);
  const mounting = useRef(late);
  const [quiet] = useState(() => ({ get current() { return mounting.current || outer.current; } }));
  useLayoutEffect(() => { mounting.current = false; }, []);
  const farRef = useCallback((el: HTMLElement | null) => {
    watchFar(chunk.id, el);
    return () => watchFar(chunk.id, null);
  }, [watchFar, chunk.id]);
  const ref = useMergedRefs(live ? undefined : skip, live ? undefined : farRef);
  return (
    <div ref={ref} data-chunk={chunk.id} data-after-text={chunk.afterText || undefined} className="process-content -mx-hit -mb-hit flex min-w-0 flex-col gap-(--process-row-gap) px-hit pb-hit">
      <QuietEntranceContext.Provider value={quiet}><Rows items={chunk.items} continuing={continuing} /></QuietEntranceContext.Provider>
    </div>
  );
});
