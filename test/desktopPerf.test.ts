import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { zstdDecompressSync } from 'node:zlib';
import { afterEach, describe, expect, it } from 'vitest';
// @ts-expect-error The standalone ESM benchmark has no TypeScript declarations.
import { calibrateFromRuns } from '../scripts/probe/desktop-perf/calibrate.mjs';
// @ts-expect-error The standalone ESM benchmark has no TypeScript declarations.
import { compareRuns, formatComparison } from '../scripts/probe/desktop-perf/compare.mjs';
// @ts-expect-error The standalone ESM benchmark has no TypeScript declarations.
import { describeHistoryFixture, generateHistoryStore, generateScmRepo, getStreamFixture, sessionRowHash } from '../scripts/probe/desktop-perf/fixtures.mjs';
// @ts-expect-error The standalone ESM benchmark has no TypeScript declarations.
import { computeBundleFingerprint, computeSeedManifestHash, getScenarioCases, loadSeedManifest, validateRun } from '../scripts/probe/desktop-perf/schema.mjs';

const roots: string[] = [];
const temp = () => {
  const dir = mkdtempSync(join(tmpdir(), 'desktop-perf-test-'));
  roots.push(dir);
  return dir;
};
afterEach(() => { for (const dir of roots.splice(0)) rmSync(dir, { recursive: true, force: true }); });
const hash = (raw: string | Buffer) => createHash('sha256').update(raw).digest('hex');
const manifest = loadSeedManifest();
const git = (cwd: string, ...args: string[]) => execFileSync('git', args, { cwd, encoding: 'utf8', windowsHide: true });
const MiB = 1024 * 1024;

function readHistory(dataHome: string, sessionId: string) {
  const dir = join(dataHome, 'sessions');
  expect(existsSync(join(dir, `${sessionId}.json`))).toBe(false);
  const db = new DatabaseSync(join(dir, 'sessions.db'), { readOnly: true });
  try {
    expect(db.prepare('PRAGMA user_version').get()).toMatchObject({ user_version: 5 | (1 << 16) });
    expect(db.prepare('PRAGMA auto_vacuum').get()).toMatchObject({ auto_vacuum: 2 });
    expect(db.prepare('PRAGMA journal_mode').get()).toMatchObject({ journal_mode: 'wal' });
    expect(db.prepare('PRAGMA quick_check').get()).toMatchObject({ quick_check: 'ok' });
    expect(db.prepare('PRAGMA foreign_key_check').all()).toEqual([]);
    expect(db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all().map(r => r.name)).toEqual(['item', 'session']);
    expect(db.prepare('PRAGMA table_info(session)').all().map(r => [r.name, r.type])).toEqual([
      ['id', 'TEXT'], ['summary', 'TEXT'], ['body', 'TEXT'], ['file_size', 'INTEGER'], ['file_modified_ns', 'INTEGER'], ['trashed_at', 'INTEGER'], ['revision', 'INTEGER'],
    ]);
    expect(db.prepare('PRAGMA table_info(item)').all().map(r => [r.name, r.type, r.pk])).toEqual([
      ['session_id', 'TEXT', 1], ['subagent', 'INTEGER', 2], ['turn', 'INTEGER', 3], ['block', 'INTEGER', 4], ['codec', 'INTEGER', 0], ['hash', 'BLOB', 0], ['payload', 'BLOB', 0],
    ]);
    expect(db.prepare('PRAGMA foreign_key_list(item)').get()).toMatchObject({ table: 'session', on_delete: 'CASCADE' });
    const row = db.prepare('SELECT * FROM session WHERE id = ?').get(sessionId);
    expect(row).toMatchObject({ body: 'db', revision: 1, trashed_at: null, file_size: null, file_modified_ns: null });
    expect(JSON.parse(String(row?.summary))).toMatchObject({ id: sessionId, agent: 'claude', completedAt: 1767225603000 });
    const items = db.prepare('SELECT * FROM item WHERE session_id = ? ORDER BY subagent, turn, block').all(sessionId);
    type Block = { type: string; markdown: string };
    type Turn = { role: 'agent' | 'user'; id?: string; text?: string; blocks?: Block[] };
    const turns: Turn[] = [];
    const blockSizes: number[] = [];
    const rowHashes: string[] = [];
    let utf8Bytes = 0;
    for (const item of items) {
      expect(item.subagent).toBe(-1);
      const payload = Buffer.from(item.payload as Uint8Array);
      const raw = item.codec === 1 ? zstdDecompressSync(payload) : payload;
      expect(item.codec).toBe(Number(raw.length > payload.length));
      const signature = Buffer.from(item.hash as Uint8Array);
      expect(signature.byteLength).toBe(16);
      rowHashes.push(signature.toString('hex'));
      const value = JSON.parse(raw.toString('utf8'));
      if (item.turn === -1) expect(value).toMatchObject({ id: sessionId, turns: [], controls: { modes: [], options: [] } });
      else if (item.block === -1) {
        expect(item.turn).toBe(turns.length);
        turns.push(value);
        if (value.role === 'user') utf8Bytes += Buffer.byteLength(value.text);
        else expect(value.blocks).toEqual([]);
      } else {
        const blocks = turns[Number(item.turn)]?.blocks;
        expect(item.block).toBe(blocks?.length);
        blocks?.push(value);
        const bytes = Buffer.byteLength(value.markdown);
        blockSizes.push(bytes);
        utf8Bytes += bytes;
      }
    }
    return { turns, blockSizes, rowHashes, utf8Bytes };
  } finally {
    db.close();
  }
}

describe('desktop perf fixtures', () => {
  it.each(['small', 'large'] as const)('seeds exact and deterministic Git status for %s', (size) => {
    const root = temp();
    const spec = manifest.scenarios['scm-drag'];
    const fileCount = spec.sizes[size];
    const dirs = [join(root, 'a'), join(root, 'b')];
    const builds = dirs.map(dir => generateScmRepo(dir, { fileCount, seed: spec.seed }));
    const pinned = spec.expected[size];
    expect(builds[0]).toMatchObject({ fileCount, stagedCount: pinned.stagedCount, unstagedCount: pinned.unstagedCount, expectedChecksum: pinned.checksum });
    expect(builds[1]).toEqual({ ...builds[0], repoDir: dirs[1] });
    expect(git(dirs[0]!, 'rev-parse', 'HEAD')).toBe(git(dirs[1]!, 'rev-parse', 'HEAD'));
    const lines = git(dirs[0]!, 'status', '--porcelain=v1', '-z', '--untracked-files=all').split('\0').filter(Boolean);
    expect(new Set(lines.map(line => line.slice(0, 2)))).toEqual(new Set(spec.statusCycle));
    expect(new Set(lines.map(line => line.slice(3))).size).toBe(fileCount);
    expect(lines.every(line => line.split('/').length > 3)).toBe(true);
  }, 15000);

  it.each(['multi-small-blocks', 'single-oversized-block'] as const)('writes real, deterministic stubless %s history', (shape) => {
    const root = temp();
    const spec = manifest.scenarios['history-open'];
    const options = { targetBytes: MiB, shape, seed: spec.seed, cwd: root, sessionId: 'history-example' };
    const small = generateHistoryStore(join(root, 'one'), options);
    const clone = generateHistoryStore(join(root, 'clone'), options);
    const large = generateHistoryStore(join(root, 'ten'), { ...options, targetBytes: 10 * MiB });
    const smallDb = readHistory(small.dataHome, small.sessionId);
    const largeDb = readHistory(large.dataHome, large.sessionId);
    expect(readHistory(clone.dataHome, clone.sessionId).rowHashes).toEqual(smallDb.rowHashes);
    for (const [result, db, size] of [[small, smallDb, '1mib'], [large, largeDb, '10mib']] as const) {
      expect(result.tailHash).toBe(spec.canonicalTail.sha256);
      expect(hash(JSON.stringify(db.turns.slice(-4)))).toBe(result.tailHash);
      expect(db.turns.at(-1)?.blocks?.[0]?.markdown).toContain(result.tailMarker);
      expect(db.utf8Bytes).toBe(spec.sizes[size]);
      expect(db.turns.length).toBe(result.turnCount);
      expect(db.blockSizes.length).toBe(result.blockCount);
      const indices = result.expectedGlobalTurnIndex;
      expect(indices).toEqual(spec.expectedGlobalTurnIndex[shape][size]);
      expect(db.turns[indices.search]?.text).toContain(spec.canonicalTail.searchMarker);
      expect(db.turns[indices.edit]?.id).toBe('tail-user-1');
      expect(db.turns[indices.fork]?.role).toBe('agent');
      if (shape === 'multi-small-blocks') expect(Math.max(...db.blockSizes)).toBeLessThanOrEqual(spec.smallBlockBytes);
      else expect(db.blockSizes.filter(bytes => bytes > spec.windowBudgetBytes)).toHaveLength(1);
    }
    const planned = describeHistoryFixture({ targetBytes: 50 * MiB, shape });
    expect(planned.expectedGlobalTurnIndex).toEqual(spec.expectedGlobalTurnIndex[shape]['50mib']);
    const tailBytes = smallDb.utf8Bytes - describeHistoryFixture(options).prefix.reduce((sum: number, item: { prompt: { text: string }; blockBytes: number[] }) =>
      sum + Buffer.byteLength(item.prompt.text) + item.blockBytes.reduce((n, bytes) => n + bytes, 0), 0);
    expect(planned.prefix.reduce((sum: number, item: { prompt: { text: string }; blockBytes: number[] }) =>
      sum + Buffer.byteLength(item.prompt.text) + item.blockBytes.reduce((n, bytes) => n + bytes, 0), tailBytes)).toBe(50 * MiB);
    expect(readdirSync(join(small.dataHome, 'sessions')).filter(name => name.endsWith('.json'))).toEqual([]);
  }, 15000);

  it('uses BLAKE3 rather than BLAKE2 or an unchecked placeholder for row hashes', () => {
    expect(sessionRowHash(Buffer.alloc(0)).toString('hex')).toBe('af1349b9f5f9a1a6a0404dea36dcc949');
    expect(sessionRowHash(Buffer.from('abc')).toString('hex')).toBe('6437b3ac38465133ffb63b75273a8db5');
  });

  it.each(['single', 'multi', 'rewrite', 'unicode'])('replays the %s stream fixture to its locked hash', (kind) => {
    const fixture = getStreamFixture(kind, manifest);
    const spec = manifest.scenarios['stream-append'];
    expect(fixture.promptCommand).toBe(spec.cases[kind].promptCommand);
    const replay = Array<string>(fixture.stats.blockCount).fill('');
    let appends = 0;
    for (const event of fixture.events) {
      expect(event.op).toBe('append');
      expect(event.atMs).toBe(appends++ * spec.intervalMs);
      if (kind !== 'unicode') expect(Buffer.byteLength(event.text)).toBe(spec.chunkBytes);
      replay[event.block] += event.text;
    }
    expect(appends).toBe(200);
    expect(fixture.stats.sourceUtf8Bytes).toBe(spec.cases[kind].sourceUtf8Bytes ?? 204800);
    expect(Buffer.byteLength(replay.join(''))).toBe(fixture.stats.sourceUtf8Bytes);
    expect(hash(replay.join(''))).toBe(spec.cases[kind].expectedFinalTextHash);
    expect(replay.at(-1)).toContain(fixture.expectedMarkers[0]);
    if (kind === 'unicode') {
      expect(replay[0]).toMatch(/\p{Script=Han}/u);
      expect(replay[0]).toContain('👩🏽‍💻');
    }
    if (kind === 'rewrite') {
      expect(fixture.rewrite).toEqual(spec.cases.rewrite.rewrite);
      expect(fixture.events[fixture.rewrite.seq].updates[0]).toMatchObject({
        sessionUpdate: 'tool_call_update', toolCallId: fixture.rewrite.toolCallId,
        content: [{ type: 'content', content: { type: 'text', text: fixture.rewrite.after } }],
      });
    }
  });

  it('reuses the same rich Markdown across five deterministic interact modes', () => {
    const spec = manifest.scenarios['stream-interact'];
    const modes = Object.keys(spec.modes);
    expect(modes).toHaveLength(5);
    for (const mode of modes) {
      const fixture = getStreamFixture(mode);
      expect(hash(fixture.finalText)).toBe(spec.expectedFinalTextHash);
      expect(fixture.finalText).toContain('**逐段记录');
      expect(fixture.finalText).toContain('```ts');
      expect(fixture.finalText).toContain('`code_token_0`');
      expect(fixture.expectedLinks).toHaveLength(spec.links.count);
      expect(fixture.expectedLinks[0]).toEqual({ label: spec.links.label, href: `${spec.links.hrefPrefix}0` });
      expect(fixture.inputTimeline).toEqual(spec.modes[mode].timeline);
      if (mode === 'static') {
        expect(fixture.events).toEqual([]);
        expect(fixture.preloadText).toBe(fixture.finalText);
      } else {
        expect(fixture.events.map((event: { text: string }) => event.text).join('')).toBe(fixture.finalText);
        expect(fixture.stats.durationMs).toBeLessThan(spec.observationMs);
      }
    }
  });

  it('fingerprints shipped bytes and paths independently of creation order', () => {
    const root = temp();
    const a = join(root, 'a'), b = join(root, 'b');
    for (const dir of [a, b]) mkdirSync(join(dir, 'assets'), { recursive: true });
    writeFileSync(join(a, 'index.html'), '<div>');
    writeFileSync(join(a, 'assets', 'a.js'), 'export {};');
    writeFileSync(join(b, 'assets', 'a.js'), 'export {};');
    writeFileSync(join(b, 'index.html'), '<div>');
    const original = computeBundleFingerprint(a);
    expect(original).toBe(hash(JSON.stringify([['assets/a.js', hash('export {};')], ['index.html', hash('<div>')]])));
    expect(computeBundleFingerprint(b)).toBe(original);
    writeFileSync(join(b, 'index.html'), '<span>');
    expect(computeBundleFingerprint(b)).not.toBe(original);
  });
});

const platforms = ['macos', 'windows', 'linux'] as const;
type Platform = typeof platforms[number];
type Case = { scenario: string; caseId: string; primaryMetric: string; metrics: string[]; cold: boolean; assertions: string[] };
const cases: Case[] = getScenarioCases(manifest);
const seedManifestHash = computeSeedManifestHash();
function runInfo(platform: Platform, variant: 'base' | 'candidate') {
  return {
    schemaVersion: 1, platform, variant, gitCommit: (variant === 'base' ? 'a' : 'b').repeat(40), dirty: false,
    binarySha256: hash(`shell-${platform}-${variant}`), bundleHash: hash(`frontend-${variant}`), seedManifestHash, suite: 'core',
    envInfo: {
      referenceMachine: `reference-${platform}`, os: `${platform} 1`, webview: `${platform} native WebView`, gpu: 'test GPU', gpuDriver: '1.0',
      window: { width: 1440, height: 900 }, dpi: 96, refreshHz: 60, power: 'AC', focused: true, visible: true, unoccluded: true, foreground: true,
      inputAdapter: 'native-queue', presentationTracer: 'native-present', displayServer: { macos: 'quartz', windows: 'win32', linux: 'x11' }[platform],
    },
    clockCalibration: { referenceClock: 'driver', clocks: { page: { offsetMs: 12, uncertaintyMs: 0.1 } } },
  };
}

function samplesFor(scmP95: number | ((i: number) => number) = 45) {
  return cases.flatMap((spec, k) => Array.from({ length: spec.cold ? 40 : 5 }, (_, i) => {
    const p95 = spec.scenario === 'scm-drag' ? (typeof scmP95 === 'function' ? scmP95(i) : scmP95) : 24;
    const rafMetrics = { frameCount: 175, p95Ms: p95, p99Ms: p95 + 4, worstPauseMs: p95 + 9, slowFrameRatio: 0.07 };
    return {
      scenario: spec.scenario, caseId: spec.caseId, trialId: `trial-${k}-${i}`, pairId: String(i),
      ...(spec.cold ? { launchId: `launch-${k}-${i}`, fileCache: 'warm' } : {}), valid: true, invalidReason: null as string | null,
      correctnessAssertions: Object.fromEntries(spec.assertions.map(key => [key, true])), rafMetrics,
      presentationMetrics: { ...rafMetrics, source: 'native' }, hopByteMetrics: { bridgeBytes: 500_000 },
      stageTimings: { openToReadableMs: 80 + i, earlierToReadableMs: 90, splitterLagP95Ms: p95, splitterLagP95Px: p95 / 4 },
      inputTimings: { echoP95Ms: 24 }, rawTraces: [],
      envInfo: undefined as { displayServer?: string } | undefined,
    };
  }));
}

function serialize(dir: string, run: ReturnType<typeof runInfo>, samples: ReturnType<typeof samplesFor>) {
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'run.json'), JSON.stringify(run));
  writeFileSync(join(dir, 'samples.jsonl'), samples.map(row => JSON.stringify(row)).join('\n') + '\n');
}

function scorecards(candidateP95: Partial<Record<Platform, number | ((i: number) => number)>> = {}, omit?: Platform) {
  const root = temp();
  const options = { baseDir: join(root, 'base'), candidateDir: join(root, 'can'), targetScenario: 'scm-drag' };
  for (const platform of platforms) {
    serialize(join(options.baseDir, platform), runInfo(platform, 'base'), samplesFor());
    if (platform !== omit) serialize(join(options.candidateDir, platform), runInfo(platform, 'candidate'), samplesFor(candidateP95[platform] ?? 18));
  }
  return options;
}

const lagMsMetric = 'stageTimings.splitterLagP95Ms';
const lagPxMetric = 'stageTimings.splitterLagP95Px';
const scmCases = cases.filter(spec => spec.scenario === 'scm-drag');
function sentinelRun(platform: Platform, variant: 'base' | 'candidate', suite = 'quick') {
  const run = runInfo(platform, variant);
  return { ...run, suite, envInfo: { ...run.envInfo, refreshHz: platform === 'linux' ? 60 : 160 } };
}

function sentinelSamples(platform: Platform, lagMs: number, lagPx: number, rafMs = 16) {
  const interval = platform === 'linux' ? 1000 / 60 : 6.25;
  const timeBasis = { macos: 'displayTick', linux: 'gdkFrameClock', windows: 'dwmVblank' }[platform];
  return samplesFor(rafMs).filter(row => row.scenario === 'scm-drag').map(row => ({
    ...row,
    presentationMetrics: { ...row.presentationMetrics, p95Ms: interval, p99Ms: interval, worstPauseMs: interval, slowFrameRatio: 0, timeBasis },
    stageTimings: { ...row.stageTimings, splitterLagP95Ms: lagMs, splitterLagP95Px: lagPx },
  }));
}

function sentinelScorecards(omit?: Platform, suite = 'quick') {
  const root = temp();
  const options = { baseDir: join(root, 'base'), candidateDir: join(root, 'can'), targetScenario: 'scm-drag', scope: 'target' };
  for (const platform of platforms) {
    serialize(join(options.baseDir, platform), sentinelRun(platform, 'base', suite), sentinelSamples(platform, 512, 32, 251));
    if (platform !== omit) serialize(join(options.candidateDir, platform), sentinelRun(platform, 'candidate', suite), sentinelSamples(platform, 18.3, 5));
  }
  return options;
}

describe('desktop perf three-platform gate', () => {
  it('reports missing when one platform is absent, including nonzero CLI exit', () => {
    const options = scorecards({}, 'linux');
    expect(compareRuns(options)).toMatchObject({ verdict: 'missing', recommendation: 'missing' });
    const cli = fileURLToPath(new URL('../scripts/probe/desktop-perf/compare.mjs', import.meta.url));
    const result = spawnSync(process.execPath, [cli, '--base', options.baseDir, '--candidate', options.candidateDir], { encoding: 'utf8' });
    expect(result.status).toBe(1);
    expect(JSON.parse(result.stdout)).toMatchObject({ verdict: 'missing' });
    expect(result.stderr).toContain('recommendation: missing');
  });

  it('rejects different frontend bundles within one variant', () => {
    const options = scorecards();
    const run = { ...runInfo('linux', 'candidate'), bundleHash: hash('different frontend') };
    serialize(join(options.candidateDir, 'linux'), run, samplesFor(18));
    expect(compareRuns(options)).toMatchObject({ verdict: 'invalid', recommendation: 'invalid', issues: [{ message: expect.stringContaining('bundleHash') }] });
  });

  it('rejects Xvfb, including on a single sample, and diagnostic mode never adopts', () => {
    const options = scorecards();
    const rows = samplesFor(18);
    rows[0]!.envInfo = { displayServer: 'xvfb' };
    serialize(join(options.candidateDir, 'linux'), runInfo('linux', 'candidate'), rows);
    expect(compareRuns(options)).toMatchObject({ verdict: 'invalid', recommendation: 'invalid' });
    expect(compareRuns({ ...options, mode: 'diagnostic' })).toMatchObject({ recommendation: 'unproven' });
  });

  it('blocks unfocused evidence and a missing input adapter', () => {
    const options = scorecards();
    const run = runInfo('windows', 'candidate');
    run.envInfo.focused = false;
    run.envInfo.inputAdapter = '';
    serialize(join(options.candidateDir, 'windows'), run, samplesFor(18));
    const result = compareRuns(options);
    expect(result).toMatchObject({ verdict: 'missing', recommendation: 'missing' });
    expect(result.platforms.windows.issues).toEqual(expect.arrayContaining([
      expect.objectContaining({ message: expect.stringContaining('focused') }), expect.objectContaining({ message: expect.stringContaining('input adapter') }),
    ]));
  });

  it('fails correctness even when faster, including an assertion on an invalid round', () => {
    const options = scorecards();
    const rows = samplesFor(18);
    rows[0]!.correctnessAssertions.widthChangesDuringDrag = false;
    rows[0]!.valid = false;
    rows[0]!.invalidReason = 'Window lost focus';
    serialize(join(options.candidateDir, 'macos'), runInfo('macos', 'candidate'), rows);
    expect(compareRuns(options)).toMatchObject({ verdict: 'fail', recommendation: 'reject', platforms: { macos: { scenarios: { 'scm-drag': { status: 'fail' } } } } });
  });

  it('vetoes a regression on one platform even when the other two improve', () => {
    const result = compareRuns(scorecards({ linux: 65 }));
    expect(result).toMatchObject({ verdict: 'regressed', recommendation: 'reject', platforms: {
      linux: { scenarios: { 'scm-drag': { status: 'regressed' } } },
      macos: { scenarios: { 'scm-drag': { status: 'improved' } } },
      windows: { scenarios: { 'scm-drag': { status: 'improved' } } },
    } });
  });

  it('reports a difference within noise as unproven', () => {
    expect(compareRuns(scorecards({ macos: 44, windows: 44, linux: 44 }))).toMatchObject({ verdict: 'noise', recommendation: 'unproven' });
  });

  it('does not clear a guardrail when the paired interval includes a material regression', () => {
    const options = scorecards({ linux: i => [18, 18, 18, 66, 67][i]! });
    const result = compareRuns(options);
    expect(result).toMatchObject({ verdict: 'noise', recommendation: 'unproven', platforms: { linux: { scenarios: { 'scm-drag': { guardrailsProven: false } } } } });
    const guardrail = result.platforms.linux.cases[0].metrics['presentationMetrics.p95Ms'];
    expect(guardrail.ci95[0]).toBeLessThan(0);
    expect(guardrail.ci95[1]).toBeGreaterThan(guardrail.regressionLimit);
  });

  it('adopts only with evidence on all three; platform-tagged run dirs work', () => {
    const options = scorecards({}, 'linux');
    serialize(join(options.candidateDir, 'tagged-reference-host'), runInfo('linux', 'candidate'), samplesFor(18));
    const result = compareRuns(options);
    expect(result).toMatchObject({ verdict: 'improved', recommendation: 'adopt', improvedScenarios: ['scm-drag'] });
    expect(result.platforms.linux.cases.find((c: Case) => c.caseId.endsWith('/cold-open')).metrics['stageTimings.openToReadableMs']).toMatchObject({
      statistic: 'launch-p95', baseValue: 117.05, candidateValue: 117.05, ci95: [0, 0],
    });
    expect(formatComparison(result)).toContain('recommendation: adopt');
  });

  it('uses locked, same-platform A/A tolerances instead of learning from the candidate', () => {
    const options = scorecards();
    const calibrationDir = join(temp(), 'calibration');
    mkdirSync(join(calibrationDir, 'windows'), { recursive: true });
    const path = join(calibrationDir, 'windows', 'calibration.json');
    const calibration = {
      schemaVersion: 1, platform: 'windows', locked: true, pairCount: 10, seedManifestHash, referenceMachine: 'reference-windows',
      metrics: Object.fromEntries(cases.flatMap(spec => spec.metrics.map(metric => [metric, {
        noiseFloor: 0.01, minMeaningful: 35, regressionAbsolute: 3, regressionRelative: 0.05,
      }]))),
    };
    writeFileSync(path, JSON.stringify(calibration));
    expect(compareRuns({ ...options, calibrationDir })).toMatchObject({ recommendation: 'unproven', platforms: { windows: { calibration: 'locked-aa' } } });
    writeFileSync(path, JSON.stringify({ ...calibration, locked: false }));
    expect(compareRuns({ ...options, calibrationDir })).toMatchObject({ verdict: 'invalid', recommendation: 'invalid' });
  });

  it('reports raw cold samples below 40 launches, and refuses contrived repeated launches', () => {
    const rows = samplesFor();
    const cold = cases.find(spec => spec.cold)!;
    const scoped = rows.filter(row => row.scenario === cold.scenario && row.caseId === cold.caseId);
    const limited = validateRun(runInfo('macos', 'base'), scoped.slice(0, 39), { cases: [cold] });
    expect(limited).toMatchObject({ valid: false, rawValuesOnly: true, coverage: [{ validCount: 39, rawValuesOnly: true, independentLaunches: 39 }] });
    expect(limited.coverage[0].rawValues).toHaveLength(39);
    scoped[1]!.launchId = scoped[0]!.launchId;
    expect(validateRun(runInfo('macos', 'base'), scoped, { cases: [cold] })).toMatchObject({ valid: false, issues: expect.arrayContaining([
      expect.objectContaining({ kind: 'invalid', message: 'Repeated cold-open launch ID' }),
    ]) });
  });

  it('rejects missing core cases and never substitutes unmatched slow rounds', () => {
    const options = scorecards();
    const rows = samplesFor(18).filter(row => row.caseId !== 'stream-scroll-up');
    rows[0]!.pairId = 'not-a-base-pair';
    serialize(join(options.candidateDir, 'macos'), runInfo('macos', 'candidate'), rows);
    const result = compareRuns(options);
    expect(result).toMatchObject({ verdict: 'missing', recommendation: 'missing' });
    expect(result.platforms.macos.cases[0]).toMatchObject({ status: 'missing', pairCount: 4 });
  });
});

describe('desktop perf target scope', () => {
  it('uses splitter lag for SCM while retaining both sets of frame guardrails', () => {
    expect(scmCases).toHaveLength(4);
    for (const spec of scmCases) {
      expect(spec.primaryMetric).toBe(lagMsMetric);
      expect(spec.metrics).toEqual(expect.arrayContaining([lagMsMetric, lagPxMetric, ...['presentationMetrics', 'rafMetrics']
        .flatMap(group => ['p95Ms', 'p99Ms', 'worstPauseMs', 'slowFrameRatio'].map(name => `${group}.${name}`))]));
    }
    const rows = sentinelSamples('macos', 18.3, 5);
    Reflect.deleteProperty(rows[0]!.stageTimings, 'splitterLagP95Px');
    expect(validateRun(sentinelRun('macos', 'candidate'), rows, { scope: 'target', targetScenario: 'scm-drag' }).issues).toContainEqual(
      expect.objectContaining({ kind: 'missing', message: `Missing ${lagPxMetric}` }),
    );
  });

  it('requires all three platforms even for a complete target on two', () => {
    expect(compareRuns(sentinelScorecards('linux'))).toMatchObject({ scope: 'target', verdict: 'missing', recommendation: 'missing' });
  });

  it('rejects mismatched frontend bundles within a scoped variant', () => {
    const options = sentinelScorecards();
    const run = { ...sentinelRun('linux', 'candidate'), bundleHash: hash('different bundle') };
    serialize(join(options.candidateDir, 'linux'), run, sentinelSamples('linux', 18.3, 5));
    expect(compareRuns(options)).toMatchObject({ verdict: 'invalid', recommendation: 'invalid', issues: [{ message: expect.stringContaining('bundleHash') }] });
  });

  it('rejects a pixel lag regression on one platform despite lower time lag on all three', () => {
    const options = sentinelScorecards();
    serialize(join(options.candidateDir, 'linux'), sentinelRun('linux', 'candidate'), sentinelSamples('linux', 18.3, 40));
    const result = compareRuns(options);
    expect(result).toMatchObject({ verdict: 'regressed', recommendation: 'reject', platforms: {
      linux: { scenarios: { 'scm-drag': { status: 'regressed' } } },
      macos: { scenarios: { 'scm-drag': { status: 'improved' } } },
      windows: { scenarios: { 'scm-drag': { status: 'improved' } } },
    } });
    expect(result.platforms.linux.cases[0].metrics[lagPxMetric]).toMatchObject({ status: 'regressed', regressionLimit: 4, improvementLimit: 4 });
  });

  it('adopts for SCM when display clocks are unchanged and splitter/rAF improve, without passing the full gate', () => {
    const options = sentinelScorecards();
    serialize(join(options.candidateDir, 'windows'), sentinelRun('windows', 'candidate', 'core'), sentinelSamples('windows', 18.3, 5));
    const result = compareRuns(options);
    expect(result).toMatchObject({ scope: 'target', verdict: 'improved', recommendation: 'adopt', improvedScenarios: ['scm-drag'] });
    expect(Object.keys(result.platforms.macos.scenarios)).toEqual(['scm-drag']);
    expect(result.platforms.macos.cases).toHaveLength(4);
    expect(result.platforms.macos.cases[0]).toMatchObject({ primaryMetric: lagMsMetric, metrics: {
      [lagMsMetric]: { status: 'improved', baseValue: 512, candidateValue: 18.3 },
      'presentationMetrics.p95Ms': { status: 'noise', baseValue: 6.25, candidateValue: 6.25 },
      'rafMetrics.p95Ms': { status: 'improved', baseValue: 251, candidateValue: 16 },
    } });
    expect(() => compareRuns({ ...options, targetScenario: undefined })).toThrow(/requires --target/);
    const cli = fileURLToPath(new URL('../scripts/probe/desktop-perf.mjs', import.meta.url));
    const resultCli = spawnSync(process.execPath, [cli, 'compare', '--base', options.baseDir, '--candidate', options.candidateDir,
      '--target', 'scm-drag', '--scope', 'target'], { encoding: 'utf8' });
    expect(resultCli.status, resultCli.stderr).toBe(0);
    expect(JSON.parse(resultCli.stdout)).toMatchObject({ scope: 'target', recommendation: 'adopt' });
    expect(resultCli.stderr).toContain('Scope: target (scm-drag)');
    expect(resultCli.stderr).not.toContain('History open');
  });

  it('still requires all cases with a target name alone, even with core-labeled runs', () => {
    const options = sentinelScorecards(undefined, 'core');
    for (const targetScenario of [undefined, 'scm-drag']) {
      const report = compareRuns({ ...options, scope: undefined, targetScenario });
      expect(report).toMatchObject({ scope: 'all', verdict: 'missing', recommendation: 'missing' });
      expect(report.platforms.macos.cases).toHaveLength(cases.length);
      expect(report.platforms.macos.scenarios['history-open'].status).toBe('missing');
    }
  });

  it('requires complete matched target cases and native foreground evidence', () => {
    const options = sentinelScorecards();
    const run = sentinelRun('linux', 'candidate');
    const dir = join(options.candidateDir, 'linux');
    const rows = sentinelSamples('linux', 18.3, 5);
    serialize(dir, run, rows.filter(row => row.caseId !== 'large/tree'));
    expect(compareRuns(options)).toMatchObject({ verdict: 'missing' });
    rows[0]!.pairId = 'unmatched';
    serialize(dir, run, rows);
    expect(compareRuns(options)).toMatchObject({ verdict: 'missing' });
    rows[0]!.envInfo = { displayServer: 'xvfb' };
    serialize(dir, run, rows);
    expect(compareRuns(options)).toMatchObject({ verdict: 'invalid' });
  });

  it('keeps explicit correctness failures as a veto, including in an extra case', () => {
    const options = sentinelScorecards();
    const extra = samplesFor().find(row => row.scenario === 'history-open')!;
    extra.correctnessAssertions.tailHash = false;
    serialize(join(options.candidateDir, 'macos'), sentinelRun('macos', 'candidate'), [...sentinelSamples('macos', 18.3, 5), extra]);
    expect(compareRuns(options)).toMatchObject({ verdict: 'fail', recommendation: 'reject' });
  });

  it('locks A/A noise on shared quick/core cases and uses that calibration in target scope', () => {
    const options = sentinelScorecards();
    const root = temp();
    const runADir = join(options.baseDir, 'macos'), runBDir = join(root, 'repeat');
    const calibrationDir = join(root, 'calibration');
    const outFile = join(calibrationDir, 'macos', 'calibration.json');
    const a = sentinelSamples('macos', 512, 32, 251);
    const b = [...sentinelSamples('macos', 512.125, 32.25, 251), samplesFor().find(row => row.scenario === 'history-open')!];
    const repeatedRun = sentinelRun('macos', 'base', 'core');
    serialize(runBDir, repeatedRun, b);
    const calibration = calibrateFromRuns({ runADir, runBDir, outFile });
    expect(calibration).toMatchObject({ locked: true, pairCount: 5, bundleHash: repeatedRun.bundleHash, metrics: {
      [lagMsMetric]: { noiseFloor: 0.125 }, [lagPxMetric]: { noiseFloor: 0.25, minMeaningful: 4, regressionRelative: 0.10 },
    } });
    expect(Object.keys(calibration.casePairCounts)).toEqual(scmCases.map(spec => `scm-drag:${spec.caseId}`));
    expect(compareRuns({ ...options, calibrationDir })).toMatchObject({ recommendation: 'adopt', platforms: { macos: { calibration: 'locked-aa' } } });
    serialize(runADir, { ...sentinelRun('macos', 'base'), bundleHash: hash('new baseline bundle') }, a);
    expect(() => calibrateFromRuns({ runADir, runBDir, outFile })).toThrow(/metadata differs: bundleHash/);
    serialize(runADir, sentinelRun('macos', 'base'), a.slice(1));
    expect(() => calibrateFromRuns({ runADir, runBDir, outFile })).toThrow(/at least 5/);
  });
});
