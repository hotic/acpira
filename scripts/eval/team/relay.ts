import { strict as assert } from 'node:assert';
import { execFileSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { appendFileSync, copyFileSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { bundleFakeAgent, FAKE } from '../../../test/fakeAgentBundle';
import { Host } from '../../lib/host';
import { sidecarBin } from '../../lib/sidecarBin';
import { checkJail, jailedBin, setupJail, shortTmpPath } from '../extend/jail';
import { applyPicks, approve } from '../run';
import { type EvidenceArm, evidenceInput, isEvidenceArm } from './evidence';
import { cases, fixture, repairBrief, repo, store } from './fixtures';
import { nativeCodex, permissionReview, recordCodex, recordPlanner, subscription, verifiedCodex } from './subscription';

// One common first pass. Continue its live session and give two independent, clean CLI homes
// the same source changes, once without and once with the author's short handoff.
const [folder, task, lead, rep, mode, extra] = process.argv.slice(2);
const evidence = mode === '--evidence-live' || mode === '--evidence-dry';
const variant = evidence && isEvidenceArm(extra) ? extra : undefined;
if (!folder || !/^team-[\w-]+$/.test(folder) || (task !== 'stream' && task !== 'tail') ||
    (lead !== 'astra' && lead !== 'neon') || (rep !== 'a' && rep !== 'b') ||
    (evidence ? !variant || process.argv.length !== 8 : !['--dry', '--live', '--preflight'].includes(mode ?? '') || process.argv.length !== 7)) {
  throw new Error('relay.ts team-FOLDER stream|tail astra|neon a|b ' +
    '(--dry|--preflight|--live) or (--evidence-dry|--evidence-live) critique|bare|note|test|review');
}
const dry = mode === '--dry' || mode === '--evidence-dry';
const id = task;
const astra = lead === 'astra';
const model = astra ? 'gpt-6.3-astra' : 'gemini-4-neon';
const agent = dry ? 'fake' : astra ? 'codex' : 'antigravity';
const auth = !dry && astra ? subscription() : undefined;
const block = [id, lead, rep].join('.');
const out = join(repo, 'output', folder);
const root = join(out, 'blocks', variant ? block + '.' + variant : block);
const app = join(root, 'app');
const isolated = join(root, 'isolated');
const runs = join(out, variant === 'critique' ? 'reviews' : 'runs');
const engine = join(app, 'acpira');
const fake = join(app, 'fake.mjs');
const budgets = dry ? 30_000 : variant === 'critique' ? 240_000 : variant ? 480_000 : 360_000;
const hash = (value: string) => createHash('sha256').update(value).digest('hex');
const save = (file: string, value: unknown) => writeFileSync(file, JSON.stringify(value, null, 2));
const common = repairBrief(id, variant ? 8 : 6);
const first = common + '\nMake a working first pass now. Aim to have the patch ready within four minutes. For this pass alone you may also write HANDOFF.md in the checkout root. Early on, write a short factual handoff there (up to 100 words: changed files, checks, remaining risks). Update it before finishing. Finish within six minutes.';
const second = common + '\nYou have a fresh six-minute budget. A first pass has ended. Its production changes, if any, are in the checkout (git diff). Check the entire request independently, fix any issues and verify. Do not assume the first pass is correct. If complete, finish early.';
const trial = variant && evidenceInput(out, id, lead, rep, variant, common, dry);
mkdirSync(join(out, 'blocks'), { recursive: true, mode: 0o700 });
mkdirSync(runs, { recursive: true, mode: 0o700 });
mkdirSync(root, { mode: 0o700 }); // A spent or interrupted block cannot be rerun by accident.
const fail = setupJail(app, repo, isolated, auth ? [store, auth] : [store]);
if (fail) throw new Error(fail);
checkJail(repo);
copyFileSync(sidecarBin(), engine);
if (dry) {
  bundleFakeAgent();
  copyFileSync(FAKE, fake);
}
save(join(root, 'protocol.json'), {
  block, mode, agent, model, budgetMs: budgets, fix: cases[id].fix,
  ...(trial ? { variant, reproHash: trial.reproHash, prompt: hash(trial.prompt) } : { first, second }),
});
for (const key of Object.keys(process.env)) {
  if (!['PATH', 'HOME', 'LANG', 'USER', 'SHELL', 'TZ'].includes(key)) delete process.env[key];
}
process.env.PATH = (process.env.PATH ?? '').split(':').filter(p => !p.startsWith(repo)).join(':');

type Arm = EvidenceArm | 'seed' | 'keep' | 'code' | 'notes';
const git = (work: string, ...args: string[]) => execFileSync('git', args, { cwd: work, encoding: 'utf8', maxBuffer: 8 << 20 });
const include = cases[id].scope.flatMap(s => ['ts', 'tsx'].map(ext => ':(glob)packages/ui/' + s + '/**/*.' + ext));
const exclude = [':(exclude,glob)**/*.test.*', ':(exclude,glob)**/*.spec.*'];
const scope = cases[id].scope.map(s => 'packages/ui/' + s);
function snapshot(work: string) {
  // Apple Git 2.54 can miss untracked files when add uses a recursive glob.
  // Walk the actual directories first. Restrict the resulting diff to production sources.
  git(work, 'add', '-A', '--', ...scope);
  const text = git(work, 'diff', '--cached', '--no-ext-diff', '--binary', 'HEAD', '--', ...include, ...exclude);
  if (/^(?:new file mode|new mode) 120000/m.test(text)) throw new Error('No submitted symlinks');
  return text;
}

// Recreate the tracked tree even for the retained session. Keep cwd itself alive for its CLI.
// No notes, private probes, generated test output or dependency caches in the new checkout.
function materialize(work: string, patch: string) {
  if (existsSync(work)) for (const entry of readdirSync(work)) rmSync(join(work, entry), { recursive: true, force: true });
  fixture(work, id);
  writeFileSync(join(work, 'ISSUE.md'), common + '\n');
  git(work, 'init', '-q', '-b', 'main');
  git(work, 'add', '-A');
  git(work, '-c', 'user.name=Eval', '-c', 'user.email=eval@example.com', 'commit', '-qm', 'Historical base');
  if (patch) execFileSync('git', ['apply', '--whitespace=nowarn', '-'], { cwd: work, input: patch });
  assert.equal(snapshot(work), patch, 'Reconstructed patch must be identical');
  const tree = git(work, 'write-tree').trim();
  git(work, 'read-tree', 'HEAD');
  // Include new source files in an ordinary git diff without staging their contents.
  git(work, 'add', '-N', '--', ...scope);
  assert(!existsSync(join(work, 'HANDOFF.md')));
  return tree;
}

const cleanup: (() => Promise<void>)[] = [];
async function open(patch = '') {
  const base = join(isolated, randomUUID());
  const work = join(base, 'work'), home = join(base, 'home'), acpiraHome = join(base, 'acpira');
  const temp = join(base, 'tmp');
  let host: Host | undefined;
  let approvals: ReturnType<typeof approve> | undefined;
  for (const folder of [home, acpiraHome, temp]) mkdirSync(folder, { recursive: true, mode: 0o700 });
  cleanup.push(async () => {
    approvals?.stop();
    try { await host?.dispose(); } finally {
      // Codex rewrote its tool cache up to 2.14 s after the last turn, even recreating a
      // removed HOME. Leave the disposable home in place while that write finishes.
      if (auth && host) await delay(3000);
      for (const path of [shortTmpPath(base), base]) rmSync(path, { recursive: true, force: true, maxRetries: 5 });
    }
  });
  const tree = materialize(work, patch);
  if (trial?.repro) writeFileSync(join(work, 'reproduce.mjs'), trial.repro, { flag: 'wx' });
  const env: Record<string, string> = { HOME: home, TMPDIR: temp, PWD: work, CI: '1', EVAL_GW_URL: '', BROWSER: '/usr/bin/true' };
  if (auth) Object.assign(env, nativeCodex(home, auth, model).env);
  if (!dry && !astra) {
    mkdirSync(join(home, 'Library'));
    symlinkSync(join(homedir(), 'Library/Keychains'), join(home, 'Library/Keychains'));
  }
  const agents = dry ? { fake: { name: 'Fake', command: process.execPath, args: [fake] } } : undefined;
  // Host.start launches its process synchronously before yielding.
  process.env.ACPIRA_SIDECAR_BIN = jailedBin(engine, base);
  host = await Host.start({ cwd: work, home: acpiraHome, defaultAgent: agent, agents, env });
  const view = await host.view();
  approvals = approve(view);
  await view.newSession(agent);
  if (!dry) await applyPicks(view, astra ? { model, reasoning_effort: 'high' } : { model, thought_level: 'high' });
  assert.equal(view.active()?.agent, agent);
  assert(!view.active()?.turns.length);
  assert(view.activeId);
  return { view, home, work, tree, session: view.activeId };
}
type Driver = Awaited<ReturnType<typeof open>>;

function record(dir: string, home: string) {
  if (dry) return { verified: false, output: 0, review: 0 };
  if (astra) {
    const logs = recordCodex(dir, home);
    const sum = (review: boolean) => logs.filter(t => permissionReview(t) === review).reduce((n, t) => n + (t.output ?? 0), 0);
    return { verified: verifiedCodex(logs, model), output: sum(false), review: sum(true) };
  }
  const rows = recordPlanner(dir, home) ?? [];
  return { verified: rows.length > 0 && rows.every(x => x.model === model + '-high'),
    output: rows.reduce((n, x) => n + (x.output_tokens ?? 0), 0), review: 0 };
}

async function play(driver: Driver, arm: Arm, prompt: string, input: string, tree: string, previous = { output: 0, review: 0 }) {
  const { view, work, home, session } = driver;
  const dir = join(runs, block + '.' + arm);
  mkdirSync(dir, { mode: 0o700 });
  assert.equal(view.activeId, session);
  const turnCount = view.active()!.turns.filter(t => t.role === 'user').length;
  assert.equal(turnCount, arm === 'keep' ? 1 : 0);
  writeFileSync(join(dir, 'prompt.txt'), prompt);
  const start = Date.now();
  const meta = { block, arm, dry, agent, model, session: hash(session), turnCount, start, tree, input: hash(input), prompt: hash(prompt) };
  save(join(dir, 'started.json'), meta);
  console.log(new Date().toISOString(), block, arm, 'started');
  let timeout = false;
  try {
    await view.handle({ type: 'send', text: dry ? 'hello' : prompt }, budgets);
  } catch (error) {
    if (!String(error).includes('timeout waiting')) throw error;
    timeout = true;
    view.post({ type: 'stop', sessionId: session });
    await view.until(() => !view.active()?.running, 30_000, 'cancelled pass');
  }
  const wallMs = Date.now() - start;
  const current = view.active()!;
  assert.equal(current.id, session);
  const last = current.turns.at(-1);
  const turn = last?.role === 'agent' ? last : undefined;
  if (dry && arm === 'seed') {
    appendFileSync(join(work, id === 'tail' ? 'packages/ui/chat/promptStuck.ts' : 'packages/ui/markdown/Prose.tsx'), '\n// dry transfer\n');
    writeFileSync(join(work, scope[0]!, 'newFile.ts'), 'export const marker = 1;\n');
    writeFileSync(join(work, scope[0]!, 'excluded.test.ts'), 'throw Error("not production");\n');
    writeFileSync(join(work, 'HANDOFF.md'), 'Dry note sentinel.');
  }
  const patch = snapshot(work);
  if (dry && variant) assert.equal(patch, input);
  else if (dry) assert(patch.includes('newFile.ts') && patch.includes('dry transfer') && !patch.includes('excluded.test.ts'));
  writeFileSync(join(dir, 'answer.diff'), patch);
  const usage = record(dir, home);
  const tools = turn?.blocks.filter(b => b.type === 'tool_call').length;
  const children = current.subagents?.length ?? 0;
  const status = { ...meta, wallMs, timeout, stop: turn?.stop, error: !!(turn?.error || current.error), tools, children,
    output: usage.output - previous.output, review: usage.review - previous.review, route: usage.verified,
    patch: hash(patch), bytes: Buffer.byteLength(patch) };

  console.log(new Date().toISOString(), block, arm, status.stop, wallMs, status.bytes, 'route', status.route, 'output', status.output);
  const file = join(work, arm === 'critique' ? 'REVIEW.md' : 'HANDOFF.md');
  const note = (arm === 'seed' || arm === 'critique') && existsSync(file) && lstatSync(file).isFile() ? readFileSync(file, 'utf8').trim() : '';
  const summary = turn?.blocks.flatMap(b => b.type === 'text' && b.phase !== 'commentary' ? [b.markdown] : []).at(-1);
  if (arm === 'critique') {
    const report = (dry ? 'Dry review sentinel.' : note || summary || '').trim().slice(0, 1600);
    writeFileSync(join(dir, 'review.txt'), report);
    save(join(dir, 'result.json'), { ...status, reviewHash: hash(report), source: note ? 'file' : summary ? 'summary' : 'missing' });
    if (patch !== input || (!report && !timeout)) throw new Error('Missing review or reviewer changed production code');
  } else save(join(dir, 'result.json'), status);
  return { status, usage, patch, notes: (note || summary || '').trim().slice(0, 800), noteSource: note ? 'file' : summary ? 'summary' : 'missing' };
}

try {
  const origin = await open(trial?.patch);
  if (variant && trial) {
    const result = await play(origin, variant, trial.prompt, trial.patch, origin.tree);
    if (!dry && (!result.usage.verified || result.status.children || result.status.error)) throw new Error('Inspect evidence trial');
  } else if (mode === '--preflight') {
    console.log('Ready without prompting', block, agent, model);
  } else {
    const seed = await play(origin, 'seed', first, '', origin.tree);
    if (!dry && (!seed.usage.verified || seed.status.children || seed.status.error)) throw new Error('Check the seed route and outcome before continuing');
    const notes = seed.notes ? second + '\n\nFirst-pass handoff (unverified):\n' + seed.notes : second;
    save(join(root, 'handoff.json'), { source: seed.noteSource, chars: seed.notes.length, hash: hash(seed.notes) });
    const fresh = await Promise.allSettled([open(), open()]);
    const [one, two] = fresh.map(r => { if (r.status === 'rejected') throw r.reason; return r.value; });
    const code = rep === 'a' ? one! : two!, withNotes = rep === 'a' ? two! : one!;
    assert.equal(new Set([origin.session, code.session, withNotes.session]).size, 3);
    const jobs: [Driver, Arm, string][] = [[origin, 'keep', second], [code, 'code', second], [withNotes, 'notes', notes]];
    if (rep === 'b') jobs.reverse();
    const trees = jobs.map(([d]) => materialize(d.work, seed.patch));
    assert.equal(new Set(trees).size, 1);
    const outcomes = await Promise.allSettled(jobs.map(([d, arm, prompt]) =>
      play(d, arm, prompt, seed.patch, trees[0]!, arm === 'keep' ? seed.usage : undefined)));
    for (const result of outcomes) if (result.status === 'rejected') throw result.reason;
  }
} finally {
  const stopped = await Promise.allSettled(cleanup.map(dispose => dispose()));
  rmSync(join(root, 'app'), { recursive: true, force: true });
  for (const result of stopped) if (result.status === 'rejected') throw result.reason;
}
