import { beforeAll, expect, it } from 'vitest';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../../../scripts/probe/mobile-perf/harmony.mjs';

let bundle: Awaited<ReturnType<typeof buildHarmonyBundle>>;
beforeAll(async () => {
  bundle = await buildHarmonyBundle();
  return () => bundle.cleanup();
});

const agent = { id: 'antigravity', name: 'Antigravity', sshLocal: true };
const session = {
  id: 's1', title: 'Build', cwd: 'ssh://build-box/srv/app', agent: agent.id, running: false,
  remoteAuth: { agent: { ...agent, sshLocal: false }, accounts: [] }, status: 'readonly', canTakeOver: true,
};
const live = { ...session, runDevice: { name: 'MacBook', state: 'live' } };
const takeover = { type: 'takeOverSession', sessionId: session.id };

// Keep the paired client and its JSON envelopes in the loop. Only the computer's transport is in memory.
async function paired(active: object) {
  const { AppModelMod, RunLocationMod: location, SessionLogicMod } = await bundle.fresh();
  const model = new AppModelMod.AppModel();
  const sent: unknown[] = [];
  let frame!: (line: string) => void;
  model.connectPaired('mini', {
    start(wire: { opened(): void; frame(line: string): void }) { frame = wire.frame; wire.opened(); },
    send(line: string) {
      const envelope = JSON.parse(line);
      if (envelope.type === 'webviewMessage') sent.push(envelope.message);
      return true;
    },
  }, 'zh-CN');
  const push = (message: object) => frame(JSON.stringify({ type: 'hostMessage', viewId: 'harmony', message }));
  frame(JSON.stringify({ type: 'helloOk' }));
  push({ type: 'init', state: { agents: [agent], sessions: [], active: { ...active, rev: 1, turns: [] } } });
  expect(model.synced).toBe(true);
  sent.length = 0;
  return { model, location, sent, push, arrange: SessionLogicMod.arrangeAgents };
}

it('routes both takeovers to the paired Mac mini and keeps the draft through live, standby and control', async () => {
  const { model, location, sent, push } = await paired(live);
  const loc = location.resolveRunLocation(live.cwd, true, live.agent, model.agents,
    { name: 'Mac mini', model: 'Macmini9,1' }, location.sharedDevice(model.view));
  expect([loc.engine(), loc.via, loc.canTakeOverLocal]).toEqual(['MacBook', 'Mac mini', true]);
  const draft = model.composer.draftFor(session.id);
  draft.text = 'continue';
  model.composer.quote('context');
  model.chat.takeOverLocal(session.id);
  model.chat.takeOver();
  const local = { ...takeover, local: true };
  expect(sent).toEqual([local, local]);
  expect(location.watchDraft(model.view).state).toBe('live');

  const view = { ...session, status: 'ready', rev: 2, standbyCopy: true, canTakeOver: undefined,
    runDevice: { name: 'MacBook', state: 'snapshot' }, queued: [{ id: 'q1', text: 'queued' }] };
  push({ type: 'sessionPatch', patch: { id: session.id, base: 1, view, keep: 0, turns: [] } });
  expect(location.watchDraft(model.view)).toEqual({ state: 'snapshot', machine: 'MacBook', canTakeOver: true });
  const thread = model.composer.outgoing.thread(model.view);
  expect(thread).toMatchObject({ running: false, queued: view.queued, turns: [] });
  model.thread.follow(thread);
  expect(model.thread.readOnly).toBe(true);
  model.chat.takeOver();
  model.composer.send(draft.text, draft.staged);
  model.send('direct');
  model.composer.sendQueued('q1');
  model.composer.removeQueued('q1');
  model.composer.setMode('plan');
  model.chat.buildPlan('plan', 'yes', '', '');
  model.chat.permission('p', 'yes');
  model.chat.stop();
  expect(sent).toEqual([local, local, local]);

  push({ type: 'session', session: { ...session, rev: 1, turns: [], status: 'ready', remoteAuth: undefined,
    runDevice: { name: 'Mac mini', state: 'control' } } });
  model.thread.follow(model.view);
  expect(model.thread.readOnly).toBe(false);
  expect(model.composer.draftFor(session.id)).toMatchObject({ text: 'continue', staged: [{ kind: 'quote', text: 'context' }] });
  expect(sent).toHaveLength(3);
  model.composer.send(draft.text, draft.staged);
  expect(sent[3]).toMatchObject({ type: 'send', sessionId: session.id, text: 'continue' });
});

it('blocks stale takeover taps on disconnect and respects the paired engine capability after reordering', async () => {
  const { model, location, sent, push, arrange } = await paired(live);
  const runDevice = { name: 'MacBook', state: 'disconnected' };
  push({ type: 'session', session: { ...live, runDevice, rev: 2, turns: [] } });
  expect(location.watchDraft(model.view).canTakeOver).toBe(false);
  expect(location.resolveRunLocation(live.cwd, true, live.agent, model.agents, undefined, runDevice).canTakeOverLocal).toBe(false);
  model.chat.takeOver();
  model.chat.takeOverLocal(session.id);
  model.send('blocked');
  expect(sent).toEqual([]);
  push({ type: 'agents', agents: arrange([{ ...agent, sshLocal: false }], { agentOrder: [agent.id], disabledAgents: [] }) });
  push({ type: 'session', session: { ...live, rev: 3, turns: [] } });
  model.chat.takeOver();
  expect(sent).toEqual([takeover]);
});

it('recognizes older copy markers without redirecting native locks or ordinary mirrors to the paired computer', async () => {
  const { model, location, sent, push } = await paired({ ...session, errorNote: { key: 'host.sessionCopy', params: { machine: 'MacBook' } } });
  expect(location.watchDraft(model.view).machine).toBe('MacBook');
  model.chat.takeOver();
  push({ type: 'session', session: { ...session, standbyCopy: true, rev: 2, turns: [] } });
  model.chat.takeOver();
  push({ type: 'session', session: { ...session, rev: 3, turns: [] } });
  model.chat.takeOver();
  model.chat.restart();
  push({ type: 'session', session: { ...session, status: 'error', rev: 4, turns: [] } });
  model.chat.takeOver();
  model.chat.restart();
  const local = { ...takeover, local: true };
  expect(sent).toEqual([local, local, takeover, takeover, { type: 'retry', sessionId: session.id }]);
});

it('keeps a non-SSH takeover on its engine and never sends from an unclaimable mirror', async () => {
  const { model, location, sent, push } = await paired({ ...live, cwd: '/srv/app', remoteAuth: undefined });
  model.chat.takeOver();
  expect(sent).toEqual([takeover]);
  push({ type: 'session', session: { ...session, canTakeOver: false, rev: 2, turns: [] } });
  expect(location.lockNotice(model.view)).toBe(true);
  model.chat.takeOver();
  model.composer.send('no control', []);
  expect(sent).toEqual([takeover]);
});
