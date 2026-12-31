import { createContext } from 'react';

// True inside a body its fold mounted to open, until the fold has stopped moving. A body with more than the reader can
// see mounts the rest once it reads false (markdown/CodeBlock.tsx).
export const FoldOpeningContext = createContext(false);

// Covers --dur-open and --dur-close with a few frames of slack
export const FOLD_MOTION_MS = 400;

const SCROLLERS = '[data-thread], [data-subagent-thread]';
const timers = new WeakMap<Element, ReturnType<typeof setTimeout>>();

// Stamps the transcript around a fold while it moves: base.css drops the scroller's fixed background meanwhile, which
// macOS WebKit repaints as a layer of its own on every frame that lays the transcript out.
export function markFoldMotion(el: Element | null): void {
  if (!document.documentElement.hasAttribute('data-macos-webkit')) return;
  const scroller = el?.closest(SCROLLERS);
  if (!scroller) return;
  clearTimeout(timers.get(scroller));
  scroller.setAttribute('data-folding', '');
  timers.set(scroller, setTimeout(() => {
    timers.delete(scroller);
    scroller.removeAttribute('data-folding');
  }, FOLD_MOTION_MS));
}
