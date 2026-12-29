// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { Collapsible, LazyPanelContext } from './Collapsible';

it('keeps hidden controls out of the Tab order when a closed live panel settles', () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const host = document.createElement('div');
  const root = createRoot(host);
  const render = (lazy: boolean, open: boolean) => act(() => {
    root.render(createElement(LazyPanelContext.Provider, { value: lazy },
      createElement(Collapsible.Section, { open }, createElement('button', null, 'Copy'))));
  });
  try {
    render(false, false);
    expect(host.querySelector('button')?.closest('[inert]')).toBeTruthy();
    render(true, false);
    expect(host.querySelector('button')?.closest('[inert]')).toBeTruthy();
    render(true, true);
    expect(host.querySelector('button')?.closest('[inert]')).toBeNull();
  } finally {
    act(() => root.unmount());
    vi.unstubAllGlobals();
  }
});
