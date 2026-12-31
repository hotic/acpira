import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { agentsForFolder, pickFolderAgent } from '@acpira/shared/agentOrder';
import { runsHereOnSsh, setSshLocal, SSH_LOCAL_AGENTS, sshLocalAgents } from '@acpira/shared/remote';
import type { AgentInfo, AuthMethodInfo } from '@acpira/shared/transcript';
import { setLocale } from '../i18n';
import { Notice, type NoticeProps } from './Notice';

// DropdownMenu portals into the shell's overlay layer on the client; render its children inline so static markup includes
// every "Other ways" item.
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
      Separator: () => h('hr'),
    },
  };
});

function renderNotice(overrides: Partial<NoticeProps>): string {
  const base: NoticeProps = {
    status: 'error',
    agent: { id: 'antigravity', name: 'Antigravity', available: false, install: { command: 'curl -fsSL https://example.com/install.sh | sh' } },
    onLogin: vi.fn(),
    onRetry: vi.fn(),
    onNewSession: vi.fn(),
    onSelectAccount: vi.fn(),
    onAddAccount: vi.fn(),
    ...overrides,
  };
  return renderToStaticMarkup(createElement(Notice, base));
}

afterEach(() => setLocale('en'));

describe('Notice missing-CLI and SSH auth UX', () => {
  it.each(['error', 'auth_required'] as const)('repairs a broken engine from %s without launching the global installer', status => {
    const pkg = '@openai/codex-win32-x64';
    const markup = renderNotice({
      status, error: 'node_modules/@openai/codex/bin/codex.js:108',
      agent: { id: 'codex', name: 'Codex', available: false, accounts: true, nativeMissing: pkg, install: { command: 'npm install -g codex-acp' } },
      onInstall: vi.fn(), onInstallInTerminal: vi.fn(),
    });
    expect(markup).toContain(pkg);
    expect(markup).toContain('>Repair installation</button>');
    expect(markup).not.toMatch(/npm install -g|codex\.js|Run in terminal|Sign in to Codex/);
  });

  it('offers in-app Install, Run in terminal, and Run on this computer when the CLI is missing', () => {
    const markup = renderNotice({
      error: 'agy not found — install the Antigravity CLI first',
      onInstall: vi.fn(),
      onCancelInstall: vi.fn(),
      onInstallInTerminal: vi.fn(),
      onRunHere: vi.fn(),
    });
    expect(markup).toContain('Install Antigravity');
    expect(markup).toContain('agy not found — install the Antigravity CLI first');
    expect(markup).toContain('>Install</button>');
    expect(markup).toContain('Other ways');
    expect(markup).toContain('Run in terminal');
    expect(markup).toContain('Run Antigravity on this computer');
    expect(markup).toContain('aria-label="Retry"');
  });

  it('switches to Installing with newest log output and Cancel while an install runs, and exposes logs on failure', () => {
    const running = renderNotice({
      onInstall: vi.fn(),
      onCancelInstall: vi.fn(),
      onInstallInTerminal: vi.fn(),
      install: { agent: 'antigravity', status: 'running', log: ['$ curl ...', 'Downloading package', ''] },
    });
    expect(running).toContain('Installing…');
    expect(running).toContain('Downloading package');
    expect(running).toContain('>Cancel</button>');
    expect(running).not.toMatch(/<fieldset[^>]*disabled=""/);
    expect(running).not.toContain('>Install</button>');
    expect(running).not.toContain('Run in terminal');

    const failed = renderNotice({
      onInstall: vi.fn(),
      install: { agent: 'antigravity', status: 'failed', error: 'Exited with code 127', log: ['$ curl ...', 'curl: command not found'] },
    });
    expect(failed).toContain('Install failed');
    expect(failed).toContain('Exited with code 127');
    expect(failed).toContain('>Install</button>');

    const missingNode = renderNotice({
      agent: { id: 'codex', name: 'Codex', available: false, install: { command: 'npm install -g @agentclientprotocol/codex-acp' } },
      onInstall: vi.fn(),
      onOpenExternal: vi.fn(),
      install: { agent: 'codex', status: 'failed', error: 'Node.js is not installed', log: [], missingNode: true },
    });
    expect(missingNode).toContain('>Install Node.js and continue</button>');
    expect(missingNode).toContain('Download Node.js manually');

    const blocked = renderNotice({
      agent: { id: 'codex', name: 'Codex', available: false, install: { command: 'npm install -g @agentclientprotocol/codex-acp' } },
      onInstall: vi.fn(),
      installingAgent: 'Claude',
    });
    expect(blocked).toMatch(/disabled=""[^>]*title="Wait for Claude to finish installing"[^>]*>Install<\/button>/);
  });

  it('promotes terminal auth methods ahead of browser OAuth when remoteAuth is set', () => {
    const authMethods: AuthMethodInfo[] = [
      { id: 'oauth', name: 'Sign in with browser' },
      { id: 'term-login', name: 'Sign in in terminal', terminal: { args: ['--login'] } },
    ];
    const localMarkup = renderNotice({
      status: 'auth_required',
      agent: { id: 'antigravity', name: 'Antigravity', available: true },
      authMethods,
    });
    expect(localMarkup).toContain('>Sign in with browser</button>');

    const remoteMarkup = renderNotice({
      status: 'auth_required',
      agent: { id: 'antigravity', name: 'Antigravity', available: true },
      authMethods,
      remoteAuth: true,
      onRunHere: vi.fn(),
    });
    expect(remoteMarkup).toContain('>Sign in in terminal</button>');
    expect(remoteMarkup).toContain('Sign in with browser');
    expect(remoteMarkup).toContain('Run Antigravity on this computer');
  });

  it('names the SSH host in install and login titles when remoteHost is set', () => {
    const install = renderNotice({
      error: 'agy not found — install the Antigravity CLI first',
      remoteAuth: true,
      remoteHost: 'build-box',
      onInstall: vi.fn(),
      onRunHere: vi.fn(),
    });
    expect(install).toContain('Install Antigravity on build-box');
    expect(install).toContain('Run Antigravity on this computer');

    const installing = renderNotice({
      remoteAuth: true,
      remoteHost: 'build-box',
      onInstall: vi.fn(),
      onCancelInstall: vi.fn(),
      install: { agent: 'antigravity', status: 'running', log: ['Downloading…'] },
    });
    expect(installing).toContain('Installing on build-box…');

    const login = renderNotice({
      status: 'auth_required',
      agent: { id: 'antigravity', name: 'Antigravity', available: true },
      remoteAuth: true,
      remoteHost: 'build-box',
    });
    expect(login).toContain('Sign in to Antigravity on build-box');
  });

  it('renders structured readonly errorNote in the page locale even when fallback error is English', () => {
    setLocale('zh-CN');
    const named = renderNotice({
      status: 'readonly',
      error: 'This session is running on Laptop, so it is read-only here. Take it over to continue here, and the turn running there stops.',
      errorNote: { key: 'host.sessionCopy', params: { machine: 'Laptop' } },
      onTakeOver: vi.fn(),
    });
    expect(named).toContain('只读历史');
    expect(named).toContain('这个会话正在 Laptop 上运行，这里只能查看。在此接管即可继续，那边正在运行的这一轮会停止。');
    expect(named).not.toContain('This session is running on');

    const unnamed = renderNotice({
      status: 'readonly',
      error: 'This session is running on another computer, so it is read-only here.',
      errorNote: { key: 'host.sessionCopy' },
    });
    expect(unnamed).toContain('这个会话正在 另一台电脑 上运行，这里只能查看。在此接管即可继续，那边正在运行的这一轮会停止。');
    // Unknown keys fall back to the engine's text verbatim
    const unknown = renderNotice({
      status: 'readonly',
      error: 'raw fallback text',
      errorNote: { key: 'host.unknownFutureNotice' },
    });
    expect(unknown).toContain('raw fallback text');
  });
});

describe('SSH folder agent selection', () => {
  const localAgents: AgentInfo[] = [
    { id: 'acpira', name: 'Acpira', available: true },
    { id: 'claude', name: 'Claude Code', available: true },
    { id: 'antigravity', name: 'Antigravity', available: true },
    { id: 'kimi', name: 'Kimi', available: false },
  ];
  const hostAgents: AgentInfo[] = [
    { id: 'acpira', name: 'Acpira', available: true },
    { id: 'claude', name: 'Claude Code', available: false },
    { id: 'antigravity', name: 'Antigravity', available: false },
    { id: 'kimi', name: 'Kimi', available: true },
  ];

  it('includes antigravity in SSH_LOCAL_AGENTS so opting in keeps local credentials on SSH folders', () => {
    expect(SSH_LOCAL_AGENTS).toContain('antigravity');
    const merged = agentsForFolder(localAgents, 'ssh://example-host/work', hostAgents, SSH_LOCAL_AGENTS);
    expect(merged.find(a => a.id === 'antigravity')?.available).toBe(true);
    // An agent that cannot run here in a host folder is the host's own
    expect(merged.find(a => a.id === 'kimi')?.available).toBe(true);
    expect(pickFolderAgent(localAgents, 'antigravity', 'ssh://example-host/work', '/local/repo', undefined, SSH_LOCAL_AGENTS)).toBe('antigravity');
  });

  it('defaults installed external ACPs to local run while keeping uninstalled CLIs and built-in acpira on the host', () => {
    const newer: AgentInfo[] = [
      { id: 'acpira', name: 'Acpira', available: true, sshLocal: true },
      { id: 'droid', name: 'Droid', available: true, sshLocal: true },
      { id: 'grok', name: 'Grok', available: false, sshLocal: true },
      { id: 'claude', name: 'Claude Code', available: true, sshLocal: false },
      { id: 'kimi', name: 'Kimi', available: true, sshLocal: false },
    ];
    // Default (empty overrides): installed external ACPs that can run here are on; uninstalled, withheld and built-in acpira stay off
    expect(sshLocalAgents(newer, undefined)).toEqual(['droid']);
    expect(sshLocalAgents(newer, {})).toEqual(['droid']);
    // Explicit overrides turn an installed ACP off, or turn built-in acpira / an uninstalled ACP on; withheld agents still stay off
    expect(sshLocalAgents(newer, { droid: false, acpira: true, grok: true, claude: true, kimi: true })).toEqual(['acpira', 'grok']);
    // Older engines without AgentInfo.sshLocal fall back to SSH_LOCAL_AGENTS
    expect(sshLocalAgents(localAgents, {})).toEqual(['claude', 'antigravity']);
    expect(sshLocalAgents(localAgents, { claude: false, acpira: true, kimi: true, gone: true })).toEqual(['acpira', 'antigravity']);
    // setSshLocal stores only deviations from each agent's automatic default
    expect(setSshLocal({}, { id: 'droid', available: true }, false)).toEqual({ droid: false });
    expect(setSshLocal({ droid: false }, { id: 'droid', available: true }, true)).toEqual({});
    expect(setSshLocal({}, { id: 'acpira', available: true }, true)).toEqual({ acpira: true });
    expect(setSshLocal({ acpira: true }, { id: 'acpira', available: true }, false)).toEqual({});
    expect(runsHereOnSsh({ id: 'custom-acp', available: true, sshLocal: true }, {})).toBe(true);
    expect(runsHereOnSsh({ id: 'custom-acp', available: false, sshLocal: true }, {})).toBe(false);
    // A host's own say outranks the agent's setting and its default, either way; it cannot make a withheld agent run here
    expect(sshLocalAgents(newer, {}, { droid: false, acpira: true, claude: true })).toEqual(['acpira']);
    expect(sshLocalAgents(newer, { droid: false, acpira: true }, { droid: true, acpira: false })).toEqual(['droid']);
    expect(sshLocalAgents(newer, { droid: false }, {})).toEqual([]);
  });

  it('falls back when an agent is set to remote-run and missing on the SSH host, or defers to an unprobed host', () => {
    const remoteRunForAgy = ['acpira', 'claude'];
    expect(
      pickFolderAgent(localAgents, 'antigravity', 'ssh://example-host/work', '/local/repo', undefined, remoteRunForAgy),
    ).toBeUndefined();
    expect(
      pickFolderAgent(localAgents, 'antigravity', 'ssh://example-host/work', 'ssh://example-host/other', hostAgents, remoteRunForAgy),
    ).toBe('acpira');
    expect(
      pickFolderAgent(localAgents, 'kimi', 'ssh://example-host/work', 'ssh://example-host/other', hostAgents, remoteRunForAgy),
    ).toBe('kimi');
  });
});
