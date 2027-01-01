import { describe, expect, it } from 'vitest';
import { autoWords, changedTail, followWords, leadIn, stillThere, wordPieces, type Live } from '../chat/voiceText';

describe('dictated text', () => {
  it('spaces the first words off the text before them, except in CJK', () => {
    expect(leadIn('', 'Fix it')).toBe('Fix it');
    expect(leadIn('Please', 'fix it')).toBe(' fix it');
    expect(leadIn('Please ', 'fix it')).toBe('fix it');
    expect(leadIn('请', '修复')).toBe('修复');
    expect(leadIn('Run', '测试')).toBe('测试');
    expect(leadIn('Run', '')).toBe('');
  });

  it('sees words that were changed or sent while more were on their way', () => {
    expect(stillThere('Hi fix it now', { at: 3, text: 'fix it' })).toBe(true);
    expect(stillThere('Hi fix them now', { at: 3, text: 'fix it' })).toBe(false);
    expect(stillThere('', { at: 0, text: 'fix it' })).toBe(false);
  });

  it('types only what changed, never half a character', () => {
    expect(changedTail('fix the', 'fix the bug')).toEqual({ keep: 7, text: ' bug' });
    expect(changedTail('fix the bag', 'fix the bug')).toEqual({ keep: 9, text: 'ug' });
    expect(changedTail('a😀', 'a😁')).toEqual({ keep: 1, text: '😁' });
  });

  it('gathers the names a recognizer could not guess', () => {
    const words = autoWords({
      cwd: '/Users/dev/acme-app', agents: ['Codex'],
      replies: ['`useEffect()` runs twice in `src/chat/Composer.tsx`, `the` hook `useEffect` too.\n```ts\n`InFence`\n```', 'Run `pnpm test --watch`.'],
    });
    expect(words).toEqual(['acme-app', 'Codex', 'useEffect', 'Composer', 'InFence']);
  });
});

describe('words on show while the recognizer changes its mind', () => {
  const follow = (prev: Live[], said: string) => followWords(prev, wordPieces(said));
  const show = (live: Live[]) => live.map(w => `${w.text}:${w.how}${w.was ? `<${w.was}` : ''}`).join(' ');
  const ids = (live: Live[]) => live.map(w => w.id);

  it('raises only what is new and turns a misheard word into the other where it is', () => {
    const first = follow([], '再设一下');
    const next = follow(first, '测试一下，只有');
    expect(show(next)).toBe('测:rise<再 试:rise<设 一:rise 下，:rise 只:rise 有:rise');
    expect(ids(next).slice(0, 4)).toEqual(ids(first));
    expect(next.slice(4).map(w => w.delay)).toEqual([0, 45]);
  });

  it('keeps every word after one that was put in or taken out', () => {
    const first = follow([], '喂喂，测试一下');
    const more = follow(first, '喂喂喂，测试一下');
    expect(more.filter(w => !ids(first).includes(w.id)).map(w => w.how)).toEqual(['fade']);
    expect(ids(more)).toEqual(expect.arrayContaining(ids(first)));
    expect(ids(more)).toEqual(expect.arrayContaining(ids(follow(more, '喂，测试一下'))));
  });
});
