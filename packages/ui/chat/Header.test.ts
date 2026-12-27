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

describe('Header SessionMenu detachBranch', () => {
  const root = { id: 'root', title: 'Root', agent: 'antigravity', cwd: '/Users/dev/acpira', updatedAt: '2026-12-26T10:00:00Z' };
  const branch = { id: 'b-1', title: 'Sub', agent: 'antigravity', cwd: '/Users/dev/acpira', updatedAt: '2026-12-26T10:01:00Z', branchOf: 'root' };
  const side = { id: 'side-1', title: 'Side', agent: 'antigravity', cwd: '/Users/dev/acpira', updatedAt: '2026-12-26T10:02:00Z', branchOf: 'root', sideChatOf: 'root' };

  it('offers Detach branch only for sessions attached to a live branch root or side chat', () => {
    const withDetach = (sessions: typeof root[], activeSessionId: string) => renderHeader({
      cwd: '/Users/dev/acpira',
      remoteAuth: false,
      activeSessionId,
      activeSession: sessions.find(s => s.id === activeSessionId),
      sessions,
      on: {
        selectSession: vi.fn(),
        newSession: vi.fn(),
        renameSession: vi.fn(),
        deleteSession: vi.fn(),
        pinSession: vi.fn(),
        detachBranch: vi.fn(),
        selectAccount: vi.fn(),
        addAccount: vi.fn(),
        removeAccount: vi.fn(),
      },
    });

    expect(withDetach([root, branch], 'root')).not.toContain('Detach branch');
    expect(withDetach([root, branch], 'b-1')).toContain('Detach branch');
    // Orphaned sub-branch (root gone) already stands at top level, so Detach branch is omitted
    expect(withDetach([branch], 'b-1')).not.toContain('Detach branch');
    // Side chat keeps Detach branch available even without a visible tree root
    expect(withDetach([side], 'side-1')).toContain('Detach branch');
  });

  it('shows the float-as-side-chat button only when onFloatSideChat is provided outside plugin views', () => {
    const plain = renderHeader({ cwd: '/Users/dev/acpira', remoteAuth: false });
    expect(plain).not.toContain('data-part="header-float-side"');

    const child = renderHeader({ cwd: '/Users/dev/acpira', remoteAuth: false, onFloatSideChat: vi.fn() });
    expect(child).toContain('data-part="header-float-side"');
    expect(child).toContain('Open as floating window');

    const plugin = renderHeader({
      cwd: '/Users/dev/acpira',
      remoteAuth: false,
      onFloatSideChat: vi.fn(),
      pluginView: { plugin: 'demo', id: 'p', subtitle: 'Demo' },
    });
    expect(plugin).not.toContain('data-part="header-float-side"');
  });
});
