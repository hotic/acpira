import { i18n } from '@kit.LocalizationKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { VoicePack, VoiceTake } from '../remote/Net';
import { voiceAvailable } from './Dictation';
import { currentLocale } from './L10n';
import { OfflineVoice, VoiceDownload } from './OfflineVoice';
import { PrefKey, prefs, voicePrefs } from './Prefs';

// The phone's voice packs and which recognizer a take uses (apps/ios Chat/OfflineModels.swift). The offline model is the
// default and waits for its first pack: until then the system's recognizer hears, where the phone has one.

const DOMAIN = 0xacb1;
const TAG = 'AcpiraVoice';
/** The bar moves in steps of this: every chunk would redraw the row */
const PROGRESS_STEP = 0.01;

/** What turns speech into text on this phone */
export enum VoiceEngine {
  Local = 'local',
  System = 'system'
}

/** The pack a take uses and the language it is told */
export interface SpokenPack {
  pack: VoicePack;
  lang: string;
}

/** `zh` of `zh-Hans-CN` */
export function languageCode(tag: string): string {
  return tag.split(/[-_]/)[0].toLowerCase();
}

/** Chinese is written as the app is; with the app in another language, as the phone has it */
export function writesSimplified(locale: string, preferred: string[]): boolean {
  const own = languageCode(locale) === 'zh' ? locale : preferred.find((l: string) => languageCode(l) === 'zh');
  return own === undefined || !/[-_](hant|tw|hk|mo)\b/i.test(own);
}

@ObservedV2
export class OfflineModels {
  @Trace packs: VoicePack[] = [];
  /** The downloads going on, 0..1 by pack */
  @Trace progress: Map<string, number> = new Map<string, number>();
  /** The packs whose last download failed */
  @Trace failed: string[] = [];
  /** The recognizer picked in the settings */
  @Trace picked: VoiceEngine = VoiceEngine.Local;
  /** The offline language picked in the settings, empty until one is */
  @Trace language: string = '';
  /** undefined in a build without the recognizer */
  private service: OfflineVoice | undefined = undefined;
  private downloads: Map<string, VoiceDownload> = new Map<string, VoiceDownload>();
  private readonly system: () => boolean;

  constructor(system: () => boolean = () => voiceAvailable()) {
    this.system = system;
  }

  /** Once the preferences are open */
  load(service: OfflineVoice | undefined): void {
    this.picked = prefs.string(PrefKey.voiceEngine, '') === VoiceEngine.System ? VoiceEngine.System : VoiceEngine.Local;
    this.language = prefs.string(PrefKey.voiceOfflineLanguage, '');
    this.service = service;
    this.refresh();
  }

  private refresh(): void {
    try {
      this.packs = this.service?.packs() ?? [];
    } catch (e) {
      hilog.warn(DOMAIN, TAG, 'voice packs: %{public}s', `${e}`);
    }
  }

  private get havePack(): boolean {
    return this.packs.some((p: VoicePack) => p.installed);
  }

  /** Whether the phone has a recognizer of its own */
  get hasSystem(): boolean {
    return this.system();
  }

  /** Whether there is anything to recognize speech with */
  get usable(): boolean {
    return this.hasSystem || this.havePack;
  }

  /** The recognizer a take uses: the picked one, the system's in place of the offline one while that has no pack */
  get engine(): VoiceEngine {
    return this.havePack && (this.picked === VoiceEngine.Local || !this.hasSystem) ? VoiceEngine.Local : VoiceEngine.System;
  }

  /** The language wanted offline: the picked one, else the one spoken to the system's recognizer, else the app's */
  private get wanted(): string {
    const picked = this.language.length > 0 ? this.language : voicePrefs.language;
    return languageCode(picked.length > 0 ? picked : currentLocale());
  }

  /** The pack for it, on the phone or not */
  get needed(): VoicePack | undefined {
    return this.packs.find((p: VoicePack) => p.langs.includes(this.wanted)) ?? this.packs.find((p: VoicePack) => p.langs.includes('en'));
  }

  /** What an offline take uses: with the wanted language's pack gone or never downloaded, another that is there serves */
  get spoken(): SpokenPack | undefined {
    const needed = this.needed;
    const pack = needed?.installed === true ? needed : this.packs.find((p: VoicePack) => p.installed);
    if (pack === undefined) {
      return undefined;
    }
    const wanted = pack === needed ? this.wanted : languageCode(currentLocale());
    const spoken: SpokenPack = { pack: pack, lang: pack.langs.includes(wanted) ? wanted : pack.langs[0] };
    return spoken;
  }

  /** The language and pack shown in settings: a pack being downloaded or failed, else the active one, else the needed pack when none is installed yet */
  get selected(): SpokenPack | undefined {
    const needed = this.needed;
    if (needed !== undefined && (this.progress.has(needed.id) || this.failed.includes(needed.id) || this.spoken === undefined)) {
      const spoken: SpokenPack = { pack: needed, lang: needed.langs.includes(this.wanted) ? this.wanted : needed.langs[0] };
      return spoken;
    }
    return this.spoken;
  }

  pickEngine(engine: VoiceEngine): void {
    this.picked = engine;
    prefs.set(PrefKey.voiceEngine, engine);
  }

  pickLanguage(lang: string): void {
    this.language = lang;
    prefs.set(PrefKey.voiceOfflineLanguage, lang);
  }

  /** Pick an offline language: keeps hearing with an installed pack until the new one arrives, cancels any other download, and fetches a missing pack */
  chooseLanguage(lang: string): void {
    this.pickLanguage(lang);
    const target = this.packs.find((p: VoicePack) => p.langs.includes(lang));
    const running = Array.from(this.progress.keys());
    running.forEach((id: string) => {
      if (id !== target?.id) {
        this.cancelDownload(id);
      }
    });
    if (target !== undefined && !target.installed && !this.progress.has(target.id)) {
      this.download(target.id);
    }
  }

  /** undefined with no pack to hear with */
  listen(rate: number, words: string[]): VoiceTake | undefined {
    const spoken = this.spoken;
    if (this.service === undefined || spoken === undefined) {
      return undefined;
    }
    let preferred: string[] = [];
    try {
      preferred = i18n.System.getPreferredLanguageList();
    } catch (e) {
      // Simplified, then
    }
    return this.service.listen({
      pack: spoken.pack.id,
      lang: spoken.lang,
      simplified: spoken.lang === 'zh' && writesSimplified(currentLocale(), preferred),
      rate: rate,
      words: words
    });
  }

  async download(id: string): Promise<void> {
    const service = this.service;
    if (service === undefined || this.downloads.has(id)) {
      return;
    }
    const mine = new VoiceDownload();
    this.downloads.set(id, mine);
    this.failed = this.failed.filter((f: string) => f !== id);
    this.progress.set(id, 0);
    let failed = false;
    try {
      await service.download(id, mine, (part: number) => {
        const now = this.progress.get(id);
        // A slower source that starts over never moves the bar back
        if (!mine.cancelled && now !== undefined && part >= now + PROGRESS_STEP) {
          this.progress.set(id, part);
        }
      });
    } catch (e) {
      failed = true;
      hilog.warn(DOMAIN, TAG, 'voice pack %{public}s: %{public}s', id, `${e}`);
    }
    // Cancelled: another download of the pack may be on its way by now
    if (mine.cancelled) {
      return;
    }
    this.downloads.delete(id);
    this.progress.delete(id);
    if (failed) {
      this.failed = this.failed.concat([id]);
    }
    this.refresh();
  }

  cancelDownload(id: string): void {
    this.downloads.get(id)?.cancel();
    this.downloads.delete(id);
    this.progress.delete(id);
    this.failed = this.failed.filter((f: string) => f !== id);
  }

  remove(id: string): void {
    try {
      this.service?.remove(id);
    } catch (e) {
      hilog.warn(DOMAIN, TAG, 'remove %{public}s: %{public}s', id, `${e}`);
    }
    this.refresh();
  }
}

/** One for the app: a download outlives the page it was started on */
export const offlineModels: OfflineModels = new OfflineModels();
