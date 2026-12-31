import { useImperativeHandle, useLayoutEffect, useRef, useState, type AnimationEvent, type CSSProperties, type HTMLAttributes, type ReactNode, type Ref } from 'react';
import { flushSync } from 'react-dom';
import { cn } from './cn';
import { cssTimeVar } from './cssTime';
import { FOLD_MOTION_MS } from './foldMotion';
import { railStep } from './railStep';
import { isPaneResizing, onPaneResizeEnd } from './paneResize';

type Anchor = { x: number; top: number; bottom: number };
// `step`: the list entrance step (`--row-enter-step`, set by Row) of the row a new segment leads to, so motion.css
// draws the segment down to that row just before it fades in; the terminal segment counts as one step after its row
type Segment = Anchor & { terminal: boolean; step?: number };

// Where an icon's painted centerline starts and ends, in its own viewBox units, by what decides it (its shapes and
// stroke): the scan is hundreds of hit tests per icon, and a long process opened by hand mounts hundreds of rows that
// share a handful of icons. Emptied past ICON_CACHE_MAX, so no catalog of icon markup can grow without bound
const iconCache = new Map<string, Anchor>();
// Per-element cache skipping svg.innerHTML + getComputedStyle(svg) on repeat measures; invalidated on SVG DOM mutations
const svgAnchorCache = new WeakMap<SVGSVGElement, Anchor>();
const ICON_CACHE_MAX = 256;
const GEOMETRY_STEP = 0.125;
const COORDINATE_PRECISION = 100;

function iconAnchor(svg: SVGSVGElement): Anchor | null {
  const rect = svg.getBoundingClientRect();
  if (!rect.width || !rect.height) return null;
  const fallback = { x: rect.left + rect.width / 2, top: rect.top, bottom: rect.bottom };
  if (typeof DOMPoint === 'undefined' || typeof SVGGeometryElement === 'undefined'
    || typeof svg.getScreenCTM !== 'function' || !svg.viewBox?.baseVal) return fallback;

  try {
    const box = svg.viewBox.baseVal;
    if (!box.width || !box.height) return fallback;
    let cached = svgAnchorCache.get(svg);
    if (!cached) {
      const style = getComputedStyle(svg);
      const signature = `${svg.innerHTML}|${svg.getAttribute('viewBox')}|${style.strokeWidth}|${style.strokeLinecap}|${style.strokeLinejoin}|${style.stroke === 'none'}|${style.fill === 'none'}`;
      cached = iconCache.get(signature);
      if (!cached) {
        const x = box.x + box.width / 2;
        const svgMatrix = svg.getCTM();
        const shapes = [...svg.querySelectorAll('*')]
          .filter((shape): shape is SVGGeometryElement => shape instanceof SVGGeometryElement)
          .map(shape => {
            const shapeStyle = getComputedStyle(shape);
            return {
              shape,
              matrix: svgMatrix && shape.getCTM()?.inverse().multiply(svgMatrix),
              fill: shapeStyle.fill !== 'none',
              stroke: shapeStyle.stroke !== 'none',
            };
          });
        let top: number | undefined;
        let bottom: number | undefined;
        // Painted centerline intersections attach to open outlines such as Brain
        // and Pencil; the SVG bounding box alone leaves visible gaps on these icons.
        for (let y = box.y; y <= box.y + box.height; y += GEOMETRY_STEP) {
          if (!shapes.some(({ shape, matrix, fill, stroke }) => {
            const point = matrix ? new DOMPoint(x, y).matrixTransform(matrix) : new DOMPoint(x, y);
            return (stroke && shape.isPointInStroke(point)) || (fill && shape.isPointInFill(point));
          })) continue;
          top ??= y;
          bottom = y;
        }
        cached = { x, top: top ?? box.y, bottom: bottom ?? box.y + box.height };
        if (iconCache.size >= ICON_CACHE_MAX) iconCache.clear();
        iconCache.set(signature, cached);
      }
      svgAnchorCache.set(svg, cached);
    }
    const matrix = svg.getScreenCTM();
    if (!matrix) return fallback;
    const top = new DOMPoint(cached.x, cached.top).matrixTransform(matrix);
    const bottom = new DOMPoint(cached.x, cached.bottom).matrixTransform(matrix);
    return { x: bottom.x, top: top.y, bottom: bottom.y };
  } catch {
    // Detached SVGs and DOM-only test renderers may expose incomplete geometry APIs.
    return fallback;
  }
}

// The entrance step of the row holding `lead`, while that row is entering as part of a result list
function entranceStep(lead: Element | undefined): number | undefined {
  const row = lead?.parentElement;
  const step = row?.classList.contains('process-row-enter') ? row.style.getPropertyValue('--row-enter-step') : '';
  return step === '' ? undefined : Number(step);
}

// Ends the draw: `data-entered` keeps the segment out of the head row's fade rule, whose animation would otherwise
// start from transparent once `data-enter` is gone. Removed rather than kept, since a hidden webview replays every
// CSS animation on its return; React leaves both attributes alone as long as the segment's step does not change
function endDraw(event: AnimationEvent<HTMLSpanElement>) {
  if (event.animationName !== 'acp-rail-draw') return;
  event.currentTarget.removeAttribute('data-enter');
  event.currentTarget.setAttribute('data-entered', '');
}

function leadAnchor(lead: Element): Anchor | null {
  const svg = lead.matches('svg') ? lead as SVGSVGElement : lead.querySelector<SVGSVGElement>('svg');
  if (svg) return iconAnchor(svg);
  const content = lead.firstElementChild ?? lead;
  const rect = content.getBoundingClientRect();
  return rect.width && rect.height
    ? { x: rect.left + rect.width / 2, top: rect.top, bottom: rect.bottom }
    : null;
}

export interface ConnectedRailProps extends HTMLAttributes<HTMLDivElement> {
  children?: ReactNode;
  ref?: Ref<HTMLDivElement>;
  enabled?: boolean;
  className?: string;
  /** Select lead elements owned by this rail; nested rails are always excluded. */
  selector?: string;
  /** Result rails end at the last row, before its optional full-width output. */
  endAtLastRow?: boolean;
  /** Flat file lists change their clip height without moving the rows inside it. */
  fixedRows?: boolean;
}

const stepAfter = (step: number | undefined) => step === undefined ? undefined : step + 1;

const DEFAULT_GROW_MS = 220;
const DEFAULT_CLOSE_MS = 320;

interface RailHandle {
  read: () => Segment[] | null;
  fixed?: {
    root: HTMLElement; width: number; last: Element; bottom: number;
    project: (height: number, closing: boolean) => Segment[];
  };
  // Cached head-icon coordinates for single-lead body rails during horizontal splitter drags,
  // avoiding getBoundingClientRect() + getScreenCTM() per rail on every drag frame while invalidating
  // immediately if the head row wraps or changes height.
  dragHead?: { lead: Element; head: Element | null; headHeight: number; leadTop: number; leadHeight: number; x: number; top: number; step?: number };
  // Returns a state-commit thunk only when segment structure changed (batched into one flushSync pre-paint);
  // imperative geometry updates return void and skip React reconciliation completely.
  apply: (next: Segment[] | null) => (() => void) | void;
}

// Shared module-level ResizeObserver, window.resize listener, and rAF scheduler so all mounted rails
// measure post-layout (pre-paint) and batch their DOM geometry reads (Phase 1) before writing any
// inline styles or structural segment commits (Phase 2/3), avoiding O(N) dirty-DOM forced layouts.
const roTargets = new Map<Element, Set<RailHandle>>();
let sharedRO: ResizeObserver | null | undefined;
const scheduledRails = new Set<RailHandle>();
let scheduledFrame: number | undefined;
const resizeHandles = new Set<RailHandle>();
const dragFastRails = new Set<RailHandle>();
let subscribedRailEnd = false;

// Per-.acp-shell token cache avoiding getComputedStyle() per rail for --dur-close, --rail-grow-duration, and --rail-end-inset.
interface ShellRailTokens {
  durClose?: number;
  growDuration?: number;
  defaultEndInset?: number;
  thoughtEndInset?: number;
}
const shellTokenCache = new WeakMap<Element, ShellRailTokens>();
const observedTokenShells = new WeakSet<Element>();

function shellTokensFor(root: HTMLElement): ShellRailTokens {
  const scope = root.closest('.acp-shell') ?? (typeof document !== 'undefined' ? document.documentElement : root);
  let entry = shellTokenCache.get(scope);
  if (!entry) {
    entry = {};
    shellTokenCache.set(scope, entry);
    if (!observedTokenShells.has(scope) && typeof MutationObserver !== 'undefined') {
      observedTokenShells.add(scope);
      const mo = new MutationObserver(() => { shellTokenCache.delete(scope); });
      mo.observe(scope, { attributes: true, attributeFilter: ['data-density', 'data-motion', 'data-theme', 'data-skin', 'class', 'style'] });
    }
  }
  return entry;
}

function readDurClose(root: HTMLElement): number {
  const inline = root.style.getPropertyValue('--dur-close').trim();
  if (inline) return cssTimeVar(root, '--dur-close', DEFAULT_CLOSE_MS) || DEFAULT_CLOSE_MS;
  const tokens = shellTokensFor(root);
  return (tokens.durClose ??= cssTimeVar(root, '--dur-close', DEFAULT_CLOSE_MS) || DEFAULT_CLOSE_MS);
}

function readGrowDuration(root: HTMLElement): number {
  const inline = root.style.getPropertyValue('--rail-grow-duration').trim();
  if (inline) return cssTimeVar(root, '--rail-grow-duration', DEFAULT_GROW_MS) || DEFAULT_GROW_MS;
  const tokens = shellTokensFor(root);
  return (tokens.growDuration ??= cssTimeVar(root, '--rail-grow-duration', DEFAULT_GROW_MS) || DEFAULT_GROW_MS);
}

function readEndInset(root: HTMLElement): number {
  const inline = root.style.getPropertyValue('--rail-end-inset').trim();
  if (inline) return Number.parseFloat(inline) || 0;
  const tokens = shellTokensFor(root);
  if (root.classList.contains('thought-row')) {
    return (tokens.thoughtEndInset ??= Number.parseFloat(getComputedStyle(root).getPropertyValue('--rail-end-inset')) || 0);
  }
  return (tokens.defaultEndInset ??= Number.parseFloat(getComputedStyle(root).getPropertyValue('--rail-end-inset')) || 0);
}

let observingRO = false;

function flushRails(handles: Iterable<RailHandle>, syncCommit: boolean) {
  const list = [...handles];
  if (!list.length) return;
  const results = list.map(handle => [handle, handle.read()] as const);
  const commits: (() => void)[] = [];
  for (const [handle, next] of results) {
    const commit = handle.apply(next);
    if (commit) commits.push(commit);
  }
  if (!commits.length) return;
  if (syncCommit) {
    flushSync(() => { for (const commit of commits) commit(); });
  } else {
    for (const commit of commits) commit();
  }
}

function getSharedRO(): ResizeObserver | null {
  if (sharedRO !== undefined) return sharedRO;
  if (typeof ResizeObserver === 'undefined') return (sharedRO = null);
  sharedRO = new ResizeObserver(entries => {
    const dirty = new Set<RailHandle>();
    for (const entry of entries) {
      const set = roTargets.get(entry.target);
      if (!set) continue;
      for (const handle of set) {
        if (handle.fixed && entry.target !== handle.fixed.root) handle.fixed = undefined;
        if (handle.dragHead && (entry.target === handle.dragHead.lead || entry.target === handle.dragHead.head)) {
          handle.dragHead = undefined;
        }
        scheduledRails.delete(handle);
        dirty.add(handle);
      }
    }
    flushRails(dirty, !observingRO);
  });
  return sharedRO;
}

function observeResize(el: Element, handle: RailHandle) {
  const ro = getSharedRO();
  if (!ro) return;
  let set = roTargets.get(el);
  if (!set) {
    set = new Set();
    roTargets.set(el, set);
    const prev = observingRO;
    observingRO = true;
    try { ro.observe(el); } finally { observingRO = prev; }
  }
  set.add(handle);
}

// Schedule a guaranteed post-layout, pre-paint ResizeObserver pass for `el` on the current frame without
// reading dirty layout during React commit. Falls back synchronously when ResizeObserver is unavailable.
function reobserveResize(el: Element, handle: RailHandle) {
  const ro = getSharedRO();
  if (!ro) {
    handle.apply(handle.read())?.();
    return;
  }
  let set = roTargets.get(el);
  if (!set) {
    set = new Set();
    roTargets.set(el, set);
    set.add(handle);
    const prev = observingRO;
    observingRO = true;
    try { ro.observe(el); } finally { observingRO = prev; }
    return;
  }
  set.add(handle);
  const prev = observingRO;
  observingRO = true;
  try {
    ro.unobserve(el);
    ro.observe(el);
  } finally {
    observingRO = prev;
  }
}

function unobserveResize(el: Element, handle: RailHandle) {
  const set = roTargets.get(el);
  if (!set) return;
  set.delete(handle);
  if (!set.size) {
    roTargets.delete(el);
    sharedRO?.unobserve(el);
  }
}

function scheduleRail(handle: RailHandle) {
  handle.fixed = undefined;
  if (typeof requestAnimationFrame !== 'function') {
    const commit = handle.apply(handle.read());
    commit?.();
    return;
  }
  scheduledRails.add(handle);
  if (scheduledFrame !== undefined) return;
  scheduledFrame = requestAnimationFrame(() => {
    scheduledFrame = undefined;
    const batch = [...scheduledRails];
    scheduledRails.clear();
    flushRails(batch, true);
  });
}

function unscheduleRail(handle: RailHandle) {
  scheduledRails.delete(handle);
}

function onWindowResize() {
  for (const handle of resizeHandles) scheduleRail(handle);
}

function addWindowResize(handle: RailHandle) {
  if (!resizeHandles.size && typeof window !== 'undefined') window.addEventListener('resize', onWindowResize);
  resizeHandles.add(handle);
}

function removeWindowResize(handle: RailHandle) {
  resizeHandles.delete(handle);
  if (!resizeHandles.size && typeof window !== 'undefined') window.removeEventListener('resize', onWindowResize);
}

// Motion-off and reduced-motion settings snap the rail instead of easing it.
function motionDisabled(root: HTMLElement): boolean {
  return typeof requestAnimationFrame !== 'function' || !!root.closest('[data-motion="none"]')
    || (typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches);
}

// --rail-length drives the segment height in CSS; the line and terminal dot follow it.
// The value is written imperatively and eased in JS: a CSS transition retargeted every
// frame either stalls (main-thread properties restart from their original value) or
// runs on the compositor out of step with anything that does not, so neither can keep
// the line attached to a panel that is still opening or to text that is still streaming.
// Only endpoints are measured here; new text is never buffered for rail animation.
export function ConnectedRail({ ref: forwardedRef, children, enabled = true, className, selector = '.row-lead:not(.row-lead-empty)', endAtLastRow = false, fixedRows = false, ...rest }: ConnectedRailProps) {
  const ref = useRef<HTMLDivElement>(null);
  useImperativeHandle(forwardedRef, () => ref.current!, []);
  const observedLeads = useRef<Set<Element> | null>(null);
  const [segments, setSegments] = useState<Segment[]>([]);
  const segmentsRef = useRef<Segment[]>([]);
  const handleRef = useRef<RailHandle | null>(null);
  const spans = useRef<(HTMLSpanElement | null)[]>([]);
  const lengths = useRef<number[]>([]);
  const targetsRef = useRef<number[]>([]);
  // A segment stays unsettled until its first painted frame lands, so a synchronous layout cascade on mount
  // (e.g. a child CommandPrompt cutting its text in useLayoutEffect) snaps to the final height instead of easing
  // from the pre-cut height measured in the first commit pass.
  const settled = useRef<boolean[]>([]);
  const growFrame = useRef<number | undefined>(undefined);
  const lastTick = useRef(0);
  // Until when a body rail follows its opening panel instead of easing after it
  const followUntil = useRef(0);
  const settleFrame = useRef<number | undefined>(undefined);
  // A rail switched off as its panel closes retracts with the panel instead of vanishing on the first frame of
  // the close: for --dur-close it keeps measuring (its own inert rows included, bottoms clamped to the shrinking
  // root), follows without easing and fades out, then drops
  // Switched during render, so the segments are never unmounted for the frame in between (their length lives in inline style)
  const [retracting, setRetracting] = useState(false);
  const [wasEnabled, setWasEnabled] = useState(enabled);
  if (wasEnabled !== enabled) {
    setWasEnabled(enabled);
    setRetracting(!enabled && segments.length > 0);
  }
  const retractingRef = useRef(retracting);
  retractingRef.current = retracting;
  useLayoutEffect(() => {
    const root = ref.current;
    if (!retracting) return;
    if (!root || motionDisabled(root)) { setRetracting(false); return; }
    const timer = setTimeout(() => setRetracting(false), readDurClose(root));
    return () => clearTimeout(timer);
  }, [retracting]);
  const drawn = enabled || retracting;

  // Apply measured positions and drive --rail-length imperatively so ResizeObserver updates land before paint
  // without a React commit or extra rAF lag. Non-terminal segments bridge two visible icons and stay attached to
  // both as nested folds open or close; terminal segments ease only while growing (streaming text / opening output)
  // and snap when shrinking so the line and end dot never poke past the content onto following rows.
  const syncGeometry = useRef((next: Segment[]) => {
    const root = ref.current;
    if (!root) return;
    const write = (index: number, value: number) => {
      lengths.current[index] = value;
      spans.current[index]?.style.setProperty('--rail-length', String(value));
    };
    lengths.current.length = next.length;
    targetsRef.current.length = next.length;
    settled.current.length = next.length;
    // A body rail ends at the panel's own bottom edge, already on the fold's curve: easing towards it lagged behind the
    // card and kept laying the transcript out for as long again after the fold had stopped
    const snap = motionDisabled(root) || retractingRef.current || isPaneResizing() || performance.now() < followUntil.current;
    let pending = false;
    let fresh = false;
    next.forEach((segment, index) => {
      const span = spans.current[index];
      if (span) {
        span.style.left = `${segment.x}px`;
        span.style.top = `${segment.top}px`;
      }
      const target = segment.bottom - segment.top;
      targetsRef.current[index] = target;
      const current = lengths.current[index];
      if (current === undefined || !settled.current[index] || snap || !segment.terminal || target <= current) {
        write(index, target);
        if (snap) settled.current[index] = true;
        else if (!settled.current[index]) fresh = true;
      } else if (current !== target) {
        pending = true;
      }
    });
    if (fresh && settleFrame.current === undefined && typeof requestAnimationFrame === 'function') {
      settleFrame.current = requestAnimationFrame(() => {
        settleFrame.current = undefined;
        settled.current.fill(true, 0, targetsRef.current.length);
      });
    }
    if (!pending) {
      if (growFrame.current !== undefined) {
        cancelAnimationFrame(growFrame.current);
        growFrame.current = undefined;
      }
      return;
    }
    if (growFrame.current !== undefined) return;
    // Both ends read performance.now(): the rAF timestamp is the frame's start, which on a busy main thread
    // lies before the call that scheduled it. The loop reads live targetsRef so streaming updates never restart it.
    // Read cached --rail-grow-duration once on loop start rather than calling getComputedStyle every frame.
    const duration = readGrowDuration(root);
    const tau = duration / 4;
    lastTick.current = performance.now();
    const tick = () => {
      growFrame.current = undefined;
      const host = ref.current;
      if (!host) return;
      settled.current.fill(true, 0, targetsRef.current.length);
      const now = performance.now();
      const elapsed = now - lastTick.current;
      lastTick.current = now;
      let busy = false;
      targetsRef.current.forEach((target, index) => {
        const current = lengths.current[index];
        if (current === undefined || current === target) return;
        const nextLength = target < current ? target : railStep(current, target, elapsed, tau);
        write(index, nextLength);
        if (nextLength !== target) busy = true;
      });
      if (busy) growFrame.current = requestAnimationFrame(tick);
    };
    growFrame.current = requestAnimationFrame(tick);
  });

  useLayoutEffect(() => {
    if (drawn) syncGeometry.current(segmentsRef.current);
  }, [segments, drawn, retracting]);

  // Body-only rails (Disclosure rail="body": `:scope > button > .row-lead` / `:scope > div > .action-row > .row-lead`)
  // only own their head row's icon; streaming prose mutations in the body never add or remove leads.
  const headOnly = selector.startsWith(':scope > ');
  const liveProps = useRef({ drawn, retracting, selector, endAtLastRow, fixedRows, headOnly });
  liveProps.current = { drawn, retracting, selector, endAtLastRow, fixedRows, headOnly };

  const getHandle = () => {
    if (handleRef.current) return handleRef.current;
    const handle: RailHandle = {
      read: () => {
        const root = ref.current;
        if (!root) return null;
        const { drawn: isDrawn, retracting: isRetracting, selector: sel, endAtLastRow: endLast, fixedRows: flat, headOnly: isHeadOnly } = liveProps.current;
        // Fast-path during horizontal pane drags for body-only rails: the left-aligned head icon stays put
        // while only the body height changes, so skip getBoundingClientRect() + getScreenCTM() per frame
        // and reconcile once when the drag ends.
        const dh = handle.dragHead;
        if (isPaneResizing() && isDrawn && !isRetracting && isHeadOnly && dh?.lead.isConnected && segmentsRef.current.length === 1) {
          const leadEl = dh.lead as HTMLElement;
          const headEl = dh.head as HTMLElement | null;
          if ((!headEl || (headEl.isConnected && headEl.offsetHeight === dh.headHeight))
            && leadEl.offsetTop === dh.leadTop && leadEl.offsetHeight === dh.leadHeight) {
            const clip = root.clientHeight;
            if (!clip) return null;
            const bottom = Math.round((clip - readEndInset(root)) * COORDINATE_PRECISION) / COORDINATE_PRECISION;
            dragFastRails.add(handle);
            if (!subscribedRailEnd) {
              subscribedRailEnd = true;
              onPaneResizeEnd(() => {
                if (!dragFastRails.size) return;
                for (const h of dragFastRails) { h.dragHead = undefined; scheduleRail(h); }
                dragFastRails.clear();
              });
            }
            return bottom > dh.top
              ? [{ x: dh.x, top: dh.top, bottom, terminal: true, step: dh.step }]
              : [];
          }
        }
        handle.dragHead = undefined;
        // A disabled or inert rail reads no geometry: every read forces a layout, and a closed row's rail mounts disabled
        const hidden = !!root.closest('[inert]');
        const origin = isDrawn && !hidden ? root.getBoundingClientRect() : undefined;
        // A flat file list only uncovers more rows. Keep the measured SVG endpoints relative to
        // the root, but reapply fractional scaling and the closing clip on every animation frame.
        const cached = handle.fixed;
        if (flat && cached && origin?.height && origin.width === cached.width && cached.last.isConnected
          && cached.last.getBoundingClientRect().bottom - origin.top === cached.bottom) {
          return cached.project(origin.height, isRetracting);
        }
        handle.fixed = undefined;
        const prevLeads = observedLeads.current;
        const singleLead = liveProps.current.headOnly && prevLeads?.size === 1 ? prevLeads.values().next().value : undefined;
        let leads: Element[];
        if (isPaneResizing() && origin && origin.width && origin.height && singleLead?.isConnected
          && (isRetracting || !singleLead.closest('[inert]'))) {
          leads = [singleLead];
        } else {
          leads = origin && origin.width && origin.height
            ? [...root.querySelectorAll(sel)].filter(lead => lead.closest('.connected-rail') === root && (isRetracting || !lead.closest('[inert]')))
            : [];
          const currentLeads = leads.length ? new Set<Element>(leads) : null;
          if (prevLeads) {
            for (const lead of prevLeads) {
              if (!currentLeads?.has(lead)) unobserveResize(lead, handle);
            }
          }
          if (currentLeads) {
            for (const lead of currentLeads) {
              if (!prevLeads?.has(lead)) observeResize(lead, handle);
            }
          }
          observedLeads.current = currentLeads;
        }
        if (!origin || !leads.length) {
          // Under a closing ancestor or a hidden view (zero box) the rail stays as drawn
          if (isDrawn && (hidden || !origin?.width || !origin?.height)) return null;
          return [];
        }
        const anchored = leads.flatMap(lead => { const icon = leadAnchor(lead); return icon ? [{ lead, icon }] : []; });
        const icons = anchored.map(({ icon }) => icon);
        const scaleX = root.offsetWidth ? origin.width / root.offsetWidth : 1;
        const round = (value: number) => Math.round(value * COORDINATE_PRECISION) / COORDINATE_PRECISION;
        const endInset = readEndInset(root);
        const lastRow = endLast ? leads.at(-1)?.parentElement : undefined;
        const bottom = lastRow ? lastRow.getBoundingClientRect().bottom - origin.top : undefined;
        const steps = anchored.map(({ lead }, index) => index < icons.length - 1
          ? entranceStep(anchored[index + 1]!.lead) : stepAfter(entranceStep(lead)));
        const project = (height: number, closing: boolean) => {
          const scaleY = root.offsetHeight ? height / root.offsetHeight : 1;
          const top = root.clientTop, left = root.clientLeft, clip = root.clientHeight;
          return icons.map((icon, index) => ({
            x: round((icon.x - origin.left) / scaleX - left),
            top: round((icon.bottom - origin.top) / scaleY - top),
            bottom: round(Math.min(index < icons.length - 1
              ? (icons[index + 1]!.top - origin.top) / scaleY - top
              : (bottom !== undefined ? bottom / scaleY - top : clip) - endInset,
            // A retracting rail never reaches past its shrinking root.
            closing ? clip - endInset : Infinity)),
            terminal: index === icons.length - 1,
            step: steps[index],
          })).filter(segment => segment.bottom > segment.top);
        };
        if (flat && lastRow && bottom !== undefined) handle.fixed = { root, width: origin.width, last: lastRow, bottom, project };
        const result = project(origin.height, isRetracting);
        if (isHeadOnly && !isRetracting && result.length === 1 && leads.length === 1) {
          const leadEl = leads[0]! as HTMLElement;
          const headEl = leadEl.parentElement;
          handle.dragHead = {
            lead: leadEl,
            head: headEl,
            headHeight: headEl?.offsetHeight ?? 0,
            leadTop: leadEl.offsetTop,
            leadHeight: leadEl.offsetHeight,
            x: result[0]!.x,
            top: result[0]!.top,
            step: result[0]!.step,
          };
        }
        return result;
      },
      apply: next => {
        if (next === null) return;
        if (!next.length) {
          segmentsRef.current = [];
          lengths.current.length = 0;
          targetsRef.current.length = 0;
          settled.current.length = 0;
          if (growFrame.current !== undefined) { cancelAnimationFrame(growFrame.current); growFrame.current = undefined; }
          return () => setSegments(previous => previous.length ? [] : previous);
        }
        const previous = segmentsRef.current;
        // Only a segment created now draws in; one that already showed keeps its step (or none) and updates its geometry in place
        const merged = next.map((segment, index) => index < previous.length ? { ...segment, step: previous[index]!.step } : segment);
        const sameStructure = previous.length === merged.length
          && previous.every((segment, index) => segment.terminal === merged[index]!.terminal);
        segmentsRef.current = merged;
        if (sameStructure && merged.every((_, index) => spans.current[index])) {
          syncGeometry.current(merged);
          return;
        }
        return () => setSegments(merged);
      },
    };
    handleRef.current = handle;
    return handle;
  };

  // Schedule a post-layout, pre-paint ResizeObserver pass when opening, retracting, or changing selector/mode
  // (clearing immediately on disable without reading layout). Never forces synchronous layout on dirty commit DOM.
  const armedInCommit = useRef(false);
  useLayoutEffect(() => {
    const root = ref.current;
    if (!drawn) {
      if (!segmentsRef.current.length) return;
      const handle = getHandle();
      unscheduleRail(handle);
      handle.apply([])?.();
      return;
    }
    if (!root) return;
    armedInCommit.current = true;
    if (headOnly) followUntil.current = performance.now() + FOLD_MOTION_MS;
    const handle = getHandle();
    handle.fixed = undefined;
    reobserveResize(root, handle);
  }, [drawn, retracting, selector, endAtLastRow, fixedRows]);

  // On ordinary re-renders of an already-drawn rail, skip work whenever owned leads are unchanged:
  // ResizeObserver already delivers height changes post-layout/pre-paint on the exact same frame.
  useLayoutEffect(() => {
    const wasArmed = armedInCommit.current;
    armedInCommit.current = false;
    if (!drawn || wasArmed) return;
    const root = ref.current;
    if (!root) return;
    const handle = getHandle();
    if (!getSharedRO()) {
      handle.apply(handle.read())?.();
      return;
    }
    if (headOnly) return;
    const prevLeads = observedLeads.current;
    const leads = [...root.querySelectorAll(selector)].filter(lead => lead.closest('.connected-rail') === root && (retracting || !lead.closest('[inert]')));
    if ((prevLeads?.size ?? 0) === leads.length && (!prevLeads || leads.every(lead => prevLeads.has(lead)))) return;
    reobserveResize(root, handle);
  });

  // Attach observers and window resize listener ONLY while the rail is actually drawn (enabled or retracting).
  // Closed Disclosure rows (~95% of mounted rails) keep zero observers or listeners.
  useLayoutEffect(() => {
    const root = ref.current;
    if (!root || !drawn) return;
    const handle = getHandle();
    const schedule = () => scheduleRail(handle);
    observeResize(root, handle);
    if (observedLeads.current) {
      for (const lead of observedLeads.current) observeResize(lead, handle);
    }
    // Icon replacements and collapse toggles can keep the same outer dimensions.
    // Ignore ordinary text mutations and the measured rail's own style updates.
    const HEAD_OPTS: MutationObserverInit = {
      childList: true, subtree: true, attributes: true,
      attributeFilter: ['inert', 'class', 'style', 'd', 'points', 'viewBox', 'stroke-width'],
    };
    let observedHead: Element | null = null;
    const watchHead = (mo: MutationObserver) => {
      const head = root.firstElementChild;
      if (!head || head === observedHead || head.classList.contains('rail-segment')) return;
      observedHead = head;
      mo.observe(head, HEAD_OPTS);
    };
    const mutations = typeof MutationObserver === 'undefined' ? null : new MutationObserver(records => {
      if (headOnly && records.some(r => r.type === 'childList' && r.target === root)) watchHead(mutations!);
      let dirty = false;
      for (const record of records) {
        const target = record.target instanceof Element ? record.target : record.target.parentElement;
        if (!target || target.closest('.rail-segment')) continue;
        // Clipping a flat list removes absolute segments one by one. These writes move no row.
        if (handle.fixed && target === root && record.type === 'childList'
          && [...record.addedNodes, ...record.removedNodes].every(node => node instanceof Element && node.classList.contains('rail-segment'))) continue;
        // Invalidate per-SVG icon anchor cache when an icon or its lead swaps paths, strokes, or classes in place.
        const svg = target instanceof SVGSVGElement ? target : target.closest('svg');
        if (svg instanceof SVGSVGElement) svgAnchorCache.delete(svg);
        const lead = target.closest('.row-lead');
        if (lead) {
          for (const s of lead.querySelectorAll('svg')) svgAnchorCache.delete(s);
        }
        if (lead || record.attributeName === 'inert' || target === root) {
          dirty = true;
        } else if (record.type === 'childList' && [...record.addedNodes, ...record.removedNodes].some(node =>
          node instanceof Element && (node.matches('.row-lead') || node.querySelector('.row-lead')))) {
          dirty = true;
        }
      }
      if (dirty) schedule();
    });
    if (mutations) {
      if (headOnly) {
        // Only watch root's direct attributes/children and the head row's subtree, never streaming body prose.
        mutations.observe(root, { childList: true, attributes: true, attributeFilter: ['inert', 'class', 'style'] });
        watchHead(mutations);
      } else {
        mutations.observe(root, HEAD_OPTS);
      }
      // Kept-mounted descendants can retain their size while an ancestor opens.
      // Observe that inert boundary too so their rails refresh without a resize.
      for (let parent = root.parentElement; parent; parent = parent.parentElement) {
        mutations.observe(parent, { attributes: true, attributeFilter: ['inert'] });
      }
    }
    addWindowResize(handle);
    return () => {
      unscheduleRail(handle);
      dragFastRails.delete(handle);
      handle.fixed = undefined;
      handle.dragHead = undefined;
      if (growFrame.current !== undefined) { cancelAnimationFrame(growFrame.current); growFrame.current = undefined; }
      if (settleFrame.current !== undefined) { cancelAnimationFrame(settleFrame.current); settleFrame.current = undefined; }
      unobserveResize(root, handle);
      if (observedLeads.current) {
        for (const lead of observedLeads.current) unobserveResize(lead, handle);
        observedLeads.current = null;
      }
      mutations?.disconnect();
      removeWindowResize(handle);
    };
  }, [drawn, headOnly, selector]);

  return <div {...rest} ref={ref} className={cn('connected-rail', className)} data-rail-idle={!drawn || undefined} data-retracting={retracting || undefined}>
    {children}
    {drawn && segments.map((segment, index) => <span key={index} aria-hidden="true" className="rail-segment"
      ref={span => { spans.current[index] = span; }}
      data-terminal={segment.terminal || undefined}
      data-enter={segment.step !== undefined || undefined} onAnimationEnd={endDraw}
      style={segment.step !== undefined ? { '--rail-step': segment.step } as CSSProperties : undefined} />)}
  </div>;
}
