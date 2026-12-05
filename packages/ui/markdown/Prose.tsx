import { cloneElement, createContext, isValidElement, memo, useContext, useEffect, useLayoutEffect, useRef, useState, type ComponentProps, type ReactElement, type ReactNode } from 'react';
import { Block, Streamdown, defaultRehypePlugins, parseMarkdownIntoBlocks, type BlockProps, type Components, type ExtraProps } from 'streamdown';
import { cjk } from '@streamdown/cjk';
import { createMathPlugin } from '@streamdown/math';
import type { ImageRef, TextBlock } from '@acpira/shared/transcript';
import { STREAM_DURATION_MS, STREAM_MOTION, useSmoothText, useStreamMotion, type StreamMotion } from './streamMotion';
import { applyGlyphRuns, createGlyphRuns, seedGlyphRuns, type GlyphRunState } from './glyphRuns';
import { CodeBlock } from './CodeBlock';
import { scrollbarRoom } from '../ui/scrollbarRoom';
import { InlineFileCode, Link } from './Link';
import { decodeLocalImageSrc, parseFileLink, rewriteFileHrefs, sameImageSource } from './fileLinks';
import { imageMimeOf } from '@acpira/shared/attachments';
import { AgentImage } from './AgentImage';
import { Lightbox } from './Lightbox';
import { MermaidBlock } from './MermaidBlock';
import { mermaidDiagram } from './mermaidPlugin';
import { t, useLocale } from '../i18n';
import { Bell } from 'lucide-react';
import { QuietEntranceContext, Row, RowLabel, RowTarget } from '../ui/Row';
import { TASK_NOTE_TAG, isolateTaskNotes, rewriteTaskNotes, withTaskNotes } from './taskNotes';

// Full Markdown via streamdown: GFM + KaTeX + Mermaid, streaming-aware (remend repairs incomplete syntax mid-stream).
// All typography lives in styles/prose.css under .acp-prose — Tailwind never scans node_modules, so streamdown's own classes don't resolve here.

// singleDollarTextMath stays off: "$5 and $10" in prose must not become math.
// cjk relaxes CommonMark's flanking rules so `**…。**范围` still closes the bold run when punctuation meets a CJK letter
const MATH_PLUGIN = createMathPlugin();
const PLUGINS = { cjk, math: MATH_PLUGIN, mermaid: mermaidDiagram };
const PLUGINS_NO_MATH = { cjk, mermaid: mermaidDiagram };
// Module-level: streamdown's top-level memo compares props by reference, so every config object must be stable
const LINK_SAFETY = { enabled: false };
const { raw: rehypeRaw, sanitize: rehypeSanitize, harden: rehypeHarden } = defaultRehypePlugins;
if (!rehypeRaw || !rehypeSanitize || !rehypeHarden) throw new Error('streamdown default rehype plugins missing');
const TASK_SANITIZE = withTaskNotes(rehypeSanitize);
// Rewrite file:// before sanitize/harden; urlTransform runs too late and harden would paint ` [blocked]`.
const REHYPE = [rehypeRaw, rewriteFileHrefs, rewriteTaskNotes, TASK_SANITIZE, rehypeHarden, wrapListItemRuns];
// Plain Markdown without `<` or `|` has no raw HTML, task notifications or GFM tables (rehypeRaw's HTML parser only
// changes table whitespace); keeping sanitize + harden preserves identical attribute and URL filtering.
const REHYPE_NO_RAW = [rewriteFileHrefs, TASK_SANITIZE, rehypeHarden, wrapListItemRuns];
// rehype-katex renders both `$$...$$` spans and fenced/raw `language-math` blocks (```math / ~~~math).
const FENCED_OR_RAW_MATH = /(?:`{3,}|~{3,})[ \t]*math\b|language-math\b/i;
const needsMath = (content: string) =>
  content.includes('$$') || ((content.includes('```') || content.includes('~~~') || content.includes('language-math')) && FENCED_OR_RAW_MATH.test(content));
const REPLY_CLASS = 'acp-prose flex min-w-0 flex-col gap-gap text-1 text-fg-1';
const THOUGHT_CLASS = 'acp-prose acp-thought flex min-w-0 flex-col gap-gap text-2 text-fg-2';
// Static mode renders the whole markdown at once without splitting into blocks; passing a single-element splitter skips
// streamdown's unconditional marked.lex pass on settled turns.
const STATIC_BLOCKS = (markdown: string) => [markdown];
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
  const caughtUp = quiet.current;
  const smooth = useSmoothText(block.markdown, !!block.streaming, motion.pace, resume, caughtUp);
  // Still draining counts as streaming: the renderer keeps its streaming mode until the visible text catches up
  const streaming = !!block.streaming || smooth.draining;
  const { animated, animating } = useStreamMotion(streaming, motion);
  const busy = streaming || animating;
  const [blocks] = useState(() => createLiveBlocks(resume));
  blocks.runs = runsFit(motion);
  if (caughtUp) blocks.resume = true;
  // Only a resumed or caught-up render seeds the block plugins; later text animates past what it rendered
  useLayoutEffect(() => { blocks.resume = false; });
  useEffect(() => { onBusy?.(busy); }, [busy, onBusy]);
  useEffect(() => () => onBusy?.(false), [onBusy]);
  // The turn heading already indicates waiting before the first visible words.
  if (!smooth.text.trim()) return null;
  const content = isolateTaskNotes(smooth.text);
  // Keep top-level plugin arrays stable while streaming so Streamdown never resets per-block plugin caches mid-turn;
  // SettlingBlock narrows plugins per block while streaming, and static mode narrows them directly here.
  const hasMath = busy || needsMath(content);
  const hasRaw = busy || content.includes('<') || content.includes('|');
  return (
    <MarkdownImages.Provider value={block.images}>
    <LiveBlocks.Provider value={blocks}>
    <Streamdown
      mode={busy ? 'streaming' : 'static'}
      isAnimating={busy}
      animated={animated}
      controls={false}
      lineNumbers={false}
      codeBlockMaxHeight={0}
      tableMaxHeight={0}
      linkSafety={LINK_SAFETY}
      rehypePlugins={hasRaw ? REHYPE : REHYPE_NO_RAW}
      plugins={hasMath ? PLUGINS : PLUGINS_NO_MATH}
      components={COMPONENTS}
      BlockComponent={SettlingBlock}
      parseMarkdownIntoBlocksFn={busy ? blocks.parse : STATIC_BLOCKS}
      className={tone === 'thought' ? THOUGHT_CLASS : REPLY_CLASS}
    >
      {content}
    </Streamdown>
    </LiveBlocks.Provider>
    </MarkdownImages.Provider>
  );
});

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
      // Footnotes switch Streamdown to one block. Marked definitions (even multiline or
      // duplicate ones) are document-wide, and its raw offsets normalize carriage returns.
      const added = markdown.slice(append ? Math.max(0, previous.length - 1) : 0);
      whole ||= added.includes('[^') || added.includes(']:') || added.includes('\r');
      previous = markdown;
      const tail = parseMarkdownIntoBlocks(whole ? markdown : markdown.slice(offset));
      const blocks = whole || !prefix.length ? tail : prefix.concat(tail);
      if (!whole) {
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
      }
      state.count = blocks.length;
      return blocks;
    },
  };
  return state;
}

const LiveBlocks = createContext<LiveBlocksState | undefined>(undefined);

type RehypeList = NonNullable<BlockProps['rehypePlugins']>;

// Bit 0: block contains `$$` or fenced/raw math (` ```math ` / `~~~math`); bit 1: block contains `<` or `|`
// (needs rehypeRaw + rewriteTaskNotes).
const blockVariant = (content: string) =>
  (needsMath(content) ? 1 : 0) | (content.includes('<') || content.includes('|') ? 2 : 0);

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
  drop?: unknown,
  replace?: { from: unknown; to: RehypeList[number] },
): RehypeList {
  const keepMath = (variant & 1) !== 0;
  const keepRaw = (variant & 2) !== 0;
  const out: RehypeList[number][] = [];
  for (const p of list) {
    if (p === drop) continue;
    if (!keepMath && p === MATH_PLUGIN.rehypePlugin) continue;
    if (!keepRaw && (p === rehypeRaw || p === rewriteTaskNotes)) continue;
    out.push(replace && p === replace.from ? replace.to : p);
  }
  return out;
}

// Per-list cached variant tuples (indexed 0..3 by blockVariant) so Block's reference-equality memo stays intact.
const settledPlugins = new WeakMap<object, (RehypeList | undefined)[]>();
const animatedPlugins = new WeakMap<object, (RehypeList | undefined)[]>();

function settledRehypeList(animatePlugin: NonNullable<BlockProps['animatePlugin']>, rehypePlugins: RehypeList, variant: number): RehypeList {
  let table = settledPlugins.get(rehypePlugins);
  if (!table) {
    table = [];
    settledPlugins.set(rehypePlugins, table);
  }
  return table[variant] ??= buildRehypeVariant(rehypePlugins, variant, animatePlugin.rehypePlugin);
}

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
        slot.inUse = true;
        slot.acquiredAt = now;
        slot.state = createGlyphRuns();
        return slot;
      }
    }
  }
  const slot: GlyphSlot = {
    state: createGlyphRuns(),
    plugin: () => (tree: Parameters<typeof applyGlyphRuns>[1]) => applyGlyphRuns(slot.state, tree, performance.now(), RUN_FADE_MS),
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
  slot.inUse = false;
  slot.committed = false;
}

function slotRehypeList(slot: GlyphSlot, animatePlugin: NonNullable<BlockProps['animatePlugin']>, rehypePlugins: RehypeList, variant: number): RehypeList {
  let table = slot.lists.get(rehypePlugins);
  if (!table) {
    table = [];
    slot.lists.set(rehypePlugins, table);
  }
  return table[variant] ??= buildRehypeVariant(rehypePlugins, variant, undefined, { from: animatePlugin.rehypePlugin, to: slot.plugin });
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

  if (!live || !animatePlugin || !rehypePlugins) return <Block {...props} />;
  const variant = blockVariant(props.content);
  const remarkPlugins = remarkForBlock(props.remarkPlugins, (variant & 1) !== 0);
  if (inTail) {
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
      return <Block {...props} animatePlugin={null} remarkPlugins={remarkPlugins} rehypePlugins={slotRehypeList(slot, animatePlugin, rehypePlugins, variant)} />;
    }
    // The plugin counts rendered characters, which never exceed the markdown source, so every glyph of this
    // render counts as already shown; Block's commit then records the real count for the next chunk
    if (live.resume) animatePlugin.setPrevContentLength(props.content.length);
    return <Block {...props} remarkPlugins={remarkPlugins} rehypePlugins={animatedRehypeList(rehypePlugins, variant)} />;
  }
  return <Block {...props} animatePlugin={null} remarkPlugins={remarkPlugins} rehypePlugins={settledRehypeList(animatePlugin, rehypePlugins, variant)} />;
}

// streamdown routes fenced code through `code` and inline through `inlineCode`, telling them apart by a `data-block`
// marker that its default `pre` cloneElements onto the code child — so the `pre` override below must replicate that
// marker, and the `code` override must handle mermaid itself (MermaidBlock), since the plugin's renderer only runs inside the default component
const COMPONENTS: Components = {
  pre: ({ children }) => (isValidElement(children) ? cloneElement(children as ReactElement<Record<string, unknown>>, { 'data-block': 'true' }) : children),
  code: ({ className, children }) => {
    const lang = /language-(\w+)/.exec(className ?? '')?.[1];
    const code = textOf(children).replace(/\n$/, '');
    return lang === 'mermaid' ? <MermaidBlock chart={code} /> : <CodeBlock code={code} lang={lang} />;
  },
  inlineCode: InlineFileCode,
  a: Link,
  img: MarkdownImage,
  table: ({ children }) => (
    <div ref={scrollbarRoom} className="acp-table scroll-thin overflow-x-auto rounded-lg border border-conversation-line">
      <table>{children}</table>
    </div>
  ),
  // A task notification the model wrote into its reply (`taskNotes.ts`)
  [TASK_NOTE_TAG]: TaskNote,
} as Components;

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
