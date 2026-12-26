import { useEffect, useState, useSyncExternalStore, type RefObject } from 'react';

// When a plugin document may animate: the window has focus, the system does not ask for less motion, and the frame is on
// screen. A document that may not just holds its last frame

export function useReducedMotion(): boolean {
  const [reduced, setReduced] = useState(() => !!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
  useEffect(() => {
    const q = window.matchMedia?.('(prefers-reduced-motion: reduce)');
    if (!q) return;
    const on = () => setReduced(q.matches);
    q.addEventListener('change', on);
    return () => q.removeEventListener('change', on);
  }, []);
  return reduced;
}

// Shared animation-focus store: drives both React hooks (WorkingBeam / MetalRing / plugins) and non-React canvas engines
// (Orb, MetalRing, ImageMosaic), and mirrors `!active` onto `html[data-window-blurred]` so CSS pauses ambient loops while
// unfocused (default on via Appearance `pauseMotionOnBlur`; when off, only `document.hidden` pauses animations)
declare global {
  interface Window { __acpiraFocus?: (focused: boolean) => void }
}

// Tracks real OS/page focus separately so toggling `pauseMotionOnBlur` back on immediately reflects live focus state
let rawFocusedState = typeof document !== 'undefined' ? !document.hidden && document.hasFocus() : true;
let pauseOnBlurState = true;
let focusedState = rawFocusedState;
let watching = false;
const focusSubs = new Set<() => void>();
const pauseSubs = new Set<() => void>();

let hiddenState = typeof document !== 'undefined' ? document.hidden : false;
let watchingHidden = false;
const hiddenSubs = new Set<() => void>();

function effectiveFocused(): boolean {
  const hidden = typeof document !== 'undefined' ? document.hidden : hiddenState;
  if (hidden) return false;
  return pauseOnBlurState ? rawFocusedState : true;
}

function applyFocusAttr(focused: boolean) {
  if (typeof document !== 'undefined') {
    document.documentElement?.toggleAttribute('data-window-blurred', !focused);
  }
}

function syncEffectiveFocus() {
  const next = effectiveFocused();
  applyFocusAttr(next);
  if (next === focusedState) return;
  focusedState = next;
  for (const fn of focusSubs) fn();
}

function setRawFocusedState(next: boolean) {
  rawFocusedState = next;
  syncEffectiveFocus();
}

export function setPauseMotionOnBlur(pause: boolean): void {
  if (pause === pauseOnBlurState) {
    if (watching) applyFocusAttr(effectiveFocused());
    return;
  }
  pauseOnBlurState = pause;
  syncEffectiveFocus();
  for (const fn of pauseSubs) fn();
}

export function isPauseMotionOnBlur(): boolean {
  return pauseOnBlurState;
}

export function subscribePauseMotionOnBlur(fn: () => void): () => void {
  pauseSubs.add(fn);
  return () => { pauseSubs.delete(fn); };
}

export function usePauseMotionOnBlur(): boolean {
  return useSyncExternalStore(subscribePauseMotionOnBlur, isPauseMotionOnBlur, () => true);
}

function syncHidden() {
  const next = document.hidden;
  if (next === hiddenState) return;
  hiddenState = next;
  for (const fn of hiddenSubs) fn();
}

export function watchWindowFocus(): void {
  if (watching || typeof window === 'undefined' || typeof document === 'undefined') return;
  watching = true;
  rawFocusedState = !document.hidden && document.hasFocus();
  focusedState = effectiveFocused();
  applyFocusAttr(focusedState);
  // Desktop shell pushes OS window focus directly so losing focus while focus sits inside a cross-origin browser iframe still blurs
  window.__acpiraFocus = (focused: boolean) => setRawFocusedState(focused && !document.hidden);
  // Focus moving into one of the page's own frames blurs the window too, while the document keeps it
  const on = () => setRawFocusedState(!document.hidden);
  const off = () => setTimeout(() => setRawFocusedState(!document.hidden && document.hasFocus()));
  const onVis = () => {
    syncHidden();
    setRawFocusedState(!document.hidden && document.hasFocus());
  };
  window.addEventListener('focus', on);
  window.addEventListener('blur', off);
  document.addEventListener('visibilitychange', onVis);
}

export function isWindowFocused(): boolean {
  if (!watching && typeof document !== 'undefined') {
    if (document.hidden) return false;
    return pauseOnBlurState ? document.hasFocus() : true;
  }
  return focusedState;
}

export function subscribeWindowFocused(fn: () => void): () => void {
  watchWindowFocus();
  focusSubs.add(fn);
  return () => { focusSubs.delete(fn); };
}

export function useWindowFocused(): boolean {
  return useSyncExternalStore(subscribeWindowFocused, isWindowFocused, () => true);
}

function subscribeDocumentHidden(fn: () => void): () => void {
  if (typeof document !== 'undefined' && !watchingHidden) {
    watchingHidden = true;
    hiddenState = document.hidden;
    document.addEventListener('visibilitychange', syncHidden);
  }
  hiddenSubs.add(fn);
  return () => { hiddenSubs.delete(fn); };
}

export function useDocumentHidden(): boolean {
  return useSyncExternalStore(
    subscribeDocumentHidden,
    () => (watchingHidden ? hiddenState : (typeof document !== 'undefined' ? document.hidden : false)),
    () => false,
  );
}

export function useInView(ref: RefObject<Element | null>): boolean {
  const [seen, setSeen] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el || !('IntersectionObserver' in window)) { setSeen(true); return; }
    const io = new IntersectionObserver(([e]) => setSeen(!!e?.isIntersecting));
    io.observe(el);
    return () => io.disconnect();
  }, [ref]);
  return seen;
}
