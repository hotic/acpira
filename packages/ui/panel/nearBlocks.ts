import { useCallback, useEffect, useRef, useState } from 'react';

// Long lists in the panel (a file's rows, a folder's files) are cut into blocks that get their rows only once they come
// within NEAR of the visible part of their scroller; until then a block is an empty box of its estimated height
// (panel.css). content-visibility spares the blocks out of sight their layout and paint, not their DOM and style: a 1 MB
// JSON is ~66k rows, and creating and styling every one of them froze the page for over a second in WebKit. A block that
// came near keeps its rows unless its caller recycles them. WebKit and Chromium both take the percentage of the scroller's height (the spec's text says
// its width), so a narrow, tall panel reaches as far
const NEAR = '200% 0px';

// `root`: a selector for the scroller around the blocks (the observer's root, so NEAR reaches past its edges); the first
// `initial` blocks have their rows from the start
export function useNearBlocks(root: string, initial: number, recycle = false) {
  const [near, setNear] = useState<ReadonlySet<number>>(() => new Set(Array.from({ length: initial }, (_, i) => i)));
  // Additions from observers and jump handlers can arrive before React commits the last snapshot.
  const latest = useRef(near);
  const io = useRef<IntersectionObserver | null>(null);
  useEffect(() => () => io.current?.disconnect(), []);
  const add = useCallback((blocks: Iterable<number>) => {
    const current = latest.current;
    let next: Set<number> | undefined;
    for (const b of blocks) if (b >= 0 && !current.has(b)) (next ??= new Set(current)).add(b);
    if (!next) return;
    latest.current = next;
    setNear(next);
  }, []);
  // Recycled blocks stay observed as placeholders and as rows, so a reverse scroll mounts them again.
  const watch = useCallback((el: HTMLElement | null) => {
    if (!el) return;
    const scroller = el.closest<HTMLElement>(root);
    if (io.current && io.current.root !== scroller) {
      io.current.disconnect();
      io.current = null;
    }
    const observer = io.current ??= new IntersectionObserver(entries => {
      if (recycle) {
        let next: Set<number> | undefined;
        for (const entry of entries) {
          const block = Number((entry.target as HTMLElement).dataset.block);
          if ((next ?? latest.current).has(block) === entry.isIntersecting) continue;
          next ??= new Set(latest.current);
          if (entry.isIntersecting) next.add(block);
          else next.delete(block);
        }
        if (next) latest.current = next;
        // Keep the last visible rows for the reopening frame, while still tracking exits reported during collapse.
        const bounds = entries[0]?.rootBounds ?? scroller?.getBoundingClientRect();
        if (next && (!bounds || (bounds.width > 0 && bounds.height > 0))) setNear(latest.current);
        return;
      }
      let came: number[] | undefined;
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        observer.unobserve(entry.target);
        const block = Number((entry.target as HTMLElement).dataset.block);
        if (!latest.current.has(block)) (came ??= []).push(block);
      }
      if (came) add(came);
    }, { root: scroller, rootMargin: NEAR });
    observer.observe(el);
    return () => observer.unobserve(el);
  }, [root, add, recycle]);
  return { near, watch, add };
}
