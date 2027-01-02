import { useCallback, useEffect, useRef, useState } from 'react';

// True while a key belongs to an input method (IME) composition, including the Enter that commits it.
// Chromium (VS Code, Electron) reports that Enter with `isComposing`; WebKit (the desktop app's WKWebView, Safari)
// fires `compositionend` before its keydown, so `isComposing` is already false there and only keyCode 229 tells.
export function imeKey(e: KeyboardEvent): boolean {
  return e.isComposing || e.keyCode === 229;
}

// A pinyin composition shows its syllables split by spaces ("de v in p ro") while the keys typed were "devinpro"; a typed
// space would have picked a candidate, so those spaces are never the user's. Committing raw letters (Shift to switch to
// English with the macOS input method) should insert the keys, but the shown text with its spaces sometimes lands instead.
// Answers the text to put in place of such a commit, or undefined when the commit is anything else: a chosen candidate
// differs from the shown text, and a correct raw commit has no spaces.
export function spacedPinyinCommit(committed: string, shown: string | undefined): string | undefined {
  if (!committed || committed !== shown || !/^[A-Za-z]+(?:[ '][A-Za-z]+)+$/.test(committed) || !committed.includes(' ')) return undefined;
  return committed.replaceAll(' ', '');
}

type Composition = {
  target: EventTarget;
  shown?: string;
  input: 'idle' | 'pending' | 'keyed';
};

function isPinyinTypingKey(e: KeyboardEvent): boolean {
  if (e.ctrlKey || e.metaKey || e.altKey || e.code === 'Space' || e.key === ' ') return false;
  if (/^Key[A-Z]$/.test(e.code) || e.code === 'Quote' || e.code === 'Backspace') return true;
  if (/^[A-Za-z']$/.test(e.key) || e.key === 'Backspace') return true;
  return !e.code && e.key === 'Process';
}

// Applies spacedPinyinCommit to every text field of the page, so the composer, question answers, renames and any
// later field share one fix. The terminal is left alone: xterm reads its own helper textarea's composition.
export function fixSpacedPinyinCommits(doc: Document = document): void {
  // macOS Dictation also uses composition events for plain English phrases, but without typing keydowns. Requiring a
  // typing keydown followed by a later compositionupdate handles both Chromium (keydown -> compositionupdate) and WebKit
  // (compositionupdate -> keydown, where the first key's keydown precedes the second key's compositionupdate) while
  // leaving dictation and a trailing stop key untouched.
  let active: Composition | undefined;
  doc.addEventListener('compositionstart', e => {
    active = e.target ? { target: e.target, input: 'idle' } : undefined;
  }, true);
  doc.addEventListener('keydown', e => {
    if (active && e.target === active.target && active.input === 'idle' && isPinyinTypingKey(e)) {
      active.input = 'pending';
    }
  }, true);
  doc.addEventListener('compositionupdate', e => {
    if (!active && e.target) active = { target: e.target, input: 'idle' };
    if (!active || e.target !== active.target) return;
    active.shown = e.data;
    if (active.input === 'pending') active.input = 'keyed';
  }, true);
  doc.addEventListener('compositionend', e => {
    const ended = active && e.target === active.target ? active : undefined;
    active = undefined;
    if (ended?.input !== 'keyed') return;
    const data = e.data;
    const fixed = spacedPinyinCommit(data, ended.shown);
    const el = e.target;
    if (fixed === undefined || !(el instanceof HTMLTextAreaElement || el instanceof HTMLInputElement) || el.closest('.xterm')) return;
    // After the commit settles: WebKit fires compositionend before the input that inserts the text
    setTimeout(() => {
      // selectionStart is null on input types without a caret (number, email), which never take pinyin anyway
      if (el.selectionStart === null || el.selectionStart !== el.selectionEnd) return;
      const end = el.selectionStart;
      const start = end - data.length;
      if (start < 0 || el.value.slice(start, end) !== data) return;
      el.setSelectionRange(start, end);
      // insertText keeps the native undo stack and fires input, so a controlled value follows through onChange
      if (!doc.execCommand('insertText', false, fixed)) el.setSelectionRange(end, end);
    }, 0);
  }, true);
}

// Window after an IME clears its marked text before inserting the committed text: covers both synchronous same-tick
// pairs and cross-IPC macOS third-party IME commits while still letting a real Esc / Backspace cancel settle quickly.
export const IME_EMPTY_SETTLE_MS = 120;

export interface ImeEmptyHold {
  holding: boolean;
  onCompositionStart: () => void;
  onCompositionEnd: () => void;
  onBlur: () => void;
  onTextChange: (nextValue: string, nativeEvent?: Event) => void;
}

// Holds the composer's non-empty toolbar state across the transient empty `input` emitted by CJK IMEs when they replace
// marked text with committed text, so mic <-> send transitions and MetalRing never tear down and replay on commit.
export function useImeEmptyHold(hasText: boolean, resetKey?: string): ImeEmptyHold {
  const [holding, setHolding] = useState(false);
  const [lastReset, setLastReset] = useState(resetKey);
  const composing = useRef(false);
  const endedAt = useRef(-Infinity);
  const hadText = useRef(hasText);
  const holdingRef = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);

  if (resetKey !== lastReset) {
    setLastReset(resetKey);
    clearTimeout(timer.current);
    timer.current = undefined;
    composing.current = false;
    endedAt.current = -Infinity;
    holdingRef.current = false;
    if (holding) setHolding(false);
  } else if (holding && hasText) {
    clearTimeout(timer.current);
    timer.current = undefined;
    holdingRef.current = false;
    setHolding(false);
  }
  hadText.current = hasText;

  useEffect(() => () => { clearTimeout(timer.current); }, []);

  const clear = useCallback(() => {
    clearTimeout(timer.current);
    timer.current = undefined;
    holdingRef.current = false;
    setHolding(false);
  }, []);

  const arm = useCallback(() => {
    clearTimeout(timer.current);
    holdingRef.current = true;
    setHolding(true);
    timer.current = setTimeout(() => {
      timer.current = undefined;
      holdingRef.current = false;
      setHolding(false);
    }, IME_EMPTY_SETTLE_MS);
  }, []);

  const onCompositionStart = useCallback(() => {
    composing.current = true;
  }, []);

  const onCompositionEnd = useCallback(() => {
    composing.current = false;
    endedAt.current = performance.now();
    // Re-arm when an empty input already landed mid-composition so a post-compositionend insert still gets the window.
    if (holdingRef.current) arm();
  }, [arm]);

  const onBlur = useCallback(() => {
    if (!composing.current) return;
    composing.current = false;
    endedAt.current = performance.now();
    if (holdingRef.current) arm();
  }, [arm]);

  const onTextChange = useCallback((nextValue: string, nativeEvent?: Event) => {
    const nextHasText = nextValue.trim().length > 0;
    const prevHasText = hadText.current;
    hadText.current = nextHasText;
    if (nextHasText) {
      if (holdingRef.current) clear();
      return;
    }
    const input = nativeEvent as InputEvent | undefined;
    const fromIme = composing.current
      || !!input?.isComposing
      || input?.inputType === 'deleteCompositionText'
      || input?.inputType === 'insertCompositionText'
      || performance.now() - endedAt.current < IME_EMPTY_SETTLE_MS;
    if (fromIme && (prevHasText || holdingRef.current)) arm();
  }, [arm, clear]);

  return { holding, onCompositionStart, onCompositionEnd, onBlur, onTextChange };
}
