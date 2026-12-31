import { act, createElement, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { UserTurn } from '@acpira/shared/transcript';
import { useBottomFollow, type FollowState } from '../chat/useBottomFollow';

class MockEl extends EventTarget {
  readonly nodeType = 1;
  readonly namespaceURI = 'http://www.w3.org/1999/xhtml';
  readonly tagName: string;
  readonly children: MockEl[] = [];
  readonly style: { marginTop: string } = { marginTop: '' };
  parentNode: MockEl | null = null;
  nodeValue = '';
  clientHeight = 700;
  clientWidth = 600;
  clientTop = 0;
  offsetHeight = 700;
  offsetWidth = 600;
  scrollHeight = 4000;
  private top = 3300;
  contentHeight = 4000;

  constructor(readonly ownerDocument: MockDoc, name: string) {
    super();
    this.tagName = name.toUpperCase();
  }

  get parentElement() { return this.parentNode; }
  get firstChild() { return this.children[0] ?? null; }
  get firstElementChild() { return this.children[0] ?? null; }
  get scrollTop() { return this.top; }
  set scrollTop(value: number) {
    const max = Math.max(0, this.scrollHeight - this.clientHeight);
    this.top = Math.max(0, Math.min(max, value));
  }

  contains(other: unknown) {
    for (let cur = other as MockEl | null; cur; cur = cur.parentNode) {
      if (cur === this) return true;
    }
    return false;
  }

  getBoundingClientRect() {
    if (this.parentNode && this.parentNode.tagName === 'DIV' && this.parentNode.children[0] === this) {
      const margin = Number.parseFloat(this.style.marginTop) || 0;
      const top = margin - this.parentNode.scrollTop;
      return { top, bottom: top + this.contentHeight, height: this.contentHeight, width: this.offsetWidth };
    }
    return { top: 0, bottom: this.clientHeight, height: this.clientHeight, width: this.clientWidth };
  }

  appendChild(c: MockEl) { this.insertBefore(c, null); }
  insertBefore(c: MockEl, next: MockEl | null) {
    c.parentNode?.removeChild(c);
    this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, c);
    c.parentNode = this;
  }
  removeChild(c: MockEl) {
    this.children.splice(this.children.indexOf(c), 1);
    c.parentNode = null;
  }
}

class MockDoc extends EventTarget {
  readonly nodeType = 9;
  readonly documentElement = new MockEl(this, 'html');
  readonly body = new MockEl(this, 'body');
  readonly defaultView = Object.assign(new EventTarget(), { HTMLIFrameElement: class {} });
  get activeElement() { return this.body; }
  createElement(name: string) { return new MockEl(this, name); }
  createElementNS(_ns: string, name: string) { return new MockEl(this, name); }
  createTextNode(text: string) {
    const n = new MockEl(this, '#text');
    Object.defineProperty(n, 'nodeType', { value: 3 });
    n.nodeValue = text;
    return n;
  }
}

function mountFollow(initialPrompt: UserTurn, initialHeight = 4000, preview = false) {
  let time = 1000;
  vi.spyOn(performance, 'now').mockImplementation(() => time);
  const doc = new MockDoc();
  const scroller = doc.createElement('div');
  const content = doc.createElement('div');
  scroller.appendChild(content);
  const setHeight = (h: number) => {
    scroller.scrollHeight = h;
    content.contentHeight = h;
    // Mirror browser scroll clamping when content shrinks
    scroller.scrollTop = scroller.scrollTop;
  };
  setHeight(initialHeight);
  scroller.scrollTop = initialHeight - scroller.clientHeight;

  const observers: Array<{ target: MockEl; cb: ResizeObserverCallback }> = [];
  class FakeResizeObserver {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) { observers.push({ target: target as unknown as MockEl, cb: this.cb }); }
    disconnect() {
      for (let i = observers.length - 1; i >= 0; i--) {
        if (observers[i]!.cb === this.cb) observers.splice(i, 1);
      }
    }
  }
  const notifyResize = (target: MockEl) => {
    for (const obs of observers) {
      if (obs.target !== target) continue;
      obs.cb([{
        target: target as unknown as Element,
        contentRect: { width: target.clientWidth, height: target === content ? target.contentHeight : target.clientHeight } as DOMRectReadOnly,
      } as ResizeObserverEntry], {} as ResizeObserver);
    }
  };

  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', doc.defaultView);
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);

  const container = doc.createElement('div');
  const root = createRoot(container as unknown as Element);
  let follow!: FollowState;
  const Probe = ({ prompt, rev }: { prompt: UserTurn; rev: number }) => {
    const sRef = useRef<HTMLDivElement | null>(scroller as unknown as HTMLDivElement);
    const cRef = useRef<HTMLDivElement | null>(content as unknown as HTMLDivElement);
    follow = useBottomFollow(sRef, cRef, 's1', [rev], prompt, preview && rev === 0);
    return null;
  };
  act(() => { root.render(createElement(Probe, { prompt: initialPrompt, rev: 0 })); });

  return {
    scroller,
    content,
    follow: () => follow,
    setHeight,
    notifyResize,
    advance: (ms: number) => { time += ms; },
    update: (prompt: UserTurn, rev: number) => act(() => { root.render(createElement(Probe, { prompt, rev })); }),
    unmount: () => act(() => { root.unmount(); }),
  };
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('useBottomFollow over widgets', () => {
  it('keeps following when the widget scrolls, but lets a chained scroll read back', () => {
    const h = mountFollow({ role: 'user', text: 'widget' });
    try {
      h.follow().noteWidgetWheelUp?.();
      h.scroller.dispatchEvent(new Event('scroll')); // delayed event at the unchanged tail
      h.setHeight(4100);
      h.notifyResize(h.content);
      expect(h.follow().value).toBe(true);
      expect(h.scroller.scrollTop).toBe(3400);

      h.follow().noteWidgetWheelUp?.();
      h.scroller.scrollTop -= 150;
      h.scroller.dispatchEvent(new Event('scroll'));
      h.setHeight(4200);
      h.notifyResize(h.content);
      expect(h.follow().value).toBe(false);
      expect(h.scroller.scrollTop).toBe(3250);
    } finally { h.unmount(); }
  });
});

describe('useBottomFollow during session switches', () => {
  it('does not restore a pre-jump reading anchor when a prepended page reports its resize', () => {
    const h = mountFollow({ role: 'user', text: 'tail' });
    try {
      const message = h.content.ownerDocument.createElement('p');
      Object.assign(message, {
        isConnected: true, hasAttribute: () => false,
        getClientRects: () => [{ ...message.getBoundingClientRect(), top: 1300 - h.scroller.scrollTop }],
      });
      h.content.appendChild(message);
      h.follow().release();
      h.scroller.scrollTop = 1300;
      h.scroller.dispatchEvent(new Event('scroll'));
      h.follow().rewrap();
      h.follow().release();
      h.scroller.scrollTop = 100;
      h.notifyResize(h.content);
      expect(h.scroller.scrollTop).toBe(100);
    } finally { h.unmount(); }
  });

  it('respects scrolling in a preview through catch-up but follows the next live prompt', () => {
    const h = mountFollow({ role: 'user', id: 'original', text: 'original' }, 4000, true);
    try {
      h.scroller.dispatchEvent(Object.assign(new Event('wheel'), { deltaY: -200, deltaX: 0, ctrlKey: false }));
      h.scroller.scrollTop = 1200;
      h.scroller.dispatchEvent(new Event('scroll'));
      h.setHeight(5300);
      h.update({ role: 'user', id: 'away', text: 'while away' }, 1);
      h.notifyResize(h.content);
      expect(h.follow().value).toBe(false);
      expect(h.scroller.scrollTop).toBe(1200);
      h.update({ role: 'user', id: 'live', text: 'live' }, 2);
      expect(h.follow().value).toBe(true);
      expect(h.scroller.scrollTop).toBe(4600);
    } finally { h.unmount(); }
  });
});

describe('useBottomFollow on inline edit resubmission', () => {
  it('clears in-scroller submit intent and stale lastTop so clamp scroll and growth keep the edited message visible', () => {
    const original: UserTurn = { role: 'user', id: 'u2', text: 'original' };
    const edited: UserTurn = { role: 'user', id: 'u2-new', text: 'edited', edited: true };
    const h = mountFollow(original, 4000);
    try {
      // Submitting inside HistoryEditor fires keydown inside the scroller and opens a taller editor
      h.scroller.dispatchEvent(new Event('keydown'));
      h.setHeight(4120);
      h.notifyResize(h.content);
      expect(h.follow().value).toBe(false);

      // Edit truncates the long old reply: browser clamps scrollTop from 3300 down to 1400 before the effect runs
      h.advance(100);
      h.setHeight(2100);
      expect(h.scroller.scrollTop).toBe(1400);
      h.update(edited, 1);
      expect(h.follow().value).toBe(true);

      // Layout grows slightly (working row / editor close / unrecycled exchange) before the queued clamp scroll event fires
      h.advance(20);
      h.setHeight(2140);
      h.scroller.dispatchEvent(new Event('scroll'));
      expect(h.follow().value).toBe(true);

      // Earlier recycled exchanges remounting above push content down: follow must keep the edited prompt + working row in view
      h.advance(30);
      h.setHeight(2700);
      h.notifyResize(h.content);
      expect(h.follow().value).toBe(true);
      expect(h.scroller.scrollTop).toBe(2000);
    } finally {
      h.unmount();
    }
  });

  it('jumps back to the tail when editing an earlier message while scrolled up', () => {
    const last: UserTurn = { role: 'user', id: 'u4', text: 'later' };
    const editedEarlier: UserTurn = { role: 'user', id: 'u1-new', text: 'rewritten', edited: true };
    const h = mountFollow(last, 4000);
    try {
      // Reader scrolled up to an earlier turn and submitted an edit via Enter inside the scroller
      h.scroller.dispatchEvent(Object.assign(new Event('wheel'), { deltaY: -200, deltaX: 0, ctrlKey: false }));
      h.scroller.scrollTop = 600;
      h.scroller.dispatchEvent(new Event('scroll'));
      expect(h.follow().value).toBe(false);

      h.advance(100);
      h.scroller.dispatchEvent(new Event('keydown'));
      h.advance(80);
      h.setHeight(1900);
      h.update(editedEarlier, 1);

      expect(h.follow().value).toBe(true);
      expect(h.scroller.scrollTop).toBe(1200);
    } finally {
      h.unmount();
    }
  });
});
