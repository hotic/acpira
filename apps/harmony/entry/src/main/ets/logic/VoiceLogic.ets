// Pure logic for phone voice input (apps/ios Chat/DictationText.swift + VoiceDraft.swift VoiceFlow):
// incremental transcript assembly, CJK-aware spacing, language matching, stable word diffing and bubble layout,
// PCM loudness metering and 1280-byte chunk framing for HarmonyOS Core Speech Kit.

/** One word positioned in the floating voice bubble. Mutated in place on kept identities so ArkUI V2 ForEach
 *  preserves mounted word views without replaying their entrance animation on mid-sentence edits. */
@ObservedV2
export class VoiceWord {
  readonly id: number;
  /** True only for words newly appended past the previous tail; middle insertions fade in place. */
  readonly rises: boolean;
  @Trace text: string;
  @Trace x: number = 0;
  @Trace y: number = 0;
  @Trace width: number = 0;
  @Trace height: number = 0;
  @Trace visible: boolean = true;

  constructor(id: number, text: string, rises: boolean) {
    this.id = id;
    this.text = text;
    this.rises = rises;
  }
}

export interface VoiceLayout {
  words: VoiceWord[];
  width: number;
  height: number;
}

const USUAL_LOCALES: Map<string, string> = new Map<string, string>([
  ['en', 'en-US'],
  ['es', 'es-ES'],
  ['fr', 'fr-FR'],
  ['de', 'de-DE'],
  ['pt', 'pt-BR']
]);

function isWhitespaceCode(code: number): boolean {
  return code === 0x20 || code === 0x09 || code === 0x0a || code === 0x0d || code === 0x3000 || code === 0x00a0;
}

/** CJK Unified Ideographs, extensions and full-width forms written without spaces between words. */
export function isUnspacedCode(code: number): boolean {
  return (code >= 0x2e80 && code <= 0x9fff) ||
    (code >= 0xf900 && code <= 0xfaff) ||
    (code >= 0xff00 && code <= 0xffef) ||
    (code >= 0x20000 && code <= 0x3ffff);
}

function firstCodePoint(s: string): number {
  return s.length > 0 ? (s.codePointAt(0) ?? 0) : 0;
}

function lastCodePoint(s: string): number {
  if (s.length === 0) return 0;
  const last = s.charCodeAt(s.length - 1);
  if (last >= 0xdc00 && last <= 0xdfff && s.length >= 2) {
    const prev = s.charCodeAt(s.length - 2);
    if (prev >= 0xd800 && prev <= 0xdbff) {
      return ((prev - 0xd800) << 10) + (last - 0xdc00) + 0x10000;
    }
  }
  return last;
}

/** `text` as it goes after `before`: with a space, except in CJK, which is written without. */
export function leadIn(before: string, text: string): string {
  if (before.length === 0 || text.length === 0) return text;
  const last = lastCodePoint(before);
  const first = firstCodePoint(text);
  if (isWhitespaceCode(last) || isWhitespaceCode(first) || isUnspacedCode(last) || isUnspacedCode(first)) {
    return text;
  }
  return ` ${text}`;
}

export interface DictatedInsert {
  text: string;
  caret: number;
}

const TRAILING_PUNCT: string = ',.?!:;)]}"\'，。、？！：；…》」』）】”’';

/** Inserts dictated `spoken` into `draft` across `[start, end)`, preserving CJK/Latin spacing and trailing punctuation. */
export function insertDictated(draft: string, start: number, end: number, spoken: string): DictatedInsert {
  const s = Math.max(0, Math.min(start, draft.length));
  const e = Math.max(s, Math.min(end, draft.length));
  const before = draft.slice(0, s);
  const after = draft.slice(e);
  const piece = leadIn(before, spoken);
  let trail = '';
  if (after.length > 0 && piece.length > 0) {
    const last = lastCodePoint(piece);
    const first = firstCodePoint(after);
    if (!isWhitespaceCode(last) && !isWhitespaceCode(first) &&
      !TRAILING_PUNCT.includes(after[0]) && !isUnspacedCode(last) && !isUnspacedCode(first)) {
      trail = ' ';
    }
  }
  return { text: before + piece + trail + after, caret: s + piece.length };
}

/**
 * The text of one dictation (apps/ios DictationText.swift). Recognition engines restart per utterance after a pause,
 * so each finished utterance is kept and the next continues it; a recognizer repeating everything so far is taken at
 * its word without doubling.
 */
export class DictationText {
  private done: string = '';
  private live: string = '';

  get text(): string {
    return this.done + leadIn(this.done, this.live);
  }

  reset(): void {
    this.done = '';
    this.live = '';
  }

  /** `last`: final result of the whole session, which may repeat the last committed utterance or be empty. */
  update(raw: string, utteranceEnd: boolean, last: boolean): void {
    const result = raw.trim();
    if (result.length === 0 || (last && this.live.length === 0 && this.done.endsWith(result))) {
      return;
    }
    if (this.done.length > 0 && result.startsWith(this.done)) {
      this.done = '';
    }
    this.live = result;
    if (utteranceEnd) {
      this.done = this.text;
      this.live = '';
    }
  }
}

/**
 * The user's system languages the recognizer supports, in preferred order, one per language.
 * `preferred`: system tags (`en-US`, `zh-Hans-CN`), `supported`: recognizer tags (`en-US`, `zh-CN`).
 */
export function matchLanguages(preferred: string[], supported: string[]): string[] {
  const norm = supported.map((s: string): string => s.replace(/_/g, '-')).sort();
  const out: string[] = [];
  for (let p = 0; p < preferred.length; p++) {
    const id = preferred[p].replace(/_/g, '-');
    const parts = id.split('-').filter((part: string): boolean => part.length > 0);
    if (parts.length === 0) continue;
    const code = parts[0].toLowerCase();
    const region = parts.length > 1 ? parts[parts.length - 1].toUpperCase() : undefined;
    const tries: string[] = [];
    if (code === 'zh') {
      const traditional = parts.some((part: string): boolean => part.toLowerCase() === 'hant') ||
        region === 'TW' || region === 'HK' || region === 'MO';
      tries.push(!traditional ? 'zh-CN' : region === 'HK' ? 'zh-HK' : 'zh-TW');
    }
    tries.push(id);
    if (region !== undefined) {
      tries.push(`${code}-${region}`);
    }
    const usual = USUAL_LOCALES.get(code);
    if (usual !== undefined) {
      tries.push(usual);
    }
    let hit: string | undefined = undefined;
    for (let tIdx = 0; tIdx < tries.length; tIdx++) {
      const candidate = tries[tIdx].toLowerCase();
      const found = norm.find((s: string): boolean => s.toLowerCase() === candidate);
      if (found !== undefined) {
        hit = found;
        break;
      }
    }
    if (hit === undefined) {
      hit = norm.find((s: string): boolean => (s.split('-')[0] ?? '').toLowerCase() === code);
    }
    if (hit !== undefined && !out.includes(hit)) {
      out.push(hit);
    }
  }
  return out;
}

function isWordChar(ch: string, code: number): boolean {
  if (code >= 0x30 && code <= 0x39) return true; // 0-9
  if ((code >= 0x41 && code <= 0x5a) || (code >= 0x61 && code <= 0x7a)) return true; // A-Z a-z
  if (code === 0x5f || code === 0x27 || code === 0x2019) return true; // _ ' ’
  // Extended Latin, Cyrillic, Greek, Arabic, Hangul, Kana letters/numbers
  if ((code >= 0x00c0 && code <= 0x024f) || (code >= 0x0370 && code <= 0x052f) ||
    (code >= 0x0600 && code <= 0x06ff) || (code >= 0xac00 && code <= 0xd7af)) {
    return true;
  }
  return false;
}

function isCjkIdeograph(code: number): boolean {
  return (code >= 0x3040 && code <= 0x30ff) ||
    (code >= 0x3400 && code <= 0x9fff) ||
    (code >= 0xf900 && code <= 0xfaff) ||
    (code >= 0x20000 && code <= 0x3ffff);
}

/**
 * Splits dictated text into visual word tokens with trailing punctuation and spaces attached to the preceding word,
 * so punctuation never starts a line on its own. CJK characters split per character so mid-sentence insertions or
 * single-character ASR corrections keep every surrounding character stable without re-animating.
 */
export function splitVoiceWords(text: string): string[] {
  const out: string[] = [];
  let i = 0;
  const n = text.length;
  const appendGap = (gap: string): void => {
    if (gap.length === 0) return;
    if (out.length === 0) {
      out.push(gap);
    } else {
      out[out.length - 1] = out[out.length - 1] + gap;
    }
  };
  let gapStart = 0;
  while (i < n) {
    const code = text.codePointAt(i) ?? text.charCodeAt(i);
    const step = code > 0xffff ? 2 : 1;
    const ch = text.slice(i, i + step);
    if (isCjkIdeograph(code)) {
      appendGap(text.slice(gapStart, i));
      out.push(ch);
      i += step;
      gapStart = i;
    } else if (isWordChar(ch, code)) {
      appendGap(text.slice(gapStart, i));
      const start = i;
      i += step;
      while (i < n) {
        const nextCode = text.codePointAt(i) ?? text.charCodeAt(i);
        const nextStep = nextCode > 0xffff ? 2 : 1;
        const nextCh = text.slice(i, i + nextStep);
        if (!isWordChar(nextCh, nextCode)) break;
        i += nextStep;
      }
      out.push(text.slice(start, i));
      gapStart = i;
    } else {
      i += step;
    }
  }
  appendGap(text.slice(gapStart, n));
  return out;
}

const STRIP_MARKS: RegExp = /^[\s.,!?;:'"()\[\]{}<>、，。！？；：（）【】《》“”‘’—–\-…·]+|[\s.,!?;:'"()\[\]{}<>、，。！？；：（）【】《》“”‘’—–\-…·]+$/g;

function wordKey(word: string): string {
  return word.replace(STRIP_MARKS, '');
}

/**
 * Matches each recognition update against previous words using trimmed LCS diff (apps/ios VoiceFlow.follow).
 * - Unchanged words keep their existing `VoiceWord` instance (and stable `id`) so ArkUI never replays their entrance.
 * - Punctuation/spacing edits update `word.text` in place on the same `id`.
 * - Replacements in a gap reuse the existing `VoiceWord` for an in-place crossfade.
 * - Mid-sentence insertions get `rises = false` so they fade in place once surrounding words glide aside.
 * - Only words newly appended past the previous tail get `rises = true`.
 */
export function followVoiceWords(previous: VoiceWord[], text: string, nextId: () => number): VoiceWord[] {
  const next = splitVoiceWords(text);
  if (next.length === 0) return [];
  if (previous.length === 0) {
    return next.map((w: string): VoiceWord => new VoiceWord(nextId(), w, true));
  }

  const prevKeys: string[] = previous.map((w: VoiceWord): string => wordKey(w.text));
  const nextKeys: string[] = next.map((w: string): string => wordKey(w));

  // Trim unchanged prefix and suffix before running LCS so live streaming updates stay tiny and fast.
  let prefix = 0;
  const minLen = Math.min(prevKeys.length, nextKeys.length);
  while (prefix < minLen && prevKeys[prefix] === nextKeys[prefix]) {
    prefix++;
  }
  let suffix = 0;
  while (suffix < minLen - prefix &&
    prevKeys[prevKeys.length - 1 - suffix] === nextKeys[nextKeys.length - 1 - suffix]) {
    suffix++;
  }

  const prevMidLen = prevKeys.length - prefix - suffix;
  const nextMidLen = nextKeys.length - prefix - suffix;
  const removed: boolean[] = new Array<boolean>(previous.length).fill(false);
  const inserted: boolean[] = new Array<boolean>(next.length).fill(false);

  if (prevMidLen > 0 && nextMidLen > 0) {
    // Standard LCS table on the changed middle slice.
    const cols = nextMidLen + 1;
    const dp: Int32Array = new Int32Array((prevMidLen + 1) * cols);
    for (let a = prevMidLen - 1; a >= 0; a--) {
      for (let b = nextMidLen - 1; b >= 0; b--) {
        if (prevKeys[prefix + a] === nextKeys[prefix + b]) {
          dp[a * cols + b] = dp[(a + 1) * cols + (b + 1)] + 1;
        } else {
          const down = dp[(a + 1) * cols + b];
          const right = dp[a * cols + (b + 1)];
          dp[a * cols + b] = down >= right ? down : right;
        }
      }
    }
    let a = 0;
    let b = 0;
    while (a < prevMidLen || b < nextMidLen) {
      if (a < prevMidLen && b < nextMidLen && prevKeys[prefix + a] === nextKeys[prefix + b]) {
        a++;
        b++;
      } else if (b < nextMidLen && (a === prevMidLen || dp[a * cols + (b + 1)] >= dp[(a + 1) * cols + b])) {
        inserted[prefix + b] = true;
        b++;
      } else {
        removed[prefix + a] = true;
        a++;
      }
    }
  } else {
    for (let a = 0; a < prevMidLen; a++) {
      removed[prefix + a] = true;
    }
    for (let b = 0; b < nextMidLen; b++) {
      inserted[prefix + b] = true;
    }
  }

  const out: VoiceWord[] = [];
  let i = 0;
  for (let j = 0; j < next.length; j++) {
    const wordText = next[j];
    if (!inserted[j]) {
      while (i < previous.length && removed[i]) {
        i++;
      }
    } else if (i >= previous.length || !removed[i]) {
      out.push(new VoiceWord(nextId(), wordText, i === previous.length));
      continue;
    }
    const kept = previous[i];
    i++;
    if (kept.text !== wordText) {
      kept.text = wordText;
    }
    out.push(kept);
  }
  return out;
}

/**
 * Lays out words into the bubble, wrapping inside `room` and keeping at most `lines` visible lines
 * (earlier lines shift above `padY` with `visible = false`). Mutates `VoiceWord` geometry in place.
 */
export function layoutVoiceWords(
  words: VoiceWord[],
  room: number,
  lineHeight: number,
  padX: number,
  padY: number,
  lines: number,
  measure: (text: string) => number
): VoiceLayout {
  if (words.length === 0) {
    return { words: [], width: 0, height: 0 };
  }
  const inner = Math.max(1, room - padX * 2);
  let x = 0;
  let row = 0;
  let widest = 0;
  for (let i = 0; i < words.length; i++) {
    const word = words[i];
    const w = measure(word.text);
    const trimmed = word.text.trimEnd();
    const ink = trimmed.length === word.text.length ? w : measure(trimmed);
    if (x > 0 && x + ink > inner) {
      x = 0;
      row++;
    }
    word.x = padX + x;
    word.y = padY + row * lineHeight;
    word.width = w;
    word.height = lineHeight;
    if (x + ink > widest) {
      widest = x + ink;
    }
    x += w;
  }
  const over = Math.max(0, row + 1 - lines);
  if (over > 0) {
    const shift = over * lineHeight;
    for (let i = 0; i < words.length; i++) {
      words[i].y -= shift;
    }
  }
  for (let i = 0; i < words.length; i++) {
    words[i].visible = words[i].y >= padY - 0.5;
  }
  return {
    words: words,
    width: Math.ceil(widest) + padX * 2,
    height: (row + 1 - over) * lineHeight + padY * 2
  };
}

/** 0 at a quiet room's -50 dB, 1 at a raised voice's -12 dB (16-bit signed little-endian mono PCM). */
export function pcm16Loudness(bytes: Uint8Array): number {
  const sampleCount = Math.floor(bytes.byteLength / 2);
  if (sampleCount <= 0) return 0;
  const view = new DataView(bytes.buffer, bytes.byteOffset, sampleCount * 2);
  let sumSq = 0;
  for (let i = 0; i < sampleCount; i++) {
    const sample = view.getInt16(i * 2, true) / 32768;
    sumSq += sample * sample;
  }
  const power = Math.max(sumSq / sampleCount, 1e-12);
  const db = 10 * Math.log10(power);
  const quiet = -50;
  const loud = -12;
  return Math.min(1, Math.max(0, (db - quiet) / (loud - quiet)));
}

export const LEXICON_MIN_LEN: number = 2;
export const LEXICON_MAX_LEN: number = 20;
export const LEXICON_MAX_COUNT: number = 200;

function codePointCount(text: string): number {
  let count = 0;
  for (let i = 0; i < text.length; ) {
    const code = text.codePointAt(i) ?? text.charCodeAt(i);
    i += code > 0xffff ? 2 : 1;
    count++;
  }
  return count;
}

/** Filters and deduplicates session hotwords for CoreSpeechKit `sessionGeneralLexicon` (length 2..20, max 200). */
export function normalizeVoiceLexicon(words: string[]): string[] {
  const seen: Set<string> = new Set<string>();
  const out: string[] = [];
  for (let i = 0; i < words.length && out.length < LEXICON_MAX_COUNT; i++) {
    const term = words[i].trim();
    if (term.length === 0 || seen.has(term)) continue;
    const len = codePointCount(term);
    if (len < LEXICON_MIN_LEN || len > LEXICON_MAX_LEN) continue;
    seen.add(term);
    out.push(term);
  }
  return out;
}

/** Frames arbitrary PCM buffers into fixed-size chunks required by HarmonyOS CoreSpeechKit `writeAudio` (1280 B = 40 ms at 16 kHz mono S16LE). */
export class PcmChunker {
  readonly chunkSize: number;
  private carry: Uint8Array = new Uint8Array(0);

  constructor(chunkSize: number = 1280) {
    this.chunkSize = chunkSize;
  }

  push(data: Uint8Array): Uint8Array[] {
    if (data.byteLength === 0) return [];
    const merged = new Uint8Array(this.carry.byteLength + data.byteLength);
    if (this.carry.byteLength > 0) {
      merged.set(this.carry, 0);
    }
    merged.set(data, this.carry.byteLength);
    const out: Uint8Array[] = [];
    let offset = 0;
    while (offset + this.chunkSize <= merged.byteLength) {
      out.push(merged.slice(offset, offset + this.chunkSize));
      offset += this.chunkSize;
    }
    this.carry = offset < merged.byteLength ? merged.slice(offset) : new Uint8Array(0);
    return out;
  }

  /** Zero-pads any trailing partial frame so the recognizer hears the final milliseconds before `finish()`. */
  flushPadded(): Uint8Array | undefined {
    if (this.carry.byteLength === 0) return undefined;
    const out = new Uint8Array(this.chunkSize);
    out.set(this.carry, 0);
    this.carry = new Uint8Array(0);
    return out;
  }

  reset(): void {
    this.carry = new Uint8Array(0);
  }
}
