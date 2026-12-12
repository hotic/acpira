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
    const testFiles = files.filter(f => /\.test\.ts$/.test(f) && existsSync(join(ROOT, f)) && !RULE_TESTS.includes(f));
    if (testFiles.length > 0) {
      steps.push({ label: 'changed vitest', cmd: 'pnpm', args: ['exec', 'vitest', 'run', ...testFiles], cwd: ROOT });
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

const files = withChanged ? changedFiles() : [];
const lanes = selectLanes(files);

if (printOnly) {
  for (const lane of lanes) {
    for (const step of lane.steps) console.log(`[check:${lane.name}] ${fmt(step)}`);
  }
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
