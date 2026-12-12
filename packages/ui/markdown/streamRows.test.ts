import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { Streamdown, defaultRemarkPlugins } from 'streamdown';
import { cjk } from '@streamdown/cjk';
import { expect, it } from 'vitest';
import { installRowParser, type RowPrefix, type RowProcessor } from './streamRows';

it('matches a whole parse, including source positions, as streamed rows grow, change shape and rewind', () => {
  const slot: { prefix?: RowPrefix } = {};
  let parsed = '';
  // Exercise Streamdown's own parser and GFM extensions. Compare before downstream transforms
  // (some mutate the tree), then let them run so the next pass also checks cache isolation.
  function probe(this: unknown) {
    const processor = this as RowProcessor;
    const parse = processor.parser!;
    processor.parser = (text, file) => { parsed = text; return parse(text, file); };
    installRowParser(processor, slot);
    const incremental = processor.parser;
    processor.parser = (text, file) => {
      const result = incremental(text, file);
      expect(result).toEqual(parse(text, file));
      return result;
    };
  }
  const render = (text: string) => {
    renderToStaticMarkup(createElement(Streamdown, {
      mode: 'static', children: text, plugins: { cjk }, remarkPlugins: [...Object.values(defaultRemarkPlugins), probe],
    }));
  };
  const program = '\tconst view = <b>👩🏽‍💻 &amp; `src`</b>;\n\n'.repeat(24);
  for (const mark of ['```', '~~~~']) {
    const start = `${mark}tsx title="demo"\n${program}`;
    for (const tail of ['', 'text\t尾', mark.slice(1), `  ${mark}`, `${mark}  `]) {
      render(start + tail);
      expect(parsed.length).toBeLessThan(80);
    }
    for (const source of [`  ${start}`, start + mark + '\n\n# Next', start + '\0\nend', start.replaceAll('\n', '\r\n')]) {
      render(source);
      expect(parsed).toBe(source);
    }
  }
  const content = '中文 **标题** `code` 👩🏽‍💻 www.example.com，继续 [link](https://example.com/)';
  for (const [header, row] of [
    ['', `- ${content}`],
    ['7. Start\n', `8. ${content}`],
    ['| A | B |\n|:--|--:|\n', `| ${content} | a\\|b |`],
  ] as const) {
    const start = header + (row + '\n').repeat(10) + row;
    render(start);
    render(start + ' more');
    expect(parsed.length).toBeLessThan(start.length / 2);
    const next = start + ' more\n' + row;
    for (const source of [next, next + ' 👋', start, start.replace('中文', 'Edit'), start]) render(source);
    for (const suffix of ['\n  continuation', '\n\n- loose', '\n+ different', '\n\n[link]: /dest', ' [^note]', ' <span>', ' $x$']) {
      render(start + suffix);
      expect(parsed).toBe(start + suffix);
      render(start);
    }
  }
});
