import { type ReactNode } from 'react';
import { ArrowDownToLine, X } from 'lucide-react';
import { t } from '../i18n';
import { cn } from './cn';

// Wraps a chip with hover/focus corner controls riding its top-right edge (remove, plus an optional insert-inline
// action on staged composer chips), so controls never land on the label or shift chip width.
export function Removable({ label, onRemove, insertLabel, onInsert, disabled, children }: {
  label: string;
  onRemove?: () => void;
  insertLabel?: string;
  onInsert?: () => void;
  disabled?: boolean;
  children: ReactNode;
}) {
  const hasActions = !!onRemove || !!onInsert;
  return (
    <span className="group/chip relative inline-flex max-w-full min-w-0">
      {children}
      {hasActions && (
        <span className={cn(
          'pointer-events-none absolute -top-2 -right-2 flex items-center gap-0.5 opacity-0 transition-opacity',
          'group-hover/chip:pointer-events-auto group-hover/chip:opacity-100 group-focus-within/chip:pointer-events-auto group-focus-within/chip:opacity-100',
        )}>
          {onInsert && (
            <button
              type="button"
              disabled={disabled}
              aria-label={insertLabel ?? t('mention.insertInline')}
              title={insertLabel ?? t('mention.insertInline')}
              onMouseDown={e => e.preventDefault()}
              onClick={e => { e.stopPropagation(); onInsert(); }}
              className="flex size-icon-ctl items-center justify-center rounded-full border border-line-strong bg-bg-2 text-fg-2 transition-colors hover:bg-bg-1 hover:text-reference focus-visible:pointer-events-auto focus-visible:opacity-100"
            >
              <ArrowDownToLine className="size-3" strokeWidth={2} />
            </button>
          )}
          {onRemove && (
            <button
              type="button"
              disabled={disabled}
              aria-label={label}
              title={t('common.remove')}
              onClick={e => { e.stopPropagation(); onRemove(); }}
              className="flex size-icon-ctl items-center justify-center rounded-full border border-line-strong bg-bg-2 text-fg-2 transition-colors hover:bg-bg-1 hover:text-fg-1 focus-visible:pointer-events-auto focus-visible:opacity-100"
            >
              <X className="size-3" strokeWidth={2} />
            </button>
          )}
        </span>
      )}
    </span>
  );
}
