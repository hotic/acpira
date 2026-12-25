import { expect, it, vi } from 'vitest';
import { deliverPluginPost, registerPanelTabOpener, registerPluginFrame, setPluginSlots } from '../pluginSlots';

it('only returns the opened file to its matching active preview, regardless of the path a frame asks for', () => {
  const page = new EventTarget();
  vi.stubGlobal('window', page);
  const slot = { plugin: 'model', id: 'viewer', slot: 'panel.tab' as const, title: 'Model', html: '', previewExtensions: ['xyz'], snapshot: 'v1' };
  const file = new File(['model'], 'test.XYZ');
  const request = (previewFile?: File, own?: boolean) => {
    const win = { postMessage: vi.fn() };
    const off = registerPluginFrame(win as unknown as Window, slot.plugin, slot.id, () => '', {
      snapshot: 'v1', previewFile, ...(own ? { html: () => '' } : {}),
    });
    page.dispatchEvent(Object.assign(new Event('message'), {
      source: win, origin: 'null', data: { acpira: 'call', method: '@acpira/previewFile', params: '/other.xyz', id: 1 },
    }));
    off();
    return win.postMessage.mock.lastCall?.[0];
  };
  try {
    setPluginSlots([slot]);
    expect(request(file).result).toBe(file);
    expect(request()).toHaveProperty('error');
    expect(request(file, true)).toHaveProperty('error');
    expect(request(new File([], 'test.txt'))).toHaveProperty('error');
    setPluginSlots([{ ...slot, snapshot: 'v2' }]);
    expect(request(file)).toHaveProperty('error');
    setPluginSlots([]);
    expect(request(file)).toHaveProperty('error');
  } finally {
    setPluginSlots([]);
    vi.unstubAllGlobals();
  }
});

it('opens only an active tab owned by the requesting frame, while a tool panel is available', () => {
  const page = new EventTarget();
  vi.stubGlobal('window', page);
  const frame = { postMessage: vi.fn() };
  const badge = { plugin: 'notes', id: 'badge', slot: 'statusbar' as const, title: 'Notes', html: '' };
  const board = { ...badge, id: 'board', slot: 'panel.tab' as const };
  const foreign = { ...board, plugin: 'other', id: 'inbox' };
  const open = vi.fn();
  const off = registerPanelTabOpener(open);
  let unregister = registerPluginFrame(frame as unknown as Window, badge.plugin, badge.id, () => '');
  function request(piece: string) {
    frame.postMessage.mockClear();
    page.dispatchEvent(Object.assign(new Event('message'), {
      source: frame, origin: 'null', data: { acpira: 'call', method: '@acpira/openPanelTab', params: piece, id: 1 },
    }));
    return frame.postMessage.mock.lastCall?.[0].result;
  }
  try {
    setPluginSlots([badge, board, foreign]);
    expect(request('board')).toBe(true);
    expect(request('inbox')).toBe(false);
    expect(request('badge')).toBe(false);
    setPluginSlots([board]);
    expect(request('board')).toBe(false);
    setPluginSlots([badge, board]);
    unregister();
    unregister = registerPluginFrame(frame as unknown as Window, badge.plugin, badge.id, () => '', { html: () => 'preview' });
    expect(request('board')).toBe(false);
    unregister();
    unregister = registerPluginFrame(frame as unknown as Window, badge.plugin, badge.id, () => '');
    off();
    expect(request('board')).toBe(false);
    expect(open).toHaveBeenCalledExactlyOnceWith(board);
  } finally {
    off();
    unregister();
    setPluginSlots([]);
    vi.unstubAllGlobals();
  }
});

it('rebinds a frame when its iframe recreates contentWindow after a DOM move', () => {
  const page = new EventTarget();
  vi.stubGlobal('window', page);
  const oldWin = { postMessage: vi.fn() };
  const newWin = { postMessage: vi.fn() };
  const el = { contentWindow: oldWin as unknown as Window } as HTMLIFrameElement;
  const board = { plugin: 'notes', id: 'board', slot: 'panel.tab' as const, title: 'Board', html: '<p>ok</p>' };
  setPluginSlots([board]);
  const unregister = registerPluginFrame(oldWin as unknown as Window, board.plugin, board.id, () => '--fg-1: #eee', { element: el });
  try {
    // Simulate re-inserting the iframe in the DOM: browsing context resets and contentWindow becomes a new object
    Object.defineProperty(el, 'contentWindow', { value: newWin, configurable: true });
    page.dispatchEvent(Object.assign(new Event('message'), {
      source: newWin, origin: 'null', data: { acpira: 'ready' },
    }));
    expect(newWin.postMessage).toHaveBeenCalledWith(expect.objectContaining({ acpira: 'load', html: '<p>ok</p>' }), '*');
    // Subsequent runtime posts reach the rebound window, and unregister drops it cleanly
    newWin.postMessage.mockClear();
    deliverPluginPost({ type: 'pluginPost', plugin: board.plugin, message: { ping: 1 } });
    expect(newWin.postMessage).toHaveBeenCalledWith({ acpira: 'post', message: { ping: 1 } }, '*');
    unregister();
    newWin.postMessage.mockClear();
    deliverPluginPost({ type: 'pluginPost', plugin: board.plugin, message: { ping: 2 } });
    expect(newWin.postMessage).not.toHaveBeenCalled();
  } finally {
    unregister();
    setPluginSlots([]);
    vi.unstubAllGlobals();
  }
});

it('notifies loaded only for a registered frame on opaque null origin', () => {
  const page = new EventTarget();
  vi.stubGlobal('window', page);
  const frame = { postMessage: vi.fn() };
  const loaded = vi.fn();
  const unregister = registerPluginFrame(frame as unknown as Window, 'notes', 'chip', () => '', { loaded });
  try {
    page.dispatchEvent(Object.assign(new Event('message'), {
      source: frame, origin: 'https://example.com', data: { acpira: 'loaded' },
    }));
    expect(loaded).not.toHaveBeenCalled();
    page.dispatchEvent(Object.assign(new Event('message'), {
      source: frame, origin: 'null', data: { acpira: 'loaded' },
    }));
    expect(loaded).toHaveBeenCalledTimes(1);
  } finally {
    unregister();
    vi.unstubAllGlobals();
  }
});
