import { useSyncExternalStore } from 'react';
import type { VoiceDevice, VoiceFailure, VoiceMsg, VoiceOp, VoicePack } from '@acpira/shared/protocol';
import { DEFAULT_SETTINGS, VOICE_LANGUAGE_AUTO, type SettingsView, type VoiceEngine } from '@acpira/shared/settings';
import { resolveLocale } from '@acpira/shared/i18n/core';
import { vscodeApi } from './vscodeApi';

// Speech to text. The shell listens and recognizes (docs/dev/voice.md); this page holds what it reported and hands the
// words of the one dictation there can be to whoever started it. Kept outside React: every composer and the settings
// page read it, and a pack's download goes on while neither is shown

const shell = () => (typeof window === 'undefined' ? undefined : window.__acpira?.voice);
// Whether the shell can hear a microphone at all: not in a remote IDE window, whose extension runs on the other machine
export const canDictate = () => shell() !== undefined;
// The system's own recognizer, offered beside the offline model (macOS desktop app)
export const hasSystemSpeech = () => !!shell()?.system;

type Prefs = Pick<SettingsView, 'voiceInput' | 'voiceEngine' | 'voiceDevice' | 'voiceLanguage' | 'voiceWords' | 'voiceAutoWords' | 'voicePack' | 'locale'>;

export interface VoiceState {
  // Unknown until the shell answered `info`
  packs?: VoicePack[];
  devices: VoiceDevice[];
  // What the system's recognizer takes, the user's own languages first. Unknown like the packs
  system?: string[];
  prefs: Prefs;
  // Names of the agents switched on, for the recognizer's word list
  agents: string[];
}

// An engine older than this page sends none of them
const pickPrefs = (s: Partial<Prefs>): Prefs => ({
  voiceInput: s.voiceInput ?? DEFAULT_SETTINGS.voiceInput,
  voiceEngine: s.voiceEngine ?? DEFAULT_SETTINGS.voiceEngine,
  voiceDevice: s.voiceDevice ?? DEFAULT_SETTINGS.voiceDevice,
  voiceLanguage: s.voiceLanguage ?? DEFAULT_SETTINGS.voiceLanguage,
  voiceWords: s.voiceWords ?? DEFAULT_SETTINGS.voiceWords,
  voiceAutoWords: s.voiceAutoWords ?? DEFAULT_SETTINGS.voiceAutoWords,
  voicePack: s.voicePack ?? true,
  locale: s.locale ?? DEFAULT_SETTINGS.locale,
});

let state: VoiceState = { devices: [], prefs: pickPrefs(DEFAULT_SETTINGS), agents: [] };
const listeners = new Set<() => void>();
const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l); }; };
const update = (next: Partial<VoiceState>) => { state = { ...state, ...next }; for (const l of listeners) l(); };

export const voiceState = () => state;
export const useVoice = () => useSyncExternalStore(subscribe, voiceState);
// A language pack is on disk: as the shell told, or the engine while the shell was not asked
const havePack = (v: VoiceState) => v.packs?.some(p => p.installed) ?? !!v.prefs.voicePack;
// Whether there is anything to recognize speech with. Where the system brings nothing, a pack comes first, and the voice
// settings are the one place to get it: until then voice input is off everywhere else
export const canRecognize = (v: VoiceState) => hasSystemSpeech() || havePack(v);
// Whether voice input shows anywhere but on its own settings row: the shell can hear, and the user has not switched it off
export const voiceOn = () => canDictate() && state.prefs.voiceInput && canRecognize(state);
export const useVoiceOn = () => useSyncExternalStore(subscribe, voiceOn);

export function setVoicePrefs(settings: Partial<Prefs>) {
  const prefs = pickPrefs(settings);
  if (JSON.stringify(prefs) !== JSON.stringify(state.prefs)) update({ prefs });
}

export function setVoiceAgents(agents: string[]) {
  if (agents.join('\n') !== state.agents.join('\n')) update({ agents });
}

export const postVoice = (op: VoiceOp) => vscodeApi().postMessage(op);
export const askVoiceInfo = () => postVoice({ type: 'voice', op: 'info' });

// The engine a dictation uses: the picked one, the system's in place of the offline one while that has no pack
export const voiceEngine = (v: VoiceState): VoiceEngine => (hasSystemSpeech() && (v.prefs.voiceEngine === 'system' || !havePack(v)) ? 'system' : 'local');

const code = (lang: string) => lang.split('-')[0]!;

// A pack's language that fits the user best: the one in use, the interface's, or its first
function packLanguage(v: VoiceState, pack: VoicePack): string {
  return [code(v.prefs.voiceLanguage), code(v.prefs.locale)].find(l => pack.langs.includes(l)) ?? pack.langs[0]!;
}

// The language a dictation takes: the picked one, or the interface's. The offline engine knows codes, the system full tags.
// Offline the choice is between the packs on disk: with the wanted one gone or never downloaded, another that is there serves
export function voiceLanguage(v: VoiceState, engine = voiceEngine(v)): string {
  const want = v.prefs.voiceLanguage === VOICE_LANGUAGE_AUTO ? v.prefs.locale : v.prefs.voiceLanguage;
  if (engine === 'system') return v.system?.find(l => l === want) ?? v.system?.find(l => code(l) === code(want)) ?? v.system?.[0] ?? want;
  const pack = packFor(v, code(want));
  const there = pack?.installed ? undefined : v.packs?.find(p => p.installed);
  if (there) return packLanguage(v, there);
  return pack || !v.packs ? code(want) : 'en';
}

// Chinese is written as the interface is; with an interface in another language, as the user's system has it
function simplifiedChinese(v: VoiceState): boolean {
  const own = code(v.prefs.locale) === 'zh' ? v.prefs.locale : navigator.languages?.find(l => code(l) === 'zh');
  return resolveLocale('auto', own) !== 'zh-TW';
}

// Whether the shell told what this engine can take
export const voiceKnown = (v: VoiceState, engine = voiceEngine(v)) => (engine === 'system' ? v.system : v.packs) !== undefined;

export const packFor = (v: VoiceState, lang: string) => v.packs?.find(p => p.langs.includes(lang));

// One microphone, so one dictation in the page: a new one takes the words away from the one before
type Heard = Extract<VoiceMsg, { id: number }>;
let seq = 0;
let sink: { id: number; on: (m: Heard) => void } | undefined;

export interface Listening { stop: () => void; cancel: () => void }

export function listen(take: { engine: VoiceEngine; lang: string; words: string[] }, on: (m: Heard) => void): Listening {
  sink?.on({ type: 'voice', state: 'done', id: sink.id });
  const id = ++seq;
  sink = { id, on };
  const { voiceDevice } = state.prefs;
  postVoice({ type: 'voice', op: 'start', id, ...take, ...(take.engine === 'local' && take.lang === 'zh' && simplifiedChinese(state) && { script: 'hans' as const }), ...(voiceDevice && { device: voiceDevice }) });
  return {
    stop: () => { if (sink?.id === id) postVoice({ type: 'voice', op: 'stop', id }); },
    cancel: () => {
      if (sink?.id !== id) return;
      sink = undefined;
      postVoice({ type: 'voice', op: 'cancel', id });
    },
  };
}

export function receiveVoice(m: VoiceMsg) {
  switch (m.state) {
    case 'info': update({ packs: m.packs, devices: m.devices }); break;
    case 'packs': update({ packs: m.packs }); break;
    case 'system': update({ system: m.langs }); break;
    // Whatever ran in the listening process ended with it; the next message starts another one
    case 'gone': {
      if (state.packs?.some(p => p.progress !== undefined)) update({ packs: state.packs.map(({ progress: _progress, ...p }) => p) });
      if (sink) deliver({ type: 'voice', state: 'failed', id: sink.id, reason: 'unavailable' });
      for (const l of goneListeners) l();
      break;
    }
    default: deliver(m);
  }
}

function deliver(m: Heard) {
  if (sink?.id !== m.id) return;
  const { on } = sink;
  if (m.state === 'done' || m.state === 'failed') sink = undefined;
  on(m);
}

const goneListeners = new Set<() => void>();
export const onVoiceGone = (l: () => void) => { goneListeners.add(l); return () => { goneListeners.delete(l); }; };

export type { VoiceFailure, VoicePack };
