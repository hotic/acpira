import { describe, expect, it } from 'vitest';
import type { DiffLine, DiffSource, FullDiffSource } from '@acpira/shared/transcript';
import { plainDiffRows, type CodeDiffRow } from './codeDiff';
import { highlightDiff } from './codeDiffHighlight';
import { trimDiffSourceForWorker } from './diffHighlight';
import { codeLanguage, tokenizeCode, tokenizeCodeIncremental, tokenizeDiffSides, type CodePrefixCache, type CodeTheme } from './codeSyntax';

// Reference unoptimized full-file diff highlighter (tokenizes full oldText and newText independently from line 1).
async function referenceHighlightDiff(lines: DiffLine[], theme: CodeTheme, source: DiffSource, path: string): Promise<CodeDiffRow[]> {
  const rows = plainDiffRows(lines);
  const language = codeLanguage(source.path ?? path);
  if (!language || source.omitted) return rows;
  const [oldTokens, newTokens] = await Promise.all([
    tokenizeCode(source.oldText, language, theme),
    tokenizeCode(source.newText, language, theme),
  ]);
  return rows.map(row => {
    const number = row.kind === 'del' ? row.oldLine : row.newLine;
    const tokens = number === undefined ? undefined : (row.kind === 'del' ? oldTokens : newTokens)[number - 1];
    return row.kind === 'hunk' || !tokens ? row : { ...row, tokens };
  });
}

describe('highlightDiff prefix-sharing & tail-trimming parity', () => {
  it('matches naive full-file tokenization when multiline comments & templates span the shared prefix', async () => {
    const prefix = [
      '/* multiline comment opening in shared prefix',
      ' * still inside comment',
      ' */',
      'const header = `template literal',
      '  spanning into the changed line: ${1 + 2}',
    ];
    const tail = Array.from({ length: 120 }, (_, i) => `export const trailing_${i} = ${i};`);
    const oldLines = [...prefix, '  old closing`;', 'export const a = 1;', ...tail];
    const newLines = [...prefix, '  new closing`;', 'export const a = 2;', 'export const b = 3;', ...tail];
    const source: DiffSource = { path: 'sample.ts', oldText: oldLines.join('\n'), newText: newLines.join('\n') };
    const lines: DiffLine[] = [
      { kind: 'hunk', text: '@@ -4,4 +4,5 @@' },
      { kind: 'ctx', text: ' ' + prefix[3]!, oldLine: 4, newLine: 4 },
      { kind: 'ctx', text: ' ' + prefix[4]!, oldLine: 5, newLine: 5 },
      { kind: 'del', text: '-  old closing`;', oldLine: 6 },
      { kind: 'del', text: '-export const a = 1;', oldLine: 7 },
      { kind: 'add', text: '+  new closing`;', newLine: 6 },
      { kind: 'add', text: '+export const a = 2;', newLine: 7 },
      { kind: 'add', text: '+export const b = 3;', newLine: 8 },
      { kind: 'ctx', text: ' ' + tail[0]!, oldLine: 8, newLine: 9 },
    ];

    const trimmed = trimDiffSourceForWorker(lines, source) as FullDiffSource;
    expect(trimmed.oldText.split('\n')).toHaveLength(7);
    expect(trimmed.newText.split('\n')).toHaveLength(9);

    for (const theme of ['dark', 'light'] as const) {
      const expected = await referenceHighlightDiff(lines, theme, source, 'sample.ts');
      expect(await highlightDiff(lines, theme, source, 'sample.ts')).toEqual(expected);
      expect(await highlightDiff(lines, theme, trimmed, 'sample.ts')).toEqual(expected);
    }
  });

  it('matches reference on pure additions, pure deletions, leading blank lines, Rust raw strings, and CRLF', async () => {
    // Pure addition (no `del` rows -> oldText trimmed to empty)
    const addSource: DiffSource = {
      path: 'new.rs',
      oldText: 'fn unused() {\n    let x = 1;\n}\n',
      newText: 'fn main() {\n    let s = r#"\nhello\n"#;\n}\n',
    };
    const addLines: DiffLine[] = [
      { kind: 'hunk', text: '@@ -1,0 +1,5 @@' },
      { kind: 'add', text: '+fn main() {', newLine: 1 },
      { kind: 'add', text: '+    let s = r#"', newLine: 2 },
      { kind: 'add', text: '+hello', newLine: 3 },
      { kind: 'add', text: '+"#;', newLine: 4 },
      { kind: 'add', text: '+}', newLine: 5 },
    ];
    expect((trimDiffSourceForWorker(addLines, addSource) as FullDiffSource).oldText).toBe('');
    expect(await highlightDiff(addLines, 'dark', addSource, 'new.rs'))
      .toEqual(await referenceHighlightDiff(addLines, 'dark', addSource, 'new.rs'));

    // Pure deletion (no `add`/`ctx` rows -> newText trimmed to empty)
    const delLines: DiffLine[] = [
      { kind: 'hunk', text: '@@ -1,3 +1,0 @@' },
      { kind: 'del', text: '-fn unused() {', oldLine: 1 },
      { kind: 'del', text: '-    let x = 1;', oldLine: 2 },
      { kind: 'del', text: '-}', oldLine: 3 },
    ];
    expect((trimDiffSourceForWorker(delLines, addSource) as FullDiffSource).newText).toBe('');
    expect(await highlightDiff(delLines, 'light', addSource, 'new.rs'))
      .toEqual(await referenceHighlightDiff(delLines, 'light', addSource, 'new.rs'));

    // Leading empty line + CRLF
    const crlfOld = '\r\nconst a = 1;\r\nconst b = 2;\r\nconst tail = 9;\r\n';
    const crlfNew = '\r\nconst a = 1;\r\nconst b = 3;\r\nconst tail = 9;\r\n';
    const crlfSource: DiffSource = { path: 'a.ts', oldText: crlfOld, newText: crlfNew };
    const crlfLines: DiffLine[] = [
      { kind: 'del', text: '-', oldLine: 1 },
      { kind: 'ctx', text: ' const a = 1;', oldLine: 2, newLine: 2 },
      { kind: 'del', text: '-const b = 2;', oldLine: 3 },
      { kind: 'add', text: '+const b = 3;', newLine: 3 },
    ];
    expect(await highlightDiff(crlfLines, 'dark', crlfSource, 'a.ts'))
      .toEqual(await referenceHighlightDiff(crlfLines, 'dark', crlfSource, 'a.ts'));

    // Shared prefix tokens reuse exact identical token arrays between old and new sides
    const pair = await tokenizeDiffSides('const x = 1;\nconst y = 2;', 'const x = 1;\nconst y = 3;', 'typescript', 'dark');
    expect(pair.oldTokens[0]).toEqual(pair.newTokens[0]);
    expect(pair.oldTokens[1]).not.toEqual(pair.newTokens[1]);
  });

  it('returns only the new tail lines from tokenizeCodeIncremental on cache hits and falls back to 0 on grammar changes', async () => {
    const prefixes: CodePrefixCache = [];
    const part1 = '/* block\n * comment\n */\nconst a = 1;\nlet b';
    const r1 = await tokenizeCodeIncremental(part1, 'typescript', 'dark', 0, undefined, prefixes);
    expect(r1.fromLine).toBe(0);
    expect(r1.lines).toEqual(await tokenizeCode(part1, 'typescript', 'dark'));

    const completeCount = r1.lines.length - 1;
    const part2 = part1 + ' = 2;\nexport const c = a + b;';
    const r2 = await tokenizeCodeIncremental(part2, 'typescript', 'dark', completeCount, undefined, prefixes);
    expect(r2.fromLine).toBe(completeCount);
    expect(r2.lines).toHaveLength(2);
    const spliced = [...r1.lines.slice(0, completeCount), ...r2.lines];
    expect(spliced).toEqual(await tokenizeCode(part2, 'typescript', 'dark'));

    // Cold cache (different prefix) falls back to fromLine: 0 with full lines
    const cold = await tokenizeCodeIncremental('const z = 9;\nconst w = 10;', 'typescript', 'dark', 1, undefined, []);
    expect(cold.fromLine).toBe(0);
    expect(cold.lines).toEqual(await tokenizeCode('const z = 9;\nconst w = 10;', 'typescript', 'dark'));

    // Omitted-source segment fallback matches reference highlighting with shared leading context lines
    const omittedLines: DiffLine[] = [
      { kind: 'hunk', text: '@@ -1,3 +1,3 @@' },
      { kind: 'ctx', text: ' const keep = 1;', oldLine: 1, newLine: 1 },
      { kind: 'del', text: '-const v = "old";', oldLine: 2 },
      { kind: 'add', text: '+const v = "new";', newLine: 2 },
      { kind: 'ctx', text: ' export { keep, v };', oldLine: 3, newLine: 3 },
    ];
    const segResult = await highlightDiff(omittedLines, 'dark', { path: 'seg.ts', omitted: true }, 'seg.ts');
    expect(segResult[1]!.tokens.some(t => t.dark)).toBe(true);
    expect(segResult[2]!.tokens.some(t => t.dark)).toBe(true);
    expect(segResult[3]!.tokens.some(t => t.dark)).toBe(true);
  });
});
