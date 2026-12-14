import type { ButtonHTMLAttributes, HTMLAttributes, ReactNode, Ref } from 'react';
import { cn } from './cn';

const quietBadgeClass = 'inline-flex shrink-0 items-center gap-1 rounded-sm border border-(--quiet-badge-line) bg-(--quiet-badge-bg) px-1.5 py-0.5 text-3 font-medium text-fg-2';

type BadgeContent = {
  icon: ReactNode;
  children: ReactNode;
  className?: string;
};

// Run-location and settings-scope metadata share one shape. Keep the interactive variant a native button so menu
// triggers retain their keyboard behaviour and can forward the ref Base UI attaches to them.
export function QuietBadge({ icon, children, className, ...rest }: BadgeContent & HTMLAttributes<HTMLSpanElement>) {
  return <span {...rest} className={cn(quietBadgeClass, className)}>{icon}<span>{children}</span></span>;
}

export function QuietBadgeButton({ icon, children, className, ...rest }: BadgeContent & ButtonHTMLAttributes<HTMLButtonElement> & { ref?: Ref<HTMLButtonElement> }) {
  return <button type="button" {...rest} className={cn(quietBadgeClass, className)}>{icon}<span>{children}</span></button>;
}
