#!/usr/bin/env node
// Scope-aware check runner: always runs the fast repository/doc invariant suites, and with
// `--changed [base]` adds the checks scoped to modified paths (TS/Rust/IntelliJ/iOS/Android/Harmony/Desktop).
// Use `--print` to inspect the selected commands without running them.

import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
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

function selectCommands(files) {
  const cmds = [
    { label: 'repo rules', cmd: 'pnpm', args: ['exec', 'vitest', 'run', ...RULE_TESTS], cwd: ROOT },
  ];
  if (!withChanged) return cmds;

  const tsChanged = files.some(f => /^(packages|apps\/vscode|test|scripts)\//.test(f) && /\.(ts|tsx|mts|mjs|json)$/.test(f));
  if (tsChanged) {
    cmds.push({ label: 'typecheck', cmd: 'pnpm', args: ['typecheck'], cwd: ROOT });
    const testFiles = files.filter(f => /\.test\.ts$/.test(f) && existsSync(join(ROOT, f)) && !RULE_TESTS.includes(f));
    if (testFiles.length > 0) {
      cmds.push({ label: 'changed vitest', cmd: 'pnpm', args: ['exec', 'vitest', 'run', ...testFiles], cwd: ROOT });
    }
  }

  const rustCrates = new Set();
  for (const f of files) {
    const m = /^rust\/crates\/([^/]+)\//.exec(f);
    if (m?.[1]) rustCrates.add(m[1]);
  }
  for (const crate of [...rustCrates].sort()) {
    cmds.push({ label: `cargo test (${crate})`, cmd: 'cargo', args: ['test', '-p', crate, '--lib'], cwd: join(ROOT, 'rust') });
    cmds.push({ label: `cargo clippy (${crate})`, cmd: 'cargo', args: ['clippy', '-p', crate, '--', '-D', 'warnings'], cwd: join(ROOT, 'rust') });
  }

  if (files.some(f => f.startsWith('apps/intellij/'))) {
    cmds.push({ label: 'intellij tests', cmd: './gradlew', args: ['test'], cwd: join(ROOT, 'apps/intellij') });
  }
  if (files.some(f => f.startsWith('apps/ios/'))) {
    cmds.push({ label: 'ios check', cmd: 'bash', args: ['apps/ios/scripts/check.sh'], cwd: ROOT });
  }
  if (files.some(f => f.startsWith('apps/android/'))) {
    cmds.push({ label: 'android check', cmd: './gradlew', args: [':model:test', ':sync:test', ':app:assembleDebug'], cwd: join(ROOT, 'apps/android') });
  }
  if (files.some(f => f.startsWith('apps/harmony/'))) {
    cmds.push({ label: 'harmony build', cmd: 'bash', args: ['apps/harmony/scripts/build.sh'], cwd: ROOT });
  }
  if (files.some(f => f.startsWith('apps/desktop/'))) {
    cmds.push({ label: 'desktop clippy', cmd: 'cargo', args: ['clippy', '--locked', '--features', 'smoke', '--all-targets', '--', '-D', 'warnings'], cwd: join(ROOT, 'apps/desktop') });
    cmds.push({ label: 'desktop smoke', cmd: 'node', args: ['scripts/smoke.mjs'], cwd: join(ROOT, 'apps/desktop') });
  }

  return cmds;
}

const files = withChanged ? changedFiles() : [];
const cmds = selectCommands(files);

for (const step of cmds) {
  const relCwd = step.cwd === ROOT ? '.' : step.cwd.slice(ROOT.length + 1);
  console.log(`[check] (${relCwd}) ${step.cmd} ${step.args.join(' ')}`);
  if (printOnly) continue;
  const res = spawnSync(step.cmd, step.args, { cwd: step.cwd, stdio: 'inherit' });
  if (res.status !== 0) process.exit(res.status ?? 1);
}
