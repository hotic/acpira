// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostMsg, UpdateState, WebviewMsg } from '@acpira/shared/protocol';
import type { AgentInfo, SessionView } from '@acpira/shared/transcript';
import { AppearanceContext, BASE_APPEARANCE } from '../appearance';
import { SideChatClient } from '../chat/side/client';
import type { ShellHandlers } from '../chat/shellHandlers';
import type { ShellProps } from '../shell/ShellProps';

const AGENT: AgentInfo = { id: 'acpira', name: 'Acpira', available: true };

function installHostMock(sent: WebviewMsg[], boot: Window['__acpira']) {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  window.__acpira = boot;
  Object.defineProperty(window, 'acquireVsCodeApi', {
    configurable: true,
    value: () => ({
      postMessage: (m: WebviewMsg) => sent.push(m),
      getState: () => undefined,
      setState: () => {},
    }),
  });
  if (typeof window.ResizeObserver === 'undefined') {
    vi.stubGlobal('ResizeObserver', class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
  }
  if (typeof window.IntersectionObserver === 'undefined') {
    vi.stubGlobal('IntersectionObserver', class {
      observe() {}
      unobserve() {}
      disconnect() {}
      takeRecords() { return []; }
    });
  }
}

function dispatchTrustedHost(msg: HostMsg) {
  window.dispatchEvent(new MessageEvent('message', { data: msg, source: window, origin: window.location.origin }));
}

function makeSideSession(id: string): SessionView {
  return {
    id,
    agent: AGENT.id,
    title: id,
    cwd: '/Users/dev/project',
    status: 'ready',
    running: false,
    rev: 1,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:01Z',
    commands: [],
    controls: { modes: [], options: [] },
    turns: [],
  };
}

describe('production localized error boundaries', () => {
  let consoleErrorSpy: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    vi.resetModules();
    consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
  });

  afterEach(() => {
    consoleErrorSpy.mockRestore();
    vi.doUnmock('../chat/Turns');
    vi.doUnmock('../shell/SideWindow');
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
    delete window.__acpira;
    delete window.__acpiraApi;
    vi.resetModules();
  });

  it('recovers production Thread on session switch while keeping the outer [data-thread] scrollport mounted', async () => {
    const sent: WebviewMsg[] = [];
    installHostMock(sent, { host: 'editor', shell: 'desktop', platform: 'mac' });

    // Inject a throw inside the real AgentMessage rendered by production Thread.
    vi.doMock('../chat/Turns', async () => {
      const actual = await vi.importActual<typeof import('../chat/Turns')>('../chat/Turns');
      return {
        ...actual,
        AgentMessage: (props: Parameters<typeof actual.AgentMessage>[0]) => {
          const text = props.turn.blocks[0];
          if (text?.type === 'text' && text.markdown === 'EXPLODE') throw new Error('corrupt agent reply');
          return createElement('div', { 'data-ok-reply': '' }, text?.type === 'text' ? text.markdown : '');
        },
      };
    });

    const { Thread } = await import('../shell/Thread');
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);

    const renderThread = (session: string, markdown: string) => createElement(
      AppearanceContext.Provider,
      { value: { ...BASE_APPEARANCE, motion: 'none' } },
      createElement(Thread, {
        session,
        replayKey: session,
        turns: [
          { role: 'user', id: `u-${session}`, text: `Prompt ${session}` },
          { role: 'agent', blocks: [{ type: 'text', markdown }], stop: 'end_turn' },
        ],
        running: false,
        wide: true,
        agents: [AGENT],
        agentId: AGENT.id,
        onPermission: () => {},
      }),
    );

    try {
      await act(async () => { root.render(renderThread('bad', 'EXPLODE')); });
      const scrollerBefore = container.querySelector('[data-thread]');
      expect(scrollerBefore).not.toBeNull();
      expect(container.querySelector('[data-section-error="thread"]')?.textContent).toContain('corrupt agent reply');

      await act(async () => { root.render(renderThread('good', 'Healthy reply')); });
      const scrollerAfter = container.querySelector('[data-thread]');
      expect(scrollerAfter).toBe(scrollerBefore);
      expect(container.querySelector('[data-section-error="thread"]')).toBeNull();
      expect(container.querySelector('[data-ok-reply]')?.textContent).toBe('Healthy reply');
    } finally {
      await act(async () => { root.unmount(); });
    }
  });

  it('isolates one crashing side-chat window inside production useSideChat without closing sibling side chats', async () => {
    const sent: WebviewMsg[] = [];
    installHostMock(sent, { host: 'editor', shell: 'desktop', platform: 'mac' });

    // Throw inside production SideWindow only for `side-bad`, while keeping production SideWindows & SideWindowSlot.
    vi.doMock('../shell/SideWindow', async () => {
      const actual = await vi.importActual<typeof import('../shell/SideWindow')>('../shell/SideWindow');
      return {
        ...actual,
        SideWindow: (props: { item: { id?: string } }) => {
          if (props.item.id === 'side-bad') throw new Error('broken side window');
          return createElement('div', { 'data-healthy-side': props.item.id }, 'Healthy side chat');
        },
      };
    });

    const { useSideChat } = await import('../shell/useSideChat');
    const client = new SideChatClient(m => sent.push(m));
    const closeParentSpy = vi.spyOn(client, 'closeParent');
    client.open('main', 'side-bad');
    client.open('main', 'side-good');
    for (const item of client.snapshot()) {
      client.receive({ type: 'sideChat', requestId: item.key, session: makeSideSession(item.id!) });
    }

    const on: ShellHandlers = {
      send: () => {},
      stop: () => {},
      permission: () => {},
      setMode: () => {},
      setConfig: () => {},
      selectSession: () => {},
      newSession: () => {},
      renameSession: () => {},
      deleteSession: async () => false,
      restoreSession: () => {},
      pinSession: () => {},
      selectAccount: () => {},
      addAccount: () => {},
      removeAccount: () => {},
      compact: () => {},
      login: () => {},
      retry: () => {},
      retryTurn: () => {},
      searchFiles: async () => [],
    };
    const shellProps = {
      appearance: { ...BASE_APPEARANCE, motion: 'none' as const },
      theme: 'dark' as const,
      host: 'editor' as const,
      desktop: true,
      agent: AGENT,
      agents: [AGENT],
      accounts: [],
      hidden: {},
      title: 'Main',
      status: 'ready' as const,
      turns: [],
      running: false,
      controls: { modes: [], options: [] },
      sessions: [],
      activeSessionId: 'main',
      sideChats: client,
      on,
    } as unknown as ShellProps;

    function HostHarness() {
      const side = useSideChat(shellProps, on, [AGENT], true);
      return createElement('div', null, side.windows);
    }

    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);

    try {
      await act(async () => { root.render(createElement(HostHarness)); });
      expect(closeParentSpy).not.toHaveBeenCalled();
      expect(container.querySelector('[data-section-error="side-chat"]')?.textContent).toContain('broken side window');
      expect(container.querySelector('[data-healthy-side="side-good"]')?.textContent).toBe('Healthy side chat');

      // Closing the broken side-chat card removes only `side-bad` and keeps `side-good` mounted.
      const closeBtn = [...container.querySelectorAll('[data-section-error="side-chat"] button')].find(b => b.textContent === 'Close');
      expect(closeBtn).toBeDefined();
      await act(async () => { (closeBtn as HTMLButtonElement).click(); });
      expect(closeParentSpy).not.toHaveBeenCalled();
      expect(client.visibleKeys('main')).toHaveLength(1);
      expect(client.itemSnapshot(client.visibleKeys('main')[0]!)?.id).toBe('side-good');
      expect(container.querySelector('[data-healthy-side="side-good"]')).not.toBeNull();
    } finally {
      await act(async () => { root.unmount(); });
    }
  });
});

describe('RootBoundary desktop recovery without engine init', () => {
  let consoleErrorSpy: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    vi.resetModules();
    consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
  });

  afterEach(() => {
    consoleErrorSpy.mockRestore();
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
    delete window.__acpira;
    delete window.__acpiraApi;
    vi.resetModules();
  });

  it('validates message source/origin and requestId, surfaces live updates, log, blank window and Windows caption controls', async () => {
    const sent: WebviewMsg[] = [];
    installHostMock(sent, { host: 'editor', shell: 'desktop', platform: 'win' });
    const reload = vi.fn();
    Object.defineProperty(window, 'location', {
      configurable: true,
      value: { ...window.location, reload },
    });

    const { RootBoundary } = await import('../RootBoundary');
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);

    const idleUpdate: UpdateState = {
      phase: 'idle',
      current: '2.2.5',
      auto: true,
      releaseUrl: 'https://github.com/hotic/acpira/releases',
    };

    try {
      await act(async () => {
        root.render(createElement(RootBoundary, {
          initialError: { type: 'pageError', kind: 'error', message: 'Chunk failed to load' },
        }));
      });

      // Must ask for a direct desktop recovery snapshot without faking engine `ready`.
      expect(sent).toContainEqual({ type: 'recovery', action: 'init' });
      expect(sent.some(m => m.type === 'ready')).toBe(false);

      // Messages from an untrusted source (for example a child frame or null source) must be ignored.
      await act(async () => {
        window.dispatchEvent(new MessageEvent('message', {
          source: null,
          origin: 'https://example.com',
          data: {
            type: 'recoveryState',
            state: {
              update: idleUpdate,
              safeMode: true,
              canSafeMode: true,
              canSkipSession: true,
              releasesUrl: 'https://github.com/hotic/acpira/releases',
              action: 'enableSafeMode',
              requestId: 'forged',
              ok: true,
            },
          } satisfies HostMsg,
        }));
      });
      expect(reload).not.toHaveBeenCalled();
      expect(container.querySelector('[data-recovery="update-check"]')).toBeNull();

      // Windows caption close must use native `windowControl`, never `menuCommand: Close`.
      const closeBtn = container.querySelector<HTMLButtonElement>('[data-window-caption] button[data-op="close"]');
      expect(closeBtn).not.toBeNull();
      await act(async () => { closeBtn!.click(); });
      expect(sent).toContainEqual({ type: 'windowControl', op: 'close' });

      // Show Log and Open Blank Window work even before recoveryState arrives.
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-recovery="show-log"]')!.click();
        container.querySelector<HTMLButtonElement>('[data-recovery="open-empty"]')!.click();
      });
      expect(sent).toContainEqual({ type: 'recovery', action: 'showLog' });
      const openEmptyReq = sent.find(
        (m): m is Extract<WebviewMsg, { type: 'recovery' }> => m.type === 'recovery' && m.action === 'openEmpty',
      );
      expect(openEmptyReq?.requestId).toBeTruthy();

      // Trusted host snapshot arrives via `post_now`.
      await act(async () => {
        dispatchTrustedHost({
          type: 'recoveryState',
          state: {
            update: idleUpdate,
            safeMode: false,
            canSafeMode: true,
            canSkipSession: true,
            maximized: false,
            releasesUrl: 'https://github.com/hotic/acpira/releases',
          },
        });
      });

      const checkBtn = container.querySelector<HTMLButtonElement>('[data-recovery="update-check"]');
      expect(checkBtn).not.toBeNull();
      await act(async () => { checkBtn!.click(); });
      expect(sent).toContainEqual({ type: 'updateCheck', download: true });

      // Live updateState transition to `ready` exposes direct Restart to update.
      await act(async () => {
        dispatchTrustedHost({
          type: 'updateState',
          state: { ...idleUpdate, phase: 'ready', version: '2.2.6' },
        });
      });
      const installBtn = container.querySelector<HTMLButtonElement>('[data-recovery="update-install"]');
      expect(installBtn).not.toBeNull();
      await act(async () => { installBtn!.click(); });
      expect(sent).toContainEqual({ type: 'updateInstall' });

      // Unsolicited enableSafeMode ok=true with no pending request must be discarded BEFORE mutating recovery/update state.
      await act(async () => {
        dispatchTrustedHost({
          type: 'recoveryState',
          state: {
            update: { ...idleUpdate, phase: 'upToDate' },
            safeMode: true,
            canSafeMode: true,
            canSkipSession: true,
            maximized: true,
            releasesUrl: 'https://github.com/hotic/acpira/releases',
            action: 'enableSafeMode',
            requestId: 'stale-1',
            ok: true,
          },
        });
      });
      expect(reload).not.toHaveBeenCalled();
      // Safe Mode button and ready update button stay intact because the mismatched receipt was dropped before state updates.
      expect(container.querySelector('[data-recovery="safe-mode"]')).not.toBeNull();
      expect(container.querySelector('[data-recovery="update-install"]')).not.toBeNull();

      // Request #1 fails: displays inline error and clears pending request so a stale success cannot reload.
      const safeBtn = container.querySelector<HTMLButtonElement>('[data-recovery="safe-mode"]');
      expect(safeBtn).not.toBeNull();
      await act(async () => { safeBtn!.click(); });
      const firstReq = sent.filter(
        (m): m is Extract<WebviewMsg, { type: 'recovery' }> => m.type === 'recovery' && m.action === 'enableSafeMode',
      ).at(-1);
      expect(firstReq?.requestId).toBeTruthy();

      await act(async () => {
        dispatchTrustedHost({
          type: 'recoveryState',
          state: {
            update: idleUpdate,
            safeMode: false,
            canSafeMode: true,
            canSkipSession: true,
            releasesUrl: 'https://github.com/hotic/acpira/releases',
            action: 'enableSafeMode',
            requestId: firstReq!.requestId,
            ok: false,
            error: 'Permission denied',
          },
        });
      });
      expect(container.querySelector('[data-recovery-error]')?.textContent).toContain('Permission denied');
      expect(reload).not.toHaveBeenCalled();

      // A stale ok=true reusing the already-failed requestId must NOT reload.
      await act(async () => {
        dispatchTrustedHost({
          type: 'recoveryState',
          state: {
            update: idleUpdate,
            safeMode: false,
            canSafeMode: true,
            canSkipSession: true,
            releasesUrl: 'https://github.com/hotic/acpira/releases',
            action: 'enableSafeMode',
            requestId: firstReq!.requestId,
            ok: true,
          },
        });
      });
      expect(reload).not.toHaveBeenCalled();

      // Request #2 succeeds with a matching requestId and triggers reload exactly once.
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-recovery="safe-mode"]')!.click();
      });
      const secondReq = sent.filter(
        (m): m is Extract<WebviewMsg, { type: 'recovery' }> => m.type === 'recovery' && m.action === 'enableSafeMode',
      ).at(-1);
      expect(secondReq?.requestId).toBeTruthy();
      expect(secondReq?.requestId).not.toBe(firstReq?.requestId);

      await act(async () => {
        dispatchTrustedHost({
          type: 'recoveryState',
          state: {
            update: idleUpdate,
            safeMode: true,
            canSafeMode: true,
            canSkipSession: true,
            releasesUrl: 'https://github.com/hotic/acpira/releases',
            action: 'enableSafeMode',
            requestId: secondReq!.requestId,
            ok: true,
          },
        });
      });
      expect(reload).toHaveBeenCalledTimes(1);

      // Simulate a fresh page reload (module counter resets): the next page's first safe-mode requestId must differ
      // from the previous page's first requestId so late native replies cannot collide across reloads.
      await act(async () => { root.unmount(); });
      vi.resetModules();
      delete window.__acpiraApi;
      const sentReloaded: WebviewMsg[] = [];
      installHostMock(sentReloaded, { host: 'editor', shell: 'desktop', platform: 'win' });
      const { RootBoundary: ReloadedBoundary } = await import('../RootBoundary');
      const reloadedRoot = createRoot(container);
      try {
        await act(async () => {
          reloadedRoot.render(createElement(ReloadedBoundary, {
            initialError: { type: 'pageError', kind: 'render', message: 'boom again' },
          }));
        });
        await act(async () => {
          dispatchTrustedHost({
            type: 'recoveryState',
            state: {
              update: idleUpdate,
              safeMode: false,
              canSafeMode: true,
              canSkipSession: true,
              releasesUrl: 'https://github.com/hotic/acpira/releases',
            },
          });
        });
        await act(async () => {
          container.querySelector<HTMLButtonElement>('[data-recovery="safe-mode"]')!.click();
        });
        const reloadedReq = sentReloaded.find(
          (m): m is Extract<WebviewMsg, { type: 'recovery' }> => m.type === 'recovery' && m.action === 'enableSafeMode',
        );
        expect(reloadedReq?.requestId).toBeTruthy();
        expect(reloadedReq?.requestId).not.toBe(firstReq?.requestId);
      } finally {
        await act(async () => { reloadedRoot.unmount(); });
      }
    } finally {
      await act(async () => { root.unmount(); });
    }
  });

  it('offers official downloads link on platforms without built-in updater (Linux)', async () => {
    const sent: WebviewMsg[] = [];
    installHostMock(sent, { host: 'editor', shell: 'desktop', platform: 'linux' });

    const { RootBoundary } = await import('../RootBoundary');
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);

    try {
      await act(async () => {
        root.render(createElement(RootBoundary, {
          initialError: { type: 'pageError', kind: 'render', message: 'boom' },
        }));
      });
      await act(async () => {
        dispatchTrustedHost({
          type: 'recoveryState',
          state: {
            safeMode: false,
            canSafeMode: true,
            canSkipSession: true,
            releasesUrl: 'https://github.com/hotic/acpira/releases',
          },
        });
      });
      const dlBtn = container.querySelector<HTMLButtonElement>('[data-recovery="open-releases"]');
      expect(dlBtn).not.toBeNull();
      await act(async () => { dlBtn!.click(); });
      expect(sent).toContainEqual({ type: 'recovery', action: 'openReleases', url: 'https://github.com/hotic/acpira/releases' });
    } finally {
      await act(async () => { root.unmount(); });
    }
  });

  it('never exposes desktop chat recovery actions inside the browser panel webview', async () => {
    const sent: WebviewMsg[] = [];
    installHostMock(sent, { host: 'browser', shell: 'desktop', platform: 'mac' });

    const { RootBoundary } = await import('../RootBoundary');
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);

    try {
      await act(async () => {
        root.render(createElement(RootBoundary, {
          initialError: { type: 'pageError', kind: 'render', message: 'browser frame failed' },
        }));
      });
      expect(sent).toEqual([]);
      expect(container.querySelector('[data-recovery="show-log"]')).toBeNull();
      expect(container.querySelector('[data-recovery="open-empty"]')).toBeNull();
      expect(container.querySelector('[data-recovery="update-check"]')).toBeNull();
      expect(container.querySelector('[data-recovery="reload"]')).not.toBeNull();
    } finally {
      await act(async () => { root.unmount(); });
    }
  });
});
