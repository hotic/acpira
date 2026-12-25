import { useCallback, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { capToChat, fitPaneBounds, usePreferredPaneWidth, type PaneBounds } from '../chat/subagents/InspectorSplitter';
import { isPaneResizing, onPaneResizeEnd } from '../ui/paneResize';

// Whether the subagent inspector docks beside the chat column, and the docked pane's width: the user's (drag its left
// edge), clamped by CSS so the conversation keeps --subagent-main-min
export function useInspectorDock(mainColumn: RefObject<HTMLDivElement | null>, inspectorPane: RefObject<HTMLElement | null>) {
  const [canDockInspector, setCanDockInspector] = useState(false);
  const [preferredPane, setPreferredPane] = usePreferredPaneWidth();
  useLayoutEffect(() => {
    const element = mainColumn.current;
    if (!element) return;
    const minWidth = Number.parseFloat(getComputedStyle(element).getPropertyValue('--subagent-dock-min'));
    // Hysteresis: once docked, the column lost the pane's width — count it back so the panel does not flap open/closed
    let deferred = false;
    let endFrame = 0;
    const update = (entries?: ResizeObserverEntry[]) => {
      if (isPaneResizing()) { deferred = true; return; }
      deferred = false;
      const w = entries?.[0]?.contentRect.width ?? element.clientWidth;
      const room = w + (inspectorPane.current?.offsetWidth ?? 0);
      setCanDockInspector(room >= minWidth);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    // Defer the post-drag dock check to rAF so pointerup never forces a synchronous layout right after
    // InspectorSplitter removes data-pane-resizing from the shell.
    const unsubEnd = onPaneResizeEnd(() => {
      if (!deferred || endFrame) return;
      if (typeof requestAnimationFrame === 'function') {
        endFrame = requestAnimationFrame(() => { endFrame = 0; if (deferred) update(); });
      } else {
        update();
      }
    });
    return () => {
      if (endFrame) cancelAnimationFrame(endFrame);
      observer.disconnect();
      unsubEnd();
    };
  }, []);
  const paneBounds = useCallback((): PaneBounds => {
    const styles = getComputedStyle(mainColumn.current ?? document.documentElement);
    const px = (name: string) => Number.parseFloat(styles.getPropertyValue(name));
    const room = (mainColumn.current?.clientWidth ?? 0) + (inspectorPane.current?.offsetWidth ?? 0);
    const bounds = fitPaneBounds(inspectorPane.current, { min: px('--subagent-pane-min'), max: room - px('--subagent-main-min'), initial: px('--subagent-pane-w') });
    // Its left edge borders the chat: widening takes from the chat, never from the tool panel right of it
    return capToChat(bounds, inspectorPane.current, mainColumn.current);
  }, []);
  const preferredRef = useRef(preferredPane);
  preferredRef.current = preferredPane;
  // The live width of a drag goes to the pane itself, not through state: a state change renders the whole shell, long
  // transcripts included, in every frame of the drag. The release commits it, and the render writes the same value
  const dragPane = useCallback((w: number) => { inspectorPane.current?.style.setProperty('width', paneWidthStyle(w)); }, []);
  const cancelPane = useCallback(() => {
    const el = inspectorPane.current;
    if (!el) return;
    if (preferredRef.current !== undefined) el.style.setProperty('width', paneWidthStyle(preferredRef.current));
    else el.style.removeProperty('width');
  }, []);
  // Double click: back to the token default, also after a drag that ended where it started and committed nothing
  const resetPane = useCallback(() => { inspectorPane.current?.style.removeProperty('width'); setPreferredPane(undefined); }, [setPreferredPane]);
  return { canDockInspector, paneWidth: preferredPane, paneBounds, dragPane, cancelPane, resetPane, setPreferredPane };
}

// The docked pane's width as chosen, clamped by CSS so the conversation keeps --subagent-main-min
export function paneWidthStyle(w: number) {
  return `clamp(var(--inspector-fit-min, var(--subagent-pane-min)), ${w}px, calc(100% - var(--subagent-main-min)))`;
}
