import { afterEach, expect, it, vi } from 'vitest';
import { panel, panelState } from '../panel/store';
import { filesPaneBounds } from './useShellLayout';

// The inspector has a fixed width. The other four panes share what is left.
function layout(stageWidth = 320) {
  const columns = new Map<string, HTMLElement>();
  const shell = {
    querySelector: (selector: string) => columns.get(selector.match(/\[data-([\w-]+)\]/)?.[1] ?? ''),
  };
  const column = (name: string, offsetWidth: number, min: number) => {
    const el = {
      offsetWidth, parentElement: shell, hasAttribute: (attr: string) => attr === `data-${name}`,
      style: { minWidth: `${min}px`, flexBasis: '', getPropertyValue: (key: string) => key === '--explorer-max' ? '480px' : '960px' },
    } as unknown as HTMLElement;
    columns.set(name, el);
    return el;
  };
  vi.stubGlobal('getComputedStyle', (el: HTMLElement) => el.style);
  column('stage', stageWidth, 320);
  return { explorer: column('explorer', 336, 180), chat: column('sheet', 409, 360), sessions: column('session-panel', 210, 200) };
}

afterEach(() => {
  vi.unstubAllGlobals();
  panel.setExplorerW(undefined);
  panel.setChatW(undefined);
});

it('moves the chat edge on the first pixel and through a reversal without changing saved widths', () => {
  // Flex squeezed the three 480 + 583 + 299px preferences into 955px.
  const { explorer, chat, sessions } = layout();
  panel.setChatW(583);
  panel.setExplorerW(480);
  const commitSide = vi.fn();
  const b = filesPaneBounds(chat, 299, commitSide);
  expect(b.max).toBe(565); // The explorer can give up 156px, the sessions are on the far side.
  b.resizePeers!(410, false);
  expect(explorer.style.flexBasis).toBe('335px');
  expect(sessions.style.flexBasis).toBe('210px');
  b.resizePeers!(399, false);
  expect(explorer.style.flexBasis).toBe('336px');
  b.resizePeers!(409, false);
  expect(sessions.style.flexBasis).toBe('210px');
  b.resizePeers!(409, true);
  expect([explorer.style.flexBasis, sessions.style.flexBasis]).toEqual(['', '']);
  expect(panelState()).toMatchObject({ chatW: 583, explorerW: 480 });
  expect(commitSide).not.toHaveBeenCalled();
});

it('lets the explorer keep moving into spare session space once the stage and chat reach their minima', () => {
  const { explorer, chat, sessions } = layout();
  panel.setChatW(583);
  const commitSide = vi.fn();
  const b = filesPaneBounds(explorer, 299, commitSide);
  expect(b.max).toBe(395);
  b.resizePeers!(390, false);
  expect([chat.style.flexBasis, sessions.style.flexBasis]).toEqual(['360px', '205px']);
  expect(commitSide).not.toHaveBeenCalled();
  b.resizePeers!(390, true);
  expect(commitSide).toHaveBeenCalledWith(205);
});

it('uses spare stage width before shrinking neighbours and commits the visible split on release', () => {
  const { sessions, chat, explorer } = layout(340);
  panel.setChatW(409);
  panel.setExplorerW(336);
  const b = filesPaneBounds(sessions, 210, vi.fn());
  b.resizePeers!(230, false);
  expect([chat.style.flexBasis, explorer.style.flexBasis]).toEqual(['', '']);
  b.resizePeers!(300, false);
  expect([chat.style.flexBasis, explorer.style.flexBasis]).toEqual(['360px', '315px']);
  expect(panelState()).toMatchObject({ chatW: 409, explorerW: 336 });
  b.resizePeers!(300, true);
  expect(panelState()).toMatchObject({ chatW: 360, explorerW: 315 });
  expect([chat.style.flexBasis, explorer.style.flexBasis]).toEqual(['', '']);
});
