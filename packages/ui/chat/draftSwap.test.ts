import { describe, expect, it } from 'vitest';
import type { SessionSummary } from '@acpira/shared/transcript';
import { startSwap, swapList } from './draftSwap';

const s = (id: string): SessionSummary => ({ id, agent: 'fake', title: id, cwd: '/w', createdAt: '', updatedAt: '' }) as SessionSummary;
const ids = (list?: SessionSummary[]) => list?.map(x => x.id);

describe('a blank draft replaced by a new session', () => {
  const list = [s('pinned'), s('draft'), s('older')];
  const swap = startSwap(list, 'draft')!;

  it('starts only from a listed session', () => {
    expect(startSwap(list, 'unlisted')).toBeUndefined();
    expect(swap.held).toBe(list[1]);
  });

  it('keeps the same array while nothing changed', () => {
    expect(swapList(swap, list, 'draft')).toBe(list);
  });

  it('keeps the draft where it was when a push drops it first', () => {
    expect(ids(swapList(swap, [s('pinned'), s('older')], 'draft'))).toEqual(['pinned', 'draft', 'older']);
    expect(ids(swapList(swap, [s('pinned')], 'draft'))).toEqual(['pinned', 'draft']);
  });

  it('holds the replacement back until it is on screen', () => {
    const both = [s('pinned'), s('next'), s('draft'), s('older')];
    expect(ids(swapList(swap, both, 'draft'))).toEqual(['pinned', 'draft', 'older']);
    // On screen before the list names it: the draft's row still stands in
    expect(ids(swapList(swap, [s('pinned'), s('older')], 'next'))).toEqual(['pinned', 'draft', 'older']);
  });

  it('ends once the session on screen is listed, or none is', () => {
    expect(swapList(swap, [s('pinned'), s('next'), s('older')], 'next')).toBeUndefined();
    expect(swapList(swap, list, 'older')).toBeUndefined();
    expect(swapList(swap, list, undefined)).toBeUndefined();
  });
});
