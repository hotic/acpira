import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Turn } from '@acpira/shared/transcript';
import { setLocale } from '../i18n';
import { DesktopContext } from '../desktop';
import { hasForkableTurn } from '../shell/Thread';
import { Header, type HeaderProps } from './Header';

vi.mock('../ui/DropdownMenu', async () => {
  const { createElement: h, Fragment } = await import('react');
  const pass = ({ children }: { children?: unknown }) => h(Fragment, null, children as never);
  const item = ({ children }: { children?: unknown }) => h('div', { role: 'menuitem' }, children as never);
  return {
    DropdownMenu: {
      Root: pass,
      Trigger: ({ render }: { render?: unknown }) => render as never,
      Portal: pass,
      Positioner: pass,
      Popup: ({ children }: { children?: unknown }) => h('div', { role: 'menu' }, children as never),
      Item: item,
      SubmenuRoot: pass,
      SubmenuTrigger: item,
      Separator: () => h('hr'),
    },
  };
});

function renderHeader(overrides: Partial<HeaderProps>, desktop = true): string {
  const on: HeaderProps['on'] = {
    selectSession: vi.fn(),
    newSession: vi.fn(),
    renameSession: vi.fn(),
    deleteSession: vi.fn(),
    pinSession: vi.fn(),
    selectAccount: vi.fn(),
    addAccount: vi.fn(),
    removeAccount: vi.fn(),
    takeOverLocal: vi.fn(),
  };
  const props: HeaderProps = {
    title: 'Deploy DNS',
    sessions: [],
    agent: { id: 'antigravity', name: 'Antigravity', available: true, sshLocal: true },
    agents: [{ id: 'antigravity', name: 'Antigravity', available: true, sshLocal: true }],
    activeSessionId: 's-1',
    cwd: 'ssh://example-host/srv/app',
    on,
    ...overrides,
  };
  return renderToStaticMarkup(createElement(DesktopContext.Provider, { value: desktop }, createElement(Header, props)));
}

afterEach(() => setLocale('en'));

describe('Header SSH run-location badge', () => {
  it('shows the local badge when an SSH session runs on this computer', () => {
    const markup = renderHeader({ remoteAuth: false });
    expect(markup).toContain('data-run-location="local"');
    expect(markup).toContain('This computer');
    expect(markup).toContain('Running on this computer; tools run on example-host');
    expect(markup).not.toContain('Take over on this computer');
  });

  it('shows the remote host badge with a takeover action when running on the SSH host', () => {
    const markup = renderHeader({ remoteAuth: true, canTakeOverLocal: true });
    expect(markup).toContain('<button type="button" data-run-location="remote"');
    expect(markup).toContain('example-host');
    expect(markup).toContain('Running on example-host');
    expect(markup).toContain('Take over on this computer');
  });

  it('names the publishing device even though auth and the project come from the workspace host', () => {
    const markup = renderHeader({ remoteAuth: true, runDevice: { name: 'Studio', state: 'live' }, canTakeOverLocal: true });
    expect(markup).toContain('data-run-location="peer"');
    expect(markup).toContain('>Studio</span>');
    expect(markup).toContain('Running on Studio; tools run on example-host');
    expect(markup).not.toContain('Running on example-host');
    expect(markup).toContain('Take over on this computer');
  });

  it('shows a non-interactive remote badge when the agent cannot run locally', () => {
    const markup = renderHeader({ remoteAuth: true, canTakeOverLocal: false });
    expect(markup).toContain('<span data-run-location="remote"');
    expect(markup).not.toContain('<button type="button" data-run-location="remote"');
    expect(markup).not.toContain('Take over on this computer');
  });

  it('omits the badge for ordinary local workspaces and start pages', () => {
    const local = renderHeader({ cwd: '/Users/dev/acpira', remoteAuth: false });
    expect(local).not.toContain('data-run-location=');

    const start = renderHeader({ projectPick: createElement('span', null, 'pick') });
    expect(start).not.toContain('data-run-location=');
  });
});

describe('hasForkableTurn', () => {
  const user = (text: string, extra?: Partial<Extract<Turn, { role: 'user' }>>): Turn => ({ role: 'user', text, ...extra });
  const reply = (markdown: string, extra?: Partial<Extract<Turn, { role: 'agent' }>>): Turn => ({
    role: 'agent', blocks: [{ type: 'text', id: 't', markdown, streaming: false }], stop: 'end_turn', ...extra,
  });

  it('skips running tails, /compact turns, and goal-only turns', () => {
    expect(hasForkableTurn([], false)).toBe(false);
    expect(hasForkableTurn([user('hi'), reply('...', { stop: undefined })], true)).toBe(false);
    expect(hasForkableTurn([user('/compact'), { role: 'agent', blocks: [{ type: 'compaction', id: 'c', status: 'completed' }], stop: 'end_turn' }], false)).toBe(false);
    expect(hasForkableTurn([user('/goal pause', { auto: true, autoReason: 'goal' }), { role: 'agent', blocks: [{ type: 'goal', event: 'paused' }], stop: 'end_turn' }], false)).toBe(false);
    expect(hasForkableTurn([user('hi'), reply('done'), user('next'), reply('...', { stop: undefined })], true)).toBe(true);
    expect(hasForkableTurn([user('hi'), { role: 'agent', blocks: [], stop: 'error' }], false)).toBe(true);
  });
});
