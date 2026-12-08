import type { DiffLine, DiffSource } from '@acpira/shared/transcript';
import { plainDiffRows, type CodeDiffRow } from './codeDiff';
import { codeLanguage } from './codeLanguage';
import { tokenizeDiffSides, type CodeTheme } from './codeSyntax';

function sliceLeadingLines(text: string, count: number): string {
  if (count <= 0 || !text) return '';
  let at = -1;
  for (let i = 0; i < count; i++) {
    at = text.indexOf('\n', at + 1);
    if (at < 0) return text;
  }
  return text.slice(0, at > 0 && text[at - 1] === '\r' ? at - 1 : at);
}

// Diff highlighting for the highlighting worker (`codeDiff.worker.ts`): kept apart from `codeDiff.ts`, which the page
// imports, so the shiki highlighter stays out of the page bundle
// `theme`: the scheme the tokens get their colours for; `pause`: awaited between slices of a long side (`tokenizeCode`)
export async function highlightDiff(lines: DiffLine[], theme: CodeTheme, source?: DiffSource, path = '', pause?: () => Promise<void>): Promise<CodeDiffRow[]> {
  const rows = plainDiffRows(lines);
  const language = codeLanguage(source?.path ?? path);
  if (!language) return rows;
  // Whole files give every line its true grammar state; a page view's omitted source falls back to the visible segments
  if (source && !source.omitted) {
    // Only lines up to the last displayed old/new row are ever indexed; drop unread tails and tokenize any identical
    // prefix once via shared GrammarState.
    let maxOld = 0;
    let maxNew = 0;
    for (const row of rows) {
      if (row.kind === 'del' && row.oldLine !== undefined && row.oldLine > maxOld) maxOld = row.oldLine;
      else if ((row.kind === 'add' || row.kind === 'ctx') && row.newLine !== undefined && row.newLine > maxNew) maxNew = row.newLine;
    }
    const oldText = maxOld > 0 ? sliceLeadingLines(source.oldText, maxOld) : undefined;
    const newText = maxNew > 0 ? sliceLeadingLines(source.newText, maxNew) : undefined;
    const { oldTokens, newTokens } = await tokenizeDiffSides(oldText, newText, language, theme, pause);
    return rows.map(row => {
      const number = row.kind === 'del' ? row.oldLine : row.newLine;
      const tokens = number === undefined ? undefined : (row.kind === 'del' ? oldTokens : newTokens)[number - 1];
      return row.kind === 'hunk' || !tokens ? row : { ...row, tokens };
    });
  }
  // Old records and page views can only restore grammar state within each visible context segment.
  // Tokenize each side separately so deleted lines cannot affect new-side syntax.
  let start = 0;
  for (let end = 0; end <= rows.length; end++) {
    if (end < rows.length && rows[end]!.kind !== 'hunk') continue;
    const segment = rows.slice(start, end);
    start = end + 1;
    if (!segment.length) continue;
    const old = segment.filter(row => row.kind !== 'add');
    const next = segment.filter(row => row.kind !== 'del');
    const oldText = old.some(row => row.kind === 'del') ? old.map(row => row.text.slice(1)).join('\n') : undefined;
    const newText = next.length ? next.map(row => row.text.slice(1)).join('\n') : undefined;
    const { oldTokens, newTokens } = await tokenizeDiffSides(oldText, newText, language, theme, pause);
    old.forEach((row, index) => { if (row.kind === 'del' && oldTokens[index]) row.tokens = oldTokens[index]!; });
    next.forEach((row, index) => { if (newTokens[index]) row.tokens = newTokens[index]!; });
  }
  return rows;
}
