import { memo, useMemo } from 'react';
import type { PreviewCard as BasePreviewCard } from '@base-ui/react/preview-card';
import type { ScmCommit, ScmRepo } from '@acpira/shared/protocol';
import { Check, Copy, GitCommitHorizontal } from 'lucide-react';
import type { TextBlock } from '@acpira/shared/transcript';
import { getLocale, t, useLocale } from '../i18n';
import { Prose } from '../markdown/Prose';
import { IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { PreviewCard } from '../ui/PreviewCard';
import { useCopied } from '../ui/useCopied';
import { commitAgo, orderRefs } from './scmHistory';

export type CommitCardHandle = BasePreviewCard.Handle<ScmCommit>;
export const createCommitCardHandle = (): CommitCardHandle => PreviewCard.createHandle<ScmCommit>();

// Wait a beat before opening so sweeping the pointer down the list does not flash a card per row
export const COMMIT_CARD_DELAY = 500;
export const COMMIT_CARD_CLOSE_DELAY = 200;

// The one hover card a commit list shares: each row is a Trigger whose payload is its commit
export const CommitCardRoot = memo(function CommitCardRoot({ handle, repo, fullDate }: {
  handle: CommitCardHandle; repo: ScmRepo; fullDate?: (at: number) => string;
}) {
  return (
    <PreviewCard.Root handle={handle}>
      {({ payload }) => (
        <PreviewCard.Portal>
          <PreviewCard.Positioner>
            <PreviewCard.Popup>
              {payload && <CommitCard commit={payload} repo={repo} fullDate={fullDate} />}
            </PreviewCard.Popup>
          </PreviewCard.Positioner>
        </PreviewCard.Portal>
      )}
    </PreviewCard.Root>
  );
});

// Rules span the popup's inner edge as menu separators do; the gaps on both sides match the 8px top and bottom inset
const RULE = <div aria-hidden className="h-px shrink-0 bg-line" />;

// Author and date, the whole message, then the hash to copy and the refs on the commit. Text stands on the menu items'
// content line (popup p-1 + px-2), as the quote card does
function CommitCard({ commit: c, repo, fullDate }: { commit: ScmCommit; repo: ScmRepo; fullDate?: (at: number) => string }) {
  useLocale();
  const { state, copy } = useCopied(c.hash);
  const copyLabel = state === 'copied' ? t('code.copied') : state === 'failed' ? t('code.copyFailed') : t('scm.copyHash');
  const initial = [...c.author.trim()][0]?.toUpperCase() ?? '?';
  const when = [commitAgo(getLocale(), c.time), fullDate?.(c.time)].filter(Boolean).join(t('common.metaSep'));
  const refs = orderRefs(c.refs, repo);
  // Commit bodies are Markdown by habit (bullets, `code`); a stable block keeps Prose from re-parsing on each render
  const body = useMemo<TextBlock | undefined>(() => (c.body ? { type: 'text', markdown: c.body } : undefined), [c.body]);
  return (
    <div className="flex min-h-0 flex-col gap-2 py-1 text-2">
      <div className="flex min-w-0 items-center gap-2 px-2">
        <span aria-hidden className="flex size-6 shrink-0 items-center justify-center rounded-full bg-active text-3 font-medium text-fg-2">{initial}</span>
        <span className="flex min-w-0 flex-col">
          <span className="flex min-w-0 items-baseline gap-1.5">
            <span className="min-w-0 shrink-0 truncate font-medium text-fg-1">{c.author}</span>
            {c.email && <span className="min-w-0 truncate text-3 text-fg-3" title={c.email}>{c.email}</span>}
          </span>
          <span className="truncate text-4 text-fg-3 tabular-nums">{when}</span>
        </span>
      </div>
      {RULE}
      <div className="scroll-none flex min-h-0 select-text flex-col gap-1.5 overflow-y-auto px-2">
        {/* The subject heads the message as a Markdown heading would (prose.css: 600, --fg-strong) */}
        <p className="whitespace-pre-wrap break-words font-semibold text-fg-strong">{c.subject}</p>
        {body && <Prose block={body} tone="thought" />}
      </div>
      {RULE}
      <div className="flex h-ctl-sm min-w-0 shrink-0 items-center gap-1 px-2">
        {/* An open line glyph reads light beside the closed copy squares: two steps up evens them out, and the 2px bleed
            puts its ink (inset about 2/24 of the box) on the content line */}
        <GitCommitHorizontal aria-hidden className="-ml-0.5 size-4.5 shrink-0 text-fg-3" strokeWidth={1.75} />
        <span className="shrink-0 select-text font-mono text-3 text-fg-2">{c.short}</span>
        <IconButton size="sm" className="text-fg-3" title={copyLabel} aria-label={copyLabel} onClick={copy}>
          {state === 'copied' ? <Check strokeWidth={1.5} /> : <Copy strokeWidth={1.5} />}
        </IconButton>
        <span className="sr-only" role="status">{state === 'idle' ? '' : copyLabel}</span>
        {refs.length > 0 && (
          <span className="ml-auto flex min-w-0 flex-wrap justify-end gap-1">
            {refs.map(r => (
              <span key={r} title={r}
                className={cn('inline-flex h-4 max-w-full items-center rounded-xs border border-line px-1.5 font-mono text-4 leading-none',
                  r === repo.branch ? 'font-medium text-fg-1' : 'text-fg-2')}>
                <span className="min-w-0 truncate">{r}</span>
              </span>
            ))}
          </span>
        )}
      </div>
    </div>
  );
}
