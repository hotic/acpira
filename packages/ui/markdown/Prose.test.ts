import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { Streamdown, defaultRehypePlugins } from 'streamdown';
import { cjk } from '@streamdown/cjk';
import { createMathPlugin } from '@streamdown/math';
import { describe, expect, it } from 'vitest';
import { Prose, acquireGlyphSlot, glyphSlotPoolSize, releaseGlyphSlot } from './Prose';
import { CodeBlock } from './CodeBlock';
import { fenceLanguage } from './codeSyntax';
import { QuietEntranceContext } from '../ui/Row';
import { OpenSessionContext, OpenToolFileContext, rewriteFileHrefs } from './fileLinks';
import { isolateTaskNotes, rewriteTaskNotes, withTaskNotes } from './taskNotes';

const prose = (markdown: string) => renderToStaticMarkup(createElement(Prose, { block: { type: 'text', markdown } as never }));
const streamingProse = (markdown: string) => renderToStaticMarkup(
  createElement(QuietEntranceContext.Provider, { value: { current: true } },
    createElement(Prose, { block: { type: 'text', markdown, streaming: true } as never })));

describe('markdown prose', () => {
  it('closes bold runs that end on CJK punctuation directly before a CJK letter', () => {
    // CommonMark alone leaves `**…。**范围` literal: the closer is preceded by punctuation and followed by a letter
    const html = prose('老板，**以后不会再卡住；但没有改成免 Passkey。**范围得说清楚');
    // streamdown renders strong as a marked span
    expect(html).toContain('data-streamdown="strong">以后不会再卡住；但没有改成免 Passkey。</span>范围');
    expect(html).not.toContain('**');
  });

  it.each([['settled', prose], ['streaming', streamingProse]] as const)('keeps shortcut text copyable in %s replies without restyling code', (_mode, render) => {
    const html = render('直接 `⌘V` 粘贴；也可以按 `⌃⌥⇧⌘↵` 或 `⌘ + V`。`Ctrl+V` 和 `echo ⌘V`。');
    const inlines = [...html.matchAll(/<code([^>]*)>([\s\S]*?)<\/code>/g)];
    expect(inlines.map(([, , body]) => body!.replace(/<[^>]+>/g, ''))).toEqual(['⌘V', '⌃⌥⇧⌘↵', '⌘ + V', 'Ctrl+V', 'echo ⌘V']);
    const shapes = inlines.map(([, , body]) => body!.match(/<svg\b[^>]*aria-hidden="true"/g)?.length ?? 0);
    expect(shapes).toEqual([1, 5, 1, 0, 0]);
  });

  it('shows a still-streaming reply at once when its thread mounts quietly', () => {
    // A session reopened while its turn is held open: the reply was already on screen and must not replay
    const block = { type: 'text', markdown: '计划草稿已经落盘', streaming: true } as never;
    const mount = (quiet: boolean) => renderToStaticMarkup(createElement(QuietEntranceContext.Provider, { value: { current: quiet } }, createElement(Prose, { block })));
    expect(mount(true).replace(/<[^>]+>/g, '')).toBe('计划草稿已经落盘');
    // A reply that starts streaming in front of the reader is still paced in from its first character
    expect(mount(false)).toBe('');
  });

  // acpira:// and vscode:// hrefs are rewritten before sanitize / harden, which would paint them ` [blocked]`
  it('renders session links as clickable links, in Markdown links and in backticks', () => {
    const md = [
      'See [the plan](acpira://session/abc-1) and [VS Code](vscode://hotic.acpira/session/def_2).',
      'Inline `[Wrapped](acpira://session/ghi)` and `acpira://session/jkl`.',
      'Web [site](https://example.com), file [a.ts](file:///repo/a.ts#L3), other <vscode://other.ext/x>.',
    ].join('\n\n');
    const html = renderToStaticMarkup(createElement(OpenSessionContext.Provider, { value: () => {} },
      createElement(OpenToolFileContext.Provider, { value: () => {} }, createElement(Prose, { block: { type: 'text', markdown: md } as never }))));
    expect(html).toContain('href="#acpira-session:abc-1"');
    expect(html).toContain('href="#acpira-session:def_2"');
    expect(html).toMatch(/<code[^>]*role="link"[^>]*>Wrapped<\/code>/);
    expect(html).toMatch(/<code[^>]*role="link"[^>]*title="jkl"[^>]*>acpira:\/\/session\/jkl<\/code>/);
    expect(html).toContain('href="https://example.com/"');
    expect(html).toContain('href="#acpira-file:%2Frepo%2Fa.ts:3"');
    expect(html.match(/\[blocked\]/g)?.length ?? 0).toBe(1);
  });

  // Claude imitates a background task's notification at the end of a reply (stored transcript 2026-10-25)
  it('renders a task notification the model wrote as one row, not loose text and a dead disclosure', () => {
    const tag = '<task-notification>\n<task-id>bohum1hs5</task-id>\n<status>completed</status>\n<summary>Background command completed (exit code 0)</summary>\n</task-notification>';
    for (const md of [`跑完会自动通知我。\n\n${tag}`, `跑完会自动通知我。\n${tag}`, `跑完会自动通知我。${tag.replace(/\n/g, '')}`, `跑完会自动通知我。\n\n${tag.replace(/\n/g, '\n\n')}\n然后继续。`]) {
      const html = prose(md);
      expect(html).toContain('跑完会自动通知我。');
      expect(html).toMatch(/data-task-note[\s\S]*Background command completed \(exit code 0\)[\s\S]*bohum1hs5/);
      expect(html).not.toMatch(/<summary|<p[^>]*>\s*<div/);
      expect(html.match(/bohum1hs5/g)).toHaveLength(1);
      if (md.endsWith('然后继续。')) expect(html).toMatch(/bohum1hs5[\s\S]*然后继续。/);
    }
  });

  it('wraps inline runs beside blocks inside tight list items so spacing stays symmetric', () => {
    const md = [
      '1. plain item without blocks',
      '2. lead with `code`:',
      '   ```text',
      '   body',
      '   ```',
      '   trailing text with `code`',
      '3. plain lead:',
      '   ```text',
      '   second',
      '   ```',
      '   plain tail',
    ].join('\n');
    const html = prose(md);
    const items = [...html.matchAll(/<li\b[^>]*>([\s\S]*?)<\/li>/g)].map(m => m[1]!);
    expect(items).toHaveLength(3);
    // Items with no block children stay unwrapped
    expect(items[0]).not.toContain('<p>');
    // Tight items holding a fence wrap both the leading and trailing inline runs into paragraphs
    expect(items[1]).toMatch(/^<p>lead with <code[^>]*>code<\/code>:\s*<\/p><div class="code-fence[\s\S]*<\/div><p>\s*trailing text with <code[^>]*>code<\/code><\/p>$/);
    expect(items[2]).toMatch(/^<p>plain lead:\s*<\/p><div class="code-fence[\s\S]*<\/div><p>\s*plain tail<\/p>$/);
  });

  it('leaves an unlabelled fence uncoloured', () => {
    const commit = "fix(webview): keep a steered message inside the running turn's stream\n\n- the fold's clip no longer shaves it";
    const html = renderToStaticMarkup(createElement(CodeBlock, { code: commit }));
    // Only the <code> body matters: the hover copy button beside it renders its own status span. Every line is a span
    // of its own (.code-line); a coloured token would be a span with a style
    const body = /<code[^>]*>[\s\S]*<\/code>/.exec(html)?.[0] ?? '';
    expect(body).not.toContain('style=');
    // The lines' text is the source exactly, the blank line's newline included
    expect(body.replace(/<[^>]+>/g, '').replace(/&#x27;/g, "'")).toBe(commit);
    expect(html).not.toContain('code-syntax');
    expect(html).toContain('aria-label="Copy code"');
    expect(html).toContain('turn&#x27;s stream');
  });
});

describe('fence languages', () => {
  it.each([
    ['ts', 'typescript'], ['TSX', 'tsx'], ['bash', 'shellscript'], ['shell', 'shellscript'], ['py', 'python'],
    ['rust', 'rust'], ['yml', 'yaml'], ['json', 'json'],
  ])('maps %s to %s', (tag, language) => expect(fenceLanguage(tag)).toBe(language));

  it.each([undefined, '', 'text', 'plaintext', 'constructor', 'toString', 'kotlin'])('keeps %s plain', tag =>
    expect(fenceLanguage(tag)).toBeNull());
});

describe('Prose fast-path plugin parity & glyph slot pooling', () => {
  const fullPlugins = { cjk, math: createMathPlugin() };
  const fullRehype = [
    defaultRehypePlugins.raw!,
    rewriteFileHrefs,
    rewriteTaskNotes,
    withTaskNotes(defaultRehypePlugins.sanitize!),
    defaultRehypePlugins.harden!,
  ];

  // Compare static Prose output against a reference full-plugin Streamdown on cases without custom components/list-wraps
  const refStatic = (markdown: string) => renderToStaticMarkup(createElement(Streamdown, {
    mode: 'static',
    isAnimating: false,
    controls: false,
    lineNumbers: false,
    codeBlockMaxHeight: 0,
    tableMaxHeight: 0,
    linkSafety: { enabled: false },
    rehypePlugins: fullRehype,
    plugins: fullPlugins,
    className: 'acp-prose flex min-w-0 flex-col gap-gap text-1 text-fg-1',
  }, isolateTaskNotes(markdown)));

  it.each([
    ['plain text & entities', 'Hello **world** with *italic*, ~~strike~~, and &amp; entity.'],
    ['headings', '## Section Title\n\nBody paragraph under heading.'],
    ['task lists', '- [x] finished item\n- [ ] pending item'],
    ['single dollar prose', 'Costs $5 and $10 total, not math.'],
    ['backslash paren/bracket', 'Keep \\(x^2\\) and \\[y^2\\] literal.'],
    ['double dollar math', 'Display math:\n\n$$\nx^2 + y^2 = z^2\n$$'],
    ['fenced math block (backticks)', '```math\nx^2 + y^2\n```'],
    ['fenced math block (tildes)', '~~~math\na + b\n~~~'],
  ])('matches full-plugin Streamdown output for %s', (_label, md) => {
    expect(prose(md)).toBe(refStatic(md));
  });

  it('preserves blocked javascript: URLs, tables, fences, math, and task notifications in static and streaming modes', () => {
    const jsLink = 'Try [evil](javascript:alert(1)) and [safe](https://example.com/ok).';
    for (const html of [prose(jsLink), streamingProse(jsLink)]) {
      expect(html).toContain('[blocked]');
      expect(html).not.toContain('javascript:');
      expect(html).toContain('href="https://example.com/ok"');
    }

    const table = '| Col A | Col B |\n| :--- | ---: |\n| 1 | 2 |';
    for (const html of [prose(table), streamingProse(table)]) {
      expect(html).toContain('class="acp-table');
      expect(html).toContain('<table');
      expect(html).toContain('Col A');
      expect(html).toContain('Col B');
    }

    const fence = '```ts\nconst n: number = 42;\n```';
    for (const html of [prose(fence), streamingProse(fence)]) {
      expect(html).toContain('code-fence');
      expect(html).toContain('const n: number = 42;');
    }

    const math = 'Inline $$x^2 + 1$$ stays KaTeX.';
    for (const html of [prose(math), streamingProse(math)]) {
      expect(html).toContain('katex');
    }

    const fencedMath = '```math\nx^2 + y^2\n```';
    for (const html of [prose(fencedMath), streamingProse(fencedMath)]) {
      expect(html).toContain('katex');
      expect(html).not.toContain('code-fence');
    }

    const nonMath = 'Price is $5 or $10 and \\(a+b\\).';
    for (const html of [prose(nonMath), streamingProse(nonMath)]) {
      expect(html).not.toContain('katex');
      expect(html).toContain('$5');
      expect(html).toContain('$10');
    }

    const taskNote = 'Done.\n\n<task-notification>\n<task-id>t99</task-id>\n<status>completed</status>\n<summary>Build passed</summary>\n</task-notification>';
    for (const html of [prose(taskNote), streamingProse(taskNote)]) {
      expect(html).toContain('data-task-note');
      expect(html).toContain('Build passed');
      expect(html).toContain('t99');
    }
  });

  it('isolates concurrent streaming blocks and reuses leased glyph slots across settled blocks', () => {
    // Concurrent streaming Prose renders with different block counts keep isolated content
    const a = streamingProse('First alpha.\n\nSecond alpha.\n\nThird alpha.\n\nFourth alpha.');
    const b = streamingProse('Beta one.\n\nBeta two.');
    expect(a).toContain('First alpha.');
    expect(a).toContain('Fourth alpha.');
    expect(a).not.toContain('Beta');
    expect(b).toContain('Beta one.');
    expect(b).toContain('Beta two.');
    expect(b).not.toContain('alpha');

    // Direct slot lease/release lifecycle: peak concurrent leases determine pool size, sequential blocks reuse slots
    const initial = glyphSlotPoolSize();
    const s1 = acquireGlyphSlot();
    const s2 = acquireGlyphSlot();
    expect(s1.plugin.name).not.toBe(s2.plugin.name);
    expect(s1.state).not.toBe(s2.state);
    releaseGlyphSlot(s1);
    releaseGlyphSlot(s2);
    const afterPair = glyphSlotPoolSize();
    expect(afterPair).toBeGreaterThanOrEqual(initial);
    for (let i = 0; i < 20; i++) {
      const leased = acquireGlyphSlot();
      expect(leased.plugin.name).toMatch(/^acpGlyphRuns_\d+$/);
      releaseGlyphSlot(leased);
    }
    expect(glyphSlotPoolSize()).toBe(afterPair);
  });
});
