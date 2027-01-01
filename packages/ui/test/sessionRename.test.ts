// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { Item, type RowActions } from '../chat/SessionRows';

it('rolls back only the rejected rename, even with live list pushes and a second submission', () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const rename = vi.fn<RowActions['rename']>();
  const actions = { current: { rename, edit: vi.fn() } as unknown as RowActions };
  const draw = (editing: boolean, title = 'Original') => act(() => {
    const session = { id: 'chat', title, agent: 'codex', cwd: '/repo', updatedAt: new Date().toISOString() };
    root.render(createElement(Item, { session, actions, editing, agentName: 'Codex', terms: [], time: '', active: true }));
  });
  const submit = (title: string) => {
    draw(true);
    const input = host.querySelector('input')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, title);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    act(() => { input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
    draw(false);
    expect(host.textContent).toContain(title);
  };
  try {
    submit('First title');
    submit('Second title');
    act(rename.mock.calls[0]![2]);
    expect(host.textContent).toContain('Second title');
    act(rename.mock.calls[1]![2]);
    expect(host.textContent).toContain('Original');

    submit('Third title');
    draw(false, 'Changed on the owner');
    act(rename.mock.calls[2]![2]);
    expect(host.textContent).toContain('Changed on the owner');
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
