// Drag-time width freezing for off-screen transcript blocks and shared pane-resize lifecycle.
// On WebKit, `content-visibility: auto` is disabled on exchanges and process chunks to avoid blank frames
// during vertical scroll (exchangeSkip.ts, chat.css). Without off-screen isolation, every 1px splitter move
// re-lays and re-measures every mounted exchange, chunk, prose block and command prompt in the resizing panes.
// Freezing off-screen blocks at their current pixel width keeps visible content re-wrapping live while holding
// off-screen DOM intact (no blank flashes, no ResizeObserver churn on freeze/cancel, exact scroll anchor).
// On release at a new width, frozen blocks drain in frame-budgeted slices closest-to-viewport first so release
// never causes a single long frame, while IntersectionObserver unfreezes any approaching block before it enters view.

export interface ResizeFollow {
  rewrap: () => void;
  setDragStale: (stale: boolean) => void;
  reanchor?: () => void;
}

interface HiddenPreRecord {
  origVisibility: string;
  count: number;
}

interface FrozenEntry {
  el: HTMLElement;
  origWidth: string;
  origAlignSelf: string;
  origContain: string;
  hiddenPres: HTMLElement[];
  // Scroller clientWidth when this element was frozen; restoring at the same width is a zero-relayout no-op.
  scrollerWidth: number;
  dist: number;
  weight: number;
}

interface ScrollerFreezeState {
  scroller: HTMLElement;
  entries: Map<HTMLElement, FrozenEntry>;
  io: IntersectionObserver | null;
  drainFrame: number;
  lastFrameAt: number;
  skipNext: boolean;
}

export interface PaneResizeSession {
  finish: (widthChanged?: boolean) => void;
}

const GUARD_MIN_PX = 120;
const GUARD_RATIO = 0.15;
const APPROACH_MARGIN = '120px 0px';
// Chunks taller than this (e.g. a chunk holding many expanded tool cards) are frozen per direct row
// so widening or post-release drain never unfreezes 24 heavy cards in one frame.
const TALL_CHUNK_PX = 1500;
const FRAME_BUDGET_NORMAL = 6;
const FRAME_BUDGET_SLOW_MS = 13;
const FRAME_BUDGET_PAUSE_MS = 22;

let activeDrags = 0;
const endListeners = new Set<() => void>();
const drainEndListeners = new Set<() => void>();
const scrollerFollows = new WeakMap<HTMLElement, ResizeFollow>();
const hiddenPreRefs = new WeakMap<HTMLElement, HiddenPreRecord>();
const activeFreezes = new Map<HTMLElement, ScrollerFreezeState>();

function isWebKitEngine(): boolean {
  return typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports('-webkit-nbsp-mode', 'space');
}

export function isPaneResizing(): boolean {
  return activeDrags > 0;
}

export function isPaneDraining(): boolean {
  return activeDrags === 0 && activeFreezes.size > 0;
}

export function onPaneResizeEnd(listener: () => void): () => void {
  endListeners.add(listener);
  return () => { endListeners.delete(listener); };
}

export function onPaneDrainEnd(listener: () => void): () => void {
  drainEndListeners.add(listener);
  return () => { drainEndListeners.delete(listener); };
}

export function registerResizeScroller(scroller: HTMLElement, follow: ResizeFollow): () => void {
  scrollerFollows.set(scroller, follow);
  return () => {
    flushFrozenIn(scroller);
    if (scrollerFollows.get(scroller) === follow) scrollerFollows.delete(scroller);
  };
}

function collectRegisteredScrollers(elements: Iterable<Element>): HTMLElement[] {
  const seen = new Set<HTMLElement>();
  for (const el of elements) {
    const scroller = el.closest<HTMLElement>('[data-thread], [data-subagent-thread]');
    if (scroller && scrollerFollows.has(scroller)) seen.add(scroller);
  }
  return [...seen];
}

// Mark scrollers containing `elements` as re-wrapping before a deferred layout change commits.
export function notifyScrollerRewrap(elements: Iterable<Element>) {
  for (const scroller of collectRegisteredScrollers(elements)) {
    scrollerFollows.get(scroller)?.rewrap();
  }
}

// Synchronously compensate reading anchors before paint after a deep ResizeObserver (e.g. CommandPrompt)
// mutates height via flushSync: by the ResizeObserver depth rule, an ancestor body observer cannot fire again
// in the same frame, so explicit pre-paint re-anchoring prevents 1-frame vertical bounces.
export function reanchorScrollers(elements: Iterable<Element>) {
  for (const scroller of collectRegisteredScrollers(elements)) {
    scrollerFollows.get(scroller)?.reanchor?.();
  }
}

function hidePre(el: HTMLElement) {
  const rec = hiddenPreRefs.get(el);
  if (rec) {
    rec.count++;
    return;
  }
  hiddenPreRefs.set(el, { origVisibility: el.style.visibility, count: 1 });
  el.style.visibility = 'hidden';
}

function releasePre(el: HTMLElement) {
  const rec = hiddenPreRefs.get(el);
  if (!rec) return;
  rec.count--;
  if (rec.count <= 0) {
    hiddenPreRefs.delete(el);
    if (el.isConnected) el.style.visibility = rec.origVisibility;
  }
}

function releasePreList(list: readonly HTMLElement[]) {
  for (const pre of list) releasePre(pre);
}

function restoreEntry(state: ScrollerFreezeState, entry: FrozenEntry) {
  if (!state.entries.delete(entry.el)) return;
  state.io?.unobserve(entry.el);
  if (entry.el.isConnected) {
    entry.el.style.width = entry.origWidth;
    entry.el.style.alignSelf = entry.origAlignSelf;
    entry.el.style.contain = entry.origContain;
  }
  if (entry.hiddenPres.length) releasePreList(entry.hiddenPres);
}

function finalizeScroller(state: ScrollerFreezeState) {
  if (state.drainFrame) {
    cancelAnimationFrame(state.drainFrame);
    state.drainFrame = 0;
  }
  state.io?.disconnect();
  state.io = null;
  if (state.scroller.isConnected) state.scroller.removeAttribute('data-drag-frozen');
  scrollerFollows.get(state.scroller)?.setDragStale(false);
  activeFreezes.delete(state.scroller);
  if (activeDrags === 0 && activeFreezes.size === 0) {
    for (const listener of [...drainEndListeners]) listener();
  }
}

// Immediately unfreeze all blocks inside `root` (e.g. when ChatFind opens or a jump reveals an exchange).
export function flushFrozenIn(root: Element | null | undefined) {
  if (!activeFreezes.size) return;
  for (const state of [...activeFreezes.values()]) {
    if (root && root !== state.scroller && !root.contains(state.scroller) && !state.scroller.contains(root)) continue;
    const follow = scrollerFollows.get(state.scroller);
    if (state.entries.size) follow?.rewrap();
    for (const entry of [...state.entries.values()]) restoreEntry(state, entry);
    finalizeScroller(state);
  }
}

function ensureApproachObserver(state: ScrollerFreezeState) {
  if (state.io || typeof IntersectionObserver !== 'function') return;
  state.io = new IntersectionObserver(entries => {
    let restored = false;
    const follow = scrollerFollows.get(state.scroller);
    for (const ioEntry of entries) {
      if (!ioEntry.isIntersecting) continue;
      const frozen = state.entries.get(ioEntry.target as HTMLElement);
      if (!frozen) continue;
      if (!restored) {
        follow?.rewrap();
        restored = true;
      }
      restoreEntry(state, frozen);
    }
    if (restored && !state.entries.size) finalizeScroller(state);
  }, { root: state.scroller, rootMargin: APPROACH_MARGIN });
}

const SCROLLER_SEL = '[data-thread], [data-subagent-thread], [data-scm-scroll], [data-scm-graph], [data-session-list]';

function affectedScrollers(shell: HTMLElement | null, pane: HTMLElement): HTMLElement[] {
  const seen = new Set<HTMLElement>();
  const add = (el: HTMLElement | null) => { if (el) seen.add(el); };
  if (shell) {
    add(shell.querySelector<HTMLElement>('[data-sheet] [data-thread]'));
    for (const el of pane.querySelectorAll<HTMLElement>(SCROLLER_SEL)) add(el);
    // Files layout shares drags with squeezed peers, which can include a docked inspector.
    if (shell.getAttribute('data-layout') === 'files') {
      add(shell.querySelector<HTMLElement>('[data-subagent-thread]'));
    }
  } else {
    for (const el of pane.querySelectorAll<HTMLElement>(SCROLLER_SEL)) add(el);
  }
  return [...seen];
}

function distanceFromViewport(rect: DOMRect, view: DOMRect): number {
  if (rect.bottom < view.top) return view.top - rect.bottom;
  if (rect.top > view.bottom) return rect.top - view.bottom;
  return 0;
}

function activeSelectionRange(): Range | null {
  try {
    const sel = typeof window !== 'undefined' ? window.getSelection?.() : null;
    return sel && !sel.isCollapsed && sel.rangeCount > 0 ? sel.getRangeAt(0) : null;
  } catch {
    return null;
  }
}

function isProtected(el: HTMLElement, active: Element | null, selRange: Range | null): boolean {
  if (el.hasAttribute('data-sticky-prompt')) return true;
  if (active && active !== document.body && active !== document.documentElement && el.contains(active)) return true;
  if (selRange) {
    try {
      if (selRange.intersectsNode(el)) return true;
    } catch { /* detached or cross-document range */ }
  }
  return false;
}

function freezeScroller(scroller: HTMLElement): number {
  let state = activeFreezes.get(scroller);
  if (state?.drainFrame) {
    cancelAnimationFrame(state.drainFrame);
    state.drainFrame = 0;
    state.skipNext = false;
  }
  const sr = scroller.getBoundingClientRect();
  const scrollerWidth = scroller.clientWidth;
  if (sr.height < 1 || scrollerWidth < 1) return 0;

  const isScm = scroller.hasAttribute('data-scm-scroll') || scroller.hasAttribute('data-scm-graph');
  const isSessionList = scroller.hasAttribute('data-session-list');
  // Single-line fixed-height lists never wrap vertically on horizontal resize, so zero guard margin is safe.
  const pad = isScm || isSessionList ? 0 : Math.max(GUARD_MIN_PX, Math.round(sr.height * GUARD_RATIO));
  const top = sr.top - pad;
  const bottom = sr.bottom + pad;
  const active = typeof document !== 'undefined' ? document.activeElement : null;
  const selRange = activeSelectionRange();
  const existing = state?.entries;

  // Phase 1: batch all DOM geometry reads before writing any inline styles.
  const toFreeze: { el: HTMLElement; width: number; dist: number; weight: number }[] = [];
  const toUnfreeze: FrozenEntry[] = [];
  const keptExisting = new Set<HTMLElement>();
  // Ancestors of still-frozen descendants must never be frozen themselves on an overlapping drag
  // (prevents nested width locks and double-wrapping already-frozen rows).
  const frozenAncestors = new Set<HTMLElement>();
  const queued = new Set<HTMLElement>();

  if (existing?.size) {
    for (const entry of existing.values()) {
      if (!entry.el.isConnected) {
        toUnfreeze.push(entry);
        continue;
      }
      const er = entry.el.getBoundingClientRect();
      if (er.height <= 0 || er.width <= 0 || (er.bottom >= top && er.top <= bottom) || isProtected(entry.el, active, selRange)) {
        toUnfreeze.push(entry);
        continue;
      }
      entry.dist = distanceFromViewport(er, sr);
      keptExisting.add(entry.el);
      for (let cur = entry.el.parentElement; cur && cur !== scroller; cur = cur.parentElement) {
        if (frozenAncestors.has(cur)) break;
        frozenAncestors.add(cur);
      }
    }
  }

  const hasFrozenAncestor = (el: HTMLElement): boolean => {
    if (!keptExisting.size && !queued.size) return false;
    for (let cur: HTMLElement | null = el; cur && cur !== scroller; cur = cur.parentElement) {
      if (keptExisting.has(cur) || queued.has(cur)) return true;
    }
    return false;
  };

  const hasFrozenDescendant = (el: HTMLElement): boolean => frozenAncestors.has(el);

  const queue = (el: HTMLElement, rect: DOMRect, weight: number) => {
    if (hasFrozenAncestor(el) || hasFrozenDescendant(el) || isProtected(el, active, selRange)) return;
    queued.add(el);
    toFreeze.push({ el, width: rect.width, dist: distanceFromViewport(rect, sr), weight });
  };

  // SCM lists (fixed-height rows inside contain: strict scrollports): freeze off-screen mounted blocks,
  // and drill into partially-visible blocks so off-screen file rows and commit graph SVGs stay frozen too.
  if (isScm) {
    const blocks = scroller.querySelectorAll<HTMLElement>('.tree-block:not([data-pending])');
    if (blocks.length) {
      for (const blk of blocks) {
        if (hasFrozenAncestor(blk)) continue;
        const br = blk.getBoundingClientRect();
        if (br.height <= 0 || br.width <= 0) continue;
        if ((br.bottom < top || br.top > bottom) && !hasFrozenDescendant(blk)) {
          queue(blk, br, 2);
        } else if (br.top < top || br.bottom > bottom) {
          for (const raw of blk.children) {
            const row = raw as HTMLElement;
            if (hasFrozenAncestor(row) || hasFrozenDescendant(row) || row.hasAttribute('data-sticky')) continue;
            const rr = row.getBoundingClientRect();
            if (rr.height > 0 && rr.width > 0 && (rr.bottom < top || rr.top > bottom)) {
              queue(row, rr, 1);
            }
          }
        }
      }
    } else {
      for (const row of scroller.querySelectorAll<HTMLElement>('[role="tree"] > *')) {
        if (hasFrozenAncestor(row) || hasFrozenDescendant(row) || row.hasAttribute('data-sticky')) continue;
        const rr = row.getBoundingClientRect();
        if (rr.height > 0 && rr.width > 0 && (rr.bottom < top || rr.top > bottom)) {
          queue(row, rr, 1);
        }
      }
    }
  } else if (isSessionList) {
    for (const item of scroller.querySelectorAll<HTMLElement>('[data-session]')) {
      if (hasFrozenAncestor(item) || hasFrozenDescendant(item)) continue;
      const ir = item.getBoundingClientRect();
      if (ir.height > 0 && ir.width > 0 && (ir.bottom < top || ir.top > bottom)) {
        queue(item, ir, 1);
      }
    }
  } else for (const ex of scroller.querySelectorAll<HTMLElement>('[data-exchange]:not([data-recycled])')) {
    if (hasFrozenAncestor(ex)) continue;
    const er = ex.getBoundingClientRect();
    if (er.height <= 0 || er.width <= 0) continue;
    if ((er.bottom < top || er.top > bottom) && !hasFrozenDescendant(ex)) {
      queue(ex, er, 8);
      continue;
    }
    // Exchange overlaps the guard band (or already has individually-frozen descendants): drill into chunks and prose.
    const frozenChunks = new Set<HTMLElement>();
    for (const ch of ex.querySelectorAll<HTMLElement>('.process-content[data-chunk]')) {
      if (hasFrozenAncestor(ch)) { frozenChunks.add(ch); continue; }
      const cr = ch.getBoundingClientRect();
      if (cr.height <= 0 || cr.width <= 0) continue;
      if ((cr.bottom < top || cr.top > bottom) && cr.height <= TALL_CHUNK_PX && !hasFrozenDescendant(ch)) {
        queue(ch, cr, 6);
        frozenChunks.add(ch);
        continue;
      }
      // Tall or overlapping chunk (e.g. expanded tool cards): freeze off-screen direct row items individually
      // so widening into a chunk or draining after release never unfreezes dozens of heavy cards in one frame.
      if (cr.top < top || cr.bottom > bottom) {
        for (const raw of ch.children) {
          const child = raw as HTMLElement;
          const targets = child.hasAttribute('data-calls') && child.classList.contains('contents')
            ? [...child.children] as HTMLElement[]
            : [child];
          for (const target of targets) {
            if (hasFrozenAncestor(target) || hasFrozenDescendant(target)) continue;
            const tr = target.getBoundingClientRect();
            if (tr.height > 0 && tr.width > 0 && (tr.bottom < top || tr.top > bottom)) {
              const weight = target.hasAttribute('data-open') ? 3 : 1;
              queue(target, tr, weight);
            }
          }
        }
        if (cr.bottom < top || cr.top > bottom) frozenChunks.add(ch);
      }
    }
    for (const prose of ex.querySelectorAll<HTMLElement>('.acp-prose')) {
      const parentChunk = prose.closest<HTMLElement>('.process-content[data-chunk]');
      if (parentChunk && frozenChunks.has(parentChunk)) continue;
      if (hasFrozenAncestor(prose)) continue;
      const pr = prose.getBoundingClientRect();
      if (pr.height <= 0 || pr.width <= 0) continue;
      if ((pr.bottom < top || pr.top > bottom) && !hasFrozenDescendant(prose)) {
        queue(prose, pr, 4);
        continue;
      }
      // Tall visible prose (e.g. a long Inspector review): freeze off-screen top-level block children only,
      // keeping lists, tables, blockquotes and code fences intact as atomic units.
      if (pr.top < top || pr.bottom > bottom) {
        const first = prose.firstElementChild as HTMLElement | null;
        const container = prose.children.length === 1 && first && first.children.length > 3 ? first : prose;
        for (const raw of container.children) {
          const child = raw as HTMLElement;
          if (hasFrozenAncestor(child) || hasFrozenDescendant(child)) continue;
          const cr = child.getBoundingClientRect();
          if (cr.height > 0 && cr.width > 0 && (cr.bottom < top || cr.top > bottom)) {
            queue(child, cr, 1);
          }
        }
      }
    }
  }

  // Phase 2: batch all inline writes (unfreeze entries that scrolled back into view, then freeze new ones).
  if (state && toUnfreeze.length) {
    scrollerFollows.get(scroller)?.rewrap();
    for (const entry of toUnfreeze) restoreEntry(state, entry);
  }

  if (!toFreeze.length) {
    if (state && !state.entries.size) finalizeScroller(state);
    return scrollerWidth;
  }

  if (!state) {
    state = { scroller, entries: new Map(), io: null, drainFrame: 0, lastFrameAt: 0, skipNext: false };
    activeFreezes.set(scroller, state);
  }
  ensureApproachObserver(state);
  scroller.setAttribute('data-drag-frozen', '');
  scrollerFollows.get(scroller)?.setDragStale(true);

  // Also hide scrollable <pre> descendants inside off-screen transcript blocks so WebKit skips updating
  // their overflow scrollbars and RenderLayers on every drag pixel (zero layout shift; ref-counted per <pre>).
  for (const item of toFreeze) {
    const hiddenPres: HTMLElement[] = [];
    if (!isScm && !isSessionList) {
      for (const pre of item.el.querySelectorAll<HTMLElement>('pre')) {
        hidePre(pre);
        hiddenPres.push(pre);
      }
    }
    const entry: FrozenEntry = {
      el: item.el,
      origWidth: item.el.style.width,
      origAlignSelf: item.el.style.alignSelf,
      origContain: item.el.style.contain,
      hiddenPres,
      scrollerWidth,
      dist: item.dist,
      weight: item.weight,
    };
    state.entries.set(item.el, entry);
    item.el.style.width = `${item.width}px`;
    item.el.style.alignSelf = 'flex-start';
    item.el.style.contain = 'layout style';
    state.io?.observe(item.el);
  }
  return scrollerWidth;
}

function drainScroller(state: ScrollerFreezeState, currentWidth: number) {
  if (!state.entries.size || !state.scroller.isConnected) {
    finalizeScroller(state);
    return;
  }
  // Elements whose scroller returned to their frozen width need zero relayout: release widths and <pre>
  // visibility immediately so an instant post-cancel scroll or jump never sees blank output.
  const stale: FrozenEntry[] = [];
  for (const entry of [...state.entries.values()]) {
    if (!entry.el.isConnected || (!Number.isNaN(currentWidth) && Math.abs(entry.scrollerWidth - currentWidth) < 0.5)) {
      restoreEntry(state, entry);
    } else {
      stale.push(entry);
    }
  }
  if (!stale.length) {
    finalizeScroller(state);
    return;
  }
  if (typeof requestAnimationFrame !== 'function') {
    scrollerFollows.get(state.scroller)?.rewrap();
    for (const entry of stale) restoreEntry(state, entry);
    finalizeScroller(state);
    return;
  }
  // Nearest blocks unfreeze first so any immediate post-release scroll hits already-settled layout.
  stale.sort((a, b) => a.dist - b.dist);
  let cursor = 0;
  state.lastFrameAt = performance.now();
  state.skipNext = false;

  const step = () => {
    state.drainFrame = 0;
    if (activeDrags > 0) return;
    const now = performance.now();
    const prevFrameMs = now - state.lastFrameAt;
    state.lastFrameAt = now;
    if (state.skipNext) {
      state.skipNext = false;
      state.drainFrame = requestAnimationFrame(step);
      return;
    }
    const follow = scrollerFollows.get(state.scroller);
    const budget = prevFrameMs > FRAME_BUDGET_SLOW_MS ? 1 : FRAME_BUDGET_NORMAL;
    let spent = 0;
    let restored = 0;
    while (cursor < stale.length) {
      const entry = stale[cursor++]!;
      if (!state.entries.has(entry.el)) continue;
      if (restored === 0) follow?.rewrap();
      restoreEntry(state, entry);
      restored++;
      spent += entry.weight;
      if (spent >= budget) break;
    }
    if (!state.entries.size || cursor >= stale.length) {
      // Any remaining entries were already removed by IO or detached.
      for (const entry of [...state.entries.values()]) restoreEntry(state, entry);
      if (restored > 0) {
        // Keep data-drag-frozen and dragStale through the layout/ResizeObserver turn of the last unfreeze batch.
        state.drainFrame = requestAnimationFrame(() => {
          state.drainFrame = 0;
          if (activeDrags === 0 && !state.entries.size) finalizeScroller(state);
        });
      } else {
        finalizeScroller(state);
      }
      return;
    }
    if (prevFrameMs > FRAME_BUDGET_PAUSE_MS) state.skipNext = true;
    state.drainFrame = requestAnimationFrame(step);
  };
  state.drainFrame = requestAnimationFrame(step);
}

export function beginPaneResize(
  shell: HTMLElement | null,
  pane: HTMLElement,
  options?: { forceFreeze?: boolean },
): PaneResizeSession {
  activeDrags++;
  const shouldFreeze = options?.forceFreeze ?? isWebKitEngine();
  const scrollers = shouldFreeze ? affectedScrollers(shell, pane) : [];
  const startWidths = new Map<HTMLElement, number>();
  for (const scroller of scrollers) {
    const w = freezeScroller(scroller);
    if (w > 0) startWidths.set(scroller, w);
  }

  let finished = false;
  return {
    finish(widthChanged?: boolean) {
      if (finished) return;
      finished = true;
      activeDrags = Math.max(0, activeDrags - 1);
      if (activeDrags === 0) {
        const hadFreezes = activeFreezes.size > 0;
        for (const listener of [...endListeners]) listener();
        if (activeDrags > 0) return;
        const states = [...activeFreezes.values()];
        // Avoid forcing synchronous layout reads right after InspectorSplitter restores pane widths on cancel:
        // - true: every entry is stale and drains in budgeted rAF slices
        // - false: affected scrollers returned to their pointerdown startWidth (older overlapping entries stay stale)
        // - undefined: batch-read all clientWidths once before mutating any scroller
        let measured: Map<HTMLElement, number> | undefined;
        if (widthChanged === undefined && states.length) {
          measured = new Map();
          for (const state of states) {
            if (state.scroller.isConnected) measured.set(state.scroller, state.scroller.clientWidth);
          }
        }
        for (const state of states) {
          const currentWidth = widthChanged === true
            ? NaN
            : widthChanged === false
              ? (startWidths.get(state.scroller) ?? NaN)
              : (measured?.get(state.scroller) ?? NaN);
          drainScroller(state, currentWidth);
        }
        if (!hadFreezes && activeDrags === 0 && activeFreezes.size === 0) {
          for (const listener of [...drainEndListeners]) listener();
        }
      }
    },
  };
}
