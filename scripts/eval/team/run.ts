import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { bundleFakeAgent, FAKE } from '../../../test/fakeAgentBundle';
import { checkpoints } from './checkpoints';
import { sidecarBin } from '../../lib/sidecarBin';
import { type Config, setupHelpers } from '../configs';
import { jailedBin, setupJail, shortTmpPath } from '../extend/jail';
import { HARNESSES, type ModelSpec, type HarnessSetup } from '../harnesses';
import { gatewayKey } from '../keys';
import { startMeter } from '../meter';
import { applyPicks, driveSidecar } from '../run';
import { Host } from '../../lib/host';
import { nativeCodex, recordCodex, subscription, verifiedCodex } from './subscription';
import { type Case, cases, fixture, grade, issue, repo, store } from './fixtures';

// Use each native login for the lead. The gateway is restricted to the DeepSeek helpers.
const models: Record<string, ModelSpec> = {
  neon: { id: 'gemini-4-neon', api: 'responses', catalog: 'gemini-4-neon', context: 1048576, output: 65536 },
  astra: { id: 'gpt-6.3-astra', api: 'responses', catalog: 'gpt-6.3-astra', context: 272000, output: 65536 },
};
// Retain only usage fields before removing the disposable native home and imported account.
function recordPlanner(dir: string, home: string) {
  const brain = join(home, '.gemini/antigravity-cli/brain');
  if (!existsSync(brain)) return;
  const usage = readdirSync(brain).flatMap(id => {
    const path = join(brain, id, '.system_generated/logs/transcript.jsonl');
    if (!existsSync(path)) return [];
    return readFileSync(path, 'utf8').split('\n').flatMap(line => {
      if (!line) return [];
      const { type, model, input_tokens, cache_read_tokens, output_tokens } = JSON.parse(line);
      return type === 'PLANNER_RESPONSE' && model ? [{ model, input_tokens, cache_read_tokens, output_tokens }] : [];
    });
  });
  writeFileSync(join(dir, 'planner.json'), JSON.stringify(usage, null, 2));
}

const names = ['red', 'blue', 'green'];
const boardHelp = `A shared task board is available. From the checkout root use node board.mjs NAME read [after-seq], claim KEY "scope", post PERSON_OR_all "evidence", block KEY "why", or done KEY "result". Use your name in place of NAME. Claims are atomic. Each command returns board state. Read before work and integration, claim your part, and share actionable discoveries directly with affected peers while they can still act. Addressed notes require a read, they do not wake anyone. Do not poll.`;
const free = `You may delegate to @Red, @Blue and @Green via ask_agent, individually or together as @Crew. Choose how many, including none. Use at most one thread per person, three workers total. Do not subdelegate. All share this checkout. Assign disjoint file ownership; avoid reverting others. You own integration and final checks.`;
const [folder, task, lead, mode, flag] = process.argv.slice(2);
if (!folder || !/^[a-zA-Z0-9-]+$/.test(folder) || !task || !Object.hasOwn(cases, task) ||
    !lead || !Object.hasOwn(models, lead) || !mode || !['solo', 'free', 'board', 'crew', 'crew-board'].includes(mode) ||
    !['--dry', '--live', '--preflight'].includes(flag ?? '') || process.argv.length !== 7) {
  throw new Error('run.ts FOLDER stream|tail neon|astra solo|free|board|crew|crew-board --dry|--live|--preflight');
}
const dry = flag === '--dry';
const id = task as Case;
const model = models[lead]!;
const native = lead === 'neon' && !dry;
const auth = lead === 'astra' && !dry ? subscription() : undefined;
const preflight = flag === '--preflight';
const runId = [task, lead, mode].join('.');
const root = resolve(repo, 'output', folder);
const runs = join(root, 'runs');
const dir = join(runs, runId);
const work = join(dir, 'work');
const home = join(dir, 'home');
const acpiraHome = join(dir, 'acpira');
const app = join(root, 'app');
const agentBin = join(app, 'acpira');
const fake = join(app, 'fake.mjs');
const fail = setupJail(app, repo, runs, auth ? [store, auth] : [store]);
if (fail) throw new Error(fail);
mkdirSync(runs, { recursive: true });
mkdirSync(dir, { mode: 0o700 }); // Refuse to overwrite a started cell, including an interrupted one.
for (const d of [home, acpiraHome, join(dir, 'tmp')]) mkdirSync(d);
if (!existsSync(agentBin)) copyFileSync(sidecarBin(), agentBin);
if (dry) {
  bundleFakeAgent();
  copyFileSync(FAKE, fake);
}
fixture(work, id);
const board = mode === 'board' || mode === 'crew-board';
// Preserve the original pilot. Explicit crew modes keep staffing constant across both cases.
const paired = mode === 'crew' || mode === 'crew-board';
const summon = paired || (mode === 'board' && id === 'tail');
const roles = id === 'tail'
  ? 'Red owns prompt identity in chat/promptStuck.ts. Blue owns scroll behaviour in chat/useBottomFollow.ts. Green owns the Thread integration in shell/Thread.tsx. Lead owns any other integration and verification.'
  : 'Red owns parsing and streaming of reference definitions in a new markdown/streamReferences.ts. Blue owns animation continuity in markdown/glyphRuns.ts and markdown/streamMotion.ts. Green owns rendering in markdown/Prose.tsx and markdown/Link.tsx and wires in the parser. Lead owns any other integration and verification.';
const pairedBrief = 'Call @Crew exactly once as your first tool action via the Acpira MCP ask_agent tool (agent="crew"). Use the fixed assignments from ISSUE.md for all three, without reassignment or extra workers. Share a checkout. Members must report any cross-file dependency and their test results. Lead checks integration after workers finish and may fix any remaining issue. Leave time to verify and deliver within the deadline.';
const crew = 'Call @Crew once immediately via the acpira MCP ask_agent tool (agent="crew"), with a single brief naming distinct assignments for Red, Blue and Green. They share the checkout. Give disjoint ownership' +
  (board ? ' and ask them to use the board to exchange progress and evidence' : '') +
  '. Do not create other workers. You own integration and final checks.';
if (board) copyFileSync(join(import.meta.dirname, 'board.mjs'), join(work, 'board.mjs'));
const instructions = issue(id) + (paired ? '\n' + roles + (id === 'tail'
  ? ' A prompt visible at the head of a cut reply must remain editable even before earlier history is loaded. Close the editor when the turn is replaced.'
  : ' Verify both an unfinished reference and its final resolution through the renderer, including more than one link.') : '');
writeFileSync(join(work, 'ISSUE.md'), instructions + '\n');
const git = (...args: string[]) => execFileSync('git', args, { cwd: work, encoding: 'utf8' });
git('init', '-q', '-b', 'main');
git('add', '-A');
const startingTree = git('write-tree').trim();
const key = dry || preflight || mode === 'solo' ? '' : gatewayKey();
const keychain = join(home, 'Library/Keychains');
// Never pass the meter's credentials or the caller's CLI homes to a writer.
for (const k of Object.keys(process.env)) {
  if (!['PATH', 'HOME', 'LANG', 'USER', 'SHELL', 'TZ', 'EVAL_GW_URL'].includes(k)) delete process.env[k];
}
process.env.PATH = (process.env.PATH ?? '').split(':').filter(p => !p.startsWith(repo)).join(':');
process.env.ACPIRA_SIDECAR_BIN = jailedBin(agentBin, dir);
process.chdir(work);
const timeline = paired ? checkpoints(join(root, 'checkpoints', runId), work, startingTree, id) : undefined;
const meter = await startMeter({ log: join(dir, 'calls.ndjson'), keys: { gw: key },
  allow: (run, name) => !preflight && names.includes(run) && name === 'deepseek-v4.1-flash' });
try {
  const baseFor = (name: string) => meter.url + '/r/' + name + '/gw';
  if (native) {
    mkdirSync(join(home, 'Library'));
    symlinkSync(join(homedir(), 'Library/Keychains'), keychain);
  }
  const setup: HarnessSetup = auth ? nativeCodex(home, auth, model.id) : native ? { agent: 'antigravity', env: { BROWSER: '/usr/bin/true' }, unmetered: true } : HARNESSES['acpira-high']!({ home, acpiraHome, base: baseFor('lead'), model });
  const team: Config = {
    harness: 'workers', model: model.id,
    helpers: names.map(n => ({
      id: n, name: n[0]!.toUpperCase() + n.slice(1), agent: 'acpira', model: 'deepseek-v4.1-flash', effort: 'high',
      duty: 'executor', mode: 'work', when: 'Independent piece of this task. Parallel work in a shared checkout.',
    })),
    groups: [{ id: 'crew', name: 'Crew', members: names, when: 'All three together. Address each in the brief.' }],
  };
  if (mode !== 'solo') {
    setupHelpers(team, { home, acpiraHome, baseFor });
    const file = join(acpiraHome, 'subagents.json');
    const roster = JSON.parse(readFileSync(file, 'utf8'));
    for (const p of roster.personas) {
      p.brief += ' Your name is ' + p.id + '. Read ISSUE.md. Only do your assignment. Do not delegate. Respect concurrent work.';
      if (board) p.brief += ' ' + boardHelp;
    }
    writeFileSync(file, JSON.stringify(roster));
  }
  const agents = dry ? { acpira: { name: 'Fake', command: process.execPath, args: [fake] } } : undefined;
  const prompt = dry ? (mode === 'solo' ? 'hello' : 'mcp-call:ask_agent {"agent":"crew","prompt":"relay: dry run","title":"Dry run"}')
    : [instructions, mode === 'solo' ? 'Work alone.' : paired ? pairedBrief : summon ? crew : free, native ? 'Use no native subagents or swarm. Only the listed Acpira workers via the acpira MCP server are eligible.' : '', board ? 'Your name is lead. ' + boardHelp : ''].join('\n');
  writeFileSync(join(dir, 'prompt.txt'), prompt);
  const picks: Record<string, string> = native ? { model: model.id, thought_level: 'high' } :
    auth ? { model: model.id, reasoning_effort: 'high' } : { model: 'evalgw/' + model.id };
  if (preflight) {
    const host = await Host.start({ cwd: work, home: acpiraHome, defaultAgent: setup.agent, env: {
      HOME: home, TMPDIR: join(dir, 'tmp'), PWD: work, CI: '1', EVAL_GW_URL: '', ...setup.env,
    } });
    try {
      const view = await host.view();
      await view.newSession(setup.agent);
      await applyPicks(view, picks);
      console.log('Ready, no prompt sent', setup.agent, picks, view.active()?.status);
    } finally { await host.dispose(); }
  } else {
    const start = Date.now();
    const outcome = await driveSidecar(setup, {
      runId, home, acpiraHome, work, prompt, timeoutMin: dry ? 1 : 12, observe: timeline?.start,
      picks, agents,
      env: { TMPDIR: join(dir, 'tmp'), PWD: work, CI: '1', EVAL_GW_URL: '' },
    });
    const wallS = Math.round((Date.now() - start) / 1000);
    timeline?.stop();
    writeFileSync(join(dir, 'outcome.json'), JSON.stringify(outcome, null, 2));
    if (native) recordPlanner(dir, home);
    const codex = auth ? recordCodex(dir, home) : [];
    git('add', '-A');
    writeFileSync(join(dir, 'answer.diff'), git('diff', '--cached', '--no-ext-diff', startingTree));
    if (auth) {
      rmSync(join(home, '.codex/auth.json'), { force: true });
      setupJail(app, repo, runs, [store]);
    }
    const checks = grade(dir, id, work);
    const eventsFile = join(work, '.board.sqlite');
    if (board && existsSync(eventsFile)) {
      const db = new DatabaseSync(eventsFile, { readOnly: true });
      writeFileSync(join(dir, 'board.json'), JSON.stringify(db.prepare('SELECT * FROM events ORDER BY seq').all(), null, 2));
      db.close();
    }
    const calls = meter.calls;
    const valid = !dry && !outcome.failure && !outcome.error && !outcome.timedOut && outcome.stop === 'end_turn' &&
      (native || verifiedCodex(codex, model.id)) &&
    calls.every(c => names.includes(c.run) && c.model === 'deepseek-v4.1-flash');
    const result = { runId, dry, valid, summon, driver: setup.agent, meteredLead: false, wallS, checks, stop: outcome.stop, timeout: outcome.timedOut, calls: calls.length,
      errors: calls.filter(c => c.error).length, workers: outcome.subagents?.length ?? 0,
      input: calls.reduce((s, c) => s + c.input, 0), output: calls.reduce((s, c) => s + c.output, 0) };
    writeFileSync(join(dir, 'result.json'), JSON.stringify(result, null, 2));
    console.log(result);
  }
} finally {
  timeline?.stop();
  if (native) {
    // The host can import a native sign-in on session startup, even without an explicit account action.
    rmSync(keychain, { force: true });
  }
  for (const name of [home, acpiraHome]) rmSync(name, { recursive: true, force: true });
  await meter.stop();
  rmSync(shortTmpPath(dir), { recursive: true, force: true });
}
