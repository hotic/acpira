import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import {
  MIN_ROUNDS, PLATFORMS, SCHEMA_VERSION, caseKey, computeSeedManifestHash,
  getMobileScenarioCases, metricValue, validateCalibration, validateRun,
} from './schema.mjs';

const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'));
const byString = (a, b) => a < b ? -1 : a > b ? 1 : 0;
const severity = ['fail', 'invalid', 'missing', 'regressed', 'noise', 'improved'];
const firstStatus = (issues) => severity.find(status => issues.some(issue => issue.kind === status));
const ordered = (values) => [...values].sort((a, b) => a - b);

function quantile(sorted, q) {
  const at = (sorted.length - 1) * q;
  const lo = Math.floor(at);
  return sorted[lo] + (sorted[Math.ceil(at)] - sorted[lo]) * (at - lo);
}

const median = (values) => quantile(ordered(values), 0.5);

function readRuns(root) {
  const data = new Map();
  const globalIssues = [];
  if (!existsSync(root)) return { data, globalIssues };
  const dirs = [root, ...readdirSync(root, { withFileTypes: true }).filter(d => d.isDirectory()).map(d => join(root, d.name))];
  const canonical = new Map(PLATFORMS.map(platform => [join(root, platform), platform]));
  for (const dir of dirs) {
    const expected = canonical.get(dir);
    const file = join(dir, 'run.json');
    if (!existsSync(file)) continue;
    let platform = expected;
    try {
      const run = readJson(file);
      platform ??= run?.platform;
      if (!PLATFORMS.includes(platform)) throw new Error('No supported mobile platform tag');
      if (data.has(platform)) throw new Error(`More than one run tagged ${platform}`);
      if (run?.platform !== platform) throw new Error(`Declared platform does not match ${platform}`);
      const sampleFile = join(dir, 'samples.jsonl');
      if (!existsSync(sampleFile)) {
        data.set(platform, { run, issues: [{ kind: 'missing', message: `${sampleFile} is absent` }] });
        continue;
      }
      const samples = readFileSync(sampleFile, 'utf8').split(/\r?\n/).flatMap((line, i) => {
        if (!line.trim()) return [];
        try { return [JSON.parse(line)]; }
        catch { throw new Error(`Malformed samples.jsonl line ${i + 1}`); }
      });
      data.set(platform, { run, samples, issues: [] });
    } catch (error) {
      const issue = { kind: 'invalid', message: `${dir}: ${error.message}` };
      if (PLATFORMS.includes(platform)) {
        const entry = data.get(platform) ?? { issues: [] };
        entry.issues.push(issue);
        data.set(platform, entry);
      } else {
        globalIssues.push(issue);
      }
    }
  }
  return { data, globalIssues };
}

function loadCalibration(root, platform) {
  if (!root) return undefined;
  const nested = join(root, platform, 'calibration.json');
  const flat = join(root, `${platform}.json`);
  if (existsSync(nested)) return readJson(nested);
  if (existsSync(flat)) return readJson(flat);
  if (existsSync(root) && root.endsWith('.json')) {
    const c = readJson(root);
    return c.platform === platform ? c : undefined;
  }
  const single = join(root, 'calibration.json');
  if (!existsSync(single)) return undefined;
  const calibration = readJson(single);
  return calibration.platform === platform ? calibration : undefined;
}

function defaultTolerance(metric) {
  if (metric.endsWith('Bytes')) return { noiseFloor: 1024, minMeaningful: 2048, regressionAbsolute: 2048, regressionRelative: 0.05 };
  if (metric.endsWith('TotalMs') || metric.endsWith('coldOpenMs') || metric.endsWith('warmSwitchMs')) {
    return { noiseFloor: 1.5, minMeaningful: 2.0, regressionAbsolute: 2.0, regressionRelative: 0.08 };
  }
  return { noiseFloor: 0.2, minMeaningful: 0.25, regressionAbsolute: 0.25, regressionRelative: 0.10 };
}

/** Seeded paired-block bootstrap over independent rounds (2000 resamples). */
function measure(pairs, metric, thresholds) {
  const base = pairs.map(([a]) => metricValue(a, metric));
  const candidate = pairs.map(([, b]) => metricValue(b, metric));
  const diff = base.map((a, i) => candidate[i] - a);
  const baseValue = median(base);
  const candidateValue = median(candidate);
  const delta = median(diff);
  const range = [];
  const indexes = Array(pairs.length);
  let state = 0xc17dbad9;
  const resamples = diff.every(value => value === diff[0]) ? 0 : 2000;
  for (let n = 0; n < resamples; n++) {
    for (let i = 0; i < indexes.length; i++) {
      state ^= state << 13;
      state ^= state >>> 17;
      state ^= state << 5;
      indexes[i] = Math.floor((state >>> 0) / 0x100000000 * indexes.length);
    }
    range.push(median(indexes.map(i => diff[i])));
  }
  range.sort((a, b) => a - b);
  const ci95 = resamples ? [quantile(range, 0.025), quantile(range, 0.975)] : [delta, delta];
  const regressionLimit = Math.max(thresholds.noiseFloor, thresholds.regressionAbsolute, baseValue * thresholds.regressionRelative);
  const improvementLimit = Math.max(thresholds.noiseFloor, thresholds.minMeaningful);
  const status = ci95[0] > regressionLimit ? 'regressed' : ci95[1] < -improvementLimit ? 'improved' : 'noise';
  const pct = baseValue > 0 ? ((candidateValue - baseValue) / baseValue) * 100 : 0;
  return {
    baseValue, candidateValue, delta, pct, ci95, regressionLimit, improvementLimit, status,
    guardrailProven: ci95[1] <= regressionLimit,
  };
}

function groupSamples(samples) {
  const map = new Map();
  for (const sample of samples ?? []) {
    if (sample?.valid !== true) continue;
    const key = caseKey(sample.scenario, sample.caseId);
    const group = map.get(key) ?? new Map();
    group.set(sample.pairId, sample);
    map.set(key, group);
  }
  return map;
}

function comparePlatform(platform, base, candidate, { mode, calibrationDir, selectedCases, metrics }) {
  const issues = [];
  let calibration;
  try {
    calibration = loadCalibration(calibrationDir, platform);
    if (calibrationDir && calibration === undefined) {
      issues.push({ kind: 'invalid', message: `Missing locked calibration for ${platform} in ${calibrationDir}` });
    } else if (calibration !== undefined) {
      const checked = validateCalibration(calibration, { platform, run: base?.run, metrics, cases: selectedCases });
      issues.push(...checked.errors.map(message => ({ kind: 'invalid', message })));
    }
  } catch (error) {
    issues.push({ kind: 'invalid', message: error.message });
  }
  const baseAllowedFails = Array.isArray(calibration?.allowedBaselineAssertions) ? calibration.allowedBaselineAssertions : [];
  for (const [side, entry] of [['base', base], ['candidate', candidate]]) {
    if (!entry) {
      issues.push({ side, kind: 'missing', message: `${side} run absent` });
      continue;
    }
    issues.push(...entry.issues.map(issue => ({ side, ...issue })));
    if (entry.samples) {
      // Candidate runs NEVER inherit baseline assertion allowances: every correctness assertion must pass on candidate.
      const validation = validateRun(entry.run, entry.samples, {
        mode,
        cases: selectedCases,
        allowedFailedAssertions: side === 'base' ? baseAllowedFails : [],
      });
      issues.push(...validation.issues.map(issue => ({ side, ...issue })));
    }
  }
  if (base?.run && candidate?.run) {
    if (base.run.seedManifestHash !== candidate.run.seedManifestHash) {
      issues.push({ kind: 'invalid', message: 'A/B fixture manifests differ' });
    }
    if (mode === 'core') {
      if (base.run.engineSha256 !== candidate.run.engineSha256) {
        issues.push({ kind: 'invalid', message: 'A/B engine binaries differ (engineSha256 mismatch)' });
      }
      for (const key of ['referenceMachine', 'os', 'runtime']) {
        if (base.run.envInfo?.[key] !== candidate.run.envInfo?.[key]) {
          issues.push({ kind: 'invalid', message: `Incomparable A/B environment: ${key}` });
        }
      }
    }
  }

  const baseGroups = groupSamples(base?.samples);
  const candidateGroups = groupSamples(candidate?.samples);
  const cases = [];
  const globalIssues = issues.filter(issue => !issue.scenario || !issue.caseId);

  for (const spec of selectedCases) {
    const { scenario, caseId, primaryMetric } = spec;
    const key = caseKey(scenario, caseId);
    const a = baseGroups.get(key) ?? new Map();
    const b = candidateGroups.get(key) ?? new Map();
    const caseIssues = issues.filter(issue => issue.scenario === scenario && issue.caseId === caseId);
    const row = { scenario, caseId, primaryMetric, pairCount: 0, metrics: {}, issues: caseIssues };
    cases.push(row);
    row.status = firstStatus([...globalIssues, ...caseIssues]);
    if (row.status) continue;

    const pairedIds = [...a.keys()].filter(id => b.has(id)).sort(byString);
    row.pairCount = pairedIds.length;
    if (pairedIds.length < (mode === 'core' ? MIN_ROUNDS : 1) || pairedIds.length !== a.size || pairedIds.length !== b.size) {
      row.status = 'missing';
      caseIssues.push({ kind: 'missing', message: 'Need matching valid independent A/B pairs for every round' });
      continue;
    }
    const pairs = pairedIds.map(id => [a.get(id), b.get(id)]);
    for (const metric of spec.metrics) {
      row.metrics[metric] = measure(pairs, metric, { ...defaultTolerance(metric), ...calibration?.metrics[metric] });
    }
    row.guardrailsProven = Object.values(row.metrics).every(m => m.guardrailProven);
    // A case is improved ONLY when its primary metric statistically beats noise AND all guardrails are proven.
    row.status = Object.values(row.metrics).some(m => m.status === 'regressed') ? 'regressed'
      : row.guardrailsProven && row.metrics[primaryMetric].status === 'improved' ? 'improved' : 'noise';
  }

  const scenarios = Object.fromEntries([...new Set(selectedCases.map(spec => spec.scenario))].map(scenario => {
    const group = cases.filter(row => row.scenario === scenario);
    const highest = severity.slice(0, 4).find(status => group.some(row => row.status === status));
    const guardrailsProven = group.every(row => row.guardrailsProven === true);
    return [scenario, {
      status: highest ?? (guardrailsProven && group.some(row => row.status === 'improved') ? 'improved' : 'noise'),
      guardrailsProven,
    }];
  }));

  return { platform, calibration: calibration ? 'locked-aa' : 'conservative-defaults', issues, scenarios, cases };
}

export function compareRuns({ baseDir, candidateDir, calibrationDir, mode = 'core', platform = 'all', scenario = 'all' } = {}) {
  const allCases = getMobileScenarioCases();
  const selectedCases = scenario === 'all' ? allCases : allCases.filter(c => c.scenario === scenario);
  if (!selectedCases.length) throw new Error(`Unknown scenario: ${scenario}`);
  const targetPlatforms = platform === 'all' ? [...PLATFORMS] : platform.split(',').map(s => s.trim());
  for (const p of targetPlatforms) {
    if (!PLATFORMS.includes(p)) throw new Error(`Unknown platform: ${p}`);
  }
  const metrics = [...new Set(selectedCases.flatMap(spec => spec.metrics))];
  const base = readRuns(resolve(baseDir));
  const candidate = readRuns(resolve(candidateDir));
  const manifestHash = computeSeedManifestHash();
  const issues = [...base.globalIssues.map(i => ({ side: 'base', ...i })), ...candidate.globalIssues.map(i => ({ side: 'candidate', ...i }))];
  if (mode === 'core') {
    for (const [side, { data }] of [['base', base], ['candidate', candidate]]) {
      const commits = new Set();
      for (const p of targetPlatforms) {
        const run = data.get(p)?.run;
        if (run && run.seedManifestHash !== manifestHash) {
          issues.push({ side, kind: 'invalid', message: `${p}: seedManifestHash does not match manifest` });
        }
        if (run?.gitCommit) commits.add(run.gitCommit);
      }
      if (targetPlatforms.length > 1 && commits.size > 1) {
        issues.push({ side, kind: 'invalid', message: `${side} mixes different gitCommit hashes across platforms` });
      }
    }
  }
  const platforms = Object.fromEntries(targetPlatforms.map(p => [
    p,
    comparePlatform(p, base.data.get(p), candidate.data.get(p), { mode, calibrationDir, selectedCases, metrics }),
  ]));
  const reports = Object.values(platforms);
  const missingPlatform = targetPlatforms.some(p => !base.data.has(p) || !candidate.data.has(p));
  const allStatuses = [
    ...issues.map(i => i.kind),
    ...reports.flatMap(r => [...r.issues.map(i => i.kind), ...Object.values(r.scenarios).map(s => s.status)]),
  ];
  const scenarioNames = [...new Set(selectedCases.map(spec => spec.scenario))];
  const sharedScenarioImproved = scenarioNames.some(sc => reports.every(r => r.scenarios[sc]?.status === 'improved'));
  const allCalibrated = reports.every(r => r.calibration === 'locked-aa');
  const proven = reports.every(r => r.cases.every(c => c.guardrailsProven === true));
  let verdict = missingPlatform ? 'missing' : severity.slice(0, 4).find(status => allStatuses.includes(status));
  verdict ??= proven && sharedScenarioImproved && (mode !== 'core' || allCalibrated) ? 'improved' : 'noise';
  const recommendation = mode !== 'core'
    ? ({ missing: 'missing', invalid: 'invalid', fail: 'reject', regressed: 'reject', improved: 'observe', noise: 'observe' }[verdict])
    : ({ missing: 'missing', invalid: 'invalid', fail: 'reject', regressed: 'reject', improved: 'adopt', noise: 'unproven' }[verdict]);
  return { schemaVersion: SCHEMA_VERSION, mode, targetPlatforms, verdict, recommendation, issues, platforms };
}

export function formatComparison(report) {
  const lines = [];
  for (const [platform, result] of Object.entries(report.platforms)) {
    lines.push(`=== ${platform.toUpperCase()} (${result.calibration}) ===`);
    for (const row of result.cases) {
      const m = row.metrics[row.primaryMetric];
      const summary = m
        ? `${row.primaryMetric}: ${m.baseValue.toFixed(2)} -> ${m.candidateValue.toFixed(2)} (${m.pct >= 0 ? '+' : ''}${m.pct.toFixed(1)}%, CI95 [${m.ci95[0].toFixed(2)}, ${m.ci95[1].toFixed(2)}])`
        : row.issues[0]?.message ?? row.status;
      lines.push(`  [${row.status.padEnd(9)}] ${row.scenario}/${row.caseId}  ${summary}`);
      for (const [name, stat] of Object.entries(row.metrics)) {
        if (name === row.primaryMetric) continue;
        if (stat.status !== 'noise' || name.endsWith('Bytes')) {
          lines.push(`      ${stat.status.padEnd(9)} ${name}: ${stat.baseValue.toFixed(2)} -> ${stat.candidateValue.toFixed(2)} (${stat.pct >= 0 ? '+' : ''}${stat.pct.toFixed(1)}%)`);
        }
      }
    }
  }
  lines.push(`Verdict: ${report.verdict}; recommendation: ${report.recommendation}`);
  return lines.join('\n');
}
