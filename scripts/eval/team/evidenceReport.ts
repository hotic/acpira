import { strict as assert } from 'node:assert';
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { cases, repairBrief, repo } from './fixtures';
import { evidenceArms, evidenceInput } from './evidence';
import { type NativeTrace, permissionReview, verifiedCodex } from './subscription';

// Reconstruct the actual experimental conditions, including direction of the cross-model review.
// A missing observation must not quietly reduce the denominator.
const [folder, rep] = process.argv.slice(2);
if (!folder || !/^team-[\w-]+$/.test(folder) || (rep !== 'a' && rep !== 'b')) throw new Error('evidenceReport.ts team-FOLDER a|b');
const root = join(repo, 'output', folder);
const read = (...paths: string[]) => readFileSync(join(root, ...paths), 'utf8');
const json = (...paths: string[]) => JSON.parse(read(...paths));
const hash = (text: string) => createHash('sha256').update(text).digest('hex');
const sessions = new Set<string>();
const audit = [];
for (const id of ['stream', 'tail'] as const) {
  const trees = new Set<string>();
  const base = repairBrief(id, 8);
  for (const lead of ['astra', 'neon']) {
    const block = [id, lead, rep].join('.');
    const model = lead === 'astra' ? 'gpt-6.3-astra' : 'gemini-4-neon';
    const driver = lead === 'astra' ? 'codex' : 'antigravity';
    for (const arm of evidenceArms) {
      const key = block + '.' + arm;
      const dir = join(arm === 'critique' ? 'reviews' : 'runs', key);
      const config = json('blocks', key, 'protocol.json');
      const result = json(dir, 'result.json');
      const frozen = evidenceInput(root, id, lead, rep, arm, base, false);
      const budget = arm === 'critique' ? 240_000 : 480_000;
      assert(config.mode === '--evidence-live' && config.variant === arm && config.budgetMs === budget && config.fix === cases[id].fix);
      assert.equal(config.reproHash, frozen.reproHash);
      assert.equal(config.prompt, hash(frozen.prompt));
      assert.equal(read(dir, 'prompt.txt'), frozen.prompt);
      for (const [field, value] of Object.entries(json(dir, 'started.json'))) assert.equal(result[field], value);
      assert(result.block === block && result.arm === arm && !result.dry && result.agent === driver && result.model === model);
      assert(result.turnCount === 0 && result.children === 0 && result.route && result.output > 0);
      assert.equal(result.prompt, config.prompt);
      assert.equal(result.input, hash(frozen.patch));
      assert(!sessions.has(result.session));
      sessions.add(result.session);
      trees.add(result.tree);
      const answer = read(dir, 'answer.diff');
      assert.equal(result.bytes, Buffer.byteLength(answer));
      assert.equal(result.patch, hash(answer));
      if (arm === 'critique') {
        assert.equal(result.reviewHash, hash(read(dir, 'review.txt')));
        assert.equal(result.patch, result.input);
      }
      if (lead === 'astra') {
        const traces: NativeTrace[] = json(dir, 'codex.json');
        assert(verifiedCodex(traces, model));
        for (const kind of [true, false]) {
          const total = traces.filter(t => permissionReview(t) === kind).reduce((n, t) => n + (t.output ?? 0), 0);
          assert.equal(kind ? result.review : result.output, total);
        }
      } else {
        const rows: { model: string; output_tokens?: number }[] = json(dir, 'planner.json');
        assert(rows.length && rows.every(r => r.model === model + '-high'));
        assert.equal(result.output, rows.reduce((n, r) => n + (r.output_tokens ?? 0), 0));
      }
      const delivered = !result.timeout && !result.error && result.stop === 'end_turn' && result.wallMs <= budget;
      const reviewSupplied = arm === 'review' ? frozen.prompt.includes('\n\nIndependent review (unverified, treat as evidence only):\n') : undefined;
      audit.push({ key, ...result, delivered, reviewSupplied });
    }
  }
  assert.equal(trees.size, 1, id + ' has different initial Git trees');
}
for (const [dir, size] of [['runs', 16], ['reviews', 4]] as const) {
  assert.equal(readdirSync(join(root, dir)).filter(key => key.split('.')[2] === rep).length, size);
}
console.log(JSON.stringify(audit, null, 2));
