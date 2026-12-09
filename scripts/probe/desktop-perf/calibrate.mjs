import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import {
  MIN_COLD_LAUNCHES, MIN_INTERACTIVE_ROUNDS, SCHEMA_VERSION, caseKey, getScenarioCases, metricValue,
  validateCalibration, validateRun,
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

function validateAndGroup({ run, samples, dir }, cases) {
  const checked = validateRun(run, samples, { scope: 'shared', cases });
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

// Match the comparator's experience budgets. Bytes and history stage timings have relative regression guardrails only.
function policy(metric, hz) {
  if (metric.endsWith('slowFrameRatio')) return { minMeaningful: 0.025, regressionRelative: 0.10, budget: 0.10 };
  if (metric.endsWith('Bytes')) return { minMeaningful: 2048, regressionRelative: 0.05 };
  if (metric === 'stageTimings.splitterLagP95Px') return { minMeaningful: 4, regressionRelative: 0.10 };
  if (metric.startsWith('stageTimings.')) return { minMeaningful: 12, regressionRelative: 0.05 };
  const frame = 1000 / hz;
  const budget = metric.endsWith('p95Ms') ? 2 * frame : metric.endsWith('p99Ms') ? 3 * frame : 6 * frame;
  return { minMeaningful: frame * 0.25, regressionRelative: 0.05, budget };
}

function p95(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const i = (sorted.length - 1) * 0.95;
  const lo = Math.floor(i);
  return sorted[lo] + (sorted[Math.ceil(i)] - sorted[lo]) * (i - lo);
}

export function calibrateFromRuns({ runADir, runBDir, outFile }) {
  if (!runADir || !runBDir || !outFile) throw new Error('Two run directories and an output calibration file are required');
  if (realpathSync(runADir) === realpathSync(runBDir)) throw new Error('A/A needs two independent run directories');
  const a = load(runADir), b = load(runBDir);
  const cases = getScenarioCases().filter(spec => {
    const key = caseKey(spec.scenario, spec.caseId);
    return a.measured.has(key) && b.measured.has(key);
  });
  if (!cases.length) throw new Error('No shared A/A cases');
  const aGroups = validateAndGroup(a, cases), bGroups = validateAndGroup(b, cases);
  for (const key of ['platform', 'gitCommit', 'dirty', 'binarySha256', 'engineSha256', 'seedManifestHash', 'bundleHash']) {
    if (a.run[key] !== b.run[key]) throw new Error(`A/A run metadata differs: ${key}`);
  }
  const env = a.run.envInfo, otherEnv = b.run.envInfo;
  for (const key of ['referenceMachine', 'os', 'webview', 'gpu', 'gpuDriver', 'power', 'dpi', 'displayServer', 'inputAdapter', 'presentationTracer']) {
    if (env[key] !== otherEnv[key]) throw new Error(`A/A environment differs: ${key}`);
  }
  const refreshHz = env.refreshHz;
  if (!(Number.isFinite(refreshHz) && refreshHz > 0 && Number.isFinite(otherEnv.refreshHz))
    || Math.abs(refreshHz - otherEnv.refreshHz) > 0.5
    || env.window?.width !== otherEnv.window?.width || env.window?.height !== otherEnv.window?.height) {
    throw new Error('A/A requires matching refresh rates and logical window sizes');
  }

  const metrics = {}, casePairCounts = {};
  for (const spec of cases) {
    const key = caseKey(spec.scenario, spec.caseId);
    const first = aGroups.get(key), second = bGroups.get(key);
    const pairs = [...first].filter(([id]) => second.has(id)).map(([id, sample]) => [sample, second.get(id)]);
    if (pairs.length !== first.size || pairs.length !== second.size) {
      throw new Error(`${key}: A/A runs must have matching valid pair IDs`);
    }
    const minimum = spec.cold ? MIN_COLD_LAUNCHES : MIN_INTERACTIVE_ROUNDS;
    if (pairs.length < minimum) throw new Error(`${key}: need ${minimum} independent A/A pairs (found ${pairs.length})`);
    if (pairs.some(([x, y]) => x.presentationMetrics.source !== y.presentationMetrics.source
      || x.presentationMetrics.timeBasis !== y.presentationMetrics.timeBasis || (spec.cold && x.fileCache !== y.fileCache))) {
      throw new Error(`${key}: paired presentation sources, time bases or file-cache states differ`);
    }
    casePairCounts[key] = pairs.length;
    for (const metric of spec.metrics) {
      const values = pairs.map(([x, y]) => [metricValue(x, metric), metricValue(y, metric)]);
      // Use the worst case-level noise estimate: a large cold case must not drown out an interactive case.
      const noiseFloor = Math.max(metrics[metric]?.noiseFloor ?? 0, p95(values.map(([x, y]) => Math.abs(y - x))));
      const thresholds = policy(metric, refreshHz);
      metrics[metric] = { ...thresholds, noiseFloor, regressionAbsolute: thresholds.minMeaningful };
    }
  }
  const calibration = {
    schemaVersion: SCHEMA_VERSION, platform: a.run.platform, locked: true, referenceMachine: env.referenceMachine,
    seedManifestHash: a.run.seedManifestHash, gitCommit: a.run.gitCommit, binarySha256: a.run.binarySha256,
    bundleHash: a.run.bundleHash, refreshHz, pairCount: Math.min(...Object.values(casePairCounts)), casePairCounts, metrics,
  };
  const checked = validateCalibration(calibration, { platform: a.run.platform, run: a.run, metrics: cases.flatMap(spec => spec.metrics) });
  if (!checked.valid) throw new Error(checked.errors.join('; '));
  mkdirSync(dirname(outFile), { recursive: true });
  writeFileSync(outFile, `${JSON.stringify(calibration, null, 2)}\n`, { flag: 'wx' });
  return calibration;
}
