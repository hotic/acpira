import { createContext, useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import { readerScrolling } from './sliceScroll';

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
  replayKey?: number | string;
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
  const boxes = useRef(new Map<number, StoredBox>());
  const elements = useRef(new Map<number, HTMLElement>());
  const outside = useRef(new Set<number>());
  const everRecycled = useRef(new Set<number>());
  const revealedPins = useRef(new Set<number>());
  const nearObserver = useRef<IntersectionObserver | null>(null);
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
    if (!enabled || pause || !scroller || !outside.current.size) return;
    if (readerScrolling(scroller)) {
      timer.current = setTimeout(sweep, RECYCLE_IDLE_MS);
      return;
    }
    const selected = selectionSpans(bodyRef.current, 'data-exchange-start');
    let changed = false;
    for (const key of outside.current) {
      if (boxes.current.has(key) || pinned.has(key) || revealedPins.current.has(key)) continue;
      if (selected.has(String(key))) continue;
      const el = elements.current.get(key);
      if (!el || !el.isConnected || hasPinnedDom(el)) continue;
      const rect = el.getBoundingClientRect();
      if (rect.height <= 0 || rect.width <= 0) continue;
      boxes.current.set(key, { height: rect.height, width: rect.width, metricKey });
      everRecycled.current.add(key);
      changed = true;
    }
    if (changed) {
      const next = new Map<number, number>();
      for (const [k, b] of boxes.current) next.set(k, b.height);
      commit(next);
    }
  }, [scrollerRef, bodyRef, commit]);

  const scheduleSweep = useCallback(() => {
    if (timer.current !== undefined) return;
    timer.current = setTimeout(sweep, RECYCLE_IDLE_MS);
  }, [sweep]);

  const unrecycle = useCallback((keys: Iterable<number>, pin = false) => {
    let changed = false;
    let needsRewrap = false;
    const { metricKey, rewrap } = live.current;
    for (const key of keys) {
      if (pin) revealedPins.current.add(key);
      const box = boxes.current.get(key);
      if (!box) continue;
      const el = elements.current.get(key);
      const width = el?.getBoundingClientRect().width;
      if (box.metricKey !== metricKey || (width !== undefined && width > 0 && Math.abs(width - box.width) > 0.5)) {
        needsRewrap = true;
      }
      boxes.current.delete(key);
      changed = true;
    }
    if (changed) {
      if (needsRewrap) rewrap();
      const next = new Map<number, number>();
      for (const [k, b] of boxes.current) next.set(k, b.height);
      commit(next);
    }
  }, [commit]);

  const revealAll = useCallback(() => {
    if (!boxes.current.size) return;
    unrecycle([...boxes.current.keys()]);
  }, [unrecycle]);

  const reveal = useCallback((keys: Iterable<number>) => {
    unrecycle(keys, true);
  }, [unrecycle]);

  // Reset stored measurements when switching sessions.
  useEffect(() => {
    clearTimeout(timer.current);
    timer.current = undefined;
    boxes.current.clear();
    outside.current.clear();
    everRecycled.current.clear();
    revealedPins.current.clear();
    setRecycled(prev => (prev.size ? new Map() : prev));
  }, [options.replayKey]);

  // Clear explicit jump pins once the next user scroll settles, or immediately unrecycle when paused/disabled.
  useEffect(() => {
    if (!options.enabled || options.pause) {
      clearTimeout(timer.current);
      timer.current = undefined;
      revealedPins.current.clear();
      revealAll();
      return;
    }
    if (options.pinned.size) unrecycle(options.pinned);
    scheduleSweep();
  }, [options.enabled, options.pause, options.pinned, revealAll, unrecycle, scheduleSweep]);

  useEffect(() => {
    const scroller = scrollerRef.current;
    if (!scroller || typeof IntersectionObserver !== 'function') return;
    const near = new IntersectionObserver(entries => {
      const entering: number[] = [];
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const raw = (entry.target as HTMLElement).dataset.exchangeStart;
        if (raw === undefined) continue;
        const key = Number(raw);
        outside.current.delete(key);
        revealedPins.current.delete(key);
        if (boxes.current.has(key)) entering.push(key);
      }
      if (entering.length) unrecycle(entering);
    }, { root: scroller, rootMargin: NEAR_MARGIN });

    const far = new IntersectionObserver(entries => {
      let left = false;
      for (const entry of entries) {
        const raw = (entry.target as HTMLElement).dataset.exchangeStart;
        if (raw === undefined) continue;
        const key = Number(raw);
        if (entry.isIntersecting) {
          outside.current.delete(key);
        } else {
          outside.current.add(key);
          revealedPins.current.delete(key);
          left = true;
        }
      }
      if (left) scheduleSweep();
    }, { root: scroller, rootMargin: FAR_MARGIN });

    nearObserver.current = near;
    farObserver.current = far;
    for (const el of elements.current.values()) {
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
  }, [scrollerRef, unrecycle, scheduleSweep]);

  const watch = useCallback((key: number, el: HTMLElement | null) => {
    const prev = elements.current.get(key);
    if (prev && prev !== el) {
      nearObserver.current?.unobserve(prev);
      farObserver.current?.unobserve(prev);
      elements.current.delete(key);
    }
    if (!el) {
      outside.current.delete(key);
      boxes.current.delete(key);
      return;
    }
    elements.current.set(key, el);
    nearObserver.current?.observe(el);
    farObserver.current?.observe(el);
  }, []);

  const wasRecycled = useCallback((key: number) => everRecycled.current.has(key), []);

  return { recycled, wasRecycled, watch, reveal, revealAll };
}
