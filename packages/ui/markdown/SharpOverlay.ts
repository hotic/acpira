import { useCallback, useEffect, useRef } from 'react';

export interface SharpSourceSize {
  width: number;
  height: number;
}

// Device-pixel budget of the off-screen bitmap a pan reuses (16M px ≈ 64 MB RGBA); the visible area always fits.
const CACHE_BUDGET_PX = 16_000_000;
// Most CSS px rendered beyond each visible edge, so a drag keeps blitting for a while before it re-rasterizes.
const CACHE_MARGIN_MAX = 512;

// Sharp pixels for one scale, rendered over the visible region plus a margin. `x` / `y` are its origin in device px
// relative to the base box, so a pan (which moves the box) maps onto the same pixels without resampling.
interface SharpCache {
  canvas: HTMLCanvasElement;
  image: CanvasImageSource;
  perUnit: number;
  dpr: number;
  background?: string;
  pixelated: boolean;
  x: number;
  y: number;
}

const caches = new WeakMap<HTMLCanvasElement, SharpCache>();

export function clearSharpOverlay(detail: HTMLCanvasElement | null) {
  if (!detail) return;
  const cache = caches.get(detail);
  if (cache) {
    cache.canvas.width = 0;
    cache.canvas.height = 0;
    caches.delete(detail);
  }
  detail.style.display = 'none';
  detail.width = 0;
  detail.height = 0;
}

// Margin in device px that keeps a cache of the visible w × h (device px) within CACHE_BUDGET_PX.
function cacheMargin(w: number, h: number, dpr: number): number {
  const fit = (Math.sqrt((w - h) ** 2 + 4 * CACHE_BUDGET_PX) - (w + h)) / 4;
  return Math.floor(Math.max(0, Math.min(fit, CACHE_MARGIN_MAX * dpr)));
}

function renderCache(detail: HTMLCanvasElement, cache: Omit<SharpCache, 'canvas' | 'x' | 'y'>, size: SharpSourceSize,
  full: { w: number; h: number }, visible: { x: number; y: number; w: number; h: number }): SharpCache | undefined {
  const margin = cacheMargin(visible.w, visible.h, cache.dpr);
  const x0 = Math.min(visible.x, Math.max(0, visible.x - margin));
  const y0 = Math.min(visible.y, Math.max(0, visible.y - margin));
  const x1 = Math.max(visible.x + visible.w, Math.min(full.w, visible.x + visible.w + margin));
  const y1 = Math.max(visible.y + visible.h, Math.min(full.h, visible.y + visible.h + margin));
  const canvas = caches.get(detail)?.canvas ?? (detail.ownerDocument ?? document).createElement('canvas');
  canvas.width = x1 - x0;
  canvas.height = y1 - y0;
  const ctx = canvas.getContext('2d');
  if (!ctx) return undefined;
  if (cache.background) {
    // Mermaid's opaque card fill keeps the lower-resolution base from bleeding around sharp glyphs.
    ctx.fillStyle = cache.background;
    ctx.fillRect(0, 0, canvas.width, canvas.height);
  }
  ctx.imageSmoothingEnabled = !cache.pixelated;
  ctx.imageSmoothingQuality = 'high';
  // Scale through the context transform and draw the whole source, letting the canvas bounds clip: WebKit rasterizes
  // an SVG at its intrinsic size for a source-rect drawImage, which would just stretch the same soft pixels.
  ctx.setTransform(cache.perUnit, 0, 0, cache.perUnit, -x0, -y0);
  ctx.drawImage(cache.image, 0, 0, size.width, size.height);
  // A second SVG draw works around WebKit's first foreignObject paint (docs/dev/webview.md).
  if (typeof HTMLImageElement !== 'undefined' && cache.image instanceof HTMLImageElement && cache.image.src.startsWith('data:image/svg+xml')) {
    ctx.drawImage(cache.image, 0, 0, size.width, size.height);
  }
  const next = { ...cache, canvas, x: x0, y: y0 };
  caches.set(detail, next);
  return next;
}

// A zoomed image or diagram is a transformed layer, and WebKit composites a large transformed layer at a capped
// contents scale, so zooming in stretches soft pixels. This shows the on-screen part of the original source at device
// resolution in `detail`, an overlay canvas pinned 1:1 in screen space (absolutely positioned in `host`, never inside
// the transformed layer), and hides it while `base` already shows at most `sharpPerUnit` device px per source unit.
// The source is rasterized into an off-screen cache with a margin around the view; every call (a pan frame included)
// only blits the visible part of that cache, and re-rasterizes when the scale changes or the view leaves the cache.
export function drawSharpOverlay({ detail, base, view, host, image, size, sharpPerUnit, background, pixelated = false }: {
  detail: HTMLCanvasElement;
  base: HTMLElement;
  view: HTMLElement;
  host: HTMLElement;
  image: CanvasImageSource;
  size: SharpSourceSize;
  sharpPerUnit: number;
  background?: string;
  pixelated?: boolean;
}): void {
  const hide = () => clearSharpOverlay(detail);
  const box = base.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  if (!box.width || !box.height || size.width <= 0 || size.height <= 0) return hide();
  const perUnit = (box.width / size.width) * dpr; // device px per source unit
  if (perUnit <= sharpPerUnit * 1.05) return hide();
  const clip = view.getBoundingClientRect();
  // Snap to device pixels so the overlay bitmap maps 1:1 onto the screen.
  const snap = (n: number) => Math.round(n * dpr) / dpr;
  const left = snap(Math.max(box.left, clip.left));
  const top = snap(Math.max(box.top, clip.top));
  const right = snap(Math.min(box.right, clip.right));
  const bottom = snap(Math.min(box.bottom, clip.bottom));
  if (right <= left || bottom <= top) return hide();
  const visible = {
    x: Math.round((left - box.left) * dpr),
    y: Math.round((top - box.top) * dpr),
    w: Math.round((right - left) * dpr),
    h: Math.round((bottom - top) * dpr),
  };
  const key = { image, perUnit, dpr, background, pixelated };
  let cache = caches.get(detail);
  const reusable = cache && cache.image === image && cache.dpr === dpr && cache.background === background
    && cache.pixelated === pixelated && Math.abs(cache.perUnit - perUnit) <= perUnit * 1e-6
    && visible.x >= cache.x && visible.y >= cache.y
    && visible.x + visible.w <= cache.x + cache.canvas.width && visible.y + visible.h <= cache.y + cache.canvas.height;
  if (!reusable) {
    cache = renderCache(detail, key, size, { w: Math.round(box.width * dpr), h: Math.round(box.height * dpr) }, visible);
    if (!cache) return hide();
  }
  const ctx = detail.getContext('2d');
  if (!ctx || !cache) return hide();
  if (detail.width !== visible.w || detail.height !== visible.h) {
    detail.width = visible.w;
    detail.height = visible.h;
  }
  const origin = host.getBoundingClientRect();
  Object.assign(detail.style, {
    display: 'block',
    left: `${left - origin.left - host.clientLeft}px`,
    top: `${top - origin.top - host.clientTop}px`,
    width: `${visible.w / dpr}px`,
    height: `${visible.h / dpr}px`,
  });
  // Integer 1:1 copy: no resampling, so the bitmap stays exactly as sharp as it was rasterized.
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.imageSmoothingEnabled = false;
  ctx.clearRect(0, 0, visible.w, visible.h);
  ctx.drawImage(cache.canvas, visible.x - cache.x, visible.y - cache.y, visible.w, visible.h, 0, 0, visible.w, visible.h);
}

// `schedule` (a zoom, resize or new source) hides the overlay at once, since a bitmap at the old scale would sit
// misaligned, and redraws once writes stop for `settleMs`. `move` (a pure pan) redraws in the same frame, which is a
// cheap blit from the cache, so the view never drops to the soft base layer while it is dragged.
export function useSharpOverlay(settleMs: number) {
  const detailRef = useRef<HTMLCanvasElement | null>(null);
  const redrawRef = useRef<() => void>(() => {});
  const timer = useRef<number | undefined>(undefined);
  const schedule = useCallback(() => {
    if (detailRef.current) detailRef.current.style.display = 'none';
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      timer.current = undefined;
      redrawRef.current();
    }, settleMs);
  }, [settleMs]);
  const move = useCallback(() => redrawRef.current(), []);
  const clear = useCallback(() => {
    window.clearTimeout(timer.current);
    timer.current = undefined;
    clearSharpOverlay(detailRef.current);
  }, []);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return { detailRef, redrawRef, schedule, move, clear };
}
