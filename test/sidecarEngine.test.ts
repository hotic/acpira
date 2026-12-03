import { existsSync, mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { afterEach, describe, expect, it } from 'vitest';
import type { HostMsg } from '@acpira/shared/protocol';
import type { AgentTurn, SessionView } from '@acpira/shared/transcript';
import { applySessionPatch } from '@acpira/shared/sessionPatch';
import { SidecarClient, type SidecarCommand, type SidecarState, type ShellView } from '@acpira/engine-client/SidecarClient';
import { engineEndpoint, type EngineEndpoint } from '@acpira/engine-client/engine';
import { FAKE, SIDECAR, NODE } from './sidecarShell';

// The persistent engine (`acpira serve --socket`) through the VS Code shell's client: a turn outlives the window that started
// it, the next window for the workspace reconnects to it, an idle engine with no window ends on its own, and a session another
// engine has open is mirrored read-only until it is taken over or that engine ends

const dirs: string[] = [];
const clients: SidecarClient[] = [];
const engines = new Set<number>();

const alive = (pid: number) => { try { process.kill(pid, 0); return true; } catch { return false; } };

afterEach(async () => {
  for (const c of clients.splice(0)) await c.dispose();
  // A failed test must not leave an engine (and its agents) behind: SIGTERM runs the engine's normal teardown
  for (const pid of engines) if (alive(pid)) process.kill(pid, 'SIGTERM');
  await expect.poll(() => [...engines].filter(alive), { timeout: 10_000 }).toEqual([]);
  engines.clear();
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

function tmp(prefix: string) {
  const d = mkdtempSync(join(tmpdir(), prefix));
  dirs.push(d);
  return d;
}

// One second of idleness ends the engine, so the tests can watch it go
function command(home: string): SidecarCommand {
  return {
    command: SIDECAR,
    args: ['--home', home, '--idle-grace', '1'],
    env: { ACPIRA_HOME: '', ACPIRA_CATALOG_REFRESH: '0', ACPIRA_LOGIN_PATH: '0' },
    label: 'rust',
  };
}

// A session record is on disk as its file, or (a store created with no record files) as its row in sessions.db
function stored(home: string, id: string): boolean {
  const dir = join(home, 'sessions');
  if (existsSync(join(dir, `${id}.json`))) return true;
  if (!existsSync(join(dir, 'sessions.db'))) return false;
  let db: DatabaseSync | undefined;
  try {
    db = new DatabaseSync(join(dir, 'sessions.db'), { readOnly: true });
    return !!db.prepare("SELECT 1 FROM session WHERE id = ? AND body = 'db'").get(id);
  } catch { return false; } finally { db?.close(); }
}

class View implements ShellView {
  readonly messages: HostMsg[] = [];
  readonly states: SidecarState[] = [];
  private waiters: { pred: (m: HostMsg) => boolean; resolve: (m: HostMsg) => void }[] = [];
  constructor(readonly viewId: string, readonly initial?: string | { mostRecent: true }) {}
  readonly host = 'sidebar' as const;
  onHostMessage(m: HostMsg) {
    this.messages.push(m);
    for (const w of this.waiters.splice(0)) { if (w.pred(m)) w.resolve(m); else this.waiters.push(w); }
  }
  onState(s: SidecarState) { this.states.push(s); }
  // The session as the page would hold it: full pushes only (the client is not a patching page)
  session(pred: (s: SessionView) => boolean, ms = 20_000): Promise<SessionView> {
    const pick = (m: HostMsg) => m.type === 'session' ? m.session : m.type === 'init' ? m.state.active : undefined;
    const have = this.messages.map(pick).find(s => s && pred(s));
    if (have) return Promise.resolve(have);
    return new Promise((resolve, reject) => {
      const seen = () => this.messages.map(pick).filter(Boolean).slice(-3).map(s => `${s!.status}/${s!.running}/${s!.turns.length}/${s!.error ?? ''}`).join(' | ');
      const t = setTimeout(() => reject(new Error(`timed out waiting for the session; last: ${seen()}; types: ${this.messages.slice(-5).map(m => m.type).join(',')}`)), ms);
      this.waiters.push({ pred: m => { const s = pick(m); return !!s && pred(s); }, resolve: m => { clearTimeout(t); resolve(pick(m)!); } });
    });
  }
}

// A page that says `patches` in ready, holding one session the way the webview does: a whole view is taken as it is, a patch
// is applied to the held view, and one that does not fit asks for the whole view again
class PatchingView implements ShellView {
  readonly host = 'sidebar' as const;
  held: SessionView | undefined;
  constructor(readonly viewId: string, readonly initial: string | { mostRecent: true }, private send: (m: { type: 'resync' }) => void) {}
  onHostMessage(m: HostMsg) {
    if (m.type === 'init') this.held = m.state.active;
    else if (m.type === 'session') this.held = m.session;
    else if (m.type === 'sessionPatch') {
      const next = applySessionPatch(this.held, m.patch);
      if (next) this.held = next;
      else this.send({ type: 'resync' });
    }
  }
  onState() {}
}

function client(ep: EngineEndpoint, cwd: string, home: string, logs: string[] = [], agentEnv: Record<string, string> = {}) {
  const c = new SidecarClient({
    commands: () => [command(home)],
    engine: () => ep,
    cwd: () => cwd,
    hello: () => ({
      client: { name: 'engine-test', version: '0', capabilities: ['toast'] },
      env: { hostLanguage: 'en', cwd },
      settings: { defaultAgent: 'fake', agents: { fake: { name: 'Fake', command: NODE, args: [FAKE], env: agentEnv } } },
    }),
    onRequest: () => undefined,
    log: line => {
      logs.push(line);
      const pid = /sidecar ready: pid (\d+)/.exec(line)?.[1];
      if (pid) engines.add(Number(pid));
    },
    backoff: () => 50,
  });
  clients.push(c);
  return c;
}

const lastAgent = (s: SessionView) => s.turns.at(-1) as AgentTurn | undefined;
const textOf = (s: SessionView) => JSON.stringify(lastAgent(s)?.blocks ?? []);
const pidOf = (logs: string[]) => Number(logs.map(l => /sidecar ready: pid (\d+)/.exec(l)?.[1]).find(Boolean));

describe('persistent engine', { timeout: 60_000 }, () => {
  it('keeps a turn running after the window goes, hands it to the next window and ends once idle', async () => {
    const home = tmp('acpira-engine-home-');
    const cwd = tmp('acpira-engine-ws-');
    const ep = engineEndpoint({ binary: SIDECAR, home, cwd });
    const logs: string[] = [];
    const first = client(ep, cwd, home, logs);
    const v = new View('V', { mostRecent: true });
    first.attach(v);
    first.send('V', { type: 'ready' });
    first.start();
    const id = (await v.session(s => s.status === 'ready')).id;
    first.send('V', { type: 'send', sessionId: id, text: 'slow' });
    await v.session(s => s.running && textOf(s).includes(' 3 '));
    const pid = pidOf(logs);
    expect(alive(pid)).toBe(true);

    // The window closes mid-turn: only the connection goes
    await first.dispose();
    await new Promise(r => setTimeout(r, 300));
    expect(alive(pid)).toBe(true);

    // The next window reaches the same engine and finds the turn still running, then sees it finish normally
    const logs2: string[] = [];
    const second = client(ep, cwd, home, logs2);
    const w = new View('W', id);
    second.attach(w);
    second.send('W', { type: 'ready' });
    second.start();
    await w.session(s => s.id === id && s.running);
    expect(pidOf(logs2)).toBe(pid);
    const done = await w.session(s => s.id === id && !s.running && lastAgent(s)?.stop !== undefined);
    expect(lastAgent(done)?.stop).toBe('end_turn');
    expect(textOf(done)).toContain('49 ');

    // No window and no turn: the engine ends after its grace and takes its socket with it
    await second.dispose();
    await expect.poll(() => alive(pid), { timeout: 10_000 }).toBe(false);
    expect(existsSync(ep.socket)).toBe(false);
  });

  it('pushes a session another engine is mid-turn on to the other engine, which stops the turn there', async () => {
    const home = tmp('acpira-engine-home-');
    // Two workspaces on one data dir: two engines, the same session list
    const [cwdA, cwdB] = [tmp('acpira-engine-a-'), tmp('acpira-engine-b-')];
    // A turn of about 7.5 s: long enough for A's debounced save (at most 2 s behind) and B's start to land inside it
    const agentEnv = { FAKE_SLOW_STEP_MS: '150', FAKE_SESSION_DIR: tmp('acpira-engine-native-') };
    const a = client(engineEndpoint({ binary: SIDECAR, home, cwd: cwdA }), cwdA, home, [], agentEnv);
    const va = new View('A', { mostRecent: true });
    a.attach(va);
    a.send('A', { type: 'ready' });
    a.start();
    const id = (await va.session(s => s.status === 'ready')).id;
    a.send('A', { type: 'send', sessionId: id, text: 'slow' });
    await va.session(s => s.running && textOf(s).includes(' 2 '));
    // The record is on disk once A's debounced save ran: what a second engine opens
    await expect.poll(() => stored(home, id), { timeout: 5000 }).toBe(true);

    const b = client(engineEndpoint({ binary: SIDECAR, home, cwd: cwdB }), cwdB, home, [], agentEnv);
    const vb = new View('B', id);
    b.attach(vb);
    b.send('B', { type: 'ready' });
    b.start();
    // Engine A holds the lease and pushes the session over the engines' bus: B shows it live, with nothing to take over
    const pushed = await vb.session(s => s.id === id && s.running && s.status !== 'readonly' && textOf(s).includes(' 20 '));
    expect(pushed.canTakeOver).toBeFalsy();
    // Nor read-only for a moment on the way: init used to carry the record copy, replaced by the push a few ms later
    const readOnly = vb.messages.map(m => m.type === 'session' ? m.session : m.type === 'init' ? m.state.active : undefined)
      .filter(s => s?.id === id && s.status === 'readonly');
    expect(readOnly).toEqual([]);

    // B's stop runs in engine A: the turn ends there, and B shows it ended
    b.send('B', { type: 'stop', sessionId: id });
    const stopped = await va.session(s => s.id === id && !s.running && lastAgent(s)?.stop !== undefined);
    expect(lastAgent(stopped)?.stop).toBe('cancelled');
    await vb.session(s => s.id === id && !s.running && lastAgent(s)?.stop === 'cancelled');
  });

  // The page showed the session live in its own engine (revs from 0 up); once another engine owns it, this engine follows it
  // with revs from -2^40 in a new epoch. Up to 1.10.8 the page's engine took that view for an older one of the session on
  // screen and sent nothing: the page froze, and a prompt or a pick made there ran in the other engine unseen
  it('keeps a patching page following a session it showed live after another engine takes it over', async () => {
    const home = tmp('acpira-engine-home-');
    const [cwdA, cwdB] = [tmp('acpira-engine-a-'), tmp('acpira-engine-b-')];
    const agentEnv = { FAKE_SESSION_DIR: tmp('acpira-engine-native-') };
    const a = client(engineEndpoint({ binary: SIDECAR, home, cwd: cwdA }), cwdA, home, [], agentEnv);
    const pa = new PatchingView('A', { mostRecent: true }, m => a.send('A', m));
    a.attach(pa);
    a.send('A', { type: 'ready', patches: true });
    a.start();
    await expect.poll(() => pa.held?.status, { timeout: 20_000 }).toBe('ready');
    const id = pa.held!.id;
    a.send('A', { type: 'send', sessionId: id, text: 'hi' });
    await expect.poll(() => pa.held && !pa.held.running && lastAgent(pa.held)?.stop, { timeout: 20_000 }).toBe('end_turn');
    expect(pa.held!.rev).toBeGreaterThan(0);
    await expect.poll(() => stored(home, id), { timeout: 5000 }).toBe(true);

    // A shows the session, so B follows A's pushed view and takes it over
    const b = client(engineEndpoint({ binary: SIDECAR, home, cwd: cwdB }), cwdB, home, [], agentEnv);
    const vb = new View('B', id);
    b.attach(vb);
    b.send('B', { type: 'ready' });
    b.start();
    await vb.session(s => s.id === id && (s.rev ?? 0) < 0);
    b.send('B', { type: 'takeOverSession', sessionId: id });
    await vb.session(s => s.id === id && s.status === 'ready' && (s.rev ?? 0) >= 0);

    // A turn in B reaches the page A still shows
    b.send('B', { type: 'send', sessionId: id, text: 'again' });
    await vb.session(s => s.id === id && s.turns.length === 4 && !s.running && lastAgent(s)?.stop === 'end_turn');
    await expect.poll(() => pa.held?.turns.length, { timeout: 20_000 }).toBe(4);
    expect((pa.held!.rev ?? 0) < 0).toBe(true);
  });

  // Blue-green: an engine whose windows are all gone (the extension was upgraded, the next window talks to a new engine) keeps
  // every session it has open until it ends, so the new engine never opens a native session beside the old agent
  it('lets a newer engine take a session only once the old engine, idle and windowless, has ended', async () => {
    const home = tmp('acpira-engine-home-');
    const cwd = tmp('acpira-engine-ws-');
    const agentEnv = { FAKE_SESSION_DIR: tmp('acpira-engine-native-') };
    const oldLogs: string[] = [];
    // Different socket = different binary identity: what an upgrade does
    const old = client({ ...engineEndpoint({ binary: SIDECAR, home, cwd }), socket: engineEndpoint({ binary: SIDECAR, home, cwd: `${cwd}/old` }).socket }, cwd, home, oldLogs, agentEnv);
    const v = new View('V', { mostRecent: true });
    old.attach(v);
    old.send('V', { type: 'ready' });
    old.start();
    const id = (await v.session(s => s.status === 'ready')).id;
    old.send('V', { type: 'send', sessionId: id, text: 'hi' });
    await v.session(s => !s.running && lastAgent(s)?.stop === 'end_turn');
    await expect.poll(() => stored(home, id), { timeout: 5000 }).toBe(true);
    const oldPid = pidOf(oldLogs);
    await old.dispose();

    const fresh = client(engineEndpoint({ binary: SIDECAR, home, cwd }), cwd, home, [], agentEnv);
    const w = new View('W', id);
    fresh.attach(w);
    fresh.send('W', { type: 'ready' });
    fresh.start();
    // Opened here: a live session's revs count from 0 up, every view of another engine's copy (the record read-only, or the
    // view the old engine pushes) from far below
    const opened = await w.session(s => s.id === id && s.status === 'ready' && (s.rev ?? 0) >= 0);
    // The old engine let go only after its one-second grace, once its agent had closed; it may still be waiting on
    // its last native closes and saves when the new one opens, and ends right after
    await expect.poll(() => alive(oldPid), { timeout: 10_000 }).toBe(false);
    // The old engine's copy can reach the page inside init, which no longer waits for the agent, or as a later push
    const shown = w.messages.map(m => m.type === 'session' ? m.session : m.type === 'init' ? m.state.active : undefined);
    expect(shown.some(s => s?.id === id && (s.rev ?? 0) < 0)).toBe(true);
    expect(opened.turns).toHaveLength(2);
  });
});

// A client that records the platform requests it is asked to serve, as a window or as a peer (another engine)
function recorder(ep: EngineEndpoint, cwd: string, home: string, role: 'peer' | undefined, requests: unknown[], settings: Record<string, unknown> = {}) {
  const c = new SidecarClient({
    commands: () => [command(home)],
    engine: () => ep,
    cwd: () => cwd,
    hello: () => ({
      client: { name: role ?? 'window', version: '0', capabilities: ['toast', 'openExternal'], ...(role ? { role } : {}) },
      env: { hostLanguage: 'en', cwd },
      settings: { defaultAgent: 'fake', agents: { fake: { name: 'Fake', command: NODE, args: [FAKE] } }, ...settings },
    }),
    onRequest: r => { requests.push(r); return undefined; },
    log: line => {
      const pid = /sidecar ready: pid (\d+)/.exec(line)?.[1];
      if (pid) engines.add(Number(pid));
    },
    backoff: () => 50,
  });
  clients.push(c);
  return c;
}

describe('machine engine', { timeout: 60_000 }, () => {
  it('reaches one engine for every window of a data root, running from its copy under the root', async () => {
    const home = tmp('acpira-engine-home-');
    const [cwdA, cwdB] = [tmp('acpira-engine-ws-'), tmp('acpira-engine-ws-')];
    const logsA: string[] = [], logsB: string[] = [];
    const open = async (id: string, cwd: string, logs: string[]) => {
      const c = client({ home }, cwd, home, logs);
      const v = new View(id, { mostRecent: true });
      c.attach(v);
      c.send(id, { type: 'ready' });
      c.start();
      await v.session(s => s.status === 'ready');
      return c;
    };
    const a = await open('A', cwdA, logsA);
    const b = await open('B', cwdB, logsB);
    const pid = pidOf(logsA);
    expect(pidOf(logsB)).toBe(pid);
    expect(logsA.some(l => l.includes(join(home, 'run', 'engine.sock')))).toBe(true);
    expect(readdirSync(join(home, 'engine')).filter(n => !n.startsWith('.'))).toHaveLength(1);
    await a.dispose();
    await b.dispose();
    await expect.poll(() => alive(pid), { timeout: 10_000 }).toBe(false);
  });
});

describe('peer wire', { timeout: 60_000 }, () => {
  it('serves its own views without taking the window\'s place', async () => {
    const home = tmp('acpira-engine-home-');
    const cwd = tmp('acpira-engine-ws-');
    const ep = engineEndpoint({ binary: SIDECAR, home, cwd });
    const fromWindow: unknown[] = [];
    const fromPeer: unknown[] = [];
    const win = recorder(ep, cwd, home, undefined, fromWindow);
    const wv = new View('W', { mostRecent: true });
    win.attach(wv);
    win.send('W', { type: 'ready' });
    win.start();
    await wv.session(s => s.status === 'ready');
    // The peer says hello later, with settings of its own machine
    const peer = recorder(ep, cwd, home, 'peer', fromPeer, { defaultAgent: 'elsewhere' });
    const pv = new View('P', { mostRecent: true });
    peer.attach(pv);
    peer.send('P', { type: 'ready' });
    peer.start();
    await pv.session(s => s.status === 'ready');

    // What the peer's view causes goes back to the peer alone
    peer.send('P', { type: 'openExternal', url: 'https://example.com/peer' });
    await expect.poll(() => fromPeer).toContainEqual({ method: 'openExternal', url: 'https://example.com/peer' });
    // The window still serves its own: the peer's hello neither took its place nor rebound the platform
    win.send('W', { type: 'openExternal', url: 'https://example.com/window' });
    await expect.poll(() => fromWindow).toContainEqual({ method: 'openExternal', url: 'https://example.com/window' });
    expect(fromWindow).not.toContainEqual(expect.objectContaining({ url: 'https://example.com/peer' }));
    expect(fromPeer).not.toContainEqual(expect.objectContaining({ url: 'https://example.com/window' }));
  });
});

describe('windows on one engine', { timeout: 60_000 }, () => {
  it('give each window its own workspace, and a window\'s view requests go back to that window', async () => {
    const home = tmp('acpira-engine-home-');
    const [cwdA, cwdB] = [tmp('acpira-engine-ws-'), tmp('acpira-engine-ws-')];
    // Both windows reach the same engine, whatever folder each has open
    const ep = engineEndpoint({ binary: SIDECAR, home, cwd: cwdA });
    const fromA: unknown[] = [], fromB: unknown[] = [];
    const open = async (id: string, cwd: string, requests: unknown[]) => {
      const c = recorder(ep, cwd, home, undefined, requests);
      const v = new View(id, { mostRecent: true });
      c.attach(v);
      c.send(id, { type: 'ready' });
      c.start();
      return { c, v, session: await v.session(s => s.status === 'ready') };
    };
    const a = await open('A', cwdA, fromA);
    const b = await open('B', cwdB, fromB);
    const initCwd = (v: View) => v.messages.map(m => m.type === 'init' ? m.state.cwd : undefined).find(Boolean);
    expect([initCwd(a.v), a.session.cwd]).toEqual([cwdA, cwdA]);
    expect([initCwd(b.v), b.session.cwd]).toEqual([cwdB, cwdB]);
    // A's next session still starts in A's folder after B joined
    a.c.send('A', { type: 'send', sessionId: a.session.id, text: 'hi' });
    await a.v.session(s => s.id === a.session.id && s.turns.length > 0 && !s.running);
    a.c.send('A', { type: 'newSession' });
    expect((await a.v.session(s => s.id !== a.session.id)).cwd).toBe(cwdA);

    // B joined last, yet what A's view causes goes back to A
    a.c.send('A', { type: 'openExternal', url: 'https://example.com/a' });
    await expect.poll(() => fromA).toContainEqual({ method: 'openExternal', url: 'https://example.com/a' });
    expect(fromB).not.toContainEqual(expect.objectContaining({ url: 'https://example.com/a' }));
  });
});

describe('engineEndpoint', () => {
  it('keys the socket by binary, data dir and workspace, and moves a too-long path under the temp dir', () => {
    const home = tmp('acpira-engine-key-');
    const a = engineEndpoint({ binary: SIDECAR, home: '/h', cwd: '/w1' });
    expect(engineEndpoint({ binary: SIDECAR, home: '/h', cwd: '/w1' })).toEqual(a);
    expect(engineEndpoint({ binary: SIDECAR, home: '/h', cwd: '/w2' }).socket).not.toBe(a.socket);
    expect(engineEndpoint({ binary: `${home}/missing`, home: '/h', cwd: '/w1' }).socket).not.toBe(a.socket);
    expect(a.socket).toMatch(/^\/h\/run\/engine-[0-9a-f]{16}\.sock$/);
    const deep = `/${'d'.repeat(120)}`;
    const far = engineEndpoint({ binary: SIDECAR, home: deep, cwd: '/w1', tmp: '/t', uid: 7 });
    expect(far.socket).toMatch(/^\/t\/acpira-7\/engine-[0-9a-f]{16}\.sock$/);
    expect(far.log.startsWith(`${deep}/run/`)).toBe(true);
  });
});
