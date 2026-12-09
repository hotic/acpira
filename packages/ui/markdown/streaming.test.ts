import { describe, expect, it } from 'vitest';
import { parseMarkdownIntoBlocks } from 'streamdown';
import { createLiveBlocks } from './Prose';
import { graphemeEnd } from './streamMotion';
import { isolateTaskNotes } from './taskNotes';
import { applyGlyphRuns, createGlyphRuns } from './glyphRuns';
import { tokenizeCode, type CodePrefixCache, type Language } from './codeSyntax';
import { createOversizedPlain } from './oversizedPlain';

const paragraphs = 'Opening paragraph.\n\n第二段有 **强调**。\n\nMore words.\n\n';
const constructs = [
  'Setext heading\n---\n\nAnother heading\n===\n',
  '- first\n  - nested\n\n    continuation\n- second\n\nParagraph\n\n- [x] done\n- [ ] open',
  '> quote\n>\n> - item\n>   continued\n\nParagraph',
  '| col | value |\n|:--|--:|\n| 名字 | 20 |\n| further | 80 |',
  '````typescript\nconst s = `a\n\nb`;\n```\n~~~\n\nend\n````\n\nTail',
  '~~~rust\n/* unclosed\n\n# heading in a fence\n\nmore\n~~~',
  '<section>\n\nFirst paragraph\n\n<section>nested</section>\n\n</section>\n\nNext',
  '$$\na+b\n\nc=d\n$$\n\nAfter math',
  '正文<task-notification>\n<task-id>id</task-id>\n\n<summary>完成</summary>\n</task-notification>继续。',
  '[use][later]\n\nA paragraph\n\nMore\n\n[later]: /dest\n\n[later]: /other',
  '[a\n\nlong label]: /dest "title\n\nAnother paragraph\n\ncloses here"\n\nEnd',
  'Text\n\nNested [^late]\n\n[^late]: a footnote',
  'Heading\r\n===\r\n\r\nTabs\tand CRLF\r\n',
];

// Document-wide constructs must reach the Markdown processor intact, even when Marked would split them.
const expectedBlocks = (text: string) => /\[\^|\]:|\r/.test(text) ? [text] : parseMarkdownIntoBlocks(text);

describe('streaming Markdown', () => {
  it.each(constructs)('keeps the correct block boundaries at every character of %j', fragment => {
    const live = createLiveBlocks(false);
    const source = paragraphs + fragment + '\n\nAfterwards.\n\n下一段\n\nEnd.';
    for (let end = 0; end <= source.length; end++) {
      const text = isolateTaskNotes(source.slice(0, end));
      const blocks = live.parse(text);
      expect(blocks, 'offset ' + end).toEqual(expectedBlocks(text));
      expect(live.count).toBe(blocks.length);
    }
  });

  it('handles coalesced chunks, replacements, rewinds and duplicate ticks', () => {
    const live = createLiveBlocks(true);
    const text = paragraphs + constructs.join('\n\n');
    for (const size of [37, 5, 1]) {
      for (let end = 0; end < text.length + size; end += size) {
        const chunk = isolateTaskNotes(text.slice(0, end));
        expect(live.parse(chunk)).toEqual(expectedBlocks(chunk));
      }
    }
    for (const next of [text, text, paragraphs, paragraphs.replace('Opening', 'Changed'), '', text]) {
      expect(live.parse(next)).toEqual(expectedBlocks(next));
    }
  });

  it('uses the same grapheme boundaries as Intl at every UTF-16 cut', () => {
    const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
    const text = 'Printable ASCII!\t\r\nA\u0301e\u0327 中文。👩🏽‍💻👨‍👩‍👦🇹🇼🇯🇵\n\rX 🏳️‍🌈 1️⃣';
    const ends = [...segmenter.segment(text)].map(({ index }) => index).concat(text.length);
    for (let n = 0; n <= text.length; n++) expect(graphemeEnd(text, n)).toBe(ends.find(end => end >= n));
  });

  it('keeps whitespace plain and resolves empty list markers at the growth boundary', () => {
    const state = createGlyphRuns();
    function pass(text: string, now: number) {
      const tree = { type: 'root' as const, children: [
        { type: 'text' as const, value: 'A' }, { type: 'element' as const, tagName: 'li', properties: {}, children: [] },
        { type: 'text' as const, value: text },
      ] };
      applyGlyphRuns(state, tree, now, 200);
      return tree.children;
    }
    const atEnd = pass('', 0);
    expect(atEnd[1]?.properties).toEqual({ 'data-glyph-marker': true });
    expect(pass('', 300)[1]?.properties).toEqual({});
    const grown = pass('\t\r\n\u3000', 350);
    expect(grown[1]?.properties).toEqual({ 'data-glyph-marker': true });
    expect(grown[2]).toEqual({ type: 'text', value: '\t\r\n\u3000' });
    expect(pass(' next', 600)[1]?.properties).toEqual({});
  });
});

describe('oversized plain-text checkpoints', () => {
  const plain = 'a'.repeat(8192);

  it('keeps sealed chunks fixed as the tail grows, including across a sentinel append', () => {
    const scan = createOversizedPlain();
    const source = plain + '[[PERF_END:1:200]]';
    const initial = scan(source, plain.length)!;
    expect(initial).toEqual(['a'.repeat(4096), 'a'.repeat(4096)]);
    for (let end = plain.length + 1; end <= source.length; end++) {
      const chunks = scan(source, end)!;
      expect(chunks.slice(0, 2)).toEqual(initial);
      expect(chunks.join('')).toBe(source.slice(0, end));
    }
  });

  it.each([
    ['[a]', '(b)'], ['www', '.example.com'], ['http:', '//example.com'], ['[', '^1]'],
    ['\n', '\n'], ['\n  ' + '1'.repeat(100), ') item'], ['\n ', '+ item'], ['[ref]', ': /dest'],
  ])('falls back on a token split across appends (%j, %j)', (before, after) => {
    const scan = createOversizedPlain();
    const prefix = plain + before;
    expect(scan(prefix, prefix.length)).toBeDefined();
    const next = prefix + after;
    expect(scan(next, next.length)).toBeUndefined();
    expect(scan(plain, plain.length)?.join('')).toBe(plain);
    const rewritten = 'b' + plain.slice(1) + '*';
    expect(scan(rewritten, rewritten.length)).toBeUndefined();
  });

  it('does not seal an end-of-text boundary until there is a following grapheme', () => {
    const scan = createOversizedPlain();
    const base = '中'.repeat(4095) + 'a';
    expect(scan(base, base.length)).toEqual([base]);
    const grapheme = base + '\u0301'.repeat(40);
    expect(scan(grapheme, grapheme.length)).toEqual([grapheme]);
    const appended = grapheme + '👩🏽‍💻尾';
    expect(scan(appended, appended.length)).toEqual([grapheme, '👩🏽‍💻尾']);
  });
});

const programs: [Language, string][] = [
  ['typescript', '/* start\n * continued\n */\nconst text = `first\n\n${1 + 2} end`;\nexport { text };\n'],
  ['rust', 'fn main() {\n    /* outer\n       /* inner */\n    */\n    let s = r#"line\n\nend"#;\n}\n'],
  ['python', 'def f():\r\n    """doc\r\n    more"""\r\n    s = f"""one\r\n\r\n{2 + 3}"""\r\n    return s\r\n'],
];

describe('worker fence checkpoints', () => {
  it.each(programs)('matches full %s tokens at every character in either theme', async (lang, source) => {
    const prefixes: CodePrefixCache = [];
    for (let end = 0; end <= source.length; end++) {
      for (const theme of ['light', 'dark'] as const) {
        const text = source.slice(0, end);
        const tokens = await tokenizeCode(text, lang, theme, async () => {}, undefined, prefixes);
        expect(tokens).toEqual(await tokenizeCode(text, lang, theme));
      }
    }
    const edited = source.replace(/\w+/, 'replacement');
    for (const text of [edited, '', source, source.slice(0, source.indexOf('\n') + 1), '\r\r\na']) {
      expect(await tokenizeCode(text, lang, 'dark', async () => {}, undefined, prefixes))
        .toEqual(await tokenizeCode(text, lang, 'dark'));
    }
  });

  it('keeps interleaved fences separate and evicts the least recently used', async () => {
    const prefixes: CodePrefixCache = [];
    const fence = (id: number) => 'const n = ' + id + ';\n/* comment';
    const run = (text: string) => tokenizeCode(text, 'typescript', 'dark', undefined, undefined, prefixes);
    const first = await run(fence(0));
    const second = await run(fence(1));
    for (let id = 2; id < 16; id++) await run(fence(id));
    expect((await run(fence(0) + ' */'))[0]).toBe(first[0]);
    await run(fence(16));
    expect((await run(fence(1)))[0]).not.toBe(second[0]);
    expect(prefixes).toHaveLength(16);
  });

  it('invalidates Markdown state when Shiki loads a lazily embedded grammar', async () => {
    const prefixes: CodePrefixCache = [];
    const text = '```sql\nSELECT name FROM things;\n```\n';
    const old = await tokenizeCode(text, 'markdown', 'dark', undefined, undefined, prefixes);
    await tokenizeCode('SELECT 1', 'sql', 'dark');
    const current = await tokenizeCode(text + 'tail', 'markdown', 'dark', undefined, undefined, prefixes);
    expect(current[1]).not.toEqual(old[1]);
    expect(current).toEqual(await tokenizeCode(text + 'tail', 'markdown', 'dark'));
  });

  it('reuses complete token rows and publishes a checkpoint only after a successful request', async () => {
    const prefixes: CodePrefixCache = [];
    const code = '/* start\n still in the comment\n */\nlet v';
    const first = await tokenizeCode(code, 'typescript', 'dark', undefined, undefined, prefixes);
    const again = await tokenizeCode(code + 'alue = 1;', 'typescript', 'dark', undefined, undefined, prefixes);
    expect(again[0]).toBe(first[0]);
    expect(again[2]).toBe(first[2]);
    expect(again[3]).not.toBe(first[3]);
    const saved = prefixes[0];
    await expect(tokenizeCode(code + '\nmore', 'typescript', 'dark', async () => { throw new Error('cancelled'); }, undefined, prefixes))
      .rejects.toThrow('cancelled');
    expect(prefixes[0]).toBe(saved);
    expect(await tokenizeCode('a\n', null, 'dark', undefined, undefined, prefixes)).toEqual([[{ text: 'a' }]]);
  });
});
