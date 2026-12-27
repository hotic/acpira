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

// Compute the character offset in `text` and visual caret rect inside `mirror` corresponding to viewport coordinates `(x, y)`.
// Temporarily enables pointer hit-testing on `mirror` while sampling `caretRangeFromPoint` / `caretPositionFromPoint`.
export function dropCaretFromPoint(mirror: HTMLElement, x: number, y: number, textLength: number): DropCaret {
  const hostRect = mirror.getBoundingClientRect();
  const prevPointer = mirror.style.pointerEvents;
  const prevVisibility = mirror.style.visibility;
  mirror.style.pointerEvents = 'auto';
  mirror.style.visibility = 'visible';
  let node: Node | null = null;
  let localOffset = 0;
  try {
    const doc = mirror.ownerDocument as Document & {
      caretPositionFromPoint?: (px: number, py: number) => { offsetNode: Node; offset: number } | null;
      caretRangeFromPoint?: (px: number, py: number) => Range | null;
    };
    if (typeof doc.caretPositionFromPoint === 'function') {
      const pos = doc.caretPositionFromPoint(x, y);
      if (pos && mirror.contains(pos.offsetNode)) {
        node = pos.offsetNode;
        localOffset = pos.offset;
      }
    } else if (typeof doc.caretRangeFromPoint === 'function') {
      const range = doc.caretRangeFromPoint(x, y);
      if (range && mirror.contains(range.startContainer)) {
        node = range.startContainer;
        localOffset = range.startOffset;
      }
    }
  } finally {
    mirror.style.pointerEvents = prevPointer;
    mirror.style.visibility = prevVisibility;
  }

  const cs = getComputedStyle(mirror);
  const padLeft = parseFloat(cs.paddingLeft) || 0;
  const padTop = parseFloat(cs.paddingTop) || 0;
  const lineH = parseFloat(cs.lineHeight) || 18;

  if (!node) {
    // Dropped below or outside text lines: default to end (or start if near top-left)
    const offset = y <= hostRect.top + padTop + lineH / 2 && x <= hostRect.left + padLeft + 8 ? 0 : textLength;
    return { offset, left: Math.max(padLeft, Math.min(x - hostRect.left, hostRect.width - 4)), top: padTop, height: lineH };
  }

  // Sum text node lengths up to (node, localOffset), ignoring trailing zero-width newline sentinel
  let offset = 0;
  const walker = mirror.ownerDocument.createTreeWalker(mirror, NodeFilter.SHOW_TEXT);
  let cur: Node | null;
  let found = false;
  while ((cur = walker.nextNode())) {
    if (cur === node) {
      offset += Math.min(localOffset, (cur.textContent ?? '').length);
      found = true;
      break;
    }
    if (node.nodeType === Node.ELEMENT_NODE && cur.compareDocumentPosition(node) & Node.DOCUMENT_POSITION_PRECEDING) {
      found = true;
      break;
    }
    offset += (cur.textContent ?? '').length;
  }
  if (!found && node.nodeType === Node.ELEMENT_NODE) {
    offset = textLength;
  }
  offset = Math.max(0, Math.min(offset, textLength));

  // Measure caret geometry via a collapsed DOM Range on the hit node
  let left = padLeft;
  let top = padTop;
  let height = lineH;
  try {
    const r = mirror.ownerDocument.createRange();
    if (node.nodeType === Node.TEXT_NODE) {
      const clamped = Math.min(localOffset, (node.textContent ?? '').length);
      r.setStart(node, clamped);
      r.setEnd(node, clamped);
    } else {
      r.selectNodeContents(mirror);
      r.collapse(false);
    }
    const rect = r.getClientRects()[0] ?? r.getBoundingClientRect();
    if (rect && (rect.height > 0 || rect.left > 0)) {
      left = rect.left - hostRect.left;
      top = rect.top - hostRect.top;
      if (rect.height > 0) height = rect.height;
    }
  } catch {
    // Keep fallback geometry
  }
  return { offset, left, top, height };
}
