// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ScmAsk, ScmReply, ScmStatus } from '@acpira/shared/protocol';
import { t } from '../i18n';
import { project } from '../panel/api';
import { ScmTab } from '../panel/Scm';
import { graphOf } from '../panel/scmHistory';
import { DONE_FLASH_MS, repoKeyOf, resetScmStoreForTests, scmStore } from '../panel/scmStore';

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
});

afterEach(() => {
  resetScmStoreForTests();
  document.body.innerHTML = '';
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const makeStatus = (dir: string, ahead: number, dirty = false): ScmStatus => ({
  repo: {
    dir,
    name: 'demo',
    branch: 'main',
    upstream: 'origin/main',
    ahead,
    behind: 0,
    dirty,
  },
  staged: [],
  changes: dirty ? [{ path: 'src/index.ts', mark: 'M' }] : [],
  cut: false,
});

describe('scmStore shared repository state', () => {
  it('keeps in-flight push busy state across remounts/sessions and settles status + done tick without another switch', async () => {
    vi.useFakeTimers();
    const root = '/Users/dev/demo';
    const key = repoKeyOf(root, root);
    let resolvePush!: (reply: ScmReply) => void;

    vi.spyOn(project, 'scm').mockImplementation((_sid: string, ask: ScmAsk) => {
      if (ask.op === 'repos') return Promise.resolve({ repos: [makeStatus(root, 1).repo] });
      if (ask.op === 'status') return Promise.resolve({ status: makeStatus(root, 1) });
      if (ask.op === 'log') return Promise.resolve({ commits: [{ hash: 'a1', short: 'a1', subject: 'init', author: 'dev', time: 1, parents: [], refs: ['main', 'origin/main'] }] });
      if (ask.op === 'push') return new Promise<ScmReply>(resolve => { resolvePush = resolve; });
      return Promise.resolve({});
    });

    // Session 1 mounts and loads initial state (1 commit ahead, ready to push)
    const unbind1 = scmStore.bindProject(root, 'session-1');
    await scmStore.load(root, 'session-1', undefined, { list: true, graph: true });
    await scmStore.loadStatus(root, 'session-1', root);
    expect(scmStore.repo(key).status?.repo.ahead).toBe(1);
    expect(scmStore.repo(key).busyOp).toBeUndefined();

    // Start push in Session 1, then unmount (switching to another project's session)
    const pushing = scmStore.act(root, 'session-1', { op: 'push', repo: root });
    expect(scmStore.repo(key).busyOp).toBe('push');
    unbind1();

    // Switch back to this project (e.g. Session 2 in the same repo) while push is still running
    const onChanged = vi.fn();
    const unbind2 = scmStore.bindProject(root, 'session-2', onChanged);
    // Immediate snapshot on remount keeps the spinning push state instead of flashing clickable sync
    expect(scmStore.repo(key).busyOp).toBe('push');

    // Remount triggers a background load(true) while push is still running
    await scmStore.load(root, 'session-2', root, { list: true, graph: true });
    expect(scmStore.repo(key).busyOp).toBe('push');
    expect(scmStore.repo(key).status?.repo.ahead).toBe(1);

    // Push finishes in the background while viewing Session 2: status, repos list, graph and doneOp all update live
    resolvePush({ status: makeStatus(root, 0) });
    await pushing;
    expect(scmStore.repo(key).busyOp).toBeUndefined();
    expect(scmStore.repo(key).doneOp).toBe('push');
    expect(scmStore.repo(key).status?.repo.ahead).toBe(0);
    expect(scmStore.project(root).repos?.[0]?.ahead).toBe(0);
    expect(onChanged).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(DONE_FLASH_MS);
    expect(scmStore.repo(key).doneOp).toBeUndefined();
    unbind2();
  });

  it('discards stale status and repos reads that started before a push settled', async () => {
    const root = '/Users/dev/race';
    const key = repoKeyOf(root, root);
    let resolveSlowStatus!: (reply: ScmReply) => void;
    let resolveSlowRepos!: (reply: ScmReply) => void;
    let resolvePush!: (reply: ScmReply) => void;

    scmStore.takeStatus(root, makeStatus(root, 1));
    vi.spyOn(project, 'scm').mockImplementation((_sid: string, ask: ScmAsk) => {
      if (ask.op === 'status') return new Promise<ScmReply>(r => { resolveSlowStatus = r; });
      if (ask.op === 'repos') return new Promise<ScmReply>(r => { resolveSlowRepos = r; });
      if (ask.op === 'push') return new Promise<ScmReply>(r => { resolvePush = r; });
      if (ask.op === 'log') return Promise.resolve({ commits: [] });
      return Promise.resolve({});
    });

    const pushing = scmStore.act(root, 's1', { op: 'push', repo: root });
    const loading = scmStore.load(root, 's2', root, { list: true, graph: false });

    // Push settles first with ahead = 0
    resolvePush({ status: makeStatus(root, 0) });
    await pushing;
    expect(scmStore.repo(key).status?.repo.ahead).toBe(0);

    // Earlier in-flight status and repos scans arrive late with pre-push ahead = 1
    resolveSlowStatus({ status: makeStatus(root, 1) });
    resolveSlowRepos({ repos: [makeStatus(root, 1).repo] });
    await loading;

    // Neither stale read can roll the repository back to ahead = 1
    expect(scmStore.repo(key).status?.repo.ahead).toBe(0);
    expect(scmStore.project(root).repos?.[0]?.ahead).toBe(0);
  });

  it('chains commit -> push without dropping busy state and syncs sibling project roots sharing the same repository', async () => {
    const monorepoRoot = '/Users/dev/workspace';
    const packageRoot = '/Users/dev/workspace/app';
    const repoDir = '/Users/dev/workspace/app';
    const key = repoKeyOf(packageRoot, repoDir);

    let resolveCommit!: (reply: ScmReply) => void;
    let resolvePush!: (reply: ScmReply) => void;

    vi.spyOn(project, 'scm').mockImplementation((_sid: string, ask: ScmAsk) => {
      if (ask.op === 'repos') return Promise.resolve({ repos: [makeStatus(repoDir, 0, true).repo] });
      if (ask.op === 'commit') return new Promise<ScmReply>(r => { resolveCommit = r; });
      if (ask.op === 'push') return new Promise<ScmReply>(r => { resolvePush = r; });
      if (ask.op === 'log') return Promise.resolve({ commits: [{ hash: 'c2', short: 'c2', subject: 'feat: sync', author: 'dev', time: 2, parents: [], refs: ['main', 'origin/main'] }] });
      return Promise.resolve({});
    });

    await scmStore.load(monorepoRoot, 's-mono', repoDir, { list: true });
    await scmStore.load(packageRoot, 's-pkg', repoDir, { list: true });
    scmStore.takeStatus(packageRoot, makeStatus(repoDir, 0, true));
    scmStore.setDraft(key, 'feat: sync');

    const observedBusy: (string | undefined)[] = [];
    const running = scmStore.commit(packageRoot, 's-pkg', repoDir, 'push');
    expect(scmStore.repo(key).busyOp).toBe('commit');

    // Commit finishes: draft clears immediately, status updates across both roots, and busyOp transitions straight to push
    resolveCommit({ status: makeStatus(repoDir, 1, false) });
    await Promise.resolve();
    await Promise.resolve();
    observedBusy.push(scmStore.repo(key).busyOp);
    expect(scmStore.repo(key).draft).toBe('');
    expect(scmStore.repo(key).busyOp).toBe('push');
    expect(scmStore.project(monorepoRoot).repos?.[0]?.ahead).toBe(1);
    expect(scmStore.project(packageRoot).repos?.[0]?.ahead).toBe(1);

    resolvePush({ status: makeStatus(repoDir, 0, false) });
    await running;
    expect(observedBusy).not.toContain(undefined);
    expect(scmStore.repo(key).busyOp).toBeUndefined();
    expect(scmStore.project(monorepoRoot).repos?.[0]?.ahead).toBe(0);
    expect(scmStore.project(packageRoot).repos?.[0]?.ahead).toBe(0);
    expect(graphOf(packageRoot, repoDir).page?.commits?.[0]?.hash).toBe('c2');
  });

  it('keeps AI commit message generation alive across remounts and delivers the draft when ready', async () => {
    const root = 'ssh://prod-box/srv/app';
    const repoDir = '/srv/app';
    const key = repoKeyOf(root, repoDir);
    expect(key).toBe('ssh://prod-box/srv/app');

    let resolveMsg!: (reply: ScmReply) => void;
    vi.spyOn(project, 'scm').mockImplementation(() => new Promise<ScmReply>(r => { resolveMsg = r; }));

    const gen = scmStore.generateMessage(root, 's1', repoDir);
    expect(scmStore.repo(key).generating).toBe(true);

    resolveMsg({ message: 'fix(scm): keep busy state across session switches' });
    await gen;
    expect(scmStore.repo(key).generating).toBe(false);
    expect(scmStore.repo(key).draft).toBe('fix(scm): keep busy state across session switches');
    expect(scmStore.repo(key).generatedSeq).toBe(1);
  });

  it('synchronizes busy, settled and abort transitions with sibling windows over BroadcastChannel', async () => {
    if (typeof BroadcastChannel === 'undefined') return;
    const root = '/Users/dev/shared-win';
    const key = repoKeyOf(root, root);
    scmStore.takeStatus(root, makeStatus(root, 1));

    const peer = new BroadcastChannel('acpira:scm');
    const deliver = () => new Promise(resolve => setTimeout(resolve, 15));
    try {
      peer.postMessage({ type: 'busy', sender: 'peer-win', runId: 'peer-win:1', repoKey: key, busyOp: 'sync', ts: Date.now() });
      await deliver();
      expect(scmStore.repo(key).busyOp).toBe('sync');

      peer.postMessage({
        type: 'settled',
        sender: 'peer-win',
        runId: 'peer-win:1',
        repoKey: key,
        status: makeStatus(root, 0),
        doneOp: 'sync',
      });
      await deliver();
      expect(scmStore.repo(key).busyOp).toBeUndefined();
      expect(scmStore.repo(key).doneOp).toBe('sync');
      expect(scmStore.repo(key).status?.repo.ahead).toBe(0);

      // If a peer window closes mid-operation, abort releases its busy lock immediately
      peer.postMessage({ type: 'busy', sender: 'peer-win-2', runId: 'peer-win-2:1', repoKey: key, busyOp: 'push', ts: Date.now() });
      await deliver();
      expect(scmStore.repo(key).busyOp).toBe('push');
      peer.postMessage({ type: 'abort', sender: 'peer-win-2' });
      await deliver();
      expect(scmStore.repo(key).busyOp).toBeUndefined();
    } finally {
      peer.close();
    }
  });

  it('renders ScmTab with continuous sync spinner across project unmount/remount and updates live on push completion', async () => {
    const rootA = '/Users/dev/project-a';
    const rootB = '/Users/dev/project-b';
    let resolvePull!: (reply: ScmReply) => void;
    let resolvePush!: (reply: ScmReply) => void;

    vi.spyOn(project, 'changes').mockResolvedValue([]);
    vi.spyOn(project, 'scm').mockImplementation((_sid: string, ask: ScmAsk) => {
      const dir = 'repo' in ask ? ask.repo : rootA;
      if (ask.op === 'repos') return Promise.resolve({ repos: [makeStatus(dir, dir === rootA ? 1 : 0).repo] });
      if (ask.op === 'status') return Promise.resolve({ status: makeStatus(dir, dir === rootA ? 1 : 0) });
      if (ask.op === 'log') return Promise.resolve({ commits: [] });
      if (ask.op === 'pull') return new Promise<ScmReply>(r => { resolvePull = r; });
      if (ask.op === 'push') return new Promise<ScmReply>(r => { resolvePush = r; });
      return Promise.resolve({});
    });

    const host = document.createElement('div');
    document.body.appendChild(host);
    const reactRoot = createRoot(host);

    const mountFor = async (sessionId: string, root: string) => {
      await act(async () => {
        reactRoot.render(createElement(ScmTab, { key: root, sessionId, root, shown: true, running: false, onOpen: () => {} }));
      });
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
    };

    try {
      await mountFor('session-a1', rootA);
      const syncLabel = t('scm.sync');
      const findPrimarySync = () =>
        [...host.querySelectorAll('button')].find(b => b.textContent?.includes(syncLabel) && b.textContent?.includes('1↑'));

      const initialBtn = findPrimarySync();
      expect(initialBtn).toBeDefined();
      expect(initialBtn?.disabled).toBe(false);
      expect(initialBtn?.querySelector('.live-spin')).toBeNull();

      // Click primary Sync button in Project A
      await act(async () => {
        initialBtn!.click();
      });
      expect(findPrimarySync()?.disabled).toBe(true);
      expect(findPrimarySync()?.querySelector('.live-spin')).not.toBeNull();

      // Switch to Project B (unmounting Project A's ScmTab), then back to Project A (another session) while sync is still running
      await mountFor('session-b1', rootB);
      await mountFor('session-a2', rootA);

      const remountedBtn = findPrimarySync();
      expect(remountedBtn).toBeDefined();
      expect(remountedBtn?.disabled).toBe(true);
      expect(remountedBtn?.querySelector('.live-spin')).not.toBeNull();

      // Settle pull + push in the background while viewing Project A: UI updates immediately without switching away again
      await act(async () => {
        resolvePull({ status: makeStatus(rootA, 1) });
        await Promise.resolve();
      });
      await act(async () => {
        resolvePush({ status: makeStatus(rootA, 0) });
        await Promise.resolve();
      });

      expect(findPrimarySync()).toBeUndefined();
      const commitBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.trim() === t('scm.commit'));
      expect(commitBtn).toBeDefined();
      expect(commitBtn?.disabled).toBe(true);
    } finally {
      await act(async () => { reactRoot.unmount(); });
    }
  });
});
