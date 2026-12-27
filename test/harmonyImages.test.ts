import { beforeAll, expect, it, vi } from 'vitest';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../scripts/probe/mobile-perf/harmony.mjs';

let bundle: Awaited<ReturnType<typeof buildHarmonyBundle>>;
beforeAll(async () => {
  bundle = await buildHarmonyBundle();
  return () => bundle.cleanup();
});

it('opens the tapped picture among unique attachments, replies, tool results and Markdown images in reading order', async () => {
  const { AppModelMod } = await bundle.fresh();
  const model = new AppModelMod.AppModel();
  model.view = { id: 'a', turns: [
    { role: 'user', attachments: [{ kind: 'image', blob: 'photo.png' }] },
    { role: 'agent', blocks: [
      { type: 'image', blob: 'one.gif' },
      { type: 'tool_call', contents: [{ type: 'image', blob: 'two.gif' }, { type: 'image', blob: 'photo.png' }] },
      { type: 'text', images: [{ uri: '/three.gif', blob: 'three.gif' }] },
    ] },
  ] };
  const pages = model.images.pages({ key: () => 'two.gif' });
  expect(pages.map((page: { key(): string }) => page.key())).toEqual(['photo.png', 'one.gif', 'two.gif', 'three.gif']);
});

it('stages only a shown path and ignores replies after a session or wire change', async () => {
  const { AppModelMod } = await bundle.fresh();
  const model = new AppModelMod.AppModel();
  model.view = { id: 'a', turns: [] };
  const post = vi.fn(() => true);
  model.postLive = post;
  const photo = { uri: '/three.gif', blob: '' };
  const first = model.images.load(photo);
  expect(post).toHaveBeenCalledWith({ type: 'imageBlob', sessionId: 'a', path: photo.uri, shown: true, seq: 1 });
  model.view = { id: 'b', turns: [] };
  model.receive({ type: 'imageBlob', seq: 1, blob: 'three.gif' });
  await expect(first).rejects.toThrow('Session changed');
  const second = model.images.load(photo);
  model.images.reset();
  model.receive({ type: 'imageBlob', seq: 2, blob: 'three.gif' });
  await expect(second).rejects.toThrow('Image unavailable');
});
