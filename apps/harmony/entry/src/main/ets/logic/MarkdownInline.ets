import { graphemeEnd } from './Grapheme';
import { beforeLineBreak, continuesTable, startsTable, trimSpaces } from './MarkdownLines';

/** Inline content; `kind`: text, code, strong, em, strike, link, image, br */
export class MdInline {
  kind: string = 'text';
  text: string = '';
  url: string = '';
  children: MdInline[] = [];
}

export function inline(kind: string, text: string): MdInline {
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

const autolinkRe = /[a-zA-Z][a-zA-Z0-9+.-]{1,31}:[^\s<>]*>/y;
const bareUrlRe = /(?:https?:\/\/|acpira:\/\/session\/|www\.)[^\s<]+/y;
const inlineStarts = /[\\`[!<]|https?:\/\/|acpira:\/\/session\/|www\./g;
const inlineSyntax: RegExp = /[\n\\`[<*_~]|https?:\/\/|acpira:\/\/session\/|www\./;

export function parseInline(text: string): MdInline[] {
  // Plain paragraphs and large lists need no character-by-character inline scan.
  if (!inlineSyntax.test(text)) return text.length === 0 ? [] : [inline('text', text)];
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

function runLength(text: string, start: number, c: string): number {
  let end: number = start;
  while (text.charAt(end) === c) end++;
  return end - start;
}

function codeClose(text: string, start: number, width: number): number {
  for (let at: number = text.indexOf('`', start); at >= 0;) {
    const run: number = runLength(text, at, '`');
    if (run === width) return at;
    at = text.indexOf('`', at + run);
  }
  return -1;
}

class LinkBounds {
  readonly labelEnd: number;
  readonly end: number;

  constructor(labelEnd: number, end: number) {
    this.labelEnd = labelEnd;
    this.end = end;
  }
}

function linkBounds(text: string, start: number): LinkBounds | undefined {
  let depth: number = 1;
  let labelEnd: number = start + 1;
  while (labelEnd < text.length) {
    const c: string = text.charAt(labelEnd);
    if (c === '\\') {
      labelEnd += 2;
      continue;
    }
    if (c === '[') depth++;
    else if (c === ']' && --depth === 0) break;
    labelEnd++;
  }
  if (!text.startsWith('](', labelEnd)) return undefined;
  depth = 1;
  for (let at: number = labelEnd + 2; at < text.length; at++) {
    const c: string = text.charAt(at);
    if (c === '(') depth++;
    else if (c === ')' && --depth === 0) return new LinkBounds(labelEnd, at + 1);
  }
  return undefined;
}

class ParsedHtmlImage {
  readonly src: string;
  readonly alt: string;
  readonly end: number;

  constructor(src: string, alt: string, end: number) {
    this.src = src;
    this.alt = alt;
    this.end = end;
  }
}

function decodeHtmlEntities(s: string): string {
  if (!s.includes('&')) return s;
  return s
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&apos;/g, "'")
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&amp;/g, '&');
}

function parseHtmlImage(chars: string, start: number): ParsedHtmlImage | undefined {
  if (start + 5 >= chars.length ||
    chars.charAt(start + 1).toLowerCase() !== 'i' ||
    chars.charAt(start + 2).toLowerCase() !== 'm' ||
    chars.charAt(start + 3).toLowerCase() !== 'g' ||
    !isSpace(chars.charAt(start + 4))) {
    return undefined;
  }
  let j: number = start + 4;
  let src: string = '';
  let alt: string = '';
  while (j < chars.length) {
    while (j < chars.length && isSpace(chars.charAt(j))) j++;
    if (j >= chars.length) return undefined;
    const ch: string = chars.charAt(j);
    if (ch === '>') break;
    if (ch === '/' && j + 1 < chars.length && chars.charAt(j + 1) === '>') {
      j++;
      break;
    }
    if (ch === '<') return undefined;
    const nameStart: number = j;
    while (j < chars.length) {
      const nc: string = chars.charAt(j);
      if (isSpace(nc) || nc === '=' || nc === '>' || nc === '/' || nc === '<') break;
      j++;
    }
    if (j === nameStart) return undefined;
    const name: string = chars.slice(nameStart, j).toLowerCase();
    while (j < chars.length && isSpace(chars.charAt(j))) j++;
    let value: string = '';
    if (j < chars.length && chars.charAt(j) === '=') {
      j++;
      while (j < chars.length && isSpace(chars.charAt(j))) j++;
      if (j >= chars.length) return undefined;
      const q: string = chars.charAt(j);
      if (q === '"' || q === "'") {
        j++;
        const valueStart: number = j;
        while (j < chars.length && chars.charAt(j) !== q) j++;
        if (j >= chars.length) return undefined;
        value = chars.slice(valueStart, j);
        j++;
      } else {
        const valueStart: number = j;
        while (j < chars.length) {
          const vc: string = chars.charAt(j);
          if (isSpace(vc) || vc === '>' || vc === '<') break;
          if (vc === '/' && j + 1 < chars.length && chars.charAt(j + 1) === '>') break;
          j++;
        }
        value = chars.slice(valueStart, j);
      }
    }
    if (name === 'src') src = decodeHtmlEntities(value).trim();
    else if (name === 'alt') alt = decodeHtmlEntities(value);
  }
  if (j >= chars.length || chars.charAt(j) !== '>' || src.length === 0) return undefined;
  return new ParsedHtmlImage(src, alt, j + 1);
}

function autolinkEnd(text: string, start: number): number {
  autolinkRe.lastIndex = start + 1;
  return autolinkRe.test(text) ? autolinkRe.lastIndex : start;
}

function bareUrlAt(text: string, start: number): string {
  if (!text.startsWith('http://', start) && !text.startsWith('https://', start) && !text.startsWith('acpira://session/', start) && !text.startsWith('www.', start)) return '';
  if (start > 0 && letterOrNumber(text.charAt(start - 1))) return '';
  bareUrlRe.lastIndex = start;
  const match: RegExpExecArray | null = bareUrlRe.exec(text);
  if (match === null) return '';
  let url: string = match[0];
  while (url.length > 0 && urlTrail.includes(url.charAt(url.length - 1))) {
    // Keep a closing paren that balances one inside the URL.
    if (url.endsWith(')') && url.split('(').length >= url.split(')').length) break;
    url = url.slice(0, -1);
  }
  for (let k: number = 0; k < url.length; k++) {
    if (cjkStop.includes(url.charAt(k))) return url.slice(0, k);
  }
  return url;
}

/** Block boundaries cannot be crossed by one inline, even when its closing syntax is found later in the source. */
function sameParagraph(text: string, start: number, end: number): boolean {
  if (!text.slice(start, end).includes('\n')) return true;
  let lf: number = text.indexOf('\n', start);
  while (lf >= 0 && lf + 1 < end) {
    const lineStart: number = lf + 1;
    lf = text.indexOf('\n', lineStart);
    const after: number = lf < 0 ? text.length : lf + 1;
    const line: string = text.slice(lineStart, beforeLineBreak(text, after, lineStart));
    if (!continuesTable(line)) return false;
    if (lf >= 0 && line.includes('|')) {
      const next: number = text.indexOf('\n', after);
      const nextEnd: number = next < 0 ? text.length : beforeLineBreak(text, next + 1, after);
      if (startsTable(line, text.slice(after, nextEnd))) return false;
    }
  }
  return true;
}

/** Advance a proposed page boundary past an inline that straddles it, without building inline nodes. */
export function inlineSafeEnd(text: string, start: number, goal: number): number {
  if (goal >= text.length) return text.length;
  let cut: number = goal;
  // Look just far enough past the cut to recognize a URL opener split by it.
  let window: string = text.slice(start, cut + 8);
  inlineStarts.lastIndex = 0;
  let match: RegExpExecArray | null = inlineStarts.exec(window);
  while (match !== null && start + match.index < cut) {
    const at: number = start + match.index;
    const c: string = text.charAt(at);
    let end: number = at;
    if (c === '\\') {
      const next: string = text.charAt(at + 1);
      if (next.length > 0 && (punctuation.includes(next) || next === '\n')) end = at + 2;
    } else if (c === '`') {
      const width: number = runLength(text, at, c);
      const close: number = codeClose(text, at + width, width);
      end = close >= 0 && sameParagraph(text, at, close + width) ? close + width : at + width;
    } else if (c === '[' || (c === '!' && text.charAt(at + 1) === '[')) {
      const link: LinkBounds | undefined = linkBounds(text, c === '[' ? at : at + 1);
      if (link !== undefined && sameParagraph(text, at, link.end)) end = link.end;
    } else if (c === '<') {
      const htmlImg: ParsedHtmlImage | undefined = parseHtmlImage(text, at);
      end = htmlImg !== undefined && sameParagraph(text, at, htmlImg.end) ? htmlImg.end : autolinkEnd(text, at);
    } else {
      end = at + bareUrlAt(text, at).length;
    }
    if (end > cut) {
      cut = graphemeEnd(text, end, start);
      window = text.slice(start, cut + 8);
    }
    inlineStarts.lastIndex = Math.max(inlineStarts.lastIndex, end - start);
    match = inlineStarts.exec(window);
  }
  return cut;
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
        } else {
          const run: number = runLength(chars, this.i, c);
          text += chars.slice(this.i, this.i + run);
          this.i += run;
        }
        continue;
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
        const htmlImg: ParsedHtmlImage | undefined = parseHtmlImage(chars, this.i);
        if (htmlImg !== undefined) {
          flush();
          const image = inline('image', htmlImg.alt);
          image.url = htmlImg.src;
          out.push(image);
          this.i = htmlImg.end;
          continue;
        }
        const auto = this.autolink();
        if (auto !== undefined) {
          flush();
          out.push(auto);
          continue;
        }
      }
      if (c === 'h' || c === 'w' || c === 'a') {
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
    return runLength(this.chars, index, c);
  }

  private codeSpan(): string | undefined {
    const chars: string = this.chars;
    const run: number = this.runLength(this.i, '`');
    const close: number = codeClose(chars, this.i + run, run);
    if (close < 0) return undefined;
    let body: string = chars.slice(this.i + run, close).replace(/\n/g, ' ');
    if (body.length >= 2 && body.startsWith(' ') && body.endsWith(' ') && body.trim().length > 0) {
      body = body.slice(1, -1);
    }
    this.i = close + run;
    return body;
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
    const chars: string = this.chars;
    const bounds: LinkBounds | undefined = linkBounds(chars, this.i);
    if (bounds === undefined) return undefined;
    const label: string = chars.slice(this.i + 1, bounds.labelEnd);
    let target: string = trimSpaces(chars.slice(bounds.labelEnd + 2, bounds.end - 1));
    // `<a path with spaces>` keeps its spaces; otherwise a space starts the title
    const closeAngle = target.indexOf('>');
    if (target.startsWith('<') && closeAngle >= 0) {
      target = target.slice(1, closeAngle);
    } else if (target.indexOf(' ') >= 0) {
      target = target.slice(0, target.indexOf(' '));
    }
    this.i = bounds.end;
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
    const end: number = autolinkEnd(this.chars, this.i);
    if (end === this.i) return undefined;
    const body: string = this.chars.slice(this.i + 1, end - 1);
    this.i = end;
    return styled('link', [inline('text', body)], body);
  }

  /** GFM bare `https://…` / `www.…` links, trailing punctuation excluded */
  private bareUrl(): MdInline | undefined {
    const url: string = bareUrlAt(this.chars, this.i);
    if (url.length === 0) return undefined;
    this.i += url.length;
    return styled('link', [inline('text', url)], url.startsWith('www.') ? `http://${url}` : url);
  }
}
