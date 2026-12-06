import { Fragment, memo, useCallback, useEffect, useEffectEvent, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, type RefObject } from 'react';
import { createPortal, flushSync } from 'react-dom';
import type { DiffLine } from '@acpira/shared/transcript';
import type { GitMark, ProjectBase, ProjectChange, ProjectHunk, ScmChange, ScmMark } from '@acpira/shared/protocol';
import { BookOpen, ChevronDown, ChevronUp, ExternalLink, FolderTree, GitCommitHorizontal, Image as ImageIcon, Layers, MessageSquarePlus, WrapText, X } from 'lucide-react';
import type { TextBlock } from '@acpira/shared/transcript';
import { t, useLocale } from '../i18n';
import { useTheme, type Theme } from '../look';
import { Button, IconButton } from '../ui/Button';
import { popupClass } from '../ui/Overlay';
import { cn } from '../ui/cn';
import { isSelectAllKey, selectElementContents } from '../ui/selection';
import { DiffBlock, elementHasFocusOrSelection } from '../markdown/CodeBlock';
import { DiffStat } from '../chat/ToolCall';
import { useImageZoom } from '../markdown/Lightbox';
import { MarkdownParts } from '../markdown/StagedParts';
import { OpenToolFileContext } from '../markdown/fileLinks';
import { requestCodeHighlight, requestCodesHighlight } from '../markdown/diffHighlight';
import { codeLanguage, type CodeToken } from '../markdown/codeLanguage';
import { project, sameRead, shellResizeIdleIn, type FileRead } from './api';
import { panel, panelState, usePanelValue, type CommitFileRef, type CommitReviewRef, type LineRange } from './store';
import { useNearBlocks } from './nearBlocks';
import { FileGlyph, MARK_TEXT, dirOf, nameOf, refreshMediaUrl, type MediaKind } from './files';

// The Files tab's viewer: one file as it is now with the changes against a base marked the way DiffBlock marks them (a
// +/− sign after the number and a tinted row, removed lines put back where they stood), a change navigator, optional soft
// wrap with a hanging indent, and line numbers that pick a range for
// the chat. The review lays every changed file out in the transcript's own diff blocks

// A line of the viewer: the file as it is now, with the removed lines put back in place
interface ViewRow { kind: 'ctx' | 'add' | 'del'; line?: number; text: string; hunk?: number; removedAt?: number }

const linesOf = (text: string) => text.replace(/\r?\n$/, '').split(/\r?\n/);
const NO_HUNKS: ProjectHunk[] = [];
const NO_LINES: string[] = [];
const HORZ_KEYS = new Set(['ArrowLeft', 'ArrowRight', 'Home', 'End', 'Tab']);
const SCROLL_X_IDLE_MS = 120;
// Ctrl / ⌘ + wheel sizes the code: the wheel travel that makes a step (under a mouse's slowest notch, so each notch is
// one), how often a step may follow another (a trackpad's stream would run through every size at once), and the pause
// after which travel counts anew
const ZOOM_TRAVEL = 3;
const ZOOM_STEP_MS = 50;
const ZOOM_IDLE_MS = 200;

function viewRows(lines: string[], hunks: ProjectHunk[]): ViewRow[] {
  if (!hunks.length) return lines.map((text, i) => ({ kind: 'ctx', line: i + 1, text }));
  const rows: ViewRow[] = [];
  const starts = new Map<number, number>();
  hunks.forEach((h, i) => starts.set(h.at, i));
  const putBack = (i: number) => hunks[i]!.del?.forEach((text, removedAt) => rows.push({ kind: 'del', text, hunk: i, removedAt }));
  let inside = 0;
  for (let idx = 0; idx < lines.length; idx++) {
    const line = idx + 1;
    const start = starts.get(line);
    if (start !== undefined) putBack(start);
    while (inside < hunks.length && line >= hunks[inside]!.at + hunks[inside]!.add) inside++;
    const h = hunks[inside];
    const added = h !== undefined && line >= h.at && line < h.at + h.add;
    rows.push({ kind: added ? 'add' : 'ctx', line, text: lines[idx]!, hunk: added ? inside : start });
  }
  // Lines removed at the very end stand after the last line.
  const tail = starts.get(lines.length + 1);
  if (tail !== undefined) putBack(tail);
  return rows;
}

// Review cards retain only the displayed lines. Count omitted rows from the host's ordered, non-overlapping hunks:
// three context lines on either side, with touching ranges merged. Only seek/slice source lines the card will show.
const REVIEW_LINES = 400;
interface ReviewRead { lines: DiffLine[]; rest: number; error?: string }
const encodeLine = new TextEncoder();
const decodeLine = new TextDecoder('utf-8', { ignoreBOM: true });

export function compactReview({ text, hunks, error }: FileRead, cap = REVIEW_LINES): ReviewRead {
  const lines: DiffLine[] = [];
  let total = 0;
  if (text === undefined || !hunks.length) return { lines, rest: 0, error };
  let fileLines = text.length && !text.endsWith('\n') ? 1 : 0;
  for (let at = text.indexOf('\n'); at >= 0; at = text.indexOf('\n', at + 1)) fileLines++;

  let line = 1, offset = 0;
  const sourceLine = (n: number) => {
    while (line < n) { offset = text.indexOf('\n', offset) + 1; line++; }
    const lf = text.indexOf('\n', offset);
    const end = lf < 0 ? text.length : lf > offset && text[lf - 1] === '\r' ? lf - 1 : lf;
    // A substring (even behind a concatenated diff sign) may pin its entire backing file in JSC/V8.
    // FileRead is UTF-8 from the host. Decode just the visible slice into independent storage.
    const copy = decodeLine.decode(encodeLine.encode(text.slice(offset, end)));
    line++;
    offset = lf + 1;
    return copy;
  };

  let oldOffset = 0;
  for (let i = 0; i < hunks.length;) {
    const first = i;
    const from = Math.max(1, hunks[i]!.at - 3);
    let to = from, added = 0, deleted = 0;
    do {
      const h = hunks[i++]!;
      to = Math.min(fileLines + 1, h.at + h.add + 3);
      added += h.add;
      deleted += h.del?.length ?? 0;
    } while (i < hunks.length && hunks[i]!.at - 3 <= to);
    const newCount = to - from;
    const oldCount = newCount - added + deleted;
    total += 1 + newCount + deleted;
    let old = from + oldOffset, next = from;
    oldOffset += deleted - added;
    if (lines.length >= cap) continue;
    lines.push({ kind: 'hunk', text: `@@ -${oldCount ? old : 1},${oldCount} +${newCount ? from : 1},${newCount} @@` });
    const contextTo = (end: number) => {
      while (next < end && lines.length < cap) {
        lines.push({ kind: 'ctx', text: ' ' + sourceLine(next), oldLine: old++, newLine: next++ });
      }
    };
    for (let j = first; j < i && lines.length < cap; j++) {
      const h = hunks[j]!;
      contextTo(h.at);
      for (const removed of h.del ?? []) {
        if (lines.length >= cap) break;
        lines.push({ kind: 'del', text: '-' + removed, oldLine: old++ });
      }
      while (next < h.at + h.add && lines.length < cap) {
        lines.push({ kind: 'add', text: '+' + sourceLine(next), newLine: next++ });
      }
    }
    contextTo(to);
  }
  return { lines, rest: total - lines.length, error };
}

// Whole unified diff for callers that explicitly request it.
export function diffLinesOf(text: string, hunks: ProjectHunk[]): DiffLine[] {
  return compactReview({ text, hunks }, Infinity).lines;
}
const HIGHLIGHT_MAX = 256 * 1024;

// Syntax colours for the file and each hunk's removed lines, from the transcript's highlight worker, in the scheme on
// screen (`theme`)
function useHighlight(path: string, read: FileRead | undefined, theme: Theme) {
  // `done`: the whole file is coloured, not only its first parts
  const [colored, setColored] = useState<{ path: string; read: FileRead; theme: Theme; after: CodeToken[][]; removed: CodeToken[][][]; done: boolean }>();
  const last = useRef(colored);
  last.current = colored;
  useEffect(() => {
    const text = read?.text;
    const language = codeLanguage(path);
    if (text === undefined || !language || text.length > HIGHLIGHT_MAX) return;
    // The file the user opened goes ahead of the transcript's highlighting, and a file left (or read again) stops its own
    const ctrl = new AbortController();
    const opts = { signal: ctrl.signal, first: true };
    let timer: ReturnType<typeof setTimeout> | undefined;
    // The same text read again (the diff base switched, a turn ended) keeps the colours it has: all of them once done
    // (only its removed lines are asked), else the lines coloured so far until the new run passes them
    const had = last.current;
    const same = had && had.path === path && had.read.text === text && had.theme === theme ? had : undefined;
    const kept = same?.done ? same.after : undefined;
    const before = same?.after ?? [];
    // A large file takes its colours from the top as they come (a part skipped during a resize is in the next one)
    let shown: CodeToken[][] = [];
    const onPart = (part: CodeToken[][]) => {
      // Lines the run before coloured keep their token arrays (the same text in the same scheme), so their blocks of
      // rows do not render again
      shown = shown.concat(before.length > shown.length ? part.map((line, i) => before[shown.length + i] ?? line) : part);
      const after = shown.length < before.length ? shown.concat(before.slice(shown.length)) : shown;
      if (!ctrl.signal.aborted && shellResizeIdleIn() <= 0) setColored({ path, read: read!, theme, after, removed: [], done: false });
    };
    // Every hunk's removed lines in one request, so a file with many hunks costs one run beside its text
    const hunks = read!.hunks;
    const removedTexts = hunks.filter(h => h.del?.length).map(h => h.del!.join('\n'));
    const removed = removedTexts.length
      ? requestCodesHighlight(removedTexts, language, theme, opts).then(all => {
        let k = 0;
        return hunks.map(h => (h.del?.length ? all[k++]! : []));
      })
      : Promise.resolve(hunks.map(() => []));
    void Promise.all([
      kept ? Promise.resolve(kept) : requestCodeHighlight(text.replace(/\r?\n$/, ''), language, theme, { ...opts, onPart }),
      removed,
    ]).then(([all, removed]) => {
      // Lines already shown, or coloured by the run before over the same text, keep their token arrays, so their blocks
      // of rows do not render again
      const after = shown.length || before.length ? all.map((line, i) => shown[i] ?? before[i] ?? line) : all;
      const apply = () => {
        if (ctrl.signal.aborted) return;
        const wait = shellResizeIdleIn();
        if (wait > 0) { timer = setTimeout(apply, wait); return; }
        setColored({ path, read: read!, theme, after, removed, done: true });
      };
      apply();
    }).catch(() => { /* plain text stays */ });
    return () => { ctrl.abort(); if (timer !== undefined) clearTimeout(timer); };
  }, [path, read, theme]);
  return useMemo(() => {
    // Colours of the other scheme are none in this one: plain text until it is coloured again
    if (!colored || colored.path !== path || colored.theme !== theme) return undefined;
    if (colored.read === read) return colored;
    // Keep the file's syntax colours while updated diff hunks are being highlighted, so the code never flashes plain text
    return colored.read.text === read?.text ? { ...colored, removed: [] } : undefined;
  }, [colored, path, read, theme]);
}

const colorStyles = new Map<string, CSSProperties>();
const Code = memo(function Code({ tokens, text, light }: { tokens?: CodeToken[]; text: string; light: boolean }) {
  if (!tokens) return <>{text || '​'}</>;
  return <>{tokens.length ? tokens.map((tok, i) => {
    const color = light ? tok.light : tok.dark;
    if (!color) return tok.text;
    let style = colorStyles.get(color);
    if (!style) { style = { color }; colorStyles.set(color, style); }
    return <span key={i} style={style}>{tok.text}</span>;
  }) : '​'}</>;
});

// A read error as the viewer says it
export function readError(error: string): string {
  if (error === 'missing') return t('panel.error.missing');
  if (error === 'binary') return t('panel.error.binary');
  if (error === 'tooLarge') return t('panel.error.tooLarge');
  if (error === 'outside') return t('panel.error.outside');
  return t('panel.error.other', { error });
}

export const VIEW_BAR = 'flex h-[calc(var(--ctl)+var(--spacing-gap))] shrink-0 items-center gap-1 border-b border-line pr-gap pl-pad';
// Files the viewer can show rendered as well as as source
const isMarkdown = (path: string) => /\.(md|markdown|mdx)$/i.test(path);
const isSvg = (path: string) => /\.svg$/i.test(path);

// The last preview choice, carried to the next Markdown file this page opens
let previewMarkdown = false;
let previewAsk = 0;

// Opening a plan document switches the viewer into Markdown preview
export function preferMarkdownPreview() {
  previewMarkdown = true;
  previewAsk++;
}

export { MarkdownParts, StagedParts } from '../markdown/StagedParts';

// The file rendered the way a reply is; links go through `onOpenLink`, relative ones from the file's folder
function MarkdownPreview({ text, onOpenLink }: { text: string; onOpenLink?: (path: string, line?: number) => void }) {
  return (
    <OpenToolFileContext.Provider value={onOpenLink}>
      <div className="scroll-thin absolute inset-0 overflow-auto px-pad py-pad outline-none" data-markdown-preview tabIndex={-1}>
        <MarkdownParts text={text} />
      </div>
    </OpenToolFileContext.Provider>
  );
}

// What the viewer says in place of the file (a read error, media it cannot play), with the system's own app as a way out
function Notice({ text, onOpenDefault }: { text: string; onOpenDefault?: () => void }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-gap px-page text-center text-2 text-fg-3">
      {text}
      {onOpenDefault && <Button onClick={onOpenDefault}>{t('panel.openDefault')}</Button>}
    </div>
  );
}

// How far a picture zooms past its fitted size whatever its own (an icon a few dozen pixels wide still fills the pane),
// what a click multiplies it by, and from how many screen pixels to a source pixel it is drawn in hard pixels, not blurred
const IMAGE_MAX_ZOOM = 16;
const IMAGE_CLICK_ZOOM = 2;
const IMAGE_PIXEL_FROM = 3;

// A picture zoomed where it stands, not in the chat's Lightbox: a click steps in at the pointer and, at the limit, back
// to the fitted size (Alt-click steps out), the wheel or a pinch zooms freely and a drag pans. `vector`: an SVG, which
// stays smooth however far in
function ZoomImage({ src, name, vector, onLoad, onError }: { src: string; name: string; vector?: boolean; onLoad?: (img: HTMLImageElement) => void; onError?: () => void }) {
  const zoom = useImageZoom(src, {
    maxScale: IMAGE_MAX_ZOOM,
    // Written to the picture itself: the zoom's own writes never render either
    onViewChange: () => {
      const img = zoom.imgRef.current;
      if (!img) return;
      const scale = zoom.getScale();
      img.toggleAttribute('data-maxed', scale >= zoom.getMaxScale() - 0.01);
      img.toggleAttribute('data-pixel', !vector && img.naturalWidth > 0 && (scale * img.clientWidth) / img.naturalWidth >= IMAGE_PIXEL_FROM);
    },
  });
  return (
    <div ref={zoom.surfaceRef} className="flex min-h-0 min-w-0 flex-1 touch-none items-center justify-center overflow-hidden p-pad">
      <button
        type="button"
        title={name}
        aria-label={t('common.previewImage', { name })}
        onClick={e => {
          // The end of a pan is no click
          if (zoom.consumeDrag()) return;
          // A key press has no pointer: the picture's middle holds
          const at: [number?, number?] = e.detail ? [e.clientX, e.clientY] : [];
          const scale = zoom.getScale();
          if (e.altKey) zoom.zoomTo(Math.max(1, scale / IMAGE_CLICK_ZOOM), ...at);
          else if (scale >= zoom.getMaxScale() - 0.01) zoom.reset();
          else zoom.zoomTo(scale * IMAGE_CLICK_ZOOM, ...at);
        }}
        className="flex max-h-full max-w-full items-center justify-center rounded-md outline-none focus-visible:ring-1 focus-visible:ring-focus"
      >
        <img ref={zoom.imgRef} src={src} alt={name} draggable={false} onPointerDown={zoom.onPointerDown} onError={onError}
          onLoad={e => onLoad?.(e.currentTarget)}
          className={cn('max-h-full max-w-full object-contain select-none data-pixel:[image-rendering:pixelated]', zoom.dragging ? 'cursor-grabbing' : 'cursor-zoom-in data-maxed:cursor-zoom-out')} />
      </button>
    </div>
  );
}

// An SVG drawn from its source: as an image, so its scripts never run
function SvgPreview({ text, name }: { text: string; name: string }) {
  const src = useMemo(() => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(text)}`, [text]);
  return <div className="absolute inset-0 flex" data-media="image"><ZoomImage src={src} name={name} vector /></div>;
}

// A local image, video, audio file or PDF, loaded from the shell's /file route rather than read as text. A picture or a
// video keeps a caption line for its size from the start, so the size arriving never moves it
function MediaView({ kind, src, name, onOpenDefault }: { kind: MediaKind; src: string; name: string; onOpenDefault?: () => void }) {
  const [failed, setFailed] = useState(false);
  const [size, setSize] = useState<string>();
  const player = useRef<HTMLMediaElement>(null);
  // A player out of sight (its tab hidden, the panel closed) stops instead of playing on unseen
  useEffect(() => {
    const el = player.current;
    if (!el) return;
    const io = new IntersectionObserver(([e]) => { if (!e?.isIntersecting) el.pause(); });
    io.observe(el);
    return () => io.disconnect();
  }, [kind, src, failed]);
  if (failed) return <Notice text={t('panel.error.media')} onOpenDefault={onOpenDefault} />;
  if (kind === 'pdf') return <iframe src={src} title={name} className="absolute inset-0 size-full border-0" data-media="pdf" />;
  const fail = () => setFailed(true);
  return (
    <div className="absolute inset-0 flex flex-col" data-media={kind}>
      {kind === 'image' ? <ZoomImage src={src} name={name} onError={fail} onLoad={img => setSize(`${img.naturalWidth} × ${img.naturalHeight}`)} /> : (
        <div className="flex min-h-0 flex-1 items-center justify-center p-pad">
          {kind === 'video' && <video ref={player as RefObject<HTMLVideoElement>} src={src} controls preload="metadata" className="max-h-full max-w-full" onError={fail}
            onLoadedMetadata={e => {
              const v = e.currentTarget;
              setSize(`${v.videoWidth} × ${v.videoHeight}`);
              // With only the metadata loaded WebKit paints no frame; a tiny seek loads just the first one as the poster
              if (!v.currentTime) v.currentTime = 0.001;
            }} />}
          {kind === 'audio' && <audio ref={player as RefObject<HTMLAudioElement>} src={src} controls preload="metadata" className="w-full" onError={fail} />}
        </div>
      )}
      {kind !== 'audio' && <div className="flex h-ctl shrink-0 items-center justify-center text-3 text-fg-3 tabular-nums">{size}</div>}
    </div>
  );
}

// Rows laid out a block at a time (panel.css .code-block): a long file skips layout and paint for what is out of sight.
// Kept small (40 rows) so each block entering the viewport lays out within the 6.25 ms 160 Hz frame budget in WebKit.
const BLOCK = 40;
// How long a jump keeps re-centring its target while the blocks around it take their real heights (centerRow)
const SETTLE_MS = 400;
// How long the viewer's width stays put before its wrapped rows are measured again (a resize in progress keeps the last)
const FIT_SETTLE_MS = 150;

export interface FileViewerProps {
  sessionId: string;
  path: string;
  shown?: boolean;
  // Inline text for a plan document whose file is not inside the project folder
  text?: string;
  // A file viewed at a git commit (diff against its first parent) instead of the working tree
  commit?: CommitFileRef;
  // A local image, video, audio file or PDF the shell can load: shown from `src` instead of read as text, loaded again when
  // `refresh` bumps (the file may have been written anew)
  media?: { kind: MediaKind; src: string };
  // Opens the file with the system's default application (a local file the viewer cannot show)
  onOpenDefault?: () => void;
  // What the changes are measured against: before this session first edited the file when it did, else the last commit.
  // Not offered as a pick since 2026-10-24 (a dropdown on the bar was judged unnecessary)
  base: ProjectBase;
  // Bumped when the file may have changed on disk (a turn ended)
  refresh: number;
  line?: number;
  selection?: LineRange;
  onSelect: (r: LineRange | undefined) => void;
  // The picked range's text, for the chat
  onSelectionText: (r: LineRange | undefined, text: string) => void;
  onAdd: (r: LineRange, text: string) => void;
  onReveal?: () => void;
  onOpenEditor?: (line?: number) => void;
  // A link in the Markdown preview: a path as written in the file (relative to its folder, or absolute)
  onOpenLink?: (path: string, line?: number) => void;
  // Toggles the project's file tree beside the viewer (the tool panel's Files tab)
  treeOpen?: boolean;
  onToggleTree?: () => void;
  // Closes the viewer, leaving the tree alone (the tool panel's Files tab; the files layout closes its file tabs instead)
  onClose?: () => void;
  // Where the bar's actions go instead (the files layout's tab row, null until it mounts): the tab already names the
  // file, so the viewer has no bar of its own
  actionsSlot?: HTMLElement | null;
}

interface RowBlock {
  start: number;
  end: number;
  firstLine: number;
  lastLine: number;
}

interface CodeRowsProps {
  rows: ViewRow[];
  block: RowBlock;
  after?: CodeToken[][];
  removed?: CodeToken[][][];
  // The first changed row of each change: the navigator's targets
  hunkStart: ReadonlyMap<number, number>;
  wrap: boolean;
  light: boolean;
  // The picked range, when it reaches into this block
  selStart?: number;
  selEnd?: number;
  barRow: RefObject<HTMLDivElement | null>;
  onPick: (line: number, extend: boolean) => void;
}

function rowTokens(row: ViewRow, after?: CodeToken[][], removed?: CodeToken[][][]) {
  return row.kind === 'del' ? removed?.[row.hunk!]?.[row.removedAt!] : after?.[row.line! - 1];
}

// Resolve highlighting only for mounted blocks. The worker retains token references for already colored lines.
function sameRowsProps(a: CodeRowsProps, b: CodeRowsProps): boolean {
  if (a.rows !== b.rows || a.block !== b.block || a.hunkStart !== b.hunkStart || a.wrap !== b.wrap || a.light !== b.light
    || a.selStart !== b.selStart || a.selEnd !== b.selEnd || a.barRow !== b.barRow || a.onPick !== b.onPick) return false;
  if (a.after === b.after && a.removed === b.removed) return true;
  for (let i = a.block.start; i < a.block.end; i++) {
    const row = a.rows[i]!;
    if (rowTokens(row, a.after, a.removed) !== rowTokens(row, b.after, b.removed)) return false;
  }
  return true;
}

const hangStyles = new Map<number, CSSProperties>();
function hangStyle(text: string) {
  const hang = hangOf(text);
  let style = hangStyles.get(hang);
  if (!style) { style = { paddingLeft: `${hang}ch`, textIndent: `-${hang}ch` }; hangStyles.set(hang, style); }
  return style;
}

const CodeRows = memo(function CodeRows({ rows, block, after, removed, hunkStart, wrap, light, selStart, selEnd, barRow, onPick }: CodeRowsProps) {
  const rendered = [];
  for (let i = block.start; i < block.end; i++) {
    const r = rows[i]!;
    const selected = selStart !== undefined && selEnd !== undefined && r.line !== undefined && r.line >= selStart && r.line <= selEnd;
    const first = r.hunk !== undefined && hunkStart.get(r.hunk) === i;
    rendered.push(<CodeLine key={i} row={r} first={first} selected={selected} tokens={rowTokens(r, after, removed)}
      wrap={wrap} light={light} onPick={onPick} barRow={selected && r.line === selEnd ? barRow : undefined} />);
  }
  return <>{rendered}</>;
}, sameRowsProps);

const CodeLine = memo(function CodeLine({ row, first, selected, tokens, wrap, light, onPick, barRow }: {
  row: ViewRow; first: boolean; selected: boolean; tokens?: CodeToken[]; wrap: boolean; light: boolean;
  onPick: CodeRowsProps['onPick']; barRow?: CodeRowsProps['barRow'];
}) {
  return (
    <div ref={barRow}
      data-kind={row.kind} data-line={row.line} data-hunk-start={first ? row.hunk : undefined}
      className={cn('code-row group/line relative flex min-h-code-line leading-code-output', selected && 'is-selected')}>
      {selected && <span className="code-bar absolute inset-y-0 left-0 w-code-bar" aria-hidden />}
      {/* A span, not a button: a button centres its text, which put the number in the middle of a wrapped line */}
      <span aria-hidden onClick={e => row.line && onPick(row.line, e.shiftKey)}
        className="code-num w-code-gutter shrink-0 cursor-pointer self-stretch text-right tabular-nums select-none">{row.line ?? ''}</span>
      {/* The change's sign after the number, as in the transcript's DiffBlock; a context line keeps the column empty */}
      <span aria-hidden className={cn('code-sign w-diff-sign shrink-0 text-center select-none', row.kind === 'add' ? 'text-ok' : 'text-danger')}>
        {row.kind === 'add' ? '+' : row.kind === 'del' ? '\u2212' : ''}</span>
      {/* Not a <code>: the shell's inline-code chip (base.css) would fill and round every line */}
      <span className={cn('code-text code-syntax block min-w-0 flex-1 pr-pad', wrap ? 'whitespace-pre-wrap [overflow-wrap:anywhere]' : 'whitespace-pre')}
        style={wrap ? hangStyle(row.text) : undefined}><Code tokens={tokens} text={row.text} light={light} /></span>
    </div>
  );
});

// A wrapped row's continuation lines hang two columns past its own indentation (a tab counts two)
const hangOf = (text: string) => (text.match(/^[ \t]*/)?.[0].replace(/\t/g, '  ').length ?? 0) + 2;
// Characters two columns wide: CJK, Hangul, fullwidth forms (an astral one, an emoji, is two code units already)
const WIDE = /[\u1100-\u115f\u2e80-\u303e\u3041-\u33ff\u3400-\u4dbf\u4e00-\u9fff\ua000-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe4f\uff00-\uff60\uffe0-\uffe6]/g;
// The lines a row takes wrapped at `cols` columns: a tab is taken as 8 (the CSS default), wrapping at spaces left aside
function rowLines(text: string, cols: number): number {
  let width = text.length;
  if (text.includes('\t')) width += 7 * (text.split('\t').length - 1);
  if (/[^\x00-\x7f]/.test(text)) width += text.match(WIDE)?.length ?? 0;
  if (width <= cols) return 1;
  return 1 + Math.ceil((width - cols) / Math.max(1, cols - hangOf(text)));
}

// The viewer bar's last button: never shed by a narrow bar, so a file can always be put away
function CloseView({ onClose }: { onClose: () => void }) {
  return <IconButton size="sm" className="shrink-0" title={t('common.close')} aria-label={t('common.close')} onClick={onClose}><X strokeWidth={1.5} /></IconButton>;
}

export function FileViewer(p: FileViewerProps) {
  const theme = useTheme();
  const light = theme === 'light';
  const commitKey = p.commit ? `${p.commit.repo}\0${p.commit.hash}\0${p.commit.file}\0${p.commit.from ?? ''}` : undefined;
  const [read, setRead] = useState<FileRead & { path: string; base: ProjectBase; commitKey?: string }>();
  const inline = useMemo<FileRead | undefined>(() => (p.text !== undefined ? { text: p.text, hunks: [] } : undefined), [p.text]);
  const sessionRef = useRef(p.sessionId);
  sessionRef.current = p.sessionId;
  // Against `head` the file and its diff belong to the project, not to a conversation, so switching sessions does not
  // re-read the file; against `session` the hunks are that conversation's own; at a commit, history is immutable
  const readTarget = commitKey !== undefined
    ? `commit\n${commitKey}`
    : p.base === 'session' ? `${p.path}\n${p.base}\n${p.sessionId}` : `${p.path}\n${p.base}`;
  const commitRef = useRef(p.commit);
  commitRef.current = p.commit;
  useEffect(() => {
    if (p.shown === false || p.text !== undefined || p.media) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask = (sid: string) => {
      const c = commitRef.current;
      const req: Promise<FileRead> = c
        ? project.scm(sid, { op: 'commitFile', repo: c.repo, hash: c.hash, path: c.file, ...(c.from ? { from: c.from } : {}) })
            .then(res => (res.file
              ? { ...(res.file.text !== undefined ? { text: res.file.text } : {}), hunks: res.file.hunks ?? [], ...(res.file.error ? { error: res.file.error } : {}) }
              : { hunks: [], error: res.error ?? 'missing' }))
        : project.file(sid, p.path, p.base);
      void req.then(r => {
        const apply = () => {
          if (!live) return;
          if ((r.error === 'noProject' || r.error === 'timeout') && sessionRef.current !== sid) {
            ask(sessionRef.current);
            return;
          }
          const wait = shellResizeIdleIn();
          if (wait > 0) { timer = setTimeout(apply, wait); return; }
          setRead(prev => {
            if ((r.error === 'noProject' || r.error === 'timeout') && prev?.path === p.path && prev.commitKey === commitKey && prev.text !== undefined) return prev;
            if (prev && prev.path === p.path && prev.base === p.base && prev.commitKey === commitKey && prev.text === r.text && prev.error === r.error && sameRead(prev.hunks, r.hunks)) return prev;
            return { ...r, path: p.path, base: p.base, commitKey };
          });
        };
        apply();
      });
    };
    ask(sessionRef.current);
    return () => { live = false; if (timer !== undefined) clearTimeout(timer); };
  }, [p.shown, readTarget, commitKey === undefined ? p.refresh : 0, p.text !== undefined, !!p.media]);
  // Keep showing the file's text while its diff base switches between `session` and `head`, so the viewer never blanks
  const current = inline ?? (read?.path === p.path && read.commitKey === commitKey ? read : undefined);
  const colored = useHighlight(p.path, current, theme);
  const hunks = current?.hunks ?? NO_HUNKS;
  const lines = useMemo(() => current?.text === undefined ? NO_LINES : linesOf(current.text), [current?.text]);
  const rows = useMemo(() => current?.text === undefined ? [] : viewRows(current.text ? lines : NO_LINES, hunks), [current?.text, hunks, lines]);
  const { hunkStart, blocks } = useMemo(() => {
    const hunkStart = new Map<number, number>();
    const blocks: RowBlock[] = [];
    for (let start = 0; start < rows.length; start += BLOCK) {
      const end = Math.min(start + BLOCK, rows.length);
      let firstLine = Infinity;
      let lastLine = -Infinity;
      for (let i = start; i < end; i++) {
        const row = rows[i]!;
        if (row.hunk !== undefined && row.kind !== 'ctx' && !hunkStart.has(row.hunk)) hunkStart.set(row.hunk, i);
        if (row.line !== undefined) { firstLine = Math.min(firstLine, row.line); lastLine = row.line; }
      }
      blocks.push({ start, end, firstLine, lastLine });
    }
    return { hunkStart, blocks };
  }, [rows]);
  // Blocks get their rows near the visible part (nearBlocks.ts); the top ones from the start
  const { near, watch, add: addBlocks } = useNearBlocks('[data-code]', 3);
  const blockOf = (row: number) => Math.floor(row / BLOCK);
  const around = (row: number) => [blockOf(row) - 1, blockOf(row), blockOf(row) + 1];
  const total = lines.length;
  const initialTarget = p.selection?.start ?? p.line;
  const [hunk, setHunk] = useState(() => {
    if (initialTarget === undefined || !hunks.length) return 0;
    const near = hunks.findIndex(h => h.at + Math.max(h.add, 1) > initialTarget);
    return near < 0 ? 0 : near;
  });
  // Unwrapped by default, like the transcript's diff blocks; wrapped, a continuation line hangs two columns past the line's own indentation
  const [wrap, setWrap] = useState(false);
  const markdown = isMarkdown(p.path) || p.text !== undefined;
  // An SVG opens drawn, whatever Markdown was last left in; a commit diff always opens on source so hunks show at once
  const svg = !markdown && isSvg(p.path);
  const [preview, setPreview] = useState(!p.commit && (svg || previewMarkdown));
  const lastAsk = useRef(previewAsk);
  if (lastAsk.current !== previewAsk) {
    lastAsk.current = previewAsk;
    if (markdown && !preview) setPreview(true);
  }
  const previewing = (markdown || svg) && preview && current?.text !== undefined;
  const togglePreview = () => setPreview(v => (svg ? !v : (previewMarkdown = !v)));
  const scroller = useRef<HTMLDivElement>(null);
  const anchor = useRef<number | undefined>(undefined);
  const barRow = useRef<HTMLDivElement>(null);
  const [barTop, setBarTop] = useState<number>();
  // Blocks of rows out of sight hold an estimated height, which wrapped lines can still miss: blocks near a jump's
  // target take their real height once in sight and push the target away (at one line a row, a jump to a change far
  // down landed thousands of pixels off it). A jump beyond a screen is made at once, then the target is centred again
  // each frame while it still moves, until the reader scrolls or SETTLE_MS pass. The reader is told by their input, not
  // by scrollTop: scroll anchoring moves it as the blocks above settle
  const settling = useRef(0);
  const centerRow = (sel: string, smooth = false) => {
    const sc = scroller.current;
    if (!sc) return;
    const wanted = () => {
      const row = sc.querySelector<HTMLElement>(sel);
      if (!row) return undefined;
      const block = row.parentElement;
      const top = (block?.classList.contains('code-block') ? block.offsetTop : 0) + row.offsetTop;
      return Math.max(0, Math.min(sc.scrollHeight - sc.clientHeight, top - sc.clientHeight / 2 + row.offsetHeight / 2));
    };
    const top = wanted();
    if (top === undefined) return;
    const run = ++settling.current;
    if (smooth && Math.abs(top - sc.scrollTop) <= sc.clientHeight) {
      sc.scrollTo({ top, behavior: 'smooth' });
      return;
    }
    sc.scrollTo({ top });
    let reader = false;
    const input = () => { reader = true; };
    const inputs = ['wheel', 'pointerdown', 'touchstart', 'keydown'] as const;
    for (const type of inputs) sc.addEventListener(type, input, { passive: true });
    const end = () => { for (const type of inputs) sc.removeEventListener(type, input); };
    let still = 0;
    const until = performance.now() + SETTLE_MS;
    const step = () => {
      const next = reader || settling.current !== run || !sc.isConnected || performance.now() > until ? undefined : wanted();
      if (next === undefined) return end();
      if (Math.abs(next - sc.scrollTop) > 1) {
        sc.scrollTo({ top: next });
        still = 0;
      } else if (++still >= 3) return end();
      requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  };
  const go = (i: number, smooth = true) => {
    setHunk(i);
    // A change in a block without its rows yet: they are rendered first, so the row is there to scroll to
    const row = hunkStart.get(i);
    if (row !== undefined && !near.has(blockOf(row))) flushSync(() => addBlocks(around(row)));
    centerRow(`[data-hunk-start="${i}"]`, smooth);
  };
  // A file opened at a line goes there, else to the change nearest its top
  const placed = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    // A Markdown file previewed has no rows to place: it is placed once its source shows
    if (!current || previewing || placed.current === `${p.path}\n${p.line ?? ''}`) return;
    const target = p.selection?.start ?? p.line;
    // The row it goes to needs its block's rows: they are added and this runs again before the frame is painted
    const row = target !== undefined ? rows.findIndex(r => r.line === target) : (hunkStart.get(0) ?? -1);
    if (row >= 0 && !near.has(blockOf(row))) { addBlocks(around(row)); return; }
    placed.current = `${p.path}\n${p.line ?? ''}`;
    if (target !== undefined) {
      centerRow(`[data-line="${target}"]`, false);
      const nearHunk = hunks.findIndex(h => h.at + Math.max(h.add, 1) > target);
      const nextHunk = nearHunk < 0 ? 0 : nearHunk;
      setHunk(cur => (cur === nextHunk ? cur : nextHunk));
    } else if (hunks.length) go(0, false);
    else scroller.current?.scrollTo({ top: 0 });
  }, [current, p.line, near, previewing]);
  const content = useRef<HTMLDivElement>(null);
  const placeBar = useCallback(() => {
    const r = barRow.current;
    const block = r?.parentElement;
    setBarTop(r ? (block?.classList.contains('code-block') ? block.offsetTop : 0) + r.offsetTop + r.offsetHeight : undefined);
  }, []);
  // Blocks getting their rows (the picked range's end among them) or a change of wrapping move the row
  useLayoutEffect(placeBar, [p.selection, rows, colored, near, wrap]);
  // So do blocks above it taking their real height when first laid out (content-visibility), which no render marks
  const picked = p.selection !== undefined;
  useEffect(() => {
    const el = content.current;
    if (!picked || !el) return;
    const ro = new ResizeObserver(placeBar);
    ro.observe(el);
    return () => ro.disconnect();
  }, [picked, previewing, current?.error, placeBar]);
  const textOf = (r: LineRange) => lines.slice(r.start - 1, r.end).join('\n');
  // The picked range goes out as the live selection while it stays picked
  useEffect(() => { p.onSelectionText(p.selection, p.selection ? textOf(p.selection) : ''); }, [p.selection?.start, p.selection?.end, current]);
  useEffect(() => () => p.onSelectionText(undefined, ''), []);
  const pick = (line: number, extend: boolean) => {
    const s = p.selection;
    if (extend && anchor.current !== undefined) p.onSelect({ start: Math.min(anchor.current, line), end: Math.max(anchor.current, line) });
    else { anchor.current = line; p.onSelect(s && s.start === line && s.end === line ? undefined : { start: line, end: line }); }
  };
  // Steady for the blocks' memo, current when called
  const pickRef = useRef(pick);
  pickRef.current = pick;
  const onPick = useCallback((line: number, extend: boolean) => pickRef.current(line, extend), []);
  const dir = dirOf(p.path);
  // Wrapped, a row takes as many lines as its text needs at the viewer's width, and a block out of sight holds that
  // estimate (`--code-block-lines`): at one line a row, blocks came out a few times too short, so the scrollbar misled
  // and a drag to the end stopped short as the blocks above took their height. The columns come from a laid-out row (the
  // line numbers' column is --code-gutter wide in the code's own `ch`), again once a resize settles
  const [cols, setCols] = useState<number>();
  const measured = useRef<number | undefined>(undefined);
  const hasRows = rows.length > 0;
  useLayoutEffect(() => {
    const sc = scroller.current;
    if (!wrap || !sc) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // The first row's number is as wide as the gutter's columns: watched too, it tells a change of code font or size,
    // which leaves the scroller as it was
    let watched: HTMLElement | null = null;
    const ro = new ResizeObserver(() => { clearTimeout(timer); timer = setTimeout(() => measure(true), FIT_SETTLE_MS); });
    const measure = (settled = false) => {
      const num = sc.querySelector<HTMLElement>('.code-row .code-num');
      if (num !== watched) {
        if (watched) ro.unobserve(watched);
        if (num) ro.observe(num);
        watched = num;
      }
      const text = num?.parentElement?.querySelector<HTMLElement>('.code-text');
      // A viewer out of the layout (a narrow window's panel, closed) has no width: the columns it had hold
      if (!num || !text || !text.clientWidth) return;
      const ch = num.getBoundingClientRect().width / (parseFloat(getComputedStyle(num).getPropertyValue('--code-gutter')) || 6);
      if (!(ch > 0)) return;
      // The first line starts a column in: the hanging indent's padding less its negative text indent
      const next = Math.max(8, Math.floor((text.clientWidth - parseFloat(getComputedStyle(text).paddingRight)) / ch) - 1);
      if (next === measured.current) return;
      measured.current = next;
      if (!settled) { setCols(next); return; }
      // The blocks out of sight take new heights, which the browser's scroll anchoring holds the view through only at
      // times: a jump made while the width still moved (the viewer growing in beside the tree) was carried thousands of
      // pixels off its target. The row in the middle of the view is put back where it was; one anchoring held stays put
      const box = sc.getBoundingClientRect();
      const mid = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)?.closest('.code-row, .code-block');
      const top = mid && sc.contains(mid) ? mid.getBoundingClientRect().top : undefined;
      flushSync(() => setCols(next));
      if (top !== undefined && mid!.isConnected) sc.scrollTop += mid!.getBoundingClientRect().top - top;
    };
    ro.observe(sc);
    measure();
    return () => { ro.disconnect(); clearTimeout(timer); };
  }, [wrap, previewing, current?.error, hasRows]);
  const blockStyles = useMemo(() => blocks.map(({ start, end }) => {
    let n = end - start;
    if (wrap && cols !== undefined) {
      n = 0;
      for (let i = start; i < end; i++) n += rowLines(rows[i]!.text, cols);
    }
    return { '--code-block-lines': n } as CSSProperties;
  }), [blocks, rows, wrap, cols]);
  // A selection reaching across blocks that never came near holds none of their text (they have no rows yet): its copy is
  // made from the file's rows instead, from where it starts to where it ends. One dragged on past the viewer (over the
  // tree) copies its part of the file, to the file's end: a native copy would drop every unrendered line between. A copy
  // fires where the selection starts, so one dragged in from before the viewer never reaches the scroller: the document
  // hears every copy
  const copy = useEffectEvent((e: globalThis.ClipboardEvent) => {
    const s = getSelection();
    const range = s?.rangeCount ? s.getRangeAt(0) : undefined;
    const sc = scroller.current;
    if (!sc || !e.clipboardData || !range || range.collapsed || !range.intersectsNode(sc)) return;
    if (![...sc.querySelectorAll('.code-block[data-pending]')].some(b => range.intersectsNode(b))) return;
    // A boundary as a place in the file's rows: the row's index, and how much of its text comes before the boundary.
    // A boundary on an element sits before its child `offset`
    const place = (node: Node, offset: number): { row: number; at: number } => {
      const el = node instanceof Element ? node : node.parentElement;
      const row = el?.closest<HTMLElement>('.code-row');
      const block = (row?.parentElement ?? el?.closest('.code-block')) as HTMLElement | null;
      if (!block) {
        // Between blocks on the rows' wrapper, or before or after them all on the scroller
        const b = node === content.current ? Math.min(offset, blocks.length) : offset ? blocks.length : 0;
        return { row: b * BLOCK, at: 0 };
      }
      const b = Number(block.dataset.block);
      if (!row) return { row: b * BLOCK + (node === block ? offset : 0), at: 0 };
      const index = b * BLOCK + Array.prototype.indexOf.call(block.children, row);
      const text = row.querySelector('.code-text');
      if (text?.contains(node)) {
        const before = document.createRange();
        before.setStart(text, 0);
        before.setEnd(node, offset);
        return { row: index, at: before.toString().length };
      }
      // On the row itself or its number: past the text is the row's end
      const past = node === row && !!text && offset > Array.prototype.indexOf.call(row.childNodes, text);
      return { row: index, at: past ? Infinity : 0 };
    };
    const from = sc.contains(range.startContainer) ? place(range.startContainer, range.startOffset) : { row: 0, at: 0 };
    let to = sc.contains(range.endContainer) ? place(range.endContainer, range.endOffset) : { row: rows.length - 1, at: Infinity };
    if (to.row >= rows.length) to = { row: rows.length - 1, at: Infinity };
    if (from.row >= rows.length || to.row < from.row) return;
    const lines = rows.slice(from.row, to.row + 1).map(r => r.text);
    lines[lines.length - 1] = lines.at(-1)!.slice(0, to.at);
    lines[0] = lines[0]!.slice(from.at);
    e.clipboardData.setData('text/plain', lines.join('\n'));
    e.preventDefault();
  });
  useEffect(() => {
    const onCopy = (e: globalThis.ClipboardEvent) => copy(e);
    document.addEventListener('copy', onCopy);
    return () => document.removeEventListener('copy', onCopy);
  }, []);
  const onViewerKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!isSelectAllKey(e)) return;
    const previewRoot = e.currentTarget.querySelector<HTMLElement>('[data-markdown-preview]');
    const root = previewRoot ?? content.current;
    // A media or not-yet-read file has no text surface to select; even then the shell itself is not one
    e.preventDefault();
    if (!root) return;
    selectElementContents(root, previewRoot ? undefined : '.code-block');
  };
  const selStart = p.selection?.start;
  const selEnd = p.selection?.end;
  const scrolledX = useRef(false);
  const horzHint = useRef(false);
  // Conservative initial true until ResizeObserver reports both scroller and content widths.
  const hasOverflowX = useRef(true);
  const wrapRef = useRef(wrap);
  wrapRef.current = wrap;
  const scrollXRaf = useRef(0);
  const scrollIdleTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const cancelScrollX = useCallback(() => {
    if (scrollXRaf.current) { cancelAnimationFrame(scrollXRaf.current); scrollXRaf.current = 0; }
    if (scrollIdleTimer.current !== undefined) { clearTimeout(scrollIdleTimer.current); scrollIdleTimer.current = undefined; }
  }, []);
  // Ctrl / ⌘ + wheel over the code sizes it for every viewer (the window's own zoom stays on the menu's keys). The row
  // under the pointer stays under it
  const codeZoom = usePanelValue(s => s.codeZoom) ?? 0;
  const zoomWheel = useRef({ travel: 0, last: 0, stepped: 0, armed: null as HTMLElement | null });
  const onZoomWheel = useCallback((e: WheelEvent) => {
    const z = zoomWheel.current;
    const sc = scroller.current;
    if (!(e.ctrlKey || e.metaKey) || !sc) { disarmZoom(); return; }
    if (!e.deltaY) return;
    e.preventDefault();
    if (e.timeStamp - z.last > ZOOM_IDLE_MS || (z.travel < 0) !== (e.deltaY < 0)) z.travel = 0;
    z.last = e.timeStamp;
    z.travel += e.deltaY;
    if (Math.abs(z.travel) < ZOOM_TRAVEL || e.timeStamp - z.stepped < ZOOM_STEP_MS) return;
    const step = z.travel < 0 ? 1 : -1;
    z.travel = 0;
    z.stepped = e.timeStamp;
    const hit = document.elementFromPoint(e.clientX, e.clientY)?.closest('.code-row, .code-block');
    const row = hit && sc.contains(hit) ? hit : undefined;
    const box = row?.getBoundingClientRect();
    const part = box?.height ? (e.clientY - box.top) / box.height : 0;
    flushSync(() => panel.setCodeZoom((panelState().codeZoom ?? 0) + step));
    if (!row?.isConnected) return;
    const now = row.getBoundingClientRect();
    sc.scrollTop += now.top + part * now.height - e.clientY;
  }, []);
  // The listener that may cancel a scroll is on the scroller only while the key is held: one always there would take
  // every plain scroll through the main thread. A wheel event that shows the key held arms it too (onWheel below): the
  // key's press went elsewhere while a frame (a terminal, a page) had the focus
  const disarmZoom = () => {
    zoomWheel.current.armed?.removeEventListener('wheel', onZoomWheel);
    zoomWheel.current.armed = null;
  };
  const armZoom = () => {
    const sc = scroller.current;
    if (zoomWheel.current.armed === sc) return;
    disarmZoom();
    sc?.addEventListener('wheel', onZoomWheel, { passive: false });
    zoomWheel.current.armed = sc;
  };
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => { if (e.ctrlKey || e.metaKey) armZoom(); else disarmZoom(); };
    window.addEventListener('keydown', onKey);
    window.addEventListener('keyup', onKey);
    window.addEventListener('blur', disarmZoom);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('keyup', onKey);
      window.removeEventListener('blur', disarmZoom);
      disarmZoom();
    };
  }, []);
  // Reset cached horizontal-scroll state whenever the scroller DOM node detaches/remounts (e.g. toggling Markdown/SVG
  // preview or passing through a media/error state) so `scrolledX` never stays stale against a fresh element.
  const bindScroller = useCallback((el: HTMLDivElement | null) => {
    if (scroller.current !== el) {
      cancelScrollX();
      scrolledX.current = false;
      horzHint.current = false;
      hasOverflowX.current = !wrapRef.current;
    }
    scroller.current = el;
  }, [cancelScrollX]);
  const hasMedia = !!p.media;
  const hasError = current?.error !== undefined;
  // Track horizontal overflow via post-layout ResizeObserver (zero forced layout) so vertical scrolling skips all
  // horizontal-gutter sync work whenever the content fits, and clears sticky gutters automatically if overflow disappears.
  useEffect(() => {
    if (wrap) {
      hasOverflowX.current = false;
      horzHint.current = false;
      cancelScrollX();
      if (scrolledX.current) {
        scrolledX.current = false;
        scroller.current?.removeAttribute('data-scrolled-x');
      }
      return;
    }
    const sc = scroller.current;
    const inner = content.current;
    if (!sc || !inner || typeof ResizeObserver === 'undefined') {
      hasOverflowX.current = true;
      return;
    }
    hasOverflowX.current = true;
    let scWidth = -1;
    let contentWidth = -1;
    const ro = new ResizeObserver(entries => {
      for (const entry of entries) {
        if (entry.target === sc) scWidth = entry.contentRect.width;
        else if (entry.target === inner) contentWidth = entry.contentRect.width;
      }
      if (scWidth < 0 || contentWidth < 0) return;
      const overflow = contentWidth > scWidth + 0.5;
      hasOverflowX.current = overflow;
      if (!overflow && scrolledX.current) {
        scrolledX.current = false;
        horzHint.current = false;
        sc.removeAttribute('data-scrolled-x');
      }
    });
    ro.observe(sc);
    ro.observe(inner);
    return () => ro.disconnect();
  }, [wrap, previewing, hasMedia, hasError, p.path, cancelScrollX]);
  useEffect(() => cancelScrollX, [cancelScrollX]);
  const codeBlocks = useMemo(() => {
    if (p.media || current?.error !== undefined || previewing) return null;
    return blocks.map((block, b) => {
      const style = blockStyles[b];
      if (!near.has(b)) return <div key={b} ref={watch} data-block={b} data-pending className="code-block" style={style} />;
      const touched = selStart !== undefined && selEnd !== undefined && block.firstLine <= selEnd && block.lastLine >= selStart;
      return (
        <div key={b} data-block={b} className="code-block" style={style}>
          <CodeRows rows={rows} block={block} after={colored?.after} removed={colored?.removed} hunkStart={hunkStart} wrap={wrap} light={light}
            selStart={touched ? selStart : undefined} selEnd={touched ? selEnd : undefined} barRow={barRow} onPick={onPick} />
        </div>
      );
    });
  }, [p.media, current?.error, previewing, blocks, blockStyles, near, watch, selStart, selEnd, rows, colored?.after, colored?.removed, hunkStart, wrap, light, onPick]);
  const actions = (
    <>
      {!previewing && hunks.length > 0 && <>
        <IconButton size="sm" className="shrink-0" title={t('panel.prevChange')} aria-label={t('panel.prevChange')} onClick={() => go((hunk + hunks.length - 1) % hunks.length)}><ChevronUp strokeWidth={1.5} /></IconButton>
        <span className="min-w-[3ch] shrink-0 text-center text-3 text-fg-2 tabular-nums @max-bar-count/viewer:hidden">{Math.min(hunk, hunks.length - 1) + 1}/{hunks.length}</span>
        <IconButton size="sm" className="shrink-0" title={t('panel.nextChange')} aria-label={t('panel.nextChange')} onClick={() => go((hunk + 1) % hunks.length)}><ChevronDown strokeWidth={1.5} /></IconButton>
      </>}
      {!p.media && <IconButton size="sm" className="shrink-0 disabled:pointer-events-none disabled:opacity-40" title={t('panel.wrap')} aria-label={t('panel.wrap')} aria-pressed={wrap} disabled={previewing} onClick={() => setWrap(w => !w)}><WrapText strokeWidth={1.5} /></IconButton>}
      {/* The one toggle here with a pressed fill: the view changes wholesale, so its state has to read at a glance */}
      {markdown && <IconButton size="sm" className="shrink-0 aria-pressed:bg-active aria-pressed:text-fg-1" title={t('panel.markdownPreview')} aria-label={t('panel.markdownPreview')} aria-pressed={preview} onClick={togglePreview}><BookOpen strokeWidth={1.5} /></IconButton>}
      {svg && <IconButton size="sm" className="shrink-0 aria-pressed:bg-active aria-pressed:text-fg-1" title={t('panel.imagePreview')} aria-label={t('panel.imagePreview')} aria-pressed={preview} onClick={togglePreview}><ImageIcon strokeWidth={1.5} /></IconButton>}
      {p.onToggleTree && <IconButton size="sm" className="shrink-0 aria-pressed:bg-active aria-pressed:text-fg-1" title={t('settings.plugins.files')} aria-label={t('settings.plugins.files')} aria-pressed={p.treeOpen} onClick={p.onToggleTree}><FolderTree strokeWidth={1.5} /></IconButton>}
      {/* Open-in-editor stands after the view toggles, only the close button past it */}
      {/* Media goes to the system's own app instead: a code editor has nothing to show for it */}
      {p.media && p.onOpenDefault
        ? <IconButton size="sm" className="shrink-0 @max-bar-open/viewer:hidden" title={t('panel.openDefault')} aria-label={t('panel.openDefault')} onClick={p.onOpenDefault}><ExternalLink strokeWidth={1.5} /></IconButton>
        : p.onOpenEditor && <IconButton size="sm" className="shrink-0 @max-bar-open/viewer:hidden" title={t('panel.openFile')} aria-label={t('panel.openFile')} onClick={() => p.onOpenEditor!(p.selection?.start ?? p.line)}><ExternalLink strokeWidth={1.5} /></IconButton>}
      {p.onClose && <CloseView onClose={p.onClose} />}
    </>
  );
  // Focusable like the transcript: a press here takes focus off the composer, so select-all and copy act on this file
  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden outline-none" data-viewer tabIndex={-1} onKeyDown={onViewerKeyDown}>
      {/* A narrow viewer sheds the folder, then open-in-editor and the count; the name truncates last */}
      {p.actionsSlot !== undefined ? p.actionsSlot && createPortal(actions, p.actionsSlot) : (
        <div className={cn(VIEW_BAR, '@container/viewer')}>
          <FileGlyph name={p.path} className="text-fg-3" />
          <button type="button" onClick={p.onReveal} disabled={!p.onReveal} title={p.commit?.from ? `${p.commit.from} → ${p.path}` : p.onReveal ? t('panel.reveal', { path: p.path }) : p.path} className="flex min-w-0 shrink items-baseline gap-1.5 text-left">
            <span className="min-w-0 truncate text-2 font-medium text-fg-1">{nameOf(p.path)}</span>
            {dir && <span className="min-w-0 truncate text-3 text-fg-3 @max-bar-path/viewer:hidden" dir="rtl"><bdi>{dir}</bdi></span>}
          </button>
          {p.commit && (
            <span title={p.commit.subject ? `${p.commit.short} ${p.commit.subject}` : p.commit.short} className="shrink-0 rounded-sm bg-chip px-1.5 py-0.5 font-mono text-3 text-fg-2">
              {p.commit.short}
            </span>
          )}
          <span className="min-w-0 flex-1" />
          {actions}
        </div>
      )}
      <div className="relative min-h-0 flex-1">
        {p.media
          ? <MediaView key={refreshMediaUrl(p.media.src, p.refresh)} kind={p.media.kind} src={refreshMediaUrl(p.media.src, p.refresh)} name={nameOf(p.path)} onOpenDefault={p.onOpenDefault} />
          : current?.error !== undefined
          ? <Notice text={readError(current.error)} onOpenDefault={current.error === 'binary' || current.error === 'tooLarge' ? p.onOpenDefault : undefined} />
          : previewing ? (svg ? <SvgPreview text={current.text!} name={nameOf(p.path)} /> : <MarkdownPreview text={current.text!} onOpenLink={p.onOpenLink} />)
          : (
            <div ref={bindScroller} className="scroll-thin absolute inset-0 overflow-auto py-gap font-mono text-mono outline-none" data-code tabIndex={-1}
              style={codeZoom ? { '--code-zoom': codeZoom } as CSSProperties : undefined}
              onWheel={e => {
                if (e.ctrlKey || e.metaKey) armZoom();
                if (!wrap && hasOverflowX.current && (e.deltaX !== 0 || (e.shiftKey && e.deltaY !== 0))) {
                  horzHint.current = true;
                  if (e.deltaX > 0 && !scrolledX.current) {
                    const el = e.currentTarget;
                    scrolledX.current = true;
                    el.setAttribute('data-scrolled-x', '');
                    // Verify on the next frame in case the wheel event did not actually advance scrollLeft.
                    if (!scrollXRaf.current && typeof requestAnimationFrame === 'function') {
                      scrollXRaf.current = requestAnimationFrame(() => {
                        scrollXRaf.current = 0;
                        const next = !wrapRef.current && hasOverflowX.current && el.scrollLeft > 0;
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
              onPointerDown={() => { if (!wrap && hasOverflowX.current) horzHint.current = true; }}
              onTouchStart={() => { if (!wrap && hasOverflowX.current) horzHint.current = true; }}
              onKeyDown={e => { if (!wrap && hasOverflowX.current && HORZ_KEYS.has(e.key)) horzHint.current = true; }}
              onScroll={e => {
                const el = e.currentTarget;
                if (wrapRef.current || !hasOverflowX.current) {
                  if (scrolledX.current) {
                    scrolledX.current = false;
                    el.removeAttribute('data-scrolled-x');
                  }
                  return;
                }
                const sync = () => {
                  const next = !wrapRef.current && hasOverflowX.current && el.scrollLeft > 0;
                  if (next !== scrolledX.current) {
                    scrolledX.current = next;
                    el.toggleAttribute('data-scrolled-x', next);
                  }
                  if (!next) horzHint.current = false;
                };
                // Active horizontal scroll (or already scrolled horizontally): track returning to 0 via one rAF.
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
                // Pure vertical scroll: avoid per-frame scrollLeft reads and rAF/MessageChannel churn; verify once
                // scrolling settles (covers programmatic scrollLeft writes with zero per-frame forced layout).
                if (scrollIdleTimer.current !== undefined) clearTimeout(scrollIdleTimer.current);
                scrollIdleTimer.current = setTimeout(() => {
                  scrollIdleTimer.current = undefined;
                  sync();
                }, SCROLL_X_IDLE_MS);
              }}>
              <div ref={content} className={cn('relative', wrap ? 'w-full' : 'w-max min-w-full')}>
                {codeBlocks}
                {p.selection && barTop !== undefined && (
                  <div className={cn(popupClass, 'absolute left-code-gutter z-10 mt-gap-half flex-row items-center p-0.5')} style={{ top: barTop }} data-pick-bar>
                    <button type="button" onClick={() => p.onAdd(p.selection!, textOf(p.selection!))}
                      className="inline-flex h-ctl-sm items-center gap-1 whitespace-nowrap rounded-sm px-2 text-3 font-medium text-fg-1 outline-none transition-colors hover:bg-active focus-visible:bg-active [&_svg]:size-icon [&_svg]:text-fg-3">
                      <MessageSquarePlus strokeWidth={1.5} />{t('panel.addToChat')}
                    </button>
                  </div>
                )}
              </div>
            </div>
          )}
        {/* Overview ruler: where the changes sit in the whole file */}
        {!previewing && total > 0 && (
          <div aria-hidden className="pointer-events-none absolute inset-y-gap right-0.5 w-code-ruler">
            {hunks.map((h, i) => (
              <Fragment key={i}>
                {!!h.del?.length && <span className="absolute left-0 h-1 w-code-ruler-mark rounded-full bg-danger/80" style={{ top: `${(Math.min(h.at - 1, total) / total) * 100}%` }} />}
                {h.add > 0 && <span className="absolute right-0 min-h-1 w-code-ruler-mark rounded-full bg-ok/80" style={{ top: `${((h.at - 1) / total) * 100}%`, height: `${(h.add / total) * 100}%` }} />}
              </Fragment>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

interface ReviewObserverHub {
  observeFetch(el: Element, onFetch: () => void): () => void;
  observeNear(el: Element, onNear: (near: boolean, height: number, anchor: number) => void): () => void;
}

// How far beyond the visible part of the review a card starts reading its file and how far past it stays mounted
// (kept slightly inside CodeBlock's DIFF_CHUNK_MARGIN = 1100px so remounted anchor chunks stay mounted without churn).
const REVIEW_AHEAD = '600px 0px';
const REVIEW_KEEP = '1000px 0px';

// Two shared IntersectionObservers for a review list instead of one per file card: one triggers the initial
// file read at REVIEW_AHEAD, and one recycles far-offscreen DiffBlocks beyond REVIEW_KEEP while preserving exact height.
function useReviewObserver(scroller: RefObject<HTMLDivElement | null>): ReviewObserverHub {
  const hubRef = useRef<{
    fetchIo?: IntersectionObserver;
    nearIo?: IntersectionObserver;
    fetchCbs: Map<Element, () => void>;
    nearCbs: Map<Element, (near: boolean, height: number, anchor: number) => void>;
  } | undefined>(undefined);
  if (!hubRef.current) hubRef.current = { fetchCbs: new Map(), nearCbs: new Map() };
  useEffect(() => () => {
    const h = hubRef.current;
    if (!h) return;
    h.fetchIo?.disconnect();
    h.nearIo?.disconnect();
    h.fetchIo = h.nearIo = undefined;
    h.fetchCbs.clear();
    h.nearCbs.clear();
  }, []);
  return useMemo<ReviewObserverHub>(() => ({
    observeFetch(el, onFetch) {
      const h = hubRef.current!;
      const root = scroller.current;
      if (h.fetchIo && h.fetchIo.root !== root) {
        h.fetchIo.disconnect();
        h.fetchIo = undefined;
      }
      const io = h.fetchIo ??= new IntersectionObserver(entries => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          const cb = h.fetchCbs.get(entry.target);
          if (!cb) continue;
          h.fetchCbs.delete(entry.target);
          io.unobserve(entry.target);
          cb();
        }
      }, { root, rootMargin: REVIEW_AHEAD });
      h.fetchCbs.set(el, onFetch);
      io.observe(el);
      return () => {
        if (h.fetchCbs.delete(el)) h.fetchIo?.unobserve(el);
      };
    },
    observeNear(el, onNear) {
      const h = hubRef.current!;
      const root = scroller.current;
      if (h.nearIo && h.nearIo.root !== root) {
        h.nearIo.disconnect();
        h.nearIo = undefined;
      }
      const io = h.nearIo ??= new IntersectionObserver(entries => {
        for (const entry of entries) {
          const bounds = entry.rootBounds;
          // Ignore exits reported while the panel is collapsed so visible cards stay mounted for the reopening frame.
          if (!entry.isIntersecting && bounds && (bounds.width === 0 || bounds.height === 0)) continue;
          const rect = entry.boundingClientRect;
          // Normalized position of the viewport centre within this card (0 = approaching from top, 1 = approaching from
          // bottom while scrolling up) — computed purely from IO geometry with zero DOM reads.
          const anchor = bounds && rect.height > 0
            ? Math.max(0, Math.min(1, ((bounds.top + bounds.bottom) / 2 - rect.top) / rect.height))
            : 0;
          h.nearCbs.get(entry.target)?.(entry.isIntersecting, rect.height, anchor);
        }
      }, { root, rootMargin: REVIEW_KEEP });
      h.nearCbs.set(el, onNear);
      io.observe(el);
      return () => {
        if (h.nearCbs.delete(el)) h.nearIo?.unobserve(el);
      };
    },
  }), [scroller]);
}

// Everything the session changed, file after file, in the transcript's own diff blocks; a file name opens it
export function ReviewView({ sessionId, changes, refresh, shown = true, onOpen, treeOpen, onToggleTree, onClose }: { sessionId: string; changes: ProjectChange[]; refresh: number; shown?: boolean; onOpen: (path: string) => void; treeOpen?: boolean; onToggleTree?: () => void; onClose?: () => void }) {
  const add = changes.reduce((n, c) => n + c.add, 0), del = changes.reduce((n, c) => n + c.del, 0);
  const scroller = useRef<HTMLDivElement>(null);
  const observer = useReviewObserver(scroller);
  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden" data-viewer data-review>
      <div className={cn(VIEW_BAR, '@container/viewer')}>
        <Layers strokeWidth={1.5} className="size-icon shrink-0 text-fg-3" />
        <span className="min-w-0 truncate text-2 font-medium text-fg-1">{t('panel.changes')}</span>
        <span className="shrink-0 text-3 text-fg-3 @max-bar-files/viewer:hidden">{t('panel.fileCount', { n: changes.length })}</span>
        <span className="shrink-0 text-3 @max-bar-stat/viewer:hidden"><DiffStat add={add} del={del} /></span>
        <span className="min-w-0 flex-1" />
        {onToggleTree && <IconButton size="sm" className="shrink-0 aria-pressed:bg-active aria-pressed:text-fg-1" title={t('settings.plugins.files')} aria-label={t('settings.plugins.files')} aria-pressed={treeOpen} onClick={onToggleTree}><FolderTree strokeWidth={1.5} /></IconButton>}
        {onClose && <CloseView onClose={onClose} />}
      </div>
      <div className="relative min-h-0 flex-1">
        <div ref={scroller} data-review-scroller className="scroll-thin absolute inset-0 flex flex-col gap-pad overflow-auto p-pad contain-strict">
          {changes.map(c => <ReviewFile key={`${sessionId}\n${c.path}`} sessionId={sessionId} change={c} refresh={refresh} shown={shown} onOpen={onOpen} observer={observer} />)}
        </div>
      </div>
    </div>
  );
}

// One changed file of the review. It reads only once it comes within REVIEW_AHEAD of the visible viewport, and recycles
// its DiffBlock DOM when far beyond REVIEW_KEEP (holding exact outer height from the IntersectionObserverEntry while
// keeping `read` and DiffBlock's syntax-token cache in memory so scrolling back up remounts coloured rows with zero jump).
// `shrink-0`: the cards sit in a scrolling flex column, which squeezed them to their headers
const ReviewFile = memo(function ReviewFile({ sessionId, change, refresh, shown, onOpen, observer }: { sessionId: string; change: ProjectChange; refresh: number; shown: boolean; onOpen: (path: string) => void; observer: ReviewObserverHub }) {
  useLocale();
  const [read, setRead] = useState<ReviewRead>();
  const [near, setNear] = useState(true);
  const [savedHeight, setSavedHeight] = useState<number>();
  const mountAnchorRef = useRef(0);
  const card = useRef<HTMLElement>(null);
  const readRef = useRef<ReviewRead | undefined>(undefined);
  const inRangeRef = useRef(true);
  const hasLinesRef = useRef(false);
  // A file that is gone has nothing to read; its card names it only
  const readable = !change.gone;
  const lines = readable ? read?.lines : undefined;
  hasLinesRef.current = !!lines?.length;
  useEffect(() => {
    if (!shown || !readable) return;
    let live = true;
    const el = card.current;
    if (!el) return;
    const unobserve = observer.observeFetch(el, () => {
      void project.file(sessionId, change.path, 'session').then(r => {
        // Reopening refreshes from disk. An unchanged answer must not discard the highlighted rows.
        if (!live) return;
        const next = compactReview(r);
        if (readRef.current && sameRead(readRef.current, next)) return;
        readRef.current = next;
        setRead(next);
        setSavedHeight(undefined);
        if (!inRangeRef.current && next.lines.length > 0 && !elementHasFocusOrSelection(el)) setNear(false);
      });
    });
    return () => { live = false; unobserve(); };
  }, [shown, readable, sessionId, change.path, change.add, change.del, refresh, observer]);
  useEffect(() => {
    if (!shown || !readable) return;
    const el = card.current;
    if (!el) return;
    return observer.observeNear(el, (isNear, height, anchor) => {
      inRangeRef.current = isNear;
      if (isNear) {
        mountAnchorRef.current = anchor;
        setNear(true);
        return;
      }
      // Never recycle without a valid measured outer height (e.g. hidden ancestor with null rootBounds).
      if (!hasLinesRef.current || height <= 0 || elementHasFocusOrSelection(el)) return;
      setSavedHeight(height);
      setNear(false);
    });
  }, [shown, readable, observer]);
  const rest = readable ? read?.rest ?? 0 : 0;
  // Until the diff is there: its changed lines plus a hunk header, capped like a shown diff (at least one line)
  const estimate = Math.min(change.add + change.del + 1, REVIEW_LINES);
  const expected = readable && !read ? estimate : 0;
  const recycled = !!lines?.length && !near;
  const cardStyle = useMemo<CSSProperties>(() => (
    recycled && savedHeight
      ? { '--review-rows': readable ? estimate : 0, height: savedHeight } as CSSProperties
      : { '--review-rows': readable ? estimate : 0 } as CSSProperties
  ), [readable, estimate, recycled, savedHeight]);
  // review-card: out of sight the card skips layout and paint (panel.css), sized by the same estimate until it has been
  // laid out once; 40 laid-out cards made every scroll frame cost a quarter of a second in WebKit
  return (
    <section ref={card} className="review-card shrink-0 overflow-hidden rounded-lg border border-conversation-line" style={cardStyle}>
      <button type="button" onClick={() => onOpen(change.path)} disabled={!readable}
        className="flex h-row w-full items-center gap-1.5 bg-bg-1 px-gap text-left transition-colors enabled:hover:bg-hover">
        <FileGlyph name={change.path} className="text-fg-3" />
        <span className={cn('shrink-0 text-2 text-fg-1', change.gone && 'line-through')}>{nameOf(change.path)}</span>
        <span className="min-w-0 flex-1 truncate text-3 text-fg-3">{dirOf(change.path)}</span>
        <span className="shrink-0 text-3"><DiffStat add={change.add} del={change.del} /></span>
      </button>
      {(expected > 0 || (recycled && !savedHeight)) && <div aria-hidden className="review-pending" />}
      {!!lines?.length && !recycled && <DiffBlock lines={lines} path={change.path} whole windowed initialAnchor={mountAnchorRef.current} />}
      {rest > 0 && !recycled && (
        <button type="button" onClick={() => onOpen(change.path)}
          className="flex h-row w-full items-center border-t border-conversation-line px-gap text-left text-3 text-fg-3 transition-colors hover:bg-hover hover:text-fg-1">
          {t('panel.reviewMore', { n: rest })}
        </button>
      )}
      {readable && read?.error !== undefined && <div className="px-gap py-gap-half text-3 text-fg-3">{readError(read.error)}</div>}
    </section>
  );
});

const commitMarkTone = (mark: ScmMark): GitMark => (mark === 'R' ? 'A' : mark === 'C' ? 'D' : mark);

// All files changed in one git commit, stacked as diff cards like ReviewView; clicking a file header opens its full diff
export function CommitReviewView({ sessionId, commit, shown = true, onOpenFile, treeOpen, onToggleTree, onClose }: {
  sessionId: string;
  commit: CommitReviewRef;
  shown?: boolean;
  onOpenFile: (change: ScmChange) => void;
  treeOpen?: boolean;
  onToggleTree?: () => void;
  onClose?: () => void;
}) {
  useLocale();
  const [files, setFiles] = useState<ScmChange[]>();
  const [error, setError] = useState<string>();
  const scroller = useRef<HTMLDivElement>(null);
  const observer = useReviewObserver(scroller);
  useEffect(() => {
    if (!shown) return;
    let live = true;
    setFiles(undefined);
    setError(undefined);
    void project.scm(sessionId, { op: 'commitFiles', repo: commit.repo, hash: commit.hash }).then(r => {
      if (!live) return;
      if (r.error) setError(r.error);
      else setFiles(r.files ?? []);
    });
    return () => { live = false; };
  }, [shown, sessionId, commit.repo, commit.hash]);
  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden" data-viewer data-review>
      <div className={cn(VIEW_BAR, '@container/viewer')}>
        <GitCommitHorizontal strokeWidth={1.5} className="size-icon shrink-0 text-fg-3" />
        <span className="min-w-0 truncate text-2 font-medium text-fg-1" title={commit.subject}>{commit.subject}</span>
        <span className="shrink-0 rounded-sm bg-chip px-1.5 py-0.5 font-mono text-3 text-fg-2">{commit.short}</span>
        {files && <span className="shrink-0 text-3 text-fg-3 @max-bar-files/viewer:hidden">{t('panel.fileCount', { n: files.length })}</span>}
        <span className="min-w-0 flex-1" />
        {onToggleTree && <IconButton size="sm" className="shrink-0 aria-pressed:bg-active aria-pressed:text-fg-1" title={t('settings.plugins.files')} aria-label={t('settings.plugins.files')} aria-pressed={treeOpen} onClick={onToggleTree}><FolderTree strokeWidth={1.5} /></IconButton>}
        {onClose && <CloseView onClose={onClose} />}
      </div>
      <div className="relative min-h-0 flex-1">
        {error !== undefined ? (
          <Notice text={readError(error)} />
        ) : files && !files.length ? (
          <Notice text={t('scm.noCommitChanges')} />
        ) : (
          <div ref={scroller} data-review-scroller className="scroll-thin absolute inset-0 flex flex-col gap-pad overflow-auto p-pad contain-strict">
            {files?.map(c => (
              <CommitReviewFile key={`${commit.hash}\n${c.path}`} sessionId={sessionId} commit={commit} change={c} shown={shown} onOpen={() => onOpenFile(c)} observer={observer} />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

const CommitReviewFile = memo(function CommitReviewFile({ sessionId, commit, change, shown, onOpen, observer }: {
  sessionId: string;
  commit: CommitReviewRef;
  change: ScmChange;
  shown: boolean;
  onOpen: () => void;
  observer: ReviewObserverHub;
}) {
  useLocale();
  const [read, setRead] = useState<ReviewRead & { add: number; del: number }>();
  const [near, setNear] = useState(true);
  const [savedHeight, setSavedHeight] = useState<number>();
  const mountAnchorRef = useRef(0);
  const card = useRef<HTMLElement>(null);
  const inRangeRef = useRef(true);
  const hasLinesRef = useRef(false);
  const lines = read?.lines;
  hasLinesRef.current = !!lines?.length;
  useEffect(() => {
    if (!shown) return;
    let live = true;
    const el = card.current;
    if (!el) return;
    const unobserve = observer.observeFetch(el, () => {
      void project.scm(sessionId, { op: 'commitFile', repo: commit.repo, hash: commit.hash, path: change.path, ...(change.from ? { from: change.from } : {}) }).then(res => {
        if (!live) return;
        const file: FileRead = res.file
          ? { ...(res.file.text !== undefined ? { text: res.file.text } : {}), hunks: res.file.hunks ?? [], ...(res.file.error ? { error: res.file.error } : {}) }
          : { hunks: [], error: res.error ?? 'missing' };
        let add = 0, del = 0;
        for (const h of file.hunks) { add += h.add; del += h.del?.length ?? 0; }
        const next = { ...compactReview(file), add, del };
        setRead(next);
        setSavedHeight(undefined);
        if (!inRangeRef.current && next.lines.length > 0 && !elementHasFocusOrSelection(el)) setNear(false);
      });
    });
    return () => { live = false; unobserve(); };
  }, [shown, sessionId, commit.repo, commit.hash, change.path, change.from, observer]);
  useEffect(() => {
    if (!shown) return;
    const el = card.current;
    if (!el) return;
    return observer.observeNear(el, (isNear, height, anchor) => {
      inRangeRef.current = isNear;
      if (isNear) {
        mountAnchorRef.current = anchor;
        setNear(true);
        return;
      }
      if (!hasLinesRef.current || height <= 0 || elementHasFocusOrSelection(el)) return;
      setSavedHeight(height);
      setNear(false);
    });
  }, [shown, observer]);
  const rest = read?.rest ?? 0;
  const recycled = !!lines?.length && !near;
  const cardStyle = useMemo<CSSProperties>(() => (
    recycled && savedHeight
      ? { '--review-rows': 8, height: savedHeight } as CSSProperties
      : { '--review-rows': 8 } as CSSProperties
  ), [recycled, savedHeight]);
  return (
    <section ref={card} className="review-card shrink-0 overflow-hidden rounded-lg border border-conversation-line" style={cardStyle}>
      <button type="button" onClick={onOpen} title={change.from ? `${change.from} → ${change.path}` : change.path}
        className="flex h-row w-full items-center gap-1.5 bg-bg-1 px-gap text-left transition-colors hover:bg-hover">
        <FileGlyph name={change.path} className="text-fg-3" />
        <span className={cn('shrink-0 text-2 text-fg-1', change.mark === 'D' && 'line-through')}>{nameOf(change.path)}</span>
        <span className="min-w-0 flex-1 truncate text-3 text-fg-3">{change.from ? `${change.from} → ${dirOf(change.path) || change.path}` : dirOf(change.path)}</span>
        {read && !read.error && (read.add > 0 || read.del > 0) && <span className="shrink-0 text-3"><DiffStat add={read.add} del={read.del} /></span>}
        <span className={cn('shrink-0 text-3', MARK_TEXT[commitMarkTone(change.mark)])}>{change.mark}</span>
      </button>
      {(!read || (recycled && !savedHeight)) && <div aria-hidden className="review-pending" />}
      {!!lines?.length && !recycled && <DiffBlock lines={lines} path={change.path} whole windowed initialAnchor={mountAnchorRef.current} />}
      {rest > 0 && !recycled && (
        <button type="button" onClick={onOpen}
          className="flex h-row w-full items-center border-t border-conversation-line px-gap text-left text-3 text-fg-3 transition-colors hover:bg-hover hover:text-fg-1">
          {t('panel.reviewMore', { n: rest })}
        </button>
      )}
      {read?.error !== undefined && <div className="px-gap py-gap-half text-3 text-fg-3">{readError(read.error)}</div>}
    </section>
  );
});
