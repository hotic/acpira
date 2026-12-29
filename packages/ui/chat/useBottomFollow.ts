import { createContext, useContext, useLayoutEffect, useRef, useState, useSyncExternalStore, type DependencyList, type RefObject } from 'react';
import type { UserTurn } from '@acpira/shared/transcript';
import { clearSelfScroll, peekSelfScroll, pinTranscriptBottom } from './sliceScroll';
import { advanceDownWheel, anchorOffset, bringsToTail, followsBottom, overflowYOf, pressAnchorNode, readingAnchor, readingOffset, REATTACH_SETTLE_MS, SCROLL_INTENT_MS, scrollerUsable, wheelDeltaPx, type DownWheelState, type ReadingAnchor } from './promptStuck';
import { isPaneResizing, onPaneResizeEnd, registerResizeScroller } from '../ui/paneResize';

// How long after a width change, or after `FollowState.rewrap`, a height change still belongs to the re-wrap
const REWRAP_SETTLE_MS = 100;
// The first height change after `FollowState.rewrap` belongs to it however long its layout took, up to this
const REWRAP_DUE_MS = 1000;

// Whether the transcript is following its bottom, for rows that must not move under a reader who scrolled up
// (the live turn's automatic fold closes wait for them). Subscribed per reader, so a scroll re-renders nothing else
export class FollowState {
  value = true;
  // A parked reader's last screen stays mounted until the transcript grows past it.
  readonly onNextResize = new Set<() => void>();
  // Stop following as a reader's own scroll would, before the page moves the view itself (a plugin's scrollTo)
  release: () => void = () => this.set(false);
  // A widget wheel can scroll the transcript without its DOM event ever reaching the parent.
  noteWidgetWheelUp?: () => void;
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
  // Separate flag for drag-time width-frozen blocks (paneResize.ts) so Chromium exchangeSkip never collides with it.
  dragStale = false;
  setDragStale = (stale: boolean) => { this.dragStale = stale; };
  // Whether a height change reported now belongs to a re-wrap. Laying a batch of long exchanges out again can take well
  // over REWRAP_SETTLE_MS on a busy machine; timed alone, its report counted as plain growth and moved the text under a
  // parked reader by screens
  inRewrap(now = performance.now()) {
    const since = now - this.rewrapAt;
    return this.stale || this.dragStale || since < REWRAP_SETTLE_MS || (this.rewrapDue && since < REWRAP_DUE_MS);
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
// Throttle reading-anchor DOM walks during active scrolling; flushed eagerly on window pointerdown or settle
const READ_THROTTLE_MS = 64;
// Timer-scoped programmatic pin guard: absorbs async scroll events from pin() without scheduling nested rAFs
// on every streaming chunk (which would otherwise keep a 120-160 Hz DisplayLink awake continuously).
const SELF_PIN_GUARD_MS = 150;

export function useBottomFollow(scroller: RefObject<HTMLDivElement | null>, content: RefObject<HTMLDivElement | null>, resetKey: unknown, changes: DependencyList, prompt?: UserTurn, catchingUp = false): FollowState {
  const pinned = useRef(true);
  const untouched = useRef(true);
  const holding = useRef(-Infinity);
  const holdingDown = useRef(false);
  const usableRef = useRef(false);
  const roObservingRef = useRef(false);
  const markSelfPinned = useRef<((top: number) => void) | undefined>(undefined);
  const jumpToTail = useRef<(() => void) | undefined>(undefined);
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
    let readTimer: ReturnType<typeof setTimeout> | undefined;
    let lastReadAt = -Infinity;
    let readPending = false;
    const clearRead = () => {
      readPending = false;
      if (readTimer !== undefined) { clearTimeout(readTimer); readTimer = undefined; }
    };
    const read = (usable?: boolean) => {
      clearRead();
      const body = content.current;
      reading = body && !pinned.current && (usable ?? scrollerUsable(el)) ? readingAnchor(body, el) : undefined;
      if (reading) lastReadAt = performance.now();
    };
    const scheduleRead = () => {
      if (pinned.current) { clearRead(); reading = undefined; return; }
      const now = performance.now();
      const elapsed = now - lastReadAt;
      if (elapsed >= READ_THROTTLE_MS) {
        read(true);
        return;
      }
      readPending = true;
      if (readTimer !== undefined) return;
      readTimer = setTimeout(() => {
        readTimer = undefined;
        if (readPending && !pinned.current) read();
      }, READ_THROTTLE_MS - elapsed);
    };
    const flushRead = () => {
      if (readPending && !pinned.current) read();
    };
    // Skip the expensive readingAnchor() tree walk during scrolled-up streaming when the existing anchor stayed put.
    const refreshReadAfterGrowth = (usable?: boolean) => {
      if (pinned.current || !(usable ?? scrollerUsable(el))) { clearRead(); reading = undefined; return; }
      if (!readPending && reading) {
        const at = readingOffset(reading, el);
        if (at !== undefined && Math.abs(at - reading.at) < 0.5) return;
      }
      read(true);
    };
    const hold = () => {
      // Never re-read after a re-wrap has already laid out: drop any pending read timer so the pre-rewrap anchor stays intact.
      clearRead();
      const at = reading && readingOffset(reading, el);
      if (at === undefined) return read(true);
      const shift = at - reading!.at;
      if (Math.abs(shift) < 0.5) return;
      el.scrollTop += shift;
      heldTop = el.scrollTop;
    };
    let lastTop = 0;
    let selfPinTop: number | undefined;
    let selfPinTimer: ReturnType<typeof setTimeout> | undefined;
    const clearSelfPin = () => {
      selfPinTop = undefined;
      if (selfPinTimer !== undefined) { clearTimeout(selfPinTimer); selfPinTimer = undefined; }
    };
    const armSelfPin = (top: number) => {
      selfPinTop = top;
      if (selfPinTimer !== undefined) clearTimeout(selfPinTimer);
      selfPinTimer = setTimeout(() => {
        selfPinTimer = undefined;
        selfPinTop = undefined;
      }, SELF_PIN_GUARD_MS);
    };
    markSelfPinned.current = (top: number) => {
      lastTop = top;
      armSelfPin(top);
    };
    const pin = (usable?: boolean) => {
      const body = content.current;
      if (!body || !pinned.current || !(usable ?? scrollerUsable(el))) return false;
      if (!pinTranscriptBottom(el, body)) return false;
      const afterTop = el.scrollTop;
      lastTop = afterTop;
      // Arm unconditionally whenever pinTranscriptBottom wrote scrollTop or marginTop: clearing marginTop
      // can briefly clamp scrollTop and queue an async scroll event even when afterTop returns to prevTop.
      armSelfPin(afterTop);
      syncAnchor();
      return true;
    };
    let lastH = -1;
    // Only re-pin when the scroller's height changes; a width-only resize (or WebKit's scrollbar gutter settling)
    // must not snap the view while a fold opens under the pointer.
    const syncBox = (entries?: ResizeObserverEntry[]) => {
      const rect = entries?.[entries.length - 1]?.contentRect;
      const h = rect ? rect.height : el.clientHeight;
      const w = rect ? rect.width : el.clientWidth;
      usableRef.current = h >= 1 && w >= 1;
      if (h <= 0 || h === lastH) return;
      const had = lastH > 0;
      lastH = h;
      if (had) pin(usableRef.current);
    };
    syncBox();
    pin();
    // A hidden sidebar collapses the scroller to no box and fires a scroll that looks like "left the bottom".
    lastTop = el.scrollTop;
    // The reader's own scrolling: a pointer held on the scroller (its scrollbar, a selection drag), or a wheel, touch or
    // key within SCROLL_INTENT_MS; any other upward scroll is a clamp and is pinned back (see followsBottom)
    let pointerDown = false;
    let intentAt = -Infinity;
    const intent = () => pointerDown || performance.now() - intentAt < SCROLL_INTENT_MS;
    // A slice's own scroll event can arrive between the reader's wheel-up and its first native scroll. That event
    // still reports the old bottom. Let the wheel move away before another scroll or resize can re-arm the follow.
    let pendingWheelUp = false;
    const awaitingWheel = () => pendingWheelUp && !pinned.current && intent();
    // Smooth-scrolling browsers clamp a downward wheel's target to the scrollHeight at wheel time, so chasing a
    // rapidly streaming tail can stall 40-150 px short of the new bottom. Track downward wheel travel and re-attach
    // as soon as the user's wheel reaches the bottom, shielding against trailing ticks of that same wheel animation.
    const downWheel: DownWheelState = { target: -Infinity, at: -Infinity };
    let reattachedUntil = -Infinity;
    const clearDownWheel = () => {
      downWheel.target = -Infinity;
      downWheel.at = -Infinity;
      reattachedUntil = -Infinity;
    };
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
    let widgetWheelAt = -Infinity;
    follow.noteWidgetWheelUp = () => { widgetWheelAt = performance.now(); };
    const onScroll = () => {
      // An inner list may take the entire wheel. Its input counts only if the native thread offset moved up.
      const fromWidget = performance.now() - widgetWheelAt < SCROLL_INTENT_MS && el.scrollTop < lastTop;
      if (fromWidget) { clearDownWheel(); anchor = undefined; }
      const user = intent() || fromWidget;
      // Skip all async scroll events emitted by our own pin() / restoreSliceScroll() while untouched at the tail:
      // cleared immediately on real user input.
      if (pinned.current && !user && untouched.current && !anchor) {
        const selfTop = selfPinTop ?? peekSelfScroll(el);
        if (selfTop !== undefined) {
          lastTop = selfTop;
          return;
        }
      }
      clearSelfPin();
      clearSelfScroll(el);
      metrics.clientHeight = el.clientHeight;
      if (metrics.clientHeight < 1 || el.clientWidth < 1) return;
      const was = pinned.current;
      // A re-wrap that shortens the transcript (a pane closing or narrowing beside it) clamps the offset of a reader
      // parked near the tail, and WebKit delivers that clamp's scroll before the observer reports the new width: taken
      // as the reader reaching the bottom, it pinned the tail and the hold below never ran. It belongs to the re-wrap
      if (!was && !user && rewrapping()) {
        // Our own hold() write already positioned the anchor; skip redundant DOM rect reads on its async scroll event.
        if (heldTop !== undefined && Math.abs(el.scrollTop - heldTop) < 0.5) {
          lastTop = el.scrollTop;
          return;
        }
        hold();
        lastTop = el.scrollTop;
        return;
      }
      metrics.scrollHeight = el.scrollHeight;
      metrics.scrollTop = el.scrollTop;
      if (was && performance.now() < reattachedUntil) {
        if (metrics.scrollHeight - metrics.scrollTop - metrics.clientHeight > 1) pin(true);
        lastTop = el.scrollTop;
        return;
      }
      if (!was && metrics.scrollTop < lastTop - 1) downWheel.target = -Infinity;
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
        scheduleRead();
      }
    };
    // Whether the browser has clamped the offset since the reader's last input: content above a held tail shrank (a
    // fold closing over it), so the tail stays aligned every frame. A fold closing back to
    // where it opened from never clamps: there the top stays put, and re-aligning in its last frames twitched it
    let clamping = false;
    let seenTop = el.scrollTop;
    const touched = () => {
      clearSelfPin();
      clearSelfScroll(el);
      clearDownWheel();
      pendingWheelUp = false;
      untouched.current = false;
      intentAt = holding.current = performance.now();
      clamping = false;
      seenTop = el.scrollTop;
    };
    follow.release = () => {
      // A programmatic jump replaces the reading anchor too. A pending resize from the prepend
      // would otherwise restore the old screen immediately after the jump.
      clearRead();
      reading = undefined;
      heldTop = undefined;
      anchor = undefined;
      touched();
      pinned.current = false;
      follow.set(false);
    };
    // Submitting an inline edit happens inside the scroller, leaving recent key/pointer intent, anchors and a stale
    // pre-truncation lastTop. Reset all of them so clamp or editor-close scroll events never release bottom follow.
    jumpToTail.current = () => {
      if (!scrollerUsable(el)) return;
      pinned.current = true;
      untouched.current = true;
      holding.current = -Infinity;
      holdingDown.current = false;
      pointerDown = false;
      intentAt = -Infinity;
      pendingWheelUp = false;
      anchor = undefined;
      reading = undefined;
      heldTop = undefined;
      clamping = false;
      clearRead();
      clearDownWheel();
      clearSelfScroll(el);
      follow.set(true);
      if (content.current) pinTranscriptBottom(el, content.current);
      const top = el.scrollTop;
      lastTop = top;
      seenTop = top;
      armSelfPin(top);
    };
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
    const takesWheel = (event: WheelEvent, down = false) => {
      for (let node = event.target as Element | null; node && node !== el; node = node.parentElement) {
        if (node.scrollHeight <= node.clientHeight) continue;
        const canScroll = down ? node.scrollHeight - node.scrollTop - node.clientHeight > 1 : node.scrollTop > 0;
        if (!canScroll) continue;
        const overflowY = overflowYOf(node);
        if (overflowY === 'auto' || overflowY === 'scroll') return false;
      }
      return down ? el.scrollHeight > el.clientHeight : el.scrollTop > 0;
    };
    // A history slice can prepend before the wheel's scroll event arrives, making the corrected offset look like a
    // downward scroll. Release on upward wheel intent itself, but only when the thread takes the vertical gesture.
    // Conversely, a downward wheel whose travel reaches the bottom re-attaches even while a stream keeps growing.
    const moved = (event: WheelEvent | TouchEvent) => {
      // WebKit may retarget a wheel consumed inside the widget to its iframe in the parent document.
      const target = event.target as Element | null;
      if ('deltaY' in event && target?.tagName === 'IFRAME' && target.closest('[data-share-widget]')) {
        if (!event.ctrlKey && event.deltaY < 0 && -event.deltaY >= Math.abs(event.deltaX)) widgetWheelAt = performance.now();
        return;
      }
      clearSelfPin();
      clearSelfScroll(el);
      const now = performance.now();
      intentAt = now;
      anchor = undefined;
      pendingWheelUp = false;
      if ('deltaY' in event && !event.ctrlKey && Math.abs(event.deltaY) >= Math.abs(event.deltaX)) {
        if (event.deltaY < 0) {
          clearDownWheel();
          if (takesWheel(event)) {
            pendingWheelUp = true;
            pinned.current = false;
            follow.set(false);
          }
        } else if (event.deltaY > 0 && !pinned.current && scrollerUsable(el) && takesWheel(event, true)) {
          const step = wheelDeltaPx(event.deltaY, event.deltaMode, el.clientHeight);
          if (advanceDownWheel(downWheel, el, step, now)) {
            pinned.current = true;
            untouched.current = true;
            reattachedUntil = now + REATTACH_SETTLE_MS;
            follow.set(true);
            pin(true);
          }
        }
      }
    };
    // A fold opened or closed by hand changes scrollHeight without firing a scroll event: sync the bottom state so
    // an opened fold that now overflows below shows the bottom fade (and is not yanked to the bottom by the next
    // streamed chunk), and closing it back into the viewport restores the follow.
    let lastWidth = -1;
    const grew = (entries: ResizeObserverEntry[]) => {
      if (follow.onNextResize.size) {
        for (const schedule of follow.onNextResize) schedule();
        follow.onNextResize.clear();
      }
      const entry = entries[entries.length - 1];
      const width = entry?.contentRect.width ?? lastWidth;
      const box = entry?.borderBoxSize?.[0]?.inlineSize ?? content.current?.offsetWidth ?? seenWidth;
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
        if (!rewrap) refreshReadAfterGrowth();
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
      if (!rewrap || pinned.current) refreshReadAfterGrowth(true);
    };
    const touchStart = () => { clearSelfPin(); clearSelfScroll(el); clearDownWheel(); };
    el.addEventListener('scroll', onScroll, { passive: true });
    el.addEventListener('pointerdown', pressed, { passive: true });
    el.addEventListener('keydown', typed);
    el.addEventListener('wheel', moved, { passive: true });
    el.addEventListener('touchstart', touchStart, { passive: true });
    el.addEventListener('touchmove', moved, { passive: true });
    // Flush any throttled reading-anchor before a splitter drag, panel toggle, or shortcut changes the thread width
    window.addEventListener('pointerdown', flushRead, { capture: true, passive: true });
    window.addEventListener('keydown', flushRead, { capture: true, passive: true });
    // The release or a selection drag leaving the scroller can land outside it
    window.addEventListener('pointermove', dragged, { passive: true });
    window.addEventListener('pointerup', released, { passive: true });
    window.addEventListener('pointercancel', cancelled, { passive: true });
    const reanchor = () => {
      if (!scrollerUsable(el) || anchor) return;
      follow.rewrap();
      if (!pinned.current) hold();
      else pin(true);
      seenTop = el.scrollTop;
    };
    const unregisterResize = registerResizeScroller(el, {
      rewrap: follow.rewrap,
      setDragStale: follow.setDragStale,
      reanchor,
    });
    // Reconcile exact sub-pixel bottom alignment once after a splitter drag ends (pinTranscriptBottom skips marginTop mid-drag).
    // Defer to rAF so pointerup/pointercancel finishes all width restores before forcing a layout read.
    let resizePinFrame = 0;
    const unsubResizeEnd = onPaneResizeEnd(() => {
      if (!pinned.current || resizePinFrame) return;
      const run = () => {
        resizePinFrame = 0;
        if (!isPaneResizing() && pinned.current && scrollerUsable(el)) pin(true);
      };
      if (typeof requestAnimationFrame === 'function') resizePinFrame = requestAnimationFrame(run);
      else run();
    });
    const box = new ResizeObserver(syncBox);
    box.observe(el);
    const body = new ResizeObserver(grew);
    if (content.current) {
      body.observe(content.current, { box: 'border-box' });
      roObservingRef.current = true;
    }
    return () => {
      if (resizePinFrame) cancelAnimationFrame(resizePinFrame);
      unregisterResize();
      unsubResizeEnd();
      roObservingRef.current = false;
      markSelfPinned.current = undefined;
      jumpToTail.current = undefined;
      follow.noteWidgetWheelUp = undefined;
      clearSelfPin();
      clearSelfScroll(el);
      clearRead();
      box.disconnect();
      body.disconnect();
      el.removeEventListener('scroll', onScroll);
      el.removeEventListener('pointerdown', pressed);
      el.removeEventListener('keydown', typed);
      el.removeEventListener('wheel', moved);
      el.removeEventListener('touchstart', touchStart);
      el.removeEventListener('touchmove', moved);
      window.removeEventListener('pointerdown', flushRead, { capture: true });
      window.removeEventListener('keydown', flushRead, { capture: true });
      window.removeEventListener('pointermove', dragged);
      window.removeEventListener('pointerup', released);
      window.removeEventListener('pointercancel', cancelled);
    };
  // The refs are stable; `resetKey` names the transcript whose content element is mounted
  }, [resetKey]);
  // A new prompt (sent here, edited inline, or from another window) brings the reader back to the tail, even after
  // a scroll away or a click/keypress in the thread (a plugin card's Apply, or submitting HistoryEditor) released follow.
  const lastPrompt = useRef(prompt);
  const preview = useRef(catchingUp);
  useLayoutEffect(() => {
    const previous = lastPrompt.current;
    lastPrompt.current = prompt;
    // A prompt restored with the catch-up predates any scroll made while reading the preview.
    // Normal growth still follows the bottom if the reader never left it.
    const restored = preview.current;
    preview.current = catchingUp;
    if (restored || !bringsToTail(previous, prompt)) return;
    jumpToTail.current?.();
  }, [prompt, catchingUp]);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || !pinned.current || holdingDown.current || performance.now() - holding.current < FOLD_SETTLE_MS) return;
    const wasUntouched = untouched.current;
    untouched.current = true;
    // When ResizeObserver already observes content's border-box and the thread is untouched & pinned, let
    // ResizeObserver(grew) pin right after the frame's single layout pass (before paint) rather than forcing
    // a synchronous full-transcript layout inside every streaming commit.
    if (roObservingRef.current && wasUntouched && usableRef.current) return;
    if (!scrollerUsable(el)) return;
    if (content.current && pinTranscriptBottom(el, content.current)) {
      markSelfPinned.current?.(el.scrollTop);
    }
  }, changes);
  return follow;
}
