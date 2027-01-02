import { describe, expect, it } from 'vitest';
import {
  atomicArrowMove,
  atomicDeletePlan,
  atomicPlainInsert,
  createSelectionTracker,
  extendSelectionToSpan,
  normalizeAtomicSelection,
  type AtomicSpan,
  type TextSelection,
} from './inlineAtomic';

const spansOf = (
  text: string,
  items: { token: string; kind: 'ref' | 'command'; bracketed?: boolean }[],
): AtomicSpan[] =>
  items.map(({ token, kind, bracketed }) => {
    const start = text.indexOf(token);
    if (start < 0) throw new Error(`missing token ${token} in ${text}`);
    return { start, end: start + token.length, kind, bracketed: bracketed ?? token.startsWith('@['), token };
  });

describe('normalizeAtomicSelection', () => {
  const text = '@img1 /review fefwe.';
  const spans = spansOf(text, [
    { token: '@img1', kind: 'ref' },
    { token: '/review', kind: 'command' },
  ]);

  it('tracks RTL drag with direction none, expands over pills backward, and reverses cleanly back out', () => {
    let tracker = createSelectionTracker();

    const down = normalizeAtomicSelection(spans, { start: 20, end: 20, direction: 'none' }, tracker);
    expect(down.changed).toBe(false);
    expect(down.next).toEqual({ start: 20, end: 20, direction: 'none' });
    tracker = down.tracker;

    const prose = normalizeAtomicSelection(spans, { start: 15, end: 20, direction: 'none' }, tracker);
    expect(prose.changed).toBe(false);
    expect(prose.next).toEqual({ start: 15, end: 20, direction: 'backward' });
    tracker = prose.tracker;

    const intoCmd = normalizeAtomicSelection(spans, { start: 10, end: 20, direction: 'none' }, tracker);
    expect(intoCmd.changed).toBe(true);
    expect(intoCmd.next).toEqual({ start: 6, end: 20, direction: 'backward' });
    tracker = intoCmd.tracker;

    const stable = normalizeAtomicSelection(spans, intoCmd.next, tracker);
    expect(stable.changed).toBe(false);
    tracker = stable.tracker;

    const reverse = normalizeAtomicSelection(spans, { start: 15, end: 20, direction: 'none' }, tracker);
    expect(reverse.changed).toBe(false);
    expect(reverse.next).toEqual({ start: 15, end: 20, direction: 'backward' });
    tracker = reverse.tracker;

    const intoImg = normalizeAtomicSelection(spans, { start: 2, end: 20, direction: 'none' }, tracker);
    expect(intoImg.changed).toBe(true);
    expect(intoImg.next).toEqual({ start: 0, end: 20, direction: 'backward' });
  });

  it('infers RTL anchor from prevRaw when no collapsed event preceded the drag', () => {
    let tracker = createSelectionTracker();
    const first = normalizeAtomicSelection(spans, { start: 15, end: 20, direction: 'none' }, tracker);
    tracker = first.tracker;
    const second = normalizeAtomicSelection(spans, { start: 10, end: 20, direction: 'none' }, tracker);
    expect(second.changed).toBe(true);
    expect(second.next).toEqual({ start: 6, end: 20, direction: 'backward' });
  });

  it('tracks LTR drag over pills forward and reverses back out cleanly', () => {
    let tracker = createSelectionTracker();
    tracker = normalizeAtomicSelection(spans, { start: 0, end: 0, direction: 'none' }, tracker).tracker;

    const intoImg = normalizeAtomicSelection(spans, { start: 0, end: 2, direction: 'none' }, tracker);
    expect(intoImg.changed).toBe(true);
    expect(intoImg.next).toEqual({ start: 0, end: 5, direction: 'forward' });
    tracker = intoImg.tracker;

    const intoCmd = normalizeAtomicSelection(spans, { start: 0, end: 9, direction: 'forward' }, tracker);
    expect(intoCmd.changed).toBe(true);
    expect(intoCmd.next).toEqual({ start: 0, end: 13, direction: 'forward' });
    tracker = intoCmd.tracker;

    const backOut = normalizeAtomicSelection(spans, { start: 0, end: 5, direction: 'forward' }, tracker);
    expect(backOut.changed).toBe(false);
    expect(backOut.next).toEqual({ start: 0, end: 5, direction: 'forward' });
  });

  it('expands double-clicks inside multi-part tokens to cover the full pill', () => {
    const rich = 'see @billing-summary.tsx and /skill:git-commit now';
    const richSpans = spansOf(rich, [
      { token: '@billing-summary.tsx', kind: 'ref' },
      { token: '/skill:git-commit', kind: 'command' },
    ]);

    const fileClick = normalizeAtomicSelection(
      richSpans,
      { start: 13, end: 20, direction: 'none' },
      createSelectionTracker(),
    );
    expect(fileClick.changed).toBe(true);
    expect(fileClick.next).toEqual({ start: 4, end: 24, direction: 'none' });

    const skillClick = normalizeAtomicSelection(
      richSpans,
      { start: 36, end: 39, direction: 'none' },
      createSelectionTracker(),
    );
    expect(skillClick.changed).toBe(true);
    expect(skillClick.next).toEqual({ start: 29, end: 46, direction: 'none' });
  });

  it('snaps collapsed carets directionally from prior edge and to nearest edge on fresh clicks', () => {
    const fromRight = normalizeAtomicSelection(
      spans,
      { start: 4, end: 4, direction: 'none' },
      { anchor: 5, prevRaw: { start: 5, end: 5 } },
    );
    expect(fromRight.changed).toBe(true);
    expect(fromRight.next).toEqual({ start: 0, end: 0, direction: 'none' });

    const fromLeft = normalizeAtomicSelection(
      spans,
      { start: 7, end: 7, direction: 'none' },
      { anchor: 6, prevRaw: { start: 6, end: 6 } },
    );
    expect(fromLeft.changed).toBe(true);
    expect(fromLeft.next).toEqual({ start: 13, end: 13, direction: 'none' });

    const freshClick = normalizeAtomicSelection(
      spans,
      { start: 11, end: 11, direction: 'none' },
      createSelectionTracker(),
    );
    expect(freshClick.changed).toBe(true);
    expect(freshClick.next).toEqual({ start: 13, end: 13, direction: 'none' });
  });
});

describe('extendSelectionToSpan', () => {
  const text = '@img1 /review fefwe.';
  const spans = spansOf(text, [
    { token: '@img1', kind: 'ref' },
    { token: '/review', kind: 'command' },
  ]);

  it('extends backward and forward across pills on Shift+Click', () => {
    expect(
      extendSelectionToSpan(spans, { start: 20, end: 20, direction: 'none' }, spans[0]!),
    ).toEqual({ start: 0, end: 20, direction: 'backward' });

    expect(
      extendSelectionToSpan(spans, { start: 0, end: 0, direction: 'none' }, spans[1]!),
    ).toEqual({ start: 0, end: 13, direction: 'forward' });

    expect(
      extendSelectionToSpan(spans, { start: 6, end: 20, direction: 'backward' }, spans[0]!),
    ).toEqual({ start: 0, end: 20, direction: 'backward' });

    expect(
      extendSelectionToSpan(spans, { start: 0, end: 20, direction: 'backward' }, spans[1]!),
    ).toEqual({ start: 6, end: 20, direction: 'backward' });
  });
});

describe('atomicArrowMove', () => {
  const text = '@img1  /review fefwe.';
  const spans = spansOf(text, [
    { token: '@img1', kind: 'ref' },
    { token: '/review', kind: 'command' },
  ]);

  it('jumps spaces plus pill in one press with word modifier', () => {
    expect(
      atomicArrowMove(text, spans, { start: 7, end: 7, direction: 'none' }, 'ArrowLeft', { word: true, extend: false }),
    ).toEqual({ start: 0, end: 0, direction: 'none' });

    expect(
      atomicArrowMove(text, spans, { start: 7, end: 7, direction: 'none' }, 'ArrowLeft', { word: false, extend: false }),
    ).toBeUndefined();

    expect(
      atomicArrowMove(text, spans, { start: 5, end: 5, direction: 'none' }, 'ArrowRight', { word: true, extend: false }),
    ).toEqual({ start: 14, end: 14, direction: 'none' });

    expect(
      atomicArrowMove(text, spans, { start: 15, end: 15, direction: 'none' }, 'ArrowLeft', { word: true, extend: false }),
    ).toEqual({ start: 7, end: 7, direction: 'none' });
  });

  it('extends and retracts selections atomically with Shift and Opt/Ctrl+Shift arrows', () => {
    const first = atomicArrowMove(
      text,
      spans,
      { start: 14, end: 14, direction: 'none' },
      'ArrowLeft',
      { word: true, extend: true },
    );
    expect(first).toEqual({ start: 7, end: 14, direction: 'backward' });

    const second = atomicArrowMove(text, spans, first!, 'ArrowLeft', { word: true, extend: true });
    expect(second).toEqual({ start: 0, end: 14, direction: 'backward' });

    const retract = atomicArrowMove(text, spans, second!, 'ArrowRight', { word: false, extend: true });
    expect(retract).toEqual({ start: 5, end: 14, direction: 'backward' });

    const collapsed = atomicArrowMove(text, spans, retract!, 'ArrowRight', { word: true, extend: true });
    expect(collapsed).toEqual({ start: 14, end: 14, direction: 'none' });

    const fwd1 = atomicArrowMove(
      text,
      spans,
      { start: 0, end: 0, direction: 'none' },
      'ArrowRight',
      { word: true, extend: true },
    );
    expect(fwd1).toEqual({ start: 0, end: 5, direction: 'forward' });
    const fwd2 = atomicArrowMove(text, spans, fwd1!, 'ArrowRight', { word: true, extend: true });
    expect(fwd2).toEqual({ start: 0, end: 14, direction: 'forward' });
  });
});

describe('atomicDeletePlan', () => {
  it('returns delete for exact-span selections so callers collapse spaces and notify retained bridges', () => {
    const text = 'see @img1 now';
    const spans = spansOf(text, [{ token: '@img1', kind: 'ref' }]);
    const exact: TextSelection = { start: 4, end: 9, direction: 'forward' };
    expect(atomicDeletePlan(text, spans, exact, 'Backspace', 'char')).toEqual({ action: 'delete', start: 4, end: 9 });
    expect(atomicDeletePlan(text, spans, exact, 'Delete', 'char')).toEqual({ action: 'delete', start: 4, end: 9 });
  });

  it('guards non-collapsed selections that delete a separating space before or after a pill', () => {
    const text = 'hello world @img1';
    const spans = spansOf(text, [{ token: '@img1', kind: 'ref' }]);

    expect(
      atomicDeletePlan(text, spans, { start: 11, end: 12, direction: 'forward' }, 'Backspace', 'char'),
    ).toEqual({ action: 'caret', pos: 11 });
    expect(
      atomicDeletePlan(text, spans, { start: 11, end: 12, direction: 'forward' }, 'Delete', 'char'),
    ).toEqual({ action: 'caret', pos: 12 });

    expect(
      atomicDeletePlan(text, spans, { start: 5, end: 12, direction: 'forward' }, 'Backspace', 'char'),
    ).toEqual({ action: 'replace', start: 5, end: 12, text: ' ', caret: 5 });

    expect(
      atomicDeletePlan(text, spans, { start: 6, end: 12, direction: 'forward' }, 'Backspace', 'char'),
    ).toBeUndefined();
  });

  it('replaces newline boundaries with a space on Backspace and Delete instead of fusing pills', () => {
    const beforeImg = 'line1\n@img1';
    expect(
      atomicDeletePlan(beforeImg, spansOf(beforeImg, [{ token: '@img1', kind: 'ref' }]), { start: 6, end: 6, direction: 'none' }, 'Backspace', 'char'),
    ).toEqual({ action: 'replace', start: 5, end: 6, text: ' ', caret: 5 });

    const afterImg = '@img1\nnow';
    expect(
      atomicDeletePlan(afterImg, spansOf(afterImg, [{ token: '@img1', kind: 'ref' }]), { start: 6, end: 6, direction: 'none' }, 'Backspace', 'char'),
    ).toEqual({ action: 'replace', start: 5, end: 6, text: ' ', caret: 5 });

    const afterCmd = '/review\nfoo';
    expect(
      atomicDeletePlan(afterCmd, spansOf(afterCmd, [{ token: '/review', kind: 'command' }]), { start: 8, end: 8, direction: 'none' }, 'Backspace', 'char'),
    ).toEqual({ action: 'replace', start: 7, end: 8, text: ' ', caret: 7 });

    expect(
      atomicDeletePlan(beforeImg, spansOf(beforeImg, [{ token: '@img1', kind: 'ref' }]), { start: 5, end: 5, direction: 'none' }, 'Delete', 'char'),
    ).toEqual({ action: 'replace', start: 5, end: 6, text: ' ', caret: 6 });
    expect(
      atomicDeletePlan(afterImg, spansOf(afterImg, [{ token: '@img1', kind: 'ref' }]), { start: 5, end: 5, direction: 'none' }, 'Delete', 'char'),
    ).toEqual({ action: 'replace', start: 5, end: 6, text: ' ', caret: 6 });
    expect(
      atomicDeletePlan(afterCmd, spansOf(afterCmd, [{ token: '/review', kind: 'command' }]), { start: 7, end: 7, direction: 'none' }, 'Delete', 'char'),
    ).toEqual({ action: 'replace', start: 7, end: 8, text: ' ', caret: 8 });
  });

  it('handles Cmd+Backspace line deletion over pills cleanly', () => {
    const text = 'line1\nfoo @img1 bar';
    const spans = spansOf(text, [{ token: '@img1', kind: 'ref' }]);
    expect(
      atomicDeletePlan(text, spans, { start: 16, end: 16, direction: 'none' }, 'Backspace', 'line'),
    ).toEqual({ action: 'delete', start: 6, end: 16 });
  });

  it('handles Opt/Ctrl+Backspace across multiple spaces and guards hyphenated words before pills', () => {
    const spaced = 'foo @img1  now';
    expect(
      atomicDeletePlan(spaced, spansOf(spaced, [{ token: '@img1', kind: 'ref' }]), { start: 11, end: 11, direction: 'none' }, 'Backspace', 'word'),
    ).toEqual({ action: 'delete', start: 4, end: 11 });

    const hyphen = 'foo-bar @img1';
    expect(
      atomicDeletePlan(hyphen, spansOf(hyphen, [{ token: '@img1', kind: 'ref' }]), { start: 8, end: 8, direction: 'none' }, 'Backspace', 'word'),
    ).toEqual({ action: 'replace', start: 4, end: 8, text: ' ', caret: 4 });
  });

  it('handles Opt/Ctrl+Delete across spaces and guards hyphenated words after pills', () => {
    const spaced = 'foo  @img1 now';
    expect(
      atomicDeletePlan(spaced, spansOf(spaced, [{ token: '@img1', kind: 'ref' }]), { start: 3, end: 3, direction: 'none' }, 'Delete', 'word'),
    ).toEqual({ action: 'delete', start: 3, end: 10 });

    const hyphenAfter = '@img1 foo-bar';
    expect(
      atomicDeletePlan(hyphenAfter, spansOf(hyphenAfter, [{ token: '@img1', kind: 'ref' }]), { start: 5, end: 5, direction: 'none' }, 'Delete', 'word'),
    ).toEqual({ action: 'replace', start: 5, end: 9, text: ' ', caret: 5 });
  });
});

describe('atomicPlainInsert', () => {
  it('pads collapsed inserts before/after @img1 without interrupting collapsed typing after /review', () => {
    const text = 'see @img1 /review now';
    const spans = spansOf(text, [
      { token: '@img1', kind: 'ref' },
      { token: '/review', kind: 'command' },
    ]);

    expect(atomicPlainInsert(text, spans, { start: 4, end: 4, direction: 'none' }, 'a')).toEqual({
      start: 4,
      end: 4,
      text: 'a ',
      caret: 5,
    });

    expect(atomicPlainInsert(text, spans, { start: 9, end: 9, direction: 'none' }, 'x')).toEqual({
      start: 9,
      end: 9,
      text: ' x',
      caret: 11,
    });

    expect(atomicPlainInsert(text, spans, { start: 9, end: 9, direction: 'none' }, '.')).toBeUndefined();

    expect(atomicPlainInsert(text, spans, { start: 17, end: 17, direction: 'none' }, '-')).toBeUndefined();

    expect(atomicPlainInsert(text, spans, { start: 10, end: 10, direction: 'none' }, 'a')).toEqual({
      start: 10,
      end: 10,
      text: 'a ',
      caret: 11,
    });
  });

  it('pads non-collapsed replacements adjacent to @img1 or /review and expands partial pill selections', () => {
    const beforeImg = 'hello world @img1';
    expect(
      atomicPlainInsert(
        beforeImg,
        spansOf(beforeImg, [{ token: '@img1', kind: 'ref' }]),
        { start: 6, end: 12, direction: 'forward' },
        'a',
      ),
    ).toEqual({ start: 6, end: 12, text: 'a ', caret: 7 });

    const afterCmd = '/review foo';
    expect(
      atomicPlainInsert(
        afterCmd,
        spansOf(afterCmd, [{ token: '/review', kind: 'command' }]),
        { start: 7, end: 11, direction: 'forward' },
        'bar',
      ),
    ).toEqual({ start: 7, end: 11, text: ' bar', caret: 11 });

    const partial = 'see @img1 now';
    expect(
      atomicPlainInsert(
        partial,
        spansOf(partial, [{ token: '@img1', kind: 'ref' }]),
        { start: 6, end: 10, direction: 'forward' },
        'x',
      ),
    ).toEqual({ start: 4, end: 10, text: 'x', caret: 5 });
  });
});
