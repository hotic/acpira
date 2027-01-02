// What was typed so far, as a range of the field. Text at that range that is no longer it was changed or sent meanwhile
export interface Spoken { at: number; text: string }

export const stillThere = (value: string, spoken: Spoken) => value.slice(spoken.at, spoken.at + spoken.text.length) === spoken.text;

const CJK = /[\u2e80-\u9fff\uf900-\ufaff\uff00-\uffef]/;

// Spoken after a word, the text starts with a space (not after or before CJK, which is written without)
export function leadIn(before: string, text: string): string {
  const last = before.at(-1);
  return last && text && !/\s/.test(last) && !CJK.test(last) && !CJK.test(text[0]!) ? ` ${text}` : text;
}

// The part of `next` that differs from `prev`: only that is typed, so words already in place keep still and the field's
// undo joins what follows on. Whole characters: a surrogate pair is never split
export function changedTail(prev: string, next: string): { keep: number; text: string } {
  let keep = 0;
  while (keep < prev.length && keep < next.length && prev[keep] === next[keep]) keep++;
  if (keep > 0 && /[\ud800-\udbff]/.test(next[keep - 1]!)) keep--;
  return { keep, text: next.slice(keep) };
}

// One CJK character or one word a piece, the punctuation after it kept with it: breaks where the textarea breaks
export const wordPieces = (s: string): string[] => s.match(/[\u2e80-\u9fff][，。、？！：；]?|[^\s\u2e80-\u9fff]+\s*|\s+/g) ?? [];

// A piece as it stands in the field. `id` outlives a change around it, so a word still said never moves on its own account.
// `how` it came: newly spoken words rise, one at a time (`delay`), one put in between just appears. Heard differently, it
// turns from `was` into the other where it is, be that on its way up
export interface Live { id: number; text: string; how: 'rise' | 'fade'; was?: string; delay: number }

// Words that arrive together come up one after another, all of them under way before the next result (~330 ms)
const WORD_STEP_MS = 45;
const WORDS_WITHIN_MS = 200;

export const splitMark = (piece: string): [word: string, mark: string] => {
  const word = piece.replace(/[\s，。、？！：；,.?!:;]+$/, '') || piece;
  return [word, piece.slice(word.length)];
};
const wordOf = (piece: string) => splitMark(piece)[0];

// The pieces on show carried over to what is said now. What both have in common, in order, keeps its element; a mark
// that came or went after a word does not make it another word
export function followWords(prev: readonly Live[], words: readonly string[]): Live[] {
  let id = prev.reduce((max, p) => Math.max(max, p.id), 0);
  // Longest common run of words, from the ends: row i, column j holds its length for prev[i..], words[j..]
  const a = prev.map(p => wordOf(p.text)), b = words.map(wordOf);
  const common = Array.from({ length: a.length + 1 }, () => new Uint16Array(b.length + 1));
  for (let i = a.length - 1; i >= 0; i--) for (let j = b.length - 1; j >= 0; j--) {
    common[i]![j] = a[i] === b[j] ? common[i + 1]![j + 1]! + 1 : Math.max(common[i + 1]![j]!, common[i]![j + 1]!);
  }
  const out: Live[] = [];
  let i = 0, j = 0;
  while (j < words.length) {
    if (i < a.length && a[i] === b[j]) { const p = prev[i++]!, text = words[j++]!; out.push(p.text === text ? p : { ...p, text }); continue; }
    // Up to the next word both have: one for one as far as they go, then what is left over
    let toI = i, toJ = j;
    while (toI < a.length && toJ < b.length && a[toI] !== b[toJ]) { if (common[toI + 1]![toJ]! >= common[toI]![toJ + 1]!) toI++; else toJ++; }
    if (toI >= a.length || toJ >= b.length) { toI = a.length; toJ = b.length; }
    const extra = toJ - j - (toI - i);
    const step = Math.min(WORD_STEP_MS, WORDS_WITHIN_MS / Math.max(1, extra));
    for (let n = 0; j < toJ; j++) {
      const old = i < toI ? prev[i++] : undefined, text = words[j]!;
      if (old) out.push({ ...old, text, was: wordOf(old.text) });
      else if (toJ === b.length) out.push({ id: ++id, text, how: 'rise', delay: Math.round(n++ * step) });
      else out.push({ id: ++id, text, how: 'fade', delay: 0 });
    }
    i = toI;
  }
  return out;
}

const NAME = /^[\p{L}_$][\p{L}\p{N}_$.\-/]*$/u;
const MAX_AUTO_WORDS = 60;

// Names the recognizer is told about beside the user's own words: the workspace, the agents and what the last replies
// call things (`useEffect`, `Composer.tsx`). Only names it could not guess: a plain lower-case word is no news to it
export function autoWords({ cwd, agents, replies }: { cwd: string; agents: readonly string[]; replies: readonly string[] }): string[] {
  const out = new Map<string, string>();
  const add = (word: string) => {
    if (out.size < MAX_AUTO_WORDS && word.length > 1 && word.length <= 40 && !out.has(word.toLowerCase())) out.set(word.toLowerCase(), word);
  };
  add(cwd.split(/[\\/]/).filter(Boolean).at(-1) ?? '');
  agents.forEach(add);
  for (const reply of replies) {
    for (const [, code] of reply.matchAll(/(?<!`)`([^`\n]+)`(?!`)/g)) {
      const name = code!.trim().replace(/\(\)?$/, '');
      if (!NAME.test(name)) continue;
      const base = name.split('/').at(-1)!;
      if (/[A-Z_$.\-\d]/.test(base)) add(base.replace(/\.[a-z]{1,5}$/, ''));
    }
  }
  return [...out.values()];
}
