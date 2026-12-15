import { useCallback } from 'react';

// Batch scroll-fade measurements into a read-then-write pass after paint (for scroll / MutationObserver)
// or directly inside ResizeObserver (post-layout, pre-paint), so mounting or mutating scrollable trees and
// cards never forces a synchronous style+layout pass.
const pending = new Set<HTMLElement>();
let frameId: number | undefined;
let postChannel: MessageChannel | undefined;
let postQueued = false;
let sharedResize: ResizeObserver | undefined;

// Mirror fade state onto a non-scrolling [data-fade-host] wrapper when present, keeping static edge overlays out of the scroller.
function syncFadeAttr(el: HTMLElement, attr: 'data-more-above' | 'data-more-below', on: boolean) {
  if (el.hasAttribute(attr) !== on) el.toggleAttribute(attr, on);
  const host = el.parentElement;
  if (host?.hasAttribute('data-fade-host') && host.hasAttribute(attr) !== on) host.toggleAttribute(attr, on);
}

function updateOne(el: HTMLElement) {
  if (el.clientHeight < 1) return;
  const overflow = el.scrollHeight - el.clientHeight;
  const above = overflow > 1 && el.scrollTop > 1;
  const below = overflow > 1 && overflow - el.scrollTop > 1;
  syncFadeAttr(el, 'data-more-above', above);
  syncFadeAttr(el, 'data-more-below', below);
}

function applyBatch(elements: HTMLElement[]) {
  if (!elements.length) return;
  // Read pass: read all geometry before mutating any attribute so the browser layouts at most once.
  const next = elements.map(el => {
    if (!el.isConnected) return undefined;
    const ch = el.clientHeight;
    if (ch < 1) return undefined;
    const overflow = el.scrollHeight - ch;
    const top = el.scrollTop;
    return { el, above: overflow > 1 && top > 1, below: overflow > 1 && overflow - top > 1 };
  });
  // Write pass: only touch attributes that actually flipped (paint-only custom props/masks, never resizes).
  for (const item of next) {
    if (!item) continue;
    const { el, above, below } = item;
    syncFadeAttr(el, 'data-more-above', above);
    syncFadeAttr(el, 'data-more-below', below);
  }
}

function flush() {
  frameId = undefined;
  postQueued = false;
  if (!pending.size) return;
  const batch = [...pending];
  pending.clear();
  applyBatch(batch);
}

function schedulePostPaintFlush() {
  if (postQueued) return;
  postQueued = true;
  if (typeof MessageChannel !== 'undefined') {
    if (!postChannel) {
      postChannel = new MessageChannel();
      postChannel.port1.onmessage = flush;
    }
    postChannel.port2.postMessage(undefined);
  } else {
    setTimeout(flush, 0);
  }
}

function scheduleElement(el: HTMLElement) {
  if (typeof requestAnimationFrame === 'undefined') { updateOne(el); return; }
  pending.add(el);
  if (frameId !== undefined || postQueued) return;
  // Defer past the frame's layout & paint via rAF -> MessageChannel: if ResizeObserver already measured the
  // element post-layout (deleting it from `pending`), the post-paint callback is a no-op; otherwise it reads
  // already-clean layout with zero forced recalc.
  frameId = requestAnimationFrame(() => {
    frameId = undefined;
    if (!pending.size) return;
    schedulePostPaintFlush();
  });
}

function resizeObserver(): ResizeObserver | undefined {
  if (typeof ResizeObserver === 'undefined') return undefined;
  return (sharedResize ??= new ResizeObserver(entries => {
    // ResizeObserver delivers right after layout and before paint; measuring here reads already-clean layout
    // instead of deferring into next frame's rAF (where scroll/React mutations have dirtied layout again).
    const batch: HTMLElement[] = [];
    for (const entry of entries) {
      const el = entry.target as HTMLElement;
      pending.delete(el);
      batch.push(el);
    }
    applyBatch(batch);
  }));
}

// Fade only edges with hidden content. Observe text updates and disclosure sizing,
// so streaming, resizing and mounting an initially empty output update immediately.
export function useScrollFade<T extends HTMLElement>() {
  return useCallback((element: T | null) => {
    if (!element) return;
    const schedule = () => scheduleElement(element);
    const size = resizeObserver();
    if (size) size.observe(element);
    else schedule();
    element.addEventListener('scroll', schedule, { passive: true });
    const content = new MutationObserver(schedule);
    content.observe(element, { childList: true, characterData: true, subtree: true });
    return () => {
      element.removeEventListener('scroll', schedule);
      size?.unobserve(element);
      content.disconnect();
      pending.delete(element);
    };
  }, []);
}
