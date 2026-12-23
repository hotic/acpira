import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { SubagentSummary } from '@acpira/shared/subagents';
import type { AgentTurn, ToolCallBlock } from '@acpira/shared/transcript';
import { AppearanceContext, BASE_APPEARANCE } from '../appearance';
import { setLocale } from '../i18n';
import { rememberFold, resetFoldMemory } from './foldMemory';
import { ToolCall } from './ToolCall';
import { AgentMessage, PromptMarksContext } from './Turns';

// The bottom-follow and per-row fold stores have no server snapshot: a reader at the bottom is what a live turn assumes,
// and rows without an automatic fold state fall back to their own
vi.mock('./useBottomFollow', async importOriginal => ({ ...await importOriginal<typeof import('./useBottomFollow')>(), useFollowing: () => true }));
vi.mock('./autoFold', async importOriginal => ({ ...await importOriginal<typeof import('./autoFold')>(), useAutoFold: () => undefined }));

setLocale('en');

const node = (id: string, title: string, activity: string): SubagentSummary => ({
  id, turnIndex: 1, visibility: 'session', state: 'running', stateSource: 'agent', controls: { cancel: true }, announcedAt: 0,
  title, task: title, activity, toolCount: 0, peer: { sessionId: `relay:${id}` },
});

const render = (turn: AgentTurn, running: boolean, nodes: SubagentSummary[]) => renderToStaticMarkup(createElement(AgentMessage, {
  turn, index: 1, running, onPermission: () => {}, turnIndex: 1, last: true, subagents: nodes, allSubagents: nodes, onInspect: () => {},
}));

// Reported 2026-10-14 on the README's summon clip: the work before a summon closed into a Done fold while the turn still
// ran, and a second Working row sat under the subagent rows
describe('a turn that summons subagents', () => {
  const nodes = [node('n1', 'Review the diff', 'Reading src/Search.tsx'), node('n2', 'Test edge cases', 'Thinking')];
  const turn: AgentTurn = { role: 'agent', startedAt: 1, blocks: [
    { type: 'thought', text: 'Ask both in parallel.' },
    { type: 'tool_call', id: 'd1', kind: 'other', verb: 'ask_agent', target: 'mcp__acpira__ask_agent', status: 'in_progress', subagentId: 'n1' },
    { type: 'tool_call', id: 'd2', kind: 'other', verb: 'ask_agent', target: 'mcp__acpira__ask_agent', status: 'in_progress', subagentId: 'n2' },
  ] };

  it('keeps one Working head over the thought and the subagent rows while it runs', () => {
    const html = render(turn, true, nodes);
    // One fold head (its title is the label; the shimmer draws the text twice)
    expect(html.match(/title="Working"/g)).toHaveLength(1);
    expect(html).not.toContain('title="Done"');
    // Both rows sit in the process under that head; the delegation rows never render as tools
    expect(html.indexOf('title="Working"')).toBeLessThan(html.indexOf('Review the diff'));
    expect(html.indexOf('Review the diff')).toBeLessThan(html.indexOf('Test edge cases'));
    expect(html).not.toContain('mcp__acpira__ask_agent');
  });

  it('keeps a paged-out summon off the tail until its launch row is loaded', () => {
    const [first, second] = nodes.map((n, i) => ({ ...n, peer: { toolCallId: `d${i + 1}` } }));
    const unlinked = node('legacy', 'Unlinked child', 'Thinking');
    const after: AgentTurn['blocks'][number] = { type: 'text', phase: 'commentary', markdown: 'Later work' };
    const show = (blocks: AgentTurn['blocks'], partial: boolean) => renderToStaticMarkup(createElement(AgentMessage, {
      turn: { ...turn, blocks }, index: 1, turnIndex: 1, running: true, last: true, partial,
      onPermission: () => {}, onInspect: () => {}, subagents: [first!, second!, unlinked],
    }));
    const tail = show([turn.blocks[2]!, after], true);
    expect(tail).not.toContain('Review the diff');
    expect(tail).toContain('Test edge cases');
    expect(tail).toContain('Unlinked child');
    const full = show([...turn.blocks, after], false);
    expect(full.match(/class="[^"]*subagent-row /g)).toHaveLength(3);
    expect(full.indexOf('Review the diff')).toBeLessThan(full.indexOf('Test edge cases'));
    expect(full.indexOf('Test edge cases')).toBeLessThan(full.indexOf('Later work'));
  });

  it('closes into one Done head with the rows still in view once the turn ends', () => {
    const done: AgentTurn = { ...turn, endedAt: 9_001, stop: 'end_turn', blocks: [...turn.blocks, { type: 'text', markdown: 'Both agree.' }] };
    const html = render(done, false, nodes.map(n => ({ ...n, state: 'completed', activity: undefined, result: `${n.title}: fine.` })));
    expect(html.match(/title="Done"/g)).toHaveLength(1);
    expect(html).not.toContain('title="Working"');
    expect(html.indexOf('title="Done"')).toBeLessThan(html.indexOf('Review the diff'));
    expect(html.indexOf('Test edge cases')).toBeLessThan(html.indexOf('Both agree.'));
  });
});

it('names the current step only on the closed live head, keeping the turn clock across toggles', () => {
  const run: ToolCallBlock = { type: 'tool_call', id: 'cmd', kind: 'execute', verb: 'Run', target: 'pnpm test', targetMono: true, status: 'in_progress' };
  vi.useFakeTimers({ toFake: ['Date'] });
  const startedAt = Date.now() - 56_000;
  const head = (open: boolean, ...blocks: AgentTurn['blocks']) => {
    rememberFold('live', open);
    const html = renderToStaticMarkup(createElement(AgentMessage, {
      turn: { role: 'agent', startedAt, blocks }, memoryKey: 'live', index: 1, running: true, onPermission: () => {}, turnIndex: 1, last: true,
    }));
    return html.split('</button>')[0]!;
  };
  try {
    const closed = head(false, run);
    expect(closed).toContain('>Run…<');
    expect(closed).toContain('>pnpm test<');
    expect(closed).toContain('>56s<');
    const open = head(true, run);
    expect(open).toContain('>Working<');
    expect(open).toContain('>56s<');
    expect(open).not.toContain('pnpm test');
    expect(head(false, run, { type: 'text', markdown: 'Reporting', streaming: true })).toContain('>Replying<');
    const between = head(false, { ...run, status: 'completed' });
    expect(between).toContain('>Run<');
    expect(between).toContain('>pnpm test<');
    expect(between).not.toContain('>Working<');
    expect(head(false, run, { type: 'thought', text: 'Checking', streaming: true })).toContain('>Thinking<');
    expect(head(false, run, { type: 'permission', id: 'p', title: 'Approve?', options: [] })).toContain('>Awaiting approval<');
  } finally {
    vi.useRealTimers();
    resetFoldMemory();
  }
});

describe('plain-reply CodexFold attributes', () => {
  it('shows the fold affordance from the first commentary chunk, before any thought or tool', () => {
    const turn: AgentTurn = { role: 'agent', startedAt: 1, blocks: [
      { type: 'text', phase: 'commentary', markdown: 'Checking the project.', streaming: true },
    ] };
    const html = render(turn, true, []);
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain('lucide-chevron-right');
    expect(html).toContain('data-panel-tail="true"');
  });

  it.each([undefined, 'final' as const])('omits the fold affordance when a plain reply streams with phase %s', phase => {
    const turn: AgentTurn = { role: 'agent', startedAt: 1, blocks: [{ type: 'text', phase, markdown: 'Hello', streaming: true }] };
    const html = renderToStaticMarkup(createElement(AgentMessage, {
      turn, index: 1, running: true, onPermission: () => {}, turnIndex: 1, last: true,
    }));
    expect(html).toContain('data-process-fold');
    expect(html).not.toContain('lucide-chevron-right');
    expect(html).not.toContain('data-panel-tail');
    expect(html).not.toContain('data-has-blocks');
  });

  it('sets data-panel-tail when an open fold ends in a process panel', () => {
    const turn: AgentTurn = { role: 'agent', startedAt: 1, blocks: [
      { type: 'thought', text: 'Checking...', streaming: false },
      { type: 'text', markdown: 'Hello', streaming: true },
    ] };
    const html = renderToStaticMarkup(createElement(AgentMessage, {
      turn, index: 1, running: true, onPermission: () => {}, turnIndex: 1, last: true,
    }));
    expect(html).toContain('data-panel-tail="true"');
    expect(html).toContain('data-has-blocks="true"');
  });
});

describe('MCP tool row presentation', () => {
  const mcpBlock: ToolCallBlock = {
    type: 'tool_call',
    id: 'mcp-1',
    kind: 'other',
    verb: 'Call',
    mcpServer: 'work',
    target: 'Bash',
    targetMono: true,
    toolInput: '{\n  "command": "ls -la"\n}',
    status: 'completed',
    startedAt: 1_000,
    endedAt: 2_400,
    content: { type: 'text', text: '{"stdout":"ok\\n","stderr":""}' },
  };

  it('renders tool name first, server aside, outcome duration, and hides toolInput by default', () => {
    setLocale('zh-CN');
    const html = renderToStaticMarkup(createElement(AppearanceContext.Provider, { value: BASE_APPEARANCE },
      createElement(ToolCall, { block: mcpBlock }),
    ));
    expect(html).toContain('已调用');
    expect(html).toContain('Bash');
    expect(html).toContain('work');
    expect(html.indexOf('Bash')).toBeLessThan(html.indexOf('work'));
    expect(html).toContain('1.4 秒');
    expect(html).not.toContain('mcp-input');
    setLocale('en');
  });

  it('renders compact monochrome JSON input when Appearance toolInput is on', () => {
    const html = renderToStaticMarkup(createElement(AppearanceContext.Provider, { value: { ...BASE_APPEARANCE, toolInput: 'on' } },
      createElement(ToolCall, { block: { ...mcpBlock, content: undefined } }),
    ));
    // With toolInput on, even an output-less MCP call renders an expandable disclosure button
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain('Bash');
    expect(html).toContain('work');
  });
});

it('paints command and summon pills inside steered prompts across fold modes', () => {
  const turn: AgentTurn = {
    role: 'agent',
    startedAt: 1,
    blocks: [
      { type: 'steer', id: 's1', text: '@Astra 你可以看看 /review 吗' },
      { type: 'thought', text: 'Checking...', streaming: true },
    ],
  };
  for (const fold of ['codex', 'cursor'] as const) {
    const html = renderToStaticMarkup(
      createElement(AppearanceContext.Provider, { value: { ...BASE_APPEARANCE, fold } },
        createElement(PromptMarksContext.Provider, {
          value: { commands: [{ name: 'review', description: 'Review changes' }], summons: ['Astra'] },
        }, createElement(AgentMessage, {
          turn, index: 1, running: true, onPermission: () => {}, turnIndex: 1, last: true,
        })),
      ),
    );
    expect(html).toContain('text-summon');
    expect(html).toContain('>@Astra</mark>');
    expect(html).toContain('text-command');
    expect(html).toContain('>/review</mark>');
  }
});
