import { describe, expect, it } from 'vitest';
import type { Draft, SlashCommand } from '@acpira/shared/transcript';
import type { PluginMentionSource } from '@acpira/shared/plugins';
import {
  DEFAULT_INLINE_PLACEMENT,
  activeInlineDrafts,
  adjacentRef,
  allPromptMarks,
  assignUniqueImageNames,
  combineDraftsForSend,
  draftToken,
  expandSelectionOverRefs,
  findInlineRefs,
  formatRefToken,
  insertTokenAt,
  isBoundRefToken,
  isPillGuardSpace,
  moveSpanTo,
  padPlainInsert,
  prepareInlinePaste,
  prependStagedSkills,
  reconcileInlineTokens,
  referencedIndices,
  removeSpanAt,
  snapCaret,
} from './inlineRefs';
import { matchScopeAlias, normalizePluginItems } from './Mention';
import { markRoom } from './slashCommands';

const fileA: Draft = { kind: 'file', uri: 'file:///Users/dev/repo/fileA.md', name: 'fileA.md' };
const fileB: Draft = { kind: 'file', uri: 'file:///Users/dev/repo/src/fileB.ts', name: 'src/fileB.ts' };
const selA: Draft = { kind: 'selection', uri: 'file:///Users/dev/repo/src/app.ts', name: 'src/app.ts', startLine: 12, endLine: 30, text: 'const x = 1;' };
const issueA: Draft = {
  kind: 'text',
  name: 'ISS-42',
  text: 'Fix drag preview on HiDPI screens',
  context: { sourceId: 'plugin:tracker:issues', sourceName: 'Issue Tracker · Issues' },
};
const quoteA: Draft = { kind: 'quote', text: 'First quoted line\nSecond line', comment: 'check this' };

describe('inlineRefs tokens and matching', () => {
  it('formats space-free labels bare, shortens deep file paths to basenames, and disambiguates collisions', () => {
    expect(formatRefToken('fileA.md')).toBe('@fileA.md');
    expect(formatRefToken('src/fileB.ts')).toBe('@src/fileB.ts');
    expect(formatRefToken('ISS-42')).toBe('@ISS-42');
    expect(draftToken(selA)).toBe('@[app.ts (12-30)]');
    expect(draftToken(quoteA)).toBe('@[Quote: First quoted line]');
    expect(formatRefToken('A [weird] name')).toBe('@[A (weird) name]');

    const deepFile: Draft = {
      kind: 'file',
      uri: 'file:///Users/dev/repo/apps/web/src/components/settings/billing-summary.tsx',
      name: 'apps/web/src/components/settings/billing-summary.tsx',
    };
    expect(draftToken(deepFile, [deepFile])).toBe('@billing-summary.tsx');

    // Same-basename files expand only the minimal parent directories needed to disambiguate
    const idxA: Draft = { kind: 'file', uri: 'file:///repo/pkg/a/src/index.ts', name: 'pkg/a/src/index.ts' };
    const idxB: Draft = { kind: 'file', uri: 'file:///repo/pkg/b/src/index.ts', name: 'pkg/b/src/index.ts' };
    expect(draftToken(idxA, [idxA, idxB])).toBe('@a/src/index.ts');
    expect(draftToken(idxB, [idxA, idxB])).toBe('@b/src/index.ts');

    // Two selections on the same file do not trigger a false path collision
    const selB: Draft = { ...selA, startLine: 40, endLine: 52 };
    expect(draftToken(selA, [selA, selB])).toBe('@[app.ts (12-30)]');
    expect(draftToken(selB, [selA, selB])).toBe('@[app.ts (40-52)]');
  });

  it('upgrades existing short tokens when a colliding file is inserted and matches both short and full paths', () => {
    const idxA: Draft = { kind: 'file', uri: 'file:///repo/src/a/index.ts', name: 'src/a/index.ts' };
    const idxB: Draft = { kind: 'file', uri: 'file:///repo/src/b/index.ts', name: 'src/b/index.ts' };
    const text = 'Compare @index.ts with @in';
    const rec = reconcileInlineTokens(text, [idxA], [idxA, idxB], [23, 26]);
    expect(rec.text).toBe('Compare @a/index.ts with @in');
    expect(rec.offsets).toEqual([25, 28]);

    // Still matches `@a/index.ts` even if `idxB` is later removed from the composer
    expect(findInlineRefs('See @a/index.ts and @src/a/index.ts.', [idxA]).map(s => s.token)).toEqual([
      '@a/index.ts',
      '@src/a/index.ts',
    ]);
  });

  it('finds inline references in English, CJK prose, and before sentence punctuation without matching emails', () => {
    const text = 'Use @fileA.md format to do @src/fileB.ts, compare @[src/app.ts (12-30)] and @ISS-42; ignore a@fileA.md';
    const spans = findInlineRefs(text, [fileA, fileB, selA, issueA]);
    expect(spans.map(s => ({ token: s.token, index: s.index }))).toEqual([
      { token: '@fileA.md', index: 0 },
      { token: '@src/fileB.ts', index: 1 },
      { token: '@[src/app.ts (12-30)]', index: 2 },
      { token: '@ISS-42', index: 3 },
    ]);

    const cjk = '用@fileA.md的格式改写@fileB.ts。Check @fileA.md: ok.';
    const cjkSpans = findInlineRefs(cjk, [fileA, fileB]);
    expect(cjkSpans.map(s => s.token)).toEqual(['@fileA.md', '@fileB.ts', '@fileA.md']);
  });

  it('prefers longer tokens when one path prefixes another', () => {
    const shortFile: Draft = { kind: 'file', uri: 'file:///Users/dev/repo/a', name: 'a' };
    const longFile: Draft = { kind: 'file', uri: 'file:///Users/dev/repo/a/b.ts', name: 'a/b.ts' };
    const spans = findInlineRefs('check @a/b.ts and @a', [shortFile, longFile]);
    expect(spans.map(s => ({ token: s.token, index: s.index }))).toEqual([
      { token: '@a/b.ts', index: 1 },
      { token: '@a', index: 0 },
    ]);
  });

  it('merges inline references with slash commands and summons and preserves markRoom geometry', () => {
    const commands: SlashCommand[] = [{ name: 'review', description: 'Review code' }];
    const text = '/review @fileA.md with @Alice';
    const refs = findInlineRefs(text, [fileA]);
    const marks = allPromptMarks(commands, ['Alice'], refs, text);
    expect(marks.map(m => ({ kind: m.kind, text: `${m.sigil ?? '/'}${m.name}` }))).toEqual([
      { kind: 'command', text: '/review' },
      { kind: 'reference', text: '@fileA.md' },
      { kind: 'summon', text: '@Alice' },
    ]);
    // Every mark's start + name.length + 1 matches its exact token length
    for (const m of marks) {
      expect(text.slice(m.start, m.start + m.name.length + 1)).toBe(`${m.sigil ?? '/'}${m.name}`);
    }
    expect(markRoom(text, marks, 1)).toBeTruthy();
  });
});

describe('inlineRefs editing, reorder, and deduplication', () => {
  it('inserts tokens with clean surrounding spaces', () => {
    expect(insertTokenAt('Use', 3, '@fileA.md')).toMatchObject({ text: 'Use @fileA.md ', caret: 14 });
    expect(insertTokenAt('Use @fi format', 4, '@fileA.md', 7)).toMatchObject({ text: 'Use @fileA.md format', caret: 14 });
    expect(insertTokenAt('', 0, '@fileA.md')).toMatchObject({ text: '@fileA.md ', caret: 10 });
  });

  it('keeps tokens inserted after opening delimiters matched by findInlineRefs', () => {
    const img1: Draft = { kind: 'image', mimeType: 'image/png', data: 'AAAA', name: 'img1' };
    const inserted = insertTokenAt('(', 1, '@img1');
    const spans = findInlineRefs(inserted.text, [img1]);
    expect(spans).toHaveLength(1);
    expect(spans[0]).toMatchObject({ start: inserted.start, end: inserted.end, token: '@img1' });
  });

  it('removes spans cleanly and collapses leftover double spaces', () => {
    expect(removeSpanAt('Use @fileA.md format', 4, 13)).toEqual({ text: 'Use format', caret: 4 });
    expect(removeSpanAt('@fileA.md format', 0, 9)).toEqual({ text: 'format', caret: 0 });
    expect(removeSpanAt('Use @fileA.md', 4, 13)).toEqual({ text: 'Use', caret: 3 });
  });

  it('moves spans forward and backward for drag-to-reorder', () => {
    const text = 'Use @fileA.md format to do @src/fileB.ts';
    const spans = findInlineRefs(text, [fileA, fileB]);
    const movedForward = moveSpanTo(text, spans[0]!, text.length);
    expect(movedForward.text).toBe('Use format to do @src/fileB.ts @fileA.md ');
    const movedBack = moveSpanTo(text, spans[1]!, 0);
    expect(movedBack.text).toBe('@src/fileB.ts Use @fileA.md format to do');
    // Dropping onto itself is a no-op
    expect(moveSpanTo(text, spans[0]!, spans[0]!.start + 2).text).toBe(text);
  });

  it('detects adjacent references, snaps carets out of pills, expands selections, and suppresses @ menu on bound pills', () => {
    const text = 'Use @fileA.md format';
    const spans = findInlineRefs(text, [fileA]);
    expect(adjacentRef(spans, 13, 13, 'before')?.token).toBe('@fileA.md');
    expect(adjacentRef(spans, 8, 8, 'before')?.token).toBe('@fileA.md');
    expect(adjacentRef(spans, 4, 4, 'after')?.token).toBe('@fileA.md');
    expect(adjacentRef(spans, 8, 8, 'after')?.token).toBe('@fileA.md');
    expect(adjacentRef(spans, 4, 4, 'touching')?.token).toBe('@fileA.md');
    expect(adjacentRef(spans, 13, 13, 'touching')?.token).toBe('@fileA.md');
    expect(adjacentRef(spans, 0, 0, 'touching')).toBeUndefined();

    // Bound token check prevents reopening `@` picker when backspacing onto `@fileA.md|`
    expect(isBoundRefToken(spans, 4, 13)).toBe(true);
    expect(isBoundRefToken(spans, 4, 8)).toBe(true);
    expect(isBoundRefToken(spans, 4, 4)).toBe(false);

    // Caret snapping keeps cursor strictly outside pills on horizontal, vertical, or click landings
    expect(snapCaret(spans, 12, 13)).toBe(4);
    expect(snapCaret(spans, 5, 4)).toBe(13);
    expect(snapCaret(spans, 6, 0)).toBe(4);
    expect(snapCaret(spans, 11, 20)).toBe(13);
    expect(snapCaret(spans, 13, 14)).toBe(13);

    // Partial selection overlapping a pill expands to cover the whole pill atomically
    expect(expandSelectionOverRefs(spans, 1, 7)).toEqual({ start: 1, end: 13, spans });
    expect(expandSelectionOverRefs(spans, 14, 18)).toEqual({ start: 14, end: 18, spans: [] });

    // Atomic helpers also work on `/skill` command spans
    const skillSpans = [{ start: 0, end: 7 }]; // `/review`
    expect(adjacentRef(skillSpans, 7, 7, 'before')).toEqual({ start: 0, end: 7 });
    expect(snapCaret(skillSpans, 6, 7)).toBe(0);
    expect(snapCaret(skillSpans, 1, 0)).toBe(7);
    expect(expandSelectionOverRefs(skillSpans, 3, 10)).toEqual({ start: 0, end: 10, spans: skillSpans });
  });

  it('preserves inline file links and images on copy-paste with collision-safe renaming and path disambiguation', () => {
    const imgA: Draft = { kind: 'image', mimeType: 'image/png', data: 'AAAA', name: 'img1' };
    const imgB: Draft = { kind: 'image', mimeType: 'image/png', data: 'BBBB', name: 'img1' };
    const idxA: Draft = { kind: 'file', uri: 'file:///repo/src/a/index.ts', name: 'src/a/index.ts' };
    const idxB: Draft = { kind: 'file', uri: 'file:///repo/src/b/index.ts', name: 'src/b/index.ts' };

    // 1. Pasting into an empty composer restores both file link and image inline
    const emptyRes = prepareInlinePaste('', [], [], 'Compare @index.ts with @img1', [idxA, imgA], 0, 0);
    expect(emptyRes.text).toBe('Compare @index.ts with @img1');
    expect(emptyRes.inline).toEqual([idxA, imgA]);

    // 2. Pasting a DIFFERENT `@img1` and colliding `src/b/index.ts` renames image to `@img2` and disambiguates both files
    const crossRes = prepareInlinePaste(
      'Use @index.ts and @img1 ',
      [idxA, imgA],
      [],
      'like @index.ts and @img1',
      [idxB, imgB],
      24,
      24,
    );
    expect(crossRes.text).toBe('Use @a/index.ts and @img1 like @b/index.ts and @img2');
    expect(crossRes.inline.map(d => (d.kind === 'image' ? d.name : d.kind === 'file' ? d.name : ''))).toEqual([
      'src/a/index.ts',
      'img1',
      'src/b/index.ts',
      'img2',
    ]);

    // 3. Pasting the EXACT same image into the same composer reuses `@img1` without duplicating
    const sameRes = prepareInlinePaste('See @img1 and ', [imgA], [], '@img1', [imgA], 14, 14);
    expect(sameRes.text).toBe('See @img1 and @img1');
    expect(sameRes.inline).toEqual([imgA]);

    // 4. Pasting `@img1` right before a word pads a space so the pill does not fuse into `@img1word`
    const padRes = prepareInlinePaste('Check word', [], [], '@img1', [imgA], 6, 6);
    expect(padRes.text).toBe('Check @img1 word');

    // 5. Pasting text flush before an existing `@img1` pads a trailing space so `@img1` stays intact
    const leftPad = prepareInlinePaste('See @img1', [imgA], [], 'here', [], 4, 4);
    expect(leftPad.text).toBe('See here @img1');
    expect(leftPad.caret).toBe(8);
  });

  it('guards both left and right pill boundaries against typing, pasting, or backspacing into a pill', () => {
    const img1: Draft = { kind: 'image', mimeType: 'image/png', data: 'AAAA', name: 'img1' };
    const text = 'Let us update together @img1 now';
    const refSpans = findInlineRefs(text, [img1]);
    const atomicSpans = [...refSpans, { start: 0, end: 3 }]; // simulate leading atomic span too

    // Typing a Latin letter flush before `|@img1` appends a trailing space and keeps caret before it
    expect(padPlainInsert(atomicSpans, refSpans, 'a', 23, 23)).toEqual({ text: 'a ', caretDelta: 1 });
    // Typing space or CJK flush before `|@img1` needs no extra space
    expect(padPlainInsert(atomicSpans, refSpans, ' ', 23, 23)).toBeUndefined();
    expect(padPlainInsert(atomicSpans, refSpans, '看', 23, 23)).toBeUndefined();
    // Typing an ASCII identifier char flush after `@img1|` prepends a leading space
    expect(padPlainInsert(atomicSpans, refSpans, 'x', 28, 28)).toEqual({ text: ' x', caretDelta: 2 });
    // Sentence punctuation flush after `@img1|` needs no space
    expect(padPlainInsert(atomicSpans, refSpans, '.', 28, 28)).toBeUndefined();

    // Sole separating spaces before and after `@img1` are guarded against deletion fusing text onto `@img1`
    expect(isPillGuardSpace(text, refSpans, refSpans, 22)).toBe(true);
    expect(isPillGuardSpace(text, refSpans, refSpans, 28)).toBe(true);
    // Double space before `@img1` allows deleting one space safely
    const dbl = 'together  @img1';
    const dblSpans = findInlineRefs(dbl, [img1]);
    expect(isPillGuardSpace(dbl, dblSpans, dblSpans, 9)).toBe(false);
    // Leading space at start of line before `@img1` can be deleted safely
    const lead = ' @img1';
    const leadSpans = findInlineRefs(lead, [img1]);
    expect(isPillGuardSpace(lead, leadSpans, leadSpans, 0)).toBe(false);
  });

  it('guards the sole separating space after a /skill pill without blocking trailing or double spaces', () => {
    const skillSpans = [{ start: 0, end: 7 }];
    expect(isPillGuardSpace('/review foo', skillSpans, [], 7)).toBe(true);
    expect(isPillGuardSpace('/review ', skillSpans, [], 7)).toBe(false);
    expect(isPillGuardSpace('/review  foo', skillSpans, [], 7)).toBe(false);
  });

  it('deduplicates repeated inline mentions and merges with top-tray drafts on send', () => {
    const text = 'Rewrite @fileA.md like @src/fileB.ts and keep @fileA.md tests';
    expect(activeInlineDrafts(text, [fileA, fileB, selA])).toEqual([fileA, fileB]);
    expect(combineDraftsForSend(text, [fileA, fileB], [fileB, selA])).toEqual([fileA, fileB, selA]);
    expect([...referencedIndices(text, [fileA, fileB, selA])]).toEqual([0, 1]);
  });

  it('assigns distinct sequential names to unnamed and duplicate image drafts', () => {
    const paste1: Draft = { kind: 'image', mimeType: 'image/png', data: 'AAAA' };
    const paste2: Draft = { kind: 'image', mimeType: 'image/png', data: 'BBBB' };
    const batch = assignUniqueImageNames([paste1, paste2], []);
    expect(batch.map(d => (d.kind === 'image' ? d.name : undefined))).toEqual(['img1', 'img2']);
    expect(batch.map(d => draftToken(d))).toEqual(['@img1', '@img2']);

    // Adding another unnamed paste and a duplicate named image avoids collisions with existing drafts
    const paste3: Draft = { kind: 'image', mimeType: 'image/png', data: 'CCCC' };
    const named1: Draft = { kind: 'image', mimeType: 'image/png', data: 'DDDD', name: 'shot.png' };
    const named2: Draft = { kind: 'image', mimeType: 'image/png', data: 'EEEE', name: 'shot.png' };
    const more = assignUniqueImageNames([paste3, named1, named2], batch);
    expect(more.map(d => (d.kind === 'image' ? d.name : undefined))).toEqual(['img3', 'shot.png', 'shot-2.png']);

    // OS timestamped screenshot names collapse into compact imgN tokens
    const macShot: Draft = { kind: 'image', mimeType: 'image/png', data: 'FFFF', name: 'Screenshot 2026-12-27 at 14.31.51.png' };
    expect(assignUniqueImageNames([macShot], batch).map(d => (d.kind === 'image' ? d.name : undefined))).toEqual(['img3']);
  });

  it('prefixes staged top-tray skills without duplicating skills already inline', () => {
    const commands: SlashCommand[] = [
      { name: 'review', description: 'Review' },
      { name: 'test', description: 'Test' },
    ];
    expect(prependStagedSkills('fix @fileA.md', ['review', 'test'], commands)).toBe('/review /test fix @fileA.md');
    expect(prependStagedSkills('use /review on @fileA.md', ['review', 'test'], commands)).toBe('/test use /review on @fileA.md');
    expect(prependStagedSkills('', ['review'], commands)).toBe('/review');
  });

  it('exposes explicit default placement targets for host policy review', () => {
    expect(DEFAULT_INLINE_PLACEMENT).toEqual({
      mention: 'inline',
      pasteImage: 'inline',
      dropImage: 'inline',
      dropFile: 'tray',
      externalPush: 'tray',
    });
  });
});

describe('mention scope aliases and plugin item normalization', () => {
  const sources: PluginMentionSource[] = [
    { plugin: 'tracker', pluginName: 'Issue Tracker', id: 'issues', label: 'Issues', aliases: ['issue', 'i'] },
  ];

  it('matches built-in and plugin @alias: prefixes (leaving skills exclusively in /)', () => {
    expect(matchScopeAlias('files:foo', sources)).toEqual({ scope: { kind: 'files' }, rest: 'foo' });
    expect(matchScopeAlias('skill:rev', sources)).toBeUndefined();
    expect(matchScopeAlias('issue:ISS-42', sources)).toEqual({ scope: { kind: 'plugin', source: sources[0] }, rest: 'ISS-42' });
    expect(matchScopeAlias('i:drag', sources)).toEqual({ scope: { kind: 'plugin', source: sources[0] }, rest: 'drag' });
    expect(matchScopeAlias('unknown:x', sources)).toBeUndefined();
  });

  it('sanitizes dynamic plugin search replies', () => {
    const items = normalizePluginItems({
      items: [
        { id: 'ISS-42', label: 'ISS-42', detail: 'Drag preview', preview: 'Full issue body', icon: 'circle-dot' },
        { id: 'bad', label: '' },
        { id: 'ISS-43', label: 'ISS-43', icon: 'not-whitelisted' },
      ],
    });
    expect(items).toEqual([
      { id: 'ISS-42', label: 'ISS-42', detail: 'Drag preview', preview: 'Full issue body', icon: 'circle-dot', draft: undefined },
      { id: 'ISS-43', label: 'ISS-43', detail: undefined, preview: undefined, icon: undefined, draft: undefined },
    ]);
  });
});
