import type { Turn, UserTurn, ViewEarlier } from '@acpira/shared/transcript';

// A hidden sidebar webview collapses the thread to no box. Scroll listeners must
// ignore the empty viewport and re-check once the thread has a box again.

export function scrollerUsable(el: { clientHeight: number; clientWidth: number }): boolean {
  return el.clientHeight >= 1 && el.clientWidth >= 1;
}

export interface IndexedPrompt {
  index: number;
  turn: UserTurn;
}

// Last user turn represented in the thread, falling back to the windowed lead prompt when the tail opens mid-reply.
// Reuses the previous reference when `loadEarlier` restores a legacy id-less lead prompt at the same session index,
// so prepending history never looks like a new send.
export function tailPrompt(
  turns: readonly Turn[],
  turnOffset: number,
  earlier?: ViewEarlier,
  previous?: IndexedPrompt,
): IndexedPrompt | undefined {
  let found: IndexedPrompt | undefined;
  for (let i = turns.length - 1; i >= 0; i--) {
    const turn = turns[i]!;
    if (turn.role === 'user') {
      found = { index: turnOffset + i, turn };
      break;
    }
  }
  if (!found && earlier?.prompt) found = earlier.prompt;
  if (!found) return undefined;
  if (
    previous
    && previous.index === found.index
    && previous.turn.id === undefined
    && found.turn.id === undefined
    && previous.turn.text === found.turn.text
    && previous.turn.auto === found.turn.auto
    && previous.turn.autoReason === found.turn.autoReason
  ) {
    return previous;
  }
  return found;
}

// A cut hiding or restoring the prompt is not a send. Automatic compaction has a user turn too (older records
// omit autoReason), but is only upkeep. A queued prompt shown as sent can be rebuilt with the same id.
export function bringsToTail(previous: UserTurn | undefined, next: UserTurn | undefined): boolean {
  if (!previous || !next || (next.auto && (next.autoReason ?? 'compact') === 'compact')) return false;
  return (previous.id ?? previous) !== (next.id ?? next);
}

// Bottom-follow verdict for a scroll event. Only an upward scroll can release the follow: scroll events are dispatched a frame
// late, so the one caused by a pin can land after the viewport shrank again (connecting notice, then composer chips) and read a
// gap the user never made — treating that as "left the bottom" skipped every later pin and left the tail under the composer.
// Only re-arm at the actual bottom (allowing subpixel rounding). A near-bottom zone swallows small wheel/trackpad steps:
// every streamed update pins again before those steps can accumulate enough distance to release the follow.
// `intent`: the reader moved the view (wheel, touch, keys or the pointer on the scroller just now). An upward scroll without
// it is the browser clamping the offset to content that shrank for a layout (a block remounting, a fold measuring): WebKit
// lays out and clamps between React's commits where Chromium did not, and treating that as "left the bottom" stopped the
// follow two seconds into a streamed reply in WKWebView (2026-10-25). Only the reader lets go of the bottom.
// `untouched`: no press or key has landed in the scroller since the last pin. Once the reader opened a fold by hand, a
// downward scroll short of the new bottom is their own reading, not a late scroll event from a pin.
export function followsBottom(el: { scrollHeight: number; scrollTop: number; clientHeight: number }, pinned: boolean, lastTop: number, intent = true, untouched = true): boolean {
  return el.scrollHeight - el.scrollTop - el.clientHeight <= 1 || (pinned && (!intent || (untouched && el.scrollTop >= lastTop)));
}

// How long after the reader's last wheel, touch, key or pointer release a scroll still counts as theirs (trackpad
// momentum keeps sending wheel events, so this only has to bridge the gap to the scroll event)
export const SCROLL_INTENT_MS = 800;
// Consecutive downward wheel notches within this window accumulate toward the bottom so smooth-scrolling browsers
// chasing a live growing stream still re-attach once the user's wheel travel reaches the tail.
export const DOWN_WHEEL_MS = 300;
// Shield a downward-wheel re-attach from trailing compositor scroll ticks queued for that same wheel gesture.
export const REATTACH_SETTLE_MS = 250;

export function wheelDeltaPx(deltaY: number, deltaMode: number, clientHeight: number): number {
  if (deltaMode === 1) return deltaY * 40;
  if (deltaMode === 2) return deltaY * clientHeight;
  return deltaY;
}

export interface DownWheelState {
  target: number;
  at: number;
}

// Advance accumulated downward wheel travel; returns true once the reader's wheel has reached or passed the bottom.
export function advanceDownWheel(
  state: DownWheelState,
  el: { scrollHeight: number; scrollTop: number; clientHeight: number },
  deltaPx: number,
  now: number,
): boolean {
  if (deltaPx <= 0) return false;
  const maxTop = el.scrollHeight - el.clientHeight;
  if (maxTop <= 0) return false;
  const base = now - state.at <= DOWN_WHEEL_MS ? Math.max(state.target, el.scrollTop) : el.scrollTop;
  state.target = base + deltaPx;
  state.at = now;
  if (state.target >= maxTop - 1) {
    state.target = -Infinity;
    return true;
  }
  return false;
}

function isElementNode(value: unknown): value is Element {
  return typeof Element !== 'undefined'
    ? value instanceof Element
    : !!value && typeof value === 'object' && (value as { nodeType?: number }).nodeType === 1;
}

const computedStyles = new WeakMap<Element, CSSStyleDeclaration>();

// The declaration is live, so responsive overflow changes still take effect on the next read.
export function overflowYOf(el: Element): string {
  let style = computedStyles.get(el);
  if (!style) {
    style = getComputedStyle(el);
    computedStyles.set(el, style);
  }
  return style.overflowY;
}

// Pick a stable box for press anchoring instead of the raw event target:
// - sticky prompt cards stay pinned to the scroller's top edge on their own and must not drive scrollTop
// - hits inside a nested scrollport (thought body, command output, diff) anchor on the outer scrollport box so scrolling
//   inside it never looks like the conversation above shrank
// - hits inside an inline command toggle, interactive row/button (rotating carets, unmounting shimmers) or inline text
//   span climb to the owning header/row/block whose top edge stays still while a panel opens below it
export function pressAnchorNode(
  target: unknown,
  content: Element | null,
  overflow: (el: Element) => string = overflowYOf,
): Element | undefined {
  if (!content || !isElementNode(target) || !content.contains(target)) return undefined;
  if (target.closest('[data-sticky-prompt]')) return undefined;
  let node: Element = target;
  for (let cur: Element | null = target; cur && cur !== content; cur = cur.parentElement) {
    const overflowY = overflow(cur);
    if (overflowY === 'auto' || overflowY === 'scroll') node = cur;
  }
  const command = node.closest('.command-prompt');
  if (command && content.contains(command)) return command;
  let row: Element | undefined;
  for (let cur: Element | null = node; cur && cur !== content; cur = cur.parentElement) {
    if (cur.matches('button, a, [role="button"], .action-row')) row = cur;
  }
  if (row) return row;
  const block = node.closest('p, li, pre, blockquote');
  return block && content.contains(block) ? block : node;
}

// A hidden or detached node has no box. For a single box, its rect is already the bounding rect.
interface AnchorNode<Rect> {
  isConnected: boolean;
  getClientRects(): { length: number; [index: number]: Rect };
  getBoundingClientRect(): Rect;
}

function anchorRect<Rect>(node: AnchorNode<Rect>): Rect | undefined {
  if (!node.isConnected) return;
  const rects = node.getClientRects();
  if (rects.length === 1) return rects[0] ?? node.getBoundingClientRect();
  if (rects.length > 1) return node.getBoundingClientRect();
}

export function anchorOffset(
  node: AnchorNode<{ top: number }>,
  scroller: { getBoundingClientRect(): { top: number } },
): number | undefined {
  const rect = anchorRect(node);
  if (rect) return rect.top - scroller.getBoundingClientRect().top;
}

// Child counts above this are bisected rather than scanned (a transcript's exchanges, a fence's lines)
const BISECT_FROM = 32;

export interface ReadingAnchor {
  node: Element;
  // How far down the node the view's edge falls, 0 to 1
  part: number;
  // Where that point shows, from the scroller's top
  at: number;
}

// What a reader parked above the tail has at the top of the view, under a stuck prompt: the box that stays put while the
// transcript re-wraps (useBottomFollow.ts). Descends through the first child reaching below the edge, down to one that
// starts in view, scrolls on its own (its rows move without the thread) or has nothing below the edge inside it.
// Children are taken to run top to bottom; a long run of them is bisected
export function readingAnchor(
  content: Element,
  scroller: Element,
  overflow: (el: Element) => string = overflowYOf,
): ReadingAnchor | undefined {
  const top = scroller.getBoundingClientRect().top;
  let edge = top + scroller.clientTop;
  let found: Element | undefined;
  let foundRect: DOMRect | undefined;
  for (let node = content; ;) {
    const kids = node.children;
    let from = 0;
    let firstRect: DOMRect | undefined;
    if (kids.length > BISECT_FROM) {
      let to = kids.length;
      while (from < to) {
        const mid = (from + to) >> 1;
        const rect = kids[mid]!.getBoundingClientRect();
        if (rect.bottom > edge) {
          to = mid;
          firstRect = rect;
        } else {
          from = mid + 1;
        }
      }
    }
    let next: Element | undefined;
    for (let i = from; i < kids.length && !next; i++) {
      const kid = kids[i]!;
      const rect = (i === from ? firstRect : undefined) ?? kid.getBoundingClientRect();
      if (rect.height <= 0 || rect.bottom <= edge) continue;
      // A stuck prompt covers the top of the view; one still in its place moves to stick, so neither is the anchor
      if (kid.hasAttribute('data-sticky-prompt')) {
        if (rect.top <= edge + 1) edge = rect.bottom;
        continue;
      }
      next = kid;
      found = kid;
      foundRect = rect;
    }
    if (!next || foundRect!.top >= edge || !next.children.length) break;
    const overflowY = overflow(next);
    if (overflowY === 'auto' || overflowY === 'scroll') break;
    node = next;
  }
  if (!found || !foundRect) return;
  const part = Math.min(1, Math.max(0, (edge - foundRect.top) / foundRect.height));
  return { node: found, part, at: foundRect.top + part * foundRect.height - top };
}

// Where a reading anchor's point shows now, from the scroller's top; undefined once the node is detached or hidden
export function readingOffset(anchor: ReadingAnchor, scroller: Element): number | undefined {
  const rect = anchorRect(anchor.node);
  if (rect) return rect.top + anchor.part * rect.height - scroller.getBoundingClientRect().top;
}
