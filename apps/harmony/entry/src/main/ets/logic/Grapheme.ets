import { EXTENDED_PICTOGRAPHICS, GRAPHEME_BREAKS, INDIC_BREAKS } from './GraphemeData';

// Values in GraphemeData.ets, with Hangul syllables classified arithmetically.
enum Break {
  Other, Control, CR, LF, Extend, SpacingMark, ZWJ, Prepend, RegionalIndicator, L, V, T, LV, LVT
}

enum Indic {
  Other, Consonant, Extend, Linker
}

function property(ranges: number[], point: number): number {
  let low: number = 0;
  let high: number = ranges.length / 3;
  while (low < high) {
    const mid: number = (low + high) >>> 1;
    const at: number = mid * 3;
    if (point < ranges[at]) high = mid;
    else if (point > ranges[at + 1]) low = mid + 1;
    else return ranges[at + 2];
  }
  return 0;
}

function breakOf(point: number): number {
  if (point >= 0xac00 && point <= 0xd7a3) return (point - 0xac00) % 28 === 0 ? Break.LV : Break.LVT;
  return property(GRAPHEME_BREAKS, point);
}

function insideSurrogate(text: string, at: number): boolean {
  const low: number = text.charCodeAt(at);
  const high: number = text.charCodeAt(at - 1);
  return low >= 0xdc00 && low <= 0xdfff && high >= 0xd800 && high <= 0xdbff;
}

function previousPoint(text: string, at: number): number {
  return insideSurrogate(text, at - 1) ? at - 2 : at - 1;
}

function indicConjunct(text: string, at: number, floor: number): boolean {
  let linker: boolean = false;
  while (at > floor) {
    at = previousPoint(text, at);
    const indic: number = property(INDIC_BREAKS, text.codePointAt(at) ?? 0);
    if (indic === Indic.Linker) linker = true;
    else if (indic !== Indic.Extend) return linker && indic === Indic.Consonant;
  }
  return false;
}

function emojiBeforeJoiner(text: string, at: number, floor: number): boolean {
  while (at > floor) {
    at = previousPoint(text, at);
    const point: number = text.codePointAt(at) ?? 0;
    if (breakOf(point) !== Break.Extend) return property(EXTENDED_PICTOGRAPHICS, point) !== 0;
  }
  return false;
}

function oddRegionalIndicators(text: string, at: number, floor: number): boolean {
  let odd: boolean = false;
  while (at > floor) {
    at = previousPoint(text, at);
    if (breakOf(text.codePointAt(at) ?? 0) !== Break.RegionalIndicator) break;
    odd = !odd;
  }
  return odd;
}

/** UAX #29 extended grapheme boundaries. `floor` is a known boundary; the cluster may grow to the end of the text. */
export function graphemeEnd(text: string, goal: number, floor: number): number {
  if (goal <= floor) return floor;
  if (goal >= text.length) return text.length;
  const before: number = text.charCodeAt(goal - 1);
  if (before < 0x80 && before !== 13 && text.charCodeAt(goal) < 0x80) return goal;
  let at: number = insideSurrogate(text, goal) ? goal + 1 : goal;
  let prev: number = previousPoint(text, at);
  let left: number = breakOf(text.codePointAt(prev) ?? 0);
  while (at < text.length) {
    const point: number = text.codePointAt(at) ?? 0;
    const right: number = breakOf(point);
    // GB3–5 take priority over Extend, SpacingMark and Prepend.
    if (!(left === Break.CR && right === Break.LF)) {
      if (left === Break.Control || left === Break.CR || left === Break.LF ||
        right === Break.Control || right === Break.CR || right === Break.LF) break;
      const hangul: boolean = (left === Break.L &&
        (right === Break.L || right === Break.V || right === Break.LV || right === Break.LVT)) ||
        ((left === Break.LV || left === Break.V) && (right === Break.V || right === Break.T)) ||
        ((left === Break.LVT || left === Break.T) && right === Break.T);
      const extendsLeft: boolean = right === Break.Extend || right === Break.ZWJ || right === Break.SpacingMark ||
        left === Break.Prepend;
      if (!hangul && !extendsLeft &&
        !(property(INDIC_BREAKS, point) === Indic.Consonant && indicConjunct(text, at, floor)) &&
        !(left === Break.ZWJ && property(EXTENDED_PICTOGRAPHICS, point) !== 0 && emojiBeforeJoiner(text, prev, floor)) &&
        !(left === Break.RegionalIndicator && right === Break.RegionalIndicator && oddRegionalIndicators(text, at, floor))) break;
    }
    prev = at;
    left = right;
    at += point > 0xffff ? 2 : 1;
  }
  return at;
}
