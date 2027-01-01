#!/usr/bin/env node
// Scope-aware check runner:
//   - `pnpm check` (default): fast repository/doc invariant suites only.
//   - `pnpm check --files <paths...>`: checks scoped strictly to the listed files (safe when multiple sessions share
//     one worktree; skips repo-wide rules unless docs/rule files are listed or `--rules` is passed).
//   - `pnpm check --changed [base]`: repo rules plus checks for all dirty/untracked paths vs `base` (default `HEAD`).
// Fast mode is the default (skips iOS simulator xcodebuild, Android assembleDebug, Rust clippy, and Desktop smoke);
// pass `--full` for the complete pre-commit/release check. A per-worktree lock prevents concurrent runs from colliding
// on shared cargo/DerivedData/Gradle caches (`--wait` queues behind an active run; `--no-lock` bypasses).

import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { closeSync, existsSync, openSync, readFileSync, rmSync, statSync, writeSync } from 'node:fs';
import { isAbsolute, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = fileURLToPath(new URL('..', import.meta.url));
const RULE_TESTS = [
  'test/repo-rules.test.ts',
  'test/docs-rules.test.ts',
  'test/architecture-layers.test.ts',
  'test/file-size.test.ts',
  'test/source-units.test.ts',
  'test/react-hooks.test.ts',
  'test/sessionControl.test.ts',
];
const UI_BOOT_TESTS = [
  'packages/ui/test/appBoot.test.ts',
  'packages/ui/test/errorResilience.test.ts',
];
// Code that routes an action on a session another device runs. Unit tests see one side only, so these files also run the
// two-client engine suite; `--full` adds the state exploration (`pnpm check:session-control`).
const SESSION_CONTROL_PATHS = [
  /^rust\/crates\/acpira-host\/src\/session_manager\/(hosts|dispatch|records|viewers)\b/,
  /^rust\/crates\/acpira-host\/src\/remote\/(connections|host_store|peer)\b/,
  /^rust\/crates\/acpira-host\/tests\/engine\/remote_(feed|connections|peer)\b/,
  /^rust\/crates\/acpira-shared\/src\/(protocol|remote)\.rs$/,
  /^packages\/shared\/protocol\.ts$/,
  /^packages\/ui\/(App|chat\/Session(List|Rows))\.tsx$/,
];
const SESSION_CONTROL_TESTS = ['test/sessionControl.test.ts', 'packages/ui/test/sessionRename.test.ts'];
const RULE_TRIGGER_PATHS = new Set(['AGENTS.md', 'CHANGELOG.md', ...RULE_TESTS]);

function parseArgs(args) {
  const opts = {
    printOnly: false,
    serial: false,
    full: false,
    fastExplicit: false,
    withChanged: false,
    base: 'HEAD',
    explicitFiles: null,
    forceRules: false,
    noRules: false,
    waitLock: false,
    noLock: false,
  };

  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === '--print') {
      opts.printOnly = true;
    } else if (arg === '--serial') {
      opts.serial = true;
    } else if (arg === '--full') {
      opts.full = true;
    } else if (arg === '--fast') {
      opts.fastExplicit = true;
    } else if (arg === '--rules') {
      opts.forceRules = true;
    } else if (arg === '--no-rules') {
      opts.noRules = true;
    } else if (arg === '--wait') {
      opts.waitLock = true;
    } else if (arg === '--no-lock') {
      opts.noLock = true;
    } else if (arg === '--changed') {
      opts.withChanged = true;
      const next = args[i + 1];
      if (next && !next.startsWith('-')) {
        opts.base = next;
        i++;
      }
    } else if (arg === '--files' || arg === '--file') {
      opts.explicitFiles ??= [];
      while (i + 1 < args.length && !args[i + 1].startsWith('-')) {
        opts.explicitFiles.push(...args[++i].split(',').filter(Boolean));
      }
    } else if (arg.startsWith('--files=') || arg.startsWith('--file=')) {
      opts.explicitFiles ??= [];
      opts.explicitFiles.push(...arg.slice(arg.indexOf('=') + 1).split(',').filter(Boolean));
    } else if (arg === '--') {
      opts.explicitFiles ??= [];
      opts.explicitFiles.push(...args.slice(i + 1));
      break;
    }
  }

  return opts;
}

const argv = process.argv.slice(2);
const opts = parseArgs(argv);
const fast = !opts.full || opts.fastExplicit;
const hasExplicitFiles = opts.explicitFiles !== null;
const hasScope = opts.withChanged || hasExplicitFiles;

if (hasExplicitFiles && opts.explicitFiles.length === 0) {
  console.error('[check] --files requires at least one file path.');
  process.exit(1);
}

function normalizePath(input) {
  const abs = isAbsolute(input) ? input : resolve(process.cwd(), input);
  const rel = relative(ROOT, abs).replace(/\\/g, '/').replace(/^\.\//, '');
  return rel;
}

function gitLines(args) {
  const out = execFileSync('git', args, { cwd: ROOT, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
  return out.split('\n').map(s => s.trim()).filter(Boolean);
}

function changedFiles() {
  const files = new Set();
  if (opts.withChanged) {
    for (const f of gitLines(['diff', '--name-only', opts.base])) files.add(f);
    for (const f of gitLines(['ls-files', '--others', '--exclude-standard'])) files.add(f);
  }
  if (hasExplicitFiles) {
    for (const raw of opts.explicitFiles) {
      const rel = normalizePath(raw);
      if (rel && !rel.startsWith('..')) files.add(rel);
    }
  }
  return [...files].sort();
}

function shouldRunRules(files) {
  if (opts.noRules) return false;
  if (opts.forceRules || !hasExplicitFiles || opts.withChanged) return true;
  return files.some(f => RULE_TRIGGER_PATHS.has(f) || f.startsWith('docs/'));
}

function selectLanes(files) {
  const lanes = [];
  if (shouldRunRules(files)) {
    lanes.push({
      name: 'rules',
      steps: [{ label: 'repo rules', cmd: 'pnpm', args: ['exec', 'vitest', 'run', ...RULE_TESTS], cwd: ROOT }],
    });
  }
  if (!hasScope) return lanes;

  const tsChanged = files.some(f => /^(packages|apps\/vscode|test|scripts)\//.test(f) && /\.(ts|tsx|mts|mjs|json)$/.test(f));
  if (tsChanged) {
    const steps = [{ label: 'typecheck', cmd: 'pnpm', args: ['typecheck', '--no-lab'], cwd: ROOT }];
    const testFiles = new Set(files.filter(f => /\.test\.ts$/.test(f) && existsSync(join(ROOT, f)) && !RULE_TESTS.includes(f)));
    if (files.some(f => /^packages\/(ui|shared)\//.test(f))) {
      for (const f of UI_BOOT_TESTS) {
        if (existsSync(join(ROOT, f))) testFiles.add(f);
      }
    }
    if (testFiles.size > 0) {
      steps.push({ label: 'changed vitest', cmd: 'pnpm', args: ['exec', 'vitest', 'run', ...[...testFiles].sort()], cwd: ROOT });
    }
    lanes.push({ name: 'ts', steps });
  }

  const sessionControl = files.some(f => SESSION_CONTROL_PATHS.some(p => p.test(f)));
  if (sessionControl) {
    lanes.push({
      name: 'session-control',
      steps: [{ label: 'session control contract', cmd: 'pnpm', args: ['exec', 'vitest', 'run', ...SESSION_CONTROL_TESTS], cwd: ROOT }],
    });
  }

  const rustCrates = new Set();
  for (const f of files) {
    const m = /^rust\/crates\/([^/]+)\//.exec(f);
    if (m?.[1]) rustCrates.add(m[1]);
  }
  if (rustCrates.size > 0) {
    const sorted = [...rustCrates].sort();
    const pkgFlags = sorted.flatMap(crate => ['-p', crate]);
    const list = sorted.join(', ');
    const rustCwd = join(ROOT, 'rust');
    const runner = process.env.ACPIRA_RUST_RUNNER?.trim();
    const wrap = (cmd, args) => (runner ? { cmd: runner, args: [cmd, ...args] } : { cmd, args });
    const rustSteps = [
      { label: `cargo test (${list})`, ...wrap('cargo', ['test', ...pkgFlags, '--lib']), cwd: rustCwd },
    ];
    if (sessionControl) {
      const args = ['test', '-p', 'acpira-host', '--test', 'engine', '--', 'remote_feed::', ...(fast ? [] : ['--include-ignored'])];
      rustSteps.push({ label: 'two-client sessions', ...wrap('cargo', args), cwd: rustCwd });
    }
    if (!fast) {
      rustSteps.push({ label: `cargo clippy (${list})`, ...wrap('cargo', ['clippy', ...pkgFlags, '--', '-D', 'warnings']), cwd: rustCwd });
    }
    lanes.push({ name: 'rust', steps: rustSteps });
  }

  if (files.some(f => f.startsWith('apps/intellij/'))) {
    lanes.push({ name: 'intellij', steps: [{ label: 'intellij tests', cmd: './gradlew', args: ['test'], cwd: join(ROOT, 'apps/intellij') }] });
  }
  if (files.some(f => f.startsWith('apps/ios/'))) {
    const iosArgs = fast ? ['apps/ios/scripts/check.sh', '--fast'] : ['apps/ios/scripts/check.sh'];
    lanes.push({ name: 'ios', steps: [{ label: fast ? 'ios check (fast)' : 'ios check', cmd: 'bash', args: iosArgs, cwd: ROOT }] });
  }
  if (files.some(f => f.startsWith('apps/android/'))) {
    const androidArgs = fast
      ? [':model:test', ':sync:test', ':app:compileDebugKotlin']
      : [':model:test', ':sync:test', ':app:assembleDebug'];
    lanes.push({ name: 'android', steps: [{ label: fast ? 'android check (fast)' : 'android check', cmd: './gradlew', args: androidArgs, cwd: join(ROOT, 'apps/android') }] });
  }
  if (files.some(f => f.startsWith('apps/harmony/'))) {
    lanes.push({ name: 'harmony', steps: [{ label: 'harmony build', cmd: 'bash', args: ['apps/harmony/scripts/build.sh'], cwd: ROOT }] });
  }
  if (files.some(f => f.startsWith('apps/desktop/'))) {
    const desktopSteps = [
      { label: 'desktop clippy', cmd: 'cargo', args: ['clippy', '--locked', '--features', 'smoke', '--all-targets', '--', '-D', 'warnings'], cwd: join(ROOT, 'apps/desktop') },
    ];
    if (!fast) {
      desktopSteps.push({ label: 'desktop smoke', cmd: 'node', args: ['scripts/smoke.mjs'], cwd: join(ROOT, 'apps/desktop') });
    }
    lanes.push({ name: 'desktop', steps: desktopSteps });
  }

  return lanes;
}

const fmt = step => {
  const relCwd = relative(ROOT, step.cwd) || '.';
  return `(${relCwd}) ${step.cmd} ${step.args.join(' ')}`;
};

// Keep parity and visual reminders focused on production behavior files (skip docs, tests, i18n dictionaries, build metadata).
const IGNORED_REMINDER_PATH = /(^docs\/|^test\/|\/test\/|\/tests\/|\/Tests\/|__tests__\/|\.test\.\w+$|\/i18n\/|\/Resources\/web\/|\.md$|\.lock$|package\.json$|Cargo\.toml$|project\.pbxproj$|gradle\.properties$)/;

const SHELL_SURFACES = [
  { name: 'iOS', match: f => f.startsWith('apps/ios/') && /\.(swift|m|mm|h)$/.test(f) },
  { name: 'Android', match: f => f.startsWith('apps/android/') && /\.(kt|kts|java|xml)$/.test(f) && !f.endsWith('build.gradle.kts') },
  { name: 'Harmony', match: f => f.startsWith('apps/harmony/') && /\.(ets|ts)$/.test(f) },
  { name: 'Desktop', match: f => (f.startsWith('apps/desktop/src/') || f.startsWith('rust/crates/acpira-desktop/src/')) && /\.(rs|ts|tsx|css)$/.test(f) },
  { name: 'VS Code', match: f => f.startsWith('apps/vscode/src/') && /\.(ts|tsx|css)$/.test(f) },
  { name: 'IntelliJ', match: f => f.startsWith('apps/intellij/src/') && /\.(kt|java|xml)$/.test(f) },
];

const isSharedUiFile = f => f.startsWith('packages/ui/') && /\.(ts|tsx|css)$/.test(f);
const isAcpBehaviorFile = f =>
  (/^rust\/crates\/acpira-host\/src\/(acp\/|agents\/|host_sidekick\.rs|session_manager\/)/.test(f) && f.endsWith('.rs')) ||
  (/^packages\/shared\/(composerControls|agents|protocol|transcript)\.ts$/.test(f));

function collectReminders(files) {
  if (!hasScope || fast) return [];
  const prod = files.filter(f => !IGNORED_REMINDER_PATH.test(f));
  if (prod.length === 0) return [];

  const changedShells = SHELL_SURFACES.filter(s => prod.some(s.match)).map(s => s.name);
  const sharedUi = prod.some(isSharedUiFile);
  const acpChanged = prod.some(isAcpBehaviorFile);
  const desktopChanged = changedShells.includes('Desktop');
  const reminders = [];

  if (changedShells.length > 0 || sharedUi) {
    const touched = [...changedShells, ...(sharedUi ? ['shared UI'] : [])];
    const unchecked = SHELL_SURFACES.map(s => s.name).filter(name => !changedShells.includes(name));
    if (unchecked.length > 0) {
      const lines = [
        `[parity] Changed paths: ${touched.join(', ')}.`,
        `         Check equivalent behavior in ${unchecked.join(', ')} and fix clear same-bug duplicates unless scoped to one shell.`,
      ];
      if (sharedUi) lines.push('         Shared UI may cover multiple desktop shells; verify each host and report gaps or N/A.');
      if (desktopChanged) lines.push('         Desktop native changes: check macOS, Windows and Linux branches.');
      reminders.push(lines.join('\n'));
    } else if (desktopChanged) {
      reminders.push('[parity] Desktop native changes: check macOS, Windows and Linux branches.');
    }
  }

  if (acpChanged) {
    reminders.push(
      '[parity] ACP behavior changed. Check sibling adapters and shared control handling, and fix equivalent bugs unless scoped to one.',
    );
  }

  const visualTouched =
    sharedUi ||
    prod.some(
      f =>
        (f.startsWith('apps/ios/') && /AcpiraUI\/.*\.swift$/.test(f)) ||
        (f.startsWith('apps/android/') && /\/ui\/.*\.kt$/.test(f)) ||
        (f.startsWith('apps/harmony/') && /\/(pages|components|ui|design)\/.*\.ets$/.test(f)) ||
        (f.startsWith('apps/desktop/src/') && /\.(rs|ts|tsx|css)$/.test(f)),
    );
  if (visualTouched) {
    reminders.push('[visual] Check affected visual states; ask first or show A/B before extra UI polish.');
  }

  return reminders;
}

function printReminders(reminders) {
  if (reminders.length === 0) return;
  console.log('');
  for (const note of reminders) console.log(note);
}

function resolveLockPath() {
  try {
    const gitDir = execFileSync('git', ['rev-parse', '--git-dir'], { cwd: ROOT, encoding: 'utf8' }).trim();
    return join(isAbsolute(gitDir) ? gitDir : resolve(ROOT, gitDir), 'acpira-check.lock');
  } catch {
    return join(ROOT, '.git', 'acpira-check.lock');
  }
}

function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err?.code === 'EPERM';
  }
}

function formatAge(startedAt) {
  const secs = Math.max(0, Math.round((Date.now() - startedAt) / 1000));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  return `${mins}m ${secs % 60}s`;
}

function readLock(lockPath) {
  try {
    const raw = readFileSync(lockPath, 'utf8').trim();
    if (!raw) return null;
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

function sleep(ms) {
  return new Promise(resolve => setTimeout(resolve, ms));
}

let heldLockPath = null;

function releaseLock() {
  if (!heldLockPath) return;
  const target = heldLockPath;
  heldLockPath = null;
  const info = readLock(target);
  if (!info || info.pid === process.pid) {
    try { rmSync(target, { force: true }); } catch {}
  }
}

async function acquireLock(lanes) {
  const lockPath = resolveLockPath();
  const payload = JSON.stringify({
    pid: process.pid,
    startedAt: Date.now(),
    lanes: lanes.map(l => l.name),
    args: argv,
  });
  let announcedWait = false;

  while (true) {
    try {
      const fd = openSync(lockPath, 'wx');
      try {
        writeSync(fd, `${payload}\n`);
      } finally {
        closeSync(fd);
      }
      heldLockPath = lockPath;
      process.on('exit', releaseLock);
      return;
    } catch (err) {
      if (err?.code !== 'EEXIST') throw err;
    }

    const holder = readLock(lockPath);
    if (!holder) {
      let recent = false;
      try {
        recent = Date.now() - statSync(lockPath).mtimeMs < 2000;
      } catch {
        continue;
      }
      if (recent) {
        await sleep(50);
        continue;
      }
      try { rmSync(lockPath, { force: true }); } catch {}
      continue;
    }

    if (!isPidAlive(holder.pid)) {
      try { rmSync(lockPath, { force: true }); } catch {}
      continue;
    }

    const laneText = Array.isArray(holder.lanes) && holder.lanes.length > 0 ? holder.lanes.join(', ') : 'unknown';
    const ageText = typeof holder.startedAt === 'number' ? formatAge(holder.startedAt) : 'unknown';
    if (!opts.waitLock) {
      console.error(`[check] skipped: another check run is active (pid ${holder.pid}, lanes: ${laneText}, started ${ageText} ago).`);
      console.error('[check] Avoid overlapping repo checks in a shared worktree; run a targeted test for your own edits or pass --wait.');
      process.exit(2);
    }

    if (!announcedWait) {
      console.log(`[check] waiting for active check run (pid ${holder.pid}, lanes: ${laneText}, started ${ageText} ago)...`);
      announcedWait = true;
    }
    await sleep(2000);
  }
}

const files = hasScope ? changedFiles() : [];
const lanes = selectLanes(files);
const reminders = collectReminders(files);

if (lanes.length === 0) {
  console.log('[check] no lanes matched the given files');
  process.exit(0);
}

if (opts.printOnly) {
  for (const lane of lanes) {
    for (const step of lane.steps) console.log(`[check:${lane.name}] ${fmt(step)}`);
  }
  printReminders(reminders);
  process.exit(0);
}

const needsLock = !opts.noLock && lanes.some(l => l.name !== 'rules');
const activeChildren = new Set();
let stopping = false;

function forwardSignal(sig) {
  if (stopping) return;
  stopping = true;
  for (const child of activeChildren) {
    try { child.kill(sig); } catch {}
  }
  if (activeChildren.size === 0) {
    releaseLock();
    process.exit(sig === 'SIGINT' ? 130 : 143);
  }
}
process.on('SIGINT', () => forwardSignal('SIGINT'));
process.on('SIGTERM', () => forwardSignal('SIGTERM'));

if (needsLock) {
  await acquireLock(lanes);
}

if (opts.serial || lanes.length <= 1) {
  for (const lane of lanes) {
    for (const step of lane.steps) {
      console.log(`[check] ${fmt(step)}`);
      const res = spawnSync(step.cmd, step.args, { cwd: step.cwd, stdio: 'inherit' });
      if (res.status !== 0) process.exit(res.status ?? 1);
    }
  }
  printReminders(reminders);
  process.exit(0);
}

console.log(`[check] running ${lanes.length} lanes in parallel (${fast ? 'fast' : 'full'}): ${lanes.map(l => l.name).join(', ')}`);

function runStepBuffered(step) {
  return new Promise(resolve => {
    const start = Date.now();
    const child = spawn(step.cmd, step.args, { cwd: step.cwd, stdio: ['ignore', 'pipe', 'pipe'] });
    activeChildren.add(child);
    let out = '';
    child.stdout.on('data', d => { out += d; });
    child.stderr.on('data', d => { out += d; });
    child.on('close', (code, signal) => {
      activeChildren.delete(child);
      const status = code ?? (signal ? 1 : 0);
      resolve({ step, status, out, ms: Date.now() - start });
    });
  });
}

async function runLane(lane) {
  const start = Date.now();
  const logs = [];
  for (const step of lane.steps) {
    if (stopping) return { lane, ok: false, ms: Date.now() - start, logs };
    const res = await runStepBuffered(step);
    logs.push(res);
    if (res.status !== 0) {
      const secs = ((Date.now() - start) / 1000).toFixed(1);
      console.error(`✗ [${lane.name}] ${step.label} failed (${secs}s): ${fmt(step)}`);
      if (res.out.trim()) console.error(res.out.trimEnd());
      return { lane, ok: false, ms: Date.now() - start, logs };
    }
  }
  const secs = ((Date.now() - start) / 1000).toFixed(1);
  console.log(`✓ [${lane.name}] ${lane.steps.map(s => s.label).join(' -> ')} (${secs}s)`);
  return { lane, ok: true, ms: Date.now() - start, logs };
}

const totalStart = Date.now();
const results = await Promise.all(lanes.map(runLane));
const failed = results.filter(r => !r.ok);
const totalSecs = ((Date.now() - totalStart) / 1000).toFixed(1);
if (failed.length > 0) {
  console.error(`[check] ${failed.length}/${results.length} lane(s) failed in ${totalSecs}s`);
  process.exit(1);
}
console.log(`[check] all ${results.length} lanes green in ${totalSecs}s`);
printReminders(reminders);
