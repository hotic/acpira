import { Fragment, useEffect, useState } from 'react';
import type { AccountQuota, QuotaWindow } from '@acpira/shared/transcript';
import { cn } from './cn';
import { getLocale, t, tOr } from '../i18n';

// Remaining allowance controls the tube color: healthy, low, nearly exhausted.
const LOW = 0.3;
const CRITICAL = 0.1;

// Each window has a metadata line above its tube: its name, the time to its reset in a dimmer tone, its share. The
// tubes sit closer to each other than the block does to the identity above it. Wide account rows place windows side
// by side.
// `stale`: the last read failed, so these are the last known figures: grey tubes and dimmed text.
// Windows that come in pairs under one label (a model group's 5-hour and weekly allowance) share a row at any width: the
// label once, then each window's reset and share, which is what tells the two apart.
export function QuotaBars({ quota, stale, retryAt, className }: { quota: AccountQuota; stale?: boolean; retryAt?: string; className?: string }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(timer);
  }, []);
  const balance = balanceLabel(quota);
  if (!quota.windows.length && !balance) return null;
  const pairs = labelPairs(quota.windows);
  const updated = localTime(quota.fetchedAt);
  const info = [updated && t('quota.updatedAt', { time: updated }), quotaRetryHint(retryAt)].filter(Boolean).join('\n');
  const labels = quota.windows.map(w => {
    const pct = percentage(w, now);
    const label = windowLabel(w.id);
    return [pct == null ? label : t('quota.aria', { window: label, pct }), resetLabel(w, now)].join(t('common.metaSep'));
  });
  return (
    <span
      role="img"
      aria-label={[...labels, balance, info].filter(Boolean).join(t('common.listSep'))}
      className={cn('@container/quota block w-full min-w-0 pt-2 text-3 tabular-nums', stale ? 'text-fg-3' : 'text-fg-2', className)}
    >
      {pairs
        ? <span className="grid grid-cols-[auto_minmax(0,1fr)_minmax(0,1fr)] gap-x-gap gap-y-1.5">
          {pairs.map(([a, b]) => <Fragment key={a.id}>
            <span className={cn('self-center whitespace-nowrap', !stale && 'text-fg-1')}>{windowLabel(a.id)}</span>
            <QuotaBar window={a} now={now} stale={stale} info={info} bare />
            <QuotaBar window={b} now={now} stale={stale} info={info} bare />
          </Fragment>)}
        </span>
        : <span className={cn('grid grid-cols-1 gap-x-gap gap-y-1.5', quota.windows.length > 1 && '@quota/quota:grid-cols-2')}>
          {quota.windows.map(w => <QuotaBar key={w.id} window={w} now={now} stale={stale} info={info} />)}
        </span>}
      {balance && <span className={cn('flex min-w-0 items-baseline justify-between gap-2', quota.windows.length > 0 && 'mt-2')} title={balance}>
        <span className="min-w-0 truncate">{t('quota.onDemandBalance')}</span>
        <span className="shrink-0 whitespace-nowrap">{formatBalance(quota.onDemandBalanceUsd!)}</span>
      </span>}
    </span>
  );
}

function localTime(iso?: string) {
  if (!iso || !Number.isFinite(Date.parse(iso))) return undefined;
  const date = new Date(iso);
  return date.toDateString() === new Date().toDateString() ? date.toLocaleTimeString(getLocale()) : date.toLocaleString(getLocale());
}

export function quotaRetryHint(retryAt?: string) {
  if (!retryAt || Date.parse(retryAt) <= Date.now()) return undefined;
  const time = localTime(retryAt);
  return time && t('quota.retryAt', { time });
}

// Once a window has reset, its previous reading says nothing about the new period.
function percentage(w: QuotaWindow, now: number) {
  return w.resetsAt && Date.parse(w.resetsAt) <= now ? undefined : Math.round(w.remaining * 100);
}

// The windows two by two when every such pair shares its label; undefined for any other list
function labelPairs(windows: QuotaWindow[]): [QuotaWindow, QuotaWindow][] | undefined {
  if (!windows.length || windows.length % 2) return undefined;
  const pairs: [QuotaWindow, QuotaWindow][] = [];
  for (let i = 0; i < windows.length; i += 2) {
    const [a, b] = [windows[i]!, windows[i + 1]!];
    if (windowLabel(a.id) !== windowLabel(b.id)) return undefined;
    pairs.push([a, b]);
  }
  return pairs;
}

// `bare`: a window in a labelled pair, without its own label and, where the row is narrow, with the reset in its largest
// unit only, or a dash for a window without one: "Not started" does not fit half a narrow row in most languages (the
// hint and the wide row keep the words)
const NO_RESET = '—';
function QuotaBar({ window: w, now, stale, bare, info }: { window: QuotaWindow; now: number; stale?: boolean; bare?: boolean; info: string }) {
  const pct = percentage(w, now);
  const label = windowLabel(w.id);
  const time = w.resetsAt && Number.isFinite(Date.parse(w.resetsAt)) ? fmtUntil(w.resetsAt, now) : undefined;
  const ahead = !!time && Date.parse(w.resetsAt!) > now;
  const hint = pct == null ? resetLabel(w, now) : time ? t('quota.hint', { window: label, pct, time }) : t('quota.hintNoReset', { window: label, pct });
  return (
    <span className="flex min-w-0 flex-col gap-1" title={[hint, info].filter(Boolean).join('\n')}>
      <span className={cn('grid min-w-0 items-center whitespace-nowrap', bare ? 'grid-cols-[minmax(0,1fr)_auto] gap-x-1 @quota/quota:gap-x-2' : 'grid-cols-[auto_minmax(0,1fr)_auto] gap-x-2')}>
        {!bare && <span className={cn('shrink-0', !stale && 'text-fg-1')}>{label}</span>}
        <span className="min-w-0 max-w-full justify-self-start truncate text-fg-3/85" title={w.resetsAt && Number.isFinite(Date.parse(w.resetsAt)) ? new Date(w.resetsAt).toLocaleString() : undefined}>
          {bare && <span className="@quota/quota:hidden">{ahead ? fmtUntil(w.resetsAt!, now, true, true) : NO_RESET}</span>}
          <span className={cn(bare && 'hidden @quota/quota:inline')}>{ahead ? fmtUntil(w.resetsAt!, now, true) : resetLabel(w, now)}</span>
        </span>
        <span className="ml-auto shrink-0">{pct == null ? NO_RESET : `${pct}%`}</span>
      </span>
      <span className="h-(--quota-track) overflow-hidden rounded-full bg-active">
        <span
          className={cn('block h-full rounded-full transition-[width,background-color] duration-(--quota-fill-duration) ease-out', stale ? 'bg-fg-3/50' : w.remaining <= CRITICAL ? 'bg-(--quota-danger)' : w.remaining <= LOW ? 'bg-(--quota-warn)' : 'bg-(--quota-ok)')}
          style={{ width: `${pct ?? 0}%` }}
        />
      </span>
    </span>
  );
}

// Compact one-line summary for tooltips ("Weekly 94%"); several windows joined with a comma
export function quotaSummary(quota: AccountQuota): string {
  const now = Date.now();
  const labels = quota.windows.map(w => {
    const pct = percentage(w, now);
    return `${windowLabel(w.id)} ${pct == null ? NO_RESET : `${pct}%`}`;
  });
  return [...labels, balanceLabel(quota)].filter(Boolean).join(t('common.metaSep'));
}

function formatBalance(amount: number): string {
  return new Intl.NumberFormat(getLocale(), { style: 'currency', currency: 'USD', currencyDisplay: 'narrowSymbol' }).format(amount);
}

function balanceLabel(quota: AccountQuota): string | undefined {
  return quota.onDemandBalanceUsd !== undefined && Number.isFinite(quota.onDemandBalanceUsd)
    ? `${t('quota.onDemandBalance')} ${formatBalance(quota.onDemandBalanceUsd)}` : undefined;
}

// Window ids come from the provider; the known ones are translated, anything else is shown as sent
function windowLabel(id: string): string {
  return tOr(`quota.window.${id}`, id);
}

// The compact badge shows up to two units; the tooltip names the exact reset timestamp.
// An untouched window has no reset yet (Claude starts the 5-hour clock on the first message), so it reads as idle.
function resetLabel(w: QuotaWindow, now: number): string {
  if (!w.resetsAt || !Number.isFinite(Date.parse(w.resetsAt))) return t(w.remaining >= 1 ? 'quota.resetIdle' : 'quota.resetUnknown');
  if (Date.parse(w.resetsAt) <= now) return t('quota.resetPending');
  return t('quota.reset', { time: fmtUntil(w.resetsAt, now) });
}

function fmtUntil(iso: string, now: number, compact = false, largestOnly = false): string {
  const ms = Math.max(0, Date.parse(iso) - now);
  const minutes = Math.ceil(ms / 60_000);
  const unit = (name: 'minutes' | 'hours' | 'days', n: number) => t(compact ? `quota.time.short.${name}` : `quota.time.${name}`, { n });
  // CJK short units read as one run ("1小时30分"); Korean and the alphabetic locales space them
  const separator = compact && ['zh-CN', 'zh-TW', 'ja'].includes(getLocale()) ? '' : ' ';
  if (minutes < 60) return unit('minutes', minutes);
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return [unit('hours', hours), minutes % 60 && !largestOnly ? unit('minutes', minutes % 60) : undefined].filter(Boolean).join(separator);
  return [unit('days', Math.floor(hours / 24)), hours % 24 && !largestOnly ? unit('hours', hours % 24) : undefined].filter(Boolean).join(separator);
}
