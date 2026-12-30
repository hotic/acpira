import { describe, expect, it } from 'vitest';
import type { AgentInfo, AgentTurn, SessionControls, ToolCallBlock, TurnUsage } from '@acpira/shared/transcript';
import { forkTargets, modelLabel, replyMarkdown, turnDuration, turnOutputTps, turnShareMeta, turnTtft } from '../chat/turnActionHelpers';

const text = (markdown: string) => ({ type: 'text' as const, markdown });
const read: ToolCallBlock = { type: 'tool_call', id: 'r1', kind: 'read', verb: 'Read', target: 'a.ts', status: 'completed' };
const run: ToolCallBlock = { type: 'tool_call', id: 'r2', kind: 'execute', verb: 'Run', target: 'pnpm test', status: 'completed' };
const turn = (blocks: AgentTurn['blocks']): AgentTurn => ({ role: 'agent', blocks });

const CONTROLS: SessionControls = {
  modes: [],
  options: [
    { id: 'model', name: 'Model', category: 'model', options: [{ id: 'm-1', name: 'Model One' }, { id: 'm-2', name: 'Model Two' }] },
    { id: 'thinking', name: 'Thinking', category: 'thought_level', options: [] },
  ],
};

describe('replyMarkdown', () => {
  it('copies only the trailing reply when prose precedes a tool call', () => {
    expect(replyMarkdown(turn([text('commentary'), read, text('the answer')]))).toBe('the answer');
  });

  it('joins consecutive prose with a blank line when nothing is foldable', () => {
    expect(replyMarkdown(turn([text('first'), text('second')]))).toBe('first\n\nsecond');
  });

  it('falls back to every text block when the reply heuristic finds none', () => {
    // A trailing thought joins the tail, so no text qualifies as reply; the prose still copies
    expect(replyMarkdown(turn([text('the answer'), { type: 'thought', text: 'recheck' }]))).toBe('the answer');
  });

  it('returns an empty string for a tools-only turn', () => {
    expect(replyMarkdown(turn([read, run]))).toBe('');
  });
});

describe('modelLabel', () => {
  it('resolves the usage model id to its option name', () => {
    expect(modelLabel({ model: 'm-2' }, undefined, CONTROLS)).toBe('Model Two');
  });

  it('falls back to the model captured in the user turn settings', () => {
    expect(modelLabel(undefined, { config: { model: 'm-1' } }, CONTROLS)).toBe('Model One');
  });

  it('prefers the peer-reported model over the captured setting', () => {
    expect(modelLabel({ model: 'm-2' }, { config: { model: 'm-1' } }, CONTROLS)).toBe('Model Two');
  });

  it('names the family alone, without effort, Thinking, Fast or 1M', () => {
    const controls: SessionControls = { modes: [], options: [{ id: 'model', name: 'Model', category: 'model',
      options: [{ id: 'a', name: 'GPT-6 Astra High Thinking Fast' }, { id: 'f', name: 'Fusion (GPT-6 Astra High + GPT-5.6 Luna High)' }] }] };
    expect(modelLabel({ model: 'a' }, undefined, controls)).toBe('GPT-6 Astra');
    expect(modelLabel({ model: 'f' }, undefined, controls)).toBe('Fusion (GPT-6 Astra High + GPT-5.6 Luna High)');
  });

  it('shows an unknown id as-is', () => {
    expect(modelLabel({ model: 'grok-4.6' }, undefined, CONTROLS)).toBe('grok-4.6');
    expect(modelLabel(undefined, { config: { model: 'nightly-build' } }, CONTROLS)).toBe('nightly-build');
  });

  it('drops the source prefix of an unresolved ref', () => {
    expect(modelLabel({ model: '1/Qwen3.8-Flash-Next' }, undefined, { modes: [], options: [] })).toBe('Qwen3.8-Flash-Next');
  });

  it('is undefined when neither the peer nor the settings name a model', () => {
    expect(modelLabel(undefined, undefined, CONTROLS)).toBeUndefined();
    expect(modelLabel(undefined, { config: {} }, CONTROLS)).toBeUndefined();
    expect(modelLabel(undefined, { config: { thinking: 'high' } }, CONTROLS)).toBeUndefined();
  });
});

describe('turnDuration', () => {
  it('runs from the send, so the first-token time beside it is never longer', () => {
    const reply = { ...turn([text('hi')]), startedAt: 0, respondedAt: 6_688, endedAt: 9_400 };
    expect(turnDuration(reply)).toBe('9.4s');
    expect(turnTtft(reply)).toBe('6.7s');
    expect(turnDuration({ ...reply, endedAt: 10_605 })).toBe('11s');
    expect(turnDuration({ ...reply, endedAt: 3_600_000 })).toBe('1h');
    expect(turnDuration({ ...reply, startedAt: undefined })).toBeUndefined();
  });
});

describe('turnTtft', () => {
  it('formats the latency from startedAt to respondedAt', () => {
    expect(turnTtft({ ...turn([text('hi')]), startedAt: 1_000, respondedAt: 1_580 })).toBe('0.6s');
    expect(turnTtft({ ...turn([text('hi')]), startedAt: 1_000, respondedAt: 1_040 })).toBe('0.1s');
  });

  it('is undefined when either timestamp is missing', () => {
    expect(turnTtft({ ...turn([text('hi')]), startedAt: 1_000 })).toBeUndefined();
    expect(turnTtft({ ...turn([text('hi')]), respondedAt: 1_500 })).toBeUndefined();
  });
});

describe('turnOutputTps', () => {
  it('counts the time before the first block, where Claude already spent part of the output on thinking', () => {
    // A recorded Opus 5.6 reply: 469 of the 962 tokens were thinking, done before the first block landed at 6.7 s.
    // Timed from that block it read 245 tok/s
    expect(turnOutputTps({
      ...turn([text('hi')]),
      startedAt: 0, respondedAt: 6_688, endedAt: 10_605,
      usage: { input: 44_223, output: 962, total: 45_185, context: { used: 45_185, size: 1_000_000 } },
    })).toBe(91);
    // A reply that lands in one piece at the end is timed the same way
    expect(turnOutputTps({ ...turn([text('buffered')]), startedAt: 0, respondedAt: 1_990, endedAt: 2_000, usage: { output: 200 } })).toBe(100);
  });

  it('includes separate reasoning tokens without double-counting inclusive ones', () => {
    // OpenAI-style: input (100) + output (101) === total (201), reasoning (60) is already inside output
    expect(turnOutputTps({
      ...turn([text('hi')]),
      startedAt: 0, respondedAt: 500, endedAt: 1_010,
      usage: { input: 100, output: 101, reasoning: 60, total: 201 },
    })).toBe(100);
    // Separate thoughtTokens: reasoning (150) > output (51) -> 201 generated tokens over 2s = 100 tok/s
    expect(turnOutputTps({
      ...turn([text('hi')]),
      startedAt: 0, respondedAt: 500, endedAt: 2_010,
      usage: { input: 100, output: 51, reasoning: 150 },
    })).toBe(100);
  });

  it('subtracts merged foreground tool execution spans and ignores background tools', () => {
    // Window [1000, 7000] = 6000 ms, minus merged foreground tools [2000, 5000] U [3000, 6000] = 4000 ms -> 2000 ms active
    expect(turnOutputTps({
      role: 'agent',
      startedAt: 1_000, respondedAt: 1_500, endedAt: 7_000,
      blocks: [
        { ...read, startedAt: 2_000, endedAt: 5_000 },
        { ...run, startedAt: 3_000, endedAt: 6_000 },
        { ...run, id: 'bg', background: true, startedAt: 1_000, endedAt: 7_000 },
        text('done'),
      ],
      usage: { output: 200 },
    })).toBe(100);
  });

  it('leaves out the background waits the engine counted', () => {
    // Window [1000, 61000] = 60000 ms, minus a 58000 ms wait on a background task -> 2000 ms active
    expect(turnOutputTps({
      ...turn([text('hi')]),
      startedAt: 1_000, respondedAt: 1_500, endedAt: 61_000, idleMs: 58_000,
      usage: { output: 200 },
    })).toBe(100);
  });

  it('takes the decode time an agent measured itself, one first token per call left out', () => {
    // 203 tokens over 3 calls -> 200 / 2s, whatever the wall clock says
    expect(turnOutputTps({
      ...turn([text('hi')]),
      startedAt: 0, respondedAt: 500, endedAt: 600_000,
      usage: { output: 203, modelCalls: 3, decodeMs: 2_000 },
    })).toBe(100);
    expect(turnOutputTps({ ...turn([text('hi')]), usage: { output: 203, decodeMs: 100 } })).toBeUndefined();
  });

  it('measures only after the last foreground tool when the tally covers just the last model call (Devin)', () => {
    const blocks = [
      { ...read, startedAt: 2_000, endedAt: 5_000 },
      { ...run, startedAt: 3_000, endedAt: 6_000 },
      { ...run, id: 'bg', background: true, startedAt: 1_000, endedAt: 7_000 },
      text('done'),
    ];
    // input + output equals the end-of-turn context: one call's tally, window [6000, 8000] = 2000 ms
    expect(turnOutputTps({
      role: 'agent', startedAt: 500, respondedAt: 1_000, endedAt: 8_000, blocks,
      usage: { input: 99_800, output: 200, total: 100_000, context: { used: 100_000, size: 200_000 } },
    })).toBe(100);
    // An explicit single model call does the same without a context snapshot
    expect(turnOutputTps({
      role: 'agent', startedAt: 500, respondedAt: 1_000, endedAt: 8_000, blocks,
      usage: { output: 200, modelCalls: 1 },
    })).toBe(100);
    // A per-turn tally far above the context keeps the whole window minus tools: 7000 - 4000 = 3000 ms
    expect(turnOutputTps({
      role: 'agent', startedAt: 1_000, respondedAt: 1_500, endedAt: 8_000, blocks,
      usage: { input: 400_000, output: 300, total: 400_300, context: { used: 100_000, size: 200_000 } },
    })).toBe(100);
  });

  it('is undefined for tiny token counts, sub-200ms windows, or missing respondedAt', () => {
    expect(turnOutputTps({ ...turn([text('ok')]), startedAt: 0, respondedAt: 500, endedAt: 1_500, usage: { output: 3 } })).toBeUndefined();
    expect(turnOutputTps({ ...turn([text('instant')]), startedAt: 0, respondedAt: 100, endedAt: 150, usage: { output: 100 } })).toBeUndefined();
    expect(turnOutputTps({ ...turn([text('legacy')]), startedAt: 0, endedAt: 2_000, usage: { output: 100 } })).toBeUndefined();
  });
});

describe('forkTargets', () => {
  const agents: AgentInfo[] = [
    { id: 'claude', name: 'Claude Code' },
    { id: 'codex', name: 'Codex', available: false },
    { id: 'devin', name: 'Devin' },
    { id: 'kimi', name: 'Kimi', disabled: true },
  ];

  it('puts the session agent first and keeps the plus menu order after it', () => {
    expect(forkTargets(agents, 'devin').map(a => a.id)).toEqual(['devin', 'claude']);
  });

  it('leaves out an agent whose CLI is missing, but keeps the session agent for the menu to grey out', () => {
    expect(forkTargets(agents, 'claude').some(a => a.id === 'codex')).toBe(false);
    expect(forkTargets(agents, 'codex')[0]).toMatchObject({ id: 'codex', available: false });
  });

  it('still offers a switched-off session agent first, but no other switched-off agent', () => {
    expect(forkTargets(agents, 'kimi').map(a => a.id)).toEqual(['kimi', 'claude', 'devin']);
  });
});

describe('turnShareMeta', () => {
  it('resolves model family and vendor brand for a turn while stripping effort/tier suffixes', () => {
    const controls: SessionControls = {
      modes: [],
      options: [
        { id: 'model', name: 'Model', category: 'model', value: 'gpt-6.1-sol', options: [
          { id: 'claude-opus-4-7', name: 'Claude Opus 4.7' },
          { id: 'gpt-6.1-sol', name: 'GPT-6.1 Sol' },
        ] },
        { id: 'reasoning_effort', name: 'Reasoning', category: 'thought_level', value: 'medium', options: [
          { id: 'medium', name: 'Medium' },
          { id: 'xhigh', name: 'Extra High' },
        ] },
      ],
    };
    expect(turnShareMeta({
      sessionTitle: 'Refactor auth middleware',
      agent: { id: 'acpira', name: 'Acpira' },
      controls,
      settings: { config: { model: 'claude-opus-4-7', reasoning_effort: 'xhigh' } },
    })).toEqual({
      sessionTitle: 'Refactor auth middleware',
      agentId: 'acpira',
      agentName: 'Acpira',
      model: 'Claude Opus 4.7',
      brand: 'claude',
    });
  });

  it('names a reported id by the option it differs from only by a [1m] hint', () => {
    const controls: SessionControls = {
      modes: [],
      options: [{ id: 'model', name: 'Model', category: 'model', value: 'fable', options: [{ id: 'fable', name: 'Fable 5.2' }] }],
    };
    const meta = turnShareMeta({ sessionTitle: 't', agent: { id: 'claude', name: 'Claude' }, controls, usage: { model: 'fable[1m]' } as TurnUsage });
    expect(meta.model).toBe('Fable 5.2');
  });

  it('strips embedded effort and Fast suffixes from compound model names and falls back to live controls', () => {
    const controls: SessionControls = {
      modes: [],
      options: [
        { id: 'model', name: 'Model', category: 'model', value: 'astra-h-fast', options: [
          { id: 'astra-h-fast', name: 'GPT-6 Astra High Thinking Fast' },
        ] },
      ],
    };
    expect(turnShareMeta({
      sessionTitle: 'Perf audit',
      agent: { id: 'devin', name: 'Devin' },
      controls,
    })).toEqual({
      sessionTitle: 'Perf audit',
      agentId: 'devin',
      agentName: 'Devin',
      model: 'GPT-6 Astra',
      brand: 'openai',
    });
  });
});
