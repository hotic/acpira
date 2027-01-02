import { strict as assert } from 'node:assert';
import { execFile } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { checkJail, setupJail, shortTmpPath } from '../extend/jail';
import { type Case, cases, fixture, grade, repo, store, test } from './fixtures';

// A task is usable only if the parent passes its public suite, fails the hidden assertions, and the
// reference fix passes the very same hidden suite when transplanted into that parent.
const base = join(repo, 'output');
mkdirSync(base, { recursive: true });
const root = mkdtempSync(join(base, 'team-check-'));
console.log(root);
const fail = setupJail(join(root, 'app'), repo, join(root, 'runs'), [store]);
if (fail) throw new Error(fail);
checkJail(repo);

// Exercise competing processes on one board, including a rejected update and subsequent cursor delivery.
const board = join(root, 'board.mjs');
copyFileSync(join(import.meta.dirname, 'board.mjs'), board);
const run = (...args: string[]) => promisify(execFile)(process.execPath, [board, ...args]);
const members = ['red', 'blue', 'green'];
const claims = await Promise.allSettled(members.map(name => run(name, 'claim', 'fix')));
assert.equal(claims.filter(r => r.status === 'fulfilled').length, 1);
const owner = members[claims.findIndex(r => r.status === 'fulfilled')]!;
const other = members.find(name => name !== owner)!;
await assert.rejects(run(other, 'done', 'fix'), /Only the current owner/);
await run(owner, 'block', 'fix', 'waiting for repro');
await run(other, 'post', owner, 'reproduced');
const read = JSON.parse((await run(owner, 'read', '2')).stdout);
assert.deepEqual(read.events.map((e: { note: string }) => e.note), ['reproduced']);
await run(owner, 'done', 'fix');
assert.equal(JSON.parse((await run('lead', 'read')).stdout).tasks[0].status, 'done');
console.log('Concurrent claims, ownership and board delivery passed');
for (const id of Object.keys(cases) as Case[]) {
  const results = [false, true].map(solved => {
    const dir = join(root, 'runs', id + (solved ? '-fixed' : '-broken'));
    const work = join(dir, 'work');
    for (const name of ['home', 'tmp']) mkdirSync(join(dir, name), { recursive: true });
    fixture(work, id, solved);
    try {
      const visible = test(dir, work, ['packages/ui/' + cases[id].visible], 'visible');
      const hidden = grade(dir, id, work);
      console.log(id, solved ? 'reference' : 'parent', { visible, hidden });
      if (!visible.ok || hidden.ok !== solved || hidden.total !== cases[id].total ||
          hidden.failed.length !== (solved ? 0 : cases[id].regressions)) throw new Error('invalid ' + id);
      return hidden;
    } finally {
      rmSync(shortTmpPath(dir), { recursive: true, force: true });
    }
  });
  if (results[0]!.total !== results[1]!.total) throw new Error('inconsistent test count');
  writeFileSync(join(root, id + '.json'), JSON.stringify(results, null, 2));
}
