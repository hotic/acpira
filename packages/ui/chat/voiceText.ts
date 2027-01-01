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

const SHORT: Record<string, string> = { zh: '中', ja: '日', ko: '한' };

// `zh` → 中, `en-US` → EN: enough to tell the user's own few languages apart, the region only where two share a language
export function languageTag(lang: string, all: readonly string[]): string {
  const [code, ...rest] = lang.split('-');
  const shared = all.filter(l => l.split('-')[0] === code).length > 1;
  return shared && rest.length ? `${code}-${rest.at(-1)}`.toUpperCase() : SHORT[code!] ?? code!.toUpperCase();
}

// One CJK character or one word a piece, the punctuation after it kept with it: breaks where the textarea breaks
export const wordPieces = (s: string): string[] => s.match(/[\u2e80-\u9fff][，。、？！：；]?|[^\s\u2e80-\u9fff]+\s*|\s+/g) ?? [];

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
