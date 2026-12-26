import { createContext, useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import { observeNear, readerScrolling } from './sliceScroll';
import { flushFrozenIn, isPaneResizing } from '../ui/paneResize';

// True while in-thread search (ChatFind) needs every exchange and process chunk mounted.
export const RecyclePauseContext = createContext(false);

const NEAR_MARGIN = '150% 0px';
const FAR_MARGIN = '300% 0px';
const RECYCLE_IDLE_MS = 180;
const PINNED_DOM = 'textarea, iframe, video, audio, [data-permission], [data-question]';

// Returns every key spanned by the active selection (both ends and all siblings between them)
// so cross-block drag selection and copy never encounter an unmounted gap.
export function selectionSpans(root: HTMLElement | null, attr: string): Set<string> {
  const out = new Set<string>();
  if (!root || typeof window === 'undefined') return out;
  const sel = window.getSelection?.();
  if (!sel || sel.isCollapsed || sel.rangeCount === 0) return out;
  const items = [...root.querySelectorAll<HTMLElement>(`[${attr}]`)];
  if (!items.length) return out;
  const indexByEl = new Map<HTMLElement, number>();
  items.forEach((el, i) => indexByEl.set(el, i));
  const ownerOf = (node: Node): number => {
    const el = typeof (node as Element).closest === 'function' ? (node as Element) : node.parentElement;
    const host = el?.closest<HTMLElement>(`[${attr}]`);
    return host ? (indexByEl.get(host) ?? -1) : -1;
  };
  for (let r = 0; r < sel.rangeCount; r++) {
    const range = sel.getRangeAt(r);
    if (!root.contains(range.commonAncestorContainer) && !range.intersectsNode?.(root)) continue;
    let a = ownerOf(range.startContainer);
    let b = ownerOf(range.endContainer);
    if (a < 0 || b < 0) {
      // Selection starts or ends on the container itself; mark every intersecting item.
      for (const el of items) {
        if (range.intersectsNode?.(el)) {
          const v = el.getAttribute(attr);
          if (v !== null) out.add(v);
        }
      }
      continue;
    }
    if (a > b) [a, b] = [b, a];
    for (let i = a; i <= b; i++) {
      const v = items[i]!.getAttribute(attr);
      if (v !== null) out.add(v);
    }
  }
  return out;
}

// True when unmounting an element's children would drop live focus, edits, widgets, media, or cards.
export function hasPinnedDom(el: HTMLElement, extraSelector?: string): boolean {
  const active = typeof document !== 'undefined' ? document.activeElement : null;
  if (active && el.contains(active)) return true;
  if (el.querySelector(PINNED_DOM)) return true;
  if (extraSelector && el.querySelector(extraSelector)) return true;
  return false;
}

interface StoredBox {
  height: number;
  width: number;
  metricKey: string;
}

export interface ExchangeRecycleOptions {
  enabled: boolean;
  pause: boolean;
  pinned: ReadonlySet<number>;
  metricKey: string;
  rewrap: () => void;
}

export interface ExchangeRecycler {
  recycled: ReadonlyMap<number, number>;
  wasRecycled: (key: number) => boolean;
  watch: (key: number, el: HTMLElement | null) => void;
  reveal: (keys: Iterable<number>) => void;
  revealAll: () => void;
}

// Recycles DOM subtrees of settled exchanges far outside the scroller while preserving each
// section's measured border-box height and `data-exchange-start` shell. Hysteresis (mount at
// 150%, recycle past 300%) avoids churn during normal scrolling.
export function useExchangeRecycle(
  scrollerRef: RefObject<HTMLDivElement | null>,
  bodyRef: RefObject<HTMLDivElement | null>,
  options: ExchangeRecycleOptions,
): ExchangeRecycler {
  const [recycled, setRecycled] = useState<ReadonlyMap<number, number>>(() => new Map());
  const [store] = useState(() => ({
    boxes: new Map<number, StoredBox>(),
    elements: new Map<number, HTMLElement>(),
    outside: new Set<number>(),
    everRecycled: new Set<number>(),
    revealedPins: new Set<number>(),
  }));
  const nearObserver = useRef<ReturnType<typeof observeNear> | null>(null);
  const farObserver = useRef<IntersectionObserver | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const live = useRef(options);
  live.current = options;

  const commit = useCallback((next: Map<number, number>) => {
    setRecycled(prev => {
      if (prev.size === next.size) {
        let same = true;
        for (const [k, v] of next) if (prev.get(k) !== v) { same = false; break; }
        if (same) return prev;
      }
      return next;
    });
  }, []);

  const sweep = useCallback(() => {
    timer.current = undefined;
    const { enabled, pause, pinned, metricKey } = live.current;
    const scroller = scrollerRef.current;
    if (!enabled || pause || !scroller || !store.outside.size) return;
    if (isPaneResizing() || readerScrolling(scroller)) {
      timer.current = setTimeout(sweep, RECYCLE_IDLE_MS);
      return;
    }
    const selected = selectionSpans(bodyRef.current, 'data-exchange-start');
    let changed = false;
    for (const key of store.outside) {
      if (store.boxes.has(key) || pinned.has(key) || store.revealedPins.has(key)) continue;
      if (selected.has(String(key))) continue;
      const el = store.elements.get(key);
      if (!el || !el.isConnected || hasPinnedDom(el)) continue;
      const rect = el.getBoundingClientRect();
      if (rect.height <= 0 || rect.width <= 0) continue;
      store.boxes.set(key, { height: rect.height, width: rect.width, metricKey });
      store.everRecycled.add(key);
      changed = true;
    }
    if (changed) {
      const next = new Map<number, number>();
      for (const [k, b] of store.boxes) next.set(k, b.height);
      commit(next);
    }
  }, [scrollerRef, bodyRef, commit, store]);

  const scheduleSweep = useCallback(() => {
    if (timer.current !== undefined) return;
    timer.current = setTimeout(sweep, RECYCLE_IDLE_MS);
  }, [sweep]);

  const unrecycle = useCallback((keys: Iterable<number>, pin = false) => {
    let changed = false;
    let needsRewrap = false;
    const { metricKey, rewrap } = live.current;
    for (const key of keys) {
      if (pin) store.revealedPins.add(key);
      const box = store.boxes.get(key);
      if (!box) continue;
      const el = store.elements.get(key);
      const width = el?.getBoundingClientRect().width;
      if (box.metricKey !== metricKey || (width !== undefined && width > 0 && Math.abs(width - box.width) > 0.5)) {
        needsRewrap = true;
      }
      store.boxes.delete(key);
      changed = true;
    }
    if (changed) {
      if (needsRewrap) rewrap();
      const next = new Map<number, number>();
      for (const [k, b] of store.boxes) next.set(k, b.height);
      commit(next);
    }
  }, [commit, store]);

  const revealAll = useCallback(() => {
    flushFrozenIn(scrollerRef.current);
    if (!store.boxes.size) return;
    unrecycle([...store.boxes.keys()]);
  }, [scrollerRef, unrecycle, store]);

  const reveal = useCallback((keys: Iterable<number>) => {
    flushFrozenIn(scrollerRef.current);
    unrecycle(keys, true);
  }, [scrollerRef, unrecycle]);

  // Clear explicit jump pins once the next user scroll settles, or immediately unrecycle when paused/disabled.
  useEffect(() => {
    if (!options.enabled || options.pause) {
      clearTimeout(timer.current);
      timer.current = undefined;
      store.revealedPins.clear();
      revealAll();
      return;
    }
    if (options.pinned.size) unrecycle(options.pinned);
    scheduleSweep();
  }, [options.enabled, options.pause, options.pinned, revealAll, unrecycle, scheduleSweep, store]);

  useEffect(() => {
    const scroller = scrollerRef.current;
    if (!scroller || typeof IntersectionObserver !== 'function') return;
    const near = observeNear(scroller, NEAR_MARGIN, (entries, prefetch) => {
      const entering: number[] = [];
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const raw = (entry.target as HTMLElement).dataset.exchangeStart;
        if (raw === undefined) continue;
        const key = Number(raw);
        if (!prefetch) {
          store.outside.delete(key);
          store.revealedPins.delete(key);
        }
        if (store.boxes.has(key)) entering.push(key);
      }
      if (entering.length) {
        unrecycle(entering);
        // A fling can stop before a prefetched exchange ever enters FAR. Keep it eligible for the idle sweep.
        if (prefetch) scheduleSweep();
      }
    });

    const far = new IntersectionObserver(entries => {
      let left = false;
      for (const entry of entries) {
        const raw = (entry.target as HTMLElement).dataset.exchangeStart;
        if (raw === undefined) continue;
        const key = Number(raw);
        if (entry.isIntersecting) {
          store.outside.delete(key);
        } else {
          store.outside.add(key);
          store.revealedPins.delete(key);
          left = true;
        }
      }
      if (left) scheduleSweep();
    }, { root: scroller, rootMargin: FAR_MARGIN });

    nearObserver.current = near;
    farObserver.current = far;
    for (const el of store.elements.values()) {
      near.observe(el);
      far.observe(el);
    }
    return () => {
      clearTimeout(timer.current);
      timer.current = undefined;
      near.disconnect();
      far.disconnect();
      nearObserver.current = null;
      farObserver.current = null;
    };
  }, [scrollerRef, unrecycle, scheduleSweep, store]);

  const watch = useCallback((key: number, el: HTMLElement | null) => {
    const prev = store.elements.get(key);
    if (prev && prev !== el) {
      nearObserver.current?.unobserve(prev);
      farObserver.current?.unobserve(prev);
      store.elements.delete(key);
    }
    if (!el) {
      store.outside.delete(key);
      store.boxes.delete(key);
      return;
    }
    store.elements.set(key, el);
    nearObserver.current?.observe(el);
    farObserver.current?.observe(el);
  }, [store]);

  const wasRecycled = useCallback((key: number) => store.everRecycled.has(key), [store]);

  return { recycled, wasRecycled, watch, reveal, revealAll };
}
