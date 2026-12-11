import { createMathPlugin } from '@streamdown/math';

// Micromark character codes: negative values represent virtual spaces (-1), tabs (-2) and line endings (-5..-3).
const isAsciiAlnum = (code: number | null): boolean =>
  code !== null && ((code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122));

const isHorizontalSpace = (code: number | null): boolean =>
  code === -2 || code === -1 || code === 9 || code === 32;

const isDisallowedAfterClose = (code: number | null): boolean =>
  code === 36 || code === 95 || isAsciiAlnum(code);

const endsMathBody = (code: number): boolean =>
  code < -2 || code === 10 || code === 13 || code === 96;

const canStartMathBody = (code: number | null): boolean =>
  code !== null && !endsMathBody(code) && !isHorizontalSpace(code) && code !== 36;

interface MicromarkEffects {
  enter: (type: string) => unknown;
  exit: (type: string) => unknown;
  consume: (code: number) => void;
}

type MicromarkState = (code: number | null) => MicromarkState | undefined;

interface MicromarkTokenizeContext {
  events: [string, { type: string }, unknown][];
}

// Pandoc-style single-dollar inline math (`$...$`):
// - Not preceded by an ASCII letter/digit (`US$5`, `^foo$`).
// - Opening `$` not followed by whitespace, line ending, `$` or `` ` ``.
// - Stays on a single line and contains no unescaped whitespace-preceded `$` or `` ` ``.
// - Closing `$` not preceded by unescaped whitespace (`$5 and $10`) and not followed by `[0-9A-Za-z_$]` (`$5-$10`, `$HOME/$USER`).
const singleDollarMathText = {
  name: 'singleDollarMathText',
  previous(this: MicromarkTokenizeContext, code: number | null): boolean {
    if (code === 36) {
      const last = this.events[this.events.length - 1];
      return last?.[1].type === 'characterEscape';
    }
    return !isAsciiAlnum(code);
  },
  tokenize(effects: MicromarkEffects, ok: MicromarkState, nok: MicromarkState): MicromarkState {
    let prevSpace = false;
    let escaped = false;

    const open: MicromarkState = code => {
      if (code !== 36) return nok(code);
      effects.enter('mathText');
      effects.enter('mathTextSequence');
      effects.consume(code);
      effects.exit('mathTextSequence');
      return first;
    };

    const first: MicromarkState = code => {
      if (!canStartMathBody(code)) return nok(code);
      effects.enter('mathTextData');
      return inside(code);
    };

    const inside: MicromarkState = code => {
      if (code === null || endsMathBody(code)) return nok(code);
      if (code === 36) {
        if (escaped) {
          escaped = false;
          prevSpace = false;
          effects.consume(code);
          return inside;
        }
        if (prevSpace) return nok(code);
        effects.exit('mathTextData');
        effects.enter('mathTextSequence');
        effects.consume(code);
        effects.exit('mathTextSequence');
        effects.exit('mathText');
        return afterClose;
      }
      prevSpace = !escaped && isHorizontalSpace(code);
      escaped = !escaped && code === 92;
      effects.consume(code);
      return inside;
    };

    const afterClose: MicromarkState = code =>
      isDisallowedAfterClose(code) ? nok(code) : ok(code);

    return open;
  },
};

export function hasSingleDollarMath(content: string): boolean {
  const first = content.indexOf('$');
  if (first < 0) return false;
  const last = content.lastIndexOf('$');
  if (first === last) return false;

  // This prefilter ignores Markdown context such as code spans. Between dollars, mirror the tokenizer
  // in one pass: a rejected closing dollar can be the next opener, but its prefix never needs rescanning.
  let hasOpen = false;
  let prevSpace = false;
  let escaped = false;
  let prevEscapedDollar = false;
  for (let i = first - 1; content.charCodeAt(i) === 92; i--) escaped = !escaped;
  for (let i = first; i <= last; i++) {
    const code = content.charCodeAt(i);
    if (code === 36 && !escaped) {
      const next = i + 1 < content.length ? content.charCodeAt(i + 1) : null;
      if (hasOpen && !prevSpace && !isDisallowedAfterClose(next)) return true;
      const prev = content.charCodeAt(i - 1);
      hasOpen = !isAsciiAlnum(prev) && (prev !== 36 || prevEscapedDollar) && canStartMathBody(next);
    } else if (endsMathBody(code)) {
      hasOpen = false;
    }
    prevSpace = !escaped && isHorizontalSpace(code);
    prevEscapedDollar = escaped && code === 36;
    escaped = !escaped && code === 92;
  }
  return false;
}

export function createProseMathPlugin(): ReturnType<typeof createMathPlugin> {
  const base = createMathPlugin();
  const baseRemark = base.remarkPlugin;
  // Named function so Streamdown's unified processor cache hits by plugin name across blocks.
  function remarkProseMath(this: { data: () => { micromarkExtensions?: unknown[] } }) {
    if (Array.isArray(baseRemark)) {
      const [fn, ...opts] = baseRemark as [(this: unknown, ...args: unknown[]) => void, ...unknown[]];
      fn.apply(this, opts);
    } else if (typeof baseRemark === 'function') {
      (baseRemark as (this: unknown) => void).call(this);
    }
    const data = this.data();
    (data.micromarkExtensions ??= []).push({ text: { 36: singleDollarMathText } });
  }
  return { ...base, remarkPlugin: remarkProseMath as typeof base.remarkPlugin };
}
