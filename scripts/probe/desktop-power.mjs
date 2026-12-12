#!/usr/bin/env node
// Hardcore macOS energy benchmark probe for Acpira Desktop (isolated smoke build).
// Measures RUSAGE_INFO_V6 hardware counters (CPU ns, pkg_idle_wkups, interrupt_wkups, energy_nj, phys_footprint),
// Apple native `top -l` POWER / %CPU / IDLEW / CSW (including concurrent WindowServer delta),
// and passive WebKit internal telemetry (app-scheduled rAF/s, running CSS animations, IPC message rate)
// across 5 real scenarios (S1-S5) + S0 WindowServer floor calibration.
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import * as harness from './desktop-perf/harness.mjs';
import { generateHistoryStore, sessionRowHash } from './desktop-perf/fixtures.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const RUSAGE_SRC = join(HERE, 'desktop-power', 'rusage.c');

function sha256File(filePath) {
  if (!filePath || !existsSync(filePath)) return null;
  return createHash('sha256').update(readFileSync(filePath)).digest('hex');
}

function sha256Dir(dirPath) {
  if (!dirPath || !existsSync(dirPath)) return null;
  const files = [];
  const walk = cur => {
    for (const ent of readdirSync(cur, { withFileTypes: true })) {
      const full = join(cur, ent.name);
      if (ent.isDirectory()) walk(full);
      else if (ent.isFile()) files.push(full);
    }
  };
  walk(dirPath);
  files.sort();
  const h = createHash('sha256');
  for (const f of files) {
    h.update(relative(dirPath, f));
    h.update('\0');
    h.update(readFileSync(f));
    h.update('\0');
  }
  return h.digest('hex');
}

function buildPrivateRusageBin(privateDir) {
  const binPath = join(privateDir, 'rusage-probe');
  execFileSync('clang', ['-O2', RUSAGE_SRC, '-o', binPath], { stdio: 'inherit' });
  return { binPath, binSha256: sha256File(binPath), srcSha256: sha256File(RUSAGE_SRC) };
}

function findWindowServerPid() {
  const out = execFileSync('ps', ['-axo', 'pid=,comm='], { encoding: 'utf8' });
  for (const line of out.split('\n')) {
    const m = /^\s*(\d+)\s+(.*)$/.exec(line);
    if (m && m[2].endsWith('/WindowServer')) return Number(m[1]);
  }
  return 0;
}

function findFakeAgentPids(fakeAgentPath) {
  const out = execFileSync('ps', ['-axww', '-o', 'pid=,command='], { encoding: 'utf8', maxBuffer: 16 << 20 });
  const pids = [];
  for (const line of out.split('\n')) {
    const m = /^\s*(\d+)\s+(.*)$/.exec(line);
    if (m && m[2].includes(fakeAgentPath)) pids.push(Number(m[1]));
  }
  return pids;
}

function extractEnginePids(appLog) {
  return [...new Set(Array.from(appLog.matchAll(/sidecar ready: pid (\d+)/g), m => Number(m[1])))];
}

function sampleRusage(rusageBin, { rootPid, enginePids, agentPids }) {
  const args = [];
  if (rootPid) args.push('--root-pid', String(rootPid));
  if (enginePids?.length) args.push('--engine-pids', enginePids.join(','));
  if (agentPids?.length) args.push('--agent-pids', agentPids.join(','));
  const raw = execFileSync(rusageBin, args, { encoding: 'utf8' });
  return JSON.parse(raw);
}

function parseTopNumber(raw) {
  if (!raw) return 0;
  const cleaned = raw.replace(/[+*-]+$/, '').trim();
  const v = Number(cleaned);
  return Number.isFinite(v) ? v : 0;
}

function parseTopMemMB(raw) {
  if (!raw) return 0;
  const m = /^([\d.]+)([BKMGT]?)/i.exec(raw.replace(/[+*-]+$/, '').trim());
  if (!m) return 0;
  const n = Number(m[1]);
  const unit = (m[2] || 'B').toUpperCase();
  const mult = { B: 1 / (1024 * 1024), K: 1 / 1024, M: 1, G: 1024, T: 1024 * 1024 }[unit] ?? 1;
  return n * mult;
}

// Spawn `top -l` asynchronously for `durationSec + 1` samples at 1s interval; sample 0 is cumulative and dropped.
function startTopSampler(pids, durationSec) {
  const uniquePids = [...new Set(pids.filter(p => Number.isInteger(p) && p > 0))];
  const samples = Math.max(3, Math.ceil(durationSec) + 1);
  const args = ['-l', String(samples), '-s', '1', '-stats', 'pid,command,cpu,power,idlew,csw,mem'];
  for (const pid of uniquePids) args.push('-pid', String(pid));
  const proc = spawn('top', args, { stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '';
  let stderr = '';
  proc.stdout.setEncoding('utf8');
  proc.stderr.setEncoding('utf8');
  proc.stdout.on('data', chunk => { stdout += chunk; });
  proc.stderr.on('data', chunk => { stderr += chunk; });
  const done = new Promise((resolveDone, rejectDone) => {
    proc.once('error', rejectDone);
    proc.once('close', () => {
      // Split by "Processes:" header; each block after index 1 is a 1s delta sample.
      const blocks = stdout.split(/\n(?=Processes:)/);
      const perPid = new Map();
      for (let bi = 1; bi < blocks.length; bi++) {
        const lines = blocks[bi].split('\n');
        let inTable = false;
        for (const line of lines) {
          if (/^PID\s+COMMAND\s+%CPU/.test(line.trim())) { inTable = true; continue; }
          if (!inTable || !line.trim()) continue;
          const m = /^\s*(\d+)\s+(.+?)\s+([\d.]+)\s+([\d.]+)\s+(\S+)\s+(\S+)\s+(\S+)\s*$/.exec(line);
          if (!m) continue;
          const pid = Number(m[1]);
          const row = {
            pid,
            command: m[2].trim(),
            cpu: parseTopNumber(m[3]),
            power: parseTopNumber(m[4]),
            idlew: parseTopNumber(m[5]),
            csw: parseTopNumber(m[6]),
            memMB: parseTopMemMB(m[7]),
          };
          if (!perPid.has(pid)) perPid.set(pid, []);
          perPid.get(pid).push(row);
        }
      }
      // Compute mean/median/p95 of %CPU & POWER, plus delta rates for cumulative IDLEW/CSW.
      const summary = {};
      for (const [pid, rows] of perPid.entries()) {
        if (!rows.length) continue;
        // Skip first table row if block 1 was still initial? Note blocks[0] is sample 0, blocks[1..] are delta samples.
        const cpus = rows.map(r => r.cpu);
        const powers = rows.map(r => r.power);
        const idlewRate = rows.length >= 2 ? Math.max(0, rows.at(-1).idlew - rows[0].idlew) / (rows.length - 1) : 0;
        const cswRate = rows.length >= 2 ? Math.max(0, rows.at(-1).csw - rows[0].csw) / (rows.length - 1) : 0;
        summary[pid] = {
          pid,
          command: rows[0].command,
          sampleCount: rows.length,
          cpuMean: mean(cpus),
          cpuMedian: median(cpus),
          cpuP95: quantile(cpus, 0.95),
          powerMean: mean(powers),
          powerMedian: median(powers),
          powerP95: quantile(powers, 0.95),
          idlewPerSec: idlewRate,
          cswPerSec: cswRate,
          memMB: rows.at(-1).memMB,
        };
      }
      resolveDone({ summary, stderr });
    });
  });
  return { proc, done };
}

const mean = arr => (arr.length ? arr.reduce((a, b) => a + b, 0) / arr.length : 0);
const quantile = (arr, q) => {
  if (!arr.length) return 0;
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.max(0, Math.ceil(s.length * q) - 1))];
};
const median = arr => {
  if (!arr.length) return 0;
  const s = [...arr].sort((a, b) => a - b);
  return (s[Math.floor((s.length - 1) / 2)] + s[Math.floor(s.length / 2)]) / 2;
};

// Passive in-page telemetry: NEVER schedules its own rAF or timers during the power window.
function installPassiveTelemetry() {
  if (window.__powerSpy) return true;
  const origRaf = window.requestAnimationFrame.bind(window);
  let active = false;
  let startMs = 0;
  let rafScheduled = 0;
  let rafExecuted = 0;
  let msgCount = 0;
  const msgTypes = Object.create(null);

  window.requestAnimationFrame = function patchedRaf(cb) {
    if (active) rafScheduled++;
    return origRaf(ts => {
      if (active) rafExecuted++;
      return cb(ts);
    });
  };

  window.addEventListener('message', e => {
    if (!active || !e.isTrusted || e.source !== window) return;
    const type = e.data?.type;
    if (typeof type !== 'string') return;
    msgCount++;
    msgTypes[type] = (msgTypes[type] || 0) + 1;
  }, false);

  function snapshotAnimations() {
    const anims = typeof document.getAnimations === 'function' ? document.getAnimations() : [];
    const running = [];
    for (const a of anims) {
      if (a.playState !== 'running') continue;
      const target = a.effect?.target;
      const cls = typeof target?.className === 'string' ? target.className.split(/\s+/).slice(0, 3).join('.') : '';
      const tag = target?.tagName?.toLowerCase() ?? 'unknown';
      const pseudo = a.effect?.pseudoElement ?? '';
      const name = a.animationName || a.transitionProperty || a.id || 'waapi';
      running.push(`${name}@${tag}${cls ? `.${cls}` : ''}${pseudo}`);
    }
    const counts = Object.create(null);
    for (const k of running) counts[k] = (counts[k] || 0) + 1;
    return {
      totalRunning: running.length,
      breakdown: counts,
      blurred: document.documentElement.hasAttribute('data-window-blurred'),
      hidden: document.hidden,
      hasFocus: document.hasFocus(),
      motion: document.querySelector('.acp-shell')?.getAttribute('data-motion') ?? null,
    };
  }

  window.__powerSpy = {
    start() {
      rafScheduled = 0;
      rafExecuted = 0;
      msgCount = 0;
      for (const k of Object.keys(msgTypes)) delete msgTypes[k];
      startMs = performance.now();
      active = true;
      return snapshotAnimations();
    },
    stop() {
      active = false;
      const elapsedSec = Math.max(0.001, (performance.now() - startMs) / 1000);
      return {
        elapsedSec,
        rafScheduled,
        rafExecuted,
        rafPerSec: rafExecuted / elapsedSec,
        ipcMsgCount: msgCount,
        ipcMsgPerSec: msgCount / elapsedSec,
        ipcMsgTypes: { ...msgTypes },
        endState: snapshotAnimations(),
      };
    },
    snapshot: snapshotAnimations,
  };
  return true;
}

function diffRusage(before, after, rootPid) {
  const wallSec = Math.max(0.001, (after.wallNs - before.wallNs) / 1e9);
  const beforeMap = new Map(before.procs.map(p => [p.pid, p]));
  const afterMap = new Map(after.procs.map(p => [p.pid, p]));
  const exitedPids = before.procs.filter(p => !afterMap.has(p.pid)).map(p => ({ pid: p.pid, role: p.role, comm: p.comm, attribution: p.attribution }));
  const spawnedPids = after.procs.filter(p => !beforeMap.has(p.pid)).map(p => ({ pid: p.pid, role: p.role, comm: p.comm, attribution: p.attribution }));
  const rows = [];
  for (const a of after.procs) {
    const b = beforeMap.get(a.pid);
    const dUserNs = b ? Math.max(0, a.userNs - b.userNs) : a.userNs;
    const dSysNs = b ? Math.max(0, a.sysNs - b.sysNs) : a.sysNs;
    const dCpuNs = dUserNs + dSysNs;
    const dPkgIdle = b ? Math.max(0, a.pkgIdleWkups - b.pkgIdleWkups) : a.pkgIdleWkups;
    const dIntr = b ? Math.max(0, a.intrWkups - b.intrWkups) : a.intrWkups;
    const dEnergyNj = b ? Math.max(0, a.energyNj - b.energyNj) : a.energyNj;
    rows.push({
      pid: a.pid,
      ppid: a.ppid,
      responsiblePid: a.responsiblePid,
      attribution: a.attribution,
      role: a.role,
      comm: a.comm,
      cpuPct: (dCpuNs / (wallSec * 1e9)) * 100,
      userPct: (dUserNs / (wallSec * 1e9)) * 100,
      sysPct: (dSysNs / (wallSec * 1e9)) * 100,
      pkgIdleWkupsPerSec: dPkgIdle / wallSec,
      intrWkupsPerSec: dIntr / wallSec,
      energyMw: dEnergyNj / (wallSec * 1e6),
      energyMj: dEnergyNj / 1e6,
      physFootprintMB: a.physFootprintBytes / (1024 * 1024),
      residentMB: a.residentBytes / (1024 * 1024),
    });
  }
  const sumRoles = roles => {
    const set = new Set(roles);
    const list = rows.filter(r => set.has(r.role));
    return {
      cpuPct: list.reduce((s, r) => s + r.cpuPct, 0),
      pkgIdleWkupsPerSec: list.reduce((s, r) => s + r.pkgIdleWkupsPerSec, 0),
      intrWkupsPerSec: list.reduce((s, r) => s + r.intrWkupsPerSec, 0),
      energyMw: list.reduce((s, r) => s + r.energyMw, 0),
      energyMj: list.reduce((s, r) => s + r.energyMj, 0),
      physFootprintMB: list.reduce((s, r) => s + r.physFootprintMB, 0),
      residentMB: list.reduce((s, r) => s + r.residentMB, 0),
    };
  };
  const uiRolesRequired = ['app', 'webcontent', 'gpu', 'networking'];
  const fullRolesRequired = [...uiRolesRequired, 'engine'];
  const uiRoleSet = new Set(uiRolesRequired);
  const fullRoleSet = new Set(fullRolesRequired);
  const schemaValid = before.pidEnumTruncated === false
    && after.pidEnumTruncated === false
    && before.selectionTruncated === false
    && after.selectionTruncated === false
    && Array.isArray(before.unverifiedExplicitPids)
    && Array.isArray(after.unverifiedExplicitPids);
  const unverifiedExplicit = [
    ...(Array.isArray(before.unverifiedExplicitPids) ? before.unverifiedExplicitPids : []),
    ...(Array.isArray(after.unverifiedExplicitPids) ? after.unverifiedExplicitPids : []),
  ];
  const badAttrPids = [...before.procs, ...after.procs]
    .filter(p => String(p.attribution).endsWith('unverified') || (p.responsiblePid !== rootPid && p.attribution !== 'ancestor'))
    .map(p => ({ pid: p.pid, role: p.role, comm: p.comm, attribution: p.attribution, responsiblePid: p.responsiblePid }));
  const unverifiedPids = [...unverifiedExplicit, ...badAttrPids];
  const exitedUiPids = exitedPids.filter(p => uiRoleSet.has(p.role));
  const exitedEnginePids = exitedPids.filter(p => p.role === 'engine');
  const pidEnumTruncated = before.pidEnumTruncated !== false || after.pidEnumTruncated !== false;
  const selectionTruncated = before.selectionTruncated !== false || after.selectionTruncated !== false;
  const beforeRoles = new Set(before.procs.map(p => p.role));
  const afterRoles = new Set(after.procs.map(p => p.role));
  const missingUiBefore = uiRolesRequired.filter(r => !beforeRoles.has(r));
  const missingUiAfter = uiRolesRequired.filter(r => !afterRoles.has(r));
  const missingFullBefore = fullRolesRequired.filter(r => !beforeRoles.has(r));
  const missingFullAfter = fullRolesRequired.filter(r => !afterRoles.has(r));
  const invalidReasons = [];
  if (!schemaValid) invalidReasons.push('incomplete_snapshot_schema');
  if (pidEnumTruncated) invalidReasons.push('pid_enum_truncated');
  if (selectionTruncated) invalidReasons.push('selection_truncated');
  if (unverifiedPids.length) invalidReasons.push(`unverified_pids:${unverifiedPids.length}`);
  if (exitedUiPids.length) invalidReasons.push(`exited_ui_pids:${exitedUiPids.length}`);
  if (exitedEnginePids.length) invalidReasons.push(`exited_engine_pids:${exitedEnginePids.length}`);
  if (missingUiBefore.length) invalidReasons.push(`missing_ui_before:${missingUiBefore.join(',')}`);
  if (missingUiAfter.length) invalidReasons.push(`missing_ui_after:${missingUiAfter.join(',')}`);
  if (!beforeRoles.has('engine')) invalidReasons.push('missing_engine_before');
  if (!afterRoles.has('engine')) invalidReasons.push('missing_engine_after');
  const uiValid = schemaValid
    && !pidEnumTruncated
    && !selectionTruncated
    && unverifiedPids.length === 0
    && exitedUiPids.length === 0
    && missingUiBefore.length === 0
    && missingUiAfter.length === 0;
  const fullValid = uiValid
    && exitedEnginePids.length === 0
    && missingFullBefore.length === 0
    && missingFullAfter.length === 0
    && fullRoleSet.size === 5;
  const valid = uiValid && fullValid;
  return {
    wallSec,
    rootPid,
    valid,
    uiValid,
    fullValid,
    invalidReasons,
    pidEnum: {
      beforeCount: before.pidEnumCount,
      beforeCap: before.pidEnumCap,
      afterCount: after.pidEnumCount,
      afterCap: after.pidEnumCap,
      truncated: pidEnumTruncated,
      selectionTruncated,
    },
    churn: { exitedPids, exitedUiPids, exitedEnginePids, spawnedPids, unverifiedPids },
    snapshots: { before, after },
    procs: rows,
    acpiraUiTree: sumRoles(uiRolesRequired),
    acpiraFullTree: sumRoles(fullRolesRequired),
    byRole: {
      app: sumRoles(['app']),
      webcontent: sumRoles(['webcontent']),
      gpu: sumRoles(['gpu']),
      networking: sumRoles(['networking']),
      engine: sumRoles(['engine']),
      agent: sumRoles(['agent']),
    },
  };
}

function unfocusApp(pid, hide = false) {
  // Unfocus isolated test app via AppKit; when hide=false, orderBack / deactivate without hiding so document.hidden stays false.
  if (hide) {
    execFileSync('osascript', ['-l', 'JavaScript', '-e', `
      ObjC.import('AppKit');
      const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier(${pid});
      if (app) app.hide;
    `]);
  } else {
    // Activate Finder cleanly so the test app loses key focus while remaining visible on screen.
    execFileSync('osascript', ['-l', 'JavaScript', '-e', `
      ObjC.import('AppKit');
      const finder = $.NSRunningApplication.runningApplicationsWithBundleIdentifier('com.apple.finder').objectAtIndex(0);
      if (finder) finder.activateWithOptions(0);
    `]);
  }
}

async function measureWindow({ rusageBin, session, fakeAgentPath, windowServerPid, durationSec, duringFn }) {
  const enginePids = extractEnginePids(session.appLog());
  const agentPids = findFakeAgentPids(fakeAgentPath);
  const rootPid = session.pid;

  await session.eval(`(${installPassiveTelemetry.toString()})()`);
  await session.bridgeStats({ reset: true });
  const startAnims = await session.eval('window.__powerSpy.start()');
  const before = sampleRusage(rusageBin, { rootPid, enginePids, agentPids });
  const trackedPids = [...new Set([rootPid, ...enginePids, ...before.procs.map(p => p.pid), windowServerPid])];
  const topSampler = startTopSampler(trackedPids, durationSec);

  const t0 = performance.now();
  if (duringFn) {
    await duringFn(durationSec * 1000);
  } else {
    await harness.sleep(durationSec * 1000);
  }
  const remaining = durationSec * 1000 - (performance.now() - t0);
  if (remaining > 0) await harness.sleep(remaining);

  const agentPidsEnd = findFakeAgentPids(fakeAgentPath);
  const after = sampleRusage(rusageBin, { rootPid, enginePids, agentPids: agentPidsEnd });
  const pageStats = await session.eval('window.__powerSpy.stop()');
  const bridge = await session.bridgeStats({ reset: false });
  const topResult = await topSampler.done;

  const rusage = diffRusage(before, after, rootPid);
  const uiPids = new Set(rusage.procs.filter(p => ['app', 'webcontent', 'gpu', 'networking'].includes(p.role)).map(p => p.pid));
  const topUiPowerMean = [...uiPids].reduce((s, p) => s + (topResult.summary[p]?.powerMean ?? 0), 0);
  const topUiPowerMedian = [...uiPids].reduce((s, p) => s + (topResult.summary[p]?.powerMedian ?? 0), 0);
  const topUiCpuMean = [...uiPids].reduce((s, p) => s + (topResult.summary[p]?.cpuMean ?? 0), 0);
  const topWs = topResult.summary[windowServerPid] ?? null;

  return {
    valid: rusage.valid,
    rusage,
    top: {
      uiPowerMean: topUiPowerMean,
      uiPowerMedian: topUiPowerMedian,
      uiCpuMean: topUiCpuMean,
      windowServer: topWs,
      byPid: topResult.summary,
    },
    webkit: {
      startState: startAnims,
      ...pageStats,
      bridge,
    },
  };
}

async function measureWindowServerFloor(windowServerPid, durationSec = 10) {
  const sampler = startTopSampler([windowServerPid], durationSec);
  const res = await sampler.done;
  return res.summary[windowServerPid] ?? { cpuMean: 0, cpuMedian: 0, powerMean: 0, powerMedian: 0 };
}

function seedWorkspace(root) {
  const realRoot = realpathSync(root);
  const projectDir = join(realRoot, 'project');
  const dataHome = join(realRoot, 'data');
  mkdirSync(projectDir, { recursive: true });
  execFileSync('git', ['init', '-q', projectDir]);
  writeFileSync(join(projectDir, 'README.md'), '# Power Hillclimb Project\n');
  // 1.5 MiB realistic long history session + 4 sidebar sessions (all fit in visible LATEST=5 without folding).
  const ids = ['power-long-history', 'power-side-1', 'power-side-2', 'power-side-3', 'power-side-4'];
  generateHistoryStore(dataHome, {
    targetBytes: 1_500_000,
    shape: 'multi-small-blocks',
    seed: 42,
    cwd: projectDir,
    sessionId: 'power-long-history',
  });
  for (let i = 1; i <= 4; i++) {
    generateHistoryStore(dataHome, {
      targetBytes: 64_000,
      shape: 'multi-small-blocks',
      seed: 100 + i,
      cwd: projectDir,
      sessionId: `power-side-${i}`,
    });
  }
  // Bind all seeded sessions to the deterministic fake agent and order power-long-history newest.
  const db = new DatabaseSync(join(dataHome, 'sessions', 'sessions.db'));
  try {
    const baseMs = Date.now() - 60_000;
    db.exec('BEGIN IMMEDIATE');
    for (let i = 0; i < ids.length; i++) {
      const id = ids[i];
      const updatedAt = new Date(baseMs - i * 1000).toISOString();
      const row = db.prepare('SELECT summary FROM session WHERE id = ?').get(id);
      const summary = { ...JSON.parse(row.summary), agent: 'fake', updatedAt };
      db.prepare('UPDATE session SET summary = ? WHERE id = ?').run(JSON.stringify(summary), id);
      const headWhere = 'session_id = ? AND subagent = -1 AND turn = -1 AND block = -1';
      const head = db.prepare(`SELECT codec, payload FROM item WHERE ${headWhere}`).get(id);
      if (head && head.codec === 0) {
        const payload = Buffer.from(JSON.stringify({ ...JSON.parse(Buffer.from(head.payload).toString('utf8')), agent: 'fake', updatedAt }));
        db.prepare(`UPDATE item SET payload = ?, hash = ? WHERE ${headWhere}`).run(payload, sessionRowHash(payload), id);
      }
    }
    db.exec('COMMIT; PRAGMA wal_checkpoint(TRUNCATE)');
  } finally {
    db.close();
  }
  return { projectDir, dataHome };
}

async function openSessionById(session, id) {
  await session.eval(`window.__acpiraApi.postMessage({ type: 'selectSession', id: ${JSON.stringify(id)} })`);
  await session.waitFor(`session ${id} selected`, `document.querySelector('[data-session="${id}"][aria-selected="true"]') && !!document.querySelector('[data-thread]')`, 20_000);
}

async function createAndSend(session, cwd, promptText) {
  const beforeIds = await session.eval(`[...document.querySelectorAll('[data-session]')].map(e => e.getAttribute('data-session'))`);
  const prevSet = new Set(beforeIds);
  await session.eval(`window.__acpiraApi.postMessage({ type: 'newSession', agent: 'fake', cwd: ${JSON.stringify(cwd)} })`);
  await session.waitFor('fresh fake session ready', `(() => {
    const sel = document.querySelector('[data-session][aria-selected="true"]')?.getAttribute('data-session');
    const ta = document.querySelector('textarea[data-main-composer]:not([disabled])');
    return sel && !${JSON.stringify([...prevSet])}.includes(sel) && !!ta;
  })()`, 20_000);
  const newId = await session.eval(`document.querySelector('[data-session][aria-selected="true"]')?.getAttribute('data-session')`);
  await session.eval(`window.__acpiraApi.postMessage({ type: 'send', sessionId: ${JSON.stringify(newId)}, text: ${JSON.stringify(promptText)} })`);
  return newId;
}

async function runScenario({ rusageBin, scenario, appPath, enginePath, fakeAgentPath, outDir, durationSec, motion, windowServerPid, wsFloor, s1Rest, catalogRefresh }) {
  const wsRoot = mkdtempSync(join('/tmp', `acpira-pwr-ws-${scenario}-`));
  let session;
  try {
    const { projectDir, dataHome } = seedWorkspace(wsRoot);
    session = await harness.launchSession({
      appPath,
      enginePath,
      fakeAgentPath,
      outDir,
      dataHome,
      projectDir,
      foreground: true,
      extraSettings: {
        'appearance.motion': motion,
      },
      extraEnv: catalogRefresh ? undefined : { ACPIRA_CATALOG_REFRESH: '0' },
      spawnWrapper: [rusageBin, '--disclaim-exec'],
    });
    // Ensure project is registered and sessions loaded.
    await session.eval(`window.__acpiraApi.postMessage({ type: 'categoryOp', op: 'addProject', cwd: ${JSON.stringify(projectDir)} })`);
    await session.waitFor('seeded sessions listed', `!!document.querySelector('[data-session="power-long-history"]')`, 20_000);
    await openSessionById(session, 'power-long-history');
    await harness.sleep(1500);

    let result;
    if (scenario === 'S1') {
      // Foreground static idle on realistic long-history session with composer focused (standard foreground idle).
      await session.ensureForeground();
      await session.eval(`document.querySelector('textarea[data-main-composer]')?.focus()`);
      if (s1Rest) {
        // Wait past attention REST_MS (30s) to measure rested foreground idle separately.
        await harness.sleep(33_000);
      } else {
        await harness.sleep(2000);
      }
      result = await measureWindow({ rusageBin, session, fakeAgentPath, windowServerPid, durationSec });
    } else if (scenario === 'S2') {
      // Unfocused visible window (real multi-window macOS idle without ACPIRA_DESKTOP_BACKGROUND).
      await session.ensureForeground();
      await session.eval(`document.querySelector('textarea[data-main-composer]')?.focus()`);
      await harness.sleep(500);
      unfocusApp(session.pid, false);
      await harness.sleep(2500);
      result = await measureWindow({ rusageBin, session, fakeAgentPath, windowServerPid, durationSec });
    } else if (scenario === 'S2_HIDDEN') {
      await session.ensureForeground();
      await harness.sleep(500);
      unfocusApp(session.pid, true);
      await harness.sleep(2500);
      result = await measureWindow({ rusageBin, session, fakeAgentPath, windowServerPid, durationSec });
    } else if (scenario === 'S3') {
      // Active streaming text output + tool card updates for full duration.
      await session.ensureForeground();
      const chunks = Math.ceil((durationSec + 6) * 1000 / 35);
      const prompt = `perf:stream-append:rewrite?chunks=${chunks}&intervalMs=35&seed=7`;
      await createAndSend(session, projectDir, prompt);
      await harness.sleep(1500);
      result = await measureWindow({ rusageBin, session, fakeAgentPath, windowServerPid, durationSec });
    } else if (scenario === 'S4') {
      // 3 background sessions streaming concurrently while foreground sits on idle long-history session.
      await session.ensureForeground();
      const chunks = Math.ceil((durationSec + 10) * 1000 / 35);
      for (let i = 1; i <= 3; i++) {
        await createAndSend(session, projectDir, `perf:stream-interact:markdown?chunks=${chunks}&intervalMs=35&seed=${i}`);
        await harness.sleep(250);
      }
      await openSessionById(session, 'power-long-history');
      await harness.sleep(2000);
      result = await measureWindow({ rusageBin, session, fakeAgentPath, windowServerPid, durationSec });
    } else if (scenario === 'S5') {
      // Dedicated smoothness + segmented per-notch inter-displacement scrollTop verification (outside energy window,
      // run first while the freshly launched session is cleanly settled, well before any 30 s sidecar housekeeping).
      await session.ensureForeground();
      await openSessionById(session, 'power-long-history');
      await harness.sleep(500);
      const wheelInit = await session.eval(`(() => {
        const scroller = document.querySelector('[data-thread]')?.closest('[style*="overflow"], .overflow-y-auto') || document.querySelector('[data-thread]')?.parentElement;
        if (scroller) scroller.scrollTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
        window.__wheelProbe = { running: true, notches: [], current: null, scroller };
        const tick = ts => {
          const p = window.__wheelProbe;
          if (!p || !p.running) return;
          if (p.current && p.scroller) p.current.samples.push([+ts.toFixed(2), +p.scroller.scrollTop.toFixed(2)]);
          requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
        return { hasScroller: !!scroller, hasProbe: !!window.__wheelProbe, href: location.href };
      })()`);
      const { traceId } = await session.traceStart();
      const notchInitOk = [];
      for (let k = 0; k < 8; k++) {
        const lines = k < 4 ? 5 : -5;
        notchInitOk.push(await session.eval(`(() => {
          const p = window.__wheelProbe;
          if (!p) return false;
          const startY = p.scroller ? +p.scroller.scrollTop.toFixed(2) : null;
          const seg = { index: ${k}, lines: ${lines}, startedAtMs: +performance.now().toFixed(2), startY, samples: [] };
          p.notches.push(seg);
          p.current = seg;
          return true;
        })()`));
        await session.call({ op: 'wheel', x: 800, y: 450, lines });
        await harness.sleep(220);
      }
      await harness.sleep(100);
      const trace = await session.traceStop(traceId);
      const wheelSamples = await session.eval(`(() => {
        const p = window.__wheelProbe;
        if (!p) return { missing: true, notches: [], href: location.href };
        p.running = false;
        delete window.__wheelProbe;
        return { missing: false, notches: p.notches };
      })()`);
      if (wheelSamples.missing) {
        console.error('[power] wheelProbe missing diagnostics:', JSON.stringify({ wheelInit, notchInitOk, endHref: wheelSamples.href }));
      }
      // Compute TRUE inter-displacement intervals (time since the previous frame whose scrollTop changed,
      // segmented per notch) so lower scroll update frequencies are never conflated with display rAF rate.
      const notchMetrics = [];
      const allInterDisplacementGaps = [];
      let totalFrames = 0;
      let changedFrames = 0;
      let totalAbsPx = 0;
      for (const seg of wheelSamples.notches ?? []) {
        const s = seg.samples ?? [];
        totalFrames += s.length;
        let segChanged = 0;
        let segAbsPx = 0;
        let lastMovedT = null;
        const segGaps = [];
        for (let i = 1; i < s.length; i++) {
          const dy = Math.abs(s[i][1] - s[i - 1][1]);
          if (dy > 0) {
            segChanged++;
            segAbsPx += dy;
            if (lastMovedT !== null) {
              const dt = +(s[i][0] - lastMovedT).toFixed(2);
              segGaps.push(dt);
              allInterDisplacementGaps.push(dt);
            }
            lastMovedT = s[i][0];
          }
        }
        const netDelta = s.length >= 2 ? +(s.at(-1)[1] - (seg.startY ?? s[0][1])).toFixed(2) : 0;
        const expectedSign = seg.lines > 0 ? -1 : 1;
        const directionOk = netDelta * expectedSign > 0;
        const spanMs = s.length >= 2 ? +(s.at(-1)[0] - s[0][0]).toFixed(2) : 0;
        const segValid = s.length >= 2 && segChanged > 0 && segAbsPx > 0 && directionOk && spanMs >= 100;
        changedFrames += segChanged;
        totalAbsPx += segAbsPx;
        notchMetrics.push({
          index: seg.index,
          lines: seg.lines,
          startedAtMs: seg.startedAtMs,
          startY: seg.startY ?? null,
          frameCount: s.length,
          spanMs,
          changedFrames: segChanged,
          netDeltaPx: netDelta,
          totalAbsPx: +segAbsPx.toFixed(2),
          valid: segValid,
          interDisplacementGapMedianMs: segGaps.length ? median(segGaps) : null,
          interDisplacementGapP95Ms: segGaps.length ? quantile(segGaps, 0.95) : null,
          effectiveScrollHz: segGaps.length ? 1000 / Math.max(0.1, median(segGaps)) : null,
          samples: s,
        });
      }
      const allNotchesPresent = notchMetrics.length === 8 && notchMetrics.every((n, idx) => n.index === idx);
      const allNotchesValid = allNotchesPresent && notchMetrics.every(n => n.valid);
      const wheelInvalidReasons = [];
      if (wheelSamples.missing) wheelInvalidReasons.push('probe_missing');
      if (!allNotchesPresent) wheelInvalidReasons.push(`incomplete_notches:${notchMetrics.length}/8`);
      if (allNotchesPresent && !allNotchesValid) {
        wheelInvalidReasons.push(changedFrames === 0 ? 'zero_displacement' : 'invalid_notch_segment');
      }
      const wheelValid = !wheelSamples.missing && allNotchesValid && allInterDisplacementGaps.length > 0;
      const smoothness = harness.traceToPresentationMetrics(trace, session.envInfo.refreshHz);
      const wheelGlide = {
        valid: wheelValid,
        invalidReasons: wheelInvalidReasons,
        missing: Boolean(wheelSamples.missing),
        totalFrames,
        changedFrames,
        totalAbsPx: +totalAbsPx.toFixed(2),
        interDisplacementGapsCount: allInterDisplacementGaps.length,
        movingGapMedianMs: wheelValid ? median(allInterDisplacementGaps) : null,
        movingGapP95Ms: wheelValid ? quantile(allInterDisplacementGaps, 0.95) : null,
        effectiveScrollHz: wheelValid ? 1000 / Math.max(0.1, median(allInterDisplacementGaps)) : null,
        notches: notchMetrics,
      };
      // Settle cleanly before starting the 20 s S5 power window.
      await harness.sleep(800);
      const switchIds = ['power-long-history', 'power-side-1', 'power-side-2'];
      result = await measureWindow({
        rusageBin, session, fakeAgentPath, windowServerPid, durationSec,
        duringFn: async totalMs => {
          const endAt = performance.now() + totalMs;
          let step = 0;
          while (performance.now() < endAt - 800) {
            // 6 wheel notches up then 6 down on the chat thread
            for (let k = 0; k < 6 && performance.now() < endAt - 400; k++) {
              await session.call({ op: 'wheel', x: 800, y: 450, lines: 4 });
              await harness.sleep(160);
            }
            for (let k = 0; k < 6 && performance.now() < endAt - 400; k++) {
              await session.call({ op: 'wheel', x: 800, y: 450, lines: -4 });
              await harness.sleep(160);
            }
            step++;
            const nextId = switchIds[step % switchIds.length];
            await openSessionById(session, nextId);
            await harness.sleep(400);
          }
        },
      });
      result.smoothness = smoothness;
      result.wheelGlide = wheelGlide;
    } else {
      throw new Error(`Unknown scenario: ${scenario}`);
    }

    const wsDeltaCpu = (result.top.windowServer?.cpuMean ?? 0) - (wsFloor?.cpuMean ?? 0);
    const wsDeltaPower = (result.top.windowServer?.powerMean ?? 0) - (wsFloor?.powerMean ?? 0);
    result.wsDelta = { cpuMean: wsDeltaCpu, powerMean: wsDeltaPower };
    result.scenario = scenario;
    result.motion = motion;
    result.envInfo = session.envInfo;
    return result;
  } finally {
    try { await session?.quit(); } catch (e) { console.error(`cleanup warning (${scenario}): ${e.message}`); }
    rmSync(wsRoot, { recursive: true, force: true, maxRetries: 3 });
  }
}

function summarizeRounds(rounds) {
  const validRounds = rounds.filter(r => r.valid === true);
  const wheelValidRounds = rounds.filter(r => r.wheelGlide?.valid === true);
  const wheelSummary = rounds.some(r => r.wheelGlide !== undefined)
    ? {
      validRounds: wheelValidRounds.length,
      totalRounds: rounds.length,
      changedFramesMedian: wheelValidRounds.length ? median(wheelValidRounds.map(r => r.wheelGlide.changedFrames)) : null,
      totalAbsPxMedian: wheelValidRounds.length ? median(wheelValidRounds.map(r => r.wheelGlide.totalAbsPx)) : null,
      movingGapMedianMs: wheelValidRounds.length ? median(wheelValidRounds.map(r => r.wheelGlide.movingGapMedianMs)) : null,
      movingGapP95Ms: wheelValidRounds.length ? quantile(wheelValidRounds.map(r => r.wheelGlide.movingGapP95Ms), 0.95) : null,
      effectiveScrollHzMedian: wheelValidRounds.length ? median(wheelValidRounds.map(r => r.wheelGlide.effectiveScrollHz)) : null,
    }
    : null;
  if (!validRounds.length) {
    const empty = () => ({ median: null, p95: null, mean: null });
    return {
      status: 'invalid',
      rounds: rounds.length,
      validRounds: 0,
      invalidRounds: rounds.length,
      invalidReasons: rounds.map(r => r.rusage?.invalidReasons ?? ['unknown']),
      uiEnergyMw: empty(),
      fullEnergyMw: empty(),
      uiCpuPct: empty(),
      fullCpuPct: empty(),
      appCpuPct: empty(),
      webContentCpuPct: empty(),
      gpuCpuPct: empty(),
      netCpuPct: empty(),
      engineCpuPct: empty(),
      uiPkgIdleWkupsPerSec: empty(),
      uiIntrWkupsPerSec: empty(),
      uiPhysFootprintMB: empty(),
      topUiPower: empty(),
      topWsCpu: empty(),
      topWsPower: empty(),
      wsDeltaCpu: empty(),
      wsDeltaPower: empty(),
      rafPerSec: empty(),
      ipcMsgPerSec: empty(),
      runningAnims: empty(),
      animBreakdownSample: {},
      smoothness: rounds[0]?.smoothness ?? null,
      wheelGlide: wheelSummary,
    };
  }
  const pick = fn => validRounds.map(fn);
  const stat = vals => ({ median: median(vals), p95: quantile(vals, 0.95), mean: mean(vals) });
  return {
    status: 'ok',
    rounds: rounds.length,
    validRounds: validRounds.length,
    invalidRounds: rounds.length - validRounds.length,
    uiEnergyMw: stat(pick(r => r.rusage.acpiraUiTree.energyMw)),
    fullEnergyMw: stat(pick(r => r.rusage.acpiraFullTree.energyMw)),
    uiCpuPct: stat(pick(r => r.rusage.acpiraUiTree.cpuPct)),
    fullCpuPct: stat(pick(r => r.rusage.acpiraFullTree.cpuPct)),
    appCpuPct: stat(pick(r => r.rusage.byRole.app.cpuPct)),
    webContentCpuPct: stat(pick(r => r.rusage.byRole.webcontent.cpuPct)),
    gpuCpuPct: stat(pick(r => r.rusage.byRole.gpu.cpuPct)),
    netCpuPct: stat(pick(r => r.rusage.byRole.networking.cpuPct)),
    engineCpuPct: stat(pick(r => r.rusage.byRole.engine.cpuPct)),
    uiPkgIdleWkupsPerSec: stat(pick(r => r.rusage.acpiraUiTree.pkgIdleWkupsPerSec)),
    uiIntrWkupsPerSec: stat(pick(r => r.rusage.acpiraUiTree.intrWkupsPerSec)),
    uiPhysFootprintMB: stat(pick(r => r.rusage.acpiraUiTree.physFootprintMB)),
    topUiPower: stat(pick(r => r.top.uiPowerMean)),
    topWsCpu: stat(pick(r => r.top.windowServer?.cpuMean ?? 0)),
    topWsPower: stat(pick(r => r.top.windowServer?.powerMean ?? 0)),
    wsDeltaCpu: stat(pick(r => r.wsDelta.cpuMean)),
    wsDeltaPower: stat(pick(r => r.wsDelta.powerMean)),
    rafPerSec: stat(pick(r => r.webkit.rafPerSec)),
    ipcMsgPerSec: stat(pick(r => r.webkit.ipcMsgPerSec)),
    runningAnims: stat(pick(r => r.webkit.endState?.totalRunning ?? 0)),
    animBreakdownSample: validRounds[0]?.webkit?.endState?.breakdown ?? {},
    smoothness: validRounds[0]?.smoothness ?? null,
    wheelGlide: wheelSummary,
  };
}

async function main() {
  const { values } = parseArgs({
    options: {
      app: { type: 'string' },
      engine: { type: 'string' },
      out: { type: 'string' },
      label: { type: 'string', default: 'run' },
      motion: { type: 'string', default: 'on' },
      scenarios: { type: 'string', default: 'S1,S2,S3,S4,S5' },
      rounds: { type: 'string', default: '2' },
      duration: { type: 'string', default: '20' },
      's1-rest': { type: 'boolean', default: false },
      'catalog-refresh': { type: 'boolean', default: false },
    },
  });
  if (!values.app || !values.out) {
    console.error('Usage: node scripts/probe/desktop-power.mjs --app PATH --out DIR [--label NAME] [--motion on|none] [--scenarios S1,S2,S3,S4,S5] [--rounds N] [--duration SEC] [--s1-rest]');
    process.exit(1);
  }
  const appPath = resolve(values.app);
  const enginePath = values.engine ? resolve(values.engine) : undefined;
  const outDir = resolve(values.out);
  const rounds = Math.max(1, Number(values.rounds));
  const durationSec = Math.max(5, Number(values.duration));
  const scenarios = values.scenarios.split(',').map(s => s.trim()).filter(Boolean);
  mkdirSync(outDir, { recursive: true });

  const cliRoot = mkdtempSync(join(tmpdir(), 'acpira-pwr-cli-'));
  try {
    const fakeAgentPath = await harness.bundleFakeAgent(join(cliRoot, 'fake-agent.mjs'));
    const rusageBuild = buildPrivateRusageBin(cliRoot);
    const appBinaryPath = join(appPath, 'Contents', 'MacOS', 'Acpira');
    const embeddedEnginePath = join(appPath, 'Contents', 'MacOS', 'acpira-engine');
    const webviewDir = join(appPath, 'Contents', 'Resources', 'webview');
    const provenance = {
      probeScriptSha256: sha256File(fileURLToPath(import.meta.url)),
      harnessSha256: sha256File(join(HERE, 'desktop-perf', 'harness.mjs')),
      fixturesSha256: sha256File(join(HERE, 'desktop-perf', 'fixtures.mjs')),
      fakeAgentSha256: sha256File(fakeAgentPath),
      rusageSrcSha256: rusageBuild.srcSha256,
      rusageBinSha256: rusageBuild.binSha256,
      appPath,
      appBinarySha256: sha256File(appBinaryPath),
      enginePath: enginePath ?? embeddedEnginePath,
      engineBinarySha256: sha256File(enginePath ?? embeddedEnginePath),
      frontendBundleSha256: sha256Dir(webviewDir),
      catalogRefresh: Boolean(values['catalog-refresh']),
      effectiveCatalogRefreshEnv: values['catalog-refresh'] ? 'default(1)' : '0',
      s1Rest: Boolean(values['s1-rest']),
      motion: values.motion,
      scenarios,
      rounds,
      durationSec,
    };
    const windowServerPid = findWindowServerPid();
    console.log(`[power] label=${values.label} motion=${values.motion} rounds=${rounds} duration=${durationSec}s wsPid=${windowServerPid} rusageSha=${rusageBuild.binSha256.slice(0, 12)}`);
    console.log('[power] S0: calibrating ambient WindowServer floor (8s)...');
    const wsFloor = await measureWindowServerFloor(windowServerPid, 8);
    console.log(`[power] S0 floor: WindowServer cpu=${wsFloor.cpuMean.toFixed(1)}% power=${wsFloor.powerMean.toFixed(1)}`);

    const resultsByScenario = {};
    for (const scenario of scenarios) {
      resultsByScenario[scenario] = [];
      for (let r = 0; r < rounds; r++) {
        console.log(`[power] running ${scenario} round ${r + 1}/${rounds}...`);
        const sample = await runScenario({
          rusageBin: rusageBuild.binPath,
          scenario, appPath, enginePath, fakeAgentPath, outDir, durationSec,
          motion: values.motion, windowServerPid, wsFloor, s1Rest: values['s1-rest'],
          catalogRefresh: values['catalog-refresh'],
        });
        resultsByScenario[scenario].push(sample);
        const u = sample.rusage.acpiraUiTree;
        const b = sample.rusage.byRole;
        console.log(
          `  -> valid=${sample.valid} UI: ${u.energyMw.toFixed(1)} mW | CPU=${u.cpuPct.toFixed(2)}% (app=${b.app.cpuPct.toFixed(1)} wc=${b.webcontent.cpuPct.toFixed(1)} gpu=${b.gpu.cpuPct.toFixed(1)} eng=${b.engine.cpuPct.toFixed(1)})` +
          ` | topPWR=${sample.top.uiPowerMean.toFixed(1)} | intrWk=${u.intrWkupsPerSec.toFixed(1)}/s | pkgWk=${u.pkgIdleWkupsPerSec.toFixed(1)}/s` +
          ` | rAF=${sample.webkit.rafPerSec.toFixed(1)}/s | anims=${sample.webkit.endState.totalRunning} | IPC=${sample.webkit.ipcMsgPerSec.toFixed(1)}/s` +
          ` | WS=${(sample.top.windowServer?.cpuMean ?? 0).toFixed(1)}% (d=${sample.wsDelta.cpuMean >= 0 ? '+' : ''}${sample.wsDelta.cpuMean.toFixed(1)}%)`
        );
        if (sample.wheelGlide) {
          const gap = sample.wheelGlide.movingGapMedianMs;
          const hz = sample.wheelGlide.effectiveScrollHz;
          console.log(`     wheelGlide: valid=${sample.wheelGlide.valid} changedFrames=${sample.wheelGlide.changedFrames}/${sample.wheelGlide.totalFrames} absPx=${sample.wheelGlide.totalAbsPx.toFixed(0)} interDispGap=${gap == null ? 'null' : `${gap.toFixed(2)}ms`} (~${hz == null ? '0.0' : hz.toFixed(1)} Hz)`);
        }
        if (Object.keys(sample.webkit.endState.breakdown).length) {
          console.log(`     running animations: ${JSON.stringify(sample.webkit.endState.breakdown)}`);
        }
        await harness.sleep(2000);
      }
    }

    const summary = {};
    for (const [sc, list] of Object.entries(resultsByScenario)) summary[sc] = summarizeRounds(list);
    const report = {
      label: values.label,
      motion: values.motion,
      rounds,
      durationSec,
      timestamp: new Date().toISOString(),
      provenance,
      wsFloor,
      summary,
      raw: resultsByScenario,
    };
    writeFileSync(join(outDir, 'power-report.json'), `${JSON.stringify(report, null, 2)}\n`);

    const fmt = (v, d = 1) => (v == null ? 'INVALID' : v.toFixed(d));
    let anyInvalidScenario = false;
    console.log('\n=== SUMMARY (Median across valid rounds) ===');
    console.log('| Scenario | Valid | UI Power (mW) | Full Power (mW) | UI CPU% | WebContent% | GPU% | App% | Engine% | top POWER | IntrWk/s | PkgWk/s | rAF/s | Anims | IPC/s | Mem (MB) |');
    console.log('|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|');
    for (const [sc, s] of Object.entries(summary)) {
      if (s.validRounds === 0) anyInvalidScenario = true;
      console.log(
        `| ${sc} | ${s.validRounds}/${s.rounds} | ${fmt(s.uiEnergyMw.median, 1)} | ${fmt(s.fullEnergyMw.median, 1)} | ${fmt(s.uiCpuPct.median, 2)} | ${fmt(s.webContentCpuPct.median, 2)} | ${fmt(s.gpuCpuPct.median, 2)} | ${fmt(s.appCpuPct.median, 2)} | ${fmt(s.engineCpuPct.median, 2)} | ${fmt(s.topUiPower.median, 1)} | ${fmt(s.uiIntrWkupsPerSec.median, 1)} | ${fmt(s.uiPkgIdleWkupsPerSec.median, 1)} | ${fmt(s.rafPerSec.median, 1)} | ${fmt(s.runningAnims.median, 0)} | ${fmt(s.ipcMsgPerSec.median, 1)} | ${fmt(s.uiPhysFootprintMB.median, 0)} |`
      );
    }
    if (anyInvalidScenario) {
      console.error('[power] ERROR: one or more scenarios had 0 valid rounds; failing closed.');
      process.exitCode = 1;
    }
  } finally {
    rmSync(cliRoot, { recursive: true, force: true, maxRetries: 3 });
  }
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});
