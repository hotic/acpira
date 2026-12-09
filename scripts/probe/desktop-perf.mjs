#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { closeSync, createReadStream, existsSync, fsyncSync, mkdirSync, mkdtempSync, openSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { calibrateFromRuns } from './desktop-perf/calibrate.mjs';
import { runCompareCli } from './desktop-perf/compare.mjs';
import * as harness from './desktop-perf/harness.mjs';
import {
  MIN_COLD_LAUNCHES, MIN_INTERACTIVE_ROUNDS, SCHEMA_VERSION, caseKey, computeBundleFingerprint, computeSeedManifestHash,
  getScenarioCases, loadSeedManifest, validateRun,
} from './desktop-perf/schema.mjs';

const REPO = fileURLToPath(new URL('../../', import.meta.url));
const SCENARIOS = {
  'scm-drag': ['runScmDrag', () => import('./desktop-perf/scenarios/scm-drag.mjs')],
  'history-open': ['runHistoryOpen', () => import('./desktop-perf/scenarios/history-open.mjs')],
  'stream-append': ['runStreamAppend', () => import('./desktop-perf/scenarios/stream-append.mjs')],
  'stream-interact': ['runStreamInteract', () => import('./desktop-perf/scenarios/stream-interact.mjs')],
};
const USAGE = `Usage: node scripts/probe/desktop-perf.mjs <command> [options]

  run --suite <core|quick|diagnostic> --app PATH --out DIR
      [--scenario <all|scm-drag|history-open|stream-append|stream-interact>]
      [--cases CASE_ID,...] [--engine PATH] [--bundle DIR] [--variant NAME]
      [--rounds N] [--cold-launches N] [--fake-agent PATH] [--git-commit SHA] [--dirty true|false] [--keep]
  compare --base DIR --candidate DIR [--calibration DIR] [--mode <core|diagnostic>]
      [--target SCENARIO] [--scope <all|target>]
  calibrate --run-a DIR --run-b DIR --out FILE
  self-check --app PATH [--engine PATH] [--fake-agent PATH]

Core runs all cases (at least ${MIN_INTERACTIVE_ROUNDS} rounds and ${MIN_COLD_LAUNCHES} cold launches per applicable case).
Quick and diagnostic default to one round/launch; --cases also accepts SCENARIO:CASE_ID.
Compare defaults to --scope all. --scope target requires --target and gates only that scenario across all three platforms.
Use an app built with the smoke feature. --bundle fingerprints the shipped asset tree;
it does not change which frontend the app loads. Use a fresh output directory for each run.
`;

function options(args, stringKeys, booleanKeys = []) {
  const schema = Object.fromEntries([...stringKeys.map(key => [key, { type: 'string' }]),
    ...booleanKeys.map(key => [key, { type: 'boolean' }])]);
  const { values, tokens } = parseArgs({ args, options: schema, allowPositionals: false, tokens: true });
  if (new Set(tokens.map(token => token.name)).size !== tokens.length) throw new Error('Duplicate command option');
  for (const key of stringKeys) if (values[key] !== undefined && !values[key].trim()) throw new Error(`--${key} cannot be empty`);
  return values;
}

function requireOptions(args, ...keys) {
  for (const key of keys) if (!args[key]) throw new Error(`Missing required --${key}`);
}

function count(value, key, defaultValue, minimum = 1) {
  if (value === undefined) return defaultValue;
  const n = Number(value);
  if (!/^\d+$/.test(value) || !Number.isSafeInteger(n) || n < minimum) throw new Error(`--${key} must be an integer >= ${minimum}`);
  return n;
}

function appExecutable(appPath) {
  return appPath.toLowerCase().endsWith('.app') ? join(appPath, 'Contents', 'MacOS', 'Acpira') : appPath;
}

function defaultBundle(bin) {
  const dir = dirname(bin);
  const contents = dirname(dir);
  const candidates = [];
  if (basename(dir) === 'MacOS' && basename(contents) === 'Contents') candidates.push(join(contents, 'Resources', 'webview'));
  if (process.platform === 'linux') {
    candidates.push(join(basename(bin) === 'AppRun' ? join(dir, 'usr') : contents, 'lib', 'Acpira', 'webview'));
  }
  for (let path = dir; path !== dirname(path); path = dirname(path)) {
    if (existsSync(join(path, 'rust'))) candidates.push(join(path, 'dist', 'webview'));
  }
  return candidates.find(existsSync) ?? join(REPO, 'dist', 'webview');
}

async function hashBinary(path) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
}

function git(...args) {
  return execFileSync('git', args, { cwd: REPO, encoding: 'utf8', windowsHide: true, maxBuffer: 16 << 20 }).trim();
}

function selection(manifest, requested, filter, core) {
  if (requested !== 'all' && !Object.hasOwn(SCENARIOS, requested)) throw new Error(`Unknown scenario: ${requested}`);
  const candidates = getScenarioCases(manifest).filter(spec => requested === 'all' || spec.scenario === requested);
  const ids = filter?.split(',').map(id => id.trim());
  const matches = (id, spec) => id === spec.caseId || id === caseKey(spec.scenario, spec.caseId);
  for (const id of ids ?? []) if (!id || !candidates.some(spec => matches(id, spec))) throw new Error(`Unknown case for ${requested}: ${id || '(empty)'}`);
  const chosen = ids ? candidates.filter(spec => ids.some(id => matches(id, spec))) : candidates;
  if (core && chosen.length !== getScenarioCases(manifest).length) throw new Error('Core requires all cases; use quick or diagnostic for a subset');
  return chosen;
}

function writeMetadata(file, run) {
  const temp = `${file}.${randomUUID()}.tmp`;
  try {
    writeFileSync(temp, `${JSON.stringify(run, null, 2)}\n`, { flag: 'wx', flush: true });
    renameSync(temp, file);
  } finally { rmSync(temp, { force: true }); }
}

async function run(args) {
  const values = options(args, ['suite', 'scenario', 'cases', 'app', 'engine', 'bundle', 'variant', 'rounds', 'cold-launches', 'fake-agent', 'git-commit', 'dirty', 'out'], ['keep']);
  requireOptions(values, 'suite', 'app', 'out');
  if (values.dirty !== undefined && !['true', 'false'].includes(values.dirty)) throw new Error('--dirty must be true or false');
  const suite = values.suite;
  if (!['core', 'quick', 'diagnostic'].includes(suite)) throw new Error(`Unknown suite: ${suite}`);
  const core = suite === 'core', mode = core ? 'core' : 'diagnostic';
  const rounds = count(values.rounds, 'rounds', core ? MIN_INTERACTIVE_ROUNDS : 1, core ? MIN_INTERACTIVE_ROUNDS : 1);
  const coldLaunches = count(values['cold-launches'], 'cold-launches', core ? MIN_COLD_LAUNCHES : 1, core ? MIN_COLD_LAUNCHES : 1);
  const manifest = loadSeedManifest();
  const cases = selection(manifest, values.scenario ?? 'all', values.cases, core);
  const outDir = resolve(values.out);
  const appPath = resolve(values.app), enginePath = values.engine && resolve(values.engine), bin = appExecutable(appPath);
  const bundle = values.bundle ? resolve(values.bundle) : defaultBundle(bin);
  const metadata = {
    schemaVersion: SCHEMA_VERSION, platform: harness.detectPlatform(), suite, variant: values.variant ?? 'default',
    gitCommit: values['git-commit'] ?? git('rev-parse', 'HEAD'),
    dirty: values.dirty !== undefined ? values.dirty === 'true' : Boolean(git('status', '--porcelain')),
    binarySha256: await hashBinary(bin), ...(enginePath ? { engineSha256: await hashBinary(enginePath) } : {}),
    bundleHash: computeBundleFingerprint(bundle), seedManifestHash: computeSeedManifestHash(),
    envInfo: {}, clockCalibration: null, rawEnvInfo: null,
  };
  mkdirSync(outDir, { recursive: true });
  const metadataFile = join(outDir, 'run.json');
  if (existsSync(metadataFile)) throw new Error(`Run already exists in ${outDir}; choose a fresh --out directory`);
  const samplesFile = openSync(join(outDir, 'samples.jsonl'), 'wx');
  const samples = [], emitted = new Map();
  const onSample = sample => {
    const line = JSON.stringify(sample);
    if (sample?.trialId && emitted.has(sample.trialId)) {
      if (emitted.get(sample.trialId) !== line) throw new Error(`Trial changed after it was recorded: ${sample.trialId}`);
      return;
    }
    writeFileSync(samplesFile, `${line}\n`);
    fsyncSync(samplesFile);
    if (sample?.trialId) emitted.set(sample.trialId, line);
    samples.push(JSON.parse(line));
  };
  let root;
  try {
    writeMetadata(metadataFile, metadata);
    root = mkdtempSync(join(tmpdir(), 'acpira-perf-cli-'));
    const fakeAgentPath = await harness.bundleFakeAgent(join(root, 'fake-agent.mjs'), values['fake-agent']);
    const launchSession = async opts => {
      const session = await harness.launchSession({ appPath, enginePath, fakeAgentPath, outDir, ...opts, keep: values.keep });
      if (values.keep) console.error(`Kept session: ${session.root}`);
      if (metadata.clockCalibration === null) {
        const { rawEnvInfo, envInfo, clockCalibration } = session;
        Object.assign(metadata, { rawEnvInfo, envInfo, clockCalibration });
        try { writeMetadata(metadataFile, metadata); }
        catch (error) { await session.quit(); throw error; }
      }
      return session;
    };
    const ctx = { harness: { ...harness, launchSession }, launchSession, suite, mode, manifest, rounds, coldLaunches, onSample,
      appPath, enginePath, fakeAgentPath, outDir, variant: metadata.variant, keep: values.keep };
    for (const [scenario, [exportName, load]] of Object.entries(SCENARIOS)) {
      const selected = cases.filter(spec => spec.scenario === scenario);
      if (!selected.length) continue;
      const runner = (await load())[exportName];
      const result = await runner({ ...ctx, casesFilter: new Set(selected.map(spec => spec.caseId)) });
      // The callback persists each completed trial; returned rows also support standalone scenario runners.
      for await (const sample of result ?? []) onSample(sample);
    }
    const checked = validateRun(metadata, samples, { mode, cases });
    const valid = samples.filter(row => row.valid).length;
    const empty = checked.coverage.filter(row => !row.validCount);
    console.log(`${metadata.platform} ${suite}: ${valid}/${samples.length} valid samples, ${cases.length - empty.length}/${cases.length} cases covered${checked.rawValuesOnly ? ' (cold values only)' : ''} → ${outDir}`);
    for (const issue of checked.issues.slice(0, 10)) console.error(`${issue.kind}: ${issue.scenario ? `${issue.scenario}/${issue.caseId}: ` : ''}${issue.message}`);
    if (checked.issues.length > 10) console.error(`… ${checked.issues.length - 10} more validation issues`);
    if (empty.length && !core) console.error(`No valid sample for: ${empty.map(row => caseKey(row.scenario, row.caseId)).join(', ')}`);
    return checked.valid && !empty.length ? 0 : 1;
  } finally {
    closeSync(samplesFile);
    if (root && values.keep) console.error(`Kept CLI fixtures: ${root}`);
    else if (root) rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  }
}

async function selfCheck(args) {
  const values = options(args, ['app', 'engine', 'fake-agent']);
  requireOptions(values, 'app');
  const root = mkdtempSync(join(tmpdir(), 'acpira-perf-check-'));
  let session;
  try {
    const fakeAgentPath = await harness.bundleFakeAgent(join(root, 'fake-agent.mjs'), values['fake-agent']);
    session = await harness.launchSession({ appPath: values.app, enginePath: values.engine, fakeAgentPath, outDir: root });
    const { capabilities } = session.rawEnvInfo;
    const report = { envInfo: session.envInfo, clockCalibration: session.clockCalibration, capabilities, trace: null, screenshot: false };
    const failures = [];
    if (!session.envInfo.unoccluded) failures.push('The desktop window is occluded');
    if (!capabilities.globalInput) failures.push(`Global input unavailable (${capabilities.globalInputDetail})`);
    if (!capabilities.screenshot) failures.push('Window screenshot unavailable');
    else try {
      await session.screenshot('self-check.png');
      report.screenshot = true;
    } catch (error) { failures.push(error.message); }
    try {
      // Demand actual paints on idle desktops whose native frame clock only runs when the window changes.
      await session.eval(`(() => {
        const dot = document.createElement('div');
        Object.assign(dot.style, { position: 'fixed', top: '120px', left: '30px', width: '8px', height: '8px', background: 'red', zIndex: 99999 });
        document.body.append(dot);
        let frame;
        const tick = time => { dot.style.left = (30 + time % 230) + 'px'; frame = requestAnimationFrame(tick); };
        frame = requestAnimationFrame(tick);
        window.__perfStopSelfCheck = () => { cancelAnimationFrame(frame); dot.remove(); };
      })()`);
      const { traceId } = await session.traceStart();
      await harness.sleep(300);
      const trace = await session.traceStop(traceId);
      const metrics = harness.traceToPresentationMetrics(trace, session.envInfo.refreshHz);
      report.trace = { kind: trace.kind, error: trace.error, ...metrics };
      if (trace.error || !metrics.frameCount) failures.push(`Native trace has no usable evidence (${trace.error ?? 'no frame intervals'})`);
    } catch (error) { failures.push(error.message); }
    finally { await session.eval('window.__perfStopSelfCheck?.()').catch(() => {}); }
    console.log(JSON.stringify(report, null, 2));
    for (const failure of failures) console.error(failure);
    return failures.length ? 1 : 0;
  } finally {
    try { await session?.quit(); }
    finally { rmSync(root, { recursive: true, force: true, maxRetries: 3 }); }
  }
}

async function main([command, ...args]) {
  if (!command || ['--help', '-h'].includes(command) || args.includes('--help')) {
    console.log(USAGE.trimEnd());
    return 0;
  }
  switch (command) {
    case 'run': return run(args);
    case 'compare': return runCompareCli(args);
    case 'calibrate': {
      const values = options(args, ['run-a', 'run-b', 'out']);
      requireOptions(values, 'run-a', 'run-b', 'out');
      const calibration = calibrateFromRuns({ runADir: values['run-a'], runBDir: values['run-b'], outFile: values.out });
      console.log(`${calibration.platform}: locked ${Object.keys(calibration.metrics).length} metrics from at least ${calibration.pairCount} pairs per case → ${resolve(values.out)}`);
      return 0;
    }
    case 'self-check': return selfCheck(args);
    default: throw new Error(`Unknown command: ${command}; use --help`);
  }
}

try { process.exitCode = await main(process.argv.slice(2)); }
catch (error) { console.error(`desktop-perf: ${error.message}`); process.exitCode = 2; }
