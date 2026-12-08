import { writeFileSync } from 'node:fs';
import * as acp from '@agentclientprotocol/sdk';

// FAKE_LATE_REPLY=<ms> → agy acp 1.5.9's background command: a "late-command" prompt leaves its `run_command` row
// in_progress and ends the turn. The command exits <ms> later and the model's reply to that is stored <ms> after it, with
// nothing sent for either: session/list moves the session's updatedAt each time, and session/load on the live process
// replays the conversation as it stands (the row closed with its receipt, then the reply). A "late-steps" prompt has the
// model write that reply in steps, the time moving at each: a thought and a call still running, then (two <ms> later,
// so a client polling sees the step between) the call closed and the words. FAKE_LATE_LIVE is agy acp 1.5.12: the same
// exit and reply also stream as they happen, with no prompt running (the replay still answers a load). "late-big" is a
// "late-command" whose turn also leaves the context over budget ("big"'s usage and /compact advertised)
export const lateMs = Number(process.env.FAKE_LATE_REPLY) || 0;
// "droid-task" is droid 1.14.0's Task: the call names its child session in `_meta.subagent_session_info` on the update
// after its announce, the turn ends at once while the Task runs on, and the child streams only after a `session/load` of
// its id, which answers first and replays the child's task after. The call then completes with the child's report and
// the parent writes one more reply with no prompt running. "droid-task-gone" refuses that load: the call still completes.
// "droid-task-background" is a Task the model sent to the background: its call answers `in_progress` with the
// "Running in background" receipt, and once the child is done droid closes it `completed` with no content
export const droidChildren = new Map<string, { task: string; loaded: () => void }>();
export const droidGone = new Set<string>();
let droidTasks = 0;
// When each session with a droid Task last streamed: its `session/list` time
export const droidTimes = new Map<string, number>();
const lateLive = !!process.env.FAKE_LATE_LIVE;
// FAKE_AGY_FAILURE=<line>: agy's failure chunk (`\n⚠ <line>\n`) ends a streamed late reply, and an antigravity
// `/compact` sends it in place of compacting (agy 1.5.13 on an expired sign-in)
export const agyFailure = process.env.FAKE_AGY_FAILURE;
export const agyFailureChunk = (): acp.SessionUpdate => ({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `\n⚠ ${agyFailure}\n` } });
// When each session's late-command turn ended
export const lateTurns = new Map<string, number>();
export const lateSteps = new Set<string>();
// Where such a session stands: its command running (0), exited (1), exited and answered (2); with steps, 2 is the reply
// begun and 3 the reply whole
export const lateStage = (sid: string): number => {
  const ms = Date.now() - (lateTurns.get(sid) ?? Date.now());
  return lateSteps.has(sid) && ms >= lateMs * 4 ? 3 : ms >= lateMs * 2 ? 2 : ms >= lateMs ? 1 : 0;
};
export const lateCommand = (done: boolean): acp.SessionUpdate => ({
  sessionUpdate: 'tool_call', toolCallId: 'late-1', title: 'sleep 1; echo late-done', kind: 'execute', status: done ? 'completed' : 'in_progress',
  rawInput: { CommandLine: 'sleep 1; echo late-done', WaitMsBeforeAsync: 500 },
  ...(done ? { content: [{ type: 'content', content: { type: 'text', text: 'Command exited with code 0.\n\nCommand output:\nlate-done\r\n' } }] } : {}),
});

// Scripts whose work outlives the prompt's reply: the turn ends while a command, a task, a child or the model goes on.
export async function backgroundPrompt(text: string, sid: string, send: (update: acp.SessionUpdate) => Promise<void>, client: acp.AgentContext,
  airCaps: string[], addUsage: (tokens: number) => number): Promise<acp.PromptResponse | undefined> {
  // The extension payloads only go to clients that advertised the capability, the same gate the real adapters run
  // through clientSupportsAirCapability
  const air = (cap: 'asyncTasks') => airCaps.includes(cap);
  const sendExt = (sessionId: string, update: Record<string, unknown>) =>
    client.notify(acp.methods.client.session.update, { sessionId, update } as unknown as acp.SessionNotification);

  if (text === 'droid-task' || text === 'droid-task-gone' || text === 'droid-task-background') {
    const background = text === 'droid-task-background';
    const child = `${sid}:droid-child:${++droidTasks}`;
    const call = `task-${droidTasks}`;
    const task = 'List the files inside i18n.';
    let loaded = () => {};
    const streamed = new Promise<void>(resolve => { loaded = resolve; });
    if (text !== 'droid-task-gone') droidChildren.set(child, { task, loaded });
    else droidGone.add(child);
    const toChild = (update: Record<string, unknown>) =>
      client.notify(acp.methods.client.session.update, { sessionId: child, update } as unknown as acp.SessionNotification);
    droidTimes.set(sid, Date.now());
    await send({ sessionUpdate: 'tool_call', toolCallId: call, title: 'Explorer: List i18n files', kind: 'other', status: 'pending',
      rawInput: { subagent_type: 'explorer', description: 'List i18n files', prompt: task } });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: call,
      _meta: { subagent_session_info: { session_id: child, message_start_index: 0 } } } as acp.SessionUpdate);
    await send(background
      ? { sessionUpdate: 'tool_call_update', toolCallId: call, status: 'in_progress', rawOutput: { text: 'Running in background' },
        content: [{ type: 'content', content: { type: 'text', text: 'Running in background' } }] } as acp.SessionUpdate
      : { sessionUpdate: 'tool_call_update', toolCallId: call, status: 'in_progress' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Handed to a subagent.' } });
    void (async () => {
      if (text !== 'droid-task-gone') {
        await streamed;
        // Long enough for a client to see the Task outlive the turn
        await new Promise(r => setTimeout(r, 600));
        await toChild({ sessionUpdate: 'tool_call', toolCallId: `${child}-1`, title: 'List i18n', kind: 'read', status: 'pending', rawInput: { directory_path: 'i18n' } });
        await toChild({ sessionUpdate: 'tool_call_update', toolCallId: `${child}-1`, status: 'completed',
          content: [{ type: 'content', content: { type: 'text', text: 'en.ts\nzh-CN.ts' } }] });
        await toChild({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Child report: 2 files' } });
      }
      await new Promise(r => setTimeout(r, 150));
      await send(background
        ? { sessionUpdate: 'tool_call_update', toolCallId: call, status: 'completed', content: [] }
        : { sessionUpdate: 'tool_call_update', toolCallId: call, status: 'completed', rawOutput: { text: 'i18n holds 2 files' },
          content: [{ type: 'content', content: { type: 'text', text: 'i18n holds 2 files' } }] } as acp.SessionUpdate);
      droidTimes.set(sid, Date.now());
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '2' } });
      droidTimes.set(sid, Date.now());
    })();
    return { stopReason: 'end_turn' };
  }

  if (lateMs && (text === 'late-command' || text === 'late-steps' || text === 'late-big')) {
    if (text === 'late-steps') lateSteps.add(sid);
    await send(lateCommand(false));
    if (text === 'late-big') {
      const usedTokens = addUsage(400_000);
      await send({ sessionUpdate: 'available_commands_update', availableCommands: [{ name: 'compact', description: 'compact it' }] });
      await send({ sessionUpdate: 'usage_update', used: usedTokens, size: 1_000_000 });
    }
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Started ' } });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'it.' } });
    lateTurns.set(sid, Date.now());
    // FAKE_LATE_LIVE: each stage streams when it is reached, a stop or not (the client has to drop what it no longer follows)
    if (lateLive) {
      const steps = text === 'late-steps';
      setTimeout(() => void send({ ...lateCommand(true), sessionUpdate: 'tool_call_update' } as acp.SessionUpdate), lateMs);
      setTimeout(() => void (async () => {
        await send({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'The command exited.' } });
        if (steps) await send({ sessionUpdate: 'tool_call', toolCallId: 'late-2', title: 'Read out.txt', kind: 'read', status: 'in_progress' });
        else await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Late reply: late-done' } });
        if (!steps && agyFailure) await send(agyFailureChunk());
      })(), lateMs * 2);
      if (steps) {
        setTimeout(() => void (async () => {
          await send({ sessionUpdate: 'tool_call_update', toolCallId: 'late-2', status: 'completed' });
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Late reply: late-done' } });
        })(), lateMs * 4);
      }
    }
    return { stopReason: 'end_turn' };
  }
  if (text === 'async-shell') {
    // codex's backgrounded shell: the tool row is marked backgrounded, then the task announcement names it
    await send({ sessionUpdate: 'tool_call', toolCallId: 'bg-1', title: 'shell', kind: 'execute', status: 'in_progress', rawInput: { command: 'sleep 45 && echo done' } });
    if (air('asyncTasks')) {
      await send({ sessionUpdate: 'tool_call_update', toolCallId: 'bg-1',
        _meta: { jetbrains: { air: { asyncTasks: { backgrounded: true } } } } });
      await sendExt(sid, { sessionUpdate: 'async_task_spawned', asyncTaskId: 'task-1', name: 'sleep 45', taskType: 'shell', showInTranscript: false, canStop: true, toolCallId: 'bg-1' });
      // The task keeps reporting after the prompt returned and ends on its own a tick later
      setTimeout(() => {
        void sendExt(sid, { sessionUpdate: 'async_task_progress', asyncTaskId: 'task-1', summary: 'still sleeping', outputFilePath: '/tmp/fake-task.log' });
        void sendExt(sid, { sessionUpdate: 'async_task_state_update', asyncTaskId: 'task-1', state: 'completed', summary: 'done', outputFilePath: '/tmp/fake-task.log' });
      }, 80);
    }
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'started in background' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'task-stopped') {
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'waiting in background' } });
    const name = 'grep -E "^[08:(0[0-9]|1[0-9])" log';
    setTimeout(() => {
      void send((process.env.FAKE_NOTICES
        ? { sessionUpdate: 'notice', severity: 'info', title: 'Task stopped by user', description: `${name}.` }
        : { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `**Task stopped by user:** ${name}.` } }) as never);
    }, 80);
    return { stopReason: 'end_turn' };
  }

  if (text === 'autonomous' || text === 'autonomous-hang') {
    // claude-agent-acp 0.84.0's autonomous cycle: the turn ends while a background Bash runs, its task notification wakes the
    // model with no prompt on the wire, and the followup streams as plain updates until its result's usage_update, stamped
    // `_claude/origin`. =autonomous-hang never sends that result (the cycle only ends by a stop). FAKE_AUTONOMOUS_WRITE=<path>:
    // the cycle writes "bad\n" there through an edit row; FAKE_AUTONOMOUS_TWICE: a second background task's cycle follows
    // the first one's result; FAKE_AUTONOMOUS_DELAY: ms between the turn's end and the cycle (default 80);
    // FAKE_AUTONOMOUS_NO_ORIGIN: the result carries only its cost, as a scheduled wakeup's cycle's did.
    // FAKE_AUTONOMOUS_TOOLS=<n> (the phone's scroll checks): the turn runs n tool rows first, then cycles of n / 2 rows
    // and a screen of prose follow every FAKE_AUTONOMOUS_GAP ms (default 3000), FAKE_AUTONOMOUS_CYCLES times (default 20)
    const tools = Number(process.env.FAKE_AUTONOMOUS_TOOLS ?? 0);
    const row = async (id: string) => {
      await send({ sessionUpdate: 'tool_call', toolCallId: id, title: `Read ${id}.ts`, kind: 'read', status: 'completed', locations: [{ path: `/tmp/${id}.ts` }] });
      await new Promise(r => setTimeout(r, 60));
    };
    if (tools) {
      for (let i = 0; i < tools; i++) await row(`t${i}`);
      void (async () => {
        for (let c = 0; c < Number(process.env.FAKE_AUTONOMOUS_CYCLES ?? 20); c++) {
          await new Promise(r => setTimeout(r, Number(process.env.FAKE_AUTONOMOUS_GAP ?? 3000)));
          for (let i = 0; i < tools / 2; i++) await row(`c${c}-${i}`);
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `\n\nCycle ${c + 1} done: the take was recorded and the next line is queued for the driver.`.repeat(16) } });
          await send({ sessionUpdate: 'usage_update', used: 20 + c, size: 1000, _meta: { '_claude/origin': { kind: 'task-notification' } } } as never);
        }
      })();
      await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Recording runs in the background. '.repeat(12) } });
      return { stopReason: 'end_turn' };
    }
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'waiting in background' } });
    setTimeout(() => {
      void (async () => {
        await send({ sessionUpdate: 'usage_update', used: 10, size: 1000 });
        if (process.env.FAKE_AUTONOMOUS_CHILD) {
          await send({ sessionUpdate: 'tool_call', toolCallId: 'background-child-tool', title: 'Read child.ts', kind: 'read', status: 'in_progress',
            _meta: { claudeCode: { parentToolUseId: 'background-agent-call' } } });
          return;
        }
        const written = process.env.FAKE_AUTONOMOUS_WRITE;
        if (written) {
          writeFileSync(written, 'bad\n');
          await send({ sessionUpdate: 'tool_call', toolCallId: 'autonomous-write', title: 'write', kind: 'edit', status: 'completed', locations: [{ path: written }] });
        }
        await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: ' followup' } });
        await new Promise(r => setTimeout(r, 300));
        if (process.env.FAKE_AUTONOMOUS_AFTER_STOP) {
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: ' queued tail after cancel' } });
        }
        if (text === 'autonomous-hang') return;
        if (process.env.FAKE_AUTONOMOUS_NO_ORIGIN) {
          await send({ sessionUpdate: 'usage_update', used: 20, size: 1000, cost: { amount: 0.01, currency: 'USD' } } as never);
          return;
        }
        await send({ sessionUpdate: 'usage_update', used: 20, size: 1000, _meta: { '_claude/origin': { kind: 'task-notification' } } } as never);
        if (process.env.FAKE_AUTONOMOUS_TWICE) {
          await new Promise(r => setTimeout(r, 200));
          await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: ' second' } });
          await new Promise(r => setTimeout(r, 300));
          await send({ sessionUpdate: 'usage_update', used: 30, size: 1000, _meta: { '_claude/origin': { kind: 'task-notification' } } } as never);
        }
      })();
    }, Number(process.env.FAKE_AUTONOMOUS_DELAY ?? 80));
    return { stopReason: 'end_turn' };
  }

  if (text === 'workflow' || text === 'workflow-stop') {
    // A Claude dynamic workflow (claude-agent-acp 0.83.0, Claude Code 2.1.284): the Workflow tool returns at once, the run is one
    // AIR async task, and the per-agent progress only rides the raw SDK `task_progress` frames relayed as `_claude/sdkMessage`
    // (sent whatever the client asked for; the real adapter needs `_meta.claudeCode.emitRawSDKMessages`). Every frame lists
    // every agent; a queued agent has no agentId yet. =workflow-stop ends the run with the adapter's best-effort `stopped`
    // while beta still runs
    await send({ sessionUpdate: 'tool_call', toolCallId: 'wf-1', title: 'Workflow', kind: 'other', status: 'pending', rawInput: { script: 'export const meta = {}' } });
    if (air('asyncTasks'))
      await sendExt(sid, { sessionUpdate: 'async_task_spawned', asyncTaskId: 'wf-task', name: 'smoke', taskType: 'workflow', showInTranscript: false, canStop: true, toolCallId: 'wf-1' });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'wf-1', status: 'completed',
      content: [{ type: 'content', content: { type: 'text', text: 'Workflow launched in background. Task ID: wf-task' } }] });
    const agent = (index: number, label: string, state: string, extra: Record<string, unknown> = {}) => ({
      type: 'workflow_agent', index, label, phaseIndex: 1, phaseTitle: 'Reply', model: 'claude-opus-5-5', promptPreview: `Reply ${label}`,
      ...(state === 'queued' ? { state: 'start', queuedAt: 1 } : { state, agentId: `ag-${index}`, queuedAt: 1, startedAt: 2 }), ...extra,
    });
    const frame = (agents: Record<string, unknown>[]) => client.notify('_claude/sdkMessage', { sessionId: sid, message: {
      type: 'system', subtype: 'task_progress', task_id: 'wf-task', tool_use_id: 'wf-1', summary: 'smoke',
      workflow_progress: [{ type: 'workflow_phase', index: 1, title: 'Reply' }, ...agents, { type: 'workflow_log', text: 'noise' }],
    } } as never);
    await frame([agent(1, 'alpha', 'start'), agent(2, 'beta', 'queued')]);
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'workflow launched' } });
    // The run outlives the prompt: progress, then the end of the run a tick later
    setTimeout(() => {
      void (async () => {
        await frame([agent(1, 'alpha', 'done', { resultPreview: 'alpha', toolCalls: 0 }), agent(2, 'beta', 'progress', { toolCalls: 1 })]);
        await new Promise(r => setTimeout(r, 60));
        if (text === 'workflow-stop') {
          await sendExt(sid, { sessionUpdate: 'async_task_state_update', asyncTaskId: 'wf-task', state: 'stopped' });
          return;
        }
        await frame([agent(1, 'alpha', 'done', { resultPreview: 'alpha', toolCalls: 0 }), agent(2, 'beta', 'done', { resultPreview: 'beta', toolCalls: 1 })]);
        // The adapter's best-effort `stopped` and its correction, in the same millisecond
        await sendExt(sid, { sessionUpdate: 'async_task_state_update', asyncTaskId: 'wf-task', state: 'stopped' });
        await sendExt(sid, { sessionUpdate: 'async_task_state_update', asyncTaskId: 'wf-task', state: 'completed' });
      })();
    }, 80);
    return { stopReason: 'end_turn' };
  }

  if (text === 'async-stop' || text === 'async-stop-nostop') {
    await send({ sessionUpdate: 'tool_call', toolCallId: 'bg-1', title: 'shell', kind: 'execute', status: 'in_progress', rawInput: { command: 'sleep 120' } });
    if (air('asyncTasks'))
      await sendExt(sid, { sessionUpdate: 'async_task_spawned', asyncTaskId: 'task-1', name: 'sleep 120', taskType: 'shell', showInTranscript: false, canStop: text === 'async-stop', toolCallId: 'bg-1' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'started' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'async-orphan') {
    await send({ sessionUpdate: 'tool_call', toolCallId: 'bg-1', title: 'shell', kind: 'execute', status: 'in_progress', rawInput: { command: 'make' } });
    if (air('asyncTasks')) {
      // No toolCallId at spawn: a synthesized row carries the card; the follow-up names the real row and the card migrates
      await sendExt(sid, { sessionUpdate: 'async_task_spawned', asyncTaskId: 'task-9', name: 'orphan build', taskType: 'process', showInTranscript: true, canStop: false });
      await sendExt(sid, { sessionUpdate: 'async_task_state_update', asyncTaskId: 'task-9', state: 'running', toolCallId: 'bg-1' });
    }
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'ok' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'async-child') {
    // The task rides the child's stream: it lands inside the child's transcript, never the root's
    await sendExt(sid, { sessionUpdate: 'subagent_update', subagentSessionId: 'c1', name: 'Worker', task: 'background job', capabilities: {} });
    await sendExt('c1', { sessionUpdate: 'tool_call', toolCallId: 'c1-t1', title: 'shell', kind: 'execute', status: 'in_progress', rawInput: { command: 'sleep 30' } });
    if (air('asyncTasks'))
      await sendExt('c1', { sessionUpdate: 'async_task_spawned', asyncTaskId: 'task-c1', name: 'sleep 30', taskType: 'shell', showInTranscript: false, canStop: true, toolCallId: 'c1-t1' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'delegated' } });
    // The child is still running with its task when the parent ends — the live task keeps the row and
    // the node unsettled; both finish a tick later
    setTimeout(() => {
      void sendExt('c1', { sessionUpdate: 'async_task_state_update', asyncTaskId: 'task-c1', state: 'completed' });
      void sendExt(sid, { sessionUpdate: 'subagent_state_update', subagentSessionId: 'c1', state: 'completed' });
    }, 80);
    return { stopReason: 'end_turn' };
  }
  return undefined;
}
