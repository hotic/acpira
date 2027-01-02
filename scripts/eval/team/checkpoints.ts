import { execFileSync } from 'node:child_process';
import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { View } from '../../lib/host';
import { cases, type Case } from './fixtures';

// Save source snapshots outside the writer's sandbox without touching its index. No tests while the clock runs.
export function checkpoints(dir: string, work: string, tree: string, id: Case) {
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const env = { ...process.env, GIT_INDEX_FILE: join(dir, 'index') };
  const git = (...args: string[]) => execFileSync('git', args, { env, cwd: work, encoding: 'utf8', maxBuffer: 8 << 20 });
  git('read-tree', tree);
  let timer: NodeJS.Timeout | undefined;
  return {
    start(view: View) {
      const t0 = Date.now();
      let minute = 0, collected = false;
      const tick = () => {
        const ms = Date.now() - t0;
        const children = view.active()?.subagents ?? [];
        const members = children.filter(c => c.harness?.group === 'crew');
        const finished = new Set(members.map(c => c.harness?.thread)).size === 3 && members.every(c => c.state === 'completed');
        const delivery = finished && !collected;
        if (Math.floor(ms / 60000) === minute && !delivery) return;
        minute = Math.floor(ms / 60000);
        collected ||= delivery;
        const label = delivery ? 'collected' : String(minute);
        const states = children.map(c => c.state);
        const log = join(dir, 'timeline.ndjson');
        try {
          git('add', '-A', '--', ...cases[id].scope.map(s => 'packages/ui/' + s));
          const diff = git('diff', '--cached', '--no-ext-diff', tree);
          writeFileSync(join(dir, label + '.diff'), diff);
          appendFileSync(log, JSON.stringify({ label, ms, states, bytes: Buffer.byteLength(diff) }) + '\n');
        } catch {
          appendFileSync(log, JSON.stringify({ label, ms, states, missed: true }) + '\n');
        }
      };
      timer = setInterval(tick, 1000);
    },
    stop() { clearInterval(timer); },
  };
}
