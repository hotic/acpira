// @vitest-environment happy-dom
import { act, createElement, useLayoutEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import { attachmentLabel } from '@acpira/shared/attachments';
import type { Turn, ViewEarlier } from '@acpira/shared/transcript';
import { findExcerptRange, useLinkJump, type SessionLinkTarget } from '../chat/linkJump';
import { pastedSessions } from '../chat/pageDrag';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe('findExcerptRange', () => {
  it('matches across inline formatting, code spans and block boundaries while skipping action rows', () => {
    const root = document.createElement('div');
    root.innerHTML = [
      '<p>Hello <strong>bold</strong> and <code>inline_code()</code> world.</p>',
      '<p>Second paragraph ends with target phrase.</p>',
      '<div data-turn-actions><button>Copy link</button></div>',
      '<div inert><p>Hidden folded text</p></div>',
    ].join('');
    document.body.appendChild(root);
    try {
      const inline = findExcerptRange([root], 'Hello bold and inline_code()');
      expect(inline?.toString()).toBe('Hello bold and inline_code()');

      const spanned = findExcerptRange([root], 'Hello bold', 'target phrase');
      expect(spanned?.toString()).toBe('Hello bold and inline_code() world.Second paragraph ends with target phrase');

      // Case-insensitive match
      const ci = findExcerptRange([root], 'SECOND PARAGRAPH');
      expect(ci?.toString()).toBe('Second paragraph');

      // Action row and inert folds are skipped
      expect(findExcerptRange([root], 'Copy link')).toBeUndefined();
      expect(findExcerptRange([root], 'Hidden folded text')).toBeUndefined();
    } finally {
      root.remove();
    }
  });
});

describe('session turn links in composer paste and chips', () => {
  it('stages an unlisted floor without a title provider and leaves mixed prose untouched', () => {
    const link = 'cursor://hotic.acpira/session/s1?turn=1';
    expect(pastedSessions(link)).toEqual([{ kind: 'file', uri: 'acpira://session/s1?turn=1', name: 's1' }]);
    expect(pastedSessions(`${link} see above`)).toBeUndefined();
    expect(pastedSessions('https://example.com/session/s1')).toBeUndefined();
  });

  it('preserves turn and excerpt locators on paste and deduplicates distinct turns separately', () => {
    const titles = new Map([['s1', 'Fix parser']]);
    const drafts = pastedSessions(
      'vscode://hotic.acpira/session/s1?turn=5&text=hello%20world acpira://session/s1?turn=5-7 acpira://session/s1?turn=5&text=hello%20world',
      id => titles.get(id),
    );
    expect(drafts).toEqual([
      { kind: 'file', uri: 'acpira://session/s1?turn=5&t64=aGVsbG8gd29ybGQ', name: 'Fix parser' },
      { kind: 'file', uri: 'acpira://session/s1?turn=5-7', name: 'Fix parser' },
    ]);
    expect(attachmentLabel(drafts![0]!)).toBe('Fix parser (#5)');
    expect(attachmentLabel(drafts![1]!)).toBe('Fix parser (#5-7)');
    expect(attachmentLabel({ kind: 'file', uri: 'acpira://session/s1', name: 'Fix parser' })).toBe('Fix parser');
  });
});

describe('useLinkJump', () => {
  const userTurn: Turn = { role: 'user', text: 'q' };
  const agentTurn: Turn = { role: 'agent', blocks: [{ type: 'text', markdown: 'a' }] };

  function mountJump(props: {
    target?: SessionLinkTarget;
    turns?: Turn[];
    earlier?: ViewEarlier;
    active?: boolean;
    onLoadEarlier?: (id: string) => boolean;
    html: string;
    setupDom?: (thread: HTMLElement, body: HTMLElement) => void;
  }) {
    const host = document.createElement('div');
    document.body.appendChild(host);
    const root = createRoot(host);
    const scrollBy = vi.fn();
    const releaseFollow = vi.fn();
    let threadEl: HTMLDivElement | null = null;
    let bodyEl: HTMLDivElement | null = null;
    let setupRan = false;
    function Harness(p: typeof props) {
      const threadRef = useRef<HTMLDivElement>(null);
      const bodyRef = useRef<HTMLDivElement>(null);
      useLinkJump(threadRef, bodyRef, {
        session: 's1',
        target: p.target,
        active: p.active ?? true,
        turns: p.turns ?? [userTurn, agentTurn],
        earlier: p.earlier,
        starts: [(p.earlier?.turns ?? 0)],
        windowStart: 0,
        recycled: new Map(),
        revealExchange: () => {},
        releaseFollow,
        onLoadEarlier: p.onLoadEarlier,
      });
      return createElement('div', {
        ref: (el: HTMLDivElement | null) => {
          (threadRef as { current: HTMLDivElement | null }).current = el;
          threadEl = el;
          if (el) {
            Object.defineProperty(el, 'clientHeight', { configurable: true, value: 600 });
            el.scrollBy = scrollBy as unknown as typeof el.scrollBy;
            el.getBoundingClientRect = () => ({ top: 0, bottom: 600, left: 0, right: 800, width: 800, height: 600, x: 0, y: 0, toJSON() {} });
            if (bodyEl && !setupRan) { setupRan = true; p.setupDom?.(el, bodyEl); }
          }
        },
      }, createElement('div', {
        ref: (el: HTMLDivElement | null) => {
          (bodyRef as { current: HTMLDivElement | null }).current = el;
          bodyEl = el;
          if (el && !el.innerHTML) el.innerHTML = p.html;
          if (el && threadEl && !setupRan) { setupRan = true; p.setupDom?.(threadEl, el); }
        },
      }));
    }
    const render = (next: typeof props) => act(() => { root.render(createElement(Harness, next)); });
    render(props);
    return {
      render,
      scrollBy,
      releaseFollow,
      get thread() { return threadEl!; },
      get body() { return bodyEl!; },
      dispose: () => { act(() => root.unmount()); host.remove(); },
    };
  }

  it('never highlights a wrong turn when target round is unloaded and onLoadEarlier is absent', () => {
    const h = mountJump({
      target: { sessionId: 's1', seq: 1, locator: { turn: 1 } },
      turns: [userTurn, agentTurn],
      earlier: { turns: 40, blocks: 0 },
      onLoadEarlier: undefined,
      html: '<section data-exchange data-exchange-start="40"><div data-turn="40">wrong</div></section>',
    });
    try {
      expect(h.body.querySelector('[data-link-target]')).toBeNull();
      expect(h.scrollBy).not.toHaveBeenCalled();
    } finally {
      h.dispose();
    }
  });

  it('keeps the fresh highlight active across consecutive jumps to the same floor or excerpt', () => {
    const registry = new Map<string, unknown>();
    const prevCss = globalThis.CSS;
    const prevHighlight = (globalThis as { Highlight?: unknown }).Highlight;
    Object.defineProperty(globalThis, 'CSS', { configurable: true, value: { highlights: registry } });
    (globalThis as { Highlight?: unknown }).Highlight = class { constructor(public readonly range: Range) {} };
    const h = mountJump({
      target: { sessionId: 's1', seq: 1, locator: { turn: 1, text: 'target words' } },
      html: '<section data-exchange data-exchange-start="0"><div data-turn="0"><p>some target words here</p></div></section>',
    });
    try {
      expect(registry.has('acpira-link-target')).toBe(true);
      h.render({
        target: { sessionId: 's1', seq: 2, locator: { turn: 1, text: 'target words' } },
        html: '<section data-exchange data-exchange-start="0"><div data-turn="0"><p>some target words here</p></div></section>',
      });
      expect(registry.has('acpira-link-target')).toBe(true);
      // Consecutive floor jumps keep data-link-target set
      h.render({
        target: { sessionId: 's1', seq: 3, locator: { turn: 1 } },
        html: '<section data-exchange data-exchange-start="0"><div data-turn="0"><p>some target words here</p></div></section>',
      });
      h.render({
        target: { sessionId: 's1', seq: 4, locator: { turn: 1 } },
        html: '<section data-exchange data-exchange-start="0"><div data-turn="0"><p>some target words here</p></div></section>',
      });
      expect(h.body.querySelector('[data-turn="0"]')?.hasAttribute('data-link-target')).toBe(true);
    } finally {
      h.dispose();
      Object.defineProperty(globalThis, 'CSS', { configurable: true, value: prevCss });
      (globalThis as { Highlight?: unknown }).Highlight = prevHighlight;
    }
  });

  it('uses sticky prompt height instead of off-screen bottom when scrolling downward to an excerpt', () => {
    const h = mountJump({
      target: { sessionId: 's1', seq: 1, locator: { turn: 1 } },
      html: '<section data-exchange data-exchange-start="0"><div data-sticky-prompt>prompt</div><div data-turn="0"><p>reply</p></div></section>',
      setupDom: (_thread, body) => {
        const sticky = body.querySelector<HTMLElement>('[data-sticky-prompt]')!;
        sticky.getBoundingClientRect = () => ({ top: 3052, bottom: 3100, left: 0, right: 800, width: 800, height: 48, x: 0, y: 3052, toJSON() {} });
        const ex = body.querySelector<HTMLElement>('[data-exchange]')!;
        ex.getBoundingClientRect = () => ({ top: 3200, bottom: 3400, left: 0, right: 800, width: 800, height: 200, x: 0, y: 3200, toJSON() {} });
        const turn = body.querySelector<HTMLElement>('[data-turn="0"]')!;
        turn.getBoundingClientRect = () => ({ top: 3200, bottom: 3400, left: 0, right: 800, width: 800, height: 200, x: 0, y: 3200, toJSON() {} });
      },
    });
    try {
      expect(h.scrollBy).toHaveBeenCalledTimes(1);
      const arg = h.scrollBy.mock.calls[0]![0] as { top: number };
      // Target at y=3200 with viewport 600 and 48px sticky prompt must scroll ~3130px (not ~933px)
      expect(arg.top).toBeGreaterThan(3000);
      expect(arg.top).toBeLessThan(3200);
    } finally {
      h.dispose();
    }
  });

  it('expands sliced static markdown mounted by a child layout effect on the first jump', async () => {
    const registry = new Map<string, unknown>();
    const prevCss = globalThis.CSS;
    const prevHighlight = (globalThis as { Highlight?: unknown }).Highlight;
    Object.defineProperty(globalThis, 'CSS', { configurable: true, value: { highlights: registry } });
    (globalThis as { Highlight?: unknown }).Highlight = class { constructor(public readonly range: Range) {} };
    const host = document.createElement('div');
    document.body.appendChild(host);
    const root = createRoot(host);
    function ChildSliced() {
      const [expanded, setExpanded] = useState(false);
      const ref = useRef<HTMLDivElement>(null);
      useLayoutEffect(() => {
        const el = ref.current;
        if (expanded || !el) return;
        const onExpand = () => setExpanded(true);
        el.addEventListener('acpira:mount-all', onExpand);
        return () => el.removeEventListener('acpira:mount-all', onExpand);
      }, [expanded]);
      return createElement('div', { ref, 'data-static-more': expanded ? undefined : '' },
        expanded ? [createElement('p', { key: 'a' }, 'early section heading'), createElement('p', { key: 'b' }, 'tail only')]
          : createElement('p', null, 'tail only'));
    }
    function Parent() {
      const threadRef = useRef<HTMLDivElement>(null);
      const bodyRef = useRef<HTMLDivElement>(null);
      useLinkJump(threadRef, bodyRef, {
        session: 's1',
        target: { sessionId: 's1', seq: 1, locator: { turn: 1, text: 'early section heading' } },
        turns: [userTurn, agentTurn],
        starts: [0],
        windowStart: 0,
        recycled: new Map(),
        revealExchange: () => {},
        releaseFollow: () => {},
      });
      return createElement('div', {
        ref: (el: HTMLDivElement | null) => {
          (threadRef as { current: HTMLDivElement | null }).current = el;
          if (el) {
            Object.defineProperty(el, 'clientHeight', { configurable: true, value: 600 });
            el.scrollBy = vi.fn() as unknown as typeof el.scrollBy;
            el.getBoundingClientRect = () => ({ top: 0, bottom: 600, left: 0, right: 800, width: 800, height: 600, x: 0, y: 0, toJSON() {} });
          }
        },
      }, createElement('div', { ref: bodyRef },
        createElement('section', { 'data-exchange': '', 'data-exchange-start': '0' },
          createElement('div', { 'data-turn': '1' }, createElement(ChildSliced)))));
    }
    try {
      act(() => { root.render(createElement(Parent)); });
      await act(async () => { await Promise.resolve(); });
      expect(registry.has('acpira-link-target')).toBe(true);
      expect(host.querySelector('[data-link-target]')).toBeNull();
    } finally {
      act(() => root.unmount());
      host.remove();
      Object.defineProperty(globalThis, 'CSS', { configurable: true, value: prevCss });
      (globalThis as { Highlight?: unknown }).Highlight = prevHighlight;
    }
  });

  it('searches past 24 auto-continued turns in a round when matching an excerpt', () => {
    const registry = new Map<string, unknown>();
    const prevCss = globalThis.CSS;
    const prevHighlight = (globalThis as { Highlight?: unknown }).Highlight;
    Object.defineProperty(globalThis, 'CSS', { configurable: true, value: { highlights: registry } });
    (globalThis as { Highlight?: unknown }).Highlight = class { constructor(public readonly range: Range) {} };
    const manyTurns: Turn[] = [userTurn];
    for (let i = 1; i <= 25; i++) {
      manyTurns.push(i % 2 === 1 ? agentTurn : { role: 'user', text: 'continue', auto: true });
    }
    const html = '<section data-exchange data-exchange-start="0">'
      + manyTurns.map((_, i) => `<div data-turn="${i}"><p>${i === 25 ? 'needle in turn 26' : `item ${i}`}</p></div>`).join('')
      + '</section>';
    const h = mountJump({
      target: { sessionId: 's1', seq: 1, locator: { turn: 1, text: 'needle in turn 26' } },
      turns: manyTurns,
      html,
    });
    try {
      expect(registry.has('acpira-link-target')).toBe(true);
      expect(h.body.querySelector('[data-link-target]')).toBeNull();
    } finally {
      h.dispose();
      Object.defineProperty(globalThis, 'CSS', { configurable: true, value: prevCss });
      (globalThis as { Highlight?: unknown }).Highlight = prevHighlight;
    }
  });
});
