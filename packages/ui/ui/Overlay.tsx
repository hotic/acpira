import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';

// Shell portals inherit the host theme and escape the composer's clipping beam.
export const ShellLayerContext = createContext<RefObject<HTMLDivElement | null> | null>(null);
export type OverlayWidth = 'sm' | 'md' | 'lg' | 'xl';
export const overlayWidth = { sm: 'w-pop-sm', md: 'w-pop-md', lg: 'w-pop-lg', xl: 'w-pop-xl' };
// Popups never outgrow the space their anchor side has: --available-height is written by the positioner's
// size middleware (seeded to 100vh before the first pass, so the var is always resolvable). The flex column
// lets the inner scroll region shrink and scroll instead of being clipped by the shell.
// Popup and shell roots clip with overflow:clip, not hidden: a hidden box still scrolls programmatically, and Base UI's
// list navigation calls scrollIntoView on the highlighted row. Clearing a combobox query regrows the list for a frame
// before the positioner moves the popup back, so that call scrolled the shell root (and the whole window) a few pixels
// and the next layout snapped it back.
// A list inside a popup scrolls with `scroll-none` (wheel and keys, no bar): a reserved gutter takes room on the right
// only, so its rows' highlight stood further from the popup's right edge than from its left (ui/Command.tsx List likewise)
export const popupClass = 'popup-surface group/popup flex max-h-(--available-height) flex-col overflow-clip rounded-lg border p-1 shadow-pop outline-none';

// Count actual open lifetimes, including a controlled root or an unmounted trigger.
// Request callbacks may be cancelled and must never change the composer's count.
export function useOpenLifecycle(open: boolean, notify?: (open: boolean) => void) {
  const latest = useRef(notify);
  latest.current = notify;
  useEffect(() => {
    if (!open) return;
    latest.current?.(true);
    return () => latest.current?.(false);
  }, [open]);
}

type ShellMetrics = { gap: number; pad: number; width: number };
const DEFAULT_METRICS: ShellMetrics = { gap: 4, pad: 0, width: 0 };

interface ShellStore {
  metrics: ShellMetrics;
  getMetrics: () => ShellMetrics;
  listeners: Set<(m: ShellMetrics) => void>;
  disconnect: () => void;
}

const shellStores = new WeakMap<HTMLElement, ShellStore>();

function readShellMetrics(shell: HTMLElement, width?: number): ShellMetrics {
  const css = getComputedStyle(shell);
  return {
    gap: parseFloat(css.getPropertyValue('--pop-gap')) || 0,
    pad: parseFloat(css.getPropertyValue('--pad')) || 0,
    width: width ?? shell.clientWidth,
  };
}

function ensureShellStore(shell: HTMLElement): ShellStore {
  let store = shellStores.get(shell);
  if (!store) {
    const listeners = new Set<(m: ShellMetrics) => void>();
    // Defer getComputedStyle when no popup is subscribed; style writes like --shell-w on resize
    // must never force synchronous full-shell style recalculations.
    let dirty = false;
    let inlinePad = shell.style.getPropertyValue('--pad');
    let inlineGap = shell.style.getPropertyValue('--pop-gap');
    const notify = (next: ShellMetrics) => {
      if (!store) return;
      const prev = store.metrics;
      if (prev.gap === next.gap && prev.pad === next.pad && prev.width === next.width) return;
      store.metrics = next;
      for (const fn of listeners) fn(next);
    };
    const refresh = () => {
      if (!store) return store;
      if (dirty) {
        dirty = false;
        store.metrics = readShellMetrics(shell, store.metrics.width || undefined);
      }
      return store;
    };
    const onResize = (entries?: ResizeObserverEntry[]) => {
      if (!store) return;
      const boxWidth = entries?.[0]?.contentRect.width;
      const width = boxWidth !== undefined ? Math.round(boxWidth) : shell.clientWidth;
      if (width === store.metrics.width) return;
      const next = { ...store.metrics, width };
      store.metrics = next;
      if (listeners.size) {
        if (dirty) {
          dirty = false;
          store.metrics = readShellMetrics(shell, width);
        }
        for (const fn of listeners) fn(store.metrics);
      }
    };
    const onAttrs = (records: MutationRecord[]) => {
      // Inline style writes to unrelated custom properties (such as --shell-w during window resize)
      // cannot affect --pad or --pop-gap and must not trigger getComputedStyle().
      let relevant = false;
      for (const record of records) {
        if (record.attributeName !== 'style') { relevant = true; break; }
        const nextPad = shell.style.getPropertyValue('--pad');
        const nextGap = shell.style.getPropertyValue('--pop-gap');
        if (nextPad !== inlinePad || nextGap !== inlineGap) {
          inlinePad = nextPad;
          inlineGap = nextGap;
          relevant = true;
          break;
        }
      }
      if (!relevant) return;
      if (!listeners.size) { dirty = true; return; }
      dirty = false;
      notify(readShellMetrics(shell));
    };
    const resize = new ResizeObserver(onResize);
    resize.observe(shell);
    const attributes = new MutationObserver(onAttrs);
    attributes.observe(shell, { attributes: true, attributeFilter: ['data-density', 'data-skin', 'style', 'class'] });
    store = {
      metrics: readShellMetrics(shell),
      getMetrics: () => { refresh(); return store!.metrics; },
      listeners,
      disconnect: () => { resize.disconnect(); attributes.disconnect(); shellStores.delete(shell); },
    };
    shellStores.set(shell, store);
  }
  return store;
}

function subscribeShell(shell: HTMLElement, listener: (m: ShellMetrics) => void) {
  const store = ensureShellStore(shell);
  store.listeners.add(listener);
  listener(store.getMetrics());
  return () => {
    store.listeners.delete(listener);
  };
}

// Prime the shell's metrics store when the shell mounts so opening any popup later reads cached metrics synchronously
// on its first render without forcing a synchronous layout or a second Positioner render pass.
export function useShellLayer(layer: RefObject<HTMLElement | null>) {
  useLayoutEffect(() => {
    const shell = layer.current;
    if (!shell) return;
    const store = ensureShellStore(shell);
    return () => store.disconnect();
  }, [layer]);
}

export function useShellPosition() {
  const layer = useContext(ShellLayerContext);
  const [metrics, setMetrics] = useState<ShellMetrics>(() => (layer?.current ? ensureShellStore(layer.current).getMetrics() : undefined) ?? DEFAULT_METRICS);
  useLayoutEffect(() => {
    const shell = layer?.current;
    if (!shell) return;
    return subscribeShell(shell, setMetrics);
  }, [layer]);
  return { shell: layer?.current ?? undefined, ...metrics };
}
