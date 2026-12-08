import { memo, useCallback, useContext, useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import type { DiffLine, DiffSource } from '@acpira/shared/transcript';
import { cn } from '../ui/cn';
import { useTheme, type Theme } from '../look';
import { diffCopyText, plainDiffRows, type CodeDiffRow } from './codeDiff';
import { promoteHighlight, requestCodeHighlightDelta, requestDiffHighlight } from './diffHighlight';
import { codeLanguage, fenceLanguage, type CodeToken, type Language } from './codeLanguage';
import { OutputCopy } from './OutputCopy';
import { scrollbarRoom } from '../ui/scrollbarRoom';
import { DiffSourceContext } from './fileLinks';
import { t, useLocale } from '../i18n';

// The code surface's card and inset, for a card that sits beside one and must line its text up with the code's
export const CODE_CARD = 'rounded-lg border border-conversation-line';
export const CODE_INSET = 'px-pad py-[calc(var(--pad)-2px)]';

// The bottom inset less the horizontal bar's gutter, which the surface always keeps (see CodeSurface). A copy of the
// surface that drops its scroller (chat/shareCapture.ts) drops this class with it
export const CODE_INSET_BAR = 'pb-[max(0px,calc(var(--pad)_-_2px_-_var(--scrollbar)))]';

// Code surface: all monospace content (code blocks / tool output / diffs) shares this one surface,
// outlined with the conversation ring so it reads as a card next to the composer and bubbles.
// The horizontal bar's gutter is always there and stands in for most of the bottom inset: a gutter that appeared only
// once a line overflowed left an invisible strip under the text (the track is transparent until hover), so a one-line
// fence looked bottom-heavy. A bar present from the start also counts in WebKit's first layout, which is what
// scrollbarRoom would otherwise arrange
export function CodeSurface({ children, className, padded = true }: { children: ReactNode; className?: string; padded?: boolean }) {
  return (
    <pre className={cn('m-0 overflow-auto overflow-x-scroll bg-code font-mono text-mono text-fg-1', CODE_CARD, padded && [CODE_INSET, CODE_INSET_BAR], className)}>
      {children}
    </pre>
  );
}

// Fenced Markdown code: coloured only when the fence names a known grammar (see fenceLanguage); unlabelled blocks
// such as commit messages stay plain. Tokenizing runs in the shared highlight worker, a pass at a time while a block streams
const STREAM_SETTLE_MS = 120;

// A fence asks for its colours once its place on the page is known, and one in sight goes ahead of the rest: in page
// order, the fences in sight came last (a long answer is read from its end, and a switch of scheme colours every fence
// again). One observer serves every fence; a hidden page runs no observer, so a fence asks anyway after PLACE_WAIT_MS
const PLACE_WAIT_MS = 250;
const placing = new Map<Element, (inSight: boolean) => void>();
// Fences whose pass was asked out of sight and still waits: one the reader scrolls to goes ahead of the rest
const watching = new Map<Element, () => void>();
let sight: IntersectionObserver | undefined;
function observer(): IntersectionObserver {
  return sight ??= new IntersectionObserver(entries => {
    for (const { target, isIntersecting } of entries) {
      const done = placing.get(target);
      const go = isIntersecting ? watching.get(target) : undefined;
      placing.delete(target);
      if (go) watching.delete(target);
      if (!watching.has(target)) sight!.unobserve(target);
      done?.(isIntersecting);
      go?.();
    }
  });
}
function whenPlaced(el: Element, then: (inSight: boolean) => void): () => void {
  placing.set(el, then);
  observer().observe(el);
  return () => { if (placing.delete(el) && !watching.has(el)) sight?.unobserve(el); };
}
function whenInSight(el: Element, then: () => void): () => void {
  watching.set(el, then);
  observer().observe(el);
  return () => { if (watching.delete(el) && !placing.has(el)) sight?.unobserve(el); };
}

// One shared observer for all non-whole DiffBlocks (replaces per-block IntersectionObserver instances).
const diffWatching = new Map<Element, (inSight: boolean) => void>();
let diffSight: IntersectionObserver | undefined;
function watchDiffSight(el: Element, onChange: (inSight: boolean) => void): () => void {
  diffWatching.set(el, onChange);
  diffSight ??= new IntersectionObserver(entries => {
    for (const entry of entries) diffWatching.get(entry.target)?.(entry.isIntersecting);
  });
  diffSight.observe(el);
  return () => {
    if (diffWatching.delete(el)) diffSight?.unobserve(el);
  };
}

// Shared inline colour style objects across code fences and diff rows (mirrors FileViewer's colorStyles cache).
const colorStyles = new Map<string, CSSProperties>();
function colorStyle(color: string): CSSProperties {
  let style = colorStyles.get(color);
  if (!style) {
    style = { color };
    colorStyles.set(color, style);
  }
  return style;
}

// Track whether the document currently has a non-collapsed text selection via one passive `selectionchange` listener,
// avoiding calling `getSelection()` (which forces synchronous Style+Layout in Blink) inside IntersectionObserver
// callbacks on every exiting card/chunk when nothing is selected.
let selectionWatchAttached = false;
let hasActiveSelection = false;
function readSelectionActive(): boolean {
  try {
    const sel = typeof getSelection === 'function' ? getSelection() : null;
    return !!sel && sel.rangeCount > 0 && !sel.isCollapsed;
  } catch {
    return false;
  }
}
function ensureSelectionWatch(): void {
  if (selectionWatchAttached || typeof document === 'undefined') return;
  selectionWatchAttached = true;
  hasActiveSelection = readSelectionActive();
  document.addEventListener('selectionchange', () => {
    hasActiveSelection = readSelectionActive();
  });
}

export function elementHasFocusOrSelection(el: Element): boolean {
  ensureSelectionWatch();
  const active = typeof document !== 'undefined' ? document.activeElement : null;
  if (active && active !== document.body && active !== document.documentElement && el.contains(active)) return true;
  if (!hasActiveSelection) return false;
  try {
    const sel = typeof getSelection === 'function' ? getSelection() : null;
    if (!sel || sel.rangeCount === 0 || sel.isCollapsed) return false;
    return sel.getRangeAt(0).intersectsNode(el);
  } catch {
    return false;
  }
}

// Shared per-review-scroller IntersectionObserver windowing large `whole` DiffBlock chunks (40 rows each) so
// scrolling through 400-line review cards mounts/unmounts 40 rows at a time instead of 2,800-node bursts.
// Slightly larger than FileViewer's REVIEW_KEEP (1000px) so a card remounting at REVIEW_KEEP never has its initial
// anchor chunks immediately unmounted and remounted 100px later.
const DIFF_CHUNK_MARGIN = '1100px 0px';
type ChunkBatcher = (changes: { index: number; near: boolean; height: number }[]) => void;
interface ChunkHub {
  io: IntersectionObserver;
  targets: Map<Element, { batcher: ChunkBatcher; index: number }>;
}
const chunkHubs = new WeakMap<Element, ChunkHub>();

// Pick the two adjacent chunks closest to `anchor` (0 = top, 1 = bottom, 0.5 = middle) so remounting a recycled card
// while scrolling up from below mounts its bottom chunks directly instead of mounting and immediately discarding [0, 1].
export function initialChunkIndices(blockCount: number, anchor = 0): [number, number] {
  if (blockCount <= 1) return [0, 0];
  const clamped = Number.isFinite(anchor) ? Math.max(0, Math.min(1, anchor)) : 0;
  const start = Math.max(0, Math.min(blockCount - 2, Math.round(clamped * (blockCount - 2))));
  return [start, start + 1];
}

function getChunkHub(scroller: Element): ChunkHub {
  let hub = chunkHubs.get(scroller);
  if (!hub) {
    const targets = new Map<Element, { batcher: ChunkBatcher; index: number }>();
    const io = new IntersectionObserver(entries => {
      const grouped = new Map<ChunkBatcher, { index: number; near: boolean; height: number }[]>();
      for (const entry of entries) {
        const reg = targets.get(entry.target);
        if (!reg) continue;
        const bounds = entry.rootBounds;
        // Keep visible chunks mounted when the panel collapses to 0x0.
        if (!entry.isIntersecting && bounds && (bounds.width === 0 || bounds.height === 0)) continue;
        if (!entry.isIntersecting && (entry.boundingClientRect.height <= 0 || elementHasFocusOrSelection(entry.target))) continue;
        let list = grouped.get(reg.batcher);
        if (!list) { list = []; grouped.set(reg.batcher, list); }
        list.push({ index: reg.index, near: entry.isIntersecting, height: entry.boundingClientRect.height });
      }
      for (const [batcher, changes] of grouped) batcher(changes);
    }, { root: scroller, rootMargin: DIFF_CHUNK_MARGIN });
    hub = { io, targets };
    chunkHubs.set(scroller, hub);
  }
  return hub;
}

const DIFF_HORZ_KEYS = new Set(['ArrowLeft', 'ArrowRight', 'Home', 'End', 'Tab']);
const DIFF_SCROLL_IDLE_MS = 120;

// Cache highlighted whole-diff rows per DiffLine[] reference so recycled ReviewView cards remount already coloured
// on frame 0 without another worker round-trip or plain-text flash.
const wholeDiffCache = new WeakMap<DiffLine[], Partial<Record<Theme, { path: string; rows: CodeDiffRow[] }>>>();
function cachedWholeDiff(lines: DiffLine[], path: string, theme: Theme): CodeDiffRow[] | undefined {
  const hit = wholeDiffCache.get(lines)?.[theme];
  return hit && hit.path === path ? hit.rows : undefined;
}
function storeWholeDiff(lines: DiffLine[], path: string, theme: Theme, rows: CodeDiffRow[]): void {
  let entry = wholeDiffCache.get(lines);
  if (!entry) {
    entry = {};
    wholeDiffCache.set(lines, entry);
  }
  entry[theme] = { path, rows };
}

interface Colored { code: string; tail: number; language: Language; theme: Theme; rows: ColoredRows }

export const CodeBlock = memo(function CodeBlock({ code, lang, copy = true }: { code: string; lang?: string; copy?: boolean }) {
  useLocale();
  const language = fenceLanguage(lang);
  const theme = useTheme();
  const [colored, setColored] = useState<Colored>();
  const coloredRef = useRef<Colored | undefined>(undefined);
  coloredRef.current = colored;
  const root = useRef<HTMLDivElement>(null);
  // A fence has one pass with the worker at a time. A pass for text the fence has since extended (it streams) goes on,
  // and its colours cover the text it asked for; the next one follows STREAM_SETTLE_MS after it lands and asks for the
  // text then. Withdrawn by every chunk, a pass never landed (the text grows every 32 ms reveal tick), and a fence that
  // streamed for seconds stayed plain until it stopped
  const pass = useRef<{ ctrl: AbortController; code: string; language: Language; theme: Theme } | undefined>(undefined);
  const want = useRef<{ code: string; language: Language; theme: Theme } | undefined>(undefined);
  const next = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const landed = useRef<{ code: string; language: Language; theme: Theme; complete: number } | undefined>(undefined);
  // Its place, asked one at a time: passes that come while it is pending share it, so a fence whose text changes
  // faster than the observer answers still gets its answer within a frame
  const place = useRef<Promise<boolean> | undefined>(undefined);
  const placed = () => place.current ??= new Promise<boolean>(resolve => {
    let settled = false;
    const done = (inSight: boolean) => {
      if (settled) return;
      settled = true;
      forget();
      clearTimeout(timer);
      place.current = undefined;
      resolve(inSight);
    };
    const forget = root.current ? whenPlaced(root.current, done) : () => {};
    const timer = setTimeout(() => done(false), root.current ? PLACE_WAIT_MS : 0);
  });

  const ask = () => {
    next.current = undefined;
    const asked = want.current;
    if (!asked) return;
    const ctrl = new AbortController();
    pass.current = { ctrl, ...asked };
    const end = () => { if (pass.current?.ctrl === ctrl) pass.current = undefined; };
    const prev = landed.current;
    const fromLine = prev && prev.language === asked.language && prev.theme === asked.theme && asked.code.startsWith(prev.code) ? prev.complete : 0;
    void placed().then(inSight => {
      if (ctrl.signal.aborted) return;
      // Asked out of sight, the pass waits behind the fences asked before it, until the reader scrolls to this one
      const unwatch = !inSight && root.current ? whenInSight(root.current, () => promoteHighlight(ctrl.signal)) : () => {};
      ctrl.signal.addEventListener('abort', unwatch, { once: true });
      return requestCodeHighlightDelta(asked.code, asked.language, asked.theme, { signal: ctrl.signal, first: inSight, fromLine }).finally(unwatch).then(({ lines, fromLine: start }) => {
        if (ctrl.signal.aborted) return;
        end();
        const had = coloredRef.current;
        // A pass over a longer text of the fence colours the complete lines of the one before as it did: they keep
        // their elements, which React passes over
        const same = had && had.language === asked.language && had.theme === asked.theme && asked.code.startsWith(had.code);
        if (start > 0 && (!same || had.rows.complete.length < start)) {
          landed.current = undefined;
          next.current = setTimeout(ask, 0);
          return;
        }
        const kept = start > 0 ? had!.rows.complete.slice(0, start) : (same ? had.rows.complete : []);
        const rows = coloredRows(lines, asked.theme === 'light', kept, start);
        const nextColored: Colored = { ...asked, tail: asked.code.lastIndexOf('\n') + 1, rows };
        coloredRef.current = nextColored;
        landed.current = { code: asked.code, language: asked.language, theme: asked.theme, complete: rows.complete.length };
        setColored(nextColored);
        if (want.current && want.current.code !== asked.code) next.current = setTimeout(ask, STREAM_SETTLE_MS);
      });
    }).catch(end /* Plain source remains when a grammar cannot load. */);
  };
  useEffect(() => {
    const running = pass.current;
    // A pass for another text than this one's start, scheme or grammar is of no use
    if (running && (running.language !== language || running.theme !== theme || !code.startsWith(running.code))) {
      running.ctrl.abort();
      pass.current = undefined;
    }
    want.current = language ? { code, language, theme } : undefined;
    if (!language || pass.current) return;
    // A first pass, a switch of scheme or a replaced text asks at once, even past a wait already set; a streaming fence
    // a while after its last pass landed
    const last = landed.current;
    const settle = !!last && last.theme === theme && last.code !== code && code.startsWith(last.code);
    if (next.current !== undefined) {
      if (settle) return;
      clearTimeout(next.current);
    }
    next.current = setTimeout(ask, settle ? STREAM_SETTLE_MS : 0);
  }, [code, language, theme]);
  // A fence that left the page withdraws its pass, so the worker does not tokenize text no one sees
  useEffect(() => () => {
    pass.current?.ctrl.abort();
    pass.current = undefined;
    clearTimeout(next.current);
    next.current = undefined;
  }, []);

  // Tokens of the other scheme have no colours for this one: the source shows plain until it is coloured again
  const usable = language && colored?.language === language && colored.theme === theme ? colored : undefined;
  const plainLines = useMemo(createPlainLines, [usable]);
  // The wrapper carries the hover group and anchors the copy button outside the scrolling <pre>,
  // so the button stays pinned to the top-right corner while long lines scroll sideways
  return <div ref={root} className="code-fence group/code-output relative min-w-0">
    {copy && <OutputCopy text={code} label={t('code.copyCode')} />}
    <CodeSurface><code className={usable ? 'code-syntax' : undefined}>{usable ? syntaxChildren(code, usable, plainLines) : plainLines(code)}</code></CodeSurface>
  </div>;
});

// Every source line is a block of its own (`.code-line`). WebKit lays a block's inline content out again from scratch
// when text changes in a block that also holds an inline box (a token span) or when a node leaves it, and parks the old
// layout until an idle frame of a focused window (docs/dev/desktop.md, page memory). As one block, a fence that streams
// was laid out again and parked whole on every reveal pass; as lines, only the line that grows is.
// Each line but the last keeps its newline: a blank line then has a line's height, and a hand-made selection copies blank
// lines (WebKit and Blink emit nothing for an empty block). The text is the source exactly, as when it was one text run
const codeLine = (row: number, children: ReactNode, newline: boolean) =>
  <span key={row} className="code-line">{children}{newline && '\n'}</span>;

// Reuse complete plain rows while the worker is catching up or the fence has no grammar.
function createPlainLines() {
  let base = 0;
  let previous = '';
  let tail = 0;
  let complete: ReactNode[] = [];
  return (text: string, row = 0) => {
    let scan = previous.length;
    if (base !== row || !text.startsWith(previous)) {
      scan = 0;
      complete = [];
      base = row;
      tail = 0;
    }
    for (let end = text.indexOf('\n', scan); end !== -1; end = text.indexOf('\n', tail)) {
      complete.push(codeLine(base + complete.length, text.slice(tail, end), true));
      tail = end + 1;
    }
    previous = text;
    return [...complete, codeLine(base + complete.length, text.slice(tail), false)];
  };
}

// A pass's coloured lines, made once when it lands: a fence that streams on renders them as the same elements chunk
// after chunk. Complete rows include their newline; the final row in `all` has none. When `startLine > 0`, `lines[i]`
// carries tokens for source row `startLine + i` and `kept` already holds rows `0..startLine - 1`.
interface ColoredRows { complete: ReactNode[]; all: ReactNode[] }
function coloredRows(lines: CodeToken[][], light: boolean, kept: ReactNode[], startLine = 0): ColoredRows {
  const tokens = (row: number) => lines[row - startLine]!.map((token, index) => {
    const color = light ? token.light : token.dark;
    return color ? <span key={index} style={colorStyle(color)}>{token.text}</span> : token.text;
  });
  const complete = kept.slice();
  const last = startLine + lines.length - 1;
  for (let row = complete.length; row < last; row++) complete.push(codeLine(row, tokens(row), true));
  return { complete, all: last < startLine ? complete : [...complete, codeLine(last, tokens(last), false)] };
}

// Coloured lines for the part of `code` that the last tokenized text covers. While a fence streams, the new text
// extends the old one: its complete lines keep their colours and only the growing tail renders plain until the next pass
function syntaxChildren(code: string, colored: Colored, plainLines: ReturnType<typeof createPlainLines>): ReactNode[] {
  const { complete, all } = colored.rows;
  if (colored.code === code) return all;
  if (!code.startsWith(colored.code)) return plainLines(code);
  // Kept lines are all followed by more text while the fence streams
  return complete.concat(plainLines(code.slice(colored.tail), complete.length));
}

// Defer syntax-highlight worker jobs and React state commits while any scroll container is actively moving,
// so cards flying through the viewport never contend with scroll frames
const SCROLL_IDLE_MS = 150;
let lastScrollTime = -SCROLL_IDLE_MS;
let scrollListenerAttached = false;

function ensureScrollTracker() {
  if (scrollListenerAttached || typeof window === 'undefined') return;
  scrollListenerAttached = true;
  window.addEventListener('scroll', () => { lastScrollTime = performance.now(); }, { capture: true, passive: true });
}

// A slow or failed worker must not keep a review unreadable. Normally the first rows arrive already coloured.
const REVIEW_PLAIN_AFTER_MS = 400;
const DIFF_BLOCK = 40;
interface DiffChunk { rows: CodeDiffRow[]; start: number; codeRows: number; hunkRows: number }
function chunkDiffRows(rows: CodeDiffRow[]): DiffChunk[] {
  const out: DiffChunk[] = [];
  const total = rows.length;
  for (let i = 0; i < total; i += DIFF_BLOCK) {
    const slice = rows.slice(i, i + DIFF_BLOCK);
    let codeRows = 0;
    let hunkRows = 0;
    for (let k = 0; k < slice.length; k++) {
      const idx = i + k;
      if (slice[k]!.kind === 'hunk') {
        if (idx > 0 && idx < total - 1) hunkRows++;
      } else {
        codeRows++;
      }
    }
    out.push({ rows: slice, start: i, codeRows, hunkRows });
  }
  return out;
}

function pendingChunkHeight(chunk: DiffChunk, saved?: number): CSSProperties {
  if (saved && saved > 0) return { '--diff-block-rows': chunk.rows.length, height: saved } as CSSProperties;
  const height = chunk.hunkRows > 0
    ? `calc(${chunk.codeRows} * var(--code-output-line-height) + ${chunk.hunkRows} * (var(--spacing-diff-hunk) + var(--spacing-gap)))`
    : `calc(${chunk.codeRows} * var(--code-output-line-height))`;
  return { '--diff-block-rows': chunk.rows.length, height } as CSSProperties;
}

// Where a diff sits in the session: the tool call and which of its diffs (counted in `contents`, or `content` alone)
export interface DiffLocation { toolCallId: string; nth: number }

// Shared production version of the selected code-detail LAB design. A page view's diff carries its source without the
// file texts (`omitted`): rows highlight from the visible segments, and copying asks the host for the new file
// `whole`: the diff at its full height, its container scrolling it (the review), instead of a capped box of its own
export const DiffBlock = memo(function DiffBlock({ lines, source, path = '', locate, whole, windowed, initialAnchor = 0 }: { lines: DiffLine[]; source?: DiffSource; path?: string; locate?: DiffLocation; whole?: boolean; windowed?: boolean; initialAnchor?: number }) {
  // Memo / a cached parent can skip this on a language switch: subscribe so the strings follow the new locale
  useLocale();
  const root = useRef<HTMLDivElement>(null);
  const theme = useTheme();
  const light = theme === 'light';
  const plain = useMemo(() => plainDiffRows(lines), [lines]);
  const [colored, setColored] = useState<{ lines: DiffLine[]; source?: DiffSource; path: string; theme: Theme; rows: CodeDiffRow[] } | undefined>(() => {
    if (!whole || source) return undefined;
    const hit = cachedWholeDiff(lines, path, theme);
    return hit ? { lines, source, path, theme, rows: hit } : undefined;
  });
  const cachedRows = whole && !source ? cachedWholeDiff(lines, path, theme) : undefined;
  const isColored = (colored?.lines === lines && colored.source === source && colored.path === path && colored.theme === theme) || cachedRows !== undefined;
  const [fallback, setFallback] = useState<DiffLine[]>();
  const rows = colored?.lines === lines && colored.source === source && colored.path === path && colored.theme === theme
    ? colored.rows
    : (cachedRows ?? plain);
  const scrolledX = useRef(false);
  const horzHint = useRef(false);
  const diffScroller = useRef<HTMLDivElement | null>(null);
  const scrollXRaf = useRef(0);
  const scrollIdleTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const cancelScrollX = useCallback(() => {
    if (scrollXRaf.current) { cancelAnimationFrame(scrollXRaf.current); scrollXRaf.current = 0; }
    if (scrollIdleTimer.current !== undefined) { clearTimeout(scrollIdleTimer.current); scrollIdleTimer.current = undefined; }
  }, []);
  const bindDiffScroller = useCallback((el: HTMLDivElement | null) => {
    if (diffScroller.current !== el) {
      cancelScrollX();
      scrolledX.current = false;
      horzHint.current = false;
    }
    diffScroller.current = el;
    if (!el) return;
    const cleanupRoom = !whole ? scrollbarRoom(el) : undefined;
    return () => {
      cleanupRoom?.();
      cancelScrollX();
      scrolledX.current = false;
      horzHint.current = false;
      if (diffScroller.current === el) diffScroller.current = null;
    };
  }, [whole, cancelScrollX]);
  useEffect(() => cancelScrollX, [cancelScrollX]);
  const blocks = useMemo(() => (whole ? chunkDiffRows(rows) : undefined), [whole, rows]);
  const windowChunks = !!windowed && !!blocks && blocks.length > 2 && typeof IntersectionObserver !== 'undefined';
  const [nearBlocks, setNearBlocks] = useState<ReadonlySet<number>>(() => new Set(initialChunkIndices(blocks?.length ?? 2, initialAnchor)));
  const savedChunkHeights = useRef<number[]>([]);
  const prevLinesRef = useRef(lines);
  if (prevLinesRef.current !== lines) {
    prevLinesRef.current = lines;
    savedChunkHeights.current = [];
  }
  const chunkBatcher = useCallback<ChunkBatcher>(changes => {
    setNearBlocks(prev => {
      let next: Set<number> | undefined;
      for (const { index, near, height } of changes) {
        // Only record measured height when recycling an already-mounted chunk so never-mounted chunks keep dynamic CSS sizing.
        if (!near && height > 0 && prev.has(index)) savedChunkHeights.current[index] = height;
        const has = (next ?? prev).has(index);
        if (has === near) continue;
        next ??= new Set(prev);
        if (near) next.add(index);
        else next.delete(index);
      }
      return next ?? prev;
    });
  }, []);
  const chunkRef = useCallback((el: HTMLDivElement | null) => {
    if (!el || !windowChunks) return;
    const index = Number(el.dataset.chunk);
    const scroller = el.closest('[data-review-scroller]');
    if (!scroller) {
      // Defensive fallback if `windowed` is ever used outside ReviewView: never leave chunks stuck unmounted.
      chunkBatcher([{ index, near: true, height: 0 }]);
      return;
    }
    const hub = getChunkHub(scroller);
    hub.targets.set(el, { batcher: chunkBatcher, index });
    hub.io.observe(el);
    return () => {
      if (hub.targets.delete(el)) hub.io.unobserve(el);
    };
  }, [windowChunks, chunkBatcher, lines]);
  const copyText = useMemo(() => diffCopyText(lines, source), [lines, source]);
  const fetchSource = useContext(DiffSourceContext);
  // Falls back to the visible lines when the host no longer has the call (the session closed, the turn was replaced)
  const readSource = useCallback(async () => (await fetchSource!(locate!.toolCallId, locate!.nth))?.newText ?? copyText,
    [fetchSource, locate?.toolCallId, locate?.nth, copyText]);
  const fetchable = source?.omitted && locate && fetchSource;
  const language = codeLanguage(source?.path ?? path);

  useEffect(() => {
    const element = root.current;
    if (!element || !language || isColored) return;
    // ReviewFile already gates each read by proximity. Start as soon as its lines arrive: the chat scrolling
    // beside the opening panel has no bearing on them. Keep the card's reserved height until the worker answers.
    if (whole) {
      const ctrl = new AbortController();
      const showPlain = () => { if (!ctrl.signal.aborted) setFallback(lines); };
      const timer = setTimeout(showPlain, REVIEW_PLAIN_AFTER_MS);
      void requestDiffHighlight(lines, source, path, theme, ctrl.signal).then(rows => {
        if (!ctrl.signal.aborted) {
          if (!source) storeWholeDiff(lines, path, theme, rows);
          setColored({ lines, source, path, theme, rows });
        }
      }, showPlain).finally(() => clearTimeout(timer));
      return () => { ctrl.abort(); clearTimeout(timer); };
    }
    ensureScrollTracker();
    let current = true;
    let visible = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let ctrl: AbortController | undefined;
    const stop = () => {
      if (timer !== undefined) { clearTimeout(timer); timer = undefined; }
      if (ctrl) { ctrl.abort(); ctrl = undefined; }
    };
    const schedule = () => {
      if (!current || !visible || ctrl || timer !== undefined) return;
      const sinceScroll = performance.now() - lastScrollTime;
      if (sinceScroll < SCROLL_IDLE_MS) {
        timer = setTimeout(() => { timer = undefined; schedule(); }, SCROLL_IDLE_MS - sinceScroll + 16);
        return;
      }
      const myCtrl = new AbortController();
      ctrl = myCtrl;
      requestDiffHighlight(lines, source, path, theme, myCtrl.signal).then(nextRows => {
        if (!current || myCtrl.signal.aborted) return;
        const applyWhenIdle = () => {
          if (!current || !visible || myCtrl.signal.aborted) return;
          const idleFor = performance.now() - lastScrollTime;
          if (idleFor < SCROLL_IDLE_MS) {
            timer = setTimeout(() => { timer = undefined; applyWhenIdle(); }, SCROLL_IDLE_MS - idleFor + 16);
            return;
          }
          setColored({ lines, source, path, theme, rows: nextRows });
        };
        applyWhenIdle();
      }).catch(() => { /* Plain source remains available if aborted or a grammar cannot load. */ });
    };
    const unwatch = watchDiffSight(element, intersecting => {
      visible = intersecting && !element.closest('[inert]');
      if (visible) schedule();
      else stop();
    });
    return () => {
      current = false;
      stop();
      unwatch();
    };
  }, [lines, source, path, language, isColored, theme, whole]);

  if (whole && language && !isColored && fallback !== lines) return <div ref={root} className="review-pending" aria-busy="true" />;

  const renderRow = (row: CodeDiffRow, index: number) => row.kind === 'hunk' && (index === 0 || index === rows.length - 1) ? null : row.kind === 'hunk'
    ? <div className="diff-hunk relative h-diff-hunk border-y border-line my-gap-half text-fg-3 select-none" key={index} title={row.text} aria-label={row.text}>
        <span className="block w-diff-gutter text-center text-3 leading-gap" aria-hidden="true">···</span></div>
    : <div className="diff-row relative flex min-h-code-line bg-(--diff-row-bg)" data-kind={row.kind} key={index}>
      <span className={cn('diff-gutter w-diff-gutter shrink-0 text-right text-fg-3 select-none tabular-nums', row.kind === 'ctx' && 'pr-diff-sign')} aria-hidden="true">
        {row.kind === 'ctx' ? row.newLine : <>
          {row.kind === 'del' ? row.oldLine : row.newLine}
          <span className={cn('diff-sign inline-block w-diff-sign text-center', row.kind === 'add' ? 'text-ok' : 'text-danger')}>{row.kind === 'add' ? '+' : '−'}</span>
        </>}
      </span>
      <span className="diff-source block flex-1 pr-pad whitespace-pre">{row.tokens.length ? row.tokens.map((token, tokenIndex) => {
        const color = light ? token.light : token.dark;
        return color ? <span key={tokenIndex} style={colorStyle(color)}>{token.text}</span> : token.text;
      }) : '\u200b'}</span>
    </div>;

  return <div ref={root} className="group/code-output code-output diff-surface" data-language={language ?? 'plain'}>
    <OutputCopy text={copyText} label={source !== undefined && (!source.omitted || fetchable) ? t('code.copySource') : t('code.copyVisible')}
      read={fetchable ? readSource : undefined} />
    <div ref={bindDiffScroller} data-whole={whole || undefined} className={cn('diff-scroll scroll-thin py-gap-half', whole ? 'overflow-clip hover:overflow-x-auto focus-within:overflow-x-auto data-scrolled-x:overflow-x-auto' : 'max-h-code-output overflow-auto')} tabIndex={0} role="region" aria-label={t('code.diff')}
      onWheel={e => {
        if (e.deltaX !== 0 || (e.shiftKey && e.deltaY !== 0)) {
          horzHint.current = true;
          if (e.deltaX > 0 && !scrolledX.current) {
            const el = e.currentTarget;
            scrolledX.current = true;
            el.setAttribute('data-scrolled-x', '');
            // Verify on the next frame so a horizontal wheel over a narrow card (no horizontal overflow -> no scroll
            // event) clears `data-scrolled-x` immediately instead of leaving sticky gutters stuck on.
            if (!scrollXRaf.current && typeof requestAnimationFrame === 'function') {
              scrollXRaf.current = requestAnimationFrame(() => {
                scrollXRaf.current = 0;
                const next = el.scrollLeft > 0;
                if (next !== scrolledX.current) {
                  scrolledX.current = next;
                  el.toggleAttribute('data-scrolled-x', next);
                }
                if (!next) horzHint.current = false;
              });
            }
          }
        }
      }}
      onPointerDown={() => { horzHint.current = true; }}
      onTouchStart={() => { horzHint.current = true; }}
      onKeyDown={e => { if (DIFF_HORZ_KEYS.has(e.key)) horzHint.current = true; }}
      onScroll={e => {
        const el = e.currentTarget;
        const sync = () => {
          const next = el.scrollLeft > 0;
          if (next !== scrolledX.current) {
            scrolledX.current = next;
            el.toggleAttribute('data-scrolled-x', next);
          }
          if (!next) horzHint.current = false;
        };
        if (scrolledX.current || horzHint.current) {
          if (scrollIdleTimer.current !== undefined) {
            clearTimeout(scrollIdleTimer.current);
            scrollIdleTimer.current = undefined;
          }
          if (!scrollXRaf.current) {
            scrollXRaf.current = typeof requestAnimationFrame === 'function'
              ? requestAnimationFrame(() => { scrollXRaf.current = 0; sync(); })
              : (sync(), 0);
          }
          return;
        }
        if (scrollIdleTimer.current !== undefined) clearTimeout(scrollIdleTimer.current);
        scrollIdleTimer.current = setTimeout(() => {
          scrollIdleTimer.current = undefined;
          sync();
        }, DIFF_SCROLL_IDLE_MS);
      }}>
      <div className="diff-table min-w-full w-max font-mono text-mono leading-code-output">
        {blocks ? blocks.map((chunk, b) => {
          const mounted = !windowChunks || nearBlocks.has(b);
          return (
            <div key={b} ref={windowChunks ? chunkRef : undefined} data-chunk={b} data-pending={!mounted || undefined}
              className="diff-block" style={mounted ? { '--diff-block-rows': chunk.rows.length } as CSSProperties : pendingChunkHeight(chunk, savedChunkHeights.current[b])}>
              {mounted && chunk.rows.map((row, k) => renderRow(row, chunk.start + k))}
            </div>
          );
        }) : rows.map(renderRow)}
      </div>
    </div>
  </div>;
});
