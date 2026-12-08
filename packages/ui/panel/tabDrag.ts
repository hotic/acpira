import { useEffect, useRef, type MouseEvent, type PointerEvent, type RefObject } from 'react';
import { flushSync } from 'react-dom';
import { motionOff } from '../effects/magic';
import { dropSlot } from '../settings/SortableRows';
import { MOVE_EASE } from '../ui/Fold';

// Dragging a tab along its strip, as browser and editor tabs drag: past a few pixels the held tab follows the pointer
// (clamped to its group), the tabs it passes slide aside into the room it left, and the release settles it into its new
// place and selects it. Nothing re-renders during the drag: the tabs move by `translate` alone, and the order goes to the
// store once, on release, after which every tab slides from where it was on screen to its new place (FLIP)

// Past this many pixels a press on a tab becomes a drag; below it the press stays a click
const SLOP = 4;
// How long the passed tabs take to slide aside, and every tab to settle after the release
const SLIDE_MS = 180;
const SETTLE_ID = 'tab-settle';

interface Drag {
  // Each tab's place in the strip's content (scroll included) and its width, at the start of the drag
  lefts: number[];
  widths: number[];
  gap: number;
  // Where the pointer took the held tab, from its leading edge
  grab: number;
  // The first and last index the held tab may land on (its group)
  lo: number;
  hi: number;
  // The index it would land on now
  slot: number;
  still: boolean;
  onKey: (e: KeyboardEvent) => void;
}

interface Held {
  // The strip's tabs as they stood at the press, in order
  tabs: HTMLElement[];
  from: number;
  x: number;
  y: number;
  drag?: Drag;
}

const tabsOf = (list: HTMLElement) =>
  Array.from(list.children).filter((el): el is HTMLElement => el instanceof HTMLElement && el.getAttribute('role') === 'tab');

// The pointer handlers for the tab strip `ref` (none without `onMove`). `onMove(from, to)` gets the held tab's index and
// the one it was dropped on, equal when it went back to its own place; it moves and selects the tab. `split`: the tabs
// before it and those from it on are separate groups that never mix (the files layout's file tabs and its pages)
export function useTabDrag(ref: RefObject<HTMLElement | null>, onMove: ((from: number, to: number) => void) | undefined, split?: number) {
  const held = useRef<Held>(undefined);
  const swallow = useRef(false);
  const move = useRef(onMove);
  move.current = onMove;

  const end = (drop: boolean) => {
    const h = held.current;
    held.current = undefined;
    const d = h?.drag;
    const list = ref.current;
    if (!h || !d || !list) return;
    window.removeEventListener('keydown', d.onKey, true);
    // The click that follows the release belongs to the drag, not a pick of the tab under the pointer
    swallow.current = true;
    setTimeout(() => { swallow.current = false; });
    // Where each tab stands on screen now (the held one under the pointer, the others mid-slide): they slide on from there
    const was = h.tabs.map(el => el.getBoundingClientRect().left);
    for (const el of h.tabs) {
      el.style.transition = '';
      el.style.translate = '';
    }
    // A tab that came or went meanwhile (a page opened by the agent) leaves the indices stale: nothing moves then
    const now = tabsOf(list);
    const intact = now.length === h.tabs.length && now.every((el, i) => el === h.tabs[i]);
    if (drop && intact) flushSync(() => move.current?.(h.from, d.slot));
    const hold = h.tabs[h.from]!;
    let settle: Animation | undefined;
    h.tabs.forEach((el, i) => {
      if (!el.isConnected) return;
      const dx = was[i]! - el.getBoundingClientRect().left;
      if (d.still || Math.abs(dx) < 0.5) return;
      const a = el.animate([{ translate: `${dx}px 0` }, { translate: '0 0' }], { id: SETTLE_ID, duration: SLIDE_MS, easing: MOVE_EASE });
      if (el === hold) settle = a;
    });
    // The held tab stays raised over the others until it has landed
    const land = () => hold.removeAttribute('data-dragging');
    if (settle) settle.onfinish = settle.oncancel = land;
    else land();
  };
  const endRef = useRef(end);
  endRef.current = end;
  // Unmounted mid-drag: the Escape listener goes too
  useEffect(() => () => {
    const d = held.current?.drag;
    held.current = undefined;
    if (d) window.removeEventListener('keydown', d.onKey, true);
  }, []);

  if (!onMove) return {};

  const onPointerDown = (e: PointerEvent<HTMLElement>) => {
    const list = ref.current;
    if (!list || e.button !== 0 || held.current) return;
    const target = e.target as Element;
    // The close button stays a button
    if (target.closest('[data-part="tab-close"]')) return;
    const tab = target.closest<HTMLElement>('[role="tab"]');
    if (!tab || tab.parentElement !== list) return;
    const tabs = tabsOf(list);
    // A tab still settling from the last drag is picked up from its place
    for (const el of tabs) for (const a of el.getAnimations()) if (a.id === SETTLE_ID) a.cancel();
    held.current = { tabs, from: tabs.indexOf(tab), x: e.clientX, y: e.clientY };
  };

  const onPointerMove = (e: PointerEvent<HTMLElement>) => {
    const h = held.current;
    const list = ref.current;
    if (!h || !list) return;
    // Released outside the strip before the drag began
    if (e.pointerType === 'mouse' && (e.buttons & 1) === 0) { end(false); return; }
    if (!h.drag) {
      if (Math.hypot(e.clientX - h.x, e.clientY - h.y) < SLOP) return;
      // Moves and the release come to the strip wherever the pointer goes
      try { list.setPointerCapture(e.pointerId); } catch { /* synthetic events in tests */ }
      const box = list.getBoundingClientRect();
      const rects = h.tabs.map(el => el.getBoundingClientRect());
      const lefts = rects.map(r => r.left - box.left + list.scrollLeft);
      const [lo, hi] = split === undefined ? [0, h.tabs.length - 1] : h.from < split ? [0, split - 1] : [split, h.tabs.length - 1];
      const onKey = (k: KeyboardEvent) => {
        if (k.key !== 'Escape') return;
        k.preventDefault();
        k.stopPropagation();
        endRef.current(false);
      };
      h.drag = {
        lefts, widths: rects.map(r => r.width), gap: parseFloat(getComputedStyle(list).columnGap) || 0,
        grab: h.x - box.left + list.scrollLeft - lefts[h.from]!, lo, hi, slot: h.from, still: motionOff(), onKey,
      };
      h.tabs[h.from]!.setAttribute('data-dragging', '');
      // The motion kill switch's `transition: none !important` overrides this as well
      for (let i = lo; i <= hi; i++) if (i !== h.from) h.tabs[i]!.style.transition = `translate ${SLIDE_MS}ms ${MOVE_EASE}`;
      window.addEventListener('keydown', onKey, true);
    }
    const d = h.drag;
    const w = d.widths[h.from]!;
    const at = e.clientX - list.getBoundingClientRect().left + list.scrollLeft - d.grab;
    const left = Math.max(d.lefts[d.lo]!, Math.min(d.lefts[d.hi]! + d.widths[d.hi]! - w, at));
    h.tabs[h.from]!.style.translate = `${left - d.lefts[h.from]!}px 0`;
    // The slot by the held tab's centre against the midpoints between the slots, each tab's room including the gap after it
    const others: number[] = [];
    for (let i = d.lo; i <= d.hi; i++) if (i !== h.from) others.push(d.widths[i]! + d.gap);
    const slot = d.lo + dropSlot(others, w, left - d.lefts[d.lo]! + w / 2);
    if (slot === d.slot) return;
    d.slot = slot;
    // The tabs between the held one's own place and its slot step into the room it left
    const room = w + d.gap;
    for (let i = d.lo; i <= d.hi; i++) {
      if (i === h.from) continue;
      const dx = i > h.from && i <= slot ? -room : i < h.from && i >= slot ? room : 0;
      h.tabs[i]!.style.translate = dx ? `${dx}px 0` : '';
    }
  };

  return {
    onPointerDown,
    onPointerMove,
    onPointerUp: () => end(true),
    onPointerCancel: () => end(false),
    onLostPointerCapture: () => end(false),
    onClickCapture: (e: MouseEvent<HTMLElement>) => {
      if (!swallow.current) return;
      swallow.current = false;
      e.preventDefault();
      e.stopPropagation();
    },
  };
}
