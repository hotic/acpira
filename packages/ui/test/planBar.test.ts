import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { AgentBlock, PlanBlock, PlanEntry, ToolCallBlock, Turn } from '@acpira/shared/transcript';
import { dockPlan } from '../chat/dockPlan';

const entry = (title: string, status: PlanEntry['status']): PlanEntry => ({ title, status });
const plan = (...entries: PlanEntry[]): PlanBlock => ({ type: 'plan', entries });
const done = plan(entry('A', 'completed'), entry('B', 'completed'));
const open = plan(entry('A', 'completed'), entry('B', 'pending'));
// A todo tool's row as the engine stores it, the parsed list on `todoEntries`
const todoRow = (entries: PlanEntry[], status: ToolCallBlock['status'] = 'completed'): ToolCallBlock =>
  ({ type: 'tool_call', id: 'todo', kind: 'other', verb: 'Update todos', verbKey: 'verb.todo', status, todoEntries: entries });
const shellSource = readFileSync(join(import.meta.dirname, '../shell/Shell.tsx'), 'utf8');
const shellLayoutSource = readFileSync(join(import.meta.dirname, '../shell/useShellLayout.ts'), 'utf8');
const planBarSource = readFileSync(join(import.meta.dirname, '../chat/PlanBar.tsx'), 'utf8');

describe('PlanBar dock visibility', () => {
  it('hides a finished list once its turn has ended', () => {
    const turns: Turn[] = [
      { role: 'user', text: 'do the work' },
      { role: 'agent', blocks: [done] },
    ];
    expect(dockPlan(turns, false)).toBeUndefined();
  });

  it('keeps a finished list pinned while that same turn is still running', () => {
    const turns: Turn[] = [
      { role: 'user', text: 'do the work' },
      { role: 'agent', blocks: [done] },
    ];
    expect(dockPlan(turns, true)).toBe(done.entries);
  });

  it('waits for the plan to be built before docking the list written while planning', () => {
    const doc = (status: 'ready' | 'rejected' | 'approved'): AgentBlock =>
      ({ type: 'plan_document', id: 'plan', title: 'Plan', markdown: '# Plan', status }) as AgentBlock;
    const planning = (status: 'ready' | 'rejected' | 'approved'): Turn[] =>
      [{ role: 'user', text: 'plan it' }, { role: 'agent', blocks: [open, doc(status)] }];
    expect(dockPlan(planning('ready'), true)).toBeUndefined();
    // Revised and waiting for the next message: still the plan's steps, not work under way
    expect(dockPlan([...planning('rejected'), { role: 'user', text: 'change step 3' }, { role: 'agent', blocks: [] }], true)).toBeUndefined();
    expect(dockPlan(planning('approved'), true)).toBe(open.entries);
  });

  it('keeps a finished list hidden while the next prompt is staging against the old tail', () => {
    const turns: Turn[] = [
      { role: 'user', text: 'do the work' },
      { role: 'agent', blocks: [todoRow(done.entries)], stop: 'end_turn', endedAt: 1000 },
    ];
    expect(dockPlan(turns, false)).toBeUndefined();
    expect(dockPlan(turns, true)).toBeUndefined();
    expect(dockPlan([{ role: 'agent', blocks: [done], stop: 'cancelled' }], true)).toBeUndefined();
    // Older transcripts can have an end time without a stop reason.
    expect(dockPlan([{ role: 'agent', blocks: [done], endedAt: 1000 }], true)).toBeUndefined();
  });

  it('does not resurrect a finished list when a later prompt starts running', () => {
    const turns: Turn[] = [
      { role: 'user', text: 'do the work' },
      { role: 'agent', blocks: [done] },
      { role: 'user', text: 'rewrite the commit message' },
      { role: 'agent', blocks: [] },
    ];
    expect(dockPlan(turns, true)).toBeUndefined();
    expect(dockPlan(turns, false)).toBeUndefined();
  });

  it('keeps an unfinished list in the dock across a new prompt', () => {
    const turns: Turn[] = [
      { role: 'user', text: 'do the work' },
      { role: 'agent', blocks: [open], stop: 'end_turn', endedAt: 1000 },
      { role: 'user', text: 'keep going' },
      { role: 'agent', blocks: [] },
    ];
    expect(dockPlan(turns, true)).toBe(open.entries);
    // Completing a later follow-up does not complete the preceding plan.
    expect(dockPlan(turns, false)).toBe(open.entries);
    expect(dockPlan(turns.slice(0, 2), false)).toBe(open.entries);
  });

  it('follows a new plan on the live turn instead of the finished predecessor', () => {
    const next = plan(entry('Rewrite the message', 'in_progress'));
    const turns: Turn[] = [
      { role: 'user', text: 'do the work' },
      { role: 'agent', blocks: [done] },
      { role: 'user', text: 'rewrite the commit message' },
      { role: 'agent', blocks: [next] },
    ];
    expect(dockPlan(turns, true)).toBe(next.entries);
  });

  it('docks a todo tool result when the agent sends no plan update', () => {
    // The built-in agent and OpenCode report the list only through their todo tool
    const row = todoRow(open.entries);
    const turns: Turn[] = [
      { role: 'user', text: 'do the work' },
      { role: 'agent', blocks: [row, { type: 'tool_call', id: 'run', kind: 'execute', verb: 'Run', status: 'completed' }] },
    ];
    expect(dockPlan(turns, true)).toBe(open.entries);
    expect(dockPlan(turns, false)).toBe(open.entries);
    // A finished list follows the same rule as a plan block
    expect(dockPlan([{ role: 'agent', blocks: [todoRow(done.entries)] }], false)).toBeUndefined();
    expect(dockPlan([{ role: 'agent', blocks: [todoRow(done.entries)] }], true)).toBe(done.entries);
  });

  it('takes the newest todo row of the turn and ignores rows still running', () => {
    const next = [entry('A', 'completed'), entry('B', 'in_progress')];
    const turns: Turn[] = [{ role: 'agent', blocks: [todoRow(open.entries), todoRow(next), todoRow([entry('C', 'pending')], 'in_progress')] }];
    expect(dockPlan(turns, true)).toBe(next);
  });

  it('prefers the turn\'s plan block over its todo rows and a later turn\'s list over an earlier one', () => {
    // Grok sends both; the plan block is updated in place, so it holds the newest list even above a later row
    const stale = todoRow([entry('A', 'in_progress'), entry('B', 'pending')]);
    expect(dockPlan([{ role: 'agent', blocks: [open, stale] }], true)).toBe(open.entries);
    const later = [entry('Next', 'pending')];
    const turns: Turn[] = [
      { role: 'agent', blocks: [open] },
      { role: 'user', text: 'keep going' },
      { role: 'agent', blocks: [todoRow(later)] },
    ];
    expect(dockPlan(turns, true)).toBe(later);
  });

  it('filters malformed plan entries and never leaks null entries into PlanCard', () => {
    const activeEntry = entry('Keep going', 'in_progress');
    const mixed: PlanBlock = {
      type: 'plan',
      entries: [null as unknown as PlanEntry, activeEntry, { status: 42 } as unknown as PlanEntry],
    };
    expect(dockPlan([{ role: 'agent', blocks: [mixed] }], false)).toEqual([activeEntry]);
    expect(dockPlan([{ role: 'agent', blocks: [mixed] }], true)).toEqual([activeEntry]);

    // A running turn whose plan list contains only corrupt entries must return undefined rather than [null],
    // while still shadowing any older turn's stale list.
    const allCorrupt: PlanBlock = { type: 'plan', entries: [null as unknown as PlanEntry] };
    expect(dockPlan([{ role: 'agent', blocks: [allCorrupt] }], true)).toBeUndefined();
    expect(dockPlan([
      { role: 'agent', blocks: [open], stop: 'end_turn', endedAt: 1000 },
      { role: 'user', text: 'retry' },
      { role: 'agent', blocks: [allCorrupt] },
    ], true)).toBeUndefined();
  });

  it('renders the live plan over the thread without shrinking its scroll viewport', () => {
    const thread = shellSource.indexOf('<Thread ');
    const dock = shellSource.indexOf('data-plan-dock');
    const connecting = shellSource.indexOf('<ConnectingNotice ', dock);
    const measured = shellSource.indexOf('<div ref={planDock}>', dock);
    const composer = shellSource.indexOf('<DockStack className=', dock);
    expect(thread).toBeGreaterThan(-1);
    expect(dock).toBeGreaterThan(thread);
    // The connecting row floats over the thread tail outside both DockStack and the measured planDock box, so starting a
    // stored session neither shrinks the thread viewport nor grows threadClearance
    expect(connecting).toBeGreaterThan(dock);
    expect(measured).toBeGreaterThan(connecting);
    expect(composer).toBeGreaterThan(measured);
    expect(shellSource).toContain("'pointer-events-none absolute inset-x-0 bottom-0 z-10'");
    // Dock height reaches the transcript as a direct padding write on the content element. An
    // inherited custom property on the shared ancestor would restyle the whole transcript on
    // every resize frame, so no ancestor channel may exist.
    expect(shellLayoutSource).toContain('content.style.paddingBottom');
    // The clearance keeps the message gap on top of the dock height, so the last message sits one
    // message gap from the first dock surface with or without the plan
    expect(shellLayoutSource).toContain('calc(var(--msg-gap) + var(--thread-tail-room) + ${dockHeight}px)');
    expect(shellSource + shellLayoutSource).not.toContain('threadArea');
    expect(planBarSource).toContain('pointer-events-none px-dock pb-(--dock-gap)');
    expect(planBarSource).toContain('pointer-events-auto');
  });
});
