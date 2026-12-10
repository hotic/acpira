import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { createServer as createHttpServer } from 'node:http';
import { createConnection, createServer as createNetServer } from 'node:net';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { generateHistoryStore, sessionRowHash } from '../desktop-perf/fixtures.mjs';

const require = createRequire(import.meta.url);
const REPO = fileURLToPath(new URL('../../../', import.meta.url));
const SIBLING_ID = 'mobile-perf-sibling';
const SIBLING_MARKER = 'ACPIRA-HISTORY-SIBLING-V1';

export function freePort() {
  return new Promise((res, rej) => {
    const srv = createNetServer();
    srv.once('error', rej);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(err => (err ? rej(err) : res(port)));
    });
  });
}

export function defaultEngineBinary() {
  const candidates = [
    process.env.ACPIRA_ENGINE_BIN,
    '/tmp/acpira-mobile-perf-target/release/acpira',
    join(REPO, 'rust/target/release/acpira'),
    join(REPO, 'rust/target/debug/acpira'),
  ].filter(Boolean);
  const found = candidates.find(existsSync);
  if (!found) throw new Error('No acpira binary found; pass --engine or set ACPIRA_ENGINE_BIN');
  return resolve(found);
}

export function defaultFakeAgent(repoRoot = REPO) {
  const path = join(repoRoot, 'node_modules/.cache/acpira-test/fake-agent.mjs');
  if (!existsSync(path)) {
    execFileSync('pnpm', ['exec', 'tsx', '-e', "import('./test/fakeAgentBundle.ts').then(m => m.bundleFakeAgent())"], {
      cwd: repoRoot,
      stdio: 'inherit',
    });
  }
  return path;
}

/** Seed a throwaway SQLite store with 10 MiB history fixture + a sibling session for warm-switch tests. */
export function seedHistoryHome(dataHome, { targetBytes, shape, seed, cwd, sessionId = 'mobile-perf-history' }) {
  const meta = generateHistoryStore(dataHome, { targetBytes, shape, seed, cwd, sessionId });
  const { DatabaseSync } = require('node:sqlite');
  const dbPath = join(dataHome, 'sessions', 'sessions.db');
  const db = new DatabaseSync(dbPath);
  try {
    const completedAt = 1767225603000;
    const updatedAt = new Date(completedAt + 1000).toISOString();
    db.exec('BEGIN IMMEDIATE');
    const target = db.prepare('SELECT summary FROM session WHERE id = ?').get(sessionId);
    db.prepare('UPDATE session SET summary = ? WHERE id = ?')
      .run(JSON.stringify({ ...JSON.parse(target.summary), agent: 'fake' }), sessionId);
    const headRow = 'session_id = ? AND subagent = -1 AND turn = -1 AND block = -1';
    const head = db.prepare(`SELECT codec, payload FROM item WHERE ${headRow}`).get(sessionId);
    if (head.codec !== 0) throw new Error('Expected uncompressed fixture head');
    const payload = Buffer.from(JSON.stringify({ ...JSON.parse(Buffer.from(head.payload).toString('utf8')), agent: 'fake' }));
    db.prepare(`UPDATE item SET payload = ?, hash = ? WHERE ${headRow}`)
      .run(payload, sessionRowHash(payload), sessionId);

    const siblingSummary = {
      id: SIBLING_ID, title: 'Mobile perf sibling', agent: 'fake', cwd, updatedAt, createdAt: updatedAt,
    };
    db.prepare("INSERT INTO session (id, summary, body, revision) VALUES (?, ?, 'db', 1)")
      .run(SIBLING_ID, JSON.stringify(siblingSummary));
    const insert = db.prepare('INSERT INTO item (session_id, subagent, turn, block, codec, hash, payload) VALUES (?, -1, ?, ?, 0, ?, ?)');
    const put = (turn, block, value) => {
      const raw = Buffer.from(JSON.stringify(value));
      insert.run(SIBLING_ID, turn, block, sessionRowHash(raw), raw);
    };
    put(-1, -1, { ...siblingSummary, turns: [], controls: { modes: [], options: [] }, commands: [] });
    put(0, -1, { role: 'user', id: 'sibling-user', text: 'Open the short transcript.' });
    put(1, -1, { role: 'agent', blocks: [], startedAt: completedAt, endedAt: completedAt + 1000, stop: 'end_turn' });
    put(1, 0, { type: 'text', markdown: SIBLING_MARKER });
    db.exec('COMMIT; PRAGMA wal_checkpoint(TRUNCATE)');
  } finally {
    db.close();
  }
  return { ...meta, siblingId: SIBLING_ID, siblingMarker: SIBLING_MARKER };
}

/** Seed a throwaway SQLite store with 500 sessions across 20 projects for session-list stress tests. */
export function seedLargeSessionListHome(dataHome, { count = 500, projectCount = 20, baseCwd }) {
  const { DatabaseSync } = require('node:sqlite');
  const dir = join(dataHome, 'sessions');
  mkdirSync(dir, { recursive: true });
  const dbPath = join(dir, 'sessions.db');
  const db = new DatabaseSync(dbPath);
  const baseEpoch = Date.parse('2026-12-01T00:00:00.000Z');
  const storeVersion = 5 | (1 << 16);
  const projects = Array.from({ length: projectCount }, (_, i) => join(baseCwd, `project-${String(i).padStart(2, '0')}`));
  for (const p of projects) mkdirSync(p, { recursive: true });
  const ids = [];
  try {
    db.exec(`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;
      CREATE TABLE session (
        id TEXT PRIMARY KEY NOT NULL, summary TEXT NOT NULL,
        body TEXT NOT NULL DEFAULT 'file' CHECK(body IN ('file', 'db')),
        file_size INTEGER, file_modified_ns INTEGER, trashed_at INTEGER,
        revision INTEGER NOT NULL DEFAULT 0
      );
      CREATE TABLE item (
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        subagent INTEGER NOT NULL, turn INTEGER NOT NULL, block INTEGER NOT NULL,
        codec INTEGER NOT NULL, hash BLOB NOT NULL, payload BLOB NOT NULL,
        PRIMARY KEY(session_id, subagent, turn, block)
      ) WITHOUT ROWID;
      PRAGMA user_version = ${storeVersion};`);
    db.exec('BEGIN IMMEDIATE');
    const insSess = db.prepare("INSERT INTO session (id, summary, body, revision) VALUES (?, ?, 'db', 1)");
    const insItem = db.prepare('INSERT INTO item (session_id, subagent, turn, block, codec, hash, payload) VALUES (?, -1, ?, ?, 0, ?, ?)');
    for (let i = 0; i < count; i++) {
      const id = `list-sess-${String(i).padStart(4, '0')}`;
      ids.push(id);
      const cwd = projects[i % projectCount];
      const ts = new Date(baseEpoch - i * 3600_000).toISOString();
      const summary = {
        id,
        title: `Session #${i} in project ${i % projectCount} perf audit`,
        agent: 'fake',
        cwd,
        updatedAt: ts,
        createdAt: ts,
        pinned: i < 5 ? true : undefined,
        unread: i % 17 === 0 ? true : undefined,
      };
      insSess.run(id, JSON.stringify(summary));
      const headRaw = Buffer.from(JSON.stringify({ ...summary, turns: [], controls: { modes: [], options: [] }, commands: [] }));
      insItem.run(id, -1, -1, sessionRowHash(headRaw), headRaw);
      const uRaw = Buffer.from(JSON.stringify({ role: 'user', id: `u-${i}`, text: `Prompt ${i}` }));
      insItem.run(id, 0, -1, sessionRowHash(uRaw), uRaw);
      const aHead = Buffer.from(JSON.stringify({ role: 'agent', blocks: [], startedAt: baseEpoch - i * 3600_000, endedAt: baseEpoch - i * 3600_000 + 500, stop: 'end_turn' }));
      insItem.run(id, 1, -1, sessionRowHash(aHead), aHead);
      const aBlk = Buffer.from(JSON.stringify({ type: 'text', markdown: `Reply for session ${i}` }));
      insItem.run(id, 1, 0, sessionRowHash(aBlk), aBlk);
    }
    db.exec('COMMIT; PRAGMA wal_checkpoint(TRUNCATE)');
  } finally {
    db.close();
  }
  writeFileSync(join(dataHome, 'categories.json'), `${JSON.stringify({ projects })}\n`);
  return { count, projects, ids };
}

/**
 * TCP byte-counting WebSocket proxy + HTTP control endpoint so any mobile client connects to 127.0.0.1:proxyPort
 * while we record exact wire bytes (post-HTTP-upgrade) independently of client code.
 */
export async function startWireProxy(enginePort) {
  const proxyPort = await freePort();
  const controlPort = await freePort();
  let upBytes = 0;
  let downBytes = 0;
  let framesUp = 0;
  let framesDown = 0;
  const sockets = new Set();

  const tcp = createNetServer(client => {
    sockets.add(client);
    const upstream = createConnection({ host: '127.0.0.1', port: enginePort });
    sockets.add(upstream);
    let clientUpgraded = false;
    let upstreamUpgraded = false;
    let reqBuf = Buffer.alloc(0);
    let resBuf = Buffer.alloc(0);

    client.on('data', chunk => {
      if (clientUpgraded) {
        upBytes += chunk.length;
        framesUp += 1;
        upstream.write(chunk);
        return;
      }
      reqBuf = Buffer.concat([reqBuf, chunk]);
      const sep = reqBuf.indexOf('\r\n\r\n');
      if (sep < 0) return;
      clientUpgraded = true;
      const head = reqBuf.subarray(0, sep + 4).toString('utf8')
        .replaceAll(`127.0.0.1:${proxyPort}`, `127.0.0.1:${enginePort}`);
      const tail = reqBuf.subarray(sep + 4);
      upstream.write(head);
      if (tail.length) {
        upBytes += tail.length;
        framesUp += 1;
        upstream.write(tail);
      }
      reqBuf = Buffer.alloc(0);
    });

    upstream.on('data', chunk => {
      if (upstreamUpgraded) {
        downBytes += chunk.length;
        framesDown += 1;
        client.write(chunk);
        return;
      }
      resBuf = Buffer.concat([resBuf, chunk]);
      const sep = resBuf.indexOf('\r\n\r\n');
      if (sep < 0) return;
      upstreamUpgraded = true;
      const head = resBuf.subarray(0, sep + 4);
      const tail = resBuf.subarray(sep + 4);
      client.write(head);
      if (tail.length) {
        downBytes += tail.length;
        framesDown += 1;
        client.write(tail);
      }
      resBuf = Buffer.alloc(0);
    });

    const closeBoth = () => {
      sockets.delete(client);
      sockets.delete(upstream);
      client.destroy();
      upstream.destroy();
    };
    client.on('error', closeBoth);
    upstream.on('error', closeBoth);
    client.on('close', closeBoth);
    upstream.on('close', closeBoth);
  });

  const control = createHttpServer((req, res) => {
    if (req.url === '/reset') {
      upBytes = 0;
      downBytes = 0;
      framesUp = 0;
      framesDown = 0;
    }
    res.writeHead(200, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ upBytes, downBytes, framesUp, framesDown }));
  });

  await new Promise((res, rej) => { tcp.once('error', rej); tcp.listen(proxyPort, '127.0.0.1', res); });
  await new Promise((res, rej) => { control.once('error', rej); control.listen(controlPort, '127.0.0.1', res); });

  return {
    proxyPort,
    controlPort,
    reset() {
      upBytes = 0; downBytes = 0; framesUp = 0; framesDown = 0;
    },
    stats() {
      return { upBytes, downBytes, framesUp, framesDown };
    },
    async close() {
      for (const s of sockets) s.destroy();
      await Promise.all([
        new Promise(res => tcp.close(() => res())),
        new Promise(res => control.close(() => res())),
      ]);
    },
  };
}

/**
 * Launch a clean, isolated `acpira --ws` instance backed only by test/fake-agent.ts.
 * Never touches real `~/.acpira` or starts real model CLIs.
 */
export async function launchEngine({ engineBin, fakeAgentPath, seedFn, keep = false } = {}) {
  const bin = engineBin ? resolve(engineBin) : defaultEngineBinary();
  const fake = fakeAgentPath ? resolve(fakeAgentPath) : defaultFakeAgent();
  const root = mkdtempSync(join(tmpdir(), 'acpira-mperf-eng-'));
  const home = join(root, 'acpira');
  const cwd = join(root, 'project');
  mkdirSync(home, { recursive: true });
  mkdirSync(cwd, { recursive: true });

  const agentsJson = execFileSync(bin, ['agents', '--json', '--home', home], {
    env: { ...process.env, HOME: root },
    encoding: 'utf8',
    maxBuffer: 8 << 20,
  });
  const disabled = JSON.parse(agentsJson).agents.map(a => a.id);
  writeFileSync(join(home, 'agents.json'), `${JSON.stringify({
    fake: { name: 'Fake agent', command: process.execPath, args: [fake] },
  })}\n`);
  writeFileSync(join(home, 'settings.json'), `${JSON.stringify({
    defaultAgent: 'fake',
    disabledAgents: disabled,
  })}\n`);

  const seedMeta = seedFn ? await seedFn({ root, home, cwd }) : null;
  const enginePort = await freePort();
  const token = randomBytes(16).toString('hex');
  const stderr = [];
  const child = spawn(bin, ['--ws', String(enginePort), '--home', home, '--token', token], {
    cwd: REPO,
    env: { ...process.env, HOME: root },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  child.stderr.on('data', chunk => {
    if (stderr.length < 40) stderr.push(chunk.toString('utf8'));
  });

  const killAndClean = () => {
    if (child.exitCode === null) {
      try { child.kill('SIGKILL'); } catch {}
    }
    if (!keep) {
      try { rmSync(root, { recursive: true, force: true, maxRetries: 3 }); } catch {}
    }
  };

  let proxy;
  try {
    // Wait for TCP listen on enginePort.
    const deadline = Date.now() + 15_000;
    let listening = false;
    while (Date.now() < deadline) {
      if (child.exitCode !== null) {
        throw new Error(`acpira --ws exited early (${child.exitCode}): ${stderr.join('')}`);
      }
      const ok = await new Promise(res => {
        const sock = createConnection({ host: '127.0.0.1', port: enginePort });
        sock.once('connect', () => { sock.destroy(); res(true); });
        sock.once('error', () => { sock.destroy(); res(false); });
      });
      if (ok) { listening = true; break; }
      await sleep(50);
    }
    if (!listening) {
      throw new Error(`acpira --ws failed to listen on port ${enginePort} within 15s: ${stderr.join('')}`);
    }
    proxy = await startWireProxy(enginePort);
  } catch (err) {
    killAndClean();
    throw err;
  }

  return {
    root,
    home,
    cwd,
    token,
    enginePort,
    proxyPort: proxy.proxyPort,
    controlPort: proxy.controlPort,
    seedMeta,
    proxy,
    async stop() {
      await proxy.close().catch(() => {});
      if (child.exitCode === null) {
        child.kill('SIGTERM');
        const waitEnd = Date.now() + 3000;
        while (child.exitCode === null && Date.now() < waitEnd) await sleep(50);
        if (child.exitCode === null) child.kill('SIGKILL');
      }
      if (!keep) rmSync(root, { recursive: true, force: true, maxRetries: 3 });
    },
  };
}
