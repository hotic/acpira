// @vitest-environment happy-dom
import { act, createElement, useLayoutEffect, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { VoiceMsg, VoicePack } from '@acpira/shared/protocol';
import { DEFAULT_SETTINGS } from '@acpira/shared/settings';

const sent: Record<string, unknown>[] = [];
vi.mock('../vscodeApi', () => ({ vscodeApi: () => ({ postMessage: (m: Record<string, unknown>) => { sent.push(m); } }) }));

const { receiveVoice, setVoicePrefs, voiceOn } = await import('../voice');
const { useDictation } = await import('../chat/dictation');

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const pack = (id: string, langs: string[], installed: boolean): VoicePack => ({ id, langs, bytes: 39_000_000, installed });
let root: Root;
let el: HTMLTextAreaElement;
let dictation: ReturnType<typeof useDictation>['dictation'];
const notices: string[] = [];

function Field({ session }: { session: string }) {
  const field = useRef<HTMLTextAreaElement>(null);
  ({ dictation } = useDictation({ field, resetKey: session, words: () => ['Acpira'], write: v => { field.current!.value = v; }, onNotice: n => { notices.push(n); } }));
  return createElement('textarea', { ref: field });
}
const render = (session: string) => act(() => root.render(createElement(Field, { session })));
type Said = VoiceMsg extends infer M ? M extends VoiceMsg ? Omit<M, 'type'> : never : never;
const shell = (m: Said) => act(() => receiveVoice({ type: 'voice', ...m } as VoiceMsg));
const started = () => sent.filter(m => m.op === 'start');
const startId = () => started().at(-1)!.id as number;
const hear = (text: string, id = startId()) => shell({ state: 'text', id, text });
const packs = (zh: boolean, en: boolean) => shell({ state: 'info', packs: [pack('zh', ['zh'], zh), pack('en-ru-uk', ['en', 'ru', 'uk'], en)], devices: [] });
const listen = () => {
  act(() => dictation.begin());
  shell({ state: 'listening', id: startId() });
};

beforeEach(async () => {
  notices.length = 0;
  window.__acpira = { host: 'sidebar', voice: {} };
  // Without native typing the hook writes the whole text itself
  document.execCommand = () => false;
  document.body.innerHTML = '<div></div>';
  root = createRoot(document.body.firstElementChild!);
  act(() => setVoicePrefs({ ...DEFAULT_SETTINGS, locale: 'en' }));
  await render('a');
  packs(true, true);
  sent.length = 0;
  el = document.querySelector('textarea')!;
});
afterEach(() => act(() => root.unmount()));

describe('dictation into a prompt field', () => {
  it('never commits newly typed words as plain text before the animated range catches up', () => {
    const commits: string[][] = [];
    function ControlledField() {
      const field = useRef<HTMLTextAreaElement>(null);
      const [value, write] = useState('前后');
      const take = useDictation({ field, words: () => [], write, onNotice: vi.fn() });
      dictation = take.dictation;
      useLayoutEffect(() => {
        const { at, text } = take.spoken ?? { at: 1, text: '' };
        commits.push([value.slice(0, at), text, value.slice(at + text.length)]);
      }, [value, take.spoken]);
      return createElement('textarea', { ref: field, value, onChange: e => write(e.currentTarget.value) });
    }
    act(() => root.render(createElement(ControlledField)));
    el = document.querySelector('textarea')!;
    el.setSelectionRange(1, 1);
    // Native typing bypasses React's value tracker and dispatches input before execCommand returns.
    document.execCommand = (_command, _ui, text) => {
      const value = el.value.slice(0, el.selectionStart) + text + el.value.slice(el.selectionEnd);
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(el, value);
      el.dispatchEvent(new Event('input', { bubbles: true }));
      return true;
    };
    listen();
    hear('修这个');
    hear('修这个什么');
    hear('修这个吗');
    expect(el.value).toBe('前修这个吗后');
    expect(commits.map(([, text]) => text)).toContain('修这个什么');
    for (const [before, , after] of commits) expect([before, after]).toEqual(['前', '后']);
  });

  it('types what is said at the caret, each result over the one before', () => {
    el.value = 'Please now';
    el.setSelectionRange(6, 6);
    listen();
    expect(started()).toEqual([{ type: 'voice', op: 'start', id: startId(), engine: 'local', lang: 'en', words: ['Acpira'] }]);
    hear('fix');
    hear('fix the bug');
    expect(el.value).toBe('Please fix the bug now');
    const then = vi.fn();
    act(() => dictation.stop(then));
    expect(sent.at(-1)).toEqual({ type: 'voice', op: 'stop', id: startId() });
    hear('Fix the bug.');
    expect(then).not.toHaveBeenCalled();
    shell({ state: 'done', id: startId() });
    expect(el.value).toBe('Please Fix the bug. now');
    expect(then).toHaveBeenCalledOnce();
    expect(dictation.state).toBe('idle');
  });

  it('asks for Simplified Chinese unless the interface is Traditional', () => {
    const script = (locale: 'zh-CN' | 'zh-TW' | 'en') => {
      act(() => setVoicePrefs({ ...DEFAULT_SETTINGS, locale, voiceLanguage: 'zh' }));
      listen();
      return started().at(-1)!.script;
    };
    expect(script('zh-CN')).toBe('hans');
    expect(script('zh-TW')).toBeUndefined();
    vi.stubGlobal('navigator', { languages: ['en-US', 'zh-Hant-TW'] });
    expect(script('en')).toBeUndefined();
    vi.unstubAllGlobals();
  });

  it('gives the field back what it held when cancelled', () => {
    el.value = 'Fix the old bug';
    el.setSelectionRange(8, 11);
    listen();
    hear('new');
    expect(el.value).toBe('Fix the new bug');
    act(() => dictation.cancel());
    expect(el.value).toBe('Fix the old bug');
    expect(sent.at(-1)).toEqual({ type: 'voice', op: 'cancel', id: startId() });
    hear('newer');
    expect(el.value).toBe('Fix the old bug');
  });

  it('ends once the text was sent or changed, and types nothing more', () => {
    listen();
    hear('fix the bug');
    el.value = '';
    hear('fix the bug and');
    expect(el.value).toBe('');
    expect(sent.at(-1)).toMatchObject({ op: 'cancel' });
    expect(dictation.state).toBe('idle');
  });

  it('never types into the next session', async () => {
    listen();
    const id = startId();
    await render('b');
    expect(sent.at(-1)).toMatchObject({ op: 'cancel', id });
    hear('meant for the first', id);
    expect(el.value).toBe('');
  });

  it('listens with the pack on disk when the wanted one is not there', () => {
    act(() => setVoicePrefs({ ...DEFAULT_SETTINGS, locale: 'zh-CN', voiceLanguage: 'ja' }));
    packs(false, true);
    listen();
    expect(started().at(-1)).toMatchObject({ lang: 'en' });
    packs(true, true);
    listen();
    expect(started().at(-1)).toMatchObject({ lang: 'zh' });
  });

  it('has nothing to offer without a pack, except where the system recognizes speech itself', () => {
    packs(false, false);
    expect(voiceOn()).toBe(false);
    window.__acpira!.voice = { system: true };
    shell({ state: 'system', langs: ['en-US'] });
    expect(voiceOn()).toBe(true);
    act(() => dictation.begin());
    expect(started().at(-1)).toMatchObject({ engine: 'system', lang: 'en-US' });
    // The pack picked in the settings has arrived
    packs(false, true);
    act(() => dictation.begin());
    expect(started().at(-1)).toMatchObject({ engine: 'local', lang: 'en' });
  });

  it('says so when the pack is gone by the time of the press', () => {
    packs(false, false);
    act(() => dictation.begin());
    expect(started()).toHaveLength(0);
    expect(notices).toHaveLength(1);
  });

  it('says why it could not listen, and that the listening process ended', () => {
    act(() => dictation.begin());
    shell({ state: 'failed', id: startId(), reason: 'microphone' });
    listen();
    shell({ state: 'gone' });
    expect(notices).toHaveLength(2);
    expect(dictation.state).toBe('idle');
  });

  it('ends a take when voice input is switched off, leaving the words', () => {
    listen();
    hear('fix the bug');
    const id = startId();
    act(() => setVoicePrefs({ ...DEFAULT_SETTINGS, locale: 'en', voiceInput: false }));
    expect(sent.at(-1)).toEqual({ type: 'voice', op: 'cancel', id });
    expect(dictation.state).toBe('idle');
    expect(el.value).toBe('fix the bug');
  });
});
