import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { getStreamFixture } from '../desktop-perf/fixtures.mjs';
import { launchEngine, seedHistoryHome, seedLargeSessionListHome } from './engine.mjs';

const REPO = fileURLToPath(new URL('../../../', import.meta.url));

function spawnAsync(cmd, args, opts) {
  return new Promise((res, rej) => {
    const child = spawn(cmd, args, { ...opts, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', d => { stdout += d.toString('utf8'); });
    child.stderr.on('data', d => { stderr += d.toString('utf8'); });
    child.once('error', rej);
    child.once('close', code => {
      if (code === 0) res({ stdout, stderr });
      else rej(new Error(`Swift bench exited ${code}: ${stderr.slice(-1500) || stdout.slice(-1500)}`));
    });
  });
}

async function runSwiftBench(repoRoot, spec) {
  const pkgDir = join(repoRoot, 'apps/ios/Packages/AcpiraKit');
  const work = mkdtempSync(join(tmpdir(), 'acpira-mperf-ios-'));
  const specFile = join(work, 'spec.json');
  const outFile = join(work, 'out.json');
  try {
    writeFileSync(specFile, JSON.stringify({ ...spec, outFile }));
    await spawnAsync('swift', ['test', '-c', 'release', '--skip-build', '--filter', 'MobilePerfBench/runIfConfigured'], {
      cwd: pkgDir,
      env: { ...process.env, ACPIRA_MOBILE_PERF_SPEC: specFile, ACPIRA_NET: '0' },
    });
    return JSON.parse(readFileSync(outFile, 'utf8'));
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

export async function runIosSuite({ repoRoot = REPO, engineBin, fakeAgentPath, cases, rounds, onSample }) {
  const pkgDir = join(repoRoot, 'apps/ios/Packages/AcpiraKit');
  // Pre-build test bundle once in release mode (-O, with enable-testing) before timed rounds.
  execFileSync('swift', ['test', '-c', 'release', '--filter', 'MobilePerfBench/runIfConfigured'], {
    cwd: pkgDir,
    env: { ...process.env, ACPIRA_MOBILE_PERF_SPEC: '', ACPIRA_NET: '0' },
    stdio: 'inherit',
  });

  for (const spec of cases) {
    for (let r = 0; r < rounds; r++) {
      const pairId = `${spec.caseId}#r${r}`;
      const trialId = `ios-${spec.scenario}-${spec.caseId}-r${r}-${randomUUID().slice(0, 8)}`;

      if (spec.scenario === 'stream-append' || spec.scenario === 'stream-interact') {
        const fixture = getStreamFixture(spec.caseId);
        const engine = await launchEngine({ engineBin, fakeAgentPath });
        try {
          const out = await runSwiftBench(repoRoot, {
            scenario: spec.scenario,
            caseId: spec.caseId,
            proxyPort: engine.proxyPort,
            controlPort: engine.controlPort,
            token: engine.token,
            cwd: engine.cwd,
            promptCommand: fixture.promptCommand,
            expectedFinalTextHash: fixture.expectedFinalTextHash,
            expectedMarker: fixture.expectedMarkers[0],
          });
          onSample({ scenario: spec.scenario, caseId: spec.caseId, trialId, pairId, valid: true, invalidReason: null, ...out });
        } finally {
          await engine.stop();
        }
      } else if (spec.scenario === 'history-open') {
        const shape = spec.caseId.split('/')[1];
        const engine = await launchEngine({
          engineBin,
          fakeAgentPath,
          seedFn: ({ home, cwd }) => seedHistoryHome(home, {
            targetBytes: 10 * 1024 * 1024, shape, seed: 27183, cwd, sessionId: 'mobile-perf-history',
          }),
        });
        try {
          const out = await runSwiftBench(repoRoot, {
            scenario: spec.scenario,
            caseId: spec.caseId,
            proxyPort: engine.proxyPort,
            controlPort: engine.controlPort,
            token: engine.token,
            cwd: engine.cwd,
            targetSessionId: engine.seedMeta.sessionId,
            siblingSessionId: engine.seedMeta.siblingId,
            expectedMarker: engine.seedMeta.tailMarker,
            expectedTurnCount: engine.seedMeta.turnCount,
          });
          onSample({ scenario: spec.scenario, caseId: spec.caseId, trialId, pairId, valid: true, invalidReason: null, ...out });
        } finally {
          await engine.stop();
        }
      } else if (spec.scenario === 'session-list') {
        const engine = await launchEngine({
          engineBin,
          fakeAgentPath,
          seedFn: ({ home, cwd }) => seedLargeSessionListHome(home, { count: 500, projectCount: 20, baseCwd: cwd }),
        });
        try {
          const out = await runSwiftBench(repoRoot, {
            scenario: spec.scenario,
            caseId: spec.caseId,
            proxyPort: engine.proxyPort,
            controlPort: engine.controlPort,
            token: engine.token,
            cwd: engine.cwd,
            listTargetIds: engine.seedMeta.ids.slice(10, 20),
          });
          onSample({ scenario: spec.scenario, caseId: spec.caseId, trialId, pairId, valid: true, invalidReason: null, ...out });
        } finally {
          await engine.stop();
        }
      }
    }
  }
}
