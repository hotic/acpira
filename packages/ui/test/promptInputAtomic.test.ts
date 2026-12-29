// @vitest-environment happy-dom
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, createElement, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Draft, SlashCommand } from '@acpira/shared/transcript';
import type { CompletionDismissed } from '../chat/Completion';
import { PromptInput } from '../chat/PromptInput';
import { useComposerMentions } from '../chat/useComposerMentions';
import { ShellLayerContext, useShellLayer } from '../ui/Overlay';

const IMG1: Draft = {
  kind: 'image',
  mimeType: 'image/png',
  data: 'iVBORw0KGgo=',
  name: 'img1',
};

const COMMANDS: SlashCommand[] = [
  { name: 'review', description: 'Review code' },
];

const CHAT_CSS_PATH = join(import.meta.dirname, '../styles/chat.css');

function prevWordBoundary(text: string, pos: number): number {
  let i = pos;
  while (i > 0 && /\s/.test(text[i - 1]!)) i--;
  if (i > 0 && /\w/.test(text[i - 1]!)) {
    while (i > 0 && /\w/.test(text[i - 1]!)) i--;
  } else if (i > 0) {
    while (i > 0 && !/\s|\w/.test(text[i - 1]!)) i--;
  }
  return i;
}

function nextWordBoundary(text: string, pos: number): number {
  let i = pos;
  while (i < text.length && /\s/.test(text[i]!)) i++;
  if (i < text.length && /\w/.test(text[i]!)) {
    while (i < text.length && /\w/.test(text[i]!)) i++;
  } else if (i < text.length) {
    while (i < text.length && !/\s|\w/.test(text[i]!)) i++;
  }
  return i;
}

function setNativeTextareaValue(ta: HTMLTextAreaElement, value: string, start: number, end = start) {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
  setter?.call(ta, value);
  ta.setSelectionRange(start, end);
  ta.dispatchEvent(new Event('input', { bubbles: true }));
}

function applyNativeTextareaKey(ta: HTMLTextAreaElement, init: KeyboardEventInit) {
  const val = ta.value;
  const start = ta.selectionStart;
  const end = ta.selectionEnd;
  const key = init.key ?? '';
  const wordMod = !!(init.altKey || init.ctrlKey) && !init.metaKey;

  if (key === 'Backspace' && !init.metaKey && !init.shiftKey) {
    if (start !== end) {
      setNativeTextareaValue(ta, val.slice(0, start) + val.slice(end), start);
    } else if (wordMod) {
      const cut = prevWordBoundary(val, start);
      setNativeTextareaValue(ta, val.slice(0, cut) + val.slice(start), cut);
    } else if (start > 0) {
      setNativeTextareaValue(ta, val.slice(0, start - 1) + val.slice(start), start - 1);
    }
    return;
  }

  if (key === 'Delete' && !init.metaKey && !init.shiftKey) {
    if (start !== end) {
      setNativeTextareaValue(ta, val.slice(0, start) + val.slice(end), start);
    } else if (wordMod) {
      const cut = nextWordBoundary(val, start);
      setNativeTextareaValue(ta, val.slice(0, start) + val.slice(cut), start);
    } else if (start < val.length) {
      setNativeTextareaValue(ta, val.slice(0, start) + val.slice(start + 1), start);
    }
    return;
  }

  if (key === 'ArrowLeft' && init.shiftKey && wordMod) {
    const backward = start === end || ta.selectionDirection === 'backward';
    const focus = backward ? start : end;
    const anchor = backward ? end : start;
    const nextFocus = prevWordBoundary(val, focus);
    ta.setSelectionRange(
      Math.min(anchor, nextFocus),
      Math.max(anchor, nextFocus),
      nextFocus < anchor ? 'backward' : 'forward',
    );
    ta.dispatchEvent(new Event('select', { bubbles: true }));
    document.dispatchEvent(new Event('selectionchange'));
    return;
  }

  if (key.length === 1 && !init.ctrlKey && !init.altKey && !init.metaKey) {
    setNativeTextareaValue(ta, val.slice(0, start) + key + val.slice(end), start + 1);
  }
}

async function flushFrame() {
  await act(async () => {
    await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  });
}

function PromptHarness({ initialText, initialInline = [IMG1] }: { initialText: string; initialInline?: Draft[] }) {
  const shellRef = useRef<HTMLDivElement>(null);
  const fieldRef = useRef<HTMLDivElement>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  useShellLayer(shellRef);

  const [text, setText] = useState(initialText);
  const [drafts, setDrafts] = useState<Draft[]>([]);
  const [inline, setInline] = useState<Draft[]>(initialInline);
  const [skills, setSkills] = useState<string[]>([]);
  const [caret, setCaret] = useState(initialText.length);
  const [collapsed, setCollapsed] = useState(true);
  const [dismissed, setDismissed] = useState<CompletionDismissed>();

  const mentions = useComposerMentions({
    textarea,
    fieldRef,
    cwd: '/repo',
    text,
    setText,
    drafts,
    setDrafts,
    inline,
    setInline,
    skills,
    setSkills,
    caret,
    setCaret,
    collapsed,
    dismissed,
    setDismissed,
    attachmentsOn: true,
    commands: COMMANDS,
    contexts: [],
    contextOn: () => false,
    onConsumeContext: () => {},
    offeredOn: false,
    onConsumeOffered: () => {},
    onSearchFiles: async () => [],
    onNotice: () => {},
  });

  const syncCaret = (el: HTMLTextAreaElement) => {
    const { caret: pos, collapsed: isCollapsed } = mentions.normalizeSelection(el);
    setCaret(pos);
    setCollapsed(isCollapsed);
  };

  return createElement(
    ShellLayerContext.Provider,
    { value: shellRef },
    createElement(
      'div',
      { ref: shellRef },
      createElement(
        'div',
        { ref: fieldRef },
        createElement(PromptInput, {
          ref: textarea,
          marks: mentions.marks,
          value: text,
          refThumb: mentions.refThumb,
          onRefHover: mentions.onRefHover,
          onRefClick: mentions.onRefClick,
          onRefDragStart: mentions.onRefDragStart,
          onRefDrop: mentions.onRefDrop,
          onChange: e => {
            setText(e.target.value);
            syncCaret(e.target);
          },
          onKeyUp: e => syncCaret(e.currentTarget),
          onClick: e => syncCaret(e.currentTarget),
          onSelect: e => syncCaret(e.currentTarget),
          onKeyDown: e => {
            mentions.handleKeyDown(e);
          },
          onCopy: mentions.onCopy,
          onCut: mentions.onCut,
        }),
        mentions.overlays,
      ),
    ),
  );
}

describe('PromptInput atomic selection, bleed-through, and editing', () => {
  let host: HTMLDivElement;
  let root: Root;
  let origExecCommand: Document['execCommand'] | undefined;

  beforeEach(() => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    // happy-dom omits document.execCommand; returning false exercises useComposerMentions' setText fallback cleanly
    origExecCommand = document.execCommand;
    document.execCommand = () => false;
    host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
    if (origExecCommand === undefined) {
      delete (document as Partial<Document>).execCommand;
    } else {
      document.execCommand = origExecCommand;
    }
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  async function mount(initialText: string, initialInline: Draft[] = [IMG1]): Promise<HTMLTextAreaElement> {
    await act(async () => {
      root.render(createElement(PromptHarness, { initialText, initialInline }));
    });
    const ta = host.querySelector('textarea');
    expect(ta).not.toBeNull();
    return ta!;
  }

  async function setSelection(
    ta: HTMLTextAreaElement,
    start: number,
    end = start,
    direction?: 'forward' | 'backward' | 'none',
  ) {
    await act(async () => {
      ta.focus();
      ta.setSelectionRange(start, end, direction);
      ta.dispatchEvent(new Event('select', { bubbles: true }));
      document.dispatchEvent(new Event('selectionchange'));
    });
    if (ta.selectionStart !== start || ta.selectionEnd !== end) {
      await act(async () => {
        document.dispatchEvent(new Event('selectionchange'));
      });
    }
  }

  async function pressKey(ta: HTMLTextAreaElement, init: KeyboardEventInit) {
    await act(async () => {
      ta.focus();
      const down = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
      ta.dispatchEvent(down);
      if (!down.defaultPrevented) {
        applyNativeTextareaKey(ta, init);
      }
    });
    await flushFrame();
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keyup', { bubbles: true, cancelable: true, ...init }));
    });
    await flushFrame();
  }

  it('harness baseline: onSelect snaps collapsed caret, plain click opens InlineRefPopover, and plain Backspace deletes @img1', async () => {
    const ta = await mount('@img1 /review fefwe.');
    await setSelection(ta, 2, 2);
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([0, 0]);

    const imgHit = Array.from(host.querySelectorAll<HTMLElement>('.prompt-ref-hit')).find(el => el.textContent === '@img1');
    expect(imgHit).toBeTruthy();

    await act(async () => {
      imgHit!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 }));
      imgHit!.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, cancelable: true, button: 0 }));
      imgHit!.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }));
    });
    expect(host.querySelector('[data-palette="widget"]')).not.toBeNull();

    await setSelection(ta, 5, 5);
    await pressKey(ta, { key: 'Backspace' });
    expect(ta.value).toBe('/review fefwe.');
  });

  // (a) No hidden text bleed-through on selection
  it('marks textarea with prompt-input-marked without selection:text-fg-strong when pills are present', async () => {
    const ta = await mount('@img1 /review fefwe.');
    expect(host.querySelector('mark.prompt-img-pill img.prompt-img-pill-thumb')).not.toBeNull();
    expect(ta.classList.contains('selection:text-fg-strong')).toBe(false);
    expect(ta.classList.contains('prompt-input-marked')).toBe(true);
  });

  it('defines transparent selection text fill on .prompt-input-marked::selection in chat.css', () => {
    const css = readFileSync(CHAT_CSS_PATH, 'utf8');
    const match = css.match(/\.prompt-input-marked::selection\s*\{([^}]*)\}/);
    expect(match).not.toBeNull();
    expect(match![1]).toMatch(/(?:^|[;\s])color\s*:\s*transparent\b/);
    expect(match![1]).toMatch(/(?:^|[;\s])-webkit-text-fill-color\s*:\s*transparent\b/);
  });

  // (b) Atomic non-collapsed selection & visual selected state on image pill
  it('expands partial selection [2, 20] atomically to [0, 20] and marks .prompt-img-pill with data-selected', async () => {
    const ta = await mount('@img1 /review fefwe.');
    await setSelection(ta, 2, 20);
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([0, 20]);
    const imgPill = host.querySelector('mark.prompt-img-pill');
    expect(imgPill).not.toBeNull();
    expect(imgPill!.hasAttribute('data-selected')).toBe(true);
  });

  it('expands partial selection [10, 20] inside /review atomically to [6, 20] without marking @img1 selected', async () => {
    const ta = await mount('@img1 /review fefwe.');
    await setSelection(ta, 10, 20);
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([6, 20]);
    const imgPill = host.querySelector('mark.prompt-img-pill');
    expect(imgPill).not.toBeNull();
    expect(imgPill!.hasAttribute('data-selected')).toBe(false);
  });

  // (c) Shift+Click on .prompt-ref-hit pill
  it('extends selection atomically to [0, 20] on Shift+Click of @img1 hit span without opening InlineRefPopover', async () => {
    const ta = await mount('@img1 /review fefwe.');
    await setSelection(ta, 20, 20);
    const imgHit = Array.from(host.querySelectorAll<HTMLElement>('.prompt-ref-hit')).find(el => el.textContent === '@img1');
    expect(imgHit).toBeTruthy();

    await act(async () => {
      if (typeof PointerEvent !== 'undefined') {
        imgHit!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, shiftKey: true }));
      }
      imgHit!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0, shiftKey: true }));
      if (typeof PointerEvent !== 'undefined') {
        imgHit!.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, cancelable: true, button: 0, shiftKey: true }));
      }
      imgHit!.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, cancelable: true, button: 0, shiftKey: true }));
      imgHit!.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0, shiftKey: true }));
    });
    await flushFrame();

    expect([ta.selectionStart, ta.selectionEnd]).toEqual([0, 20]);
    expect(host.querySelector('[data-palette="widget"]')).toBeNull();
  });

  // (d) Atomic right-side space guards on Backspace and Delete
  it('steps caret to 5 on Backspace at @img1 |now without fusing @img1now', async () => {
    const ta = await mount('@img1 now');
    await setSelection(ta, 6, 6);
    await pressKey(ta, { key: 'Backspace' });
    expect(ta.value).toBe('@img1 now');
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([5, 5]);
  });

  it('steps caret to 7 on Backspace at /review |foo without fusing /reviewfoo', async () => {
    const ta = await mount('/review foo');
    await setSelection(ta, 8, 8);
    await pressKey(ta, { key: 'Backspace' });
    expect(ta.value).toBe('/review foo');
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([7, 7]);
  });

  it('steps caret to 8 on Delete at /review| foo without fusing /reviewfoo', async () => {
    const ta = await mount('/review foo');
    await setSelection(ta, 7, 7);
    await pressKey(ta, { key: 'Delete' });
    expect(ta.value).toBe('/review foo');
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([8, 8]);
  });

  // (e) Atomic word-delete & word-selection modifiers
  it.each([
    { label: '@img1|', initial: '@img1', offset: 5 },
    { label: '/review|', initial: '/review', offset: 7 },
  ])('deletes the whole pill on Ctrl+Backspace at $label instead of leaving the sigil', async ({ initial, offset }) => {
    const ta = await mount(initial);
    await setSelection(ta, offset, offset);
    await pressKey(ta, { key: 'Backspace', ctrlKey: true });
    expect(ta.value).toBe('');
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([0, 0]);
  });

  it.each([
    { label: 'Opt+Delete at |@img1 now', initial: '@img1 now', key: { key: 'Delete', altKey: true }, expected: 'now' },
    { label: 'Ctrl+Delete at |@img1 now', initial: '@img1 now', key: { key: 'Delete', ctrlKey: true }, expected: 'now' },
    { label: 'Opt+Delete at |/review foo', initial: '/review foo', key: { key: 'Delete', altKey: true }, expected: 'foo' },
    { label: 'Ctrl+Delete at |/review foo', initial: '/review foo', key: { key: 'Delete', ctrlKey: true }, expected: 'foo' },
  ])('deletes the whole pill on $label', async ({ initial, key, expected }) => {
    const ta = await mount(initial);
    await setSelection(ta, 0, 0);
    await pressKey(ta, key);
    expect(ta.value).toBe(expected);
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([0, 0]);
  });

  it.each([
    { label: 'Opt+Shift+ArrowLeft at @img1|', offset: 5, key: { key: 'ArrowLeft', altKey: true, shiftKey: true }, expected: [0, 5] },
    { label: 'Ctrl+Shift+ArrowLeft at @img1|', offset: 5, key: { key: 'ArrowLeft', ctrlKey: true, shiftKey: true }, expected: [0, 5] },
    { label: 'Opt+Shift+ArrowLeft at /review|', offset: 13, key: { key: 'ArrowLeft', altKey: true, shiftKey: true }, expected: [6, 13] },
    { label: 'Ctrl+Shift+ArrowLeft at /review|', offset: 13, key: { key: 'ArrowLeft', ctrlKey: true, shiftKey: true }, expected: [6, 13] },
  ])('selects the whole pill atomically on $label', async ({ offset, key, expected }) => {
    const ta = await mount('@img1 /review fefwe.');
    await setSelection(ta, offset, offset);
    await pressKey(ta, key);
    expect([ta.selectionStart, ta.selectionEnd]).toEqual(expected);
  });

  // (f) Non-collapsed selection typing adjacent to pill
  it('preserves a separating space when typing over a non-collapsed selection adjacent to @img1', async () => {
    const ta = await mount('hello world @img1');
    await setSelection(ta, 6, 12);
    await pressKey(ta, { key: 'a' });
    expect(ta.value).toBe('hello a @img1');
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([7, 7]);
  });
});
