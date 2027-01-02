import { Component, createRef, useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import type { SessionSummary } from '@acpira/shared/transcript';
import type { PanelChildren } from '../ui/Collapsible';
import { Fold as RowFold, MOVE_EASE, still } from '../ui/Fold';
import { needsAttention } from './sessionNav';
import type { SessionTree } from './sessionTree';

export { still };
export const isLive = (s: SessionSummary) => s.state === 'working' || s.state === 'background';
// The `more` key of the chats section (a project's is its folder)
export const CHATS = ' chats';

// What decides where every row sits; FlipRows measures only when it changed
export function layoutOf(tree: SessionTree, folded: string[], more: Map<string, number>, active?: string, foldedBranches?: ReadonlySet<string>): string {
  const ids = (list: SessionSummary[]) => list.map(s => s.branchOf ? `${s.id}^${s.branchOf}` : s.id).join();
  const branchMore = [...more.entries()].filter(([k, v]) => k.startsWith('branch:') && v > 0).sort(([a], [b]) => a.localeCompare(b)).map(([k, v]) => `${k}=${v}`).join(',');
  const branchFold = foldedBranches?.size ? [...foldedBranches].sort().join(',') : '';
  // Attention and pure live work have different caps; changing either can move rows across "more" (cutRows).
  const live = (list: SessionSummary[]) => list.filter(s => isLive(s) || needsAttention(s)).map(s => `${s.id}:${needsAttention(s) ? 'attention' : 'live'}`).join();
  return [
    folded.join(),
    branchMore,
    branchFold,
    live(tree.chats),
    ...tree.projects.map(p => `${live(p.loose)};${p.categories.map(n => live(n.sessions)).join(',')}`),
    active,
    ids(tree.pinned),
    `chats>${more.get(CHATS) ?? 0}>${ids(tree.chats.filter(s => s.pinned))}>${ids(tree.chats.filter(s => !s.pinned))}`,
    ...tree.projects.map(p =>
      `${p.cwd}>${p.open}${more.get(p.cwd) ?? 0}>${ids(p.pinned)}>${ids(p.loose)}>${p.categories.map(n => `${n.category.id}${n.open}${more.get(`cat:${n.category.id}`) ?? 0}:${ids(n.sessions)}`).join(';')}`),
  ].join('|');
}
// The rows that move: sessions, project headers, section labels, the desktop's "more" row
const MOVING_ROWS = '[data-session], [data-project-row], [data-section-row], [data-more]';

// A fold of the list: its moving rows step in as the panel opens (ui/Fold.tsx)
export function Fold({ open, className, children }: { open: boolean; className?: string; children: PanelChildren }) {
  return <RowFold open={open} rows={MOVING_ROWS} className={className}>{children}</RowFold>;
}

// A dynamically mounted "more" page fold: starts closed for one frame on mount when opening so Collapsible's
// grid-rows transition and FoldRows' staggered row entrance run identically to a pre-mounted fold, without keeping
// hundreds of closed placeholder folds in the DOM for unopened history.
export function MorePageFold({ open, children }: { open: boolean; children: () => ReactNode }) {
  const instant = typeof requestAnimationFrame !== 'function' || typeof matchMedia !== 'function'
    || matchMedia('(prefers-reduced-motion: reduce)').matches;
  const [revealed, setRevealed] = useState(!open || instant);
  useEffect(() => {
    if (!open || revealed) return;
    const frame = requestAnimationFrame(() => setRevealed(true));
    return () => cancelAnimationFrame(frame);
  }, [open, revealed]);
  return <Fold open={open && revealed}>{children}</Fold>;
}

// Covers Collapsible's close transition (--dur-close, 320 ms) plus release slack before unmounting closed page folds.
const CLOSE_UNMOUNT_MS = 450;

// Per-group paging state for desktop "more" rows: `more` tracks currently expanded count; `closing` keeps recently
// collapsed page folds mounted only until their close transition finishes, then removes them from the DOM.
export function useMorePages() {
  const [state, setState] = useState<{ more: Map<string, number>; closing: Map<string, number> }>(() => ({
    more: new Map(),
    closing: new Map(),
  }));
  const stateRef = useRef(state);
  stateRef.current = state;
  const timers = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());
  useEffect(() => () => { for (const timer of timers.current.values()) clearTimeout(timer); }, []);
  const clearTimer = useCallback((key: string) => {
    const timer = timers.current.get(key);
    if (timer !== undefined) { clearTimeout(timer); timers.current.delete(key); }
  }, []);
  const step = useCallback((key: string, total: number, pageSize: number) => {
    clearTimer(key);
    const prevShown = stateRef.current.more.get(key) ?? 0;
    if (prevShown >= total) {
      const pages = Math.ceil(Math.min(prevShown, total) / pageSize);
      setState(prev => {
        const more = new Map(prev.more);
        more.delete(key);
        const closing = new Map(prev.closing);
        if (pages > 0) closing.set(key, pages);
        else closing.delete(key);
        return { more, closing };
      });
      if (pages > 0) {
        timers.current.set(key, setTimeout(() => {
          timers.current.delete(key);
          setState(prev => {
            if (!prev.closing.has(key)) return prev;
            const closing = new Map(prev.closing);
            closing.delete(key);
            return { more: prev.more, closing };
          });
        }, CLOSE_UNMOUNT_MS));
      }
      return;
    }
    setState(prev => {
      const more = new Map(prev.more);
      more.set(key, prevShown + pageSize);
      const closing = prev.closing.has(key) ? new Map(prev.closing) : prev.closing;
      if (closing !== prev.closing) closing.delete(key);
      return { more, closing };
    });
  }, [clearTimer]);
  const reset = useCallback((key: string) => {
    clearTimer(key);
    setState(prev => {
      if (!prev.more.has(key) && !prev.closing.has(key)) return prev;
      const more = new Map(prev.more);
      more.delete(key);
      const closing = new Map(prev.closing);
      closing.delete(key);
      return { more, closing };
    });
  }, [clearTimer]);
  return { more: state.more, closing: state.closing, step, reset };
}

// Marks the session list scroller while actively scrolling (cleared shortly after scroll stops) so CSS can suppress
// per-row hover cross-fades during rapid sweeps without blocking pointer clicks.
const SCROLL_ACTIVE_MS = 100;
export function attachActiveScroll(el: HTMLElement | null) {
  if (!el) return;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let lastTop = el.scrollTop;
  let travel = 0;
  const clear = () => {
    timer = undefined;
    travel = 0;
    el.removeAttribute('data-list-scrolling');
  };
  const onScroll = () => {
    const top = el.scrollTop;
    travel += Math.abs(top - lastTop);
    lastTop = top;
    // Ignore tiny layout nudges; activate once the user actually scrolls across rows.
    if (travel >= 12 && !el.hasAttribute('data-list-scrolling')) el.setAttribute('data-list-scrolling', '');
    if (timer !== undefined) clearTimeout(timer);
    timer = setTimeout(clear, SCROLL_ACTIVE_MS);
  };
  el.addEventListener('scroll', onScroll, { passive: true });
  return () => {
    el.removeEventListener('scroll', onScroll);
    if (timer !== undefined) clearTimeout(timer);
    el.removeAttribute('data-list-scrolling');
  };
}

// A long run of rows (a project listing all of its sessions, a flat view) mounts by chunk: the first LEAD_ROWS are plain
// siblings as before, the rest sit in chunks of CHUNK_ROWS that hold their rows only near the visible part of the list
// and are an empty box of the same height otherwise (a row is as tall as --row or, with a large font, its title's line;
// search rows with a snippet are taller, so a search lists plainly). With every row mounted, a 1,100-session project put ~24k nodes in the column: folding it
// took 300-450 ms in the desktop app's WKWebView and every fold or drop elsewhere re-laid them all on each frame
export const LEAD_ROWS = 40;
export const CHUNK_ROWS = 24;
// How far past the list's edges a chunk counts as near, in list heights
const CHUNK_NEAR = '150% 0px';

// `first`: the chunk right under the lead rows has its rows from the first paint (a fold opening shows them at once);
// `keep`: it holds a row that must not unmount (being dragged: its dragend would be lost; being renamed)
export function RowChunk({ count, first, keep, children }: { count: number; first: boolean; keep: boolean; children: () => ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState(first || typeof IntersectionObserver === 'undefined');
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof IntersectionObserver === 'undefined') return;
    const io = new IntersectionObserver(entries => {
      const seen = entries.at(-1)!.isIntersecting;
      // A row holding the focus stays: unmounting it would drop the focus to the page
      setNear(was => seen || (was && el.contains(document.activeElement)));
    }, { root: el.closest('[role="listbox"]'), rootMargin: CHUNK_NEAR });
    io.observe(el);
    return () => io.disconnect();
  }, []);
  const shown = near || keep;
  return <div ref={ref} data-chunk className="flex shrink-0 flex-col" style={shown ? undefined : { height: `calc(max(var(--row), var(--text-2-lh)) * ${count})` }}>{shown && children()}</div>;
}

// Rows that change place in a commit (a new session at the top of its project, one moved, pinned or unpinned, a project
// added) slide from where they were instead of jumping. Only a genuinely new row fades in: an existing row that changes
// group stays opaque, since fading what was already visible reads as the whole list blinking on an update. Positions
// are read right before React writes the DOM, so a slide still in flight restarts from where the row is on screen. Only a
// commit that changed `layout` measures: the shell re-renders the list on every stream chunk. Off while searching, where
// rows come and go with every key.
// After the commit, batch each pass: find slides whose targets moved, cancel them, measure the new layout, then start
// the new animations. Reading a row after an animation started (or a slide was cancelled) makes the browser restyle the
// document first, so cancelling, measuring and animating row by row cost a restyle per row: with ~500 rows listed that
// froze the column for most of a second on every new or deleted session (lab/session-list-perf). Only rows on screen
// before or after the commit animate; the others land where they belong out of sight
type FlipFirst = { tops: Map<string, number>; rows: Map<string, [HTMLElement, number]>; known: Set<string>; nextHidden: Set<string>; open: Set<Element> };
// Each row carries its own unique key: a project's full path, never its display name, which a local folder and one on an
// SSH host (or two local folders) can share; with a shared key one row slid from the other's place
const flipKey = (el: HTMLElement) => el.dataset.session
  ?? (el.dataset.projectRow !== undefined ? `p:${el.dataset.projectRow}`
    : el.dataset.sectionRow !== undefined ? `s:${el.dataset.sectionRow}`
    : `m:${el.dataset.more}`);

// Off-screen `[data-session]` rows use `content-visibility: auto` on Chromium: calling `getBoundingClientRect()` on all
// mounted rows forces Blink to style and lay out every skipped row twice per list edit. Binary search over the monotonic
// vertical column restricts layout reads strictly to the visible viewport band (plus a slide-in margin).
const isHiddenRect = (r: DOMRect) => r.width === 0 && r.height === 0 && r.top === 0 && r.bottom === 0;
const EDGE_SCAN_PX = 160;

// Rows inside a closed/closing fold (`grid-rows-[minmax(0,0fr)]` + `overflow-hidden`) keep full unclipped DOMRects extending
// past the following project header, breaking vertical monotonicity; in componentDidUpdate, newly opening folds also
// start at 0fr and are animated by Fold.tsx rather than FlipRows.
function inSkippedFold(el: HTMLElement, openFolds?: Set<Element>): boolean {
  for (let fold = el.closest('[data-fold]'); fold; fold = fold.parentElement?.closest('[data-fold]') ?? null) {
    if (!fold.hasAttribute('data-open')) return true;
    if (openFolds && !openFolds.has(fold)) return true;
  }
  return false;
}

function viewportBand(box: HTMLElement): { above: number; below: number } {
  const clip = box.closest('[role="listbox"]')?.getBoundingClientRect();
  return {
    above: Math.max(0, clip?.top ?? 0),
    below: Math.min(innerHeight, clip?.bottom ?? innerHeight),
  };
}

// First monotonic row index in `rows` whose bottom edge reaches or passes `targetY`.
function lowerBoundRow(rows: NodeListOf<HTMLElement>, targetY: number, skip: (el: HTMLElement) => boolean): number {
  let lo = 0;
  let hi = rows.length;
  const measure = (i: number): DOMRect | undefined => {
    const el = rows[i]!;
    if (skip(el)) return undefined;
    const r = el.getBoundingClientRect();
    return isHiddenRect(r) ? undefined : r;
  };
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    let r = measure(mid);
    if (!r) {
      let probe = mid + 1;
      while (probe < hi && !(r = measure(probe))) probe++;
      if (probe < hi && r) {
        if (r.bottom < targetY) lo = probe + 1;
        else hi = mid;
        continue;
      }
      probe = mid - 1;
      while (probe >= lo && !(r = measure(probe))) probe--;
      if (probe >= lo && r) {
        if (r.bottom < targetY) lo = mid + 1;
        else hi = probe;
        continue;
      }
      return hi;
    }
    if (r.bottom < targetY) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

// A new session row exactly where one left in the same commit took its place (a blank draft whose agent changed is
// another session, chat/draftSwap.ts): the row keeps still and only the mark, the one part that tells them apart,
// crosses over from the old row's
const MARK_FADE = { duration: 160, easing: 'ease-out' } as const;
function crossMarks(row: HTMLElement, old: HTMLElement) {
  const mark = row.querySelector<HTMLElement>('[data-mark]');
  const now = mark?.firstElementChild;
  const was = old.querySelector('[data-mark]')?.firstElementChild?.cloneNode(true);
  if (!mark || !now || !was) return;
  const ghost = document.createElement('span');
  // With auto insets the mark's flex box centers the ghost; inset-0 would center it in a positioned ancestor.
  ghost.className = 'pointer-events-none absolute flex size-lead items-center justify-center';
  ghost.setAttribute('aria-hidden', 'true');
  ghost.append(was);
  mark.append(ghost);
  now.animate([{ opacity: 0 }, { opacity: 1 }], MARK_FADE);
  const out = ghost.animate([{ opacity: 1 }, { opacity: 0 }], MARK_FADE);
  const drop = () => ghost.remove();
  out.addEventListener('finish', drop, { once: true });
  out.addEventListener('cancel', drop, { once: true });
}

export class FlipRows extends Component<{ on: boolean; layout: string; children: ReactNode }> {
  box = createRef<HTMLDivElement>();
  // Track flip animations we started per element so we cancel only those without `box.getAnimations({ subtree: true })`
  // and exclude mid-flight translated rows from binary-search monotonicity pivots.
  active = new Map<HTMLElement, Animation>();
  private track(el: HTMLElement, anim: Animation | undefined) {
    if (!anim) return;
    this.active.set(el, anim);
    const drop = () => { if (this.active.get(el) === anim) this.active.delete(el); };
    anim.addEventListener?.('finish', drop, { once: true });
    anim.addEventListener?.('cancel', drop, { once: true });
  }
  componentWillUnmount() {
    for (const a of this.active.values()) a.cancel();
    this.active.clear();
  }
  getSnapshotBeforeUpdate(prev: Readonly<{ on: boolean; layout: string }>): FlipFirst | null {
    const box = this.box.current;
    if (!prev.on || !this.props.on || prev.layout === this.props.layout || !box || still(box)) return null;
    const { above, below } = viewportBand(box);
    if (below <= above) return null;
    const rows = box.querySelectorAll<HTMLElement>(MOVING_ROWS);
    if (!rows.length) return null;
    // Record all existing row keys via pure dataset reads (no layout) so an off-screen row moving into view never fades like a new row.
    const known = new Set<string>();
    const nextHidden = new Set<string>();
    for (const el of rows) {
      known.add(flipKey(el));
      if (el.dataset.nextSession) nextHidden.add(el.dataset.nextSession);
    }
    const margin = Math.max(300, below - above);
    const bandTop = above - margin;
    const bandBottom = below + margin;
    const tops: FlipFirst['tops'] = new Map();
    const seenRows: FlipFirst['rows'] = new Map();
    const skip = (el: HTMLElement) => this.active.has(el) || inSkippedFold(el);
    const start = lowerBoundRow(rows, bandTop, skip);
    for (let i = start; i < rows.length; i++) {
      const el = rows[i]!;
      if (skip(el)) continue;
      const r = el.getBoundingClientRect();
      if (isHiddenRect(r)) continue;
      if (r.top > bandBottom) break;
      tops.set(flipKey(el), r.top);
      seenRows.set(flipKey(el), [el, r.top]);
    }
    // Always snapshot any rows currently mid-slide so a restarting animation resumes from its on-screen position.
    for (const el of this.active.keys()) {
      if (!box.contains(el) || inSkippedFold(el)) continue;
      const r = el.getBoundingClientRect();
      if (!isHiddenRect(r)) tops.set(flipKey(el), r.top);
    }
    return { tops, rows: seenRows, known, nextHidden, open: new Set(box.querySelectorAll('[data-fold][data-open]')) };
  }
  componentDidUpdate(_prev: unknown, _state: unknown, first: FlipFirst | null) {
    const box = this.box.current;
    if (!first || !box) return;
    // Deletion and selection of the next session arrive separately. A row still at its snapshot position
    // kept its target: let its slide (including a newly revealed row's fade) finish on the original clock.
    const retarget: HTMLElement[] = [];
    for (const el of this.active.keys()) {
      const was = first.tops.get(flipKey(el));
      if (was === undefined || !box.contains(el) || inSkippedFold(el, first.open)
        || Math.abs(el.getBoundingClientRect().top - was) > 0.5) retarget.push(el);
    }
    for (const el of retarget) {
      this.active.get(el)!.cancel();
      this.active.delete(el);
    }
    const { above, below } = viewportBand(box);
    if (below <= above) return;
    const rows = box.querySelectorAll<HTMLElement>(MOVING_ROWS);
    if (!rows.length) return;
    const seen = (top: number, height: number) => top + height > above && top < below;
    const skip = (el: HTMLElement) => this.active.has(el) || inSkippedFold(el, first.open);
    const slides: [HTMLElement, number][] = [];
    const entries: HTMLElement[] = [];
    const backfills: [HTMLElement, number][] = [];
    const swaps: [HTMLElement, HTMLElement][] = [];
    // The session row that left the DOM from this top, looked for only when a new row shows
    let gone: [number, HTMLElement][] | undefined;
    const left = (top: number) => {
      gone ??= [...first.rows].filter(([, [el]]) => !el.isConnected && el.dataset.session !== undefined).map(([, [el, was]]) => [was, el]);
      return gone.find(([was]) => Math.abs(was - top) <= 0.5)?.[1];
    };
    const start = lowerBoundRow(rows, above, skip);
    // Catch rows that were visible before commit and slid above the viewport, stopping on geometry rather than the first new row.
    for (let i = start - 1; i >= 0; i--) {
      const el = rows[i]!;
      if (skip(el)) continue;
      const r = el.getBoundingClientRect();
      if (isHiddenRect(r)) continue;
      const was = first.tops.get(flipKey(el));
      if (was !== undefined && seen(was, r.height)) {
        if (Math.abs(was - r.top) > 0.5) slides.push([el, was - r.top]);
        continue;
      }
      if (r.bottom < above - EDGE_SCAN_PX) break;
    }
    // Measure visible rows plus any rows pushed past the bottom edge that were previously visible.
    for (let i = start; i < rows.length; i++) {
      const el = rows[i]!;
      if (skip(el)) continue;
      const r = el.getBoundingClientRect();
      if (isHiddenRect(r)) continue;
      const key = flipKey(el);
      const was = first.tops.get(key);
      if (r.top >= below) {
        if (was !== undefined && seen(was, r.height)) {
          if (Math.abs(was - r.top) > 0.5) slides.push([el, was - r.top]);
          continue;
        }
        if (r.top >= below + EDGE_SCAN_PX) break;
        continue;
      }
      if (was !== undefined) {
        if (Math.abs(was - r.top) > 0.5 && (seen(r.top, r.height) || seen(was, r.height))) slides.push([el, was - r.top]);
        continue;
      }
      if (first.known.has(key)) continue;
      if (!seen(r.top, r.height)) continue;
      if (first.nextHidden.has(key)) {
        backfills.push([el, r.height]);
        continue;
      }
      const old = el.dataset.session === undefined ? undefined : left(r.top);
      if (old) swaps.push([el, old]);
      else entries.push(el);
    }
    const slide = (el: Element, dy: number) => {
      // On a page refill, WebKit can rasterize the SVG mark one device pixel higher on a translated
      // layer than at rest. Move the visible rows within their slots for this slide only.
      const frames = backfills.length
        ? [{ position: 'relative', top: `${dy}px` }, { position: 'relative', top: '0px' }]
        : [{ translate: `0 ${dy}px` }, { translate: '0 0' }];
      return el.animate(frames, { id: 'flip', duration: 260, easing: MOVE_EASE });
    };
    for (const [el, dy] of slides) this.track(el, slide(el, dy));
    for (const [el, dy] of backfills) {
      // The next hidden row rises one pitch with its neighbours. Clip its contents to the vacated slot
      // so they never paint over More (or the section after it when the last hidden row comes out).
      el.style.overflow = 'clip';
      const motions = Array.from(el.children, child => slide(child, dy).finished);
      void Promise.allSettled(motions).then(() => { el.style.removeProperty('overflow'); });
    }
    for (const el of entries) this.track(el, el.animate([{ opacity: 0, translate: '0 -4px' }, { opacity: 1, translate: '0 0' }], { id: 'flip', duration: 220, easing: MOVE_EASE }));
    for (const [el, old] of swaps) crossMarks(el, old);
  }
  render() { return <div ref={this.box} className="contents">{this.props.children}</div>; }
}
