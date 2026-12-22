import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fixSpacedPinyinCommits, spacedPinyinCommit } from '../ui/ime';

type Listener = (event: unknown) => void;

type KeyInit = {
  code?: string;
  key?: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
};

class FakeTextArea {
  value: string;
  selectionStart: number | null;
  selectionEnd: number | null;
  private readonly xterm: boolean;

  constructor(initial = '', opts?: { xterm?: boolean }) {
    this.value = initial;
    this.selectionStart = initial.length;
    this.selectionEnd = initial.length;
    this.xterm = opts?.xterm ?? false;
  }

  setSelectionRange(start: number, end: number): void {
    this.selectionStart = start;
    this.selectionEnd = end;
  }

  closest(selector: string): object | null {
    return selector === '.xterm' && this.xterm ? {} : null;
  }
}

class FakeInput {}

class FakeDocument {
  private readonly listeners = new Map<string, Listener[]>();
  private focused: FakeTextArea | null = null;

  addEventListener(type: string, listener: Listener): void {
    const list = this.listeners.get(type) ?? [];
    list.push(listener);
    this.listeners.set(type, list);
  }

  dispatch(type: string, event: Record<string, unknown>): void {
    if (event.target instanceof FakeTextArea) this.focused = event.target;
    for (const listener of this.listeners.get(type) ?? []) listener(event);
  }

  execCommand(command: string, _showUI?: boolean, value?: string): boolean {
    if (command !== 'insertText' || !this.focused || value === undefined) return false;
    const el = this.focused;
    if (el.selectionStart === null || el.selectionEnd === null) return false;
    const start = el.selectionStart;
    const end = el.selectionEnd;
    el.value = el.value.slice(0, start) + value + el.value.slice(end);
    const caret = start + value.length;
    el.setSelectionRange(caret, caret);
    return true;
  }
}

function insertAtCaret(el: FakeTextArea, text: string): void {
  const start = el.selectionStart ?? el.value.length;
  const end = el.selectionEnd ?? start;
  el.value = el.value.slice(0, start) + text + el.value.slice(end);
  const caret = start + text.length;
  el.setSelectionRange(caret, caret);
}

function keydown(doc: FakeDocument, target: FakeTextArea, init: KeyInit): void {
  doc.dispatch('keydown', {
    target,
    code: '',
    key: '',
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    ...init,
  });
}

function setup() {
  const doc = new FakeDocument();
  fixSpacedPinyinCommits(doc as unknown as Document);
  return doc;
}

function commitChromium(doc: FakeDocument, target: FakeTextArea, data: string): void {
  insertAtCaret(target, data);
  doc.dispatch('compositionend', { target, data });
  vi.runAllTimers();
}

function commitWebKit(doc: FakeDocument, target: FakeTextArea, data: string): void {
  doc.dispatch('compositionend', { target, data });
  insertAtCaret(target, data);
  vi.runAllTimers();
}

describe('spacedPinyinCommit', () => {
  it('drops the syllable spaces of a raw commit of the shown pinyin', () => {
    expect(spacedPinyinCommit('de v in p ro', 'de v in p ro')).toBe('devinpro');
    expect(spacedPinyinCommit("xi'an ren", "xi'an ren")).toBe("xi'anren");
  });

  it('leaves candidates, correct raw commits and anything else alone', () => {
    expect(spacedPinyinCommit('的v in旁容', 'de v in p ro')).toBeUndefined();
    expect(spacedPinyinCommit('devinpro', 'de v in p ro')).toBeUndefined();
    expect(spacedPinyinCommit('hello world', undefined)).toBeUndefined();
    expect(spacedPinyinCommit('ni hao 1', 'ni hao 1')).toBeUndefined();
  });
});

describe('fixSpacedPinyinCommits', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal('HTMLTextAreaElement', FakeTextArea);
    vi.stubGlobal('HTMLInputElement', FakeInput);
  });

  afterEach(() => {
    vi.clearAllTimers();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('preserves spaces for macOS Dictation plain ASCII phrases with no typing keydowns', () => {
    for (const phrase of ['Hello world', "don't stop"]) {
      const doc = setup();
      const ta = new FakeTextArea();

      doc.dispatch('compositionstart', { target: ta, data: '' });
      doc.dispatch('compositionupdate', { target: ta, data: phrase.split(' ')[0] });
      doc.dispatch('compositionupdate', { target: ta, data: phrase });
      commitWebKit(doc, ta, phrase);

      expect(ta.value).toBe(phrase);
    }
  });

  it('preserves spaces when macOS Dictation is stopped by Enter, Escape, Shift, Space, or a trailing letter key', () => {
    const stopKeys: KeyInit[] = [
      { code: 'Enter', key: 'Enter' },
      { code: 'Escape', key: 'Escape' },
      { code: 'ShiftLeft', key: 'Shift', shiftKey: true },
      { code: 'Space', key: ' ' },
      { code: 'KeyX', key: 'x' },
    ];

    for (const stopKey of stopKeys) {
      const doc = setup();
      const ta = new FakeTextArea();

      doc.dispatch('compositionstart', { target: ta, data: '' });
      doc.dispatch('compositionupdate', { target: ta, data: 'Hello world' });
      keydown(doc, ta, stopKey);
      commitChromium(doc, ta, 'Hello world');

      expect(ta.value).toBe('Hello world');
    }
  });

  it('preserves spaces when mid-dictation modifier, shortcut, or Space keydowns precede another compositionupdate', () => {
    const midKeys: KeyInit[] = [
      { code: 'ShiftLeft', key: 'Shift', shiftKey: true },
      { code: 'KeyA', key: 'a', metaKey: true },
      { code: 'KeyC', key: 'c', ctrlKey: true },
      { code: 'KeyE', key: 'e', altKey: true },
      { code: 'Space', key: ' ' },
      { code: 'Space', key: 'Process' },
    ];

    for (const key of midKeys) {
      const doc = setup();
      const ta = new FakeTextArea();

      doc.dispatch('compositionstart', { target: ta, data: '' });
      doc.dispatch('compositionupdate', { target: ta, data: 'Hello' });
      keydown(doc, ta, key);
      doc.dispatch('compositionupdate', { target: ta, data: 'Hello world' });
      commitChromium(doc, ta, 'Hello world');

      expect(ta.value).toBe('Hello world');
    }
  });

  it('strips spaces for spaced Pinyin raw commits in Chromium order (keydown -> compositionupdate)', () => {
    const cases: Array<{ keys: KeyInit[]; updates: string[]; expected: string }> = [
      {
        keys: [
          { code: 'KeyD', key: 'Process' },
          { code: 'KeyE', key: 'Process' },
          { code: 'KeyV', key: 'Process' },
          { code: 'KeyI', key: 'Process' },
          { code: 'KeyN', key: 'Process' },
          { code: 'KeyP', key: 'Process' },
          { code: 'KeyR', key: 'Process' },
          { code: 'KeyO', key: 'Process' },
        ],
        updates: ['d', 'de', 'de v', 'de v i', 'de v in', 'de v in p', 'de v in p r', 'de v in p ro'],
        expected: 'devinpro',
      },
      {
        keys: [
          { code: 'KeyX', key: 'Process' },
          { code: 'KeyI', key: 'Process' },
          { code: 'Quote', key: 'Process' },
          { code: 'KeyA', key: 'Process' },
          { code: 'KeyN', key: 'Process' },
          { code: 'KeyR', key: 'Process' },
          { code: 'KeyE', key: 'Process' },
          { code: 'KeyN', key: 'Process' },
        ],
        updates: ['x', 'xi', "xi'", "xi'a", "xi'an", "xi'an r", "xi'an re", "xi'an ren"],
        expected: "xi'anren",
      },
      {
        keys: [
          { code: 'KeyA', key: 'Process' },
          { code: 'KeyE', key: 'Process' },
        ],
        updates: ['a', 'a e'],
        expected: 'ae',
      },
      {
        keys: [
          { code: '', key: 'Process' },
          { code: '', key: 'Process' },
        ],
        updates: ['a', 'a e'],
        expected: 'ae',
      },
    ];

    for (const { keys, updates, expected } of cases) {
      const doc = setup();
      const ta = new FakeTextArea();

      keydown(doc, ta, keys[0]!);
      doc.dispatch('compositionstart', { target: ta, data: '' });
      doc.dispatch('compositionupdate', { target: ta, data: updates[0]! });
      for (let i = 1; i < keys.length; i++) {
        keydown(doc, ta, keys[i]!);
        doc.dispatch('compositionupdate', { target: ta, data: updates[i]! });
      }
      commitChromium(doc, ta, updates[updates.length - 1]!);

      expect(ta.value).toBe(expected);
    }
  });

  it('strips spaces for a 2-key spaced Pinyin raw commit in WebKit order (compositionupdate -> keydown)', () => {
    const doc = setup();
    const ta = new FakeTextArea();

    doc.dispatch('compositionstart', { target: ta, data: '' });
    doc.dispatch('compositionupdate', { target: ta, data: 'a' });
    keydown(doc, ta, { code: 'KeyA', key: 'Process' });
    doc.dispatch('compositionupdate', { target: ta, data: 'a e' });
    keydown(doc, ta, { code: 'KeyE', key: 'Process' });
    commitWebKit(doc, ta, 'a e');

    expect(ta.value).toBe('ae');
  });

  it('leaves Pinyin candidate commits unchanged', () => {
    const doc = setup();
    const ta = new FakeTextArea();

    doc.dispatch('compositionstart', { target: ta, data: '' });
    keydown(doc, ta, { code: 'KeyD', key: 'Process' });
    doc.dispatch('compositionupdate', { target: ta, data: 'de' });
    keydown(doc, ta, { code: 'KeyE', key: 'Process' });
    doc.dispatch('compositionupdate', { target: ta, data: 'de v in p ro' });
    commitChromium(doc, ta, '的v in旁容');

    expect(ta.value).toBe('的v in旁容');
  });

  it('does not let keydowns on another target taint a dictation composition', () => {
    const doc = setup();
    const dictationTarget = new FakeTextArea();
    const otherTarget = new FakeTextArea();

    doc.dispatch('compositionstart', { target: dictationTarget, data: '' });
    doc.dispatch('compositionupdate', { target: dictationTarget, data: 'Hello' });
    keydown(doc, otherTarget, { code: 'KeyA', key: 'a' });
    doc.dispatch('compositionupdate', { target: dictationTarget, data: 'Hello world' });
    commitChromium(doc, dictationTarget, 'Hello world');

    expect(dictationTarget.value).toBe('Hello world');
  });

  it('ignores .xterm textareas even for keyed spaced Pinyin commits', () => {
    const doc = setup();
    const xtermTa = new FakeTextArea('', { xterm: true });

    doc.dispatch('compositionstart', { target: xtermTa, data: '' });
    keydown(doc, xtermTa, { code: 'KeyA', key: 'Process' });
    doc.dispatch('compositionupdate', { target: xtermTa, data: 'a' });
    keydown(doc, xtermTa, { code: 'KeyE', key: 'Process' });
    doc.dispatch('compositionupdate', { target: xtermTa, data: 'a e' });
    commitChromium(doc, xtermTa, 'a e');

    expect(xtermTa.value).toBe('a e');
  });
});
