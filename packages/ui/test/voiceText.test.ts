import { describe, expect, it } from 'vitest';
import { autoWords, changedTail, languageTag, leadIn, stillThere } from '../chat/voiceText';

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

  it('names a language by its code, with the region where two share it', () => {
    expect(languageTag('en-US', ['en-US', 'zh-CN'])).toBe('EN');
    expect(languageTag('zh', ['zh', 'en'])).toBe('中');
    expect(languageTag('zh-Hant-TW', ['zh-Hans-CN', 'zh-Hant-TW'])).toBe('ZH-TW');
  });

  it('gathers the names a recognizer could not guess', () => {
    const words = autoWords({
      cwd: '/Users/dev/acme-app', agents: ['Codex'],
      replies: ['`useEffect()` runs twice in `src/chat/Composer.tsx`, `the` hook `useEffect` too.\n```ts\n`InFence`\n```', 'Run `pnpm test --watch`.'],
    });
    expect(words).toEqual(['acme-app', 'Codex', 'useEffect', 'Composer', 'InFence']);
  });
});
