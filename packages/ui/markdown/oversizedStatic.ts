import { graphemeEnd } from './streamMotion';

export const STATIC_SLICE_THRESHOLD = 48 * 1024;
const TARGET_CHARS = 20 * 1024;
const MAX_LOOKBACK = 64 * 1024;
// Character count alone does not bound the cost of hundreds of tiny Markdown blocks or list items.
const TARGET_LINES = 64;
const BLANK_SEARCH_LINES = 24;

function fenceLine(text: string, start: number, end: number) {
  let i = start;
  while (i < start + 3 && text.charCodeAt(i) === 32) i++;
  const mark = text.charCodeAt(i);
  return i + 2 < end && (mark === 96 || mark === 126) && text.charCodeAt(i + 1) === mark && text.charCodeAt(i + 2) === mark;
}

function followsBlankLine(text: string, start: number, floor: number) {
  let i = start - 2;
  if (text.charCodeAt(i) === 13) i--; // CRLF
  while (i >= floor && (text.charCodeAt(i) === 32 || text.charCodeAt(i) === 9)) i--;
  return text.charCodeAt(i) === 10;
}

// Walk backwards once, counting fences as each candidate enters the suffix. Neither a missing newline nor an
// opener outside the window can make us scan the unread prefix. Boundaries are local, not a document-wide parse.
export function carveTailSlice(text: string, end: number, targetChars = TARGET_CHARS): { start: number; end: number } {
  if (end <= targetChars * 1.25) return { start: 0, end };
  const goal = end - targetChars;
  const floor = Math.max(0, end - Math.max(MAX_LOOKBACK, targetChars * 2));
  let odd = false;
  let lines = 0;
  let nearestLine: number | undefined;
  let balancedLine: number | undefined;
  for (let start = end - 1; start >= floor; start--) {
    if (start > 0 && text.charCodeAt(start - 1) !== 10) continue;
    if (fenceLine(text, start, end)) odd = !odd;
    if (++lines < TARGET_LINES && start > goal) continue;
    if (start === 0) {
      if (!odd && nearestLine !== undefined && balancedLine === undefined) return { start, end };
      break;
    }
    nearestLine ??= start;
    if (odd) continue;
    if (followsBlankLine(text, start, floor)) return { start, end };
    balancedLine ??= start;
    // Prefer a blank line, but walk past the line budget only to find a fence opener.
    if (lines >= TARGET_LINES + BLANK_SEARCH_LINES) break;
  }
  const line = balancedLine ?? nearestLine;
  if (line !== undefined) return { start: line, end };

  // Segment only this window. Starting at its left edge gives long combining and ZWJ runs more context than
  // the short streaming lookbehind. If the last grapheme spans the goal, keep an earlier boundary for progress.
  const first = text.charCodeAt(floor);
  const low = floor && first >= 0xdc00 && first <= 0xdfff ? floor - 1 : floor;
  const window = text.slice(low, end);
  let cut = graphemeEnd(window, goal - low, 0);
  if (cut === window.length) cut = graphemeEnd(window, 1, 0);
  return { start: low + (cut < window.length ? cut : 0), end };
}
