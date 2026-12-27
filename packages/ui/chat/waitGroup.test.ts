import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { ToolCallBlock } from '@acpira/shared/transcript';
import { ToolGroup } from './ToolGroup';

vi.mock('./autoFold', async importOriginal => ({ ...await importOriginal<typeof import('./autoFold')>(), useAutoFold: () => undefined }));

// Checks of one background command folded under one head (processGroups `wait`)
describe('wait group head', () => {
  const check = (id: string, startedAt: number, endedAt: number, text?: string): ToolCallBlock => ({
    type: 'tool_call', id, kind: 'execute', verb: 'Wait for background command', verbKey: 'verb.wait', status: 'completed',
    target: 'cargo test', targetMono: true, startedAt, endedAt, ...(text ? { content: { type: 'text', text } } : {}),
  });
  const render = (blocks: ToolCallBlock[]) => renderToStaticMarkup(createElement(ToolGroup, { kind: 'wait', blocks }));

  it('shows the outcome and the checking span, and opens only when a check printed something', () => {
    const silent = render([check('w1', 0, 1000), check('w2', 1000, 5000)]);
    expect(silent).toContain('text-ok');
    expect(silent).toContain('5.0');
    // Nothing to open: a plain row, not a disclosure button
    expect(silent).not.toContain('<button');
    expect(render([check('w1', 0, 1000), check('w2', 1000, 2000, 'Ran 6 tests')])).toContain('<button');
  });

  it('keeps prose styling for non-mono timer check groups', () => {
    const timer = (id: string): ToolCallBlock => ({
      type: 'tool_call', id, kind: 'other', verb: 'Check background task', verbKey: 'verb.checkTask', status: 'completed',
      target: 'Check build status', targetMono: false, startedAt: 0, endedAt: 1000,
    });
    const html = render([timer('t1'), timer('t2')]);
    expect(html).toContain('Check build status');
    expect(html).not.toContain('font-mono');
  });
});
