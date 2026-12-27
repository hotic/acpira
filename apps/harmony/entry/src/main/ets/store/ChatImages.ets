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
const STAGE_TIMEOUT: number = 20000;

interface ImageHost {
  readonly view: SessionView | undefined;
  postLive(message: WebviewMsg): boolean;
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
    const scale = Math.min(1, limit / Math.max(this.width, this.height));
    return { width: Math.max(1, Math.floor(this.width * scale)), height: Math.max(1, Math.floor(this.height * scale)) };
  }

  hasOriginal(): boolean {
    return this.animated && Math.max(this.width, this.height) > PREVIEW_PX;
  }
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
  private seq: number = 0;
  private stages = new Map<number, (blob?: string) => void>();
  private pending = new Map<string, Promise<LoadedPhoto>>();
  private cache = new Map<string, LoadedPhoto>();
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
    this.wire = wire;
    for (const finish of this.stages.values()) finish();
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

  /** Returns a cached or web-URL photo synchronously so first-frame and snapshot views skip placeholders. */
  peek(photo: Photo): LoadedPhoto | undefined {
    if (!photo.blob && /^https?:/i.test(photo.uri)) {
      const result = new LoadedPhoto();
      result.src = photo.uri;
      result.animated = /\.gif([?#]|$)/i.test(photo.uri);
      return result;
    }
    const session = this.host?.view?.id;
    if (!session) return undefined;
    const id = photo.blob || photo.uri;
    if (!id) return undefined;
    return this.cache.get(session + ':' + id);
  }

  /** Preloads the photos a screenshot card actually shows with bounded concurrency before off-screen capture. */
  async preload(photos: Photo[], concurrency: number = 4): Promise<void> {
    const pending: Photo[] = [];
    const seen = new Set<string>();
    for (const photo of photos) {
      const key = photo.key();
      if (!key || seen.has(key)) continue;
      seen.add(key);
      if (this.peek(photo) !== undefined) continue;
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

  async load(photo: Photo): Promise<LoadedPhoto> {
    const result = new LoadedPhoto();
    if (!photo.blob && /^https?:/i.test(photo.uri)) {
      result.src = photo.uri;
      result.animated = /\.gif([?#]|$)/i.test(photo.uri);
      return result;
    }
    const session = this.host?.view?.id;
    let blob = photo.blob;
    if (!blob && !/^data:image\//i.test(photo.uri)) {
      if (!session || !photo.uri || (/^[a-z]+:/i.test(photo.uri) && !/^file:|^[a-z]:[\\/]/i.test(photo.uri))) {
        throw new Error('No image');
      }
      blob = await this.stage(session, photo.uri);
    }
    if (session !== this.host?.view?.id) throw new Error('Session changed');
    const stored = blob.includes('.');
    const key = session + ':' + (blob || photo.uri);
    const cached = this.cache.get(key);
    if (cached) return cached;
    const underway = this.pending.get(key);
    if (underway) return underway;
    const task = this.read(photo, blob, stored);
    this.pending.set(key, task);
    try {
      const loaded = await task;
      if (this.pending.get(key) !== task) throw new Error('Connection changed');
      if (stored && loaded.cost() <= CACHE_BYTES && session === this.host?.view?.id) {
        while (this.cost + loaded.cost() > CACHE_BYTES) {
          const oldest = this.cache.keys().next().value as string;
          this.cost -= this.cache.get(oldest)!.cost();
          this.cache.delete(oldest);
        }
        this.cache.set(key, loaded);
        this.cost += loaded.cost();
      }
      return loaded;
    } finally {
      if (this.pending.get(key) === task) this.pending.delete(key);
    }
  }

  private async read(photo: Photo, blob: string, stored: boolean): Promise<LoadedPhoto> {
    const codec = new util.Base64Helper();
    const payload = blob || photo.uri.slice(photo.uri.indexOf(',') + 1);
    const bytes = stored ? await this.attachmentBytes(blob) : await codec.decode(payload);
    if (!bytes) throw new Error('Missing image');
    const result = new LoadedPhoto();
    const source = image.createImageSource(bytes.buffer);
    let mime = photo.mime || photo.uri.match(/^data:(image\/[\w.+-]+);/i)?.[1] || '';
    try {
      const info = await source.getImageInfo();
      result.width = info.size.width;
      result.height = info.size.height;
      mime = info.mimeType || mime;
      result.animated = await source.getFrameCount() > 1;
      // Image may ignore sourceSize on an animated drawable. Keep only the compressed bytes
      // and timing, never a decoded frame array. Bound the canvas ImageKit decodes before scaling.
      if (result.hasOriginal() && result.width * result.height <= ORIGINAL_PX * ORIGINAL_PX) {
        result.delays = await source.getDelayTimeList();
        if (result.delays.length > 1) result.bytes = bytes;
      }
    } catch (_) {
      // A decoder can support display but not frame inspection. Let Image report the canvas size.
      result.animated = result.animated || mime === 'image/gif';
    } finally {
      source.release();
    }
    if (!result.width || !result.height) result.animated = mime === 'image/gif';
    result.src = 'data:' + (mime || 'image/png') + ';base64,' + (stored ? await codec.encodeToString(bytes) : payload);
    return result;
  }
}
