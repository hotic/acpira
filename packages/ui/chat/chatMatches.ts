import type { SearchLocation, SessionMatch } from '@acpira/shared/protocol';
import { roundNumbers } from '@acpira/shared/sessionLinks';
import type { Turn, ViewEarlier } from '@acpira/shared/transcript';

const BLOCK = 'p, div, li, blockquote, pre, tr, h1, h2, h3, h4, h5, h6, dt, dd, section, article, summary';
const SKIP = '[data-turn-actions], .acp-collapsible-panel[data-closed], [inert], [aria-hidden="true"], .sr-only, script, style, textarea, input';

// Search the rendered text of a block, including adjacent emphasis, code and streaming spans. Keep one
// offset per node, not per character. The matcher's indices refer to the original UTF-16 string.
export function collectTextMatches(root: HTMLElement, query: string): Range[] {
  const words = query.trim().split(/\s+/);
  if (!words[0]) return [];
  const pattern = new RegExp(words.map(w => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('\\s+'), 'giu');
  const ranges: Range[] = [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let block: Element | null = null;
  let text = '';
  const nodes: { node: Node; start: number }[] = [];
  const flush = () => {
    let i = 0;
    for (const hit of text.matchAll(pattern)) {
      const end = hit.index + hit[0].length;
      while (nodes[i + 1] && nodes[i + 1]!.start <= hit.index) i++;
      const range = document.createRange();
      range.setStart(nodes[i]!.node, hit.index - nodes[i]!.start);
      while (nodes[i + 1] && nodes[i + 1]!.start < end) i++;
      range.setEnd(nodes[i]!.node, end - nodes[i]!.start);
      ranges.push(range);
    }
    text = '';
    nodes.length = 0;
  };
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const el = node.parentElement;
    if (!el || !node.nodeValue || el.closest(SKIP)) continue;
    const next = el.closest(BLOCK);
    if (block !== next && text) flush();
    block = next;
    nodes.push({ node, start: text.length });
    text += node.nodeValue;
  }
  if (text) flush();
  return ranges;
}

export function rangeSource(range: Range): SearchLocation['source'] {
  const el = range.startContainer.parentElement;
  if (el?.closest('[data-part="user-message"], .steered-message')) return 'user';
  return el?.closest('[data-calls]') ? 'tool' : 'reply';
}

export interface MatchGroup {
  turn: number;
  source: SearchLocation['source'];
  count: number;
  ranges: Range[];
}

// A saved occurrence and the range that appears when its page lands are one result. Keep extra live
// ranges too: a stream can be ahead of the save debounce, and open tool output isn't indexed at all.
export function matchGroups(turns: readonly Turn[], earlier: ViewEarlier | undefined, ranges: Range[], saved: SessionMatch['occurrences']): MatchGroup[] {
  const rounds = roundNumbers(turns, earlier);
  const groups = new Map<string, MatchGroup>();
  const group = (turn: number, source: SearchLocation['source']) => {
    const key = `${turn}:${source}`;
    let g = groups.get(key);
    if (!g) { g = { turn, source, count: 0, ranges: [] }; groups.set(key, g); }
    return g;
  };
  for (const [turn, source, count] of saved ?? []) group(turn, source).count = count;
  for (const range of ranges) {
    const node = range.startContainer.parentElement?.closest<HTMLElement>('[data-turn]');
    const ti = Number(node?.dataset.turn);
    const turn = ti === earlier?.prompt?.index ? earlier.prompt.round : rounds[ti - (earlier?.turns ?? 0)];
    const g = group(turn ?? 0, rangeSource(range));
    g.ranges.push(range);
    g.count = Math.max(g.count, g.ranges.length);
  }
  return [...groups.values()].sort((a, b) => a.turn - b.turn);
}

export type MatchPosition = Pick<SearchLocation, 'turn' | 'source'> & { ordinal: number };

// Preserve the active occurrence by round when earlier pages add ranges before it. A numeric argument
// is an explicit next/previous action and wraps at either end without allocating one object per hit.
export function matchAt(groups: MatchGroup[], preferred: number | MatchPosition) {
  const count = groups.reduce((n, g) => n + g.count, 0);
  if (!count) return;
  let index = typeof preferred === 'number' ? ((preferred % count) + count) % count : 0;
  if (typeof preferred !== 'number') {
    let start = 0;
    for (const g of groups) {
      if (g.turn === preferred.turn && g.source === preferred.source) {
        index = start + Math.min(preferred.ordinal, g.count - 1);
        break;
      }
      start += g.count;
    }
  }
  let ordinal = index;
  for (const g of groups) {
    if (ordinal < g.count) return { index, count, range: g.ranges[ordinal], position: { turn: g.turn, source: g.source, ordinal } };
    ordinal -= g.count;
  }
}
