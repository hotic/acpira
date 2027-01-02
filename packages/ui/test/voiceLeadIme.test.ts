// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SessionControls } from '@acpira/shared/transcript';
import { DEFAULT_SETTINGS } from '@acpira/shared/settings';

vi.mock('../vscodeApi', () => ({
  vscodeApi: () => ({ postMessage: vi.fn() }),
  droppedPathResolver: () => undefined,
  hostDragPaths: () => undefined,
}));

const { receiveVoice, setVoicePrefs } = await import('../voice');
const { AppearanceContext, BASE_APPEARANCE } = await import('../appearance');
const { Composer } = await import('../chat/Composer');
const { IME_EMPTY_SETTLE_MS } = await import('../ui/ime');

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const CONTROLS: SessionControls = {
  modes: [{ id: 'agent', name: 'Build' }],
  modeId: 'agent',
  options: [
    { id: 'model', name: 'Model', category: 'model', value: 'gpt', options: [{ id: 'gpt', name: 'GPT-6.3 Astra' }] },
  ],
};

let root: Root;
let arrowAnimations: number;
let chipAnimations: number;
let sessionSeq = 0;
const origAnimate = Element.prototype.animate;

function setTextareaValue(el: HTMLTextAreaElement, value: string, init?: { isComposing?: boolean; inputType?: string }) {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(el, value);
  const ev = new Event('input', { bubbles: true });
  if (init?.isComposing !== undefined) Object.defineProperty(ev, 'isComposing', { value: init.isComposing });
  if (init?.inputType !== undefined) Object.defineProperty(ev, 'inputType', { value: init.inputType });
  el.dispatchEvent(ev);
}

const METAL_APPEARANCE = { ...BASE_APPEARANCE, send: 'metal' as const };

function Harness({ running = false, resetKey }: { running?: boolean; resetKey: string }) {
  return createElement(
    AppearanceContext.Provider,
    { value: METAL_APPEARANCE },
    createElement(Composer, {
      running,
      theme: 'dark',
      controls: CONTROLS,
      cwd: '/Users/dev/project',
      resetKey,
      draftKey: resetKey,
      main: true,
      onSend: vi.fn(),
      onSearchFiles: () => Promise.resolve([]),
      onNotice: vi.fn(),
      onStop: vi.fn(),
      onSetMode: vi.fn(),
      onSetConfig: vi.fn(),
      onCompact: vi.fn(),
    }),
  );
}

let currentSession = '';
function render(props?: { running?: boolean; resetKey?: string }) {
  if (props?.resetKey) currentSession = props.resetKey;
  act(() => root.render(createElement(Harness, { running: props?.running, resetKey: currentSession })));
}

const field = () => document.querySelector<HTMLTextAreaElement>('textarea')!;
const voiceRow = () => document.querySelector<HTMLElement>('.voice-row')!;
const sendBtn = () => document.querySelector<HTMLButtonElement>('.send-btn')!;

beforeEach(() => {
  vi.useFakeTimers();
  arrowAnimations = 0;
  chipAnimations = 0;
  window.__acpira = { host: 'sidebar', platform: 'mac', voice: { system: true } };
  Element.prototype.animate = function (this: Element) {
    if (this.tagName.toLowerCase() === 'svg') arrowAnimations += 1;
    else chipAnimations += 1;
    return {} as Animation;
  };
  document.body.innerHTML = '<div></div>';
  root = createRoot(document.body.firstElementChild!);
  act(() => setVoicePrefs({ ...DEFAULT_SETTINGS, locale: 'en', voiceInput: true }));
  act(() => receiveVoice({ type: 'voice', state: 'system', langs: ['zh-Hans-CN', 'en-US'] }));
  currentSession = `s-${++sessionSeq}`;
  render();
});

afterEach(() => {
  act(() => root.unmount());
  Element.prototype.animate = origAnimate;
  vi.clearAllTimers();
  vi.useRealTimers();
});

describe('composer voice-lead transition under CJK IME commits', () => {
  it('does not replay mic <-> send animation when IME clears marked text before compositionend and commit', () => {
    const ta = field();
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(true);

    // First pinyin letters appear -> mic steps aside, send arrow enters once
    act(() => {
      ta.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: '' }));
      setTextareaValue(ta, "zhe'mian'fei", { isComposing: true, inputType: 'insertCompositionText' });
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);
    expect(sendBtn().hasAttribute('data-on')).toBe(true);
    const metalHost = document.querySelector('[data-part="composer-send"]');
    expect(metalHost).not.toBeNull();
    expect(arrowAnimations).toBe(1);
    expect(chipAnimations).toBe(1);

    // IME commits candidate by clearing marked text, ending composition, then inserting final CJK text
    act(() => {
      setTextareaValue(ta, '', { isComposing: true, inputType: 'deleteCompositionText' });
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);
    expect(sendBtn().hasAttribute('data-on')).toBe(true);
    expect(document.querySelector('[data-part="composer-send"]')).toBe(metalHost);
    expect(ta.placeholder).toBe('');

    act(() => {
      ta.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '' }));
    });
    act(() => { vi.advanceTimersByTime(20); });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);
    expect(sendBtn().hasAttribute('data-on')).toBe(true);
    expect(document.querySelector('[data-part="composer-send"]')).toBe(metalHost);

    act(() => {
      setTextareaValue(ta, '这免费', { isComposing: false, inputType: 'insertText' });
    });
    expect(ta.value).toBe('这免费');
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);
    expect(sendBtn().hasAttribute('data-on')).toBe(true);
    expect(document.querySelector('[data-part="composer-send"]')).toBe(metalHost);
    expect(arrowAnimations).toBe(1);
    expect(chipAnimations).toBe(1);
  });

  it('does not replay animation when compositionend fires before the transient empty input (WebKit order)', () => {
    const ta = field();
    act(() => {
      ta.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: '' }));
      setTextareaValue(ta, 'nihon', { isComposing: true, inputType: 'insertCompositionText' });
    });
    expect(arrowAnimations).toBe(1);
    expect(chipAnimations).toBe(1);

    act(() => {
      ta.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '日本' }));
    });
    act(() => {
      setTextareaValue(ta, '', { isComposing: false, inputType: 'deleteContentBackward' });
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);
    expect(sendBtn().hasAttribute('data-on')).toBe(true);

    act(() => { vi.advanceTimersByTime(16); });
    act(() => {
      setTextareaValue(ta, '日本', { isComposing: false, inputType: 'insertFromComposition' });
    });
    expect(ta.value).toBe('日本');
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);
    expect(arrowAnimations).toBe(1);
    expect(chipAnimations).toBe(1);
  });

  it('restores mic lead after the settle window when the user actually cancels composition', () => {
    const ta = field();
    act(() => {
      ta.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: '' }));
      setTextareaValue(ta, 'zh', { isComposing: true, inputType: 'insertCompositionText' });
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);

    act(() => {
      setTextareaValue(ta, '', { isComposing: true, inputType: 'deleteCompositionText' });
      ta.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '' }));
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);

    act(() => { vi.advanceTimersByTime(IME_EMPTY_SETTLE_MS); });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(true);
    expect(ta.placeholder).not.toBe('');
  });

  it('restores mic lead immediately on plain non-IME backspace to empty', () => {
    const ta = field();
    act(() => {
      setTextareaValue(ta, 'a', { isComposing: false, inputType: 'insertText' });
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);

    act(() => {
      setTextareaValue(ta, '', { isComposing: false, inputType: 'deleteContentBackward' });
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(true);
  });

  it('keeps stop button from flashing during IME commit while a turn is running', () => {
    render({ running: true });
    const ta = field();
    expect(sendBtn().getAttribute('aria-label')).toMatch(/stop/i);

    act(() => {
      ta.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: '' }));
      setTextareaValue(ta, 'han', { isComposing: true, inputType: 'insertCompositionText' });
    });
    expect(sendBtn().getAttribute('aria-label')).toMatch(/send/i);

    act(() => {
      setTextareaValue(ta, '', { isComposing: true, inputType: 'deleteCompositionText' });
      ta.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '' }));
    });
    expect(sendBtn().getAttribute('aria-label')).toMatch(/send/i);

    act(() => {
      setTextareaValue(ta, '한', { isComposing: false, inputType: 'insertText' });
    });
    expect(sendBtn().getAttribute('aria-label')).toMatch(/send/i);
  });

  it('clears any pending IME empty hold immediately when switching sessions', () => {
    const ta = field();
    act(() => {
      ta.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: '' }));
      setTextareaValue(ta, 'zh', { isComposing: true, inputType: 'insertCompositionText' });
      setTextareaValue(ta, '', { isComposing: true, inputType: 'deleteCompositionText' });
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);

    render({ resetKey: `${currentSession}-next` });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(true);
  });

  it('still releases hold if blur drops a composition without compositionend', () => {
    const ta = field();
    act(() => {
      ta.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: '' }));
      setTextareaValue(ta, 'zh', { isComposing: true, inputType: 'insertCompositionText' });
      setTextareaValue(ta, '', { isComposing: true, inputType: 'deleteCompositionText' });
      ta.dispatchEvent(new FocusEvent('blur', { bubbles: true }));
    });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(false);

    act(() => { vi.advanceTimersByTime(IME_EMPTY_SETTLE_MS); });
    expect(voiceRow().hasAttribute('data-voice-lead')).toBe(true);
  });
});
