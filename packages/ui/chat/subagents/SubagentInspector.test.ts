import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, expect, it, vi } from 'vitest';
import type { SubagentSummary } from '@acpira/shared/subagents';
import { SubagentInspector } from './SubagentInspector';
import { PromptMarksContext } from '../Turns';
import { CommandStopContext } from '../../markdown/fileLinks';
import { t } from '../../i18n';

// These browser-only stores have no server snapshot; keep their default state for the static render.
vi.mock('../useBottomFollow', async importOriginal => ({ ...await importOriginal<typeof import('../useBottomFollow')>(), useFollowing: () => true }));
vi.mock('../autoFold', async importOriginal => ({ ...await importOriginal<typeof import('../autoFold')>(), useAutoFold: () => undefined }));

// Existing output belongs to the observed snapshot, not to the live events that arrive after it.
afterEach(() => vi.unstubAllGlobals());
it('opens a running child snapshot without row entrances or replaying its streaming reply', () => {
  vi.stubGlobal('document', { activeElement: null });
  const node: SubagentSummary = {
    id: 'snapshot-quiet', turnIndex: 1, visibility: 'session', state: 'running', stateSource: 'agent',
    announcedAt: 1000, controls: { cancel: false }, peer: {}, toolCount: 2,
  };
  const html = renderToStaticMarkup(createElement(SubagentInspector, {
    node, mode: 'overlay', onClose: () => {}, onPermission: () => {},
    transcript: { rev: 10, running: true, turns: [{ role: 'agent', startedAt: 1000, blocks: [
      { type: 'tool_call', id: 'old-read', kind: 'read', verb: 'Read', status: 'completed', locations: [{ path: 'old.rs' }] },
      { type: 'text', markdown: 'Already written before opening the child.', streaming: true },
    ] }] },
  }));
  expect(html).toContain('old.rs');
  expect(html).toContain('Already written before opening the child.');
  expect(html).not.toContain('process-row-enter');
});

it('shows the selected round and its current activity while waiting, then replaces that preview with history', () => {
  vi.stubGlobal('document', { activeElement: null });
  const node: SubagentSummary = {
    id: 'round-2', turnIndex: 3, visibility: 'session', state: 'running', stateSource: 'agent',
    announcedAt: 1000, controls: { cancel: false }, peer: {}, toolCount: 2,
    task: 'Verify the changes', activity: 'Reading the diff',
    harness: { agent: 'codex', mode: 'consult', thread: 'review', round: 2 },
  };
  const props = { node, mode: 'docked' as const, onClose: () => {}, onPermission: () => {} };
  for (const transcript of [undefined, { rev: 0, running: true, turns: [] }]) {
    const preview = renderToStaticMarkup(createElement(SubagentInspector, { ...props, transcript }));
    expect(preview).toContain(node.task);
    expect(preview).toContain(node.activity);
  }
  const history = renderToStaticMarkup(createElement(SubagentInspector, { ...props, transcript: { rev: 2, running: true, turns: [
    { role: 'user', text: 'First review' }, { role: 'user', text: node.task! },
  ] } }));
  expect(history).toContain('First review');
  expect(history.match(/Verify the changes/g)).toHaveLength(1);
  expect(history).not.toContain(node.activity);
});

it('uses the child command stop context instead of the parent session context', () => {
  vi.stubGlobal('document', { activeElement: null });
  const node: SubagentSummary = {
    id: 'child', turnIndex: 1, visibility: 'session', state: 'running', stateSource: 'agent',
    announcedAt: 1000, controls: { cancel: false }, peer: {}, toolCount: 1,
  };
  const render = (stopCommand: ((id: string) => void) | undefined) => renderToStaticMarkup(
    createElement(CommandStopContext.Provider, { value: () => {} }, createElement(SubagentInspector, {
      node, mode: 'overlay', onClose: () => {}, onPermission: () => {}, stopCommand,
      transcript: { rev: 1, running: true, turns: [{ role: 'agent', blocks: [
        { type: 'tool_call', id: 'call-1', kind: 'execute', verb: 'Run', status: 'in_progress', target: 'cargo test', targetMono: true },
      ] }] },
    })),
  );
  expect(render(() => {})).toContain(`aria-label="${t('command.stop')}"`);
  expect(render(undefined)).not.toContain(`aria-label="${t('command.stop')}"`);
});

it('exposes the shared thread spacing hooks for both task cards and user turns', () => {
  vi.stubGlobal('document', { activeElement: null });
  const taskNode: SubagentSummary = {
    id: 'task-child', turnIndex: 1, visibility: 'session', state: 'running', stateSource: 'agent',
    announcedAt: 1000, controls: { cancel: false }, peer: {}, task: 'Audit release pipeline', toolCount: 1,
  };
  const taskHtml = renderToStaticMarkup(createElement(SubagentInspector, {
    node: taskNode, mode: 'docked', onClose: () => {}, onPermission: () => {},
    transcript: { rev: 1, running: true, turns: [{ role: 'agent', startedAt: 1000, blocks: [
      { type: 'tool_call', id: 'c1', kind: 'execute', verb: 'Run', status: 'in_progress', target: 'git status', targetMono: true },
    ] }] },
  }));
  expect(taskHtml).toContain('data-subagent-thread');
  // TaskCard and AgentMessage must be direct siblings so the prompt + process-head spacing selector matches
  expect(taskHtml).toMatch(/data-part="user-message"[\s\S]*<\/section><div data-part="agent-message"/);

  const threadedNode: SubagentSummary = {
    ...taskNode, id: 'threaded-child', harness: { agent: 'codex', persona: 'GPT', mode: 'consult', thread: 't1', round: 1 },
  };
  const threadedHtml = renderToStaticMarkup(createElement(SubagentInspector, {
    node: threadedNode, mode: 'docked', onClose: () => {}, onPermission: () => {},
    transcript: { rev: 2, running: true, turns: [
      { role: 'user', text: 'Inspect crates' },
      { role: 'user', text: 'auto prompt', auto: true },
      { role: 'agent', startedAt: 1000, blocks: [{ type: 'text', markdown: 'On it.' }] },
    ] },
  }));
  // Auto user turns omit their wrapper so no empty gap-msg sibling is inserted between the prompt and reply
  expect(threadedHtml.match(/data-part="user-message"/g)).toHaveLength(1);
  expect(threadedHtml).toMatch(/data-part="user-message" data-turn="0"[\s\S]*<\/div><div data-part="agent-message" data-turn="2"/);
});

it('paints summon pills in task cards and child user turns', () => {
  vi.stubGlobal('document', { activeElement: null });
  const taskNode: SubagentSummary = {
    id: 'summon-pill-child', turnIndex: 1, visibility: 'session', state: 'running', stateSource: 'agent',
    announcedAt: 1000, controls: { cancel: false }, peer: {}, task: '@Astra check the release script', toolCount: 0,
  };
  const html = renderToStaticMarkup(
    createElement(PromptMarksContext.Provider, { value: { summons: ['Astra'] } },
      createElement(SubagentInspector, {
        node: taskNode, mode: 'docked', onClose: () => {}, onPermission: () => {},
        transcript: { rev: 1, running: true, turns: [
          { role: 'user', text: 'Ask @Astra again' },
          { role: 'agent', startedAt: 1000, blocks: [{ type: 'text', markdown: 'Done.' }] },
        ] },
      }),
    ),
  );
  expect(html.match(/>@Astra<\/mark>/g)).toHaveLength(2);
});

it('groups multi-round transcripts into exchange sections for skipping and recycling', () => {
  vi.stubGlobal('document', { activeElement: null });
  const node: SubagentSummary = {
    id: 'multi-round', turnIndex: 7, visibility: 'session', state: 'running', stateSource: 'agent',
    announcedAt: 1000, controls: { cancel: false }, peer: {}, toolCount: 3,
    harness: { agent: 'codex', mode: 'bypass', thread: 'th-1', round: 3 },
  };
  const html = renderToStaticMarkup(createElement(SubagentInspector, {
    node, mode: 'docked', onClose: () => {}, onPermission: () => {},
    transcript: {
      rev: 9, running: true,
      turns: [
        { role: 'user', text: 'Round 1' },
        { role: 'agent', stop: 'end_turn', blocks: [{ type: 'text', markdown: 'Answer 1' }] },
        { role: 'user', text: 'Round 2' },
        { role: 'agent', stop: 'end_turn', blocks: [{ type: 'text', markdown: 'Answer 2' }] },
        { role: 'user', text: 'Round 3' },
        { role: 'agent', blocks: [{ type: 'text', markdown: 'Working...', streaming: true }] },
      ],
    },
  }));
  expect(html.match(/data-exchange-start="/g)).toHaveLength(3);
  expect(html).toContain('data-exchange-start="0"');
  expect(html).toContain('data-exchange-start="2"');
  expect(html).toContain('data-exchange-start="4"');
});
