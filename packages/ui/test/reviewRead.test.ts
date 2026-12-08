import { afterEach, expect, it, vi } from 'vitest';
import { compactReview } from '../panel/ReviewView';
import { elementHasFocusOrSelection, initialChunkIndices } from '../markdown/CodeBlock';
import { lastRead, sameRead, type DirListing } from '../panel/api';

it('merges touching context, keeps line numbers, and counts complete hunks even across the cap', () => {
  const text = Array.from({ length: 24 }, (_, i) => i === 1 ? '\uFEFF二' : String(i + 1)).join('\r\n') + '\r\n';
  const hunks = [{ at: 2, add: 1, del: ['old'] }, { at: 9, add: 1 }, { at: 25, add: 0, del: ['end'] }];
  const full = compactReview({ text, hunks });
  expect(full.lines.filter(l => l.kind === 'hunk').map(h => h.text)).toEqual(['@@ -1,11 +1,12 @@', '@@ -21,4 +22,3 @@']);
  expect(full.lines.slice(1, 4)).toEqual([
    { kind: 'ctx', oldLine: 1, newLine: 1, text: ' 1' }, { kind: 'del', oldLine: 2, text: '-old' },
    { kind: 'add', newLine: 2, text: '+\uFEFF二' },
  ]);
  for (const cap of [0, 1, 7, 15, 20]) {
    const { lines, rest } = compactReview({ text, hunks }, cap);
    expect(lines).toEqual(full.lines.slice(0, cap));
    expect(rest).toBe(full.lines.length - lines.length);
  }
});

it('counts a long deletion without visiting hidden text and handles a whole-file addition', () => {
  const del = Array<string>(40_000).fill('');
  Object.defineProperty(del, 500, { get() { throw new Error('hidden line read'); } });
  const read = compactReview({ text: '', hunks: [{ at: 1, add: 0, del }] });
  expect(read.lines).toHaveLength(400);
  expect(read.rest).toBe(39601);
  expect(read.lines[0]?.text).toBe('@@ -1,40000 +1,0 @@');
  expect(compactReview({ text: 'a\n\n', hunks: [{ at: 1, add: 2 }] }).lines.map(l => l.text)).toEqual(['@@ -1,0 +1,2 @@', '+a', '+']);
  expect(compactReview({ hunks: [], error: 'binary' })).toEqual({ lines: [], rest: 0, error: 'binary' });
});

it('compares host reads structurally and keeps recently used project roots and folder listings', () => {
  expect(sameRead({ a: [1], b: {} }, { b: {}, a: [1] })).toBe(true);
  expect(sameRead({ x: undefined }, { y: undefined })).toBe(false);
  expect(sameRead({ a: [1, 2] }, { a: [2, 1] })).toBe(false);
  const listing: DirListing = { entries: [] };
  const dirs = lastRead.dirs;
  dirs.clear();
  for (let i = 0; i < 8; i++) dirs.set(String(i), { '': listing });
  dirs.get('0');
  dirs.set('8', { '': listing });
  expect(dirs.has('1')).toBe(false);
  for (let i = 0; i < 140; i++) dirs.set('0', { ...dirs.get('0'), ['d' + i]: listing });
  expect(Object.keys(dirs.get('0')!)).toHaveLength(128);
  expect(dirs.get('0')?.['']).toBe(listing);
  expect(dirs.get('0')?.d139).toBe(listing);
  expect(dirs.get('0')?.d0).toBeUndefined();
});

afterEach(() => { vi.unstubAllGlobals(); });

it('picks initial diff chunk indices from the viewport approach anchor (top, middle, bottom)', () => {
  expect(initialChunkIndices(10, 0)).toEqual([0, 1]);
  expect(initialChunkIndices(10, 1)).toEqual([8, 9]);
  expect(initialChunkIndices(10, 0.5)).toEqual([4, 5]);
  expect(initialChunkIndices(10, -0.5)).toEqual([0, 1]);
  expect(initialChunkIndices(10, 2)).toEqual([8, 9]);
  expect(initialChunkIndices(2, 1)).toEqual([0, 1]);
  expect(initialChunkIndices(1, 1)).toEqual([0, 0]);
});

it('skips getSelection() during idle scroll and tracks active selections via selectionchange', () => {
  const listeners = new Map<string, () => void>();
  const body = {};
  const docEl = {};
  let activeEl: unknown = body;
  let selection: { rangeCount: number; isCollapsed: boolean; getRangeAt: () => { intersectsNode: (n: unknown) => boolean } } = {
    rangeCount: 0,
    isCollapsed: true,
    getRangeAt: () => ({ intersectsNode: () => false }),
  };
  let getSelectionCalls = 0;
  vi.stubGlobal('document', {
    body,
    documentElement: docEl,
    get activeElement() { return activeEl; },
    addEventListener: (type: string, fn: () => void) => { listeners.set(type, fn); },
  });
  vi.stubGlobal('getSelection', () => { getSelectionCalls++; return selection; });

  const target = { contains: (node: unknown) => node === child } as unknown as Element;
  const child = {};

  // First call attaches selectionchange listener (1 initial read); subsequent scroll exits make 0 getSelection calls
  expect(elementHasFocusOrSelection(target)).toBe(false);
  const afterAttach = getSelectionCalls;
  for (let i = 0; i < 20; i++) expect(elementHasFocusOrSelection(target)).toBe(false);
  expect(getSelectionCalls).toBe(afterAttach);

  // Focusing a descendant inside target keeps it mounted without querying getSelection()
  activeEl = child;
  expect(elementHasFocusOrSelection(target)).toBe(true);
  expect(getSelectionCalls).toBe(afterAttach);
  activeEl = body;

  // Non-collapsed selection arriving via selectionchange triggers intersectsNode check
  selection = { rangeCount: 1, isCollapsed: false, getRangeAt: () => ({ intersectsNode: n => n === target }) };
  listeners.get('selectionchange')?.();
  expect(elementHasFocusOrSelection(target)).toBe(true);

  // Clearing selection returns to zero-call fast path
  selection = { rangeCount: 0, isCollapsed: true, getRangeAt: () => ({ intersectsNode: () => false }) };
  listeners.get('selectionchange')?.();
  const afterClear = getSelectionCalls;
  for (let i = 0; i < 10; i++) expect(elementHasFocusOrSelection(target)).toBe(false);
  expect(getSelectionCalls).toBe(afterClear);
});
