import { describe, expect, it, vi } from 'vitest';
import { shareFileName, shareFontFilter, sharePng, shareRasterSize } from '../chat/shareCapture';

describe('sharePng', () => {
  it('hands out a promise before encoding, shares one export across copy and save, and can retry', async () => {
    const png = new Blob(['pixels'], { type: 'image/png' });
    const toBlob = vi.fn((done: BlobCallback) => done(png)).mockImplementationOnce(done => done(null));
    const encode = sharePng({ toBlob });
    const failed = encode();
    expect(toBlob).not.toHaveBeenCalled();
    await expect(failed).rejects.toThrow('PNG encoding failed');
    const copy = encode();
    const save = encode();
    expect(await copy).toBe(png);
    expect(await save).toBe(png);
    expect(await encode()).toBe(png);
    expect(toBlob).toHaveBeenCalledTimes(2);
  });
});

describe('shareFontFilter', () => {
  it('skips unused subsets without dropping a loaded variant, a pending font or an ambiguous range', () => {
    const include = shareFontFilter([
      { family: '"Inter Variable"', unicodeRange: 'U+0-FF', status: 'loaded' },
      { family: 'Inter Variable', unicodeRange: 'U+0-FF', status: 'unloaded' },
      { family: 'Inter Variable', unicodeRange: 'U+400-45F, U+490-491', status: 'unloaded' },
      { family: 'KaTeX_Math', unicodeRange: 'U+0-10FFFF', status: 'loading' },
    ]);
    expect(include('@font-face{font-family:Inter Variable;unicode-range:U+400-45f,U+490-491}')).toBe(false);
    expect(include('@font-face{font-family:"Inter Variable";font-weight:700;unicode-range:U+0-ff}')).toBe(true);
    expect(include('@font-face{font-family:Inter Variable;unicode-range:U+4E00-9FFF}')).toBe(true);
    expect(include('@font-face{font-family:KaTeX_Math;font-style:italic}')).toBe(true);
  });
});

describe('shareRasterSize', () => {
  it('keeps ordinary screenshots at 2x', () => {
    expect(shareRasterSize(700, 2_000)).toEqual({ width: 1_400, height: 4_000 });
  });

  it.each([[700, 40_000], [700, 100_000], [360, 1_000_000], [50_000, 50_000], [1, 1_000_000]])(
    'bounds the allocation for a %i × %i card, including scales below 1x', (width, height) => {
      const raster = shareRasterSize(width, height);
      expect(raster.width).toBeGreaterThanOrEqual(1);
      expect(raster.height).toBeGreaterThanOrEqual(1);
      expect(raster.width).toBeLessThanOrEqual(16_384);
      expect(raster.height).toBeLessThanOrEqual(16_384);
      expect(raster.width * raster.height).toBeLessThanOrEqual(16_000_000);
    },
  );
});

describe('shareFileName', () => {
  it('turns session titles into clean PNG file names while keeping CJK characters', () => {
    expect(shareFileName('parseArgs 支持 --dry-run')).toBe('parseArgs-支持---dry-run.png');
    expect(shareFileName('  Fix: path/to*file? <test>  ')).toBe('Fix-path-to-file-test.png');
  });

  it('falls back when the title is blank or punctuation-only', () => {
    expect(shareFileName('   ')).toBe('acpira-share.png');
    expect(shareFileName('///:::***')).toBe('acpira-share.png');
  });
});
