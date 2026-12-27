import { Fragment, useEffect, useRef, type ReactNode, type RefObject } from 'react';
import { Popover } from '../ui/Popover';
import { cn } from '../ui/cn';

interface CompletionListProps<T> {
  anchor: RefObject<HTMLElement | null>;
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
  children: (item: T) => ReactNode;
}

// The inline completion shell shared by the @ mention picker and the / command list: as wide as the composer field, one --row per item,
// the active row highlighted. Keyboard handling stays in the textarea; the list only reflects the active row. Portals to the shell root
// like every overlay, since the composer's beam wrapper clips overflow
export function CompletionList<T>({ anchor, items, active, keyOf, sectionOf, header, footer, empty, onHover, onPick, children }: CompletionListProps<T>) {
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const list = panel.current, item = list?.querySelector<HTMLElement>('[data-active]');
    if (!list || !item) return;
    const lr = list.getBoundingClientRect(), ir = item.getBoundingClientRect();
    if (ir.top < lr.top) list.scrollTop += ir.top - lr.top;
    else if (ir.bottom > lr.bottom) list.scrollTop += ir.bottom - lr.bottom;
  }, [active]);

  if (!items.length && !empty && !header) return null;
  let lastSection: string | undefined;
  return <Popover.Root open>
    <Popover.Portal><Popover.Positioner anchor={anchor} width="anchor" side="top"
      // Base UI measures at temporary coordinates with opacity zero. Those rows
      // must not receive hover and change the keyboard selection before placement.
      render={attributes => <div {...attributes} style={{ ...attributes.style,
        pointerEvents: attributes.style?.opacity === 0 ? 'none' : attributes.style?.pointerEvents,
      }} />}>
      {/* Cap outer popup at available height; the inner option list scrolls up to --spacing-pop */}
      <Popover.Popup palette="suggest" finalFocus={false} className="flex max-h-(--available-height) flex-col overflow-hidden p-0">
        {header}
        <div ref={panel} role="listbox" className="scroll-thin flex max-h-pop min-h-0 flex-1 flex-col overflow-y-auto p-1">
          {!items.length && empty && <div className="flex min-h-row items-center px-2 text-3 text-fg-3">{empty}</div>}
          {items.map((item, i) => {
            const section = sectionOf?.(item);
            const showSection = !!section && section !== lastSection;
            lastSection = section;
            return (
              <Fragment key={keyOf(item)}>
                {showSection && (
                  <div className={cn('px-2 pb-0.5 text-4 font-medium text-fg-3 select-none', i > 0 ? 'pt-1.5' : 'pt-0.5')}>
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
        {footer}
      </Popover.Popup>
    </Popover.Positioner></Popover.Portal>
  </Popover.Root>;
}
