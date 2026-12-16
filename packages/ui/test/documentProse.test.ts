import { act, createElement as el } from 'react';
import { createRoot } from 'react-dom/client';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ThemeContext, type Theme } from '../look';
import { DocumentImageUrl, DocumentSvg, type DocumentSvgLoader } from '../markdown/DocumentImage';
import { MarkdownParts } from '../markdown/StagedParts';
import { documentImageUrl, documentSvgPath, svgDataUrl } from '../panel/files';

const resolve = (ref: string) => documentImageUrl('/file', '/repo', 'docs/guide.md', ref);
const render = (text: string, theme: Theme = 'dark', svg?: DocumentSvgLoader) => renderToStaticMarkup(el(ThemeContext.Provider, { value: theme },
  el(DocumentImageUrl.Provider, { value: resolve },
    el(DocumentSvg.Provider, { value: svg }, el(MarkdownParts, { text, surface: 'document' })))));

class TestNode extends EventTarget {
  readonly nodeType = 1;
  readonly namespaceURI = 'http://www.w3.org/1999/xhtml';
  readonly tagName: string;
  readonly attributes = new Map<string, string>();
  readonly style: Record<string, string> = {};
  readonly children: TestNode[] = [];
  parentNode: TestNode | null = null;
  nodeValue = '';
  constructor(readonly ownerDocument: TestDoc, name: string) { super(); this.tagName = name.toUpperCase(); }
  get parentElement() { return this.parentNode; }
  get firstChild() { return this.children[0] ?? null; }
  setAttribute(name: string, value: unknown) { this.attributes.set(name, String(value)); }
  removeAttribute(name: string) { this.attributes.delete(name); }
  appendChild(child: TestNode) { this.insertBefore(child, null); }
  insertBefore(child: TestNode, next: TestNode | null) {
    child.parentNode?.removeChild(child);
    this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, child);
    child.parentNode = this;
  }
  removeChild(child: TestNode) {
    this.children.splice(this.children.indexOf(child), 1);
    child.parentNode = null;
  }
  all(tag: string): TestNode[] {
    const out: TestNode[] = [];
    if (this.tagName === tag) out.push(this);
    for (const child of this.children) out.push(...child.all(tag));
    return out;
  }
}

class TestDoc extends EventTarget {
  readonly nodeType = 9;
  readonly documentElement = new TestNode(this, 'html');
  readonly body = new TestNode(this, 'body');
  readonly defaultView = Object.assign(new EventTarget(), { HTMLIFrameElement: class {} });
  get activeElement() { return this.body; }
  createElement(name: string) { return new TestNode(this, name); }
  createElementNS(_ns: string, name: string) { return this.createElement(name); }
  createTextNode(text: string) {
    const node = this.createElement('#text');
    Object.defineProperty(node, 'nodeType', { value: 3 });
    node.nodeValue = text;
    return node;
  }
}

describe('file document Markdown', () => {
  it('keeps badge links inline and resolves the image in a linked table cell from the document', () => {
    const html = render('[![MIT](https://example.com/mit.svg)](LICENSE)\n[![Release](https://example.com/v.svg)](https://example.com/releases)\n\n<table><tr><td><a href="../media/demo.gif"><img src="../media/demo.gif" width="100%" alt="demo"></a></td></tr></table>');
    expect(html).toContain('href="#acpira-file:LICENSE"');
    expect(html).toContain('href="https://example.com/releases"');
    expect(html).toContain('href="#acpira-file:..%2Fmedia%2Fdemo.gif"');
    expect(html).toContain('src="/file?root=%2Frepo&amp;image=media%2Fdemo.gif"');
    expect(html).toContain('width="100%"');
    expect(html).not.toMatch(/\[blocked\]|<button/);
  });

  it('opens document links with fragments as files and keeps the chat attachment policy separate', () => {
    const text = '[Guide](docs/guide.md#intro)\n\n![demo](demo.gif)';
    expect(render(text)).toContain('href="#acpira-file:docs%2Fguide.md"');
    expect(renderToStaticMarkup(el(MarkdownParts, { text, surface: 'chat' }))).not.toContain('<img');
  });

  it('uses the app theme for picture sources and preserves the fallback', () => {
    const text = '<picture>\n<source media="(prefers-color-scheme: dark)" srcset="../dark.png">\n<source media="(prefers-color-scheme: light)" srcset="https://example.com/light.png">\n<img src="fallback.png" alt="diagram">\n</picture>';
    const dark = render(text), light = render(text, 'light');
    expect(dark).toContain('srcSet="/file?root=%2Frepo&amp;image=dark.png"');
    expect(dark).not.toContain('light.png');
    expect(light).toContain('srcSet="https://example.com/light.png"');
    expect(light).not.toContain('dark.png');
    expect(dark).toContain('src="/file?root=%2Frepo&amp;image=docs%2Ffallback.png"');
  });

  it('accepts encoded filenames and limits automatic reads to project raster images', () => {
    expect(resolve('/media/a%20%23.png?raw=1')).toBe('/file?root=%2Frepo&image=media%2Fa%20%23.png');
    for (const ref of ['../../image.png', '../notes.txt', '../logo.svg', 'file:///shot.png', '//host/a.png']) expect(resolve(ref)).toBeUndefined();
  });

  it('resolves project-relative SVGs and encodes valid SVG markup as data URLs', () => {
    expect(documentSvgPath('README.zh-CN.md', 'docs/assets/logo.svg')).toBe('docs/assets/logo.svg');
    expect(documentSvgPath('docs/guide.md', '../logo.svg')).toBe('logo.svg');
    expect(documentSvgPath('docs/guide.md', '/assets/a%20%23.svg?raw=1')).toBe('assets/a #.svg');
    for (const ref of ['../../logo.svg', '../notes.txt', 'file:///shot.svg', '//host/a.svg']) {
      expect(documentSvgPath('docs/guide.md', ref)).toBeUndefined();
    }
    const logo = '<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256"><path fill="#10b981"/></svg>';
    expect(svgDataUrl(logo)).toBe(`data:image/svg+xml;charset=utf-8,${encodeURIComponent(logo)}`);
    expect(svgDataUrl('not an svg')).toBeUndefined();
  });

  it('loads relative SVGs in HTML img tags, Markdown images, and picture sources as inert data URLs', async () => {
    const doc = new TestDoc();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', doc.defaultView);
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    const logo = '<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256"><rect fill="#10b981"/></svg>';
    const darkLogo = '<svg xmlns="http://www.w3.org/2000/svg"><rect fill="#fff"/></svg>';
    const files: Record<string, string> = {
      'docs/assets/logo.svg': svgDataUrl(logo)!,
      'docs/assets/dark.svg': svgDataUrl(darkLogo)!,
    };
    const pending = new Map<string, ((value: string | undefined) => void)[]>();
    const cache = new Map<string, string | null>();
    const loader: DocumentSvgLoader = {
      resolve: ref => documentSvgPath('README.zh-CN.md', ref),
      known: path => cache.get(path),
      load: path => new Promise(resolveLoad => {
        const list = pending.get(path) ?? [];
        list.push(value => {
          cache.set(path, value ?? null);
          resolveLoad(value);
        });
        pending.set(path, list);
      }),
    };
    const settle = (path: string, value: string | undefined) => {
      for (const fn of pending.get(path) ?? []) fn(value);
    };
    const container = doc.createElement('div');
    const root = createRoot(container as unknown as Element);
    const markdown = [
      '<p align="center"><img src="docs/assets/logo.svg" alt="Beryl" width="96"></p>',
      '',
      '![Beryl](docs/assets/logo.svg)',
      '',
      '<img src="docs/assets/missing.svg" alt="Missing">',
      '',
      '<picture>',
      '<source media="(prefers-color-scheme: dark)" srcset="docs/assets/dark.svg">',
      '<img src="docs/assets/logo.svg" alt="Themed">',
      '</picture>',
    ].join('\n');
    try {
      await act(async () => {
        root.render(el(ThemeContext.Provider, { value: 'dark' },
          el(DocumentImageUrl.Provider, { value: ref => documentImageUrl('/file', '/repo', 'README.zh-CN.md', ref) },
            el(DocumentSvg.Provider, { value: loader },
              el(MarkdownParts, { text: markdown, surface: 'document' })))));
      });
      const initialImgs = container.all('IMG');
      expect(initialImgs).toHaveLength(4);
      // Pending SVGs omit alt to avoid flashing a broken-image box before the read completes.
      expect(initialImgs[0]!.attributes.get('src')).toBeUndefined();
      expect(initialImgs[0]!.attributes.get('alt')).toBe('');

      await act(async () => {
        settle('docs/assets/logo.svg', files['docs/assets/logo.svg']);
        settle('docs/assets/dark.svg', files['docs/assets/dark.svg']);
        settle('docs/assets/missing.svg', undefined);
      });

      const imgs = container.all('IMG');
      expect(imgs[0]!.attributes.get('src')).toBe(files['docs/assets/logo.svg']);
      expect(imgs[0]!.attributes.get('alt')).toBe('Beryl');
      expect(imgs[0]!.attributes.get('width')).toBe('96');
      expect(imgs[1]!.attributes.get('src')).toBe(files['docs/assets/logo.svg']);
      expect(imgs[1]!.attributes.get('alt')).toBe('Beryl');
      expect(imgs[2]!.attributes.get('src')).toBeUndefined();
      expect(imgs[2]!.attributes.get('alt')).toBe('Missing');

      const sources = container.all('SOURCE');
      expect(sources).toHaveLength(1);
      expect(sources[0]!.attributes.get('srcset') ?? sources[0]!.attributes.get('srcSet')).toBe(files['docs/assets/dark.svg']);
    } finally {
      act(() => root.unmount());
      vi.unstubAllGlobals();
    }
  });
});
