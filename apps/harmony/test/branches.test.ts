import { readFileSync } from 'node:fs';
import { transformSync } from 'esbuild';
import { afterEach, beforeAll, expect, it, vi } from 'vitest';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../../../scripts/probe/mobile-perf/harmony.mjs';

// This logic file imports only types. Run it directly, before ArkUI's text attachment codec.
const source = readFileSync(new URL('../entry/src/main/ets/logic/SessionLinks.ets', import.meta.url), 'utf8');
const { code } = transformSync(source, { loader: 'ts', format: 'esm' });
const links = await import(/* @vite-ignore */ 'data:text/javascript;base64,' + Buffer.from(code).toString('base64'));
let bundle: Awaited<ReturnType<typeof buildHarmonyBundle>>;
beforeAll(async () => {
  bundle = await buildHarmonyBundle();
  return () => bundle.cleanup();
});
afterEach(() => { vi.useRealTimers(); });

const reply = { role: 'agent', stop: 'end_turn', blocks: [] };
const view = {
  id: 'child', title: '  Research  ', agent: 'demo', cwd: '/w', forkedFrom: { sessionId: 'parent', turnIndex: 4 },
  earlier: { turns: 4, blocks: 0, rounds: 3, afterUser: true },
  turns: [reply, { role: 'user', auto: true, text: 'continue' }, reply, reply],
};

it('opens a canonical round, loading history for its prompt when needed', async () => {
  const { AppModelMod, MarkdownMod, ProseMod } = await bundle.fresh();
  const model = new AppModelMod.AppModel();
  model.summaries = [view];
  model.view = view;
  const url = model.branches.link(7);
  expect(url).toEqual('acpira://session/child?turn=4');
  const [block] = MarkdownMod.parseMarkdownCached(url);
  expect(ProseMod.spanRuns(block.inlines)[0].url).toBe(url);
  expect(model.branches.openLink(url)).toBe(true);
  expect(model.branches.target).toEqual({ id: 'child', turn: 4 });
  expect(links.linkedIndex(view, 4)).toBe(7);
  expect(links.linkedIndex(view, 3)).toBe(-1);
  expect(links.replyLink({ ...view, earlier: { turns: 4 } }, 7)).toBe('acpira://session/child');
  expect(links.parseSessionLink('vscode://hotic.acpira/session/child?turn=4-2')).toEqual({ id: 'child', turn: 2, to: 4 });
  expect(links.parseSessionLink('acpira://session/../prefs')).toBeUndefined();
});

it('stages a selected quote only on its matching child fork', async () => {
  const { AppModelMod } = await bundle.fresh();
  const model = new AppModelMod.AppModel();
  model.summaries = [view];
  model.view = view;
  model.chat.fork(6, 'demo', true, ' excerpt ');
  expect(model.view.forkedFrom).toEqual({ sessionId: 'child', turnIndex: 6 });
  expect(model.summary(model.view.id).branchOf).toBe('child');
  expect(model.composer.draftFor(model.view.id).staged).toEqual([{ kind: 'quote', text: 'excerpt' }]);
  expect(model.composer.draftFor('child').staged).toEqual([]);
  model.branches.prepareFork('child', 6, ' excerpt ');
  expect(model.branches.accepts(view)).toBe(false);
  expect(model.branches.accepts(model.view)).toBe(true);
});

it('routes only new replies to the immediate parent and waits for a matching direct acknowledgement', async () => {
  const { AppModelMod } = await bundle.fresh();
  vi.useFakeTimers();
  const model = new AppModelMod.AppModel();
  model.summaries = [{ ...view, branchOf: 'root' }, { id: 'root' }, { id: 'parent' }];
  model.view = view;
  expect(model.branches.parent(4)).toBeUndefined();
  expect(model.branches.parent(6)).toBe('parent');
  expect(links.handoffDraft(view, 6, 'result', 'From sub-session')).toEqual({
    kind: 'text', name: 'Research', text: 'result',
    context: { sourceId: 'acpira.sideChat', sourceName: 'From sub-session', uri: 'acpira://session/child?turn=3' },
  });
  model.connection = AppModelMod.Connection.Live;
  model.synced = true;
  model.settings.sideHandoffMode = 'send';
  model.post = vi.fn();
  model.open = vi.fn();
  model.branches.handoff(6, 'result', true);
  const request = model.post.mock.lastCall[0];
  expect(request).toMatchObject({ type: 'sideChat', sessionId: 'parent',
    op: { action: 'handoff', id: 'child', turnIndex: 6, text: 'result' } });
  model.receive({ type: 'sideChat', requestId: 'other' });
  expect(model.open).not.toHaveBeenCalled();
  model.receive({ type: 'sideChat', requestId: request.requestId });
  expect(model.open).toHaveBeenCalledWith('parent');
  const remoteChild = { ...view, branchOf: 'parent', cwd: 'ssh://one/w', remoteRun: true, remoteSideChat: true };
  const remoteParent = { id: 'parent', cwd: 'ssh://one/w', remoteRun: true };
  model.summaries = [remoteChild, remoteParent];
  expect(model.branches.direct(6)).toBe(false);
  model.summaries = [remoteChild, { ...remoteParent, remoteSideChat: true }];
  expect(model.branches.direct(6)).toBe(true);
  model.summaries = [remoteChild, { ...remoteParent, remoteSideChat: true, cwd: 'ssh://two/w' }];
  expect(model.branches.direct(6)).toBe(false);
});
