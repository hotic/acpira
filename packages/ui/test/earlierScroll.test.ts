import { afterEach, describe, expect, it, vi } from 'vitest';
import { markSelfScroll } from '../chat/sliceScroll';
import { OPENING_PARTS, OpeningHistoryFill, watchEarlierScroll } from '../shell/Thread';

function scroller(top: number) {
  const events = new Map<string, (event: object) => void>();
  const el = {
    scrollTop: top, scrollHeight: 1000, clientHeight: 400, clientWidth: 300,
    addEventListener(type: string, handler: (event: object) => void, options: AddEventListenerOptions) {
      events.set(type, handler);
      options.signal?.addEventListener('abort', () => events.delete(type));
    },
  };
  let time = 0;
  vi.stubGlobal('window', new EventTarget());
  vi.spyOn(performance, 'now').mockImplementation(() => time);
  const load = vi.fn();
  const rewrapping = vi.fn(() => false);
  const listener = watchEarlierScroll(el as unknown as HTMLElement, load, rewrapping);
  const fire = (type: string, options?: object) => events.get(type)?.({ target: el, isTrusted: true, ...options });
  const wheel = (deltaY: number, options?: object) => fire('wheel', { deltaX: 0, deltaY, ...options });
  const touch = (type: string, x: number, y: number) => fire(type, { touches: [{ clientX: x, clientY: y }] });
  const scroll = (newTop: number) => { el.scrollTop = newTop; fire('scroll'); };
  return { el, ...listener, load, rewrapping, fire, wheel, touch, scroll, wait: (ms: number) => { time += ms; } };
}

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe('opening a thread too short to scroll', () => {
  it('caps opening fills even if their blocks all land in a closed fold', () => {
    const fill = new OpeningHistoryFill();
    const el = { clientHeight: 400, clientWidth: 300, scrollHeight: 400 };
    const load = vi.fn(() => true).mockReturnValueOnce(false);
    for (let i = 0; i < OPENING_PARTS + 6; i++) fill.laidOut(el, load);
    expect(load).toHaveBeenCalledTimes(OPENING_PARTS + 1); // OPENING_PARTS posted, one already in flight.
  });

  it('fills a replacement tail showing just auto-compaction, without rearming on each history chunk', () => {
    const fill = new OpeningHistoryFill();
    const load = vi.fn(() => true);
    const fit = { clientHeight: 400, clientWidth: 300, scrollHeight: 400 };
    fill.windowMoved({ turns: 18, blocks: 0 });
    fill.laidOut({ ...fit, scrollHeight: 900 }, load);
    // The previous agent turn no longer fits beside /compact when the host reopens at the tail.
    fill.windowMoved({ turns: 20, blocks: 0 });
    fill.laidOut(fit, load);
    expect(load).toHaveBeenCalledOnce();
    for (let i = 0; i < OPENING_PARTS + 2; i++) {
      fill.windowMoved({ turns: 19, blocks: Math.max(0, 20 - i) });
      fill.laidOut(fit, load);
    }
    expect(load).toHaveBeenCalledTimes(OPENING_PARTS);
    // A fresh window can cut further into the very same turn.
    fill.windowMoved({ turns: 19, blocks: 25 });
    fill.laidOut(fit, load);
    expect(load).toHaveBeenCalledTimes(OPENING_PARTS + 1);
  });

  it('does not fill when hidden, and stops once the thread overflows or the reader pulls', () => {
    const load = vi.fn(() => true);
    const fit = { clientHeight: 400, clientWidth: 300, scrollHeight: 400 };
    const fill = new OpeningHistoryFill();
    fill.laidOut({ ...fit, clientHeight: 0 }, load);
    expect(load).not.toHaveBeenCalled();
    fill.laidOut(fit, load);
    fill.laidOut({ ...fit, scrollHeight: 450 }, load);
    fill.laidOut(fit, load);
    expect(load).toHaveBeenCalledTimes(1);
    const pulled = new OpeningHistoryFill();
    pulled.stop();
    pulled.laidOut(fit, load);
    expect(load).toHaveBeenCalledTimes(1);
  });
});

describe('requesting the history ahead', () => {
  it('needs upward input into the top zone, including a wheel pull when already at the edge', () => {
    const t = scroller(220);
    t.scroll(0);
    t.wheel(20);
    t.wheel(-10, { ctrlKey: true });
    t.wheel(-1, { deltaX: 10 });
    t.wheel(-10, { isTrusted: false });
    t.wheel(-10, { defaultPrevented: true });
    expect(t.load).not.toHaveBeenCalled();
    t.scroll(220);
    t.wheel(-80);
    t.scroll(140);
    expect(t.load).not.toHaveBeenCalled();
    t.scroll(60);
    expect(t.load).toHaveBeenCalledTimes(1);
    t.scroll(0);
    expect(t.load).toHaveBeenCalledTimes(1);
    t.wheel(-1);
    expect(t.load).toHaveBeenCalledTimes(2);
    t.dispose();
    t.wheel(-1);
    expect(t.load).toHaveBeenCalledTimes(2);
  });

  it('ignores motion from prepends, pins, rewrap and layout clamps even after upward input', () => {
    const t = scroller(200);
    t.wheel(-10);
    t.el.scrollHeight += 350;
    t.scroll(0);
    expect(t.load).not.toHaveBeenCalled();
    t.scroll(200);
    t.wheel(-10);
    t.reset(); // An incoming part or a thread navigation invalidates in-flight motion.
    t.scroll(0);
    expect(t.load).not.toHaveBeenCalled();
    t.scroll(200);
    t.wheel(-10);
    t.rewrapping.mockReturnValueOnce(true);
    t.scroll(0);
    expect(t.load).not.toHaveBeenCalled();
    t.scroll(200);
    t.wheel(-10);
    vi.stubGlobal('requestAnimationFrame', () => 1);
    markSelfScroll(t.el as unknown as HTMLElement, 0);
    t.scroll(0);
    expect(t.load).not.toHaveBeenCalled();
  });

  it('does not treat old or canceled intent as scrolling up', () => {
    const t = scroller(200);
    t.wheel(-50);
    t.wait(1000);
    t.scroll(0);
    t.scroll(200);
    t.wheel(-50);
    t.wheel(50);
    t.scroll(0);
    t.scroll(200);
    t.wheel(-50);
    t.scroll(201);
    t.scroll(0);
    expect(t.load).not.toHaveBeenCalled();
  });

  it('ignores wheel movements consumed by a nested scroller', () => {
    const t = scroller(0);
    const inner = { parentElement: t.el, scrollTop: 25, scrollHeight: 100, clientHeight: 30 };
    const style = { overflowY: 'auto', overscrollBehaviorY: 'auto' };
    vi.stubGlobal('getComputedStyle', () => style);
    t.wheel(-5, { target: inner });
    inner.scrollTop = 0;
    style.overscrollBehaviorY = 'contain';
    t.wheel(-5, { target: inner });
    expect(t.load).not.toHaveBeenCalled();
    style.overscrollBehaviorY = 'auto';
    t.wheel(-5, { target: inner });
    expect(t.load).toHaveBeenCalledTimes(1);
  });

  it('pulls once per touch at the top and only in the upward scroll direction', () => {
    const t = scroller(0);
    t.touch('touchstart', 10, 100);
    t.touch('touchmove', 10, 85);
    t.touch('touchmove', 20, 89);
    t.touch('touchmove', 20, 91);
    expect(t.load).not.toHaveBeenCalled();
    t.touch('touchmove', 20, 120);
    t.touch('touchmove', 20, 126);
    expect(t.load).toHaveBeenCalledTimes(1);
    t.fire('touchend');
    t.touch('touchstart', 10, 100);
    t.touch('touchmove', 10, 120);
    expect(t.load).toHaveBeenCalledTimes(2);
  });

  it('accepts a keyboard scroll on the thread and ignores keys used in an editor', () => {
    const t = scroller(220);
    t.fire('keydown', { key: 'PageUp', target: {} });
    t.scroll(0);
    expect(t.load).not.toHaveBeenCalled();
    t.scroll(220);
    t.fire('keydown', { key: 'Home' });
    t.scroll(0);
    expect(t.load).toHaveBeenCalledTimes(1);
  });
});