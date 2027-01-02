import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type DragEvent, type ReactNode, type Ref, type TextareaHTMLAttributes } from 'react';
import { useMergedRefs } from '../ui/mergeRefs';
import { cn } from '../ui/cn';
import { markRoom, type CommandMark } from './slashCommands';
import type { TextSpan, UnifiedMark } from './inlineRefs';
import { createSelectionTracker, extendSelectionToSpan, normalizeAtomicSelection, type SelectionDir, type SelectionTrackerState, type TextSelection } from './inlineAtomic';
import { dropCaretFromPoint, endRefDrag, getActiveRefDrag, setInlineDragPreview, useActiveRefDrag, type ActiveRefDrag, type DropCaret } from './inlineDrag';
import { still } from '../ui/Fold';
import { followWords, splitMark, wordPieces, type Live, type Spoken } from './voiceText';

// The pill's horizontal overhang comes from `.prompt-mark` (--mark-room, see markRoom)
export const COMMAND_MARK = 'prompt-mark rounded-sm py-0.5 bg-command/15 text-command [box-decoration-break:clone]';
export const COMMAND_MARK_HOVER = 'prompt-mark rounded-sm py-0.5 bg-command/25 text-command [box-decoration-break:clone]';
// A summoned subagent persona (`@name`): the same pill in its own colour, so a summon never reads as a command
export const SUMMON_MARK = 'prompt-mark rounded-sm py-0.5 bg-summon/15 text-summon [box-decoration-break:clone]';
// An inline reference (`@file`, `@[selection]`, `@image-1`, plugin entity): distinct teal pill
export const REFERENCE_MARK = 'prompt-mark rounded-sm py-0.5 bg-reference/15 text-reference [box-decoration-break:clone]';
export const REFERENCE_MARK_HOVER = 'prompt-mark rounded-sm py-0.5 bg-reference/25 text-reference [box-decoration-break:clone]';

export type AnyMark = CommandMark | UnifiedMark;
const isRefMark = (m: AnyMark): m is UnifiedMark => 'kind' in m && m.kind === 'reference';
const isCommandMark = (m: AnyMark): m is UnifiedMark => 'kind' in m && m.kind === 'command';
const isInteractiveMark = (m: AnyMark): m is UnifiedMark => isRefMark(m) || isCommandMark(m);

export interface SegmentOptions {
  hoveredStart?: number;
  draggingStart?: number;
  selectedRange?: { start: number; end: number };
  onRefClick?: (mark: UnifiedMark, el: HTMLElement) => void;
  // Optional thumbnail src rendered inside inline image pills
  refThumb?: (mark: UnifiedMark) => string | undefined;
}

// The text broken around the marks into plain runs and <mark> pills, for the composer mirror and the sent user message alike
export function commandSegments(value: string, marks: readonly AnyMark[], opts?: SegmentOptions): ReactNode[] {
  const segments: ReactNode[] = [];
  let at = 0;
  marks.forEach((m, i) => {
    const sigil = m.sigil ?? '/';
    const room = markRoom(value, marks, i);
    const style = room ? ({ '--mark-room': room } as CSSProperties) : undefined;
    const dimmed = opts?.draggingStart === m.start;
    if (isRefMark(m)) {
      const hovered = opts?.hoveredStart === m.start;
      const cls = hovered ? REFERENCE_MARK_HOVER : REFERENCE_MARK;
      const thumb = opts?.refThumb?.(m);
      if (opts?.onRefClick) {
        const onClick = opts.onRefClick;
        if (thumb) {
          segments.push(
            value.slice(at, m.start),
            <button
              key={m.start}
              type="button"
              data-inline-token={`${sigil}${m.name}`}
              data-inline-ref-index={m.refIndex}
              title={`${sigil}${m.name}`}
              aria-label={`${sigil}${m.name}`}
              onClick={e => { e.stopPropagation(); onClick(m, e.currentTarget); }}
              className="inline-block h-5 w-8 cursor-pointer overflow-hidden rounded-xs border border-line-strong bg-transparent p-0 align-text-bottom outline-none hover:border-reference focus-visible:ring-1 focus-visible:ring-focus"
            >
              <img src={thumb} alt="" className="block size-full object-cover" />
            </button>,
          );
        } else {
          segments.push(
            value.slice(at, m.start),
            <button
              key={m.start}
              type="button"
              data-inline-ref-index={m.refIndex}
              onClick={e => { e.stopPropagation(); onClick(m, e.currentTarget); }}
              className={cn(cls, 'inline cursor-pointer border-0 font-inherit text-inherit outline-none hover:bg-reference/25 focus-visible:ring-1 focus-visible:ring-focus')}
              style={style}
            >
              {sigil}{m.name}
            </button>,
          );
        }
      } else if (thumb && !m.name.includes(' ') && m.name.length <= 10) {
        // In the composer mirror, keep the invisible token so textarea caret & wrapping stay subpixel-identical,
        // and paint a tight edge-to-edge cropped image preview directly over its bounding box.
        const end = m.start + m.name.length + 1;
        const selected = !!opts?.selectedRange && opts.selectedRange.start < end && opts.selectedRange.end > m.start;
        segments.push(
          value.slice(at, m.start),
          <mark
            key={m.start}
            data-mark-start={m.start}
            data-hover={hovered || undefined}
            data-selected={selected || undefined}
            className={cn('prompt-img-pill py-0.5 [box-decoration-break:clone]', dimmed && 'opacity-40')}
          >
            <span className="invisible">{sigil}{m.name}</span>
            <img src={thumb} alt="" className="prompt-img-pill-thumb" />
          </mark>,
        );
      } else {
        segments.push(
          value.slice(at, m.start),
          <mark key={m.start} data-mark-start={m.start} className={cn(cls, dimmed && 'opacity-40')} style={style}>{sigil}{m.name}</mark>,
        );
      }
    } else {
      const cls = sigil === '@'
        ? SUMMON_MARK
        : opts?.hoveredStart === m.start ? COMMAND_MARK_HOVER : COMMAND_MARK;
      segments.push(
        value.slice(at, m.start),
        <mark key={m.start} data-mark-start={m.start} className={cn(cls, dimmed && 'opacity-40')} style={style}>{sigil}{m.name}</mark>,
      );
    }
    at = m.start + m.name.length + 1;
  });
  segments.push(value.slice(at));
  return segments;
}

// Words that settled long ago need no element of their own
const LIVE_WORDS = 80;

const GLIDE = { duration: 260, easing: 'cubic-bezier(.4, 0, .3, 1)', composite: 'add' } as const;

// One word of a dictation (voice.css), the mark after it coming and going by itself
const SpokenWord = memo(function SpokenWord({ word }: { word: Live }) {
  const [text, mark] = splitMark(word.text);
  return <span className="voice-word" data-how={word.how} style={word.delay ? { animationDelay: `${word.delay}ms` } : undefined}>
    {word.was && <span key={`was:${text}`} className="voice-was">{word.was}</span>}
    <span key={text} className={word.was && 'voice-now'}>{text}</span>{mark && <span key={mark} className="voice-mark">{mark}</span>}
  </span>;
});

// The draft while it is dictated into. The recognizer goes back on its words, so only what really changed shows it: new
// words rise, one heard differently turns into the other where it stands, and the rest holds still or glides along the line
function SpokenText({ value, spoken, marks, opts }: { value: string; spoken: Spoken; marks: readonly AnyMark[]; opts?: SegmentOptions }) {
  const shown = useRef<Live[]>([]);
  const words = useMemo(() => followWords(shown.current, wordPieces(spoken.text)), [spoken.text]);
  const settled = Math.max(0, words.length - LIVE_WORDS);
  const end = spoken.at + spoken.text.length;
  const line = useRef<HTMLSpanElement>(null);
  const places = useRef(new Map<number, { x: number; y: number }>());
  useLayoutEffect(() => {
    shown.current = words;
    const el = line.current;
    if (!el) return;
    const next = new Map<number, { x: number; y: number }>();
    const spans = [...el.children] as HTMLElement[];
    words.slice(settled).forEach((w, i) => next.set(w.id, { x: spans[i]!.offsetLeft, y: spans[i]!.offsetTop }));
    if (!still(el)) words.slice(settled).forEach((w, i) => {
      const from = places.current.get(w.id), to = next.get(w.id)!;
      if (from && from.y === to.y && Math.abs(from.x - to.x) > .5) spans[i]!.animate([{ transform: `translateX(${from.x - to.x}px)` }, { transform: 'translateX(0)' }], GLIDE);
    });
    places.current = next;
  }, [words, settled]);
  return <>
    {commandSegments(value.slice(0, spoken.at), marks.filter(m => m.start + m.name.length < spoken.at), opts)}
    {words.slice(0, settled).map(w => w.text).join('')}
    <span ref={line}>{words.slice(settled).map(w => <SpokenWord key={w.id} word={w} />)}</span>
    {value.slice(end)}
  </>;
}

// Transparent hit overlay rendered above the textarea for inline reference and `/skill` pills (click -> popover, drag -> tray / reorder)
function refHitSegments(
  value: string,
  marks: readonly AnyMark[],
  handlers: {
    onHover: (mark?: UnifiedMark, el?: HTMLElement) => void;
    onClick: (mark: UnifiedMark, el: HTMLElement) => void;
    onShiftClick: (mark: UnifiedMark) => void;
    onDragStart: (mark: UnifiedMark, e: DragEvent<HTMLElement>) => void;
    onWheel: (dx: number, dy: number) => void;
  },
): ReactNode[] {
  const segments: ReactNode[] = [];
  let at = 0;
  marks.forEach((m, i) => {
    const sigil = m.sigil ?? '/';
    const room = markRoom(value, marks, i);
    const end = m.start + m.name.length + 1;
    if (isInteractiveMark(m)) {
      segments.push(
        value.slice(at, m.start),
        <span
          key={m.start}
          data-inline-ref=""
          draggable
          className="prompt-mark prompt-ref-hit rounded-sm py-0.5 [box-decoration-break:clone]"
          style={room ? ({ '--mark-room': room } as CSSProperties) : undefined}
          onMouseEnter={e => handlers.onHover(m, e.currentTarget)}
          onMouseLeave={() => handlers.onHover(undefined, undefined)}
          onMouseDown={e => {
            if (e.button !== 0) return;
            if (e.shiftKey) {
              e.preventDefault();
              e.stopPropagation();
              handlers.onShiftClick(m);
              return;
            }
            // Keep textarea focus intact on simple click; dragging still initiates natively
            e.stopPropagation();
          }}
          onClick={e => {
            e.preventDefault();
            e.stopPropagation();
            if (e.shiftKey) return;
            handlers.onClick(m, e.currentTarget);
          }}
          onDragStart={e => { handlers.onHover(undefined, undefined); handlers.onDragStart(m, e); }}
          onDragEnd={() => { handlers.onHover(undefined, undefined); endRefDrag(); }}
          onWheel={e => handlers.onWheel(e.deltaX, e.deltaY)}
        >{sigil}{m.name}</span>,
      );
      at = end;
    }
  });
  segments.push(value.slice(at));
  return segments;
}

export interface PromptInputProps extends TextareaHTMLAttributes<HTMLTextAreaElement> {
  ref?: Ref<HTMLTextAreaElement>;
  marks?: readonly AnyMark[];
  value: string;
  // What a dictation has put into the field so far
  spoken?: Spoken;
  refThumb?: (mark: UnifiedMark) => string | undefined;
  onRefHover?: (mark: UnifiedMark | undefined, anchor?: HTMLElement) => void;
  onRefClick?: (mark: UnifiedMark, anchor: HTMLElement) => void;
  onRefDragStart?: (mark: UnifiedMark, e: DragEvent<HTMLElement>) => void;
  onRefDrop?: (drag: ActiveRefDrag, offset: number) => void;
}

// Keep the native textarea for selection, IME, undo, paste, and accessibility.
// Its mirror paints command, summon, inline reference pills, and live dictation words without changing any character's geometry.
// Pinyin commits with syllable spaces are fixed page-wide (ui/ime.ts fixSpacedPinyinCommits, installed in main.tsx).
// When inline references exist, a synchronized transparent hit overlay enables click-to-inspect and drag-to-tray/reorder.
export function PromptInput({ ref, marks, spoken, className, value, onScroll, onPointerDown, onSelect, onBlur, refThumb, onRefHover, onRefClick, onRefDragStart, onRefDrop, ...props }: PromptInputProps) {
  const input = useRef<HTMLTextAreaElement>(null);
  const mirror = useRef<HTMLDivElement>(null);
  const hitLayer = useRef<HTMLDivElement>(null);
  const scrolled = useRef(false);
  const merged = useMergedRefs(input, ref);
  const [hoveredStart, setHoveredStart] = useState<number>();
  const [selecting, setSelecting] = useState(false);
  const [dropCaret, setDropCaret] = useState<DropCaret>();
  const dropCaretRef = useRef<DropCaret>(undefined);
  const [selectedRange, setSelectedRange] = useState<{ start: number; end: number }>();
  const trackerRef = useRef<SelectionTrackerState>(createSelectionTracker());
  const activeDrag = useActiveRefDrag();

  const hasMarks = !!marks?.length;
  const mirrored = hasMarks || !!spoken;
  const interactiveSpans = useMemo<TextSpan[]>(
    () => (marks ?? []).filter(isInteractiveMark).map(m => ({ start: m.start, end: m.start + m.name.length + 1 })),
    [marks],
  );
  const interactiveSpansRef = useRef(interactiveSpans);
  interactiveSpansRef.current = interactiveSpans;
  const hasRefMarks = interactiveSpans.length > 0 && !!onRefClick && !!onRefDragStart;
  const needMirror = mirrored || (!!activeDrag && !!onRefDrop);
  const draggingStart = activeDrag && (activeDrag.from === 'inline' || activeDrag.from === 'inlineSkill') ? activeDrag.span.start : undefined;

  const updateSelectedRange = useCallback((start: number, end: number) => {
    setSelectedRange(cur => {
      if (start >= end) return cur === undefined ? cur : undefined;
      if (cur && cur.start === start && cur.end === end) return cur;
      return { start, end };
    });
  }, []);

  const syncSelection = useCallback((el: HTMLTextAreaElement) => {
    const spans = interactiveSpansRef.current;
    const rawStart = el.selectionStart;
    const rawEnd = el.selectionEnd;
    if (!spans.length) {
      updateSelectedRange(rawStart, rawEnd);
      return;
    }
    const { next, changed, tracker } = normalizeAtomicSelection(
      spans,
      { start: rawStart, end: rawEnd, direction: (el.selectionDirection ?? 'none') as SelectionDir },
      trackerRef.current,
    );
    trackerRef.current = tracker;
    if (changed) {
      el.setSelectionRange(next.start, next.end, next.direction);
    }
    updateSelectedRange(next.start, next.end);
  }, [updateSelectedRange]);

  const handleShiftClick = useCallback((mark: UnifiedMark) => {
    const el = input.current;
    if (!el) return;
    const end = mark.start + mark.name.length + 1;
    let direction = (el.selectionDirection ?? 'none') as SelectionDir;
    const start = el.selectionStart;
    const selEnd = el.selectionEnd;
    if (direction === 'none' && start < selEnd && trackerRef.current.anchor !== null) {
      if (trackerRef.current.anchor === selEnd) direction = 'backward';
      else if (trackerRef.current.anchor === start) direction = 'forward';
    }
    const cur: TextSelection = { start, end: selEnd, direction };
    const next = extendSelectionToSpan(interactiveSpansRef.current, cur, { start: mark.start, end });
    el.focus();
    el.setSelectionRange(next.start, next.end, next.direction);
    trackerRef.current = {
      anchor: next.direction === 'backward' ? next.end : next.start,
      prevRaw: { start: next.start, end: next.end },
    };
    updateSelectedRange(next.start, next.end);
    el.dispatchEvent(new Event('select', { bubbles: true }));
  }, [updateSelectedRange]);

  useEffect(() => {
    if (!hasMarks) {
      setSelectedRange(undefined);
      return;
    }
    const onSelectionChange = () => {
      const el = input.current;
      if (el && document.activeElement === el) syncSelection(el);
    };
    document.addEventListener('selectionchange', onSelectionChange);
    return () => document.removeEventListener('selectionchange', onSelectionChange);
  }, [hasMarks, syncSelection]);

  useLayoutEffect(() => {
    const el = input.current;
    if (!selectedRange || !el) return;
    if (document.activeElement !== el || el.selectionStart === el.selectionEnd) {
      setSelectedRange(undefined);
    } else if (el.selectionStart !== selectedRange.start || el.selectionEnd !== selectedRange.end) {
      updateSelectedRange(el.selectionStart, el.selectionEnd);
    }
  }, [value, selectedRange, updateSelectedRange]);

  // Clear hover highlight if marks vanish
  useEffect(() => {
    if (!hasRefMarks) {
      setHoveredStart(undefined);
      onRefHover?.(undefined);
    }
  }, [hasRefMarks, onRefHover]);
  useEffect(() => {
    if (!activeDrag) {
      dropCaretRef.current = undefined;
      setDropCaret(undefined);
    }
  }, [activeDrag]);

  const handleHover = useCallback((mark?: UnifiedMark, anchor?: HTMLElement) => {
    setHoveredStart(mark?.start);
    onRefHover?.(mark, anchor);
  }, [onRefHover]);

  // While dragging a text selection starting on the textarea, disable pill hit-targets so selection sweeps across pills
  useEffect(() => {
    if (!selecting) return;
    const stop = () => {
      if (hitLayer.current) delete hitLayer.current.dataset.selecting;
      setSelecting(false);
    };
    window.addEventListener('pointerup', stop, true);
    window.addEventListener('pointercancel', stop, true);
    return () => {
      window.removeEventListener('pointerup', stop, true);
      window.removeEventListener('pointercancel', stop, true);
    };
  }, [selecting]);

  const syncScroll = useCallback(() => {
    if (!input.current) return;
    const top = input.current.scrollTop;
    const left = input.current.scrollLeft;
    scrolled.current = top !== 0 || left !== 0;
    if (mirror.current) {
      mirror.current.scrollTop = top;
      mirror.current.scrollLeft = left;
    }
    if (hitLayer.current) {
      hitLayer.current.scrollTop = top;
      hitLayer.current.scrollLeft = left;
    }
  }, []);

  const sync = useCallback(() => {
    if (!input.current) return;
    // clientWidth excludes the native scrollbar; all layers must wrap at the exact same width.
    const w = `${input.current.clientWidth}px`;
    if (mirror.current) mirror.current.style.width = w;
    if (hitLayer.current) hitLayer.current.style.width = w;
    syncScroll();
  }, [syncScroll]);
  // Sync mirror geometry once when the mirror mounts and on textarea resizes (including scrollbar appearance) instead of reading
  // layout properties on every keystroke; scrolled drafts re-sync scroll offset on edits as well.
  useLayoutEffect(() => {
    if (!needMirror || !input.current) {
      scrolled.current = false;
      return;
    }
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(input.current);
    return () => observer.disconnect();
  }, [needMirror, hasRefMarks, sync]);

  useLayoutEffect(() => {
    if (!needMirror || !scrolled.current) return;
    syncScroll();
  }, [needMirror, value, syncScroll]);

  const syncMirrorForDrag = () => {
    if (!input.current || !mirror.current) return;
    const w = `${input.current.clientWidth}px`;
    if (mirror.current.style.width !== w) mirror.current.style.width = w;
    if (mirror.current.scrollTop !== input.current.scrollTop) mirror.current.scrollTop = input.current.scrollTop;
    if (mirror.current.scrollLeft !== input.current.scrollLeft) mirror.current.scrollLeft = input.current.scrollLeft;
  };
  const onDragOver = (e: DragEvent<HTMLDivElement>) => {
    const drag = getActiveRefDrag();
    if (!drag || !onRefDrop) return;
    e.preventDefault();
    e.stopPropagation();
    e.dataTransfer.dropEffect = 'move';
    if (!mirror.current) return;
    syncMirrorForDrag();
    const next = dropCaretFromPoint(mirror.current, e.clientX, e.clientY, value.length, interactiveSpansRef.current);
    dropCaretRef.current = next;
    setDropCaret(cur => (cur && cur.offset === next.offset && cur.left === next.left && cur.top === next.top && cur.height === next.height ? cur : next));
  };
  const onDragLeave = (e: DragEvent<HTMLDivElement>) => {
    if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
      dropCaretRef.current = undefined;
      setDropCaret(undefined);
    }
  };
  const onDrop = (e: DragEvent<HTMLDivElement>) => {
    const drag = getActiveRefDrag();
    if (!drag || !onRefDrop) return;
    e.preventDefault();
    e.stopPropagation();
    syncMirrorForDrag();
    const hasPoint = e.clientX !== 0 || e.clientY !== 0;
    const target = mirror.current && (hasPoint || !dropCaretRef.current)
      ? dropCaretFromPoint(mirror.current, e.clientX, e.clientY, value.length, interactiveSpansRef.current)
      : dropCaretRef.current;
    dropCaretRef.current = undefined;
    setDropCaret(undefined);
    endRefDrag();
    onRefDrop(drag, target?.offset ?? value.length);
  };

  const handleDragStart = useCallback((mark: UnifiedMark, e: DragEvent<HTMLElement>) => {
    onRefDragStart?.(mark, e);
    const sigil = mark.sigil ?? '/';
    const mirrorMark = mirror.current?.querySelector<HTMLElement>(`[data-mark-start="${mark.start}"]`);
    const img = mirrorMark?.querySelector<HTMLImageElement>('img') ?? null;
    setInlineDragPreview(e, {
      anchor: e.currentTarget,
      label: `${sigil}${mark.name}`,
      kind: mark.kind === 'command' ? 'command' : 'reference',
      img,
    });
  }, [onRefDragStart]);

  const forwardWheel = useCallback((dx: number, dy: number) => {
    const el = input.current;
    if (!el) return;
    if (dy) el.scrollTop += dy;
    if (dx) el.scrollLeft += dx;
  }, []);

  // Keep Inter's default @ in both layers so deleting a name never swaps glyphs.
  return (
    <div
      className="relative min-w-0 *:[font-variant-ligatures:no-contextual]"
      onDragOver={onDragOver}
      onDragLeave={onDragLeave}
      onDrop={onDrop}
    >
      {needMirror ? (
        <div
          ref={mirror}
          aria-hidden="true"
          className={cn(
            className,
            'pointer-events-none absolute inset-0 overflow-hidden whitespace-pre-wrap [overflow-wrap:break-word]',
            !mirrored && 'invisible',
          )}
        >
          {spoken
            ? <SpokenText value={value} spoken={spoken} marks={marks ?? []} opts={{ hoveredStart, draggingStart, selectedRange, refThumb }} />
            : hasMarks
              ? commandSegments(value, marks!, { hoveredStart, draggingStart, selectedRange, refThumb })
              : value}
          {value.endsWith('\n') ? '\u200b' : null}
        </div>
      ) : null}
      <textarea
        {...props}
        ref={merged}
        value={value}
        onPointerDown={e => {
          if (!e.shiftKey) trackerRef.current = createSelectionTracker();
          if (hasRefMarks && e.button === 0) {
            if (hitLayer.current) hitLayer.current.dataset.selecting = '';
            setSelecting(true);
          }
          onPointerDown?.(e);
        }}
        onSelect={e => {
          syncSelection(e.currentTarget);
          onSelect?.(e);
        }}
        onBlur={e => {
          setSelectedRange(undefined);
          onBlur?.(e);
        }}
        onScroll={e => { sync(); onScroll?.(e); }}
        className={cn(
          className,
          'relative block w-full',
          mirrored && 'prompt-input-marked text-transparent',
          mirrored && (spoken ? 'caret-transparent' : 'caret-fg-strong'),
        )}
      />
      {hasRefMarks && !props.disabled && !spoken ? (
        <div
          ref={hitLayer}
          aria-hidden="true"
          data-selecting={selecting || undefined}
          className={cn(
            className,
            'prompt-ref-layer pointer-events-none absolute inset-0 overflow-hidden text-transparent whitespace-pre-wrap [overflow-wrap:break-word] select-none',
          )}
        >
          {refHitSegments(value, marks!, {
            onHover: handleHover,
            onClick: onRefClick!,
            onShiftClick: handleShiftClick,
            onDragStart: handleDragStart,
            onWheel: forwardWheel,
          })}
          {value.endsWith('\n') ? '\u200b' : null}
        </div>
      ) : null}
      {dropCaret ? (
        <div
          aria-hidden="true"
          data-kind={activeDrag && (activeDrag.from === 'traySkill' || activeDrag.from === 'inlineSkill') ? 'command' : undefined}
          className="prompt-drop-caret"
          style={{ left: dropCaret.left, top: dropCaret.top, height: dropCaret.height }}
        />
      ) : null}
    </div>
  );
}
