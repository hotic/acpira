// Markdown → block AST, ported from apps/ios AcpiraMarkdown/AcpiraMarkdown.swift (apps/android logic/Markdown.kt): the
// subset the webview's streamdown pipeline renders for agent prose. GFM blocks (headings, paragraphs, nested lists with
// task items, quotes, fenced code, tables, rules), display math and the inline set (code, strong, emphasis, strike,
// links, images, autolinks, breaks). Safe against half-streamed syntax: an unclosed fence runs to the end, an unclosed
// delimiter stays literal text (`repairStream` closes the common ones first, as streamdown's remend does). Single-dollar
// math stays off ("$5 and $10"). Task items are GFM's (streamdown draws them; the iOS parser reads
// them as plain text).

import { OversizedPlain, PlainTail, StaticSlice, staticMarkdownSlices, STATIC_SLICE_THRESHOLD } from './OversizedMarkdown';
import {
  beforeLineBreak, closesFence, continuesTable, Fence, FenceEnd, fenceOf, fencePageEnd, FenceSource, fenceText,
  headingRe, indentWidth, isBlankLine, ListMarker, listMarkerOf, mathCloser, ruleRe, sameList, startsMarkdownBlock, startsTable,
  TableHead, trimSpaces
} from './MarkdownLines';
import { inline, MdInline, parseInline } from './MarkdownInline';

export { MdInline, parseInline, plainInline } from './MarkdownInline';

/** One block; `plain` is a streamed paragraph fragment, `slice` is Markdown to parse when mounted. */
export class MdBlock {
  kind: string = 'p';
  level: number = 0;
  inlines: MdInline[] = [];
  // list
  ordered: boolean = false;
  start: number = 1;
  items: MdBlock[][] = [];
  /** Per item: -1 no task box, 0 open, 1 done */
  checks: number[] = [];
  // quote (GitHub alert kind when non-empty: note / tip / important / warning / caution)
  blocks: MdBlock[] = [];
  alert: string = '';
  // code, math
  lang: string = '';
  text: string = '';
  fenceSource: FenceSource | undefined = undefined;
  slice: StaticSlice | undefined = undefined;
  // table: per column 'none', 'left', 'center', 'right'
  align: string[] = [];
  header: MdInline[][] = [];
  rows: MdInline[][][] = [];
}

function block(kind: string): MdBlock {
  const b = new MdBlock();
  b.kind = kind;
  return b;
}

function codeBlock(fence: Fence, text: string, source?: FenceSource): MdBlock {
  const b: MdBlock = block('code');
  b.lang = fence.lang;
  b.text = text;
  b.fenceSource = source;
  return b;
}

const MARKDOWN_CACHE_LIMIT: number = 256;
const markdownCache: Map<string, MdBlock[]> = new Map<string, MdBlock[]>();
const ALERT_MARKER_RE: RegExp = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:[ \t]+(.*)|[ \t]*)$/i;

export function parseMarkdown(source: string): MdBlock[] {
  return new BlockParser(markdownLines(source)).blocks();
}

function trimNewlines(source: string): string {
  if (source.startsWith('\n')) source = source.replace(/^\n+/, '');
  if (source.endsWith('\n')) source = source.slice(0, trimTrailingBreaks(source, source.length));
  return source;
}

/** LRU-cached parse for settled replies. Oversized sources are never cache keys or parsed whole. */
export function parseMarkdownCached(source: string): MdBlock[] {
  if (source.length >= STATIC_SLICE_THRESHOLD) {
    return staticMarkdownSlices(source).map((page: StaticSlice): MdBlock => {
      const slice: MdBlock = block('slice');
      slice.slice = page;
      return slice;
    });
  }
  source = trimNewlines(source);
  const hit: MdBlock[] | undefined = markdownCache.get(source);
  if (hit !== undefined) {
    markdownCache.delete(source);
    markdownCache.set(source, hit);
    return hit;
  }
  const parsed = parseMarkdown(source);
  if (markdownCache.size >= MARKDOWN_CACHE_LIMIT) {
    const oldest = markdownCache.keys().next();
    if (!oldest.done) {
      markdownCache.delete(oldest.value);
    }
  }
  markdownCache.set(source, parsed);
  return parsed;
}

/** A code page is literal; a table page carries the header and delimiter of its logical table. */
export function parseMarkdownSlice(slice: StaticSlice): MdBlock[] {
  const fenceSource: FenceSource | undefined = slice.fenceSource;
  if (fenceSource !== undefined) {
    const fence: Fence = fenceSource.fence;
    return [codeBlock(fence, fenceText(slice.text, fence.indent, slice.startsLine), fenceSource)];
  }
  if (slice.table !== undefined) return [new BlockParser(markdownLines(slice.text)).table(slice.table)];
  const source: string = slice.text;
  const midLine: boolean = !slice.startsLine && source.charCodeAt(0) !== 10;
  const blocks: MdBlock[] = !midLine && source.length < STATIC_SLICE_THRESHOLD ? parseMarkdownCached(source) :
    new BlockParser(markdownLines(trimNewlines(source))).blocks(midLine);
  const first: MdBlock | undefined = blocks[0];
  if (slice.orderedListStart === undefined || first?.kind !== 'list' || !first.ordered || first.start === slice.orderedListStart) {
    return blocks;
  }
  // The same source may be parsed in different lists. Never mutate the cached AST.
  const list: MdBlock = block('list');
  list.ordered = true;
  list.start = slice.orderedListStart;
  list.items = first.items;
  list.checks = first.checks;
  const out: MdBlock[] = blocks.slice();
  out[0] = list;
  return out;
}

function plainFragment(text: string): MdBlock {
  const b: MdBlock = block('plain');
  b.inlines = [inline('text', text)];
  return b;
}

const PROMOTE_AFTER: number = 2048;
const MIN_PROMOTED_PREFIX: number = 512;
const CODE_PAGE_CHARS: number = 8192;

interface SettledCut {
  offset: number;
  line: number;
  blocks: number;
  verifiedThrough: number;
}

function findSettledCut(text: string, lines: string[], starts: number[], blocks: MdBlock[]): SettledCut | undefined {
  let offset: number = 0;
  let line: number = 0;
  let keep: number = 0;
  let cut: number = 0;
  // trimNewlines removes leading LFs; the parsed line lengths no longer include CR from a CRLF.
  while (text.charCodeAt(offset) === 10) offset++;
  for (let i: number = 1; i < starts.length && starts[i] + 2 < lines.length; i++) {
    while (line < starts[i]) {
      offset += lines[line].length;
      if (text.charCodeAt(offset) === 13 && text.charCodeAt(offset + 1) === 10) offset++;
      if (text.charCodeAt(offset) !== 10) return undefined;
      offset++;
      line++;
    }
    if (offset >= MIN_PROMOTED_PREFIX + 2 && text.startsWith('\n\n', offset - 2)) {
      keep = i;
      // Keep the separator in the repair tail, including when it later falls outside the repair lookback.
      cut = offset - 2;
    }
  }
  if (keep === 0) return undefined;
  const prefix: string = text.slice(0, cut);
  const lastKind: string = blocks[keep - 1].kind;
  // A closed fence or display math may contain its own blank lines. Its contents are not inline repair syntax.
  if (hasUnclosedFence(prefix) || (lastKind !== 'code' && lastKind !== 'math' && repairStream(prefix) !== prefix)) return undefined;
  // The first two complete lines of the following block decide the cut (e.g. a table header and delimiter).
  // Validate them too: replacing them with more list items or indentation could reopen the preceding block.
  const endOfFirst: number = text.indexOf('\n', cut + 2);
  const endOfSecond: number = endOfFirst < 0 ? -1 : text.indexOf('\n', endOfFirst + 1);
  return endOfSecond < 0 ? undefined : { offset: cut, line: starts[keep], blocks: keep, verifiedThrough: endOfSecond + 1 };
}

/**
 * Keeps independent top-level blocks and only repairs and splits the unsettled tail. Inside that tail, unchanged
 * deciding lines can still reuse blocks even when the text has not crossed a checkpoint boundary.
 */
export class MarkdownStream {
  private prevLines: string[] = [];
  private prevBlocks: MdBlock[] = [];
  private prevStarts: number[] = [];
  private settledBlocks: MdBlock[] = [];
  private settledPrefixLen: number = 0;
  private verifiedPrefixLen: number = 0;
  private fence: FenceSource | undefined = undefined;
  private midLine: boolean = false;
  private readonly plain: OversizedPlain = new OversizedPlain();
  private sealed: string[] | undefined = undefined;
  private plainBlocks: MdBlock[] = [];
  private source: string = '';
  private rendered: MdBlock[] = [];

  parse(source: string, knownAppend: boolean = false): MdBlock[] {
    if (source === this.source) return this.rendered;
    if (this.settledPrefixLen > 0 && (source.length < this.verifiedPrefixLen ||
      (!knownAppend && !source.startsWith(this.source.slice(0, this.verifiedPrefixLen))))) {
      this.settledBlocks = [];
      this.settledPrefixLen = 0;
      this.verifiedPrefixLen = 0;
      this.fence = undefined;
      this.midLine = false;
      this.clearTail();
    }
    this.source = source;
    if (this.fence !== undefined) return this.continueFence(this.fence);
    const plain: PlainTail | undefined = this.settledPrefixLen === 0 ? this.plain.push(source, knownAppend) : undefined;
    if (plain !== undefined) {
      if (plain.sealed !== this.sealed) {
        this.sealed = plain.sealed;
        this.plainBlocks = [];
      }
      for (let i: number = this.plainBlocks.length; i < plain.sealed.length; i++) {
        this.plainBlocks.push(plainFragment(plain.sealed[i]));
      }
      this.rendered = this.plainBlocks.concat(plainFragment(plain.tail));
      return this.rendered;
    }
    if (this.sealed !== undefined) {
      this.sealed = undefined;
      this.plainBlocks = [];
    }
    return this.parseTail();
  }

  private parseTail(): MdBlock[] {
    const rawTail: string = this.source.slice(this.settledPrefixLen);
    const next: string[] = markdownLines(trimNewlines(repairStream(rawTail)));
    let same: number = 0;
    const common: number = Math.min(next.length, this.prevLines.length);
    while (same < common && next[same] === this.prevLines[same]) {
      same++;
    }
    let keep: number = 0;
    while (keep + 1 < this.prevStarts.length && this.prevStarts[keep + 1] + 1 < same) {
      keep++;
    }
    const parser: BlockParser = new BlockParser(next);
    parser.i = keep < this.prevStarts.length ? this.prevStarts[keep] : 0;
    const tail: MdBlock[] = parser.blocks();
    this.prevLines = next;
    this.prevBlocks = keep === 0 ? tail : this.prevBlocks.slice(0, keep).concat(tail);
    this.prevStarts = keep === 0 ? parser.starts : this.prevStarts.slice(0, keep).concat(parser.starts);
    const fence: Fence | undefined = parser.openFence;
    if (fence !== undefined && rawTail.length > CODE_PAGE_CHARS) {
      const openLine: number = this.prevStarts[this.prevStarts.length - 1];
      let at: number = 0;
      while (rawTail.charCodeAt(at) === 10) at++;
      for (let line: number = 0; line < openLine; line++) at = rawTail.indexOf('\n', at) + 1;
      const body: number = rawTail.indexOf('\n', at) + 1;
      if (body > 0) {
        this.settledBlocks = this.settledBlocks.concat(this.prevBlocks.slice(0, -1));
        this.settledPrefixLen += body;
        this.verifiedPrefixLen = Math.max(this.verifiedPrefixLen, this.settledPrefixLen);
        const fenceSource: FenceSource = new FenceSource(fence, this.source, this.settledPrefixLen, this.source.length);
        this.fence = fenceSource;
        this.clearTail();
        this.plain.reset();
        return this.continueFence(fenceSource);
      }
    }
    if (rawTail.length > PROMOTE_AFTER && this.prevStarts.length > 1) this.promote(rawTail);
    this.rendered = this.settledPrefixLen === 0 ? this.prevBlocks : this.settledBlocks.concat(this.prevBlocks);
    return this.rendered;
  }

  private clearTail(): void {
    this.prevLines = [];
    this.prevStarts = [];
    this.prevBlocks = [];
  }

  private continueFence(source: FenceSource): MdBlock[] {
    const fence: Fence = source.fence;
    const raw: string = this.source.slice(this.settledPrefixLen);
    // A fragment of a line we already know is code cannot turn into a closing marker.
    const firstLine: number = this.midLine ? raw.indexOf('\n') + 1 : 0;
    const close: FenceEnd | undefined = this.midLine && firstLine === 0 ? undefined : fence.closingLine(raw, firstLine);
    const bodyEnd: number = close === undefined ? trimTrailingBreaks(raw, raw.length) : beforeLineBreak(raw, close.start, 0);
    source.update(this.source, this.settledPrefixLen + bodyEnd);
    let safeEnd: number = bodyEnd;
    if (close === undefined && bodyEnd === raw.length && bodyEnd > CODE_PAGE_CHARS) {
      const lastLine: number = raw.lastIndexOf('\n') + 1;
      // Keep a possible closer and its preceding separator mutable until that line is decided.
      if ((!this.midLine || lastLine > 0) && fence.couldClose(raw.slice(lastLine))) {
        safeEnd = beforeLineBreak(raw, lastLine, 0);
      } else {
        const last: number = raw.charCodeAt(bodyEnd - 1);
        if (last >= 0xd800 && last <= 0xdbff) safeEnd--;
      }
    }
    let cut: number = 0;
    while (safeEnd - cut > CODE_PAGE_CHARS) {
      const end: number = fencePageEnd(raw, cut, safeEnd, CODE_PAGE_CHARS);
      // The last grapheme may still grow, and a trailing line break may become part of the closer.
      if (end >= safeEnd) break;
      this.settledBlocks.push(codeBlock(fence, fenceText(raw.slice(cut, end), fence.indent, !this.midLine), source));
      cut = end;
      this.midLine = raw.charCodeAt(cut - 1) !== 10;
    }
    if (cut > 0) this.verifiedPrefixLen = Math.max(this.verifiedPrefixLen, this.settledPrefixLen + safeEnd);
    const live: MdBlock = codeBlock(fence, fenceText(raw.slice(cut, bodyEnd), fence.indent, !this.midLine), source);
    if (close !== undefined && raw.charCodeAt(close.after - 1) === 10) {
      this.settledBlocks.push(live);
      this.settledPrefixLen += close.after;
      this.verifiedPrefixLen = this.settledPrefixLen;
      this.fence = undefined;
      this.midLine = false;
      return this.parseTail();
    }
    this.settledPrefixLen += cut;
    this.rendered = this.settledBlocks.concat(live);
    return this.rendered;
  }

  private promote(text: string): void {
    const cut: SettledCut | undefined = findSettledCut(text, this.prevLines, this.prevStarts, this.prevBlocks);
    if (cut === undefined) return;
    this.verifiedPrefixLen = this.settledPrefixLen + cut.verifiedThrough;
    this.settledPrefixLen += cut.offset;
    this.settledBlocks = this.settledBlocks.concat(this.prevBlocks.slice(0, cut.blocks));
    this.prevBlocks = this.prevBlocks.slice(cut.blocks);
    this.prevLines = this.prevLines.slice(cut.line);
    this.prevStarts = this.prevStarts.slice(cut.blocks).map((line: number): number => line - cut.line);
    this.plain.reset();
  }
}

function trimTrailingBreaks(text: string, end: number): number {
  while (text.charCodeAt(end - 1) === 10) end = beforeLineBreak(text, end, 0);
  return end;
}

export function markdownLines(source: string): string[] {
  return source.replace(/\r\n/g, '\n').split('\n');
}

// The parser's patterns, compiled once: they run on every line of a streamed reply on every patch
const taskRe = /^\[([ xX])\](?:[ \t]+|$)/;

function cells(line: string): string[] {
  let s = trimSpaces(line);
  if (s.startsWith('|')) {
    s = s.slice(1);
  }
  if (s.endsWith('|') && !s.endsWith('\\|')) {
    s = s.slice(0, -1);
  }
  // Split on unescaped pipes outside inline code
  const out: string[] = [];
  let cell = '';
  let inCode = false;
  let prev = ' ';
  for (let i = 0; i < s.length; i++) {
    const c = s.charAt(i);
    if (c === '`') {
      inCode = !inCode;
    }
    if (c === '|' && !inCode && prev !== '\\') {
      out.push(cell);
      cell = '';
    } else {
      cell += c;
    }
    prev = c;
  }
  out.push(cell);
  return out.map((c: string) => trimSpaces(c).split('\\|').join('|'));
}

class BlockParser {
  i: number = 0;
  starts: number[] = [];
  openFence: Fence | undefined = undefined;
  private lines: string[];

  constructor(lines: string[]) {
    this.lines = lines;
  }

  blocks(firstLineIsProse: boolean = false): MdBlock[] {
    const out: MdBlock[] = [];
    const lines = this.lines;
    while (this.i < lines.length) {
      const line = lines[this.i];
      if (isBlankLine(line)) {
        this.i++;
        continue;
      }
      const start = this.i;
      // A cut inside a line cannot turn its remainder into a fence, list item or other block opener.
      if (firstLineIsProse && start === 0) {
        const p: MdBlock = this.paragraph();
        if (!p.inlines.every(isBlankInline)) out.push(p);
        continue;
      }
      const f = fenceOf(line);
      if (f !== undefined) {
        this.starts.push(start);
        out.push(this.fencedCode(f));
        continue;
      }
      const close: string | undefined = mathCloser(line);
      if (close !== undefined) {
        this.starts.push(start);
        out.push(this.math(close));
        continue;
      }
      const h = line.match(headingRe);
      if (h !== null) {
        const b = block('heading');
        b.level = h[1].length;
        b.inlines = parseInline(h[2] ?? '');
        this.starts.push(start);
        out.push(b);
        this.i++;
        continue;
      }
      if (ruleRe.test(line)) {
        this.starts.push(start);
        out.push(block('rule'));
        this.i++;
        continue;
      }
      if (line.replace(/^ +/, '').startsWith('>')) {
        this.starts.push(start);
        out.push(this.quote());
        continue;
      }
      if (listMarkerOf(line) !== undefined) {
        this.starts.push(start);
        out.push(this.list());
        continue;
      }
      if (this.i + 1 < lines.length && startsTable(line, lines[this.i + 1])) {
        this.starts.push(start);
        const head: TableHead = new TableHead(line, lines[this.i + 1]);
        this.i += 2;
        out.push(this.table(head));
        continue;
      }
      const p = this.paragraph();
      // A paragraph of nothing but `<br>` tags adds no block (a model stuck repeating the tag)
      if (p.inlines.every(isBlankInline)) {
        continue;
      }
      this.starts.push(start);
      out.push(p);
    }
    return out;
  }

  private fencedCode(f: Fence): MdBlock {
    const lines = this.lines;
    this.i++;
    const body: string[] = [];
    while (this.i < lines.length) {
      const line: string = lines[this.i++];
      if (closesFence(line, f)) return codeBlock(f, body.join('\n'));
      let drop: number = 0;
      while (drop < f.indent && line.charAt(drop) === ' ') drop++;
      body.push(line.slice(drop));
    }
    this.openFence = f;
    return codeBlock(f, body.join('\n'));
  }

  private math(close: string): MdBlock {
    const lines = this.lines;
    const start: number = this.i;
    let first = trimSpaces(lines[this.i]).slice(2);
    const b = block('math');
    if (first.endsWith(close)) {
      first = first.slice(0, -2);
      this.i++;
      b.text = trimSpaces(first);
      return b;
    }
    const body: string[] = first.length === 0 ? [] : [first];
    this.i++;
    while (this.i < lines.length) {
      const tl = trimSpaces(lines[this.i]);
      if (close === '\\]' && (tl.length === 0 || tl.startsWith('\\[') || fenceOf(lines[this.i]) !== undefined)) break;
      if (tl.endsWith(close)) {
        const rest = tl.slice(0, -2);
        if (rest.length > 0) {
          body.push(rest);
        }
        this.i++;
        b.text = body.join('\n').trim();
        return b;
      }
      body.push(lines[this.i]);
      this.i++;
    }
    if (close === '\\]') {
      this.i = start;
      return this.paragraph();
    }
    b.text = body.join('\n').trim();
    return b;
  }

  private quote(): MdBlock {
    const lines = this.lines;
    const inner: string[] = [];
    while (this.i < lines.length) {
      const line = lines[this.i];
      const stripped = line.replace(/^ +/, '');
      if (stripped.startsWith('>')) {
        let rest = stripped.slice(1);
        if (rest.startsWith(' ')) {
          rest = rest.slice(1);
        }
        inner.push(rest);
        this.i++;
      } else if (!isBlankLine(line) && inner.length > 0 && !isBlankLine(inner[inner.length - 1]) && !startsMarkdownBlock(line)) {
        // Lazy continuation of the quoted paragraph
        inner.push(line);
        this.i++;
      } else {
        break;
      }
    }
    const b = block('quote');
    let first: number = -1;
    for (let idx: number = 0; idx < inner.length; idx++) {
      if (!isBlankLine(inner[idx])) {
        first = idx;
        break;
      }
    }
    if (first >= 0) {
      const m = ALERT_MARKER_RE.exec(inner[first]);
      if (m !== null) {
        b.alert = m[1].toLowerCase();
        const rest: string = m[2] ?? '';
        if (isBlankLine(rest)) {
          inner.splice(first, 1);
        } else {
          inner[first] = rest;
        }
      }
    }
    b.blocks = new BlockParser(inner).blocks();
    return b;
  }

  private list(): MdBlock {
    const lines = this.lines;
    const first = listMarkerOf(lines[this.i]) as ListMarker;
    const b = block('list');
    b.ordered = first.ordered;
    b.start = first.num;
    while (this.i < lines.length) {
      const m = listMarkerOf(lines[this.i]);
      if (m === undefined || !sameList(first, m)) {
        break;
      }
      // The item's first line, dedented to its content column; a GFM task box leads it
      let head = lines[this.i].slice(Math.min(m.content, lines[this.i].length));
      const task = head.match(taskRe);
      let check = -1;
      if (task !== null) {
        check = task[1] === ' ' ? 0 : 1;
        head = head.slice(task[0].length);
      }
      const body: string[] = [head];
      this.i++;
      let blankRun = false;
      while (this.i < lines.length) {
        const line = lines[this.i];
        if (isBlankLine(line)) {
          body.push('');
          blankRun = true;
          this.i++;
          continue;
        }
        if (indentWidth(line) >= m.content) {
          body.push(line.slice(Math.min(m.content, line.length)));
          blankRun = false;
          this.i++;
          continue;
        }
        // A sibling or an outer block ends the item; a lazy line continues its paragraph
        if (blankRun || listMarkerOf(line) !== undefined || startsMarkdownBlock(line)) {
          break;
        }
        body.push(trimSpaces(line));
        this.i++;
      }
      while (body.length > 0 && isBlankLine(body[body.length - 1])) {
        body.pop();
      }
      b.items.push(new BlockParser(body).blocks());
      b.checks.push(check);
      // A blank line between items keeps the list going; anything else stops it
      let j = this.i;
      while (j < lines.length && isBlankLine(lines[j])) {
        j++;
      }
      const next = j < lines.length ? listMarkerOf(lines[j]) : undefined;
      if (next !== undefined && next.ordered === first.ordered && next.indent < first.content) {
        this.i = j;
      } else {
        break;
      }
    }
    return b;
  }

  table(head: TableHead): MdBlock {
    const lines = this.lines;
    const b = block('table');
    b.header = cells(head.header).map((c: string) => parseInline(c));
    b.align = cells(head.delimiter).map((spec: string) => {
      if (spec.startsWith(':') && spec.endsWith(':')) {
        return 'center';
      }
      if (spec.startsWith(':')) {
        return 'left';
      }
      return spec.endsWith(':') ? 'right' : 'none';
    });
    while (this.i < lines.length && continuesTable(lines[this.i])) {
      const row = cells(lines[this.i]).map((c: string) => parseInline(c));
      // Rows take the header's width
      while (row.length < b.header.length) {
        row.push([]);
      }
      b.rows.push(row.slice(0, b.header.length));
      this.i++;
    }
    return b;
  }

  private paragraph(): MdBlock {
    const lines = this.lines;
    const text: string[] = [lines[this.i]];
    this.i++;
    while (this.i < lines.length && !isBlankLine(lines[this.i]) && !startsMarkdownBlock(lines[this.i])) {
      if (this.i + 1 < lines.length && startsTable(lines[this.i], lines[this.i + 1])) {
        break;
      }
      text.push(lines[this.i]);
      this.i++;
    }
    const b = block('p');
    b.inlines = parseInline(text.map((l: string) => l.replace(/^ +/, '')).join('\n'));
    return b;
  }
}

function isBlankInline(i: MdInline): boolean {
  return i.kind === 'br' || (i.kind === 'text' && i.text.trim().length === 0);
}

function hasUnclosedFence(text: string): boolean {
  if (!text.includes('```') && !text.includes('~~~')) return false;
  const open: RegExp = /(?:^|\n) {0,3}(?:```|~~~)/g;
  let match: RegExpExecArray | null = open.exec(text);
  while (match !== null) {
    const start: number = match.index + (match[0].startsWith('\n') ? 1 : 0);
    const lf: number = text.indexOf('\n', open.lastIndex);
    const body: number = lf < 0 ? text.length : lf + 1;
    const fence: Fence | undefined = fenceOf(text.slice(start, beforeLineBreak(text, body, start)));
    if (fence !== undefined) {
      if (body === text.length) return true;
      const close: FenceEnd | undefined = fence.closingLine(text, body);
      if (close === undefined) return true;
      if (close.after === text.length) return false;
      open.lastIndex = close.after - 1;
    }
    match = open.exec(text);
  }
  return false;
}

/**
 * Repair the last paragraph of a stream outside an open fence: close unfinished emphasis and code spans or show an
 * unfinished link's label. Finished text is never repaired, so a literal stays literal once the stream ends.
 */
export function repairStream(text: string): string {
  const floor: number = Math.max(0, text.length - 8192);
  const suffix: string = text.slice(floor);
  const blank: number = suffix.lastIndexOf('\n\n');
  // No known paragraph boundary inside the repair budget: let the parser treat incomplete markers as literal.
  if (blank < 0 && floor > 0) return text;
  const start: number = blank < 0 ? 0 : floor + blank + 2;
  let tail: string = text.slice(start);
  if (!/[`*~\[]/.test(tail)) return text;
  if (hasUnclosedFence(text)) return text;
  const head: string = text.slice(0, start);
  // An unfinished link: `[label](partial` or `[label]` with nothing after it yet
  if (tail.includes('[')) tail = tail.replace(/\[([^\]\n]*)\]\([^)\n]*$/, '$1').replace(/\[([^\]\n]*)$/, '$1');
  // Code spans first: markers inside an open span are code, not emphasis
  const ticks = (tail.match(/`/g) ?? []).length;
  if (ticks % 2 === 1) {
    return head + tail + '`';
  }
  const bare = tail.replace(/`[^`]*`/g, '');
  let close = '';
  if ((bare.match(/\*\*/g) ?? []).length % 2 === 1) {
    close += '**';
  }
  if ((bare.match(/~~/g) ?? []).length % 2 === 1) {
    close += '~~';
  }
  const singles = bare.replace(/\*\*/g, '').replace(/^\s*[*-]\s/gm, '');
  if ((singles.match(/\*/g) ?? []).length % 2 === 1 && !/\*\s*$/.test(tail)) {
    close = '*' + close;
  }
  if (close.length > 0 && /\S$/.test(tail)) {
    return head + tail + close;
  }
  return head + tail;
}
