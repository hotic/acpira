// @vitest-environment happy-dom
import { act, createElement, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const sent: Record<string, unknown>[] = [];
vi.mock('../vscodeApi', () => ({ vscodeApi: () => ({ postMessage: (m: Record<string, unknown>) => { sent.push(m); } }) }));
vi.mock('../desktop', async original => ({ ...await original<typeof import('../desktop')>(), macWebKit: () => true }));

const { receiveDictation } = await import('../desktop');
const { useDictation } = await import('../chat/dictation');

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let el: HTMLTextAreaElement;
let dictation: ReturnType<typeof useDictation>;
const notices: string[] = [];

function Field({ session }: { session: string }) {
  const field = useRef<HTMLTextAreaElement>(null);
  dictation = useDictation({ field, resetKey: session, write: v => { field.current!.value = v; }, onNotice: n => { notices.push(n); } });
  return createElement('textarea', { ref: field });
}
const render = (session: string) => act(() => root.render(createElement(Field, { session })));
const startId = () => sent.filter(m => m.op === 'start').at(-1)!.id as number;
const hear = (text: string, id = startId()) => act(() => receiveDictation({ type: 'dictation', state: 'text', id, text }));
const listen = () => {
  act(() => dictation.toggle());
  act(() => receiveDictation({ type: 'dictation', state: 'listening', id: startId(), lang: 'en-US' }));
};

beforeEach(async () => {
  sent.length = 0;
  notices.length = 0;
  // Without native typing the hook writes the whole text itself
  document.execCommand = () => false;
  document.body.innerHTML = '<div></div>';
  root = createRoot(document.body.firstElementChild!);
  await render('a');
  el = document.querySelector('textarea')!;
});
afterEach(() => act(() => root.unmount()));

describe('dictation into a prompt field', () => {
  it('types what is said at the caret, each result over the one before', () => {
    el.value = 'Please now';
    el.setSelectionRange(6, 6);
    listen();
    hear('fix');
    hear('fix the bug');
    expect(el.value).toBe('Please fix the bug now');
    act(() => dictation.toggle());
    expect(sent.at(-1)).toEqual({ type: 'dictation', op: 'stop' });
    hear('Fix the bug.');
    act(() => receiveDictation({ type: 'dictation', state: 'done', id: startId() }));
    expect(el.value).toBe('Please Fix the bug. now');
    expect(dictation.state).toBe('idle');
  });

  it('ends once the text was sent or edited, and types nothing more', () => {
    listen();
    hear('fix the bug');
    el.value = '';
    hear('fix the bug and');
    expect(el.value).toBe('');
    expect(sent.at(-1)).toEqual({ type: 'dictation', op: 'cancel' });
    expect(dictation.state).toBe('idle');
  });

  it('never types into the next session', async () => {
    listen();
    const id = startId();
    await render('b');
    expect(sent.at(-1)).toEqual({ type: 'dictation', op: 'cancel' });
    hear('meant for the first', id);
    expect(el.value).toBe('');
  });

  it('goes on in the next language after what was said', () => {
    act(() => receiveDictation({ type: 'dictation', state: 'languages', languages: ['en-US', 'zh-CN'] }));
    listen();
    hear('Hello');
    el.setSelectionRange(5, 5);
    act(() => dictation.nextLanguage());
    expect(sent.slice(-2)).toMatchObject([{ op: 'cancel' }, { op: 'start', lang: 'zh-CN' }]);
    hear('你好');
    expect(el.value).toBe('Hello你好');
  });

  it('says why it could not listen', () => {
    act(() => dictation.toggle());
    act(() => receiveDictation({ type: 'dictation', state: 'failed', id: startId(), reason: 'microphone' }));
    expect(notices).toHaveLength(1);
    expect(dictation.state).toBe('idle');
  });
});
