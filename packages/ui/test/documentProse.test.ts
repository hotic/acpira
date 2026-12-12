import { createElement as el } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { ThemeContext, type Theme } from '../look';
import { DocumentImageUrl } from '../markdown/DocumentImage';
import { MarkdownParts } from '../markdown/StagedParts';
import { documentImageUrl } from '../panel/files';

const resolve = (ref: string) => documentImageUrl('/file', '/repo', 'docs/guide.md', ref);
const render = (text: string, theme: Theme = 'dark') => renderToStaticMarkup(el(ThemeContext.Provider, { value: theme },
  el(DocumentImageUrl.Provider, { value: resolve }, el(MarkdownParts, { text, surface: 'document' }))));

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
});
