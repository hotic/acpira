import { graphemeEnd } from './Grapheme';
import { inlineSafeEnd } from './MarkdownInline';
import {
  beforeLineBreak, continuesTable, Fence, FenceEnd, fenceOf, fencePageEnd, FenceSource, indentWidth, isBlankLine,
  ListMarker, listMarkerOf, mathCloser, ruleRe, sameList, startsMarkdownBlock, startsTable, TableHead, trimSpaces
} from './MarkdownLines';

// The plain stream scans only incoming text. The static planner records page boundaries without building an AST.
const PLAIN_CHUNK: number = 4096;
const PLAIN_SYNTAX: RegExp = /[*`~#<>|$\\&@\r\0\[]|\]\(|\]:|:\/\/|www\.|---|===/i;
const BODY_BREAK: RegExp = /[_\n]/;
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
  readonly fenceSource: FenceSource | undefined;
  readonly startsLine: boolean;
  readonly table: TableHead | undefined;

  constructor(text: string, orderedListStart?: number, fenceSource?: FenceSource, startsLine: boolean = true, table?: TableHead) {
    this.text = text;
    this.orderedListStart = orderedListStart;
    this.fenceSource = fenceSource;
    this.startsLine = startsLine;
    this.table = table;
  }
}

function proseSlice(source: string, start: number, end: number, listStart?: number): StaticSlice {
  return new StaticSlice(source.slice(start, end), listStart, undefined, start === 0 || source.charCodeAt(start - 1) === 10);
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
    end = inlineSafeEnd(source, start, end);
    slices.push(proseSlice(source, start, end));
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
  const full: FenceSource = new FenceSource(fence, source, body, end);
  let start: number = body;
  do {
    const cut: number = Math.min(end, fencePageEnd(source, start, end, TARGET_CHARS));
    out.push(new StaticSlice(source.slice(start, cut), undefined, full, start === body || source.charCodeAt(start - 1) === 10));
    start = cut;
  } while (start < end);
}

function lineAfter(source: string, start: number): number {
  const lf: number = source.indexOf('\n', start);
  return lf < 0 ? source.length : lf + 1;
}

/** Page the body at row boundaries. Every page reuses the same header and alignment source. */
function tableSlices(source: string, body: number, table: TableHead, out: StaticSlice[]): number {
  let start: number = body;
  let pos: number = body;
  let rows: number = 0;
  while (pos < source.length) {
    const after: number = lineAfter(source, pos);
    if (!continuesTable(source.slice(pos, beforeLineBreak(source, after, pos)))) break;
    if (rows >= TARGET_LINES || (pos > start && after - start > TARGET_CHARS)) {
      out.push(new StaticSlice(source.slice(start, pos), undefined, undefined, true, table));
      start = pos;
      rows = 0;
    }
    rows++;
    pos = after;
  }
  out.push(new StaticSlice(source.slice(start, pos), undefined, undefined, true, table));
  return pos;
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
  if (!CONTEXT_LINE.test(source) && !source.includes('|')) return plainStaticSlices(source);
  const slices: StaticSlice[] = [];
  const list: StaticList = new StaticList();
  let start: number = 0;
  let pos: number = 0;
  let lines: number = 0;
  let listStart: number | undefined = undefined;
  let math: string | undefined = undefined;
  let safeAfter: number = 0;
  while (pos < source.length) {
    const atLineStart: boolean = pos === 0 || source.charCodeAt(pos - 1) === 10;
    const after: number = lineAfter(source, pos);
    const line: string = source.slice(pos, beforeLineBreak(source, after, pos));
    if (math === '\\]' && (isBlankLine(line) || trimSpaces(line).startsWith('\\[') || fenceOf(line) !== undefined)) math = undefined;
    const topLevel: boolean = atLineStart && math === undefined;
    const continued: number | undefined = topLevel ? list.line(line) : undefined;
    const fence: Fence | undefined = topLevel && !list.inItem ? fenceOf(line) : undefined;
    if (fence !== undefined) {
      const close: FenceEnd | undefined = fence.closingLine(source, after);
      if (close !== undefined && close.after - pos <= TARGET_CHARS) {
        // A short, complete fence can share a Markdown page with its surrounding blocks.
        const size: number = (source.slice(pos, close.after).match(/\n/g)?.length ?? 0) +
          (source.charCodeAt(close.after - 1) === 10 ? 0 : 1);
        if (size <= TARGET_LINES) {
          if (close.after - start > TARGET_CHARS || lines + size > TARGET_LINES) {
            slices.push(proseSlice(source, start, pos, listStart));
            start = pos;
            lines = 0;
            listStart = undefined;
          }
          lines += size;
          pos = close.after;
          continue;
        }
      }
      if (pos > start) slices.push(proseSlice(source, start, pos, listStart));
      const bodyEnd: number = close === undefined ? source.length : beforeLineBreak(source, close.start, after);
      fenceSlices(source, after, bodyEnd, fence, slices);
      pos = close?.after ?? source.length;
      start = pos;
      lines = 0;
      listStart = undefined;
      continue;
    }
    if (topLevel && !list.inItem && after < source.length && line.includes('|') &&
      !startsMarkdownBlock(line) && listMarkerOf(line) === undefined) {
      const body: number = lineAfter(source, after);
      const delimiter: string = source.slice(after, beforeLineBreak(source, body, after));
      if (startsTable(line, delimiter)) {
        if (pos > start) slices.push(proseSlice(source, start, pos, listStart));
        pos = tableSlices(source, body, new TableHead(line, delimiter), slices);
        start = pos;
        lines = 0;
        listStart = undefined;
        continue;
      }
    }
    if (pos > start && pos >= safeAfter && (after - start > 2 * TARGET_CHARS ||
      (!list.inItem && (lines >= TARGET_LINES || after - start > TARGET_CHARS)))) {
      safeAfter = inlineSafeEnd(source, start, pos);
      if (safeAfter === pos) {
        slices.push(proseSlice(source, start, pos, listStart));
        start = pos;
        lines = 0;
      }
    }
    if (start === pos) {
      listStart = continued;
      if (topLevel && !list.inItem && FLAT_LIST_ITEM.test(line)) {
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
      // An oversized inline is atomic, even if its closer appears on the next line of the paragraph.
      while (start < after) {
        const goal: number = after - start <= TARGET_CHARS ? after : graphemeEnd(source, start + TARGET_CHARS, start);
        const cut: number = inlineSafeEnd(source, start, goal);
        slices.push(proseSlice(source, start, cut, listStart));
        listStart = undefined;
        start = cut;
      }
      lines = 0;
    } else {
      lines++;
    }
    if (atLineStart && (line.includes('$$') || line.includes('\\[') || line.includes('\\]'))) {
      const trimmed: string = trimSpaces(line);
      if (math !== undefined) {
        if (trimmed.endsWith(math)) math = undefined;
      } else if (!list.inItem) {
        const close: string | undefined = mathCloser(trimmed);
        if (close !== undefined && !trimmed.slice(2).endsWith(close)) math = close;
      }
    }
    pos = Math.max(after, start);
  }
  if (start < source.length) slices.push(proseSlice(source, start, source.length, listStart));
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
    const incoming: string = source.slice(start);
    const match: RegExpExecArray | null = PLAIN_SYNTAX.exec(incoming);
    if (match !== null) return this.reject(start + match.index + match[0].length);
    // After a plain line starts, only an underscore or a newline needs the per-character state machine.
    if (this.line === Line.Body && !BODY_BREAK.test(incoming)) {
      this.checked = source.length;
      return true;
    }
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
