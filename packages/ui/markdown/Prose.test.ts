import { act, createElement, useState, type ComponentProps } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { renderToStaticMarkup } from 'react-dom/server';
import { Streamdown, defaultRehypePlugins, parseMarkdownIntoBlocks } from 'streamdown';
import { cjk } from '@streamdown/cjk';
import { createProseMathPlugin, hasSingleDollarMath, withDisplayMath } from './singleDollarMath';
import { describe, expect, it, vi } from 'vitest';
import { DocumentProse, Prose, StaticProseScrollContext, acquireGlyphSlot, glyphSlotPoolSize, releaseGlyphSlot } from './Prose';
import { captureSliceScroll, landSlice } from '../chat/sliceScroll';
import { carveTailSlice, STATIC_SLICE_THRESHOLD } from './oversizedStatic';
import { CodeBlock } from './CodeBlock';
import { fenceLanguage } from './codeSyntax';
import { QuietEntranceContext } from '../ui/Row';
import { OpenSessionContext, OpenToolFileContext, rewriteFileHrefs } from './fileLinks';
import { isolateTaskNotes, rewriteTaskNotes, withTaskNotes } from './taskNotes';
import { STREAM_MOTION, restoredStreamText, useStreamMotion } from './streamMotion';

vi.mock('streamdown', async importOriginal => {
  const actual = await importOriginal<typeof import('streamdown')>();
  return {
    ...actual,
    Streamdown: vi.fn((props: ComponentProps<typeof actual.Streamdown>) => createElement(actual.Streamdown, props)),
    parseMarkdownIntoBlocks: vi.fn(actual.parseMarkdownIntoBlocks),
  };
});

vi.mock('./streamMotion', async importOriginal => {
  const actual = await importOriginal<typeof import('./streamMotion')>();
  return { ...actual, useStreamMotion: vi.fn(actual.useStreamMotion) };
});

const prose = (markdown: string) => renderToStaticMarkup(createElement(Prose, { block: { type: 'text', markdown } as never }));
const streamingProse = (markdown: string) => renderToStaticMarkup(
  createElement(QuietEntranceContext.Provider, { value: { current: true } },
    createElement(Prose, { block: { type: 'text', markdown, streaming: true } as never })));

describe('oversized plain prose', () => {
  it.each([['static', prose], ['streaming', streamingProse]] as const)('chunks %s text exactly at grapheme boundaries', (_mode, render) => {
    const head = '中'.repeat(4095) + '👩🏽‍💻';
    const tail = '下一行\n继续阅读 [[PERF_END:1:200]]';
    const html = render(head + tail);
    const chunks = [...html.matchAll(/<div class="acp-prose-chunk">([^<]*)<\/div>/g)];
    expect(chunks.map(match => match[1])).toEqual([head, tail]);
    expect(html.replace(/<[^>]+>/g, '')).toBe(head + tail);
  });

  it('keeps short text and blocks with images on Streamdown, and allows intraword underscores', () => {
    expect(prose('a'.repeat(4095))).not.toContain('acp-prose-chunk');
    const markdown = 'a'.repeat(4096) + ' snake_case_id';
    expect(prose(markdown)).toContain('acp-prose-chunk');
    const html = renderToStaticMarkup(createElement(Prose, { block: {
      type: 'text', markdown, images: [{ uri: 'file:///example.png', mimeType: 'image/png' }],
    } }));
    expect(html).toContain('<p>');
    expect(html).not.toContain('acp-prose-chunk');
  });

  it.each([
    '[a](b)', '**bold**', ' _italic_', '__bold__', '中文_em_', '`code`', '\n[a]: /x', '[^1]', '<tag>', '\n\nnext', '\n- item',
    '\n + item', '\n1) item', '\n=', '  \nnext', '\n \t\nnext', 'https://example.com', 'www.example.com',
    'a@example.com', '&amp;', '\r', '---', '===', '\\*', '$$x$$', '<!--comment-->',
  ])('uses Streamdown when an oversized block contains %j', syntax => {
    expect(prose('a'.repeat(4096) + syntax)).not.toContain('acp-prose-chunk');
  });
});

describe('static tail boundaries', () => {
  it('prefers the last blank line before the goal and returns contiguous slices in reverse order', () => {
    const text = 'First paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n\nFourth paragraph.';
    let end = text.length;
    const slices: string[] = [];
    while (end) {
      const slice = carveTailSlice(text, end, 30);
      expect(slice.end).toBe(end);
      expect(slice.start).toBeLessThan(end);
      slices.unshift(text.slice(slice.start, end));
      end = slice.start;
    }
    expect(slices).toEqual(['First paragraph.\n\nSecond paragraph.\n\n', 'Third paragraph.\n\nFourth paragraph.']);
    expect(carveTailSlice(text, 25, 20)).toEqual({ start: 0, end: 25 });
  });

  it('preserves Markdown numbering at a single-newline cut', () => {
    const text = Array.from({ length: 12 }, (_, i) => `${i + 1}. A list item`).join('\n');
    const { start } = carveTailSlice(text, text.length, 35);
    expect(text.slice(start)).toBe('10. A list item\n11. A list item\n12. A list item');
    expect(prose(text.slice(start))).toContain('start="10"');
  });

  it.each(['```', '~~~'])('moves above a %s fence instead of starting inside at a blank line', mark => {
    const before = 'A paragraph above the fence.\n\n';
    const fence = `   ${mark}text\none code line\n\nanother code line\n  ${mark}\n\n`;
    const text = before + fence + 'A paragraph after the fence.';
    const { start } = carveTailSlice(text, text.length, 35);
    expect(start).toBe(before.length);
    expect(text.slice(start, start + fence.length)).toBe(fence);
    const html = prose(text.slice(start));
    expect(html.match(/class="code-fence/g)).toHaveLength(1);
    expect(html).toMatch(/another code line[\s\S]*<p>A paragraph after the fence.<\/p>/);
  });

  it('keeps a fence that starts at the beginning, even when there is no preceding blank line', () => {
    const text = '```\nFirst line\nSecond line\nThird line\n```\nEnd of the response';
    expect(carveTailSlice(text, text.length, 27).start).toBe(0);
  });

  it('falls back to a full log line and recognizes whitespace-only CRLF blank lines', () => {
    const text = 'one small line\ntwo small lines\nthird small line\nfourth small line';
    expect(text.slice(carveTailSlice(text, text.length, 19).start)).toBe('third small line\nfourth small line');
    const crlf = 'First paragraph\r\n \t\r\nSecond paragraph\r\nLast line';
    expect(crlf.slice(carveTailSlice(crlf, crlf.length, 11).start)).toBe('Second paragraph\r\nLast line');
  });

  it.each(['🙂', '👩🏽‍💻', 'e\u0301', 'e' + '\u0301'.repeat(48), '🇨🇦'])('does not cut through %s on a line with no breaks', cluster => {
    const after = 'y'.repeat(60);
    const text = 'x'.repeat(60) + cluster + after;
    for (let inside = 1; inside < cluster.length; inside++) {
      const start = carveTailSlice(text, text.length, after.length + cluster.length - inside).start;
      expect(text.slice(start)).toBe(after);
    }
  });

  it('keeps line-dense Markdown slices small without depending on its syntax', () => {
    const text = '8. A very short item\n'.repeat(8000);
    const { start } = carveTailSlice(text, text.length);
    const tail = text.slice(start);
    expect(tail.startsWith('8.')).toBe(true);
    expect(tail.split('\n').length).toBeLessThan(120);
  });

  it('never reads outside the lookback even when a closing fence has no opener nearby', () => {
    const text = '```\n' + 'one line of a log\n'.repeat(10_000) + '```\nEnd';
    const floor = text.length - 64 * 1024;
    const suffixOnly = {
      length: text.length,
      charCodeAt: (at: number) => {
        if (at < floor - 2) throw new Error('unexpected prefix read');
        return text.charCodeAt(at);
      },
      slice: (from: number, to: number) => {
        if (from < floor - 2) throw new Error('unexpected prefix slice');
        return text.slice(from, to);
      },
    } as unknown as string;
    const slice = carveTailSlice(suffixOnly, text.length);
    expect(slice.start).toBeGreaterThanOrEqual(floor);
    expect(text.charCodeAt(slice.start - 1)).toBe(10);
  });

  it('carves the tail of a 10 MiB line without searching back to a distant blank line', () => {
    const text = 'An old paragraph.\n\n' + 'x'.repeat(10 * 1024 * 1024);
    const slice = carveTailSlice(text, text.length);
    expect(slice.end - slice.start).toBe(20 * 1024);
  });
});

describe('settled Prose path selection', () => {
  it('keeps small Markdown whole, and uses native chunks for eligible small plain blocks', () => {
    const head = '**First paragraph**\n\n';
    const tail = '\n\n`end`';
    const text = head + 'a'.repeat(STATIC_SLICE_THRESHOLD - head.length - tail.length - 1) + tail;
    expect(text.length).toBeLessThan(STATIC_SLICE_THRESHOLD);
    const html = prose(text);
    expect(html).toContain('First paragraph');
    expect(html).not.toContain('[contain:layout_style]');
    expect(prose('plain text '.repeat(3700))).toContain('class="acp-prose-chunk"');
  });

  it('does not slice a large block with host-resolved images, or an active Markdown stream', () => {
    const markdown = '**Head**\n\n' + 'a'.repeat(STATIC_SLICE_THRESHOLD) + '\n\n`tail`';
    const withImages = renderToStaticMarkup(createElement(Prose, { block: {
      type: 'text', markdown, images: [{ uri: 'file:///example.png', mimeType: 'image/png' }],
    } }));
    for (const html of [withImages, streamingProse(markdown)]) {
      expect(html).toContain('data-streamdown="strong">Head');
      expect(html).not.toContain('[contain:layout_style]');
    }
    const streamedPlain = streamingProse('plain text '.repeat(5500));
    expect(streamedPlain).toContain('class="acp-prose-chunk"');
    expect(streamedPlain).not.toContain('[contain:layout_style]');
  });
});

// React's client renderer needs the host tree and events here; layout is modeled explicitly so rounding
// and late scroll events are deterministic without a browser emulator dependency.
class ProseTestElement extends EventTarget {
  readonly nodeType = 1;
  readonly namespaceURI = 'http://www.w3.org/1999/xhtml';
  readonly tagName: string;
  readonly attributes = new Map<string, string>();
  readonly style: Record<string, string> = {};
  readonly children: ProseTestElement[] = [];
  parentNode: ProseTestElement | null = null;
  nodeValue = '';
  overflowY = 'visible';
  scrollTop = 0;
  clientHeight = 600;
  clientWidth = 800;
  constructor(readonly ownerDocument: ProseTestDocument, name: string) { super(); this.tagName = name.toUpperCase(); }
  get parentElement() { return this.parentNode; }
  get firstChild() { return this.children[0] ?? null; }
  get firstElementChild() { return this.firstChild; }
  get textContent(): string { return this.nodeValue + this.children.map(child => child.textContent).join(''); }
  set textContent(value: string) { this.children.splice(0); this.nodeValue = value; }
  get isConnected() { return true; }
  get scrollHeight() { return this.getBoundingClientRect().height; }
  setAttribute(name: string, value: unknown) { this.attributes.set(name, String(value)); }
  removeAttribute(name: string) { this.attributes.delete(name); }
  hasAttribute(name: string) { return this.attributes.has(name); }
  appendChild(child: ProseTestElement) { this.insertBefore(child, null); }
  insertBefore(child: ProseTestElement, next: ProseTestElement | null) {
    child.parentNode?.removeChild(child);
    this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, child);
    child.parentNode = this;
  }
  removeChild(child: ProseTestElement) {
    this.children.splice(this.children.indexOf(child), 1);
    child.parentNode = null;
  }
  getBoundingClientRect() { return { top: 0, bottom: this.clientHeight, height: this.clientHeight }; }
  find(tag: string): ProseTestElement | undefined {
    if (this.tagName === tag) return this;
    for (const child of this.children) {
      const match = child.find(tag);
      if (match) return match;
    }
  }
}

class ProseTestDocument extends EventTarget {
  readonly nodeType = 9;
  readonly documentElement = this.createElement('html');
  readonly body = this.createElement('body');
  readonly defaultView = Object.assign(new EventTarget(), { HTMLIFrameElement: class {} });
  get activeElement() { return this.body; }
  createElement(name: string) { return new ProseTestElement(this, name); }
  createElementNS(_ns: string, name: string) { return this.createElement(name); }
  createTextNode(text: string) {
    const node = this.createElement('#text');
    Object.defineProperty(node, 'nodeType', { value: 3 });
    node.nodeValue = text;
    return node;
  }
}

function staticMount(quiet = true, motion = quiet ? STREAM_MOTION : { ...STREAM_MOTION, pace: false as const }) {
  const document = new ProseTestDocument();
  vi.stubGlobal('document', document);
  vi.stubGlobal('window', document.defaultView);
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('getComputedStyle', (el: ProseTestElement) => ({ overflowY: el.overflowY }));
  const scroller = document.createElement('div');
  scroller.setAttribute('data-thread', '');
  const body = document.createElement('div');
  scroller.appendChild(body);
  const root = createRoot(body as unknown as HTMLElement);
  const fire = (type: string, { isTrusted = true, ...props }: { isTrusted?: boolean; [key: string]: unknown } = {}) => scroller.dispatchEvent(
    Object.defineProperty(Object.assign(new Event(type), props), 'isTrusted', { value: isTrusted }),
  );
  const capture = vi.fn((el: HTMLElement) => {
    const kept = captureSliceScroll(el, false);
    return kept ? () => landSlice(kept) : undefined;
  });
  const render = (input: string | ComponentProps<typeof Prose>['block'], streaming = false, withCapture = true) => act(() => {
    const block = typeof input === 'string' ? { type: 'text' as const, markdown: input, streaming } : input;
    flushSync(() => root.render(createElement(QuietEntranceContext.Provider, { value: { current: quiet } },
      createElement(StaticProseScrollContext.Provider, { value: withCapture ? capture : undefined },
        createElement(Prose, { block, motion })))));
  });
  const dispose = () => {
    act(() => root.unmount());
    vi.useRealTimers();
    vi.unstubAllGlobals();
  };
  return { scroller, body, capture, render, fire, dispose };
}

function fadingText(el: ProseTestElement): ProseTestElement[] {
  return el.attributes.get('class') === 'stream-glyph' ? [el] : el.children.flatMap(fadingText);
}

it('shows the hidden backlog immediately, then paces and fades only new text', () => {
  vi.useFakeTimers();
  const { body, render, dispose } = staticMount(false, STREAM_MOTION);
  try {
    render('First', true);
    act(() => { vi.advanceTimersByTime(100); });
    const restored = { type: 'text', markdown: 'First and **second**.', streaming: true } as const;
    restoredStreamText.add(restored);
    render(restored);
    expect(body.textContent).toBe('First and second.');
    expect(fadingText(body)).toHaveLength(0);
    render(restored.markdown + ' Live.', true);
    expect(body.textContent).toBe('First and second.');
    act(() => { vi.advanceTimersByTime(700); });
    expect(body.textContent).toBe('First and second. Live.');
    expect(fadingText(body).map(el => el.textContent).join('').trim()).toBe('Live.');
  } finally { dispose(); }
});

it('typesets a split TeX closer during a stream and keeps the result when it settles', () => {
  const { body, render, dispose } = staticMount(false);
  try {
    const head = '开头\n\n\\[\n\\frac{a}{b}\n+ c\n';
    render(head, true);
    render(head + '\\', true);
    render(head + '\\]', true);
    expect(body.find('MFRAC')).toBeDefined();
    render(head + '\\]\n\n结尾', false);
    expect(body.find('MFRAC')).toBeDefined();
    expect(body.textContent).toContain('结尾');
  } finally { dispose(); }
});

it('does not replay earlier paragraphs when a late definition needs a document-wide parse', () => {
  const { body, render, dispose } = staticMount(false);
  try {
    const head = '第一段。\n\n第二段。\n\n第三段 [资料][ref]。';
    render(head, true);
    const merged = head + '\n\n[ref]: https://example.com/\n';
    render(merged, true);
    expect(body.textContent).toContain('第一段。');
    expect(body.find('A')?.attributes.get('href')).toBe('https://example.com/');
    expect(fadingText(body)).toHaveLength(0);
    render(merged + '\n\n继续输出。', true);
    expect(fadingText(body).map(el => el.textContent).join('')).toBe('继续输出。');
  } finally { dispose(); }
});

it('keeps a streamed reference label readable and inert until its complete destination lands', () => {
  const { body, render, dispose } = staticMount(false);
  try {
    const head = '完整路线见[步道地图]';
    for (const suffix of ['[', '[m', '[ma', '[map]', '[map]。']) {
      render(head + suffix, true);
      expect(body.textContent).toBe('完整路线见步道地图' + (suffix.endsWith('。') ? '。' : ''));
      expect(body.find('A')).toBeUndefined();
    }
    const reference = head + '[map]。\n\n';
    const definition = '[map]: https://example.com/map';
    for (let n = 1; n <= definition.length; n++) {
      render(reference + definition.slice(0, n), true);
      expect(body.textContent.trim()).toBe('完整路线见步道地图。');
      expect(body.find('A')).toBeUndefined();
    }
    render(reference + definition, false);
    expect(body.find('A')?.textContent).toBe('步道地图');
    expect(body.find('A')?.attributes.get('href')).toBe('https://example.com/map');
    render(reference + '[map]: javascript:example\n', true);
    expect(body.textContent).toContain('[blocked]');
    expect(body.find('A')).toBeUndefined();
  } finally { dispose(); }
});

it('preserves literal brackets, code and a reference that stays undefined at rest', () => {
  vi.useFakeTimers();
  const { body, render, dispose } = staticMount(false);
  try {
    render('`[label][id]` and array[a][b] and \\[label][id]', true);
    expect(body.textContent).toBe('[label][id] and array[a][b] and [label][id]');
    render('看[地图][map]。\n\n```text\n[map]: https://example.com/', true);
    expect(body.find('CODE')?.textContent).toContain('[map]: https://example.com/');
    render('看[地图][map]。', false);
    act(() => { vi.advanceTimersByTime(500); });
    expect(body.textContent).toBe('看[地图][map]。');
  } finally { dispose(); }
});

it('updates fading inline runs and retargets a link even when its label stays the same', () => {
  vi.useFakeTimers();
  const { body, render, dispose } = staticMount(false);
  try {
    const md = 'See `file.ts` and [source](https://example.com/a)';
    render(md, true);
    const anchor = body.find('A')!;
    const code = body.find('CODE')!;
    expect(fadingText(anchor)).toHaveLength(1);
    expect(fadingText(code)).toHaveLength(1);
    vi.advanceTimersByTime(300);
    render(md + ' now', true);
    expect(fadingText(anchor)).toHaveLength(0);
    expect(fadingText(code)).toHaveLength(0);
    render(md.replace('file.ts', 'file.tsx').replace('/a)', '/b)'), true);
    expect(body.find('A')?.attributes.get('href')).toBe('https://example.com/b');
    expect(body.find('CODE')?.textContent).toBe('file.tsx');
  } finally { dispose(); }
});

it('keeps the age of a fading run when a list reparents it into a paragraph', () => {
  vi.useFakeTimers();
  const { body, render, dispose } = staticMount(false);
  try {
    const head = '- First item\n- Second item';
    render(head, true);
    vi.advanceTimersByTime(300);
    const grown = head + ' still appearing';
    render(grown, true);
    const tail = () => fadingText(body).find(el => el.textContent.endsWith('appearing'))!;
    const before = tail();
    vi.advanceTimersByTime(90);
    render(grown + '\n\n- Third item', true);
    expect(tail()).not.toBe(before);
    expect(tail().style.animationDelay).toBe('-90ms');
  } finally { dispose(); }
});

const staticExample = (prefix: string, tail: string) => `**${prefix}**\n\n` +
  'A paragraph about the recorded progress, spanning several visual lines in the transcript. '.repeat(6).concat('\n\n').repeat(227) +
  `**${tail}** with [a link](https://example.com/) and \`inline code\`.\n\n6. First visible item\n7. Last visible item`;

it('mounts only the tail, then prepends on upward user scroll and preserves the tail and reading position', () => {
  vi.useFakeTimers();
  const { scroller, body, capture, render, fire, dispose } = staticMount();
  try {
    const text = staticExample('Unseen prefix', 'Shown tail');
    expect(text.length).toBeGreaterThanOrEqual(120 * 1024);
    vi.mocked(Streamdown).mockClear();
    render(text);
    const block = body.firstElementChild!;
    const tail = block.firstElementChild!;
    const initialLink = tail.find('A');
    expect(block.children).toEqual([tail]);
    expect(tail.textContent).toContain('Shown tail');
    expect(tail.textContent).not.toContain('Unseen prefix');
    expect(tail.find('SPAN')?.attributes.get('data-streamdown')).toBe('strong');
    expect(initialLink?.attributes.get('href')).toBe('https://example.com/');
    expect(tail.find('OL')?.attributes.get('start')).toBe('6');
    expect(tail.find('CODE')?.textContent).toBe('inline code');

    const sliceHeight = 1200.6;
    const preceding = 180;
    const margin = () => Number.parseFloat(body.style.marginTop ?? '') || 0;
    const rect = (top: number, height: number) => ({ top, bottom: top + height, height });
    const blockTop = () => preceding + margin() - scroller.scrollTop;
    const totalHeight = () => preceding + block.children.length * sliceHeight + 800;
    scroller.getBoundingClientRect = () => rect(0, scroller.clientHeight);
    body.getBoundingClientRect = () => rect(margin() - scroller.scrollTop, totalHeight());
    block.getBoundingClientRect = () => rect(blockTop(), block.children.length * sliceHeight);
    tail.getBoundingClientRect = () => rect(blockTop() + block.children.indexOf(tail) * sliceHeight, sliceHeight);
    let offset = 1000;
    Object.defineProperties(scroller, {
      scrollTop: { get: () => offset, set: (top: number) => { offset = Math.round(top); } },
      scrollHeight: { get: () => Math.round(totalHeight() + margin()) },
    });
    const scroll = (top: number) => { scroller.scrollTop = top; fire('scroll'); };
    const wheel = (deltaY: number, props?: object) => fire('wheel', { deltaX: 0, deltaY, ...props });
    act(() => { vi.runAllTimers(); });
    // A session's initial pin and a subsequent history prepend both produce scroll without reader input.
    scroll(600);
    wheel(20);
    wheel(-20, { isTrusted: false });
    act(() => { vi.runAllTimers(); });
    expect(block.children).toEqual([tail]);
    expect(capture).not.toHaveBeenCalled();

    scroll(1400);
    wheel(-20);
    scroll(1300);
    act(() => { vi.runAllTimers(); });
    expect(block.children).toEqual([tail]);
    wheel(-500);
    scroll(870);
    const before = tail.getBoundingClientRect().top;
    act(() => { vi.runAllTimers(); });
    expect(capture).toHaveBeenCalledTimes(1);
    expect(block.children).toHaveLength(2);
    expect(block.children[1]).toBe(tail);
    expect(tail.find('A')).toBe(initialLink);
    expect(Streamdown).toHaveBeenCalledTimes(2); // The original tail and the prepended slice only.
    expect(Math.abs(tail.getBoundingClientRect().top - before)).toBeLessThanOrEqual(1);
    fire('scroll');
    scroll(700);
    act(() => { vi.runAllTimers(); });
    expect(block.children).toHaveLength(2);

    render(staticExample('New hidden head', 'Replacement'));
    expect(block.children).toHaveLength(1);
    expect(block.textContent).toContain('Replacement');
    expect(block.textContent).not.toMatch(/Shown tail|New hidden head/);
  } finally { dispose(); }
});

it('uses the nearest overflow ancestor and accepts an upward wheel at its clamped top', () => {
  vi.useFakeTimers();
  const { scroller, body, capture, render, fire, dispose } = staticMount();
  try {
    scroller.removeAttribute('data-thread');
    scroller.overflowY = 'auto';
    render(staticExample('Earlier text', 'Tail'), false, false);
    const block = body.firstElementChild!;
    const tail = block.firstElementChild!;
    tail.getBoundingClientRect = () => {
      const top = (block.children.length - 1) * 900 - scroller.scrollTop;
      return { top, bottom: top + 900, height: 900 };
    };
    fire('wheel', { deltaX: 0, deltaY: -10 });
    act(() => { vi.runAllTimers(); });
    expect(block.children).toHaveLength(2);
    expect(block.children[1]).toBe(tail);
    expect(capture).not.toHaveBeenCalled();
    expect(tail.getBoundingClientRect().top).toBe(0);
    fire('scroll');
    act(() => { vi.runAllTimers(); });
    expect(block.children).toHaveLength(2);
  } finally { dispose(); }
});

it.each(['Markdown', 'plain'])('keeps the large %s streaming path when a live block settles', kind => {
  vi.useFakeTimers();
  const { body, render, dispose } = staticMount();
  try {
    const head = 'Visible head';
    const filler = 'always visible '.repeat(3480);
    const markdown = kind === 'plain' ? head + ' ' + filler : `**${head}**\n\n${filler}\n\n\`end\``;
    render(markdown, true);
    render(markdown);
    act(() => { vi.runAllTimers(); });
    expect(body.textContent).toContain(head);
    const className = body.firstChild?.firstChild?.attributes.get('class');
    if (kind === 'plain') expect(className).toBe('acp-prose-chunks');
    else expect(className ?? '').not.toContain('[contain:layout_style]');
  } finally { dispose(); }
});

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
      'See [the plan](acpira://session/abc-1), [turn 5](acpira://session/abc-1?turn=5&text=hello%20world) and [VS Code](vscode://hotic.acpira/session/def_2).',
      'Inline `[Wrapped](acpira://session/ghi)` and `acpira://session/jkl`.',
      'Web [site](https://example.com), file [a.ts](file:///repo/a.ts#L3), other <vscode://other.ext/x>.',
    ].join('\n\n');
    const html = renderToStaticMarkup(createElement(OpenSessionContext.Provider, { value: () => {} },
      createElement(OpenToolFileContext.Provider, { value: () => {} }, createElement(Prose, { block: { type: 'text', markdown: md } as never }))));
    expect(html).toContain('href="#acpira-session:abc-1"');
    expect(html).toContain('href="#acpira-session:abc-1?turn=5&amp;t64=aGVsbG8gd29ybGQ"');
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
  const fullPlugins = { cjk, math: createProseMathPlugin() };
  const fullRehype = [
    defaultRehypePlugins.raw!,
    rewriteFileHrefs,
    rewriteTaskNotes,
    withTaskNotes(withDisplayMath(defaultRehypePlugins.sanitize!)),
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
    ['currency ranges and shell vars', 'Ranges $5-$10 or $100/$200 and $HOME/$USER or ^foo$ and ^bar$ stay plain.'],
    ['single dollar inline math', 'Noise $x_t = \\sqrt{\\bar{\\alpha}_t}x_0$ and CJK 步数$T=4$到$T=64$ after $5 fee.'],
    ['backslash paren/bracket', 'Compute \\(x^2\\) and \\[y^2\\].'],
    ['double dollar math', 'Display math:\n\n$$\nx^2 + y^2 = z^2\n$$'],
    ['fenced math block (backticks)', '```math\nx^2 + y^2\n```'],
    ['fenced math block (tildes)', '~~~math\na + b\n~~~'],
  ])('matches full-plugin Streamdown output for %s', (_label, md) => {
    expect(prose(md)).toBe(refStatic(md));
  });

  it.each([['static', prose], ['streaming', streamingProse],
    ['document', (text: string) => renderToStaticMarkup(createElement(DocumentProse, { text }))]] as const)(
    'renders TeX delimiters in %s prose without changing the formula body', (_mode, render) => {
      const text = String.raw`注意力 \(Q\) 与 \(K\)

\[
\operatorname{Attention}(Q,K,V)
=\operatorname{softmax}
\left(\frac{QK^\top}{\sqrt{d_k}}\right)V
\]

\[P(x_t\mid x_1,x_2,\ldots,x_{t-1})\]`;
      const html = render(text);
      expect(html.match(/class="katex-display"/g)).toHaveLength(2);
      expect(html.match(/class="katex"/g)).toHaveLength(4);
      expect(html).toContain('<mfrac>');
      expect(html).toContain('<msqrt>');
      expect(html).not.toContain('katex-error');
    });

  it('leaves literal delimiters, code, incomplete expressions and dollar prose alone', () => {
    const text = [
      String.raw`\\(literal\\) and \\[literal\\] cost $5 or $10.`, '`\\(inline code\\)`',
      '```text\n\\[\ncode\n\\]\n```', String.raw`\[unclosed`, String.raw`\(unfinished`,
    ].join('\n\n');
    for (const html of [prose(text), streamingProse(text)]) {
      expect(html).not.toContain('class="katex"');
      expect(html).toContain('\\(inline code\\)');
      expect(html).toContain('\\[');
      expect(html).toContain('unfinished');
    }
  });

  it('keeps multiline TeX operators and matrix row breaks inside the display', () => {
    const text = String.raw`前言
\[
\begin{bmatrix}a & b \\ c & d\end{bmatrix}
+ I
\]
结尾`;
    for (const render of [prose, streamingProse]) {
      const html = render(text + '\n\n' + text);
      expect(html.match(/class="katex-display"/g), render.name).toHaveLength(2);
      expect(html).toContain('<mtable');
      expect(html).not.toContain('<ul');
      expect(html).toContain('结尾');
    }
  });

  it('preserves Markdown around unclosed TeX and leaves the next valid formula available', () => {
    const source = 'before\n\\[\nunfinished\n\n- item\n\n```ts\nconst x = 1;\n```\n\n\\[x^2\\]\n\nafter';
    for (const render of [prose, streamingProse]) {
      const html = render(source);
      expect(html).toContain('<ul');
      expect(html).toContain('code-fence');
      expect(html).toContain('unfinished');
      expect(html.match(/class="katex-display"/g)).toHaveLength(1);
    }
  });

  it('keeps a backslash-heavy path with dollar prose out of KaTeX and picks up a later formula', () => {
    const path = `Read $PATH C:${'\\dir'.repeat(20)}; costs $10.`;
    expect(hasSingleDollarMath(path)).toBe(false);
    expect(prose(path)).not.toContain('class="katex"');

    const mixed = path + String.raw` Then compute $\$5 + x$.`;
    expect(hasSingleDollarMath(mixed)).toBe(true);
    for (const html of [prose(mixed), streamingProse(mixed)]) {
      expect(html).toContain('$10');
      expect(html.match(/class="katex"/g)).toHaveLength(1);
    }
  });

  it('keeps JSX and entities literal while a fence streams and parses real HTML after the closer', () => {
    const body = 'const el = <span>{x || "&amp;"}</span>;\n'.repeat(20) + 'return el;';
    const open = '```tsx\n' + body;
    expect(streamingProse(open)).toBe(prose(open));
    const closed = streamingProse(open + '\n```\n\n<em>After</em>');
    expect(closed).toContain('&lt;span&gt;');
    expect(closed).toMatch(/<em>.*After.*<\/em>/);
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

    const math = 'Inline $$x^2 + 1$$ and $y_i = 2$ stay KaTeX while $5 and $10 stay prose.';
    for (const html of [prose(math), streamingProse(math)]) {
      expect(html).toContain('katex');
      expect(html).toContain('$5 and $10');
    }

    const fencedMath = '```math\nx^2 + y^2\n```';
    for (const html of [prose(fencedMath), streamingProse(fencedMath)]) {
      expect(html).toContain('katex');
      expect(html).not.toContain('code-fence');
    }

    const nonMath = 'Price is $5 or $10 and \\\\(a+b\\\\).';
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

  it('keeps the live splitter and Markdown semantics after the same Prose renders busy then settled', () => {
    const markdown = [
      '**bold** with `code`, [safe](https://example.com/ok) and [evil](javascript:alert(1)).',
      '| Col A | Col B |\n| --- | --- |\n| 1 | 2 |',
      '$$x^2 + 1$$',
      '<task-notification>\n<task-id>t99</task-id>\n<summary>Build passed</summary>\n</task-notification>',
      'An incomplete **tail',
    ].join('\n\n');
    // SSR normally only takes one snapshot. A render-phase update re-renders this same Prose
    // with the settling flag cleared while retaining its hook state, including wasStreamedRef.
    vi.mocked(useStreamMotion).mockImplementation(function useBusyThenSettled() {
      const [busy, setBusy] = useState(true);
      if (busy) setBusy(false);
      return { animated: STREAM_MOTION.animation, animating: busy };
    });
    vi.mocked(parseMarkdownIntoBlocks).mockClear();
    let html: string;
    try {
      html = prose(markdown);
    } finally {
      vi.mocked(useStreamMotion).mockReset();
    }
    for (const token of ['data-streamdown="strong">bold', '<code', 'href="https://example.com/ok"',
      '[blocked]', '<table', 'Col B', 'katex', 'data-task-note', 'Build passed', 't99', 'An incomplete **tail']) {
      expect(html).toContain(token);
    }
    expect(html).not.toMatch(/javascript:|stream-glyph/);
    expect(parseMarkdownIntoBlocks).toHaveBeenCalledWith(isolateTaskNotes(markdown));
  });

  it('preserves document-wide reference links when rendered by the live splitter', () => {
    const markdown = '[use][dest]\n\nBetween paragraphs.\n\n[dest]: https://example.com/reference';
    expect(streamingProse(markdown)).toContain('href="https://example.com/reference"');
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

describe('GitHub blockquote alerts', () => {
  it.each([
    ['NOTE', 'note', 'Note'],
    ['TIP', 'tip', 'Tip'],
    ['IMPORTANT', 'important', 'Important'],
    ['WARNING', 'warning', 'Warning'],
    ['CAUTION', 'caution', 'Caution'],
    ['tip', 'tip', 'Tip'],
  ] as const)('renders > [!%s] as a %s alert without leaking the raw marker', (raw, kind, label) => {
    const html = prose(`> [!${raw}]\n> Useful detail.\n>\n> 1. First item`);
    expect(html).toContain(`data-alert="${kind}"`);
    expect(html).toContain(`<div class="acp-alert-title">`);
    expect(html).toContain(`<span>${label}</span>`);
    expect(html).toContain('Useful detail.');
    expect(html).toContain('First item');
    expect(html).not.toContain(`[!${raw}]`);
  });

  it('supports inline openings and empty marker paragraphs without leaving blank paragraphs', () => {
    const inline = prose('> [!TIP] Opening summary:\n>\n> 1. NUMA `taskset` fix');
    expect(inline).toContain('data-alert="tip"');
    expect(inline).toContain('<p>Opening summary:</p>');
    expect(inline).not.toContain('[!TIP]');

    const separated = prose('> [!NOTE]\n>\n> 1. First item');
    expect(separated).toContain('data-alert="note"');
    expect(separated).not.toContain('<p></p>');
    expect(separated).toContain('<ol');

    const boldLead = prose('> [!IMPORTANT] **Bold** lead');
    expect(boldLead).toContain('data-alert="important"');
    expect(boldLead).toContain('Bold');
    expect(boldLead).not.toContain('[!IMPORTANT]');
  });

  it('keeps non-alert quotes and adjacent-text markers literal', () => {
    for (const md of [
      '> Regular quote.',
      '> [!UNKNOWN]\n> Not an alert.',
      '> [!TIP]adjacent text',
      '> [!TIP]`code`',
      '> Text before [!TIP] marker',
    ]) {
      const html = prose(md);
      expect(html).not.toContain('data-alert=');
    }
  });

  it('strips the marker before streaming glyph runs', () => {
    const html = streamingProse('> [!WARNING]\n> Check the lock before retrying.');
    expect(html).toContain('data-alert="warning"');
    expect(html).not.toContain('[!WARNING]');
    expect(html).toContain('Check the lock before retrying.');
  });
});
