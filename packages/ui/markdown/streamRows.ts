// Streamdown splits at block boundaries, so a growing list or table otherwise sends every
// completed row through micromark on each reveal. Keep the first row (and table delimiter)
// in the parse for list start, marker, alignment and column count. Only splice at a proven
// row boundary: the last row always goes back to the real parser, even on a one-letter edit.
interface Point { line: number; column: number; offset: number }
interface Node {
  type: string;
  value?: string;
  children?: Node[];
  position?: { start: Point; end: Point };
}
type Parse = (text: string, file: unknown) => Node;
export interface RowProcessor { parser?: Parse }

export interface RowPrefix {
  parse: Parse;
  source: string;
  head: number;
  rows: Node[];
}

// Downstream remark transforms can edit children in place (e.g. CJK autolinks). Only
// immutable positions and scalar fields are shared with the checkpoint.
function copy(node: Node): Node {
  return node.children ? { ...node, children: node.children.map(copy) } : { ...node };
}

function shift(point: Point, lines: number, chars: number) {
  return { ...point, line: point.line + lines, offset: point.offset + chars };
}

function moveRow(node: Node, lines: number, chars: number) {
  const pos = node.position;
  if (pos) node.position = { start: shift(pos.start, lines, chars), end: shift(pos.end, lines, chars) };
  if (node.children) for (const child of node.children) moveRow(child, lines, chars);
}

// At column one, a fence's body is literal (no indentation to strip). Keep the info
// string and the last line, which might close the fence, and parse a single placeholder
// in between. A marker anywhere in the elided lines could close the block early.
function parseFence(text: string, parse: Parse, file: unknown) {
  const start = text.indexOf('\n') + 1;
  const end = text.lastIndexOf('\n');
  if (!start || end - start < 512 || /[\r\0]/.test(text)) return;
  const opening = text.slice(0, start);
  if (text[0] === '`' && !/^`{3,}[^`]*$/.test(opening)) return;
  const body = text.slice(start, end);
  if (body.includes(text.slice(0, 3))) return;
  const tree = parse(opening + 'x' + text.slice(end), file);
  const code = tree.children?.[0];
  if (tree.children?.length !== 1 || code?.type !== 'code' || !code.value?.startsWith('x')
    || !tree.position || !code.position) return;
  let lines = 0;
  for (let i = body.indexOf('\n'); i !== -1; i = body.indexOf('\n', i + 1)) lines++;
  code.value = body + code.value.slice(1);
  code.position.end = shift(code.position.end, lines, body.length - 1);
  tree.position.end = shift(tree.position.end, lines, body.length - 1);
  return tree;
}

// One physical line per item, starting in column one. Exclude definitions, footnotes,
// raw HTML and math: these can affect other rows or add mutable data to the syntax tree.
const ITEM = /^(?:[-+*]|\d{1,9}[.)]) (?:\*\*)?[\p{L}\p{N}`\[]/u;
function rowCount(text: string, table: boolean) {
  if (/[\r<$]|\[\^|\]:|\\[([]/.test(text)) return 0;
  const lines = text.split('\n');
  if (!lines.at(-1)) lines.pop();
  if (table) return lines.every(line => line.startsWith('|')) ? lines.length - 1 : 0;
  return lines.every(line => ITEM.test(line)) ? lines.length : 0;
}

// Unified installs all plugins before parsing. Keep the checkpoint on the leased slot,
// not in the processor cache. A change of parser (e.g. enabling math) invalidates it.
export function installRowParser(processor: RowProcessor, slot: { prefix?: RowPrefix }) {
  const parse = processor.parser;
  if (!parse) return;
  processor.parser = (text, file) => {
    const prev = slot.prefix;
    slot.prefix = undefined;
    if (text.length >= 512 && (text.startsWith('```') || text.startsWith('~~~'))) {
      return parseFence(text, parse, file) ?? parse(text, file);
    }
    const table = text.startsWith('|');
    // Avoid bookkeeping on small blocks and retaining an unbounded second tree on huge ones.
    if (text.length < 512 || text.length > 128 * 1024 || (!table && !ITEM.test(text))) return parse(text, file);
    const kept = prev?.parse === parse && text.startsWith(prev.source) ? prev : undefined;
    const input = kept ? text.slice(0, kept.head) + text.slice(kept.source.length) : text;
    const count = rowCount(input, table);
    if (count < 2) return parse(text, file);
    const tree = parse(input, file);
    const block = tree.children?.[0];
    const rows = block?.children;
    // Mixed markers, continuations or a header that did not form a table: keep the full parse.
    if (tree.children?.length !== 1 || block?.type !== (table ? 'table' : 'list') || !rows || rows.length !== count
      || !tree.position || !block.position || !rows[1]?.position || !rows.at(-1)?.position) return kept ? parse(text, file) : tree;
    if (kept) {
      const lines = kept.rows.length;
      const chars = kept.source.length - kept.head;
      for (let i = 1; i < rows.length; i++) moveRow(rows[i]!, lines, chars);
      tree.position.end = shift(tree.position.end, lines, chars);
      block.position.end = shift(block.position.end, lines, chars);
    }
    const head = kept?.head ?? rows[1].position.start.offset;
    const end = rows.at(-1)!.position!.start.offset;
    const middle = kept?.rows ?? [];
    if (kept) block.children = [rows[0]!, ...middle.map(copy), ...rows.slice(1)];
    if (end > head) slot.prefix = {
      parse, source: text.slice(0, end), head, rows: middle.concat(rows.slice(1, -1).map(copy)),
    };
    return tree;
  };
}
