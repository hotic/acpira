import { createMathPlugin } from '@streamdown/math';
import type { BlockProps } from 'streamdown';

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

// Recognize TeX delimiters before CommonMark consumes the backslashes as punctuation escapes.
// Flow keeps line-leading operators out of Markdown lists. The text construct handles formulas
// mixed with prose. Code, link destinations and escaped backslashes stay with Markdown.
function texMath(flow: boolean) {
  function tokenize(this: { interrupt?: boolean }, effects: MicromarkEffects, ok: MicromarkState, nok: MicromarkState): MicromarkState {
    let open: number;
    let close: number;
    let body = false;
    let blankLine = false;
    const start: MicromarkState = code => {
      if (code !== 92) return nok(code);
      effects.enter('texMath');
      effects.enter('texMathLine');
      effects.consume(code);
      return delimiter;
    };
    const delimiter: MicromarkState = code => {
      if (code !== 91 && (flow || code !== 40)) return nok(code);
      open = code;
      close = open === 40 ? 41 : 93;
      effects.consume(code);
      return inside;
    };
    const inside: MicromarkState = code => {
      if (code === null || code === 96 || (open === 40 && endsMathBody(code))) return nok(code);
      if (flow && this.interrupt && code < -2) return ok(code);
      if (blankLine && code < -2) return nok(code);
      effects.consume(code);
      // Micromark joins multiline text by the leaf tokens containing each line ending.
      if (code < -2) {
        blankLine = true;
        effects.exit('texMathLine');
        effects.enter('texMathLine');
        return inside;
      }
      if (isHorizontalSpace(code)) return inside;
      blankLine = false;
      if (code === 92) return escape;
      body = true;
      return inside;
    };
    const escape: MicromarkState = code => {
      // Restart at another opener instead of scanning the same unfinished suffix repeatedly.
      if (code === null || code === open || endsMathBody(code)) return nok(code);
      if (code === close) {
        if (!body) return nok(code);
        effects.consume(code);
        effects.exit('texMathLine');
        effects.exit('texMath');
        return flow ? after : ok;
      }
      effects.consume(code);
      body = true;
      return inside;
    };
    const after: MicromarkState = code => {
      if (code === null || code < -2) return ok(code);
      if (!isHorizontalSpace(code)) return nok(code);
      effects.enter('whitespace');
      effects.consume(code);
      effects.exit('whitespace');
      return after;
    };
    return start;
  }
  return { name: flow ? 'texMathFlow' : 'texMathText', concrete: flow, tokenize };
}

interface MathCompiler {
  sliceSerialize(token: unknown): string;
  enter(node: unknown, token: unknown): void;
  exit(token: unknown): void;
}

// Keep the exact TeX (including \\ in matrices). The existing rehype-katex pass typesets the code node.
function enterTexMath(this: MathCompiler, token: unknown) {
  const raw = this.sliceSerialize(token);
  const value = raw.slice(2, -2).trim();
  const mode = raw[1] === '[' ? 'math-display' : 'math-inline';
  this.enter({ type: 'inlineMath', value, data: {
    hName: 'code', hProperties: { className: ['language-math', mode] }, hChildren: [{ type: 'text', value }],
  } }, token);
}

type Pluggable = NonNullable<BlockProps['rehypePlugins']>[number];

// A display formula can occur inside a paragraph where a pre would break the HTML tree.
// Keep just KaTeX's display flag on code alongside Streamdown's language-* classes.
export function withDisplayMath(sanitize: Pluggable): Pluggable {
  if (!Array.isArray(sanitize)) throw new Error('streamdown sanitize plugin has no schema');
  const [plugin, schema] = sanitize as [unknown, { attributes: { code: unknown[] } }];
  const code = schema.attributes.code.map(rule =>
    Array.isArray(rule) && rule[0] === 'className' ? [...rule, 'math-display'] : rule);
  return [plugin, { ...schema, attributes: { ...schema.attributes, code } }] as Pluggable;
}

export function createProseMathPlugin(): ReturnType<typeof createMathPlugin> {
  const base = createMathPlugin();
  const baseRemark = base.remarkPlugin;
  // Named function so Streamdown's unified processor cache hits by plugin name across blocks.
  function remarkProseMath(this: { data: () => { micromarkExtensions?: unknown[]; fromMarkdownExtensions?: unknown[] } }) {
    if (Array.isArray(baseRemark)) {
      const [fn, ...opts] = baseRemark as [(this: unknown, ...args: unknown[]) => void, ...unknown[]];
      fn.apply(this, opts);
    } else if (typeof baseRemark === 'function') {
      (baseRemark as (this: unknown) => void).call(this);
    }
    const data = this.data();
    (data.micromarkExtensions ??= []).push({ text: { 36: singleDollarMathText, 92: texMath(false) }, flow: { 92: texMath(true) } });
    (data.fromMarkdownExtensions ??= []).push({
      enter: { texMath: enterTexMath },
      exit: { texMath(this: MathCompiler, token: unknown) { this.exit(token); } },
    });
  }
  return { ...base, remarkPlugin: remarkProseMath as typeof base.remarkPlugin };
}
