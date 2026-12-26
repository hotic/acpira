import { describe, expect, it } from 'vitest';
import { decodeFileHref, decodeLocalImageSrc, decodeSessionHref, encodeFileHref, parseCodeSessionLink, parseFileLink, parseLinkTarget, parseWrappedLink, resolveSessionPath, rewriteFileHrefs, sameImageSource, toFileHref } from '../markdown/fileLinks';
import { rowImage } from '../chat/toolDetails';

describe('parseFileLink', () => {
  it('keeps an encoded line-like filename literal and accepts UNC directories', () => {
    expect(parseFileLink('file:///C:/repo/a%23L12')).toEqual({ path: 'C:/repo/a#L12' });
    expect(parseFileLink(String.raw`\\server\share\folder`)).toEqual({ path: String.raw`\\server\share\folder` });
  });

  it('ignores malformed file URI encoding without throwing during rendering', () => {
    expect(parseFileLink('file:///C:/repo/bad%xx.txt')).toBeUndefined();
  });

  it.each([
    ['.agents/knowledge/npcs/ganzel/alena/overview.md', { path: '.agents/knowledge/npcs/ganzel/alena/overview.md' }],
    ['src/foo.ts', { path: 'src/foo.ts' }],
    ['./src/foo.ts', { path: './src/foo.ts' }],
    ['../foo.ts', { path: '../foo.ts' }],
    ['/repo/a.ts', { path: '/repo/a.ts' }],
    ['foo.ts:12', { path: 'foo.ts', line: 12 }],
    ['src/a.ts#L12', { path: 'src/a.ts', line: 12 }],
    ['src/a.ts#L12-20', { path: 'src/a.ts', line: 12 }],
    ['overview.md', { path: 'overview.md' }],
    ['C:\\repo\\a.ts:27', { path: 'C:\\repo\\a.ts', line: 27 }],
    ['file:///repo/src/a.ts', { path: '/repo/src/a.ts' }],
    ['file:///repo/my%20file.ts', { path: '/repo/my file.ts' }],
    ['file:///repo/src/a.ts#L9', { path: '/repo/src/a.ts', line: 9 }],
    ['file:///C:/repo/a.ts', { path: 'C:/repo/a.ts' }],
  ])('accepts %s', (text, expected) => {
    expect(parseFileLink(text)).toEqual(expected);
  });

  it.each([
    'https://example.com/a.ts',
    'http://example.com',
    'mailto:a@b.com',
    'javascript:alert(1)',
    'e.g.',
    'hello world',
    '#footnote-1',
    'www.example.com',
    'not a path',
    '',
  ])('rejects %s', text => {
    expect(parseFileLink(text)).toBeUndefined();
  });
});

// GPT wraps whole Markdown links in backticks: `[Shell.tsx](file:///repo/src/Shell.tsx)`
describe('parseWrappedLink', () => {
  it.each([
    ['[Shell.tsx](file:///repo/src/Shell.tsx)', { label: 'Shell.tsx', file: { path: '/repo/src/Shell.tsx' } }],
    ['[Shell.tsx:240-284](file:///repo/src/Shell.tsx)', { label: 'Shell.tsx:240-284', file: { path: '/repo/src/Shell.tsx', line: 240 } }],
    ['[a.ts:3](file:///repo/a.ts#L9)', { label: 'a.ts:3', file: { path: '/repo/a.ts', line: 9 } }],
    ['[config](src/config.ts)', { label: 'config', file: { path: 'src/config.ts' } }],
    ['[my file](<file:///repo/my%20file.ts>)', { label: 'my file', file: { path: '/repo/my file.ts' } }],
  ])('unwraps %s', (text, expected) => {
    expect(parseWrappedLink(text)).toEqual(expected);
  });

  it.each([
    '[docs](https://example.com/a.ts)',
    '[Shell.tsx](file:///repo/src/Shell.tsx',
    '[](file:///repo/a.ts)',
    'Shell.tsx',
    'arr[0](x)',
    '[a](not a path)',
  ])('leaves %s alone', text => {
    expect(parseWrappedLink(text)).toBeUndefined();
  });
});

describe('file href encoding', () => {
  it('round-trips path and line through the harden-safe hash', () => {
    const href = encodeFileHref('/repo/src/a.ts', 12);
    expect(href.startsWith('#acpira-file:')).toBe(true);
    expect(decodeFileHref(href)).toEqual({ path: '/repo/src/a.ts', line: 12 });
    expect(parseFileLink(href)).toEqual({ path: '/repo/src/a.ts', line: 12 });
  });

  it('rewrites workspace urls and leaves http(s) alone', () => {
    expect(toFileHref('file:///repo/a.ts')).toBe(encodeFileHref('/repo/a.ts'));
    expect(toFileHref('src/foo.ts:3')).toBe(encodeFileHref('src/foo.ts', 3));
    expect(toFileHref('https://example.com/a.ts')).toBe('https://example.com/a.ts');
  });

  it('rewrites file:// anchors before sanitize would drop them', () => {
    const tree = {
      type: 'root',
      children: [{
        type: 'element',
        tagName: 'a',
        properties: { href: 'file:///repo/a.ts#L4' },
        children: [{ type: 'text' }],
      }],
    };
    rewriteFileHrefs()(tree);
    expect(tree.children[0]!.properties.href).toBe(encodeFileHref('/repo/a.ts', 4));
  });

  it('decodes the percent-encoding the Markdown parser puts on non-ASCII and spaces in a plain path href', () => {
    expect(parseLinkTarget('C:/Users/Tea/materials/%E7%B4%A0%E6%9D%90-1031/README.md')).toEqual({ path: 'C:/Users/Tea/materials/素材-1031/README.md' });
    expect(parseLinkTarget('docs/my%20notes.md:7')).toEqual({ path: 'docs/my notes.md', line: 7 });
    expect(parseLinkTarget('/a/100%25.md')).toEqual({ path: '/a/100%.md' });
    // An encoded `#` is part of the name, not a line anchor; a malformed escape keeps the path as written
    expect(parseLinkTarget('/repo/a%23L12')).toEqual({ path: '/repo/a#L12' });
    expect(parseLinkTarget('/repo/bad%zz.md')).toEqual({ path: '/repo/bad%zz.md' });
    const a = { type: 'element', tagName: 'a', properties: { href: '/repo/%E6%A0%B8%E5%AF%B9/README.md' }, children: [] };
    rewriteFileHrefs()({ type: 'root', children: [a] });
    expect(a.properties.href).toBe(encodeFileHref('/repo/核对/README.md'));
  });

  it('marks local image sources path-relative (harden blocks hash image URLs) and turns their paragraph into a div', () => {
    const img = (src: string) => ({ type: 'element', tagName: 'img', properties: { src }, children: [] });
    const tree = { type: 'root', children: [
      { type: 'element', tagName: 'p', properties: {}, children: [img('/tmp/my%20shot.png'), img('https://x.test/a.png')] },
      { type: 'element', tagName: 'p', properties: {}, children: [img('data:image/png;base64,AA==')] },
    ] };
    rewriteFileHrefs()(tree);
    const [first, second] = tree.children;
    expect(first!.tagName).toBe('div');
    expect(second!.tagName).toBe('p');
    const local = first!.children[0]!.properties.src;
    expect(local.startsWith('/__acpira-image__/')).toBe(true);
    expect(decodeLocalImageSrc(local)).toBe('/tmp/my%20shot.png');
    // The parser percent-encodes what the host kept as written
    expect(sameImageSource(decodeLocalImageSrc(local)!, '/tmp/my shot.png')).toBe(true);
    expect(first!.children[1]!.properties.src).toBe('https://x.test/a.png');
    expect(second!.children[0]!.properties.src).toBe('data:image/png;base64,AA==');
  });
});

describe('session links in replies', () => {
  it('rewrite session anchors to the harden-safe hash and leave other schemes alone', () => {
    const a = (href: string) => ({ type: 'element', tagName: 'a', properties: { href }, children: [] });
    const tree = {
      type: 'root',
      children: [
        a('acpira://session/s1'),
        a('cursor://hotic.acpira/session/s2?windowId=1'),
        a('vscode://hotic.acpira/session/s2?turn=5&text=hello%20world'),
        a('vscode://other.ext/session/s3'),
        a('#acpira-session:s4'),
      ],
    };
    rewriteFileHrefs()(tree);
    expect(tree.children.map(c => c.properties.href)).toEqual([
      '#acpira-session:s1',
      '#acpira-session:s2',
      '#acpira-session:s2?turn=5&t64=aGVsbG8gd29ybGQ',
      'vscode://other.ext/session/s3',
      '#acpira-session:s4',
    ]);
    expect(decodeSessionHref('#acpira-session:s1')).toEqual({ id: 's1' });
    expect(decodeSessionHref('#acpira-session:s2?turn=5-7&text=foo%20bar')).toEqual({ id: 's2', turn: 5, to: 7, text: 'foo bar' });
    expect(decodeSessionHref('#acpira-session:s2?turn=5&t64=aGVsbG8gd29ybGQ')).toEqual({ id: 's2', turn: 5, text: 'hello world' });
    expect(decodeSessionHref('#acpira-session:../x')).toBeUndefined();
  });

  it('find a session link in inline code, with the label of a wrapped Markdown link', () => {
    expect(parseCodeSessionLink('[Plan](acpira://session/p1)')).toEqual({ id: 'p1', label: 'Plan' });
    expect(parseCodeSessionLink('[Turn 4](acpira://session/p1?turn=4)')).toEqual({ id: 'p1', turn: 4, label: 'Turn 4' });
    expect(parseCodeSessionLink(' vscode://hotic.acpira/session/p2?turn=2&text=hi ')).toEqual({ id: 'p2', turn: 2, text: 'hi' });
    expect(parseCodeSessionLink('[a.ts](file:///repo/a.ts)')).toBeUndefined();
    expect(parseCodeSessionLink('p3')).toBeUndefined();
  });

  it('resolves relative and home-prefixed paths against the session folder', () => {
    expect(resolveSessionPath('s-open.png', '/tmp/ios-design/r8', '/Users/dev')).toBe('/tmp/ios-design/r8/s-open.png');
    expect(resolveSessionPath('./src/a.ts', '/repo/', '/Users/dev')).toBe('/repo/src/a.ts');
    expect(resolveSessionPath('~/.agents/plans/p.md', '/repo', '/Users/dev')).toBe('/Users/dev/.agents/plans/p.md');
    expect(resolveSessionPath('/tmp/abs.png', '/repo', '/Users/dev')).toBe('/tmp/abs.png');
    expect(resolveSessionPath('../../tmp/run/rep.py', '/Users/dev/.acpira/chats/s1', '/Users/dev')).toBe('/Users/dev/.acpira/tmp/run/rep.py');
    expect(resolveSessionPath('file:///Users/dev/.acpira/chats/s1/../../tmp/rep.py', '/Users/dev/.acpira/chats/s1', '/Users/dev')).toBe('/Users/dev/.acpira/tmp/rep.py');
    expect(resolveSessionPath('..\\..\\tmp\\rep.py', 'C:\\Users\\dev\\proj', 'C:\\Users\\dev')).toBe('C:\\Users\\tmp\\rep.py');
  });
});

describe('rowImage', () => {
  const refs = [
    { blob: 'a1.png', mimeType: 'image/png' },
    { blob: 'b1.png', mimeType: 'image/png' },
  ];

  it('pairs uri-less images with the image rows of a mixed text + image read', () => {
    const mixed = ['/w/marks.tsx:180', '/w/SidekickRelay.tsx', '/w/.acpira/tmp/a.png', '/w/.acpira/tmp/b.png'];
    expect(rowImage(mixed[0]!, 0, mixed, refs)).toBeUndefined();
    expect(rowImage(mixed[1]!, 1, mixed, refs)).toBeUndefined();
    expect(rowImage(mixed[2]!, 2, mixed, refs)).toEqual(refs[0]);
    expect(rowImage(mixed[3]!, 3, mixed, refs)).toEqual(refs[1]);
    // Ambiguous count stays unpaired rather than guessing the wrong picture
    expect(rowImage('/w/c.png', 1, ['/w/b.png', '/w/c.png', '/w/d.png'], refs)).toBeUndefined();
    // Percent-encoded file:// URIs match plain file paths
    const withUri = [{ blob: 'u1.png', mimeType: 'image/png', uri: 'file:///w/my%20shot.png' }];
    expect(rowImage('/w/my shot.png', 1, ['/w/a.ts', '/w/my shot.png'], withUri)).toEqual(withUri[0]);
  });
});
