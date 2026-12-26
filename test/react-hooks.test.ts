import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const ROOT = fileURLToPath(new URL('..', import.meta.url));
const OXLINT = join(ROOT, 'node_modules', 'oxlint', 'bin', 'oxlint');
const BASE_ARGS = ['-A', 'all', '--react-plugin', '-D', 'react-hooks/rules-of-hooks'];

function runHooksLint(targets: string[]) {
  return spawnSync(process.execPath, [OXLINT, ...BASE_ARGS, ...targets], {
    cwd: ROOT,
    encoding: 'utf8',
  });
}

describe('react-hooks/rules-of-hooks', () => {
  it('enforces hook ordering across every React package', () => {
    const res = runHooksLint(['packages/ui', 'packages/plugin-ui']);
    const output = `${res.stdout}${res.stderr}`.trim();
    expect(res.status, output).toBe(0);
  });

  it('catches a hook placed after an early return', () => {
    const dir = mkdtempSync(join(tmpdir(), 'acpira-hooks-'));
    try {
      const sample = join(dir, 'Bad.tsx');
      writeFileSync(sample, [
        "import { useEffect } from 'react';",
        'export function Bad({ ok }: { ok: boolean }) {',
        '  if (!ok) return null;',
        '  useEffect(() => {}, []);',
        '  return <div />;',
        '}',
      ].join('\n'));
      const res = runHooksLint([sample]);
      expect(res.status).toBe(1);
      expect(`${res.stdout}${res.stderr}`).toContain('rules-of-hooks');
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
