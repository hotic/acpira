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
  // One byte past the paired link's 66,800,000-byte base64 budget.
  fileIo.stat = () => ({ size: 50_100_000 + 1 });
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

interface MockImageMeta {
  width: number;
  height: number;
  mimeType?: string;
  frames?: number;
  throwFrameCount?: boolean;
}

async function pairedImages(
  blobs: Record<string, Uint8Array | (() => Promise<Uint8Array>)>,
  metaByLength: Map<number, MockImageMeta> | ((buf: ArrayBuffer) => MockImageMeta),
) {
  const { AppModelMod, Photo, PairedTransport, image, util } = await bundle.fresh();
  const model = new AppModelMod.AppModel();
  model.view = { id: 's1', turns: [] };
  const post = vi.fn(() => true);
  model.postLive = post;
  const fetchBlob = vi.fn(async (_session: string, name: string) => {
    const entry = blobs[name];
    if (!entry) throw new Error(`Missing blob ${name}`);
    return typeof entry === 'function' ? await entry() : entry;
  });
  const makeTransport = () => new PairedTransport({
    welcome: () => ({ name: 'mac', version: '1.0' }),
    path: () => null,
    nextPath: async () => null,
    fetchBlob,
    close() {},
  }, 'comp-1', { path() {}, addresses() {}, ended() {} });
  model.images.reset(makeTransport());
  const getDelayTimeList = vi.fn(async () => [100, 100]);
  image.createImageSource = (buf: ArrayBuffer) => {
    const meta = typeof metaByLength === 'function' ? metaByLength(buf) : metaByLength.get(buf.byteLength);
    if (!meta) throw new Error(`Unexpected buffer length ${buf.byteLength}`);
    return {
      getImageInfo: async () => ({ size: { width: meta.width, height: meta.height }, mimeType: meta.mimeType ?? '' }),
      getFrameCount: async () => {
        if (meta.throwFrameCount) throw new Error('unsupported');
        return meta.frames ?? 1;
      },
      getDelayTimeList,
      release() {},
    };
  };
  const encodeToString = vi.fn(async (data: Uint8Array) => Buffer.from(data).toString('base64'));
  const encodeToStringSync = vi.fn((data: Uint8Array) => Buffer.from(data).toString('base64'));
  const decode = vi.fn(async (text: string) => new Uint8Array(Buffer.from(text, 'base64')));
  util.Base64Helper = class {
    encodeToString = encodeToString;
    encodeToStringSync = encodeToStringSync;
    decode = decode;
  };
  return { model, Photo, post, fetchBlob, getDelayTimeList, encodeToString, encodeToStringSync, makeTransport };
}

it('keeps compressed bytes without eager base64 or delay scan for 8 MiB animated GIFs and caches across remount', async () => {
  const eightMib = new Uint8Array(8 * 1024 * 1024);
  eightMib[0] = 0x47; // 'G'
  const smallOriginalGif = new Uint8Array([0x47, 0x49, 0x46, 0x38, 0x39, 0x61]);
  const { model, fetchBlob, getDelayTimeList, encodeToString, encodeToStringSync } = await pairedImages(
    { 'flow.gif': eightMib, 'hd.gif': smallOriginalGif },
    () => ({ width: 1280, height: 720, mimeType: 'image/gif', frames: 24 }),
  );

  const photo = { uri: '/remote/flow.gif', blob: 'flow.gif', mime: '' };
  const loaded = await model.images.load(photo);
  expect(loaded.bytes?.byteLength).toBe(eightMib.byteLength);
  expect(loaded.src).toBe('');
  expect(loaded.mime).toBe('image/gif');
  expect(loaded.animated).toBe(true);
  expect(loaded.hasOriginal()).toBe(true);
  expect(loaded.pixels(false)).toEqual({ width: 640, height: 360 });
  expect(loaded.pixels(true)).toEqual({ width: 1280, height: 720 });
  expect(loaded.cost()).toBe(eightMib.byteLength);
  expect(getDelayTimeList).not.toHaveBeenCalled();
  expect(encodeToString).not.toHaveBeenCalled();

  // Remount reuses the cached 8 MiB GIF synchronously and does not re-download.
  expect(model.images.peek(photo) === loaded).toBe(true);
  expect((await model.images.load(photo)) === loaded).toBe(true);
  expect(fetchBlob).toHaveBeenCalledTimes(1);

  // On-demand native fallback encodes without mutating cached src or cost.
  const hd = await model.images.load({ uri: '/hd.gif', blob: 'hd.gif', mime: '' });
  expect(hd.src).toBe('');
  const expectedData = 'data:image/gif;base64,' + Buffer.from(smallOriginalGif).toString('base64');
  expect(await hd.dataUrl()).toBe(expectedData);
  expect(hd.dataUrlSync()).toBe(expectedData);
  expect(hd.src).toBe('');
  expect(hd.cost()).toBe(smallOriginalGif.byteLength);
  expect(encodeToString).toHaveBeenCalledTimes(1);
  expect(encodeToStringSync).toHaveBeenCalledTimes(1);
});

it('uses compressed bytes for heavy low-resolution GIFs and retains native playback fallbacks', async () => {
  const bigSmallDim = new Uint8Array(600 * 1024);
  const tinyGif = new Uint8Array(1024);
  const hugeCanvas = new Uint8Array(4096);
  const uninspectable = new Uint8Array(2048);
  // Slice out of a larger parent buffer to verify ownBytes isolates bytes.buffer.
  const shared = new ArrayBuffer(128);
  const slicedView = new Uint8Array(shared, 16, 48);
  slicedView.set([1, 2, 3, 4]);

  const meta = new Map<number, MockImageMeta>([
    [bigSmallDim.byteLength, { width: 600, height: 400, mimeType: 'image/gif', frames: 30 }],
    [tinyGif.byteLength, { width: 300, height: 200, mimeType: 'image/gif', frames: 6 }],
    [hugeCanvas.byteLength, { width: 4000, height: 4000, mimeType: 'image/gif', frames: 6 }],
    [uninspectable.byteLength, { width: 1280, height: 720, mimeType: '', frames: 10, throwFrameCount: true }],
    [slicedView.byteLength, { width: 1280, height: 720, mimeType: 'image/gif', frames: 10 }],
  ]);
  const { model, encodeToString } = await pairedImages(
    {
      'big-small.gif': bigSmallDim,
      'tiny.gif': tinyGif,
      'huge-canvas.gif': hugeCanvas,
      'uninspectable.gif': uninspectable,
      'sliced.gif': slicedView,
    },
    meta,
  );

  const bigSmall = await model.images.load({ uri: '', blob: 'big-small.gif', mime: '' });
  expect(bigSmall.bytes?.byteLength).toBe(bigSmallDim.byteLength);
  expect(bigSmall.src).toBe('');
  expect(bigSmall.hasOriginal()).toBe(false);
  expect(bigSmall.pixels(false)).toEqual({ width: 600, height: 400 });
  expect(encodeToString).not.toHaveBeenCalled();

  const tiny = await model.images.load({ uri: '', blob: 'tiny.gif', mime: '' });
  expect(tiny.bytes).toBeUndefined();
  expect(tiny.src.startsWith('data:image/gif;base64,')).toBe(true);
  expect(tiny.animated).toBe(true);

  const huge = await model.images.load({ uri: '', blob: 'huge-canvas.gif', mime: '' });
  expect(huge.bytes).toBeUndefined();
  expect(huge.src.startsWith('data:image/gif;base64,')).toBe(true);

  const fallback = await model.images.load({ uri: '', blob: 'uninspectable.gif', mime: '' });
  expect(fallback.bytes).toBeUndefined();
  expect(fallback.src.startsWith('data:image/gif;base64,')).toBe(true);
  expect(fallback.mime).toBe('image/gif');
  expect(fallback.animated).toBe(true);

  const sliced = await model.images.load({ uri: '', blob: 'sliced.gif', mime: '' });
  expect(sliced.bytes?.byteLength).toBe(48);
  expect(sliced.bytes?.buffer.byteLength).toBe(48);
});

it('keeps three 8 MiB GIFs in the 24 MiB budget, evicts LRU first, and survives later delay writes', async () => {
  const b1 = new Uint8Array(8 * 1024 * 1024);
  const b2 = new Uint8Array(8 * 1024 * 1024);
  const b3 = new Uint8Array(8 * 1024 * 1024);
  const b4 = new Uint8Array(8 * 1024 * 1024);
  const { model } = await pairedImages(
    { 'g1.gif': b1, 'g2.gif': b2, 'g3.gif': b3, 'g4.gif': b4 },
    () => ({ width: 1280, height: 720, mimeType: 'image/gif', frames: 20 }),
  );

  const p1 = { uri: '', blob: 'g1.gif', mime: '' };
  const p2 = { uri: '', blob: 'g2.gif', mime: '' };
  const p3 = { uri: '', blob: 'g3.gif', mime: '' };
  const p4 = { uri: '', blob: 'g4.gif', mime: '' };
  const l1 = await model.images.load(p1);
  const l2 = await model.images.load(p2);
  const l3 = await model.images.load(p3);
  expect(model.images.peek(p1) === l1).toBe(true); // Promotes g1 so g2 is now LRU.
  expect(model.images.peek(p3) === l3).toBe(true);

  // Mutating delays after caching must not drift cache cost accounting on eviction.
  l2.delays = [100, 100, 100, 100];
  const l4 = await model.images.load(p4);
  expect(model.images.peek(p2)).toBeUndefined();
  expect(model.images.peek(p1) === l1).toBe(true);
  expect(model.images.peek(p3) === l3).toBe(true);
  expect(model.images.peek(p4) === l4).toBe(true);
});

it('deduplicates concurrent staging for the same path, reuses cached paths synchronously, and updates when the file changes', async () => {
  const v1Bytes = Uint8Array.of(1, 2, 3, 4);
  const v2Bytes = Uint8Array.of(5, 6, 7, 8);
  let resolveV2!: (bytes: Uint8Array) => void;
  const v2Promise = new Promise<Uint8Array>((resolve) => { resolveV2 = resolve; });
  const { model, Photo, post, fetchBlob } = await pairedImages(
    { 'v1.gif': v1Bytes, 'v2.gif': () => v2Promise },
    () => ({ width: 1280, height: 720, mimeType: 'image/gif', frames: 20 }),
  );

  const pathPhoto = new Photo('/remote/flow_idle_preview.gif');
  const c1 = model.images.load(pathPhoto);
  const c2 = model.images.load(pathPhoto);
  // Concurrent loads of the same path emit only one imageBlob stage RPC.
  expect(post).toHaveBeenCalledTimes(1);
  expect(post).toHaveBeenCalledWith({ type: 'imageBlob', sessionId: 's1', path: pathPhoto.uri, shown: true, seq: 1 });

  model.receive({ type: 'imageBlob', seq: 1, blob: 'v1.gif' });
  const [r1, r2] = await Promise.all([c1, c2]);
  expect(r1).toBe(r2);
  expect(r1.bytes).toEqual(v1Bytes);
  expect(fetchBlob).toHaveBeenCalledTimes(1);

  // Remount hits the staged path synchronously.
  expect(model.images.peek(pathPhoto)).toBe(r1);

  // Background check after remount stages again, hits cache when blob is unchanged, and avoids re-downloading.
  const recheck = model.images.load(pathPhoto);
  expect(post).toHaveBeenCalledTimes(2);
  model.receive({ type: 'imageBlob', seq: 2, blob: 'v1.gif' });
  expect(await recheck).toBe(r1);
  expect(fetchBlob).toHaveBeenCalledTimes(1);

  // When the file on disk changes to v2.gif, peek keeps v1 visible while v2 downloads, then switches to v2.
  const updated = model.images.load(pathPhoto);
  expect(post).toHaveBeenCalledTimes(3);
  model.receive({ type: 'imageBlob', seq: 3, blob: 'v2.gif' });
  await Promise.resolve();
  expect(model.images.peek(pathPhoto)).toBe(r1);
  resolveV2(v2Bytes);
  const r3 = await updated;
  expect(r3).not.toBe(r1);
  expect(r3.bytes).toEqual(v2Bytes);
  expect(fetchBlob).toHaveBeenCalledTimes(2);
  expect(model.images.peek(pathPhoto)).toBe(r3);

  // Share-card preload skips cached immutable blobs but still re-verifies mutable host paths.
  const preloadDone = model.images.preload([new Photo('', 'v2.gif'), pathPhoto]);
  expect(post).toHaveBeenCalledTimes(4);
  model.receive({ type: 'imageBlob', seq: 4, blob: 'v2.gif' });
  await preloadDone;
  expect(fetchBlob).toHaveBeenCalledTimes(2);
});

it('isolates cached paths and joined concurrent downloads across session switches and connection resets', async () => {
  const bytes = new Uint8Array([1, 2, 3, 4]);
  let resolveSlow1!: (b: Uint8Array) => void;
  let resolveSlow2!: (b: Uint8Array) => void;
  const slow1 = new Promise<Uint8Array>((resolve) => { resolveSlow1 = resolve; });
  const slow2 = new Promise<Uint8Array>((resolve) => { resolveSlow2 = resolve; });
  const { model, makeTransport } = await pairedImages(
    { 'a.gif': bytes, 'slow1.gif': () => slow1, 'slow2.gif': () => slow2 },
    () => ({ width: 1280, height: 720, mimeType: 'image/gif', frames: 10 }),
  );

  const pathPhoto = { uri: '/same/path.gif', blob: '', mime: '' };
  const initial = model.images.load(pathPhoto);
  model.receive({ type: 'imageBlob', seq: 1, blob: 'a.gif' });
  const loadedA = await initial;
  expect(model.images.peek(pathPhoto)).toBe(loadedA);

  // Switching to another session must not surface s1's cached path or blob.
  model.view = { id: 's2', turns: [] };
  expect(model.images.peek(pathPhoto)).toBeUndefined();
  expect(model.images.peek({ uri: '', blob: 'a.gif', mime: '' })).toBeUndefined();

  // Switching back to s1 restores s1's cached entry.
  model.view = { id: 's1', turns: [] };
  expect(model.images.peek(pathPhoto)).toBe(loadedA);

  // Joined concurrent callers must both reject when the session switches mid-download.
  const s1First = model.images.load({ uri: '', blob: 'slow1.gif', mime: '' });
  const s1Joined = model.images.load({ uri: '', blob: 'slow1.gif', mime: '' });
  model.view = { id: 's2', turns: [] };
  resolveSlow1(bytes);
  await expect(s1First).rejects.toThrow('Session changed');
  await expect(s1Joined).rejects.toThrow('Session changed');
  model.view = { id: 's1', turns: [] };
  expect(model.images.peek({ uri: '', blob: 'slow1.gif', mime: '' })).toBeUndefined();

  // Joined concurrent callers must both reject and staged paths clear on connection reset.
  const cFirst = model.images.load({ uri: '', blob: 'slow2.gif', mime: '' });
  const cJoined = model.images.load({ uri: '', blob: 'slow2.gif', mime: '' });
  model.images.reset(makeTransport());
  resolveSlow2(bytes);
  await expect(cFirst).rejects.toThrow('Connection changed');
  await expect(cJoined).rejects.toThrow('Connection changed');
  expect(model.images.peek(pathPhoto)).toBeUndefined();
});
