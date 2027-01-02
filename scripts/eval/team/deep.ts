import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { checkJail, setupJail, shortTmpPath } from '../extend/jail';
import { type Case, cases, fixture, grade, repo, store, test } from './fixtures';

// These are additional behavioural probes, not a retroactive replacement for the pilot's grading rule.
// Append them to the historical suites in the grader only, to reuse the same React mount and timer controls.
const timeline = process.argv.includes('--timeline');
const relay = process.argv.slice(2).find(f => /^--relay=[ab]$/.test(f));
const folders = process.argv.slice(2).filter(f => f !== '--timeline' && f !== relay);
if (relay && (timeline || folders.length !== 1)) throw new Error('Use --relay=a or --relay=b with one experiment folder');
if (folders.some(f => !/^[a-zA-Z0-9-]+$/.test(f))) throw new Error('Expected output folder names');
const base = join(repo, 'output');
mkdirSync(base, { recursive: true });
const root = mkdtempSync(join(base, 'team-deep-'));
console.log(root);
const fail = setupJail(join(root, 'app'), repo, join(root, 'runs'), [store]);
if (fail) throw new Error(fail);
checkJail(repo);

// Run the actual hook expressions from the submitted Shell. A refactor beyond these boundaries
// requires manual adjudication, never silently award a point for a missing integration probe.
function editorProbe(check: string) {
  const shell = readFileSync(join(check, 'packages/ui/shell/Shell.tsx'), 'utf8');
  // Use both sides of the submitted interface. A repair may pass the entire prompt in place of its id.
  const message = readFileSync(join(check, 'packages/ui/chat/HistoryMessage.tsx'), 'utf8');
  const select = message.match(/^  const select = [\s\S]*?^  \};/m)?.[0];
  const click = message.match(/onEdit=\{editable \? \(\) => (select\(.*?\)) : undefined\}/)?.[1];
  if (!select || !click) throw new Error('HistoryMessage editor probe needs manual review');
  const segments = [
    /const turnOffset = [^;]+;/,
    /const \[editing, setEditing\][\s\S]*?(?=  const \[inspect,)/,
    /const editable = [\s\S]*?const history = useMemo[\s\S]*?\]\);/,
  ].map(re => shell.match(re)?.[0]);
  if (segments.some(s => !s)) throw new Error('Shell editor probe needs manual review');
  const template = readFileSync(join(import.meta.dirname, 'probes/editor.ts.txt'), 'utf8');
  const imports = shell.split('\n').filter(s => /^import .* from ['"](?:\.\.\/chat\/promptStuck|@acpira\/shared\/(?:reuse|planExecution))['"]/.test(s));
  // Include local helpers when a submission factors selection or identity checks out of the hook.
  const logic = segments.join('\n');
  const helpers = [...shell.matchAll(/^function (\w+)\([\s\S]*?^\}/gm)].filter(m => logic.includes(m[1]!)).map(m => m[0]);
  appendFileSync(join(check, 'packages/ui/test/bottomFollow.test.ts'),
    ['', ...imports, ...helpers, template.replace('/* EDITOR_LOGIC */', () => logic)
      .replace('/* SELECT_PROMPT */', () => select + '\n' + click + ';')].join('\n'));
}

function replay(id: Case, name: string, patch?: string, snapshot = false) {
  const dir = join(root, 'runs', name);
  const work = join(dir, 'work');
  for (const d of ['home', 'tmp']) mkdirSync(join(dir, d), { recursive: true });
  try {
    fixture(work, id, name.endsWith('.reference'));
    if (patch && statSync(patch).size) {
      execFileSync('git', ['init', '-q'], { cwd: work });
      execFileSync('git', ['apply', '--whitespace=nowarn', patch], { cwd: work });
    }
    const before = grade(dir, id, work);
    if (patch && !snapshot) {
      const saved = JSON.parse(readFileSync(join(dirname(patch), 'result.json'), 'utf8')).checks;
      if (saved.ok !== before.ok || saved.total !== before.total || JSON.stringify(saved.failed.sort()) !== JSON.stringify([...before.failed].sort())) throw new Error('Original score changed for ' + name);
    }
    const check = join(dir, 'check');
    const suites = cases[id].suites.map(path => 'packages/ui/' + path);
    for (const path of suites) {
      const probes = join(import.meta.dirname, 'probes', path.split('/').at(-1)! + '.txt');
      appendFileSync(join(check, path), '\n' + readFileSync(probes, 'utf8'));
    }
    if (id === 'tail') editorProbe(check);
    const combined = test(dir, check, suites, 'expanded');
    const failed = combined.failed.filter(s => s.includes('[extra]'));
    const integration = combined.failed.filter(s => s.includes('[integration]'));
    if (integration.length) {
      const report = JSON.parse(readFileSync(join(dir, 'expanded.json'), 'utf8'));
      const errors = report.testResults.flatMap((suite: { assertionResults: unknown[] }) => suite.assertionResults)
        .filter((a: { fullName: string }) => a.fullName.includes('[integration]'))
        .flatMap((a: { failureMessages: string[] }) => a.failureMessages);
      if (!errors.length || errors.some((m: string) => !m.startsWith('AssertionError:'))) {
        throw new Error('Review editor probe dependencies for ' + name);
      }
    }
    const total = combined.total - before.total - (id === 'tail' ? 1 : 0);
    if (before.total !== cases[id].total || total !== 10 || combined.failed.length !== before.failed.length + failed.length + integration.length ||
        !before.failed.every(f => combined.failed.includes(f)) || (combined.failed.length === 0 && !combined.ok)) {
      throw new Error('Invalid expanded suite for ' + name);
    }
    const result = { name, before, editor: id === 'tail' ? !integration.length : undefined, extra: { passed: total - failed.length, total, failed } };
    writeFileSync(join(dir, 'score.json'), JSON.stringify(result, null, 2));
    console.log(name, result.extra.passed + '/' + total, 'editor', result.editor);
    return result;
  } finally {
    // The JSON reports remain. Only these two disposable source copies and temporary caches are removed.
    for (const d of [work, join(dir, 'check'), join(dir, 'tmp'), shortTmpPath(dir)]) rmSync(d, { recursive: true, force: true });
  }
}

// A checkpoint can be between two file writes. Keep incomplete builds separate from failing assertions.
function replayTimeline(id: Case, dir: string, final: ReturnType<typeof replay>, parent: ReturnType<typeof replay>) {
  const checkpoints = join(dirname(dirname(dir)), 'checkpoints', basename(dir));
  const log = join(checkpoints, 'timeline.ndjson');
  if (!existsSync(log)) return [];
  const digest = (file: string) => createHash('sha256').update(readFileSync(file)).digest('hex');
  const seen = new Map([[digest(join(dir, 'answer.diff')), final]]);
  return readFileSync(log, 'utf8').trim().split('\n').map(line => {
    const point = JSON.parse(line);
    if (point.missed) return point;
    const patch = join(checkpoints, point.label + '.diff');
    const key = digest(patch);
    try {
      const score = point.bytes === 0 ? parent : seen.get(key) ?? replay(id, final.name + '.' + point.label, patch, true);
      seen.set(key, score);
      return { ...point, original: score.before.ok, extra: score.extra.passed === score.extra.total, editor: score.editor };
    } catch (e) {
      return { ...point, ungraded: String(e).slice(0, 180) };
    }
  });
}

const results = [];
for (const id of Object.keys(cases) as Case[]) {
  const reference = replay(id, id + '.reference');
  const parent = replay(id, id + '.parent');
  results.push(reference, parent);
  if (id === 'tail' && (!reference.editor || parent.editor)) throw new Error('editor probe failed calibration');
  if (!reference.before.ok || reference.extra.failed.length || !parent.extra.failed.length ||
      parent.before.failed.length !== cases[id].regressions || reference.extra.total !== parent.extra.total) {
    throw new Error('Calibrate probes before scoring ' + id);
  }
  for (const folder of folders) {
    const runs = join(base, folder, 'runs');
    for (const cell of readdirSync(runs).sort()) {
      const file = join(runs, cell, 'result.json');
      if (!cell.startsWith(id + '.') || !existsSync(file) || JSON.parse(readFileSync(file, 'utf8')).dry) continue;
      // Relay arms are graded only after both passes, so there is no live score to reconcile.
      const patch = join(runs, cell, 'answer.diff');
      if (relay) {
        const meta = JSON.parse(readFileSync(file, 'utf8'));
        if (!meta.block?.endsWith('.' + relay.at(-1))) continue;
        if (meta.block + '.' + meta.arm !== cell || createHash('sha256').update(readFileSync(patch)).digest('hex') !== meta.patch) {
          throw new Error('Inconsistent relay artifact ' + cell);
        }
      }
      let result;
      try {
        result = replay(id, folder + '.' + cell, patch, !!relay);
      } catch (error) {
        if (!relay) throw error;
        // Keep the failed build or incompatible integration probe visible for adjudication.
        results.push({ name: folder + '.' + cell, ungraded: String(error).slice(0, 240) });
        console.warn('Needs inspection', cell, String(error).slice(0, 240));
        process.exitCode = 1;
        continue;
      }
      if (result.extra.total !== reference.extra.total) throw new Error('Unexpected test count ' + cell);
      const snapshots = timeline ? replayTimeline(id, join(runs, cell), result, parent) : undefined;
      results.push({ ...result, snapshots });
    }
  }
}
writeFileSync(join(root, 'scores.json'), JSON.stringify(results, null, 2));
