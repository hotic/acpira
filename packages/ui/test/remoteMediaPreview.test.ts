// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ThemeContext } from '../look';
import { BlobUrlContext } from '../markdown/fileLinks';
import { project } from '../panel/api';
import { FileViewer } from '../panel/FileViewer';
import { documentImagePath } from '../panel/files';

function stubObservers() {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('IntersectionObserver', class {
    observe() {}
    disconnect() {}
    unobserve() {}
  });
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    disconnect() {}
    unobserve() {}
  });
}

function viewerProps(path: string, extra: Partial<Parameters<typeof FileViewer>[0]> = {}): Parameters<typeof FileViewer>[0] {
  return {
    sessionId: 's-remote',
    path,
    base: 'head',
    refresh: 0,
    onSelect: () => {},
    onSelectionText: () => {},
    onAdd: () => {},
    ...extra,
  };
}

describe('remote SSH media preview in FileViewer', () => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    stubObservers();
    host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  const mount = (el: React.ReactElement) => act(async () => {
    root.render(
      createElement(ThemeContext.Provider, { value: 'dark' },
        createElement(BlobUrlContext.Provider, { value: blob => `acpira-app://localhost/blobs/s-remote/${blob}` }, el)),
    );
  });

  it('stages audio, video, PDF, and extended raster images over stageFile without reading them as text', async () => {
    const fileSpy = vi.spyOn(project, 'file');
    const stageSpy = vi.spyOn(project, 'stageFile');

    const cases = [
      { path: 'out/C1VC_T1_r1.mp3', blob: 'aaaaaaaaaaaaaaaa.mp3', selector: 'audio', attr: 'src' },
      { path: 'out/demo.mp4', blob: 'bbbbbbbbbbbbbbbb.mp4', selector: 'video', attr: 'src' },
      { path: 'docs/spec.pdf', blob: 'cccccccccccccccc.pdf', selector: 'iframe', attr: 'src' },
      { path: 'shots/photo.heic', blob: 'dddddddddddddddd.heic', selector: 'img', attr: 'src' },
    ] as const;

    for (const c of cases) {
      stageSpy.mockResolvedValueOnce({ type: 'stagedFile', seq: 1, blob: c.blob, size: 1024 });
      const onDownload = vi.fn();
      await mount(createElement(FileViewer, { key: c.path, ...viewerProps(c.path, { onDownload }) }));
      const el = host.querySelector(c.selector);
      expect(el, `${c.path} renders ${c.selector}`).not.toBeNull();
      expect(el!.getAttribute(c.attr)).toBe(`acpira-app://localhost/blobs/s-remote/${c.blob}`);
      // Top bar offers Download for remote media instead of opening in a code editor
      const dl = host.querySelector('button[aria-label="Download"]') as HTMLButtonElement | null;
      expect(dl, `${c.path} has download button`).not.toBeNull();
      dl!.click();
      expect(onDownload).toHaveBeenCalledTimes(1);
    }

    expect(fileSpy).not.toHaveBeenCalled();
  });

  it('keeps audio playback element mounted on refresh when the staged blob hash is unchanged, and swaps on rewrite', async () => {
    const stageSpy = vi.spyOn(project, 'stageFile');
    stageSpy.mockResolvedValueOnce({ type: 'stagedFile', seq: 1, blob: '1111111111111111.mp3', size: 512 });

    await mount(createElement(FileViewer, viewerProps('voice.mp3', { refresh: 0 })));
    const first = host.querySelector('audio');
    expect(first).not.toBeNull();
    expect(first!.getAttribute('src')).toBe('acpira-app://localhost/blobs/s-remote/1111111111111111.mp3');

    stageSpy.mockResolvedValueOnce({ type: 'stagedFile', seq: 2, blob: '1111111111111111.mp3', size: 512 });
    await mount(createElement(FileViewer, viewerProps('voice.mp3', { refresh: 1 })));
    expect(host.querySelector('audio')).toBe(first);

    stageSpy.mockResolvedValueOnce({ type: 'stagedFile', seq: 3, blob: '2222222222222222.mp3', size: 640 });
    await mount(createElement(FileViewer, viewerProps('voice.mp3', { refresh: 2 })));
    const second = host.querySelector('audio');
    expect(second).not.toBe(first);
    expect(second!.getAttribute('src')).toBe('acpira-app://localhost/blobs/s-remote/2222222222222222.mp3');
  });

  it('offers Download on oversized remote media and unpreviewable binary files, but not on missing files', async () => {
    const stageSpy = vi.spyOn(project, 'stageFile');
    const onDownload = vi.fn();

    stageSpy.mockResolvedValueOnce({ type: 'stagedFile', seq: 1, error: 'tooLarge' });
    await mount(createElement(FileViewer, { key: 'big', ...viewerProps('big.mp4', { onDownload }) }));
    expect(host.textContent).toContain('This file can’t be shown here');
    expect(host.textContent).not.toContain('1 MB');
    const noticeDownload = [...host.querySelectorAll('button')].find(b => b.textContent === 'Download');
    expect(noticeDownload).toBeDefined();
    noticeDownload!.click();
    expect(onDownload).toHaveBeenCalledTimes(1);

    stageSpy.mockResolvedValueOnce({ type: 'stagedFile', seq: 2, error: 'missing' });
    await mount(createElement(FileViewer, { key: 'gone', ...viewerProps('gone.mp3', { onDownload }) }));
    expect(host.textContent).toContain('This file no longer exists');
    expect([...host.querySelectorAll('button')].find(b => b.textContent === 'Download')).toBeUndefined();

    const fileSpy = vi.spyOn(project, 'file').mockResolvedValueOnce({ hunks: [], error: 'binary' });
    await mount(createElement(FileViewer, { key: 'zip', ...viewerProps('archive.zip', { onDownload }) }));
    expect(fileSpy).toHaveBeenCalledWith('s-remote', 'archive.zip', 'head');
    expect(host.textContent).toContain('Binary files are not shown');
    expect([...host.querySelectorAll('button')].find(b => b.textContent === 'Download')).toBeDefined();
    expect(host.querySelector('button[aria-label="Download"]')).not.toBeNull();
  });

  it('resolves project-relative Markdown images for remote staging while rejecting escapes and non-images', () => {
    expect(documentImagePath('docs/guide.md', '../assets/shot.png')).toBe('assets/shot.png');
    expect(documentImagePath('README.md', './img/photo.heic?v=1')).toBe('img/photo.heic');
    expect(documentImagePath('docs/guide.md', '../../escape.png')).toBeUndefined();
    expect(documentImagePath('docs/guide.md', 'file:///tmp/a.png')).toBeUndefined();
    expect(documentImagePath('docs/guide.md', '../audio/clip.mp3')).toBeUndefined();
    expect(documentImagePath('docs/guide.md', '../logo.svg')).toBeUndefined();
  });
});
