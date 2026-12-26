import { Fragment, memo, useCallback, useContext, useMemo, useState, type ReactNode } from 'react';
import { ChartNoAxesColumn, Check, ChevronRight, Copy, CornerDownRight, GitBranch, ImageIcon, Link2 } from 'lucide-react';
import type { AgentTurn, TurnSettings } from '@acpira/shared/transcript';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { DropdownMenu } from '../ui/DropdownMenu';
import { Popover } from '../ui/Popover';
import { OptionContent } from '../ui/Panel';
import { useCopyAction, useCopied } from '../ui/useCopied';
import { TurnActionsContext } from '../chrome/turnActions';
import { AgentMark } from './AgentMark';
import { elapsedDuration } from './folding';
import { forkTargets, modelLabel, replyMarkdown, turnOutputTps, turnTtft } from './turnActionHelpers';
import { hasTurnContent, hasTurnStats } from './turnOutcome';
import { PluginActions } from '../plugins/MessageActions';

export { TurnActionsContext };

// The row under a finished agent reply (Cursor's trio): copy the reply · fork the session from this turn onto an agent
// picked from a menu (the session's own first) · open the response statistics card. Hidden until the turn is hovered / focused (the last reply included), always shown without hover (touch).
// The row keeps its height (hover must not shift the transcript) but stands in for the spacing around it: it hugs the reply
// (`-mt-gap` cancels the turn's row gap, with padding around the buttons) and the exchange below it starts one row gap
// after it instead of a message gap (`Thread` in Shell.tsx marks `data-ends-actions` / `data-tail-actions` for it)
export const TurnActions = memo(function TurnActions({ turn, turnIndex, settings }: { turn: AgentTurn; turnIndex: number; settings?: TurnSettings }) {
  useLocale();
  const ctx = useContext(TurnActionsContext);
  const reply = useMemo(() => replyMarkdown(turn), [turn]);
  const copyState = useCopied(reply);
  const copyLinkFn = ctx?.copyLink;
  const writeLink = useCallback(() => {
    const url = copyLinkFn?.(turnIndex);
    return url ? navigator.clipboard.writeText(url) : Promise.reject(new Error('unavailable'));
  }, [copyLinkFn, turnIndex]);
  const linkState = useCopyAction(`${ctx?.sessionId ?? ''}:${turnIndex}`, writeLink);
  const [statsOpen, setStatsOpen] = useState(false);
  const [forkOpen, setForkOpen] = useState(false);
  // A plugin button's popover (plugins/MessageActions.tsx) keeps the row shown like the stats card does
  const [pluginOpen, setPluginOpen] = useState(false);
  // A failed reply with nothing in it offers the fork alone: there is nothing to copy or measure. A stopped one keeps
  // its stats even when nothing streamed (`hasTurnStats`)
  const stats = hasTurnStats(turn);
  const canShare = Boolean(ctx?.share && hasTurnContent(turn));
  const canCopyLink = Boolean(copyLinkFn && (hasTurnContent(turn) || stats));
  const copyLabel = copyState.state === 'copied' ? t('code.copied') : copyState.state === 'failed' ? t('code.copyFailed') : t('turn.copy');
  const linkLabel = linkState.state === 'copied' ? t('session.copied.link') : linkState.state === 'failed' ? t('code.copyFailed') : t('turn.copyLink');
  if (!stats && !ctx?.fork && !canShare && !canCopyLink) return null;
  return (
    <div
      data-open={statsOpen || forkOpen || pluginOpen || undefined}
      data-turn-actions
      className="-mt-gap box-content flex h-ctl-sm items-center justify-end gap-0.5 py-1 opacity-0 transition-opacity duration-(--code-copy-duration) ease-out group-hover/turn:opacity-100 group-focus-within/turn:opacity-100 [@media(hover:none)]:opacity-100 motion-reduce:transition-none data-[open]:opacity-100 data-[landing]:opacity-100"
    >
      {ctx?.start?.(turn, turnIndex, reply)}
      {ctx && reply && <PluginActions session={ctx.sessionId} turn={turnIndex} text={reply} onOpenChange={setPluginOpen} />}
      {reply && (
        <>
          <IconButton size="sm" data-part="turn-copy" title={copyLabel} aria-label={copyLabel} onClick={copyState.copy}>
            {copyState.state === 'copied' ? <Check strokeWidth={1.5} /> : <Copy strokeWidth={1.5} />}
          </IconButton>
          <span className="sr-only" role="status">{copyState.state === 'idle' ? '' : copyLabel}</span>
        </>
      )}
      {canCopyLink && (
        <>
          <IconButton size="sm" data-part="turn-link" title={linkLabel} aria-label={linkLabel} onClick={linkState.copy}>
            {linkState.state === 'copied' ? <Check strokeWidth={1.5} /> : <Link2 strokeWidth={1.5} />}
          </IconButton>
          <span className="sr-only" role="status">{linkState.state === 'idle' ? '' : linkLabel}</span>
        </>
      )}
      {canShare && (
        <IconButton
          size="sm"
          data-part="turn-share"
          title={t('turn.share')}
          aria-label={t('turn.share')}
          onClick={e => {
            const msg = e.currentTarget.closest<HTMLElement>('[data-part="agent-message"]');
            if (msg) ctx?.share?.(turnIndex, msg);
          }}
        >
          <ImageIcon strokeWidth={1.5} />
        </IconButton>
      )}
      {ctx?.fork && ctx.agentId && (() => {
        const targets = forkTargets(ctx.agents ?? [], ctx.agentId);
        const inBranch = Boolean(ctx.inBranch);
        const agentItems = (branch: boolean) => targets.map(a => (
          <DropdownMenu.Item key={a.id} disabled={a.available === false} title={a.available === false ? t('agent.notInstalled') : undefined}
            onClick={() => ctx.fork!(turnIndex, a.id, branch)}>
            <OptionContent icon={<AgentMark id={a.id} name={a.name} />}>{a.name}</OptionContent>
          </DropdownMenu.Item>
        ));
        const renderKind = (branch: boolean, label: string, icon: ReactNode) => {
          if (targets.length <= 1) {
            const only = targets[0];
            return (
              <DropdownMenu.Item key={branch ? 'branch' : 'sibling'} disabled={!only || only.available === false}
                title={only?.available === false ? t('agent.notInstalled') : undefined}
                onClick={() => only && ctx.fork!(turnIndex, only.id, branch)}>
                <OptionContent icon={icon}>{label}</OptionContent>
              </DropdownMenu.Item>
            );
          }
          return (
            <DropdownMenu.SubmenuRoot key={branch ? 'branch' : 'sibling'}>
              <DropdownMenu.SubmenuTrigger>
                <OptionContent icon={icon}>{label}</OptionContent>
                <ChevronRight className="size-3 shrink-0 text-fg-3" strokeWidth={1.5} />
              </DropdownMenu.SubmenuTrigger>
              <DropdownMenu.Portal><DropdownMenu.Positioner side="inline-start" align="start" width="md"><DropdownMenu.Popup>
                <div className="scroll-none flex max-h-pop flex-col overflow-y-auto">
                  {agentItems(branch)}
                </div>
              </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
            </DropdownMenu.SubmenuRoot>
          );
        };
        return (
          <DropdownMenu.Root open={forkOpen} onOpenChange={setForkOpen}>
            <DropdownMenu.Trigger render={
              <IconButton size="sm" data-part="turn-fork" data-open={forkOpen || undefined} disabled={targets.length === 0} title={t('turn.fork')} aria-label={t('turn.fork')} aria-expanded={forkOpen}>
                <GitBranch strokeWidth={1.5} />
              </IconButton>
            } />
            <DropdownMenu.Portal><DropdownMenu.Positioner side="bottom" align="end" width={inBranch ? 'md' : 'sm'}><DropdownMenu.Popup>
              {forkOpen && (
                <div className="scroll-none flex max-h-pop flex-col overflow-y-auto">
                  {inBranch ? agentItems(true) : (
                    <>
                      {renderKind(true, t('session.fork.branch'), <CornerDownRight strokeWidth={1.5} />)}
                      {renderKind(false, t('session.fork.sibling'), <GitBranch strokeWidth={1.5} />)}
                    </>
                  )}
                </div>
              )}
            </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
          </DropdownMenu.Root>
        );
      })()}
      {stats && <Popover.Root open={statsOpen} onOpenChange={setStatsOpen}>
        <Popover.Trigger render={
          <IconButton size="sm" data-part="turn-stats" data-open={statsOpen || undefined} title={t('turn.stats')} aria-label={t('turn.stats')} aria-expanded={statsOpen}>
            <ChartNoAxesColumn strokeWidth={1.5} />
          </IconButton>
        } />
        <Popover.Portal><Popover.Positioner side="bottom" align="end" width="lg"><Popover.Popup>
          {statsOpen && <StatsCard turn={turn} model={modelLabel(turn.usage, settings, ctx?.controls ?? { modes: [], options: [] })} />}
        </Popover.Popup></Popover.Positioner></Popover.Portal>
      </Popover.Root>}
    </div>
  );
});

// A label / value line; an optional chip (cache share, context share) rides with the value on the right, so the label
// column stays a clean list
function StatRow({ label, value, chip }: { label: string; value: ReactNode; chip?: ReactNode }) {
  return (
    <div className="flex items-center gap-2 px-2 py-0.5 text-3">
      <span className="min-w-0 truncate text-fg-2">{label}</span>
      <span className="ml-auto flex shrink-0 items-center gap-2 text-fg-1">{chip}<span>{value}</span></span>
    </div>
  );
}

function StatChip({ children }: { children: ReactNode }) {
  return <span className="rounded-sm bg-active px-1 text-fg-2">{children}</span>;
}

// Digits large, the unit words between them small ("2 分钟 24 秒", "33 tok/s"); group separators (NBSP included) stay with the number
function Figure({ text }: { text: string }) {
  return <>{text.split(/(\d(?:[\d.,\u00a0\u202f]*\d)?)/).map((part, i) => part && (i % 2
    ? <Fragment key={i}>{part}</Fragment>
    : <span key={i} className="text-4 font-normal text-fg-3/60">{part}</span>))}</>;
}

const intFormats = new Map<string, Intl.NumberFormat>();
const pctFormats = new Map<string, Intl.NumberFormat>();

function intFormat(locale: string): Intl.NumberFormat {
  let fmt = intFormats.get(locale);
  if (!fmt) { fmt = new Intl.NumberFormat(locale); intFormats.set(locale, fmt); }
  return fmt;
}

function pctFormat(locale: string): Intl.NumberFormat {
  let fmt = pctFormats.get(locale);
  if (!fmt) { fmt = new Intl.NumberFormat(locale, { style: 'percent', maximumFractionDigits: 0 }); pctFormats.set(locale, fmt); }
  return fmt;
}

// Per-turn response statistics, no colour: the timing facts as tiles (duration, first token, output speed), then the
// token lines with the cache share as a chip on the input line, then the post-turn context with its share. Only what the
// peer actually reported: Kimi reports no tokens at all, so its card is the tiles plus the context line
function StatsCard({ turn, model }: { turn: AgentTurn; model?: string }) {
  const usage = turn.usage;
  const locale = useLocale();
  const numberFormatter = intFormat(locale);
  const percentFormatter = pctFormat(locale);
  const fmt = (n: number) => numberFormatter.format(n);
  // Floored, so a 99.6% hit never reads as a full 100%
  const pct = (part: number, whole: number) => percentFormatter.format(Math.floor(part / whole * 100) / 100);

  const tiles: { label: string; value: string }[] = [];
  if (turn.startedAt !== undefined && turn.endedAt !== undefined) tiles.push({ label: t('stats.duration'), value: elapsedDuration(turn, true) });
  const ttft = turnTtft(turn);
  if (ttft) tiles.push({ label: t('stats.firstToken'), value: ttft });
  const tps = turnOutputTps(turn);
  if (tps !== undefined) tiles.push({ label: t('stats.outputShort'), value: `${fmt(tps)} tok/s` });

  const tokenFields: [key: 'input' | 'output' | 'cachedRead' | 'cachedWrite' | 'reasoning', label: string][] = [
    ['input', t('stats.input')], ['cachedWrite', t('stats.cachedWrite')], ['output', t('stats.output')], ['reasoning', t('stats.reasoning')],
  ];
  // input / output render whenever reported, 0 included; the optional cache write / reasoning lines only when they carry
  // a non-zero count — Grok reports cacheCreationTokens: 0 on every turn, and a "0 tokens" line is noise. A stopped turn
  // whose counts are all zero reported nothing (claude-agent-acp answers a cancel with zeros), so it shows no token lines
  const unreported = turn.stop === 'cancelled' && !(['input', 'output', 'cachedRead', 'cachedWrite', 'reasoning'] as const).some(key => (usage?.[key] ?? 0) > 0);
  const cached = usage?.cachedRead && usage.input ? <StatChip>{t('stats.cacheHit', { pct: pct(usage.cachedRead, usage.input) })}</StatChip> : undefined;
  const tokenRows = tokenFields.filter(([key]) => { const v = usage?.[key]; return !unreported && v !== undefined && (key === 'input' || key === 'output' || v > 0); })
    .map(([key, label]) => <StatRow key={key} label={label} value={fmt(usage![key]!)} chip={key === 'input' ? cached : undefined} />);
  const context = usage?.context;

  return (
    <div className="flex flex-col gap-1 p-1 tabular-nums">
      <div className="flex h-ctl items-center justify-between gap-3 px-2">
        <span className="shrink-0 text-2 font-medium text-fg-1">{t('turn.stats')}</span>
        {model && <span className="min-w-0 truncate text-3 text-fg-3" title={model}>{model}</span>}
      </div>
      {tiles.length > 0 && (
        <div className="mx-1.5 grid grid-flow-col auto-cols-[1fr] gap-px overflow-hidden rounded-md bg-line">
          {tiles.map(tile => (
            <div key={tile.label} className="flex flex-col gap-0.5 bg-bg-2 px-2 py-1.5">
              <span className="whitespace-nowrap text-2 font-semibold text-fg-1"><Figure text={tile.value} /></span>
              <span className="truncate text-4 text-fg-3/60" title={tile.label}>{tile.label}</span>
            </div>
          ))}
        </div>
      )}
      {(tokenRows.length > 0 || context) && (
        <div className="flex flex-col">
          {tokenRows}
          {context && <>
            {tokenRows.length > 0 && <div className="mx-2 my-1 border-t border-line" />}
            <StatRow label={t('stats.contextShort')} chip={<StatChip>{pct(context.used, context.size)}</StatChip>}
              value={<>{fmt(context.used)}<span className="text-fg-3"> / {fmt(context.size)}</span></>} />
          </>}
        </div>
      )}
    </div>
  );
}
