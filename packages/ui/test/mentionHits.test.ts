// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { FileHit } from '@acpira/shared/protocol';
import { useMentionHits } from '../chat/Mention';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

it('closes the list once a search finds nothing, and opens it again only on a match', async () => {
  const search = async (q: string): Promise<FileHit[]> => (q === 'readme' ? [{ uri: 'file:///w/README.md', path: 'README.md' }] : []);
  let list!: ReturnType<typeof useMentionHits>;
  const Probe = ({ query }: { query?: string }) => { list = useMentionHits(query, search); return null; };
  const root = createRoot(document.createElement('div'));
  const type = (query?: string) => act(async () => root.render(createElement(Probe, { query })));
  const answer = () => act(async () => { await vi.advanceTimersByTimeAsync(100); });

  await type('一个');
  expect(list.open).toBe(true);
  await answer();
  expect(list.open).toBe(false);
  // Still closed while the next keystroke's search is on its way: no loading row flashes under prose
  await type('一个小组');
  expect(list.open).toBe(false);
  await type('readme');
  await answer();
  expect(list.open).toBe(true);
  expect(list.hits).toHaveLength(1);
  act(() => root.unmount());
});
