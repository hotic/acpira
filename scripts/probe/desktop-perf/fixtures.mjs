import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { closeSync, existsSync, mkdirSync, openSync, readdirSync, unlinkSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { createRequire } from 'node:module';
import { constants, zstdCompressSync } from 'node:zlib';
import { buildPerfStreamPlan } from '../../../test/fakePerfPrompts.ts';
import { loadSeedManifest } from './schema.mjs';

const require = createRequire(import.meta.url);
const stamp = '2026-01-01T00:00:00.000Z';
const epoch = Date.parse(stamp);
const hashText = (text) => createHash('sha256').update(text).digest('hex');
const seedManifest = loadSeedManifest();

function seedNumber(seed) {
  if (!Number.isInteger(seed) || seed < 0 || seed > 0xffffffff) throw new Error('Expected a uint32 fixture seed');
  return seed;
}

/** The status checksum is SHA-256 of compact JSON [[relativePath, XY], ...] sorted by path. */
export function generateScmRepo(dir, { fileCount, seed }) {
  seedNumber(seed);
  if (!Number.isSafeInteger(fileCount) || fileCount < 1) throw new Error('Expected a positive fileCount');
  const repoDir = resolve(dir);
  mkdirSync(repoDir, { recursive: true });
  if (readdirSync(repoDir).length) throw new Error('SCM fixture requires an empty directory');
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^GIT_/i.test(key)));
  Object.assign(env, {
    GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '', GIT_AUTHOR_DATE: stamp, GIT_COMMITTER_DATE: stamp,
    GIT_AUTHOR_NAME: 'Desktop Perf', GIT_AUTHOR_EMAIL: 'perf@example.com',
    GIT_COMMITTER_NAME: 'Desktop Perf', GIT_COMMITTER_EMAIL: 'perf@example.com',
  });
  const git = (...args) => execFileSync('git', ['-c', 'core.autocrlf=false', '-c', 'status.renames=false', ...args], {
    cwd: repoDir, env, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, windowsHide: true,
  });
  const scm = seedManifest.scenarios['scm-drag'];
  const cycle = scm.statusCycle;
  const files = Array.from({ length: fileCount }, (_, n) => {
    const serial = String(n).padStart(5, '0');
    const path = `packages/group-${(seed + n) % 11}/area-${(seed + n * 3) % 19}/src/file-${serial}.txt`;
    return { path, xy: cycle[n % cycle.length], serial };
  });
  const write = (file, state) => writeFileSync(join(repoDir, file.path), `${state} ${seed} ${file.serial}\n`);
  git('init', '--quiet', '--template=', '--object-format=sha1', '--initial-branch=main');
  writeFileSync(join(repoDir, '.gitattributes'), '* -text\n');
  for (const file of files) {
    mkdirSync(dirname(join(repoDir, file.path)), { recursive: true });
    if (!['A', '?'].includes(file.xy[0])) write(file, 'base');
  }
  git('add', '--all');
  git('commit', '--quiet', '--no-gpg-sign', '-m', 'Desktop performance base');
  for (const file of files) {
    if (file.xy[0] === 'D') unlinkSync(join(repoDir, file.path));
    if (['M', 'A'].includes(file.xy[0])) write(file, 'staged');
  }
  git('add', '--all');
  for (const file of files) {
    if (file.xy[1] === 'D') unlinkSync(join(repoDir, file.path));
    if (['M', '?'].includes(file.xy[1])) write(file, 'worktree');
  }
  const byPath = (a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0;
  const actual = git('status', '--porcelain=v1', '-z', '--untracked-files=all').split('\0').filter(Boolean)
    .map(line => [line.slice(3), line.slice(0, 2)]).sort(byPath);
  const expected = files.map(({ path, xy }) => [path, xy]).sort(byPath);
  if (JSON.stringify(actual) !== JSON.stringify(expected)) throw new Error('SCM fixture status differs from its contract');
  const paths = expected.map(([path]) => path);
  const stagedCount = files.filter(({ xy }) => 'MAD'.includes(xy[0])).length;
  const unstagedCount = files.filter(({ xy }) => 'MD?'.includes(xy[1])).length;
  const expectedChecksum = hashText(JSON.stringify(expected));
  const size = Object.keys(scm.sizes).find(key => scm.sizes[key] === fileCount);
  const pinned = seed === scm.seed ? scm.expected[size] : null;
  if (pinned && (pinned.checksum !== expectedChecksum || pinned.stagedCount !== stagedCount || pinned.unstagedCount !== unstagedCount)) {
    throw new Error('SCM fixture differs from its pinned manifest invariants');
  }
  return { repoDir, fileCount, stagedCount, unstagedCount, expectedChecksum,
    samplePaths: [...new Set([paths[0], paths[Math.floor(fileCount / 2)], paths.at(-1)])] };
}

// BLAKE3 unkeyed hash, truncated to the 16 bytes used by record.rs. Node/OpenSSL does not expose BLAKE3.
// Chunks are 1024 bytes; the last block of a subtree stays an output until its root flag is known.
const IV = Uint32Array.of(0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19);
const permutation = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const schedule = [Array.from({ length: 16 }, (_, i) => i)];
for (let i = 1; i < 7; i++) schedule.push(permutation.map(j => schedule[i - 1][j]));
const CHUNK_START = 1, CHUNK_END = 2, PARENT = 4, ROOT = 8;
const rotr = (n, bits) => (n >>> bits) | (n << (32 - bits));

function mix(v, a, b, c, d, mx, my) {
  v[a] = v[a] + v[b] + mx; v[d] = rotr(v[d] ^ v[a], 16);
  v[c] += v[d]; v[b] = rotr(v[b] ^ v[c], 12);
  v[a] = v[a] + v[b] + my; v[d] = rotr(v[d] ^ v[a], 8);
  v[c] += v[d]; v[b] = rotr(v[b] ^ v[c], 7);
}

export function sessionRowHash(raw) {
  const v = new Uint32Array(16);
  const words = new Uint32Array(16);
  const data = new DataView(raw.buffer, raw.byteOffset, raw.length);
  const compress = (cv, counter, length, flags) => {
    v.set(cv); v.set(IV.subarray(0, 4), 8);
    v[12] = counter; v[13] = Math.floor(counter / 0x100000000); v[14] = length; v[15] = flags;
    for (const s of schedule) {
      mix(v, 0, 4, 8, 12, words[s[0]], words[s[1]]);
      mix(v, 1, 5, 9, 13, words[s[2]], words[s[3]]);
      mix(v, 2, 6, 10, 14, words[s[4]], words[s[5]]);
      mix(v, 3, 7, 11, 15, words[s[6]], words[s[7]]);
      mix(v, 0, 5, 10, 15, words[s[8]], words[s[9]]);
      mix(v, 1, 6, 11, 12, words[s[10]], words[s[11]]);
      mix(v, 2, 7, 8, 13, words[s[12]], words[s[13]]);
      mix(v, 3, 4, 9, 14, words[s[14]], words[s[15]]);
    }
    for (let i = 0; i < 8; i++) cv[i] = v[i] ^ v[i + 8];
  };
  const chunkCount = Math.max(1, Math.ceil(raw.length / 1024));
  const stack = [];
  const cv = new Uint32Array(8);
  const parent = (flags) => {
    words.set(stack.pop(), 0); words.set(cv, 8); cv.set(IV);
    compress(cv, 0, 64, flags | PARENT);
  };
  for (let chunk = 0; chunk < chunkCount; chunk++) {
    cv.set(IV);
    const start = chunk * 1024;
    const end = Math.min(start + 1024, raw.length);
    const lastChunk = chunk === chunkCount - 1;
    for (let at = start; at === start || at < end; at += 64) {
      const length = Math.min(64, end - at);
      const lastBlock = at + length === end;
      let flags = (at === start ? CHUNK_START : 0) | (lastBlock ? CHUNK_END : 0);
      if (lastBlock && chunkCount === 1) flags |= ROOT;
      if (length !== 64) words.fill(0);
      let i = 0;
      for (; i + 4 <= length; i += 4) words[i >>> 2] = data.getUint32(at + i, true);
      for (; i < length; i++) words[i >>> 2] |= raw[at + i] << ((i & 3) * 8);
      compress(cv, chunk, length, flags);
    }
    if (lastChunk) while (stack.length) parent(stack.length === 1 ? ROOT : 0);
    else {
      for (let merged = chunk + 1; merged % 2 === 0; merged /= 2) parent(0);
      stack.push(cv.slice());
    }
  }
  const result = Buffer.allocUnsafe(16);
  for (let i = 0; i < 4; i++) result.writeUInt32LE(cv[i], i * 4);
  return result;
}

const STORE_VERSION = 5 | (1 << 16);
// The clean migration path from db.rs; connection-local PRAGMAs mirror production as well.
const STORE_DDL = `
  CREATE TABLE IF NOT EXISTS session (
    id TEXT PRIMARY KEY NOT NULL,
    summary TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT 'file' CHECK(body IN ('file', 'db')),
    file_size INTEGER,
    file_modified_ns INTEGER,
    trashed_at INTEGER
  );
  CREATE TABLE IF NOT EXISTS item (
    session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
    subagent INTEGER NOT NULL,
    turn INTEGER NOT NULL,
    block INTEGER NOT NULL,
    codec INTEGER NOT NULL,
    hash BLOB NOT NULL,
    payload BLOB NOT NULL,
    PRIMARY KEY(session_id, subagent, turn, block)
  ) WITHOUT ROWID;
  ALTER TABLE session ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
  PRAGMA user_version = ${STORE_VERSION};`;
const openedFixtures = new Set();
const userTurn = (n) => ({ role: 'user', id: `history-user-${n}`, text: `Summarize checkpoint ${n}.` });
const textBlock = (markdown) => ({ type: 'text', markdown });
const transcriptBytes = (turns) => turns.reduce((sum, turn) => sum + (turn.role === 'user' ? Buffer.byteLength(turn.text)
  : turn.blocks.reduce((n, block) => n + Buffer.byteLength(block.markdown), 0)), 0);
const phrases = [
  'The build completes and records a fresh artifact for the replay.',
  'The reading position stays anchored when earlier paragraphs arrive.',
  'Checks on the workspace report the observed result for each revision.',
  'A visible response follows the input without shifting the draft.',
  'The next sample uses the same schedule and the same reference data.',
  'A new measurement preserves both the diagnostics and the original result.',
];

function historyText(seed) {
  let next = seed >>> 0;
  let line = 0;
  return (bytes) => {
    // Generate bounded segments instead of allocating an array entry for every line of a 50 MiB block.
    const segments = [];
    let left = bytes;
    while (left > 0) {
      let segment = '';
      while (segment.length < Math.min(left, 16 * 1024)) {
        next = (Math.imul(1664525, next) + 1013904223) >>> 0;
        segment += `${line++}. ${phrases[(next >>> 16) % phrases.length]}\n\n`;
      }
      segment = segment.slice(0, left);
      segments.push(segment);
      left -= segment.length;
    }
    return segments.join('');
  };
}

/** Plan the same prefix layout used by the writer, without creating any SQLite data. */
export function describeHistoryFixture({ targetBytes, shape }) {
  const { canonicalTail, shapes, smallBlockBytes, smallBlocksPerTurn, windowBudgetBytes } = seedManifest.scenarios['history-open'];
  if (!shapes.includes(shape) || !Number.isSafeInteger(targetBytes)) throw new Error('Invalid history fixture shape or size');
  const tailHash = hashText(JSON.stringify(canonicalTail.turns));
  if (tailHash !== canonicalTail.sha256) throw new Error('Canonical history tail hash mismatch');
  let left = targetBytes - transcriptBytes(canonicalTail.turns);
  if (left <= Buffer.byteLength(userTurn(0).text)) throw new Error('History target must fit at least one prefix block');
  if (shape === 'single-oversized-block' && left - Buffer.byteLength(userTurn(0).text) <= windowBudgetBytes) {
    throw new Error('Single oversized block must exceed the history window budget');
  }
  const prefix = [];
  while (left > 0) {
    const prompt = userTurn(prefix.length);
    left -= Buffer.byteLength(prompt.text);
    const cap = smallBlockBytes * smallBlocksPerTurn;
    const nextPromptBytes = Buffer.byteLength(userTurn(prefix.length + 1).text);
    // When a remainder needs another turn, leave room for its prompt and at least one byte of reply.
    const bytes = shape === 'single-oversized-block' || left <= cap ? left : Math.min(cap, left - nextPromptBytes - 1);
    const blockBytes = shape === 'single-oversized-block' ? [bytes] : Array.from({ length: Math.ceil(bytes / smallBlockBytes) },
      (_, i) => Math.min(smallBlockBytes, bytes - i * smallBlockBytes));
    prefix.push({ prompt, blockBytes });
    left -= bytes;
  }
  const turnCount = prefix.length * 2 + canonicalTail.turns.length;
  return {
    prefix, utf8Bytes: targetBytes, turnCount,
    blockCount: prefix.reduce((n, turn) => n + turn.blockBytes.length, 0) + canonicalTail.turns.reduce((n, t) => n + (t.blocks?.length ?? 0), 0),
    tailHash, tailMarker: canonicalTail.marker,
    expectedGlobalTurnIndex: Object.fromEntries(Object.entries(canonicalTail.turnOffsetsFromEnd).map(([op, offset]) => [op, turnCount - offset])),
  };
}

/** A data home may hold several fixture sessions; an existing non-fixture database is never opened for writing. */
export function generateHistoryStore(dataHome, { targetBytes, shape, seed, cwd, sessionId = 'desktop-perf-history' }) {
  seedNumber(seed);
  if (typeof cwd !== 'string' || !cwd || typeof sessionId !== 'string' || !/^[a-zA-Z0-9_-]+$/.test(sessionId) || ['index', 'prefs', 'categories', 'trash'].includes(sessionId)) {
    throw new Error('Expected a project cwd and a valid session id');
  }
  const { prefix, ...metadata } = describeHistoryFixture({ targetBytes, shape });
  const { canonicalTail } = seedManifest.scenarios['history-open'];
  const render = historyText(seed);
  const home = resolve(dataHome);
  const dir = join(home, 'sessions');
  const path = join(dir, 'sessions.db');
  const { DatabaseSync } = require('node:sqlite');
  mkdirSync(dir, { recursive: true });
  const fresh = !existsSync(path);
  if (fresh) {
    if (readdirSync(dir).length) throw new Error('History fixture requires an empty session store');
    closeSync(openSync(path, 'wx'));
  } else if (!openedFixtures.has(path)) {
    throw new Error('Refusing to modify an existing non-fixture database');
  }
  const db = new DatabaseSync(path);
  try {
    db.exec(`PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;
      PRAGMA temp_store = MEMORY; PRAGMA cache_size = -16384; PRAGMA mmap_size = 268435456;
      PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_size_limit = 8388608;`);
    if (db.prepare('PRAGMA journal_mode = WAL').get().journal_mode !== 'wal') throw new Error('Fixture store requires WAL');
    db.exec('BEGIN IMMEDIATE');
    if (fresh) db.exec(STORE_DDL);
    const insert = db.prepare('INSERT INTO item (session_id, subagent, turn, block, codec, hash, payload) VALUES (?, -1, ?, ?, ?, ?, ?)');
    const put = (turn, block, value) => {
      const raw = Buffer.from(JSON.stringify(value));
      const compressed = raw.length >= 4096 ? zstdCompressSync(raw, { params: { [constants.ZSTD_c_compressionLevel]: 3 } }) : raw;
      const useCompressed = compressed.length < raw.length;
      insert.run(sessionId, turn, block, Number(useCompressed), sessionRowHash(raw), useCompressed ? compressed : raw);
    };
    const title = `Desktop perf history (${shape}, ${targetBytes} B)`;
    const completedAt = canonicalTail.turns.at(-1).endedAt;
    const updatedAt = new Date(completedAt).toISOString();
    const createdAt = new Date(epoch - prefix.length * 2000).toISOString();
    const summary = { id: sessionId, title, agent: 'claude', cwd, updatedAt, completedAt, createdAt };
    db.prepare("INSERT INTO session (id, summary, body, revision) VALUES (?, ?, 'db', 1)").run(sessionId, JSON.stringify(summary));
    put(-1, -1, { id: sessionId, agent: 'claude', cwd, title, createdAt, updatedAt, turns: [], controls: { modes: [], options: [] }, commands: [] });
    const putAgent = (index, { blocks, ...head }) => {
      const { role, ...fields } = head;
      put(index, -1, { role, blocks: [], ...fields });
      blocks.forEach((block, i) => put(index, i, block));
    };
    for (const [n, { prompt, blockBytes }] of prefix.entries()) {
      const startedAt = epoch - (prefix.length - n) * 2000;
      put(n * 2, -1, prompt);
      putAgent(n * 2 + 1, { role: 'agent', blocks: blockBytes.map(bytes => textBlock(render(bytes))), startedAt, endedAt: startedAt + 1000, stop: 'end_turn' });
    }
    canonicalTail.turns.forEach((turn, n) => {
      const index = prefix.length * 2 + n;
      if (turn.role === 'user') put(index, -1, turn);
      else putAgent(index, turn);
    });
    db.exec('COMMIT');
    openedFixtures.add(path);
  } finally {
    db.close();
  }
  return { dataHome: home, sessionId, ...metadata };
}

/** Read the actual ACP workload used by the fake agent and verify its pinned manifest contract. */
export function getStreamFixture(kind, manifest = seedManifest) {
  if (manifest.schemaVersion !== 1) throw new Error('Unsupported fixture manifest version');
  const append = manifest.scenarios['stream-append'];
  const interact = manifest.scenarios['stream-interact'];
  const mode = kind === 'rich-markdown' ? interact.modes['stream-only'] : Object.hasOwn(interact.modes, kind) ? interact.modes[kind] : null;
  const scenario = mode ? interact : append;
  const spec = mode ? interact : Object.hasOwn(append.cases, kind) ? append.cases[kind] : null;
  if (!spec) throw new Error(`Unknown stream fixture: ${kind}`);
  const plan = buildPerfStreamPlan(spec.promptCommand);
  const links = mode ? Array.from({ length: interact.links.count }, (_, i) => ({
    label: interact.links.label, href: `${interact.links.hrefPrefix}${i}`,
  })) : [];
  const rewrite = spec.rewrite;
  if (plan.seed !== scenario.seed || plan.chunks !== scenario.chunkCount || plan.intervalMs !== scenario.intervalMs
    || plan.totalUtf8Bytes !== (spec.sourceUtf8Bytes ?? scenario.sourceUtf8Bytes) || plan.marker !== scenario.tailMarker
    || plan.textBlocks.length !== (spec.blockCount ?? 1)
    || (rewrite ? !plan.rewrite || Object.entries(rewrite).some(([key, value]) => plan.rewrite[key] !== value) : plan.rewrite)
    || plan.linkCount !== links.length || links.some((link, i) => link.href !== plan.linkHrefs[i] || !plan.finalText.includes(`[${link.label}](${link.href})`))
    || plan.finalSha256 !== spec.expectedFinalTextHash
    || (!mode && kind !== 'unicode' && plan.steps.some(step => step.utf8Bytes !== scenario.chunkBytes))) {
    throw new Error(`Fake agent and manifest disagree on stream fixture ${kind}`);
  }
  const active = mode?.stream !== false;
  // A slot includes the append and any preceding ACP structural updates (a new text block or tool block replacement).
  const events = active ? plan.steps.map(step => ({
    atMs: scenario.startAtMs + step.scheduledMs, op: 'append', block: step.textBlock, text: step.text, updates: step.updates,
  })) : [];
  return {
    kind, promptCommand: spec.promptCommand, intervalMs: plan.intervalMs, events, stats: {
      sourceUtf8Bytes: plan.totalUtf8Bytes, appendCount: events.length, blockCount: plan.textBlocks.length,
      finalUtf8Bytes: Buffer.byteLength(plan.finalText), durationMs: events.at(-1)?.atMs ?? 0,
    },
    finalText: plan.finalText, finalBlocks: plan.textBlocks, expectedFinalTextHash: plan.finalSha256,
    expectedLinks: links, expectedMarkers: [plan.marker], inputTimeline: mode?.timeline ?? [], preloadText: active ? null : plan.finalText,
    observationMs: mode ? interact.observationMs : null, rewrite: plan.rewrite ?? null,
  };
}
