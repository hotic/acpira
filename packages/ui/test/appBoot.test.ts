// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostMsg, InitState, WebviewMsg } from '@acpira/shared/protocol';
import { DEFAULT_SETTINGS } from '@acpira/shared/settings';
import type { AgentInfo, SessionSummary, SessionView } from '@acpira/shared/transcript';
import { BASE_APPEARANCE } from '../appearance';
import type { PageError } from '../pageErrors';

const AGENT: AgentInfo = { id: 'acpira', name: 'Acpira', available: true };

function makeSession(id: string, title: string, turns: SessionView['turns']): SessionView {
  return {
    id,
    title,
    agent: AGENT.id,
    cwd: '/Users/dev/project',
    status: 'ready',
    running: false,
    rev: 1,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:01Z',
    controls: { modes: [], options: [] },
    commands: [],
    turns,
  };
}

function makeSummary(s: SessionView, sideChatOf?: string): SessionSummary {
  return {
    id: s.id,
    title: s.title,
    agent: s.agent,
    cwd: s.cwd,
    updatedAt: s.updatedAt,
    ...(sideChatOf ? { sideChatOf } : {}),
  };
}

function makeInit(active: SessionView, extra: SessionSummary[] = []): InitState {
  return {
    host: 'editor',
    appearance: { ...BASE_APPEARANCE, motion: 'none' },
    agents: [AGENT],
    accounts: [],
    hidden: {},
    sessions: [makeSummary(active), ...extra],
    active,
    settings: { ...DEFAULT_SETTINGS, locale: 'en', sessionListPosition: 'left' },
    locale: 'en',
    home: '/Users/dev',
    cwd: '/Users/dev/project',
  };
}

function installBrowserShims(sent: WebviewMsg[], boot: Window['__acpira']) {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  window.__acpira = boot;
  let savedState: unknown;
  Object.defineProperty(window, 'acquireVsCodeApi', {
    configurable: true,
    value: () => ({
      postMessage: (m: WebviewMsg) => sent.push(m),
      getState: () => savedState,
      setState: (s: unknown) => { savedState = s; },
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
  if (typeof window.matchMedia !== 'function') {
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      value: (query: string) => ({
        matches: false,
        media: query,
        addEventListener() {},
        removeEventListener() {},
        addListener() {},
        removeListener() {},
        dispatchEvent() { return false; },
      }),
    });
  }
}

async function flushRender() {
  await act(async () => {
    await Promise.resolve();
    await new Promise(r => setTimeout(r, 20));
  });
}

function dispatchHost(msg: HostMsg) {
  window.dispatchEvent(new MessageEvent('message', { data: msg, source: window, origin: window.location.origin }));
}

describe('App boot lifecycle', { timeout: 30_000 }, () => {
  let consoleErrorSpy: ReturnType<typeof vi.spyOn>;
  const activeRoots: ReturnType<typeof createRoot>[] = [];
  const mount = (container: HTMLElement) => {
    const root = createRoot(container);
    activeRoots.push(root);
    return root;
  };

  // Pre-warm Vite's SSR module transform cache for App and the lazy SettingsShell chunk before timed tests start,
  // then reset the module graph so every test still evaluates top-level window.__acpira reads cleanly.
  beforeAll(async () => {
    installBrowserShims([], { host: 'editor', shell: 'desktop', platform: 'mac' });
    await Promise.all([import('../App'), import('../RootBoundary'), import('../settings/SettingsShell')]);
    vi.unstubAllGlobals();
    delete window.__acpira;
    delete window.__acpiraApi;
    vi.resetModules();
  }, 60_000);

  beforeEach(() => {
    consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
  });

  afterEach(async () => {
    for (const root of activeRoots.splice(0)) {
      await act(async () => { root.unmount(); });
    }
    consoleErrorSpy.mockRestore();
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
    delete window.__acpira;
    delete window.__acpiraApi;
    vi.resetModules();
  });

  it('transitions one mounted App instance across pre-init, init, settings, side-chat dock and malformed turns without crashing', async () => {
    const sent: WebviewMsg[] = [];
    installBrowserShims(sent, { host: 'editor', shell: 'desktop', platform: 'mac' });

    const [{ App }, { RootBoundary }] = await Promise.all([import('../App'), import('../RootBoundary')]);
    const container = document.createElement('div');
    document.body.appendChild(container);
    const errors: PageError[] = [];
    const root = mount(container);

    const s1 = makeSession('s-1', 'Alpha Session', [
      { role: 'user', id: 'u-1', text: 'Hello from Alpha' },
      { role: 'agent', blocks: [{ type: 'text', markdown: 'Reply from Alpha' }], stop: 'end_turn' },
    ]);
    const s2 = makeSession('s-2', 'Beta Session', [
      { role: 'user', id: 'u-2', text: 'Hello from Beta' },
      { role: 'agent', blocks: [{ type: 'text', markdown: 'Reply from Beta' }], stop: 'end_turn' },
    ]);
    const side1: SessionView = {
      ...makeSession('side-1', 'Side Note', [
        { role: 'user', id: 'su-1', text: 'Side question' },
        { role: 'agent', blocks: [{ type: 'text', markdown: 'Side answer' }], stop: 'end_turn' },
      ]),
      forkedFrom: { sessionId: 's-2', turnIndex: -1 },
    };

    try {
      // First render before `init`: must stay alive and request initial state.
      await act(async () => {
        root.render(createElement(RootBoundary, { report: e => errors.push(e) }, createElement(App)));
      });
      expect(container.querySelector('[data-root-error]')).toBeNull();
      expect(sent.some(m => m.type === 'ready')).toBe(true);

      // Same App instance receives `init`: catches hook-order regressions such as React #310.
      await act(async () => {
        dispatchHost({ type: 'init', state: makeInit(s1, [makeSummary(s2), makeSummary(side1, 's-2')]) });
      });
      await flushRender();

      expect(errors).toEqual([]);
      expect(container.querySelector('[data-root-error]')).toBeNull();
      expect(container.querySelector('[data-thread]')).not.toBeNull();
      expect(container.querySelector('textarea')).not.toBeNull();
      expect(container.textContent).toContain('Hello from Alpha');

      // Settings view swap actually mounts SettingsShell (lazy chunk) without crashing.
      await act(async () => {
        dispatchHost({ type: 'shellCommand', command: 'settings' });
      });
      await vi.waitFor(() => {
        expect(container.querySelector('[data-settings-rail]')).not.toBeNull();
      }, { timeout: 5000 });
      expect(container.querySelector('[data-root-error]')).toBeNull();

      // Docking a standalone side chat onto s-2 returns to chat, opens the requested side chat, and renders it.
      await act(async () => {
        dispatchHost({ type: 'openSideChat', parentId: 's-2', sessionId: 'side-1' });
        dispatchHost({ type: 'session', session: s2 });
      });
      await flushRender();

      const sideReq = sent.find(
        (m): m is Extract<WebviewMsg, { type: 'sideChat' }> =>
          m.type === 'sideChat' && m.sessionId === 's-2' && m.op.action === 'open' && m.op.id === 'side-1',
      );
      expect(sideReq).toBeDefined();
      await act(async () => {
        dispatchHost({ type: 'sideChat', requestId: sideReq!.requestId, session: side1 });
      });
      await flushRender();

      expect(errors).toEqual([]);
      expect(container.querySelector('[data-root-error]')).toBeNull();
      expect(container.textContent).toContain('Hello from Beta');
      expect(container.querySelector('.st-pane[data-side-id="side-1"]')).not.toBeNull();

      // Malformed history turns (null entry, missing blocks/text, mixed corrupt+open plan entries) must never crash Shell or PlanBar.
      const malformed = makeSession('s-bad', 'Corrupt Session', [
        null as unknown as SessionView['turns'][number],
        { role: 'user' } as unknown as SessionView['turns'][number],
        {
          role: 'agent',
          blocks: [
            { type: 'plan', entries: null },
            { type: 'plan', entries: [null, { title: 'Survive corrupt plan', status: 'in_progress' }] },
          ],
          stop: 'end_turn',
        } as unknown as SessionView['turns'][number],
        { role: 'agent', stop: 'end_turn' } as unknown as SessionView['turns'][number],
      ]);
      await act(async () => {
        dispatchHost({ type: 'session', session: malformed });
      });
      await flushRender();

      expect(container.querySelector('[data-root-error]'), errors.map(e => `${e.message}\n${e.stack ?? ''}`).join('\n---\n')).toBeNull();
      expect(container.querySelector('[data-session-panel]')).not.toBeNull();
      expect(container.textContent).toContain('Survive corrupt plan');

      // A running session whose latest plan has only null entries must also stay alive without crashing PlanCard.
      const malformedRunning: SessionView = {
        ...makeSession('s-bad-running', 'Corrupt Running', [
          { role: 'agent', blocks: [{ type: 'plan', entries: [null] }] } as unknown as SessionView['turns'][number],
        ]),
        running: true,
      };
      await act(async () => {
        dispatchHost({ type: 'session', session: malformedRunning });
      });
      await flushRender();
      expect(container.querySelector('[data-root-error]'), errors.map(e => `${e.message}\n${e.stack ?? ''}`).join('\n---\n')).toBeNull();

      // Switching away from the malformed session recovers cleanly to a healthy session.
      await act(async () => {
        dispatchHost({ type: 'session', session: s1 });
      });
      await flushRender();
      expect(container.querySelector('[data-root-error]')).toBeNull();
      expect(container.querySelector('[data-section-error="thread"]')).toBeNull();
      expect(container.textContent).toContain('Hello from Alpha');
    } finally {
      // Unmounted by afterEach via activeRoots.
    }
  });

  it.each(['editor', 'side'] as const)('gates SSH side chats and returns the absolute reply index in %s', async host => {
    const sent: WebviewMsg[] = [];
    installBrowserShims(sent, { host, shell: 'desktop', platform: 'mac' });
    const { App } = await import('../App');
    const container = document.body.appendChild(document.createElement('div'));
    const root = mount(container);
    const cwd = 'ssh://example-host/repo';
    const remoteAuth = { agent: AGENT, agents: [AGENT], accounts: [], sideChat: true };
    const main = { ...makeSession('ssh-main', 'SSH parent', []), cwd, remoteAuth };
    const child: SessionView = {
      ...makeSession('ssh-child', 'SSH child', [
        { role: 'user', id: 'ask', text: 'Side prompt' },
        { role: 'agent', blocks: [{ type: 'text', markdown: 'Side reply' }], stop: 'end_turn' },
      ]),
      cwd, remoteAuth, forkedFrom: { sessionId: main.id, turnIndex: 1 }, earlier: { turns: 2, blocks: 0 },
    };
    const init = makeInit(child);
    init.sessions = [makeSummary(main), { ...makeSummary(child, main.id), branchOf: main.id }]
      .map(s => ({ ...s, remoteRun: true, remoteSideChat: true }));
    const open = () => dispatchHost({ type: 'openSideChat', parentId: main.id, sessionId: child.id });
    const handoff = () => container.querySelector<HTMLButtonElement>('[data-action="hand-off"]');
    const toggle = () => container.querySelector<HTMLButtonElement>(
      host === 'editor' ? '[data-part="header-float-side"]' : '[data-action="dock"]',
    );
    try {
      await act(async () => { root.render(createElement(App)); });
      await act(async () => { dispatchHost({ type: 'init', state: init }); });
      await flushRender();
      await vi.waitFor(() => expect(toggle()).not.toBeNull(), { timeout: 5000 });
      if (host === 'editor') {
        await act(async () => { toggle()!.click(); });
        expect(sent).toContainEqual(expect.objectContaining({ type: 'selectSession', id: main.id }));
        await act(async () => { dispatchHost({ type: 'session', session: main }); });
        await flushRender();
        const req = sent.find(m => m.type === 'sideChat' && m.op.action === 'open');
        if (req?.type !== 'sideChat') throw new Error('Missing remote subscription');
        expect(req.op).toEqual({ action: 'open', id: child.id });
        await act(async () => { dispatchHost({ type: 'sideChat', requestId: req.requestId, session: { ...child, turns: [] } }); });
        const { turns } = child;
        await act(async () => {
          dispatchHost({ type: 'sideChat', requestId: req.requestId, patch: {
            id: child.id, base: 1, view: { ...child, turns: [], rev: 2 }, keep: 0, turns,
          } });
        });
        await flushRender();
        expect(container.querySelector('.st-pane')?.textContent).toContain('Side reply');
      }
      await act(async () => { handoff()!.click(); });
      if (host === 'side') {
        expect(sent).toContainEqual(expect.objectContaining({
          type: 'handoffSideChat', sessionId: child.id, parentId: main.id,
          attachment: expect.objectContaining({ text: 'Side reply' }),
        }));
      } else {
        expect(handoff()?.dataset.delivery).toBe('sent');
      }
      await act(async () => { handoff()!.dispatchEvent(new MouseEvent('click', { bubbles: true, altKey: true })); });
      const send = sent.find(m => m.type === 'sideChat' && m.op.action === 'handoff');
      expect(send).toMatchObject({
        sessionId: main.id, op: { action: 'handoff', id: child.id, turnIndex: 3, text: 'Side reply' },
      });
      if (send?.type !== 'sideChat') throw new Error('Missing remote handoff');
      await act(async () => { dispatchHost({ type: 'sideChat', requestId: send.requestId }); });
      if (host === 'side') {
        expect(sent).toContainEqual({ type: 'handoffSideChat', sessionId: child.id, parentId: main.id });
        await act(async () => { toggle()!.click(); });
        expect(sent).toContainEqual(expect.objectContaining({ type: 'dockSideChat', sessionId: child.id, parentId: main.id }));
      } else {
        const popout = container.querySelector<HTMLButtonElement>('.st-pane [data-action="popout"]');
        expect(popout).not.toBeNull();
        await act(async () => { popout!.click(); });
        expect(sent).toContainEqual(expect.objectContaining({
          type: 'popoutSideChat', sessionId: child.id, parentId: main.id, token: expect.any(String),
        }));
      }
      // An older peer (or a disconnected one) must not retain actions from the previous snapshot.
      const legacy = { ...remoteAuth, sideChat: undefined };
      await act(async () => { dispatchHost({ type: 'session', session: { ...child, rev: 3, remoteAuth: legacy } }); });
      await flushRender();
      expect(toggle()).toBeNull();
      expect(handoff()).toBeNull();
      if (host === 'editor') {
        await act(async () => { dispatchHost({ type: 'session', session: { ...main, rev: 4, remoteAuth: legacy } }); });
        sent.length = 0;
        await act(async () => { open(); });
        expect(sent.some(m => m.type === 'sideChat')).toBe(false);
      }
    } finally {
      await act(async () => { root.unmount(); });
    }
  });

  it.each(['draft', 'conversation'])('docks a standalone %s back to its direct parent', async kind => {
    const sent: WebviewMsg[] = [];
    installBrowserShims(sent, { host: 'side', shell: 'desktop', platform: 'mac' });

    const [{ App }, { RootBoundary }] = await Promise.all([import('../App'), import('../RootBoundary')]);
    const container = document.createElement('div');
    document.body.appendChild(container);
    const errors: PageError[] = [];
    const root = mount(container);

    const sideSession = makeSession('side-standalone', 'Detached Side Chat', []);
    if (kind === 'conversation') {
      sideSession.forkedFrom = { sessionId: 's-1', turnIndex: 1 };
      sideSession.earlier = { turns: 2, blocks: 0 };
      sideSession.turns = [
        { role: 'user', id: 'su-1', text: 'Side prompt' },
        { role: 'agent', blocks: [{ type: 'text', markdown: 'Side reply' }], stop: 'end_turn' },
      ];
    }
    const init = makeInit(sideSession);
    if (kind === 'draft') init.sessions = [{ ...makeSummary(sideSession, 's-1'), branchOf: 'root' }];

    try {
      await act(async () => {
        root.render(createElement(RootBoundary, { report: e => errors.push(e) }, createElement(App)));
      });
      await act(async () => {
        dispatchHost({ type: 'init', state: init });
      });
      await vi.waitFor(() => {
        expect(container.querySelector('.st-standalone')).not.toBeNull();
      }, { timeout: 5000 });

      expect(errors).toEqual([]);
      expect(container.querySelector('[data-root-error]')).toBeNull();
      expect(container.querySelector('textarea')).not.toBeNull();
      const dock = container.querySelector<HTMLButtonElement>('[data-action="dock"]');
      expect(dock).not.toBeNull();
      await act(async () => { dock!.click(); });
      expect(sent).toContainEqual(expect.objectContaining({ type: 'dockSideChat', sessionId: sideSession.id, parentId: 's-1' }));
    } finally {
      await act(async () => { root.unmount(); });
    }
  });

  it('refreshes a subagent persona CLI catalog once when opening its dialog in Settings', async () => {
    const sent: WebviewMsg[] = [];
    installBrowserShims(sent, { host: 'editor', shell: 'desktop', platform: 'mac' });

    const [{ App }, { RootBoundary }] = await Promise.all([import('../App'), import('../RootBoundary')]);
    const container = document.createElement('div');
    document.body.appendChild(container);
    const errors: PageError[] = [];
    const root = mount(container);

    const s1 = makeSession('s-1', 'Alpha Session', []);
    const devin: AgentInfo = { id: 'devin', name: 'Devin', available: true };
    const init: InitState = {
      ...makeInit(s1),
      agents: [AGENT, devin],
      settings: {
        ...DEFAULT_SETTINGS,
        locale: 'en',
        sessionListPosition: 'left',
        subagents: [{ id: 'opus', name: 'Opus', agent: 'devin', mode: 'bypass', duty: 'peer', when: '', enabled: true }],
      },
    };

    try {
      await act(async () => {
        root.render(createElement(RootBoundary, { report: e => errors.push(e) }, createElement(App)));
      });
      await act(async () => {
        dispatchHost({ type: 'init', state: init });
      });
      await flushRender();

      // Chat view asks only for the cached snapshot (`fresh` omitted), spawning no CLI.
      expect(sent.some(m => m.type === 'controls' && m.agent === 'devin' && !m.fresh)).toBe(true);
      expect(sent.some(m => m.type === 'controls' && m.agent === 'devin' && m.fresh === true)).toBe(false);

      // Engine answers with a stale stored-session snapshot lacking Opus 5.6.
      await act(async () => {
        dispatchHost({
          type: 'controls',
          agent: 'devin',
          controls: [{ id: 'model', name: 'Model', category: 'model', value: 'opus-5-5', options: [{ id: 'opus-5-5', name: 'Claude Opus 5.5' }] }],
        });
      });
      await flushRender();

      // Opening Settings → Orchestration → Opus persona dialog triggers a background `fresh: true` probe once.
      await act(async () => {
        dispatchHost({ type: 'shellCommand', command: 'settings' });
      });
      const subagentsNav = await vi.waitFor(() => {
        const btn = [...container.querySelectorAll<HTMLButtonElement>('[data-settings-rail] button')].find(b => /orchestration/i.test(b.textContent ?? ''));
        expect(btn).toBeDefined();
        return btn!;
      }, { timeout: 5000 });
      await act(async () => { subagentsNav.click(); });
      await flushRender();
      const personaRow = await vi.waitFor(() => {
        const btn = container.querySelector<HTMLElement>('[data-persona-row] button, [data-persona-row] [role="button"]');
        expect(btn).not.toBeNull();
        return btn!;
      }, { timeout: 5000 });
      await act(async () => { personaRow.click(); });
      await flushRender();

      const freshAsks = () => sent.filter(m => m.type === 'controls' && m.agent === 'devin' && m.fresh === true);
      expect(freshAsks()).toHaveLength(1);
      expect(errors).toEqual([]);
    } finally {
      await act(async () => { root.unmount(); });
    }
  });
});
