// Streamed-text entrance for a live Markdown block, as a rehype plugin in place of streamdown's animate plugin.
//
// streamdown's plugin wraps every character of an animated block in a span of its own, on every pass, for as long as the
// block is the streaming tail: a long paragraph or table in the tail was hundreds of spans re-created and re-matched
// (an attribute substring selector) on each 32 ms reveal tick, which WKWebView paid for in frame time (lab/tauri-shell
// bench, 2026-10-25). The pacing (streamMotion.ts) has no stagger, so every glyph of one pass starts its fade together:
// one span per pass and text node draws the same thing. A run whose fade has finished keeps its span and only loses the
// class: the block's elements are only ever appended while it is live, and React keeps each run on the span it started
// on (keys go by position among the spans). Unwrapping finished runs into text nodes removed a node from the paragraph
// on most passes, and WebKit answers a removal by laying the whole paragraph out again and parking the old layout until
// an idle frame of a focused window: ~150 MB a minute while one long paragraph streamed (docs/dev/desktop.md, page memory).
//
// Characters are counted as streamdown counts them (text, plus one for an image or rule), skipping code, SVG and math.

interface HastText { type: 'text'; value: string }
interface HastElement { type: 'element'; tagName: string; properties?: Record<string, unknown>; children: HastNode[] }
interface HastOther { type: 'root' | 'comment' | 'doctype' | 'raw'; children?: HastNode[] }
type HastNode = HastText | HastElement | HastOther;
interface HastRoot { type: 'root'; children: HastNode[] }

// One pass's characters [start, next run's start), first shown at `at`
interface Run { start: number; at: number; ref?: (el: HTMLElement | null) => void | (() => void) }

export interface GlyphRunState {
  runs: Run[];
  // The block's character count after the last pass
  count: number;
  // The next pass shows at once (see seedGlyphRuns)
  resume: boolean;
}

const SKIP = new Set(['pre', 'svg', 'math', 'annotation']);
const COUNTED = new Set(['img', 'hr']);
const WHITESPACE = /^\s+$/u;

const isElement = (node: HastNode): node is HastElement => node.type === 'element';

export const GLYPH_CLASS = 'stream-glyph';

export function createGlyphRuns(): GlyphRunState {
  return { runs: [], count: 0, resume: false };
}

// What the block holds already shows (a session reopened mid-turn): the next pass is one finished run, and only text
// after it fades in
export function seedGlyphRuns(state: GlyphRunState) {
  state.resume = true;
}

function whitespace(value: string) {
  const first = value.charCodeAt(0);
  if (first < 128) {
    if (first !== 32 && (first < 9 || first > 13)) return false;
    if (value.length === 1) return true;
  }
  return WHITESPACE.test(value);
}

// Never cut between the halves of a surrogate pair
function safeCut(text: string, at: number) {
  const code = text.charCodeAt(at - 1);
  return code >= 0xd800 && code <= 0xdbff ? at + 1 : at;
}

// Markdown can reparent a still-fading span (a tight list becomes loose, for example). Its new
// element must enter at the same point in the fade. A stable ref runs only on mount, so appending
// to the same paragraph never retimes its existing animations or reads computed styles.
function fadeRef(run: Run) {
  let first: number | undefined;
  return run.ref ??= el => {
    if (!el) return;
    const now = Number(el.ownerDocument.timeline?.currentTime ?? performance.now());
    first ??= now;
    if (now > first) {
      el.style.animationDelay = `${first - now}ms`;
      return () => { el.style.animationDelay = ''; };
    }
  };
}

const fadeProps = (properties: Record<string, unknown> | undefined) => ({ ...properties, className: [...([] as unknown[]).concat(properties?.className ?? []), GLYPH_CLASS] });

// Rewrites `tree` for the pass at `now`: text split at run boundaries, the runs still fading (younger than `fadeMs`)
// wrapped in a glyph span, list items whose first character is fading get the marker fade
export function applyGlyphRuns(state: GlyphRunState, tree: HastRoot, now: number, fadeMs: number) {
  const runs = state.runs;
  if (state.resume) {
    runs.length = 0;
    state.count = 0;
  }
  // The walk discovers the length as it goes. Discard the provisional run if nothing grew.
  const boundary = state.count;
  runs.push({ start: boundary, at: state.resume ? -Infinity : now });
  state.resume = false;
  const fading = (i: number) => now - runs[i]!.at < fadeMs;
  let cursor = 0;
  const runAt = (position: number) => {
    while (cursor + 1 < runs.length && runs[cursor + 1]!.start <= position) cursor++;
    return cursor;
  };
  // An empty list item at the old end takes the last real run, known after the walk.
  const boundaryItems: HastElement[] = [];
  let offset = 0;
  const walk = (parent: { children: HastNode[] }) => {
    const out: HastNode[] = [];
    for (const child of parent.children) {
      if (child.type === 'text') {
        const value = (child as HastText).value;
        const start = offset;
        offset += value.length;
        if (!value || whitespace(value)) { out.push(child); continue; }
        let i = runAt(start);
        let from = 0;
        while (from < value.length) {
          const next = runs[i + 1]?.start;
          const to = next === undefined || next - start >= value.length ? value.length : safeCut(value, Math.max(from + 1, next - start));
          const piece = value.slice(from, to);
          // Finished runs stay spans without the class (see the top of the file); whitespace never fades
          out.push(whitespace(piece)
            ? { type: 'text', value: piece } as HastText
            : { type: 'element', tagName: 'span', properties: fading(i) ? { className: [GLYPH_CLASS], ref: fadeRef(runs[i]!) } : {}, children: [{ type: 'text', value: piece }] } as HastElement);
          from = to;
          i++;
        }
        continue;
      }
      if (isElement(child)) {
        if (SKIP.has(child.tagName)) { out.push(child); continue; }
        if (COUNTED.has(child.tagName)) {
          const i = runAt(offset);
          offset += 1;
          out.push(fading(i) ? { ...child, properties: fadeProps(child.properties) } : child);
          continue;
        }
        if (child.tagName === 'li') {
          const i = runAt(offset);
          const marked = { ...child };
          if (offset === boundary) boundaryItems.push(marked);
          else if (fading(i)) marked.properties = { ...child.properties, 'data-glyph-marker': true };
          marked.children = walk(child);
          out.push(marked);
          continue;
        }
        child.children = walk(child);
        out.push(child);
        continue;
      }
      const other = child as HastOther;
      if (other.children) other.children = walk(other as { children: HastNode[] });
      out.push(child);
    }
    return out;
  };
  tree.children = walk(tree);
  if (offset <= boundary) runs.pop();
  else state.count = offset;
  if (runs.length && fading(runs.length - 1)) {
    for (const item of boundaryItems) item.properties = { ...item.properties, 'data-glyph-marker': true };
  }
}
