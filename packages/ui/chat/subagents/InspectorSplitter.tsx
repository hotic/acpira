import { memo, useCallback, useLayoutEffect, useRef, useState, type FocusEvent, type KeyboardEvent, type PointerEvent } from 'react';
import { t, useLocale } from '../../i18n';
import { setWebviewState, webviewState } from '../../vscodeApi';
import { beginPaneResize } from '../../ui/paneResize';

// Width of a docked pane: the subagent inspector (`subagentPaneW`) or the session column (`sessionPaneW`). The user drags
// the pane's inner edge; the choice survives a webview reload through the host's webview state (next to the fold memory),
// and is clamped to the room the shell has right now.
const STEP = 16;

function stored(key: string): number | undefined {
  const value = webviewState(key);
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

export interface PaneBounds {
  min: number;
  max: number;
  initial: number;
  // A squeezed flex row shares a drag with its neighbours. The snapshot lasts for one gesture.
  resizePeers?: (width: number, commit: boolean) => void;
}

// In a desktop split, resize limits use the same effective minima as flex layout. Other panes
// can yield space, but dragging one pane must never push a neighbour out of the window.
export function fitPaneBounds(element: HTMLElement | null, bounds: PaneBounds): PaneBounds {
  const shell = element?.closest<HTMLElement>('.acp-shell[data-desktop][data-subagent-docked]');
  if (!shell || !element) return bounds;
  const px = (value: string) => Number.parseFloat(value) || 0;
  const margin = (style: CSSStyleDeclaration) => px(style.marginLeft) + px(style.marginRight);
  const style = getComputedStyle(element);
  let room = shell.clientWidth - margin(style);
  for (const child of shell.children) {
    if (!(child instanceof HTMLElement) || child === element) continue;
    const sibling = getComputedStyle(child);
    // Pinned controls and closed columns do not take part in the shell's flex row.
    if (sibling.position === 'absolute' || sibling.display === 'none' || child.offsetWidth === 0) continue;
    room -= px(sibling.minWidth) + margin(sibling);
  }
  const min = px(style.minWidth);
  const cssMax = Number.parseFloat(style.maxWidth);
  return { ...bounds, min, max: Math.max(min, Number.isFinite(cssMax) ? Math.min(cssMax, room) : room) };
}

// A pane whose dragged edge borders the chat may only widen by what the chat can give. Beside a shown tool panel the chat
// holds its flex basis and the panel shrinks first (flex-shrink 1000, panel.css), so past that basis the drag narrowed
// the panel: the panel's far edge moved while the edge under the pointer stayed put. The pane's current width always
// stays reachable, so a drag that starts in a squeezed layout does not jump
export function capToChat(bounds: PaneBounds, pane: HTMLElement | null, chat: HTMLElement | null): PaneBounds {
  if (!pane || !chat || !pane.parentElement?.querySelector(':scope > [data-tool-panel-wrap][data-shown]')) return bounds;
  const style = getComputedStyle(chat);
  const floor = Math.max(Number.parseFloat(style.minWidth) || 0, Number.parseFloat(style.flexBasis) || 0);
  const cap = pane.offsetWidth + Math.max(0, chat.offsetWidth - floor);
  return { ...bounds, max: Math.max(bounds.min, Math.min(bounds.max, cap)) };
}

// The user's chosen width (undefined = the token default); the shell clamps it to the room it has right now,
// so a narrow window squeezes the pane without forgetting the choice.
export function usePreferredPaneWidth(key = 'subagentPaneW') {
  const [preferred, setPreferred] = useState<number | undefined>(() => stored(key));
  const commit = useCallback((next: number | undefined) => { setPreferred(next); setWebviewState(key, next); }, [key]);
  return [preferred, commit] as const;
}

export function clamp(value: number, min: number, max: number) {
  return Math.round(Math.min(Math.max(value, min), Math.max(min, max)));
}

interface SplitterProps {
  // The pane's width as chosen (undefined: the CSS default)
  width: number | undefined;
  bounds: (pane: HTMLElement) => PaneBounds;
  // Live width while dragging (not persisted, at most once per frame) and the final width on release
  onDrag: (width: number) => void;
  onCommit: (width: number) => void;
  onReset: () => void;
  // A drag returned to its starting width or was interrupted: restore any DOM inline width set during onDrag
  onCancel?: () => void;
  // Before a drag or a nudge reads the layout (Shell: a squeezed tool panel keeps the width it shows)
  onStart?: () => void;
  // The pane's side of the shell: on the right its left edge drags (leftwards widens), on the left its right edge
  side?: 'left' | 'right';
}

// Arrow keys nudge, double-click restores the default width. Memoized: the session column's edge is mounted for good
// beside a shell that renders on every stream chunk, and its bounds read computed styles
export const InspectorSplitter = memo(function InspectorSplitter({ width: chosen, bounds, onDrag, onCommit, onReset, onCancel, onStart, side = 'right' }: SplitterProps) {
  // memo keeps a row from rendering again; the locale context still reaches it after a language change
  useLocale();
  const dir = side === 'right' ? 1 : -1;
  const [dragging, setDragging] = useState(false);
  // A fold or layout switch can unmount the handle while its neighbours still carry preview widths.
  const endDrag = useRef<(() => void) | undefined>(undefined);
  useLayoutEffect(() => () => endDrag.current?.(), []);
  // Defer bounds() out of render so mount/memo updates never force synchronous layout; sync ARIA attributes on focus / interaction.
  const syncAria = (target: HTMLElement, b: PaneBounds, value: number) => {
    target.setAttribute('aria-valuenow', String(value));
    target.setAttribute('aria-valuemin', String(b.min));
    target.setAttribute('aria-valuemax', String(Math.max(b.min, b.max)));
  };
  const onFocus = (e: FocusEvent<HTMLDivElement>) => {
    const pane = e.currentTarget.parentElement!;
    syncAria(e.currentTarget, bounds(pane), pane.offsetWidth);
  };
  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    const target = e.currentTarget;
    const pane = target.parentElement!;
    // A shell drag can resize several panes. The tree splitter inside the tool panel only moves its own edge.
    const shell = pane.parentElement?.matches('.acp-shell') ? pane.parentElement : null;
    if (e.button !== 0 || endDrag.current || shell?.hasAttribute('data-pane-resizing')) return;
    e.preventDefault();
    onStart?.();
    // Capture keeps the drag alive over iframes / outside the pane; a synthetic pointer has nothing to capture
    try { target.setPointerCapture(e.pointerId); } catch { /* keep the listeners */ }
    const { clientX: startX, pointerId } = e;
    // Read once per drag: bounds() reads computed styles and widths, which per move forced a style recalc and a layout
    // on top of the one the new width causes (a resize mid-drag is rare, and the release commits a clamped width anyway)
    const b = bounds(pane);
    // The pane as laid out: CSS may have clamped the chosen width to a narrow shell
    const startW = pane.offsetWidth;
    syncAria(target, b, startW);
    let last = startW;
    let shown = startW;
    let dragged = false;
    // One width per frame: pointer moves can outpace frames, and every applied width relays the shell out
    let frame: number | undefined;
    const apply = () => {
      frame = undefined;
      if (last === shown) return;
      shown = last;
      dragged = true;
      target.setAttribute('aria-valuenow', String(last));
      b.resizePeers?.(last, false);
      onDrag(last);
    };
    // Freeze off-screen blocks BEFORE stamping data-pane-resizing on the shell so Phase-1 geometry reads
    // hit clean layout instead of forcing a full-shell style recalc on pointerdown.
    const resizeSession = beginPaneResize(shell, pane);
    // At fractional zoom WebKit rounds a scrollbar differently from padding. Keep those gutters intact.
    shell?.setAttribute('data-pane-resizing', Number.isInteger(window.devicePixelRatio) ? 'integer-dpr' : 'fractional-dpr');
    setDragging(true);
    const move = (ev: globalThis.PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      last = clamp(startW + (startX - ev.clientX) * dir, b.min, b.max);
      frame ??= requestAnimationFrame(apply);
    };
    const up = (ev?: globalThis.PointerEvent) => {
      if (ev && ev.pointerId !== pointerId) return;
      endDrag.current = undefined;
      target.removeEventListener('pointermove', move);
      target.removeEventListener('pointerup', up);
      target.removeEventListener('pointercancel', up);
      target.removeEventListener('lostpointercapture', up);
      if (frame !== undefined) cancelAnimationFrame(frame);
      if (!ev || (ev.type !== 'pointerup' && onCancel)) last = startW;
      else apply();
      shell?.removeAttribute('data-pane-resizing');
      if (dragged) b.resizePeers?.(last, true);
      if (last !== startW) onCommit(last);
      else if (dragged) {
        target.setAttribute('aria-valuenow', String(startW));
        onCancel?.();
      }
      // Finish after onCancel/resizePeers restores any preview widths so cancelled drags release frozen blocks immediately.
      resizeSession.finish(last !== startW);
      if (ev) setDragging(false);
    };
    endDrag.current = up;
    target.addEventListener('pointermove', move);
    target.addEventListener('pointerup', up);
    target.addEventListener('pointercancel', up);
    target.addEventListener('lostpointercapture', up);
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const delta = (e.key === 'ArrowLeft' ? STEP : e.key === 'ArrowRight' ? -STEP : 0) * dir;
    if (!delta) return;
    e.preventDefault();
    onStart?.();
    const pane = e.currentTarget.parentElement!;
    const b = bounds(pane);
    const current = pane.offsetWidth;
    const next = clamp(current + delta, b.min, b.max);
    syncAria(e.currentTarget, b, next);
    if (next === current) return;
    b.resizePeers?.(next, true);
    onCommit(next);
  };
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={t('subagents.resize')}
      title={t('subagents.resize')}
      aria-valuenow={chosen}
      tabIndex={0}
      data-dragging={dragging || undefined}
      data-side={side}
      className="subagent-splitter"
      onFocus={onFocus}
      onPointerDown={onPointerDown}
      onKeyDown={onKeyDown}
      onDoubleClick={onReset}
    />
  );
});
