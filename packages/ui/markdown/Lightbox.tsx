import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent, type RefObject } from 'react';
import { LoaderCircle } from 'lucide-react';
import { Button } from '../ui/Button';
import { t, useLocale } from '../i18n';
import { cn } from '../ui/cn';
import { Dialog } from '../ui/Dialog';
import { ImageMenu } from './ImageMenu';
import { setImageRendering, useImageRendering } from './imageRendering';
import { drawSharpOverlay, useSharpOverlay } from './SharpOverlay';

const MIN_SCALE = 0.5;
const MAX_SCALE = 4;
const MAX_FIT_SCALE = 24;
const MAX_PIXEL_SCALE = 32;
const LIGHTBOX_MAX_SCALE = 16;
const ZOOM_STEP = 1.35;
const ZOOM_SPEED = 0.002;
// Chromium / WebView2 encodes trackpad pinch as ctrlKey wheel deltas ~5x finer than scroll deltas.
const CTRL_WHEEL_ZOOM_SPEED = ZOOM_SPEED * 5;
const GEOM_CACHE_MS = 200;
// A touch-display pinch follows its pointerdown within this window (matches apps/desktop/src/init.js).
const GESTURE_PRESS_MS = 500;
// Quiet time after the last zoom write before committing scale into CSS layout size for sharp rasterization.
const COMMIT_SETTLE_MS = 120;
// Cap committed layout dimensions so extreme zoom on large images stays within safe browser tile / layout budgets.
const MAX_COMMIT_SIDE = 16_384;
const MAX_COMMIT_PIXELS = 64_000_000;
const SCALE_EPSILON = 1e-4;

export interface ZoomOptions {
  // Intrinsic content dimensions for non-<img> targets (e.g. inline SVG viewBox) so zoom can reach 1:1 readable text and beyond.
  naturalSize?: { width: number; height: number };
  // 'zoom' intercepts every wheel event (modal lightboxes); 'ctrl-only' leaves plain scrolling to the document and zooms only on pinch / Ctrl+wheel.
  wheelMode?: 'zoom' | 'ctrl-only';
  // Called after each transform write, so a caller can re-rasterize its content once the view settles.
  onViewChange?: () => void;
  // Called instead of onViewChange for a write that only translates (same scale), so a sharp overlay can follow the
  // pan in the same frame rather than hide until the view settles.
  onPan?: () => void;
  // The least the zoom can always reach, in place of MAX_SCALE (a viewer whose small pictures should still fill it).
  maxScale?: number;
  // Commit the settled zoom scale into the target's CSS width/height so Chromium/WebView2 and WebKit re-rasterize
  // images at full resolution (and apply image-rendering: pixelated cleanly) instead of upscaling a frozen layer.
  commitScale?: boolean;
}

// WebKit's non-standard pinch gesture event (macOS trackpads and touch displays).
interface WebKitGestureEvent extends UIEvent {
  scale: number;
  clientX?: number;
  clientY?: number;
}

interface TouchPoint {
  x: number;
  y: number;
  startX: number;
  startY: number;
}

export interface ViewState {
  scale: number;
  x: number;
  y: number;
}

interface BaseGeom {
  cx: number;
  cy: number;
  w: number;
  h: number;
  clientW: number;
  clientH: number;
}

interface ZoomFlags {
  transformed: boolean;
  canPan: boolean;
  zoomed: boolean;
}

const IDENTITY_VIEW: ViewState = { scale: 1, x: 0, y: 0 };
const IDENTITY_FLAGS: ZoomFlags = { transformed: false, canPan: false, zoomed: false };

const flagsOf = (v: ViewState): ZoomFlags => ({
  transformed: v.scale !== 1 || v.x !== 0 || v.y !== 0,
  canPan: v.scale > 1,
  zoomed: v.scale > 1.01,
});

// Layout scale committed into CSS width/height once a zoom settles, bounded so huge images never exceed safe texture sizes.
export function computeCommittedScale(scale: number, baseW: number, baseH: number): number {
  if (!Number.isFinite(scale) || scale <= 0 || !Number.isFinite(baseW) || !Number.isFinite(baseH) || baseW <= 0 || baseH <= 0) {
    return 1;
  }
  if (Math.abs(scale - 1) < SCALE_EPSILON) return 1;
  if (scale < 1) return scale;
  const maxBySide = MAX_COMMIT_SIDE / Math.max(baseW, baseH);
  const maxByPixels = Math.sqrt(MAX_COMMIT_PIXELS / Math.max(1, baseW * baseH));
  const cap = Math.max(1, Math.min(maxBySide, maxByPixels));
  return Math.min(scale, cap);
}

function snapDevicePixel(n: number, dpr: number): number {
  const safeDpr = Number.isFinite(dpr) && dpr > 0 ? dpr : 1;
  return Math.round(n * safeDpr) / safeDpr;
}

export function formatZoomTransform(v: ViewState, committed = 1, settled = false, dpr = 1): { transform: string; applied: ViewState } {
  const rel = committed > 0 ? v.scale / committed : v.scale;
  const unitScale = Math.abs(rel - 1) < SCALE_EPSILON;
  if (unitScale && v.x === 0 && v.y === 0) {
    return { transform: '', applied: { ...v } };
  }
  if (unitScale) {
    if (settled) {
      const x = snapDevicePixel(v.x, dpr);
      const y = snapDevicePixel(v.y, dpr);
      return { transform: x === 0 && y === 0 ? '' : `translate(${x}px, ${y}px)`, applied: { scale: v.scale, x, y } };
    }
    return { transform: `translate3d(${v.x}px, ${v.y}px, 0)`, applied: { ...v } };
  }
  return {
    transform: `translate3d(${v.x}px, ${v.y}px, 0) scale(${Number(rel.toFixed(4))})`,
    applied: { ...v },
  };
}

const gesturePoint = (e: WebKitGestureEvent): { x: number; y: number } | null =>
  typeof e.clientX === 'number' && typeof e.clientY === 'number' && Number.isFinite(e.clientX) && Number.isFinite(e.clientY) && (e.clientX !== 0 || e.clientY !== 0)
    ? { x: e.clientX, y: e.clientY }
    : null;

// Shared wheel / pinch-zoom / drag-pan / double-click-reset state for the Lightbox family (`Lightbox`,
// `SharePreviewDialog` and `MermaidBlock`). Handles three pinch paths on the popup surface (`surfaceRef`): WebKit
// `gesture*` events (macOS touch displays and trackpads, prevented so the desktop shell does not step window zoom),
// multi-touch PointerEvents (Windows WebView2 / Chromium touchscreens, paired with `touch-none`), and non-passive
// `wheel` events (mouse wheel, trackpad scroll, and Chromium `ctrlKey` pinch). Writes transforms directly to the target
// element on requestAnimationFrame and caches the untransformed geometry during a gesture so high-rate wheel / pinch
// streams trigger zero React re-renders and zero forced synchronous layouts per tick.
export function useImageZoom(resetKey?: string, options?: ZoomOptions) {
  const [flags, setFlags] = useState<ZoomFlags>(IDENTITY_FLAGS);
  const [dragging, setDragging] = useState(false);
  const [surface, setSurface] = useState<HTMLElement | null>(null);
  const targetRef = useRef<HTMLElement | null>(null);
  const scaleLabelRef = useRef<HTMLElement | null>(null);
  const viewRef = useRef<ViewState>({ ...IDENTITY_VIEW });
  const appliedRef = useRef<ViewState>({ ...IDENTITY_VIEW });
  const flagsRef = useRef<ZoomFlags>(IDENTITY_FLAGS);
  const baseGeomRef = useRef<BaseGeom | null>(null);
  const baseSizeRef = useRef<{ w: number; h: number } | null>(null);
  const committedScaleRef = useRef(1);
  const geomTimerRef = useRef<number | undefined>(undefined);
  const commitTimerRef = useRef<number | undefined>(undefined);
  const rafRef = useRef<number | null>(null);
  const optionsRef = useRef(options);
  optionsRef.current = options;
  const cleanupDrag = useRef<(() => void) | null>(null);
  const draggingRef = useRef(false);
  const touchActiveRef = useRef(false);
  const gestureRef = useRef<{ scale: number; point: { x: number; y: number } | null } | null>(null);
  const suppressBackdropClick = useRef(false);
  const clearSuppressTimer = useRef<number | undefined>(undefined);

  const clearCommitTimer = useCallback(() => {
    if (commitTimerRef.current !== undefined) {
      window.clearTimeout(commitTimerRef.current);
      commitTimerRef.current = undefined;
    }
  }, []);

  const clearCommittedLayout = useCallback((el: HTMLElement | null) => {
    if (el && committedScaleRef.current !== 1) {
      el.style.width = '';
      el.style.height = '';
      el.style.maxWidth = '';
      el.style.maxHeight = '';
      el.style.flexShrink = '';
    }
    committedScaleRef.current = 1;
    baseSizeRef.current = null;
  }, []);

  const clearBaseGeom = useCallback(() => {
    baseGeomRef.current = null;
    if (committedScaleRef.current === 1) baseSizeRef.current = null;
    if (geomTimerRef.current !== undefined) {
      window.clearTimeout(geomTimerRef.current);
      geomTimerRef.current = undefined;
    }
  }, []);

  const touchBaseGeom = useCallback(() => {
    if (geomTimerRef.current !== undefined) window.clearTimeout(geomTimerRef.current);
    geomTimerRef.current = window.setTimeout(() => {
      geomTimerRef.current = undefined;
      baseGeomRef.current = null;
    }, GEOM_CACHE_MS);
  }, []);

  const syncFlags = useCallback((v: ViewState) => {
    const next = flagsOf(v);
    const prev = flagsRef.current;
    if (next.transformed !== prev.transformed || next.canPan !== prev.canPan || next.zoomed !== prev.zoomed) {
      flagsRef.current = next;
      setFlags(next);
    }
  }, []);

  const readBaseGeom = useCallback((el: HTMLElement): BaseGeom | null => {
    if (baseGeomRef.current) {
      touchBaseGeom();
      return baseGeomRef.current;
    }
    const rect = el.getBoundingClientRect();
    const applied = appliedRef.current;
    if (rect.width <= 0 || rect.height <= 0 || applied.scale <= 0) return null;
    const committed = committedScaleRef.current || 1;
    const w = rect.width / applied.scale;
    const h = rect.height / applied.scale;
    if (optionsRef.current?.commitScale && committed === 1 && !baseSizeRef.current) {
      baseSizeRef.current = { w, h };
    }
    const geom: BaseGeom = {
      cx: rect.left + rect.width / 2 - applied.x,
      cy: rect.top + rect.height / 2 - applied.y,
      w,
      h,
      clientW: baseSizeRef.current?.w ?? (el.clientWidth / committed),
      clientH: baseSizeRef.current?.h ?? (el.clientHeight / committed),
    };
    baseGeomRef.current = geom;
    touchBaseGeom();
    return geom;
  }, [touchBaseGeom]);

  const commitScaleNow = useCallback(() => {
    commitTimerRef.current = undefined;
    if (!optionsRef.current?.commitScale || draggingRef.current || gestureRef.current || touchActiveRef.current) return;
    const el = targetRef.current;
    if (!el) return;
    const v = viewRef.current;
    const dpr = window.devicePixelRatio || 1;
    if (Math.abs(v.scale - 1) < SCALE_EPSILON) {
      clearCommittedLayout(el);
      const { transform, applied } = formatZoomTransform(v, 1, true, dpr);
      el.style.transform = transform;
      appliedRef.current = applied;
      optionsRef.current?.onViewChange?.();
      return;
    }
    let base = baseSizeRef.current;
    if (!base) {
      const geom = readBaseGeom(el);
      if (!geom || geom.w <= 0 || geom.h <= 0) return;
      base = { w: geom.w, h: geom.h };
      baseSizeRef.current = base;
    }
    const nextCommitted = computeCommittedScale(v.scale, base.w, base.h);
    if (Math.abs(nextCommitted - 1) < SCALE_EPSILON) {
      clearCommittedLayout(el);
      const { transform, applied } = formatZoomTransform(v, 1, true, dpr);
      el.style.transform = transform;
      appliedRef.current = applied;
      return;
    }
    el.style.width = `${base.w * nextCommitted}px`;
    el.style.height = `${base.h * nextCommitted}px`;
    el.style.maxWidth = 'none';
    el.style.maxHeight = 'none';
    el.style.flexShrink = '0';
    committedScaleRef.current = nextCommitted;
    const { transform, applied } = formatZoomTransform(v, nextCommitted, true, dpr);
    el.style.transform = transform;
    appliedRef.current = applied;
    optionsRef.current?.onViewChange?.();
  }, [clearCommittedLayout, readBaseGeom]);

  const scheduleCommit = useCallback(() => {
    if (!optionsRef.current?.commitScale) return;
    clearCommitTimer();
    commitTimerRef.current = window.setTimeout(commitScaleNow, COMMIT_SETTLE_MS);
  }, [clearCommitTimer, commitScaleNow]);

  const writeDomView = useCallback((v: ViewState, immediateReset = false) => {
    const previousScale = appliedRef.current.scale;
    const el = targetRef.current;
    if (el) {
      if (immediateReset && optionsRef.current?.commitScale && Math.abs(v.scale - 1) < SCALE_EPSILON && v.x === 0 && v.y === 0) {
        clearCommitTimer();
        clearCommittedLayout(el);
        el.style.transform = '';
        appliedRef.current = { ...IDENTITY_VIEW };
      } else {
        const { transform, applied } = formatZoomTransform(v, committedScaleRef.current, false);
        el.style.transform = transform;
        appliedRef.current = applied;
        scheduleCommit();
      }
    }
    if (scaleLabelRef.current) {
      scaleLabelRef.current.textContent = `${Math.round(v.scale * 100)}%`;
    }
    syncFlags(v);
    const options = optionsRef.current;
    // A write that keeps the on-screen scale is a pure pan, whether or not a scale was committed into layout
    // (Mermaid never commits, so its whole zoom lives in the transform).
    if (options?.onPan && el && appliedRef.current.scale === previousScale) options.onPan();
    else options?.onViewChange?.();
  }, [clearCommitTimer, clearCommittedLayout, scheduleCommit, syncFlags]);

  const applyTransformNow = useCallback(() => {
    if (rafRef.current !== null) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    writeDomView(viewRef.current, true);
  }, [writeDomView]);

  const scheduleApply = useCallback(() => {
    if (rafRef.current !== null) return;
    rafRef.current = requestAnimationFrame(() => {
      rafRef.current = null;
      writeDomView(viewRef.current, false);
    });
  }, [writeDomView]);

  useLayoutEffect(() => {
    const el = targetRef.current;
    if (el) {
      const v = viewRef.current;
      const c = committedScaleRef.current;
      const base = baseSizeRef.current;
      if (optionsRef.current?.commitScale && c !== 1 && base) {
        el.style.width = `${base.w * c}px`;
        el.style.height = `${base.h * c}px`;
        el.style.maxWidth = 'none';
        el.style.maxHeight = 'none';
        el.style.flexShrink = '0';
      }
      const settled = !!optionsRef.current?.commitScale && commitTimerRef.current === undefined && !draggingRef.current && !gestureRef.current && !touchActiveRef.current;
      const { transform, applied } = formatZoomTransform(v, c, settled, window.devicePixelRatio || 1);
      el.style.transform = transform;
      appliedRef.current = applied;
    }
    if (scaleLabelRef.current) {
      scaleLabelRef.current.textContent = `${Math.round(viewRef.current.scale * 100)}%`;
    }
  });

  const armSuppressBackdropClick = useCallback(() => {
    suppressBackdropClick.current = true;
    if (clearSuppressTimer.current !== undefined) window.clearTimeout(clearSuppressTimer.current);
    clearSuppressTimer.current = window.setTimeout(() => {
      clearSuppressTimer.current = undefined;
      suppressBackdropClick.current = false;
    }, 0);
  }, []);

  const getActualScale = useCallback((geom?: BaseGeom | null) => {
    const el = targetRef.current;
    if (!el) return 1;
    const nat = optionsRef.current?.naturalSize;
    const natW = nat?.width ?? (el instanceof HTMLImageElement ? el.naturalWidth : el instanceof HTMLCanvasElement ? el.width : 0);
    const natH = nat?.height ?? (el instanceof HTMLImageElement ? el.naturalHeight : el instanceof HTMLCanvasElement ? el.height : 0);
    const committed = committedScaleRef.current || 1;
    const cw = geom?.clientW ?? baseSizeRef.current?.w ?? (el.clientWidth / committed);
    const ch = geom?.clientH ?? baseSizeRef.current?.h ?? (el.clientHeight / committed);
    const sw = cw > 0 && natW > 0 ? natW / cw : 1;
    const sh = ch > 0 && natH > 0 ? natH / ch : 1;
    return Math.min(MAX_FIT_SCALE, Math.max(1, sw, sh));
  }, []);

  const maxScaleOf = useCallback((el: HTMLElement, geom: BaseGeom | null) => {
    const nat = optionsRef.current?.naturalSize;
    const committed = committedScaleRef.current || 1;
    const cw = geom?.clientW ?? baseSizeRef.current?.w ?? (el.clientWidth / committed);
    const rasterWidth = el instanceof HTMLImageElement ? el.naturalWidth : el instanceof HTMLCanvasElement ? el.width : 0;
    const fitCap = nat
      ? Math.min(MAX_FIT_SCALE, getActualScale(geom) * 2.5)
      : cw > 0 && rasterWidth > 0
        ? Math.min(MAX_FIT_SCALE, rasterWidth / cw)
        : MAX_SCALE;
    // Tiny pixel-art sprites (e.g. 16x16) need extra zoom headroom to reach a comfortable inspection size (~512px).
    const tinyCap = !nat && optionsRef.current?.maxScale && cw > 0 && cw < 32
      ? Math.min(MAX_PIXEL_SCALE, Math.ceil(512 / cw))
      : 0;
    return Math.max(optionsRef.current?.maxScale ?? MAX_SCALE, fitCap, tinyCap);
  }, [getActualScale]);

  const zoomBy = useCallback((factor: number, clientX?: number, clientY?: number, panX = 0, panY = 0) => {
    const el = targetRef.current;
    if (!el || !Number.isFinite(factor) || factor <= 0) return;
    const geom = readBaseGeom(el);
    const maxScale = maxScaleOf(el, geom);

    const cur = viewRef.current;
    const nextScale = Math.min(maxScale, Math.max(MIN_SCALE, cur.scale * factor));
    let next: ViewState;
    if (nextScale <= 1) {
      next = { scale: nextScale, x: 0, y: 0 };
    } else if (nextScale < cur.scale && cur.scale > 1) {
      const ratio = (nextScale - 1) / (cur.scale - 1);
      next = { scale: nextScale, x: (cur.x + panX) * ratio, y: (cur.y + panY) * ratio };
    } else if (!geom || cur.scale <= 0) {
      next = { ...cur, scale: nextScale };
    } else {
      const curCx = geom.cx + cur.x;
      const curCy = geom.cy + cur.y;
      const curW = geom.w * cur.scale;
      const curH = geom.h * cur.scale;
      const anchorX = clientX ?? curCx;
      const anchorY = clientY ?? curCy;
      const dx = Math.max(-curW / 2, Math.min(curW / 2, anchorX - curCx));
      const dy = Math.max(-curH / 2, Math.min(curH / 2, anchorY - curCy));
      const ratio = nextScale / cur.scale;
      next = {
        scale: nextScale,
        x: cur.x + dx * (1 - ratio) + panX,
        y: cur.y + dy * (1 - ratio) + panY,
      };
    }

    viewRef.current = next;
    scheduleApply();
  }, [maxScaleOf, readBaseGeom, scheduleApply]);

  useEffect(() => {
    cleanupDrag.current?.();
    cleanupDrag.current = null;
    draggingRef.current = false;
    touchActiveRef.current = false;
    gestureRef.current = null;
    clearCommitTimer();
    clearCommittedLayout(targetRef.current);
    clearBaseGeom();
    setDragging(false);
    viewRef.current = { ...IDENTITY_VIEW };
    applyTransformNow();
  }, [resetKey, applyTransformNow, clearBaseGeom, clearCommitTimer, clearCommittedLayout]);

  useEffect(() => () => {
    cleanupDrag.current?.();
    clearCommitTimer();
    clearBaseGeom();
    if (rafRef.current !== null) cancelAnimationFrame(rafRef.current);
    if (clearSuppressTimer.current !== undefined) window.clearTimeout(clearSuppressTimer.current);
  }, [clearBaseGeom, clearCommitTimer]);

  useEffect(() => {
    if (!surface) return;
    const touches = new Map<number, TouchPoint>();
    let touchMoved = false;
    let touchTracking = false;

    const detachTouchWindow = () => {
      if (!touchTracking) return;
      touchTracking = false;
      touchActiveRef.current = false;
      window.removeEventListener('pointermove', onTouchMove);
      window.removeEventListener('pointerup', onTouchEnd);
      window.removeEventListener('pointercancel', onTouchEnd);
    };

    const onWheel = (e: WheelEvent) => {
      if (optionsRef.current?.wheelMode === 'ctrl-only' && !e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      e.stopPropagation();
      // WebKit emits wheel events alongside a trackpad or touch pinch; the gesture handler already owns it.
      if (gestureRef.current) return;
      const speed = e.ctrlKey ? CTRL_WHEEL_ZOOM_SPEED : ZOOM_SPEED;
      zoomBy(Math.exp(-e.deltaY * speed), e.clientX, e.clientY);
    };

    // A finger pinch on a macOS touch display presses the page first (pointerdown, then pointercancel) and its gesture
    // events need not target the element under the fingers, so a small surface (an inline diagram) claims the pinch by
    // where that press landed; a trackpad pinch has no press and targets the element under the cursor.
    let press = { at: -1e9, inside: false };
    const onPressCapture = (e: PointerEvent) => {
      press = { at: e.timeStamp, inside: e.target instanceof Node && surface.contains(e.target) };
    };
    const ownsGesture = (e: WebKitGestureEvent): boolean => {
      if (e.target instanceof Node && surface.contains(e.target)) return true;
      if (press.inside && e.timeStamp - press.at < GESTURE_PRESS_MS) return true;
      const p = gesturePoint(e);
      // Hit-test rather than compare rectangles, so a card under an open lightbox never claims the lightbox's pinch.
      const hit = p ? document.elementFromPoint(p.x, p.y) : null;
      return !!hit && surface.contains(hit);
    };

    const onGestureStart = (ev: Event) => {
      const e = ev as WebKitGestureEvent;
      if (!ownsGesture(e)) return;
      e.preventDefault();
      e.stopPropagation();
      const scale = typeof e.scale === 'number' && Number.isFinite(e.scale) && e.scale > 0 ? e.scale : 1;
      gestureRef.current = { scale, point: gesturePoint(e) };
    };

    const onGestureChange = (ev: Event) => {
      const e = ev as WebKitGestureEvent;
      const g = gestureRef.current;
      if (!g) return;
      e.preventDefault();
      e.stopPropagation();
      if (typeof e.scale !== 'number' || !Number.isFinite(e.scale) || e.scale <= 0) return;
      const factor = e.scale / g.scale;
      const nextPoint = gesturePoint(e);
      const prevPoint = g.point;
      const anchor = prevPoint ?? nextPoint;
      const panX = prevPoint && nextPoint ? nextPoint.x - prevPoint.x : 0;
      const panY = prevPoint && nextPoint ? nextPoint.y - prevPoint.y : 0;
      g.scale = e.scale;
      if (nextPoint) g.point = nextPoint;
      zoomBy(factor, anchor?.x, anchor?.y, panX, panY);
    };

    const onGestureEnd = (ev: Event) => {
      if (!gestureRef.current) return;
      ev.preventDefault();
      ev.stopPropagation();
      gestureRef.current = null;
      scheduleCommit();
    };

    const onTouchDown = (e: PointerEvent) => {
      if (e.pointerType !== 'touch') return;
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY, startX: e.clientX, startY: e.clientY });
      if (touches.size >= 2) touchMoved = true;
      if (!touchTracking) {
        touchTracking = true;
        touchActiveRef.current = true;
        window.addEventListener('pointermove', onTouchMove);
        window.addEventListener('pointerup', onTouchEnd);
        window.addEventListener('pointercancel', onTouchEnd);
      }
    };

    const onTouchMove = (e: PointerEvent) => {
      if (e.pointerType !== 'touch') return;
      const prev = touches.get(e.pointerId);
      if (!prev) return;
      if (touches.size >= 2) {
        const entries = [...touches.entries()];
        const [idA, a] = entries[0]!;
        const [idB, b] = entries[1]!;
        if (e.pointerId !== idA && e.pointerId !== idB) {
          touches.set(e.pointerId, { ...prev, x: e.clientX, y: e.clientY });
          return;
        }
        const prevDist = Math.hypot(b.x - a.x, b.y - a.y);
        const prevMidX = (a.x + b.x) / 2;
        const prevMidY = (a.y + b.y) / 2;
        touches.set(e.pointerId, { ...prev, x: e.clientX, y: e.clientY });
        const na = touches.get(idA)!;
        const nb = touches.get(idB)!;
        const nextDist = Math.hypot(nb.x - na.x, nb.y - na.y);
        const nextMidX = (na.x + nb.x) / 2;
        const nextMidY = (na.y + nb.y) / 2;
        const factor = prevDist > 0 && nextDist > 0 ? nextDist / prevDist : 1;
        zoomBy(factor, prevMidX, prevMidY, nextMidX - prevMidX, nextMidY - prevMidY);
        return;
      }
      const dx = e.clientX - prev.x;
      const dy = e.clientY - prev.y;
      touches.set(e.pointerId, { ...prev, x: e.clientX, y: e.clientY });
      if (viewRef.current.scale <= 1) return;
      if (Math.abs(e.clientX - prev.startX) > 2 || Math.abs(e.clientY - prev.startY) > 2) touchMoved = true;
      const cur = viewRef.current;
      viewRef.current = { ...cur, x: cur.x + dx, y: cur.y + dy };
      scheduleApply();
    };

    const onTouchEnd = (e: PointerEvent) => {
      if (e.pointerType !== 'touch' || !touches.delete(e.pointerId)) return;
      if (touches.size === 0) {
        detachTouchWindow();
        if (touchMoved) armSuppressBackdropClick();
        touchMoved = false;
        scheduleCommit();
      }
    };

    const onBlur = () => {
      gestureRef.current = null;
      touches.clear();
      detachTouchWindow();
      touchMoved = false;
      clearBaseGeom();
      scheduleCommit();
    };

    surface.addEventListener('wheel', onWheel, { passive: false });
    // Window capture phase: runs before the desktop shell's window-zoom pinch handler (apps/desktop/src/init.js)
    window.addEventListener('pointerdown', onPressCapture, { capture: true, passive: true });
    window.addEventListener('gesturestart', onGestureStart, { capture: true, passive: false });
    window.addEventListener('gesturechange', onGestureChange, { capture: true, passive: false });
    window.addEventListener('gestureend', onGestureEnd, { capture: true, passive: false });
    surface.addEventListener('pointerdown', onTouchDown);
    window.addEventListener('blur', onBlur);
    window.addEventListener('resize', clearBaseGeom);
    return () => {
      gestureRef.current = null;
      touches.clear();
      detachTouchWindow();
      clearBaseGeom();
      surface.removeEventListener('wheel', onWheel);
      window.removeEventListener('pointerdown', onPressCapture, { capture: true });
      window.removeEventListener('gesturestart', onGestureStart, { capture: true });
      window.removeEventListener('gesturechange', onGestureChange, { capture: true });
      window.removeEventListener('gestureend', onGestureEnd, { capture: true });
      surface.removeEventListener('pointerdown', onTouchDown);
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('resize', clearBaseGeom);
    };
  }, [surface, zoomBy, scheduleApply, scheduleCommit, armSuppressBackdropClick, clearBaseGeom]);

  const onPointerDown = useCallback((e: ReactPointerEvent<HTMLElement>) => {
    if (e.pointerType === 'touch' || e.button !== 0 || viewRef.current.scale <= 1) return;
    e.preventDefault();
    const startX = e.clientX;
    const startY = e.clientY;
    const originX = viewRef.current.x;
    const originY = viewRef.current.y;
    let moved = false;
    draggingRef.current = true;
    setDragging(true);
    const onMove = (ev: PointerEvent) => {
      const dx = ev.clientX - startX;
      const dy = ev.clientY - startY;
      if (Math.abs(dx) > 2 || Math.abs(dy) > 2) moved = true;
      const cur = viewRef.current;
      viewRef.current = { ...cur, x: originX + dx, y: originY + dy };
      scheduleApply();
    };
    const cleanup = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onUp);
    };
    const onUp = () => {
      cleanupDrag.current = null;
      draggingRef.current = false;
      setDragging(false);
      if (moved) armSuppressBackdropClick();
      cleanup();
      scheduleCommit();
    };
    cleanupDrag.current = cleanup;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onUp);
  }, [scheduleApply, scheduleCommit, armSuppressBackdropClick]);

  const reset = useCallback(() => {
    clearCommitTimer();
    clearCommittedLayout(targetRef.current);
    clearBaseGeom();
    viewRef.current = { ...IDENTITY_VIEW };
    applyTransformNow();
  }, [applyTransformNow, clearBaseGeom, clearCommitTimer, clearCommittedLayout]);

  const zoomIn = useCallback(() => zoomBy(ZOOM_STEP), [zoomBy]);
  const zoomOut = useCallback(() => zoomBy(1 / ZOOM_STEP), [zoomBy]);
  const zoomTo = useCallback((nextScale: number, clientX?: number, clientY?: number) => {
    const cur = viewRef.current.scale;
    if (cur <= 0 || !Number.isFinite(nextScale) || nextScale <= 0) return;
    zoomBy(nextScale / cur, clientX, clientY);
  }, [zoomBy]);

  const getScale = useCallback(() => viewRef.current.scale, []);
  const getMaxScale = useCallback(() => {
    const el = targetRef.current;
    return el ? maxScaleOf(el, readBaseGeom(el)) : MAX_SCALE;
  }, [maxScaleOf, readBaseGeom]);
  const isTransformed = useCallback(() => flagsOf(viewRef.current).transformed, []);

  const consumeDrag = useCallback(() => {
    if (!suppressBackdropClick.current) return false;
    suppressBackdropClick.current = false;
    return true;
  }, []);

  const onBackdropClick = useCallback((onClose: () => void) => () => {
    if (consumeDrag()) return;
    onClose();
  }, [consumeDrag]);

  return useMemo(() => ({
    imgRef: targetRef as RefObject<HTMLImageElement | null>,
    targetRef,
    scaleLabelRef,
    surfaceRef: setSurface,
    transformed: flags.transformed,
    canPan: flags.canPan,
    zoomed: flags.zoomed,
    dragging,
    onPointerDown,
    reset,
    zoomIn,
    zoomOut,
    zoomTo,
    getScale,
    getMaxScale,
    isTransformed,
    getActualScale,
    consumeDrag,
    onBackdropClick,
  }), [flags, dragging, onPointerDown, reset, zoomIn, zoomOut, zoomTo, getScale, getMaxScale, isTransformed, getActualScale, consumeDrag, onBackdropClick]);
}

// Full-shell image preview, portaled into the shell layer (same home as Popover, so theme tokens and the shell's
// positioning context apply). The image starts within `--lightbox-max-h` / `--lightbox-max-w` so it keeps breathing
// room around the scrim; wheel or pinch zooms smoothly on the GPU and commits the settled size into layout so
// WebView2 and WebKit re-rasterize sharp (and honour nearest-neighbor pixel-art display). Right-click opens the shell's
// image menu (Copy image, Display mode: Linear / Nearest, plus file actions when available).
export function Lightbox({ src, retry, name, mimeType, path, line, openInEditor, onClose }: {
  // A path-only image can open before the host has a URL. Its card owns the request and any retry.
  src: string | undefined;
  retry?: () => void;
  name?: string;
  mimeType?: string;
  path?: string;
  line?: number;
  openInEditor?: () => void;
  onClose: () => void;
}) {
  useLocale();
  // A shared setting: every picture keeps the scaling last chosen from any image menu
  const rendering = useImageRendering();
  const detail = useSharpOverlay(COMMIT_SETTLE_MS);
  const zoom = useImageZoom(src, { commitScale: true, maxScale: LIGHTBOX_MAX_SCALE, onViewChange: detail.schedule, onPan: detail.move });
  const [result, setResult] = useState<{ src: string; failed: boolean }>();
  const current = result?.src === src ? result : undefined;
  const failed = current?.failed || !!retry;
  const [popup, setPopup] = useState<HTMLDivElement | null>(null);
  const popupRef = useCallback((el: HTMLDivElement | null) => {
    setPopup(el);
    zoom.surfaceRef(el);
  }, [zoom.surfaceRef]);
  useEffect(() => { detail.clear(); }, [src, rendering, detail.clear]);
  detail.redrawRef.current = () => {
    const canvas = detail.detailRef.current;
    const image = zoom.imgRef.current;
    if (!canvas || !image || !popup || !image.complete || !image.naturalWidth || !image.naturalHeight) return;
    drawSharpOverlay({
      detail: canvas, base: image, view: popup, host: popup, image,
      size: { width: image.naturalWidth, height: image.naturalHeight },
      // The <img> is rasterized at its layout size; only a transform scale on top of that (a zoom not yet committed,
      // or one past the commit cap) stretches it, which is where drawing from the original pixels pays off.
      sharpPerUnit: (image.offsetWidth * (window.devicePixelRatio || 1)) / image.naturalWidth,
      pixelated: rendering === 'nearest',
    });
  };

  return <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Popup
        ref={popupRef}
        aria-label={name ?? t('common.image')}
        onScrimClick={zoom.onBackdropClick(onClose)}
        className="absolute inset-0 z-40 flex touch-none items-center justify-center overflow-hidden bg-scrim p-page"
      >
        {failed ? (
          // The card and viewer can both fail on the same URL. Clear both errors with a single retry.
          <Button className="bg-bg-0" onClick={() => { setResult(undefined); retry?.(); }}>{t('common.retry')}</Button>
        ) : !current && (
          <span role="status" aria-label={t('attach.loading')} className="pointer-events-none absolute">
            <LoaderCircle className="size-icon-ctl animate-spin live-spin text-fg-3" />
          </span>
        )}
        {src && !failed && <ImageMenu
          src={src}
          mimeType={mimeType}
          path={path}
          line={line}
          openInEditor={openInEditor}
          onRevealInTree={onClose}
          rendering={rendering}
          onRenderingChange={setImageRendering}
        >
          <img
            ref={zoom.imgRef}
            src={src}
            alt={name ?? t('common.image')}
            title={name}
            draggable={false}
            data-image-rendering={rendering}
            onClick={e => e.stopPropagation()}
            onDoubleClick={e => { e.stopPropagation(); zoom.reset(); }}
            onLoad={() => { setResult({ src, failed: false }); detail.schedule(); }}
            onError={() => setResult({ src, failed: true })}
            onPointerDown={zoom.onPointerDown}
            className={cn(
              'max-h-(--lightbox-max-h) max-w-(--lightbox-max-w) rounded-md object-contain shadow-pop select-none',
              rendering === 'nearest' && '[image-rendering:pixelated]',
              zoom.canPan && (zoom.dragging ? 'cursor-grabbing' : 'cursor-grab'),
            )}
          />
        </ImageMenu>}
        <canvas ref={detail.detailRef} aria-hidden className="pointer-events-none absolute hidden" />
      </Dialog.Popup>
    </Dialog.Portal>
  </Dialog.Root>;
}
