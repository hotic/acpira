import { describe, expect, it } from 'vitest';
import type { AgentBlock, PlanDocumentBlock } from '@acpira/shared/transcript';
import { splitPlanSections } from '../chat/planSections';
import { splitCodexBlocks } from '../chat/folding';

const plan: PlanDocumentBlock = { type: 'plan_document', id: 'plan', toolCallId: 'write',
  approvalToolCallId: 'exit', title: 'Demo', markdown: '# Demo', status: 'ready' };
const write: AgentBlock = { type: 'tool_call', id: 'write', kind: 'edit', verb: 'Edit', status: 'completed' };
const exit: AgentBlock = { type: 'tool_call', id: 'exit', kind: 'switch_mode', verb: 'Exit plan mode', status: 'completed' };
const thought: AgentBlock = { type: 'thought', text: 'Start implementation.', streaming: true };
const reply: AgentBlock = { type: 'text', markdown: 'Implementing now.', streaming: true };

describe('chronological plan sections', () => {
  it('shows one question record instead of the matching tool across question outcomes', () => {
    const ask: AgentBlock = { type: 'tool_call', id: 'ask', kind: 'other', verb: 'Ask', status: 'completed' };
    for (const outcome of [undefined, 'answered', 'skipped', 'cancelled'] as const) {
      const question: AgentBlock = { type: 'question', id: 'question', toolCallId: ask.id, questions: [], outcome };
      const blocks = [ask, reply, question];
      expect(splitPlanSections(blocks)).toEqual([{ key: 'start', blocks: [reply, question] }]);
      expect(blocks).toEqual([ask, reply, question]);
    }
  });

  it('preserves unlinked question tools and failed-tool diagnostics', () => {
    const ask: AgentBlock = { type: 'tool_call', id: 'ask', kind: 'other', verb: 'Ask', status: 'completed' };
    const question: AgentBlock = { type: 'question', id: 'question', questions: [], outcome: 'answered' };
    for (const blocks of [[ask], [ask, question], [ask, { ...question, toolCallId: 'another' }],
      [{ ...ask, status: 'failed' as const }, { ...question, toolCallId: ask.id }]]) {
      expect(splitPlanSections(blocks)).toEqual([{ key: 'start', blocks }]);
    }
  });

  it('keeps approval continuation below the plan, including thoughts and later tools', () => {
    // Observed Grok sequence: the plan is captured on write, then exit completes
    // and the same ACP prompt keeps streaming thoughts and prose.
    const sections = splitPlanSections([write, plan, exit, thought, reply]);
    expect(sections).toEqual([
      { key: 'start', blocks: [write], plan },
      { key: plan.id, blocks: [exit, thought, reply] },
    ]);
    expect(splitCodexBlocks(sections[0]!.blocks).reply).toEqual([]);
    expect(splitCodexBlocks(sections[1]!.blocks).reply).toEqual([reply]);
    const working = splitPlanSections([write, plan, exit, thought, reply, { ...write, id: 'implementation' }]);
    expect(splitCodexBlocks(working[1]!.blocks).process).toContain(reply);
    expect(working[0]).toEqual(sections[0]);
  });

  it('keeps a pending approval in the activity input and preserves section identity after the answer', () => {
    const permission: AgentBlock = { type: 'permission', id: 'approval', planId: plan.id, title: 'Build', options: [] };
    const waiting = splitPlanSections([exit, plan, permission]);
    expect(waiting[1]!.blocks).toEqual([permission]);
    for (const status of ['approved', 'rejected'] as const) {
      const continued = splitPlanSections([exit, { ...plan, status }, thought, reply]);
      expect(continued.map(s => s.key)).toEqual(waiting.map(s => s.key));
      expect(continued[1]!.blocks).toEqual([thought, reply]);
    }
  });

  it('preserves prose around multiple plans and keeps independent fold keys', () => {
    const second = { ...plan, id: 'second' };
    const blocks = [reply, plan, thought, reply, second, reply];
    const sections = splitPlanSections(blocks);
    expect(sections.flatMap(s => [...s.blocks, ...(s.plan ? [s.plan] : [])])).toEqual(blocks);
    expect(sections.map(s => s.key)).toEqual(['start', 'plan', 'second']);
  });

  it('retains an empty continuation for activity, and drops empty legacy thoughts before grouping', () => {
    expect(splitPlanSections([plan])).toEqual([
      { key: 'start', blocks: [], plan }, { key: plan.id, blocks: [] },
    ]);
    expect(splitPlanSections([write, { type: 'thought', text: '  ' }, reply])).toEqual([
      { key: 'start', blocks: [write, reply] },
    ]);
    expect(splitPlanSections([])).toEqual([{ key: 'start', blocks: [] }]);
  });

  it('keeps placed delegation rows in the running process: no split, the work before them is not done yet', () => {
    const a: AgentBlock = { type: 'tool_call', id: 'agent-a', kind: 'other', verb: 'Agent', status: 'in_progress', subagentId: 'na' };
    const b: AgentBlock = { ...a, id: 'agent-b', subagentId: 'nb' };
    const orphan: AgentBlock = { ...a, id: 'agent-c', subagentId: 'nc' };
    const again: AgentBlock = { ...a, id: 'agent-a2' };
    const later: AgentBlock = { ...write, id: 'later' };
    // Placed rows stay where they were, once per node; an unplaced one and a repeat drop
    expect(splitPlanSections([reply, a, b, orphan, again, later, thought], new Set(['na', 'nb']))).toEqual([
      { key: 'start', blocks: [reply, a, b, later, thought] },
    ]);
    // Without placement every delegation row drops
    expect(splitPlanSections([reply, a, later])).toEqual([{ key: 'start', blocks: [reply, later] }]);
    expect(splitPlanSections([a, later], new Set(['na']))).toEqual([{ key: 'start', blocks: [a, later] }]);
  });

  it('keeps a steered prompt inside the running process: no split, nothing before it reads as finished', () => {
    const steer: AgentBlock = { type: 'steer', id: 's1', text: 'use pnpm' };
    const after: AgentBlock = { type: 'text', markdown: 'Switching to pnpm.', streaming: true };
    expect(splitPlanSections([write, thought, steer, after])).toEqual([{ key: 'start', blocks: [write, thought, steer, after] }]);
    expect(splitPlanSections([write, steer])).toEqual([{ key: 'start', blocks: [write, steer] }]);
  });

  it('starts a stretch at work after a final reply, keeping the reply out of the new fold', () => {
    const final: AgentBlock = { type: 'text', markdown: 'Recorded.', phase: 'final' };
    const permission: AgentBlock = { type: 'permission', id: 'p', title: 'Run', options: [] };
    const sections = splitPlanSections([write, final, permission, thought, reply]);
    expect(sections).toEqual([
      { key: 'start', blocks: [write, final, permission] },
      { key: 'resume:3', blocks: [thought, reply] },
    ]);
    expect(splitCodexBlocks(sections[0]!.blocks).reply).toEqual([final]);
    // Unmarked prose after tools stays one stretch, as before
    expect(splitPlanSections([write, reply, write]).map(s => s.key)).toEqual(['start']);
  });

  it('carries per-stretch boundary timestamps from final replies and plan documents', () => {
    const timedPlan: PlanDocumentBlock = { ...plan, endedAt: 10_000, resumedAt: 25_000 };
    const timedFinal: AgentBlock = { type: 'text', markdown: 'Waiting.', phase: 'final', endedAt: 40_000, resumedAt: 90_000 };
    const sections = splitPlanSections([write, timedPlan, thought, timedFinal, { ...write, id: 'after' }, reply]);
    expect(sections.map(s => ({ key: s.key, startedAt: s.startedAt, endedAt: s.endedAt }))).toEqual([
      { key: 'start', startedAt: undefined, endedAt: 10_000 },
      { key: 'plan', startedAt: 25_000, endedAt: 40_000 },
      { key: 'resume:4', startedAt: 90_000, endedAt: undefined },
    ]);
    // Legacy splits without boundary timestamps leave them undefined
    const legacy = splitPlanSections([write, plan, thought, reply]);
    expect(legacy.map(s => ({ startedAt: s.startedAt, endedAt: s.endedAt }))).toEqual([
      { startedAt: undefined, endedAt: undefined },
      { startedAt: undefined, endedAt: undefined },
    ]);
  });

  it('reuses unchanged earlier sections when the trailing stretch grows', () => {
    const first = splitPlanSections([write, plan, thought]);
    const second = splitPlanSections([write, plan, thought, reply], undefined, first);
    expect(second).toEqual(splitPlanSections([write, plan, thought, reply]));
    expect(second[0]).toBe(first[0]);
    expect(second[1]).not.toBe(first[1]);
  });
});
