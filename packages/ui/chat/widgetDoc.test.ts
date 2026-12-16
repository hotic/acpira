import { describe, expect, it } from 'vitest';
import type { ToolCallBlock } from '../../shared/transcript';
import { toolImages, toolWidget } from '../../shared/imageTools';
import { buildWidgetDoc } from './widgetDoc';

const theme = { vars: { background: '#111', primary: 'rgb(1, 2, 3)' }, dark: true };
const build = (source: string, tailwind = '/* tw */') => buildWidgetDoc(source, { nonce: 'N0nce', tailwind, theme });

describe('buildWidgetDoc', () => {
  it('runs only nonce\'d scripts and leaves the frame no network, whatever the page asked for', () => {
    const doc = build(`<!doctype html><html><head>
<meta http-equiv="Content-Security-Policy" content="script-src 'self'">
<META HTTP-EQUIV='content-security-policy' CONTENT="default-src *">
<base href="https://evil.test/">
<script src="https://cdn.example/x.js"></script></head>
<body><script>go()</script><script type="module">m()</script><script nonce="mine">kept()</script>
<script nonce='x' src=//cdn.example/y.js></script></body></html>`);
    // The page's own CSPs would narrow ours and block the nonce'd scripts; a base would aim links elsewhere
    expect(doc).not.toMatch(/script-src 'self'|default-src \*|evil\.test/);
    expect(doc).toContain(`<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'nonce-N0nce'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:">`);
    // A nonce would let an external script load from anywhere: it gets none, and the CSP blocks it
    expect(doc).toContain('<script src="https://cdn.example/x.js"></script>');
    expect(doc).toContain('<script nonce="N0nce">go()</script>');
    expect(doc).toContain('<script nonce="N0nce" type="module">m()</script>');
    // A nonce of the page's own matches nothing: ours replaces it
    expect(doc).toContain('<script nonce="N0nce">kept()</script>');
    expect(doc).not.toContain('mine');
    expect(doc).toContain('<script src=//cdn.example/y.js></script>');
  });

  it('puts its own head first, so a bare fragment and a full page both land after it', () => {
    const doc = build('<div class="p-4 bg-card">hi</div>');
    const csp = doc.indexOf('Content-Security-Policy');
    const tailwind = doc.indexOf('/* tw */');
    expect(csp).toBeGreaterThan(0);
    expect(tailwind).toBeGreaterThan(csp);
    expect(doc.indexOf('<div class="p-4 bg-card">')).toBeGreaterThan(doc.indexOf('</head>'));
    // Theme colours as the names models write, the dark variant on the editor theme
    expect(doc).toContain('--color-primary: var(--primary);');
    expect(doc).toContain('@custom-variant dark');
    expect(doc).toContain('--background: #111; --primary: rgb(1, 2, 3); color-scheme: dark;');
    expect(doc).toMatch(/^<!doctype html><html class="dark">/);
  });

  // The bootstrap lives in a template literal, where a single-backslash escape turns into a raw newline inside a JS string:
  // a frame whose bootstrap fails to parse never reports its height and stays invisible
  it('ships a bootstrap that parses', () => {
    const bootstrap = /<script nonce="N0nce">([\s\S]*?)<\/script>/.exec(build('<p>x</p>'))?.[1];
    expect(bootstrap).toBeDefined();
    expect(() => new Function(bootstrap!)).not.toThrow();
  });

  it('keeps an inlined script from ending its own tag', () => {
    const doc = build('<p>x</p>', 'const s = "</script><img src=x>";');
    expect(doc).toContain('const s = "<\\/script><img src=x>";');
    expect(doc.match(/<\/script>/g)?.length).toBe(2);
  });

  it('keeps root vertical scroll off below the height cap and latches when unwrapping would bounce back over it', () => {
    const doc = buildWidgetDoc('<p>x</p>', { nonce: 'N0nce', tailwind: '', theme: { ...theme, maxHeight: 900 } });
    expect(doc).toContain('html:not([data-acpira-scroll]) { overflow-y: hidden; }');
    expect(doc).toContain('html[data-acpira-scroll] { overflow-y: scroll; }');
    const bootstrap = /<script nonce="N0nce">([\s\S]*?)<\/script>/.exec(doc)?.[1];
    expect(bootstrap).toBeDefined();

    let scrollAttr = false;
    let measureHeight = () => 780;
    const posted: number[] = [];
    let onReady: (() => void) | undefined;
    let onResize: (() => void) | undefined;
    const de = {
      style: { setProperty() {}, colorScheme: '' },
      classList: { toggle() {} },
      attributes: [],
      getElementsByTagName: () => [],
      toggleAttribute(name: string, force?: boolean) {
        if (name === 'data-acpira-scroll') scrollAttr = !!force;
      },
      getBoundingClientRect: () => ({ height: measureHeight() }),
    };
    const fakeDoc = {
      currentScript: { nonce: 'N0nce' },
      documentElement: de,
      body: null,
      addEventListener(type: string, cb: () => void) { if (type === 'DOMContentLoaded') onReady = cb; },
    };
    const fakeWin = {
      __acpiraOn: [],
      navigator: {},
      parent: { postMessage(msg: { height?: number }) { if (typeof msg.height === 'number') posted.push(msg.height); } },
      MutationObserver: class { observe() {} },
      ResizeObserver: class { constructor(cb: () => void) { onResize = cb; } observe() {} },
      addEventListener() {},
    };
    new Function('window', 'document', 'parent', 'navigator', 'MutationObserver', 'ResizeObserver', 'addEventListener', bootstrap!)(
      fakeWin, fakeDoc, fakeWin.parent, fakeWin.navigator, fakeWin.MutationObserver, fakeWin.ResizeObserver, fakeWin.addEventListener,
    );
    onReady!();
    expect(scrollAttr).toBe(false);
    expect(posted).toEqual([780]);

    // Exceeding the cap enables root scrolling; shrinking back below it turns scrolling cleanly off
    measureHeight = () => 1040;
    onResize!();
    expect(scrollAttr).toBe(true);
    expect(posted).toEqual([780, 1040]);

    measureHeight = () => 620;
    onResize!();
    expect(scrollAttr).toBe(false);
    expect(posted).toEqual([780, 1040, 620]);

    // Pathological non-monotonic case: > 900 without scrollbar, <= 900 with scrollbar — must latch without oscillating
    measureHeight = () => (scrollAttr ? 885 : 920);
    onResize!();
    expect(scrollAttr).toBe(true);
    expect(posted).toEqual([780, 1040, 620, 885]);
    onResize!();
    expect(scrollAttr).toBe(true);
    expect(posted).toEqual([780, 1040, 620, 885]);
  });

  it('coalesces DOMContentLoaded and microtask Tailwind style builds into one animation-frame height report', () => {
    const doc = build('<div class="p-6">hi</div>');
    const bootstrap = /<script nonce="N0nce">([\s\S]*?)<\/script>/.exec(doc)?.[1];
    expect(bootstrap).toBeDefined();

    let currentHeight = 247;
    const posted: number[] = [];
    let onReady: (() => void) | undefined;
    let onMutate: ((records: Array<{ type: string; target: { nodeName: string }; addedNodes: never[] }>) => void) | undefined;
    let rafCb: (() => void) | undefined;
    const de = {
      style: { setProperty() {}, colorScheme: '' },
      classList: { toggle() {} },
      attributes: [],
      getElementsByTagName: () => [],
      toggleAttribute() {},
      getBoundingClientRect: () => ({ height: currentHeight }),
    };
    const fakeDoc = {
      currentScript: { nonce: 'N0nce' },
      documentElement: de,
      body: null,
      addEventListener(type: string, cb: () => void) { if (type === 'DOMContentLoaded') onReady = cb; },
    };
    const fakeWin = {
      __acpiraOn: [],
      navigator: {},
      parent: { postMessage(msg: { height?: number }) { if (typeof msg.height === 'number') posted.push(msg.height); } },
      MutationObserver: class {
        constructor(cb: typeof onMutate) { onMutate = cb; }
        observe() {}
      },
      ResizeObserver: class { observe() {} },
      addEventListener() {},
      requestAnimationFrame(cb: () => void) { rafCb = cb; return 1; },
    };
    new Function('window', 'document', 'parent', 'navigator', 'MutationObserver', 'ResizeObserver', 'addEventListener', 'requestAnimationFrame', bootstrap!)(
      fakeWin, fakeDoc, fakeWin.parent, fakeWin.navigator, fakeWin.MutationObserver, fakeWin.ResizeObserver, fakeWin.addEventListener, fakeWin.requestAnimationFrame,
    );

    // At DOMContentLoaded Tailwind's microtask has not applied utilities yet: do not collapse a remembered 812px box to 247px
    onReady!();
    expect(posted).toEqual([]);

    // Tailwind's microtask finishes before the animation frame: only the single settled 812px height is posted
    currentHeight = 812;
    onMutate!([{ type: 'childList', target: { nodeName: 'STYLE' }, addedNodes: [] }]);
    expect(posted).toEqual([]);
    rafCb!();
    expect(posted).toEqual([812]);
  });
});

describe('widget contents', () => {
  it('are kept apart from the images of a row', () => {
    const block = { type: 'tool_call', id: 'w', kind: 'other', verb: '', status: 'completed', contents: [
      { type: 'image', blob: 'a.html', mimeType: 'text/html', uri: '/tmp/a.html' },
      { type: 'image', blob: 'b.png', mimeType: 'image/png' },
      { type: 'text', text: 'Shown' },
    ] } as ToolCallBlock;
    expect(toolWidget(block)?.blob).toBe('a.html');
    expect(toolImages(block).map(i => i.blob)).toEqual(['b.png']);
  });
});
