import { VoiceOptions, VoicePack, VoiceTake } from '../remote/Net';

// Speech recognition on the phone with a downloaded model (apps/ios AcpiraSync/OfflineVoice.swift). `remote/TinyVoice.ets`
// implements it over the paired-remote library; a build without that library offers none.

/** A download under way: `cancel` ends it, wherever it is */
export class VoiceDownload {
  cancelled: boolean = false;
  /** Set by whoever fetches, while there is something to break off */
  abort: () => void = () => {};

  cancel(): void {
    this.cancelled = true;
    this.abort();
  }
}

export interface OfflineVoice {
  packs(): VoicePack[];
  /** Fetches what the pack still needs; `progress` runs 0..1 over all of it */
  download(pack: string, under: VoiceDownload, progress: (part: number) => void): Promise<void>;
  remove(pack: string): void;
  listen(options: VoiceOptions): VoiceTake;
}
