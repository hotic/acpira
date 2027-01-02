import { beforeAll, expect, it, vi } from 'vitest';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../../../scripts/probe/mobile-perf/harmony.mjs';

let bundle: Awaited<ReturnType<typeof buildHarmonyBundle>>;
beforeAll(async () => {
  bundle = await buildHarmonyBundle();
  return () => bundle.cleanup();
});

function deferred<T = unknown>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

it('opens the right page while waiting and shares failure and retry with the card', async () => {
  const { AppModelMod, ChatImageMod } = await bundle.fresh();
  const model = new AppModelMod.AppModel();
  model.view = { id: 'a', turns: [{ blocks: [
    { type: 'image', blob: 'first.png' }, { type: 'image', blob: 'slow.gif' },
  ] }] };
  const first = deferred();
  const second = deferred();
  const load = vi.fn().mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
  model.images.load = load;
  const card = new ChatImageMod.ChatImage();
  Object.assign(card, { images: model.images, blob: 'slow.gif' });
  card.aboutToAppear();
  card.tap();
  expect(card.open).toBe(true);
  const gallery = new ChatImageMod.PhotoGallery();
  Object.assign(gallery, { images: card.images, pages: card.pages, start: card.start, tapped: card.slot });
  gallery.aboutToAppear();
  expect(gallery.current).toBe(1);
  gallery.select(1);
  expect(load).toHaveBeenCalledOnce();
  const page = gallery.slots.get(1);
  first.reject(new Error('timeout'));
  await Promise.resolve();
  expect(page.failed).toBe(true);
  expect(card.slot.failed).toBe(true);
  const retry = page.load(gallery.images);
  expect(card.slot.failed).toBe(false);
  second.resolve({ src: 'retry' });
  await retry;
  expect(card.slot.picture.src).toBe('retry');
  expect(card.open).toBe(true);
  expect(load).toHaveBeenCalledTimes(2);
});

it('retries from the card and ignores a late result when the row changes', async () => {
  const { ChatImageMod } = await bundle.fresh();
  const card = new ChatImageMod.ChatImage();
  const slow = deferred();
  const load = vi.fn().mockRejectedValueOnce(new Error('offline')).mockReturnValueOnce(slow.promise)
    .mockResolvedValueOnce({ src: 'new' });
  card.images.load = load;
  card.blob = 'old.gif';
  card.aboutToAppear();
  await Promise.resolve();
  expect(card.slot.failed).toBe(true);
  card.tap();
  expect(card.open).toBe(false);
  expect(card.slot.failed).toBe(false);
  card.blob = 'new.gif';
  card.bindPhoto();
  await Promise.resolve();
  slow.resolve({ src: 'old' });
  await Promise.resolve();
  expect(card.slot.picture.src).toBe('new');
});

it('shows frame zero before timing arrives and releases the decoder if hidden during inspection', async () => {
  const { ChatImageMod, image, LoadedPhoto } = await bundle.fresh();
  const surface = new ChatImageMod.PhotoSurface();
  const timing = deferred<number[]>();
  const bitmap = { release: vi.fn() };
  const source = {
    createPixelMap: vi.fn(async () => bitmap),
    getDelayTimeList: vi.fn(() => timing.promise),
    release: vi.fn(),
  };
  image.createImageSource = () => source;
  surface.picture = Object.assign(new LoadedPhoto(), { bytes: new Uint8Array(1), width: 960, height: 540 });
  const play = surface.play();
  await Promise.resolve();
  expect(source.getDelayTimeList).toHaveBeenCalledOnce();
  expect(surface.frame).toBe(bitmap);
  surface.aboutToDisappear();
  timing.resolve([50, 50]);
  await play;
  expect(surface.frame).toBeUndefined();
  expect(source.createPixelMap).toHaveBeenCalledOnce();
  expect(source.release).toHaveBeenCalledOnce();
});

it('upgrades the visible frame during a long hold and keeps the compressed source for snapshots', async () => {
  const { ChatImageMod, image, LoadedPhoto } = await bundle.fresh();
  const source = {
    createPixelMap: vi.fn(async () => ({ release: vi.fn() })),
    createPixelMapSync: vi.fn(() => ({ poster: true })),
    getDelayTimeList: async () => [20000, 20000],
    release: vi.fn(),
  };
  image.createImageSource = () => source;
  const picture = Object.assign(new LoadedPhoto(), { bytes: new Uint8Array(1), width: 960, height: 540 });
  const surface = new ChatImageMod.PhotoSurface();
  surface.picture = picture;
  const play = surface.play();
  await new Promise(resolve => setImmediate(resolve));
  surface.original = true;
  surface.upgrade();
  await new Promise(resolve => setImmediate(resolve));
  surface.aboutToDisappear();
  await play;
  expect(source.createPixelMap.mock.calls).toEqual([
    [{ index: 0, desiredSize: { width: 640, height: 360 } }],
    [{ index: 0, desiredSize: { width: 960, height: 540 } }],
  ]);
  const snapshot = new ChatImageMod.PhotoSurface();
  Object.assign(snapshot, { picture, syncLoad: true });
  snapshot.aboutToAppear();
  expect(snapshot.frame).toEqual({ poster: true });
  expect(source.release).toHaveBeenCalledTimes(2);
});

it('falls back to a native drawable only when individual frames are unavailable', async () => {
  const { LoadedPhoto, ChatImageMod, image, util } = await bundle.fresh();
  const source = { createPixelMap: async () => { throw new Error('unsupported'); }, release: vi.fn() };
  image.createImageSource = () => source;
  util.Base64Helper = class {
    async encodeToString(bytes: Uint8Array) { return Buffer.from(bytes).toString('base64'); }
  };
  const surface = new ChatImageMod.PhotoSurface();
  surface.picture = Object.assign(new LoadedPhoto(), { bytes: Uint8Array.of(71, 73, 70), mime: 'image/gif', width: 1, height: 1 });
  await surface.play();
  expect(surface.fallback).toBe('data:image/gif;base64,R0lG');
  expect(surface.picture.src).toBe('');
  surface.aboutToDisappear();
  expect(surface.fallback).toBe('');
  expect(source.release).toHaveBeenCalledOnce();
});
