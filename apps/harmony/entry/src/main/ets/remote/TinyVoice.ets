import { common } from '@kit.AbilityKit';
import { fileIo } from '@kit.CoreFileKit';
import { http } from '@kit.NetworkKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { OfflineVoice, VoiceDownload } from '../store/OfflineVoice';
import { net, VoiceFile, VoiceOptions, VoicePack, VoicePacks, VoiceTake } from './Net';

// `OfflineVoice` over the library (apps/ios AcpiraRemote/TinyVoice.swift). The packs sit in the app's files folder.

const DOMAIN = 0xacb1;
const TAG = 'AcpiraVoice';
/** Without a byte for this long the next source is tried */
const QUIET_MS = 15000;

/** undefined when this build has no library, or one from before the recognizer */
export function tinyVoice(context: common.Context): OfflineVoice | undefined {
  const library = net();
  if (library === undefined || typeof library.voicePacks !== 'function') {
    return undefined;
  }
  return new TinyVoice(library.voicePacks(`${context.filesDir}/voice`), context.cacheDir);
}

class TinyVoice implements OfflineVoice {
  private readonly store: VoicePacks;
  private readonly cache: string;
  private seq: number = 0;

  constructor(store: VoicePacks, cache: string) {
    this.store = store;
    this.cache = cache;
  }

  packs(): VoicePack[] {
    return this.store.list();
  }

  remove(pack: string): void {
    this.store.remove(pack);
  }

  listen(options: VoiceOptions): VoiceTake {
    return this.store.listen(options);
  }

  async download(pack: string, under: VoiceDownload, progress: (part: number) => void): Promise<void> {
    const files = this.store.missing(pack);
    const total = Math.max(1, files.reduce((sum: number, f: VoiceFile) => sum + f.bytes, 0));
    let before = 0;
    for (let i = 0; i < files.length; i++) {
      const start = before;
      await this.fetch(files[i], under, (got: number) => progress(Math.min(1, (start + got) / total)));
      before += files[i].bytes;
    }
  }

  /** A source that is down, or answers with something else, hands over to the next one */
  private async fetch(file: VoiceFile, under: VoiceDownload, got: (bytes: number) => void): Promise<void> {
    let last = `no source for ${file.name}`;
    for (let i = 0; i < file.urls.length; i++) {
      const path = `${this.cache}/voice-${Date.now()}-${this.seq++}.gz`;
      try {
        await read(file.urls[i], path, file.bytes, under, got);
        // Checks the digest and unpacks; the download is gone afterwards either way
        await this.store.accept(file.name, path);
        return;
      } catch (e) {
        last = `${file.urls[i]}: ${e}`;
        try {
          fileIo.unlinkSync(path);
        } catch (gone) {
          // Never written, or already taken
        }
        if (under.cancelled) {
          throw new Error('cancelled');
        }
        hilog.warn(DOMAIN, TAG, '%{public}s', last);
      }
    }
    throw new Error(last);
  }
}

/** One source into the file at `path`. What came is checked by `accept`: a wrong answer need not be told from here */
function read(url: string, path: string, bytes: number, under: VoiceDownload, got: (bytes: number) => void): Promise<void> {
  return new Promise<void>((resolve: (value: void) => void, reject: (reason: Error) => void) => {
    if (under.cancelled) {
      reject(new Error('cancelled'));
      return;
    }
    const file = fileIo.openSync(path, fileIo.OpenMode.CREATE | fileIo.OpenMode.READ_WRITE | fileIo.OpenMode.TRUNC);
    const client = http.createHttp();
    let received = 0;
    let over = false;
    let quiet = -1;
    const finish = (failure: string): void => {
      if (over) {
        return;
      }
      over = true;
      clearTimeout(quiet);
      under.abort = () => {};
      client.destroy();
      fileIo.closeSync(file);
      if (failure.length > 0) {
        reject(new Error(failure));
      } else {
        resolve();
      }
    };
    const wait = (): void => {
      clearTimeout(quiet);
      quiet = setTimeout(() => finish('no answer'), QUIET_MS);
    };
    under.abort = () => finish('cancelled');
    client.on('dataReceive', (data: ArrayBuffer) => {
      if (over) {
        return;
      }
      try {
        fileIo.writeSync(file.fd, data);
      } catch (e) {
        finish(`${e}`);
        return;
      }
      received += data.byteLength;
      got(received);
      wait();
      if (received >= bytes) {
        finish('');
      }
    });
    client.on('dataEnd', () => finish(''));
    wait();
    // The digest is of the .gz itself: nothing on the way may unpack it
    const header: Record<string, string> = { 'Accept-Encoding': 'identity' };
    const options: http.HttpRequestOptions = {
      method: http.RequestMethod.GET,
      header: header,
      connectTimeout: QUIET_MS,
      // Of the whole answer, not of a quiet spell, which `wait` watches
      readTimeout: 0,
      usingCache: false
    };
    client.requestInStream(url, options).then((code: number) => {
      if (code !== http.ResponseCode.OK) {
        finish(`HTTP ${code}`);
      }
    }).catch((e: Error) => finish(`${e.message}`));
  });
}
