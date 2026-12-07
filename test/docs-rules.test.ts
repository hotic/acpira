import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { basename, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

// The rules docs/dev and the root index keep, checked instead of restated: a doc that outgrows its budget, names a file
// that moved, or carries a date is caught here rather than by a reader

const ROOT = fileURLToPath(new URL('..', import.meta.url));
const TRACKED = execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], { cwd: ROOT, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 })
  .split('\0')
  .filter(f => f !== '' && existsSync(join(ROOT, f)));
const read = (file: string) => readFileSync(join(ROOT, file), 'utf8');

const INDEX = 'AGENTS.md';
const DEV = TRACKED.filter(f => /^docs\/dev\/[^/]+\.md$/.test(f));
const PUBLIC = TRACKED.filter(f => /^docs\/[^/]+\.md$/.test(f));

// Some hosts truncate an instruction file at 16 KB, and a doc past its budget is read less carefully than a short one
const INDEX_LIMIT = 6_000;
const DEV_LIMIT = 16_000;

function lines(files: string[], pick: RegExp): string[] {
  return files.flatMap(file => read(file).split('\n').flatMap((line, i) => (pick.test(line) ? [`${file}:${i + 1}: ${line.trim().slice(0, 140)}`] : [])));
}

describe('doc size', () => {
  it(`${INDEX} stays under ${INDEX_LIMIT} bytes`, () => {
    expect(statSync(join(ROOT, INDEX)).size).toBeLessThanOrEqual(INDEX_LIMIT);
  });

  it(`every docs/dev file stays under ${DEV_LIMIT} bytes`, () => {
    const over = DEV.map(f => [f, statSync(join(ROOT, f)).size] as const).filter(([, n]) => n > DEV_LIMIT).map(([f, n]) => `${f} (${n} bytes)`);
    expect(over, 'prune before adding: drop what the code or a test already says').toEqual([]);
  });
});

describe('doc index', () => {
  it(`${INDEX} lists every docs/dev file`, () => {
    const index = read(INDEX);
    const unlisted = DEV.map(f => basename(f))
      .filter(name => name !== 'README.md' && !index.includes(name))
      // The per-CLI quirk files are listed as one pattern
      .filter(name => !(/^agent-quirks-[\w-]+\.md$/.test(name) && index.includes('agent-quirks-<cli>.md')));
    expect(unlisted, 'add a row to "Read before changing"').toEqual([]);
  });
});

describe('doc content', () => {
  // git keeps the history: a doc states what holds now
  it('docs/dev carries no dates', () => {
    // A date inside an identifier (an API version header) is not one
    expect(lines(DEV, /(?<![\w-])20\d\d-\d\d-\d\d(?![\w-])/)).toEqual([]);
  });

  it('CHANGELOG.md [Unreleased] carries no per-bullet dates', () => {
    // Release dates belong only on versioned headings (`## [x.y.z] - YYYY-MM-DD`), never inside Unreleased dev notes
    const changelog = read('CHANGELOG.md');
    const unreleased = /## \[Unreleased\]([\s\S]*?)(?=\n## \[|$)/.exec(changelog)?.[1] ?? '';
    const dated = unreleased.split('\n').filter(l => /(?<![\w-])20\d\d-\d\d-\d\d(?![\w-])/.test(l));
    expect(dated).toEqual([]);
  });

  it('docs/dev carries no commit hashes', () => {
    expect(lines(DEV, /\b(?:commit|rev|sha)\s+`?[0-9a-f]{7,40}\b/i)).toEqual([]);
  });

  it('docs carry no personal paths', () => {
    expect(lines([INDEX, ...DEV, ...PUBLIC], /\/Users\/(?!dev\b)\w|\/Volumes\/\w|\/home\/(?!dev\b)\w/)).toEqual([]);
  });

  // Names a doc may carry without a tracked file behind them
  const EXTERNAL = new Set<string>([
    // Local only, outside the .gitignore whitelist
    'docs/TASKS.md', 'lab/ios-fixtures.gen.ts', 'lab/ios-reference.preview.tsx',
    // Instruction files the agent CLIs read
    'CLAUDE.md', '@AGENTS.md', 'AGENTS.override.md', '.hermes.md', 'HERMES.md',
    // Sources of the ACP adapters the compatibility matrix cites
    'src/acp/agent.ts', 'translate/bash.ts', 'session-store.ts',
  ]);
  const SOURCE = /^[\w.@-]+(?:\/[\w.@+-]+)*\.(?:rs|ts|tsx|kt|kts|swift|ets|css|mjs|sh|md|yml)$/;

  it('every source file a doc names exists', () => {
    const missing: string[] = [];
    for (const file of [INDEX, ...DEV, ...PUBLIC]) {
      const seen = new Set<string>();
      for (const [, raw] of read(file).matchAll(/`([^`\n]+)`/g)) {
        const token = (raw ?? '').replace(/:\d+(-\d+)?$/, '');
        if (!SOURCE.test(token) || EXTERNAL.has(token) || seen.has(token)) continue;
        seen.add(token);
        if (!TRACKED.some(f => f === token || f.endsWith(`/${token}`))) missing.push(`${file}: ${token}`);
      }
    }
    expect(missing, 'point at where the code lives now, or drop the pointer').toEqual([]);
  });
});
