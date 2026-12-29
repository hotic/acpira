// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import type { SessionMatch } from '@acpira/shared/protocol';
import type { Turn } from '@acpira/shared/transcript';
import { ChatFind } from '../chat/ChatFind';
import { collectTextMatches, matchAt, matchGroups } from '../chat/chatMatches';
import { makeSessionLinkTarget } from '../chat/linkJump';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const turns: Turn[] = [{ role: 'user', text: 'check' }, { role: 'agent', blocks: [{ type: 'text', markdown: '深渊结晶' }] }];
const earlier = { turns: 6, blocks: 0, rounds: 3 };

describe('chat find', () => {
  it('joins inline nodes, excludes closed folds and maps original offsets after Unicode case changes', () => {
    const body = document.createElement('div');
    body.innerHTML = '<p>İ 深渊<strong>结晶</strong>  a.b</p><p inert>深渊结晶 a.b</p><p>深渊结晶 axb</p>';
    const hits = collectTextMatches(body, '深渊结晶 A.B');
    expect(hits.map(r => r.toString())).toEqual(['深渊结晶  a.b']);
  });

  it('combines saved, repeated and live matches without counting a restored page twice', () => {
    const body = document.createElement('div');
    body.innerHTML = '<div data-turn="7">深渊结晶 <b>深渊结晶</b></div>';
    const ranges = collectTextMatches(body, '深渊结晶');
    const groups = matchGroups(turns, earlier, ranges, [[2, 'user', 1], [4, 'reply', 1]]);
    expect(matchAt(groups, -1)).toMatchObject({ index: 2, count: 3, position: { turn: 4, ordinal: 1 } });
    expect(matchAt(groups, 3)?.position.turn).toBe(2);
    expect(matchAt(groups, { turn: 4, source: 'reply', ordinal: 0 })?.range).toBe(ranges[0]);
  });

  it('starts at the selected preview and navigates by saved round, ignoring late replies after switching', async () => {
    vi.useFakeTimers();
    const host = document.createElement('div');
    const body = document.createElement('div');
    document.body.append(host, body);
    const root = createRoot(host);
    const seek = vi.fn();
    const bridge = { current: { seek, releaseFollow: vi.fn(), mountAll: vi.fn() } };
    const initial = { turn: 2, text: '深渊结晶', source: 'reply' } as const;
    const target = makeSessionLinkTarget('s', initial, () => 1);
    const requests: ((reply: { hits: SessionMatch[]; filtered: boolean }) => void)[] = [];
    const search = vi.fn(() => new Promise<{ hits: SessionMatch[]; filtered: boolean }>(resolve => requests.push(resolve)));
    const props = { root: { current: body }, bridge, search, turns, earlier, initialQuery: initial.text, onClose: vi.fn() };
    try {
      await act(async () => { root.render(createElement(ChatFind, { ...props, sessionId: 's', focusSeq: 1, initial: target?.search })); });
      await act(async () => { vi.advanceTimersByTime(110); });
      expect(seek).toHaveBeenCalledWith(initial, 0);
      expect(search).toHaveBeenCalledWith(initial.text, { session: 's', inChat: true });
      await act(async () => { requests[0]!({ filtered: true, hits: [{ id: 's', snippet: '', occurrences: [[1, 'user', 1], [2, 'reply', 1]] }] }); });
      expect(host.textContent).toContain('2/2');
      act(() => { host.querySelector('input')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
      expect(seek).toHaveBeenLastCalledWith({ turn: 1, text: initial.text, source: 'user' }, 0);
      expect(bridge.current.mountAll).not.toHaveBeenCalled();
      for (const id of ['other', 'last']) {
        await act(async () => { root.render(createElement(ChatFind, { ...props, sessionId: id, focusSeq: 2 })); });
        await act(async () => { vi.advanceTimersByTime(110); });
      }
      await act(async () => { requests[2]!({ filtered: true, hits: [] }); });
      await act(async () => { requests[1]!({ filtered: true, hits: [{ id: 'other', snippet: '', occurrences: [[1, 'user', 2]] }] }); });
      expect(host.textContent).not.toContain('1/2');
      expect(seek).toHaveBeenLastCalledWith();
    } finally {
      act(() => root.unmount());
      host.remove();
      body.remove();
      vi.useRealTimers();
    }
  });
});
