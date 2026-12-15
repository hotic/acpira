import { useEffect, type RefObject } from 'react';

const SETTLE_MS = 800;
// Covers the fade-out in base.css (--dur-close, 320ms) with room to spare; the attribute only carries the transition
const FADE_MS = 500;

type Reveal = { settle?: ReturnType<typeof setTimeout>; release?: ReturnType<typeof setTimeout> };

// Class markers of elements that can render a visible custom scrollbar gutter (excluding `.scroll-none`, whose track is 0px).
const SCROLL_CLASS_RE = /\b(?:scroll-stable|scroll-thin|overflow(?:-[xy])?-(?:auto|scroll)|diff-scroll|subagent-graph-scroll|katex-display|xterm-viewport)\b/;

// Cheap zero-layout filter so pointer moves across ordinary rows, text and icons never schedule rAF or force layout.
function canHaveGutter(target: EventTarget | null, known: WeakSet<Element>): target is HTMLElement {
  if (!(target instanceof HTMLElement)) return false;
  const cls = target.className;
  if (typeof cls === 'string' && /\bscroll-none\b/.test(cls)) return false;
  if (known.has(target)) return true;
  const tag = target.tagName;
  if (tag === 'TEXTAREA' || tag === 'PRE') return true;
  if (target.hasAttribute('data-hbar')) return true;
  if (typeof cls === 'string' && SCROLL_CLASS_RE.test(cls)) return true;
  const { overflow, overflowX, overflowY } = target.style;
  return overflow === 'auto' || overflow === 'scroll'
    || overflowX === 'auto' || overflowX === 'scroll'
    || overflowY === 'auto' || overflowY === 'scroll';
}

// True when the point sits in the element's scrollbar gutter (vertical on the right, horizontal at the bottom) and that bar
// actually scrolls. clientLeft + clientWidth is where the vertical bar starts; a width-0 bar (scroll-fade) has no gutter.
function inGutter(el: HTMLElement, x: number, y: number) {
  const vertical = el.offsetWidth - el.clientWidth - 2 * el.clientLeft > 0 && el.scrollHeight > el.clientHeight;
  const horizontal = el.offsetHeight - el.clientHeight - 2 * el.clientTop > 0 && el.scrollWidth > el.clientWidth;
  if (!vertical && !horizontal) return false;
  const r = el.getBoundingClientRect();
  if (x < r.left || x >= r.right || y < r.top || y >= r.bottom) return false;
  if (vertical && x >= r.left + el.clientLeft + el.clientWidth) return true;
  return horizontal && y >= r.top + el.clientTop + el.clientHeight;
}

// Overlay scrollbars (base.css): a scroller is stamped data-scrolling while its content moves (cleared SETTLE_MS after the last
// scroll) and data-scrollbar-hover while the pointer is in its gutter; either lights the thumb, hover also widens it.
// data-scrollbar-anim carries the transition from the first of them until the fade-out after the last has run, so the thumb
// eases in, out and between widths. One capturing listener per event on the shell root covers every scroller inside it,
// portaled menus included; pointer reads run post-paint (rAF -> MessageChannel) on scrollable targets only, avoiding
// forced synchronous style/compositing passes inside WebKit's pre-layout rAF phase.
export function useScrollReveal(root: RefObject<HTMLElement | null>) {
  useEffect(() => {
    const el = root.current;
    if (!el) return;
    const states = new Map<Element, Reveal>();
    const knownScrollers = new WeakSet<Element>();
    const state = (target: Element) => {
      let s = states.get(target);
      if (!s) states.set(target, s = {});
      return s;
    };
    const light = (target: Element) => {
      const s = state(target);
      clearTimeout(s.release);
      s.release = undefined;
      if (!target.hasAttribute('data-scrollbar-anim')) target.setAttribute('data-scrollbar-anim', '');
    };
    // Once neither scrolling nor hovered, let the fade-out run, then drop the transition carrier
    const release = (target: Element) => {
      if (target.hasAttribute('data-scrolling') || target.hasAttribute('data-scrollbar-hover')) return;
      const s = state(target);
      clearTimeout(s.release);
      s.release = setTimeout(() => {
        target.removeAttribute('data-scrollbar-anim');
        states.delete(target);
      }, FADE_MS);
    };

    const onScroll = (event: Event) => {
      const target = event.target;
      if (!(target instanceof Element)) return;
      knownScrollers.add(target);
      light(target);
      if (!target.hasAttribute('data-scrolling')) target.setAttribute('data-scrolling', '');
      const s = state(target);
      clearTimeout(s.settle);
      s.settle = setTimeout(() => {
        s.settle = undefined;
        target.removeAttribute('data-scrolling');
        release(target);
      }, SETTLE_MS);
    };

    let hovered: Element | undefined;
    let frame = 0;
    let postQueued = false;
    let channel: MessageChannel | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let pointer: { target: HTMLElement; x: number; y: number } | undefined;
    const setHover = (next: Element | undefined) => {
      if (next === hovered) return;
      if (hovered) {
        hovered.removeAttribute('data-scrollbar-hover');
        release(hovered);
      }
      hovered = next;
      if (next) {
        light(next);
        next.setAttribute('data-scrollbar-hover', '');
      }
    };
    const cancelPending = () => {
      if (frame) { cancelAnimationFrame(frame); frame = 0; }
      postQueued = false;
      if (timer !== undefined) { clearTimeout(timer); timer = undefined; }
    };
    const resolve = () => {
      if (!postQueued) return;
      postQueued = false;
      timer = undefined;
      const p = pointer;
      // Over a scrollbar the event targets the scroller itself, so only that element needs the gutter test
      setHover(p && p.target.isConnected && inGutter(p.target, p.x, p.y) ? p.target : undefined);
    };
    const schedule = () => {
      if (frame || postQueued) return;
      if (typeof requestAnimationFrame !== 'function') {
        postQueued = true;
        resolve();
        return;
      }
      // Defer past WebKit's pre-layout rAF phase via rAF -> MessageChannel so geometry reads hit clean layout.
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (!pointer) return;
        postQueued = true;
        if (typeof MessageChannel !== 'undefined') {
          if (!channel) {
            channel = new MessageChannel();
            channel.port1.onmessage = resolve;
          }
          channel.port2.postMessage(undefined);
        } else {
          timer = setTimeout(resolve, 0);
        }
      });
    };
    const onPointerMove = (event: PointerEvent) => {
      if (!canHaveGutter(event.target, knownScrollers)) {
        pointer = undefined;
        cancelPending();
        if (hovered) setHover(undefined);
        return;
      }
      pointer = { target: event.target, x: event.clientX, y: event.clientY };
      schedule();
    };
    const onPointerLeave = () => {
      pointer = undefined;
      cancelPending();
      setHover(undefined);
    };

    el.addEventListener('scroll', onScroll, { capture: true, passive: true });
    el.addEventListener('pointermove', onPointerMove, { capture: true, passive: true });
    el.addEventListener('pointerleave', onPointerLeave);
    return () => {
      el.removeEventListener('scroll', onScroll, { capture: true });
      el.removeEventListener('pointermove', onPointerMove, { capture: true });
      el.removeEventListener('pointerleave', onPointerLeave);
      cancelPending();
      if (channel) {
        channel.port1.onmessage = null;
        channel.port1.close();
        channel.port2.close();
        channel = undefined;
      }
      for (const [target, s] of states) {
        clearTimeout(s.settle);
        clearTimeout(s.release);
        target.removeAttribute('data-scrolling');
        target.removeAttribute('data-scrollbar-hover');
        target.removeAttribute('data-scrollbar-anim');
      }
      hovered?.removeAttribute('data-scrollbar-hover');
    };
  }, [root]);
}
