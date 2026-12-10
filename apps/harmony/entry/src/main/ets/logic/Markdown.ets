// Markdown → block AST, ported from apps/ios AcpiraMarkdown/AcpiraMarkdown.swift (apps/android logic/Markdown.kt): the
// subset the webview's streamdown pipeline renders for agent prose. GFM blocks (headings, paragraphs, nested lists with
// task items, quotes, fenced code, tables, rules), `$$` display math and the inline set (code, strong, emphasis, strike,
// links, images, autolinks, breaks). Safe against half-streamed syntax: an unclosed fence runs to the end, an unclosed
// delimiter stays literal text (`repairStream` closes the common ones first, as streamdown's remend does). Single-dollar
// math stays off, like the webview ("$5 and $10"). Task items are GFM's (streamdown draws them; the iOS parser reads
// them as plain text).

import { OversizedPlain, PlainTail, StaticSlice, staticMarkdownSlices, STATIC_SLICE_THRESHOLD } from './OversizedMarkdown';
import {
  beforeLineBreak, closesFence, Fence, FenceEnd, fenceOf, fenceText, headingRe, indentWidth, isBlankLine,
  ListMarker, listMarkerOf, ruleRe, sameList, startsMarkdownBlock, trimSpaces
} from './MarkdownLines';

/** Inline content; `kind`: text, code, strong, em, strike, link, image, br */
export class MdInline {
  kind: string = 'text';
  text: string = '';
  url: string = '';
  children: MdInline[] = [];
}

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
  // quote
  blocks: MdBlock[] = [];
  // code, math
  lang: string = '';
  text: string = '';
  slice: StaticSlice | undefined = undefined;
  // table: per column 'none', 'left', 'center', 'right'
  align: string[] = [];
  header: MdInline[][] = [];
  rows: MdInline[][][] = [];
}

function inline(kind: string, text: string): MdInline {
  const i = new MdInline();
  i.kind = kind;
  i.text = text;
  return i;
}

function styled(kind: string, children: MdInline[], url: string = ''): MdInline {
  const i = new MdInline();
  i.kind = kind;
  i.children = children;
  i.url = url;
  return i;
}

function block(kind: string): MdBlock {
  const b = new MdBlock();
  b.kind = kind;
  return b;
}

function codeBlock(fence: Fence, text: string): MdBlock {
  const b: MdBlock = block('code');
  b.lang = fence.lang;
  b.text = text;
  return b;
}

const MARKDOWN_CACHE_LIMIT: number = 256;
const markdownCache: Map<string, MdBlock[]> = new Map<string, MdBlock[]>();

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

/** A code page has no Markdown syntax. A list continuation overrides only the leading list's start. */
export function parseMarkdownSlice(slice: StaticSlice): MdBlock[] {
  if (slice.fence !== undefined) return [codeBlock(slice.fence, fenceText(slice.text, slice.fence.indent, slice.startsLine))];
  const source: string = slice.text;
  const blocks: MdBlock[] = source.length < STATIC_SLICE_THRESHOLD ? parseMarkdownCached(source) : parseMarkdown(trimNewlines(source));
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
const CODE_PAGE_CHARS: number = 4096;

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
  private fence: Fence | undefined = undefined;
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
        this.fence = fence;
        this.clearTail();
        this.plain.reset();
        return this.continueFence(fence);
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

  private continueFence(fence: Fence): MdBlock[] {
    const raw: string = this.source.slice(this.settledPrefixLen);
    const close: FenceEnd | undefined = fence.closingLine(raw, 0);
    const closed: boolean = close !== undefined && raw.charCodeAt(close.after - 1) === 10;
    const bodyEnd: number = close === undefined ? trimTrailingBreaks(raw, raw.length) : beforeLineBreak(raw, close.start, 0);
    // A marker at EOF is tentative. A following complete body line makes the separator on a frozen page safe.
    const through: number = bodyEnd === 0 ? 0 : raw.lastIndexOf('\n', bodyEnd - 1) + 1;
    const safeEnd: number = closed ? bodyEnd : trimTrailingBreaks(raw, through);
    let cut: number = 0;
    while (safeEnd - cut > CODE_PAGE_CHARS) {
      const goal: number = cut + CODE_PAGE_CHARS;
      const local: number = raw.slice(cut, goal).lastIndexOf('\n');
      const lf: number = local < 0 ? raw.indexOf('\n', goal) : cut + local;
      if (lf < 0 || lf + 1 >= safeEnd) break;
      this.settledBlocks.push(codeBlock(fence, fenceText(raw.slice(cut, lf + 1), fence.indent, true)));
      cut = lf + 1;
    }
    this.verifiedPrefixLen = Math.max(this.verifiedPrefixLen, this.settledPrefixLen + (cut > 0 ? through : 0));
    const live: MdBlock = codeBlock(fence, fenceText(raw.slice(cut, bodyEnd), fence.indent, true));
    if (closed && close !== undefined) {
      this.settledBlocks.push(live);
      this.settledPrefixLen += close.after;
      this.verifiedPrefixLen = this.settledPrefixLen;
      this.fence = undefined;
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

/** Plain text of inline content (copy, alt text) */
export function plainInline(inlines: MdInline[]): string {
  let out = '';
  for (const i of inlines) {
    if (i.kind === 'text' || i.kind === 'code' || i.kind === 'image') {
      out += i.text;
    } else if (i.kind === 'br') {
      out += '\n';
    } else {
      out += plainInline(i.children);
    }
  }
  return out;
}

// The parser's patterns, compiled once: they run on every line of a streamed reply on every patch
const tableDelimiterRe = /^ {0,3}\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$/;
const autolinkRe = /^[a-zA-Z][a-zA-Z0-9+.-]{1,31}:[^\s<>]*$/;
const bareUrlRe = /^(?:https?:\/\/|www\.)[^\s<]+/;
const taskRe = /^\[([ xX])\](?:[ \t]+|$)/;

function isTableDelimiter(line: string): boolean {
  return tableDelimiterRe.test(line) && line.includes('-');
}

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

  blocks(): MdBlock[] {
    const out: MdBlock[] = [];
    const lines = this.lines;
    while (this.i < lines.length) {
      const line = lines[this.i];
      if (isBlankLine(line)) {
        this.i++;
        continue;
      }
      const start = this.i;
      const f = fenceOf(line);
      if (f !== undefined) {
        this.starts.push(start);
        out.push(this.fencedCode(f));
        continue;
      }
      if (trimSpaces(line).startsWith('$$')) {
        this.starts.push(start);
        out.push(this.math());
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
      if (this.i + 1 < lines.length && line.includes('|') && isTableDelimiter(lines[this.i + 1])) {
        this.starts.push(start);
        out.push(this.table());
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

  private math(): MdBlock {
    const lines = this.lines;
    let first = trimSpaces(lines[this.i]).slice(2);
    const b = block('math');
    // `$$ x $$` on one line
    if (first.endsWith('$$') && first.length >= 2) {
      first = first.slice(0, -2);
      this.i++;
      b.text = trimSpaces(first);
      return b;
    }
    const body: string[] = first.length === 0 ? [] : [first];
    this.i++;
    while (this.i < lines.length) {
      const tl = trimSpaces(lines[this.i]);
      if (tl.endsWith('$$')) {
        const rest = tl.slice(0, -2);
        if (rest.length > 0) {
          body.push(rest);
        }
        this.i++;
        break;
      }
      body.push(lines[this.i]);
      this.i++;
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

  private table(): MdBlock {
    const lines = this.lines;
    const b = block('table');
    b.header = cells(lines[this.i]).map((c: string) => parseInline(c));
    b.align = cells(lines[this.i + 1]).map((spec: string) => {
      if (spec.startsWith(':') && spec.endsWith(':')) {
        return 'center';
      }
      if (spec.startsWith(':')) {
        return 'left';
      }
      return spec.endsWith(':') ? 'right' : 'none';
    });
    this.i += 2;
    while (this.i < lines.length && !isBlankLine(lines[this.i]) && !startsMarkdownBlock(lines[this.i])) {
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
      if (this.i + 1 < lines.length && lines[this.i].includes('|') && isTableDelimiter(lines[this.i + 1])) {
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

export function parseInline(text: string): MdInline[] {
  return mergeText(new InlineParser(text).parse(''));
}

/** Adjacent text runs joined into one */
function mergeText(items: MdInline[]): MdInline[] {
  const out: MdInline[] = [];
  for (const item of items) {
    const prev = out.length > 0 ? out[out.length - 1] : undefined;
    if (item.kind === 'text' && prev !== undefined && prev.kind === 'text') {
      out[out.length - 1] = inline('text', prev.text + item.text);
    } else if (item.kind === 'text' && item.text.length === 0) {
      continue;
    } else {
      out.push(item);
    }
  }
  return out;
}

const punctuation = '!"#$%&\'()*+,-./:;<=>?@[\\]^_`{|}~';
const urlTrail = '.,:;!?)"\'*_~';
const cjkStop = '，。；：！？、）》」』';

function letterOrNumber(c: string): boolean {
  return /[\p{L}\p{N}]/u.test(c);
}

function isSpace(c: string): boolean {
  return /\s/.test(c);
}

class InlineParser {
  i: number = 0;
  private chars: string;

  constructor(chars: string) {
    this.chars = chars;
  }

  /** Parses until the closing delimiter `close` (consumed by the caller) or the end */
  parse(close: string): MdInline[] {
    const chars = this.chars;
    const out: MdInline[] = [];
    let text = '';
    const flush = () => {
      if (text.length > 0) {
        out.push(inline('text', text));
        text = '';
      }
    };
    while (this.i < chars.length) {
      if (close.length > 0 && chars.startsWith(close, this.i)) {
        flush();
        return out;
      }
      const c = chars.charAt(this.i);
      // Escapes
      if (c === '\\' && this.i + 1 < chars.length) {
        const n = chars.charAt(this.i + 1);
        if (n === '\n') {
          flush();
          out.push(inline('br', ''));
          this.i += 2;
          continue;
        }
        if (punctuation.includes(n)) {
          text += n;
          this.i += 2;
          continue;
        }
      }
      // Hard break: two trailing spaces; a soft break renders as a space
      if (c === '\n') {
        if (text.endsWith('  ')) {
          text = text.slice(0, -2);
          flush();
          out.push(inline('br', ''));
        } else if (text.length === 0 && out.length > 0 && out[out.length - 1].kind === 'br') {
          // A newline right after a break starts the next line without a leading space
        } else {
          text = text.replace(/ +$/, '') + ' ';
        }
        this.i++;
        while (this.i < chars.length && chars.charAt(this.i) === ' ') {
          this.i++;
        }
        continue;
      }
      if (c === '`') {
        const code = this.codeSpan();
        if (code !== undefined) {
          flush();
          out.push(inline('code', code));
          continue;
        }
      }
      if (c === '!' && chars.charAt(this.i + 1) === '[') {
        const image = this.imageAt();
        if (image !== undefined) {
          flush();
          out.push(image);
          continue;
        }
      }
      if (c === '[') {
        const link = this.linkAt();
        if (link !== undefined) {
          flush();
          out.push(link);
          continue;
        }
      }
      if (c === '<') {
        const width = this.htmlBreak();
        if (width !== undefined) {
          flush();
          out.push(inline('br', ''));
          this.i += width;
          continue;
        }
        const auto = this.autolink();
        if (auto !== undefined) {
          flush();
          out.push(auto);
          continue;
        }
      }
      if (c === 'h' || c === 'w') {
        const bare = this.bareUrl();
        if (bare !== undefined) {
          flush();
          out.push(bare);
          continue;
        }
      }
      if (c === '*' || c === '_' || c === '~') {
        const s = this.delimited();
        if (s !== undefined) {
          flush();
          out.push(s);
          continue;
        }
        // A run that opens nothing stays literal
        const run = this.runLength(this.i, c);
        text += c.repeat(run);
        this.i += run;
        continue;
      }
      text += c;
      this.i++;
    }
    flush();
    return out;
  }

  private runLength(index: number, c: string): number {
    let n = 0;
    while (index + n < this.chars.length && this.chars.charAt(index + n) === c) {
      n++;
    }
    return n;
  }

  private codeSpan(): string | undefined {
    const chars = this.chars;
    const run = this.runLength(this.i, '`');
    let j = this.i + run;
    while (j < chars.length) {
      if (chars.charAt(j) === '`') {
        const close = this.runLength(j, '`');
        if (close === run) {
          let body = chars.slice(this.i + run, j).replace(/\n/g, ' ');
          if (body.length >= 2 && body.startsWith(' ') && body.endsWith(' ') && body.trim().length > 0) {
            body = body.slice(1, -1);
          }
          this.i = j + close;
          return body;
        }
        j += close;
      } else {
        j++;
      }
    }
    return undefined;
  }

  /** `**strong**`, `*em*`, `_em_`, `__strong__`, `~~strike~~`, `***both***` */
  private delimited(): MdInline | undefined {
    const chars = this.chars;
    const c = chars.charAt(this.i);
    const run = this.runLength(this.i, c);
    // The opener must be followed by non-space
    if (this.i + run >= chars.length || isSpace(chars.charAt(this.i + run))) {
      return undefined;
    }
    // Intraword underscores stay literal
    if (c === '_' && this.i > 0 && letterOrNumber(chars.charAt(this.i - 1))) {
      return undefined;
    }
    if (c === '~' && run !== 2) {
      return undefined;
    }
    const width = c === '~' ? 2 : Math.min(run, 3);
    const delimiter = c.repeat(width);
    let j = this.i + width;
    while (j < chars.length) {
      const cj = chars.charAt(j);
      if (cj === '`') {
        // Skip code spans
        const r = this.runLength(j, '`');
        let k = j + r;
        let closed = false;
        while (k < chars.length) {
          if (chars.charAt(k) === '`' && this.runLength(k, '`') === r) {
            closed = true;
            break;
          }
          k++;
        }
        j = closed ? k + r : j + r;
        continue;
      }
      if (cj === '\\') {
        j += 2;
        continue;
      }
      if (cj === c && chars.startsWith(delimiter, j) && !isSpace(chars.charAt(j - 1))) {
        const after = j + width;
        const next = this.runLength(j, c);
        // For a single delimiter, a longer run is a different (strong) closer
        if (width === 1 && next === 2) {
          j += 2;
          continue;
        }
        if (c === '_' && after < chars.length && letterOrNumber(chars.charAt(after))) {
          j++;
          continue;
        }
        const inner = chars.slice(this.i + width, j);
        this.i = after;
        const content = parseInline(inner);
        if (c === '~') {
          return styled('strike', content);
        }
        if (width === 3) {
          return styled('strong', [styled('em', content)]);
        }
        return width === 2 ? styled('strong', content) : styled('em', content);
      }
      j++;
    }
    return undefined;
  }

  /** `[label](url "title")` */
  private linkAt(): MdInline | undefined {
    const chars = this.chars;
    let depth = 0;
    let j = this.i;
    while (j < chars.length) {
      const cj = chars.charAt(j);
      if (cj === '\\') {
        j += 2;
        continue;
      }
      if (cj === '[') {
        depth++;
      }
      if (cj === ']') {
        depth--;
        if (depth === 0) {
          break;
        }
      }
      j++;
    }
    if (j + 1 >= chars.length || chars.charAt(j) !== ']' || chars.charAt(j + 1) !== '(') {
      return undefined;
    }
    let k = j + 2;
    let parens = 1;
    while (k < chars.length) {
      if (chars.charAt(k) === '(') {
        parens++;
      }
      if (chars.charAt(k) === ')') {
        parens--;
        if (parens === 0) {
          break;
        }
      }
      k++;
    }
    if (k >= chars.length) {
      return undefined;
    }
    const label = chars.slice(this.i + 1, j);
    let target = trimSpaces(chars.slice(j + 2, k));
    // `<a path with spaces>` keeps its spaces; otherwise a space starts the title
    const closeAngle = target.indexOf('>');
    if (target.startsWith('<') && closeAngle >= 0) {
      target = target.slice(1, closeAngle);
    } else if (target.indexOf(' ') >= 0) {
      target = target.slice(0, target.indexOf(' '));
    }
    this.i = k + 1;
    return styled('link', parseInline(label), target);
  }

  /** `![alt](src "title")`: a link's syntax after the bang; the bang stays text when no link follows */
  private imageAt(): MdInline | undefined {
    const start = this.i;
    this.i++;
    const link = this.linkAt();
    if (link === undefined) {
      this.i = start;
      return undefined;
    }
    const image = inline('image', plainInline(link.children));
    image.url = link.url;
    return image;
  }

  /** The length of a `<br>`, `<br/>` or `<br />` tag at `i`, any case; other tags stay literal text */
  private htmlBreak(): number | undefined {
    const chars = this.chars;
    if (this.i + 3 >= chars.length || chars.charAt(this.i + 1).toLowerCase() !== 'b' || chars.charAt(this.i + 2).toLowerCase() !== 'r') {
      return undefined;
    }
    let j = this.i + 3;
    while (j < chars.length && chars.charAt(j) === ' ') {
      j++;
    }
    if (j < chars.length && chars.charAt(j) === '/') {
      j++;
    }
    if (j >= chars.length || chars.charAt(j) !== '>') {
      return undefined;
    }
    return j + 1 - this.i;
  }

  private autolink(): MdInline | undefined {
    const close = this.chars.indexOf('>', this.i);
    if (close < 0) {
      return undefined;
    }
    const body = this.chars.slice(this.i + 1, close);
    if (!autolinkRe.test(body)) {
      return undefined;
    }
    this.i = close + 1;
    return styled('link', [inline('text', body)], body);
  }

  /** GFM bare `https://…` / `www.…` links, trailing punctuation excluded */
  private bareUrl(): MdInline | undefined {
    const chars: string = this.chars;
    if (!chars.startsWith('http://', this.i) && !chars.startsWith('https://', this.i) && !chars.startsWith('www.', this.i)) {
      return undefined;
    }
    if (this.i > 0 && letterOrNumber(chars.charAt(this.i - 1))) return undefined;
    const m: RegExpMatchArray | null = chars.slice(this.i).match(bareUrlRe);
    if (m === null) {
      return undefined;
    }
    let url = m[0];
    while (url.length > 0 && urlTrail.includes(url.charAt(url.length - 1))) {
      // Keep a closing paren that balances one inside the URL
      if (url.endsWith(')') && url.split('(').length >= url.split(')').length) {
        break;
      }
      url = url.slice(0, -1);
    }
    // CJK punctuation ends the URL as well
    for (let k = 0; k < url.length; k++) {
      if (cjkStop.includes(url.charAt(k))) {
        url = url.slice(0, k);
        break;
      }
    }
    if (url.length === 0) {
      return undefined;
    }
    this.i += url.length;
    return styled('link', [inline('text', url)], url.startsWith('www.') ? `http://${url}` : url);
  }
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
