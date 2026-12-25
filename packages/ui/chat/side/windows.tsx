import { useLayoutEffect, useRef, useState, type CSSProperties, type PointerEvent } from 'react';
import { t } from '../../i18n';
import { X } from 'lucide-react';
import { IconButton } from '../../ui/Button';

type Point = { x: number; y: number; width?: number; height?: number };
const edges = ['n', 'e', 's', 'w', 'ne', 'se', 'sw', 'nw'];
const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));
export type Place = {
  title: string;
  point?: Point;
  level: number;
  slot: number;
  position: (p: Point) => void;
  fold: () => void;
};

// A raised window keeps its position while other windows move in front of it.
export function useSideWindows() {
  const slots = useRef(new Map<string, number>());
  const [order, setOrder] = useState<string[]>([]);
  const [points, setPoints] = useState<Record<string, Point>>({});
  function raise(id: string) {
    if (!slots.current.has(id)) {
      const used = new Set(slots.current.values());
      let slot = 0;
      while (used.has(slot)) slot++;
      slots.current.set(id, slot);
    }
    setOrder(ids => ids.at(-1) === id ? ids : [...ids.filter(i => i !== id), id]);
  }
  function hide(id: string) { slots.current.delete(id); setOrder(ids => ids.filter(i => i !== id)); }
  function place(id: string, title: string, fold: () => void): Place {
    return { title, fold, point: points[id], level: order.indexOf(id) + 2,
      slot: (slots.current.get(id) ?? 0) % 6,
      position: p => setPoints(prev => ({ ...prev, [id]: p })),
    };
  }
  return { open: raise, raise, hide, place };
}

export function paneStyle(place?: Place) {
  if (!place) return;
  const { point, slot, level } = place;
  return { zIndex: level, '--offset': Math.floor(slot / 2), '--step': slot,
    '--preferred-w': point?.width && point.width + 'px', '--preferred-h': point?.height && point.height + 'px',
    '--wx': point && point.x + 'px', '--wy': point && point.y + 'px',
  } as CSSProperties;
}

export function FloatingTitle({ place }: { place: Place }) {
  const { point, title } = place;
  const drag = useRef<(() => void) | undefined>(undefined);
  useLayoutEffect(() => () => drag.current?.(), []);
  function down(e: PointerEvent<HTMLDivElement>, edge = '') {
    if (!e.isPrimary || e.button !== 0 || drag.current) return;
    const handle = e.currentTarget;
    const pane = handle.closest<HTMLElement>('[data-thread-page]')!;
    const stage = pane.parentElement!;
    const box = pane.getBoundingClientRect(), area = stage.getBoundingClientRect();
    const { clientX: x, clientY: y, pointerId } = e;
    const origin = { x: box.left - area.left, y: box.top - area.top };
    const inset = parseFloat(getComputedStyle(pane.querySelector('.st-title')!).paddingRight) || 0;
    const minWidth = Math.min(338, box.width);
    const minHeight = Math.min(314, box.height);
    // Clamp the moving edges so the opposite corner stays fixed.
    const bounds = (dx: number, dy: number): Point => {
      if (!edge) return { ...point,
        x: clamp(origin.x + dx, inset, area.width - inset - box.width),
        y: clamp(origin.y + dy, inset, area.height - inset - box.height),
      };
      const right = origin.x + box.width;
      const bottom = origin.y + box.height;
      const x = edge.includes('w') ? clamp(origin.x + dx, inset, right - minWidth) : origin.x;
      const y = edge.includes('n') ? clamp(origin.y + dy, inset, bottom - minHeight) : origin.y;
      const width = (edge.includes('e') ? clamp(right + dx, x + minWidth, area.width - inset) : right) - x;
      const height = (edge.includes('s') ? clamp(bottom + dy, y + minHeight, area.height - inset) : bottom) - y;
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
      pane.style.setProperty('--wx', latest.x + 'px');
      pane.style.setProperty('--wy', latest.y + 'px');
      if (edge) {
        pane.style.setProperty('--preferred-w', latest.width + 'px');
        pane.style.setProperty('--preferred-h', latest.height + 'px');
      }
    };
    const move = (ev: globalThis.PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      if (!latest && Math.hypot(ev.clientX - x, ev.clientY - y) < 4) return;
      const next = bounds(ev.clientX - x, ev.clientY - y);
      if (!latest) pane.dataset.dragging = '';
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
        if (cancel) {
          const level = pane.style.zIndex;
          pane.style.cssText = initial;
          pane.style.zIndex = level;
        } else place.position(latest);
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
  }
  return <>
    <div className="sw-handle" data-action="drag" onPointerDown={e => down(e)} title={t('sideChat.resize')}>
      {title && <h2 className="truncate text-2 font-medium text-fg-strong">{title}</h2>}
    </div>
    {edges.map(edge => <div key={edge} aria-hidden="true" className="sw-edge" data-resize={edge}
      onPointerDown={e => down(e, edge)} style={{ cursor: edge + '-resize' }} />)}
    <IconButton size="sm" data-action="hide" aria-label={t('sideChat.hide')} title={t('sideChat.hide')} onClick={place.fold}><X /></IconButton>
  </>;
}
