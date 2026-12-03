import { Block } from '../wire/Blocks';
import { t } from '../store/L10n';
import { tp } from './Folding';

// chat/scheduleTime.ts, as apps/ios AcpiraUI/Logic/ScheduleTime.swift and apps/android logic/ScheduleTime.kt port it:
// Antigravity's `schedule` rows carry their timer (`300s`) or cadence (a 5-field cron) in `meta`

export function isScheduleTool(b: Block): boolean {
  return b.verbKey === 'verb.schedule' || b.verbKey === 'verb.scheduleCron';
}

function pad2(n: number): string {
  return n < 10 ? `0${n}` : `${n}`;
}

/** -1 unless `s` is one or two digits inside the range */
function intIn(s: string, min: number, max: number): number {
  if (!/^\d{1,2}$/.test(s)) {
    return -1;
  }
  const n = Number(s);
  return n >= min && n <= max ? n : -1;
}

/** N of `*` + `/N`, else 0 */
function every(s: string): number {
  const m = /^\*\/(\d+)$/.exec(s);
  return m === null ? 0 : Number(m[1]);
}

/** What a schedule row's trailing slot says; a cron expression it cannot put in words stays as written */
export function formatScheduleMeta(meta: string): string {
  const trimmed = meta.trim();
  const secs = /^(\d+)s$/.exec(trimmed);
  if (secs !== null) {
    const total = Number(secs[1]);
    const h = Math.floor(total / 3600);
    const m = Math.floor(total % 3600 / 60);
    const s = total % 60;
    let time = tp('turns.elapsed.s', 's', `${s}`);
    if (h > 0) {
      time = m > 0 ? tp('schedule.hm', 'h', `${h}`, 'm', `${m}`) : tp('schedule.h', 'h', `${h}`);
    } else if (m > 0) {
      time = s > 0 ? tp('turns.elapsed.ms', 'm', `${m}`, 's', `${s}`) : tp('turns.elapsed.m', 'm', `${m}`);
    }
    return tp('schedule.in', 'time', time);
  }
  const fields = trimmed.split(/\s+/);
  if (fields.length !== 5 || fields[2] !== '*' || fields[3] !== '*' || fields[4] !== '*') {
    return trimmed;
  }
  const min = fields[0];
  const hour = fields[1];
  if (every(min) > 0 && hour === '*') {
    return tp('schedule.everyM', 'm', `${every(min)}`);
  }
  if (min === '0' && hour === '*') {
    return t('schedule.hourly');
  }
  if (min === '0' && every(hour) > 0) {
    return every(hour) === 1 ? t('schedule.hourly') : tp('schedule.everyH', 'h', `${every(hour)}`);
  }
  const m = intIn(min, 0, 59);
  if (m >= 0 && hour === '*') {
    return tp('schedule.hourlyAt', 'mm', pad2(m));
  }
  const h = intIn(hour, 0, 23);
  if (m >= 0 && h >= 0) {
    return tp('schedule.daily', 'time', `${pad2(h)}:${pad2(m)}`);
  }
  return trimmed;
}
