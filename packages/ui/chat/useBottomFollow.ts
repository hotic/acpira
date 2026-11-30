import { createContext, useContext, useLayoutEffect, useRef, useState, useSyncExternalStore, type DependencyList, type RefObject } from 'react';
import { pinTranscriptBottom } from './sliceScroll';
import { anchorOffset, followsBottom, overflowYOf, pressAnchorNode, readingAnchor, readingOffset, SCROLL_INTENT_MS, scrollerUsable, type ReadingAnchor } from './promptStuck';

// How long after a width change, or after `FollowState.rewrap`, a height change still belongs to the re-wrap
const REWRAP_SETTLE_MS = 100;
// The first height change after `FollowState.rewrap` belongs to it however long its layout took, up to this
const REWRAP_DUE_MS = 1000;

// Whether the transcript is following its bottom, for rows that must not move under a reader who scrolled up
// (the live turn's automatic fold closes wait for them). Subscribed per reader, so a scroll re-renders nothing else
export class FollowState {
  value = true;
  // Stop following as a reader's own scroll would, before the page moves the view itself (a plugin's scrollTo)
  release: () => void = () => this.set(false);
  // The height change about to land is a re-wrap, not growth: what the reader has stays put through it as through a
  // width change (exchangeSkip.ts lays the exchanges out of sight out again once the width has settled)
  rewrap = () => { this.rewrapAt = performance.now(); this.rewrapDue = true; };
  rewrapAt = -Infinity;
  // Told, and not yet reported by the content's observer
  rewrapDue = false;
  // Parts of the transcript still hold the height of an earlier width (exchangeSkip.ts measures them again once the width
  // has settled). One coming into sight meanwhile is laid out at the new width, with no word from anyone
  stale = false;
  setStale = (stale: boolean) => { this.stale = stale; };
  // Whether a height change reported now belongs to a re-wrap. Laying a batch of long exchanges out again can take well
  // over REWRAP_SETTLE_MS on a busy machine; timed alone, its report counted as plain growth and moved the text under a
  // parked reader by screens
  inRewrap(now = performance.now()) {
    const since = now - this.rewrapAt;
    return this.stale || since < REWRAP_SETTLE_MS || (this.rewrapDue && since < REWRAP_DUE_MS);
  }
  private listeners = new Set<() => void>();
  set(value: boolean) {
    if (value === this.value) return;
    this.value = value;
    for (const listener of this.listeners) listener();
  }
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
}

export const FollowContext = createContext<FollowState | undefined>(undefined);
const idle = () => () => {};

export function useFollowing(): boolean {
  const state = useContext(FollowContext);
  return useSyncExternalStore(state?.subscribe ?? idle, () => state?.value ?? true);
}

// Bottom follow for a transcript scroller (the main thread and the subagent inspector's session tab).
// Transcript changes pin the view to the bottom while following; scrolling up releases the follow and returning
// to the bottom restores it (see `followsBottom`). The scroller's own box is observed so a shrinking viewport
// (composer grows, panel narrows) keeps the tail visible.
//
// Content can also grow with no transcript change: images, mermaid diagrams and other async renders gain height
// after the pin, which left a freshly (re)opened session parked above its tail. The content box is observed for that,
// but only until the user touches the scroller: a fold opened by hand must stay under the pointer while content grows
// below it. The next transcript change that pins re-arms it, since growth after a pin belongs to that change.
// Covers the fold open / close transitions (--dur-open 220ms, --dur-close 320ms) after a press inside the scroller,
// so a stream chunk arriving mid-toggle cannot re-arm content-growth pinning while the fold is still opening
const FOLD_SETTLE_MS = 400;
const DRAG_SLOP_PX = 8;

export function useBottomFollow(scroller: RefObject<HTMLDivElement | null>, content: RefObject<HTMLDivElement | null>, resetKey: unknown, changes: DependencyList, prompt?: unknown): FollowState {
  const pinned = useRef(true);
  const untouched = useRef(true);
  const holding = useRef(-Infinity);
  const holdingDown = useRef(false);
  const [follow] = useState(() => new FollowState());
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    pinned.current = true;
    follow.set(true);
    untouched.current = true;
    holding.current = -Infinity;
    holdingDown.current = false;
    // What a press landed on and where it shows in the scroller: content growing above it (a skin's borders, an image or
    // closing editor higher up) would move it from under the pointer, so the view moves with it while the press and its
    // fold transition settle (FOLD_SETTLE_MS). Growth below it (a fold it opened) moves nothing. Every scroll or pin
    // re-reads where it shows, and dragging, scrolling, typing or settling past FOLD_SETTLE_MS drops it
    let anchor: { node: Element; at: number } | undefined;
    let downX = 0;
    let downY = 0;
    const syncAnchor = () => {
      if (!anchor) return;
      const at = anchorOffset(anchor.node, el);
      if (at === undefined) anchor = undefined;
      else anchor.at = at;
    };
    // A re-wrap (a pane dragged or easing beside the chat, the window resized) changes every height above a reader parked
    // above the tail, which moved the text under them by whole paragraphs. `reading` is what they have at the top of the
    // view, and the view moves with it. It is read after the reader's own scrolls and plain growth, never after such a
    // move: WebKit's offsets are whole pixels, and re-reading would add the rounding up over a drag
    let reading: ReadingAnchor | undefined;
    // The offset the last such move left, to tell its scroll event from the reader's
    let heldTop: number | undefined;
    const read = (usable?: boolean) => {
      const body = content.current;
      reading = body && !pinned.current && (usable ?? scrollerUsable(el)) ? readingAnchor(body, el) : undefined;
    };
    const hold = () => {
      const at = reading && readingOffset(reading, el);
      if (at === undefined) return read(true);
      const shift = at - reading!.at;
      if (Math.abs(shift) < 0.5) return;
      el.scrollTop += shift;
      heldTop = el.scrollTop;
    };
    const pin = (usable?: boolean) => {
      const body = content.current;
      if (!body || !pinned.current || !(usable ?? scrollerUsable(el)) || !pinTranscriptBottom(el, body)) return false;
      syncAnchor();
      return true;
    };
    let lastH = -1;
    // Only re-pin when the scroller's height changes; a width-only resize (or WebKit's scrollbar gutter settling)
    // must not snap the view while a fold opens under the pointer.
    const syncBox = () => {
      const h = el.clientHeight;
      if (h <= 0 || h === lastH) return;
      const had = lastH > 0;
      lastH = h;
      if (had) pin();
    };
    syncBox();
    pin();
    // A hidden sidebar collapses the scroller to no box and fires a scroll that looks like "left the bottom".
    let lastTop = el.scrollTop;
    // The reader's own scrolling: a pointer held on the scroller (its scrollbar, a selection drag), or a wheel, touch or
    // key within SCROLL_INTENT_MS; any other upward scroll is a clamp and is pinned back (see followsBottom)
    let pointerDown = false;
    let intentAt = -Infinity;
    const intent = () => pointerDown || performance.now() - intentAt < SCROLL_INTENT_MS;
    // A slice's own scroll event can arrive between the reader's wheel-up and its first native scroll. That event
    // still reports the old bottom. Let the wheel move away before another scroll or resize can re-arm the follow.
    let pendingWheelUp = false;
    const awaitingWheel = () => pendingWheelUp && !pinned.current && intent();
    // The content's width as the observer last reported it: a scroll that finds another one comes from a re-wrap the
    // observer has not reported yet
    let seenWidth = -1;
    // The width changed: everything re-wraps. A press anchor keeps a toggled row under the pointer while its fold moves
    // the rows below; a width change is never that toggle (the press opened a pane beside the thread, at most), and kept,
    // it held the pressed row against the tail a reader was following, which then stopped following the working turn
    const resized = () => {
      follow.rewrap();
      anchor = undefined;
    };
    const rewrapping = () => {
      const width = content.current?.offsetWidth;
      if (width !== undefined && seenWidth >= 0 && width !== seenWidth) {
        resized();
        seenWidth = width;
      }
      return follow.inRewrap();
    };
    const metrics = { clientHeight: 0, scrollHeight: 0, scrollTop: 0 };
    const onScroll = () => {
      metrics.clientHeight = el.clientHeight;
      if (metrics.clientHeight < 1 || el.clientWidth < 1) return;
      const was = pinned.current;
      const user = intent();
      // A re-wrap that shortens the transcript (a pane closing or narrowing beside it) clamps the offset of a reader
      // parked near the tail, and WebKit delivers that clamp's scroll before the observer reports the new width: taken
      // as the reader reaching the bottom, it pinned the tail and the hold below never ran. It belongs to the re-wrap
      if (!was && !user && rewrapping()) {
        hold();
        lastTop = el.scrollTop;
        return;
      }
      metrics.scrollHeight = el.scrollHeight;
      metrics.scrollTop = el.scrollTop;
      const next = followsBottom(metrics, was, lastTop, user, untouched.current);
      if (next && awaitingWheel()) return;
      pendingWheelUp = false;
      pinned.current = next;
      follow.set(pinned.current);
      const adjusted = was && next && !user && metrics.scrollHeight - metrics.scrollTop - metrics.clientHeight > 1 && pin(true);
      lastTop = adjusted || was !== next ? el.scrollTop : metrics.scrollTop;
      if (!adjusted) syncAnchor();
      if (lastTop !== heldTop) {
        heldTop = undefined;
        read(true);
      }
    };
    // Whether the browser has clamped the offset since the reader's last input: content above a held tail shrank (a
    // fold closing over it), so the tail stays aligned every frame. A fold closing back to
    // where it opened from never clamps: there the top stays put, and re-aligning in its last frames twitched it
    let clamping = false;
    let seenTop = el.scrollTop;
    const touched = () => {
      pendingWheelUp = false;
      untouched.current = false;
      intentAt = holding.current = performance.now();
      clamping = false;
      seenTop = el.scrollTop;
    };
    follow.release = () => { anchor = undefined; touched(); pinned.current = false; follow.set(false); };
    const pressed = (event: PointerEvent) => {
      pointerDown = holdingDown.current = true;
      downX = event.clientX;
      downY = event.clientY;
      touched();
      const node = pressAnchorNode(event.target, content.current);
      const at = node !== undefined ? anchorOffset(node, el) : undefined;
      anchor = node !== undefined && at !== undefined ? { node, at } : undefined;
    };
    const dragged = (event: PointerEvent) => {
      if (pointerDown && anchor && Math.hypot(event.clientX - downX, event.clientY - downY) > DRAG_SLOP_PX) {
        anchor = undefined;
      }
    };
    const typed = () => { anchor = undefined; touched(); };
    const released = () => {
      if (pointerDown) {
        pointerDown = holdingDown.current = false;
        intentAt = holding.current = performance.now();
      }
    };
    const cancelled = () => {
      anchor = undefined;
      released();
    };
    // A wheel over a nested scrollport (thought, command output, code) scrolls that box first, not the thread.
    const takesWheel = (event: WheelEvent) => {
      for (let node = event.target as Element | null; node && node !== el; node = node.parentElement) {
        if (node.scrollTop <= 0 || node.scrollHeight <= node.clientHeight) continue;
        const overflowY = overflowYOf(node);
        if (overflowY === 'auto' || overflowY === 'scroll') return false;
      }
      return el.scrollTop > 0;
    };
    // A history slice can prepend before the wheel's scroll event arrives, making the corrected offset look like a
    // downward scroll. Release on upward wheel intent itself, but only when the thread takes the vertical gesture.
    const moved = (event: WheelEvent | TouchEvent) => {
      intentAt = performance.now();
      anchor = undefined;
      pendingWheelUp = false;
      if ('deltaY' in event && event.deltaY < 0 && !event.ctrlKey && Math.abs(event.deltaY) >= Math.abs(event.deltaX) && takesWheel(event)) {
        pendingWheelUp = true;
        pinned.current = false;
        follow.set(false);
      }
    };
    // A fold opened or closed by hand changes scrollHeight without firing a scroll event: sync the bottom state so
    // an opened fold that now overflows below shows the bottom fade (and is not yanked to the bottom by the next
    // streamed chunk), and closing it back into the viewport restores the follow.
    let lastWidth = -1;
    const grew = (entries: ResizeObserverEntry[]) => {
      const width = entries[entries.length - 1]?.contentRect.width ?? lastWidth;
      const box = content.current?.offsetWidth ?? seenWidth;
      if (lastWidth >= 0 && width !== lastWidth && box !== seenWidth) resized();
      else if (lastWidth >= 0 && width !== lastWidth) follow.rewrap();
      lastWidth = width;
      seenWidth = box;
      const rewrap = follow.inRewrap();
      follow.rewrapDue = false;
      if (anchor && !pointerDown && performance.now() - holding.current >= FOLD_SETTLE_MS) {
        anchor = undefined;
      }
      // A re-wrap keeps what the reader has: the tail when held (growth alone lets go of it once they touched the
      // thread), else the top of the view. A press still settling keeps its own row under the pointer below
      if (rewrap && !anchor && scrollerUsable(el)) {
        if (!pinned.current) hold();
        else if (!untouched.current) pin();
        seenTop = el.scrollTop;
      }
      if (untouched.current) {
        pin();
        if (!rewrap) read();
        return;
      }
      if (!scrollerUsable(el)) return;
      if (anchor) {
        const nowAt = anchorOffset(anchor.node, el);
        if (nowAt === undefined) {
          anchor = undefined;
        } else {
          const shift = nowAt - anchor.at;
          if (Math.abs(shift) >= 1) {
            el.scrollTop += shift;
            syncAnchor();
          } else {
            anchor.at = nowAt;
          }
        }
      }
      const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight <= 1 && !awaitingWheel();
      if (pinned.current !== atBottom) {
        pinned.current = atBottom;
        follow.set(atBottom);
      }
      // A fold opening below the pointer keeps the reading position. Only a clamped tail needs alignment.
      if (el.scrollTop < seenTop - 0.5) clamping = true;
      if (atBottom && clamping) pin();
      seenTop = el.scrollTop;
      if (!rewrap || pinned.current) read();
    };
    el.addEventListener('scroll', onScroll, { passive: true });
    el.addEventListener('pointerdown', pressed, { passive: true });
    el.addEventListener('keydown', typed);
    el.addEventListener('wheel', moved, { passive: true });
    el.addEventListener('touchmove', moved, { passive: true });
    // The release or a selection drag leaving the scroller can land outside it
    window.addEventListener('pointermove', dragged, { passive: true });
    window.addEventListener('pointerup', released, { passive: true });
    window.addEventListener('pointercancel', cancelled, { passive: true });
    const box = new ResizeObserver(syncBox);
    box.observe(el);
    const body = new ResizeObserver(grew);
    if (content.current) body.observe(content.current, { box: 'border-box' });
    return () => {
      box.disconnect();
      body.disconnect();
      el.removeEventListener('scroll', onScroll);
      el.removeEventListener('pointerdown', pressed);
      el.removeEventListener('keydown', typed);
      el.removeEventListener('wheel', moved);
      el.removeEventListener('touchmove', moved);
      window.removeEventListener('pointermove', dragged);
      window.removeEventListener('pointerup', released);
      window.removeEventListener('pointercancel', cancelled);
    };
  // The refs are stable; `resetKey` names the transcript whose content element is mounted
  }, [resetKey]);
  // A new prompt (sent here or from another window) brings the reader back to the tail, even after a scroll away or a
  // click in the thread (a plugin card's Apply) released the follow; `prompt` is the last user turn, whose reference
  // stays the same across stream chunks and history slices (shared/reuse.ts)
  const lastPrompt = useRef(prompt);
  useLayoutEffect(() => {
    if (lastPrompt.current === prompt) return;
    const had = lastPrompt.current !== undefined;
    lastPrompt.current = prompt;
    const el = scroller.current;
    if (!had || !el || !scrollerUsable(el)) return;
    pinned.current = true;
    untouched.current = true;
    holding.current = -Infinity;
    holdingDown.current = false;
    follow.set(true);
    if (content.current) pinTranscriptBottom(el, content.current);
  }, [prompt]);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || !pinned.current || holdingDown.current || performance.now() - holding.current < FOLD_SETTLE_MS) return;
    if (!scrollerUsable(el)) return;
    if (content.current) pinTranscriptBottom(el, content.current);
    untouched.current = true;
  }, changes);
  return follow;
}
