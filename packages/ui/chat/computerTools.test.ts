import { describe, expect, it } from 'vitest';
import type { ToolCallBlock } from '@acpira/shared/transcript';
import { setLocale } from '../i18n';
import { computerApp, computerEntryLabel, computerNote, computerSteps } from './computerTools';
import { toolTarget } from './folding';
import { groupProcess } from './processGroups';

setLocale('en');

const act = (id: string, target: string): ToolCallBlock => ({
  type: 'tool_call',
  id,
  kind: 'other',
  verb: 'Use',
  verbKey: 'verb.computerAct',
  target,
  status: 'completed',
});

describe('computerTools with free-form notes (Codex cua_repl)', () => {
  it('keeps structured steps for Acpira driver lines and uses computerNote for free-form titles', () => {
    const structured = act('a1', 'Chrome\nclick "Reload", key "cmd+r"');
    expect(computerApp(structured)).toBe('Chrome');
    expect(computerSteps(structured)).toEqual([{ verb: 'click', what: 'Reload' }, { verb: 'key', what: 'cmd+r' }]);
    expect(computerNote(structured)).toBeUndefined();
    expect(computerEntryLabel(structured)).toBeUndefined();

    const cua = act('c1', '\nChecking Ollama login state');
    expect(computerApp(cua)).toBeUndefined();
    expect(computerSteps(cua)).toEqual([]);
    expect(computerNote(cua)).toBe('Checking Ollama login state');
    expect(computerEntryLabel(cua)).toBe('Checking Ollama login state');
    expect(toolTarget(cua)).toBe('Checking Ollama login state');

    // A title starting with a known step verb must not truncate into a partial step list
    const partial = act('c2', '\nwait, then check the page');
    expect(computerSteps(partial)).toEqual([]);
    expect(computerNote(partial)).toBe('wait, then check the page');
  });

  it('groups consecutive app-less cua_repl acts together without merging into a named app run', () => {
    const items = groupProcess([
      act('c1', '\n查找 Ollama 浏览器会话'),
      act('c2', '\n打开 Ollama 官方设置页'),
      act('a1', 'Safari\nclick "Reload"'),
    ]);
    expect(items).toHaveLength(2);
    expect(items[0]).toMatchObject({ type: 'group', kind: 'computer' });
    if (items[0]?.type === 'group') {
      expect(items[0].blocks.map(computerEntryLabel)).toEqual(['查找 Ollama 浏览器会话', '打开 Ollama 官方设置页']);
    }
    expect(items[1]).toMatchObject({ type: 'block', id: 'a1' });
  });
});
