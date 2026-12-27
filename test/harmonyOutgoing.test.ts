import { expect, it } from 'vitest';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../scripts/probe/mobile-perf/harmony.mjs';

it('keeps one working row through the prompt echo without consuming a second send', async () => {
  const bundle = await buildHarmonyBundle();
  try {
    const { AppModelMod, TurnViewsMod } = await bundle.fresh();
    const { outgoing } = new AppModelMod.AppModel().composer;
    const idle = { id: 's', status: 'ready', running: false, turns: [] };
    const prompt = { role: 'user', id: 'p', text: 'First' };
    const echo = { ...idle, running: true, turns: [prompt] };
    const rows = (view: typeof idle | typeof echo) =>
      TurnViewsMod.buildThreadRows(outgoing.thread(view), [], [], view.turns.length).map((r: { kind: string }) => r.kind);
    outgoing.send(idle, prompt.text, [], false);
    expect(rows(idle)).toEqual(['held', 'held']);
    outgoing.accept(echo);
    expect(rows(echo)).toEqual(['user', 'held']);
    expect(echo.turns).toHaveLength(1);
    const accepted = { ...prompt, settings: { config: {} } };
    expect(rows({ ...echo, turns: [accepted] })).toEqual(['user']);
    outgoing.send(echo, 'Second', [], false);
    expect(rows(echo)).toEqual(['user', 'held', 'queue']);
    const opened = { ...echo, turns: [accepted, { role: 'agent', blocks: [] }] };
    outgoing.accept(opened);
    expect(outgoing.thread(opened).turns).toEqual(opened.turns);
    expect(outgoing.thread(opened).queued).toMatchObject([{ text: 'Second' }]);
  } finally {
    bundle.cleanup();
  }
});
