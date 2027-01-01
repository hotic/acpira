import { common } from '@kit.AbilityKit';
import { VoiceMetrics } from '../design/Tokens';
import { followVoiceWords, VoiceWord } from '../logic/VoiceLogic';
import { Dictation, DictationBackend, DictationFailure, DictationListener } from './Dictation';

// A message spoken into the composer (apps/ios Chat/VoiceDraft.swift): from tapping the waveform until its words are
// sent, moved into the field for editing, or cancelled. Scoped to one session so switching chats never leaks text.

export enum VoicePhase {
  Off = 'off',
  Starting = 'starting',
  Listening = 'listening',
  Ending = 'ending',
  Dropping = 'dropping'
}

export enum VoiceEnd {
  Send = 'send',
  Edit = 'edit'
}

export interface VoiceTaken {
  id: number;
  scope: string;
  text: string;
  end: VoiceEnd;
}

export interface VoiceSample {
  at: number;
  level: number;
}

const KEPT_SAMPLES = 2000;

class DraftDictationListener implements DictationListener {
  private readonly draft: VoiceDraft;

  constructor(draft: VoiceDraft) {
    this.draft = draft;
  }

  onListening(): void {
    this.draft.hearListening();
  }

  onLevel(level: number): void {
    this.draft.hearLevel(level);
  }

  onText(text: string): void {
    this.draft.hearText(text);
  }

  onEnded(): void {
    this.draft.hearEnded();
  }

  onFailed(why: DictationFailure): void {
    this.draft.hearFailed(why);
  }
}

@ObservedV2
export class VoiceDraft {
  @Trace phase: VoicePhase = VoicePhase.Off;
  @Trace said: string = '';
  @Trace words: VoiceWord[] = [];
  /** Bubble expansion progress (0..1). */
  @Trace out: number = 0;
  @Trace taken: VoiceTaken | undefined = undefined;
  @Trace failure: DictationFailure | undefined = undefined;
  /** Bumped on every failure so repeated identical failures (e.g. denied mic) still surface a toast. */
  @Trace failureSeq: number = 0;
  /** Epoch ms when listening began and ended (0 when unset). */
  @Trace started: number = 0;
  @Trace ended: number = 0;

  /** High-frequency loudness history read directly by LiveWave Canvas so audio frames never trigger UI rebuilds. */
  samples: VoiceSample[] = [];
  motion: boolean = true;

  private readonly dictation: Dictation;
  private end: VoiceEnd = VoiceEnd.Edit;
  private scope: string = '';
  private wordSeq: number = 0;
  private takenSeq: number = 0;
  private dropTimer: number = -1;

  constructor(backend?: DictationBackend) {
    this.dictation = new Dictation(backend);
    this.dictation.setListener(new DraftDictationListener(this));
  }

  get on(): boolean {
    return this.phase === VoicePhase.Starting || this.phase === VoicePhase.Listening || this.phase === VoicePhase.Ending;
  }

  seconds(now: number): number {
    if (this.started <= 0) return 0;
    const stopAt = this.ended > 0 ? this.ended : now;
    return Math.max(0, (stopAt - this.started) / 1000);
  }

  /** `silent`: events arrive externally (unit tests or Previewer demo). */
  start(scope: string, words: string[], context?: common.UIAbilityContext, silent: boolean = false): void {
    clearTimeout(this.dropTimer);
    this.dropTimer = -1;
    this.scope = scope;
    this.end = VoiceEnd.Edit;
    this.said = '';
    this.words = [];
    this.samples = [];
    this.started = 0;
    this.ended = 0;
    this.out = 0;
    this.failure = undefined;
    this.phase = VoicePhase.Starting;
    if (!silent) {
      this.dictation.start(words, context);
    }
  }

  /** Stops the microphone; final recognized words arrive via `taken`. */
  finish(end: VoiceEnd, silent: boolean = false): void {
    if (this.phase !== VoicePhase.Starting && this.phase !== VoicePhase.Listening) {
      return;
    }
    this.end = end;
    this.ended = Date.now();
    this.phase = VoicePhase.Ending;
    if (silent) {
      this.settle();
    } else {
      this.dictation.stop();
    }
  }

  /** Cancels the current dictation immediately and discards its words. */
  drop(immediate: boolean = false): void {
    if (!this.on && !(immediate && this.phase === VoicePhase.Dropping)) {
      return;
    }
    this.dictation.cancel();
    clearTimeout(this.dropTimer);
    this.dropTimer = -1;
    this.out = 0;
    if (immediate || !this.motion || this.said.length === 0) {
      this.phase = VoicePhase.Off;
      this.said = '';
      this.words = [];
      return;
    }
    this.phase = VoicePhase.Dropping;
    this.dropTimer = setTimeout(() => {
      if (this.phase === VoicePhase.Dropping) {
        this.phase = VoicePhase.Off;
        this.said = '';
        this.words = [];
      }
    }, VoiceMetrics.homeMs);
  }

  dispose(): void {
    clearTimeout(this.dropTimer);
    this.dropTimer = -1;
    this.dictation.dispose();
    this.phase = VoicePhase.Off;
    this.said = '';
    this.words = [];
    this.out = 0;
  }

  hearListening(): void {
    if (this.phase !== VoicePhase.Starting && this.phase !== VoicePhase.Listening) return;
    if (this.started <= 0) {
      this.started = Date.now();
    }
    if (this.phase === VoicePhase.Starting) {
      this.phase = VoicePhase.Listening;
    }
  }

  hearLevel(level: number): void {
    if (this.phase !== VoicePhase.Listening) return;
    const clamped = Math.min(1, Math.max(0, level));
    this.samples.push({ at: Date.now(), level: clamped });
    if (this.samples.length > KEPT_SAMPLES) {
      this.samples.splice(0, KEPT_SAMPLES / 2);
    }
  }

  hearText(text: string): void {
    if (this.phase !== VoicePhase.Listening && this.phase !== VoicePhase.Ending) return;
    const first = this.said.length === 0;
    if (text !== this.said) {
      this.said = text;
      this.words = followVoiceWords(this.words, text, (): number => ++this.wordSeq);
    }
    if (first && this.said.length > 0) {
      this.out = 1;
    }
  }

  hearEnded(): void {
    if (!this.on) return;
    // An unasked end (interruption, silence timeout, max duration) keeps the words in the field instead of sending.
    if (this.phase !== VoicePhase.Ending) {
      this.end = VoiceEnd.Edit;
    }
    this.settle();
  }

  hearFailed(why: DictationFailure): void {
    if (!this.on) return;
    this.failure = why;
    this.failureSeq++;
    this.end = VoiceEnd.Edit;
    this.settle();
  }

  /** Populates a deterministic listening snapshot for Previewer screenshots (no microphone or timers). */
  seedDemo(scope: string, text: string): void {
    const now = Date.now();
    this.start(scope, [], undefined, true);
    this.started = now - 6400;
    this.ended = now;
    this.phase = VoicePhase.Listening;
    const samples: VoiceSample[] = [];
    for (let k = 0; k < 128; k++) {
      const level = 0.12 + 0.8 * Math.abs(Math.sin(k * 0.62) * (0.55 + 0.45 * Math.sin(k * 0.17 + 1)));
      samples.push({ at: this.started + k * 50, level: level });
    }
    this.samples = samples;
    this.hearText(text);
  }

  private settle(): void {
    if (!this.on) return;
    const text = this.said.trim();
    if (text.length === 0) {
      this.drop();
      return;
    }
    this.taken = { id: ++this.takenSeq, scope: this.scope, text: text, end: this.end };
    this.phase = VoicePhase.Off;
    this.out = 0;
    this.said = '';
    this.words = [];
  }
}
