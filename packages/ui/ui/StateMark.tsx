import { Circle, LoaderCircle } from 'lucide-react';
import type { SessionSummary } from '@acpira/shared/transcript';
import { cn } from './cn';
import { dateFormat, getLocale, t } from '../i18n';

// Session state mark and row insets, shared by the session list and plugin workspace rows

// A running session shows a spinning ring (the one place a spinner is allowed: a list has no verb to shimmer); the other states are plain dots.
// Unread (a turn that finished unwatched) is a slightly larger dot in the strongest foreground with a halo rippling out of it;
// motion=none / reduced motion drop the halo and leave the dot lit. Not the accent: its default brand amber is indistinguishable from waiting's warn
const STATE_DOT: Record<Exclude<NonNullable<SessionSummary['state']>, 'working' | 'background'>, string> = {
  waiting: 'size-1.5 bg-warn waiting-pulse',
  unread: 'size-unread-dot bg-fg-strong unread-halo',
  error: 'size-1.5 bg-danger error-blink',
};

// Ring and dots share one fixed slot so every mark sits on the same centre line, and each names its meaning on hover.
// The ring is drawn smaller than the slot: at full size its arc outweighed even an 8 px dot
// Background (the turn ended, a task it started still runs) is the working ring at rest: a closed circle in the faint
// foreground with a small dot orbiting it slowly, so it reads as "alive, not done, nothing to do". A reply that came in
// meanwhile lights it in the strongest foreground with a dot inside, never the unread dot itself, which means finished
// A background ring waiting on Claude's scheduled wakeup names the time it resumes; the mark itself stays the same, since
// either way the session is alive and asks nothing of the user
export interface Mark { state: NonNullable<SessionSummary['state']>; unread?: boolean; wakeAt?: number }
export function StateMark({ state, unread, wakeAt }: Mark) {
  const label = state === 'background' && wakeAt
    ? t(unread ? 'session.state.wakeupUnread' : 'session.state.wakeup', { time: dateFormat(getLocale(), { hour: 'numeric', minute: '2-digit' }).format(wakeAt) })
    : t(state === 'background' && unread ? 'session.state.backgroundUnread' : `session.state.${state}`);
  return <span className="flex size-3 shrink-0 items-center justify-center" title={label} aria-label={label} role="img">
    {state === 'working'
      // Spin a wrapper span rather than the <svg> root: Blink cannot composite SVG-root transforms and falls back to
      // main-thread style recalc + Layerize on every display vsync
      ? <span className="inline-flex size-2.5 animate-spin live-spin text-fg-2"><LoaderCircle className="size-full" strokeWidth={2.5} /></span>
      : state === 'background'
        ? <span className="relative flex size-2.5 items-center justify-center">
          <Circle className={cn('size-2.5', unread ? 'text-fg-strong' : 'text-fg-3')} strokeWidth={2.5} />
          <span className="bg-orbit absolute inset-px">
            <span className={cn('absolute top-0 left-1/2 size-0.75 -translate-1/2 rounded-full', unread ? 'bg-fg-strong' : 'bg-fg-2')} />
          </span>
          {unread && <span className="absolute size-1 rounded-full bg-fg-strong" />}
        </span>
        : <span className={cn('rounded-full', STATE_DOT[state])} />}
  </span>;
}

// Row leading inset across tree levels: loose rows under a project align with the project name (`project`),
// category sessions step 12 px further in so their agent mark aligns with the category name (`category` in single-project
// workspace scope, `nested` under a project group)
export type RowIndent = 'project' | 'category' | 'nested';
export const ROW_INDENT_CLASS: Record<RowIndent, string> = {
  category: 'pl-6',
  project: 'pl-6',
  nested: 'pl-10',
};
