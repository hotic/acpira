import { expect, it } from 'vitest';
import { applySessionPatch, applySubagentPatch, mergeSubagentPatches, type SessionPatch, type SubagentPatch } from '../sessionPatch';
import type { SessionView, Turn } from '../transcript';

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

it('applies and merges subagent patches while keeping unchanged turns and blocks by reference', () => {
  const r1User: Turn = { role: 'user', text: 'round 1' };
  const r1Agent: Turn = { role: 'agent', blocks: [{ type: 'text', markdown: 'answer 1' }] };
  const r2User: Turn = { role: 'user', text: 'round 2' };
  const keptBlock = { type: 'tool_call' as const, id: 'c1', kind: 'read' as const, verb: 'Read', status: 'completed' as const };
  const base = {
    rev: 5,
    running: true,
    turns: [r1User, r1Agent, r2User, { role: 'agent' as const, blocks: [keptBlock, { type: 'text' as const, markdown: 'hi', streaming: true }] }],
  };
  const p1: SubagentPatch = {
    sessionId: 's1', subagentId: 'n2', base: 5, rev: 6, running: true, keep: 3,
    turns: [{ role: 'agent', blocks: [] }], keepBlocks: 2, blocks: [], textAppend: ' there',
  };
  const p2: SubagentPatch = {
    sessionId: 's1', subagentId: 'n2', base: 6, rev: 7, running: false, keep: 3,
    turns: [{ role: 'agent', blocks: [] }], keepBlocks: 2, blocks: [], textAppend: '!', textStreaming: 'sealed', textEndedAt: 99,
  };
  const step1 = applySubagentPatch(base, p1)!;
  expect(step1.turns[0]).toBe(r1User);
  expect(step1.turns[1]).toBe(r1Agent);
  expect(step1.turns[2]).toBe(r2User);
  expect(step1.turns[3]?.role === 'agent' && step1.turns[3].blocks[0]).toBe(keptBlock);
  const step2 = applySubagentPatch(step1, p2)!;
  expect(step2).toEqual({
    rev: 7, running: false,
    turns: [r1User, r1Agent, r2User, { role: 'agent', blocks: [keptBlock, { type: 'text', markdown: 'hi there!', streaming: false, endedAt: 99 }] }],
  });

  const merged = mergeSubagentPatches(p1, p2)!;
  expect(applySubagentPatch(base, merged)).toEqual(step2);
  expect(applySubagentPatch(base, { ...p1, base: 4 })).toBeUndefined();
});
