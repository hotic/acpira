import { describe, expect, it } from 'vitest';
import { languageTag, leadIn, stillThere } from '../chat/dictation';

describe('dictation', () => {
  it('spaces the first words off the text before them, except in CJK', () => {
    expect(leadIn('', 'Fix it')).toBe('Fix it');
    expect(leadIn('Please', 'fix it')).toBe(' fix it');
    expect(leadIn('Please ', 'fix it')).toBe('fix it');
    expect(leadIn('请', '修复')).toBe('修复');
    expect(leadIn('Run', '测试')).toBe('测试');
  });

  it('sees words that were edited or sent while more were on their way', () => {
    expect(stillThere('Hi fix it now', { at: 3, text: 'fix it' })).toBe(true);
    expect(stillThere('Hi fix them now', { at: 3, text: 'fix it' })).toBe(false);
    expect(stillThere('', { at: 0, text: 'fix it' })).toBe(false);
  });

  it('names a language by its code, with the region where two share it', () => {
    expect(languageTag('en-US', ['en-US', 'zh-CN'])).toBe('EN');
    expect(languageTag('zh-TW', ['zh-CN', 'zh-TW'])).toBe('ZH-TW');
  });
});
