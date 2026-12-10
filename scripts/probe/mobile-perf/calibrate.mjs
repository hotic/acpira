import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import {
  MIN_ROUNDS, SCHEMA_VERSION, caseKey, getMobileScenarioCases, metricValue, validateCalibration, validateRun,
} from './schema.mjs';

function load(dir) {
  const run = JSON.parse(readFileSync(join(dir, 'run.json'), 'utf8'));
  const samples = readFileSync(join(dir, 'samples.jsonl'), 'utf8').split(/\r?\n/).flatMap((line, i) => {
    if (!line.trim()) return [];
    try { return [JSON.parse(line)]; }
    catch (error) { throw new Error(`Malformed samples.jsonl line ${i + 1} in ${dir}`, { cause: error }); }
  });
  return { run, samples, dir, measured: new Set(samples.map(sample => caseKey(sample?.scenario, sample?.caseId))) };
}

function validateAndGroup({ run, samples, dir }, cases, allowedFailedAssertions) {
  const checked = validateRun(run, samples, { mode: 'core', cases, allowedFailedAssertions });
  if (!checked.valid) throw new Error(`${dir}: ${checked.issues[0].message}`);
  const groups = new Map();
  for (const sample of samples) {
    if (!sample.valid) continue;
    const key = caseKey(sample.scenario, sample.caseId);
    if (!groups.has(key)) groups.set(key, new Map());
    groups.get(key).set(sample.pairId, sample);
  }
  return groups;
}

function policy(metric) {
  if (metric.endsWith('Bytes')) return { minMeaningful: 2048, regressionRelative: 0.05 };
  if (metric.endsWith('TotalMs') || metric.endsWith('coldOpenMs') || metric.endsWith('warmSwitchMs')) {
    return { minMeaningful: 2.0, regressionRelative: 0.08 };
  }
  return { minMeaningful: 0.25, regressionRelative: 0.10 };
}

function p95(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const i = (sorted.length - 1) * 0.95;
  const lo = Math.floor(i);
  return sorted[lo] + (sorted[Math.ceil(i)] - sorted[lo]) * (i - lo);
}

export function calibrateFromRuns({ runADir, runBDir, outFile, allowedBaselineAssertions = [] }) {
  if (!runADir || !runBDir || !outFile) throw new Error('Two run directories and an output calibration file are required');
  if (realpathSync(runADir) === realpathSync(runBDir)) throw new Error('A/A needs two independent run directories');
  const a = load(runADir);
  const b = load(runBDir);
  const cases = getMobileScenarioCases().filter(spec => {
    const key = caseKey(spec.scenario, spec.caseId);
    return a.measured.has(key) && b.measured.has(key);
  });
  if (!cases.length) throw new Error('No shared A/A cases');
  const aGroups = validateAndGroup(a, cases, allowedBaselineAssertions);
  const bGroups = validateAndGroup(b, cases, allowedBaselineAssertions);
  if (a.run.dirty || b.run.dirty) throw new Error('A/A calibration requires clean working trees (dirty=false)');
  const aTrialIds = new Set(a.samples.map(s => s?.trialId).filter(Boolean));
  for (const sample of b.samples) {
    if (sample?.trialId && aTrialIds.has(sample.trialId)) {
      throw new Error(`A/A run A and run B share duplicate trialId: ${sample.trialId}`);
    }
  }
  for (const key of ['platform', 'gitCommit', 'dirty', 'engineSha256', 'seedManifestHash']) {
    if (a.run[key] !== b.run[key]) throw new Error(`A/A run metadata differs: ${key}`);
  }
  for (const key of ['referenceMachine', 'os', 'runtime']) {
    if (a.run.envInfo?.[key] !== b.run.envInfo?.[key]) throw new Error(`A/A environment differs: ${key}`);
  }

  const metrics = {};
  const casePairCounts = {};
  for (const spec of cases) {
    const key = caseKey(spec.scenario, spec.caseId);
    const first = aGroups.get(key);
    const second = bGroups.get(key);
    const pairs = [...first].filter(([id]) => second.has(id)).map(([id, sample]) => [sample, second.get(id)]);
    if (pairs.length !== first.size || pairs.length !== second.size || pairs.length < MIN_ROUNDS) {
      throw new Error(`${key}: need at least ${MIN_ROUNDS} matching valid A/A pairs (found ${pairs.length})`);
    }
    casePairCounts[key] = pairs.length;
    for (const metric of spec.metrics) {
      const diffs = pairs.map(([x, y]) => Math.abs(metricValue(y, metric) - metricValue(x, metric)));
      const noiseFloor = Math.max(metrics[metric]?.noiseFloor ?? 0, p95(diffs));
      const thresholds = policy(metric);
      metrics[metric] = { ...thresholds, noiseFloor, regressionAbsolute: thresholds.minMeaningful };
    }
  }

  const calibration = {
    schemaVersion: SCHEMA_VERSION,
    platform: a.run.platform,
    locked: true,
    referenceMachine: a.run.envInfo.referenceMachine,
    os: a.run.envInfo.os,
    runtime: a.run.envInfo.runtime,
    seedManifestHash: a.run.seedManifestHash,
    gitCommit: a.run.gitCommit,
    engineSha256: a.run.engineSha256,
    pairCount: Math.min(...Object.values(casePairCounts)),
    casePairCounts,
    allowedBaselineAssertions: [...allowedBaselineAssertions],
    metrics,
  };
  const checked = validateCalibration(calibration, {
    platform: a.run.platform,
    run: a.run,
    metrics: cases.flatMap(s => s.metrics),
    cases,
  });
  if (!checked.valid) throw new Error(checked.errors.join('; '));
  mkdirSync(dirname(outFile), { recursive: true });
  writeFileSync(outFile, `${JSON.stringify(calibration, null, 2)}\n`, { flag: 'wx' });
  return calibration;
}
