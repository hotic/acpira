import { isPaneDraining, isPaneResizing, notifyScrollerRewrap, onPaneDrainEnd, onPaneResizeEnd, reanchorScrollers } from './paneResize';

// WebKit lays out an auto-height box inside a flex or grid container before it adds the box's horizontal scrollbar, and
// does not lay the ancestors out again: the box then overflows its parent by the bar's height until something re-lays
// that subtree out (a diff's colours landing, a hover). On a session switch every wide code card grew by the bar a beat
// after it showed, and a thread held to its bottom jumped by the sum. A box that overflows sideways gets `data-hbar`
// (`overflow-x: scroll` in base.css) before it paints: a bar present from the start is part of the first layout.
// Chromium sizes these boxes right, so it skips all of this.
const webkit = typeof CSS !== 'undefined' && CSS.supports('-webkit-nbsp-mode', 'space');

let sharedResize: ResizeObserver | undefined;
const deferred = new Set<HTMLElement>();
let subscribedEnd = false;
let flushFrame = 0;

function syncElements(elements: Iterable<HTMLElement>, compensateAnchors = false) {
  const flips: { el: HTMLElement; wide: boolean }[] = [];
  for (const el of elements) {
    if (!el.isConnected) continue;
    const wide = el.scrollWidth > el.clientWidth;
    if (el.hasAttribute('data-hbar') !== wide) flips.push({ el, wide });
  }
  if (!flips.length) return;
  const changedEls = compensateAnchors ? flips.map(f => f.el) : undefined;
  if (changedEls) notifyScrollerRewrap(changedEls);
  for (const { el, wide } of flips) el.toggleAttribute('data-hbar', wide);
  if (changedEls) reanchorScrollers(changedEls);
}

const DEFERRED_BATCH = 24;

function flushDeferred() {
  flushFrame = 0;
  if (!deferred.size || isPaneResizing() || isPaneDraining()) return;
  const batch: HTMLElement[] = [];
  for (const el of deferred) {
    deferred.delete(el);
    batch.push(el);
    if (batch.length >= DEFERRED_BATCH) break;
  }
  syncElements(batch, true);
  if (deferred.size) scheduleFlushDeferred();
}

function scheduleFlushDeferred() {
  if (flushFrame || !deferred.size || isPaneResizing() || isPaneDraining()) return;
  if (typeof requestAnimationFrame === 'function') flushFrame = requestAnimationFrame(flushDeferred);
  else flushDeferred();
}

// Resize callbacks run after layout and before paint, so a flip here is laid out in the same frame. All reads, then
// all writes: the batch costs one layout. The border box is observed: an auto-height box gaining its bar grows by it
// while its content box keeps its size
function observer(): ResizeObserver {
  if (!subscribedEnd) {
    subscribedEnd = true;
    onPaneResizeEnd(scheduleFlushDeferred);
    onPaneDrainEnd(scheduleFlushDeferred);
  }
  return sharedResize ??= new ResizeObserver(entries => {
    if (isPaneResizing() || isPaneDraining()) {
      for (const { target } of entries) deferred.add(target as HTMLElement);
      return;
    }
    const elements: HTMLElement[] = [];
    for (const { target } of entries) {
      const el = target as HTMLElement;
      deferred.delete(el);
      elements.push(el);
    }
    syncElements(elements);
  });
}

// Ref callback for a box that may scroll sideways (code, diffs, command output, tables): stable, so it can sit in JSX
export function scrollbarRoom(element: HTMLElement | null): (() => void) | undefined {
  if (!element || !webkit || typeof ResizeObserver === 'undefined') return undefined;
  observer().observe(element, { box: 'border-box' });
  return () => {
    deferred.delete(element);
    sharedResize?.unobserve(element);
  };
}
