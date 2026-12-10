import { parseMarkdownIntoBlocks } from 'streamdown';

// Streamdown repairs an unfinished `[label` with a placeholder link. In a reference `[label][id]`
// the same repair is applied to the *id*. Project only unresolved Markdown text nodes to their
// label while live; code, images, escaped brackets and resolved links keep the parser's meaning.
const INCOMPLETE = 'streamdown:incomplete-link';
const PAIR = /(?<![!\[\]\\\w])\[([^\[\]\\\n]+)\]\[[\p{L}\p{N}_-]{0,128}\]/gu;
const LABEL_END = /(?<![!\[\]\\\w])\[([^\[\]\\\n]+)\]$/u;
interface Node {
  type: string; value?: string; url?: string; children?: Node[];
  position?: { start: { offset?: number }; end: { offset?: number } };
}
export function pendingReferenceLabels() {
  return (tree: Node, file: { value: unknown }) => {
    const src = String(file.value);
    const visit = (n: Node) => {
      if (!n.children) return;
      for (let i = 0; i < n.children.length; i++) {
        const child = n.children[i]!;
        if (child.type === 'link' || child.type === 'linkReference') continue;
        if (child.type !== 'text') { visit(child); continue; }
        const text = child.value!;
        // The parser decodes escapes and entities. Only plain source text can have literal reference syntax here.
        if (!text.includes(']') || !child.position || src.slice(child.position.start.offset, child.position.end.offset) !== text) continue;
        const next = n.children[i + 1];
        const partial = next?.type === 'link' && next.url === INCOMPLETE && LABEL_END.exec(text);
        if (partial) n.children.splice(i + 1, 1);
        child.value = partial ? text.slice(0, partial.index).replace(PAIR, '$1') + partial[1] : text.replace(PAIR, '$1');
      }
    };
    visit(tree);
  };
}

// Definitions are metadata. Revealing `[map]: https:` character by character first makes harden
// display `[blocked]`, then gives the reader a sequence of truncated but clickable host names.
// Hold a matching top-level definition line until the destination has a delimiter or the stream
// ends. Only the source prefix sent to the renderer is paced here; stored Markdown is untouched.
export function createReferenceTail() {
  let previous = '', hasPair = false;
  let prefix: string | undefined, standalone = false;
  return (shown: string, source: string, receiving: boolean): string => {
    if (source !== previous) { hasPair = source.includes(']['); previous = source; }
    if (!hasPair || (!receiving && shown.length === source.length)) return shown;
    const start = shown.lastIndexOf('\n') + 1;
    if (!start || source[start] !== '[') return shown;
    const key = /^\[([\p{L}\p{N}_-]{0,128})(?:(\]:)[ \t]*|\]?$)/u.exec(source.slice(start, start + 260));
    if (!key) return shown;
    const before = shown.slice(0, start);
    if (!before.includes(`][${key[1]}${key[2] ? ']' : ''}`)) return shown;
    if (prefix !== before) {
      prefix = before;
      // Ask the existing splitter once per candidate: in a fence, HTML block or continuing
      // paragraph, a word at this offset would not start a standalone paragraph.
      const probe = 'ReferenceTail';
      standalone = parseMarkdownIntoBlocks(before + probe).at(-1) === probe;
    }
    if (!standalone) return shown;
    const dest = start + key[0].length;
    if (key[2] && shown.length > dest && (/\s/u.test(shown.slice(dest)) || /\s/u.test(source[shown.length] ?? ''))) return shown;
    return before;
  };
}

export const isIncompleteLink = (href?: string) => href === INCOMPLETE;
