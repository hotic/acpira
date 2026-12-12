import { act, createElement } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import { AppearanceContext, BASE_APPEARANCE } from '../appearance';
import { useLiveClock } from '../chat/TurnClock';
import { STREAM_PACE, useSmoothText } from '../markdown/streamMotion';

class MiniElement extends EventTarget {
  readonly nodeType = 1;
  readonly namespaceURI = 'http://www.w3.org/1999/xhtml';
  readonly tagName: string;
  readonly children: MiniElement[] = [];
  parentNode: MiniElement | null = null;
  nodeValue = '';
  constructor(readonly ownerDocument: MiniDocument, name: string) { super(); this.tagName = name.toUpperCase(); }
  get parentElement() { return this.parentNode; }
  get firstChild() { return this.children[0] ?? null; }
  appendChild(child: MiniElement) { this.insertBefore(child, null); }
  insertBefore(child: MiniElement, next: MiniElement | null) {
    child.parentNode?.removeChild(child);
    this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, child);
    child.parentNode = this;
  }
  removeChild(child: MiniElement) {
    this.children.splice(this.children.indexOf(child), 1);
    child.parentNode = null;
  }
}

class MiniDocument extends EventTarget {
  readonly nodeType = 9;
  readonly documentElement = new MiniElement(this, 'html');
  readonly body = new MiniElement(this, 'body');
  readonly defaultView = Object.assign(new EventTarget(), { HTMLIFrameElement: class {} });
  hidden = false;
  get activeElement() { return this.body; }
  createElement(name: string) { return new MiniElement(this, name); }
  createElementNS(_ns: string, name: string) { return new MiniElement(this, name); }
  createTextNode(text: string) {
    const node = new MiniElement(this, '#text');
    Object.defineProperty(node, 'nodeType', { value: 3 });
    node.nodeValue = text;
    return node;
  }
}

function mountRoot() {
  vi.useFakeTimers();
  const doc = new MiniDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', doc.defaultView);
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const container = doc.createElement('div');
  const root = createRoot(container as unknown as HTMLElement);
  const dispose = () => {
    act(() => root.unmount());
    vi.useRealTimers();
    vi.unstubAllGlobals();
  };
  return { root, doc, dispose };
}

it('stops live clocks while hidden and catches up without moving the next whole-second turn tick', () => {
  const { root, doc, dispose } = mountRoot();
  const since = Date.now() - 750;
  let elapsed: number[] = [];
  function Clocks() {
    elapsed = [useLiveClock(since) - since, useLiveClock(since, 'tool') - since];
    return null;
  }
  const hide = (hidden: boolean) => act(() => {
    doc.hidden = hidden;
    doc.dispatchEvent(new Event('visibilitychange'));
  });
  try {
    act(() => root.render(createElement(Clocks)));
    act(() => { vi.advanceTimersByTime(250); });
    expect(elapsed).toEqual([1000, 750]);
    hide(true);
    expect(vi.getTimerCount()).toBe(0);
    act(() => { vi.advanceTimersByTime(5250); });
    hide(false);
    expect(elapsed).toEqual([6250, 6250]);
    act(() => { vi.advanceTimersByTime(750); });
    expect(elapsed).toEqual([7000, 6250]);
    act(() => root.render(null));
    expect(vi.getTimerCount()).toBe(0);
  } finally { dispose(); }
});

function mountSmooth() {
  const { root, dispose } = mountRoot();
  let latest = { text: '', draining: false };

  function Probe({ text, streaming }: { text: string; streaming: boolean }) {
    latest = useSmoothText(text, streaming, STREAM_PACE);
    return null;
  }

  const render = (text: string, streaming: boolean, motion: 'on' | 'none' = 'on') => {
    flushSync(() => {
      root.render(
        createElement(AppearanceContext.Provider, { value: { ...BASE_APPEARANCE, motion } },
          createElement(Probe, { text, streaming })),
      );
    });
  };

  return { get: () => latest, render, dispose };
}

describe('useSmoothText', () => {
  it('never stalls when a final advance for an old target commits in the same batch as a grown target', () => {
    const h = mountSmooth();
    try {
      act(() => h.render('x', true, 'on'));
      // Advance long enough for the single char `x` to reach maxVisible, then immediately grow to `xy`
      // in the same act batch (reproducing Astra's counterexample).
      act(() => {
        vi.advanceTimersByTime(600);
        h.render('xy', true, 'on');
      });
      expect(h.get().text.length).toBeGreaterThanOrEqual(1);
      // Ending the turn with `xyz` must drain all the way to `xyz` with zero pending timers.
      act(() => h.render('xyz', false, 'on'));
      act(() => vi.advanceTimersByTime(1000));
      expect(h.get()).toEqual({ text: 'xyz', draining: false });
      expect(vi.getTimerCount()).toBe(0);
    } finally { h.dispose(); }
  });

  it('never rolls back text when switching motion on <-> none and cancels opposite-mode timers', () => {
    const h = mountSmooth();
    try {
      act(() => h.render('a', true, 'on'));
      act(() => h.render('abcdef', true, 'on'));
      act(() => vi.advanceTimersByTime(2000));
      expect(h.get().text).toBe('abcdef');

      // Switching to motion: none with unchanged text must keep `abcdef` immediately with 0 pending timers.
      act(() => h.render('abcdef', true, 'none'));
      expect(h.get()).toEqual({ text: 'abcdef', draining: false });
      expect(vi.getTimerCount()).toBe(0);

      // Coalesce an append within 100 ms under motion: none, then switch back to motion: on before it fires.
      act(() => {
        vi.advanceTimersByTime(20);
        h.render('abcdefghi', true, 'none');
      });
      expect(h.get().text).toBe('abcdef');
      expect(vi.getTimerCount()).toBe(1);

      act(() => h.render('abcdefghi', true, 'on'));
      expect(h.get().text).toBe('abcdefghi');
      expect(vi.getTimerCount()).toBe(0);
    } finally { h.dispose(); }
  });

  it('flushes first visible text and rewrites relative to previous input immediately under motion: none', () => {
    const h = mountSmooth();
    try {
      act(() => h.render('', true, 'none'));
      expect(h.get().text).toBe('');
      // First visible text flushes immediately.
      act(() => h.render('hello', true, 'none'));
      expect(h.get().text).toBe('hello');
      // Rapid append is coalesced behind a 100 ms timer.
      act(() => {
        vi.advanceTimersByTime(20);
        h.render('hello world', true, 'none');
      });
      expect(h.get().text).toBe('hello');
      expect(vi.getTimerCount()).toBe(1);
      // A rewrite that starts with shown `hello` but NOT previous input `hello world` flushes immediately.
      act(() => {
        vi.advanceTimersByTime(10);
        h.render('hello!', true, 'none');
      });
      expect(h.get().text).toBe('hello!');
      expect(vi.getTimerCount()).toBe(0);
    } finally { h.dispose(); }
  });
});
