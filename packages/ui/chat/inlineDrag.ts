// Page-local drag state for moving references between the top attachment tray and inline composer text.
// Kept in module state (like pageDrag.ts / heldSession.ts) because WKWebView hides custom DataTransfer types mid-drag.

import { useSyncExternalStore } from 'react';
import type { Draft } from '@acpira/shared/transcript';

export const REF_DRAG_MIME = 'application/x-acpira-ref';

export type ActiveRefDrag =
  | { from: 'tray'; index: number; draft: Draft }
  | { from: 'traySkill'; index: number; name: string }
  | { from: 'inline'; span: { start: number; end: number; token: string }; draft?: Draft }
  | { from: 'inlineSkill'; span: { start: number; end: number; token: string }; name: string };

let active: ActiveRefDrag | undefined;
const listeners = new Set<() => void>();
const notify = () => { for (const l of listeners) l(); };

// Failsafe: clear drag state if dragend never reached the source element
if (typeof addEventListener === 'function') {
  const clear = () => { if (active) { active = undefined; notify(); } };
  addEventListener('dragend', clear, true);
  addEventListener('pointerdown', clear, true);
}

export function startTrayDrag(index: number, draft: Draft) {
  active = { from: 'tray', index, draft };
  notify();
}

export function startTraySkillDrag(index: number, name: string) {
  active = { from: 'traySkill', index, name };
  notify();
}

export function startInlineDrag(span: { start: number; end: number; token: string }, draft?: Draft) {
  active = { from: 'inline', span, draft };
  notify();
}

export function startInlineSkillDrag(span: { start: number; end: number; token: string }, name: string) {
  active = { from: 'inlineSkill', span, name };
  notify();
}

export function endRefDrag() {
  if (!active) return;
  active = undefined;
  notify();
}

export function getActiveRefDrag(): ActiveRefDrag | undefined {
  return active;
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => { listeners.delete(l); };
};

export function useActiveRefDrag(): ActiveRefDrag | undefined {
  return useSyncExternalStore(subscribe, getActiveRefDrag, getActiveRefDrag);
}

// Paint a visible, theme-matched drag preview under the mouse when dragging an inline pill out of the transparent
// hit overlay (without this, WebKit snapshots the transparent hit span as an invisible drag ghost).
// Placed briefly at the pill's own viewport rect so WebKit always captures it inside the viewport with zero flash.
export function setInlineDragPreview(
  e: { clientX: number; clientY: number; dataTransfer: DataTransfer },
  opts: {
    anchor: HTMLElement;
    label: string;
    kind: 'reference' | 'command';
    img?: HTMLImageElement | null;
  },
) {
  const { anchor, label, kind, img } = opts;
  const doc = anchor.ownerDocument;
  if (!doc?.body || typeof e.dataTransfer.setDragImage !== 'function') return;
  const rect = anchor.getBoundingClientRect();
  const cs = getComputedStyle(anchor);
  const bg = cs.getPropertyValue('--bg-1').trim() || '#1e1e1e';
  const accent = cs.getPropertyValue(kind === 'command' ? '--command' : '--reference').trim() || '#56d3b4';
  const line = cs.getPropertyValue('--line-strong').trim() || accent;

  let ghost: HTMLElement;
  let w: number;
  let h: number;

  if (img && img.complete && img.naturalWidth > 0 && img.naturalHeight > 0) {
    // Draw the already-decoded inline image synchronously onto a HiDPI canvas so WebKit never snapshots a blank <img>
    w = Math.max(32, Math.round(rect.width));
    h = Math.max(20, Math.round(rect.height));
    const dpr = Math.min(window.devicePixelRatio || 1, 3);
    const canvas = doc.createElement('canvas');
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    canvas.style.position = 'fixed';
    canvas.style.left = `${rect.left}px`;
    canvas.style.top = `${rect.top}px`;
    canvas.style.width = `${w}px`;
    canvas.style.height = `${h}px`;
    canvas.style.pointerEvents = 'none';
    canvas.style.zIndex = '2147483647';
    const ctx = canvas.getContext('2d');
    if (ctx) {
      ctx.scale(dpr, dpr);
      const r = 4;
      ctx.beginPath();
      if (typeof ctx.roundRect === 'function') {
        ctx.roundRect(0.5, 0.5, w - 1, h - 1, r);
      } else {
        ctx.rect(0.5, 0.5, w - 1, h - 1);
      }
      ctx.save();
      ctx.clip();
      const scale = Math.max(w / img.naturalWidth, h / img.naturalHeight);
      const dw = img.naturalWidth * scale;
      const dh = img.naturalHeight * scale;
      ctx.drawImage(img, (w - dw) / 2, (h - dh) / 2, dw, dh);
      ctx.restore();
      ctx.strokeStyle = accent || line;
      ctx.lineWidth = 1;
      ctx.stroke();
    }
    ghost = canvas;
  } else {
    const pill = doc.createElement('span');
    pill.textContent = label;
    pill.style.position = 'fixed';
    pill.style.left = `${rect.left}px`;
    pill.style.top = `${rect.top}px`;
    pill.style.pointerEvents = 'none';
    pill.style.zIndex = '2147483647';
    pill.style.display = 'inline-flex';
    pill.style.alignItems = 'center';
    pill.style.padding = '2px 6px';
    pill.style.borderRadius = cs.getPropertyValue('--r-sm').trim() || '6px';
    pill.style.fontFamily = cs.fontFamily;
    pill.style.fontSize = cs.fontSize;
    pill.style.fontWeight = '500';
    pill.style.lineHeight = cs.lineHeight;
    pill.style.whiteSpace = 'nowrap';
    pill.style.color = accent;
    pill.style.background = `color-mix(in srgb, ${accent} 18%, ${bg})`;
    pill.style.boxShadow = `inset 0 0 0 1px color-mix(in srgb, ${accent} 45%, transparent)`;
    ghost = pill;
    w = 0;
    h = 0;
  }

  doc.body.appendChild(ghost);
  const gRect = w && h ? { width: w, height: h } : ghost.getBoundingClientRect();
  const hx = Math.max(0, Math.min(gRect.width, Math.round(e.clientX - rect.left)));
  const hy = Math.max(0, Math.min(gRect.height, Math.round(e.clientY - rect.top)));
  try {
    e.dataTransfer.setDragImage(ghost, hx, hy);
  } catch {
    // Ignore hosts that disallow custom drag images
  }
  requestAnimationFrame(() => ghost.remove());
}

export interface DropCaret {
  offset: number;
  left: number;
  top: number;
  height: number;
}

export interface DropSpan {
  start: number;
  end: number;
}

interface TextRun {
  node: Text;
  start: number;
  end: number;
}

interface SlotInfo {
  start: number;
  end: number;
  ch: string;
  rect: DOMRect;
}

const isHighSurrogate = (code: number) => code >= 0xd800 && code <= 0xdbff;
const isLowSurrogate = (code: number) => code >= 0xdc00 && code <= 0xdfff;

// WebKit prepends a 0-width ghost rect on the preceding line for the first character after a wrap or newline;
// scanning from the end picks the character's actual painted box (or the last non-empty line box for `\n` / `\u200b`).
function pickCharRect(rects: DOMRectList): DOMRect | null {
  let fallback: DOMRect | null = null;
  for (let i = rects.length - 1; i >= 0; i--) {
    const r = rects[i]!;
    if (r.height > 0) {
      if (r.width > 0) return r;
      if (!fallback) fallback = r;
    }
  }
  return fallback;
}

function sameVisualLine(a: DOMRect, b: DOMRect): boolean {
  const overlap = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
  return overlap > Math.min(a.height, b.height) * 0.25;
}

// Compute the character offset in `text` and visual caret rect inside `mirror` corresponding to viewport coordinates `(x, y)`.
// Measures `mirror`'s text nodes directly via DOM Range geometry (rather than `caretPositionFromPoint` / `caretRangeFromPoint`),
// so the overlying `<textarea>`, hit layer, hover popovers, and `visibility: hidden` never occlude drop placement.
export function dropCaretFromPoint(
  mirror: HTMLElement,
  x: number,
  y: number,
  textLength: number,
  atomicSpans?: readonly DropSpan[],
): DropCaret {
  const hostRect = mirror.getBoundingClientRect();
  const cs = getComputedStyle(mirror);
  const padLeft = parseFloat(cs.paddingLeft) || 0;
  const padTop = parseFloat(cs.paddingTop) || 0;
  const lineH = parseFloat(cs.lineHeight) || 18;

  if (textLength <= 0) {
    return { offset: 0, left: padLeft, top: padTop, height: lineH };
  }

  // Collect text runs covering [0, textLength), plus any trailing `\u200b` sentinel rendered after a trailing `\n`
  const runs: TextRun[] = [];
  let sentinel: { node: Text; offset: number } | null = null;
  const walker = mirror.ownerDocument.createTreeWalker(mirror, NodeFilter.SHOW_TEXT);
  let cur: Node | null;
  let pos = 0;
  while ((cur = walker.nextNode())) {
    const textNode = cur as Text;
    const len = textNode.data.length;
    if (pos < textLength) {
      const take = Math.min(len, textLength - pos);
      if (take > 0) {
        runs.push({ node: textNode, start: pos, end: pos + take });
        pos += take;
      }
      if (pos === textLength && take < len && textNode.data[take] === '\u200b') {
        sentinel = { node: textNode, offset: take };
      }
    } else if (!sentinel && textNode.data.startsWith('\u200b')) {
      sentinel = { node: textNode, offset: 0 };
    }
  }

  const coveredLen = runs.length ? runs[runs.length - 1]!.end : 0;
  if (coveredLen === 0) {
    return { offset: 0, left: padLeft, top: padTop, height: lineH };
  }

  const findRun = (p: number): TextRun | undefined => {
    let lo = 0;
    let hi = runs.length - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const run = runs[mid]!;
      if (p < run.start) hi = mid - 1;
      else if (p >= run.end) lo = mid + 1;
      else return run;
    }
    return undefined;
  };

  const alignStart = (p: number): number => {
    if (p >= coveredLen) return sentinel ? coveredLen : alignStart(coveredLen - 1);
    if (p <= 0) return 0;
    const run = findRun(p);
    if (!run) return p;
    const local = p - run.start;
    if (local > 0 && isLowSurrogate(run.node.data.charCodeAt(local)) && isHighSurrogate(run.node.data.charCodeAt(local - 1))) {
      return p - 1;
    }
    return p;
  };

  const charEnd = (start: number): number => {
    if (start >= coveredLen) return coveredLen;
    const run = findRun(start);
    if (!run) return Math.min(coveredLen, start + 1);
    const local = start - run.start;
    const code = run.node.data.charCodeAt(local);
    if (isHighSurrogate(code) && local + 1 < run.end - run.start && isLowSurrogate(run.node.data.charCodeAt(local + 1))) {
      return start + 2;
    }
    return start + 1;
  };

  const prevStart = (p: number) => (p <= 0 ? 0 : alignStart(p - 1));
  const maxSlot = sentinel ? coveredLen : alignStart(coveredLen - 1);
  const range = mirror.ownerDocument.createRange();

  const measureSlot = (rawPos: number): SlotInfo | null => {
    const start = alignStart(rawPos);
    if (start === coveredLen) {
      if (!sentinel) return null;
      range.setStart(sentinel.node, sentinel.offset);
      range.setEnd(sentinel.node, sentinel.offset + 1);
      const rect = pickCharRect(range.getClientRects());
      return rect ? { start: coveredLen, end: coveredLen, ch: '', rect } : null;
    }
    const run = findRun(start);
    if (!run) return null;
    const end = charEnd(start);
    const local = start - run.start;
    range.setStart(run.node, local);
    range.setEnd(run.node, local + (end - start));
    const rect = pickCharRect(range.getClientRects());
    return rect ? { start, end, ch: run.node.data.slice(local, local + (end - start)), rect } : null;
  };

  const measureNear = (target: number, lo: number, hi: number): SlotInfo | null => {
    const direct = measureSlot(target);
    if (direct) return direct;
    let r = target < hi ? charEnd(target) : hi + 1;
    let l = target > lo ? prevStart(target) : -1;
    while (r <= hi || l >= lo) {
      if (r <= hi) {
        const hit = measureSlot(r);
        if (hit) return hit;
        r = r < hi ? charEnd(r) : hi + 1;
      }
      if (l >= lo) {
        const hit = measureSlot(l);
        if (hit) return hit;
        l = l > lo ? prevStart(l) : -1;
      }
    }
    return null;
  };

  const first = measureNear(0, 0, maxSlot);
  const last = measureNear(maxSlot, 0, maxSlot);
  if (!first || !last) {
    // Non-layout environment (e.g. unmocked test DOM): fall back cleanly
    const offset = y <= hostRect.top + padTop + lineH / 2 && x <= hostRect.left + padLeft + 8 ? 0 : textLength;
    return { offset, left: Math.max(padLeft, Math.min(x - hostRect.left, hostRect.width - 4)), top: padTop, height: lineH };
  }

  const makeCaret = (offset: number, vx: number, rect: DOMRect): DropCaret => ({
    offset: Math.max(0, Math.min(offset, textLength)),
    left: Math.max(0, Math.min(vx - hostRect.left, Math.max(0, hostRect.width - 2))),
    top: rect.top - hostRect.top,
    height: rect.height || lineH,
  });

  // Clearly below the last rendered line: drop at the end of text
  if (y > last.rect.bottom + lineH * 0.5) {
    const endX = last.ch === '\n' || last.ch === '' ? last.rect.left : last.rect.right;
    return makeCaret(textLength, endX, last.rect);
  }

  // 1. Locate a slot on the visual line matching `y`
  let pivot: SlotInfo;
  if (y <= first.rect.bottom || first.start === last.start || sameVisualLine(first.rect, last.rect)) {
    pivot = first;
  } else if (y >= last.rect.top) {
    pivot = last;
  } else {
    let loSlot = first;
    let hiSlot = last;
    while (charEnd(loSlot.start) < hiSlot.start) {
      const mid = alignStart((loSlot.start + hiSlot.start) >> 1);
      const probe = mid <= loSlot.start ? charEnd(loSlot.start) : mid;
      if (probe >= hiSlot.start) break;
      const m = measureNear(probe, charEnd(loSlot.start), prevStart(hiSlot.start));
      if (!m) break;
      if (m.rect.bottom <= y) loSlot = m;
      else hiSlot = m;
    }
    pivot = y >= hiSlot.rect.top || hiSlot.rect.top - y < y - loSlot.rect.bottom ? hiSlot : loSlot;
  }

  // 2. Find the horizontal bounds [lineStart, lineEnd] of `pivot`'s visual line
  let lineStart = first;
  if (!sameVisualLine(first.rect, pivot.rect)) {
    let inLine = pivot;
    let outLine = first;
    let step = 1;
    while (inLine.start > first.start) {
      const candidate = Math.max(first.start, inLine.start - step);
      const m = measureNear(candidate, first.start, prevStart(inLine.start));
      if (!m) break;
      if (sameVisualLine(m.rect, pivot.rect)) {
        inLine = m;
        step *= 2;
      } else {
        outLine = m;
        break;
      }
    }
    while (charEnd(outLine.start) < inLine.start) {
      const mid = alignStart((outLine.start + inLine.start) >> 1);
      const probe = mid <= outLine.start ? charEnd(outLine.start) : mid;
      if (probe >= inLine.start) break;
      const m = measureNear(probe, charEnd(outLine.start), prevStart(inLine.start));
      if (!m) break;
      if (sameVisualLine(m.rect, pivot.rect)) inLine = m;
      else outLine = m;
    }
    lineStart = inLine;
  }

  let lineEnd = last;
  if (!sameVisualLine(last.rect, pivot.rect)) {
    let inLine = pivot;
    let outLine = last;
    let step = 1;
    while (inLine.start < last.start) {
      const candidate = Math.min(last.start, inLine.start + step);
      const m = measureNear(candidate, charEnd(inLine.start), last.start);
      if (!m) break;
      if (sameVisualLine(m.rect, pivot.rect)) {
        inLine = m;
        step *= 2;
      } else {
        outLine = m;
        break;
      }
    }
    while (charEnd(inLine.start) < outLine.start) {
      const mid = alignStart((inLine.start + outLine.start) >> 1);
      const probe = mid <= inLine.start ? charEnd(inLine.start) : mid;
      if (probe >= outLine.start) break;
      const m = measureNear(probe, charEnd(inLine.start), prevStart(outLine.start));
      if (!m) break;
      if (sameVisualLine(m.rect, pivot.rect)) inLine = m;
      else outLine = m;
    }
    lineEnd = inLine;
  }

  // Empty trailing line (sentinel) or empty middle line (`\n` alone on its visual line)
  if (lineStart.start === coveredLen || (lineStart.start === lineEnd.start && lineStart.ch === '\n')) {
    return makeCaret(lineStart.start, lineStart.rect.left, lineStart.rect);
  }

  // Exclude a line-terminating `\n`: hovering past the last visible char lands before `\n` (not on the next line)
  const visEnd = lineEnd.ch === '\n'
    ? (measureNear(prevStart(lineEnd.start), lineStart.start, prevStart(lineEnd.start)) ?? lineStart)
    : lineEnd;

  // 3. Locate the exact glyph boundary matching `x` on [lineStart, visEnd]
  let rawCaret: DropCaret;
  if (lineStart.rect.left > visEnd.rect.left) {
    // RTL / bidi line: scan this single visual line to pick the closest glyph edge
    let bestOffset = lineStart.start;
    let bestX = lineStart.rect.left;
    let bestRect = lineStart.rect;
    let bestDist = Math.abs(x - bestX);
    for (let p = lineStart.start; p <= visEnd.start; ) {
      const s = measureSlot(p);
      if (s) {
        const dL = Math.abs(x - s.rect.left);
        if (dL < bestDist) { bestDist = dL; bestOffset = s.start; bestX = s.rect.left; bestRect = s.rect; }
        const dR = Math.abs(x - s.rect.right);
        if (dR < bestDist) { bestDist = dR; bestOffset = s.end; bestX = s.rect.right; bestRect = s.rect; }
        p = s.end;
      } else {
        p = charEnd(p);
      }
      if (p <= lineStart.start || p > visEnd.start) break;
    }
    rawCaret = makeCaret(bestOffset, bestX, bestRect);
  } else if (x <= lineStart.rect.left) {
    rawCaret = makeCaret(lineStart.start, lineStart.rect.left, lineStart.rect);
  } else if (x >= visEnd.rect.right) {
    rawCaret = makeCaret(visEnd.end, visEnd.rect.right, visEnd.rect);
  } else {
    let loSlot = lineStart;
    let hiSlot = visEnd;
    while (charEnd(loSlot.start) < hiSlot.start) {
      const mid = alignStart((loSlot.start + hiSlot.start) >> 1);
      const probe = mid <= loSlot.start ? charEnd(loSlot.start) : mid;
      if (probe >= hiSlot.start) break;
      const m = measureNear(probe, charEnd(loSlot.start), prevStart(hiSlot.start));
      if (!m) break;
      if (m.rect.right <= x) loSlot = m;
      else hiSlot = m;
    }
    const hit = x <= loSlot.rect.right ? loSlot : hiSlot;
    const before = x < (hit.rect.left + hit.rect.right) / 2;
    rawCaret = makeCaret(before ? hit.start : hit.end, before ? hit.rect.left : hit.rect.right, hit.rect);
  }

  // 4. Keep drops strictly outside atomic pills so dropping onto an existing pill snaps cleanly to its left/right edge
  if (atomicSpans?.length) {
    const inside = atomicSpans.find(s => rawCaret.offset > s.start && rawCaret.offset < s.end);
    if (inside) {
      const spanLast = prevStart(inside.end);
      const startSlot = measureNear(inside.start, inside.start, spanLast);
      const endSlot = measureNear(spanLast, inside.start, spanLast);
      let snapLeft = rawCaret.offset - inside.start < inside.end - rawCaret.offset;
      if (startSlot && endSlot && sameVisualLine(startSlot.rect, endSlot.rect)) {
        snapLeft = x < (startSlot.rect.left + endSlot.rect.right) / 2;
      }
      if (snapLeft && startSlot) return makeCaret(inside.start, startSlot.rect.left, startSlot.rect);
      if (!snapLeft && endSlot) return makeCaret(inside.end, endSlot.rect.right, endSlot.rect);
      return { ...rawCaret, offset: snapLeft ? inside.start : inside.end };
    }
  }
  return rawCaret;
}
