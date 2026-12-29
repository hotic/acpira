import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { SubagentSummary } from '@acpira/shared/subagents';
import type { Turn } from '@acpira/shared/transcript';
import { SidekickInlineBody } from './SidekickInlineBody';
import { brandStyle } from './SidekickRelay';
import { parkTranscript, SidekickInlineContext, SnapshotFetchQueue, SubagentObserverController, SubagentTranscriptStore, type ChildTranscript } from './sidekickInlineContext';

vi.mock('../autoFold', async importOriginal => ({ ...await importOriginal<typeof import('../autoFold')>(), useAutoFold: () => undefined }));

function sidekickNode(id: string, overrides: Partial<SubagentSummary> = {}): SubagentSummary {
  return {
    id,
    turnIndex: 1,
    visibility: 'session',
    role: 'Sidekick',
    title: 'Inspect parser',
    task: 'Internal lead brief',
    model: 'deepseek/deepseek-v4.1-flash',
    state: 'completed',
    stateSource: 'agent',
    controls: { cancel: false },
    announcedAt: 1000,
    endedAt: 9000,
    result: 'Short handback summary',
    peer: {},
    toolCount: 1,
    harness: { agent: 'acpira', persona: 'sidekick', mode: 'work', thread: id, round: 1, effort: 'max' },
    steps: [{ type: 'tool_call', id: 'shared-call', kind: 'execute', verb: 'Run', target: 'echo hi', status: 'completed' }],
    ...overrides,
  };
}

describe('Sidekick inline expansion & multi-node store', () => {
  it('parkTranscript never evicts an actively observed node when inactive cache exceeds 8 MiB', () => {
    // replyBytes counts 2 bytes per UTF-16 code unit, so 2.5M chars is ~5 MiB (< 8 MiB solo, > 8 MiB paired).
    const bigText = 'x'.repeat(2_500_000);
    const make = (text: string): ChildTranscript => ({
      rev: 1,
      running: false,
      turns: [{ role: 'agent', blocks: [{ type: 'text', markdown: text }] }],
    });
    const active = new Set(['s1:a']);
    let map: Record<string, ChildTranscript & { bytes?: number }> = {
      's1:a': make('active-a'),
      's1:b': make(bigText),
      's1:c': make(bigText),
    };
    map = parkTranscript(map, 's1:b', id => active.has(id));
    map = parkTranscript(map, 's1:c', id => active.has(id));
    expect(map['s1:a']).toBeDefined();
    expect(map['s1:c']).toBeDefined();
    expect(map['s1:b']).toBeUndefined();
  });

  it('SubagentTranscriptStore notifies only subscribers for the mutated key', () => {
    const store = new SubagentTranscriptStore();
    const aListener = vi.fn();
    const bListener = vi.fn();
    const unsubA = store.subscribe('s1:a', aListener);
    const unsubB = store.subscribe('s1:b', bListener);
    store.set('s1:a', { rev: 1, running: true, turns: [] });
    expect(aListener).toHaveBeenCalledTimes(1);
    expect(bListener).toHaveBeenCalledTimes(0);
    store.set('s1:b', { rev: 1, running: true, turns: [] });
    expect(aListener).toHaveBeenCalledTimes(1);
    expect(bListener).toHaveBeenCalledTimes(1);
    store.clear();
    expect(aListener).toHaveBeenCalledTimes(2);
    expect(bListener).toHaveBeenCalledTimes(2);
    unsubA();
    unsubB();
  });

  it('brandStyle keeps a single primary brand color without multi-color rail overrides', () => {
    const style = brandStyle('gemini') as Record<string, string> | undefined;
    expect(style?.['--sidekick-brand']).toBe('#3186FF');
    expect(style?.['--sidekick-sheen']).toBeDefined();
    expect(style?.['--sidekick-top-ink']).toBeUndefined();
    expect(style?.['--sidekick-bot-ink']).toBeUndefined();
  });

  it('renders exhaustive block types and attachment-only user turns without marking initial items as arriving', () => {
    const store = new SubagentTranscriptStore();
    const node = sidekickNode('sk-inline-1');
    const fullTurns: Turn[] = [
      {
        role: 'user',
        text: '',
        attachments: [{ kind: 'file', name: 'notes.md', uri: 'file:///Users/dev/notes.md' }],
      },
      {
        role: 'agent',
        blocks: [
          { type: 'thought', text: 'Hidden reasoning body until toggled.', startedAt: 1100 },
          { type: 'image', id: 'img1', uri: 'data:image/png;base64,iVBORw0KGgo=', mimeType: 'image/png' },
          { type: 'steer', id: 'st1', text: 'also check edge cases' },
          { type: 'question', id: 'q1', questions: [{ id: 'fmt', title: 'Format', text: 'JSON?', kind: 'single', options: [{ id: 'yes', label: 'Yes' }] }], outcome: 'answered', answers: { fmt: 'yes' } },
          { type: 'plan_document', id: 'pd1', toolCallId: 'tc-plan', status: 'ready', title: 'Sidekick Plan', markdown: '1. Inspect\n2. Verify' },
          { type: 'compaction', id: 'cmp1', status: 'completed' },
          { type: 'text', markdown: 'Full round conclusion from sidekick.' },
        ],
      },
    ];
    store.set('s1:sk-inline-1', { rev: 2, running: false, turns: fullTurns });

    const html = renderToStaticMarkup(
      createElement(SidekickInlineContext.Provider, {
        value: { sessionId: 's1', store },
      },
      createElement(SidekickInlineBody, { node, open: true, id: 'detail-1' })),
    );

    expect(html).toContain('thought-row');
    expect(html).not.toContain('Hidden reasoning body until toggled.');
    expect(html).toContain('Full round conclusion from sidekick.');
    expect(html).toContain('also check edge cases');
    expect(html).toContain('notes.md');
    expect(html).toContain('Sidekick Plan');
    expect(html).toContain('data:image/png;base64');
    expect(html).not.toContain('data-arrive');
  });

  it('keeps a running command live without mounting finished outputs and thoughts in the same round', () => {
    const store = new SubagentTranscriptStore();
    const node = sidekickNode('live', { state: 'running', endedAt: undefined, result: undefined });
    store.set('s1:live', { rev: 1, running: true, turns: [{ role: 'agent', blocks: [
      { type: 'thought', text: 'Finished reasoning', startedAt: 1100 },
      { type: 'tool_call', id: 'done', kind: 'execute', verb: 'Run', target: 'git status', targetMono: true,
        status: 'completed', content: { type: 'text', text: 'Finished output' } },
      { type: 'tool_call', id: 'live', kind: 'execute', verb: 'Run', target: 'pnpm test', targetMono: true,
        status: 'in_progress', content: { type: 'text', text: 'Streaming output' } },
    ] }] });

    const html = renderToStaticMarkup(
      createElement(SidekickInlineContext.Provider, { value: { sessionId: 's1', store } },
        createElement(SidekickInlineBody, { node, open: true, id: 'detail-live' })),
    );
    expect(html).toContain('thought-row');
    expect(html).toContain('git status');
    expect(html).not.toContain('Finished reasoning');
    expect(html).not.toContain('Finished output');
    expect(html).toContain('Streaming output');
  });

  it('SnapshotFetchQueue bounds concurrent historical snapshot fetches and drains cleanly', () => {
    const started: string[] = [];
    const stopped: string[] = [];
    const q = new SnapshotFetchQueue(
      2,
      (s, id) => started.push(`${s}:${id}`),
      (s, id) => stopped.push(`${s}:${id}`),
    );
    q.request('s1', 'h1');
    q.request('s1', 'h2');
    q.request('s1', 'h3');
    q.request('s1', 'h4');
    expect(started).toEqual(['s1:h1', 's1:h2']);
    expect(q.isInflight('s1:h1')).toBe(true);
    expect(q.isInflight('s1:h3')).toBe(false);

    // Canceling a queued item does not emit unobserve.
    q.cancel('s1:h3');
    expect(stopped).toEqual([]);

    // Completing an inflight item emits unobserve and drains the next queued item.
    q.complete('s1:h1');
    expect(stopped).toEqual(['s1:h1']);
    expect(started).toEqual(['s1:h1', 's1:h2', 's1:h4']);
    expect(q.isInflight('s1:h4')).toBe(true);

    // Promoting an inflight snapshot to a live observer releases the slot without unobserving it.
    expect(q.promote('s1:h2')).toBe(true);
    expect(stopped).toEqual(['s1:h1']);
    expect(q.isInflight('s1:h2')).toBe(false);
  });

  it('keeps a finished remote child subscribed for late media without blocking the next snapshot', () => {
    const store = new SubagentTranscriptStore();
    const sent: string[] = [];
    const ctrl = new SubagentObserverController(store, (_, id) => sent.push('+' + id), (_, id) => sent.push('-' + id), 1);
    const settled = { settled: true };
    const first = { sessionId: 's', subagentId: 'movie', rev: -3, running: false, turns: [], pendingBlobs: true };
    ctrl.observe('s', 'movie', settled);
    ctrl.observe('s', 'next', settled);
    ctrl.receiveWhole(first);
    expect(sent).toEqual(['+movie', '+next']);
    ctrl.receiveWhole({ ...first, subagentId: 'next', pendingBlobs: false });
    ctrl.unobserve('s', 'movie', settled);
    ctrl.observe('s', 'movie', settled);
    expect(sent).toEqual(['+movie', '+next', '-next', '-movie', '+movie']);
    ctrl.receiveWhole({ ...first, rev: -2 });
    ctrl.receiveWhole({ ...first, rev: -1, pendingBlobs: false, turns: [{ role: 'user', text: 'ready' }] });
    expect(store.get('s:movie')?.turns).toEqual([{ role: 'user', text: 'ready' }]);
    expect(sent.at(-1)).toBe('-movie');
  });

  it('SubagentObserverController keeps live observers intact when a snapshot consumer unmounts', () => {
    const store = new SubagentTranscriptStore();
    const observed: string[] = [];
    const unobserved: string[] = [];
    const ctrl = new SubagentObserverController(
      store,
      (s, id) => observed.push(`${s}:${id}`),
      (s, id) => unobserved.push(`${s}:${id}`),
    );

    // Inspector observes node n1 live, then an inline snapshot consumer opens and closes on the same node.
    ctrl.observe('s1', 'n1');
    ctrl.receiveWhole({ sessionId: 's1', subagentId: 'n1', rev: 1, running: true, turns: [{ role: 'agent', blocks: [{ type: 'text', markdown: 'hi' }] }] });
    ctrl.observe('s1', 'n1', { settled: true });
    ctrl.unobserve('s1', 'n1', { settled: true });

    expect(unobserved).toEqual([]);
    // Subsequent live patch for inspector still lands.
    ctrl.receivePatch({
      sessionId: 's1',
      subagentId: 'n1',
      base: 1,
      rev: 2,
      running: true,
      keep: 0,
      turns: [{ role: 'agent', blocks: [] }],
      keepBlocks: 1,
      blocks: [],
      textAppend: '!',
    });
    expect(store.get('s1:n1')?.rev).toBe(2);
  });

  it('SubagentObserverController keeps > 8 MiB historical snapshots pinned while expanded and evicts on collapse', () => {
    const store = new SubagentTranscriptStore();
    const observed: string[] = [];
    const unobserved: string[] = [];
    const ctrl = new SubagentObserverController(
      store,
      (s, id) => observed.push(`${s}:${id}`),
      (s, id) => unobserved.push(`${s}:${id}`),
    );

    // 5M UTF-16 code units = ~10 MiB (> 8 MiB inactive cache limit).
    const huge = 'x'.repeat(5_000_000);
    ctrl.observe('s1', 'big', { settled: true });
    expect(observed).toEqual(['s1:big']);
    ctrl.receiveWhole({
      sessionId: 's1',
      subagentId: 'big',
      rev: 4,
      running: false,
      turns: [{ role: 'agent', blocks: [{ type: 'text', markdown: huge }] }],
    });

    // Server subscription is released immediately, yet the expanded consumer still reads the full snapshot from store.
    expect(unobserved).toEqual(['s1:big']);
    expect(store.get('s1:big')?.rev).toBe(4);

    // Once the expanded consumer collapses, the > 8 MiB snapshot is evicted from the inactive cache.
    ctrl.unobserve('s1', 'big', { settled: true });
    expect(store.get('s1:big')).toBeUndefined();
  });

  it('SubagentObserverController hands in-flight observation to snapshot consumer when live inspector closes first', () => {
    for (const order of ['inspector-first', 'snapshot-first'] as const) {
      const store = new SubagentTranscriptStore();
      const observed: string[] = [];
      const unobserved: string[] = [];
      const ctrl = new SubagentObserverController(
        store,
        (s, id) => observed.push(`${s}:${id}`),
        (s, id) => unobserved.push(`${s}:${id}`),
      );

      if (order === 'inspector-first') {
        ctrl.observe('s1', 'n1');
        ctrl.observe('s1', 'n1', { settled: true });
      } else {
        ctrl.observe('s1', 'n1', { settled: true });
        ctrl.observe('s1', 'n1');
      }
      // Inspector closes before the server reply arrives.
      ctrl.unobserve('s1', 'n1');
      expect(unobserved).toEqual([]);

      // The in-flight reply still lands for the expanded inline snapshot consumer and then releases the server slot.
      ctrl.receiveWhole({
        sessionId: 's1',
        subagentId: 'n1',
        rev: 4,
        running: false,
        turns: [{ role: 'agent', blocks: [{ type: 'text', markdown: 'settled reply' }] }],
      });
      expect(store.get('s1:n1')?.rev).toBe(4);
      expect(unobserved).toEqual(['s1:n1']);
    }
  });

  it('adopted snapshot waits through running wholes and terminal patches before unobserving once', () => {
    // Case 1: running rev 1 arrives, inspector closes, then terminal rev 2 arrives as a patch.
    const store1 = new SubagentTranscriptStore();
    const unobs1: string[] = [];
    const ctrl1 = new SubagentObserverController(store1, () => {}, (s, id) => unobs1.push(`${s}:${id}`));
    ctrl1.observe('s1', 'n1');
    ctrl1.observe('s1', 'n1', { settled: true });
    ctrl1.receiveWhole({ sessionId: 's1', subagentId: 'n1', rev: 1, running: true, turns: [{ role: 'agent', blocks: [{ type: 'text', markdown: 'part' }] }] });
    ctrl1.unobserve('s1', 'n1');
    expect(unobs1).toEqual([]);
    ctrl1.receivePatch({
      sessionId: 's1',
      subagentId: 'n1',
      base: 1,
      rev: 2,
      running: false,
      keep: 0,
      turns: [{ role: 'agent', blocks: [] }],
      keepBlocks: 1,
      blocks: [],
      textAppend: ' done',
    });
    expect(store1.get('s1:n1')?.rev).toBe(2);
    expect(store1.get('s1:n1')?.running).toBe(false);
    expect(unobs1).toEqual(['s1:n1']);

    // Case 2: inspector closes before any reply, then running rev 1 whole arrives followed by terminal rev 2 whole.
    const store2 = new SubagentTranscriptStore();
    const unobs2: string[] = [];
    const ctrl2 = new SubagentObserverController(store2, () => {}, (s, id) => unobs2.push(`${s}:${id}`));
    ctrl2.observe('s1', 'n2');
    ctrl2.observe('s1', 'n2', { settled: true });
    ctrl2.unobserve('s1', 'n2');
    ctrl2.receiveWhole({ sessionId: 's1', subagentId: 'n2', rev: 1, running: true, turns: [{ role: 'agent', blocks: [{ type: 'text', markdown: 'wip' }] }] });
    expect(unobs2).toEqual([]);
    ctrl2.receiveWhole({ sessionId: 's1', subagentId: 'n2', rev: 2, running: false, turns: [{ role: 'agent', blocks: [{ type: 'text', markdown: 'final' }] }] });
    expect(store2.get('s1:n2')?.rev).toBe(2);
    expect(store2.get('s1:n2')?.running).toBe(false);
    expect(unobs2).toEqual(['s1:n2']);
  });
});
