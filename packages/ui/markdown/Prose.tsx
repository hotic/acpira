import { cloneElement, createContext, isValidElement, memo, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type ReactElement, type ReactNode } from 'react';
import { flushSync } from 'react-dom';
import { Block, Streamdown, defaultRehypePlugins, parseMarkdownIntoBlocks, type BlockProps, type Components, type ExtraProps } from 'streamdown';
import { cjk } from '@streamdown/cjk';
import { createProseMathPlugin, hasSingleDollarMath, withDisplayMath } from './singleDollarMath';
import type { ImageRef, TextBlock } from '@acpira/shared/transcript';
import { STREAM_DURATION_MS, STREAM_MOTION, restoredStreamText, useSmoothText, useStreamMotion, type StreamMotion } from './streamMotion';
import { applyGlyphRuns, createGlyphRuns, seedGlyphRuns, type GlyphRunState } from './glyphRuns';
import { CodeBlock } from './CodeBlock';
import { scrollbarRoom } from '../ui/scrollbarRoom';
import { InlineCode, Link } from './Link';
import { decodeLocalImageSrc, parseFileLink, rewriteDocumentHrefs, rewriteFileHrefs, sameImageSource } from './fileLinks';
import { imageMimeOf } from '@acpira/shared/attachments';
import { AgentImage } from './AgentImage';
import { DocumentImage, DocumentSource } from './DocumentImage';
import { Lightbox } from './Lightbox';
import { MermaidBlock } from './MermaidBlock';
import { mermaidDiagram } from './mermaidPlugin';
import { t, useLocale } from '../i18n';
import { Bell } from 'lucide-react';
import { QuietEntranceContext, Row, RowLabel, RowTarget } from '../ui/Row';
import { TASK_NOTE_TAG, isolateTaskNotes, rewriteTaskNotes, withTaskNotes } from './taskNotes';
import { Blockquote, rewriteAlerts } from './alerts';
import { createOversizedPlain } from './oversizedPlain';
import { createReferenceTail, pendingReferenceLabels } from './streamReferences';
import { installRowParser, type RowPrefix, type RowProcessor } from './streamRows';
import { carveTailSlice, STATIC_SLICE_THRESHOLD } from './oversizedStatic';

// Full Markdown via streamdown: GFM + KaTeX + Mermaid, streaming-aware (remend repairs incomplete syntax mid-stream).
// All typography lives in styles/prose.css under .acp-prose — Tailwind never scans node_modules, so streamdown's own classes don't resolve here.

// Unfiltered singleDollarTextMath turns "$5 and $10" into math; createProseMathPlugin adds Pandoc-flanked `$...$` instead.
// cjk relaxes CommonMark's flanking rules so `**…。**范围` still closes the bold run when punctuation meets a CJK letter
const MATH_PLUGIN = createProseMathPlugin();
const PLUGINS = { cjk, math: MATH_PLUGIN, mermaid: mermaidDiagram };
const PLUGINS_NO_MATH = { cjk, mermaid: mermaidDiagram };
// Module-level: streamdown's top-level memo compares props by reference, so every config object must be stable
const LINK_SAFETY = { enabled: false };
const { raw: rehypeRaw, sanitize: rehypeSanitize, harden: rehypeHarden } = defaultRehypePlugins;
if (!rehypeRaw || !rehypeSanitize || !rehypeHarden) throw new Error('streamdown default rehype plugins missing');
const PROSE_SANITIZE = withDisplayMath(rehypeSanitize);
const TASK_SANITIZE = withTaskNotes(PROSE_SANITIZE);
// Rewrite file:// before sanitize/harden; urlTransform runs too late and harden would paint ` [blocked]`.
const REHYPE = [rehypeRaw, rewriteFileHrefs, rewriteTaskNotes, TASK_SANITIZE, rehypeHarden, rewriteAlerts, wrapListItemRuns];
// Plain Markdown without `<` or `|` has no raw HTML, task notifications or GFM tables (rehypeRaw's HTML parser only
// changes table whitespace); keeping sanitize + harden preserves identical attribute and URL filtering.
const REHYPE_NO_RAW = [rewriteFileHrefs, TASK_SANITIZE, rehypeHarden, rewriteAlerts, wrapListItemRuns];
// rehype-katex renders both `$$...$$` spans and fenced/raw `language-math` blocks (```math / ~~~math).
const FENCED_OR_RAW_MATH = /(?:`{3,}|~{3,})[ \t]*math\b|language-math\b/i;
const needsMath = (content: string) =>
  content.includes('$$') || hasSingleDollarMath(content)
  || (content.includes('\\(') && content.includes('\\)')) || (content.includes('\\[') && content.includes('\\]'))
  || ((content.includes('```') || content.includes('~~~') || content.includes('language-math')) && FENCED_OR_RAW_MATH.test(content));
const REPLY_CLASS = 'acp-prose flex min-w-0 flex-col gap-gap text-1 text-fg-1';
const THOUGHT_CLASS = 'acp-prose acp-thought flex min-w-0 flex-col gap-gap text-2 text-fg-2';
// Static mode renders the whole markdown at once without splitting into blocks; passing a single-element splitter skips
// streamdown's unconditional marked.lex pass on settled turns.
const STATIC_BLOCKS = (markdown: string) => [markdown];

const PlainChunk = memo(function PlainChunk({ text }: { text: string }) {
  return <div className="acp-prose-chunk">{text}</div>;
});

interface ProseStreamdownProps {
  content: string;
  live: boolean;
  busy: boolean;
  animated: StreamMotion['animation'] | false;
  hasMath: boolean;
  hasRaw: boolean;
  className: string;
  images: ImageRef[] | undefined;
  blocks: LiveBlocksState;
}

// Memoized inner renderer: incoming stream chunks that only grow `useSmoothText`'s buffer without changing the
// currently revealed `content` bail out here instead of re-running Streamdown's Markdown pipeline.
const ProseStreamdown = memo(function ProseStreamdown({
  content, live, busy, animated, hasMath, hasRaw, className, images, blocks,
}: ProseStreamdownProps) {
  return (
    <MarkdownImages.Provider value={images}>
    <LiveBlocks.Provider value={blocks}>
    <Streamdown
      mode={live ? 'streaming' : 'static'}
      isAnimating={busy}
      animated={busy && animated}
      parseIncompleteMarkdown={busy}
      controls={false}
      lineNumbers={false}
      codeBlockMaxHeight={0}
      tableMaxHeight={0}
      linkSafety={LINK_SAFETY}
      rehypePlugins={hasRaw ? REHYPE : REHYPE_NO_RAW}
      plugins={hasMath ? PLUGINS : PLUGINS_NO_MATH}
      components={COMPONENTS}
      BlockComponent={SettlingBlock}
      parseMarkdownIntoBlocksFn={live ? blocks.parse : STATIC_BLOCKS}
      className={className}
    >
      {content}
    </Streamdown>
    </LiveBlocks.Provider>
    </MarkdownImages.Provider>
  );
});
// `motion` is a stable module-level config (streamdown compares props by reference); the LAB passes alternatives.
// `onBusy` hears whether the text is still being drawn (received, paced out or fading in), for a turn that waits for
// its reply to finish on screen before folding its process away; pass a stable function.
// `tone="thought"` renders reasoning text: the secondary type scale and colour, with headings kept at body size (prose.css `.acp-thought`)
export const Prose = memo(function Prose({ block, motion = STREAM_MOTION, onBusy, tone = 'reply' }: { block: TextBlock; motion?: StreamMotion; onBusy?: (busy: boolean) => void; tone?: 'reply' | 'thought' }) {
  // memo keeps a row from rendering again; the locale context still reaches it after a language change
  useLocale();
  // A block still streaming when its thread mounts quietly (the session reopened mid-turn) was already on screen:
  // without this every return to a session whose turn is held open (Claude waiting on background subagents)
  // replayed its last reply from the first character
  const quiet = useContext(QuietEntranceContext);
  const [resume] = useState(() => !!block.streaming && quiet.current);
  // Text that grows in a quiet commit (switching back to a kept session, then the host's catch-up for the time away)
  // was written while the reader looked elsewhere: it shows at once instead of being paced out again. A resumed block
  // gets this too, since the catch-up lands after its mount
  const caughtUp = quiet.current || restoredStreamText.has(block);
  const smooth = useSmoothText(block.markdown, !!block.streaming, motion.pace, resume, caughtUp);
  // Still draining counts as streaming: the renderer keeps its streaming mode until the visible text catches up
  const streaming = !!block.streaming || smooth.draining;
  const { animated, animating } = useStreamMotion(streaming, motion);
  const busy = streaming || animating;
  const wasStreamedRef = useRef(false);
  const [plainChunks] = useState(createOversizedPlain);
  const [visibleReferenceTail] = useState(createReferenceTail);
  const showedChunks = useRef(false);
  const canSliceStatic = !busy && !wasStreamedRef.current && !block.images?.length && smooth.text.length >= STATIC_SLICE_THRESHOLD;
  // Discovering a new plain block scans from its head, including the entire revealed string for a large log or
  // ordered list. Keep the existing fast path for smaller blocks, live replies and already-rendered plain chunks.
  const chunks = block.images?.length || (canSliceStatic && !showedChunks.current) ? undefined : plainChunks(block.markdown, smooth.text.length);
  const [blocks] = useState(() => createLiveBlocks(resume));
  blocks.runs = runsFit(motion);
  // Switching back from plain chunks must not replay an entrance for already visible text.
  if (caughtUp || showedChunks.current) blocks.resume = true;
  useLayoutEffect(() => {
    blocks.resume = false;
    showedChunks.current = !!chunks;
  });
  useEffect(() => { onBusy?.(busy); }, [busy, onBusy]);
  useEffect(() => () => onBusy?.(false), [onBusy]);
  const className = tone === 'thought' ? THOUGHT_CLASS : REPLY_CLASS;
  if (canSliceStatic && !chunks) return <StaticProse text={smooth.text} className={className} />;
  // The turn heading already indicates waiting before the first visible words.
  if (!/\S/.test(smooth.text)) return null;
  // The plain path has no glyph decoration to remove when the turn finishes.
  if (chunks) return <div className={className}><div className="acp-prose-chunks">
    {chunks.map((text, index) => <PlainChunk key={index} text={text} />)}
  </div></div>;
  if (busy) wasStreamedRef.current = true;
  const live = wasStreamedRef.current;
  const content = isolateTaskNotes(streaming && !caughtUp ? visibleReferenceTail(smooth.text, block.markdown, !!block.streaming) : smooth.text);
  // Keep the same parser, provider and plugin identities after a streamed reply finishes.
  // SettlingBlock narrows plugins per block; never-streamed replies narrow them directly here.
  const hasMath = live || needsMath(content);
  const hasRaw = live || content.includes('<') || content.includes('|');
  return (
    <ProseStreamdown
      content={content}
      live={live}
      busy={busy}
      animated={animated}
      hasMath={hasMath}
      hasRaw={hasRaw}
      className={className}
      images={block.images}
      blocks={blocks}
    />
  );
});

// A transcript can supply its fractional scroll correction and engine-specific landing watch without a Markdown → chat import.
export const StaticProseScrollContext = createContext<((scroller: HTMLElement) => (() => void) | undefined) | undefined>(undefined);

const DOCUMENT_REHYPE = [rehypeRaw, rewriteDocumentHrefs, PROSE_SANITIZE, rehypeHarden, rewriteAlerts, wrapListItemRuns];
const DOCUMENT_NO_RAW = [rewriteDocumentHrefs, PROSE_SANITIZE, rehypeHarden, rewriteAlerts, wrapListItemRuns];

// File previews share the static Markdown pipeline without entering the transcript's streaming / attachment lifecycle.
export function DocumentProse({ text }: { text: string }) {
  return <StaticSlice text={text} className={REPLY_CLASS} document />;
}

const StaticSlice = memo(function StaticSlice({ text, className, document }: { text: string; className: string; document?: boolean }) {
  const content = document ? text : isolateTaskNotes(text);
  const hasRaw = content.includes('<') || content.includes('|');
  return (
    <Streamdown
      mode="static"
      controls={false}
      lineNumbers={false}
      codeBlockMaxHeight={0}
      tableMaxHeight={0}
      linkSafety={LINK_SAFETY}
      rehypePlugins={document ? (hasRaw ? DOCUMENT_REHYPE : DOCUMENT_NO_RAW) : (hasRaw ? REHYPE : REHYPE_NO_RAW)}
      plugins={needsMath(content) ? PLUGINS : PLUGINS_NO_MATH}
      components={document ? DOCUMENT_COMPONENTS : COMPONENTS}
      parseMarkdownIntoBlocksFn={STATIC_BLOCKS}
      className={`${className} [contain:layout_style]`}
    >{content}</Streamdown>
  );
});

function staticSlice(text: string, end: number) {
  const { start } = carveTailSlice(text, end);
  return { start, text: text.slice(start, end) };
}

function initialStaticSlices(text: string) {
  return { text, slices: [staticSlice(text, text.length)] };
}

function StaticProse({ text, className }: { text: string; className: string }) {
  const [state, setState] = useState(() => initialStaticSlices(text));
  if (state.text !== text) setState(initialStaticSlices(text));
  const root = useRef<HTMLDivElement>(null);
  const restore = useRef<(() => void) | undefined>(undefined);
  const capture = useContext(StaticProseScrollContext);
  const hasHiddenSlices = state.slices[0]!.start > 0;
  // Register before parent layout effects (useLinkJump) so an initial-mount excerpt jump never misses the listener
  useLayoutEffect(() => {
    const block = root.current;
    if (!hasHiddenSlices || !block) return;
    const expandAll = () => {
      setState(cur => {
        const head = cur.slices[0];
        if (!head || head.start <= 0) return cur;
        const prepended: { start: number; text: string }[] = [];
        let end = head.start;
        while (end > 0) {
          const next = staticSlice(cur.text, end);
          prepended.push(next);
          end = next.start;
        }
        prepended.reverse();
        return { text: cur.text, slices: [...prepended, ...cur.slices] };
      });
    };
    block.addEventListener('acpira:mount-all', expandAll);
    return () => { block.removeEventListener('acpira:mount-all', expandAll); };
  }, [hasHiddenSlices]);
  useEffect(() => {
    const shownStart = state.slices[0]!.start;
    const block = root.current;
    if (!shownStart || !block) return;
    const scroller = staticScroller(block);
    if (!scroller) return;
    return watchStaticPrepend(block, scroller, () => {
      const slice = staticSlice(state.text, shownStart);
      restore.current = capture?.(scroller);
      if (!restore.current) {
        // Other scrollports have no shared scroll controller: hold the first existing slice itself.
        const anchor = block.firstElementChild!;
        const top = anchor.getBoundingClientRect().top;
        restore.current = () => { scroller.scrollTop += anchor.getBoundingClientRect().top - top; };
      }
      flushSync(() => setState({ text: state.text, slices: [slice, ...state.slices] }));
    });
  }, [state, capture]);
  useLayoutEffect(() => {
    const land = restore.current;
    restore.current = undefined;
    land?.();
  }, [state]);
  return <div ref={root} data-static-more={state.slices[0]!.start > 0 ? '' : undefined} className={className}>
    {state.slices.map(slice => <StaticSlice key={slice.start} text={slice.text} className={className} />)}
  </div>;
}

function staticScroller(block: HTMLElement) {
  for (let el = block.parentElement; el; el = el.parentElement) {
    if (el.hasAttribute('data-thread') || /^(auto|scroll)$/.test(getComputedStyle(el).overflowY)) return el;
  }
}

const STATIC_LOAD_MARGIN = 800;
const STATIC_SCROLL_INTENT_MS = 400;
const STATIC_SCROLL_IDLE_MS = 120;

function watchStaticPrepend(block: HTMLElement, scroller: HTMLElement, prepend: () => void) {
  const listeners = new AbortController();
  const passive = { passive: true, signal: listeners.signal };
  let intent: { top: number; height: number; width: number; viewport: number; until: number } | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let touch: { x: number; y: number } | undefined;
  let thumb = false;
  const reset = () => { clearTimeout(timer); timer = undefined; intent = undefined; thumb = false; };
  const sameSize = (snap: NonNullable<typeof intent>) => snap.height === scroller.scrollHeight
    && snap.viewport === scroller.clientHeight && snap.width === scroller.clientWidth;
  const nearTop = () => {
    const port = scroller.getBoundingClientRect();
    const rect = block.getBoundingClientRect();
    return rect.top >= port.top - STATIC_LOAD_MARGIN && rect.top < port.bottom && rect.bottom > port.top;
  };
  const schedule = (snap: NonNullable<typeof intent>) => {
    clearTimeout(timer);
    if (!nearTop()) return;
    // Moving scrollTop in the middle of a native wheel animation can discard the rest of its travel.
    timer = setTimeout(() => {
      const ready = scroller.scrollTop === snap.top && sameSize(snap) && nearTop();
      reset();
      if (ready) prepend();
    }, snap.top <= 0 ? 0 : STATIC_SCROLL_IDLE_MS);
  };
  const arm = (pullAtEdge: boolean) => {
    const top = scroller.scrollTop;
    intent = { top, height: scroller.scrollHeight, width: scroller.clientWidth, viewport: scroller.clientHeight, until: performance.now() + STATIC_SCROLL_INTENT_MS };
    if (pullAtEdge && top <= 0 && intent.viewport > 0 && intent.width > 0) schedule(intent);
  };
  const takesUpwardScroll = (target: EventTarget | null) => {
    for (let el = target as HTMLElement | null; el && el !== scroller; el = el.parentElement) {
      if (el.nodeType !== 1 || el.scrollHeight <= el.clientHeight) continue;
      const { overflowY, overscrollBehaviorY } = getComputedStyle(el);
      if ((overflowY === 'auto' || overflowY === 'scroll') && (el.scrollTop > 0 || overscrollBehaviorY === 'contain' || overscrollBehaviorY === 'none')) return false;
    }
    return true;
  };
  scroller.addEventListener('wheel', e => {
    if (!e.isTrusted) return;
    reset();
    if (!e.defaultPrevented && !e.ctrlKey && e.deltaY < 0 && -e.deltaY >= Math.abs(e.deltaX) && takesUpwardScroll(e.target)) arm(true);
  }, passive);
  scroller.addEventListener('keydown', e => {
    if (!e.isTrusted) return;
    reset();
    if (e.target === scroller && !e.defaultPrevented && !e.ctrlKey && !e.metaKey && !e.altKey
      && (e.key === 'ArrowUp' || e.key === 'PageUp' || e.key === 'Home' || (e.key === ' ' && e.shiftKey))) arm(true);
  }, passive);
  scroller.addEventListener('touchstart', e => {
    if (!e.isTrusted) return;
    reset();
    const point = e.touches.length === 1 ? e.touches[0] : undefined;
    touch = point && { x: point.clientX, y: point.clientY };
  }, passive);
  scroller.addEventListener('touchmove', e => {
    if (!e.isTrusted || !touch || e.defaultPrevented || e.touches.length !== 1) return;
    const { clientX: x, clientY: y } = e.touches[0]!;
    const dy = y - touch.y;
    const dx = Math.abs(x - touch.x);
    if (Math.max(Math.abs(dy), dx) < 4) return;
    touch = { x, y };
    reset();
    if (dy >= Math.max(4, dx) && takesUpwardScroll(e.target)) arm(true);
  }, passive);
  scroller.addEventListener('touchend', () => { touch = undefined; }, passive);
  scroller.addEventListener('touchcancel', () => { touch = undefined; reset(); }, passive);
  scroller.addEventListener('pointerdown', e => {
    if (!e.isTrusted) return;
    reset();
    if (e.target === scroller && e.button === 0 && e.pointerType === 'mouse') { arm(false); thumb = true; }
  }, passive);
  window.addEventListener('pointerup', () => { thumb = false; }, passive);
  window.addEventListener('pointercancel', () => { if (thumb) reset(); }, passive);
  scroller.addEventListener('scroll', e => {
    // Scripted scrollTop writes also dispatch trusted scroll events. Require a fresh directional gesture and reject
    // viewport resizes and changes in content height (including sessionEarlier and our own prepend).
    const snap = intent;
    if (!snap || e.target !== scroller || !e.isTrusted) return;
    if ((!thumb && performance.now() >= snap.until) || !sameSize(snap)) { reset(); return; }
    const top = scroller.scrollTop;
    if (top === snap.top) return;
    const up = top < snap.top;
    snap.top = top;
    if (up) {
      snap.until = performance.now() + STATIC_SCROLL_INTENT_MS;
      schedule(snap);
    } else if (!thumb) reset();
    else clearTimeout(timer);
  }, passive);
  return () => { reset(); listeners.abort(); };
}

// streamdown's animate plugin wraps every character of an animated block in its own span and keeps a plugin per
// block, so while a turn streams every block it has ever animated stays one span per character: a minute of
// Claude thinking left ~14k spans in the live thought, and each 32 ms reveal tick paid style, pre-paint,
// compositing-input and layout work over all of them (the main thread saturated and the renderer grew to GBs).
// Only the streaming tail needs the entrance; a block two or more behind it has long finished fading and renders
// as plain text again. The block just before the tail keeps its spans so its last glyphs finish their fade.
const ANIMATED_TAIL_BLOCKS = 2;

// `resume` holds for the first render of a resumed block (see Prose): its text is already on screen, so the tail
// blocks' animate plugins start past it instead of fading every glyph in again
// `runs`: the entrance is drawn by glyphRuns.ts instead of streamdown's per-character spans (the production motion; the
// LAB's alternative entrances with a stagger or another animation keep streamdown's plugin)
interface LiveBlocksState { count: number; resume: boolean; runs: boolean; parse: (markdown: string) => string[] }

const runsFit = (motion: StreamMotion) => motion.animation.animation === 'acpGlyph' && !motion.animation.stagger;

// Marked can split a display at a line like "+ I" before the math tokenizer sees it.
// Join only the affected blocks. Keep their original text and offsets for the streaming prefix.
function splitLiveMarkdown(markdown: string) {
  const parts = parseMarkdownIntoBlocks(markdown);
  if (parts.length < 2 || !markdown.includes('\\[') || !markdown.includes('\\]')) return parts;
  const joined: string[] = [];
  let start = 0;
  let open = false;
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i]!;
    const close = part.lastIndexOf('\\]');
    if (close >= 0) open = false;
    if (part.lastIndexOf('\\[') > close) open = true;
    if (!open) {
      joined.push(start === i ? part : parts.slice(start, i + 1).join(''));
      start = i + 1;
    }
  }
  return open ? joined.concat(parts.slice(start)) : joined;
}

// Per Prose instance: streamdown memoizes its block split on this function's identity, and the blocks render
// right after the split in the same pass, so they read the current count from it
export function createLiveBlocks(resume: boolean): LiveBlocksState {
  let previous = '';
  let prefix: string[] = [];
  let offset = 0;
  let whole = false;
  const state: LiveBlocksState = {
    count: 0,
    resume,
    runs: true,
    parse: markdown => {
      const append = markdown.startsWith(previous);
      if (!append) {
        prefix = [];
        offset = 0;
        whole = false;
      }
      // Definitions and footnotes need one document-wide parse. Marked can drop duplicate
      // definitions from its split and normalizes CRs in token offsets.
      const added = markdown.slice(append ? Math.max(0, previous.length - 1) : 0);
      whole ||= added.includes('[^') || added.includes(']:') || added.includes('\r');
      previous = markdown;
      if (whole) {
        // A late definition merges paragraphs already on screen into block zero. Its old glyph
        // count only described the first paragraph; start the merged block fully visible.
        if (state.count > 1) state.resume = true;
        state.count = 1;
        return [markdown];
      }
      const rest = markdown.slice(offset);
      // A single line starting with a letter is one paragraph. Marked also tokenizes
      // all its inline formatting, work the Markdown renderer will do again.
      const tail = !rest.includes('\n') && /^\p{L}/u.test(rest) ? [rest] : splitLiveMarkdown(rest);
      const blocks = !prefix.length ? tail : prefix.concat(tail);
      // Restart only at a top-level token after a blank line, with two tokens still live.
      // An unclosed fence, HTML element or math span stays inside one Streamdown block.
      let end = offset;
      let settled = 0;
      for (let i = 0; i < tail.length - 2; i++) {
        const raw = tail[i]!;
        if (!markdown.startsWith(raw, end)) break;
        end += raw.length;
        if (raw.endsWith('\n\n') && /^(?:\p{L}|#{1,6} |`{3,}|~{3,})/u.test(tail[i + 1]!)) {
          offset = end;
          settled = i + 1;
        }
      }
      if (settled) prefix = blocks.slice(0, prefix.length + settled);
      state.count = blocks.length;
      return blocks;
    },
  };
  return state;
}

const LiveBlocks = createContext<LiveBlocksState | undefined>(undefined);

type RehypeList = NonNullable<BlockProps['rehypePlugins']>;

// JSX and shell pipes in an open fence are literal text. Avoid running an HTML
// parser over the whole program on every reveal. Keep the normal path as soon
// as there could be a closer, even a marker inside a string.
function blockVariant(content: string) {
  const raw = content.includes('<') || content.includes('|');
  const literal = raw && /^(?:```|~~~)[\w+-]*\n/.test(content)
    && !content.includes(content.slice(0, 3), 3) && !/[\r\0]/.test(content);
  return (needsMath(content) ? 1 : 0) | (raw && !literal ? 2 : 0);
}

const noMathRemark = new WeakMap<object, BlockProps['remarkPlugins']>();
function remarkForBlock(remarkPlugins: BlockProps['remarkPlugins'], hasMath: boolean): BlockProps['remarkPlugins'] {
  if (hasMath || !remarkPlugins) return remarkPlugins;
  let stripped = noMathRemark.get(remarkPlugins);
  if (!stripped) {
    stripped = remarkPlugins.filter(p => p !== MATH_PLUGIN.remarkPlugin);
    noMathRemark.set(remarkPlugins, stripped);
  }
  return stripped;
}

function buildRehypeVariant(
  list: RehypeList,
  variant: number,
  replace?: { from: unknown; to: RehypeList[number] },
): RehypeList {
  const keepMath = (variant & 1) !== 0;
  const keepRaw = (variant & 2) !== 0;
  const out: RehypeList[number][] = [];
  for (const p of list) {
    if (!keepMath && p === MATH_PLUGIN.rehypePlugin) continue;
    if (!keepRaw && (p === rehypeRaw || p === rewriteTaskNotes)) continue;
    out.push(replace && p === replace.from ? replace.to : p);
  }
  return out;
}

// Streamdown appends math to REHYPE, and only appends animation while busy. Use the same
// settled lists on both sides of that change so Block's reference-equality memo can bail out.
const settledPlugins = [0, 1, 2, 3].map(variant => buildRehypeVariant([...REHYPE, MATH_PLUGIN.rehypePlugin], variant));
const animatedPlugins = new WeakMap<object, (RehypeList | undefined)[]>();

function animatedRehypeList(rehypePlugins: RehypeList, variant: number): RehypeList {
  if (variant === 3) return rehypePlugins;
  let table = animatedPlugins.get(rehypePlugins);
  if (!table) {
    table = [];
    animatedPlugins.set(rehypePlugins, table);
  }
  return table[variant] ??= buildRehypeVariant(rehypePlugins, variant);
}

// A run is drawn as a fading span until its fade has surely ended (the CSS duration, --stream-char-duration, plus a frame or two)
const RUN_FADE_MS = STREAM_DURATION_MS + 40;

// streamdown (2.6) caches its unified processors by plugin function name (100-entry LRU). Minting a new name per block
// built a fresh unified pipeline for every streamed paragraph and evicted cached processors; leasing a small pool of
// named slots keeps concurrent live tail blocks isolated while reusing compiled processors across the session.
interface GlyphSlot {
  state: GlyphRunState;
  prefix?: RowPrefix;
  plugin: () => (tree: Parameters<typeof applyGlyphRuns>[1]) => void;
  inUse: boolean;
  committed: boolean;
  acquiredAt: number;
  lists: WeakMap<object, (RehypeList | undefined)[]>;
}
const glyphSlots: GlyphSlot[] = [];
const MAX_UNCOMMITTED_POOL = 16;
const STALE_UNCOMMITTED_MS = 1000;

export function acquireGlyphSlot(): GlyphSlot {
  const now = performance.now();
  for (const slot of glyphSlots) {
    if (!slot.inUse) {
      slot.inUse = true;
      slot.committed = false;
      slot.acquiredAt = now;
      slot.state = createGlyphRuns();
      return slot;
    }
  }
  // Reclaim stale uncommitted slots (e.g. SSR or abandoned concurrent renders from earlier ticks) once the pool
  // reaches its soft cap, never stealing a sibling slot acquired during the current render pass.
  if (glyphSlots.length >= MAX_UNCOMMITTED_POOL) {
    for (const slot of glyphSlots) {
      if (!slot.committed && now - slot.acquiredAt > STALE_UNCOMMITTED_MS) {
        slot.prefix = undefined;
        slot.inUse = true;
        slot.acquiredAt = now;
        slot.state = createGlyphRuns();
        return slot;
      }
    }
  }
  const slot: GlyphSlot = {
    state: createGlyphRuns(),
    plugin(this: RowProcessor) {
      installRowParser(this, slot);
      return tree => applyGlyphRuns(slot.state, tree, performance.now(), RUN_FADE_MS);
    },
    inUse: true,
    committed: false,
    acquiredAt: now,
    lists: new WeakMap(),
  };
  Object.defineProperty(slot.plugin, 'name', { value: `acpGlyphRuns_${glyphSlots.length}` });
  glyphSlots.push(slot);
  return slot;
}

export function releaseGlyphSlot(slot: GlyphSlot): void {
  slot.prefix = undefined;
  slot.inUse = false;
  slot.committed = false;
}

function slotRehypeList(slot: GlyphSlot, animatePlugin: NonNullable<BlockProps['animatePlugin']>, rehypePlugins: RehypeList, variant: number): RehypeList {
  let table = slot.lists.get(rehypePlugins);
  if (!table) {
    table = [];
    slot.lists.set(rehypePlugins, table);
  }
  return table[variant] ??= buildRehypeVariant(rehypePlugins, variant, { from: animatePlugin.rehypePlugin, to: slot.plugin });
}

/** @internal Exposed for unit tests verifying slot reuse across streamed blocks. */
export function glyphSlotPoolSize(): number {
  return glyphSlots.length;
}

function SettlingBlock(props: BlockProps) {
  const live = useContext(LiveBlocks);
  const { animatePlugin, rehypePlugins } = props;
  const inTail = !!live && !!animatePlugin && !!rehypePlugins && props.index >= live.count - ANIMATED_TAIL_BLOCKS;
  const usingRuns = inTail && live.runs;
  const slotRef = useRef<GlyphSlot | undefined>(undefined);
  const ownerRef = useRef<object | undefined>(undefined);

  // Use useLayoutEffect so `committed` flips synchronously on commit and settled/unmounted slots return immediately.
  useLayoutEffect(() => {
    if (!usingRuns) {
      slotRef.current = undefined;
      ownerRef.current = undefined;
      return;
    }
    const slot = slotRef.current;
    if (slot) {
      slot.inUse = true;
      slot.committed = true;
    }
    return () => {
      if (slot) releaseGlyphSlot(slot);
    };
  }, [usingRuns]);

  // Streamdown repairs the source before splitting it. Block never uses this flag except
  // in its memo comparator, so forwarding it would invalidate even unchanged blocks at settle.
  const blockProps = { ...props, shouldParseIncompleteMarkdown: false };
  const variant = useMemo(() => blockVariant(props.content), [props.content]);
  const baseRemark = remarkForBlock(props.remarkPlugins, (variant & 1) !== 0);
  const hasPair = useMemo(() => props.content.includes(']['), [props.content]);
  const pendingRefs = props.shouldParseIncompleteMarkdown && hasPair;
  const remarkPlugins = useMemo(() => pendingRefs ? [...(baseRemark ?? []), pendingReferenceLabels] : baseRemark, [baseRemark, pendingRefs]);
  if (inTail && animatePlugin && rehypePlugins) {
    if (usingRuns) {
      let slot = slotRef.current;
      if (!slot) {
        slot = acquireGlyphSlot();
        slotRef.current = slot;
        ownerRef.current = animatePlugin;
      } else if (ownerRef.current !== animatePlugin) {
        slot.state = createGlyphRuns();
        ownerRef.current = animatePlugin;
      }
      if (live.resume) seedGlyphRuns(slot.state);
      return <Block {...blockProps} animatePlugin={null} remarkPlugins={remarkPlugins} rehypePlugins={slotRehypeList(slot, animatePlugin, rehypePlugins, variant)} />;
    }
    // The plugin counts rendered characters, which never exceed the markdown source, so every glyph of this
    // render counts as already shown; Block's commit then records the real count for the next chunk
    if (live.resume) animatePlugin.setPrevContentLength(props.content.length);
    return <Block {...blockProps} remarkPlugins={remarkPlugins} rehypePlugins={animatedRehypeList(rehypePlugins, variant)} />;
  }
  return <Block {...blockProps} animatePlugin={null} remarkPlugins={remarkPlugins} rehypePlugins={settledPlugins[variant]} />;
}

// streamdown routes fenced code through `code` and inline through `inlineCode`, telling them apart by a `data-block`
// marker that its default `pre` cloneElements onto the code child — so the `pre` override below must replicate that
// marker, and the `code` override must handle mermaid itself (MermaidBlock), since the plugin's renderer only runs inside the default component
const BASE_COMPONENTS: Components = {
  pre: ({ children }) => (isValidElement(children) ? cloneElement(children as ReactElement<Record<string, unknown>>, { 'data-block': 'true' }) : children),
  code: ({ className, children }) => {
    const lang = /language-(\w+)/.exec(className ?? '')?.[1];
    const code = textOf(children).replace(/\n$/, '');
    return lang === 'mermaid' ? <MermaidBlock chart={code} /> : <CodeBlock code={code} lang={lang} />;
  },
  inlineCode: InlineCode,
  a: Link,
  blockquote: Blockquote,
  img: MarkdownImage,
  table: ({ children }) => (
    <div ref={scrollbarRoom} className="acp-table scroll-thin overflow-x-auto rounded-lg border border-conversation-line">
      <table>{children}</table>
    </div>
  ),
  // A task notification the model wrote into its reply (`taskNotes.ts`)
  [TASK_NOTE_TAG]: TaskNote,
} as Components;

// Keep compact labels intact. A sentence (including a run of CJK without spaces) gets a readable
// minimum instead, letting the table scroll only when those minima no longer fit the reading column.
function readingCell(tag: 'td' | 'th') {
  const Cell = tag;
  return ({ node: _node, children, ...props }: ComponentProps<'td'> & ExtraProps) => {
    const sample = textOf(children).slice(0, 17);
    const prose = sample.length + (sample.match(/[^\x00-\x7f]/g)?.length ?? 0) > 16;
    return <Cell {...props} data-streamdown={tag === 'th' ? 'table-header-cell' : 'table-cell'} data-reading-cell={prose ? 'prose' : 'short'}>{children}</Cell>;
  };
}
const COMPONENTS: Components = { ...BASE_COMPONENTS, th: readingCell('th'), td: readingCell('td') };
const DOCUMENT_COMPONENTS = { ...BASE_COMPONENTS, img: DocumentImage, source: DocumentSource };

// One quiet row: who wrote it, the summary it claims, and the task id; the tooltip says the command row holds the real state
function TaskNote(props: Record<string, unknown>) {
  const field = (name: string) => (typeof props[name] === 'string' ? props[name] as string : '');
  const claim = field('data-summary') || field('data-status');
  const task = field('data-task');
  return (
    <Row data-task-note lead={<Bell className="size-icon" strokeWidth={1.5} />} title={t('prose.taskNote.hint')}
      trailing={task ? <span className="font-mono text-mono">{task}</span> : undefined}>
      <RowLabel>{t('prose.taskNote')}</RowLabel>
      {claim && <RowTarget>{claim}</RowTarget>}
    </Row>
  );
}

// The block's host-read local images; COMPONENTS is module-level, so the per-block list travels by context
const MarkdownImages = createContext<ImageRef[] | undefined>(undefined);

// A local image source resolves to the blob the host read; until then (or when the file could not be read) the card names the source.
// Web images open in the shell's Lightbox on click, matching local agent images.
function MarkdownImage({ src, alt }: ComponentProps<'img'> & ExtraProps) {
  const images = useContext(MarkdownImages);
  const [preview, setPreview] = useState(false);
  const written = typeof src === 'string' ? decodeLocalImageSrc(src) : undefined;
  if (written !== undefined) {
    const hit = images?.find(i => i.uri !== undefined && sameImageSource(i.uri, written));
    // Until the host's read lands, the type comes from the file name: a GIF declared as PNG would copy as one frame
    const mimeType = imageMimeOf(parseFileLink(written)?.path ?? written) ?? 'image/png';
    return <AgentImage image={hit ?? { mimeType, uri: written }} />;
  }
  if (typeof src !== 'string') return null;
  const name = alt || t('common.image');
  return (
    <>
      <button
        type="button"
        title={name}
        aria-label={t('common.previewImage', { name })}
        onClick={() => setPreview(true)}
        className="block max-w-full cursor-zoom-in overflow-hidden rounded-md outline-none focus-visible:ring-1 focus-visible:ring-focus"
      >
        <img src={src} alt={alt ?? ''} className="block max-h-agent-image max-w-full rounded-md" />
      </button>
      {preview && <Lightbox src={src} name={name} onClose={() => setPreview(false)} />}
    </>
  );
}

// Block elements that may appear inside a Markdown list item (standard HTML blocks plus Acpira's task note).
const LIST_BLOCKS = new Set([
  'address', 'article', 'aside', 'blockquote', 'details', 'div', 'dl', 'fieldset', 'figcaption', 'figure',
  'footer', 'form', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'hr', 'main', 'menu', 'nav', 'ol', 'p',
  'pre', 'section', 'table', 'ul', TASK_NOTE_TAG,
]);

interface HastNode {
  type: string;
  tagName?: string;
  value?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
}

function isListBlock(node: HastNode): boolean {
  if (node.type !== 'element') return false;
  if (node.tagName && LIST_BLOCKS.has(node.tagName)) return true;
  const cls = node.properties?.className;
  if (Array.isArray(cls)) return cls.some(c => c === 'katex-display' || c === 'math-display');
  return typeof cls === 'string' && /\b(?:katex|math)-display\b/.test(cls);
}

// CommonMark unwraps paragraphs inside tight list items, leaving bare text and inline nodes directly beside fenced
// code, tables or quotes. CSS sibling rules cannot target text nodes (so a fence got a top gap when preceded by
// inline code and none after it, or none on either side after plain text). Wrapping inline runs in `<p>` whenever
// a list item holds a block child gives tight and loose items the same block structure, streaming and static alike.
function wrapListItems(node: HastNode): void {
  const children = node.children;
  if (!children) return;
  for (const child of children) wrapListItems(child);
  if (node.tagName !== 'li' || !children.some(isListBlock)) return;
  const next: HastNode[] = [];
  let run: HastNode[] = [];
  const flush = () => {
    while (run.length && run[0]!.type === 'text' && !(run[0]!.value ?? '').trim()) run.shift();
    while (run.length && run[run.length - 1]!.type === 'text' && !(run[run.length - 1]!.value ?? '').trim()) run.pop();
    if (run.length) next.push({ type: 'element', tagName: 'p', properties: {}, children: run });
    run = [];
  };
  for (const child of children) {
    if (isListBlock(child)) {
      flush();
      next.push(child);
    } else {
      run.push(child);
    }
  }
  flush();
  node.children = next;
}

function wrapListItemRuns() {
  return (tree: HastNode) => wrapListItems(tree);
}

// hast children → plain text (the fenced-code mapping gets elements, not a string)
function textOf(node: ReactNode): string {
  if (node == null || typeof node === 'boolean') return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (isValidElement(node)) return textOf((node.props as { children?: ReactNode }).children);
  return '';
}
