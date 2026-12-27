import { act, createElement, useEffect } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import { computeCommittedScale, formatZoomTransform, useImageZoom } from './Lightbox';

class FakeElement extends EventTarget {
  readonly nodeType = 1;
  readonly namespaceURI = 'http://www.w3.org/1999/xhtml';
  readonly tagName: string;
  readonly children: FakeElement[] = [];
  parentNode: FakeElement | null = null;
  nodeValue = '';
  style: Record<string, string> = {};
  naturalWidth = 0;
  naturalHeight = 0;
  baseWidth = 0;
  baseHeight = 0;
  centerX = 500;
  centerY = 400;

  constructor(readonly ownerDocument: FakeDocument, name: string) {
    super();
    this.tagName = name.toUpperCase();
  }

  get parentElement() { return this.parentNode; }
  get firstChild() { return this.children[0] ?? null; }
  get clientWidth() {
    const parsed = parseFloat(this.style.width ?? '');
    return Number.isFinite(parsed) && parsed > 0 ? parsed : this.baseWidth;
  }
  get clientHeight() {
    const parsed = parseFloat(this.style.height ?? '');
    return Number.isFinite(parsed) && parsed > 0 ? parsed : this.baseHeight;
  }

  getBoundingClientRect() {
    const t = this.style.transform ?? '';
    const tr = /translate(?:3d)?\(([-\d.]+)px,\s*([-\d.]+)px/.exec(t);
    const sc = /scale\(([-\d.]+)\)/.exec(t);
    const tx = tr ? Number(tr[1]) : 0;
    const ty = tr ? Number(tr[2]) : 0;
    const scale = sc ? Number(sc[1]) : 1;
    const width = this.clientWidth * scale;
    const height = this.clientHeight * scale;
    const cx = this.centerX + tx;
    const cy = this.centerY + ty;
    return {
      left: cx - width / 2,
      top: cy - height / 2,
      right: cx + width / 2,
      bottom: cy + height / 2,
      width,
      height,
      x: cx - width / 2,
      y: cy - height / 2,
      toJSON: () => ({}),
    };
  }

  appendChild(child: FakeElement) { this.insertBefore(child, null); }
  insertBefore(child: FakeElement, next: FakeElement | null) {
    child.parentNode?.removeChild(child);
    this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, child);
    child.parentNode = this;
  }
  removeChild(child: FakeElement) {
    const idx = this.children.indexOf(child);
    if (idx >= 0) this.children.splice(idx, 1);
    child.parentNode = null;
  }
}

class FakeDocument extends EventTarget {
  readonly nodeType = 9;
  readonly documentElement = new FakeElement(this, 'html');
  readonly body = new FakeElement(this, 'body');
  readonly defaultView = Object.assign(new EventTarget(), {
    HTMLIFrameElement: class {},
    devicePixelRatio: 1,
    setTimeout: (...args: Parameters<typeof setTimeout>) => setTimeout(...args),
    clearTimeout: (id?: number) => clearTimeout(id),
    requestAnimationFrame: (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 16),
    cancelAnimationFrame: (id: number) => clearTimeout(id),
  });
  createElement(name: string) { return new FakeElement(this, name); }
  createElementNS(_ns: string, name: string) { return new FakeElement(this, name); }
  createTextNode(text: string) {
    const node = new FakeElement(this, '#text');
    Object.defineProperty(node, 'nodeType', { value: 3 });
    node.nodeValue = text;
    return node;
  }
}

describe('Lightbox zoom rasterization helpers', () => {
  it('commits normal zoom scales 1:1 and clamps extreme scales to safe layout budgets', () => {
    expect(computeCommittedScale(1, 1000, 600)).toBe(1);
    expect(computeCommittedScale(0.5, 1000, 600)).toBe(0.5);
    expect(computeCommittedScale(4, 1200, 675)).toBe(4);
    expect(computeCommittedScale(32, 16, 16)).toBe(32);

    const capped = computeCommittedScale(24, 2000, 2000);
    expect(capped * 2000).toBeLessThanOrEqual(16_384);
    expect((capped * 2000) * (capped * 2000)).toBeLessThanOrEqual(64_000_000);
    expect(capped).toBeGreaterThan(1);

    expect(computeCommittedScale(Number.NaN, 100, 100)).toBe(1);
    expect(computeCommittedScale(3, 0, 100)).toBe(1);
  });

  it('omits scale() when committed matches target and snaps settled pan offsets to device pixels', () => {
    expect(formatZoomTransform({ scale: 1, x: 0, y: 0 }, 1, true, 1).transform).toBe('');
    expect(formatZoomTransform({ scale: 3, x: 0, y: 0 }, 3, true, 1).transform).toBe('');

    const settled = formatZoomTransform({ scale: 3, x: 12.37, y: -4.83 }, 3, true, 1);
    expect(settled.transform).toBe('translate(12px, -5px)');
    expect(settled.applied).toEqual({ scale: 3, x: 12, y: -5 });

    const hiDpr = formatZoomTransform({ scale: 2, x: 10.4, y: -3.2 }, 2, true, 2);
    expect(hiDpr.transform).toBe('translate(10.5px, -3px)');

    const dragging = formatZoomTransform({ scale: 3, x: 12.37, y: -4.83 }, 3, false, 1);
    expect(dragging.transform).toBe('translate3d(12.37px, -4.83px, 0)');

    const zooming = formatZoomTransform({ scale: 3, x: 10, y: 20 }, 1.5, false, 1);
    expect(zooming.transform).toBe('translate3d(10px, 20px, 0) scale(2)');
  });
});

describe('useImageZoom commitScale', () => {
  it('commits settled scale into CSS width/height without scale(), preserves base geometry, and clears on reset', () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', doc.defaultView);
    vi.stubGlobal('requestAnimationFrame', doc.defaultView.requestAnimationFrame);
    vi.stubGlobal('cancelAnimationFrame', doc.defaultView.cancelAnimationFrame);
    vi.stubGlobal('HTMLImageElement', FakeElement);
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);

    const img = doc.createElement('img');
    img.baseWidth = 720;
    img.baseHeight = 405;
    img.naturalWidth = 2560;
    img.naturalHeight = 1440;

    let api!: ReturnType<typeof useImageZoom>;
    function Harness() {
      const zoom = useImageZoom('img://shot', { commitScale: true, maxScale: 16 });
      api = zoom;
      useEffect(() => {
        zoom.imgRef.current = img as unknown as HTMLImageElement;
      }, [zoom]);
      return null;
    }

    const container = doc.createElement('div');
    const root = createRoot(container as unknown as HTMLElement);
    try {
      act(() => root.render(createElement(Harness)));

      // Zoom to 3x: immediately uses GPU scale() on rAF without changing layout size.
      act(() => {
        api.zoomTo(3, 550, 420);
        vi.advanceTimersByTime(16);
      });
      expect(img.style.transform).toContain('scale(3)');
      expect(img.style.width).toBeUndefined();

      // After settle delay, scale commits to CSS width/height and transform drops scale().
      act(() => {
        vi.advanceTimersByTime(150);
      });
      expect(img.style.width).toBe('2160px');
      expect(img.style.height).toBe('1215px');
      expect(img.style.maxWidth).toBe('none');
      expect(img.style.maxHeight).toBe('none');
      expect(img.style.flexShrink).toBe('0');
      expect(img.style.transform).not.toContain('scale(');
      expect(img.style.transform).toMatch(/^translate\(-?\d+px, -?\d+px\)$/);

      // A further zoom from committed 3x to 6x uses relative scale(2) during gesture, then commits 6x.
      act(() => {
        api.zoomTo(6, 500, 400);
        vi.advanceTimersByTime(16);
      });
      expect(img.style.transform).toContain('scale(2)');
      act(() => {
        vi.advanceTimersByTime(150);
      });
      expect(img.style.width).toBe('4320px');
      expect(img.style.height).toBe('2430px');
      expect(img.style.transform).not.toContain('scale(');

      // Reset clears committed inline layout immediately.
      act(() => {
        api.reset();
      });
      expect(img.style.width).toBe('');
      expect(img.style.height).toBe('');
      expect(img.style.maxWidth).toBe('');
      expect(img.style.maxHeight).toBe('');
      expect(img.style.flexShrink).toBe('');
      expect(img.style.transform).toBe('');
    } finally {
      act(() => root.unmount());
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
  });

  it('gives tiny pixel-art sprites enough max zoom headroom to inspect individual pixels', () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', doc.defaultView);
    vi.stubGlobal('requestAnimationFrame', doc.defaultView.requestAnimationFrame);
    vi.stubGlobal('cancelAnimationFrame', doc.defaultView.cancelAnimationFrame);
    vi.stubGlobal('HTMLImageElement', FakeElement);
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);

    const sprite = doc.createElement('img');
    sprite.baseWidth = 16;
    sprite.baseHeight = 16;
    sprite.naturalWidth = 16;
    sprite.naturalHeight = 16;

    let api!: ReturnType<typeof useImageZoom>;
    function Harness() {
      const zoom = useImageZoom('img://sprite', { commitScale: true, maxScale: 16 });
      api = zoom;
      useEffect(() => {
        zoom.imgRef.current = sprite as unknown as HTMLImageElement;
      }, [zoom]);
      return null;
    }

    const container = doc.createElement('div');
    const root = createRoot(container as unknown as HTMLElement);
    try {
      act(() => root.render(createElement(Harness)));
      expect(api.getMaxScale()).toBe(32);
    } finally {
      act(() => root.unmount());
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
  });
});

describe('useImageZoom pan routing', () => {
  it('reports a drag that keeps the scale as a pan even without a committed scale (Mermaid)', () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', doc.defaultView);
    vi.stubGlobal('requestAnimationFrame', doc.defaultView.requestAnimationFrame);
    vi.stubGlobal('cancelAnimationFrame', doc.defaultView.cancelAnimationFrame);
    vi.stubGlobal('HTMLImageElement', FakeElement);
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);

    const diagram = doc.createElement('div');
    diagram.baseWidth = 500;
    diagram.baseHeight = 400;
    const onViewChange = vi.fn();
    const onPan = vi.fn();
    let api!: ReturnType<typeof useImageZoom>;
    function Harness() {
      const zoom = useImageZoom('svg', { naturalSize: { width: 1000, height: 800 }, onViewChange, onPan });
      api = zoom;
      useEffect(() => {
        zoom.targetRef.current = diagram as unknown as HTMLElement;
      }, [zoom]);
      return null;
    }

    const container = doc.createElement('div');
    const root = createRoot(container as unknown as HTMLElement);
    try {
      act(() => root.render(createElement(Harness)));
      onViewChange.mockClear();
      onPan.mockClear();
      act(() => {
        api.zoomTo(2, 500, 400);
        vi.advanceTimersByTime(16);
      });
      expect(onViewChange).toHaveBeenCalledTimes(1);
      expect(onPan).not.toHaveBeenCalled();

      act(() => {
        api.onPointerDown({ pointerType: 'mouse', button: 0, clientX: 100, clientY: 100, preventDefault() {} } as never);
        doc.defaultView.dispatchEvent(Object.assign(new Event('pointermove'), { clientX: 140, clientY: 120 }));
        vi.advanceTimersByTime(16);
      });
      expect(diagram.style.transform).toContain('scale(2)');
      expect(onPan).toHaveBeenCalledTimes(1);
      expect(onViewChange).toHaveBeenCalledTimes(1);
      act(() => { doc.defaultView.dispatchEvent(Object.assign(new Event('pointerup'))); });
    } finally {
      act(() => root.unmount());
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
  });

  it('uses canvas pixel dimensions for max zoom parity with images', () => {
    class FakeCanvas extends FakeElement {
      width = 1480;
      height = 5910;
    }
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', doc.defaultView);
    vi.stubGlobal('requestAnimationFrame', doc.defaultView.requestAnimationFrame);
    vi.stubGlobal('cancelAnimationFrame', doc.defaultView.cancelAnimationFrame);
    vi.stubGlobal('HTMLImageElement', class extends FakeElement {});
    vi.stubGlobal('HTMLCanvasElement', FakeCanvas);
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);

    const canvas = new FakeCanvas(doc, 'canvas');
    // Ordinary 2x share card displayed at 740 CSS px: max scale stays at MAX_SCALE (4), not 5
    canvas.baseWidth = 740;
    canvas.baseHeight = 400;
    let api!: ReturnType<typeof useImageZoom>;
    function Harness() {
      const zoom = useImageZoom('ready', { commitScale: true });
      api = zoom;
      useEffect(() => {
        zoom.targetRef.current = canvas as unknown as HTMLElement;
      }, [zoom]);
      return null;
    }

    const container = doc.createElement('div');
    const root = createRoot(container as unknown as HTMLElement);
    try {
      act(() => root.render(createElement(Harness)));
      expect(api.getMaxScale()).toBe(4);
      // Tall 1480px canvas fitted down to ~163 CSS px wide reaches 1480 / 163 ≈ 9.08x, matching img naturalWidth / cw
      canvas.baseWidth = 163;
      canvas.baseHeight = 650;
      act(() => api.reset());
      expect(api.getMaxScale()).toBeCloseTo(1480 / 163, 2);
    } finally {
      act(() => root.unmount());
      vi.unstubAllGlobals();
    }
  });
});
