import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { planExecutionPrompt } from '@acpira/shared/planExecution';
import { applySessionEarlier } from '@acpira/shared/sessionWindow';
import type { AgentInfo, AgentTurn, SessionControls, SessionView, ToolCallBlock, Turn, UserTurn, ViewEarlier } from '@acpira/shared/transcript';
import { AppearanceContext, BASE_APPEARANCE } from '../appearance';
import { rowOf } from '../chat/reportLink';
import { outlineOf } from '../plugins/outline';
import { layoutExchanges, Thread } from '../shell/Thread';
import { useShellComposer } from '../shell/useShellComposer';
import { shareMetaAt } from '../shell/useShellSharing';

const agent: AgentInfo = { id: 'fake', name: 'Fake' };
const user = (text: string): UserTurn => ({ role: 'user', id: text, text });
const reply = (markdown: string): AgentTurn => ({ role: 'agent', blocks: [{ type: 'text', markdown }], stop: 'end_turn' });
const controls = { modes: [], options: [] };
const view = (turns: Turn[], earlier: ViewEarlier): SessionView => ({
  id: 's', title: 'Window', agent: agent.id, cwd: '', status: 'ready', running: false, createdAt: 'a', updatedAt: 'b', turns, earlier, controls, commands: [],
});
const tool = (id: string, kind: ToolCallBlock['kind']): ToolCallBlock => ({ type: 'tool_call', id, verb: id, kind, status: 'completed' });

const visible = (layout: ReturnType<typeof layoutExchanges>) => layout.slots.map(({ key, items }) => [key, items.map(({ ti }) => ti)]);

describe('session-wide transcript layout', () => {
  it('keeps all retained exchange objects and indices when an older exchange lands', () => {
    const before = view([user('middle'), reply('middle reply'), user('tail'), reply('tail reply')], { turns: 10, blocks: 0 });
    const initial = layoutExchanges(before.turns, 10);
    const next = applySessionEarlier(before, { id: before.id, from: before.earlier!, turns: [user('earlier'), reply('earlier reply')], earlier: { turns: 8, blocks: 0 } })!;
    const after = layoutExchanges(next.turns, next.earlier!.turns, initial);
    expect(visible(after)).toEqual([[8, [8, 9]], [10, [10, 11]], [12, [12, 13]]]);
    expect(after.slots[1]).toBe(initial.slots[0]);
    expect(after.slots[2]).toBe(initial.slots[1]);
  });

  it('only rebuilds the cut exchange as blocks land, and regroups its reply when the prompt arrives', () => {
    const cut = reply('cut tail');
    const tail = [user('middle'), reply('middle reply'), user('tail'), reply('tail reply')];
    const before = view([cut, ...tail], { turns: 5, blocks: 1 });
    const initial = layoutExchanges(before.turns, 5);
    const grown = applySessionEarlier(before, { id: before.id, from: before.earlier!, turns: [], blocks: [tool('read', 'read')], earlier: { turns: 5, blocks: 0 } })!;
    const afterBlocks = layoutExchanges(grown.turns, 5, initial);
    expect(visible(afterBlocks)).toEqual(visible(initial));
    expect(afterBlocks.starts).toBe(initial.starts);
    expect(afterBlocks.slots[0]).not.toBe(initial.slots[0]);
    expect(afterBlocks.slots[0]?.items[0]?.turn).toBe(grown.turns[0]);
    expect(afterBlocks.slots[1]).toBe(initial.slots[1]);
    expect(afterBlocks.slots[2]).toBe(initial.slots[2]);

    const prompt = user('cut prompt');
    const restored = applySessionEarlier(grown, { id: grown.id, from: grown.earlier!, turns: [prompt], earlier: { turns: 4, blocks: 0 } })!;
    const afterPrompt = layoutExchanges(restored.turns, 4, afterBlocks);
    expect(visible(afterPrompt)).toEqual([[4, [4, 5]], [6, [6, 7]], [8, [8, 9]]]);
    expect(afterPrompt.slots[0]?.items[1]?.previous).toBe(prompt);
    expect(afterPrompt.slots[1]).toBe(initial.slots[1]);
    expect(afterPrompt.slots[2]).toBe(initial.slots[2]);
  });

  it('re-evaluates a hidden plan execution at the seam while leaving later keys alone', () => {
    const plan = { type: 'plan_document' as const, id: 'p', toolCallId: 'plan-call', title: 'Plan', status: 'executing' as const, markdown: 'Approved work' };
    const turns = [user(planExecutionPrompt(plan.markdown)), reply('Implemented'), user('Next'), reply('Next reply')];
    const initial = layoutExchanges(turns, 12);
    const after = layoutExchanges([{ role: 'agent', blocks: [plan] }, ...turns], 11, initial);
    expect(visible(after)).toEqual([[11, [11, 13]], [14, [14, 15]]]);
    expect(after.slots[1]).toBe(initial.slots[1]);
  });

  it('renders global DOM indices and the fork boundary before and after a prepend', () => {
    const tail = [user('one'), reply('reply one'), user('two'), reply('reply two')];
    const render = (turns: Turn[], turnOffset: number, forkIndex: number) => renderToStaticMarkup(
      createElement(AppearanceContext.Provider, { value: { ...BASE_APPEARANCE, fold: 'cursor' } }, createElement(Thread, {
        session: 's', turns, earlier: { turns: turnOffset, blocks: 0 }, running: false, wide: true, agents: [agent], agentId: agent.id,
        onPermission: () => {}, forkedFrom: { sessionId: 'origin', turnIndex: forkIndex },
      })));

    for (const html of [render(tail, 20, 21), render([user('older'), reply('old reply'), ...tail], 18, 21)]) {
      expect(html).toMatch(/data-exchange-start="20"[\s\S]*data-part="user-message" data-turn="20"[\s\S]*data-part="agent-message" data-turn="21"[\s\S]*data-fork-boundary[\s\S]*data-exchange-start="22"/);
    }
    expect(render(tail, 20, 19)).not.toContain('data-fork-boundary');
  });
});

describe('windowed transcript consumers', () => {
  it('uses the global count in the history composer across whole-turn and block-only prepends', () => {
    type Inputs = Parameters<typeof useShellComposer>[0];
    const on = {} as Inputs['on'];
    const Count = ({ turns, earlier }: Pick<Inputs, 'turns' | 'earlier'>) => useShellComposer({ on, turns, earlier, agent, controls, status: 'ready', running: false, theme: 'light' }, false, () => {}).turnCount;
    expect(renderToStaticMarkup(createElement(Count, { turns: [reply('cut')], earlier: { turns: 3, blocks: 8 } }))).toBe('4');
    expect(renderToStaticMarkup(createElement(Count, { turns: [reply('grown')], earlier: { turns: 3, blocks: 1 } }))).toBe('4');
    expect(renderToStaticMarkup(createElement(Count, { turns: [user('prompt'), reply('grown')], earlier: { turns: 2, blocks: 0 } }))).toBe('4');
    expect(renderToStaticMarkup(createElement(Count, { turns: [user('prompt'), reply('grown')] }))).toBe('2');
  });

  it('offers the empty-composer add-model shortcut only for the built-in agent', () => {
    type Inputs = Parameters<typeof useShellComposer>[0];
    const on = {} as Inputs['on'];
    let got: { canAddModel?: boolean; hasOnAddModel: boolean } | undefined;
    const Probe = ({ id }: { id: string }) => {
      const props = useShellComposer({
        on,
        onOpenSettings: () => {},
        turns: [],
        agent: { id, name: id },
        controls,
        status: 'ready',
        running: false,
        theme: 'light',
      }, false, () => {});
      got = { canAddModel: props.canAddModel, hasOnAddModel: !!props.onAddModel };
      return null;
    };
    renderToStaticMarkup(createElement(Probe, { id: 'acpira' }));
    expect(got).toEqual({ canAddModel: true, hasOnAddModel: true });
    renderToStaticMarkup(createElement(Probe, { id: 'antigravity' }));
    expect(got).toEqual({ canAddModel: false, hasOnAddModel: true });
  });

  it('publishes global outline positions and preserves stats of the unchanged suffix', () => {
    const turns = [user('one'), { role: 'agent' as const, blocks: [tool('run', 'execute')] }, user('two'), { role: 'agent' as const, blocks: [tool('read', 'read')] }];
    const starts = [20, 22];
    const turnOffset = 20;
    const exchanges = outlineOf(turns, starts, turnOffset);
    expect(exchanges).toMatchObject([{ turn: 20, tools: 1, runs: 1, reads: 0 }, { turn: 22, tools: 1, runs: 0, reads: 1 }]);
    const grown: Turn[] = [user('older'), { role: 'agent', blocks: [{ ...tool('edit', 'edit'), diffStat: { add: 2, del: 1 } }] }, ...turns];
    const outline = outlineOf(grown, [18, 20, 22], 18, { turns, starts, turnOffset, exchanges });
    expect(outline[0]).toMatchObject({ turn: 18, tools: 1, edits: { files: 1, add: 2, del: 1 } });
    expect(outline[1]).toBe(exchanges[0]);
    expect(outline[2]).toBe(exchanges[1]);
  });

  it('looks up share metadata and adjacent turns in the held window', () => {
    const controls: SessionControls = { modes: [], options: [{ id: 'model', name: 'Model', category: 'model', value: 'live', options: [{ id: 'live', name: 'Live' }, { id: 'then', name: 'Then' }] }] };
    const prompt = { ...user('old settings'), settings: { config: { model: 'then' } } };
    const continued = { ...user('Continue'), auto: true as const, autoReason: 'retry' as const };
    const input = { title: 'Window', agent, controls, turnOffset: 40, turns: [prompt, continued, reply('Then')] };
    expect(shareMetaAt(input, 42).model).toBe('Then');
    expect(shareMetaAt(input, 40).model).toBe('Then');
    for (const missing of [undefined, 39, 43, 40.5]) expect(shareMetaAt(input, missing).model).toBe('Live');
    const usage = { ...input, turns: [prompt, { ...reply('reported model'), usage: { model: 'reported' } }] };
    expect(shareMetaAt(usage, 40).model).toBe('reported');
    expect(shareMetaAt({ ...usage, turnOffset: 0 }, 0).model).toBe('reported');
  });

  it('finds the DOM fallback for a folded context call by its global turn, or returns that turn to mount', () => {
    vi.stubGlobal('CSS', { escape: (s: string) => s });
    try {
      const head = { closest: () => null };
      const fold = { querySelectorAll: () => [head] };
      const replyEl = { querySelector: () => fold };
      const querySelector = vi.fn((): typeof replyEl | null => replyEl);
      const root = { querySelectorAll: () => [], querySelector } as unknown as Element;
      const turns: Turn[] = [user('one'), { role: 'agent', blocks: [tool('lookup', 'read')] }];
      expect(rowOf(root, 'missing', turns, 40)).toBeUndefined();
      expect(rowOf(root, 'lookup', turns, 40)).toBe(head);
      expect(querySelector).toHaveBeenCalledWith('[data-part="agent-message"][data-turn="41"]');
      querySelector.mockReturnValueOnce(null);
      expect(rowOf(root, 'lookup', turns, 40)).toBe(41);
    } finally { vi.unstubAllGlobals(); }
  });
});