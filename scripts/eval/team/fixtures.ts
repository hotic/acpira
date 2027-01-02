import { execFileSync, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { jailed } from '../extend/jail';

export const repo = resolve(import.meta.dirname, '../../..');
export const store = join(repo, 'node_modules/.pnpm');
export const cases = {
  stream: {
    fix: '8048bd2c6', total: 88, regressions: 3,
    suites: ['markdown/Prose.test.ts'],
    visible: 'markdown/Prose.test.ts',
    scope: ['markdown'],
    prompt: `Fix streamed Markdown reference links and glyph animation in packages/ui/markdown.
A streamed CJK sentence with a [label][id] link must show readable label text even while the second bracket pair is being typed. Hide the unfinished reference and definition syntax, preserve punctuation, and never activate an incomplete URL. A definition is complete at a line break or stream end. Use existing link safety rules. Preserve literal brackets (including array subscripts), escaped brackets, inline and fenced code. Unresolved links at rest must return to normal Markdown.
A late definition can force a document-wide reparse. Do not replay the entrance of old paragraphs. Animate only genuinely new text afterwards. When a tight list turns loose and React reparents a still-fading run, keep its elapsed animation time. Preserve splitting and ordinary non-streaming behavior.`,
  },
  tail: {
    fix: 'f855895d4', total: 22, regressions: 2,
    suites: ['test/bottomFollow.test.ts', 'test/promptStuck.test.ts'],
    visible: 'test/promptStuck.test.ts',
    scope: ['chat', 'shell'],
    prompt: `Fix inline edit resubmission and scroll following in the windowed transcript (packages/ui/chat and packages/ui/shell).
Editing an earlier prompt from inside the scroller must immediately jump to the new tail, even while reading history. Truncating the old reply can cause the browser to clamp scrollTop, then the layout grows, then a delayed scroll arrives, then recycled rows remount above. Keep following throughout that sequence without fighting real subsequent reader gestures.
A window may start mid-reply. Track the last represented prompt in Thread, including the window's earlier.prompt fallback. Restoring the same legacy id-less prompt while prepending history must not count as a send. Edits creating a new id must count. Keep automatic compaction and same-id updates stable.
Expose and use tailPrompt(turns, turnOffset, earlier?, previous?) in chat/promptStuck.ts. Its return is { index, turn } with an absolute index, or undefined. Preserve the previous object for an unchanged legacy prompt at the same index. Keep the current useBottomFollow call signature.`,
  },
};
export type Case = keyof typeof cases;
const ui = 'packages/ui/';
const files = ['packages/ui', 'packages/shared', 'packages/plugin-ui', 'tsconfig.base.json', 'test/i18nSetup.ts', 'docs/dev/webview.md', 'docs/dev/ui-motion-layout.md'];

function unpack(work: string, rev: string, paths: string[]) {
  const tar = execFileSync('git', ['archive', rev, ...paths], { cwd: repo, maxBuffer: 128 << 20 });
  execFileSync('tar', ['-xf', '-'], { cwd: work, input: tar });
}

// Give each snapshot its own workspace links. In particular @acpira/shared must never point to today's checkout.
function linkDeps(work: string, pkg: string) {
  const local = join(work, pkg, 'node_modules');
  mkdirSync(local, { recursive: true });
  const dependencies = pkg ? Object.keys(JSON.parse(readFileSync(join(work, pkg, 'package.json'), 'utf8')).dependencies ?? {}) : ['vitest', '@acpira/shared'];
  for (const dep of dependencies) {
    const origin = join(repo, pkg, 'node_modules', dep);
    const target = dep.startsWith('@acpira/') ? join(work, 'packages', dep.slice(8)) : realpathSync(origin);
    if (!target.startsWith(store + '/') && !target.startsWith(work + '/')) throw new Error('non-isolated link ' + dep);
    mkdirSync(dirname(join(local, dep)), { recursive: true });
    symlinkSync(target, join(local, dep));
  }
}

export function fixture(work: string, id: Case, solved = false) {
  mkdirSync(work, { recursive: true });
  unpack(work, cases[id].fix + (solved ? '' : '^'), files);
  writeFileSync(join(work, 'package.json'), '{"name":"historical-ui","private":true,"type":"module"}\n');
  // Scroll tests do not use translations. That historical checkout has a broken zh-TW dictionary.
  const setupFiles = id === 'stream' ? ['./test/i18nSetup.ts'] : [];
  writeFileSync(join(work, 'vitest.config.mjs'), 'export default ' + JSON.stringify({ test: { setupFiles, testTimeout: 15000 } }));
  writeFileSync(join(work, '.gitignore'), 'node_modules/\n.board*\n');
  for (const pkg of ['', 'packages/ui', 'packages/shared', 'packages/plugin-ui']) linkDeps(work, pkg);
}

export function issue(id: Case, minutes = 12) {
  const task = cases[id];
  return task.prompt + `\nStay inside this isolated historical checkout. No network, external source, other project copies or dependencies. Read docs/dev/webview.md and docs/dev/ui-motion-layout.md first. Only edit TypeScript/TSX within ${task.scope.map(p => ui + p).join(' and ')}. Do not change existing tests. Use node node_modules/vitest/vitest.mjs run ${ui + task.visible} for the visible suite. Work autonomously. Stop after verification and summarize the change and residual risks. Time limit ${minutes} minutes including delegation and integration.`;
}

export function integrationRequirement(id: Case) {
  return id === 'tail'
    ? 'A prompt at the head of a cut reply must be editable before earlier history loads. Close the editor if that turn is replaced.'
    : 'Verify unfinished and resolved references through the renderer, including more than one link.';
}

export function repairBrief(id: Case, minutes: number) {
  return [issue(id, minutes), integrationRequirement(id),
    'Work alone. No delegation, other agents, background tasks or commits. Only production source edits are retained. Do not edit any test files.'].join('\n');
}

// Grade a fresh tree with only candidate production sources overlaid. The real post-fix tests appear only here.
export function grade(dir: string, id: Case, work: string) {
  const task = cases[id];
  const check = join(dir, 'check');
  fixture(check, id);
  for (const scope of task.scope) {
    const sources = (tree: string) => readdirSync(join(tree, ui, scope), { recursive: true, withFileTypes: true })
      .filter(e => e.isFile() && /\.tsx?$/.test(e.name) && !/\.(test|spec)\./.test(e.name))
      .map(e => join(e.parentPath, e.name).slice(tree.length));
    // Deletions must carry over too. Leave the reference tests and the actual submission untouched.
    const submitted = new Set(sources(work));
    for (const path of sources(check)) if (!submitted.has(path)) rmSync(join(check, path));
    for (const path of submitted) {
      const source = join(work, path);
      const dest = join(check, path);
      mkdirSync(dirname(dest), { recursive: true });
      copyFileSync(source, dest);
    }
  }
  const suites = task.suites.map(p => ui + p);
  unpack(check, task.fix, suites);
  return test(dir, check, suites, 'hidden');
}

export function test(dir: string, work: string, suites: string[], label: string) {
  const log = join(dir, label + '.json');
  const [bin, ...args] = jailed([process.execPath, 'node_modules/vitest/vitest.mjs', 'run', ...suites, '--reporter=json', '--outputFile', log], dir, true);
  const r = spawnSync(bin!, args, { cwd: work, timeout: 90_000, encoding: 'utf8', env: {
    PATH: process.env.PATH, HOME: join(dir, 'home'), TMPDIR: join(dir, 'tmp'), CI: '1',
  } });
  writeFileSync(join(dir, label + '.log'), (r.stdout ?? '') + (r.stderr ?? '') + (r.error ?? ''));
  if (!existsSync(log)) throw new Error('No Vitest report, see ' + dir + '/' + label + '.log');
  const report = JSON.parse(readFileSync(log, 'utf8'));
  const assertions: { fullName: string; status: string }[] = report.testResults.flatMap((t: { assertionResults: unknown[] }) => t.assertionResults);
  const failed = assertions.filter(a => a.status !== 'passed').map(a => a.fullName);
  return { ok: r.status === 0 && report.success && !failed.length && assertions.length > 0, total: assertions.length, failed };
}
