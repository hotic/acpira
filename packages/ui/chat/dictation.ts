import { useCallback, useEffect, useRef, useState, useSyncExternalStore, type RefObject } from 'react';
import type { DictationFailure } from '@acpira/shared/protocol';
import { macWebKit, onDictation, type DictationMsg } from '../desktop';
import { t } from '../i18n';
import { vscodeApi } from '../vscodeApi';

// Speech to text for a prompt field. The macOS desktop shell listens and recognizes (apps/desktop/src/mac/dictation.rs);
// the words arrive as they are spoken, each message with everything said so far, and are typed into the field at the caret

export const canDictate = macWebKit;

const LANG_KEY = 'acpira.dictation.lang';

let languages: string[] = [];
let asked = false;
const languageListeners = new Set<() => void>();
const subscribeLanguages = (l: () => void) => { languageListeners.add(l); return () => { languageListeners.delete(l); }; };

// One microphone, so one dictation in the page: a new one takes the words away from the one before
let seq = 0;
let sink: { id: number; on: (m: DictationMsg) => void } | undefined;

onDictation(m => {
  if (m.state === 'languages') {
    languages = m.languages;
    for (const l of languageListeners) l();
  } else if (sink?.id === m.id) sink.on(m);
});

const saved = () => { try { return localStorage.getItem(LANG_KEY) ?? undefined; } catch { return undefined; } };
const save = (lang: string) => { try { localStorage.setItem(LANG_KEY, lang); } catch { /* the pick lasts as long as the page */ } };

// `en-US` → EN: enough to tell the user's own few languages apart, the region only where two share a language
export function languageTag(lang: string, all: readonly string[]): string {
  const [code, region] = lang.split('-');
  const shared = all.filter(l => l.split('-')[0] === code).length > 1;
  return (shared && region ? `${code}-${region}` : code!).toUpperCase();
}

// What was typed so far, as a range of the field. Text at that range that is no longer it was edited or sent meanwhile
export interface Spoken { at: number; text: string }

export const stillThere = (value: string, spoken: Spoken) => value.slice(spoken.at, spoken.at + spoken.text.length) === spoken.text;

// Spoken after a word, the text starts with a space (not after or before CJK, which is written without)
export function leadIn(before: string, text: string): string {
  const cjk = /[\u2e80-\u9fff\uf900-\ufaff\uff00-\uffef]/;
  const last = before.at(-1);
  return last && !/\s/.test(last) && !cjk.test(last) && !cjk.test(text[0] ?? '') ? ` ${text}` : text;
}

const FAILED = {
  microphone: 'composer.dictate.noMicrophone',
  speech: 'composer.dictate.noSpeech',
  off: 'composer.dictate.off',
  unavailable: 'composer.dictate.unavailable',
} as const satisfies Record<DictationFailure, string>;

export type DictationState = 'idle' | 'starting' | 'listening' | 'ending';

export function useDictation({ field, resetKey, write, onNotice }: {
  field: RefObject<HTMLTextAreaElement | null>;
  // Another session took over the field: what is still being said was meant for the one before
  resetKey?: string;
  // The whole text, for a field that does not take typed input
  write: (value: string) => void;
  onNotice: (text: string) => void;
}) {
  const [state, setState] = useState<DictationState>('idle');
  const known = useSyncExternalStore(subscribeLanguages, () => languages);
  const [lang, setLang] = useState(saved);
  const own = useRef<number>(undefined);
  const latest = useRef({ write, onNotice });
  latest.current = { write, onNotice };

  useEffect(() => {
    if (asked || !canDictate()) return;
    asked = true;
    vscodeApi().postMessage({ type: 'dictation', op: 'languages' });
  }, []);

  const drop = useCallback((tell: boolean) => {
    if (own.current === undefined) return;
    if (sink?.id === own.current) {
      sink = undefined;
      if (tell) vscodeApi().postMessage({ type: 'dictation', op: 'cancel' });
    }
    own.current = undefined;
    setState('idle');
  }, []);
  useEffect(() => () => drop(true), [drop, resetKey]);

  const start = useCallback((language: string | undefined) => {
    const el = field.current;
    if (!el) return;
    sink?.on({ type: 'dictation', state: 'done', id: sink.id });
    const id = ++seq;
    own.current = id;
    // A selection is replaced by the first words, as typing would
    let spoken: Spoken = { at: el.selectionStart, text: el.value.slice(el.selectionStart, el.selectionEnd) };
    sink = {
      id,
      on: m => {
        if (m.state === 'listening') setState('listening');
        else if (m.state === 'text') {
          const now = field.current;
          if (!now || now.disabled || now.readOnly || !stillThere(now.value, spoken)) { drop(true); return; }
          const text = leadIn(now.value.slice(0, spoken.at), m.text);
          if (text === spoken.text) return;
          now.focus();
          now.setSelectionRange(spoken.at, spoken.at + spoken.text.length);
          if (!document.execCommand('insertText', false, text)) {
            latest.current.write(now.value.slice(0, spoken.at) + text + now.value.slice(spoken.at + spoken.text.length));
          }
          spoken = { at: spoken.at, text };
        } else {
          drop(false);
          if (m.state === 'failed') latest.current.onNotice(t(FAILED[m.reason]));
        }
      },
    };
    setState('starting');
    el.focus();
    vscodeApi().postMessage({ type: 'dictation', op: 'start', id, ...(language && { lang: language }) });
  }, [drop, field]);

  const toggle = useCallback(() => {
    if (state === 'idle') start(lang);
    else if (state === 'listening') {
      setState('ending');
      vscodeApi().postMessage({ type: 'dictation', op: 'stop' });
    } else drop(true);
  }, [drop, lang, start, state]);

  const current = lang && known.includes(lang) ? lang : known[0];
  // The next of the user's languages; while listening the microphone goes on in it, after what was said
  const nextLanguage = useCallback(() => {
    if (!current || known.length < 2) return;
    const next = known[(known.indexOf(current) + 1) % known.length]!;
    save(next);
    setLang(next);
    if (state !== 'idle') {
      drop(true);
      start(next);
    }
  }, [current, drop, known, start, state]);

  return { state, toggle, language: known.length > 1 ? current : undefined, languages: known, nextLanguage };
}
