import { describe, expect, it, vi } from 'vitest';
import type { SessionSummary } from '@acpira/shared/transcript';
import { SessionDeletes } from '../sessionDeletes';

const row = (id: string): SessionSummary => ({ id, title: id, agent: 'codex', cwd: '/repo', updatedAt: '' });
const a = row('a'), b = row('b');

function fixture() {
  const send = vi.fn<(id: string, requestId: string) => void>();
  let visible: SessionSummary[] = [];
  const deletes = new SessionDeletes(rows => { visible = rows; }, send);
  deletes.list([a, b]);
  const receipt = (at: number, undo: boolean, deleted: boolean) => deletes.settle(send.mock.calls[at]![1], undo, deleted);
  return { deletes, send, receipt, visible: () => visible };
}

describe('session deletion in the requesting page', () => {
  it('removes on click and restores only the refused row from the latest push', async () => {
    const { deletes, send, receipt, visible } = fixture();
    const first = deletes.remove('a');
    expect(visible()).toEqual([b]);
    await deletes.remove('a');
    expect(send).toHaveBeenCalledTimes(1);
    const second = deletes.remove('b');
    const renamed = { ...b, title: 'updated elsewhere' };
    deletes.list([renamed, a]);
    expect(visible()).toEqual([]);
    receipt(1, false, false);
    expect(await second).toBe(false);
    expect(visible()).toEqual([renamed]);
    receipt(0, true, true);
    expect(await first).toBe(true);
    deletes.list([a, renamed]);
    expect(visible()).toEqual([renamed]);
    deletes.list([renamed]);
    deletes.list([renamed, a]); // restored
    expect(visible()).toEqual([renamed, a]);
  });

  it('waits for the matching receipt after a list gap; deletion without undo is still a success', async () => {
    const { deletes, receipt, visible } = fixture();
    const done = vi.fn();
    const result = deletes.remove('a', done);
    deletes.list([b]);
    deletes.settle('another request', true, true);
    deletes.list([a, b]);
    expect(done).not.toHaveBeenCalled();
    expect(visible()).toEqual([b]);
    receipt(0, false, true);
    expect(await result).toBe(false);
    expect(done).toHaveBeenCalledExactlyOnceWith(true);
  });

  it('shows an immediate undo even when the host coalesces away the intervening list gap', async () => {
    const { deletes, receipt, visible } = fixture();
    const result = deletes.remove('a');
    receipt(0, true, true);
    expect(await result).toBe(true);
    expect(visible()).toEqual([b]);
    deletes.restoring('a');
    deletes.list([a, b]);
    expect(visible()).toEqual([a, b]);
  });

  it('takes the new init list and ignores a receipt from before reconnection', async () => {
    const { deletes, receipt, visible } = fixture();
    const old = deletes.remove('b');
    deletes.reset();
    deletes.list([a, b]);
    expect(await old).toBe(false);
    const retry = deletes.remove('b');
    receipt(0, true, true);
    expect(visible()).toEqual([a]);
    receipt(1, false, false);
    expect(await retry).toBe(false);
    expect(visible()).toEqual([a, b]);
  });
});
