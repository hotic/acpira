import { Fragment, useEffect, useRef, type ReactNode, type RefObject } from 'react';
import { Popover } from '../ui/Popover';
import { cn } from '../ui/cn';

export type CompletionDismissReason = 'escape' | 'outside';

// `query === undefined` (Escape) suppresses the entire token at `start` until the caret leaves it;
// a specific `query` (outside click / blur) keeps it closed on refocus until the user edits the query.
export interface CompletionDismissed {
  start: number;
  query?: string;
}

export function isCompletionDismissed(
  dismissed: CompletionDismissed | undefined,
  span: { start: number; query: string } | undefined,
): boolean {
  return !!dismissed && !!span && dismissed.start === span.start
    && (dismissed.query === undefined || dismissed.query === span.query);
}

// Pure dismissal decision helpers shared with CompletionList and unit-tested directly.
export function createCompletionDismiss(opts: {
  isInsidePopup: (target: unknown) => boolean;
  isInsideInput: (target: unknown) => boolean;
  onDismiss: (reason: CompletionDismissReason) => void;
}) {
  let pointerInPopup = false;
  return {
    onPointerDown(target: unknown) {
      if (opts.isInsidePopup(target)) {
        pointerInPopup = true;
        return;
      }
      pointerInPopup = false;
      if (opts.isInsideInput(target)) return;
      opts.onDismiss('outside');
    },
    onPointerEnd(): boolean {
      const wasInPopup = pointerInPopup;
      pointerInPopup = false;
      return wasInPopup;
    },
    onInputBlur(relatedTarget: unknown, activeElementIsInput: boolean) {
      // Switching OS windows keeps activeElement on the input; only in-app focus loss dismisses.
      if (activeElementIsInput || pointerInPopup) return;
      if (opts.isInsidePopup(relatedTarget)) return;
      opts.onDismiss('outside');
    },
    onPopoverOpenChange(next: boolean, reason: string, target?: unknown) {
      if (next) return;
      if (reason === 'escape-key') {
        opts.onDismiss('escape');
        return;
      }
      if (reason === 'outside-press') {
        if (opts.isInsideInput(target)) return;
        opts.onDismiss('outside');
      }
    },
    reset() {
      pointerInPopup = false;
    },
  };
}

interface CompletionListProps<T> {
  anchor: RefObject<HTMLElement | null>;
  // Element whose own clicks keep the list open (the composer textarea, where caret moves drive closing)
  ignoreOutside?: RefObject<HTMLElement | null>;
  items: T[];
  active: number;
  keyOf: (item: T) => string;
  // Optional section title for an item; a heading renders whenever consecutive items change section
  sectionOf?: (item: T) => string | undefined;
  // Pinned bar above the scrollable list (e.g., scoped breadcrumb header)
  header?: ReactNode;
  // Pinned bar below the scrollable list (e.g., active item preview + key hints)
  footer?: ReactNode;
  // Shown instead of rows when there are none; without it an empty list renders nothing
  empty?: ReactNode;
  onHover: (index: number) => void;
  onPick: (item: T, shift: boolean) => void;
  onDismiss?: (reason: CompletionDismissReason) => void;
  children: (item: T) => ReactNode;
}

// The inline completion shell shared by the @ mention picker and the / command list: as wide as the composer field, one --row per item,
// the active row highlighted. Keyboard handling stays in the textarea; the list only reflects the active row. Portals to the shell root
// like every overlay, since the composer's beam wrapper clips overflow
export function CompletionList<T>({ anchor, ignoreOutside, items, active, keyOf, sectionOf, header, footer, empty, onHover, onPick, onDismiss, children }: CompletionListProps<T>) {
  const popup = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const onDismissRef = useRef(onDismiss);
  const ignoreOutsideRef = useRef(ignoreOutside);
  const dismissRef = useRef<ReturnType<typeof createCompletionDismiss>>(null);
  const visible = items.length > 0 || !!empty || !!header;

  useEffect(() => {
    onDismissRef.current = onDismiss;
    ignoreOutsideRef.current = ignoreOutside;
  });

  useEffect(() => {
    const list = panel.current, item = list?.querySelector<HTMLElement>('[data-active]');
    if (!list || !item) return;
    const lr = list.getBoundingClientRect(), ir = item.getBoundingClientRect();
    if (ir.top < lr.top) list.scrollTop += ir.top - lr.top;
    else if (ir.bottom > lr.bottom) list.scrollTop += ir.bottom - lr.bottom;
  }, [active]);

  useEffect(() => {
    if (!visible) { dismissRef.current = null; return; }
    const ctl = createCompletionDismiss({
      isInsidePopup: target => target instanceof Node && !!popup.current?.contains(target),
      isInsideInput: target => target instanceof Node && !!ignoreOutsideRef.current?.current?.contains(target),
      onDismiss: reason => onDismissRef.current?.(reason),
    });
    dismissRef.current = ctl;
    const input = ignoreOutside?.current;
    const onPointerDown = (e: PointerEvent) => ctl.onPointerDown(e.target);
    const onPointerEnd = () => {
      if (!ctl.onPointerEnd()) return;
      // If dragging the popup scrollbar moved focus off the textarea into the popup/body, return focus
      // so arrow keys, Enter, and Escape continue working immediately.
      if (input && document.activeElement !== input && (!document.activeElement || document.activeElement === document.body || popup.current?.contains(document.activeElement))) {
        input.focus();
      }
    };
    const onBlur = (e: FocusEvent) => ctl.onInputBlur(e.relatedTarget, document.activeElement === input);
    document.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('pointerup', onPointerEnd, true);
    window.addEventListener('pointercancel', onPointerEnd, true);
    input?.addEventListener('blur', onBlur);
    return () => {
      ctl.reset();
      dismissRef.current = null;
      document.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('pointerup', onPointerEnd, true);
      window.removeEventListener('pointercancel', onPointerEnd, true);
      input?.removeEventListener('blur', onBlur);
    };
  }, [visible, ignoreOutside]);

  if (!visible) return null;
  let lastSection: string | undefined;
  return <Popover.Root open onOpenChange={(next, details) => dismissRef.current?.onPopoverOpenChange(next, details.reason, details.event?.target)}>
    <Popover.Portal><Popover.Positioner anchor={anchor} width="anchor" side="top"
      // Base UI measures at temporary coordinates with opacity zero. Those rows
      // must not receive hover and change the keyboard selection before placement.
      render={attributes => <div {...attributes} style={{ ...attributes.style,
        pointerEvents: attributes.style?.opacity === 0 ? 'none' : attributes.style?.pointerEvents,
      }} />}>
      {/* Cap outer popup at available height; the inner option list scrolls up to --spacing-pop */}
      <Popover.Popup ref={popup} palette="suggest" finalFocus={false} className="flex max-h-(--available-height) flex-col overflow-hidden p-0">
        {header && <div onMouseDown={e => e.preventDefault()}>{header}</div>}
        <div ref={panel} role="listbox" className="scroll-thin flex max-h-pop min-h-0 flex-1 flex-col overflow-y-auto p-1">
          {!items.length && empty && <div onMouseDown={e => e.preventDefault()} className="flex min-h-row items-center px-2 text-3 text-fg-3">{empty}</div>}
          {items.map((item, i) => {
            const section = sectionOf?.(item);
            const showSection = !!section && section !== lastSection;
            lastSection = section;
            return (
              <Fragment key={keyOf(item)}>
                {showSection && (
                  <div onMouseDown={e => e.preventDefault()} className={cn('px-2 pb-0.5 text-4 font-medium text-fg-3 select-none', i > 0 ? 'pt-1.5' : 'pt-0.5')}>
                    {section}
                  </div>
                )}
                <button
                  type="button"
                  role="option"
                  aria-selected={i === active}
                  data-active={i === active || undefined}
                  // Layout can dispatch enter events under a stationary pointer. Only
                  // deliberate mouse movement changes the keyboard's active result.
                  onMouseMove={() => onHover(i)}
                  // mousedown would blur the textarea before click fires; preventing it keeps the caret where the token is
                  onMouseDown={e => e.preventDefault()}
                  onClick={e => onPick(item, e.shiftKey)}
                  className={cn('flex min-h-row w-full shrink-0 items-center gap-2 rounded-md px-2 text-left text-2 text-fg-1 outline-none transition-colors', i === active && 'option-selected')}
                >
                  {children(item)}
                </button>
              </Fragment>
            );
          })}
        </div>
        {footer && <div onMouseDown={e => e.preventDefault()}>{footer}</div>}
      </Popover.Popup>
    </Popover.Positioner></Popover.Portal>
  </Popover.Root>;
}
