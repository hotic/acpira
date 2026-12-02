import { expect, it } from 'vitest';
import { applySessionPatch, type SessionPatch } from '../sessionPatch';
import type { SessionView } from '../transcript';

it('requires the same window even when the base revision and kept length match', () => {
  const current: SessionView = {
    id: 's', agent: 'fake', title: '', cwd: '', status: 'ready', running: false, rev: 3,
    createdAt: '', updatedAt: '', commands: [], controls: { modes: [], options: [] },
    earlier: { turns: 2, blocks: 1 }, turns: [{ role: 'agent', blocks: [] }],
  };
  const patch: SessionPatch = { id: 's', base: 3, view: { ...current, rev: 4, turns: [] }, keep: 1, turns: [] };
  for (const earlier of [undefined, { turns: 1, blocks: 1 }, { turns: 2, blocks: 0 }]) {
    expect(applySessionPatch({ ...current, earlier }, patch)).toBeUndefined();
  }
  expect(applySessionPatch(current, { ...patch, view: { ...patch.view, earlier: { ...current.earlier! } } })?.turns[0]).toBe(current.turns[0]);
});
