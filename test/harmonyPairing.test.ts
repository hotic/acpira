import { afterEach, beforeAll, expect, it, vi } from 'vitest';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../scripts/probe/mobile-perf/harmony.mjs';

let bundle: Awaited<ReturnType<typeof buildHarmonyBundle>>;
beforeAll(async () => {
  bundle = await buildHarmonyBundle();
  return () => bundle.cleanup();
});
afterEach(() => { vi.useRealTimers(); });

// Simulate the native connection. A healthy gateway can answer every ping while the engine stays silent.
async function paired(firstDial?: Promise<unknown>, write: (line: string) => Promise<void> = async () => {}) {
  const { AppModelMod, PairingModel, PairedTransport } = await bundle.fresh();
  vi.useFakeTimers();
  const computer = { id: 'host', name: 'Mac', addrs: [], pairedAt: 0 };
  let deliver: (event: object | null) => void;
  const connect = vi.fn(async () => new PairedTransport({
    welcome: () => ({ name: computer.name, version: 'test' }),
    path: () => 'lan', nextPath: () => new Promise(() => {}), ping: async () => 1,
    send: write, recv: () => new Promise(resolve => { deliver = resolve; }), close: () => deliver(null),
  }, computer.id, { path() {}, ended() {} }));
  if (firstDial) connect.mockImplementationOnce(() => firstDial);
  const pairing = new PairingModel({ selected: () => computer.id, computers: () => [computer], connect, resetNode() {} });
  const app = new AppModelMod.AppModel();
  app.pairWith(pairing);
  await vi.advanceTimersByTimeAsync(0);
  const frame = async (message: object) => {
    deliver({ kind: 'envelope', line: JSON.stringify(message) });
    await vi.advanceTimersByTimeAsync(0);
  };
  return { pairing, app, frame, connect, disconnect: () => deliver(null) };
}

it('abandons a stalled native dial and closes its late result without replacing the retry', async () => {
  let resolve!: (wire: object) => void;
  const { pairing, connect } = await paired(new Promise(done => { resolve = done; }));
  await vi.advanceTimersByTimeAsync(30_000);
  expect(pairing.link.kind).toBe('failed');
  expect(connect).toHaveBeenCalledTimes(2);
  const late = { close: vi.fn() };
  resolve(late);
  await vi.advanceTimersByTimeAsync(0);
  expect(late.close).toHaveBeenCalledOnce();
  expect(pairing.connection).not.toBe(late);
});

it('does not count time waiting for helloOk as a settled wire', async () => {
  const { pairing } = await paired();
  await vi.advanceTimersByTimeAsync(15_000);
  expect(pairing.link.kind).toBe('failed');
  expect(pairing.diagnosis).toMatchObject({ stop: 'notReady', detail: expect.stringContaining('helloOk') });
});

it('keeps Retry available through a quiet redial until a usable init arrives', async () => {
  const { pairing, app, frame, connect } = await paired();
  await frame({ type: 'helloOk' });
  const init = { type: 'init', state: { agents: [], sessions: [], home: '/Users/dev' } };
  await frame({ type: 'hostMessage', viewId: 'other', message: init });
  await vi.advanceTimersByTimeAsync(33_000);
  expect(connect).toHaveBeenCalledTimes(2);
  await frame({ type: 'helloOk' });
  expect(pairing.link.kind).toBe('failed');
  expect(pairing.diagnosis.detail).toContain('init');
  await frame({ type: 'hostMessage', viewId: 'harmony', message: init });
  await vi.advanceTimersByTimeAsync(60_000);
  expect(app.synced).toBe(true);
  expect(pairing.link.kind).toBe('online');
  expect(pairing.diagnosis).toBeUndefined();
  expect(connect).toHaveBeenCalledTimes(2);
});

it.each([
  ['while writing', undefined, true],
  ['just after writing', 1000, true],
  ['well after writing', 60_000, false],
] as const)('disconnects %s on a slow upload and replays only uncertain messages', async (_, writtenAge, replay) => {
  const sent: { text: string; clientId: string; attachments?: unknown[] }[] = [];
  let release!: () => void;
  const { app, frame, disconnect, connect } = await paired(undefined, async line => {
    const { message } = JSON.parse(line);
    if (message?.type !== 'send') return;
    sent.push(message);
    if (sent.length === 1) await new Promise<void>(resolve => { release = resolve; });
  });
  const init = async () => {
    await frame({ type: 'helloOk' });
    await frame({ type: 'hostMessage', viewId: 'harmony', message: { type: 'init', state: { agents: [], sessions: [], home: '/Users/dev' } } });
  };
  await init();
  const file = { kind: 'file', uri: 'file:///clip.mp4', name: 'clip.mp4', data: 'AQID' };
  app.post({ type: 'send', sessionId: 's', clientId: 'video-id', text: 'clip', attachments: [file] });
  app.post({ type: 'send', sessionId: 's', clientId: 'next-id', text: 'next' });
  await vi.advanceTimersByTimeAsync(65_000);
  expect(sent.map(m => m.text)).toEqual(['clip']);
  const interrupted = writtenAge === undefined;
  if (!interrupted) {
    release();
    await vi.advanceTimersByTimeAsync(writtenAge);
    expect(sent.map(m => m.text)).toEqual(['clip', 'next']);
  }
  const before = sent.length;
  disconnect();
  await vi.advanceTimersByTimeAsync(5_000);
  expect(connect).toHaveBeenCalledTimes(2);
  await init();
  if (interrupted) release(); // A late native completion must not drain the old wire.
  await vi.advanceTimersByTimeAsync(0);
  expect(sent.slice(before).map(m => m.clientId)).toEqual(replay ? ['video-id', 'next-id'] : []);
  if (replay) expect(sent[before]?.attachments).toEqual([file]);
});

it('pulling before init replaces a pingable but unsynced link', async () => {
  const { pairing, frame, connect } = await paired();
  await frame({ type: 'helloOk' });
  await pairing.refresh();
  expect(connect).toHaveBeenCalledTimes(2);
});
