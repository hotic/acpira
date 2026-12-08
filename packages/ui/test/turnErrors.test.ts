import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it } from 'vitest';
import type { AgentTurn, NoticeBlock } from '@acpira/shared/transcript';
import { isContextLengthError, isQuotaExhaustedError } from '@acpira/shared/turnErrors';
import { Alert } from '../chat/Alert';
import { absorbedNotices, hasTurnContent, hasTurnStats, showsTurnActions } from '../chat/turnOutcome';
import { NoticeRow } from '../chat/Turns';
import { setLocale } from '../i18n';

// claude-agent-acp, stored transcript 2026-10-04: a session-scoped connection notice offering new_session, then the
// prompt failed with -32000 and no AIR failure behind it
const lost: NoticeBlock = { type: 'notice', id: 's:session-error:1', revision: 1, category: 'connection', severity: 'error', title: 'The connection to Claude was lost.', actions: ['new_session'] };
const authFailed: AgentTurn = { role: 'agent', stop: 'error', error: { message: 'Authentication required', code: -32000 }, blocks: [lost] };

describe('failure notices on an errored turn', () => {
  it('folds error notices into the outcome of a turn that ended on its own error', () => {
    expect(absorbedNotices(authFailed)).toEqual([lost]);
  });

  it('keeps notices standing when an AIR failure owns the turn error, for warnings, or without an error', () => {
    expect(absorbedNotices({ ...authFailed, error: { message: 'x', failureId: lost.id, actions: [] } })).toEqual([]);
    expect(absorbedNotices({ ...authFailed, blocks: [{ ...lost, severity: 'warning' }] })).toEqual([]);
    expect(absorbedNotices({ ...authFailed, stop: 'end_turn', error: undefined })).toEqual([]);
  });

  it('offers no turn actions for a turn holding only failure notices', () => {
    expect(hasTurnContent(authFailed)).toBe(false);
    expect(hasTurnContent({ ...authFailed, blocks: [lost, { type: 'text', markdown: 'partial' }] })).toBe(true);
  });

  // claude-agent-acp, stored transcript 2026-10-30: a stop pressed before anything streamed leaves an empty turn
  it('keeps the stats of a turn stopped before anything streamed, not of one that failed', () => {
    const stopped: AgentTurn = { role: 'agent', stop: 'cancelled', blocks: [], startedAt: 0, endedAt: 680 };
    expect(hasTurnStats(stopped)).toBe(true);
    expect(hasTurnStats({ ...stopped, startedAt: undefined, endedAt: undefined })).toBe(false);
    expect(hasTurnStats({ ...authFailed, startedAt: 0, endedAt: 680 })).toBe(false);
    expect(showsTurnActions(stopped, false)).toBe(true);
    expect(showsTurnActions(authFailed, false)).toBe(false);
    expect(showsTurnActions(authFailed, true)).toBe(true);
  });
});

describe('context overflow detection', () => {
  it.each([
    'The prompt to the model was too long. Try reducing the size of your context (including any rules, skills, etc.).',
    'Prompt is too long',
    'Context length exceeded',
    'This model has a maximum context length of 128000 tokens.',
  ])('recognizes the model input failure: %s', message => {
    expect(isContextLengthError({ message, kind: 'internal', retryable: true })).toBe(true);
  });

  it('accepts a structured context error without changing vendor metadata', () => {
    const error = { message: 'Bad request', kind: 'context_length_exceeded', retryable: true };
    expect(isContextLengthError(error)).toBe(true);
    expect(error.retryable).toBe(true);
  });

  it.each(['Tool output was too long', 'Maximum output tokens reached', 'Rate limit exceeded', 'Request took too long'])('keeps unrelated failures on their existing path: %s', message => {
    expect(isContextLengthError({ message })).toBe(false);
  });
});

describe('quota exhaustion detection and Alert card rendering', () => {
  afterEach(() => setLocale('en'));

  it('recognizes quota exhaustion from kind, AIR limit with empty actions, and plain text', () => {
    expect(isQuotaExhaustedError({ message: 'any', kind: 'resource_exhausted', retryable: false })).toBe(true);
    expect(isQuotaExhaustedError({ message: 'limit', kind: 'limit', failureId: 'f1', actions: [] })).toBe(true);
    expect(isQuotaExhaustedError({ message: 'Usage limit reached for this plan' })).toBe(true);
    // Rate limits offer retry and are not quota exhaustion
    expect(isQuotaExhaustedError({ message: 'Rate limit exceeded', kind: 'limit', failureId: 'f2', actions: ['retry'] })).toBe(false);
    expect(isQuotaExhaustedError({ message: 'Connection lost', kind: 'internal', retryable: true })).toBe(false);
  });

  it('uses a quota title, demotes Retry for non-retryable errors, and moves copy-details to the trail icon', () => {
    setLocale('zh-CN');
    const noop = () => {};
    const html = renderToStaticMarkup(createElement(Alert, {
      turn: {
        role: 'agent',
        blocks: [],
        stop: 'error',
        error: {
          message: 'Factory Standard 额度已用完，Fable 5.2 将于 12-08 01:43 恢复。已阻止自动切至 Kimi K3，可切换其他模型继续。',
          kind: 'resource_exhausted',
          retryable: false,
        },
      },
      onRetry: noop,
      onContinue: noop,
      onDismiss: noop,
    }));
    expect(html).toContain('>额度已用完</span>');
    expect(html).not.toContain('>请求失败</span>');
    // Raw error kind stays in aria-label / title tooltip, never as visible title-row button text
    expect(html).not.toContain('>复制详情（resource_exhausted）<');
    expect(html).toContain('aria-label="复制详情（resource_exhausted）"');
    // Retry stays available but demoted to secondary outline
    expect(html).toMatch(/class="[^"]*border-line text-fg-2[^"]*"[^>]*>重试<\/button>/);
  });

  it('keeps Retry as primary for retryable errors', () => {
    setLocale('en');
    const noop = () => {};
    const html = renderToStaticMarkup(createElement(Alert, {
      turn: {
        role: 'agent',
        blocks: [],
        stop: 'error',
        error: { message: 'Connection to the model was lost.', code: -32000, retryable: true },
      },
      onRetry: noop,
      onContinue: noop,
      onDismiss: noop,
    }));
    expect(html).toContain('>Request failed</span>');
    expect(html).toMatch(/class="[^"]*border-line-strong text-fg-strong[^"]*"[^>]*>Retry<\/button>/);
  });
});

describe('NoticeRow wrapping and truncation', () => {
  const renderNotice = (block: NoticeBlock) => renderToStaticMarkup(createElement(NoticeRow, { block }));

  it('wraps bare notice titles without shrink-0 and aligns the lead icon to the first line', () => {
    const html = renderNotice({
      type: 'notice',
      id: 'notice:1',
      revision: 1,
      category: 'unknown',
      severity: 'warning',
      title: '`[features].multi_agent` is deprecated. It still controls the V1 fallback.',
      actions: [],
    });
    expect(html).toContain('items-start lead-top');
    const span = html.match(/<span class="[^"]*">[^<]*multi_agent[^<]*<\/span>/)?.[0] ?? '';
    expect(span).toContain('whitespace-pre-wrap');
    expect(span).toContain('[overflow-wrap:anywhere]');
    expect(span).not.toContain('shrink-0');
    expect(span).not.toContain('whitespace-nowrap');
  });

  it('truncates foldable notice titles without shrink-0 blocking flex shrinking', () => {
    const html = renderNotice({
      type: 'notice',
      id: 'notice:2',
      revision: 1,
      category: 'unknown',
      severity: 'warning',
      title: 'A very long warning title that must truncate cleanly instead of overflowing the disclosure row',
      details: 'Extra details line',
      actions: [],
    });
    const span = html.match(/<span class="[^"]*" title="[^"]*">A very long warning title[^<]*<\/span>/)?.[0] ?? '';
    expect(span).toContain('min-w-0 truncate');
    expect(span).not.toContain('shrink-0');
  });
});
