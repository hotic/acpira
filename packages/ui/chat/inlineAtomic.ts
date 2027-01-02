import { continuesToken, expandSelectionOverRefs, snapCaret, type TextSpan } from './inlineRefs';
import { sigilLeads } from './slashCommands';

export type SelectionDir = 'forward' | 'backward' | 'none';

export interface TextSelection {
  start: number;
  end: number;
  direction: SelectionDir;
}

export interface AtomicSpan {
  start: number;
  end: number;
  kind: 'ref' | 'command';
  bracketed?: boolean;
  token?: string;
}

export interface SelectionTrackerState {
  anchor: number | null;
  prevRaw: { start: number; end: number } | null;
}

export type AtomicDeleteAction =
  | { action: 'delete'; start: number; end: number }
  | { action: 'caret'; pos: number }
  | { action: 'replace'; start: number; end: number; text: string; caret: number };

const WORD_CHAR = /[\p{L}\p{N}_]/u;
const NON_WORD_NON_SPACE = /[^\s\p{L}\p{N}_]/u;
const isHorizSpace = (ch: string | undefined): boolean => ch === ' ' || ch === '\t';

export function createSelectionTracker(): SelectionTrackerState {
  return { anchor: null, prevRaw: null };
}

export function normalizeAtomicSelection(
  spans: readonly TextSpan[],
  sel: TextSelection,
  tracker: SelectionTrackerState,
): { next: TextSelection; changed: boolean; tracker: SelectionTrackerState } {
  if (sel.start === sel.end) {
    const snapped = snapCaret(spans, sel.start, tracker.anchor ?? undefined);
    return {
      next: { start: snapped, end: snapped, direction: 'none' },
      changed: snapped !== sel.start,
      tracker: { anchor: snapped, prevRaw: { start: snapped, end: snapped } },
    };
  }

  let anchor = tracker.anchor;
  if (anchor === null && tracker.prevRaw) {
    if (sel.end === tracker.prevRaw.end && sel.start !== tracker.prevRaw.start) anchor = sel.end;
    else if (sel.start === tracker.prevRaw.start && sel.end !== tracker.prevRaw.end) anchor = sel.start;
  }

  const expanded = expandSelectionOverRefs(spans, sel.start, sel.end);
  const lo = expanded.start;
  const hi = expanded.end;

  let dir: SelectionDir;
  if (sel.direction !== 'none') {
    dir = sel.direction;
    anchor = dir === 'backward' ? hi : lo;
  } else if (anchor !== null && (sel.end === anchor || hi === anchor)) {
    dir = 'backward';
    anchor = hi;
  } else if (anchor !== null && (sel.start === anchor || lo === anchor)) {
    dir = 'forward';
    anchor = lo;
  } else if (lo < sel.start && hi === sel.end) {
    dir = 'backward';
    anchor = hi;
  } else if (hi > sel.end && lo === sel.start) {
    dir = 'forward';
    anchor = lo;
  } else {
    dir = 'none';
    anchor = null;
  }

  const changed = lo !== sel.start || hi !== sel.end;
  return {
    next: { start: lo, end: hi, direction: dir },
    changed,
    tracker: { anchor, prevRaw: { start: lo, end: hi } },
  };
}

export function extendSelectionToSpan(
  spans: readonly TextSpan[],
  current: TextSelection,
  target: TextSpan,
): TextSelection {
  const anchor = current.start === current.end
    ? current.start
    : current.direction === 'backward'
      ? current.end
      : current.start;
  if (target.start < anchor) {
    const expanded = expandSelectionOverRefs(spans, target.start, Math.max(anchor, target.end));
    return { start: expanded.start, end: expanded.end, direction: 'backward' };
  }
  const expanded = expandSelectionOverRefs(spans, Math.min(anchor, target.start), target.end);
  return { start: expanded.start, end: expanded.end, direction: 'forward' };
}

export function atomicArrowMove(
  text: string,
  spans: readonly TextSpan[],
  sel: TextSelection,
  key: 'ArrowLeft' | 'ArrowRight',
  opts: { word: boolean; extend: boolean },
): TextSelection | undefined {
  if (!spans.length) return undefined;

  if (!opts.extend) {
    if (sel.start !== sel.end) return undefined;
    if (key === 'ArrowLeft') {
      let hit = spans.find(s => sel.start > s.start && sel.start <= s.end);
      if (!hit && opts.word) {
        let i = sel.start;
        while (i > 0 && isHorizSpace(text[i - 1])) i--;
        if (i < sel.start) hit = spans.find(s => s.end === i);
      }
      if (!hit) return undefined;
      return { start: hit.start, end: hit.start, direction: 'none' };
    }
    let hit = spans.find(s => sel.end >= s.start && sel.end < s.end);
    if (!hit && opts.word) {
      let i = sel.end;
      while (i < text.length && isHorizSpace(text[i])) i++;
      if (i > sel.end) hit = spans.find(s => s.start === i);
    }
    if (!hit) return undefined;
    return { start: hit.end, end: hit.end, direction: 'none' };
  }

  const dir: 'forward' | 'backward' = sel.start === sel.end
    ? (key === 'ArrowLeft' ? 'backward' : 'forward')
    : (sel.direction === 'backward' ? 'backward' : 'forward');
  const focus = dir === 'backward' ? sel.start : sel.end;
  const anchor = dir === 'backward' ? sel.end : sel.start;

  let hit: TextSpan | undefined;
  if (key === 'ArrowLeft') {
    hit = spans.find(s => focus > s.start && focus <= s.end);
    if (!hit && opts.word) {
      let i = focus;
      while (i > 0 && isHorizSpace(text[i - 1])) i--;
      if (i < focus) hit = spans.find(s => s.end === i);
    }
  } else {
    hit = spans.find(s => focus >= s.start && focus < s.end);
    if (!hit && opts.word) {
      let i = focus;
      while (i < text.length && isHorizSpace(text[i])) i++;
      if (i > focus) hit = spans.find(s => s.start === i);
    }
  }
  if (!hit) return undefined;

  const nextFocus = key === 'ArrowLeft' ? hit.start : hit.end;
  if (nextFocus === anchor) {
    return { start: anchor, end: anchor, direction: 'none' };
  }
  const expanded = expandSelectionOverRefs(spans, Math.min(anchor, nextFocus), Math.max(anchor, nextFocus));
  return {
    start: expanded.start,
    end: expanded.end,
    direction: nextFocus < anchor ? 'backward' : 'forward',
  };
}

function fusesBoundary(text: string, spans: readonly AtomicSpan[], lo: number, hi: number): boolean {
  const before = text.slice(0, lo);
  const after = text.slice(hi);

  const rightSpan = spans.find(s => s.start === hi);
  if (rightSpan && before.length > 0 && !sigilLeads(before, before.length)) {
    return true;
  }

  const leftSpan = spans.find(s => s.end === lo);
  if (leftSpan) {
    if (leftSpan.kind === 'command') {
      if (after.length > 0 && !/^\s/.test(after)) return true;
    } else if (!leftSpan.bracketed) {
      const tok = leftSpan.token ?? text.slice(leftSpan.start, leftSpan.end);
      if (continuesToken(tok, after)) return true;
    }
  }

  return false;
}

function planRangeDelete(
  text: string,
  spans: readonly AtomicSpan[],
  sel: TextSelection,
  key: 'Backspace' | 'Delete',
): AtomicDeleteAction | undefined {
  const expanded = expandSelectionOverRefs(spans, sel.start, sel.end);
  const { start: lo, end: hi, spans: hit } = expanded;
  if (fusesBoundary(text, spans, lo, hi)) {
    if (lo === sel.start && hi === sel.end && text.slice(lo, hi) === ' ') {
      return { action: 'caret', pos: key === 'Backspace' ? lo : hi };
    }
    return { action: 'replace', start: lo, end: hi, text: ' ', caret: lo };
  }
  return hit.length > 0 ? { action: 'delete', start: lo, end: hi } : undefined;
}

function planCollapsedBackspace(
  text: string,
  spans: readonly AtomicSpan[],
  start: number,
  mode: 'char' | 'word' | 'line',
): AtomicDeleteAction | undefined {
  switch (mode) {
    case 'char': {
      const hit = spans.find(s => start > s.start && start <= s.end);
      if (hit) return { action: 'delete', start: hit.start, end: hit.end };
      if (start > 0 && text[start - 1] === ' ' && fusesBoundary(text, spans, start - 1, start)) {
        return { action: 'caret', pos: start - 1 };
      }
      if (start > 0 && text[start - 1] === '\n' && fusesBoundary(text, spans, start - 1, start)) {
        return { action: 'replace', start: start - 1, end: start, text: ' ', caret: start - 1 };
      }
      return undefined;
    }
    case 'word': {
      const hit = spans.find(s => start > s.start && start <= s.end);
      if (hit) return { action: 'delete', start: hit.start, end: hit.end };
      let i = start;
      while (i > 0 && isHorizSpace(text[i - 1])) i--;
      if (i === start) return undefined;
      const prevHit = spans.find(s => s.end === i);
      if (prevHit) {
        return fusesBoundary(text, spans, prevHit.start, start)
          ? { action: 'replace', start: prevHit.start, end: start, text: ' ', caret: prevHit.start }
          : { action: 'delete', start: prevHit.start, end: start };
      }
      if (!spans.some(s => s.start === start) || i === 0 || text[i - 1] === '\n') return undefined;
      let wordStart = i;
      if (WORD_CHAR.test(text[wordStart - 1]!)) {
        while (wordStart > 0 && WORD_CHAR.test(text[wordStart - 1]!)) wordStart--;
      } else {
        while (wordStart > 0 && NON_WORD_NON_SPACE.test(text[wordStart - 1]!)) wordStart--;
      }
      const clipped = spans.find(s => s.end <= i && wordStart < s.end);
      if (clipped) wordStart = clipped.end;
      if (wordStart < start && fusesBoundary(text, spans, wordStart, start)) {
        return { action: 'replace', start: wordStart, end: start, text: ' ', caret: wordStart };
      }
      return undefined;
    }
    case 'line': {
      const ls = text.lastIndexOf('\n', start - 1) + 1;
      if (ls >= start) return undefined;
      const expanded = expandSelectionOverRefs(spans, ls, start);
      const { start: lo, end: hi, spans: hit } = expanded;
      if (fusesBoundary(text, spans, lo, hi)) {
        return { action: 'replace', start: lo, end: hi, text: ' ', caret: lo };
      }
      return hit.length > 0 ? { action: 'delete', start: lo, end: hi } : undefined;
    }
  }
}

function planCollapsedDelete(
  text: string,
  spans: readonly AtomicSpan[],
  start: number,
  mode: 'char' | 'word' | 'line',
): AtomicDeleteAction | undefined {
  switch (mode) {
    case 'char': {
      const hit = spans.find(s => start >= s.start && start < s.end);
      if (hit) return { action: 'delete', start: hit.start, end: hit.end };
      if (start < text.length && text[start] === ' ' && fusesBoundary(text, spans, start, start + 1)) {
        return { action: 'caret', pos: start + 1 };
      }
      if (start < text.length && text[start] === '\n' && fusesBoundary(text, spans, start, start + 1)) {
        return { action: 'replace', start, end: start + 1, text: ' ', caret: start + 1 };
      }
      return undefined;
    }
    case 'word': {
      const hit = spans.find(s => start >= s.start && start < s.end);
      if (hit) return { action: 'delete', start: hit.start, end: hit.end };
      let i = start;
      while (i < text.length && isHorizSpace(text[i])) i++;
      if (i === start) return undefined;
      const nextHit = spans.find(s => s.start === i);
      if (nextHit) {
        return fusesBoundary(text, spans, start, nextHit.end)
          ? { action: 'replace', start, end: nextHit.end, text: ' ', caret: start }
          : { action: 'delete', start, end: nextHit.end };
      }
      if (!spans.some(s => s.end === start) || i >= text.length || text[i] === '\n') return undefined;
      let wordEnd = i;
      if (WORD_CHAR.test(text[wordEnd]!)) {
        while (wordEnd < text.length && WORD_CHAR.test(text[wordEnd]!)) wordEnd++;
      } else {
        while (wordEnd < text.length && NON_WORD_NON_SPACE.test(text[wordEnd]!)) wordEnd++;
      }
      const clipped = spans.find(s => s.start >= i && s.start < wordEnd);
      if (clipped) wordEnd = clipped.start;
      if (wordEnd > start && fusesBoundary(text, spans, start, wordEnd)) {
        return { action: 'replace', start, end: wordEnd, text: ' ', caret: start };
      }
      return undefined;
    }
    case 'line':
      return undefined;
  }
}

export function atomicDeletePlan(
  text: string,
  spans: readonly AtomicSpan[],
  sel: TextSelection,
  key: 'Backspace' | 'Delete',
  mode: 'char' | 'word' | 'line',
): AtomicDeleteAction | undefined {
  if (!spans.length) return undefined;
  if (sel.start < sel.end) return planRangeDelete(text, spans, sel, key);
  return key === 'Backspace'
    ? planCollapsedBackspace(text, spans, sel.start, mode)
    : planCollapsedDelete(text, spans, sel.start, mode);
}

export function atomicPlainInsert(
  text: string,
  spans: readonly AtomicSpan[],
  sel: TextSelection,
  inserted: string,
): { start: number; end: number; text: string; caret: number } | undefined {
  if (!inserted || !spans.length) return undefined;
  const expanded = expandSelectionOverRefs(spans, sel.start, sel.end);
  const lo = expanded.start;
  const hi = expanded.end;

  let lead = '';
  const prevSpan = spans.find(s => s.end === lo);
  if (prevSpan) {
    if (prevSpan.kind === 'ref' && !prevSpan.bracketed) {
      const tok = prevSpan.token ?? text.slice(prevSpan.start, prevSpan.end);
      if (continuesToken(tok, inserted)) lead = ' ';
    } else if (prevSpan.kind === 'command' && sel.start < sel.end && !/^\s/.test(inserted)) {
      lead = ' ';
    }
  }

  let trail = '';
  const nextSpan = spans.find(s => s.start === hi);
  if (nextSpan) {
    const combinedBefore = text.slice(0, lo) + lead + inserted;
    if (combinedBefore.length > 0 && !sigilLeads(combinedBefore, combinedBefore.length)) {
      trail = ' ';
    }
  }

  if (lo === sel.start && hi === sel.end && !lead && !trail) return undefined;
  return {
    start: lo,
    end: hi,
    text: `${lead}${inserted}${trail}`,
    caret: lo + lead.length + inserted.length,
  };
}
