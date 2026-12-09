import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import {
  PLATFORMS, SCHEMA_VERSION, MIN_COLD_LAUNCHES, MIN_INTERACTIVE_ROUNDS, caseKey, computeSeedManifestHash,
  getScenarioCases, metricValue, validateCalibration, validateRun,
} from './schema.mjs';

const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'));
const same = (values) => new Set(values).size < 2;
const byString = (a, b) => a < b ? -1 : a > b ? 1 : 0;
const severity = ['fail', 'invalid', 'missing', 'regressed', 'noise', 'improved'];
const firstStatus = (issues) => severity.find(status => issues.some(issue => issue.kind === status));
const manifestCases = getScenarioCases();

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
      if (!PLATFORMS.includes(platform)) throw new Error('No supported platform tag');
      if (data.has(platform)) throw new Error(`More than one run tagged ${platform}`);
      if (run?.platform !== platform) throw new Error(`Declared platform does not match ${platform} directory`);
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
      } else globalIssues.push(issue);
    }
  }
  return { data, globalIssues };
}

function loadCalibration(root, platform) {
  if (!root) return undefined;
  const nested = join(root, platform, 'calibration.json');
  const flat = join(root, `${platform}.json`);
  if (existsSync(nested) && existsSync(flat)) throw new Error(`Duplicate calibration files for ${platform}`);
  if (existsSync(nested)) return readJson(nested);
  if (existsSync(flat)) return readJson(flat);
  const single = join(root, 'calibration.json');
  if (!existsSync(single)) return undefined;
  const calibration = readJson(single);
  if (!PLATFORMS.includes(calibration?.platform)) throw new Error('Calibration file has no valid platform tag');
  return calibration.platform === platform ? calibration : undefined;
}

function tolerance(metric, refreshHz) {
  const frame = 1000 / refreshHz;
  if (metric.endsWith('slowFrameRatio')) return { noiseFloor: 0.015, minMeaningful: 0.025, regressionAbsolute: 0.025, regressionRelative: 0.1, budget: 0.10 };
  if (metric.endsWith('Bytes')) return { noiseFloor: 1024, minMeaningful: 2048, regressionAbsolute: 2048, regressionRelative: 0.05 };
  if (metric === 'stageTimings.splitterLagP95Px') return { noiseFloor: 2, minMeaningful: 4, regressionAbsolute: 4, regressionRelative: 0.10 };
  if (metric.startsWith('stageTimings.')) return { noiseFloor: 8, minMeaningful: 12, regressionAbsolute: 12, regressionRelative: 0.05 };
  const budget = metric.endsWith('p95Ms') ? 2 * frame : metric.endsWith('p99Ms') ? 3 * frame
    : metric.endsWith('worstPauseMs') ? 6 * frame : 6 * frame;
  return { noiseFloor: frame * 0.15, minMeaningful: frame * 0.25, regressionAbsolute: frame * 0.25, regressionRelative: 0.05, budget };
}

const ordered = (values) => [...values].sort((a, b) => a - b);
// Type 7 empirical quantile. Interactive estimates use the median of per-round metrics; cold uses a distribution of individual launches.
function quantile(sorted, q) {
  const at = (sorted.length - 1) * q;
  const lo = Math.floor(at);
  return sorted[lo] + (sorted[Math.ceil(at)] - sorted[lo]) * (at - lo);
}
const median = (values) => quantile(ordered(values), 0.5);

/** The seeded paired bootstrap always resamples complete A/B blocks, never frames or launches independently of their pair. */
function measure(pairs, metric, cold, thresholds) {
  const base = pairs.map(([a]) => metricValue(a, metric));
  const candidate = pairs.map(([, b]) => metricValue(b, metric));
  const diff = base.map((a, i) => candidate[i] - a);
  const q = cold ? 0.95 : 0.5;
  const baseValue = quantile(ordered(base), q), candidateValue = quantile(ordered(candidate), q);
  const delta = cold ? candidateValue - baseValue : median(diff);
  const range = [];
  const indexes = Array(pairs.length);
  let state = 0xc17dbad9;
  const resamples = diff.every(value => value === diff[0]) ? 0 : 2000;
  for (let n = 0; n < resamples; n++) {
    for (let i = 0; i < indexes.length; i++) {
      state ^= state << 13; state ^= state >>> 17; state ^= state << 5;
      indexes[i] = Math.floor((state >>> 0) / 0x100000000 * indexes.length);
    }
    range.push(cold ? quantile(ordered(indexes.map(i => candidate[i])), q) - quantile(ordered(indexes.map(i => base[i])), q)
      : median(indexes.map(i => diff[i])));
  }
  range.sort((a, b) => a - b);
  const ci95 = resamples ? [quantile(range, 0.025), quantile(range, 0.975)] : [delta, delta];
  const regressionLimit = Math.max(thresholds.noiseFloor, thresholds.regressionAbsolute, baseValue * thresholds.regressionRelative);
  const improvementLimit = Math.max(thresholds.noiseFloor, thresholds.minMeaningful);
  const budget = thresholds.budget ?? null;
  const budgetStatus = budget === null || candidateValue <= budget ? 'within'
    : baseValue > budget ? 'pre-existing-excess'
    : ci95[0] > 0 && candidateValue > budget + thresholds.noiseFloor ? 'new-excess' : 'within';
  const status = ci95[0] > regressionLimit || budgetStatus === 'new-excess' ? 'regressed'
    : ci95[1] < -improvementLimit ? 'improved' : 'noise';
  return { baseValue, candidateValue, delta, ci95, regressionLimit, improvementLimit, budget, budgetStatus, status,
    guardrailProven: ci95[1] <= regressionLimit && budgetStatus !== 'new-excess', statistic: cold ? 'launch-p95' : 'median-of-rounds' };
}

function groupSamples(samples) {
  const map = new Map();
  for (const sample of samples ?? []) if (sample?.valid === true) {
    const key = caseKey(sample.scenario, sample.caseId);
    const group = map.get(key) ?? new Map();
    group.set(sample.pairId, sample);
    map.set(key, group);
  }
  return map;
}

function comparePlatform(platform, base, candidate, { mode, calibrationDir, scope, targetScenario, selectedCases, metrics }) {
  const issues = [];
  const coverage = {};
  for (const [side, entry] of [['base', base], ['candidate', candidate]]) {
    if (!entry) { issues.push({ side, kind: 'missing', message: `${side} run absent` }); continue; }
    issues.push(...entry.issues.map(issue => ({ side, ...issue })));
    if (entry.samples) {
      const validation = validateRun(entry.run, entry.samples, { mode, scope, targetScenario, cases: selectedCases });
      coverage[side] = validation.coverage;
      issues.push(...validation.issues.map(issue => ({ side, ...issue })));
    }
  }
  if (base?.run && candidate?.run) {
    const a = base.run.envInfo ?? {}, b = candidate.run.envInfo ?? {};
    if (mode === 'core') {
      const envKeys = ['referenceMachine', 'os', 'webview', 'gpu', 'gpuDriver', 'power', 'dpi', 'displayServer', 'inputAdapter', 'presentationTracer'];
      const changed = envKeys.filter(key => a[key] && b[key] && a[key] !== b[key]);
      if (Math.abs(a.refreshHz - b.refreshHz) > 0.5) changed.push('refreshHz');
      if (a.window && b.window && (a.window.width !== b.window.width || a.window.height !== b.window.height)) changed.push('window');
      if (changed.length) issues.push({ kind: 'invalid', message: `Incomparable A/B environment: ${changed.join(', ')}` });
    }
    if (base.run.seedManifestHash !== candidate.run.seedManifestHash) issues.push({ kind: 'invalid', message: 'A/B fixture manifests differ' });
  }
  let calibration;
  try {
    calibration = loadCalibration(calibrationDir, platform);
    if (calibration !== undefined) {
      const checked = validateCalibration(calibration, { platform, run: base?.run, metrics });
      issues.push(...checked.errors.map(message => ({ kind: 'invalid', message })));
    }
  } catch (error) { issues.push({ kind: 'invalid', message: error.message }); }
  const baseGroups = groupSamples(base?.samples), candidateGroups = groupSamples(candidate?.samples);
  const cases = [];
  const globalIssues = issues.filter(issue => !issue.scenario || !issue.caseId);
  for (const spec of selectedCases) {
    const { scenario, caseId, primaryMetric, cold } = spec;
    const key = caseKey(scenario, caseId);
    const a = baseGroups.get(key) ?? new Map(), b = candidateGroups.get(key) ?? new Map();
    const caseIssues = issues.filter(issue => issue.scenario === scenario && issue.caseId === caseId);
    const row = { scenario, caseId, primaryMetric, pairCount: 0, metrics: {}, issues: caseIssues };
    cases.push(row);
    row.status = firstStatus([...globalIssues, ...caseIssues]);
    if (row.status) continue;
    const pairedIds = [...a.keys()].filter(id => b.has(id)).sort(byString);
    row.pairCount = pairedIds.length;
    if (pairedIds.length < (cold ? MIN_COLD_LAUNCHES : MIN_INTERACTIVE_ROUNDS) || pairedIds.length !== a.size || pairedIds.length !== b.size) {
      row.status = 'missing';
      caseIssues.push({ kind: 'missing', message: 'Need matching valid, independent A/B pairs for every analyzed round' });
      continue;
    }
    const pairs = pairedIds.map(id => [a.get(id), b.get(id)]);
    if (pairs.some(([x, y]) => x.presentationMetrics.source !== y.presentationMetrics.source
      || x.presentationMetrics.timeBasis !== y.presentationMetrics.timeBasis || (cold && x.fileCache !== y.fileCache))) {
      row.status = 'invalid';
      caseIssues.push({ kind: 'invalid', message: 'Presentation source, time basis or cold file-cache state differs between partners' });
      continue;
    }
    if (pairs.some(pair => pair.some(sample => spec.metrics.some(metric => !Number.isFinite(metricValue(sample, metric)))))) {
      row.status = 'missing';
      caseIssues.push({ kind: 'missing', message: 'Comparable metrics are unavailable' });
      continue;
    }
    for (const metric of spec.metrics) {
      const fallback = tolerance(metric, base.run.envInfo?.refreshHz || 60);
      row.metrics[metric] = measure(pairs, metric, cold && metric === primaryMetric, { ...fallback, ...calibration?.metrics[metric] });
    }
    row.guardrailsProven = Object.values(row.metrics).every(metric => metric.guardrailProven);
    row.status = Object.values(row.metrics).some(metric => metric.status === 'regressed') ? 'regressed'
      : row.guardrailsProven && row.metrics[primaryMetric].status === 'improved' ? 'improved' : 'noise';
  }
  const scenarios = Object.fromEntries([...new Set(selectedCases.map(spec => spec.scenario))].map(scenario => {
    const group = cases.filter(row => row.scenario === scenario);
    const highest = severity.slice(0, 4).find(status => group.some(row => row.status === status));
    const guardrailsProven = group.every(row => row.guardrailsProven === true);
    return [scenario, { status: highest ?? (guardrailsProven && group.some(row => row.status === 'improved') ? 'improved' : 'noise'), guardrailsProven }];
  }));
  return { platform, calibration: calibration === undefined ? 'conservative-defaults' : 'locked-aa', issues, coverage, scenarios, cases };
}

/** Compare three independent same-machine pairs. Scope 'all' is the full release gate; 'target' is a scenario-only gate. */
export function compareRuns({ baseDir, candidateDir, calibrationDir, mode = 'core', scope = 'all', targetScenario } = {}) {
  if (!baseDir || !candidateDir) throw new Error('Both baseDir and candidateDir are required');
  if (!['core', 'diagnostic'].includes(mode)) throw new Error(`Unknown comparison mode: ${mode}`);
  if (!['all', 'target'].includes(scope)) throw new Error(`Unknown comparison scope: ${scope}`);
  if (scope === 'target' && targetScenario === undefined) throw new Error('Target scope requires --target SCENARIO');
  const known = [...new Set(manifestCases.map(spec => spec.scenario))];
  if (targetScenario !== undefined && !known.includes(targetScenario)) throw new Error(`Unknown target scenario: ${targetScenario}`);
  const selectedCases = scope === 'target' ? manifestCases.filter(spec => spec.scenario === targetScenario) : manifestCases;
  const metrics = [...new Set(selectedCases.flatMap(spec => spec.metrics))];
  const base = readRuns(resolve(baseDir)), candidate = readRuns(resolve(candidateDir));
  const issues = [];
  const missingPlatform = PLATFORMS.some(platform => !base.data.has(platform) || !candidate.data.has(platform));
  const manifestHash = computeSeedManifestHash();
  for (const [side, { data, globalIssues }] of [['base', base], ['candidate', candidate]]) {
    issues.push(...globalIssues.map(issue => ({ side, ...issue })));
    const runs = [...data.values()].map(entry => entry.run).filter(Boolean);
    for (const key of ['bundleHash', 'gitCommit', 'dirty', 'variant', 'seedManifestHash', ...(scope === 'all' ? ['suite'] : [])]) {
      if (!same(runs.map(run => run[key]))) issues.push({ side, kind: 'invalid', message: `${key} differs across ${side} platforms` });
    }
    if (mode === 'core' && runs.some(run => run.seedManifestHash !== manifestHash)) {
      issues.push({ side, kind: 'invalid', message: 'Run seedManifestHash does not match the versioned fixture manifest' });
    }
  }
  const platforms = Object.fromEntries(PLATFORMS.map(platform => [platform,
    comparePlatform(platform, base.data.get(platform), candidate.data.get(platform), { mode, calibrationDir, scope, targetScenario, selectedCases, metrics })]));
  const reports = Object.values(platforms);
  const statuses = reports.flatMap(report => [...report.issues.map(issue => issue.kind), ...Object.values(report.scenarios).map(row => row.status)]);
  const allStatuses = [...statuses, ...issues.map(issue => issue.kind)];
  const targets = targetScenario === undefined ? known : [targetScenario];
  const improvedScenarios = targets.filter(scenario => reports.every(report => report.scenarios[scenario].status === 'improved'));
  const proven = reports.every(report => report.cases.every(row => row.guardrailsProven === true));
  let verdict = missingPlatform ? 'missing' : severity.slice(0, 4).find(status => allStatuses.includes(status));
  verdict ??= mode === 'core' && proven && improvedScenarios.length ? 'improved' : 'noise';
  const recommendation = { missing: 'missing', invalid: 'invalid', fail: 'reject', regressed: 'reject', improved: 'adopt', noise: 'unproven' }[verdict];
  return { schemaVersion: SCHEMA_VERSION, mode, scope, targetScenario: targetScenario ?? null, verdict, recommendation, improvedScenarios, issues, platforms };
}

export function formatComparison(report) {
  const labels = { 'scm-drag': 'SCM drag', 'history-open': 'History open', 'stream-append': 'Stream append', 'stream-interact': 'Stream interact' };
  const columns = Object.keys(report.platforms[PLATFORMS[0]].scenarios);
  const rows = [['Platform', ...columns.map(name => labels[name]), 'Calibration']];
  for (const platform of PLATFORMS) {
    const result = report.platforms[platform];
    rows.push([platform, ...columns.map(name => result.scenarios[name].status), result.calibration]);
  }
  const widths = rows[0].map((_, i) => Math.max(...rows.map(row => row[i].length)));
  const table = rows.map(row => row.map((value, i) => value.padEnd(widths[i])).join('  ').trimEnd()).join('\n');
  const issueLines = report.issues.map(issue => `${issue.side}: ${issue.message}`);
  for (const [platform, result] of Object.entries(report.platforms)) {
    const first = result.issues[0] ?? result.cases.find(row => row.issues.length)?.issues[0];
    if (first) issueLines.push(`${platform}: ${first.message}`);
    const regressions = result.cases.filter(row => row.status === 'regressed');
    if (regressions.length) {
      const [{ scenario, caseId, metrics }] = regressions;
      const metric = Object.keys(metrics).find(name => metrics[name].status === 'regressed');
      issueLines.push(`${platform}: ${regressions.length} regressed case(s); first ${scenario}/${caseId} (${metric})`);
    }
  }
  const scope = report.scope === 'target' ? [`Scope: target (${report.targetScenario})`] : [];
  return [...scope, table, `Verdict: ${report.verdict}; recommendation: ${report.recommendation}`, ...issueLines].join('\n');
}

/** JSON is written to stdout for automation; the human scorecard goes to stderr. */
export function runCompareCli(argv, output = process) {
  const args = argv[0] === 'compare' ? argv.slice(1) : argv;
  if (args.includes('--help')) {
    output.stdout.write('Usage: compare.mjs --base DIR --candidate DIR [--calibration DIR] [--mode core|diagnostic] [--target SCENARIO] [--scope all|target]\n');
    return 0;
  }
  const keys = new Map([['--base', 'baseDir'], ['--candidate', 'candidateDir'], ['--calibration', 'calibrationDir'], ['--mode', 'mode'],
    ['--target', 'targetScenario'], ['--scope', 'scope']]);
  const options = {};
  try {
    for (let i = 0; i < args.length; i += 2) {
      const key = keys.get(args[i]);
      if (!key || !args[i + 1] || args[i + 1].startsWith('--') || Object.hasOwn(options, key)) throw new Error(`Invalid argument near ${args[i]}`);
      options[key] = args[i + 1];
    }
    const report = compareRuns(options);
    output.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
    output.stderr.write(`${formatComparison(report)}\n`);
    return report.recommendation === 'adopt' ? 0 : 1;
  } catch (error) {
    output.stderr.write(`${error.message}\n`);
    return 2;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  process.exitCode = runCompareCli(process.argv.slice(2));
}
