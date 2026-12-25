import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { TerminalOutput, commandNewlineBound, fitCommand, fitsSingleLineFast, prettyJsonBody, unfence } from './Terminal';

it('keeps a long settled log compact without losing blank lines, indentation or styled markers', () => {
  const text = '> build\n\n' + '  compiling\n'.repeat(1000) + '  ✓ passed\n\nDone in 2s\ncomplete\n';
  const html = renderToStaticMarkup(createElement(TerminalOutput, {
    block: { id: 'build', type: 'tool_call', kind: 'execute', verb: 'Run', status: 'completed', content: { type: 'text', text } },
  }));
  const output = html.match(/<pre\b[^>]*>([\s\S]*?)<\/pre>/)![1]!;
  expect(output.replace(/<[^>]*>/g, '').replace(/&gt;/g, '>')).toBe(text.trimEnd());
  expect(output).toContain('<span class="text-ok">✓</span>');
  expect(output.match(/text-fg-3/g)).toHaveLength(2);
  expect(output.match(/<span/g)!.length).toBeLessThan(20);
});

describe('unfence', () => {
  it('unwraps a body that is a single fenced block', () => {
    expect(unfence('```\nRequest was aborted.\n```')).toBe('Request was aborted.');
    expect(unfence('```text\na\nb\n```\n')).toBe('a\nb');
  });
  it('leaves prose and several blocks alone', () => {
    expect(unfence('intro\n```\nx\n```')).toBe('intro\n```\nx\n```');
    expect(unfence('```\na\n```\n\n```\nb\n```')).toBe('```\na\n```\n\n```\nb\n```');
  });
});

describe('prettyJsonBody', () => {
  it('formats compact JSON objects and arrays with 2-space indentation', () => {
    expect(prettyJsonBody('{"a":1,"b":["x","y"]}')).toBe('{\n  "a": 1,\n  "b": [\n    "x",\n    "y"\n  ]\n}');
    expect(prettyJsonBody('[1,2]')).toBe('[\n  1,\n  2\n]');
  });
  it('leaves plain text, scalars and truncated JSON untouched', () => {
    expect(prettyJsonBody('plain text')).toBe('plain text');
    expect(prettyJsonBody('123')).toBe('123');
    expect(prettyJsonBody('{"stdout":"cut off')).toBe('{"stdout":"cut off');
  });
});

describe('commandNewlineBound & fitCommand', () => {
  afterEach(() => { vi.unstubAllGlobals(); });

  it('caps the binary-search upper bound at the limit-th newline', () => {
    expect(commandNewlineBound('echo hi', 3)).toBe(7);
    expect(commandNewlineBound('a\nb\nc', 3)).toBe(5);
    expect(commandNewlineBound('a\nb\nc\nd\ne', 3)).toBe(5);
    expect(commandNewlineBound('a\nb\nc\nd', 1)).toBe(1);
    expect(commandNewlineBound('\n\n\n\n', 3)).toBe(2);
  });

  function stubLayout(cols: number, lineHeight = 20, limit = 3) {
    const measureHeight = (raw: string) => {
      let lines = 0;
      for (const seg of raw.split('\n')) lines += Math.max(1, Math.ceil(seg.length / cols));
      return lines * lineHeight;
    };
    const textNode = { data: '' };
    const tailEl = { className: '', innerHTML: '', hidden: false };
    let probeTouched = 0;
    const probe = {
      clientWidth: cols * 8,
      replaceChildren: (...args: unknown[]) => {
        probeTouched++;
        if (args.length === 0) textNode.data = '';
      },
      get offsetHeight() {
        return measureHeight('$ ' + textNode.data + (tailEl.hidden ? '' : '  '));
      },
    } as unknown as HTMLElement;
    vi.stubGlobal('document', {
      createTextNode: (initial: string) => { textNode.data = initial; return textNode; },
      createElement: () => tailEl,
    });
    vi.stubGlobal('getComputedStyle', () => ({
      lineHeight: `${lineHeight}px`,
      fontSize: '12px',
      getPropertyValue: (name: string) => (name === '--command-prompt-lines' ? String(limit) : ''),
    }));
    return { probe, measureHeight, getProbeTouches: () => probeTouched };
  }

  it('fast-paths short unclipped commands via live.offsetHeight without touching probe', () => {
    const cmd = 'pnpm exec vitest run Terminal.test.ts';
    const { probe, measureHeight, getProbeTouches } = stubLayout(80);
    const live = { style: { height: '' }, offsetHeight: measureHeight('$ ' + cmd) } as unknown as HTMLElement;
    expect(fitCommand(probe, cmd, live, true, false)).toBe(cmd.length);
    expect(getProbeTouches()).toBe(0);
  });

  it('finds the exact cut point for long multiline and single-line commands matching naive search', () => {
    const cols = 40;
    const { probe, measureHeight } = stubLayout(cols, 20, 3);
    const fitsExact = (cmd: string, len: number) => Math.round(measureHeight('$ ' + cmd.slice(0, len) + '…  ') / 20) <= 3;
    const naiveCut = (cmd: string) => {
      if (Math.round(measureHeight('$ ' + cmd) / 20) <= 3) return cmd.length;
      let best = 0;
      for (let i = 0; i <= cmd.length; i++) if (fitsExact(cmd, i)) best = i;
      return best;
    };

    const multiline = Array.from({ length: 30 }, (_, i) => `line_${i}_payload_data`).join('\n');
    const liveMulti = { style: { height: '' }, offsetHeight: measureHeight('$ ' + multiline) } as unknown as HTMLElement;
    expect(fitCommand(probe, multiline, liveMulti, true, false)).toBe(naiveCut(multiline));

    const longOneLine = 'curl -s ' + 'x'.repeat(2000);
    const liveOne = { style: { height: '' }, offsetHeight: measureHeight('$ ' + longOneLine) } as unknown as HTMLElement;
    expect(fitCommand(probe, longOneLine, liveOne, true, false)).toBe(naiveCut(longOneLine));
  });

  it('fast-paths strictly single-line commands conservatively without risking word-wrap or control-char misses', () => {
    expect(fitsSingleLineFast('', 400, 12, 3)).toBe(true);
    expect(fitsSingleLineFast('pnpm test', 400, 12, 3)).toBe(true);
    expect(fitsSingleLineFast('git status --short', 400, 12, 3)).toBe(true);
    // Any ASCII control char (`\n`, `\r`, `\t`), multi-line length (could word-wrap past `limit`), or narrow box falls back
    expect(fitsSingleLineFast('echo a\necho b', 400, 12, 3)).toBe(false);
    expect(fitsSingleLineFast('a\rb\rc\rd', 400, 12, 3)).toBe(false);
    expect(fitsSingleLineFast('echo\tfoo', 400, 12, 3)).toBe(false);
    expect(fitsSingleLineFast('a ' + 'x'.repeat(109) + ' b ' + 'y'.repeat(109), 800, 12, 3)).toBe(false);
    expect(fitsSingleLineFast('x'.repeat(301), 2000, 12, 3)).toBe(false);
    expect(fitsSingleLineFast('pnpm exec vitest run Terminal.test.ts', 80, 12, 3)).toBe(false);
    // Wide CJK / BMP symbol characters use a conservative 1.5em factor
    expect(fitsSingleLineFast('a'.repeat(35), 400, 12, 3)).toBe(true);
    expect(fitsSingleLineFast('中'.repeat(35), 400, 12, 3)).toBe(false);
    expect(fitsSingleLineFast('✅'.repeat(20), 400, 12, 3)).toBe(false);
    expect(fitsSingleLineFast('中'.repeat(12), 400, 12, 3)).toBe(true);
  });
});
