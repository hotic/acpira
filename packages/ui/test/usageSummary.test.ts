import { describe, expect, it } from 'vitest';
import type { UsageView } from '@acpira/shared/usage';
import { addDays, dayOf, daysOf, hourOf, hoursOf, modelLabels, periodStart } from '../usage/summary';

describe('usage summary folding', () => {
  it('folds days identically across repeated UTC hours and scopes hoursOf by from cutoff', () => {
    const today = dayOf(Date.UTC(2026, 11, 21, 12));
    const oldHour = addDays(today, -20);
    const cutoff = periodStart('7', today);
    const beforeCutoff = cutoff - 3_600_000;
    const atCutoff = cutoff;
    const recentHour = hourOf(today + 3_600_000);
    const view: UsageView = {
      sessions: [
        { agent: 'claude', cwd: '/Users/dev/a' },
        { agent: 'codex', cwd: '/Users/dev/b' },
      ],
      models: [{ id: 'opus', name: 'Opus 5.5' }],
      rows: [
        { at: oldHour, session: 0, model: 0, tokens: 100 },
        { at: beforeCutoff, session: 0, model: 0, tokens: 200 },
        { at: atCutoff, session: 0, model: 0, tokens: 300 },
        { at: recentHour, session: 0, model: 0, tokens: 400 },
        { at: recentHour, session: 1, model: 0, tokens: 500 },
      ],
    };
    const labels = modelLabels(view);
    const days = daysOf(view, labels);
    expect(days.get(dayOf(recentHour))?.tokens).toBe(900);
    expect(days.get(dayOf(oldHour))?.tokens).toBe(100);

    const allHours = hoursOf(view, labels);
    expect(allHours.size).toBe(4);

    const scopedHours = hoursOf(view, labels, cutoff);
    expect(scopedHours.has(hourOf(oldHour))).toBe(false);
    expect(scopedHours.has(hourOf(beforeCutoff))).toBe(false);
    expect(scopedHours.get(hourOf(atCutoff))?.tokens).toBe(300);
    expect(scopedHours.get(hourOf(recentHour))?.tokens).toBe(900);
  });
});
