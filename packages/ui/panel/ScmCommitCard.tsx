import { memo, useMemo } from 'react';
import type { Tooltip as BaseTooltip } from '@base-ui/react/tooltip';
import type { ScmCommit, ScmRepo } from '@acpira/shared/protocol';
import { GitCommitHorizontal } from 'lucide-react';
import type { TextBlock } from '@acpira/shared/transcript';
import { getLocale, t, useLocale } from '../i18n';
import { Prose } from '../markdown/Prose';
import { cn } from '../ui/cn';
import { Tooltip } from '../ui/Tooltip';
import { commitAgo, orderRefs } from './scmHistory';

export type CommitCardHandle = BaseTooltip.Handle<ScmCommit>;
export const createCommitCardHandle = (): CommitCardHandle => Tooltip.createHandle<ScmCommit>();

// A single read-only tooltip follows the pointer; keyboard focus uses the commit row as its anchor.
export const CommitCardRoot = memo(function CommitCardRoot({ handle, repo, fullDate }: {
  handle: CommitCardHandle; repo: ScmRepo; fullDate?: (at: number) => string;
}) {
  return (
    <Tooltip.Root handle={handle} trackCursorAxis="both" disableHoverablePopup>
      {({ payload }) => (
        <Tooltip.Portal>
          <Tooltip.Positioner width="lg" side="right" sideOffset={12} alignOffset={-12}
            collisionAvoidance={{ side: 'flip', align: 'shift', fallbackAxisSide: 'end' }} className="pointer-events-none">
            <Tooltip.Popup>
              {payload && <CommitCard commit={payload} repo={repo} fullDate={fullDate} />}
            </Tooltip.Popup>
          </Tooltip.Positioner>
        </Tooltip.Portal>
      )}
    </Tooltip.Root>
  );
});

// Rules span the popup's inner edge as menu separators do; the gaps on both sides match the 8px top and bottom inset
const RULE = <div aria-hidden className="h-px shrink-0 bg-line" />;

// Author and date, the whole message, then the short hash and the refs on the commit. Text stands on the menu items'
// content line (popup p-1 + px-2), as the quote card does
function CommitCard({ commit: c, repo, fullDate }: { commit: ScmCommit; repo: ScmRepo; fullDate?: (at: number) => string }) {
  useLocale();
  const initial = [...c.author.trim()][0]?.toUpperCase() ?? '?';
  const when = [commitAgo(getLocale(), c.time), fullDate?.(c.time)].filter(Boolean).join(t('common.metaSep'));
  const refs = orderRefs(c.refs, repo);
  // Commit bodies are Markdown by habit (bullets, `code`); a stable block keeps Prose from re-parsing on each render
  const body = useMemo<TextBlock | undefined>(() => (c.body ? { type: 'text', markdown: c.body } : undefined), [c.body]);
  return (
    <div className="flex min-h-0 flex-col gap-2 py-1 text-2">
      <div className="flex min-w-0 items-center gap-2 px-2">
        <span aria-hidden className="flex size-6 shrink-0 items-center justify-center rounded-full bg-active text-3 text-fg-2">{initial}</span>
        <span className="flex min-w-0 flex-col">
          <span className="flex min-w-0 items-baseline gap-1.5">
            <span className="min-w-0 shrink-0 truncate text-fg-1">{c.author}</span>
            {c.email && <span className="min-w-0 truncate text-3 text-fg-3" title={c.email}>{c.email}</span>}
          </span>
          <span className="truncate text-4 text-fg-3 tabular-nums">{when}</span>
        </span>
      </div>
      {RULE}
      <div className="flex min-h-0 flex-col gap-1.5 overflow-clip px-2">
        <p className="whitespace-pre-wrap break-words text-fg-1">{c.subject}</p>
        {body && <Prose block={body} tone="thought" />}
      </div>
      {RULE}
      <div className="flex min-h-ctl-sm min-w-0 shrink-0 items-center gap-1 px-2">
        <GitCommitHorizontal aria-hidden className="-ml-0.5 size-4.5 shrink-0 text-fg-3" strokeWidth={1.75} />
        <span className="shrink-0 font-mono text-3 text-fg-2">{c.short}</span>
        {refs.length > 0 && (
          <span className="ml-auto flex min-w-0 flex-wrap justify-end gap-1">
            {refs.map(r => (
              <span key={r} title={r}
                className={cn('inline-flex max-w-full items-center rounded-xs border border-line px-1.5 py-px font-mono text-4',
                  r === repo.branch ? 'text-fg-1' : 'text-fg-2')}>
                <span className="min-w-0 truncate">{r}</span>
              </span>
            ))}
          </span>
        )}
      </div>
    </div>
  );
}
