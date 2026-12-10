import { MdBlock, MdInline, parseMarkdownCached } from './Markdown';
import { StaticSlice, staticMarkdownSlices, STATIC_SLICE_THRESHOLD } from './OversizedMarkdown';

// Ported from apps/ios Transcript/ReplyPieces.swift and apps/android logic/ReplyPieces.kt: slices long settled
// Markdown replies into LazyForEach-sized rows so scrolling never builds or measures an entire multi-thousand-word
// turn in one frame. Tables, fenced code and display math stand in their own rows.

export class ReplyPiece {
  blocks: MdBlock[] = [];
  /** A deferred oversized slice; parsed only when its row mounts. */
  slice: StaticSlice | undefined = undefined;
  heavy: boolean = false;
  first: boolean = false;
}

export const REPLY_SPLIT_MINIMUM: number = 1600;
const SETTLED_BUDGET: number = 600;

function isHeavyBlock(b: MdBlock): boolean {
  return b.kind === 'table' || b.kind === 'code' || b.kind === 'math';
}

function inlineWeight(inlines: MdInline[]): number {
  let total = 0;
  for (const i of inlines) {
    if (i.kind === 'text') {
      total += i.text.length;
    } else if (i.kind === 'code') {
      total += i.text.length + 6;
    } else if (i.kind === 'image') {
      total += i.text.length + 120;
    } else if (i.kind === 'br') {
      total += 1;
    } else {
      total += inlineWeight(i.children);
    }
  }
  return total;
}

function blockWeight(b: MdBlock): number {
  if (b.kind === 'p') {
    return inlineWeight(b.inlines);
  }
  if (b.kind === 'heading') {
    return inlineWeight(b.inlines) + 24;
  }
  if (b.kind === 'list') {
    let total = 0;
    for (const item of b.items) {
      total += 16;
      for (const inner of item) {
        total += blockWeight(inner);
      }
    }
    return total;
  }
  if (b.kind === 'quote') {
    let total = 24;
    for (const inner of b.blocks) {
      total += blockWeight(inner);
    }
    return total;
  }
  if (b.kind === 'code') {
    return b.text.length + 120;
  }
  if (b.kind === 'table') {
    return (b.rows.length + 1) * Math.max(b.header.length, 1) * 40;
  }
  if (b.kind === 'math') {
    return b.text.length + 80;
  }
  return 16;
}

/** Splits a settled Markdown reply into LazyForEach pieces, or returns empty when it is short enough to render whole */
export function splitSettledReply(markdown: string): ReplyPiece[] {
  if (markdown.length < REPLY_SPLIT_MINIMUM) {
    return [];
  }
  if (markdown.length >= STATIC_SLICE_THRESHOLD) {
    // The list mounts and parses only visible chunks; inserting history does not parse the whole reply.
    return staticMarkdownSlices(markdown).map((slice: StaticSlice, i: number): ReplyPiece => {
      const piece: ReplyPiece = new ReplyPiece();
      piece.slice = slice;
      piece.first = i === 0;
      return piece;
    });
  }
  const blocks: MdBlock[] = parseMarkdownCached(markdown);
  if (blocks.length <= 1) {
    return [];
  }
  const out: ReplyPiece[] = [];
  let current: MdBlock[] = [];
  let cost = 0;

  const flush = (): void => {
    if (current.length === 0) {
      return;
    }
    const piece = new ReplyPiece();
    piece.blocks = current;
    piece.heavy = false;
    piece.first = out.length === 0;
    out.push(piece);
    current = [];
    cost = 0;
  };

  for (const b of blocks) {
    if (isHeavyBlock(b)) {
      flush();
      const heavy = new ReplyPiece();
      heavy.blocks = [b];
      heavy.heavy = true;
      heavy.first = out.length === 0;
      out.push(heavy);
      continue;
    }
    const c = blockWeight(b);
    if (current.length > 0 && cost + c > SETTLED_BUDGET) {
      flush();
    }
    current.push(b);
    cost += c;
  }
  flush();
  return out.length >= 2 ? out : [];
}
