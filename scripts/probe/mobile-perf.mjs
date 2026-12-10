#!/usr/bin/env node
import { execFileSync, spawnSync } from 'node:child_process';
import { closeSync, existsSync, fsyncSync, mkdirSync, openSync, writeFileSync } from 'node:fs';
import { arch, hostname, platform as osPlatform, release } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { calibrateFromRuns } from './mobile-perf/calibrate.mjs';
import { compareRuns, formatComparison } from './mobile-perf/compare.mjs';
import { defaultEngineBinary, defaultFakeAgent } from './mobile-perf/engine.mjs';
import { runAndroidSuite } from './mobile-perf/android.mjs';
import { runHarmonySuite } from './mobile-perf/harmony.mjs';
import { runIosSuite } from './mobile-perf/ios.mjs';
import {
  MIN_ROUNDS, PLATFORMS, SCHEMA_VERSION, computeSeedManifestHash, getMobileScenarioCases, sha256File, validateRun,
} from './mobile-perf/schema.mjs';

const REPO = fileURLToPath(new URL('../../', import.meta.url));
const RUNNERS = { ios: runIosSuite, android: runAndroidSuite, harmony: runHarmonySuite };

const USAGE = `Usage: node scripts/probe/mobile-perf.mjs <command> [options]

  run --platform <ios|android|harmony|all> --out DIR
      [--suite <core|quick|diagnostic>] [--scenario <all|stream-append|stream-interact|history-open|session-list>]
      [--cases CASE_ID,...] [--rounds N] [--repo PATH] [--engine PATH] [--fake-agent PATH] [--variant NAME]
  calibrate --run-a DIR --run-b DIR --out FILE
  compare --base DIR --candidate DIR [--calibration DIR] [--mode <core|diagnostic>]
      [--platform <all|ios|android|harmony>] [--scenario <all|...>]
`;

function git(cwd, ...args) {
  return execFileSync('git', args, { cwd, encoding: 'utf8', maxBuffer: 8 << 20 }).trim();
}

const runtimeTagCache = new Map();

function probeVersion(cmd, args, pattern, fallback) {
  try {
    const res = spawnSync(cmd, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    const combined = `${res.stdout ?? ''}\n${res.stderr ?? ''}`;
    const m = combined.match(pattern);
    if (m?.[1]) return m[1];
  } catch {}
  return fallback;
}

function runtimeTag(plat) {
  if (runtimeTagCache.has(plat)) return runtimeTagCache.get(plat);
  let tag;
  if (plat === 'ios') {
    const ver = probeVersion('swift', ['--version'], /Swift version (\d+(?:\.\d+)*)/i, 'unknown');
    tag = `swift-${ver}-release-host-acpira-ws`;
  } else if (plat === 'android') {
    const ver = probeVersion('java', ['-version'], /version "([^"]+)"/i, 'unknown');
    tag = `jvm-${ver}-kotlin-okhttp-acpira-ws`;
  } else {
    tag = `node-${process.version.replace(/^v/, '')}-arkts-transpiled-acpira-ws`;
  }
  runtimeTagCache.set(plat, tag);
  return tag;
}

function selectCases(scenario, filter) {
  const all = getMobileScenarioCases();
  const byScenario = scenario === 'all' ? all : all.filter(c => c.scenario === scenario);
  if (!byScenario.length) throw new Error(`Unknown scenario: ${scenario}`);
  if (!filter) return byScenario;
  const ids = filter.split(',').map(s => s.trim()).filter(Boolean);
  const chosen = byScenario.filter(c => ids.includes(c.caseId) || ids.includes(`${c.scenario}:${c.caseId}`));
  if (!chosen.length) throw new Error(`No cases matched --cases ${filter}`);
  return chosen;
}

async function cmdRun(argv) {
  const { values } = parseArgs({
    args: argv,
    options: {
      platform: { type: 'string' },
      out: { type: 'string' },
      suite: { type: 'string' },
      scenario: { type: 'string' },
      cases: { type: 'string' },
      rounds: { type: 'string' },
      repo: { type: 'string' },
      engine: { type: 'string' },
      'fake-agent': { type: 'string' },
      variant: { type: 'string' },
    },
  });
  if (!values.platform || !values.out) throw new Error('Missing --platform or --out');
  const targets = values.platform === 'all' ? [...PLATFORMS] : values.platform.split(',').map(s => s.trim());
  for (const p of targets) if (!PLATFORMS.includes(p)) throw new Error(`Unknown platform: ${p}`);
  const suite = values.suite ?? 'core';
  const rounds = values.rounds ? Number(values.rounds) : (suite === 'core' ? MIN_ROUNDS : 1);
  const repoRoot = values.repo ? resolve(values.repo) : REPO;
  const engineBin = values.engine ? resolve(values.engine) : defaultEngineBinary();
  const fakeAgentPath = values['fake-agent'] ? resolve(values['fake-agent']) : defaultFakeAgent(repoRoot);
  const cases = selectCases(values.scenario ?? 'all', values.cases);
  const outRoot = resolve(values.out);

  let exitCode = 0;
  for (const plat of targets) {
    const outDir = targets.length === 1 ? outRoot : join(outRoot, plat);
    mkdirSync(outDir, { recursive: true });
    const runFile = join(outDir, 'run.json');
    if (existsSync(runFile)) throw new Error(`Run already exists in ${outDir}; pick a fresh --out`);

    const metadata = {
      schemaVersion: SCHEMA_VERSION,
      platform: plat,
      suite,
      variant: values.variant ?? 'default',
      gitCommit: git(repoRoot, 'rev-parse', 'HEAD'),
      dirty: Boolean(git(repoRoot, 'status', '--porcelain')),
      engineSha256: sha256File(engineBin),
      seedManifestHash: computeSeedManifestHash(),
      envInfo: {
        referenceMachine: `${hostname()}-${arch()}`,
        os: `${osPlatform()}-${release()}`,
        runtime: runtimeTag(plat),
      },
    };
    writeFileSync(runFile, `${JSON.stringify(metadata, null, 2)}\n`);

    const fd = openSync(join(outDir, 'samples.jsonl'), 'wx');
    const samples = [];
    const onSample = sample => {
      const line = JSON.stringify(sample);
      writeFileSync(fd, `${line}\n`);
      fsyncSync(fd);
      samples.push(sample);
    };

    try {
      await RUNNERS[plat]({ repoRoot, engineBin, fakeAgentPath, cases, rounds, onSample });
    } finally {
      closeSync(fd);
    }

    const checked = validateRun(metadata, samples, { mode: suite === 'core' ? 'core' : 'diagnostic', cases });
    const fails = checked.issues.filter(i => i.kind === 'fail');
    console.log(`${plat} ${suite}: ${samples.filter(s => s.valid).length}/${samples.length} valid samples, ${fails.length} assertion failure(s) -> ${outDir}`);
    for (const issue of checked.issues.slice(0, 12)) {
      console.error(`  [${issue.kind}] ${issue.scenario ?? ''}/${issue.caseId ?? ''}: ${issue.message}`);
    }
    if (!checked.valid && suite === 'core') exitCode = 1;
  }
  return exitCode;
}

function cmdCalibrate(argv) {
  const { values } = parseArgs({
    args: argv,
    options: {
      'run-a': { type: 'string' },
      'run-b': { type: 'string' },
      out: { type: 'string' },
      'allow-baseline-fails': { type: 'string' },
    },
  });
  const allowedBaselineAssertions = (values['allow-baseline-fails'] ?? '')
    .split(',').map(s => s.trim()).filter(Boolean);
  const cal = calibrateFromRuns({
    runADir: values['run-a'],
    runBDir: values['run-b'],
    outFile: values.out,
    allowedBaselineAssertions,
  });
  console.log(`${cal.platform}: locked ${Object.keys(cal.metrics).length} metrics from ${cal.pairCount} pairs/case -> ${resolve(values.out)}`);
  return 0;
}

function cmdCompare(argv) {
  const { values } = parseArgs({
    args: argv,
    options: {
      base: { type: 'string' },
      candidate: { type: 'string' },
      calibration: { type: 'string' },
      mode: { type: 'string' },
      platform: { type: 'string' },
      scenario: { type: 'string' },
    },
  });
  const report = compareRuns({
    baseDir: values.base,
    candidateDir: values.candidate,
    calibrationDir: values.calibration,
    mode: values.mode ?? 'core',
    platform: values.platform ?? 'all',
    scenario: values.scenario ?? 'all',
  });
  process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  process.stderr.write(`${formatComparison(report)}\n`);
  return report.recommendation === 'adopt' ? 0 : 1;
}

async function main([command, ...args]) {
  if (!command || ['--help', '-h'].includes(command)) {
    console.log(USAGE.trimEnd());
    return 0;
  }
  if (command === 'run') return cmdRun(args);
  if (command === 'calibrate') return cmdCalibrate(args);
  if (command === 'compare') return cmdCompare(args);
  throw new Error(`Unknown command: ${command}`);
}

try {
  process.exitCode = await main(process.argv.slice(2));
} catch (error) {
  console.error(`mobile-perf: ${error.message}`);
  process.exitCode = 2;
}
