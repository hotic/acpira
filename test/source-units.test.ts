import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it } from 'vitest';
import { LIMIT, checkSourceUnits, oversizedUnits } from '../scripts/check-source-units.mjs';

const checker = fileURLToPath(new URL('../scripts/check-source-units.mjs', import.meta.url));
const checkout = fileURLToPath(new URL('..', import.meta.url));
const pad = (count: number, line = '') => `${line}\n`.repeat(count);
const temps: string[] = [];
afterEach(() => { for (const path of temps.splice(0)) rmSync(path, { recursive: true, force: true }); });

function temp() {
  const path = mkdtempSync(join(tmpdir(), 'acpira-source-units-'));
  temps.push(path);
  return path;
}

const cases = [
  ['sample.rs', 'impl Huge {', '}', 'impl Huge'],
  ['sample.rs', '#[derive(Debug)]\n// Declare a type.\nstruct Huge {', '}', 'struct Huge'],
  ['sample.kt', 'class Huge {', '}', 'class Huge'],
  ['sample.kt', 'class Huge\n  constructor(val a: Int) {', '}', 'class Huge'],
  ['sample.kts', 'object Huge {', '}', 'object Huge'],
  ['sample.swift', 'extension Huge {', '}', 'extension Huge'],
  ['sample.swift', 'struct Huge: ~Copyable {', '}', 'struct Huge'],
  ['sample.swift', 'func huge() throws(SampleError) {', '}', 'function huge'],
  ['sample.tsx', 'export class Huge {', '}', 'class Huge'],
  ['sample.ets', '@ComponentV2\nexport struct Huge {', '}', 'struct Huge'],
  ['sample.py', '@some_decorator\nclass Huge:', '    pass', 'class Huge'],
  ['sample.ps1', 'class Huge {', '}', 'class Huge'],
  ['sample.java', 'class Huge {', '}', 'class Huge'],
  ['sample.hpp', 'class Huge {', '};', 'class Huge'],
];

describe('build-time source unit limit', () => {
  it.each(cases)('accepts %s at 1,000 lines and rejects 1,001', async (file, head, tail, name) => {
    const body = (lines: number) => `${head}\n${pad(lines - head.split('\n').length - 1)}${tail}\n`;
    // No file-wide 1,000 line rule: file length includes independent declarations and leading comments.
    const prefix = /\.(py|ps1)$/.test(file) ? '# topic\n' : '// topic\n';
    expect(await oversizedUnits(file, `${prefix}${body(LIMIT)}`)).toEqual([]);
    expect(await oversizedUnits(file, `${prefix}${body(LIMIT + 1)}`)).toEqual([{ line: 2, name, lines: LIMIT + 1 }]);
  });

  it('counts physical CRLF lines inside a definition, not braces in strings or comments', async () => {
    const source = `struct Huge;\nimpl Huge {\n  fn braces() -> &'static str { r#" } { "# }\n${pad(LIMIT - 2, '  // }') }}\n`;
    expect(await oversizedUnits('sample.rs', source.replaceAll('\n', '\r\n'))).toEqual([
      { line: 2, name: 'impl Huge', lines: LIMIT + 1 },
    ]);
  });

  it('checks nested declarations and arrow functions, but not the file or namespace around them', async () => {
    const source = `namespace N {\n  class First {\n${pad(510)}  }\n  class Second {\n${pad(510)}  }\n}`;
    expect(await oversizedUnits('sample.ts', source)).toEqual([]);
    expect(await oversizedUnits('sample.tsx', `const Widget = () => {\n${pad(LIMIT - 1)}  return <div />;\n};`)).toEqual([
      { line: 1, name: 'arrow function', lines: LIMIT + 2 },
    ]);
  });

  it('reports a path, line and definition for a file that is not in Git', () => {
    const root = temp();
    const source = join(root, 'Huge.kt');
    writeFileSync(source, `class Huge {\n${pad(LIMIT - 1)} }\n`);
    const result = spawnSync(process.execPath, [checker, root], { encoding: 'utf8' });
    expect(result.status).toBe(1);
    expect(result.stderr).toContain('Huge.kt:1: error: class Huge spans 1001 lines');

    const link = join(root, 'checkout');
    symlinkSync(checkout, link, 'junction');
    const linked = spawnSync(process.execPath, [join(link, 'scripts', 'check-source-units.mjs'), source], { encoding: 'utf8' });
    expect(linked.status).toBe(1);
    expect(linked.stderr).toBe(result.stderr);
  });

  it('has no oversized definitions in the worktree', async () => {
    expect(await checkSourceUnits(), 'split these definitions by responsibility').toEqual([]);
  }, 20_000);
});
