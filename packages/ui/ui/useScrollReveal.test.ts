import { act, createElement, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useScrollReveal } from './useScrollReveal';

class MiniElement extends EventTarget {
  readonly nodeType = 1;
  readonly tagName: string;
  readonly ownerDocument: MiniDoc;
  parentNode: MiniElement | null = null;
  children: MiniElement[] = [];
  isConnected = true;
  className = '';
  nodeValue: string | null = null;
  style: Record<string, string> = { overflow: '', overflowX: '', overflowY: '' };
  offsetWidth = 200;
  clientWidth = 200;
  clientLeft = 0;
  offsetHeight = 200;
  clientHeight = 200;
  clientTop = 0;
  scrollHeight = 200;
  scrollWidth = 200;
  rectReads = 0;
  private attrs = new Map<string, string>();

  constructor(ownerDocument: MiniDoc, tag: string, className = '') {
    super();
    this.ownerDocument = ownerDocument;
    this.tagName = tag.toUpperCase();
    this.className = className;
  }

  hasAttribute(name: string) { return this.attrs.has(name); }
  setAttribute(name: string, value: string) { this.attrs.set(name, value); }
  removeAttribute(name: string) { this.attrs.delete(name); }
  getBoundingClientRect() {
    this.rectReads++;
    return { left: 0, top: 0, right: this.offsetWidth, bottom: this.offsetHeight, width: this.offsetWidth, height: this.offsetHeight };
  }
  appendChild(c: MiniElement) {
    c.parentNode?.removeChild(c);
    c.parentNode = this;
    this.children.push(c);
    return c;
  }
  insertBefore(c: MiniElement, next: MiniElement | null) {
    c.parentNode?.removeChild(c);
    c.parentNode = this;
    const at = next ? this.children.indexOf(next) : -1;
    if (at < 0) this.children.push(c); else this.children.splice(at, 0, c);
    return c;
  }
  removeChild(c: MiniElement) {
    const at = this.children.indexOf(c);
    if (at >= 0) this.children.splice(at, 1);
    c.parentNode = null;
    return c;
  }
}

class MiniDoc extends EventTarget {
  readonly nodeType = 9;
  readonly documentElement = new MiniElement(this, 'html');
  readonly body = new MiniElement(this, 'body');
  readonly defaultView = Object.assign(new EventTarget(), { HTMLIFrameElement: class {} });
  get activeElement() { return this.body; }
  createElement(tag: string) { return new MiniElement(this, tag); }
  createElementNS(_ns: string, tag: string) { return new MiniElement(this, tag); }
  createTextNode(text: string) {
    const n = new MiniElement(this, '#text');
    Object.defineProperty(n, 'nodeType', { value: 3 });
    n.nodeValue = text;
    return n;
  }
}

function makePointerEvent(type: string, target: MiniElement, clientX: number, clientY: number) {
  const ev = new Event(type) as Event & { clientX: number; clientY: number };
  Object.defineProperty(ev, 'target', { value: target });
  ev.clientX = clientX;
  ev.clientY = clientY;
  return ev;
}

function makeScrollEvent(target: MiniElement) {
  const ev = new Event('scroll');
  Object.defineProperty(ev, 'target', { value: target });
  return ev;
}

function mountReveal(doc: MiniDoc, rootEl: MiniElement) {
  const container = doc.createElement('div');
  const root = createRoot(container as unknown as Element);
  function Harness() {
    const ref = useRef<HTMLElement | null>(rootEl as unknown as HTMLElement);
    useScrollReveal(ref);
    return null;
  }
  act(() => { root.render(createElement(Harness)); });
  return () => { act(() => root.unmount()); };
}

function setupEnv() {
  const doc = new MiniDoc();
  const frames: FrameRequestCallback[] = [];
  const tasks: (() => void)[] = [];
  class FakeChannel {
    port1: { onmessage: (() => void) | null; close: () => void } = { onmessage: null, close: () => {} };
    port2 = { postMessage: () => { tasks.push(() => this.port1.onmessage?.()); }, close: () => {} };
  }
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', doc.defaultView);
  vi.stubGlobal('Element', MiniElement);
  vi.stubGlobal('HTMLElement', MiniElement);
  vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => { frames.push(cb); return frames.length; });
  vi.stubGlobal('cancelAnimationFrame', vi.fn());
  vi.stubGlobal('MessageChannel', FakeChannel);
  return { doc, frames, tasks };
}

describe('useScrollReveal', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('skips rAF and layout reads when moving across non-scrollable targets', () => {
    const { doc, frames, tasks } = setupEnv();
    const rootEl = doc.createElement('div');
    const unmount = mountReveal(doc, rootEl);

    const row = new MiniElement(doc, 'div', 'tree-row');
    const label = new MiniElement(doc, 'span');
    const hiddenBar = new MiniElement(doc, 'div', 'scroll-none overflow-y-auto');

    rootEl.dispatchEvent(makePointerEvent('pointermove', label, 20, 20));
    rootEl.dispatchEvent(makePointerEvent('pointermove', row, 24, 24));
    rootEl.dispatchEvent(makePointerEvent('pointermove', hiddenBar, 195, 24));

    expect(frames.length).toBe(0);
    expect(tasks.length).toBe(0);
    expect(row.rectReads).toBe(0);
    expect(label.rectReads).toBe(0);
    expect(hiddenBar.rectReads).toBe(0);
    unmount();
  });

  it('defers gutter measurement past rAF via MessageChannel and toggles hover cleanly', () => {
    const { doc, frames, tasks } = setupEnv();
    const rootEl = doc.createElement('div');
    const unmount = mountReveal(doc, rootEl);

    const scroller = new MiniElement(doc, 'div', 'scroll-stable overflow-y-auto');
    scroller.clientWidth = 190;
    scroller.scrollHeight = 400;
    const child = new MiniElement(doc, 'span');

    // Pointer inside vertical scrollbar gutter (x = 195 >= clientWidth 190).
    rootEl.dispatchEvent(makePointerEvent('pointermove', scroller, 195, 40));
    expect(frames.length).toBe(1);
    expect(scroller.rectReads).toBe(0);

    // Running rAF queues post-paint work without forcing a layout read inside rAF itself.
    frames.shift()!(16);
    expect(scroller.rectReads).toBe(0);
    expect(tasks.length).toBe(1);

    // Post-paint task measures clean layout and lights data-scrollbar-hover.
    tasks.shift()!();
    expect(scroller.rectReads).toBe(1);
    expect(scroller.hasAttribute('data-scrollbar-hover')).toBe(true);

    // Moving onto a non-scroller clears hover immediately without scheduling another frame.
    rootEl.dispatchEvent(makePointerEvent('pointermove', child, 40, 40));
    expect(scroller.hasAttribute('data-scrollbar-hover')).toBe(false);
    expect(frames.length).toBe(0);
    unmount();
  });

  it('tracks plain elements once they emit a scroll event', () => {
    const { doc, frames, tasks } = setupEnv();
    const rootEl = doc.createElement('div');
    const unmount = mountReveal(doc, rootEl);

    const custom = new MiniElement(doc, 'div');
    custom.clientWidth = 190;
    custom.scrollHeight = 400;

    rootEl.dispatchEvent(makeScrollEvent(custom));
    rootEl.dispatchEvent(makePointerEvent('pointermove', custom, 195, 40));
    expect(frames.length).toBe(1);
    frames.shift()!(16);
    tasks.shift()!();
    expect(custom.hasAttribute('data-scrollbar-hover')).toBe(true);
    unmount();
  });
});
