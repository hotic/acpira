import { beforeAll, expect, it, vi } from 'vitest';
import { MAX_IMAGE_BYTES } from '../packages/shared/attachments';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../scripts/probe/mobile-perf/harmony.mjs';

let bundle: Awaited<ReturnType<typeof buildHarmonyBundle>>;
beforeAll(async () => {
  bundle = await buildHarmonyBundle();
  return () => bundle.cleanup();
});

// Only the platform APIs are simulated. Check the engine-bound draft, not the image in the composer strip.
async function gallery(original: boolean, width: number, height: number, mimeType = 'image/png', bytes = Buffer.from('original bytes')) {
  const { pickPhotos, pickFiles, photoAccessHelper, fileIo, picker, image, util, AppModelMod } = await bundle.fresh();
  const select = vi.fn(async (_options: object) => ({ photoUris: ['file:///shot.png'], isOriginalPhoto: original }));
  Object.assign(photoAccessHelper, {
    PhotoSelectOptions: class {}, PhotoViewMIMETypes: { IMAGE_TYPE: 'image' }, PhotoViewPicker: class { select = select; },
  });
  Object.assign(picker, {
    DocumentSelectOptions: class {}, DocumentViewPicker: class { select = () => ['file:///shot.png']; },
  });
  const read = vi.fn((_fd: number, buffer: ArrayBuffer) => {
    new Uint8Array(buffer).set(bytes);
    return bytes.length;
  });
  Object.assign(fileIo, { OpenMode: {}, open: () => ({ fd: 1 }), closeSync() {}, stat: () => ({ size: bytes.length }), read });
  const info = () => ({ size: { width, height }, mimeType });
  const decode = vi.fn(({ desiredSize }: { desiredSize: { width: number; height: number } }) => ({ ...desiredSize, release() {} }));
  image.createImageSource = () => ({ getImageInfo: info, createPixelMap: decode, release() {} });
  image.createImagePacker = () => ({ packToData: () => Uint8Array.of(1, 2).buffer, release() {} });
  util.Base64Helper = class {
    encodeToString(data: Uint8Array) { return Buffer.from(data).toString('base64'); }
  };
  const warn = vi.fn();
  const send = async (source: 'photos' | 'files' | string[] = 'photos') => {
    const { outgoing } = new AppModelMod.AppModel().composer;
    const staged = source === 'files' ? await pickFiles({}, warn)
      : source === 'photos' ? await pickPhotos(warn) : await pickPhotos(warn, source, original);
    return outgoing.send({ id: 's', turns: [] }, '', staged, false).attachments;
  };
  return { send, bytes, fileIo, select, decode, read, warn };
}

it('honours the system Original checkbox without sending a JPEG preview instead', async () => {
  const { send, select, bytes, decode } = await gallery(true, 1080, 11880);
  const drafts = await send();
  expect(select).toHaveBeenCalledWith(expect.objectContaining({ isOriginalSupported: true }));
  expect(drafts).toEqual([{ kind: 'image', name: 'shot.png', mimeType: 'image/png', data: bytes.toString('base64') }]);
  expect(decode).not.toHaveBeenCalled();
});

it.each([true, false])('applies the embedded picker quality to the whole selection (original=%s)', async original => {
  const { send, select, bytes } = await gallery(original, 1080, 11880);
  const drafts = await send(['file:///first.png', 'file:///second.png']);
  expect(select).not.toHaveBeenCalled();
  expect(drafts).toEqual(['first.png', 'second.png'].map(name => ({
    kind: 'image', name, mimeType: original ? 'image/png' : 'image/jpeg', data: original ? bytes.toString('base64') : 'AQI=',
  })));
});

it.each([
  [1080, 11880, 727, 8000],
  [11880, 1080, 8000, 727],
  [600, 4000, 600, 4000],
])('protects the short edge of a %i × %i screenshot without Original', async (w, h, width, height) => {
  const { send, decode } = await gallery(false, w, h);
  expect(await send()).toMatchObject([{ kind: 'image', mimeType: 'image/jpeg' }]);
  expect(decode).toHaveBeenCalledWith({ desiredSize: { width, height } });
});

it('still compresses ordinary photos and keeps a document picker image as a file', async () => {
  const { send, decode, bytes } = await gallery(false, 4032, 3024);
  expect(await send()).toMatchObject([{ kind: 'image', mimeType: 'image/jpeg', data: 'AQI=' }]);
  expect(decode).toHaveBeenCalledWith({ desiredSize: { width: 1024, height: 768 } });
  expect(await send('files')).toEqual([{ kind: 'file', name: 'shot.png', uri: 'file:///shot.png', data: bytes.toString('base64') }]);
});

it('keeps the original as a file if its format cannot go inline, regardless of its extension', async () => {
  const { send, bytes } = await gallery(true, 4032, 3024, 'image/heic');
  expect(await send()).toMatchObject([{ kind: 'file', data: bytes.toString('base64') }]);
});

it('sends an original over the inline image limit as a file without recompressing it', async () => {
  const { send, bytes } = await gallery(true, 1440, 12000, 'image/png', Buffer.alloc(MAX_IMAGE_BYTES + 1, 9));
  const [draft] = await send();
  expect(draft.kind).toBe('file');
  expect(Buffer.from(draft.data, 'base64').equals(bytes)).toBe(true);
});

it('checks the size of an original before reading and never sends a partial read', async () => {
  const { send, read, fileIo, warn } = await gallery(true, 1080, 11880);
  fileIo.stat = () => ({ size: 45 * 1024 * 1024 + 1 });
  expect(await send()).toBeUndefined();
  expect(read).not.toHaveBeenCalled();
  expect(warn).toHaveBeenCalledOnce();
  fileIo.stat = () => ({ size: 1024 });
  expect(await send()).toBeUndefined();
  expect(warn).toHaveBeenCalledTimes(2);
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
