import { afterEach, describe, expect, it } from 'vitest';
import { hasPinnedDom, selectionSpans } from '../chat/exchangeRecycle';

interface FakeNode {
  parentElement: FakeElement | null;
}

interface FakeElement extends FakeNode {
  attrs: Map<string, string>;
  children: FakeElement[];
  selectors: Set<string>;
  getAttribute: (name: string) => string | null;
  closest: (selector: string) => FakeElement | null;
  contains: (node: unknown) => boolean;
  querySelector: (selector: string) => FakeElement | null;
  querySelectorAll: (selector: string) => FakeElement[];
}

function makeEl(attrs: Record<string, string> = {}, selectors: string[] = []): FakeElement {
  const el: FakeElement = {
    parentElement: null,
    attrs: new Map(Object.entries(attrs)),
    children: [],
    selectors: new Set(selectors),
    getAttribute(name) { return this.attrs.get(name) ?? null; },
    closest(selector) {
      const m = /^\[([^\]]+)\]$/.exec(selector);
      for (let cur: FakeElement | null = this; cur; cur = cur.parentElement) {
        if (m && cur.attrs.has(m[1]!)) return cur;
        if (cur.selectors.has(selector)) return cur;
      }
      return null;
    },
    contains(node) {
      for (let cur = node as FakeNode | null; cur; cur = cur.parentElement) {
        if (cur === this) return true;
      }
      return false;
    },
    querySelector(selector) {
      const wanted = selector.split(',').map(s => s.trim());
      const walk = (node: FakeElement): FakeElement | null => {
        for (const child of node.children) {
          if (wanted.some(s => child.selectors.has(s))) return child;
          const hit = walk(child);
          if (hit) return hit;
        }
        return null;
      };
      return walk(this);
    },
    querySelectorAll(selector) {
      const m = /^\[([^\]]+)\]$/.exec(selector);
      const out: FakeElement[] = [];
      const walk = (node: FakeElement) => {
        for (const child of node.children) {
          if ((m && child.attrs.has(m[1]!)) || child.selectors.has(selector)) out.push(child);
          walk(child);
        }
      };
      walk(this);
      return out;
    },
  };
  return el;
}

function append(parent: FakeElement, child: FakeElement) {
  child.parentElement = parent;
  parent.children.push(child);
}

const origWindow = globalThis.window;
const origDocument = globalThis.document;

afterEach(() => {
  if (origWindow === undefined) delete (globalThis as { window?: unknown }).window;
  else (globalThis as { window?: unknown }).window = origWindow;
  if (origDocument === undefined) delete (globalThis as { document?: unknown }).document;
  else (globalThis as { document?: unknown }).document = origDocument;
});

describe('selectionSpans', () => {
  it('marks both endpoints and every sibling between them for cross-block selections', () => {
    const root = makeEl();
    const items = [0, 2, 4, 6].map(k => {
      const el = makeEl({ 'data-exchange-start': String(k) });
      append(root, el);
      return el;
    });
    const text0: FakeNode = { parentElement: items[0]! };
    const text6: FakeNode = { parentElement: items[3]! };
    (globalThis as { window?: unknown }).window = {
      getSelection: () => ({
        isCollapsed: false,
        rangeCount: 1,
        getRangeAt: () => ({
          commonAncestorContainer: root,
          startContainer: text0,
          endContainer: text6,
          intersectsNode: () => true,
        }),
      }),
    };
    expect([...selectionSpans(root as unknown as HTMLElement, 'data-exchange-start')]).toEqual(['0', '2', '4', '6']);
  });

  it('handles container-anchored selections via intersectsNode and ignores collapsed selections', () => {
    const root = makeEl();
    const c1 = makeEl({ 'data-chunk': 'c1' });
    const c2 = makeEl({ 'data-chunk': 'c2' });
    const c3 = makeEl({ 'data-chunk': 'c3' });
    append(root, c1);
    append(root, c2);
    append(root, c3);
    (globalThis as { window?: unknown }).window = {
      getSelection: () => ({
        isCollapsed: false,
        rangeCount: 1,
        getRangeAt: () => ({
          commonAncestorContainer: root,
          startContainer: root,
          endContainer: c2,
          intersectsNode: (node: unknown) => node === root || node === c1 || node === c2,
        }),
      }),
    };
    expect([...selectionSpans(root as unknown as HTMLElement, 'data-chunk')]).toEqual(['c1', 'c2']);

    (globalThis as { window?: unknown }).window = {
      getSelection: () => ({ isCollapsed: true, rangeCount: 1, getRangeAt: () => { throw new Error('unused'); } }),
    };
    expect(selectionSpans(root as unknown as HTMLElement, 'data-chunk').size).toBe(0);
  });
});

describe('hasPinnedDom', () => {
  it('pins elements with focus, interactive media/cards, or extra selectors like expanded folds', () => {
    const clean = makeEl();
    const withTextarea = makeEl();
    append(withTextarea, makeEl({}, ['textarea']));
    const withExpanded = makeEl();
    append(withExpanded, makeEl({}, ['[aria-expanded="true"]']));
    const focusedChild = makeEl();
    const withFocus = makeEl();
    append(withFocus, focusedChild);

    (globalThis as { document?: unknown }).document = { activeElement: null };
    expect(hasPinnedDom(clean as unknown as HTMLElement)).toBe(false);
    expect(hasPinnedDom(withTextarea as unknown as HTMLElement)).toBe(true);
    expect(hasPinnedDom(withExpanded as unknown as HTMLElement)).toBe(false);
    expect(hasPinnedDom(withExpanded as unknown as HTMLElement, '[aria-expanded="true"]')).toBe(true);

    (globalThis as { document?: unknown }).document = { activeElement: focusedChild };
    expect(hasPinnedDom(withFocus as unknown as HTMLElement)).toBe(true);
  });
});
