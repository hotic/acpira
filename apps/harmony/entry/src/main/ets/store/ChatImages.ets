import { util } from '@kit.ArkTS';
import { image } from '@kit.ImageKit';
import { Block, ImageRef, ToolContent } from '../wire/Blocks';
import { HostMsg, SessionView } from '../wire/Wire';
import { PairedTransport } from '../remote/PairedTransport';
import { EngineTransport, WebviewMsg } from '../wire/EngineClient';
import { visibleToolContents } from '../logic/Folding';

export const PREVIEW_PX: number = 640;
export const ORIGINAL_PX: number = 3072;
const CACHE_BYTES: number = 24 * 1024 * 1024;
/** Animated files at or above this size keep compressed bytes instead of a ~2.67x UTF-16 base64 copy. */
const STREAM_ANIMATED_BYTES: number = 512 * 1024;
const STAGE_TIMEOUT: number = 20000;

interface ImageHost {
  readonly view: SessionView | undefined;
  postLive(message: WebviewMsg): boolean;
}

interface CacheEntry {
  photo: LoadedPhoto;
  /** Charge the entry once. Playback can add frame timings later. */
  cost: number;
}

export class Photo {
  uri: string;
  blob: string;
  mime: string;

  constructor(uri: string = '', blob: string = '', mime: string = '') {
    this.uri = uri;
    this.blob = blob;
    this.mime = mime;
  }

  key(): string {
    return this.blob || this.uri;
  }
}

export class LoadedPhoto {
  src: string = '';
  mime: string = 'image/png';
  width: number = 0;
  height: number = 0;
  animated: boolean = false;

  bytes?: Uint8Array;
  delays: number[] = [];

  cost(): number {
    return this.src.length * 2 + (this.bytes?.byteLength ?? 0) + this.delays.length * 8;
  }

  pixels(original: boolean): image.Size {
    const limit = original ? ORIGINAL_PX : PREVIEW_PX;
    const scale = Math.min(1, limit / Math.max(1, this.width, this.height));
    return { width: Math.max(1, Math.floor(this.width * scale)), height: Math.max(1, Math.floor(this.height * scale)) };
  }

  hasOriginal(): boolean {
    return this.animated && Math.max(this.width, this.height) > PREVIEW_PX;
  }

  /** Builds a native Image `data:` source on demand without writing base64 back into the cache entry. */
  async dataUrl(): Promise<string> {
    if (this.src.length > 0) return this.src;
    if (this.bytes === undefined) return '';
    const codec = new util.Base64Helper();
    return 'data:' + (this.mime || 'image/png') + ';base64,' + await codec.encodeToString(this.bytes);
  }

  /** Synchronous counterpart for off-screen snapshot fallbacks when frame 0 cannot be decoded directly. */
  dataUrlSync(): string {
    if (this.src.length > 0) return this.src;
    if (this.bytes === undefined) return '';
    const codec = new util.Base64Helper();
    return 'data:' + (this.mime || 'image/png') + ';base64,' + codec.encodeToStringSync(this.bytes);
  }
}

function webPhoto(photo: Photo): LoadedPhoto | undefined {
  if (photo.blob || !/^https?:/i.test(photo.uri)) return undefined;
  const result = new LoadedPhoto();
  result.src = photo.uri;
  result.animated = /\.gif([?#]|$)/i.test(photo.uri);
  result.mime = photo.mime || inferMime(photo.uri) || 'image/png';
  return result;
}

export function isPathPhoto(photo: Photo): boolean {
  const uri = photo.uri || '';
  return !photo.blob && uri.length > 0 && !/^data:image\//i.test(uri)
    && (!/^[a-z]+:/i.test(uri) || /^file:|^[a-z]:[\\/]/i.test(uri));
}

function inferMime(name: string): string {
  const clean = name.split(/[?#]/, 1)[0].toLowerCase();
  if (clean.endsWith('.gif')) return 'image/gif';
  if (clean.endsWith('.webp')) return 'image/webp';
  if (clean.endsWith('.jpg') || clean.endsWith('.jpeg')) return 'image/jpeg';
  if (clean.endsWith('.png')) return 'image/png';
  return '';
}

/** Ensures `bytes.buffer` spans only this view before handing it to ImageKit. */
function ownBytes(bytes: Uint8Array): Uint8Array {
  if (bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength) return bytes;
  return bytes.slice();
}

export function markdownPhoto(uri: string, refs: ImageRef[]): Photo {
  const ref = refs.find((r: ImageRef) => r.uri === uri || unescapePath(r.uri ?? '') === unescapePath(uri));
  return new Photo(uri, ref?.blob, ref?.mimeType);
}

function unescapePath(uri: string): string {
  try { return decodeURIComponent(uri); } catch (_) { return uri; }
}

/** Take a snapshot on open. Scrolling the gallery must not reparse streaming turns. */
export function gallery(view: SessionView | undefined, tapped: Photo): Photo[] {
  const pages: Photo[] = [];
  const seen = new Set<string>();
  const add = (photo: Photo): void => {
    const key = photo.key();
    if (!key || seen.has(key)) return;
    seen.add(key);
    pages.push(photo);
  };
  for (const turn of view?.turns ?? []) {
    for (const a of turn.attachments ?? []) {
      if (a.kind === 'image') add(new Photo(a.uri, a.blob, a.mimeType));
    }
    for (const raw of turn.blocks ?? []) {
      const b = raw as Block;
      if (b.type === 'image') add(new Photo(b.uri, b.blob, b.mimeType));
      for (const ref of b.images ?? []) add(new Photo(ref.uri, ref.blob, ref.mimeType));
      if (b.type === 'tool_call') {
        visibleToolContents(b).forEach((c: ToolContent) => {
          if (c.type === 'image' && (!c.mimeType || c.mimeType.startsWith('image/'))) add(new Photo(c.uri, c.blob, c.mimeType));
        });
      }
    }
  }
  return seen.has(tapped.key()) ? pages : [tapped];
}

/** Only the session's shown paths may be staged. A delayed reply cannot read from another session. */
export class ChatImages {
  private host?: ImageHost;
  private wire?: EngineTransport;
  private epoch: number = 0;
  private seq: number = 0;
  private stages = new Map<number, (blob?: string) => void>();
  private staging = new Map<string, Promise<string>>();
  private stagedAs = new Map<string, string>();
  private pending = new Map<string, Promise<LoadedPhoto>>();
  private cache = new Map<string, CacheEntry>();
  private cost: number = 0;

  constructor(host?: ImageHost) {
    this.host = host;
  }

  /** Attachment reads are scoped to the open session on a paired wire. */
  async attachmentBytes(blob: string): Promise<Uint8Array> {
    const session = this.host?.view?.id;
    if (!(this.wire instanceof PairedTransport) || !session) throw new Error('No session');
    return this.wire.blob(session, blob);
  }

  reset(wire?: EngineTransport): void {
    this.epoch++;
    this.wire = wire;
    for (const finish of this.stages.values()) finish();
    this.staging.clear();
    this.stagedAs.clear();
    this.pending.clear();
    this.cache.clear();
    this.cost = 0;
  }

  pages(photo: Photo): Photo[] {
    return gallery(this.host?.view, photo);
  }

  receive(message: HostMsg): void {
    if (message.seq !== undefined) this.stages.get(message.seq)?.(message.blob);
  }

  private getCached(key: string): LoadedPhoto | undefined {
    const entry = this.cache.get(key);
    if (entry === undefined) return undefined;
    // Promote on hit so eviction drops the least-recently-used image first.
    this.cache.delete(key);
    this.cache.set(key, entry);
    return entry.photo;
  }

  private remember(key: string, loaded: LoadedPhoto): void {
    const entryCost = loaded.cost();
    if (entryCost > CACHE_BYTES) return;
    const existing = this.cache.get(key);
    if (existing !== undefined) {
      this.cost -= existing.cost;
      this.cache.delete(key);
    }
    while (this.cost + entryCost > CACHE_BYTES && this.cache.size > 0) {
      const oldest = this.cache.keys().next().value as string;
      const dropped = this.cache.get(oldest);
      if (dropped !== undefined) this.cost -= dropped.cost;
      this.cache.delete(oldest);
    }
    this.cache.set(key, { photo: loaded, cost: entryCost });
    this.cost += entryCost;
  }

  /** Returns a cached or web-URL photo synchronously so first-frame and snapshot views skip placeholders. */
  peek(photo: Photo): LoadedPhoto | undefined {
    const web = webPhoto(photo);
    if (web) return web;
    const session = this.host?.view?.id;
    if (!session) return undefined;
    if (photo.blob) {
      return this.getCached(session + ':' + photo.blob);
    }
    if (!photo.uri) return undefined;
    const staged = this.stagedAs.get(session + ':' + photo.uri);
    if (staged === undefined) return undefined;
    return this.getCached(session + ':' + staged);
  }

  /** Preloads the photos a screenshot card actually shows with bounded concurrency before off-screen capture. */
  async preload(photos: Photo[], concurrency: number = 4): Promise<void> {
    const pending: Photo[] = [];
    const seen = new Set<string>();
    for (const photo of photos) {
      const key = photo.key();
      if (!key || seen.has(key)) continue;
      seen.add(key);
      // Mutable host paths still re-verify against the engine in case the file changed on disk.
      if (!isPathPhoto(photo) && this.peek(photo) !== undefined) continue;
      pending.push(photo);
    }
    if (pending.length === 0) return;
    let cursor = 0;
    const limit = Math.min(Math.max(1, concurrency), pending.length);
    const workers: Promise<void>[] = [];
    for (let i = 0; i < limit; i++) {
      workers.push((async (): Promise<void> => {
        while (cursor < pending.length) {
          const next = pending[cursor++];
          try { await this.load(next); } catch (_) {}
        }
      })());
    }
    await Promise.all(workers);
  }

  private stage(sessionId: string, path: string): Promise<string> {
    return new Promise<string>((resolve, reject) => {
      const seq = ++this.seq;
      const timer = setTimeout(() => this.stages.get(seq)?.(), STAGE_TIMEOUT);
      const finish = (blob?: string): void => {
        this.stages.delete(seq);
        clearTimeout(timer);
        if (blob) resolve(blob);
        else reject(new Error('Image unavailable'));
      };
      this.stages.set(seq, finish);
      if (!this.host?.postLive({ type: 'imageBlob', sessionId: sessionId, path: path, shown: true, seq: seq })) finish();
    });
  }

  private async stagePath(sessionId: string, path: string): Promise<string> {
    const stageKey = sessionId + ':' + path;
    const underway = this.staging.get(stageKey);
    if (underway) return underway;
    const task = this.stage(sessionId, path);
    this.staging.set(stageKey, task);
    try {
      return await task;
    } finally {
      if (this.staging.get(stageKey) === task) this.staging.delete(stageKey);
    }
  }

  async load(photo: Photo): Promise<LoadedPhoto> {
    const web = webPhoto(photo);
    if (web) return web;
    const epoch = this.epoch;
    const session = this.host?.view?.id;
    const uri = photo.uri || '';
    let blob = photo.blob || '';
    let stagedPath: string | undefined = undefined;
    if (!blob && !/^data:image\//i.test(uri)) {
      if (!session || !isPathPhoto(photo)) throw new Error('No image');
      stagedPath = session + ':' + uri;
      blob = await this.stagePath(session, uri);
    }
    if (epoch !== this.epoch) throw new Error('Connection changed');
    if (session !== this.host?.view?.id) throw new Error('Session changed');
    const stored = blob.includes('.');
    const key = (session ?? '') + ':' + (blob || uri);
    const cached = this.getCached(key);
    if (cached !== undefined) {
      if (stagedPath !== undefined) this.stagedAs.set(stagedPath, blob);
      return cached;
    }
    let task = this.pending.get(key);
    const owner = task === undefined;
    if (task === undefined) {
      task = this.read(photo, blob, stored, session, epoch);
      this.pending.set(key, task);
    }
    try {
      const loaded = await task;
      if (epoch !== this.epoch) throw new Error('Connection changed');
      if (session !== this.host?.view?.id) throw new Error('Session changed');
      if (owner && stored) this.remember(key, loaded);
      if (stagedPath !== undefined) this.stagedAs.set(stagedPath, blob);
      return loaded;
    } finally {
      if (owner && this.pending.get(key) === task) this.pending.delete(key);
    }
  }

  private async read(
    photo: Photo, blob: string, stored: boolean, session: string | undefined, epoch: number
  ): Promise<LoadedPhoto> {
    const codec = new util.Base64Helper();
    const uri = photo.uri || '';
    const payload = blob || uri.slice(uri.indexOf(',') + 1);
    const rawBytes = stored ? await this.attachmentBytes(blob) : await codec.decode(payload);
    if (epoch !== this.epoch) throw new Error('Connection changed');
    if (session !== this.host?.view?.id) throw new Error('Session changed');
    if (!rawBytes || rawBytes.byteLength === 0) throw new Error('Missing image');
    const bytes = ownBytes(rawBytes);
    const result = new LoadedPhoto();
    let mime = photo.mime || uri.match(/^data:(image\/[\w.+-]+);/i)?.[1] || (stored ? inferMime(blob) : '') || inferMime(uri);
    let inspected = false;
    let source: image.ImageSource | undefined = undefined;
    try {
      source = image.createImageSource(bytes.buffer);
      if (source !== undefined) {
        const info = await source.getImageInfo();
        result.width = info.size.width;
        result.height = info.size.height;
        mime = info.mimeType || mime;
        if (info.mimeType !== 'image/jpeg') {
          result.animated = await source.getFrameCount() > 1;
          inspected = true;
        }
      }
    } catch (_) {
      // A decoder can support display but not frame inspection. Let Image report the canvas size.
      result.animated = result.animated || mime === 'image/gif';
    } finally {
      source?.release();
    }
    result.mime = mime || 'image/png';
    if (!result.width || !result.height) result.animated = result.mime === 'image/gif';
    // Image may ignore sourceSize on an animated drawable, and base64-encoding a large animation
    // bloats load latency and cache cost (~2.67x in UTF-16). Keep only compressed bytes for
    // frame-by-frame playback within ImageKit's canvas cap; PhotoSurface fetches delays after frame 0.
    const withinCanvas = result.width > 0 && result.height > 0
      && result.width * result.height <= ORIGINAL_PX * ORIGINAL_PX;
    if (inspected && result.animated && withinCanvas
      && (result.hasOriginal() || bytes.byteLength >= STREAM_ANIMATED_BYTES)) {
      result.bytes = bytes;
      return result;
    }
    result.src = 'data:' + result.mime + ';base64,' + (stored ? await codec.encodeToString(bytes) : payload);
    return result;
  }
}
