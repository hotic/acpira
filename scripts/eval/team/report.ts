import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import type { SessionView } from '@acpira/shared/transcript';
import type { Call } from '../meter';
import { permissionReview, verifiedCodex, type NativeTrace } from './subscription';
import { cases, type Case, repo } from './fixtures';

// Collect only counts and model identity. Raw transcripts and account files stay out of reports.
interface Step { model: string; input_tokens?: number; cache_read_tokens?: number; output_tokens?: number }
interface Event { actor: string; action: string; task: string; seq: number }
interface Result { runId: string; dry: boolean; valid: boolean; wallS: number; timeout: boolean; stop?: string; checks: { ok: boolean; total: number; failed: string[] } }
const json = <T>(file: string): T => JSON.parse(readFileSync(file, 'utf8'));
const lines = <T>(file: string): T[] => existsSync(file) ? readFileSync(file, 'utf8').trim().split('\n').filter(Boolean).map(s => JSON.parse(s)) : [];

function summarize(dir: string, result: Result) {
  const session = json<SessionView>(join(dir, 'session.json'));
  const children = session.subagents ?? [];
  const native = session.agent === 'antigravity';
  const calls = lines<Call>(join(dir, 'calls.ndjson'));
  const codexFile = join(dir, 'codex.json');
  const codex = existsSync(codexFile) ? json<NativeTrace[]>(codexFile) : [];
  const reviews = codex.filter(permissionReview);
  const plannerFile = join(dir, 'planner.json');
  const planner = native && existsSync(plannerFile) ? json<Step[]>(plannerFile) : [];
  // Antigravity reports uncached input separately. The proxy already includes cache hits in input.
  const traces = [
    ...calls.map(c => ({ actor: c.run, model: c.responseModel, input: c.input, cached: c.cacheRead, output: c.output, error: c.error })),
    ...codex.filter(t => !permissionReview(t)).map(t => ({ actor: 'lead', model: t.models.join(), input: t.input, cached: t.cached, output: t.output, error: undefined })),
    ...planner.map(s => ({ actor: 'lead', model: s.model, input: (s.input_tokens ?? 0) + (s.cache_read_tokens ?? 0),
      cached: s.cache_read_tokens ?? 0, output: s.output_tokens ?? 0, error: undefined })),
  ];
  const models = (lead: boolean) => [...new Set(traces.filter(t => (t.actor === 'lead') === lead && !t.error).map(t => t.model))];
  const [task, lead, mode] = result.runId.split('.');
  const expected = lead === 'neon' ? 'gemini-4-neon-high' : 'gpt-6.3-astra';
  // Distinguish real worker calls from background requests on a helper route before it was summoned.
  const workerCalls = calls.filter(t => children.some(c => c.harness?.persona === t.run && t.t >= c.announcedAt));
  const meteredLead = calls.some(c => c.run === 'lead');
  const matched = (session.agent !== 'codex' || (!meteredLead && verifiedCodex(codex, expected))) &&
    models(true).length === 1 && models(true)[0] === expected &&
    models(false).every(m => m === 'deepseek-v4.1-flash') && children.every(c => c.harness?.agent === 'acpira' &&
      workerCalls.some(t => t.run === c.harness?.persona && t.responseModel === 'deepseek-v4.1-flash'));
  const boardPath = join(dir, 'board.json');
  const events = existsSync(boardPath) ? json<Event[]>(boardPath) : [];
  const posts = events.filter(e => e.action === 'post');
  // A post appearing on a later board read establishes delivery, not whether the actor acted on it.
  const peerPosts = posts.filter(e => e.actor !== 'lead' && e.task.toLowerCase() !== 'lead');
  const visible = (e: Event, r: Event) => r.seq > e.seq && r.actor !== 'lead' && r.actor !== e.actor &&
    (e.task.toLowerCase() === 'all' || e.task.toLowerCase() === r.actor) && (r.action !== 'read' || Number(r.task) < e.seq);
  const peerDelivered = peerPosts.filter(e => events.some(r => visible(e, r))).length;
  const peerRead = peerPosts.filter(e => events.some(r => r.action === 'read' && visible(e, r))).length;
  const direct = peerPosts.filter(e => e.task.toLowerCase() !== 'all');
  const directRead = direct.filter(e => events.some(r => r.action === 'read' && visible(e, r))).length;
  const id = task as Case;
  const total = cases[id].total;
  // One follow-up is another node in the same thread. Only the initial group round counts as staffing.
  const threads = new Map<string, typeof children[number]>();
  for (const child of children) {
    const key = child.harness?.thread ?? child.id;
    const previous = threads.get(key);
    if (!previous || child.announcedAt < previous.announcedAt) threads.set(key, child);
  }
  const group = [...threads.values()].filter(c => c.harness?.group === 'crew').map(c => c.harness?.persona);
  const allEnded = children.length > 0 && children.every(c => c.state === 'completed' && c.endedAt);
  const lastWorkerS = allEnded ? Math.round((Math.max(...children.map(c => c.endedAt!)) - Date.parse(session.createdAt)) / 1000) : null;
  const leadOutput = traces.filter(t => t.actor === 'lead').reduce((s, t) => s + t.output, 0);
  const workerOutput = workerCalls.reduce((s, t) => s + t.output, 0);
  const output = traces.reduce((s, t) => s + t.output, 0);
  const staffing = mode === 'solo' ? children.length === 0 :
    mode === 'crew' || mode === 'crew-board' || (id === 'tail' && mode === 'board') ?
      threads.size === 3 && [...group].sort().join(',') === 'blue,green,red' : threads.size <= 3;
  const verified = result.valid && matched && staffing && result.checks.total === total;
  return {
    cell: result.runId, fix: cases[id].fix, driver: session.agent, lead: models(true), other: models(false), matched,
    verdict: result.timeout ? 'timeout' : !verified ? 'check run' : result.checks.ok ? 'pass' : 'fail',
    seconds: result.wallS, tests: [result.checks.total - result.checks.failed.length, total], failed: result.checks.failed,
    threads: threads.size, rounds: children.length,
    group, staffing,
    unfinished: children.filter(c => c.state !== 'completed').map(c => c.state),
    firstWorkerS: children.length ? Math.round((Math.min(...children.map(c => c.announcedAt)) - Date.parse(session.createdAt)) / 1000) : null,
    lastWorkerS, afterWorkersS: lastWorkerS !== null ? result.wallS - lastWorkerS : null,
    board: { records: events.length, posts: posts.length, peerPosts: peerPosts.length, peerDelivered, peerRead,
      directPosts: direct.length, directRead },
    requests: traces.length, errors: traces.filter(t => t.error).length,
    input: traces.reduce((s, t) => s + t.input, 0), cached: traces.reduce((s, t) => s + t.cached, 0),
    reviewOutput: reviews.reduce((s, t) => s + (t.output ?? 0), 0), meteredLead,
    output, leadOutput, workerOutput, otherOutput: output - leadOutput - workerOutput,
  };
}

const cells = new Map<string, ReturnType<typeof summarize>>();
for (const folder of process.argv.slice(2)) {
  const runs = join(repo, 'output', folder, 'runs');
  for (const name of readdirSync(runs)) {
    const file = join(runs, name, 'result.json');
    if (!existsSync(file)) continue;
    const result = json<Result>(file);
    if (result.dry) continue;
    const summary = summarize(join(runs, name), result);
    const prior = cells.get(name);
    if (prior?.matched && summary.matched) throw new Error('Duplicate run: ' + name);
    if (!prior || summary.matched) cells.set(name, summary);
  }
}
console.log(JSON.stringify([...cells.values()].sort((a, b) => a.cell.localeCompare(b.cell)), null, 2));
