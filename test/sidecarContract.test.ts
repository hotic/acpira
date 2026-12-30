import { execFileSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import type { HostMsg } from '@acpira/shared/protocol';
import type { SidecarMsg } from '@acpira/shared/sidecar';
import type { AgentBlock, AgentTurn, SessionSummary, SessionView, Turn } from '@acpira/shared/transcript';
import { FAKE, Shell } from './sidecarShell';

// Session-loop contract at the envelope level against the Rust sidecar: only what a shell / webview can observe is asserted

const lastAgent = (v: SessionView): AgentTurn | undefined => {
  const t = v.turns.at(-1);
  return t?.role === 'agent' ? t : undefined;
};
const blocks = (v: SessionView): AgentBlock[] => lastAgent(v)?.blocks ?? [];
const pidsWith = (mark: string): string[] => {
  try { return execFileSync('pgrep', ['-f', mark], { encoding: 'utf8' }).split('\n').filter(Boolean); } catch { return []; }
};
const idle = (turns: number) => (m: { session: SessionView }) => !m.session.running && m.session.turns.length === turns;

describe('sidecar session contract', () => {
  const shells: Shell[] = [];
  const dirs: string[] = [];
  afterEach(async () => {
    for (const s of shells.splice(0)) await s.kill();
    for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });

  function dirsFor(suffix = '') {
    const home = mkdtempSync(join(tmpdir(), 'acpira-contract-home-'));
    const cwd = mkdtempSync(join(tmpdir(), `acpira-contract-ws-${suffix}`));
    dirs.push(home, cwd);
    return { home, cwd };
  }

  function shell(at = dirsFor()) {
    const s = new Shell(at.home, at.cwd);
    shells.push(s);
    return s;
  }

  async function started(s: Shell, agentOver: Record<string, unknown> = {}) {
    await s.hello({ client: { name: 'contract', version: '0', capabilities: [] } }, agentOver);
    const init = await s.open('V');
    const id = init.state.active!.id;
    await s.hostMsg('V', 'session', m => m.session.id === id && m.session.status === 'ready');
    return id;
  }

  // The sidecar exits as soon as shutdown returns, so its agent processes must be gone by then: a stubborn one is SIGKILLed after the
  // shutdown grace instead of being left behind with its SIGTERM → SIGKILL timer never firing
  it.skipIf(process.platform === 'win32')('shutdown ends every agent process first, even one that ignores SIGTERM', async () => {
    const mark = `acpira-stubborn-${randomUUID()}`;
    const s = shell();
    await started(s, { command: process.execPath, args: [FAKE, mark], env: { FAKE_STUBBORN: '1' } });
    expect(pidsWith(mark).length).toBeGreaterThan(0);
    await s.kill();
    expect(s.exitCode).toBe(0);
    expect(pidsWith(mark)).toEqual([]);
  });

  // Teardown fails the pending platform RPC; the view operation that was waiting on it must not answer after shutdown, so
  // shutdownOk is the last envelope on the wire
  it('nothing follows shutdownOk, not even a view operation failed by the teardown', async () => {
    const s = shell();
    await s.hello({ client: { name: 'contract', version: '0', capabilities: ['searchFiles'] } });
    await s.open('V');
    s.view('V', { type: 'searchFiles', query: 'foo', seq: 1 });
    await s.next((m): m is Extract<typeof m, { type: 'platformRequest' }> => m.type === 'platformRequest' && m.request.method === 'searchFiles');
    s.send({ type: 'shutdown' });
    expect(await s.exited()).toBe(0);
    expect(s.out.at(-1)).toEqual({ type: 'shutdownOk' });
    expect(s.hostMsgs('V').some(m => m.type === 'files')).toBe(false);
  });

  it('searchSessions finds a saved conversation by its prompt and reply text, and always answers its seq', async () => {
    const s = shell();
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'where is the zebracorn' });
    await s.hostMsg('V', 'session', idle(2));
    // The record reaches the disk after the save debounce: ask until the hit shows up
    let seq = 0;
    const search = async (query: string) => {
      const mine = ++seq;
      s.view('V', { type: 'searchSessions', query, seq: mine });
      return (await s.hostMsg('V', 'sessionHits', m => m.seq === mine)).hits;
    };
    let hits = await search('ZEBRACORN where');
    for (let i = 0; i < 40 && !hits.length; i++) {
      await new Promise(r => setTimeout(r, 100));
      hits = await search('ZEBRACORN where');
    }
    expect(hits).toEqual([{ id, snippet: 'where is the zebracorn', location: { turn: 1, text: 'where', source: 'user' } }]);
    expect(await search('zebracorn missing-term')).toEqual([]);
    expect(await search('')).toEqual([]);
    const find = async (query: string, matchCase = false) => {
      const mine = ++seq;
      s.view('V', { type: 'findInSessions', query, seq: mine, find: { session: id, source: 'user', regex: true, matchCase } });
      return s.hostMsg('V', 'sessionMatches', m => m.seq === mine);
    };
    expect((await find('ZEBRA[a-z]+')).hits).toEqual([{ id, snippet: '…is the zebracorn', matched: 'zebracorn',
      location: { turn: 1, source: 'user', text: 'zebracorn' } }]);
    s.view('V', { type: 'findInSessions', query: 'the zebracorn', seq: ++seq, find: { session: id, inChat: true } });
    const thread = await s.hostMsg('V', 'sessionMatches', m => m.seq === seq);
    expect(thread.hits[0]?.occurrences).toContainEqual([1, 'user', 1]);
    expect((await find('ZEBRA[a-z]+', true)).hits).toEqual([]);
    expect((await find('[')).filtered).toBe(false);
    expect(await search('ZEBRACORN where')).toEqual(hits);
  });

  // "Copy as Markdown": the live session renders straight away; an unknown id still answers, with the record-load message
  it('sessionMarkdown answers the export Markdown, and answers an unknown id with an error', async () => {
    const s = shell();
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'copy me as markdown' });
    await s.hostMsg('V', 'session', idle(2));
    s.view('V', { type: 'sessionMarkdown', id, seq: 7 });
    const ok = await s.hostMsg('V', 'sessionMarkdown', m => m.seq === 7);
    expect(ok.error).toBeUndefined();
    expect(ok.markdown).toContain('copy me as markdown');
    expect(ok.markdown?.startsWith('# ')).toBe(true);
    // A device's plain-text export: what was said, without the Markdown title
    s.view('V', { type: 'sessionMarkdown', id, seq: 9, format: 'text' });
    const text = await s.hostMsg('V', 'sessionMarkdown', m => m.seq === 9);
    expect(text.markdown).toContain('copy me as markdown');
    expect(text.markdown?.startsWith('# ')).toBe(false);
    s.view('V', { type: 'sessionMarkdown', id: 'no-such-session', seq: 8 });
    const missing = await s.hostMsg('V', 'sessionMarkdown', m => m.seq === 8);
    expect(missing.markdown).toBeUndefined();
    expect(missing.error).toBeTruthy();
  });

  // The desktop tool panel's reads: a folder listing, git marks, a file with its hunks against the last commit, refusals
  // for paths outside the project, and the session's changed files (the fake agent's edit names a path outside it)
  it.skipIf(process.platform === 'win32')('project reads list, mark, diff against HEAD, refuse escapes, and list the session changes', async () => {
    const at = dirsFor('panel');
    const git = (...args: string[]) => execFileSync('git', ['-C', at.cwd, '-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { stdio: 'ignore' });
    mkdirSync(join(at.cwd, 'src'));
    writeFileSync(join(at.cwd, 'src', 'a.ts'), 'one\ntwo\nthree\n');
    writeFileSync(join(at.cwd, '.gitignore'), 'dist/\n');
    mkdirSync(join(at.cwd, 'dist'));
    git('init', '-q');
    git('add', '.');
    git('commit', '-qm', 'base');
    writeFileSync(join(at.cwd, 'src', 'a.ts'), 'one\nTWO\nthree\nfour\n');
    writeFileSync(join(at.cwd, 'new.md'), 'x\n');
    const s = shell(at);
    const id = await started(s);
    let seq = 0;
    const ask = async <T extends 'projectDir' | 'projectStatus' | 'projectFile' | 'projectEdit' | 'scm' | 'sessionChanges' | 'sessionContext' | 'sessionContextItem' | 'sessionContextRaw'>(type: T, extra: Record<string, unknown> = {}) => {
      const mine = ++seq;
      s.view('V', { type, sessionId: id, seq: mine, ...extra } as never);
      return s.hostMsg('V', type, m => (m as { seq?: number }).seq === mine);
    };
    expect((await ask('projectDir', { dir: '' })).entries).toEqual([
      { name: 'dist', dir: true }, { name: 'src', dir: true }, { name: '.gitignore' }, { name: 'new.md' },
    ]);
    expect((await ask('projectDir', { dir: '../' })).error).toBe('outside');
    const status = await ask('projectStatus');
    expect(status.marks).toMatchObject({ 'src/a.ts': 'M', 'new.md': 'U', 'dist/': 'I' });
    const file = await ask('projectFile', { path: 'src/a.ts', base: 'head' });
    expect(file.text).toBe('one\nTWO\nthree\nfour\n');
    expect(file.hunks).toEqual([{ at: 2, add: 1, del: ['two'] }, { at: 4, add: 1 }]);
    expect((await ask('projectFile', { path: '../outside.txt' })).error).toBe('missing');
    expect((await ask('projectFile', { path: 'gone.ts' })).error).toBe('missing');
    // The tree's menu: a new file, never over an existing one, renamed in place
    expect((await ask('projectEdit', { edit: { op: 'create', path: 'src/b.ts' } })).error).toBeUndefined();
    expect((await ask('projectEdit', { edit: { op: 'create', path: 'src/b.ts' } })).error).toBe('exists');
    expect((await ask('projectEdit', { edit: { op: 'rename', path: 'src/b.ts', to: '../b.ts' } })).error).toBe('outside');
    expect((await ask('projectEdit', { edit: { op: 'rename', path: 'src/b.ts', to: 'src/c.ts' } })).error).toBeUndefined();
    expect((await ask('projectEdit', { edit: { op: 'create', path: 'src/lib', dir: true } })).error).toBeUndefined();
    expect((await ask('projectDir', { dir: 'src' })).entries).toEqual([{ name: 'lib', dir: true }, { name: 'a.ts' }, { name: 'c.ts' }]);
    const externalPlan = join(at.home, 'plan.plan.md');
    writeFileSync(externalPlan, '# Plan\n');
    expect((await ask('projectFile', { path: externalPlan })).text).toBe('# Plan\n');
    // A file in another folder of the session's project is diffed against that folder's own HEAD
    const web = join(at.home, 'web');
    const gitWeb = (...args: string[]) => execFileSync('git', ['-C', web, '-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { stdio: 'ignore' });
    mkdirSync(web);
    writeFileSync(join(web, 'b.ts'), 'a\n');
    gitWeb('init', '-q');
    gitWeb('add', '.');
    gitWeb('commit', '-qm', 'base');
    writeFileSync(join(web, 'b.ts'), 'A\n');
    expect((await ask('projectFile', { path: join(web, 'b.ts'), base: 'head' })).hunks ?? []).toEqual([]);
    s.view('V', { type: 'categoryOp', op: 'editProject', cwd: at.cwd, primary: at.cwd, extra: [web] });
    await s.hostMsg('V', 'categories', m => !!m.categories.projectMeta?.[at.cwd]);
    expect((await ask('projectFile', { path: join(web, 'b.ts'), base: 'head' })).hunks).toEqual([{ at: 1, add: 1, del: ['a'] }]);
    // Source control over the same folders: the session folder's repository and the other folder's, a path across the
    // staging line and back, and a folder that is none of the project's refused
    const { repos } = (await ask('scm', { ask: { op: 'repos' } })).reply;
    expect(repos!.map(r => [r.name, r.dirty])).toEqual([[basename(at.cwd), true], ['web', true]]);
    const repo = repos![0]!.dir;
    expect((await ask('scm', { ask: { op: 'status', repo } })).reply.status).toMatchObject({
      staged: [], changes: expect.arrayContaining([{ path: 'src/a.ts', mark: 'M' }, { path: 'new.md', mark: 'U' }, { path: 'src/c.ts', mark: 'U' }]),
    });
    expect((await ask('scm', { ask: { op: 'stage', repo, paths: ['src/a.ts'] } })).reply.status!.staged).toEqual([{ path: 'src/a.ts', mark: 'M' }]);
    expect((await ask('scm', { ask: { op: 'unstage', repo } })).reply.status!.staged).toEqual([]);
    expect((await ask('scm', { ask: { op: 'status', repo: at.home } })).error).toBe('outside');
    s.view('V', { type: 'send', sessionId: id, text: 'tool' });
    const asked = await s.hostMsg('V', 'session', m => blocks(m.session).some(b => b.type === 'permission'));
    const card = blocks(asked.session).find(b => b.type === 'permission');
    s.view('V', { type: 'permission', sessionId: id, blockId: card!.id, optionId: 'allow' });
    await s.hostMsg('V', 'session', idle(2));
    expect((await ask('sessionChanges')).files).toEqual([{ path: '/repo/a.ts', add: 0, del: 3, gone: true }]);
    // An agent that does not split its context (the fake one) gets the engine's estimate from the transcript
    // (context_estimate.rs; the built-in agent's own split: rust/crates/acpira-host/tests/engine/builtin_agent/turns.rs)
    const { report } = await ask('sessionContext', { detail: true }) as { report?: { estimated?: boolean; rev: string; categories: { id: string }[] } };
    expect(report).toMatchObject({ estimated: true, rev: expect.stringMatching(/^tx:/) });
    expect(report!.categories.map(c => c.id)).toContain('chat');
    expect(await ask('sessionContextItem', { rev: 'r', id: 'sys:base' })).not.toHaveProperty('content');
    expect(await ask('sessionContextRaw')).not.toHaveProperty('raw');
  });

  // The tool panel's terminal tabs: the engine runs a login shell on a pty (SHELL picks it; a temp HOME keeps the real rc
  // files out), the page's keys reach it, a page coming back gets the output so far, and the exit follows the output
  it.skipIf(process.platform === 'win32')('a terminal runs a login shell, takes keys, replays to a page that comes back, and reports its exit', async () => {
    const at = dirsFor('term');
    const s = new Shell(at.home, at.cwd, undefined, { SHELL: '/bin/sh', HOME: at.home, ENV: '' });
    shells.push(s);
    await s.hello();
    await s.open('V');
    const text = (view: string) => s.hostMsgs(view).map(m => (m.type === 'terminalOutput' && m.id === 'T' ? m.data : '')).join('');
    s.view('V', { type: 'terminalOpen', id: 'T', cwd: at.cwd, cols: 100, rows: 30 });
    expect(await s.hostMsg('V', 'terminalState', m => m.id === 'T' && m.replay !== undefined)).toMatchObject({ cols: 100, rows: 30, title: 'sh', replay: '' });
    s.view('V', { type: 'terminalInput', id: 'T', data: 'echo "term-$((40+2))"; stty size; pwd\r' });
    // pwd prints last and may land in a later chunk than stty's size, so wait for it before checking the rest
    await expect.poll(() => text('V'), { timeout: 10_000 }).toContain(at.cwd.split('/').pop());
    expect(text('V')).toContain('term-42');
    expect(text('V')).toContain('30 100');
    // A reload: the old page goes, the new one opens the same terminal and gets everything so far, at the size it asks
    s.send({ type: 'detachView', viewId: 'V' });
    await s.open('W');
    s.view('W', { type: 'terminalOpen', id: 'T', cols: 120, rows: 40 });
    const back = await s.hostMsg('W', 'terminalState', m => m.id === 'T' && m.replay !== undefined);
    expect(back.replay).toContain('term-42');
    s.view('W', { type: 'terminalInput', id: 'T', data: 'stty size; exit 5\r' });
    const ended = await s.hostMsg('W', 'terminalState', m => m.id === 'T' && !!m.exit);
    expect(ended.exit).toEqual({ code: 5 });
    // PTY stdout flush and child exit notification travel on separate tasks, so poll briefly for the final chunk.
    await expect.poll(() => text('W'), { timeout: 5_000 }).toContain('40 120');
    s.view('W', { type: 'terminalKill', id: 'T' });
    // The same id opens a new shell
    s.view('W', { type: 'terminalOpen', id: 'T', cwd: at.cwd });
    const fresh = await s.hostMsg('W', 'terminalState', m => m.id === 'T' && m.replay === '');
    expect(fresh.exit).toBeUndefined();
    s.view('W', { type: 'terminalKill', id: 'T' });
  });

  it('a permission card answered by the webview lets the tool run; usage and the diff land in the turn', async () => {
    const s = shell();
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'tool' });
    const asked = await s.hostMsg('V', 'session', m => blocks(m.session).some(b => b.type === 'permission'));
    const card = blocks(asked.session).find(b => b.type === 'permission');
    expect(card).toMatchObject({ type: 'permission', command: 'pnpm test', options: [{ id: 'allow', kind: 'allow_once' }, { id: 'reject', kind: 'reject_once' }] });
    s.view('V', { type: 'permission', sessionId: id, blockId: card!.id, optionId: 'allow' });
    const done = await s.hostMsg('V', 'session', idle(2));
    const b = blocks(done.session);
    expect(b.some(x => x.type === 'permission')).toBe(false);
    expect(b.find(x => x.type === 'tool_call' && x.id === 'tc1')).toMatchObject({ status: 'completed' });
    expect(b.find(x => x.type === 'tool_call' && x.id === 'tc2')).toMatchObject({ kind: 'edit', content: { type: 'diff' } });
    expect(b.some(x => x.type === 'text' && x.markdown === 'tests passed')).toBe(true);
    expect(done.session.usage).toMatchObject({ used: 1234, size: 100000 });
    expect(lastAgent(done.session)?.stop).toBe('end_turn');
  });

  it('stop cancels a streaming turn; a message sent meanwhile queues and goes out after the cancel', async () => {
    const s = shell();
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'slow' });
    await s.hostMsg('V', 'session', m => m.session.running && blocks(m.session).some(b => b.type === 'text'));
    s.view('V', { type: 'send', sessionId: id, text: 'hi' });
    const queued = await s.hostMsg('V', 'session', m => (m.session.queued?.length ?? 0) === 1);
    expect(queued.session.queued![0]).toMatchObject({ text: 'hi' });
    s.view('V', { type: 'stop', sessionId: id });
    const done = await s.hostMsg('V', 'session', idle(4), 15_000);
    const turns = done.session.turns;
    expect(turns[1]).toMatchObject({ role: 'agent', stop: 'cancelled' });
    expect(turns[2]).toMatchObject({ role: 'user', text: 'hi' });
    expect((turns[3] as AgentTurn).blocks.some(b => b.type === 'text' && b.markdown === 'hello world')).toBe(true);
    expect(done.session.queued).toBeUndefined();
  });

  it('structured questions: Grok private request and Kimi form elicitation become one question card', async () => {
    const s = shell();
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'ask-grok' });
    const asked = await s.hostMsg('V', 'session', m => blocks(m.session).some(b => b.type === 'question'));
    const q = blocks(asked.session).find(b => b.type === 'question');
    if (q?.type !== 'question') throw new Error('no question block');
    expect(q.questions.map(x => [x.kind, x.options.map(o => o.label)])).toEqual([['single', ['report', 'notes']], ['multiple', ['src', 'docs']]]);
    s.view('V', { type: 'answer', sessionId: id, blockId: q.id, answers: { [q.questions[0]!.id]: 'notes', [q.questions[1]!.id]: ['docs'] } });
    const done = await s.hostMsg('V', 'session', idle(2));
    const settled = blocks(done.session).find(b => b.type === 'question');
    expect(settled).toMatchObject({ outcome: 'answered' });
    const reply = blocks(done.session).filter(b => b.type === 'text').map(b => (b.type === 'text' ? b.markdown : '')).join('');
    expect(reply).toContain('"outcome":"accepted"');
    expect(reply).toContain('notes');

    s.view('V', { type: 'send', sessionId: id, text: 'ask-kimi' });
    const form = await s.hostMsg('V', 'session', m => m.session.turns.length === 4 && blocks(m.session).some(b => b.type === 'question'));
    const fq = blocks(form.session).find(b => b.type === 'question');
    if (fq?.type !== 'question') throw new Error('no form question');
    expect(fq.questions.map(x => x.kind)).toEqual(['single', 'multiple']);
    s.view('V', { type: 'answer', sessionId: id, blockId: fq.id, answers: {}, skip: true });
    const skipped = await s.hostMsg('V', 'session', idle(4));
    expect(blocks(skipped.session).find(b => b.type === 'question')).toMatchObject({ outcome: 'skipped' });
  });

  it('an agent image is stored as a content-named session blob', async () => {
    const at = dirsFor();
    const s = shell(at);
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'image' });
    const done = await s.hostMsg('V', 'session', idle(2));
    const img = blocks(done.session).find(b => b.type === 'image');
    if (img?.type !== 'image') throw new Error('no image block');
    expect(img.blob).toMatch(/^[0-9a-f]+\.png$/);
    await expect.poll(() => existsSync(join(at.home, 'sessions', id, img.blob!))).toBe(true);
  });

  it('/compact runs the agent command and records a completed compaction', async () => {
    const s = shell();
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'hi' });
    await s.hostMsg('V', 'session', m => idle(2)(m) && m.session.commands.some(c => c.name === 'compact'));
    s.view('V', { type: 'compact', sessionId: id });
    const done = await s.hostMsg('V', 'session', m => idle(4)(m));
    expect(done.session.turns[2]).toMatchObject({ role: 'user', text: '/compact' });
    expect(blocks(done.session).find(b => b.type === 'compaction')).toMatchObject({ status: 'completed' });
  });

  it('a failed turn is retried in place; an edit replaces the message and marks it edited', async () => {
    const s = shell();
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'fail' });
    const failed = await s.hostMsg('V', 'session', m => idle(2)(m) && lastAgent(m.session)?.error !== undefined);
    expect(lastAgent(failed.session)?.stop).toBe('error');
    s.view('V', { type: 'retryTurn', sessionId: id });
    const retried = await s.hostMsg('V', 'session', m => idle(2)(m) && lastAgent(m.session)?.error === undefined && lastAgent(m.session)?.stop === 'end_turn');
    const user = retried.session.turns[0] as Extract<Turn, { role: 'user' }>;
    expect(user.text).toBe('fail');

    s.view('V', { type: 'editTurn', requestId: 'e1', edit: {
      sessionId: id, turnIndex: 0, turnCount: 2, originalText: 'fail', turnId: user.id, text: 'hello again',
      retainedAttachments: [], attachments: [], settings: user.settings ?? { config: {} },
    } });
    const result = await s.hostMsg('V', 'editTurnResult', m => m.requestId === 'e1');
    expect(result.error).toBeUndefined();
    const edited = await s.hostMsg('V', 'session', m => idle(2)(m) && m.session.turns[0]?.role === 'user' && m.session.turns[0].text === 'hello again');
    expect(edited.session.turns[0]).toMatchObject({ edited: true });
    expect(lastAgent(edited.session)?.stop).toBe('end_turn');
  });

  it('list operations: rename, pin, soft delete with undo, and fork from an agent turn', async () => {
    const s = shell();
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'hi' });
    await s.hostMsg('V', 'session', idle(2));

    s.view('V', { type: 'renameSession', id, title: '  Renamed  ' });
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && x.title === 'Renamed'));
    s.view('V', { type: 'pinSession', id, pinned: true });
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && x.pinned === true));

    // The next session list from now on (the recorded history already holds lists that would match)
    const nextList = (pred: (l: SessionSummary[]) => boolean) => s.upcoming((m): m is Extract<SidecarMsg, { type: 'hostMessage' }> =>
      m.type === 'hostMessage' && m.viewId === 'V' && m.message.type === 'sessions' && pred(m.message.sessions))
      .then(m => (m.message as Extract<HostMsg, { type: 'sessions' }>).sessions);
    // Archived: still listed, flagged; a new prompt there brings it back out
    s.view('V', { type: 'archiveSession', id, archived: true });
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && x.archived === true && x.pinned === true));
    const unarchived = nextList(l => l.some(x => x.id === id && !x.archived));
    s.view('V', { type: 'send', sessionId: id, text: 'again' });
    await unarchived;
    await s.hostMsg('V', 'session', idle(4));
    // "Mark as unread" on the session this page shows holds across later lists, until the page selects it again
    s.view('V', { type: 'setSessionUnread', id, unread: true });
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && x.state === 'unread'));
    const kept = nextList(l => l.some(x => x.id === id && x.title === 'Kept'));
    s.view('V', { type: 'renameSession', id, title: 'Kept' });
    expect((await kept).find(x => x.id === id)?.state).toBe('unread');
    const read = nextList(l => l.some(x => x.id === id && x.state !== 'unread'));
    s.view('V', { type: 'selectSession', id });
    await read;
    s.view('V', { type: 'renameSession', id, title: 'Renamed' });

    s.view('V', { type: 'forkSession', sessionId: id, turnIndex: 1 });
    const fork = await s.hostMsg('V', 'session', m => m.session.id !== id && m.session.turns.length === 2);
    const forkId = fork.session.id;
    expect(fork.session.turns[0]).toMatchObject({ role: 'user', text: 'hi' });
    expect(fork.session.title).not.toBe('Renamed');
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === forkId) && m.sessions.some(x => x.id === id));

    s.view('V', { type: 'deleteSession', id, requestId: 'delete-original' });
    const deleted = await s.hostMsg('V', 'deleteSessionResult', m => m.requestId === 'delete-original');
    expect(deleted).toEqual({ type: 'deleteSessionResult', requestId: 'delete-original', undo: true });
    await s.hostMsg('V', 'sessions', m => !m.sessions.some(x => x.id === id));
    s.view('V', { type: 'deleteSession', id: 'already-gone', requestId: 'delete-gone' });
    expect(await s.hostMsg('V', 'deleteSessionResult', m => m.requestId === 'delete-gone')).toEqual({ type: 'deleteSessionResult', requestId: 'delete-gone', undo: false });
    s.view('V', { type: 'restoreSession', id });
    const restored = await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && x.title === 'Renamed'));

    // Categories: a create that files the (pinned) session in the same message unpins it; a reorder and taking it out again
    const cwd = restored.sessions.find(x => x.id === id)!.cwd;
    s.view('V', { type: 'categoryOp', op: 'create', id: 'c-a', name: 'A', cwd, file: id });
    await s.hostMsg('V', 'categories', m => m.categories.categories.some(c => c.id === 'c-a' && c.name === 'A' && c.cwd === cwd));
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && x.category === 'c-a' && !x.pinned));
    s.view('V', { type: 'categoryOp', op: 'create', id: 'c-b', name: '', cwd });
    // Back-to-back category ops are not ordered: each reads and writes categories.json on its own task, so a reorder sent
    // straight after the create can run first and find no c-b. The page only reorders what it already shows
    await s.hostMsg('V', 'categories', m => m.categories.categories.some(c => c.id === 'c-b'));
    s.view('V', { type: 'categoryOp', op: 'reorder', id: 'c-b', before: 'c-a' });
    await s.hostMsg('V', 'categories', m => m.categories.categories.map(c => c.id).join() === 'c-b,c-a');
    s.view('V', { type: 'categoryOp', op: 'collapseProject', cwd, collapsed: true });
    await s.hostMsg('V', 'categories', m => m.categories.collapsedProjects.includes(cwd));
    s.view('V', { type: 'setSessionCategory', id, category: null });
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && x.category === undefined));
  });

  it('storage: the data root by owner; batch delete skips pinned sessions, restores, and cleans an orphaned agent log', async () => {
    const at = dirsFor();
    const s = shell(at);
    const id = await started(s);
    s.view('V', { type: 'send', sessionId: id, text: 'hi' });
    await s.hostMsg('V', 'session', idle(2));
    // A built-in agent log no record drives, two days old
    const log = join(at.home, 'agent', 'sessions', 'orphan-acp.jsonl');
    mkdirSync(join(at.home, 'agent', 'sessions'), { recursive: true });
    writeFileSync(log, '{}\n');
    const old = new Date(Date.now() - 2 * 86_400_000);
    utimesSync(log, old, old);

    s.view('V', { type: 'storage', detail: ['sessions', 'residue'] });
    const first = await s.hostMsg('V', 'storage');
    expect(first.view.root).toBe(at.home);
    expect(first.view.segments.map(x => x.kind)).toEqual(['sessions', 'attachments', 'agentLogs', 'reclaimable', 'other']);
    expect(first.view.segments.find(x => x.kind === 'sessions')!.count).toBeGreaterThanOrEqual(1);
    expect(first.view.sessions!.find(x => x.id === id)).toMatchObject({ agent: 'fake' });
    expect(first.view.residue).toMatchObject([{ kind: 'agentLog', path: log, preselected: true }]);

    s.view('V', { type: 'pinSession', id, pinned: true });
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && x.pinned === true));
    s.view('V', { type: 'storageAction', action: { kind: 'deleteSessions', ids: [id] }, detail: ['sessions'] });
    const refused = await s.hostMsg('V', 'storage', m => m.outcome?.action === 'deleteSessions');
    expect(refused.outcome).toMatchObject({ done: [], skipped: [{ id }] });
    expect(refused.view.sessions!.find(x => x.id === id)?.blocked).toBe('pinned');

    s.view('V', { type: 'pinSession', id, pinned: false });
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id && !x.pinned));
    s.view('V', { type: 'storageAction', action: { kind: 'deleteSessions', ids: [id] }, detail: ['sessions'] });
    const deleted = await s.hostMsg('V', 'storage', m => m.outcome?.action === 'deleteSessions' && m.outcome.done.length === 1);
    expect(deleted.outcome!.freed).toBeGreaterThan(0);
    expect(deleted.view.sessions!.some(x => x.id === id)).toBe(false);
    await s.hostMsg('V', 'sessions', m => !m.sessions.some(x => x.id === id));
    s.view('V', { type: 'storageAction', action: { kind: 'restoreSessions', ids: [id] } });
    await s.hostMsg('V', 'storage', m => m.outcome?.action === 'restoreSessions' && m.outcome.done[0] === id);
    await s.hostMsg('V', 'sessions', m => m.sessions.some(x => x.id === id));

    const orphan = first.view.residue![0]!.id;
    s.view('V', { type: 'storageAction', action: { kind: 'cleanResidue', ids: [orphan] }, detail: ['residue'] });
    const cleaned = await s.hostMsg('V', 'storage', m => m.outcome?.action === 'cleanResidue');
    expect(cleaned.outcome).toMatchObject({ done: [orphan], skipped: [], freed: 3 });
    expect(cleaned.view.residue).toEqual([]);
    expect(existsSync(log)).toBe(false);
  });

  it('a record written by one sidecar reopens in the next one with its transcript', async () => {
    const at = dirsFor();
    // A native store on disk, so the second process can resume the session the first one created
    const agentOver = { env: { FAKE_SESSION_DIR: join(at.home, 'native') } };
    mkdirSync(agentOver.env.FAKE_SESSION_DIR);
    const first = shell(at);
    const id = await started(first, agentOver);
    first.view('V', { type: 'send', sessionId: id, text: 'hi' });
    await first.hostMsg('V', 'session', idle(2));
    await first.kill();

    const second = shell(at);
    await second.hello({ client: { name: 'contract', version: '0', capabilities: [] } }, agentOver);
    const init = await second.open('V', 'sidebar', { mostRecent: true });
    expect(init.state.active?.id).toBe(id);
    expect(init.state.active?.turns).toHaveLength(2);
    expect(init.state.sessions.find(x => x.id === id)?.title).toBe('Fake title');
    const ready = await second.hostMsg('V', 'session', m => m.session.id === id && m.session.status === 'ready');
    expect(ready.session.turns[1]).toMatchObject({ role: 'agent', stop: 'end_turn' });
  });
});
