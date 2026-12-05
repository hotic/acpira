import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { StorageAction, StorageOutcome } from '@acpira/shared/storage';
import { outcomeToast, settlePending } from '../settings/StoragePage';

const buttonSource = readFileSync(join(import.meta.dirname, '../ui/Button.tsx'), 'utf8');

describe('StoragePage busy state and outcome toasts', () => {
  it('keeps an action busy when an unrelated scan reply arrives without an outcome', () => {
    const busy = new Set<StorageAction['kind']>(['cleanResidue']);
    // Plain scan reply (outcome: undefined, no error) must not re-enable the Clean button early
    expect(settlePending(busy, undefined, false)).toBe(busy);
    // An unrelated action's outcome leaves cleanResidue pending
    const other: StorageOutcome = { action: 'deleteSessions', done: ['s1'], skipped: [], freed: 100 };
    expect(settlePending(busy, other, false)).toBe(busy);
    // The matching outcome clears only that action
    const done: StorageOutcome = { action: 'cleanResidue', done: ['agentLog:/x'], skipped: [], freed: 100 };
    expect([...settlePending(busy, done, false)]).toEqual([]);
    // A reply carrying a fresh top-level error clears pending actions
    expect([...settlePending(busy, undefined, true)]).toEqual([]);
  });

  it('reports both freed bytes and the first skip reason when cleanup partially succeeds', () => {
    const partial = outcomeToast({
      action: 'cleanResidue',
      done: ['agentLog:/a'],
      skipped: [{ id: 'engineLog:/b', reason: 'Permission denied' }],
      freed: 5_000_000,
    });
    expect(partial?.text).toBe('Freed 5.0 MB, Permission denied');

    const allSkipped = outcomeToast({
      action: 'cleanResidue',
      done: [],
      skipped: [{ id: 'engineLog:/b', reason: 'Permission denied' }],
      freed: 0,
    });
    expect(allSkipped?.text).toBe('Permission denied');

    const deleted = outcomeToast({
      action: 'deleteSessions',
      done: ['s1', 's2'],
      skipped: [{ id: 's3', reason: 'Pinned sessions are kept.' }],
      freed: 1200,
    });
    expect(deleted?.text).toBe('Sessions deleted: 2, Pinned sessions are kept.');
    expect(deleted?.undo).toEqual(['s1', 's2']);
  });

  it('styles disabled Button controls so non-clickable actions dim and stop hovering', () => {
    expect(buttonSource).toContain('disabled:opacity-40');
    expect(buttonSource).toContain('enabled:hover:bg-active');
  });
});
