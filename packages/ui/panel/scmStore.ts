import { useSyncExternalStore } from 'react';
import type { ScmAsk, ScmChange, ScmRepo, ScmStatus } from '@acpira/shared/protocol';
import { formatRemoteFolder, parseRemoteFolder } from '@acpira/shared/remote';
import { pushShellToast } from '../desktop';
import { t } from '../i18n';
import { nameOf } from './files';
import { project, sameRead } from './api';
import { fetchForRefresh, graphOf, isDirtyTreeError, isDivergedError, isRepoDiverged, readGraph } from './scmHistory';
import type { DirtyTreeBlocked } from './ScmDialogs';

// Shared per-repository and per-project SCM state across panel remounts, session switches (including sibling sessions
// in different subfolders of the same repository), layout flips, and sibling desktop windows on the same origin.

export type BusyOp = ScmAsk['op'] | 'sync';
export type DoneOp = 'pull' | 'push' | 'sync' | 'fetch' | 'checkout';

// Minimum spin duration for manual refresh so fast local git status still gives clear feedback
export const REFRESH_MIN_MS = 500;
// Leave a full second to read the tick after its entrance. The return fade follows this hold.
export const DONE_FLASH_MS = 1250;
// Slightly above api.ts's 320s scmRequests timeout so a peer window closed without pagehide never locks a repo forever
const REMOTE_BUSY_TTL_MS = 330_000;

// Canonical repository key across local paths and SSH hosts (`ssh://<alias>/<repoDir>`)
export function repoKeyOf(root: string, repoDir: string): string {
  const host = parseRemoteFolder(root);
  return host ? (formatRemoteFolder(host.alias, repoDir) ?? `${host.alias}\0${repoDir}`) : repoDir;
}

export interface ScmRepoState {
  status?: ScmStatus;
  draft: string;
  busyOp?: BusyOp;
  doneOp?: DoneOp;
  generating: boolean;
  generatedSeq: number;
  commitFiles: ReadonlyMap<string, ScmChange[]>;
  loadingCommits: ReadonlySet<string>;
  diverged?: ScmRepo;
  dirtyTree?: DirtyTreeBlocked;
  writeEpoch: number;
  logRev: number;
}

export interface ScmProjectState {
  picked?: string;
  repos?: ScmRepo[];
  reposError?: string;
  refreshing: boolean;
  sessionId?: string;
}

interface BusyOwner {
  sender: string;
  runId: string;
  ts: number;
}

interface RepoEntry {
  state: ScmRepoState;
  busyOwner?: BusyOwner;
  genOwner?: BusyOwner;
  doneTimer?: ReturnType<typeof setTimeout>;
}

interface ProjectEntry {
  state: ScmProjectState;
  scanReq: number;
  refreshReq: number;
  refreshTimer?: ReturnType<typeof setTimeout>;
  watchers: Set<() => void>;
}

type ScmSyncMsg =
  | { type: 'busy'; sender: string; runId: string; repoKey: string; busyOp: BusyOp; ts: number }
  | { type: 'gen-start'; sender: string; runId: string; repoKey: string; ts: number }
  | { type: 'gen-end'; sender: string; runId: string; repoKey: string; draft?: string }
  | { type: 'draft'; sender: string; repoKey: string; draft: string }
  | { type: 'settled'; sender: string; runId: string; repoKey: string; status?: ScmStatus; doneOp?: DoneOp; logChanged?: boolean; keepBusy?: boolean }
  | { type: 'query'; sender: string }
  | { type: 'abort'; sender: string };

const EMPTY_FILES: ReadonlyMap<string, ScmChange[]> = new Map();
const EMPTY_LOADING: ReadonlySet<string> = new Set();

const DEFAULT_REPO: ScmRepoState = Object.freeze({
  draft: '',
  generating: false,
  generatedSeq: 0,
  commitFiles: EMPTY_FILES,
  loadingCommits: EMPTY_LOADING,
  writeEpoch: 0,
  logRev: 0,
});

const DEFAULT_PROJECT: ScmProjectState = Object.freeze({
  refreshing: false,
});

const SELF_ID = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
let nextRun = 0;
const makeRunId = () => `${SELF_ID}:${++nextRun}`;

const repos = new Map<string, RepoEntry>();
const projects = new Map<string, ProjectEntry>();
const listeners = new Set<() => void>();
let rev = 0;

function bump() {
  rev++;
  for (const l of listeners) l();
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => { listeners.delete(l); };
};

export function useScmVersion(): number {
  return useSyncExternalStore(subscribe, () => rev);
}

function repoEntry(key: string): RepoEntry {
  let e = repos.get(key);
  if (!e) repos.set(key, e = { state: { ...DEFAULT_REPO } });
  return e;
}

function projectEntry(root: string): ProjectEntry {
  let e = projects.get(root);
  if (!e) projects.set(root, e = { state: { ...DEFAULT_PROJECT }, scanReq: 0, refreshReq: 0, watchers: new Set() });
  return e;
}

function patchRepo(key: string, patch: Partial<ScmRepoState>): boolean {
  const e = repoEntry(key);
  const prev = e.state;
  let changed = false;
  for (const k of Object.keys(patch) as (keyof ScmRepoState)[]) {
    if (!Object.is(prev[k], patch[k])) {
      changed = true;
      break;
    }
  }
  if (!changed) return false;
  e.state = { ...prev, ...patch };
  return true;
}

function patchProject(root: string, patch: Partial<ScmProjectState>): boolean {
  const e = projectEntry(root);
  const prev = e.state;
  let changed = false;
  for (const k of Object.keys(patch) as (keyof ScmProjectState)[]) {
    if (!Object.is(prev[k], patch[k])) {
      changed = true;
      break;
    }
  }
  if (!changed) return false;
  e.state = { ...prev, ...patch };
  return true;
}

function clearDoneTimer(e: RepoEntry) {
  if (e.doneTimer !== undefined) {
    clearTimeout(e.doneTimer);
    e.doneTimer = undefined;
  }
}

function flashDone(key: string, op: DoneOp) {
  const e = repoEntry(key);
  clearDoneTimer(e);
  e.state = { ...e.state, doneOp: op };
  e.doneTimer = setTimeout(() => {
    e.doneTimer = undefined;
    if (patchRepo(key, { doneOp: undefined })) bump();
  }, DONE_FLASH_MS);
}

// Expire stale peer busy locks in case a sibling window crashed without firing pagehide
function expireStaleRemote(key: string) {
  const e = repos.get(key);
  if (!e) return;
  const now = Date.now();
  let changed = false;
  if (e.busyOwner && e.busyOwner.sender !== SELF_ID && now - e.busyOwner.ts > REMOTE_BUSY_TTL_MS) {
    e.busyOwner = undefined;
    changed = patchRepo(key, { busyOp: undefined }) || changed;
  }
  if (e.genOwner && e.genOwner.sender !== SELF_ID && now - e.genOwner.ts > REMOTE_BUSY_TTL_MS) {
    e.genOwner = undefined;
    changed = patchRepo(key, { generating: false }) || changed;
  }
  if (changed) bump();
}

// Apply a fresh repository status across the repo store and every project list referencing that repository
function applyStatusByKey(key: string, next: ScmStatus, fromWrite: boolean): boolean {
  const e = repoEntry(key);
  const prevStatus = e.state.status;
  const status = sameRead(prevStatus, next) ? prevStatus! : next;
  const writeEpoch = fromWrite ? e.state.writeEpoch + 1 : e.state.writeEpoch;
  let changed = patchRepo(key, { status, writeEpoch });
  for (const [projRoot, pe] of projects) {
    const list = pe.state.repos;
    if (!list?.some(r => repoKeyOf(projRoot, r.dir) === key)) continue;
    const merged = list.map(r => (
      repoKeyOf(projRoot, r.dir) === key
        ? { ...r, ...next.repo, dir: r.dir, name: r.name, worktree: r.worktree, parent: r.parent }
        : r
    ));
    if (!sameRead(list, merged)) {
      changed = patchProject(projRoot, { repos: merged }) || changed;
    }
  }
  return changed;
}

function notifyProjectWatchers(key: string, fallbackRoot?: string) {
  const notified = new Set<() => void>();
  for (const [projRoot, pe] of projects) {
    if (projRoot === fallbackRoot || pe.state.repos?.some(r => repoKeyOf(projRoot, r.dir) === key)) {
      for (const fn of pe.watchers) notified.add(fn);
    }
  }
  for (const fn of notified) fn();
}

function findRepo(root: string, repoDir: string): ScmRepo | undefined {
  const list = projects.get(root)?.state.repos;
  const found = list?.find(r => r.dir === repoDir);
  const status = repos.get(repoKeyOf(root, repoDir))?.state.status;
  if (found && status) return { ...found, ...status.repo, dir: found.dir, name: found.name, worktree: found.worktree, parent: found.parent };
  return found ?? status?.repo;
}

// Refresh every cached graph page matching `key` where we know a session id, and bump logRev so mounted views redraw
async function refreshGraphsForKey(key: string, primary?: { root: string; sessionId: string; repoDir: string }) {
  const targets = new Map<string, { root: string; sessionId: string; repoDir: string }>();
  if (primary) targets.set(`${primary.root}\0${primary.repoDir}`, primary);
  for (const [projRoot, pe] of projects) {
    const sid = pe.state.sessionId;
    if (!sid) continue;
    const match = pe.state.repos?.find(r => repoKeyOf(projRoot, r.dir) === key);
    if (match) targets.set(`${projRoot}\0${match.dir}`, { root: projRoot, sessionId: sid, repoDir: match.dir });
  }
  if (patchRepo(key, { logRev: repoEntry(key).state.logRev + 1 })) bump();
  if (!targets.size) return;
  await Promise.all([...targets.values()].map(t => readGraph(graphOf(t.root, t.repoDir), t.sessionId, t.repoDir, true)));
  if (patchRepo(key, { logRev: repoEntry(key).state.logRev + 1 })) bump();
}

// Cross-window synchronization over BroadcastChannel for same-origin desktop WebviewWindows
let channel: BroadcastChannel | null | undefined;
let unloadBound = false;

function broadcast(msg: ScmSyncMsg) {
  const ch = ensureChannel();
  if (!ch) return;
  try { ch.postMessage(msg); } catch { /* channel closed or structured clone rejected */ }
}

function onSyncMessage(msg: ScmSyncMsg) {
  if (!msg || typeof msg !== 'object' || msg.sender === SELF_ID) return;
  switch (msg.type) {
    case 'query': {
      for (const [repoKey, e] of repos) {
        if (e.busyOwner?.sender === SELF_ID && e.state.busyOp) {
          broadcast({ type: 'busy', sender: SELF_ID, runId: e.busyOwner.runId, repoKey, busyOp: e.state.busyOp, ts: e.busyOwner.ts });
        }
        if (e.genOwner?.sender === SELF_ID && e.state.generating) {
          broadcast({ type: 'gen-start', sender: SELF_ID, runId: e.genOwner.runId, repoKey, ts: e.genOwner.ts });
        }
      }
      return;
    }
    case 'busy': {
      const e = repoEntry(msg.repoKey);
      // Local in-flight ownership takes precedence over an older remote echo
      if (e.busyOwner?.sender === SELF_ID && e.state.busyOp) return;
      clearDoneTimer(e);
      e.busyOwner = { sender: msg.sender, runId: msg.runId, ts: msg.ts };
      if (patchRepo(msg.repoKey, { busyOp: msg.busyOp, doneOp: undefined })) bump();
      return;
    }
    case 'gen-start': {
      const e = repoEntry(msg.repoKey);
      if (e.genOwner?.sender === SELF_ID && e.state.generating) return;
      e.genOwner = { sender: msg.sender, runId: msg.runId, ts: msg.ts };
      if (patchRepo(msg.repoKey, { generating: true })) bump();
      return;
    }
    case 'gen-end': {
      const e = repoEntry(msg.repoKey);
      if (e.genOwner && e.genOwner.runId !== msg.runId && e.genOwner.sender === SELF_ID) return;
      e.genOwner = undefined;
      const patch: Partial<ScmRepoState> = { generating: false };
      if (msg.draft !== undefined) patch.draft = msg.draft;
      if (patchRepo(msg.repoKey, patch)) bump();
      return;
    }
    case 'draft': {
      if (patchRepo(msg.repoKey, { draft: msg.draft })) bump();
      return;
    }
    case 'settled': {
      const e = repoEntry(msg.repoKey);
      let changed = false;
      if (!msg.keepBusy && (!e.busyOwner || e.busyOwner.runId === msg.runId || e.busyOwner.sender === msg.sender)) {
        e.busyOwner = undefined;
        changed = patchRepo(msg.repoKey, { busyOp: undefined }) || changed;
      }
      if (msg.status) changed = applyStatusByKey(msg.repoKey, msg.status, true) || changed;
      if (msg.doneOp) {
        flashDone(msg.repoKey, msg.doneOp);
        changed = true;
      }
      if (changed) bump();
      if (msg.logChanged) void refreshGraphsForKey(msg.repoKey);
      notifyProjectWatchers(msg.repoKey);
      return;
    }
    case 'abort': {
      let changed = false;
      for (const [repoKey, e] of repos) {
        if (e.busyOwner?.sender === msg.sender) {
          e.busyOwner = undefined;
          changed = patchRepo(repoKey, { busyOp: undefined }) || changed;
        }
        if (e.genOwner?.sender === msg.sender) {
          e.genOwner = undefined;
          changed = patchRepo(repoKey, { generating: false }) || changed;
        }
      }
      if (changed) bump();
      return;
    }
  }
}

function ensureChannel(): BroadcastChannel | null {
  if (channel !== undefined) return channel;
  if (typeof BroadcastChannel === 'undefined') {
    channel = null;
    return null;
  }
  try {
    const ch = new BroadcastChannel('acpira:scm');
    ch.addEventListener('message', (ev: MessageEvent<ScmSyncMsg>) => onSyncMessage(ev.data));
    channel = ch;
    if (!unloadBound && typeof window !== 'undefined') {
      unloadBound = true;
      window.addEventListener('pagehide', () => {
        try { ch.postMessage({ type: 'abort', sender: SELF_ID } satisfies ScmSyncMsg); } catch { /* closing */ }
      });
    }
    // Ask any already-open sibling windows for their active in-flight operations
    ch.postMessage({ type: 'query', sender: SELF_ID } satisfies ScmSyncMsg);
    return ch;
  } catch {
    channel = null;
    return null;
  }
}

async function runStepSequence(
  root: string,
  fallbackSessionId: string,
  ask: ScmAsk,
  then?: ScmAsk,
  keepBusyAfter = false,
): Promise<boolean> {
  ensureChannel();
  const op: BusyOp = then ? 'sync' : ask.op;
  const repoDir = 'repo' in ask ? ask.repo : undefined;
  if (!repoDir) return false;
  const key = repoKeyOf(root, repoDir);
  const e = repoEntry(key);
  const runId = makeRunId();
  const ts = Date.now();
  // A second action supersedes the previous confirmation, including when the new action fails
  clearDoneTimer(e);
  e.busyOwner = { sender: SELF_ID, runId, ts };
  if (patchRepo(key, { busyOp: op, doneOp: undefined })) bump();
  broadcast({ type: 'busy', sender: SELF_ID, runId, repoKey: key, busyOp: op, ts });

  let ok = false;
  let lastStatus: ScmStatus | undefined;
  let doneOp: DoneOp | undefined;
  const logChanged = op === 'commit' || op === 'pull' || op === 'push' || op === 'sync' || op === 'fetch' || op === 'checkout';

  try {
    for (const one of then ? [ask, then] : [ask]) {
      const sid = projectEntry(root).state.sessionId ?? fallbackSessionId;
      const r = await project.scm(sid, one);
      if (r.error) {
        patchRepo(key, { writeEpoch: repoEntry(key).state.writeEpoch + 1 });
        if ((one.op === 'pull' || one.op === 'push') && isDivergedError(r.error)) {
          const match = findRepo(root, repoDir);
          if (match && patchRepo(key, { diverged: match })) bump();
          void project.scm(sid, { op: 'fetch', repo: repoDir }).then(fr => {
            if (fr.status) {
              let changed = applyStatusByKey(key, fr.status, true);
              const curDiv = repoEntry(key).state.diverged;
              if (curDiv) changed = patchRepo(key, { diverged: { ...curDiv, ...fr.status.repo } }) || changed;
              if (changed) bump();
            }
            void scmStore.load(root, projectEntry(root).state.sessionId ?? sid, repoDir, { list: true, graph: false });
          });
          return false;
        }
        if ((one.op === 'pull' || one.op === 'checkout') && isDirtyTreeError(r.error)) {
          const match = findRepo(root, repoDir);
          if (match) {
            const blocked: DirtyTreeBlocked = { repo: match, op: one.op, ...(one.op === 'checkout' ? { target: one.branch } : {}) };
            if (patchRepo(key, { dirtyTree: blocked })) bump();
            void scmStore.load(root, projectEntry(root).state.sessionId ?? sid, repoDir, { list: true, graph: false });
            return false;
          }
        }
        pushShellToast({ type: 'toast', level: 'error', text: r.error === 'timeout' ? t('scm.timeout') : r.error });
        void scmStore.load(root, projectEntry(root).state.sessionId ?? sid, repoDir, { list: true, graph: false });
        return false;
      }
      if (r.status) {
        lastStatus = r.status;
        if (applyStatusByKey(key, r.status, true)) bump();
      }
    }
    ok = true;
    if (op === 'pull' || op === 'push' || op === 'sync' || op === 'fetch' || op === 'checkout') {
      doneOp = op;
      flashDone(key, op);
      bump();
    }
    if (logChanged) {
      const sid = projectEntry(root).state.sessionId ?? fallbackSessionId;
      void refreshGraphsForKey(key, { root, sessionId: sid, repoDir });
    }
    notifyProjectWatchers(key, root);
    return true;
  } finally {
    const holds = e.busyOwner?.runId === runId;
    // When chaining commit -> push/sync on success, hold busyOp steady across the handoff so no frame flashes idle
    if (holds && !(ok && keepBusyAfter)) {
      e.busyOwner = undefined;
      if (patchRepo(key, { busyOp: undefined })) bump();
    }
    if (!(ok && keepBusyAfter)) {
      broadcast({
        type: 'settled',
        sender: SELF_ID,
        runId,
        repoKey: key,
        status: lastStatus ?? e.state.status,
        ...(ok && doneOp ? { doneOp } : {}),
        ...(ok && logChanged ? { logChanged: true } : {}),
      });
    } else if (lastStatus) {
      // Broadcast intermediate post-commit status before the chained push broadcast replaces busyOp
      broadcast({
        type: 'settled',
        sender: SELF_ID,
        runId,
        repoKey: key,
        status: lastStatus,
        logChanged: true,
        keepBusy: true,
      });
    }
  }
}

export const scmStore = {
  project(root: string): ScmProjectState {
    ensureChannel();
    return projects.get(root)?.state ?? DEFAULT_PROJECT;
  },

  repo(key: string): ScmRepoState {
    ensureChannel();
    expireStaleRemote(key);
    return repos.get(key)?.state ?? DEFAULT_REPO;
  },

  // Bind the currently mounted ScmTab's sessionId and optional working-tree change callback for `root`
  bindProject(root: string, sessionId: string, onChanged?: () => void): () => void {
    ensureChannel();
    const pe = projectEntry(root);
    pe.state = { ...pe.state, sessionId };
    if (onChanged) pe.watchers.add(onChanged);
    return () => {
      if (onChanged) pe.watchers.delete(onChanged);
    };
  },

  pickRepo(root: string, repoDir: string) {
    ensureChannel();
    if (patchProject(root, { picked: repoDir })) bump();
  },

  setDraft(key: string, draft: string, syncPeers = false) {
    ensureChannel();
    if (patchRepo(key, { draft })) bump();
    if (syncPeers) broadcast({ type: 'draft', sender: SELF_ID, repoKey: key, draft });
  },

  showDiverged(key: string, repo: ScmRepo) {
    if (patchRepo(key, { diverged: repo })) bump();
  },

  clearDiverged(key: string) {
    if (patchRepo(key, { diverged: undefined })) bump();
  },

  clearDirtyTree(key: string) {
    if (patchRepo(key, { dirtyTree: undefined })) bump();
  },

  takeStatus(root: string, next: ScmStatus, fromWrite = false) {
    ensureChannel();
    if (applyStatusByKey(repoKeyOf(root, next.repo.dir), next, fromWrite)) bump();
  },

  async loadStatus(root: string, sessionId: string, repoDir: string): Promise<void> {
    const key = repoKeyOf(root, repoDir);
    const epoch = repoEntry(key).state.writeEpoch;
    const r = await project.scm(sessionId, { op: 'status', repo: repoDir });
    // Discard a read that started before a mutation settled so an older snapshot never overwrites post-push state
    if (!r.status || repoEntry(key).state.writeEpoch !== epoch) return;
    if (applyStatusByKey(key, r.status, false)) bump();
  },

  async loadLog(root: string, sessionId: string, repoDir: string, afterWrite = false): Promise<void> {
    const key = repoKeyOf(root, repoDir);
    const log = graphOf(root, repoDir);
    const prev = log.page;
    await readGraph(log, sessionId, repoDir, afterWrite);
    if (log.page !== prev && patchRepo(key, { logRev: repoEntry(key).state.logRev + 1 })) bump();
  },

  async load(
    root: string,
    sessionId: string,
    curDir: string | undefined,
    opts: { list?: boolean; graph?: boolean },
  ): Promise<void> {
    const pe = projectEntry(root);
    if (!pe.state.sessionId) pe.state = { ...pe.state, sessionId };
    const shouldScan = opts.list || !curDir;
    const scan = shouldScan ? ++pe.scanReq : undefined;
    const epochs = new Map<string, number>();
    if (scan !== undefined) {
      for (const [k, re] of repos) epochs.set(k, re.state.writeEpoch);
    }
    const discover = scan !== undefined && project.scm(sessionId, { op: 'repos' }).then(r => {
      if (scan !== pe.scanReq) return;
      if (!r.repos) {
        if (patchProject(root, { reposError: r.error ?? 'timeout' })) bump();
        return;
      }
      // Preserve fresher per-repo status fields when a write settled while repo discovery was scanning
      const merged = r.repos.map(item => {
        const key = repoKeyOf(root, item.dir);
        const re = repos.get(key);
        const startEpoch = epochs.get(key) ?? 0;
        if (re?.state.status && re.state.writeEpoch > startEpoch) {
          return { ...item, ...re.state.status.repo, dir: item.dir, name: item.name, worktree: item.worktree, parent: item.parent };
        }
        return item;
      });
      const prev = pe.state.repos;
      const nextRepos = sameRead(prev, merged) ? prev! : merged;
      if (patchProject(root, { repos: nextRepos, reposError: undefined })) bump();
    });
    await Promise.all([
      discover,
      curDir && scmStore.loadStatus(root, sessionId, curDir),
      curDir && opts.graph && scmStore.loadLog(root, sessionId, curDir),
    ]);
  },

  refresh(root: string, sessionId: string, curDir: string | undefined, graphOpen: boolean) {
    const pe = projectEntry(root);
    const req = ++pe.refreshReq;
    if (patchProject(root, { refreshing: true })) bump();
    if (pe.refreshTimer !== undefined) clearTimeout(pe.refreshTimer);
    const minSpin = new Promise<void>(resolve => { pe.refreshTimer = setTimeout(resolve, REFRESH_MIN_MS); });
    const loaded = scmStore.load(root, sessionId, curDir, { list: true, graph: graphOpen });
    for (const fn of pe.watchers) fn();
    const key = curDir ? repoKeyOf(root, curDir) : undefined;
    const inFlight = key ? !!scmStore.repo(key).busyOp : false;
    const hasUpstream = !!curDir && !!pe.state.repos?.find(r => r.dir === curDir)?.upstream;
    const fetched = curDir && key && !inFlight && hasUpstream
      ? fetchForRefresh(sessionId, curDir, loaded, fr => {
          if (fr.error) {
            pushShellToast({ type: 'toast', level: 'error', text: fr.error === 'timeout' ? t('scm.timeout') : fr.error });
          } else if (fr.status) {
            if (applyStatusByKey(key, fr.status, true)) bump();
            const sid = pe.state.sessionId ?? sessionId;
            void refreshGraphsForKey(key, { root, sessionId: sid, repoDir: curDir });
          }
        })
      : undefined;
    void Promise.all([loaded, fetched, minSpin]).finally(() => {
      if (pe.refreshReq !== req) return;
      pe.refreshTimer = undefined;
      if (patchProject(root, { refreshing: false })) bump();
    });
  },

  act(root: string, sessionId: string, ask: ScmAsk, then?: ScmAsk): Promise<boolean> {
    return runStepSequence(root, sessionId, ask, then, false);
  },

  async commit(root: string, sessionId: string, repoDir: string, mode: 'commit' | 'push' | 'sync' | 'amend'): Promise<void> {
    const key = repoKeyOf(root, repoDir);
    const cur = scmStore.repo(key);
    if (cur.busyOp || cur.generating) return;
    const stagedCount = cur.status?.staged.length ?? 0;
    const ask: ScmAsk = {
      op: 'commit',
      repo: repoDir,
      message: cur.draft.trim(),
      ...(mode === 'amend' ? { amend: true } : stagedCount ? {} : { all: true }),
    };
    const chainNext = mode === 'push' || mode === 'sync';
    if (!(await runStepSequence(root, sessionId, ask, undefined, chainNext))) return;
    scmStore.setDraft(key, '', true);
    if (mode === 'push') {
      await runStepSequence(root, sessionId, { op: 'push', repo: repoDir });
    } else if (mode === 'sync') {
      const latest = findRepo(root, repoDir);
      if (isRepoDiverged(latest)) {
        const e = repoEntry(key);
        e.busyOwner = undefined;
        if (patchRepo(key, { busyOp: undefined, diverged: latest })) bump();
        broadcast({ type: 'settled', sender: SELF_ID, runId: makeRunId(), repoKey: key, status: e.state.status });
      } else {
        await runStepSequence(root, sessionId, { op: 'pull', repo: repoDir }, { op: 'push', repo: repoDir });
      }
    }
  },

  async generateMessage(root: string, sessionId: string, repoDir: string): Promise<void> {
    ensureChannel();
    const key = repoKeyOf(root, repoDir);
    const cur = scmStore.repo(key);
    if (cur.generating || cur.busyOp === 'commit') return;
    const e = repoEntry(key);
    const runId = makeRunId();
    const ts = Date.now();
    e.genOwner = { sender: SELF_ID, runId, ts };
    if (patchRepo(key, { generating: true })) bump();
    broadcast({ type: 'gen-start', sender: SELF_ID, runId, repoKey: key, ts });
    let generatedDraft: string | undefined;
    try {
      const sid = projectEntry(root).state.sessionId ?? sessionId;
      const r = await project.scm(sid, { op: 'commitMessage', repo: repoDir });
      if (r.error) {
        pushShellToast({ type: 'toast', level: 'error', text: r.error === 'timeout' ? t('scm.timeout') : r.error });
        return;
      }
      if (r.message) {
        generatedDraft = r.message;
        if (patchRepo(key, { draft: r.message, generatedSeq: e.state.generatedSeq + 1 })) bump();
      }
    } finally {
      if (e.genOwner?.runId === runId) e.genOwner = undefined;
      if (patchRepo(key, { generating: false })) bump();
      broadcast({ type: 'gen-end', sender: SELF_ID, runId, repoKey: key, ...(generatedDraft !== undefined ? { draft: generatedDraft } : {}) });
    }
  },

  loadCommitFiles(root: string, sessionId: string, repoDir: string, hash: string, onFail?: () => void) {
    const key = repoKeyOf(root, repoDir);
    const cacheKey = `${repoDir}\0${hash}`;
    const cur = scmStore.repo(key);
    if (cur.commitFiles.has(cacheKey) || cur.loadingCommits.has(cacheKey)) return;
    const loadingAdd = new Set(cur.loadingCommits);
    loadingAdd.add(cacheKey);
    if (patchRepo(key, { loadingCommits: loadingAdd })) bump();
    const sid = projectEntry(root).state.sessionId ?? sessionId;
    void project.scm(sid, { op: 'commitFiles', repo: repoDir, hash }).then(r => {
      const now = repoEntry(key).state;
      const loadingNext = new Set(now.loadingCommits);
      loadingNext.delete(cacheKey);
      if (r.error) {
        if (patchRepo(key, { loadingCommits: loadingNext })) bump();
        pushShellToast({ type: 'toast', level: 'error', text: r.error === 'timeout' ? t('scm.timeout') : r.error });
        onFail?.();
        return;
      }
      const files = [...(r.files ?? [])].sort((a, b) => nameOf(a.path).localeCompare(nameOf(b.path)) || a.path.localeCompare(b.path));
      const filesNext = new Map(now.commitFiles);
      filesNext.set(cacheKey, files);
      if (patchRepo(key, { loadingCommits: loadingNext, commitFiles: filesNext })) bump();
    });
  },
};

export function resetScmStoreForTests() {
  for (const e of repos.values()) clearDoneTimer(e);
  for (const pe of projects.values()) {
    if (pe.refreshTimer !== undefined) clearTimeout(pe.refreshTimer);
  }
  repos.clear();
  projects.clear();
  if (channel) {
    try { channel.close(); } catch { /* ignore */ }
  }
  channel = undefined;
  bump();
}
