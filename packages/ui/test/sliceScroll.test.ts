import { afterEach, describe, expect, it, vi } from 'vitest';
import { captureSliceScroll, clearSelfScroll, markSelfScroll, observeNear, overriddenBy, peekSelfScroll, pinTranscriptBottom, readerScrolling, resetReaderScroll, restoreSliceScroll } from '../chat/sliceScroll';

// Model the browser's rounded scrollHeight separately from its fractional layout and scroll offset.
function transcript(step: number, bottom: boolean, initialHeight = 1000.25) {
  let height = initialHeight;
  let row = initialHeight - 100;
  let top = 0;
  const clientHeight = 400;
  const style = { marginTop: '' };
  const margin = () => Number.parseFloat(style.marginTop) || 0;
  const content = { style, getBoundingClientRect: () => ({ height, bottom: height + margin() - top }) } as HTMLElement;
  const scroller = {
    firstElementChild: content,
    clientHeight,
    clientTop: 0,
    offsetHeight: clientHeight,
    get scrollHeight() { return Math.max(clientHeight, Math.round(height + margin())); },
    // A zoomed WebKit getter rounds its CSS offset even when the physical scroll step is not one CSS pixel.
    get scrollTop() { return step ? Math.round(top) : top; },
    set scrollTop(value: number) {
      const snap = (n: number) => step ? Math.round(n / step) * step : n;
      const max = height + margin() - clientHeight;
      top = Math.max(0, Math.min(snap(max), Math.max(0, snap(value))));
    },
    getBoundingClientRect: () => ({ top: 0, bottom: clientHeight }),
  } as unknown as HTMLElement;
  scroller.scrollTop = bottom ? scroller.scrollHeight : 300;
  return {
    scroller,
    content,
    rowTop: () => row + margin() - top,
    prepend: (added: number) => { height += added; row += added; },
  };
}

describe('transcript bottom alignment', () => {
  for (const step of [0, 1, 1 / 1.1, 1 / 0.9, 4]) {
    it(`settles after one pin without resizing the observed content (scroll step ${step})`, () => {
      const view = transcript(step, true);
      for (const growth of [0, 135.5, 50.625, 95.125]) {
        view.prepend(growth);
        const height = view.content.getBoundingClientRect().height;
        pinTranscriptBottom(view.scroller, view.content);
        expect(view.rowTop()).toBeCloseTo(view.scroller.clientHeight - 100, 8);
        expect(view.content.getBoundingClientRect().height).toBe(height);
        expect(pinTranscriptBottom(view.scroller, view.content)).toBe(false);
      }
    });
  }

  it('removes the rounding adjustment when the transcript fits', () => {
    const view = transcript(1, true);
    pinTranscriptBottom(view.scroller, view.content);
    expect(view.content.style.marginTop).not.toBe('');
    view.prepend(-800);
    pinTranscriptBottom(view.scroller, view.content);
    expect(view.content.style.marginTop).toBe('');
  });
});

describe('history slice scroll anchoring', () => {
  for (const step of [1, 0, 1 / 1.1, 1 / 0.9]) {
    for (const bottom of [true, false]) {
      it(`keeps the visible row fixed through fractional prepends (scroll step ${step}, ${bottom ? 'following' : 'reading'})`, () => {
        const view = transcript(step, bottom);
        const rowTop = view.rowTop();
        // Mixed prose and tool rows produce alternating fractions, not just one final layout correction.
        for (const added of [120.5, 121.5, 88.25, 75.125, 100.75, 40, 96.875]) {
          const kept = captureSliceScroll(view.scroller)!;
          expect(kept.bottom).toBe(bottom);
          view.prepend(added);
          restoreSliceScroll(kept);
          expect(view.rowTop()).toBeCloseTo(rowTop, 8);
          const margin = Number.parseFloat(view.content.style.marginTop) || 0;
          expect(Math.abs(margin)).toBeLessThan(1 + step);
        }
      });
    }
  }

  it('keeps the first message at the top when a shrinking slice clamps the reader there', () => {
    const view = transcript(1, false);
    view.scroller.scrollTop = 20;
    const kept = captureSliceScroll(view.scroller)!;
    view.prepend(-200);
    restoreSliceScroll(kept);
    expect(view.scroller.scrollTop).toBe(0);
    expect(view.content.style.marginTop).toBe('');
  });

  it('does not interrupt a wheel when earlier tools land entirely inside a closed fold', () => {
    const view = transcript(1, false);
    const kept = captureSliceScroll(view.scroller)!;
    const write = vi.spyOn(view.scroller, 'scrollTop', 'set');
    restoreSliceScroll(kept);
    expect(write).not.toHaveBeenCalled();
  });

  it('pins a short transcript gaining overflow instead of preserving its old short edge', () => {
    const view = transcript(1, true, 250.25);
    const kept = captureSliceScroll(view.scroller)!;
    view.prepend(500.5);
    restoreSliceScroll(kept);
    expect(view.scroller.scrollHeight - view.scroller.scrollTop - view.scroller.clientHeight).toBe(0);
    expect(view.content.style.marginTop).toBe('');
  });

  it('pins a following view whose layout already left a gap', () => {
    const view = transcript(1, false);
    const kept = captureSliceScroll(view.scroller, true)!;
    view.prepend(120.5);
    restoreSliceScroll(kept);
    expect(view.scroller.scrollHeight - view.scroller.scrollTop - view.scroller.clientHeight).toBe(0);
    expect(view.content.style.marginTop).toBe('');
  });

  it('does not capture a scroller without transcript content', () => {
    expect(captureSliceScroll({ firstElementChild: null } as HTMLElement)).toBeUndefined();
  });
});

describe('history slices and the reader\'s own scroll', () => {
  afterEach(() => { vi.restoreAllMocks(); });

  function reader(scrollTop = 500) {
    const handlers = new Map<string, () => void>();
    const scroller = { scrollTop, addEventListener: (type: string, handler: () => void) => { handlers.set(type, handler); } } as unknown as HTMLElement;
    let now = 1000;
    vi.spyOn(performance, 'now').mockImplementation(() => now);
    return { scroller, fire: (type: string) => handlers.get(type)!(), wait: (ms: number) => { now += ms; } };
  }

  it('holds a slice from the wheel until its scroll events have stopped', () => {
    const view = reader();
    expect(readerScrolling(view.scroller)).toBe(false);
    view.fire('wheel');
    expect(readerScrolling(view.scroller)).toBe(true);
    // The animation the notch started keeps scrolling with no further input
    for (let i = 0; i < 20; i++) {
      view.wait(16);
      view.fire('scroll');
    }
    expect(readerScrolling(view.scroller)).toBe(true);
    view.wait(200);
    expect(readerScrolling(view.scroller)).toBe(false);
  });

  it('does not take the page\'s own scroll for the reader\'s', () => {
    const view = reader();
    readerScrolling(view.scroller);
    view.fire('scroll');
    expect(readerScrolling(view.scroller)).toBe(false);
  });

  it('lets the new transcript land slices after switching while a wheel was in flight', () => {
    const view = reader();
    readerScrolling(view.scroller);
    view.fire('wheel');
    expect(readerScrolling(view.scroller)).toBe(true);
    resetReaderScroll(view.scroller);
    // The new transcript's pin or an event queued by the old one is not new input.
    view.fire('scroll');
    expect(readerScrolling(view.scroller)).toBe(false);
    view.fire('wheel');
    expect(readerScrolling(view.scroller)).toBe(true);
  });

  it('prefetches only in the direction of fast reader motion and forgets it across sessions', () => {
    const view = reader();
    const observers: ((entries: IntersectionObserverEntry[]) => void)[] = [];
    vi.stubGlobal('IntersectionObserver', class {
      constructor(callback: (entries: IntersectionObserverEntry[]) => void) { observers.push(callback); }
    });
    try {
      const mounted: string[] = [];
      observeNear(view.scroller, '100% 0px', entries => mounted.push(...entries.map(e => e.target.id)));
      const [near, ahead] = observers;
      const entry = (id: string, top: number) => ({
        target: { id }, isIntersecting: true, boundingClientRect: { top, bottom: top + 100 },
        rootBounds: { top: -2700, bottom: 3300, height: 6000 },
      }) as IntersectionObserverEntry;
      const both = [entry('above', -2600), entry('below', 3100)];
      const move = (top: number) => {
        view.wait(16);
        view.scroller.scrollTop = top;
        view.fire('scroll');
        ahead!(both);
      };
      move(2000); // A jump without input must not start prefetching.
      view.fire('wheel');
      move(2010);
      move(2020);
      expect(mounted).toEqual([]);
      move(2500);
      move(2000);
      expect(mounted).toEqual(['below', 'above']);
      view.wait(200);
      ahead!(both);
      view.fire('wheel');
      move(2100);
      move(2600);
      resetReaderScroll(view.scroller);
      ahead!(both);
      near!([entry('near', 700)]);
      expect(mounted).toEqual(['below', 'above', 'below', 'near']);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('lets a slice land for a reader stopped at the top of what is mounted', () => {
    const view = reader(0);
    readerScrolling(view.scroller);
    view.fire('wheel');
    expect(readerScrolling(view.scroller)).toBe(false);
  });

  it('caches scrollTop > 0 across continuous scroll events and resets when scrolling reaches top', () => {
    const handlers = new Map<string, () => void>();
    let scrollTop = 500;
    let reads = 0;
    const scroller = {
      get scrollTop() { reads++; return scrollTop; },
      addEventListener: (type: string, handler: () => void) => { handlers.set(type, handler); },
    } as unknown as HTMLElement;
    let now = 1000;
    vi.spyOn(performance, 'now').mockImplementation(() => now);
    readerScrolling(scroller);
    handlers.get('wheel')!();
    handlers.get('scroll')!();
    const afterScroll = reads;
    // Repeated idle-timer sweeps during active scrolling use the cached verdict without reading scrollTop again
    expect(readerScrolling(scroller)).toBe(true);
    expect(readerScrolling(scroller)).toBe(true);
    expect(reads).toBe(afterScroll);
    // Reaching scrollTop === 0 updates the cached verdict on the scroll event so slices land immediately
    now += 16;
    scrollTop = 0;
    handlers.get('scroll')!();
    expect(readerScrolling(scroller)).toBe(false);
  });

  it('does not undo a wheel step just because the previous slice added one prompt of similar height', () => {
    expect(overriddenBy([56], 60)).toBe(0);
  });

  it('tells a drop by a landed slice\'s height from the reader\'s scroll', () => {
    const heights = [3957, 4427, 6778];
    expect(overriddenBy(heights, 40)).toBe(0);
    expect(overriddenBy(heights, 3000)).toBe(0);
    // One slice, with a few pixels the reader scrolled in that frame; it is undone once
    expect(overriddenBy(heights, 4436)).toBe(4427);
    expect(heights).toEqual([3957, 6778]);
    expect(overriddenBy(heights, 4436)).toBe(0);
    // Two slices whose commits were overridden in the same frame
    expect(overriddenBy(heights, 3957 + 6778 + 3)).toBe(3957 + 6778);
    expect(heights).toEqual([]);
  });

  it('keeps frame-scoped programmatic scroll guards active across stacked scroll events until 2 rAFs or user clear', () => {
    const scroller = {} as HTMLElement;
    const frames: FrameRequestCallback[] = [];
    const origRaf = globalThis.requestAnimationFrame;
    const origCancel = globalThis.cancelAnimationFrame;
    globalThis.requestAnimationFrame = (cb => { frames.push(cb); return frames.length; }) as typeof requestAnimationFrame;
    globalThis.cancelAnimationFrame = (() => {}) as typeof cancelAnimationFrame;
    try {
      expect(peekSelfScroll(scroller)).toBeUndefined();
      markSelfScroll(scroller, 1234);
      // Survives multiple programmatic scroll events in the same window (e.g. margin clear + re-pin)
      expect(peekSelfScroll(scroller)).toBe(1234);
      expect(peekSelfScroll(scroller)).toBe(1234);
      // Still active after 1st rAF, expires cleanly on 2nd rAF
      frames.shift()!(16);
      expect(peekSelfScroll(scroller)).toBe(1234);
      frames.shift()!(32);
      expect(peekSelfScroll(scroller)).toBeUndefined();
      // Immediate clear on real user input
      markSelfScroll(scroller, 999);
      clearSelfScroll(scroller);
      expect(peekSelfScroll(scroller)).toBeUndefined();
    } finally {
      globalThis.requestAnimationFrame = origRaf;
      globalThis.cancelAnimationFrame = origCancel;
    }
  });
});
