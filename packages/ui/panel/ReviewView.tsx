import { memo, useEffect, useMemo, useRef, useState, type CSSProperties, type RefObject } from 'react';
import type { DiffLine } from '@acpira/shared/transcript';
import type { GitMark, ProjectChange, ProjectHunk, ScmChange, ScmMark } from '@acpira/shared/protocol';
import { FolderTree, GitCommitHorizontal, Layers } from 'lucide-react';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { DiffBlock, elementHasFocusOrSelection } from '../markdown/CodeBlock';
import { DiffStat } from '../chat/ToolCall';
import { project, sameRead, type FileRead } from './api';
import type { CommitReviewRef } from './store';
import { FileGlyph, MARK_TEXT, dirOf, nameOf } from './files';
import { CloseView, Notice, VIEW_BAR, readError } from './FileViewer';

// The Files tab's review lists: everything a session changed, or one git commit's files, as the transcript's own diff
// blocks, each card reading its file only as it nears the viewport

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
          className="flex h-row w-full items-center border-t border-line px-gap text-left text-3 text-fg-3 transition-colors hover:bg-hover hover:text-fg-1">
          {t('panel.reviewMore', { n: rest })}
        </button>
      )}
      {readable && read?.error !== undefined && <div className="border-t border-line px-gap py-gap-half text-3 text-fg-3">{readError(read.error)}</div>}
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
          className="flex h-row w-full items-center border-t border-line px-gap text-left text-3 text-fg-3 transition-colors hover:bg-hover hover:text-fg-1">
          {t('panel.reviewMore', { n: rest })}
        </button>
      )}
      {read?.error !== undefined && <div className="border-t border-line px-gap py-gap-half text-3 text-fg-3">{readError(read.error)}</div>}
    </section>
  );
});
