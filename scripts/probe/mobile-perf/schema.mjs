import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { SEED_MANIFEST_URL, computeSeedManifestHash, loadSeedManifest } from '../desktop-perf/schema.mjs';

export const SCHEMA_VERSION = 1;
export const PLATFORMS = Object.freeze(['ios', 'android', 'harmony']);
export const MIN_ROUNDS = 5;
export { SEED_MANIFEST_URL, computeSeedManifestHash, loadSeedManifest };

const sha = (value) => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
const gitSha = (value) => typeof value === 'string' && /^[a-f0-9]{40}(?:[a-f0-9]{24})?$/.test(value);
const object = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const text = (value) => typeof value === 'string' && value.trim().length > 0;
const nonnegative = (value) => Number.isFinite(value) && value >= 0;

export const caseKey = (scenario, caseId) => `${scenario}:${caseId}`;

export function metricValue(sample, metric) {
  const [group, key] = metric.split('.');
  return sample[group]?.[key];
}

export function getMobileScenarioCases(manifest = loadSeedManifest()) {
  const cases = [];
  const add = (scenario, caseId, primaryMetric, metrics, assertions) => {
    cases.push({
      scenario,
      caseId,
      primaryMetric,
      metrics: [...new Set([primaryMetric, ...metrics])],
      assertions: [...assertions],
    });
  };

  for (const kind of Object.keys(manifest.scenarios['stream-append'].cases)) {
    add(
      'stream-append',
      kind,
      'pipeline.renderWorkTotalMs',
      [
        'wire.downBytes',
        'pipeline.decodeApplyTotalMs',
        'pipeline.decodeApplyP95Ms',
        'pipeline.renderWorkTotalMs',
        'pipeline.renderWorkP95Ms',
        'pipeline.renderWorkMaxMs',
      ],
      ['finalTextHash', 'tailMarker', 'noUnexpectedResync', 'mirrorRev64Bit', 'badBaseRecovery', 'windowGuard'],
    );
  }

  add(
    'stream-interact',
    'rich-markdown',
    'pipeline.renderWorkTotalMs',
    [
      'wire.downBytes',
      'pipeline.decodeApplyTotalMs',
      'pipeline.renderWorkTotalMs',
      'pipeline.renderWorkP95Ms',
      'pipeline.renderWorkMaxMs',
      'pipeline.interactP95Ms',
    ],
    ['finalTextHash', 'tailMarker', 'noUnexpectedResync', 'interactionExecuted'],
  );

  for (const shape of manifest.scenarios['history-open'].shapes) {
    add(
      'history-open',
      `10mib/${shape}`,
      'stage.coldOpenMs',
      [
        'wire.coldOpenBytes',
        'stage.coldOpenMs',
        'stage.warmSwitchMs',
        'wire.warmSwitchBytes',
        'stage.loadEarlierP95Ms',
        'stage.renderWorkMs',
      ],
      ['tailMarker', 'earlierWindowPresent', 'globalTurnIndex', 'noUnexpectedResync', 'visibleParsed'],
    );
  }

  add(
    'session-list',
    'large-500',
    'stage.listBuildP95Ms',
    [
      'stage.initDecodeMs',
      'stage.listPatchP95Ms',
      'stage.listBuildP95Ms',
      'wire.listPatchBytes',
    ],
    ['sessionCount500', 'noUnexpectedResync', 'listParity'],
  );

  return cases;
}

export function validateRun(run, samples, { mode = 'core', cases = getMobileScenarioCases(), allowedFailedAssertions = [] } = {}) {
  const issues = [];
  const coverage = [];
  const core = mode === 'core';
  const allowedFails = new Set(allowedFailedAssertions);
  const add = (kind, message, where = {}) => issues.push({ kind, message, ...where });
  const result = () => ({ valid: issues.length === 0, issues, coverage });
  if (!object(run) || !Array.isArray(samples)) {
    add('invalid', 'Expected an object run.json and an array of samples');
    return result();
  }
  if (run.schemaVersion !== SCHEMA_VERSION || !PLATFORMS.includes(run.platform)) {
    add('invalid', 'Invalid run schemaVersion or platform');
  }
  if (!text(run.variant) || !['core', 'quick', 'diagnostic'].includes(run.suite) || typeof run.dirty !== 'boolean'
    || !gitSha(run.gitCommit) || !sha(run.engineSha256) || !sha(run.seedManifestHash)) {
    add('invalid', 'Missing or invalid run metadata fingerprints');
  }
  if (core && run.dirty) {
    add('invalid', 'Core runs require a clean working tree (dirty=false)');
  }
  if (!object(run.envInfo) || !text(run.envInfo.referenceMachine) || !text(run.envInfo.os) || !text(run.envInfo.runtime)) {
    if (core) add('missing', 'Environment info is incomplete');
  }

  const required = new Map(cases.map(spec => [caseKey(spec.scenario, spec.caseId), spec]));
  const groups = new Map();
  const trialIds = new Set();

  for (const [index, row] of samples.entries()) {
    if (!object(row)) {
      add('invalid', `Sample ${index + 1} is not an object`);
      continue;
    }
    const key = caseKey(row.scenario, row.caseId);
    const spec = required.get(key);
    const where = { scenario: row.scenario, caseId: row.caseId, ...(row.trialId ? { trialId: row.trialId } : {}) };
    if (!object(row.correctnessAssertions) || Object.values(row.correctnessAssertions).some(v => typeof v !== 'boolean')) {
      add('invalid', 'correctnessAssertions must map names to booleans', where);
    }
    for (const [name, passed] of Object.entries(row.correctnessAssertions ?? {})) {
      if (passed === false && !allowedFails.has(name)) add('fail', `Correctness assertion failed: ${name}`, where);
    }
    if (!text(row.scenario) || !text(row.caseId) || !text(row.trialId) || trialIds.has(row.trialId)
      || !text(row.pairId) || typeof row.valid !== 'boolean'
      || (row.valid ? row.invalidReason !== null : !text(row.invalidReason))) {
      add('invalid', 'Missing or duplicate trial/pair ID or invalid validity flag', where);
      continue;
    }
    trialIds.add(row.trialId);
    if (!spec) continue;
    const group = groups.get(key) ?? { valid: [], invalid: [] };
    groups.set(key, group);
    if (!row.valid) {
      group.invalid.push(row);
      continue;
    }
    group.valid.push(row);
    if (core && spec.assertions.some(name => !Object.hasOwn(row.correctnessAssertions ?? {}, name))) {
      const missing = spec.assertions.filter(name => !Object.hasOwn(row.correctnessAssertions ?? {}, name));
      add('missing', `Missing correctness assertions: ${missing.join(', ')}`, where);
    }
    if (core) {
      for (const metric of spec.metrics) {
        const value = metricValue(row, metric);
        if (value == null) add('missing', `Missing ${metric}`, where);
        else if (!nonnegative(value)) add('invalid', `Invalid ${metric}: ${value}`, where);
      }
    }
  }

  for (const spec of cases) {
    const key = caseKey(spec.scenario, spec.caseId);
    const group = groups.get(key) ?? { valid: [], invalid: [] };
    const validCount = group.valid.length;
    if (new Set(group.valid.map(r => r.pairId)).size !== validCount) {
      add('invalid', 'Duplicate valid pair IDs in a case', { scenario: spec.scenario, caseId: spec.caseId });
    }
    coverage.push({ scenario: spec.scenario, caseId: spec.caseId, validCount, invalidCount: group.invalid.length });
    if (core && validCount < MIN_ROUNDS) {
      add('missing', `Need at least ${MIN_ROUNDS} independent valid rounds (got ${validCount})`, { scenario: spec.scenario, caseId: spec.caseId });
    }
  }

  return result();
}

export function validateCalibration(calibration, { platform, run, metrics = [], cases = [] } = {}) {
  const errors = [];
  const c = calibration;
  if (!object(c) || c.schemaVersion !== SCHEMA_VERSION || !PLATFORMS.includes(c.platform) || c.locked !== true
    || !Number.isSafeInteger(c.pairCount) || c.pairCount < MIN_ROUNDS
    || !sha(c.seedManifestHash) || !sha(c.engineSha256) || !gitSha(c.gitCommit)
    || !text(c.referenceMachine) || !text(c.os) || !text(c.runtime)
    || !object(c.casePairCounts) || Object.keys(c.casePairCounts).length === 0
    || !object(c.metrics)) {
    return { valid: false, errors: ['Invalid or incomplete locked A/A calibration'] };
  }
  if ((platform && platform !== c.platform) || (run && (run.platform !== c.platform
    || run.seedManifestHash !== c.seedManifestHash
    || run.gitCommit !== c.gitCommit
    || run.engineSha256 !== c.engineSha256
    || run.envInfo?.referenceMachine !== c.referenceMachine
    || run.envInfo?.os !== c.os
    || run.envInfo?.runtime !== c.runtime))) {
    errors.push('Calibration does not match platform, baseline commit, engine binary, reference machine, os, runtime or fixture manifest');
  }
  for (const [key, count] of Object.entries(c.casePairCounts)) {
    if (!Number.isSafeInteger(count) || count < MIN_ROUNDS) {
      errors.push(`Invalid locked pair count for ${key}`);
    }
  }
  for (const spec of cases) {
    const key = caseKey(spec.scenario, spec.caseId);
    const count = c.casePairCounts[key];
    if (!Number.isSafeInteger(count) || count < MIN_ROUNDS) {
      errors.push(`Calibration missing required case coverage for ${key}`);
    }
  }
  for (const name of new Set([...metrics, ...Object.keys(c.metrics)])) {
    const t = c.metrics[name];
    if (!object(t) || !['noiseFloor', 'minMeaningful', 'regressionAbsolute', 'regressionRelative'].every(k => nonnegative(t[k]))
      || t.regressionRelative > 1) {
      errors.push(`Invalid or missing locked tolerance for ${name}`);
    }
  }
  return { valid: errors.length === 0, errors };
}

export function sha256File(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}
