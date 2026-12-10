// Ports packages/ui/markdown/oversizedPlain.ts and oversizedStatic.ts: scan only the incoming plain suffix and find
// static slice boundaries without parsing or searching back through the unread document.

const PLAIN_CHUNK: number = 4096;
const PLAIN_SYNTAX: RegExp = /[*`~#<>|$\\&@\r\0]|\]\(|\]:|\[\^|\]\[|:\/\/|www\.|---|===/i;
const SPACE: RegExp = /[ \t\n\f]/;
const MARK: RegExp = /\p{M}/u;
const CHUNK_PADDING: number = 32;
export const STATIC_SLICE_THRESHOLD: number = 48 * 1024;
const TARGET_CHARS: number = 20 * 1024;
const MAX_LOOKBACK: number = 64 * 1024;
const TARGET_LINES: number = 64;
const BLANK_SEARCH_LINES: number = 24;
const LINE_PAGE: RegExp = new RegExp(`^(?:[^\n]*\n){1,${TARGET_LINES}}`);

function asciiAlnum(code: number): boolean {
  return (code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
}

function lowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

/** A cut must not split a surrogate pair, a combining sequence, a ZWJ emoji or a flag. */
function graphemeEnd(text: string, goal: number, floor: number, limit: number): number {
  if (goal >= limit) return limit;
  const before: number = text.charCodeAt(goal - 1);
  if (before < 0x80 && before !== 13 && text.charCodeAt(goal) < 0x80) return goal;
  // ArkTS has no Intl.Segmenter. Keep the common extended sequences intact with bounded lookbehind.
  let cut: number = lowSurrogate(text.charCodeAt(goal)) ? goal + 1 : goal;
  while (cut < limit) {
    const point: number = text.codePointAt(cut) ?? 0;
    const previousStart: number = cut - (lowSurrogate(text.charCodeAt(cut - 1)) ? 2 : 1);
    const previous: number = text.codePointAt(previousStart) ?? 0;
    const extendsCluster: boolean = point === 0x200d || (point >= 0x1f3fb && point <= 0x1f3ff) ||
      (point >= 0xe0020 && point <= 0xe007f) || MARK.test(String.fromCodePoint(point));
    if (!extendsCluster && previous !== 0x200d && !(previous === 13 && point === 10)) {
      if (point < 0x1f1e6 || point > 0x1f1ff) break;
      let flags: number = 0;
      for (let i: number = cut - 2; i >= floor; i -= 2) {
        const flag: number = text.codePointAt(i) ?? 0;
        if (flag < 0x1f1e6 || flag > 0x1f1ff) break;
        flags++;
      }
      if (flags % 2 === 0) break;
    }
    cut += point > 0xffff ? 2 : 1;
  }
  return cut;
}

function fenceLine(text: string, start: number, end: number): boolean {
  let i: number = start;
  while (i < start + 3 && text.charCodeAt(i) === 32) i++;
  const mark: number = text.charCodeAt(i);
  return i + 2 < end && (mark === 96 || mark === 126) && text.charCodeAt(i + 1) === mark && text.charCodeAt(i + 2) === mark;
}

function followsBlank(text: string, start: number): boolean {
  let i: number = start - 2;
  if (text.charCodeAt(i) === 13) i--;
  while (i >= 0 && (text.charCodeAt(i) === 32 || text.charCodeAt(i) === 9)) i--;
  return text.charCodeAt(i) === 10;
}

/** The start of the preceding slice ending at `end`. Prefer a blank line outside a fenced region. */
function carveTailStart(text: string, end: number): number {
  if (end <= TARGET_CHARS * 1.25) return 0;
  const floor: number = Math.max(0, end - MAX_LOOKBACK);
  // lastIndexOf on this bounded window is cheap even for a single multi-megabyte line without newlines.
  const low: number = floor > 0 && lowSurrogate(text.charCodeAt(floor)) ? floor - 1 : floor;
  const window: string = text.slice(low, end);
  const goal: number = end - TARGET_CHARS - low;
  let odd: boolean = false;
  let lines: number = 0;
  let nearest: number = -1;
  let balanced: number = -1;
  let newline: number = window.lastIndexOf('\n', window.length - 2);
  while (newline >= 0) {
    const start: number = newline + 1;
    if (fenceLine(window, start, window.length)) odd = !odd;
    lines++;
    if (lines >= TARGET_LINES || start <= goal) {
      if (nearest < 0) nearest = start;
      if (!odd) {
        if (followsBlank(window, start)) return low + start;
        if (balanced < 0) balanced = start;
        if (lines >= TARGET_LINES + BLANK_SEARCH_LINES) break;
      }
    }
    if (newline === 0) break;
    newline = window.charCodeAt(newline - 1) === 10 ? newline - 1 : window.lastIndexOf('\n', newline - 1);
  }
  if (low === 0 && odd && fenceLine(window, 0, window.length) && balanced < 0) return 0;
  if (balanced >= 0 || nearest >= 0) return low + (balanced >= 0 ? balanced : nearest);
  const cut: number = graphemeEnd(window, goal, 0, window.length);
  if (cut < window.length) return low + cut;
  const earlier: number = graphemeEnd(window, 1, 0, window.length);
  return low + (earlier < window.length ? earlier : 0);
}

/** Without fences, count each bounded page's lines in one native scan. Prefer a nearby paragraph break. */
function plainStaticSlices(source: string): string[] {
  const slices: string[] = [];
  let start: number = 0;
  while (start < source.length) {
    const goal: number = Math.min(start + TARGET_CHARS, source.length);
    const lines: string | undefined = LINE_PAGE.exec(source.slice(start, goal))?.[0];
    let end: number;
    if (lines === undefined) {
      end = graphemeEnd(source, goal, start, Math.min(source.length, goal + TARGET_CHARS));
    } else {
      const blank: number = lines.lastIndexOf('\n\n') + 2;
      end = start + (blank > 1 && lines.length - blank <= 256 ? blank : lines.length);
    }
    slices.push(source.slice(start, end));
    start = end;
  }
  return slices;
}

/** Plans raw, independently mountable slices. The source is never passed to the Markdown parser or cache. */
export function staticMarkdownSlices(source: string): string[] {
  if (!source.includes('```') && !source.includes('~~~')) return plainStaticSlices(source);
  const slices: string[] = [];
  let end: number = source.length;
  while (end > 0) {
    const start: number = carveTailStart(source, end);
    slices.push(source.slice(start, end));
    end = start;
  }
  slices.reverse();
  return slices;
}

enum Line {
  Start, Digits, Marker, Body
}

export interface PlainTail {
  sealed: string[];
  tail: string;
}

export class OversizedPlain {
  private source: string = '';
  private checked: number = 0;
  private rejectedPrefix: string = '';
  private line: Line = Line.Start;
  private indentation: number = 0;
  private start: number = 0;
  private sealed: string[] = [];

  reset(): void {
    this.source = '';
    this.checked = 0;
    this.rejectedPrefix = '';
    this.line = Line.Start;
    this.indentation = 0;
    this.start = 0;
    this.sealed = [];
  }

  push(next: string, knownAppend: boolean): PlainTail | undefined {
    if (this.rejectedPrefix.length > 0) {
      // A replacement may remove the syntax. Compare only through the reason for rejection, not the old reply.
      if ((knownAppend && next.length >= this.rejectedPrefix.length) || next.startsWith(this.rejectedPrefix)) return undefined;
      this.reset();
    } else if (next.length < this.source.length || (!knownAppend && !next.startsWith(this.source))) {
      this.reset();
    }
    this.source = next;
    if (next.length < PLAIN_CHUNK || !this.scan() || this.line === Line.Marker) return undefined;
    while (this.start + PLAIN_CHUNK < next.length) {
      let end: number = graphemeEnd(next, this.start + PLAIN_CHUNK, this.start, next.length);
      const limit: number = Math.min(next.length, end + CHUNK_PADDING);
      while (end < limit && (SPACE.test(next.charAt(end - 1)) || SPACE.test(next.charAt(end)))) {
        end = graphemeEnd(next, end + 1, this.start, next.length);
      }
      if (end >= next.length) break;
      this.sealed.push(this.fragment(end, false));
      this.start = end;
    }
    return { sealed: this.sealed, tail: this.fragment(next.length, true) };
  }

  private fragment(end: number, last: boolean): string {
    if (last && this.source.charCodeAt(end - 1) === 10) end--;
    let text: string = this.source.slice(this.start, end);
    if (this.start === 0 && text.startsWith(' ')) text = text.replace(/^ +/, '');
    // Same soft breaks as the paragraph parser; hard breaks were rejected by the scanner.
    return text.includes('\n') ? text.replace(/ *\n */g, ' ') : text;
  }

  private scan(): boolean {
    const source: string = this.source;
    // Only a four-code-unit token can overlap the boundary of the previous scan.
    const start: number = Math.max(0, this.checked - 3);
    const match: RegExpExecArray | null = PLAIN_SYNTAX.exec(source.slice(start));
    if (match !== null) return this.reject(start + match.index + match[0].length);
    for (; this.checked < source.length; this.checked++) {
      const at: number = this.checked;
      const ch: string = source.charAt(at);
      if (ch === '_') {
        if (at === 0 || !asciiAlnum(source.charCodeAt(at - 1))) return this.reject(at + 1);
        if (at + 1 === source.length) return false;
        if (!asciiAlnum(source.charCodeAt(at + 1))) return this.reject(at + 2);
      }
      const space: boolean = ch === ' ' || ch === '\t';
      if (ch === '\n') {
        if (this.line === Line.Start || this.line === Line.Marker || source.startsWith('  ', at - 2)) return this.reject(at + 1);
        this.line = Line.Start;
        this.indentation = 0;
      } else if (this.line === Line.Start) {
        if (space) {
          if (ch === '\t' || ++this.indentation >= 4) return this.reject(at + 1);
        } else if (ch === '=' || ch === '-') {
          return this.reject(at + 1);
        } else if (ch === '+') {
          this.line = Line.Marker;
        } else {
          this.line = ch >= '0' && ch <= '9' ? Line.Digits : Line.Body;
        }
      } else if (this.line === Line.Digits) {
        if (ch === '.' || ch === ')') this.line = Line.Marker;
        else if (ch < '0' || ch > '9') this.line = Line.Body;
      } else if (this.line === Line.Marker) {
        if (space) return this.reject(at + 1);
        this.line = Line.Body;
      }
    }
    return true;
  }

  private reject(end: number): boolean {
    this.rejectedPrefix = this.source.slice(0, end);
    this.source = '';
    return false;
  }
}
