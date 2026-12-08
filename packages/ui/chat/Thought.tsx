import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Brain } from 'lucide-react';
import type { TextBlock, ThoughtBlock } from '@acpira/shared/transcript';
import { t, useLocale } from '../i18n';
import { cn } from '../ui/cn';
import { Disclosure } from '../ui/Disclosure';
import { EntranceOnce } from '../ui/Row';
import { Shimmer } from '../ui/Shimmer';
import { useScrollFade } from '../ui/useScrollFade';
import { Prose } from '../markdown/Prose';
import { useAutoFold } from './autoFold';

// ACP thought chunks have no end boundary: the next event can arrive only after
// tool arguments finish generating. Keep the text, but never time that gap as thinking.
// The turn heading owns the Orb; thought rows keep a static icon and shimmer only while streaming.
export const Thought = memo(function Thought({ block }: { block: ThoughtBlock }) {
  // memo keeps a row from rendering again; the locale context still reaches it after a language change
  useLocale();
  const live = !!block.streaming;
  const lead = <Brain className="size-icon" strokeWidth={1.5} />;
  // Thoughts carry no id; the start stamp names them within the turn, so a remounted transcript (another
  // session and back) does not replay the entrance of a thought that already entered
  const fold = useAutoFold();
  return (
    <EntranceOnce id={`thought:${block.startedAt ?? ''}`}>
      {/* `thought-row`: reply screenshots leave reasoning out (shareCapture.ts) */}
      {/* The text is prose, taller than a row's label: a hairline of top padding puts its first line one row pitch
          under the label, level with the entries an open read or edit group lists */}
      <Disclosure className="action-details thought-row" tone="action" lead={lead} open={fold?.open} onToggle={fold?.onToggle} bodyClassName="pt-px" body={<ThoughtBody block={block} />}>
        <Shimmer active={live}>
          {live ? t('host.thinking') : t('thought.label')}
        </Shimmer>
      </Disclosure>
    </EntranceOnce>
  );
});

// The thought text: Markdown through the reply renderer (GPT's reasoning summaries open each section with
// `**Title**` and use lists / inline code), inside a bounded scrollport that follows the streamed tail.
// Models close a thought with blank lines; trimming them keeps the rail's end dot level with the last line.
function ThoughtBody({ block, className }: { block: ThoughtBlock; className?: string }) {
  const fade = useScrollFade<HTMLDivElement>();
  const ref = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  const setRef = useCallback((element: HTMLDivElement | null) => {
    ref.current = element;
    return fade(element);
  }, [fade]);
  // Prose memoizes on the block reference: rebuild it only when the thought itself changed
  const text = useMemo<TextBlock>(() => ({ type: 'text', markdown: block.text.trimEnd(), streaming: block.streaming }), [block.text, block.streaming]);
  // Past --thought-body-max the text grows inside its own scrollport: follow the tail while the text is still
  // being drawn, and release once the reader scrolls up inside it (the command output rule).
  // Observe the inner prose wrapper via ResizeObserver (post-layout, pre-paint) only while streaming/draining
  // so streaming characters never force synchronous layout via MutationObserver and settled thoughts keep 0 observers.
  const pinned = useRef(true);
  const selfScrolled = useRef(false);
  const streamingRef = useRef(!!block.streaming);
  streamingRef.current = !!block.streaming;
  const busy = useRef(!!block.streaming);
  const [watching, setWatching] = useState(!!block.streaming);
  if (block.streaming && !watching) setWatching(true);
  const onBusy = useCallback((value: boolean) => {
    busy.current = value;
    if (value) setWatching(true);
    else if (!streamingRef.current) setWatching(false);
  }, []);
  useEffect(() => {
    if (!watching) return;
    const el = ref.current;
    const inner = innerRef.current;
    if (!el || !inner || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      if (!busy.current || !pinned.current) return;
      const prevTop = el.scrollTop;
      el.scrollTop = el.scrollHeight;
      if (el.scrollTop !== prevTop) selfScrolled.current = true;
    });
    observer.observe(inner);
    return () => {
      selfScrolled.current = false;
      observer.disconnect();
    };
  }, [watching]);
  const onUserInput = () => { selfScrolled.current = false; };
  return <div ref={setRef}
    onWheel={onUserInput}
    onPointerDown={onUserInput}
    onTouchMove={onUserInput}
    onKeyDown={onUserInput}
    onScroll={e => {
      if (selfScrolled.current) { selfScrolled.current = false; return; }
      const el = e.currentTarget;
      pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
    }}
    className={cn('max-h-(--thought-body-max) overflow-y-auto scroll-fade scroll-thin', className)}>
    <div ref={innerRef}><Prose block={text} tone="thought" onBusy={onBusy} /></div>
  </div>;
}
