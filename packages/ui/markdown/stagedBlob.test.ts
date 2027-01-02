// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ShellLayerContext } from '../ui/Overlay';
import type { ImageRef } from '../../shared/transcript';
import { AgentImage } from './AgentImage';
import { BlobUrlContext, FileStagerContext, type FileStager } from './fileLinks';

// An image kept as a host path (a session on an SSH host): what the page shows before, while and after the host reads it
const hostImage: ImageRef = { mimeType: 'image/png', uri: '/srv/app/shot.png' };

function render(image: ImageRef, stager?: FileStager) {
  return renderToStaticMarkup(createElement(BlobUrlContext.Provider, { value: blob => `/blobs/${blob}` },
    createElement(FileStagerContext.Provider, { value: stager }, createElement(AgentImage, { image, caption: false }))));
}

describe('an image kept as a path', () => {
  it('shows the copy this page already read without asking the host again', () => {
    const asked: string[] = [];
    const html = render(hostImage, { known: path => (path === hostImage.uri ? 'abc.png' : undefined), load: async path => { asked.push(path); return undefined; } });
    expect(html).toContain('src="/blobs/abc.png"');
    expect(asked).toEqual([]);
  });

  it('holds an image-sized place while the host reads it', () => {
    const html = render(hostImage, { known: () => undefined, load: () => new Promise(() => {}) });
    expect(html).toContain('role="status"');
    expect(html).toContain('h-agent-image');
    expect(html).not.toContain('<img');
  });

  it('opens during the host read and retries shared errors without a second tap', async () => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    const card = document.body.appendChild(document.createElement('div'));
    const layer = document.body.appendChild(document.createElement('div'));
    const root = createRoot(card);
    let reply!: (blob?: string) => void;
    const load = vi.fn(() => new Promise<string | undefined>(resolve => { reply = resolve; }));
    try {
      await act(async () => root.render(createElement(ShellLayerContext.Provider, { value: { current: layer } },
        createElement(BlobUrlContext.Provider, { value: blob => `/blobs/${blob}` },
          createElement(FileStagerContext.Provider, { value: { known: () => undefined, load } },
            createElement(AgentImage, { image: hostImage }))))));
      await act(async () => card.querySelector('button')!.click());
      expect(layer.querySelector('[role=dialog] [role=status]')).toBeTruthy();
      expect(load).toHaveBeenCalledTimes(1);
      await act(async () => reply());
      await act(async () => layer.querySelector('button')!.click());
      expect(load).toHaveBeenCalledTimes(2);
      await act(async () => reply('abc.png'));
      // One unavailable URL can fail both images in the same frame. One click must recover both.
      await act(async () => {
        for (const parent of [card, layer]) parent.querySelector('img')!.dispatchEvent(new Event('error'));
      });
      await act(async () => layer.querySelector('button')!.click());
      for (const parent of [card, layer]) expect(parent.querySelector('img')?.getAttribute('src')).toBe('/blobs/abc.png');
      expect(load).toHaveBeenCalledTimes(2);
    } finally {
      await act(async () => root.unmount());
      card.remove();
      layer.remove();
      vi.unstubAllGlobals();
    }
  });

  it('names the file when no host can read it, and a saved copy needs none', () => {
    expect(render(hostImage)).toContain('shot.png');
    expect(render(hostImage)).not.toContain('<img');
    expect(render({ ...hostImage, blob: 'saved.png' })).toContain('src="/blobs/saved.png"');
  });
});
