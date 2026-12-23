import { afterEach, describe, expect, it, vi } from 'vitest';
import type { SessionSummary } from '@acpira/shared/transcript';
import { markParts, matchesTitle, scheduleSessionFind, searchTerms, sessionFindGroups, sessionFindMarks } from '../chat/sessionSearch';

describe('history search helpers', () => {
  it('splits a query into distinct lower-cased terms', () => {
    expect(searchTerms('  Foo   bar FOO ')).toEqual(['foo', 'bar']);
    expect(searchTerms('   ')).toEqual([]);
  });

  it('matches a title when every term occurs in the title or the agent name', () => {
    expect(matchesTitle('Refactor Parser', 'Devin', ['parser', 'devin'])).toBe(true);
    expect(matchesTitle('Refactor Parser', 'Devin', ['parser', 'grok'])).toBe(false);
    expect(matchesTitle('修 Grok 回显问题', 'Grok', ['回显'])).toBe(true);
  });

  it('marks every occurrence case-insensitively, longest term first, with regex characters taken literally', () => {
    expect(markParts('Needle and needles', ['needle', 'needles'])).toEqual(['', 'Needle', ' and ', 'needles', '']);
    expect(markParts('a.b axb', ['a.b'])).toEqual(['', 'a.b', ' axb']);
    expect(markParts('(x) [y]', ['(x)', '[y]'])).toEqual(['', '(x)', ' ', '[y]', '']);
    expect(markParts('plain', [])).toEqual(['plain']);
  });
});

describe('session find dispatch', () => {
  afterEach(() => { vi.useRealTimers(); });

  it('debounces typing, skips IME drafts and sends filter changes without a timer', async () => {
    vi.useFakeTimers();
    const search = vi.fn(async (text: string) => text);
    const receive = vi.fn();
    const initial = { text: '', options: {} };
    const typed = { ...initial, text: 's' };
    const cancel = scheduleSessionFind(initial, typed, false, search, receive);
    vi.advanceTimersByTime(59);
    expect(search).not.toHaveBeenCalled();
    cancel?.(); // compositionstart cancels the queued key
    const ime = { ...typed, text: 'sou' };
    scheduleSessionFind(typed, ime, true, search, receive);
    vi.advanceTimersByTime(200);
    expect(search).not.toHaveBeenCalled();
    const committed = { ...ime, text: '搜索' };
    scheduleSessionFind(ime, committed, false, search, receive);
    vi.advanceTimersByTime(60);
    expect(search.mock.calls).toEqual([['搜索', initial.options]]);
    const next = { ...committed, text: '搜索器' };
    const cancelTyping = scheduleSessionFind(committed, next, false, search, receive);
    cancelTyping?.();
    const filtered = { ...next, options: { wholeWord: true } };
    scheduleSessionFind(next, filtered, false, search, receive);
    expect(search).toHaveBeenLastCalledWith('搜索器', filtered.options);
    await vi.runAllTimersAsync();
    expect(search).toHaveBeenCalledTimes(2);
  });

  it('drops a replaced request even when its empty settlement arrives last', async () => {
    let settle!: (value: string[]) => void;
    const req = { text: 'foo', options: {} };
    const receive = vi.fn();
    const cancel = scheduleSessionFind(req, req, false, () => new Promise<string[]>(resolve => { settle = resolve; }), receive);
    cancel?.();
    scheduleSessionFind(req, { ...req, options: { matchCase: true } }, false, async () => ['new'], receive);
    await Promise.resolve();
    settle([]);
    await Promise.resolve();
    expect(receive.mock.calls).toEqual([[['new']]]);
  });

  it('reuses ordinary and per-match highlights across titles and snippets', () => {
    const marks = sessionFindMarks(['foo']);
    expect(marks()).toBe(marks());
    expect(marks('a.b')).toBe(marks('a.b'));
    expect(markParts('a.B aXb', marks('a.b'))).toEqual(['', 'a.B', ' aXb']);
    expect(markParts('A.B', marks('a.b'))).toEqual(['', 'A.B', '']);
  });
});

describe('session find projects', () => {
  const session = (id: string, cwd: string, hour: number): SessionSummary => ({
    id, cwd, title: id, agent: 'codex', updatedAt: new Date(Date.UTC(2026, 1, 1, hour)).toISOString(),
  });
  const base = {
    sessions: [session('docs', '/docs', 9), session('api', '/other/app', 11), session('sidebar', '/work/app', 12)],
    names: new Map([['codex', 'Codex']]), meta: { '/work/app': { name: 'Studio', extra: ['/docs'] } },
    options: {}, chats: '/chats', chatLabel: '聊天', terms: [] as string[], limit: 6,
  };
  const titles = (groups: ReturnType<typeof sessionFindGroups>) => groups.map(g => [g.name, g.rows.map(r => r.session.id)]);

  it('limits recent sessions before grouping and keeps identically named projects separate', () => {
    const sessions = [...base.sessions, session('old', '/other/app', 7)];
    const groups = sessionFindGroups({ ...base, sessions, meta: undefined, limit: 2 });
    expect(titles(groups)).toEqual([['app', ['sidebar']], ['app', ['api']]]);
    expect(groups.map(g => g.cwd)).toEqual(['/work/app', '/other/app']);
  });

  it('matches the displayed name across extra folders and combines it with title and agent terms', () => {
    expect(titles(sessionFindGroups({ ...base, terms: searchTerms('STUDIO') }))).toEqual([['Studio', ['sidebar', 'docs']]]);
    expect(titles(sessionFindGroups({ ...base, terms: searchTerms('stu DOCS codex') }))).toEqual([['Studio', ['docs']]]);
    expect(titles(sessionFindGroups({ ...base, terms: ['app'] }))).toEqual([['app', ['api']]]);
  });

  it('orders projects and their hits by recency even for scattered and remote hits, counting each session once', () => {
    const remote = session('remote', '/remote/site', 10);
    const hits = [
      { id: 'docs', snippet: 'old' }, { id: remote.id, snippet: 'remote', summary: remote },
      { id: 'sidebar', snippet: 'new', scattered: true, summary: base.sessions[2] },
    ];
    const groups = sessionFindGroups({ ...base, terms: undefined, hits });
    expect(titles(groups)).toEqual([['Studio', ['sidebar', 'docs']], ['site', ['remote']]]);
    expect(groups[0]?.rows[0]?.hit?.snippet).toBe('new');
  });

  it('groups chats without exposing folder ids and respects scope and engine-only matching', () => {
    const sessions = [session('one', '/chats/abc', 1), session('two', '/chats/def', 2), ...base.sessions];
    expect(titles(sessionFindGroups({ ...base, sessions, terms: ['聊天'] }))).toEqual([['聊天', ['two', 'one']]]);
    expect(sessionFindGroups({ ...base, terms: ['studio'], options: { folders: ['/other/app'] } })).toEqual([]);
    expect(sessionFindGroups({ ...base, terms: undefined, options: { source: 'reply' } })).toEqual([]);
  });
});
