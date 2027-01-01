import { QuotaWindow } from '../wire/Wire';
import { currentLocale, t } from '../store/L10n';

// The quota windows' wording (apps/ios Chat/AccountQuota.swift QuotaTime, QuotaBars.tsx): labels, which windows pair up
// under one label, and the reset countdown in up to two units.

/** Shown in a bare narrow cell when a window has no upcoming reset */
const NO_RESET: string = '—';

/** Known window ids translated, anything else shown as sent */
export function quotaWindowLabel(id: string): string {
  const key = `quota.window.${id}`;
  const text = t(key);
  return text === key ? id : text;
}

export function quotaPercent(w: QuotaWindow, now: number): number | undefined {
  const at = resetAt(w);
  if (at !== undefined && at <= now) {
    return undefined;
  }
  return Math.min(100, Math.max(0, Math.round(w.remaining * 100)));
}

/** The windows two by two when every such pair shares its label (a model group's 5-hour and weekly allowance) */
export function quotaLabelPairs(windows: QuotaWindow[]): QuotaWindow[][] | undefined {
  if (windows.length === 0 || windows.length % 2 !== 0) {
    return undefined;
  }
  const pairs: QuotaWindow[][] = [];
  for (let i = 0; i < windows.length; i += 2) {
    if (quotaWindowLabel(windows[i].id) !== quotaWindowLabel(windows[i + 1].id)) {
      return undefined;
    }
    pairs.push([windows[i], windows[i + 1]]);
  }
  return pairs;
}

/** The windows two to a line, for a wide card */
export function quotaRows(windows: QuotaWindow[]): QuotaWindow[][] {
  const rows: QuotaWindow[][] = [];
  for (let i = 0; i < windows.length; i += 2) {
    rows.push(windows.slice(i, i + 2));
  }
  return rows;
}

function unit(name: string, n: number, compact: boolean): string {
  return t(compact ? `quota.time.short.${name}` : `quota.time.${name}`, new Map<string, string>([['n', `${n}`]]));
}

/** The time left until `at`: up to two units, compact ones run together in CJK */
function until(at: number, now: number, compact: boolean, largestOnly: boolean): string {
  const minutes = Math.ceil(Math.max(0, at - now) / 60000);
  const separator = compact && ['zh-CN', 'zh-TW', 'ja'].includes(currentLocale()) ? '' : ' ';
  if (minutes < 60) {
    return unit('minutes', minutes, compact);
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return !largestOnly && minutes % 60 > 0 ? unit('hours', hours, compact) + separator + unit('minutes', minutes % 60, compact)
      : unit('hours', hours, compact);
  }
  const days = Math.floor(hours / 24);
  return !largestOnly && hours % 24 > 0 ? unit('days', days, compact) + separator + unit('hours', hours % 24, compact)
    : unit('days', days, compact);
}

function resetAt(w: QuotaWindow): number | undefined {
  if (w.resetsAt === undefined) {
    return undefined;
  }
  const at = Date.parse(w.resetsAt);
  return isNaN(at) ? undefined : at;
}

/** The metadata line's reset text: a bare narrow cell keeps only the largest unit or a dash */
export function quotaResetText(w: QuotaWindow, now: number, bare: boolean, wide: boolean): string {
  const at = resetAt(w);
  const ahead = at !== undefined && at > now;
  if (bare && !wide) {
    return ahead ? until(at as number, now, true, true) : NO_RESET;
  }
  if (ahead) {
    return until(at as number, now, true, false);
  }
  return at === undefined ? t(w.remaining >= 1 ? 'quota.resetIdle' : 'quota.resetUnknown') : t('quota.resetPending');
}
