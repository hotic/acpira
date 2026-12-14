import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { drawSharpOverlay, useSharpOverlay } from './SharpOverlay';

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

class MiniElement extends EventTarget {
  readonly nodeType = 1;
  readonly namespaceURI = 'http://www.w3.org/1999/xhtml';
  readonly tagName: string;
  readonly children: MiniElement[] = [];
  parentNode: MiniElement | null = null;
  nodeValue = '';
  style: Record<string, string> = {};
  constructor(readonly ownerDocument: MiniDocument, name: string) { super(); this.tagName = name.toUpperCase(); }
  get parentElement() { return this.parentNode; }
  get firstChild() { return this.children[0] ?? null; }
  appendChild(child: MiniElement) { this.insertBefore(child, null); }
  insertBefore(child: MiniElement, next: MiniElement | null) {
    child.parentNode?.removeChild(child);
    this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, child);
    child.parentNode = this;
  }
  removeChild(child: MiniElement) {
    this.children.splice(this.children.indexOf(child), 1);
    child.parentNode = null;
  }
}

class MiniDocument extends EventTarget {
  readonly nodeType = 9;
  readonly documentElement = new MiniElement(this, 'html');
  readonly body = new MiniElement(this, 'body');
  readonly defaultView = Object.assign(new EventTarget(), {
    HTMLIFrameElement: class {},
    setTimeout: (...args: Parameters<typeof setTimeout>) => setTimeout(...args),
    clearTimeout: (id?: number) => clearTimeout(id),
  });
  get activeElement() { return this.body; }
  createElement(name: string) { return new MiniElement(this, name); }
  createElementNS(_ns: string, name: string) { return this.createElement(name); }
  createTextNode(text: string) {
    const node = this.createElement('#text');
    Object.defineProperty(node, 'nodeType', { value: 3 });
    node.nodeValue = text;
    return node;
  }
}

function box(left: number, top: number, width: number, height: number): DOMRect {
  return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) } as DOMRect;
}

interface Draw { target: string; args: unknown[] }

function fakeCanvas(name: string, draws: Draw[]) {
  const context = {
    fillStyle: '', imageSmoothingEnabled: true, imageSmoothingQuality: 'high',
    fillRect: vi.fn(), clearRect: vi.fn(), setTransform: vi.fn(),
    drawImage: vi.fn((...args: unknown[]) => { draws.push({ target: name, args }); }),
  };
  return { name, context, width: 0, height: 0, style: { display: 'none' } as Record<string, string>, getContext: () => context };
}

function fixture(baseBox = box(-100, -100, 400, 400)) {
  vi.stubGlobal('window', { devicePixelRatio: 2 });
  const draws: Draw[] = [];
  const caches: ReturnType<typeof fakeCanvas>[] = [];
  const detailCanvas = fakeCanvas('detail', draws);
  const ownerDocument = { createElement: () => { const c = fakeCanvas('cache', draws); caches.push(c); return c; } };
  const detail = Object.assign(detailCanvas, { ownerDocument }) as unknown as HTMLCanvasElement;
  let rect = baseBox;
  const base = { getBoundingClientRect: () => rect } as HTMLElement;
  const view = { getBoundingClientRect: () => box(0, 0, 200, 200) } as HTMLElement;
  const host = { clientLeft: 0, clientTop: 0, getBoundingClientRect: () => box(0, 0, 200, 200) } as HTMLElement;
  const image = { src: '' } as HTMLImageElement;
  const sourceDraws = () => draws.filter(d => d.args[0] === image);
  const moveTo = (next: DOMRect) => { rect = next; };
  return { detail, detailCanvas, base, view, host, image, draws, caches, sourceDraws, moveTo };
}

describe('sharp image overlay', () => {
  it('rasterizes the original source at device resolution and blits the visible part 1:1', () => {
    const { detail, detailCanvas, base, view, host, image, draws, caches } = fixture();
    drawSharpOverlay({ detail, base, view, host, image, size: { width: 1000, height: 800 }, sharpPerUnit: 0.5 });
    expect(detail.style.display).toBe('block');
    expect(detail.width).toBe(400);
    expect(detail.height).toBe(400);
    expect(detail.style.left).toBe('0px');
    // The cache spans the whole 800 × 800 device-px box here (it fits the margin), drawn from the source image.
    expect(caches).toHaveLength(1);
    expect(caches[0]!.width).toBe(800);
    expect(caches[0]!.context.setTransform).toHaveBeenCalledWith(0.8, 0, 0, 0.8, -0, -0);
    expect(caches[0]!.context.imageSmoothingQuality).toBe('high');
    expect(draws).toEqual([
      { target: 'cache', args: [image, 0, 0, 1000, 800] },
      { target: 'detail', args: [caches[0], 200, 200, 400, 400, 0, 0, 400, 400] },
    ]);
    expect(detailCanvas.context.imageSmoothingEnabled).toBe(false);
  });

  it('follows a pan by blitting cached sharp pixels, never re-rasterizing or hiding', () => {
    const { detail, base, view, host, image, draws, caches, sourceDraws, moveTo } = fixture();
    const options = { detail, base, view, host, image, size: { width: 1000, height: 800 }, sharpPerUnit: 0.5 };
    drawSharpOverlay(options);
    moveTo(box(-110.25, -105.5, 400, 400));
    drawSharpOverlay(options);
    expect(detail.style.display).toBe('block');
    expect(detail.style.left).toBe('0px');
    expect(sourceDraws()).toHaveLength(1);
    expect(draws.at(-1)).toEqual({ target: 'detail', args: [caches[0], 221, 211, 400, 400, 0, 0, 400, 400] });
  });

  it('re-rasterizes once a pan leaves the cached margin', () => {
    const { detail, base, view, host, image, sourceDraws, caches, moveTo } = fixture(box(-1000, -1000, 3000, 3000));
    const options = { detail, base, view, host, image, size: { width: 3000, height: 3000 }, sharpPerUnit: 1 };
    drawSharpOverlay(options);
    // Visible 400 × 400 device px at box offset 2000, plus a 1024 px margin on each side.
    expect(caches[0]!.width).toBe(2448);
    moveTo(box(-1400, -1000, 3000, 3000));
    drawSharpOverlay(options);
    expect(sourceDraws()).toHaveLength(1);
    moveTo(box(-400, -1000, 3000, 3000));
    drawSharpOverlay(options);
    expect(sourceDraws()).toHaveLength(2);
    expect(caches).toHaveLength(1);
    expect(detail.style.display).toBe('block');
  });

  it('re-rasterizes at a new scale and hides once the base is sharp on its own', () => {
    const { detail, base, view, host, image, sourceDraws, moveTo } = fixture();
    const options = { detail, base, view, host, image, size: { width: 1000, height: 800 }, sharpPerUnit: 0.5 };
    drawSharpOverlay(options);
    moveTo(box(-150, -150, 500, 500));
    drawSharpOverlay(options);
    expect(sourceDraws()).toHaveLength(2);
    moveTo(box(0, 0, 200, 200));
    drawSharpOverlay(options);
    expect(detail.style.display).toBe('none');
    expect(detail.width).toBe(0);
  });

  it('redraws in the same frame for a pan, and hides until settled for a zoom', () => {
    vi.useFakeTimers();
    const doc = new MiniDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', doc.defaultView);
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    const container = doc.createElement('div');
    const root = createRoot(container as unknown as HTMLElement);
    const redraw = vi.fn();
    let detail!: ReturnType<typeof useSharpOverlay>;
    function Harness() {
      detail = useSharpOverlay(120);
      detail.redrawRef.current = redraw;
      return createElement('canvas', { ref: detail.detailRef, style: { display: 'block' } });
    }
    try {
      act(() => root.render(createElement(Harness)));
      act(() => detail.move());
      expect(redraw).toHaveBeenCalledTimes(1);
      expect(detail.detailRef.current?.style.display).toBe('block');
      act(() => detail.schedule());
      expect(detail.detailRef.current?.style.display).toBe('none');
      expect(redraw).toHaveBeenCalledTimes(1);
      act(() => vi.advanceTimersByTime(120));
      expect(redraw).toHaveBeenCalledTimes(2);
    } finally {
      act(() => root.unmount());
    }
  });
});
