import { expect, it } from 'vitest';
import { compactReview } from '../panel/FileViewer';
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
