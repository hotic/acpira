import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { flushSync } from 'react-dom';
import type { VoiceEngine } from '@acpira/shared/settings';
import type { VoiceFailure } from '@acpira/shared/protocol';
import type { MsgKey } from '@acpira/shared/i18n/core';
import { t } from '../i18n';
import { vscodeApi } from '../vscodeApi';
import { askVoiceInfo, listen, onVoiceGone, packFor, setVoicePrefs, useVoice, useVoiceOn, voiceEngine, voiceKnown, voiceLanguage, voiceState, type Listening } from '../voice';
import { still } from '../ui/Fold';
import { changedTail, leadIn, stillThere, type Spoken } from './voiceText';

// Dictation into a prompt field: the words arrive as they are spoken, each message with everything said so far, and are
// typed into the field where the caret was

const FAILED: Record<Exclude<VoiceFailure, 'model'>, MsgKey> = {
  microphone: 'voice.failed.microphone',
  noDevice: 'voice.failed.noDevice',
  noRecorder: 'voice.failed.noRecorder',
  unavailable: 'voice.failed.unavailable',
  speech: 'voice.failed.speech',
  off: 'voice.failed.off',
};

const LINE_ANIM_ID = 'voice-line';

// The last words are recognized in a fraction of a second; past this the listening process hangs
const STOP_WITHIN_MS = 5000;

export type DictationState = 'idle' | 'starting' | 'listening' | 'ending';

// One take's loudness, a value per 50 ms since `from`, which the wave reads on its own clock
export interface Take { from?: number; levels: number[] }

export function useDictation({ field, resetKey, words, write, onNotice }: {
  field: RefObject<HTMLTextAreaElement | null>;
  // Another session took over the field: what is still being said was meant for the one before
  resetKey?: string;
  // The recognizer's word list, gathered as a dictation starts
  words: () => string[];
  // The whole text, for a field that takes no typed input
  write: (value: string) => void;
  onNotice: (text: string) => void;
}) {
  const voice = useVoice();
  const on = useVoiceOn();
  const [state, setState] = useState<DictationState>('idle');
  const [spoken, setSpoken] = useState<Spoken>();
  const [take, setTake] = useState<Take>({ levels: [] });
  // A line more raises the field instead of jumping it, and at its tallest the newest line stays in sight: nobody types here
  const tall = useRef<number>(undefined);
  useLayoutEffect(() => {
    const el = field.current;
    if (!el || !spoken) { tall.current = undefined; return; }
    for (const a of el.getAnimations?.() ?? []) if (a.id === LINE_ANIM_ID) a.cancel();
    const from = tall.current, to = el.offsetHeight;
    tall.current = to;
    // At its full height first, or the scroll would push the first line out for as long as the field grows
    if (spoken.at + spoken.text.length === el.value.length) el.scrollTop = el.scrollHeight;
    if (from && to > from && !still(el)) el.animate([{ height: `${from}px` }, { height: `${to}px` }], { id: LINE_ANIM_ID, duration: 180, easing: 'cubic-bezier(.2, 0, 0, 1)' });
  }, [field, spoken]);
  // The language's pack is not on disk: the microphone's popover asks to download it
  const [asking, setAsking] = useState(false);
  // Started before the shell told which packs there are
  const waiting = useRef<VoiceEngine>(undefined);
  const own = useRef<{ listening: Listening; spoken: Spoken; before: Spoken; hung?: ReturnType<typeof setTimeout>; then?: () => void }>(undefined);
  const latest = useRef({ words, write, onNotice });
  latest.current = { words, write, onNotice };

  const settle = useCallback(() => {
    clearTimeout(own.current?.hung);
    own.current = undefined;
    setSpoken(undefined);
    setState('idle');
  }, []);

  const drop = useCallback(() => {
    own.current?.listening.cancel();
    if (own.current) settle();
  }, [settle]);
  // Switched off in the middle of a take, it leaves the words heard so far
  useEffect(() => () => { waiting.current = undefined; setAsking(false); drop(); }, [drop, resetKey, on]);

  // Replaces the words of this dictation in the field; false when they are no longer there
  const type = useCallback((next: Spoken): boolean => {
    const el = field.current;
    const cur = own.current;
    if (!el || !cur || el.disabled || !stillThere(el.value, cur.spoken)) return false;
    const { at, text: from } = cur.spoken;
    const { keep, text } = changedTail(from, next.text);
    if (keep < from.length || text) {
      const value = el.value.slice(0, at + keep) + text + el.value.slice(at + from.length);
      // Typed input keeps the field's undo, but only reaches a focused field that is not read-only
      const locked = el.readOnly;
      el.readOnly = false;
      let typed = false;
      if (document.activeElement === el) {
        el.setSelectionRange(at + keep, at + from.length);
        typed = text ? document.execCommand('insertText', false, text) : document.execCommand('delete');
      }
      el.readOnly = locked;
      if (!typed) latest.current.write(value);
    }
    cur.spoken = next;
    return true;
  }, [field]);

  const start = useCallback((engine: VoiceEngine, lang: string) => {
    const el = field.current;
    if (!el) return;
    own.current?.listening.cancel();
    // A selection is replaced by the first words, as typing would
    const before: Spoken = { at: el.selectionStart, text: el.value.slice(el.selectionStart, el.selectionEnd) };
    const levels: number[] = [];
    const listening = listen({ engine, lang, words: latest.current.words() }, m => {
      if (own.current?.listening !== listening) return;
      switch (m.state) {
        case 'listening': setState(s => (s === 'starting' ? 'listening' : s)); break;
        case 'level':
          if (!levels.length) setTake({ levels, from: performance.now() - m.levels.length * 50 });
          levels.push(...m.levels);
          break;
        case 'text': {
          const now = field.current;
          if (!now) { drop(); return; }
          const next = { at: before.at, text: leadIn(now.value.slice(0, before.at), m.text) };
          // execCommand can commit the controlled field inside its input event. Queue the mirror's range at
          // the same priority first, or the new tail paints as plain text for a frame before it rises.
          flushSync(() => {
            setSpoken(next);
            if (!type(next)) drop();
          });
          break;
        }
        case 'done': { const { then } = own.current; settle(); then?.(); break; }
        case 'failed':
          settle();
          if (m.reason === 'model') { askVoiceInfo(); setAsking(true); }
          else latest.current.onNotice(t(FAILED[m.reason]));
      }
    });
    own.current = { listening, spoken: before, before };
    setTake({ levels });
    setSpoken(undefined);
    setState('starting');
    el.focus();
  }, [drop, field, settle, type]);

  // The microphone button. Without the language's pack it opens the download instead, and what the shell has on disk is
  // asked for with the first press: a page that never dictates starts no listening process
  const begin = useCallback((engine = voiceEngine(voiceState())) => {
    const v = voiceState();
    if (!voiceKnown(v, engine)) {
      waiting.current = engine;
      askVoiceInfo();
      return;
    }
    const lang = voiceLanguage(v, engine);
    if (engine === 'local' && !packFor(v, lang)?.installed) { setAsking(true); return; }
    setAsking(false);
    start(engine, lang);
  }, [start]);
  useEffect(() => {
    const engine = waiting.current;
    if (!engine || !voiceKnown(voice, engine)) return;
    waiting.current = undefined;
    begin(engine);
  }, [begin, voice]);
  useEffect(() => onVoiceGone(() => {
    if (!waiting.current) return;
    waiting.current = undefined;
    latest.current.onNotice(t(FAILED.unavailable));
  }), []);

  // The pack asked for has arrived while its popover is still open: go on to what the press was for
  const lang = voiceLanguage(voice);
  const ready = !!packFor(voice, lang)?.installed;
  useEffect(() => { if (asking && ready) begin(); }, [asking, ready, begin]);

  // Hears the rest out and leaves the words in the field; `then` once the last of them are there
  const stop = useCallback((then?: () => void) => {
    const cur = own.current;
    if (!cur) return;
    if (then) cur.then = then;
    if (cur.hung) return;
    cur.listening.stop();
    cur.hung = setTimeout(drop, STOP_WITHIN_MS);
    setState('ending');
  }, [drop]);

  // Puts back what the field held before
  const cancel = useCallback(() => {
    const cur = own.current;
    if (!cur) return;
    cur.listening.cancel();
    type(cur.before);
    settle();
  }, [settle, type]);

  const useSystem = useCallback(() => {
    setVoicePrefs({ ...voiceState().prefs, voiceEngine: 'system' });
    vscodeApi().postMessage({ type: 'setSetting', key: 'voiceEngine', value: 'system' });
    begin('system');
  }, [begin]);

  // Apart from `spoken`, which changes with every word: the toolbar reads only this
  const dictation = useMemo(() => ({ state, take, begin, stop, cancel, asking, setAsking, useSystem }),
    [state, take, begin, stop, cancel, asking, useSystem]);
  return { spoken, dictation };
}

export type Dictation = ReturnType<typeof useDictation>['dictation'];
