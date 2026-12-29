#!/usr/bin/env node
// Scope-aware check runner: always runs the fast repository/doc invariant suites, and with
// `--changed [base]` adds the checks scoped to modified paths (TS/Rust/IntelliJ/iOS/Android/Harmony/Desktop).
// Independent platform lanes run in parallel by default (`--serial` runs one at a time, `--fast` runs the inner-loop
// mobile checks, `--print` lists the selected commands without running them).

import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = fileURLToPath(new URL('..', import.meta.url));
const RULE_TESTS = [
  'test/repo-rules.test.ts',
  'test/docs-rules.test.ts',
  'test/architecture-layers.test.ts',
  'test/file-size.test.ts',
  'test/source-units.test.ts',
  'test/react-hooks.test.ts',
];
const UI_BOOT_TESTS = [
  'packages/ui/test/appBoot.test.ts',
  'packages/ui/test/errorResilience.test.ts',
];

const argv = process.argv.slice(2);
const printOnly = argv.includes('--print');
const serial = argv.includes('--serial');
const fast = argv.includes('--fast');
const changedIdx = argv.indexOf('--changed');
const withChanged = changedIdx >= 0;
const base = withChanged && argv[changedIdx + 1] && !argv[changedIdx + 1].startsWith('-')
  ? argv[changedIdx + 1]
  : 'HEAD';

function gitLines(args) {
  const out = execFileSync('git', args, { cwd: ROOT, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
  return out.split('\n').map(s => s.trim()).filter(Boolean);
}

function changedFiles() {
  const files = new Set([
    ...gitLines(['diff', '--name-only', base]),
    ...gitLines(['ls-files', '--others', '--exclude-standard']),
  ]);
  return [...files].sort();
}

function selectLanes(files) {
  const lanes = [
    {
      name: 'rules',
      steps: [{ label: 'repo rules', cmd: 'pnpm', args: ['exec', 'vitest', 'run', ...RULE_TESTS], cwd: ROOT }],
    },
  ];
  if (!withChanged) return lanes;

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
    lanes.push({
      name: 'rust',
      steps: [
        { label: `cargo test (${list})`, ...wrap('cargo', ['test', ...pkgFlags, '--lib']), cwd: rustCwd },
        { label: `cargo clippy (${list})`, ...wrap('cargo', ['clippy', ...pkgFlags, '--', '-D', 'warnings']), cwd: rustCwd },
      ],
    });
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
  if (!withChanged || fast) return [];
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

const files = withChanged ? changedFiles() : [];
const lanes = selectLanes(files);
const reminders = collectReminders(files);

if (printOnly) {
  for (const lane of lanes) {
    for (const step of lane.steps) console.log(`[check:${lane.name}] ${fmt(step)}`);
  }
  printReminders(reminders);
  process.exit(0);
}

if (serial || lanes.length <= 1) {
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

console.log(`[check] running ${lanes.length} lanes in parallel: ${lanes.map(l => l.name).join(', ')}`);
const activeChildren = new Set();
let stopping = false;

function forwardSignal(sig) {
  if (stopping) return;
  stopping = true;
  for (const child of activeChildren) {
    try { child.kill(sig); } catch {}
  }
}
process.on('SIGINT', () => forwardSignal('SIGINT'));
process.on('SIGTERM', () => forwardSignal('SIGTERM'));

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
