import { isPaneResizing } from '../ui/paneResize';

// Both transcript windows prepend history in slices. Keep the rows already on screen at the same physical position,
// including in WebKit, whose scroll offsets are whole pixels even when the added layout height is fractional.
export interface SliceScroll {
  scroller: HTMLElement;
  content: HTMLElement;
  contentHeight: number;
  contentBottom: number;
  top: number;
  bottom: boolean;
  atBottom: boolean;
}

export function captureSliceScroll(scroller: HTMLElement, following = false): SliceScroll | undefined {
  const content = scroller.firstElementChild as HTMLElement | null;
  if (!content) return;
  const scrollHeight = scroller.scrollHeight;
  const top = scroller.scrollTop;
  const height = scroller.clientHeight;
  const atBottom = scrollHeight - top - height <= 1;
  const rect = content.getBoundingClientRect();
  return {
    scroller,
    content,
    contentHeight: rect.height,
    contentBottom: rect.bottom - scroller.getBoundingClientRect().top,
    top,
    bottom: following || atBottom,
    atBottom: atBottom && rect.height >= height,
  };
}

// Frame-scoped programmatic scroll guard: tracks scrollers whose scrollTop was just moved by
// pinTranscriptBottom or restoreSliceScroll across all programmatic scroll events in the 2-rAF window
// (cleared immediately on real user input via clearSelfScroll, surviving >50ms frames and double writes).
const selfScrolled = new WeakMap<HTMLElement, { top: number; frame: number }>();

export function markSelfScroll(scroller: HTMLElement, top: number) {
  if (typeof requestAnimationFrame !== 'function') return;
  const prev = selfScrolled.get(scroller);
  if (prev && prev.frame) cancelAnimationFrame(prev.frame);
  const frame = requestAnimationFrame(() => {
    const nextFrame = requestAnimationFrame(() => { selfScrolled.delete(scroller); });
    const cur = selfScrolled.get(scroller);
    if (cur) cur.frame = nextFrame;
  });
  selfScrolled.set(scroller, { top, frame });
}

export function clearSelfScroll(scroller: HTMLElement) {
  const prev = selfScrolled.get(scroller);
  if (!prev) return;
  if (prev.frame) cancelAnimationFrame(prev.frame);
  selfScrolled.delete(scroller);
}

// Peek without deleting: pinTranscriptBottom (margin clear + re-pin) or stacked pins can queue multiple
// programmatic scroll events before the 2-rAF window expires; user gestures clear it via clearSelfScroll.
export function peekSelfScroll(scroller: HTMLElement): number | undefined {
  return selfScrolled.get(scroller)?.top;
}

// At the smallest desktop zoom one native scroll step spans four CSS pixels.
const MAX_SCROLL_ROUNDING_PX = 4;

function restoreSliceScrollWithEnd({ scroller, content, contentHeight, contentBottom, top, bottom, atBottom }: SliceScroll, needEnd: boolean): { added: number; end: number | undefined } {
  const rect = content.getBoundingClientRect();
  const added = rect.height - contentHeight;
  // Earlier tools can land entirely inside a closed fold. Even writing the same offset interrupts a wheel.
  if (!added && !bottom) return { added, end: undefined };
  const portTop = scroller.getBoundingClientRect().top;
  const margin = Number.parseFloat(content.style.marginTop) || 0;
  // Read scrollTop and natural scrollHeight before any margin write to avoid an intermediate forced layout.
  const prevTop = scroller.scrollTop;
  const naturalScrollHeight = bottom && !margin ? scroller.scrollHeight : 0;
  // Normalize the old adjustment first so rounding errors cannot accumulate across slices or inspector transcripts.
  if (margin) content.style.marginTop = '';
  scroller.scrollTop = bottom ? (margin ? scroller.scrollHeight : naturalScrollHeight) : top + added - margin;
  const afterTop = scroller.scrollTop;
  const r = readers.get(scroller);
  if (r) r.scrolled = undefined;
  if (bottom && (afterTop !== prevTop || margin !== 0)) markSelfScroll(scroller, afterTop);
  // A short view gaining overflow, or a following view with a gap, deliberately moves to the new bottom.
  if (bottom && !atBottom) return { added, end: needEnd ? content.getBoundingClientRect().bottom - portTop : undefined };
  // Absorb the difference between fractional layout growth and the scroll the browser actually applied. Its step
  // changes with page zoom, so assuming one CSS pixel still made a zoomed WebKit transcript shake on every slice.
  const afterBottom = content.getBoundingClientRect().bottom - portTop;
  const next = contentBottom - afterBottom;
  // A clamped scroll cannot preserve the old position. Turning that distance into a margin leaves scrollable blank space.
  if (Math.abs(next) > MAX_SCROLL_ROUNDING_PX) return { added, end: afterBottom };
  const marginTop = next ? `${next}px` : '';
  if (content.style.marginTop !== marginTop) content.style.marginTop = marginTop;
  // Adding `marginTop = next` shifts content's bottom by `+next`, landing at `contentBottom` without another layout read.
  return { added, end: contentBottom };
}

export function restoreSliceScroll(kept: SliceScroll) {
  return restoreSliceScrollWithEnd(kept, false).added;
}

// The same margin absorbs native scroll rounding while following the tail. It is outside the observed border box:
// writing padding here resized that box again, so a settled WebKit transcript kept alternating between two layouts.
export function pinTranscriptBottom(scroller: HTMLElement, content: HTMLElement): boolean {
  // During an active horizontal pane drag, avoid toggling content.style.marginTop (which forces extra full-thread
  // layouts to chase sub-pixel rounding on every drag frame); exact rounding settles on pane resize end.
  if (isPaneResizing()) {
    const target = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
    if (Math.abs(scroller.scrollTop - target) <= 0.5) return false;
    const reader = readers.get(scroller);
    if (reader) reader.scrolled = undefined;
    scroller.scrollTop = scroller.scrollHeight;
    return true;
  }
  const rect = content.getBoundingClientRect();
  const port = scroller.getBoundingClientRect();
  const height = scroller.clientHeight;
  const inset = scroller.clientTop;
  // Use the fractional scrollport edge. clientHeight alone rounds it away at non-default zoom.
  const edge = port.bottom - (scroller.offsetHeight - inset - height);
  const scrollHeight = scroller.scrollHeight;
  const margin = content.style.marginTop;
  if (rect.height <= edge - port.top - inset && scrollHeight <= height + 1) {
    if (!margin) return false;
    content.style.marginTop = '';
    return true;
  }
  if (Math.abs(rect.bottom - edge) < 0.001 && scrollHeight - scroller.scrollTop - height <= 1) return false;
  const reader = readers.get(scroller);
  if (reader) reader.scrolled = undefined;
  // Fast path when a rounding margin is already set: scroll without clearing marginTop first. When streaming
  // grows by whole lines the existing adjustment still lands flush on `edge`, avoiding two extra full layouts.
  if (margin) {
    const prevMargin = Number.parseFloat(margin) || 0;
    if (Math.abs(prevMargin) <= MAX_SCROLL_ROUNDING_PX) {
      scroller.scrollTop = scrollHeight;
      if (Math.abs(edge - content.getBoundingClientRect().bottom) < 0.001) return true;
    }
    content.style.marginTop = '';
  }
  scroller.scrollTop = margin ? scroller.scrollHeight : scrollHeight;
  const shift = edge - content.getBoundingClientRect().bottom;
  // Overflowing descendants can extend the scroll range beyond the transcript box. Only compensate for rounding
  // (one native scroll step can span four CSS pixels at the desktop's smallest page zoom).
  if (shift && Math.abs(shift) <= MAX_SCROLL_ROUNDING_PX) content.style.marginTop = `${shift}px`;
  return true;
}

// A slice moves the scroll offset by what it mounted above the reader, and a scroll the reader has in flight does not
// survive that write: WKWebView drops most of the wheel's distance, and Chromium stalls the wheel's animation for as
// long as slices keep landing (docs/dev/ui-motion-layout.md). So a slice waits for the reader: from a wheel, touch,
// key or press on the scroller until the scroll events that follow have stopped for this long
const SCROLL_QUIET_MS = 150;
// Chromium at a device scale above 1 can also run a wheel animation on from the offset it had before a slice landed,
// some frames after the write: the view drops a slice's height towards the start. A wheel turned before the page hears
// of it cannot be waited for, so the slices landed within this long are watched and such a drop is undone
const OVERRIDE_WATCH_MS = 1000;
const OVERRIDE_SLICES = 8;
// A drop is a slice's (or a run of slices') height, plus up to this much of the reader's own scroll in that frame
const OVERRIDE_SLACK_PX = 160;
const OVERRIDE_ROUNDING_PX = 4;

interface Reader {
  // Until when the reader counts as scrolling
  until: number;
  lastMove?: { top: number; time: number; velocity: number };
  // Cached `scroller.scrollTop > 0` updated on scroll events so idle-timer sweeps avoid forcing layout on dirty DOM
  scrolled?: boolean;
  // Slices landed lately, oldest first, and where the content's end showed in the last frame
  landed?: { content: HTMLElement; heights: number[]; until: number; end: number };
}

// Per scroller, kept past the effect that asked: every slice asks again
const readers = new WeakMap<HTMLElement, Reader>();

function readerOf(scroller: HTMLElement): Reader {
  let reader = readers.get(scroller);
  if (reader) return reader;
  const state: Reader = reader = { until: -Infinity };
  const input = () => {
    const now = performance.now();
    // Keep the cached scrollTop>0 verdict across continuous wheel notches so sweeps do not force layout mid-scroll.
    if (now >= state.until) {
      state.scrolled = undefined;
      state.lastMove = undefined;
    }
    state.until = now + SCROLL_QUIET_MS;
  };
  // A press or a key moves the view on purpose (a jump to a prompt, Home): nothing to undo after it
  const pressed = () => {
    state.landed = undefined;
    state.scrolled = undefined;
    state.lastMove = undefined;
    state.until = performance.now() + SCROLL_QUIET_MS;
  };
  for (const type of ['wheel', 'touchmove']) scroller.addEventListener(type, input, { passive: true });
  for (const type of ['keydown', 'pointerdown']) scroller.addEventListener(type, pressed, { passive: true });
  // Momentum, a wheel animation or a dragged scrollbar keep scrolling with no further input. A scroll with no input
  // before it is the page's own (a pin, a slice's correction) and holds nothing
  scroller.addEventListener('scroll', () => {
    const now = performance.now();
    if (now < state.until) {
      state.until = now + SCROLL_QUIET_MS;
      const top = scroller.scrollTop;
      state.scrolled = top > 0;
      const prev = state.lastMove;
      // Coalesced events can share a timestamp. A tiny delta then is not a fling.
      const velocity = prev ? (top - prev.top) / Math.max(6, now - prev.time) : 0;
      state.lastMove = { top, time: now, velocity };
    }
  }, { passive: true });
  readers.set(scroller, reader);
  return reader;
}

// A new transcript in a kept scrollport must not inherit the previous transcript's scroll intent or slice correction.
export function resetReaderScroll(scroller: HTMLElement) {
  const state = readers.get(scroller);
  if (!state) return;
  state.until = -Infinity;
  state.scrolled = undefined;
  state.lastMove = undefined;
  state.landed = undefined;
}

// Keep the ordinary near observer for jumps, reversals and blocks already inside the outer band when a
// fling begins. Only prefetch on its leading edge if the reader can cover a screen in the next 60 ms.
// Both observers use the same geometry snapshot as layout. No per-scroll walks of a long transcript.
const AHEAD_SCREENS = 4.5;
const FAST_SCREEN_MS = 60;
export function observeNear(
  scroller: HTMLElement | null,
  margin: string,
  mount: (entries: IntersectionObserverEntry[], prefetch: boolean) => void,
): Pick<IntersectionObserver, 'observe' | 'unobserve' | 'disconnect'> {
  const near = new IntersectionObserver(entries => mount(entries, false), { root: scroller, rootMargin: margin });
  if (!scroller) return near;
  const reader = readerOf(scroller);
  const ahead = new IntersectionObserver(entries => {
    const move = reader.lastMove;
    if (!move || performance.now() - move.time > FAST_SCREEN_MS || !move.velocity) return;
    const approaching = entries.filter(({ isIntersecting, rootBounds, boundingClientRect }) => {
      if (!isIntersecting || !rootBounds) return false;
      // rootBounds includes both margins. Recover the scrollport without forcing another layout.
      const height = rootBounds.height / (1 + 2 * AHEAD_SCREENS);
      if (Math.abs(move.velocity) * FAST_SCREEN_MS < height) return false;
      return move.velocity < 0
        ? boundingClientRect.bottom <= rootBounds.top + AHEAD_SCREENS * height
        : boundingClientRect.top >= rootBounds.bottom - AHEAD_SCREENS * height;
    });
    if (approaching.length) mount(approaching, true);
  }, { root: scroller, rootMargin: `${AHEAD_SCREENS * 100}% 0px` });
  return {
    observe(el: Element) { near.observe(el); ahead.observe(el); },
    unobserve(el: Element) { near.unobserve(el); ahead.unobserve(el); },
    disconnect() { near.disconnect(); ahead.disconnect(); },
  };
}

// Whether the reader is scrolling `scroller` right now, so a slice has to wait. Starts listening on its first call,
// which must come before any slice can land (the hooks call it as they mount). At the very top nothing is in flight,
// the offset being clamped there: a reader who outran what is mounted gets the next slice at once
export function readerScrolling(scroller: HTMLElement): boolean {
  const state = readerOf(scroller);
  if (performance.now() >= state.until) return false;
  if (state.scrolled !== undefined) return state.scrolled;
  const scrolled = scroller.scrollTop > 0;
  state.scrolled = scrolled;
  return scrolled;
}

// The height of the run of landed slices that `dropped` matches, forgetting that run; 0 when it is the reader's scroll
export function overriddenBy(heights: number[], dropped: number): number {
  for (let from = heights.length - 1; from >= 0; from--) {
    let sum = 0;
    for (let to = from; to < heights.length; to++) {
      sum += heights[to]!;
      // One restored prompt can be shorter than a normal wheel step. That movement is ambiguous, so let it stand.
      if (sum <= OVERRIDE_SLACK_PX) continue;
      if (dropped - sum > -OVERRIDE_ROUNDING_PX && dropped - sum < OVERRIDE_SLACK_PX) {
        heights.splice(from, to - from + 1);
        return sum;
      }
    }
  }
  return 0;
}

// `restoreSliceScroll`, then the watch for the engine undoing it (OVERRIDE_WATCH_MS)
export function landSlice(kept: SliceScroll) {
  const { scroller, content } = kept;
  // The 1000ms post-land rAF watch only guards against Chromium HiDPI smooth-scroll overrides; on macOS WKWebView
  // restoreSliceScrollWithEnd already lands cleanly, so skip the per-frame getBoundingClientRect loop.
  const isMacWebKit = typeof document !== 'undefined' && document.documentElement.hasAttribute('data-macos-webkit');
  const { added, end: initialEnd } = restoreSliceScrollWithEnd(kept, !isMacWebKit);
  if (isMacWebKit || added <= 0 || typeof requestAnimationFrame !== 'function') return;
  const reader = readerOf(scroller);
  const end = () => content.getBoundingClientRect().bottom - scroller.getBoundingClientRect().top;
  const until = performance.now() + OVERRIDE_WATCH_MS;
  const watched = reader.landed;
  if (watched?.content === content) {
    watched.heights.push(added);
    if (watched.heights.length > OVERRIDE_SLICES) watched.heights.shift();
    watched.until = until;
    watched.end = initialEnd ?? end();
    return;
  }
  const landed = reader.landed = { content, heights: [added], until, end: initialEnd ?? end() };
  const check = () => {
    if (reader.landed !== landed) return;
    if (!content.isConnected || !landed.heights.length || performance.now() > landed.until) {
      reader.landed = undefined;
      return;
    }
    const now = end();
    const undone = overriddenBy(landed.heights, now - landed.end);
    if (undone) {
      scroller.scrollTop += undone;
      reader.scrolled = undefined;
    }
    landed.end = undone ? end() : now;
    requestAnimationFrame(check);
  };
  requestAnimationFrame(check);
}
