import { expect, it, vi } from 'vitest';
import { registerPanelTabOpener, registerPluginFrame, setPluginSlots } from '../pluginSlots';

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
