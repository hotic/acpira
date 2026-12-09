import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

export const SCHEMA_VERSION = 1;
export const PLATFORMS = Object.freeze(['macos', 'windows', 'linux']);
export const MIN_INTERACTIVE_ROUNDS = 5;
export const MIN_COLD_LAUNCHES = 40;
export const SEED_MANIFEST_URL = new URL('../../../test/fixtures/desktop-perf/manifest.json', import.meta.url).href;
const sha256 = (data) => createHash('sha256').update(data).digest('hex');
const object = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const text = (value) => typeof value === 'string' && value.trim().length > 0;
const nonnegative = (value) => Number.isFinite(value) && value >= 0;
const positive = (value) => nonnegative(value) && value > 0;
const sha = (value) => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);

export function loadSeedManifest(file = new URL(SEED_MANIFEST_URL)) {
  const manifest = JSON.parse(readFileSync(file, 'utf8'));
  if (manifest.schemaVersion !== SCHEMA_VERSION) throw new Error('Unsupported desktop perf fixture manifest');
  return manifest;
}

export function computeSeedManifestHash(file = new URL(SEED_MANIFEST_URL)) {
  return sha256(readFileSync(file));
}

/** Fingerprint the shipped asset tree as SHA-256 of compact JSON [[relative POSIX path, file SHA-256], ...]. */
export function computeBundleFingerprint(distDir) {
  const files = [];
  const visit = (dir, prefix) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const name = `${prefix}${entry.name}`;
      const path = join(dir, entry.name);
      if (entry.isDirectory()) visit(path, `${name}/`);
      else if (entry.isFile()) files.push([name, sha256(readFileSync(path))]);
      else throw new Error(`Bundle entries must be regular files or directories: ${name}`);
    }
  };
  visit(distDir, '');
  if (!files.length) throw new Error('Cannot fingerprint an empty frontend bundle');
  files.sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
  return sha256(JSON.stringify(files));
}

export const FRAME_METRIC_NAMES = Object.freeze(['p95Ms', 'p99Ms', 'worstPauseMs', 'slowFrameRatio']);
const frameMetrics = ['presentationMetrics', 'rafMetrics'].flatMap(group => FRAME_METRIC_NAMES.map(name => `${group}.${name}`));

/** The full core gate requires every manifest case. A sample identifies its slot with scenario + caseId. */
export function getScenarioCases(manifest = loadSeedManifest()) {
  const scenarios = manifest.scenarios;
  const cases = [];
  const add = (scenario, caseId, primaryMetric, extra = {}) => cases.push({
    scenario, caseId, primaryMetric, metrics: [...new Set([...frameMetrics, primaryMetric, ...(extra.metrics ?? [])])],
    assertions: [...scenarios[scenario].assertions, ...(extra.assertions ?? [])], cold: extra.cold ?? false,
  });
  for (const size of Object.keys(scenarios['scm-drag'].sizes)) {
    // A display tick can stay on cadence while WebView layout and splitter feedback stall.
    for (const view of scenarios['scm-drag'].views) add('scm-drag', `${size}/${view}`, 'stageTimings.splitterLagP95Ms', {
      metrics: ['stageTimings.splitterLagP95Px'],
    });
  }
  const history = scenarios['history-open'];
  for (const size of Object.keys(history.sizes)) {
    for (const shape of history.shapes) {
      for (const op of Object.keys(history.operations)) {
        add('history-open', `${size}/${shape}/${op}`, op === 'load-earlier' ? 'stageTimings.earlierToReadableMs' : 'stageTimings.openToReadableMs', {
          cold: op === 'cold-open',
        });
      }
    }
  }
  for (const kind of Object.keys(scenarios['stream-append'].cases)) add('stream-append', kind, 'hopByteMetrics.bridgeBytes');
  for (const mode of Object.keys(scenarios['stream-interact'].modes)) {
    add('stream-interact', mode, mode === 'stream-typing' ? 'inputTimings.echoP95Ms' : 'presentationMetrics.p95Ms', {
      assertions: scenarios['stream-interact'].modeAssertions[mode],
    });
  }
  return cases;
}

export const caseKey = (scenario, caseId) => `${scenario}:${caseId}`;
export function metricValue(sample, metric) {
  const [group, key] = metric.split('.');
  return sample[group]?.[key];
}

// Use reported display facts, not the presence of a DISPLAY variable, to decide whether a run was foreground.
const nativeDisplay = { macos: ['quartz', 'windowserver'], windows: ['win32', 'interactive', 'win32-interactive'], linux: ['wayland', 'x11'] };
const notNative = /xvfb|headless|offscreen|synthetic|dom(?:$|[-_ ])|cdp|chrom(e|ium)|\braf\b|proxy|unknown|^none$|^n\/a$/i;
const isNative = (value) => text(value) && !notNative.test(value.trim());
const sampleGroups = ['rafMetrics', 'presentationMetrics', 'hopByteMetrics', 'stageTimings', 'inputTimings'];

/**
 * Validate one variant's run.json and decoded samples.jsonl. Returns issues { kind, message, scenario?, caseId?, trialId? },
 * plus per-case valid/invalid counts and cold raw values when P95 lacks 40 separate launches. Diagnostic runs can
 * retain null environment/clock facts and absent metric values, but can never issue a release recommendation.
 *
 * Clock entries are keyed by clock name: { offsetMs, uncertaintyMs }, with offsets to referenceClock. Env facts can
 * also be reported per trial in envInfo (e.g. focus lost during the replay). Trial IDs are unique within a run;
 * pairId identifies its independent A/B partner within that case; cold samples also carry launchId and fileCache.
 * Each frame group contains p95Ms/p99Ms/worstPauseMs/slowFrameRatio/frameCount; presentation adds source.
 * Hop, stage and input groups carry case metrics from getScenarioCases() plus optional scenario measurements
 * (e.g. source chunk count, per-hop UTF-8 bytes or per-input planned/dispatched/handled/visible timestamps).
 * Raw trace descriptors are { kind, path, clock? } relative to the run directory.
 * Target scope requires every manifest case of targetScenario; shared scope is for the cases selected by A/A calibration.
 * Both accept quick suite metadata with the same core evidence requirements. Explicit correctness failures veto any scope.
 */
export function validateRun(run, samples, { mode = 'core', cases = getScenarioCases(), scope = 'all', targetScenario } = {}) {
  const issues = [];
  const coverage = [];
  const core = mode === 'core';
  const add = (kind, message, where = {}) => issues.push({ kind, message, ...where });
  const whereRun = (scenario, caseId, trialId) => ({ scenario, caseId, ...(trialId ? { trialId } : {}) });
  const result = () => ({ valid: issues.length === 0, issues, coverage, rawValuesOnly: coverage.some(c => c.rawValuesOnly) });
  if (!object(run) || !Array.isArray(samples)) {
    add('invalid', 'Expected an object run.json and an array of samples');
    return result();
  }
  if (!['core', 'diagnostic'].includes(mode)) add('invalid', `Unknown validation mode: ${mode}`);
  if (!['all', 'target', 'shared'].includes(scope)) {
    add('invalid', `Unknown validation scope: ${scope}`);
    return result();
  }
  const subset = scope !== 'all';
  const manifestCases = subset ? getScenarioCases() : cases;
  if (scope === 'target') {
    cases = manifestCases.filter(spec => spec.scenario === targetScenario);
    if (!cases.length) {
      add('invalid', 'Target scope requires a known targetScenario');
      return result();
    }
  }
  if (run.schemaVersion !== SCHEMA_VERSION || !PLATFORMS.includes(run.platform)) add('invalid', 'Invalid run schemaVersion or platform');
  if (!text(run.variant) || !['core', 'quick', 'diagnostic', 'extended'].includes(run.suite) || typeof run.dirty !== 'boolean'
    || typeof run.gitCommit !== 'string' || !/^[a-f0-9]{40}(?:[a-f0-9]{24})?$/.test(run.gitCommit)
    || !sha(run.binarySha256) || !sha(run.bundleHash) || !sha(run.seedManifestHash)) {
    add('invalid', 'Missing or invalid variant, suite, dirty flag, git commit, binary, frontend bundle or manifest fingerprint');
  }
  if (core && !['core', 'extended'].includes(run.suite) && !(subset && run.suite === 'quick')) {
    add('missing', subset ? 'A quick, core or extended suite is required for scoped evidence' : 'A core/extended suite is required for release evidence');
  }
  if (!object(run.envInfo)) add('invalid', 'envInfo must be an object');
  const checkEnv = (env, where) => {
    if (!core) return;
    if (env.foreground !== true || env.focused !== true || env.visible !== true || env.unoccluded !== true) {
      add('missing', 'Window must be foreground, focused, visible and unoccluded', where);
    }
    if (!Object.hasOwn(nativeDisplay, run.platform) || !nativeDisplay[run.platform].includes(String(env.displayServer).trim().toLowerCase())) {
      add('invalid', `Display server is not a supported real desktop: ${String(env.displayServer)}`, where);
    }
    if (!isNative(env.inputAdapter)) add('missing', 'Missing native input adapter', where);
    if (!isNative(env.presentationTracer)) add('missing', 'Missing native presentation tracer or screen sampler', where);
  };
  checkEnv(run.envInfo ?? {}, {});
  if (core && !(object(run.envInfo) && ['os', 'webview', 'gpu', 'gpuDriver', 'power', 'referenceMachine'].every(k => text(run.envInfo[k]))
    && positive(run.envInfo.dpi) && positive(run.envInfo.refreshHz) && object(run.envInfo.window)
    && positive(run.envInfo.window.width) && positive(run.envInfo.window.height))) add('missing', 'Reference machine/environment information is incomplete');
  const clock = run.clockCalibration;
  if (clock !== null && !(object(clock) && text(clock.referenceClock) && object(clock.clocks) && Object.keys(clock.clocks).length
    && Object.entries(clock.clocks).every(([name, v]) => text(name) && object(v) && Number.isFinite(v.offsetMs) && nonnegative(v.uncertaintyMs)))) {
    add('invalid', 'Invalid clock calibration');
  } else if (core && clock === null) add('missing', 'Missing clock calibration');

  const required = new Map(cases.map(spec => [caseKey(spec.scenario, spec.caseId), spec]));
  const known = subset ? new Set(manifestCases.map(spec => caseKey(spec.scenario, spec.caseId))) : null;
  const groups = new Map();
  const trialIds = new Set();
  for (const [index, row] of samples.entries()) {
    if (!object(row)) { add('invalid', `Sample ${index + 1} is not an object`); continue; }
    const key = caseKey(row.scenario, row.caseId);
    const spec = required.get(key);
    const where = whereRun(row.scenario, row.caseId, row.trialId);
    if (!object(row.correctnessAssertions) || Object.values(row.correctnessAssertions).some(v => typeof v !== 'boolean')) {
      add('invalid', 'correctnessAssertions must map names to booleans', where);
    }
    for (const [name, passed] of Object.entries(row.correctnessAssertions ?? {})) if (passed === false) add('fail', `Correctness assertion failed: ${name}`, where);
    if ((!spec && !known?.has(key)) || !text(row.scenario) || !text(row.caseId) || !text(row.trialId) || trialIds.has(row.trialId)
      || !text(row.pairId) || typeof row.valid !== 'boolean'
      || (row.valid ? row.invalidReason !== null : !text(row.invalidReason))) {
      add('invalid', 'Unknown case, duplicate or missing trial/pair ID, invalid validity flag or reason', where);
      continue;
    }
    trialIds.add(row.trialId);
    if (!spec) continue;
    const group = groups.get(key) ?? { valid: [], invalid: [] };
    groups.set(key, group);
    if (!sampleGroups.every(name => object(row[name])) || !Array.isArray(row.rawTraces)
      || row.rawTraces.some(trace => !object(trace) || !text(trace.kind) || !text(trace.path)
        || /^(?:[\\/]|[a-z]+:)/i.test(trace.path) || trace.path.split(/[\\/]/).includes('..')
        || (trace.clock !== undefined && trace.clock !== clock?.referenceClock && !Object.hasOwn(clock?.clocks ?? {}, trace.clock)))) {
      add('invalid', 'Missing metric groups or invalid raw trace metadata', where);
      continue;
    }
    if (!row.valid) { group.invalid.push(row); continue; }
    group.valid.push(row);
    if (row.envInfo !== undefined) {
      if (!object(row.envInfo)) add('invalid', 'Sample envInfo must be an object', where);
      else {
        checkEnv({ ...run.envInfo, ...row.envInfo }, where);
        const changed = Object.keys(row.envInfo).filter(name => !['foreground', 'focused', 'visible', 'unoccluded'].includes(name)
          && JSON.stringify(row.envInfo[name]) !== JSON.stringify(run.envInfo?.[name]));
        if (core && changed.length) add('invalid', `Trial environment differs from run metadata: ${changed.join(', ')}`, where);
      }
    }
    if (core && spec.assertions.some(name => !Object.hasOwn(row.correctnessAssertions ?? {}, name))) {
      add('missing', `Missing correctness assertions: ${spec.assertions.filter(name => !Object.hasOwn(row.correctnessAssertions ?? {}, name)).join(', ')}`, where);
    }
    if (core) {
      for (const metric of spec.metrics) {
        const value = metricValue(row, metric);
        if (value == null) add('missing', `Missing ${metric}`, where);
        else if (!nonnegative(value) || (metric.endsWith('slowFrameRatio') && value > 1)) add('invalid', `Invalid ${metric}`, where);
      }
      for (const name of ['rafMetrics', 'presentationMetrics']) {
        const f = row[name];
        if (!(Number.isSafeInteger(f.frameCount) && f.frameCount > 0)) add('missing', `Missing ${name}.frameCount`, where);
        if (f.p99Ms < f.p95Ms || f.worstPauseMs < f.p99Ms) add('invalid', `Inconsistent ${name} percentiles/pause`, where);
      }
      if (!['native', 'screen'].includes(row.presentationMetrics.source)) add('missing', 'Presentation must be native or screen-sampled, never an rAF proxy', where);
    }
  }
  const launchIds = new Set();
  for (const spec of cases) {
    const { scenario, caseId, cold } = spec;
    const where = whereRun(scenario, caseId);
    const group = groups.get(caseKey(scenario, caseId)) ?? { valid: [], invalid: [] };
    const validCount = group.valid.length;
    if (new Set(group.valid.map(r => r.pairId)).size !== validCount) add('invalid', 'Duplicate valid pair IDs in a case', where);
    let independent = 0;
    if (cold) for (const row of group.valid) {
      if (core && !['warm', 'cold'].includes(row.fileCache)) add('missing', 'Cold-open sample must identify its OS file-cache state (warm/cold)', where);
      if (!text(row.launchId)) add('missing', 'Cold-open sample must identify its process launch', where);
      else if (launchIds.has(row.launchId)) add('invalid', 'Repeated cold-open launch ID', where);
      else { launchIds.add(row.launchId); independent++; }
    }
    if (core && cold && new Set(group.valid.map(row => row.fileCache)).size > 1) add('invalid', 'Cold-open case mixes OS file-cache states', where);
    const rawValuesOnly = cold && independent < MIN_COLD_LAUNCHES;
    coverage.push({ ...where, validCount, invalidCount: group.invalid.length, rawValuesOnly, ...(cold ? { independentLaunches: independent } : {}),
      ...(rawValuesOnly ? { rawValues: group.valid.map(r => metricValue(r, spec.primaryMetric) ?? null) } : {}) });
    const min = cold ? MIN_COLD_LAUNCHES : MIN_INTERACTIVE_ROUNDS;
    if (core && (cold ? independent : validCount) < min) add('missing', `Need at least ${min} independent valid ${cold ? 'launches' : 'rounds'}`, where);
  }
  return result();
}

/** A locked calibration.json contains pre-registered thresholds in each metric's native units; relative is a fraction. */
export function validateCalibration(calibration, { platform, run, metrics = [] } = {}) {
  const errors = [];
  const c = calibration;
  if (!object(c) || c.schemaVersion !== SCHEMA_VERSION || !PLATFORMS.includes(c.platform) || c.locked !== true
    || !Number.isSafeInteger(c.pairCount) || c.pairCount < MIN_INTERACTIVE_ROUNDS
    || !sha(c.seedManifestHash) || !text(c.referenceMachine) || !object(c.metrics)) {
    return { valid: false, errors: ['Invalid or unlocked A/A calibration'] };
  }
  if ((platform && platform !== c.platform) || (run && (run.platform !== c.platform || run.seedManifestHash !== c.seedManifestHash
    || run.envInfo?.referenceMachine !== c.referenceMachine || (c.bundleHash !== undefined && c.bundleHash !== run.bundleHash)))) {
    errors.push('Calibration does not match the platform, reference machine, manifest or baseline bundle');
  }
  for (const name of new Set([...metrics, ...Object.keys(c.metrics)])) {
    const t = c.metrics[name];
    if (!object(t) || !['noiseFloor', 'minMeaningful', 'regressionAbsolute', 'regressionRelative'].every(k => nonnegative(t[k]))
      || t.regressionRelative > 1 || (t.budget !== undefined && !positive(t.budget))) errors.push(`Invalid or missing locked tolerance for ${name}`);
  }
  return { valid: errors.length === 0, errors };
}
