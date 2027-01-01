import { abilityAccessCtrl, common, Permissions } from '@kit.AbilityKit';
import { audio } from '@kit.AudioKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { i18n } from '@kit.LocalizationKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { DictationText, matchLanguages, normalizeVoiceLexicon, PcmChunker, pcm16Loudness } from '../logic/VoiceLogic';
import { VoiceTake } from '../remote/Net';
import { t } from './L10n';
import { OfflineModels, offlineModels, VoiceEngine } from './OfflineModels';
import { PrefKey, prefs } from './Prefs';

// Speech to text on the phone (apps/ios Chat/Dictation.swift): the microphone into the offline model
// (store/OfflineModels.ets) once it has a pack, else into the system's recognizer.
// Captures 16 kHz mono 16-bit PCM via `@kit.AudioKit` AudioCapturer (giving real loudness levels for the live wave
// and system audio-focus interruption handling) and feeds 1280-byte frames into HarmonyOS Core Speech Kit
// (`speechRecognizer`, loaded dynamically at runtime so this app still builds cleanly against the public OpenHarmony SDK).
// Audio never leaves the phone for the paired computer; only recognized text is sent when the user taps send.

const DOMAIN = 0xacb1;
const TAG = 'AcpiraVoice';
const MICROPHONE: Permissions = 'ohos.permission.MICROPHONE';
/** How long final words may arrive after the microphone stops. */
const LAST_WORDS_MS = 1500;
/** The offline model says itself when it is done; this is for one that never does. */
const LAST_WORDS_OFFLINE_MS = 20000;
/** What the capture records at, for either recognizer. */
const SAMPLE_RATE = 16000;
const OFFLINE_WORDS = 100;
/** CoreSpeechKit writeAudio chunk size: 40 ms at 16 kHz, 1 channel, 16-bit PCM. */
const PCM_CHUNK_BYTES = 1280;
/** CoreSpeechKit error codes. */
const ERR_AUDIO_TOO_LONG = 1002200003;
const ERR_NOT_INITIALIZED = 1002200007;
const ERR_DESTROYING = 1002200008;
const ERR_INTERNAL = 1002200009;
const ERR_MICROPHONE = 1002200012;
const ERR_PERMISSION = 201;

export enum DictationFailure {
  Microphone = 'microphone',
  NoDevice = 'noDevice',
  Unavailable = 'unavailable'
}

export function dictationFailureText(why: DictationFailure): string {
  switch (why) {
    case DictationFailure.Microphone:
      return t('voice.failed.microphone');
    case DictationFailure.NoDevice:
      return t('voice.failed.noDevice');
    default:
      return t('voice.failed.unavailable');
  }
}

export interface DictationListener {
  onListening(): void;
  onLevel(level: number): void;
  onText(text: string): void;
  onEnded(): void;
  onFailed(why: DictationFailure): void;
}

// Structural types matching HarmonyOS `@kit.CoreSpeechKit` speechRecognizer API.

export interface SpeechCreateParams {
  language: string;
  online: number;
  extraParams?: Record<string, Object>;
}

export interface SpeechAudioInfo {
  audioType: string;
  sampleRate: number;
  soundChannel: number;
  sampleBit: number;
}

export interface SpeechStartParams {
  sessionId: string;
  audioInfo: SpeechAudioInfo;
  extraParams?: Record<string, Object>;
}

export interface SpeechResult {
  sessionId?: string;
  result?: string;
  isFinal?: boolean;
  isLast?: boolean;
}

export interface SpeechListener {
  onStart(sessionId: string, eventMessage: string): void;
  onEvent(sessionId: string, eventCode: number, eventMessage: string): void;
  onResult(sessionId: string, result: SpeechResult): void;
  onComplete(sessionId: string, eventMessage: string): void;
  onError(sessionId: string, errorCode: number, errorMessage: string): void;
}

export interface SpeechLanguageQuery {
  sessionId: string;
  extraParams: Record<string, Object>;
}

export interface SpeechEngine {
  setListener(listener: SpeechListener): void;
  startListening(params: SpeechStartParams): void;
  writeAudio(sessionId: string, audio: Uint8Array): void;
  finish(sessionId: string): void;
  cancel(sessionId: string): void;
  shutdown(): void;
  listLanguages?(params: SpeechLanguageQuery): Promise<string[]>;
}

export interface SpeechRecognizerApi {
  createEngine(params: SpeechCreateParams): Promise<SpeechEngine>;
}

/** Injectable platform surface so tests can verify permission, audio capture, interruptions and ASR without hardware. */
export interface DictationBackend {
  loadRecognizer(): SpeechRecognizerApi | undefined;
  requestMicrophone(context: common.UIAbilityContext | undefined): Promise<boolean>;
  startCapture(
    onData: (bytes: Uint8Array) => void,
    onInterrupted: () => void
  ): Promise<CaptureHandle>;
}

export interface CaptureHandle {
  stop(): Promise<void>;
}

let cachedApi: SpeechRecognizerApi | undefined = undefined;
let probedApi: boolean = false;
let supportedLanguages: string[] = ['zh-CN'];

/** Loads HarmonyOS Core Speech Kit dynamically at runtime without requiring closed HMS SDK headers at build time. */
function loadSpeechRecognizer(): SpeechRecognizerApi | undefined {
  if (probedApi) {
    return cachedApi;
  }
  probedApi = true;
  try {
    const mod = loadNativeModule('@hms.ai.speechRecognizer') as SpeechRecognizerApi;
    if (mod !== undefined && mod !== null && typeof mod.createEngine === 'function') {
      cachedApi = mod;
    }
  } catch (e) {
    // The public OpenHarmony runtime and Previewer have no Core Speech Kit.
    hilog.info(DOMAIN, TAG, 'no system speech recognizer available on this runtime');
  }
  return cachedApi;
}

/** Whether the running system provides a native speech recognizer module (CoreSpeechKit). */
export function voiceAvailable(): boolean {
  return loadSpeechRecognizer() !== undefined && canIUse('SystemCapability.Multimedia.Audio.Core') &&
    canIUse('SystemCapability.Multimedia.Audio.Capturer');
}

function systemPreferredLanguages(): string[] {
  const out: string[] = [];
  try {
    const list = i18n.System.getPreferredLanguageList();
    for (let i = 0; i < list.length; i++) {
      if (list[i].length > 0 && !out.includes(list[i])) {
        out.push(list[i]);
      }
    }
  } catch (e) {
    // Fallback below
  }
  if (out.length === 0) {
    try {
      const lang = i18n.System.getSystemLanguage();
      if (lang.length > 0) out.push(lang);
    } catch (e) {
      out.push('zh-CN');
    }
  }
  return out;
}

/** Languages offered by the system speech recognizer that match the user's preferred languages. */
export function dictationLanguages(): string[] {
  const matched = matchLanguages(systemPreferredLanguages(), supportedLanguages);
  return matched.length > 0 ? matched : supportedLanguages.slice();
}

/** Spoken language: the user's saved choice if still supported, else the system's first match. */
export function activeVoiceLanguage(): string {
  const list = dictationLanguages();
  const saved = prefs.string(PrefKey.voiceLanguage, '');
  if (saved.length > 0 && list.includes(saved)) {
    return saved;
  }
  return list.length > 0 ? list[0] : 'zh-CN';
}

class AudioCaptureHandle implements CaptureHandle {
  private readonly capturer: audio.AudioCapturer;
  private readonly sessionManager: audio.AudioSessionManager | undefined;
  private readonly sessionActive: boolean;
  private readonly readCb: (buf: ArrayBuffer) => void;
  private readonly stateCb: (state: audio.AudioState) => void;
  private readonly onStopFlag: () => void;
  private stopped: boolean = false;

  constructor(
    capturer: audio.AudioCapturer,
    sessionManager: audio.AudioSessionManager | undefined,
    sessionActive: boolean,
    readCb: (buf: ArrayBuffer) => void,
    stateCb: (state: audio.AudioState) => void,
    onStopFlag: () => void
  ) {
    this.capturer = capturer;
    this.sessionManager = sessionManager;
    this.sessionActive = sessionActive;
    this.readCb = readCb;
    this.stateCb = stateCb;
    this.onStopFlag = onStopFlag;
  }

  async stop(): Promise<void> {
    if (this.stopped) return;
    this.stopped = true;
    this.onStopFlag();
    if (canIUse('SystemCapability.Multimedia.Audio.Capturer')) {
      try { this.capturer.off('readData', this.readCb); } catch (e) {}
      try { this.capturer.off('stateChange', this.stateCb); } catch (e) {}
    }
    if (canIUse('SystemCapability.Multimedia.Audio.Interrupt')) {
      try { this.capturer.off('audioInterrupt'); } catch (e) {}
    }
    if (canIUse('SystemCapability.Multimedia.Audio.Core') && canIUse('SystemCapability.Multimedia.Audio.Capturer')) {
      try { await this.capturer.stop(); } catch (e) {}
      try { await this.capturer.release(); } catch (e) {}
      if (this.sessionActive && this.sessionManager !== undefined) {
        try { await this.sessionManager.deactivateAudioSession(); } catch (e) {}
      }
    }
  }
}

class RunSpeechListener implements SpeechListener {
  private readonly handleResult: (sid: string, res: SpeechResult) => void;
  private readonly handleComplete: (sid: string) => void;
  private readonly handleError: (sid: string, code: number, message: string) => void;

  constructor(
    handleResult: (sid: string, res: SpeechResult) => void,
    handleComplete: (sid: string) => void,
    handleError: (sid: string, code: number, message: string) => void
  ) {
    this.handleResult = handleResult;
    this.handleComplete = handleComplete;
    this.handleError = handleError;
  }

  onStart(_sessionId: string, _eventMessage: string): void {}
  onEvent(_sessionId: string, _eventCode: number, _eventMessage: string): void {}
  onResult(sessionId: string, result: SpeechResult): void {
    this.handleResult(sessionId, result);
  }
  onComplete(sessionId: string, _eventMessage: string): void {
    this.handleComplete(sessionId);
  }
  onError(sessionId: string, errorCode: number, errorMessage: string): void {
    this.handleError(sessionId, errorCode, errorMessage);
  }
}

class HarmonyDictationBackend implements DictationBackend {
  loadRecognizer(): SpeechRecognizerApi | undefined {
    return loadSpeechRecognizer();
  }

  async requestMicrophone(context: common.UIAbilityContext | undefined): Promise<boolean> {
    if (context === undefined) {
      return false;
    }
    try {
      const at = abilityAccessCtrl.createAtManager();
      const res = await at.requestPermissionsFromUser(context, [MICROPHONE]);
      return res.authResults.length > 0 && res.authResults[0] === 0;
    } catch (e) {
      hilog.warn(DOMAIN, TAG, 'microphone permission request failed: %{public}s', `${e}`);
      return false;
    }
  }

  async startCapture(
    onData: (bytes: Uint8Array) => void,
    onInterrupted: () => void
  ): Promise<CaptureHandle> {
    if (canIUse('SystemCapability.Multimedia.Audio.Core') && canIUse('SystemCapability.Multimedia.Audio.Capturer')) {
      const streamInfo: audio.AudioStreamInfo = {
        samplingRate: audio.AudioSamplingRate.SAMPLE_RATE_16000,
        channels: audio.AudioChannel.CHANNEL_1,
        sampleFormat: audio.AudioSampleFormat.SAMPLE_FORMAT_S16LE,
        encodingType: audio.AudioEncodingType.ENCODING_TYPE_RAW
      };

      let capturer: audio.AudioCapturer | undefined = undefined;
      try {
        const options: audio.AudioCapturerOptions = {
          streamInfo: streamInfo,
          capturerInfo: { source: audio.SourceType.SOURCE_TYPE_VOICE_RECOGNITION, capturerFlags: 0 }
        };
        capturer = await audio.createAudioCapturer(options);
      } catch (firstErr) {
        const fallbackOptions: audio.AudioCapturerOptions = {
          streamInfo: streamInfo,
          capturerInfo: { source: audio.SourceType.SOURCE_TYPE_MIC, capturerFlags: 0 }
        };
        capturer = await audio.createAudioCapturer(fallbackOptions);
      }

      // Only take audio focus after capture creation succeeds, including the fallback microphone.
      let sessionActive = false;
      let sessionManager: audio.AudioSessionManager | undefined = undefined;
      try {
        sessionManager = audio.getAudioManager().getSessionManager();
        await sessionManager.activateAudioSession({ concurrencyMode: audio.AudioConcurrencyMode.CONCURRENCY_DUCK_OTHERS });
        sessionActive = true;
      } catch (e) {
        // Optional on systems/emulators without AudioSessionManager
      }

      let stopped = false;
      const readCb = (buf: ArrayBuffer): void => {
        if (stopped || buf.byteLength === 0) return;
        onData(new Uint8Array(buf));
      };
      const interruptCb = (event: audio.InterruptEvent): void => {
        if (stopped) return;
        if (canIUse('SystemCapability.Multimedia.Audio.Renderer')) {
          if (event.hintType === audio.InterruptHint.INTERRUPT_HINT_PAUSE ||
            event.hintType === audio.InterruptHint.INTERRUPT_HINT_STOP) {
            onInterrupted();
          }
        } else if (event.hintType === 2 || event.hintType === 3) {
          onInterrupted();
        }
      };
      const stateCb = (state: audio.AudioState): void => {
        if (stopped) return;
        if (canIUse('SystemCapability.Multimedia.Audio.Core') &&
          (state === audio.AudioState.STATE_PAUSED || state === audio.AudioState.STATE_STOPPED)) {
          onInterrupted();
        }
      };

      try {
        capturer.on('readData', readCb);
        if (canIUse('SystemCapability.Multimedia.Audio.Interrupt')) {
          capturer.on('audioInterrupt', interruptCb);
        }
        capturer.on('stateChange', stateCb);
        await capturer.start();
      } catch (startErr) {
        stopped = true;
        try { capturer.off('readData', readCb); } catch (e) {}
        if (canIUse('SystemCapability.Multimedia.Audio.Interrupt')) {
          try { capturer.off('audioInterrupt'); } catch (e) {}
        }
        try { capturer.off('stateChange', stateCb); } catch (e) {}
        try { await capturer.release(); } catch (e) {}
        if (sessionActive && sessionManager !== undefined) {
          try { await sessionManager.deactivateAudioSession(); } catch (e) {}
        }
        throw startErr as Error;
      }

      return new AudioCaptureHandle(capturer, sessionManager, sessionActive, readCb, stateCb, (): void => {
        stopped = true;
      });
    }
    throw new Error('audio capture unsupported');
  }
}

const defaultBackend: DictationBackend = new HarmonyDictationBackend();

function businessCode(err: Object | undefined): number {
  if (err === undefined || err === null) return 0;
  const b = err as BusinessError;
  return typeof b.code === 'number' ? b.code : 0;
}

export class Dictation {
  private readonly backend: DictationBackend;
  private readonly models: OfflineModels;
  /** The offline model's side of the run, in place of `engine` and `activeSession` */
  private take: VoiceTake | undefined = undefined;
  private listener: DictationListener | undefined = undefined;
  /** Monotonic run id: any async completion or callback from an earlier run is discarded. */
  private run: number = 0;
  private activeSession: string = '';
  private said: DictationText = new DictationText();
  private chunker: PcmChunker = new PcmChunker(PCM_CHUNK_BYTES);
  private engine: SpeechEngine | undefined = undefined;
  private engineLang: string = '';
  private engineLong: boolean = false;
  private capture: CaptureHandle | undefined = undefined;
  private lastWordsTimer: number = -1;
  private stopping: boolean = false;

  constructor(backend?: DictationBackend, models?: OfflineModels) {
    this.backend = backend ?? defaultBackend;
    this.models = models ?? offlineModels;
  }

  setListener(listener: DictationListener): void {
    this.listener = listener;
  }

  start(words: string[], context?: common.UIAbilityContext): void {
    this.cancel();
    this.said.reset();
    this.chunker.reset();
    this.stopping = false;
    const mine = this.run;
    this.begin(mine, words, context).catch(() => {
      if (mine === this.run) {
        this.fail(DictationFailure.Unavailable);
      }
    });
  }

  /** Stops the microphone immediately; waits briefly for final ASR words, then emits `onEnded`. */
  stop(): void {
    if (this.stopping) return;
    if (this.take !== undefined) {
      this.stopping = true;
      this.stopCapture();
      this.take.stop();
      this.endAfter(LAST_WORDS_OFFLINE_MS);
      return;
    }
    if (this.capture === undefined && this.activeSession.length === 0) {
      this.end();
      return;
    }
    this.stopping = true;
    const sid = this.activeSession;
    const engine = this.engine;
    this.stopCapture();
    const tail = this.chunker.flushPadded();
    if (tail !== undefined && engine !== undefined && sid.length > 0) {
      try {
        engine.writeAudio(sid, tail);
      } catch (e) {
        // Engine may already have ended
      }
    }
    if (engine !== undefined && sid.length > 0) {
      try {
        engine.finish(sid);
      } catch (e) {
        this.end();
        return;
      }
    } else {
      this.end();
      return;
    }
    this.endAfter(LAST_WORDS_MS);
  }

  private endAfter(ms: number): void {
    const mine = this.run;
    clearTimeout(this.lastWordsTimer);
    this.lastWordsTimer = setTimeout(() => {
      if (mine === this.run) {
        this.end();
      }
    }, ms);
  }

  cancel(): void {
    this.run++;
    this.stopping = false;
    clearTimeout(this.lastWordsTimer);
    this.lastWordsTimer = -1;
    const sid = this.activeSession;
    this.activeSession = '';
    this.chunker.reset();
    this.stopCapture();
    this.take?.cancel();
    this.take = undefined;
    if (this.engine !== undefined && sid.length > 0) {
      try {
        this.engine.cancel(sid);
      } catch (e) {
        // Ignore cancel errors when engine is idle
      }
    }
  }

  /** Releases the cached recognizer engine (e.g. on page teardown). */
  dispose(): void {
    this.cancel();
    this.resetEngine();
  }

  private async begin(mine: number, words: string[], context?: common.UIAbilityContext): Promise<void> {
    if (this.models.engine === VoiceEngine.Local) {
      await this.beginOffline(mine, words, context);
      return;
    }
    const api = this.backend.loadRecognizer();
    if (api === undefined) {
      if (mine === this.run) this.fail(DictationFailure.Unavailable);
      return;
    }
    const granted = await this.backend.requestMicrophone(context);
    if (mine !== this.run) return;
    if (!granted) {
      this.fail(DictationFailure.Microphone);
      return;
    }
    const lang = activeVoiceLanguage();
    const engine = await this.ensureEngine(api, lang, mine);
    if (mine !== this.run) return;
    if (engine === undefined) {
      this.fail(DictationFailure.Unavailable);
      return;
    }

    const sessionId = `acpira_${mine}_${Date.now()}`;
    this.activeSession = sessionId;

    const speechListener: SpeechListener = new RunSpeechListener(
      (sid: string, res: SpeechResult): void => {
        if (mine !== this.run || sid !== this.activeSession) return;
        const text = res.result ?? '';
        this.said.update(text, res.isFinal === true, res.isLast === true);
        if (this.said.text.length > 0) {
          this.listener?.onText(this.said.text);
        }
        if (res.isLast === true) {
          this.end();
        }
      },
      (sid: string): void => {
        if (mine !== this.run || sid !== this.activeSession) return;
        this.end();
      },
      (sid: string, errorCode: number, errorMessage: string): void => {
        if (mine !== this.run || (sid.length > 0 && sid !== this.activeSession)) return;
        hilog.warn(DOMAIN, TAG, 'speech error %{public}d: %{public}s', errorCode, errorMessage);
        if (errorCode === ERR_AUDIO_TOO_LONG) {
          // Maximum audio duration reached: preserve words as draft rather than failing
          this.end();
          return;
        }
        if (errorCode === ERR_NOT_INITIALIZED || errorCode === ERR_DESTROYING || errorCode === ERR_INTERNAL) {
          this.resetEngine();
        }
        if (errorCode === ERR_PERMISSION || errorCode === ERR_MICROPHONE) {
          this.fail(DictationFailure.Microphone);
        } else {
          this.fail(DictationFailure.Unavailable);
        }
      }
    );
    engine.setListener(speechListener);

    const lexicon = normalizeVoiceLexicon(words);
    const buildStartParams = (withLexicon: boolean): SpeechStartParams => {
      const extra: Record<string, Object> = this.engineLong
        ? { 'recognitionMode': 1, 'maxAudioDuration': 300000 }
        : { 'recognitionMode': 1, 'vadBegin': 10000, 'vadEnd': 10000, 'maxAudioDuration': 60000 };
      if (withLexicon && lexicon.length > 0) {
        extra['sessionGeneralLexicon'] = lexicon;
      }
      return {
        sessionId: sessionId,
        audioInfo: {
          audioType: 'pcm',
          sampleRate: 16000,
          soundChannel: 1,
          sampleBit: 16
        },
        extraParams: extra
      };
    };
    try {
      engine.startListening(buildStartParams(true));
    } catch (e) {
      if (lexicon.length > 0 && businessCode(e as Object) === 401) {
        // Retry once without sessionGeneralLexicon for older CoreSpeechKit builds that reject the field.
        try {
          engine.startListening(buildStartParams(false));
        } catch (retryErr) {
          hilog.warn(DOMAIN, TAG, 'startListening failed: %{public}s', `${retryErr}`);
          this.resetEngine();
          this.fail(DictationFailure.Unavailable);
          return;
        }
      } else {
        hilog.warn(DOMAIN, TAG, 'startListening failed: %{public}s', `${e}`);
        this.resetEngine();
        this.fail(DictationFailure.Unavailable);
        return;
      }
    }

    await this.record(mine, (bytes: Uint8Array) => {
      const chunks = this.chunker.push(bytes);
      for (let i = 0; i < chunks.length; i++) {
        try {
          engine.writeAudio(sessionId, chunks[i]);
        } catch (e) {
          // A synchronous failure need not be followed by onError. Release the microphone now.
          if (mine === this.run) this.fail(DictationFailure.Unavailable);
          return;
        }
      }
    });
  }

  private async beginOffline(mine: number, words: string[], context?: common.UIAbilityContext): Promise<void> {
    const granted = await this.backend.requestMicrophone(context);
    if (mine !== this.run) return;
    if (!granted) {
      this.fail(DictationFailure.Microphone);
      return;
    }
    const terms = Array.from(new Set(words.map((w: string) => w.trim()).filter((w: string) => w.length > 0)));
    const take = this.models.listen(SAMPLE_RATE, terms.slice(0, OFFLINE_WORDS));
    if (take === undefined) {
      this.fail(DictationFailure.Unavailable);
      return;
    }
    this.take = take;
    this.follow(mine, take);
    await this.record(mine, (bytes: Uint8Array) => take.push(bytes));
  }

  private async follow(mine: number, take: VoiceTake): Promise<void> {
    while (true) {
      let kind = 'failed';
      let text = '';
      try {
        const heard = await take.next();
        // null: over without a word about it, the recognizer broke down
        if (heard !== null) {
          kind = heard.kind;
          text = heard.text;
        }
      } catch (e) {
        text = `${e}`;
      }
      if (mine !== this.run) return;
      if (kind === 'text') {
        if (text.length > 0) this.listener?.onText(text);
      } else if (kind === 'done') {
        this.end();
        return;
      } else {
        hilog.warn(DOMAIN, TAG, 'offline take: %{public}s', text);
        this.fail(DictationFailure.Unavailable);
        return;
      }
    }
  }

  /** The microphone on, its audio going to `write`; the run listens from then on. */
  private async record(mine: number, write: (bytes: Uint8Array) => void): Promise<void> {
    try {
      const handle = await this.backend.startCapture(
        (bytes: Uint8Array) => {
          if (mine !== this.run || this.stopping) return;
          this.listener?.onLevel(pcm16Loudness(bytes));
          write(bytes);
        },
        () => {
          if (mine === this.run && !this.stopping) {
            // Audio focus lost (call, alarm, another recorder): stop cleanly and keep words in draft
            this.stop();
          }
        }
      );
      if (mine !== this.run || this.stopping) {
        handle.stop().catch(() => {});
        return;
      }
      this.capture = handle;
      this.listener?.onListening();
    } catch (e) {
      if (mine !== this.run || this.stopping) return;
      hilog.warn(DOMAIN, TAG, 'audio capture failed: %{public}s', `${e}`);
      const code = businessCode(e as Object);
      this.fail(code === ERR_PERMISSION ? DictationFailure.Microphone : DictationFailure.NoDevice);
    }
  }

  private async ensureEngine(api: SpeechRecognizerApi, lang: string, mine: number): Promise<SpeechEngine | undefined> {
    if (this.engine !== undefined && this.engineLang === lang) {
      return this.engine;
    }
    this.resetEngine();
    // Core Speech Kit supports offline recognition only (online = 1).
    const modes: string[] = ['long', 'short'];
    for (let i = 0; i < modes.length && mine === this.run; i++) {
      const mode = modes[i];
      const params: SpeechCreateParams = {
        language: lang,
        online: 1,
        extraParams: { 'locate': 'CN', 'recognizerMode': mode }
      };
      try {
        const engine = await api.createEngine(params);
        if (mine !== this.run) {
          if (engine !== this.engine) engine.shutdown();
          return undefined;
        }
        this.engine = engine;
        this.engineLang = lang;
        this.engineLong = mode === 'long';
        this.refreshLanguages(engine);
        return engine;
      } catch (e) {
        const code = businessCode(e as Object);
        hilog.debug(DOMAIN, TAG, 'createEngine(%{public}s) failed %{public}d', mode, code);
      }
    }
    return undefined;
  }

  private refreshLanguages(engine: SpeechEngine): void {
    if (engine.listLanguages === undefined) return;
    try {
      engine.listLanguages({ sessionId: `lang_${Date.now()}`, extraParams: { 'online': 1 } }).then((langs: string[]) => {
        if (langs.length > 0) {
          supportedLanguages = langs.slice();
        }
      }).catch(() => {});
    } catch (e) {
      // Keep default language list
    }
  }

  private stopCapture(): void {
    const cap = this.capture;
    this.capture = undefined;
    if (cap !== undefined) {
      cap.stop().catch(() => {});
    }
  }

  private resetEngine(): void {
    const eng = this.engine;
    this.engine = undefined;
    this.engineLang = '';
    this.engineLong = false;
    if (eng !== undefined) {
      try {
        eng.shutdown();
      } catch (e) {
        // Ignore teardown error
      }
    }
  }

  private end(): void {
    this.cancel();
    this.listener?.onEnded();
  }

  private fail(why: DictationFailure): void {
    this.cancel();
    this.listener?.onFailed(why);
  }
}
