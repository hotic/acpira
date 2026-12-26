import { memo, useCallback, useLayoutEffect, useRef, useState, type CSSProperties, type PointerEvent, type ReactNode } from 'react';
import { t, useLocale } from '../../i18n';
import { IconButton } from '../../ui/Button';
import { BranchDetachIcon } from '../BranchDetachIcon';

// Optical-weight-balanced 24-unit header icons: the closed frame in PopoutDockIcon is inset to 16×16 so it matches
// the open diagonal arrows (15×15) and the enlarged close cross (14×14, up from Lucide X's visually small 12×12).
function ExpandMainIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.5}
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M14.5 4.5h5v5" />
      <path d="M19.5 4.5 14 10" />
      <path d="M9.5 19.5h-5v-5" />
      <path d="M4.5 19.5 10 14" />
    </svg>
  );
}

function CloseIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.5}
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M19 5 5 19" />
      <path d="m5 5 14 14" />
    </svg>
  );
}

// Shared geometric twin for pop-out [↗] <-> dock-in [↙] with morphable arrowheads (Option C in-place handoff).
export function PopoutDockIcon({ mode }: { mode: 'popout' | 'dock' }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.5}
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"
      className="st-switch-svg" data-mode={mode}>
      <path d="M16.5 13v5.25a1.75 1.75 0 0 1-1.75 1.75h-9A1.75 1.75 0 0 1 4 18.25v-9A1.75 1.75 0 0 1 5.75 7.5H11" />
      <g className="st-switch-shaft">
        <path d="M10.5 13.5 20 4" />
        <path className="st-tip-out" d="M15 4h5v5" />
        <path className="st-tip-in" d="M10.5 8.5v5h5" />
      </g>
    </svg>
  );
}

export type Point = { x: number; y: number; width?: number; height?: number };
const edges = ['n', 'e', 's', 'w', 'ne', 'se', 'sw', 'nw'];
const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));

export interface LayoutSlice {
  point?: Point;
  level: number;
  slot: number;
}

export type Place = LayoutSlice & {
  title: string;
  position: (p: Point) => void;
  fold: () => void;
  detach?: () => void;
  openMain?: () => void;
  popout?: () => void;
  popoutBusy?: boolean;
};

const DEFAULT_LAYOUT: LayoutSlice = { level: 1, slot: 0 };

// Per-window layout store so raising or moving one pane only notifies panes whose
// z-order, slot, or geometry actually changed.
export class SideWindowStore {
  private slots = new Map<string, number>();
  private order: string[] = [];
  private points = new Map<string, Point>();
  private slices = new Map<string, LayoutSlice>();
  private listeners = new Map<string, Set<() => void>>();

  private sync(ids: Iterable<string>) {
    const changed: string[] = [];
    for (const id of ids) {
      const point = this.points.get(id);
      const level = this.order.indexOf(id) + 2;
      const slot = (this.slots.get(id) ?? 0) % 6;
      const prev = this.slices.get(id);
      if (prev && prev.point === point && prev.level === level && prev.slot === slot) continue;
      this.slices.set(id, { point, level, slot });
      changed.push(id);
    }
    for (const id of changed) this.listeners.get(id)?.forEach(cb => cb());
  }

  raise = (id: string) => {
    const affected = new Set<string>([id]);
    if (!this.slots.has(id)) {
      const used = new Set(this.slots.values());
      let slot = 0;
      while (used.has(slot)) slot++;
      this.slots.set(id, slot);
    }
    if (this.order.at(-1) !== id) {
      const idx = this.order.indexOf(id);
      if (idx >= 0) {
        for (let i = idx; i < this.order.length; i++) affected.add(this.order[i]!);
        this.order = [...this.order.slice(0, idx), ...this.order.slice(idx + 1), id];
      } else {
        this.order = [...this.order, id];
      }
    }
    this.sync(affected);
  };

  open = this.raise;

  hide = (id: string) => {
    const idx = this.order.indexOf(id);
    const affected = new Set<string>([id]);
    if (idx >= 0) {
      for (let i = idx; i < this.order.length; i++) affected.add(this.order[i]!);
      this.order = [...this.order.slice(0, idx), ...this.order.slice(idx + 1)];
    }
    this.slots.delete(id);
    this.sync(affected);
  };

  position = (id: string, p: Point) => {
    const prev = this.points.get(id);
    if (prev && prev.x === p.x && prev.y === p.y && prev.width === p.width && prev.height === p.height) return;
    this.points.set(id, p);
    this.sync([id]);
  };

  get = (id: string): LayoutSlice => this.slices.get(id) ?? DEFAULT_LAYOUT;

  subscribe = (id: string, cb: () => void) => {
    let set = this.listeners.get(id);
    if (!set) { set = new Set(); this.listeners.set(id, set); }
    set.add(cb);
    return () => {
      set.delete(cb);
      if (!set.size) this.listeners.delete(id);
    };
  };
}

// A raised window keeps its position while other windows move in front of it.
export function useSideWindows() {
  const [store] = useState(() => new SideWindowStore());
  return store;
}

export function paneStyle(place?: Pick<Place, 'point' | 'slot' | 'level'>) {
  if (!place) return;
  const { point, slot, level } = place;
  return { zIndex: level, '--offset': Math.floor(slot / 2), '--step': slot,
    '--preferred-w': point?.width && point.width + 'px', '--preferred-h': point?.height && point.height + 'px',
    '--wx': point && point.x + 'px', '--wy': point && point.y + 'px',
  } as CSSProperties;
}

function usePaneDrag(place: Place) {
  const placeRef = useRef(place);
  placeRef.current = place;
  const drag = useRef<(() => void) | undefined>(undefined);
  useLayoutEffect(() => () => drag.current?.(), []);
  return useCallback(function down(e: PointerEvent<HTMLDivElement>, edge = '') {
    if (!e.isPrimary || e.button !== 0 || drag.current) return;
    const { point } = placeRef.current;
    const handle = e.currentTarget;
    const pane = handle.closest<HTMLElement>('[data-thread-page]')!;
    const stage = pane.parentElement!;
    const box = pane.getBoundingClientRect(), area = stage.getBoundingClientRect();
    const { clientX: x, clientY: y, pointerId } = e;
    const origin = { x: Math.round(box.left - area.left), y: Math.round(box.top - area.top) };
    const inset = parseFloat(getComputedStyle(pane).getPropertyValue('--side-inset'))
      || parseFloat(getComputedStyle(pane.querySelector('.st-title')!).paddingRight)
      || 0;
    const minWidth = Math.min(338, box.width);
    const minHeight = Math.min(314, box.height);
    // Clamp the moving edges so the opposite corner stays fixed, rounded to whole CSS pixels
    // so WKWebView scrollers inside the pane never land on a subpixel Y offset.
    const bounds = (dx: number, dy: number): Point => {
      if (!edge) return { ...point,
        x: Math.round(clamp(origin.x + dx, inset, area.width - inset - box.width)),
        y: Math.round(clamp(origin.y + dy, inset, area.height - inset - box.height)),
      };
      const right = origin.x + box.width;
      const bottom = origin.y + box.height;
      const x = Math.round(edge.includes('w') ? clamp(origin.x + dx, inset, right - minWidth) : origin.x);
      const y = Math.round(edge.includes('n') ? clamp(origin.y + dy, inset, bottom - minHeight) : origin.y);
      const width = Math.round((edge.includes('e') ? clamp(right + dx, x + minWidth, area.width - inset) : right) - x);
      const height = Math.round((edge.includes('s') ? clamp(bottom + dy, y + minHeight, area.height - inset) : bottom) - y);
      return { x, y, width, height };
    };
    const initial = pane.style.cssText;
    let latest: Point | undefined;
    let frame = 0;
    e.preventDefault();
    handle.setPointerCapture(pointerId);
    const paint = () => {
      frame = 0;
      if (!latest) return;
      if (!edge) {
        // Move drags stay on the compositor with integer pixel offsets instead of laying out left/top every frame.
        pane.style.transform = `translate3d(${latest.x - origin.x}px, ${latest.y - origin.y}px, 0)`;
        return;
      }
      pane.style.setProperty('--wx', latest.x + 'px');
      pane.style.setProperty('--wy', latest.y + 'px');
      pane.style.setProperty('--preferred-w', latest.width + 'px');
      pane.style.setProperty('--preferred-h', latest.height + 'px');
    };
    const move = (ev: globalThis.PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      if (!latest && Math.hypot(ev.clientX - x, ev.clientY - y) < 4) return;
      const next = bounds(ev.clientX - x, ev.clientY - y);
      if (!latest) pane.dataset.dragging = edge ? 'resize' : 'move';
      latest = next;
      if (!frame) frame = requestAnimationFrame(paint);
    };
    const finish = (cancel: boolean) => {
      drag.current = undefined;
      cancelAnimationFrame(frame);
      handle.removeEventListener('pointermove', move);
      handle.removeEventListener('pointerup', up);
      handle.removeEventListener('pointercancel', abort);
      handle.removeEventListener('lostpointercapture', abort);
      window.removeEventListener('keydown', key, true);
      if (handle.hasPointerCapture(pointerId)) handle.releasePointerCapture(pointerId);
      delete pane.dataset.dragging;
      if (latest && handle.isConnected) {
        if (!edge) {
          pane.style.transform = '';
          if (!cancel) {
            pane.style.setProperty('--wx', latest.x + 'px');
            pane.style.setProperty('--wy', latest.y + 'px');
            placeRef.current.position(latest);
          }
          return;
        }
        if (cancel) {
          const level = pane.style.zIndex;
          pane.style.cssText = initial;
          pane.style.zIndex = level;
        } else placeRef.current.position(latest);
      } else if (!edge) {
        pane.style.transform = '';
      }
    };
    const key = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      finish(true);
    };
    const abort = () => finish(true);
    const up = (ev: globalThis.PointerEvent) => { if (ev.pointerId === pointerId) { move(ev); finish(false); } };
    drag.current = abort;
    handle.addEventListener('pointermove', move);
    handle.addEventListener('pointerup', up);
    handle.addEventListener('pointercancel', abort);
    handle.addEventListener('lostpointercapture', abort);
    window.addEventListener('keydown', key, true);
  }, []);
}

export const FloatingEdges = memo(function FloatingEdges({ place }: { place: Place }) {
  const down = usePaneDrag(place);
  return <>
    {edges.map(edge => <div key={edge} aria-hidden="true" className="sw-edge" data-resize={edge}
      onPointerDown={e => down(e, edge)} style={{ cursor: edge + '-resize' }} />)}
  </>;
});

export const FloatingTitle = memo(function FloatingTitle({ place, leading }: { place: Place; leading?: ReactNode }) {
  useLocale();
  const { title } = place;
  const down = usePaneDrag(place);
  return <>
    <div className="sw-handle" data-action="drag" onPointerDown={e => down(e)} title={t('sideChat.resize')}>
      <div className="flex min-w-0 flex-1 items-center" data-handoff-title="">
        {leading ?? (title ? <h2 className="truncate text-2 font-medium text-fg-strong">{title}</h2> : null)}
      </div>
    </div>
    <div className="flex shrink-0 items-center gap-1">
      {place.detach && (
        <IconButton size="sm" className="size-send" data-action="detach"
          disabled={place.popoutBusy} aria-label={t('session.detachBranch')} title={t('session.detachBranch')} onClick={place.detach}>
          <BranchDetachIcon />
        </IconButton>
      )}
      {place.openMain && (
        <IconButton size="sm" className="size-send" data-action="open-main"
          disabled={place.popoutBusy} aria-label={t('sideChat.openMain')} title={t('sideChat.openMain')} onClick={place.openMain}>
          <ExpandMainIcon />
        </IconButton>
      )}
      {place.popout && (
        <IconButton size="sm" className="size-send" data-action="popout" data-waiting={place.popoutBusy || undefined}
          disabled={place.popoutBusy} aria-label={t('sideChat.popout')} title={t('sideChat.popout')} onClick={place.popout}>
          <PopoutDockIcon mode="popout" />
        </IconButton>
      )}
      <IconButton size="sm" className="size-send" data-action="hide" aria-label={t('sideChat.hide')} title={t('sideChat.hide')} onClick={place.fold}>
        <CloseIcon />
      </IconButton>
    </div>
  </>;
});
