// The block parser and the slice planner must agree on which lines open or continue a block.
export const headingRe: RegExp = /^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*#*[ \t]*$/;
export const ruleRe: RegExp = /^ {0,3}(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})$/;
const listMarkerRe: RegExp = /^( *)([-*+]|\d{1,9}[.)])( +|$)/;

export class ListMarker {
  indent: number = 0;
  ordered: boolean = false;
  num: number = 1;
  content: number = 0;
}

export class Fence {
  readonly marker: string;
  readonly lang: string;
  readonly indent: number;
  private closeLine: RegExp | undefined = undefined;

  constructor(marker: string, lang: string, indent: number) {
    this.marker = marker;
    this.lang = lang;
    this.indent = indent;
  }

  /** The first full closing marker, optionally on the last (still mutable) line of a stream. */
  closingLine(text: string, bodyStart: number): FenceEnd | undefined {
    this.closeLine ??= new RegExp(`(?:^|\\n)[ \\t]*${this.marker.charAt(0)}{${this.marker.length},}[ \\t]*(?:\\r?\\n|$)`, 'g');
    this.closeLine.lastIndex = Math.max(0, bodyStart - 1);
    const match: RegExpExecArray | null = this.closeLine.exec(text);
    if (match === null) return undefined;
    const after: number = match.index + match[0].length;
    const start: number = match.index + (match[0].startsWith('\n') ? 1 : 0);
    return new FenceEnd(start, after);
  }
}

export class FenceEnd {
  readonly start: number;
  readonly after: number;

  constructor(start: number, after: number) {
    this.start = start;
    this.after = after;
  }
}

export function indentWidth(line: string): number {
  let n: number = 0;
  for (let i: number = 0; i < line.length; i++) {
    const c: string = line.charAt(i);
    if (c === ' ') n++;
    else if (c === '\t') n += 4;
    else break;
  }
  return n;
}

export function isBlankLine(line: string): boolean {
  return /^[ \t]*$/.test(line);
}

export function trimSpaces(s: string): string {
  return s.replace(/^[ \t]+/, '').replace(/[ \t]+$/, '');
}

export function fenceOf(line: string): Fence | undefined {
  const m: RegExpExecArray | null = /^( {0,3})(`{3,}|~{3,})/.exec(line);
  if (m === null) return undefined;
  const info: string = line.slice(m[0].length).trim();
  if (m[2].charAt(0) === '`' && info.includes('`')) return undefined;
  return new Fence(m[2], info.length === 0 ? '' : info.split(' ')[0], m[1].length);
}

export function closesFence(line: string, f: Fence): boolean {
  const trimmed: string = trimSpaces(line);
  if (!trimmed.startsWith(f.marker)) return false;
  for (let i: number = f.marker.length; i < trimmed.length; i++) {
    if (trimmed.charAt(i) !== f.marker.charAt(0)) return false;
  }
  return true;
}

/** The line separator immediately before a closing fence is not part of its displayed text. */
export function beforeLineBreak(text: string, end: number, floor: number): number {
  if (end <= floor || text.charCodeAt(end - 1) !== 10) return end;
  return end - (end - 2 >= floor && text.charCodeAt(end - 2) === 13 ? 2 : 1);
}

/** A code page can begin mid-line; only strip the fence's own indentation at real line starts. */
export function fenceText(raw: string, indent: number, startsLine: boolean): string {
  let text: string = raw.replace(/\r\n/g, '\n');
  if (indent > 0) text = text.replace(new RegExp(`(${startsLine ? '^|' : ''}\\n) {1,${indent}}`, 'g'), '$1');
  return text;
}

export function listMarkerOf(line: string): ListMarker | undefined {
  const m: RegExpExecArray | null = listMarkerRe.exec(line);
  if (m === null) return undefined;
  const marker: ListMarker = new ListMarker();
  marker.indent = m[1].length;
  marker.ordered = /\d/.test(m[2].charAt(0));
  marker.num = marker.ordered ? (parseInt(m[2].slice(0, -1)) || 1) : 1;
  const spaces: number = Math.min(Math.max(m[3].length, 1), 4);
  marker.content = marker.indent + m[2].length + spaces;
  return marker;
}

export function sameList(first: ListMarker, next: ListMarker): boolean {
  return next.ordered === first.ordered && next.indent < first.content && next.indent <= first.indent + 3;
}

/** Whether a line can interrupt a paragraph. A top-level list can also follow a blank line. */
export function startsMarkdownBlock(line: string, marker: ListMarker | undefined = listMarkerOf(line)): boolean {
  if (fenceOf(line) !== undefined || headingRe.test(line) || ruleRe.test(line)) return true;
  if (line.replace(/^ +/, '').startsWith('>') || trimSpaces(line).startsWith('$$')) return true;
  return marker !== undefined && (!marker.ordered || marker.num === 1) &&
    !isBlankLine(line.slice(Math.min(marker.content, line.length)));
}
