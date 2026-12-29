import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { hasSessionLocator, isRoundLoaded, normalizeSessionLocator, turnIndicesOfRound, type SessionLocator } from '@acpira/shared/sessionLinks';
import type { Turn, ViewEarlier } from '@acpira/shared/transcript';
import type { SearchLocation } from '@acpira/shared/protocol';
import { collectTextMatches, rangeSource } from './chatMatches';
import { repaintClearedRange } from '../ui/selection';

export interface SessionLinkTarget {
  sessionId: string;
  seq: number;
  locator: SessionLocator;
  search?: SearchLocation;
  ordinal?: number;
}

/** Build a normalized jump target when `locator` names a turn or excerpt, else undefined */
export function makeSessionLinkTarget(sessionId: string, locator: SessionLocator | SearchLocation | undefined, nextSeq: () => number): SessionLinkTarget | undefined {
  if (!hasSessionLocator(locator)) return undefined;
  const target: SessionLinkTarget = { sessionId, seq: nextSeq(), locator: normalizeSessionLocator(locator) };
  if (locator && 'source' in locator && locator.text) target.search = locator;
  return target;
}

const LINK_HIGHLIGHT = 'acpira-link-target';
// Keep the jump highlight visible long enough to spot, then clear cleanly on timeout or user interaction
const HIGHLIGHT_MS = 2600;
const FADE_MS = 220;
// Safety cap on consecutive `loadEarlier` pulls when seeking an early turn in a very large transcript
const MAX_LOADS = 64;
// Cap how many exchanges / turn nodes a huge range (`?turn=1-500`) synchronously un-recycles or paints at once
const MAX_RANGE_EXCHANGES = 8;
const MAX_PAINT_FLOORS = 24;

const BLOCK_SELECTOR = 'p, div, li, blockquote, pre, tr, h1, h2, h3, h4, h5, h6, dt, dd, section, article, summary';
const SKIP_SELECTOR = '[data-turn-actions], [inert], [aria-hidden="true"], .sr-only, script, style, textarea, input';

interface CharAnchor {
  node: Text;
  start: number;
  end: number;
}

function collectNormalized(roots: readonly HTMLElement[]): { norm: string; map: CharAnchor[] } {
  let norm = '';
  const map: CharAnchor[] = [];
  let pendingSpace = false;
  let lastBlock: Element | null = null;

  for (const root of roots) {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        const parent = node.parentElement;
        if (!parent || parent.closest(SKIP_SELECTOR)) return NodeFilter.FILTER_REJECT;
        return NodeFilter.FILTER_ACCEPT;
      },
    });
    let current = walker.nextNode() as Text | null;
    while (current) {
      const parent = current.parentElement;
      const block = parent?.closest(BLOCK_SELECTOR) ?? root;
      if (lastBlock && block !== lastBlock && norm.length > 0) pendingSpace = true;
      lastBlock = block;
      const val = current.nodeValue ?? '';
      for (let i = 0; i < val.length; i++) {
        const ch = val[i]!;
        if (/\s/.test(ch)) {
          if (norm.length > 0) pendingSpace = true;
        } else {
          if (pendingSpace) {
            norm += ' ';
            map.push({ node: current, start: i, end: i });
            pendingSpace = false;
          }
          norm += ch;
          map.push({ node: current, start: i, end: i + 1 });
        }
      }
      current = walker.nextNode() as Text | null;
    }
    if (norm.length > 0) pendingSpace = true;
    lastBlock = null;
  }
  return { norm, map };
}

function findNormalizedIndex(haystack: string, needle: string, from: number): number {
  const exact = haystack.indexOf(needle, from);
  if (exact >= 0) return exact;
  const hayLower = haystack.toLowerCase();
  const needleLower = needle.toLowerCase();
  // Guard against rare Unicode case folds that change string length (e.g. Turkish dotted I)
  if (hayLower.length !== haystack.length || needleLower.length !== needle.length) return -1;
  return hayLower.indexOf(needleLower, from);
}

/** Match whitespace-collapsed excerpt text (`startText`, optionally spanning through `endText`) across adjacent DOM text nodes */
export function findExcerptRange(roots: readonly HTMLElement[], startText: string, endText?: string): Range | undefined {
  const startNeedle = startText.trim().replace(/\s+/g, ' ');
  if (!startNeedle || !roots.length) return undefined;
  const endNeedle = endText?.trim().replace(/\s+/g, ' ');
  const { norm, map } = collectNormalized(roots);
  if (!norm) return undefined;
  const startAt = findNormalizedIndex(norm, startNeedle, 0);
  if (startAt < 0) return undefined;
  let endExclusive = startAt + startNeedle.length;
  if (endNeedle) {
    const endAt = findNormalizedIndex(norm, endNeedle, endExclusive);
    if (endAt >= 0) endExclusive = endAt + endNeedle.length;
  }
  const first = map[startAt];
  const last = map[endExclusive - 1];
  if (!first || !last) return undefined;
  const range = document.createRange();
  range.setStart(first.node, first.start);
  range.setEnd(last.node, last.end);
  return range;
}

function clearContentSkip(thread: HTMLElement, el: Element | null | undefined) {
  for (let skipped = el?.closest<HTMLElement>('[data-seen]'); skipped && thread.contains(skipped); skipped = skipped.parentElement?.closest<HTMLElement>('[data-seen]')) {
    skipped.removeAttribute('data-seen');
  }
}

function scrollBehavior(): ScrollBehavior {
  return typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth';
}

// Clearance below `thread`'s top edge once an exchange's sticky prompt settles at the top of the viewport.
// Always uses the sticky prompt's box height + sticky top offset rather than its live `bottom` (which lies far below
// the viewport when jumping downward to an off-screen exchange).
function stickyClearance(thread: HTMLElement, viewTop: number, targetEl: Element | null | undefined): number {
  const sticky = targetEl?.closest('[data-exchange]')?.querySelector<HTMLElement>('[data-sticky-prompt]');
  if (!sticky || sticky.contains(targetEl ?? null) || targetEl?.contains(sticky)) return viewTop;
  const h = sticky.getBoundingClientRect().height;
  if (h <= 0) return viewTop;
  const stickyTop = Number.parseFloat(getComputedStyle(sticky).top) || 0;
  return viewTop + Math.max(0, stickyTop) + h;
}

// Bring a range inside a nested scrollport (long code block, thought body, long prompt) into view inside that scrollport
// before scrolling the outer thread, so the range is actually visible after landing.
function scrollNestedPorts(thread: HTMLElement, range: Range, startEl: Element | null) {
  for (let node = startEl; node && node !== thread; node = node.parentElement) {
    if (node.scrollHeight <= node.clientHeight + 1) continue;
    const oy = getComputedStyle(node).overflowY;
    if (oy !== 'auto' && oy !== 'scroll') continue;
    const port = node.getBoundingClientRect();
    const r = range.getBoundingClientRect();
    if (r.top < port.top || r.bottom > port.bottom) {
      node.scrollTop += r.top - port.top - Math.min(48, port.height / 3);
    }
  }
}

export function scrollRangeIntoView(thread: HTMLElement, range: Range, instant: boolean) {
  const startEl = range.startContainer instanceof Element ? range.startContainer : range.startContainer.parentElement;
  clearContentSkip(thread, startEl);
  scrollNestedPorts(thread, range, startEl);
  const rect = range.getBoundingClientRect();
  const view = thread.getBoundingClientRect();
  if (rect.height === 0 && rect.width === 0) return;
  const topClear = stickyClearance(thread, view.top, startEl);
  const avail = Math.max(0, view.bottom - topClear);
  const delta = rect.top - topClear - Math.min(72, avail / 3);
  if (Math.abs(delta) > 2) thread.scrollBy({ top: delta, behavior: instant ? 'auto' : scrollBehavior() });
}

function scrollElementIntoView(thread: HTMLElement, el: HTMLElement, instant: boolean) {
  clearContentSkip(thread, el);
  const rect = el.getBoundingClientRect();
  const view = thread.getBoundingClientRect();
  if (rect.height === 0 && rect.width === 0) return;
  const topClear = stickyClearance(thread, view.top, el);
  const avail = Math.max(0, view.bottom - topClear);
  const pad = Math.min(16, avail * 0.04);
  const delta = rect.top - topClear - pad;
  if (Math.abs(delta) > 2) thread.scrollBy({ top: delta, behavior: instant ? 'auto' : scrollBehavior() });
}

/** Collect mounted `[data-turn]` elements whose turn index is in `want` in one DOM pass */
function collectTurnElements(body: HTMLElement, want: ReadonlySet<number>): HTMLElement[] {
  const out: HTMLElement[] = [];
  if (!want.size) return out;
  for (const el of body.querySelectorAll<HTMLElement>('[data-turn]')) {
    const ti = Number(el.dataset.turn);
    if (want.has(ti)) out.push(el);
  }
  return out;
}

function exchangeIndexAt(starts: readonly number[], turn: number): number {
  let from = 0;
  let to = starts.length;
  while (from < to) {
    const mid = (from + to) >> 1;
    if (starts[mid]! <= turn) from = mid + 1;
    else to = mid;
  }
  return from - 1;
}

// Only open disclosures belonging to the requested message. Other exchanges and unrelated tool
// groups keep their state. A nested tool row may not exist until the outer process is open.
function openSearchFold(roots: HTMLElement[], turns: readonly Turn[], offset: number, search: SearchLocation): boolean {
  const text = search.text.toLowerCase();
  const contains = (s?: string) => s?.toLowerCase().replace(/\s+/g, ' ').includes(text);
  for (const root of roots) {
    const turn = turns[Number(root.dataset.turn) - offset];
    if (turn?.role !== 'agent') continue;
    const calls = turn.blocks.filter(b => b.type === 'tool_call' && (contains(b.target) || contains(b.mcpServer) || b.locations?.some(l => contains(l.path))));
    if (search.source === 'tool' ? !calls.length : !turn.blocks.some(b => b.type === 'text' && contains(b.markdown))) continue;
    const head = root.querySelector<HTMLElement>('[data-process-fold]:not([data-open]) [data-fold-head] button[aria-expanded="false"]');
    if (head) { head.click(); return true; }
    if (search.source !== 'tool') continue;
    for (const call of calls) {
      if (call.type !== 'tool_call') continue;
      const trigger = root.querySelector<HTMLElement>(`[data-calls~="${CSS.escape(call.id)}"] .action-details button[aria-expanded="false"]`);
      if (trigger) { trigger.click(); return true; }
    }
  }
  return false;
}

interface LinkJumpOptions {
  session?: string;
  target?: SessionLinkTarget;
  active?: boolean;
  turns: readonly Turn[];
  earlier?: ViewEarlier;
  catchingUp?: boolean;
  starts: readonly number[];
  windowStart: number;
  recycled: ReadonlyMap<number, number>;
  revealExchange: (k: number, endK?: number) => void;
  releaseFollow: () => void;
  onLoadEarlier?: (id: string) => boolean;
}

/** On-demand window loading, exchange mounting, scroll and temporary highlight for a session deep link */
export function useLinkJump(
  threadRef: RefObject<HTMLElement | null>,
  bodyRef: RefObject<HTMLElement | null>,
  opts: LinkJumpOptions,
): void {
  // Clearing a find selection must not replay the deep link that originally opened the session.
  const doneLink = useRef<number>(undefined);
  const doneSearch = useRef<number>(undefined);
  const doneSeq = opts.target?.search ? doneSearch : doneLink;
  const expandedStaticSeq = useRef<number>(undefined);
  const loads = useRef({ seq: -1, count: 0, opened: 0 });
  const clearHighlightRef = useRef<(() => void) | undefined>(undefined);
  const fadeTimersRef = useRef<Set<ReturnType<typeof setTimeout>>>(new Set());
  const [staticTick, setStaticTick] = useState(0);

  // Drop any active highlight on session switch or unmount
  useEffect(() => () => {
    clearHighlightRef.current?.();
    clearHighlightRef.current = undefined;
    for (const timer of fadeTimersRef.current) clearTimeout(timer);
    fadeTimersRef.current.clear();
  }, [opts.session]);

  const { session, target, active = true, turns, earlier, catchingUp, starts, windowStart, recycled, revealExchange, releaseFollow, onLoadEarlier } = opts;

  useLayoutEffect(() => {
    const thread = threadRef.current;
    const body = bodyRef.current;
    if (!thread || !body || !session || !target || target.sessionId !== session) return;
    if (doneSeq.current === target.seq) return;
    // Wait until the thread is actually visible (e.g. leaving Settings / overlay inspector) and caught up with the host
    if (!active || catchingUp || thread.clientHeight === 0) return;

    if (loads.current.seq !== target.seq) loads.current = { seq: target.seq, count: 0, opened: 0 };
    const { turn, to, text, end } = target.locator;

    const clearCurrent = () => {
      clearHighlightRef.current?.();
      clearHighlightRef.current = undefined;
      for (const timer of fadeTimersRef.current) clearTimeout(timer);
      fadeTimersRef.current.clear();
    };

    const armClear = (cleanup: () => void) => {
      let cleared = false;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const dispose = () => {
        if (cleared) return;
        cleared = true;
        clearTimeout(timer);
        document.removeEventListener('pointerdown', dispose, true);
        document.removeEventListener('keydown', onKey, true);
        cleanup();
        if (clearHighlightRef.current === dispose) clearHighlightRef.current = undefined;
      };
      const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') dispose(); };
      timer = setTimeout(dispose, HIGHLIGHT_MS);
      document.addEventListener('pointerdown', dispose, true);
      document.addEventListener('keydown', onKey, true);
      clearHighlightRef.current = dispose;
    };

    const paintExcerpt = (range: Range) => {
      // Clear any previous highlight BEFORE installing the new one so the old cleanup cannot delete the new entry
      clearCurrent();
      const registry = (globalThis.CSS as { highlights?: Map<string, unknown> } | undefined)?.highlights;
      const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => unknown }).Highlight;
      if (!registry || !Highlight) return;
      registry.set(LINK_HIGHLIGHT, new Highlight(range));
      armClear(() => {
        registry.delete(LINK_HIGHLIGHT);
        repaintClearedRange(document, range);
      });
    };

    const paintFloors = (els: HTMLElement[]) => {
      clearCurrent();
      if (!els.length) return;
      for (const el of els) {
        el.removeAttribute('data-link-fade');
        el.setAttribute('data-link-target', '');
      }
      armClear(() => {
        for (const el of els) {
          el.removeAttribute('data-link-target');
          el.setAttribute('data-link-fade', '');
        }
        const fadeTimer = setTimeout(() => {
          fadeTimersRef.current.delete(fadeTimer);
          for (const el of els) el.removeAttribute('data-link-fade');
        }, FADE_MS);
        fadeTimersRef.current.add(fadeTimer);
      });
    };

    // If an excerpt was not yet found inside sliced static Markdown (`data-static-more`), mount its hidden slices
    // once and re-run this effect after React commits them.
    const expandStaticMore = (roots: readonly HTMLElement[]): boolean => {
      if (expandedStaticSeq.current === target.seq) return false;
      const sliced: HTMLElement[] = [];
      for (const root of roots) {
        if (root.hasAttribute('data-static-more')) sliced.push(root);
        for (const node of root.querySelectorAll<HTMLElement>('[data-static-more]')) sliced.push(node);
      }
      if (!sliced.length) return false;
      expandedStaticSeq.current = target.seq;
      for (const node of sliced) node.dispatchEvent(new Event('acpira:mount-all'));
      queueMicrotask(() => setStaticTick(n => n + 1));
      return true;
    };

    if (turn !== undefined) {
      // Step 1: pull bounded earlier chunks on demand until the target turn (prompt + every block) is completely loaded.
      // Never fall through into index mapping while the target round is still unloaded (even if `onLoadEarlier` is
      // temporarily absent or the pull budget was exhausted).
      if (!isRoundLoaded(turn, turns, earlier)) {
        if (onLoadEarlier && loads.current.count < MAX_LOADS) {
          releaseFollow();
          if (onLoadEarlier(session)) loads.current.count += 1;
        }
        return;
      }
      // Step 2: map the 1-based round number to session-wide turn indices and batch-reveal the leading target exchanges
      const indices = turnIndicesOfRound(turn, turns, earlier, to);
      if (!indices.length) {
        doneSeq.current = target.seq;
        return;
      }
      const firstTi = indices[0]!;
      const k = exchangeIndexAt(starts, firstTi);
      if (k < 0) {
        doneSeq.current = target.seq;
        return;
      }
      const lastK = exchangeIndexAt(starts, indices[indices.length - 1]!);
      const revealEndK = Math.min(lastK, k + MAX_RANGE_EXCHANGES - 1);
      let needsReveal = k < windowStart;
      for (let e = k; e <= revealEndK && !needsReveal; e++) {
        if (recycled.has(starts[e]!)) needsReveal = true;
      }
      if (needsReveal) {
        releaseFollow();
        revealExchange(k, revealEndK);
        return;
      }
      // Step 3: DOM is mounted — collect all mounted target turn nodes in one pass so excerpt search covers the
      // entire round (even past 24 auto-continued turns), while capping floor painting to `MAX_PAINT_FLOORS`.
      const want = new Set(indices);
      const turnEls = collectTurnElements(body, want);
      const exchangeEl = body.querySelector<HTMLElement>(`[data-exchange-start="${starts[k]}"]`);
      if (text) {
        const searchRoots = turnEls.length ? turnEls : exchangeEl ? [exchangeEl] : [];
        const search = target.search;
        const matched = search
          ? searchRoots.flatMap(el => collectTextMatches(el, text)).filter(range => rangeSource(range) === search.source)[target.ordinal ?? 0]
          : findExcerptRange(searchRoots, text, end);
        if (matched) {
          doneSeq.current = target.seq;
          releaseFollow();
          // Search must move before a prepend can re-arm bottom follow. ChatFind owns its highlight.
          scrollRangeIntoView(thread, matched, !!search || windowStart > 0);
          if (!search) paintExcerpt(matched);
          return;
        }
        if (expandStaticMore(searchRoots)) return;
        if (search && loads.current.opened < 4 && openSearchFold(searchRoots, turns, earlier?.turns ?? 0, search)) {
          loads.current.opened++;
          releaseFollow();
          queueMicrotask(() => setStaticTick(n => n + 1));
          return;
        }
      }
      doneSeq.current = target.seq;
      releaseFollow();
      const anchor = firstTi === starts[k] && exchangeEl ? exchangeEl : (turnEls[0] ?? exchangeEl);
      if (anchor) scrollElementIntoView(thread, anchor, windowStart > 0);
      paintFloors(turnEls.slice(0, MAX_PAINT_FLOORS));
      return;
    }

    if (text) {
      const matched = findExcerptRange([body], text, end);
      if (matched) {
        doneSeq.current = target.seq;
        releaseFollow();
        scrollRangeIntoView(thread, matched, windowStart > 0);
        paintExcerpt(matched);
        return;
      }
      if (expandStaticMore([body])) return;
      doneSeq.current = target.seq;
    }
  }, [threadRef, bodyRef, session, target, active, turns, earlier, catchingUp, starts, windowStart, recycled, revealExchange, releaseFollow, onLoadEarlier, staticTick, doneSeq]);
}
