import { createHighlighterCore, type GrammarState, type ThemedToken } from 'shiki/core';
import { createJavaScriptRegexEngine, defaultJavaScriptRegexConstructor } from 'shiki/engine/javascript';
import type { CodeTheme, CodeToken, Language } from './codeLanguage';

// The highlighter runs in the highlighting worker only (`codeDiff.worker.ts`); the page asks it through `diffHighlight.ts`
// and takes its grammar answers from `codeLanguage.ts`, which these re-exports keep reachable from here
export { codeLanguage, fenceLanguage, type CodeTheme, type CodeToken, type Language } from './codeLanguage';

const grammars = {
  python: () => import('shiki/langs/python.mjs'),
  tsx: () => import('shiki/langs/tsx.mjs'),
  typescript: () => import('shiki/langs/typescript.mjs'),
  javascript: () => import('shiki/langs/javascript.mjs'),
  jsx: () => import('shiki/langs/jsx.mjs'),
  json: () => import('shiki/langs/json.mjs'),
  jsonc: () => import('shiki/langs/jsonc.mjs'),
  css: () => import('shiki/langs/css.mjs'),
  html: () => import('shiki/langs/html.mjs'),
  shellscript: () => import('shiki/langs/shellscript.mjs'),
  yaml: () => import('shiki/langs/yaml.mjs'),
  markdown: () => import('shiki/langs/markdown.mjs'),
  rust: () => import('shiki/langs/rust.mjs'),
  go: () => import('shiki/langs/go.mjs'),
  sql: () => import('shiki/langs/sql.mjs'),
} satisfies Record<Language, () => Promise<unknown>>;

// JavaScriptCore (WKWebView, WebKitGTK) compiles the `v`-flag regexes of the default target slowly: every grammar rule
// cost a long pause on its first use, and a first 20-line TypeScript file took ~0.9 s to colour. Its `u`-flag (ES2018)
// regexes compile at once and give the same tokens. V8 is the other way round (ES2018 regexes run up to 2.6x slower
// there), so Chromium hosts keep the default; a pattern ES2018 cannot express keeps it too
const agent = globalThis.navigator?.userAgent ?? '';
const javaScriptCore = /AppleWebKit/.test(agent) && !/Chrom|Edg/.test(agent);
const regexConstructor = (pattern: string) => {
  try {
    return defaultJavaScriptRegexConstructor(pattern, { target: 'ES2018' });
  } catch {
    return defaultJavaScriptRegexConstructor(pattern);
  }
};
const getHighlighter = () => highlighter ??= createHighlighterCore({
  themes: [import('shiki/themes/dark-plus.mjs'), import('shiki/themes/light-plus.mjs')],
  langs: [],
  engine: createJavaScriptRegexEngine(javaScriptCore ? { regexConstructor } : {}),
});
let highlighter: ReturnType<typeof createHighlighterCore> | undefined;
const loading = new Map<Language, Promise<void>>();
function sourceLines(text: string): string[] {
  if (!text) return [];
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  if (lines.at(-1) === '') lines.pop();
  return lines;
}

// The default foreground of light-plus and dark-plus matches the shell's own --fg-1, so a token in it renders as a plain
// text node, without a span or an inline style
const DEFAULT_COLOR: Record<CodeTheme, string> = { light: '#000000', dark: '#D4D4D4' };

// Merge adjacent tokens on a line that share a colour (absorbing pure-whitespace tokens into their neighbour, since
// whitespace has no ink) so each line mounts far fewer DOM nodes and text runs.
function mergeTokens(line: ThemedToken[], theme: CodeTheme): CodeToken[] {
  const out: CodeToken[] = [];
  for (const { content: text, color: raw } of line) {
    if (!text) continue;
    const prev = out[out.length - 1];
    if (prev && !/\S/.test(text)) {
      prev.text += text;
      continue;
    }
    const color = raw && raw.toUpperCase() !== DEFAULT_COLOR[theme] ? raw : undefined;
    if (prev && prev[theme] === color) prev.text += text;
    else out.push(color ? { text, [theme]: color } : { text });
  }
  return out;
}

const THEMES: Record<CodeTheme, string> = { light: 'light-plus', dark: 'dark-plus' };
// A long source holds the worker for seconds (a 90 KB TSX file takes over a second), so with `pause` it is tokenized in
// slices of about SLICE_MS, the grammar state carried from one slice to the next (the same tokens as one pass, and a slice
// costs next to nothing beyond its lines). Slices are measured in characters, which a line's cost follows where a count of
// lines does not (a blank line costs nothing), and grow at most twofold from one to the next: sized by lines, a run of
// blank lines sized the slice after it to the rest of a dense file, which held the worker for seconds. A blank line costs
// nothing and a line past MAX_LINE is skipped, so neither takes part in a slice's rate: counted, a 50 KB first line grew
// the next slice to 100 KB of dense code (half a second in V8), and a run of blank lines doubled the budget slice after
// slice. `pause` is
// awaited after every slice, the last one too (a diff's many short hunks are one request): the worker takes its queued
// messages in there once its run has gone a turn's time, and it throws to end the run. `progress` sees the lines
// tokenized so far after each slice but the last
const SLICE_MS = 8;
const FIRST_SLICE = 512;
// Lines this long (minified code, one-line JSON) stay plain, as in VS Code: shiki stops a line at its time limit and gives
// the rest the last token's colour, after holding the worker for a second, and the row filled with spans
const MAX_LINE = 20_000;

// Grammar identity changes when Shiki loads a lazy embedded language (e.g. inside Markdown).
interface CodePrefix { grammar: object; theme: CodeTheme; source: string; lines: CodeToken[][]; state: GrammarState }
export type CodePrefixCache = CodePrefix[] & { idleTimer?: ReturnType<typeof setTimeout> };
const MAX_PREFIXES = 16;
const MAX_HISTORY_CHARS = 256 * 1024;
const PREFIX_IDLE_MS = 5_000;

async function loadGrammar(language: Language) {
  const h = await getHighlighter();
  let task = loading.get(language);
  if (!task) { task = h.loadLanguage(grammars[language]()); loading.set(language, task); }
  await task;
  return h;
}

async function tokenizeLinesRange(
  h: Awaited<ReturnType<typeof createHighlighterCore>>,
  lines: string[],
  from: number,
  to: number,
  language: Language,
  theme: CodeTheme,
  initialState: GrammarState | undefined,
  pause?: () => Promise<void>,
  progress?: (lines: readonly CodeToken[][]) => void,
  out: CodeToken[][] = [],
  checkpointLimit?: number,
): Promise<{ out: CodeToken[][]; state: GrammarState | undefined; failedState: boolean }> {
  let state = initialState;
  for (let at = from, budget = FIRST_SLICE; at < to;) {
    const started = performance.now();
    // The slice: whole lines up to `budget` characters, at least one; `tokenized` leaves out blank lines and lines past
    // MAX_LINE
    let end = at;
    let chars = 0;
    let tokenized = 0;
    // Stop just before the unfinished line to take its incoming grammar state.
    const limit = checkpointLimit !== undefined && at < checkpointLimit ? checkpointLimit : to;
    while (end < limit && (end === at || chars < budget)) {
      const size = lines[end++]!.length + 1;
      chars += size;
      if (size <= MAX_LINE && /\S/.test(lines[end - 1]!)) tokenized += size;
    }
    const tokens = h.codeToTokensBase(lines.slice(at, end).join('\n'), { lang: language, theme: THEMES[theme], grammarState: state, tokenizeMaxLineLength: MAX_LINE });
    for (const line of tokens) out.push(mergeTokens(line, theme));
    at = end;
    if (at < to || checkpointLimit !== undefined) {
      state = h.getLastGrammarState(tokens);
      if (checkpointLimit !== undefined && !state && at < to) {
        return { out, state: undefined, failedState: true };
      }
    }
    if (at < to) {
      // A slice of blank or skipped lines alone says nothing of the rate, and keeps the budget
      if (tokenized) budget = Math.max(1, Math.min(budget * 2, Math.round(tokenized * SLICE_MS / Math.max(1, performance.now() - started))));
      progress?.(out);
    }
    await pause?.();
  }
  return { out, state, failedState: false };
}

// Tokenize each complete side before diffing so multiline strings and comments
// keep their grammar state across line boundaries and omitted context. `theme`: the scheme whose colours the tokens get
export async function tokenizeCode(text: string, language: Language | null, theme: CodeTheme, pause?: () => Promise<void>,
  progress?: (lines: readonly CodeToken[][]) => void, prefixes?: CodePrefixCache): Promise<CodeToken[][]> {
  return (await tokenizeCodeInternal(text, language, theme, 0, pause, progress, prefixes)).lines;
}

// Like tokenizeCode, but when `fromLine > 0` and the prefix cache hits on the same grammar identity, returns only lines
// starting at `fromLine` so streaming fences avoid O(N^2) worker postMessage structured-cloning.
export async function tokenizeCodeIncremental(
  text: string,
  language: Language | null,
  theme: CodeTheme,
  fromLine: number,
  pause?: () => Promise<void>,
  prefixes?: CodePrefixCache,
): Promise<{ lines: CodeToken[][]; fromLine: number }> {
  return tokenizeCodeInternal(text, language, theme, fromLine, pause, undefined, prefixes);
}

async function tokenizeCodeInternal(
  text: string,
  language: Language | null,
  theme: CodeTheme,
  fromLine: number,
  pause?: () => Promise<void>,
  progress?: (lines: readonly CodeToken[][]) => void,
  prefixes?: CodePrefixCache,
): Promise<{ lines: CodeToken[][]; fromLine: number }> {
  if (!language) return { lines: sourceLines(text).map(line => [{ text: line }]), fromLine: 0 };
  const h = await loadGrammar(language);
  const grammar = prefixes && h.getLanguage(language);
  const hit = prefixes?.find(p => p.grammar === grammar && p.theme === theme && text.startsWith(p.source));
  const suffix = hit ? text.slice(hit.source.length) : text;
  // Shiki also normalizes CRLF inside a slice. Preserve the original slice boundaries
  // for double CRs, whose second normalization would otherwise depend on the checkpoint.
  if (prefixes && suffix.includes('\r\r\n')) {
    return { lines: await tokenizeCode(text, language, theme, pause, progress), fromLine: 0 };
  }
  const source = suffix.replace(/\r\n/g, '\n');
  const lines = pause || prefixes ? source.split('\n') : [source];
  const out = hit ? hit.lines.slice() : [];
  let state = hit?.state;
  let checkpoint = hit;
  for (let at = 0, budget = FIRST_SLICE; at < lines.length;) {
    const started = performance.now();
    // The slice: whole lines up to `budget` characters, at least one; `tokenized` leaves out blank lines and lines past
    // MAX_LINE
    let end = at;
    let chars = 0;
    let tokenized = 0;
    // Stop just before the unfinished line to take its incoming grammar state.
    const limit = prefixes && at < lines.length - 1 ? lines.length - 1 : lines.length;
    while (end < limit && (end === at || chars < budget)) {
      const size = lines[end++]!.length + 1;
      chars += size;
      if (size <= MAX_LINE && /\S/.test(lines[end - 1]!)) tokenized += size;
    }
    const tokens = h.codeToTokensBase(lines.slice(at, end).join('\n'), { lang: language, theme: THEMES[theme], grammarState: state, tokenizeMaxLineLength: MAX_LINE });
    for (const line of tokens) out.push(mergeTokens(line, theme));
    at = end;
    if (at < lines.length) {
      state = h.getLastGrammarState(tokens);
      if (prefixes && !state) {
        const full = await tokenizeCode(text, language, theme);
        await pause?.();
        return { lines: full, fromLine: 0 };
      }
      if (grammar && state && at === lines.length - 1) {
        checkpoint = { grammar, theme, source: text.slice(0, text.lastIndexOf('\n') + 1), lines: out.slice(), state };
      }
      // A slice of blank or skipped lines alone says nothing of the rate, and keeps the budget
      if (tokenized) budget = Math.max(1, Math.min(budget * 2, Math.round(tokenized * SLICE_MS / Math.max(1, performance.now() - started))));
      progress?.(out);
    }
    await pause?.();
  }
  if (prefixes && checkpoint && h.getLanguage(language) === grammar) {
    const index = hit ? prefixes.indexOf(hit) : -1;
    if (index >= 0) prefixes.splice(index, 1);
    prefixes.unshift(checkpoint);
    // A large live fence still resumes from its last complete line, but releases its tokens once growth stops.
    clearTimeout(prefixes.idleTimer);
    if (checkpoint.source.length > MAX_HISTORY_CHARS) {
      prefixes.idleTimer = setTimeout(() => { prefixes.length = 0; delete prefixes.idleTimer; }, PREFIX_IDLE_MS);
    } else {
      delete prefixes.idleTimer;
    }
    let chars = checkpoint.source.length;
    for (let i = 1; i < prefixes.length; i++) {
      chars += prefixes[i]!.source.length;
      if (i >= MAX_PREFIXES || chars > MAX_HISTORY_CHARS) {
        prefixes.length = i;
        break;
      }
    }
  }
  // Only slice off `fromLine` when the cached prefix matched on the same grammar identity, so lazy embedded
  // grammar loads (which invalidate `hit`) still send back every updated line.
  if (fromLine > 0 && hit && hit.lines.length >= fromLine && fromLine <= out.length) {
    return { lines: out.slice(fromLine), fromLine };
  }
  return { lines: out, fromLine: 0 };
}

// Tokenize old and new diff sides while sharing the tokenization of identical leading lines: the prefix runs once,
// captures Shiki's immutable GrammarState, and both diverging tails resume from that exact state.
export async function tokenizeDiffSides(
  oldText: string | undefined,
  newText: string | undefined,
  language: Language,
  theme: CodeTheme,
  pause?: () => Promise<void>,
): Promise<{ oldTokens: CodeToken[][]; newTokens: CodeToken[][] }> {
  if (oldText === undefined && newText === undefined) return { oldTokens: [], newTokens: [] };
  if (oldText === undefined) return { oldTokens: [], newTokens: await tokenizeCode(newText!, language, theme, pause) };
  if (newText === undefined) return { oldTokens: await tokenizeCode(oldText, language, theme, pause), newTokens: [] };
  if (oldText.includes('\r\r\n') || newText.includes('\r\r\n')) {
    const [oldTokens, newTokens] = await Promise.all([
      tokenizeCode(oldText, language, theme, pause),
      tokenizeCode(newText, language, theme, pause),
    ]);
    return { oldTokens, newTokens };
  }
  const oldLines = oldText.replace(/\r\n/g, '\n').split('\n');
  const newLines = newText.replace(/\r\n/g, '\n').split('\n');
  const sharedLimit = Math.min(oldLines.length, newLines.length);
  let prefixLen = 0;
  while (prefixLen < sharedLimit && oldLines[prefixLen] === newLines[prefixLen]) prefixLen++;
  if (prefixLen === 0) {
    const [oldTokens, newTokens] = await Promise.all([
      tokenizeCode(oldText, language, theme, pause),
      tokenizeCode(newText, language, theme, pause),
    ]);
    return { oldTokens, newTokens };
  }
  const h = await loadGrammar(language);
  const prefix = await tokenizeLinesRange(h, oldLines, 0, prefixLen, language, theme, undefined, pause, undefined, [], prefixLen);
  if (prefixLen === oldLines.length && prefixLen === newLines.length) {
    return { oldTokens: prefix.out, newTokens: prefix.out };
  }
  if (prefix.failedState || !prefix.state) {
    const [oldTokens, newTokens] = await Promise.all([
      tokenizeCode(oldText, language, theme, pause),
      tokenizeCode(newText, language, theme, pause),
    ]);
    return { oldTokens, newTokens };
  }
  const oldTokens = prefixLen < oldLines.length
    ? (await tokenizeLinesRange(h, oldLines, prefixLen, oldLines.length, language, theme, prefix.state, pause, undefined, prefix.out.slice())).out
    : prefix.out;
  const newTokens = prefixLen < newLines.length
    ? (await tokenizeLinesRange(h, newLines, prefixLen, newLines.length, language, theme, prefix.state, pause, undefined, prefix.out.slice())).out
    : prefix.out;
  return { oldTokens, newTokens };
}

