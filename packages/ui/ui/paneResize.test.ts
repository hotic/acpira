import { afterEach, describe, expect, it, vi } from 'vitest';
import { beginPaneResize, flushFrozenIn, isPaneDraining, isPaneResizing, notifyScrollerRewrap, onPaneDrainEnd, onPaneResizeEnd, reanchorScrollers, registerResizeScroller } from './paneResize';

interface MockRect {
  top: number;
  bottom: number;
  left: number;
  right: number;
  width: number;
  height: number;
}

class FakeEl {
  style: Record<string, string> = { width: '', alignSelf: '', contain: '', visibility: '' };
  attrs = new Map<string, string>();
  classes = new Set<string>();
  children: FakeEl[] = [];
  parentElement: FakeEl | null = null;
  isConnected = true;
  clientWidth = 560;
  tagName = 'DIV';
  rect: MockRect;

  constructor(rect: MockRect, attrs: Record<string, string> = {}, classes: string[] = [], tagName = 'DIV') {
    this.rect = rect;
    this.tagName = tagName;
    for (const [k, v] of Object.entries(attrs)) this.attrs.set(k, v);
    for (const c of classes) this.classes.add(c);
  }

  get firstElementChild(): FakeEl | null { return this.children[0] ?? null; }
  get classList() { return { contains: (c: string) => this.classes.has(c) }; }
  hasAttribute(name: string) { return this.attrs.has(name); }
  getAttribute(name: string) { return this.attrs.get(name) ?? null; }
  setAttribute(name: string, value: string) { this.attrs.set(name, value); }
  removeAttribute(name: string) { this.attrs.delete(name); }
  getBoundingClientRect() { return { ...this.rect } as DOMRect; }
  contains(node: unknown): boolean {
    for (let cur = node as FakeEl | null; cur; cur = cur.parentElement) if (cur === this) return true;
    return false;
  }
  closest(selector: string): FakeEl | null {
    for (let cur: FakeEl | null = this; cur; cur = cur.parentElement) {
      if (cur.matches(selector)) return cur;
    }
    return null;
  }
  matches(selector: string): boolean {
    return selector.split(',').some(raw => {
      const part = raw.trim();
      if (part === '[data-exchange]:not([data-recycled])') return this.hasAttribute('data-exchange') && !this.hasAttribute('data-recycled');
      if (part === '.process-content[data-chunk]') return this.classes.has('process-content') && this.hasAttribute('data-chunk');
      if (part === '.tree-block:not([data-pending])') return this.classes.has('tree-block') && !this.hasAttribute('data-pending');
      if (part === '.acp-prose') return this.classes.has('acp-prose');
      if (part === 'pre') return this.tagName === 'PRE';
      if (part === '[data-thread]') return this.hasAttribute('data-thread');
      if (part === '[data-subagent-thread]') return this.hasAttribute('data-subagent-thread');
      if (part === '[data-scm-scroll]') return this.hasAttribute('data-scm-scroll');
      if (part === '[data-scm-graph]') return this.hasAttribute('data-scm-graph');
      if (part === '[data-session-list]') return this.hasAttribute('data-session-list');
      if (part === '[data-session]') return this.hasAttribute('data-session');
      if (part === '[data-sheet] [data-thread]') return this.hasAttribute('data-thread') && !!this.parentElement?.hasAttribute('data-sheet');
      return false;
    });
  }
  querySelector(selector: string): FakeEl | null { return this.querySelectorAll(selector)[0] ?? null; }
  querySelectorAll(selector: string): FakeEl[] {
    const out: FakeEl[] = [];
    const walk = (node: FakeEl) => {
      for (const child of node.children) {
        if (child.matches(selector)) out.push(child);
        walk(child);
      }
    };
    walk(this);
    return out;
  }
  append(...kids: FakeEl[]) {
    for (const k of kids) { k.parentElement = this; this.children.push(k); }
  }
}

const makeRect = (top: number, height: number, width = 520): MockRect => ({
  top, bottom: top + height, left: 0, right: width, width, height,
});

describe('paneResize', () => {
  afterEach(() => {
    flushFrozenIn(null);
    vi.unstubAllGlobals();
  });

  it('tracks resize lifecycle and notifies end listeners once per completed drag', () => {
    const ended = vi.fn();
    const unsub = onPaneResizeEnd(ended);
    const pane = new FakeEl(makeRect(0, 800, 400));
    expect(isPaneResizing()).toBe(false);
    const session = beginPaneResize(null, pane as unknown as HTMLElement, { forceFreeze: false });
    expect(isPaneResizing()).toBe(true);
    session.finish();
    session.finish();
    expect(isPaneResizing()).toBe(false);
    expect(ended).toHaveBeenCalledTimes(1);
    unsub();
  });

  it('freezes off-screen exchanges, tall chunk rows, and prose children while keeping visible/protected items live', () => {
    const shell = new FakeEl(makeRect(0, 800, 1400));
    const sheet = new FakeEl(makeRect(0, 800, 600), { 'data-sheet': '' });
    const thread = new FakeEl(makeRect(0, 800, 560), { 'data-thread': '' });
    const inspPane = new FakeEl(makeRect(0, 800, 400), { 'data-subagent-panel': 'docked' });
    const inspThread = new FakeEl(makeRect(0, 800, 380), { 'data-subagent-thread': '' });
    inspThread.clientWidth = 380;

    // Main thread: one far off-screen exchange, one visible exchange with a tall chunk containing open rows
    const farEx = new FakeEl(makeRect(-1500, 300, 520), { 'data-exchange': '' });
    const stickyEx = new FakeEl(makeRect(-900, 200, 520), { 'data-exchange': '', 'data-sticky-prompt': '' });
    const visEx = new FakeEl(makeRect(-100, 3000, 520), { 'data-exchange': '' });
    const tallChunk = new FakeEl(makeRect(-800, 2400, 520), { 'data-chunk': 'c1' }, ['process-content']);
    const offRowWrap = new FakeEl(makeRect(0, 0, 0), { 'data-calls': 't1' }, ['contents']);
    const offRow = new FakeEl(makeRect(-750, 350, 520), { 'data-open': '' });
    offRowWrap.append(offRow);
    const visRowWrap = new FakeEl(makeRect(0, 0, 0), { 'data-calls': 't2' }, ['contents']);
    const visRow = new FakeEl(makeRect(100, 350, 520), { 'data-open': '' });
    visRowWrap.append(visRow);
    tallChunk.append(offRowWrap, visRowWrap);
    visEx.append(tallChunk);
    thread.append(farEx, stickyEx, visEx);
    sheet.append(thread);

    // Inspector: one giant visible exchange with a long prose block
    const inspEx = new FakeEl(makeRect(-1200, 2400, 340), { 'data-exchange': '' });
    const prose = new FakeEl(makeRect(-1200, 2400, 340), {}, ['acp-prose']);
    const pOff = new FakeEl(makeRect(-900, 120, 340));
    const pVis = new FakeEl(makeRect(200, 120, 340));
    prose.append(pOff, pVis);
    inspEx.append(prose);
    inspThread.append(inspEx);
    inspPane.append(inspThread);
    shell.append(sheet, inspPane);

    const observed = new Set<unknown>();
    let ioCallback: ((entries: { target: unknown; isIntersecting: boolean }[]) => void) | undefined;
    vi.stubGlobal('IntersectionObserver', class {
      constructor(cb: typeof ioCallback) { ioCallback = cb; }
      observe(el: unknown) { observed.add(el); }
      unobserve(el: unknown) { observed.delete(el); }
      disconnect() { observed.clear(); }
    });

    const frames: (() => void)[] = [];
    vi.stubGlobal('requestAnimationFrame', (cb: () => void) => { frames.push(cb); return frames.length; });
    vi.stubGlobal('cancelAnimationFrame', () => {});

    const rewrap = vi.fn();
    const setDragStale = vi.fn();
    const unreg = registerResizeScroller(thread as unknown as HTMLElement, { rewrap, setDragStale });

    // Start dragging D1 (inspPane + sheet)
    const session = beginPaneResize(shell as unknown as HTMLElement, inspPane as unknown as HTMLElement, { forceFreeze: true });

    expect(thread.hasAttribute('data-drag-frozen')).toBe(true);
    expect(inspThread.hasAttribute('data-drag-frozen')).toBe(true);
    expect(setDragStale).toHaveBeenCalledWith(true);

    // Off-screen targets are frozen; visible and protected targets stay live
    expect(farEx.style.width).toBe('520px');
    expect(farEx.style.alignSelf).toBe('flex-start');
    expect(stickyEx.style.width).toBe('');
    expect(offRow.style.width).toBe('520px');
    expect(visRow.style.width).toBe('');
    expect(pOff.style.width).toBe('340px');
    expect(pVis.style.width).toBe('');

    // Widening pulls pOff near viewport -> IO immediately unfreezes only pOff
    ioCallback?.([{ target: pOff, isIntersecting: true }]);
    expect(pOff.style.width).toBe('');
    expect(inspThread.hasAttribute('data-drag-frozen')).toBe(false);

    // Release at a new width on thread -> drains in rAF slices, nearest first, calling rewrap()
    thread.clientWidth = 450;
    session.finish(true);
    expect(frames.length).toBeGreaterThan(0);
    while (frames.length) frames.shift()!();
    expect(rewrap).toHaveBeenCalled();
    expect(farEx.style.width).toBe('');
    expect(offRow.style.width).toBe('');
    expect(thread.hasAttribute('data-drag-frozen')).toBe(false);
    expect(setDragStale).toHaveBeenLastCalledWith(false);
    unreg();
  });

  it('releases frozen blocks synchronously without relayout when drag returns to start width or flushFrozenIn runs', () => {
    const shell = new FakeEl(makeRect(0, 800, 1400));
    const sheet = new FakeEl(makeRect(0, 800, 600), { 'data-sheet': '' });
    const thread = new FakeEl(makeRect(0, 800, 560), { 'data-thread': '' });
    const farEx = new FakeEl(makeRect(-1200, 300, 520), { 'data-exchange': '' });
    thread.append(farEx);
    sheet.append(thread);
    shell.append(sheet);

    const session = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    expect(farEx.style.width).toBe('520px');
    // Unchanged width -> immediate synchronous restore
    session.finish(false);
    expect(farEx.style.width).toBe('');
    expect(thread.hasAttribute('data-drag-frozen')).toBe(false);

    // Explicit flushFrozenIn (e.g. ChatFind) also unfreezes synchronously
    const session2 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    expect(farEx.style.width).toBe('520px');
    flushFrozenIn(thread as unknown as Element);
    expect(farEx.style.width).toBe('');
    expect(thread.hasAttribute('data-drag-frozen')).toBe(false);
    session2.finish(false);
  });

  it('delivers setDragStale(false) before unregistering a frozen scroller and forwards rewrap/reanchor', () => {
    const shell = new FakeEl(makeRect(0, 800, 1400));
    const sheet = new FakeEl(makeRect(0, 800, 600), { 'data-sheet': '' });
    const thread = new FakeEl(makeRect(0, 800, 560), { 'data-thread': '' });
    const farEx = new FakeEl(makeRect(-1200, 300, 520), { 'data-exchange': '' });
    thread.append(farEx);
    sheet.append(thread);
    shell.append(sheet);

    const staleHistory: boolean[] = [];
    const rewrap = vi.fn();
    const reanchor = vi.fn();
    const unreg = registerResizeScroller(thread as unknown as HTMLElement, {
      rewrap,
      setDragStale: v => staleHistory.push(v),
      reanchor,
    });

    const session = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    expect(staleHistory).toEqual([true]);

    notifyScrollerRewrap([farEx as unknown as Element]);
    reanchorScrollers([farEx as unknown as Element]);
    expect(rewrap).toHaveBeenCalledTimes(1);
    expect(reanchor).toHaveBeenCalledTimes(1);

    // Unregistering while frozen must flush and notify setDragStale(false) on the old follow object.
    unreg();
    expect(farEx.style.width).toBe('');
    expect(thread.hasAttribute('data-drag-frozen')).toBe(false);
    expect(staleHistory).toEqual([true, false]);
    session.finish(false);
  });

  it('hides off-screen <pre> descendants, drills into partially-visible SCM blocks, and notifies drain end', () => {
    const shell = new FakeEl(makeRect(0, 800, 1400));
    const sheet = new FakeEl(makeRect(0, 800, 600), { 'data-sheet': '' });
    const thread = new FakeEl(makeRect(0, 800, 560), { 'data-thread': '' });
    const farEx = new FakeEl(makeRect(-1200, 300, 520), { 'data-exchange': '' });
    const farPre = new FakeEl(makeRect(-1180, 200, 500), {}, [], 'PRE');
    farEx.append(farPre);
    thread.append(farEx);
    sheet.append(thread);

    const toolPane = new FakeEl(makeRect(0, 800, 420), { 'data-tool-panel-wrap': '' });
    const scmScroll = new FakeEl(makeRect(0, 400, 400), { 'data-scm-scroll': '' });
    scmScroll.clientWidth = 400;
    const partialBlock = new FakeEl(makeRect(0, 600, 400), {}, ['tree-block']);
    const visScmRow = new FakeEl(makeRect(20, 24, 400));
    const offScmRow = new FakeEl(makeRect(450, 24, 400));
    partialBlock.append(visScmRow, offScmRow);
    scmScroll.append(partialBlock);
    toolPane.append(scmScroll);
    shell.append(sheet, toolPane);

    const frames: (() => void)[] = [];
    vi.stubGlobal('requestAnimationFrame', (cb: () => void) => { frames.push(cb); return frames.length; });
    vi.stubGlobal('cancelAnimationFrame', () => {});
    const drained = vi.fn();
    const unsubDrain = onPaneDrainEnd(drained);

    const session = beginPaneResize(shell as unknown as HTMLElement, toolPane as unknown as HTMLElement, { forceFreeze: true });
    expect(farPre.style.visibility).toBe('hidden');
    expect(visScmRow.style.width).toBe('');
    expect(offScmRow.style.width).toBe('400px');
    expect(isPaneDraining()).toBe(false);

    session.finish(true);
    expect(isPaneDraining()).toBe(true);
    expect(drained).not.toHaveBeenCalled();

    while (frames.length) frames.shift()!();
    expect(isPaneDraining()).toBe(false);
    expect(farPre.style.visibility).toBe('');
    expect(offScmRow.style.width).toBe('');
    expect(drained).toHaveBeenCalledTimes(1);
    unsubDrain();
  });

  it('prevents nested freezes and never leaves <pre> hidden across overlapping drags after scrolling', () => {
    const shell = new FakeEl(makeRect(0, 800, 1400));
    const sheet = new FakeEl(makeRect(0, 800, 600), { 'data-sheet': '' });
    const thread = new FakeEl(makeRect(0, 800, 560), { 'data-thread': '' });
    const ex = new FakeEl(makeRect(-100, 2600, 520), { 'data-exchange': '' });
    const chunk = new FakeEl(makeRect(-100, 2600, 520), { 'data-chunk': 'z' }, ['process-content']);
    const visRow = new FakeEl(makeRect(100, 120, 520));
    const visPre = new FakeEl(makeRect(110, 80, 500), {}, [], 'PRE');
    visRow.append(visPre);
    const offRow = new FakeEl(makeRect(1400, 120, 520));
    const offPre = new FakeEl(makeRect(1410, 80, 500), {}, [], 'PRE');
    offRow.append(offPre);
    chunk.append(visRow, offRow);
    ex.append(chunk);
    thread.append(ex);
    sheet.append(thread);
    shell.append(sheet);

    const frames: (() => void)[] = [];
    vi.stubGlobal('requestAnimationFrame', (cb: () => void) => { frames.push(cb); return frames.length; });
    vi.stubGlobal('cancelAnimationFrame', () => {});

    // Drag 1: exchange overlaps viewport -> only offRow is frozen and its <pre> is hidden.
    const s1 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    expect(ex.style.width).toBe('');
    expect(offRow.style.width).toBe('520px');
    expect(offPre.style.visibility).toBe('hidden');
    expect(visRow.style.width).toBe('');
    expect(visPre.style.visibility).toBe('');

    thread.clientWidth = 480;
    s1.finish(true);
    expect(isPaneDraining()).toBe(true);

    // Before drain finishes, user scrolls far away so the entire exchange is now off-screen, then starts Drag 2.
    ex.rect = makeRect(-3000, 2600, 520);
    chunk.rect = makeRect(-3000, 2600, 520);
    visRow.rect = makeRect(-2800, 120, 520);
    visPre.rect = makeRect(-2790, 80, 500);
    offRow.rect = makeRect(-1500, 120, 520);
    offPre.rect = makeRect(-1490, 80, 500);

    const s2 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    // Ancestors of already-frozen offRow must not be nested-frozen; only newly off-screen sibling visRow freezes.
    expect(ex.style.width).toBe('');
    expect(chunk.style.width).toBe('');
    expect(offRow.style.width).toBe('520px');
    expect(visRow.style.width).toBe('520px');
    expect(offPre.style.visibility).toBe('hidden');
    expect(visPre.style.visibility).toBe('hidden');

    thread.clientWidth = 420;
    s2.finish(true);
    while (frames.length) frames.shift()!();

    expect(isPaneDraining()).toBe(false);
    expect(ex.style.width).toBe('');
    expect(offRow.style.width).toBe('');
    expect(visRow.style.width).toBe('');
    expect(offPre.style.visibility).toBe('');
    expect(visPre.style.visibility).toBe('');
  });

  it('restores all hidden <pre> elements synchronously on same-width cancel and notifies onPaneDrainEnd once', () => {
    const shell = new FakeEl(makeRect(0, 800, 1400));
    const sheet = new FakeEl(makeRect(0, 800, 600), { 'data-sheet': '' });
    const thread = new FakeEl(makeRect(0, 800, 560), { 'data-thread': '' });
    const ex = new FakeEl(makeRect(1400, 4000, 520), { 'data-exchange': '' });
    const pres: FakeEl[] = [];
    for (let i = 0; i < 60; i++) {
      const pre = new FakeEl(makeRect(1410 + i * 60, 50, 500), {}, [], 'PRE');
      ex.append(pre);
      pres.push(pre);
    }
    thread.append(ex);
    sheet.append(thread);
    shell.append(sheet);

    const frames: (() => void)[] = [];
    vi.stubGlobal('requestAnimationFrame', (cb: () => void) => { frames.push(cb); return frames.length; });
    vi.stubGlobal('cancelAnimationFrame', () => {});
    const drained = vi.fn();
    const unsub = onPaneDrainEnd(drained);

    // Same-width release with frozen entries & 60 hidden <pre>s: restores synchronously and notifies once.
    const s1 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    expect(pres.every(p => p.style.visibility === 'hidden')).toBe(true);
    s1.finish(false);
    expect(isPaneDraining()).toBe(false);
    expect(ex.style.width).toBe('');
    expect(pres.every(p => p.style.visibility === '')).toBe(true);
    expect(drained).toHaveBeenCalledTimes(1);

    // Same-width release with zero <pre> elements frozen: also notifies exactly once.
    const emptyEx = new FakeEl(makeRect(1400, 200, 520), { 'data-exchange': '' });
    thread.children = [emptyEx];
    emptyEx.parentElement = thread;
    const s2 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    s2.finish(false);
    expect(drained).toHaveBeenCalledTimes(2);

    // Drag with no frozen entries at all (forceFreeze: false): also notifies once.
    const s3 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: false });
    s3.finish(false);
    expect(drained).toHaveBeenCalledTimes(3);
    unsub();
  });

  it('unfreezes previously frozen rows that scrolled back into view before an overlapping drag', () => {
    const shell = new FakeEl(makeRect(0, 800, 1400));
    const sheet = new FakeEl(makeRect(0, 800, 600), { 'data-sheet': '' });
    const thread = new FakeEl(makeRect(0, 800, 560), { 'data-thread': '' });
    const ex = new FakeEl(makeRect(-100, 2600, 520), { 'data-exchange': '' });
    const chunk = new FakeEl(makeRect(-100, 2600, 520), { 'data-chunk': 'z' }, ['process-content']);
    const row = new FakeEl(makeRect(1400, 120, 520));
    const pre = new FakeEl(makeRect(1410, 80, 500), {}, [], 'PRE');
    row.append(pre);
    chunk.append(row);
    ex.append(chunk);
    thread.append(ex);
    sheet.append(thread);
    shell.append(sheet);

    const frames: (() => void)[] = [];
    vi.stubGlobal('requestAnimationFrame', (cb: () => void) => { frames.push(cb); return frames.length; });
    vi.stubGlobal('cancelAnimationFrame', () => {});

    const s1 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    expect(row.style.width).toBe('520px');
    expect(pre.style.visibility).toBe('hidden');
    thread.clientWidth = 480;
    s1.finish(true);

    // Row scrolls into viewport before drain finishes, and user starts Drag 2 immediately.
    row.rect = makeRect(200, 120, 520);
    pre.rect = makeRect(210, 80, 500);
    const s2 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    expect(row.style.width).toBe('');
    expect(pre.style.visibility).toBe('');
    expect(thread.hasAttribute('data-drag-frozen')).toBe(false);
    s2.finish(false);
  });

  it('uses startWidths on cancel without reading clientWidth while keeping older overlapping entries in rAF drain', () => {
    const shell = new FakeEl(makeRect(0, 800, 1400));
    const sheet = new FakeEl(makeRect(0, 800, 600), { 'data-sheet': '' });
    const thread = new FakeEl(makeRect(0, 800, 560), { 'data-thread': '' });
    const ex = new FakeEl(makeRect(-100, 2600, 520), { 'data-exchange': '' });
    const chunk = new FakeEl(makeRect(-100, 2600, 520), { 'data-chunk': 'z' }, ['process-content']);
    const row1 = new FakeEl(makeRect(1400, 120, 520));
    const pre1 = new FakeEl(makeRect(1410, 80, 500), {}, [], 'PRE');
    row1.append(pre1);
    const row2 = new FakeEl(makeRect(100, 120, 520));
    const pre2 = new FakeEl(makeRect(110, 80, 500), {}, [], 'PRE');
    row2.append(pre2);
    chunk.append(row1, row2);
    ex.append(chunk);
    thread.append(ex);
    sheet.append(thread);
    shell.append(sheet);

    let widthReads = 0;
    let currentW = 560;
    Object.defineProperty(thread, 'clientWidth', {
      get: () => { widthReads++; return currentW; },
      set: (v: number) => { currentW = v; },
      configurable: true,
    });

    const frames: (() => void)[] = [];
    vi.stubGlobal('requestAnimationFrame', (cb: () => void) => { frames.push(cb); return frames.length; });
    vi.stubGlobal('cancelAnimationFrame', () => {});

    // Drag 1 freezes row1 at 560px, commits 480px.
    const s1 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    currentW = 480;
    s1.finish(true);
    expect(isPaneDraining()).toBe(true);

    // Before drain finishes, row2 scrolls off-screen and Drag 2 starts at 480px then cancels back to 480px.
    row2.rect = makeRect(-500, 120, 460);
    pre2.rect = makeRect(-490, 80, 440);
    const s2 = beginPaneResize(shell as unknown as HTMLElement, sheet as unknown as HTMLElement, { forceFreeze: true });
    expect(row2.style.width).toBe('460px');
    expect(pre2.style.visibility).toBe('hidden');

    const readsBeforeCancel = widthReads;
    s2.finish(false);
    // Cancel must not synchronously read clientWidth after pointercancel width writes.
    expect(widthReads).toBe(readsBeforeCancel);
    // row2 (frozen at 480px) restores immediately; row1 (frozen at 560px) remains stale and drains via rAF.
    expect(row2.style.width).toBe('');
    expect(pre2.style.visibility).toBe('');
    expect(row1.style.width).toBe('520px');
    expect(isPaneDraining()).toBe(true);

    while (frames.length) frames.shift()!();
    expect(row1.style.width).toBe('');
    expect(pre1.style.visibility).toBe('');
    expect(isPaneDraining()).toBe(false);
  });
});
