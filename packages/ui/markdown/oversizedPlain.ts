import { graphemeEnd } from './streamMotion';

const CHUNK_SIZE = 4096;
const SYNTAX = /[*`~#<>|$\\&@\r\0]|\]\(|\]:|\[\^|\]\[|:\/\/|www\.|---|===/i;
const COLLAPSED_SPACE = /[ \t\n\f]/;
const isAsciiAlnum = (code: number) =>
  (code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122);

// One instance per Prose. The source can be replaced as well as appended; validate its lineage
// once per incoming snapshot, then check only newly revealed characters on each pacing tick.
export function createOversizedPlain() {
  let source = '';
  let checked = 0;
  let rejected = false;
  let revealed = 0;
  let line: 'start' | 'digits' | 'marker' | 'body' = 'start';
  let start = 0;
  let chunks: string[] = [];

  function scan(length: number) {
    // The longest token is four code units; only it can overlap the previous reveal boundary.
    if (SYNTAX.test(source.slice(Math.max(0, checked - 3), length))) return false;
    for (; checked < length; checked++) {
      const ch = source[checked]!;
      if (ch === '_') {
        // CommonMark never parses a single intraword ASCII underscore (`foo_bar`) as emphasis.
        if (checked === 0) return false;
        if (checked + 1 >= source.length) return undefined;
        if (!isAsciiAlnum(source.charCodeAt(checked - 1)) || !isAsciiAlnum(source.charCodeAt(checked + 1))) return false;
      }
      const space = ch === ' ' || ch === '\t';
      if (ch === '\n') {
        // Blank lines (including whitespace-only lines) and Markdown hard breaks.
        if (line === 'start' || line === 'marker' || source.startsWith('  ', checked - 2)) return false;
        line = 'start';
      } else if (line === 'start') {
        if (space) {
          if (checked < 4 && (ch === '\t' || checked === 3)) return false; // Indented code at the start.
        } else if (ch === '=' || ch === '-') {
          return false; // A single character can start a Setext underline.
        } else if (ch === '+') {
          line = 'marker';
        } else {
          line = ch >= '0' && ch <= '9' ? 'digits' : 'body';
        }
      } else if (line === 'digits') {
        if (ch === '.' || ch === ')') line = 'marker';
        else if (!(ch >= '0' && ch <= '9')) line = 'body';
      } else if (line === 'marker') {
        if (space) return false;
        line = 'body';
      }
    }
    return true;
  }

  return (next: string, length: number): string[] | undefined => {
    if ((next !== source && !next.startsWith(source)) || length < revealed) {
      checked = start = 0;
      rejected = false;
      line = 'start';
      chunks = [];
    }
    source = next;
    revealed = length;
    if (length < CHUNK_SIZE || rejected) return;
    const plain = scan(length);
    if (plain === false) rejected = true;
    if (!plain || line === 'marker') return;

    while (start + CHUNK_SIZE < length) {
      let end = graphemeEnd(source, start + CHUNK_SIZE, start);
      // Native copy can drop whitespace at the edge of an inline-block. Prefer a nearby cut
      // with content on both sides, so the spaces and soft breaks stay inside the text box.
      const limit = end + 32;
      while (end < Math.min(length, limit) && (COLLAPSED_SPACE.test(source[end - 1]!) || COLLAPSED_SPACE.test(source[end]!))) {
        end = graphemeEnd(source, end + 1, start);
      }
      if (end >= length) break;
      chunks.push(source.slice(start, end));
      start = end;
    }
    return [...chunks, source.slice(start, length)];
  };
}
