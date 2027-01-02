import { strict as assert } from 'node:assert';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { cases, repo } from './fixtures';
import { type NativeTrace, permissionReview, verifiedCodex } from './subscription';

// Audit identities and pairing from disk. No model, fixture, or private account store needed.
const [folder, ...grades] = process.argv.slice(2);
if (!folder || !/^team-[\w-]+$/.test(folder) || grades.some(g => !/^team-deep-[\w-]+$/.test(g))) {
  throw new Error('relayReport.ts team-FOLDER [team-deep-RESULT ...]');
}
const root = join(repo, 'output', folder);
const read = (dir: string, path: string) => readFileSync(join(dir, path), 'utf8');
const json = (dir: string, path: string) => JSON.parse(read(dir, path));
const hash = (text: string) => createHash('sha256').update(text).digest('hex');
interface Grade { name: string; before: { total: number; failed: string[] }; extra: { total: number; failed: string[] }; editor?: boolean; ungraded?: string }
const scores = new Map<string, Grade>();
for (const g of grades) {
  const data: Grade[] = json(join(repo, 'output', g), 'scores.json');
  for (const s of data.filter(s => s.name.startsWith(folder + '.'))) {
    assert(!scores.has(s.name), 'Repeated grade for ' + s.name);
    scores.set(s.name, s);
  }
}
const unique = new Set<string>();
const rows = [];
for (const block of readdirSync(join(root, 'blocks')).sort()) {
  const path = join(root, 'blocks', block);
  const config = json(path, 'protocol.json');
  if (config.mode === '--preflight') continue;
  const dry = config.mode === '--dry';
  const [id, lead] = block.split('.');
  assert((id === 'tail' || id === 'stream') && (lead === 'astra' || lead === 'neon'));
  const model = lead === 'astra' ? 'gpt-6.3-astra' : 'gemini-4-neon';
  const driver = dry ? 'fake' : lead === 'astra' ? 'codex' : 'antigravity';
  assert.equal(config.fix, cases[id].fix);
  assert.equal(config.budgetMs, dry ? 30_000 : 360_000);
  const note = json(path, 'handoff.json');
  const results = ['seed', 'keep', 'code', 'notes'].map(arm => {
    const key = block + '.' + arm;
    const dir = join(root, 'runs', key);
    assert(existsSync(join(dir, 'result.json')), 'Missing ' + key);
    const meta = json(dir, 'result.json');
    for (const [k, v] of Object.entries(json(dir, 'started.json'))) assert.equal(meta[k], v);
    assert(meta.block === block && meta.arm === arm && meta.agent === driver && meta.model === model && meta.dry === dry);
    assert.equal(meta.children, 0);
    assert.equal(meta.turnCount, arm === 'keep' ? 1 : 0);
    if (arm !== 'keep') {
      assert(!unique.has(meta.session), 'Reused a session for ' + key);
      unique.add(meta.session);
    }
    const prompt = read(dir, 'prompt.txt');
    assert.equal(hash(prompt), meta.prompt);
    if (arm === 'notes' && note.chars) {
      const prefix = config.second + '\n\nFirst-pass handoff (unverified):\n';
      assert(prompt.startsWith(prefix));
      assert.equal(note.hash, hash(prompt.slice(prefix.length)));
      assert.equal(note.chars, prompt.length - prefix.length);
    } else assert.equal(prompt, arm === 'seed' ? config.first : config.second);
    const patch = read(dir, 'answer.diff');
    assert.equal(hash(patch), meta.patch);
    assert.equal(Buffer.byteLength(patch), meta.bytes);
    let cumulative = 0, review = 0;
    if (!dry && lead === 'astra') {
      const logs: NativeTrace[] = json(dir, 'codex.json');
      assert(verifiedCodex(logs, model), 'Check native Codex identity for ' + key);
      for (const log of logs) {
        if (permissionReview(log)) review += log.output ?? 0;
        else cumulative += log.output;
      }
    } else if (!dry) {
      const planner: { model: string; output_tokens?: number }[] = json(dir, 'planner.json');
      assert(planner.length > 0 && planner.every(p => p.model === model + '-high'));
      cumulative = planner.reduce((s, p) => s + (p.output_tokens ?? 0), 0);
    }
    const score = scores.get(folder + '.' + key);
    if (grades.length) assert(score, 'Missing grade for ' + key);
    const graded = score && !score.ungraded;
    if (graded) {
      assert(score.before.total === cases[id].total && score.extra.total === 10);
      if (id === 'tail') assert.equal(typeof score.editor, 'boolean');
    }
    const failures = graded ? score.before.failed.length + score.extra.failed.length + Number(score.editor === false) : undefined;
    const delivered = !dry && meta.route && !meta.timeout && !meta.error && meta.stop === 'end_turn' && meta.wallMs <= config.budgetMs;
    return { ...meta, cumulative, reviewCumulative: review, delivered, failures,
      rawPass: graded ? delivered && failures === 0 : undefined, ungraded: score?.ungraded };
  });
  const [seed, keep, code, notes] = results;
  assert.equal(keep.session, seed.session);
  assert.equal(seed.input, hash(''));
  assert.equal(code.prompt, keep.prompt);
  assert.equal(new Set([keep.tree, code.tree, notes.tree]).size, 1);
  for (const result of results) {
    if (result !== seed) assert.equal(result.input, seed.patch);
    assert.equal(result.output, result.cumulative - (result === keep ? seed.output : 0));
    assert.equal(result.review, result.reviewCumulative - (result === keep ? seed.review : 0));
    assert(dry || (result.route && result.output > 0), 'Missing usage or route for ' + block + '.' + result.arm);
  }
  const starts = [keep.start, code.start, notes.start];
  rows.push({ block, dry, noteSource: note.source, noteChars: note.chars, skewMs: Math.max(...starts) - Math.min(...starts), results });
}
assert(rows.length > 0);
console.log(JSON.stringify(rows, null, 2));
