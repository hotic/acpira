import { afterEach, describe, expect, it } from 'vitest';
import type { AgentBlock, AgentTurn, CompactionBlock, GoalBlock, NoticeBlock, PermissionBlock, QuestionBlock, ToolCallBlock } from '@acpira/shared/transcript';
import { setLocale } from '../i18n';
import { BASE_APPEARANCE } from '@acpira/shared/appearance';
import { elapsedDuration, foldActivity, splitCodexBlocks, toolTarget, toolVerb, visibleSteps } from '../chat/folding';
import { singleLineTarget } from '../ui/Row';

const read: ToolCallBlock = { type: 'tool_call', id: 'read', kind: 'read', verb: 'Read', target: 'README.md', status: 'completed' };
const run: ToolCallBlock = { type: 'tool_call', id: 'run', kind: 'execute', verb: 'Run', target: 'pnpm test', targetMono: true, status: 'in_progress' };

// folding renders through the webview dictionary; the default locale is en
afterEach(() => setLocale('en'));

describe('Codex process folding', () => {
  it('leaves out the step kinds switched off and keeps delegations and everything that is not a step', () => {
    const thought: AgentBlock = { type: 'thought', text: 'hm', streaming: false };
    const note: AgentBlock = { type: 'text', markdown: 'Looking at the tests first.' };
    const delegated: ToolCallBlock = { ...read, id: 'task', kind: 'other', subagentId: 'sub-1' };
    const steer: AgentBlock = { type: 'steer', id: 'steer', text: 'also the docs' } as AgentBlock;
    const blocks = [thought, note, read, run, delegated, steer];
    expect(visibleSteps(blocks, BASE_APPEARANCE)).toBe(blocks);
    expect(visibleSteps(blocks, { ...BASE_APPEARANCE, showThoughts: 'off', showReads: 'off', showOtherTools: 'off' })).toEqual([note, run, delegated, steer]);
    expect(visibleSteps(blocks, { ...BASE_APPEARANCE, showCommentary: 'off', showCommands: 'off' })).toEqual([thought, read, delegated, steer]);
  });
  it('names edited files from their diffs in older transcripts with a generic or missing target', () => {
    const edit: ToolCallBlock = { type: 'tool_call', id: 'edit', kind: 'edit', verb: 'Edit', target: 's', status: 'completed',
      content: { type: 'diff', lines: [], source: { path: '/repo/docs/TASKS.md', omitted: true } } };
    expect(toolTarget(edit)).toBe('TASKS.md');
    expect(toolTarget({ ...edit, target: undefined })).toBe('TASKS.md');
    expect(toolTarget({ ...edit, contents: [edit.content!, { type: 'diff', lines: [], source: { path: 'C:\\repo\\open.rs', omitted: true } }] })).toBe('TASKS.md, open.rs');
    expect(toolTarget({ ...edit, content: undefined })).toBe('s');
  });
  it('localizes known plan-mode targets in both tool rows and activity without translating commands or paths', () => {
    const plan: ToolCallBlock = { type: 'tool_call', id: 'plan', kind: 'switch_mode', verb: 'Switch mode', target: 'Approve Plan', status: 'pending' };
    setLocale('zh-CN');
    expect(toolTarget(plan)).toBe('批准计划');
    expect(foldActivity({ role: 'agent', blocks: [plan] }).target).toBe('批准计划');
    expect(toolTarget({ ...plan, target: 'Custom plan workflow' })).toBe('Custom plan workflow');
    expect(toolTarget({ ...plan, targetMono: true })).toBe('Approve Plan');
    expect(toolTarget({ ...plan, kind: 'read' })).toBe('Approve Plan');
    setLocale('en');
    expect(toolTarget(plan)).toBe('Approve Plan');
  });
  it('honors explicit external message phases without changing legacy ACP tails', () => {
    const progress = { type: 'text' as const, phase: 'commentary' as const, markdown: 'Checking.' };
    const final = { type: 'text' as const, phase: 'final' as const, markdown: 'Done.' };
    expect(splitCodexBlocks([progress, run, final, progress])).toEqual({
      process: [progress, run, progress], reply: [final], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [],
    });
    expect(splitCodexBlocks([progress])).toEqual({ process: [progress], reply: [], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [] });
    expect(splitCodexBlocks([final, read])).toEqual({ process: [read], reply: [final], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [] });
  });

  it('keeps one process history across commentary and leaves the trailing reply outside', () => {
    const intro = { type: 'text' as const, markdown: '先检查项目。' };
    const progress = { type: 'text' as const, markdown: '继续验证。' };
    const reply = { type: 'text' as const, markdown: '检查完成。' };
    expect(splitCodexBlocks([intro, read, progress, run, reply])).toEqual({
      process: [intro, read, progress, run], reply: [reply], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [],
    });
    // Appending an action reclassifies the previous prose as history without duplicating it.
    expect(splitCodexBlocks([intro, read, progress]).reply).toEqual([progress]);
    expect(splitCodexBlocks([intro, read, progress, run]).process).toEqual([intro, read, progress, run]);
  });

  it('does not let a trailing thought or to-do update fold the reply that came before it', () => {
    const summary = { type: 'text' as const, markdown: '修了两处。' };
    const coda = { type: 'text' as const, markdown: '单测已经全绿。' };
    const think = { type: 'thought' as const, text: 'double-checking the test run' };
    const todo = { type: 'plan' as const, entries: [] };
    // Summary → thought → coda: both paragraphs are the reply; the thought joins the process fold.
    expect(splitCodexBlocks([read, think, summary, { ...think, streaming: true }, coda])).toEqual({
      process: [read, think, { ...think, streaming: true }], reply: [summary, coda], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [],
    });
    // A settled turn that ended on a thought keeps the summary as its reply.
    expect(splitCodexBlocks([read, summary, think]).reply).toEqual([summary]);
    // While the turn runs, a thought after the summary is the agent working again: it stays below the summary in the
    // open fold instead of being lifted above it (Claude thinking over a background subagent's report).
    expect(splitCodexBlocks([read, summary, { ...think, streaming: true }], true)).toMatchObject({
      process: [read, summary, { ...think, streaming: true }], reply: [],
    });
    expect(splitCodexBlocks([read, summary, think, coda], true)).toMatchObject({ process: [read, summary, think], reply: [coda] });
    // Ticking the to-do list after the summary is bookkeeping, not a new action.
    expect(splitCodexBlocks([read, summary, todo])).toEqual({ process: [read, todo], reply: [summary], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [] });
    // A real action after the summary still turns it into process history.
    expect(splitCodexBlocks([read, summary, think, run]).reply).toEqual([]);
    // Without tool calls nothing folds and the blocks render in order, so only the trailing text is the reply.
    expect(splitCodexBlocks([think, summary, think, coda])).toEqual({ process: [think, summary, think], reply: [coda], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [] });
  });

  it('keeps the reply outside the fold when a compaction runs after it', () => {
    const think = { type: 'thought' as const, text: 'checking the numbers' };
    const steer: AgentBlock = { type: 'steer', id: 's', text: 'and the egress?' };
    const reply = { type: 'text' as const, markdown: 'Found it.' };
    const done: CompactionBlock = { type: 'compaction', id: 'c', status: 'completed' };
    // The built-in agent's threshold compaction after the last call: the reply stays the reply, the compaction follows it
    expect(splitCodexBlocks([read, steer, run, think, reply, done])).toEqual({
      process: [read, steer, run, think], reply: [reply], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [done],
    });
    // Still running, the same split: the row shimmers under the reply instead of swallowing it into the open fold
    const live = { ...done, status: 'in_progress' as const };
    expect(splitCodexBlocks([read, reply, live], true)).toMatchObject({ process: [read], reply: [reply], compactions: [live] });
    // A compaction before the reply text stays in the process where it happened
    expect(splitCodexBlocks([read, done, reply])).toMatchObject({ process: [read, done], reply: [reply], compactions: [] });
    // A compaction after tool calls with no reply still lifts outside the collapsed fold
    expect(splitCodexBlocks([read, run, done])).toMatchObject({ process: [read, run], reply: [], compactions: [done] });
    // A /compact reply with nothing but its row keeps it in place
    expect(splitCodexBlocks([done])).toMatchObject({ process: [done], reply: [], compactions: [] });
  });

  it('keeps approval actions accessible outside a collapsed process', () => {
    const permission: PermissionBlock = { type: 'permission', id: 'p', title: '运行测试', options: [] };
    const blocks = [read, run, permission];
    expect(splitCodexBlocks(blocks)).toEqual({ process: [read, run], reply: [], permissions: [permission], notices: [], goalsLead: [], goals: [], compactions: [] });
    expect(foldActivity({ role: 'agent', blocks })).toEqual({ kind: 'other', label: 'Awaiting approval' });
  });

  it('keeps sessionFailure notices out of the collapsed process and the reply', () => {
    const notice: NoticeBlock = { type: 'notice', id: 't1:error', revision: 2, category: 'connection', severity: 'warning', title: 'Reconnecting...', actions: [] };
    const reply = { type: 'text' as const, markdown: 'Done.' };
    expect(splitCodexBlocks([read, notice, run, reply])).toEqual({ process: [read, run], reply: [reply], permissions: [], notices: [notice], goalsLead: [], goals: [], compactions: [] });
  });

  it('keeps advisory notices in the process at their place (codex-acp compaction heads-up)', () => {
    const advisory: NoticeBlock = { type: 'notice', id: 't1:notice:1', revision: 1, category: 'unknown', severity: 'warning', title: 'Heads up: Long threads and multiple compactions …', actions: [] };
    const reply = { type: 'text' as const, markdown: 'Done.' };
    expect(splitCodexBlocks([read, advisory, run, reply])).toEqual({ process: [read, advisory, run], reply: [reply], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [] });
  });

  it('places goal milestones: the leading ones open the turn, mid-process ones stay in place, the last ones follow the reply', () => {
    const set: GoalBlock = { type: 'goal', event: 'set', objective: 'ship it' };
    const paused: GoalBlock = { type: 'goal', event: 'paused', timeUsedSeconds: 40 };
    const reply = { type: 'text' as const, markdown: 'Done.' };
    expect(splitCodexBlocks([set, read, run, reply, paused])).toEqual({
      process: [read, run], reply: [reply], permissions: [], notices: [], goalsLead: [set], goals: [paused], compactions: [],
    });
    // A turn holding only milestones keeps them all in the lead
    expect(splitCodexBlocks([set, paused])).toMatchObject({ process: [], reply: [], goalsLead: [set, paused], goals: [], compactions: [] });
    // A goal set mid-turn stays where it happened while actions follow it, instead of trailing the live process
    expect(splitCodexBlocks([read, set, run])).toMatchObject({ process: [read, set, run], goalsLead: [], goals: [], compactions: [] });
    expect(splitCodexBlocks([read, set, run, reply, paused])).toMatchObject({ process: [read, set, run], reply: [reply], goals: [paused] });
    // Only prose after it: it still follows the reply
    expect(splitCodexBlocks([read, set, reply])).toMatchObject({ process: [read], reply: [reply], goals: [set] });
  });

  it('keeps the open question card out of the message and the answered one in place in the process history', () => {
    const asked: QuestionBlock = { type: 'question', id: 'q', questions: [{ id: 'a', text: 'Which?', kind: 'single', options: [{ id: 'x', label: 'X' }] }] };
    const answered: QuestionBlock = { ...asked, outcome: 'answered', answers: { a: 'x' } };
    expect(splitCodexBlocks([read, asked])).toEqual({ process: [read], reply: [], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [] });
    expect(foldActivity({ role: 'agent', blocks: [read, asked] })).toEqual({ kind: 'other', label: 'Waiting for your answers' });
    const reply = { type: 'text' as const, markdown: 'Done.' };
    // Later actions must not push the record below them: it stays where the question was asked.
    expect(splitCodexBlocks([read, answered, run, reply])).toEqual({ process: [read, answered, run], reply: [reply], permissions: [], notices: [], goalsLead: [], goals: [], compactions: [] });
  });

  it('selects the actual pending action despite stale activity or later completed calls', () => {
    const turn: AgentTurn = { role: 'agent', blocks: [run, read], activity: { kind: 'think', label: 'Thinking' } };
    expect(foldActivity(turn)).toEqual({ kind: 'execute', label: 'Run…', target: 'pnpm test', mono: true, active: true });
    expect(foldActivity({ role: 'agent', blocks: [{ ...run, status: 'completed' }], activity: turn.activity }).label).toBe('Run');
    expect(foldActivity({ role: 'agent', blocks: [{ type: 'compaction', id: 'c', status: 'in_progress' }] }).label).toBe('Compacting context');
  });

  it('a parked background command never reads as the current action; a wait on it names the command', () => {
    const parked: ToolCallBlock = { ...run, id: 'bg', target: 'python3 snap.py save', background: true };
    const thinking = { type: 'thought' as const, text: 'checking progress', streaming: true };
    expect(foldActivity({ role: 'agent', blocks: [parked, thinking] })).toEqual({ kind: 'think', label: 'Working', active: true });
    expect(foldActivity({ role: 'agent', blocks: [parked, { ...thinking, streaming: false }] })).toEqual({ kind: 'other', label: 'Working', active: true });
    const wait: ToolCallBlock = { type: 'tool_call', id: 'w', kind: 'other', verb: 'Wait for background command', verbKey: 'verb.wait', target: 'python3 snap.py save', targetMono: true, status: 'in_progress' };
    expect(foldActivity({ role: 'agent', blocks: [parked, wait] })).toEqual({ kind: 'other', label: 'Wait for background command…', target: 'python3 snap.py save', mono: true, active: true });
    setLocale('zh-CN');
    expect(toolVerb(wait)).toBe('正在等待后台命令');
  });

  it('preserves failed and cancelled outcomes in action labels', () => {
    expect(toolVerb(read)).toBe('Read');
    expect(toolVerb({ ...run, status: 'failed' })).toBe('Run failed');
    expect(toolVerb({ ...run, status: 'cancelled' })).toBe('Run cancelled');
  });

  it('can label a continuing phase without rewriting its completed call or hiding lost observation', () => {
    setLocale('zh-CN');
    expect(toolVerb(read, 'in_progress')).toBe('正在读取');
    expect(toolVerb(read)).toBe('已读取');
    expect(read.status).toBe('completed');
    expect(toolVerb({ ...read, observation: 'unknown' }, 'in_progress')).toBe(toolVerb({ ...read, observation: 'unknown' }));
  });

  it('distinguishes announced reads from execution and completion', () => {
    expect(toolVerb({ ...read, status: 'pending' })).toBe('Read queued');
    expect(toolVerb({ ...read, status: 'in_progress' })).toBe('Read…');
    expect(toolVerb(read)).toBe('Read');
    setLocale('zh-CN');
    expect(toolVerb({ ...read, status: 'pending' })).toBe('等待读取');
    expect(toolVerb({ ...read, status: 'in_progress' })).toBe('正在读取');
    expect(toolVerb(read)).toBe('已读取');
  });

  it('uses elapsed wall time with compact units, without appending action summaries', () => {
    const turn: AgentTurn = { role: 'agent', blocks: [{ type: 'thought', text: '', durationSec: 5 }, run], startedAt: 1000, endedAt: 287000 };
    expect(elapsedDuration(turn)).toBe('4m 46s');
    expect(elapsedDuration({ ...turn, endedAt: 61000 })).toBe('1m');
    expect(elapsedDuration({ ...turn, endedAt: 6000 })).toBe('5s');
    expect(elapsedDuration({ ...turn, startedAt: undefined })).toBe('');
    expect(elapsedDuration({ ...turn, endedAt: 1400 }, true)).toBe('0.4s');
    expect(elapsedDuration({ ...turn, endedAt: 287000 }, true)).toBe('4m 46s');
  });

  it('switches from minutes and seconds to hours and minutes on both the fold and stats card', () => {
    const turn: AgentTurn = { role: 'agent', blocks: [run], startedAt: 0, endedAt: 3_600_000 };
    expect(elapsedDuration({ ...turn, endedAt: 3_599_000 }, true)).toBe('59m 59s');
    expect(elapsedDuration(turn, true)).toBe('1h');
    setLocale('zh-CN');
    const long = { ...turn, endedAt: (220 * 60 + 57) * 1000 };
    expect(elapsedDuration(long)).toBe('3 小时 40 分钟');
    expect(elapsedDuration(long, true)).toBe('3 小时 40 分钟');
  });

  it('follows the locale: zh-CN renders the same labels in Chinese', () => {
    setLocale('zh-CN');
    const turn: AgentTurn = { role: 'agent', blocks: [run], startedAt: 1000, endedAt: 287000 };
    expect(elapsedDuration(turn)).toBe('4 分钟 46 秒');
    expect(toolVerb({ ...run, status: 'failed' })).toBe('运行失败');
    expect(foldActivity({ role: 'agent', blocks: [{ type: 'compaction', id: 'c', status: 'in_progress' }] }).label).toBe('正在压缩上下文');
  });

  it('collapses multiline row targets to single-line spaces for WebKit ellipsis truncation', () => {
    expect(singleLineTarget('pnpm test')).toBe('pnpm test');
    expect(singleLineTarget("ssh host '\necho 1\r\nsed -n \"155,230p\" f\n'")).toBe("ssh host ' echo 1 sed -n \"155,230p\" f '");
  });
});
