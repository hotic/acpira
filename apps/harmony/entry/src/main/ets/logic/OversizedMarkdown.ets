import { graphemeEnd } from './Grapheme';
import {
  beforeLineBreak, Fence, FenceEnd, fenceOf, indentWidth, isBlankLine, ListMarker, listMarkerOf, ruleRe, sameList,
  startsMarkdownBlock, trimSpaces
} from './MarkdownLines';

// The plain stream scans only incoming text. The static planner records page boundaries without building an AST.
const PLAIN_CHUNK: number = 4096;
const PLAIN_SYNTAX: RegExp = /[*`~#<>|$\\&@\r\0\[]|\]\(|\]:|:\/\/|www\.|---|===/i;
const SPACE: RegExp = /[ \t\n\f]/;
const CHUNK_PADDING: number = 32;
export const STATIC_SLICE_THRESHOLD: number = 48 * 1024;
const TARGET_CHARS: number = 20 * 1024;
const TARGET_LINES: number = 64;
const LINE_PAGE: RegExp = new RegExp(`^(?:[^\n]*\n){1,${TARGET_LINES}}`);
const FLAT_ITEM_LINE: string = '\\d{1,9}[.)](?: [^\\n]*)?\\r?\\n';
const FLAT_BLANK_LINE: string = '[ \\t]*\\r?\\n';
const FLAT_LIST_PAGE: RegExp = new RegExp(
  `^(?:((?:${FLAT_ITEM_LINE}${FLAT_BLANK_LINE}){${TARGET_LINES / 2}})|` +
  `((?:${FLAT_ITEM_LINE}){${TARGET_LINES}})|(?:${FLAT_ITEM_LINE}|${FLAT_BLANK_LINE}){${TARGET_LINES}})`);
const FLAT_LIST_ITEM: RegExp = /^\d{1,9}[.)](?: |\r?\n|$)/;
const CONTEXT_LINE: RegExp = /(?:^|\n)(?: {0,3}(?:```|~~~)| *\d{1,9}[.)](?= |\r?\n|$))/;

function asciiAlnum(code: number): boolean {
  return (code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
}

export class StaticSlice {
  readonly text: string;
  readonly orderedListStart: number | undefined;
  readonly fence: Fence | undefined;
  readonly startsLine: boolean;

  constructor(text: string, orderedListStart?: number, fence?: Fence, startsLine: boolean = true) {
    this.text = text;
    this.orderedListStart = orderedListStart;
    this.fence = fence;
    this.startsLine = startsLine;
  }
}

/** For plain pages, count lines in one native scan and prefer a nearby paragraph break. */
function plainStaticSlices(source: string): StaticSlice[] {
  const slices: StaticSlice[] = [];
  let start: number = 0;
  while (start < source.length) {
    const goal: number = Math.min(start + TARGET_CHARS, source.length);
    const lines: string | undefined = LINE_PAGE.exec(source.slice(start, goal))?.[0];
    let end: number;
    if (lines === undefined) {
      end = graphemeEnd(source, goal, start);
    } else {
      const blank: number = lines.lastIndexOf('\n\n') + 2;
      end = start + (blank > 1 && lines.length - blank <= 256 ? blank : lines.length);
    }
    slices.push(new StaticSlice(source.slice(start, end)));
    start = end;
  }
  return slices;
}

/** Keep the numbering of sibling items, including across blank lines and nested item content. */
class StaticList {
  private first: ListMarker | undefined = undefined;
  private item: ListMarker | undefined = undefined;
  private next: number = 1;
  private blank: boolean = false;
  inItem: boolean = false;

  line(text: string): number | undefined {
    const item: ListMarker | undefined = this.item;
    const first: ListMarker | undefined = this.first;
    this.inItem = false;
    if (this.first !== undefined && isBlankLine(text)) {
      this.blank = true;
      this.inItem = true;
      return undefined;
    }
    // Dedented siblings, not child markers, advance the outer list's number.
    const marker: ListMarker | undefined = ruleRe.test(text) ? undefined : listMarkerOf(text);
    if (item !== undefined && (indentWidth(text) >= item.content ||
      (!this.blank && marker === undefined && !startsMarkdownBlock(text)))) {
      this.blank = false;
      this.inItem = true;
      return undefined;
    }
    const continued: boolean = first !== undefined && marker !== undefined && sameList(first, marker);
    this.blank = false;
    this.item = marker;
    if (!continued) {
      this.first = marker;
      this.next = marker?.num ?? 1;
    }
    if (marker?.ordered !== true) return undefined;
    const number: number = this.next++;
    return continued ? number : undefined;
  }

  /** Scan consecutive flat pages in native regexes, without allocating markers for a multi-megabyte list. */
  flatPages(source: string, start: number, listStart: number | undefined, out: StaticSlice[]): number {
    let pos: number = start;
    // The first item was already counted by line().
    let next: number = this.next - 1;
    while (pos < source.length) {
      const match: RegExpExecArray | null = FLAT_LIST_PAGE.exec(source.slice(pos, pos + TARGET_CHARS));
      if (match === null) break;
      const page: string = match[0];
      const end: number = pos + page.length;
      // A dedented sibling proves the page does not cut through item content.
      if (end !== source.length && !FLAT_LIST_ITEM.test(source.slice(end, end + 13))) break;
      out.push(new StaticSlice(page, listStart));
      if (match[1] !== undefined) next += TARGET_LINES / 2;
      else if (match[2] !== undefined) next += TARGET_LINES;
      else {
        // Irregular spacing: the match guarantees every line is an item or blank.
        for (let at: number = 0; at < page.length; at = page.indexOf('\n', at) + 1) {
          const digit: number = page.charCodeAt(at);
          if (digit >= 48 && digit <= 57) next++;
        }
      }
      listStart = next;
      pos = end;
    }
    if (pos > start) this.next = next;
    return pos;
  }
}

function fenceSlices(source: string, body: number, end: number, fence: Fence, out: StaticSlice[]): void {
  let start: number = body;
  do {
    let cut: number = end;
    if (end - start > TARGET_CHARS) {
      const newline: number = source.slice(start, start + TARGET_CHARS).lastIndexOf('\n');
      cut = newline >= 0 ? start + newline + 1 : graphemeEnd(source, start + TARGET_CHARS, start);
    }
    out.push(new StaticSlice(source.slice(start, cut), undefined, fence, start === body || source.charCodeAt(start - 1) === 10));
    start = cut;
  } while (start < end);
}

let lastSliceSource: string = '';
let lastSlices: StaticSlice[] = [];

/** The context scan is forward-only; code contents skip the Markdown line scan entirely. */
export function staticMarkdownSlices(source: string): StaticSlice[] {
  if (source.length > 0 && source === lastSliceSource) return lastSlices;
  const result: StaticSlice[] = planStaticMarkdownSlices(source);
  lastSliceSource = source;
  lastSlices = result;
  return result;
}

function planStaticMarkdownSlices(source: string): StaticSlice[] {
  if (!CONTEXT_LINE.test(source)) return plainStaticSlices(source);
  const slices: StaticSlice[] = [];
  const list: StaticList = new StaticList();
  let start: number = 0;
  let pos: number = 0;
  let lines: number = 0;
  let listStart: number | undefined = undefined;
  let math: boolean = false;
  while (pos < source.length) {
    const lf: number = source.indexOf('\n', pos);
    const after: number = lf < 0 ? source.length : lf + 1;
    const line: string = source.slice(pos, beforeLineBreak(source, after, pos));
    const continued: number | undefined = math ? undefined : list.line(line);
    const fence: Fence | undefined = math || list.inItem ? undefined : fenceOf(line);
    if (fence !== undefined) {
      const close: FenceEnd | undefined = fence.closingLine(source, after);
      if (close !== undefined && close.after - pos <= TARGET_CHARS) {
        // A short, complete fence can share a Markdown page with its surrounding blocks.
        const size: number = (source.slice(pos, close.after).match(/\n/g)?.length ?? 0) +
          (source.charCodeAt(close.after - 1) === 10 ? 0 : 1);
        if (size <= TARGET_LINES) {
          if (close.after - start > TARGET_CHARS || lines + size > TARGET_LINES) {
            slices.push(new StaticSlice(source.slice(start, pos), listStart));
            start = pos;
            lines = 0;
            listStart = undefined;
          }
          lines += size;
          pos = close.after;
          continue;
        }
      }
      if (pos > start) slices.push(new StaticSlice(source.slice(start, pos), listStart));
      const bodyEnd: number = close === undefined ? source.length : beforeLineBreak(source, close.start, after);
      fenceSlices(source, after, bodyEnd, fence, slices);
      pos = close?.after ?? source.length;
      start = pos;
      lines = 0;
      listStart = undefined;
      continue;
    }
    if (pos > start && (after - start > 2 * TARGET_CHARS ||
      (!list.inItem && (lines >= TARGET_LINES || after - start > TARGET_CHARS)))) {
      slices.push(new StaticSlice(source.slice(start, pos), listStart));
      start = pos;
      lines = 0;
    }
    if (start === pos) {
      listStart = continued;
      if (!math && !list.inItem && FLAT_LIST_ITEM.test(line)) {
        const end: number = list.flatPages(source, pos, listStart, slices);
        if (end > pos) {
          pos = end;
          start = end;
          lines = 0;
          continue;
        }
      }
    }
    if (after - pos > TARGET_CHARS) {
      // A single oversized line has no nearby line boundary. Do not cut its graphemes or the next list marker.
      while (start < after) {
        const cut: number = after - start <= TARGET_CHARS ? after : graphemeEnd(source, start + TARGET_CHARS, start);
        slices.push(new StaticSlice(source.slice(start, cut), listStart));
        listStart = undefined;
        start = cut;
      }
      lines = 0;
    } else {
      lines++;
    }
    if (line.includes('$$')) {
      const trimmed: string = trimSpaces(line);
      if (math) math = !trimmed.endsWith('$$');
      else if (!list.inItem && trimmed.startsWith('$$')) math = trimmed.length < 4 || !trimmed.endsWith('$$');
    }
    pos = after;
  }
  if (start < source.length) slices.push(new StaticSlice(source.slice(start), listStart));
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
      let end: number = graphemeEnd(next, this.start + PLAIN_CHUNK, this.start);
      const limit: number = Math.min(next.length, end + CHUNK_PADDING);
      while (end < limit && (SPACE.test(next.charAt(end - 1)) || SPACE.test(next.charAt(end)))) {
        end = graphemeEnd(next, end + 1, this.start);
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
