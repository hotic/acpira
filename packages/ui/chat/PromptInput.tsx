import { useCallback, useLayoutEffect, useRef, type CSSProperties, type ReactNode, type Ref, type TextareaHTMLAttributes } from 'react';
import { useMergedRefs } from '../ui/mergeRefs';
import { cn } from '../ui/cn';
import { markRoom, type CommandMark } from './slashCommands';
import { wordPieces, type Spoken } from './voiceText';

// The pill's horizontal overhang comes from `.prompt-mark` (--mark-room, see markRoom)
export const COMMAND_MARK = 'prompt-mark rounded-sm py-0.5 bg-command/15 text-command [box-decoration-break:clone]';
// A summoned subagent persona (`@name`): the same pill in its own colour, so a summon never reads as a command
export const SUMMON_MARK = 'prompt-mark rounded-sm py-0.5 bg-summon/15 text-summon [box-decoration-break:clone]';

// The text broken around the marks into plain runs and <mark> pills, for the composer mirror and the sent user message alike
export function commandSegments(value: string, marks: readonly CommandMark[]): ReactNode[] {
  const segments: ReactNode[] = [];
  let at = 0;
  marks.forEach((m, i) => {
    const sigil = m.sigil ?? '/';
    const room = markRoom(value, marks, i);
    segments.push(value.slice(at, m.start), <mark key={m.start} className={sigil === '@' ? SUMMON_MARK : COMMAND_MARK}
      style={room ? { '--mark-room': room } as CSSProperties : undefined}>{sigil}{m.name}</mark>);
    at = m.start + m.name.length + 1;
  });
  segments.push(value.slice(at));
  return segments;
}

// Words that settled long ago need no element of their own
const LIVE_WORDS = 80;

// The draft while it is dictated into: each word comes up into its place once (voice.css), the rest stands as it was
function SpokenText({ value, spoken, marks }: { value: string; spoken: Spoken; marks: readonly CommandMark[] }) {
  const words = wordPieces(spoken.text);
  const settled = Math.max(0, words.length - LIVE_WORDS);
  const end = spoken.at + spoken.text.length;
  return <>
    {commandSegments(value.slice(0, spoken.at), marks.filter(m => m.start + m.name.length < spoken.at))}
    {words.slice(0, settled).join('')}
    {words.slice(settled).map((w, i) => <span key={settled + i} className="voice-word">{w}</span>)}
    {value.slice(end)}
  </>;
}

// Keep the native textarea for selection, IME, undo, paste, and accessibility.
// Its mirror paints command and summon tokens without changing any character's geometry.
// Pinyin commits with syllable spaces are fixed page-wide (ui/ime.ts fixSpacedPinyinCommits, installed in main.tsx).
export function PromptInput({ ref, marks, spoken, className, value, onScroll, ...props }: TextareaHTMLAttributes<HTMLTextAreaElement> & {
  ref?: Ref<HTMLTextAreaElement>; marks?: readonly CommandMark[]; value: string;
  // What a dictation has put into the field so far
  spoken?: Spoken;
}) {
  const input = useRef<HTMLTextAreaElement>(null);
  const mirror = useRef<HTMLDivElement>(null);
  const scrolled = useRef(false);
  const merged = useMergedRefs(input, ref);
  const syncScroll = useCallback(() => {
    if (!input.current || !mirror.current) return;
    const top = input.current.scrollTop;
    const left = input.current.scrollLeft;
    scrolled.current = top !== 0 || left !== 0;
    mirror.current.scrollTop = top;
    mirror.current.scrollLeft = left;
  }, []);
  const sync = useCallback(() => {
    if (!input.current || !mirror.current) return;
    // clientWidth excludes the native scrollbar; both layers must wrap there.
    mirror.current.style.width = `${input.current.clientWidth}px`;
    syncScroll();
  }, [syncScroll]);
  const mirrored = !!marks?.length || !!spoken;
  // Sync mirror geometry once when the mirror mounts and on textarea resizes (including scrollbar appearance) instead of reading
  // layout properties on every keystroke; scrolled drafts re-sync scroll offset on edits as well.
  useLayoutEffect(() => {
    if (!mirrored || !input.current) {
      scrolled.current = false;
      return;
    }
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(input.current);
    return () => observer.disconnect();
  }, [mirrored, sync]);
  useLayoutEffect(() => {
    if (!mirrored || !scrolled.current) return;
    syncScroll();
  }, [mirrored, value, syncScroll]);
  // Keep Inter's default @ in both layers so deleting a name never swaps glyphs.
  return <div className="relative min-w-0 *:[font-variant-ligatures:no-contextual]">
    {mirrored ? <div ref={mirror} aria-hidden="true" className={cn(className,
      'pointer-events-none absolute inset-0 overflow-hidden whitespace-pre-wrap [overflow-wrap:break-word]',
    )}>
      {spoken ? <SpokenText value={value} spoken={spoken} marks={marks ?? []} /> : commandSegments(value, marks ?? [])}{value.endsWith('\n') ? '\u200b' : null}
    </div> : null}
    <textarea {...props} ref={merged} value={value} onScroll={e => { sync(); onScroll?.(e); }}
      className={cn(className, 'relative block w-full', mirrored && 'text-transparent selection:text-fg-strong', mirrored && (spoken ? 'caret-transparent' : 'caret-fg-strong'))} />
  </div>;
}
