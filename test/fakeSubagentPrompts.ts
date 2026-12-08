import * as acp from '@agentclientprotocol/sdk';

export const cancelled = new Set<string>();
// Subagent scripts block on a child permission; a session/cancel for that child's id unblocks them
export const cancelWaiters = new Map<string, (() => void)[]>();
// subagents-late-terminal arms a per-session queue of child states reported on later prompts
export const lateTerminal = new Map<string, string[]>();

// Child updates and lifecycle announcements use the same wire as the root, addressed to their native session IDs.
export async function subagentPrompt(text: string, sid: string, send: (update: acp.SessionUpdate) => Promise<void>, client: acp.AgentContext): Promise<acp.PromptResponse> {
  const sendTo = (sessionId: string, update: Record<string, unknown>) =>
    client.notify(acp.methods.client.session.update, { sessionId, update } as unknown as acp.SessionNotification);
  const sendExt = (update: Record<string, unknown>) => sendTo(sid, update);
  const announce = (subagentSessionId: string, extra: Record<string, unknown> = {}) =>
    sendExt({ sessionUpdate: 'subagent_update', subagentSessionId, ...extra });
  const waitCancelled = (id: string) => new Promise<'cancelled'>(resolve => {
    cancelWaiters.set(id, [...(cancelWaiters.get(id) ?? []), () => resolve('cancelled')]);
  });

  if (text === 'subagents-native') {
    await announce('c1', { name: 'Map ownership', task: 'Inspect src/shared', capabilities: { cancel: true } });
    await announce('c2', { name: 'List store', task: 'Inspect src/host/store', capabilities: {} });
    await sendTo('c1', { sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'c1 thinking' } });
    await sendTo('c2', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'c2 working' } });
    await sendTo('c1', { sessionUpdate: 'tool_call', toolCallId: 'c1-t1', title: 'read_file', kind: 'read', status: 'in_progress', locations: [{ path: '/repo/a.ts' }] });
    // A child permission is its own session/request_permission — the sessionId is the child's
    const perm = client.request(acp.methods.client.session.requestPermission, {
      sessionId: 'c1',
      toolCall: { toolCallId: 'c1-t1', title: 'Read /repo/a.ts' },
      options: [{ optionId: 'allow', name: 'Allow', kind: 'allow_once' }, { optionId: 'deny', name: 'Deny', kind: 'reject_once' }],
    });
    const answer = await Promise.race([perm, waitCancelled('c1')]);
    // A host-side cancel lands two ways: session/cancel and a 'cancelled' answer to the pending card
    const permCancelled = typeof answer === 'object' && answer.outcome.outcome === 'cancelled';
    if (answer === 'cancelled' || cancelled.has('c1') || permCancelled) {
      await announce('c1', { state: 'cancelled' });
    } else {
      await sendTo('c1', { sessionUpdate: 'tool_call_update', toolCallId: 'c1-t1', status: 'completed',
        content: [{ type: 'content', content: { type: 'text', text: 'a.ts contents' } }] });
      await sendTo('c1', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'c1 done' } });
      await announce('c1', { state: 'completed' });
    }
    await sendTo('c2', { sessionUpdate: 'tool_call', toolCallId: 'c2-t1', title: 'list_dir', kind: 'search', status: 'in_progress', locations: [{ path: '/repo/src/host' }] });
    await sendTo('c2', { sessionUpdate: 'tool_call_update', toolCallId: 'c2-t1', status: 'completed' });
    await announce('c2', { state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root summary' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-nested') {
    await announce('c1', { name: 'Outer', task: 'outer task' });
    await sendTo('c1', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'outer starting' } });
    // A grandchild announces on its parent's stream, not the root's
    await sendTo('c1', { sessionUpdate: 'subagent_update', subagentSessionId: 'c1a', name: 'Inner', task: 'inner task' });
    await sendTo('c1a', { sessionUpdate: 'tool_call', toolCallId: 'c1a-t1', title: 'read_file', kind: 'read', status: 'in_progress' });
    await sendTo('c1a', { sessionUpdate: 'tool_call_update', toolCallId: 'c1a-t1', status: 'completed' });
    await sendTo('c1', { sessionUpdate: 'subagent_update', subagentSessionId: 'c1a', state: 'completed' });
    await sendTo('c1', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'outer done' } });
    await announce('c1', { state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-orphan') {
    await announce('c1', { name: 'Orphan', task: 'never reports back' });
    await sendTo('c1', { sessionUpdate: 'tool_call', toolCallId: 'c1-t1', title: 'find', kind: 'search', status: 'in_progress' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root finished without the child' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-late-terminal') {
    await announce('c1', { name: 'Slow child', task: 'finishes after the turn' });
    await sendTo('c1', { sessionUpdate: 'tool_call', toolCallId: 'c1-t1', title: 'find', kind: 'search', status: 'in_progress' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root finished without the child' } });
    // The child's terminal update lands on the next prompt's stream; 'running' after it must be ignored
    lateTerminal.set(sid, ['completed', 'running']);
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-lost') {
    await announce('c1', { name: 'Lost child', task: 'the agent reports the disconnect' });
    await announce('c1', { state: 'disconnected' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-early') {
    await sendTo('c9', { sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'early thought' } });
    await sendTo('c9', { sessionUpdate: 'tool_call', toolCallId: 'c9-t1', title: 'read_file', kind: 'read', status: 'in_progress' });
    await announce('c9', { name: 'Late announcer', task: 'announced late' });
    await sendTo('c9', { sessionUpdate: 'tool_call_update', toolCallId: 'c9-t1', status: 'completed' });
    await announce('c9', { state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-early-flood') {
    for (let i = 0; i < 70; i++) await sendTo('c8', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `m${i} ` } });
    await announce('c8', { name: 'Flooded' });
    await announce('c8', { state: 'completed' });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-claude' || text === 'subagents-claude-async') {
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Explore shared', task: 'map src/shared', capabilities: {} });
    // The async_launched receipt lands on the root stream with no prior tool_call
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'call_k1', status: 'in_progress',
      _meta: { claudeCode: { toolName: 'Agent', toolResponse: { isAsync: true, status: 'async_launched', agentId: 'k1', description: 'Explore shared', resolvedModel: 'x' } } } });
    await sendTo('k1', { sessionUpdate: 'tool_call', toolCallId: 'k1-t1', title: 'Glob', kind: 'search', status: 'in_progress' });
    await sendTo('k1', { sessionUpdate: 'tool_call_update', toolCallId: 'k1-t1', status: 'completed' });
    await sendTo('k1', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'k1 findings' } });
    if (text === 'subagents-claude') await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-claude-outlive') {
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Judge', task: 'grade it', capabilities: {} });
    await sendTo('k1', { sessionUpdate: 'tool_call', toolCallId: 'k1-t1', title: 'Glob', kind: 'search', status: 'in_progress' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    // The prompt returns first (the next prompt's hand-off, a launch in an autonomous cycle); the child streams on
    // and the adapter reports its end
    setTimeout(() => {
      void (async () => {
        await sendTo('k1', { sessionUpdate: 'tool_call_update', toolCallId: 'k1-t1', status: 'completed' });
        await sendTo('k1', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'k1 verdict' } });
        await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
      })();
    }, 80);
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-claude-resume' || text === 'subagents-claude-resume-wire') {
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Build LAB', task: 'build it', capabilities: {} });
    await sendTo('k1', { sessionUpdate: 'tool_call', toolCallId: 'k1-t1', title: 'Glob', kind: 'search', status: 'completed',
      _meta: { claudeCode: { parentToolUseId: 'call_k1' } } });
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
    // The call streams in with an empty input; the update carries `to`
    await send({ sessionUpdate: 'tool_call', toolCallId: 'sm-1', title: 'SendMessage', kind: 'other', status: 'pending', rawInput: {},
      _meta: { claudeCode: { toolName: 'SendMessage' } } });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'sm-1', status: 'completed', rawInput: { to: 'k1', message: 'do more' },
      _meta: { claudeCode: { toolName: 'SendMessage' } } });
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1:generation:2', name: 'Build LAB', task: 'build it', prompt: 'do more', capabilities: {} });
    if (text === 'subagents-claude-resume-wire') {
      await sendTo('k1:generation:2', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'wire reply' } });
    }
    await new Promise(r => setTimeout(r, 1500));
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1:generation:2', state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  // claude-agent-acp 0.84.0 to an AIR client: the SendMessage call first names the tool with no input, then the
  // input and the result come without the tool name (its ChangedMetaFilter strips unchanged meta keys).
  // =air announces the resumed run in between; =unannounced is a session resumed in a new adapter process, which
  // drops the run of a child it did not launch and announces nothing of it; =reannounced is that process announcing the
  // run after its result under the child's plain id, which the finished first run already holds
  if (text === 'subagents-claude-resume-air' || text === 'subagents-claude-resume-unannounced' || text === 'subagents-claude-resume-reannounced') {
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Build LAB', task: 'build it', capabilities: {} });
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
    await send({ sessionUpdate: 'tool_call', toolCallId: 'sm-1', title: 'SendMessage', kind: 'other', status: 'pending',
      _meta: { claudeCode: { toolName: 'SendMessage' } } });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'sm-1', rawInput: { to: 'k1', summary: 'Round 2', message: 'do more' } });
    if (text === 'subagents-claude-resume-air') {
      await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1:generation:2', name: 'Build LAB', task: 'build it', prompt: 'do more', capabilities: {} });
    }
    const result = JSON.stringify({ success: true, message: 'Resuming agent k1', resumedAgentId: 'k1' });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'sm-1', status: 'completed',
      content: [{ type: 'content', content: { type: 'text', text: result } }] });
    if (text === 'subagents-claude-resume-air') {
      await new Promise(r => setTimeout(r, 1500));
      await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1:generation:2', state: 'completed' });
    }
    if (text === 'subagents-claude-resume-reannounced') {
      await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Build LAB', task: 'do more', capabilities: {} });
      await new Promise(r => setTimeout(r, 1500));
      await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
    }
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-claude-nolink') {
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Explore shared', task: 'map src/shared', capabilities: {} });
    // The child's own stream names the parent's Task call even though no toolResponse receipt ever arrives
    await sendTo('k1', { sessionUpdate: 'tool_call', toolCallId: 'k1-t1', title: 'Glob', kind: 'search', status: 'in_progress',
      _meta: { claudeCode: { parentToolUseId: 'call_k1' } } });
    await sendTo('k1', { sessionUpdate: 'tool_call_update', toolCallId: 'k1-t1', status: 'completed' });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'call_k1', status: 'in_progress' });
    await sendTo('k1', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'k1 findings' } });
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-claude-hidden') {
    // claude-agent-acp 0.93.0 keeps native Agent calls off the parent stream: a parallel launch is two bare announces
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'delegating' } });
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Explore shared', task: 'map src/shared', capabilities: {} });
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k2', name: 'Explore host', task: 'map src/host', capabilities: {} });
    await sendTo('k1', { sessionUpdate: 'tool_call', toolCallId: 'k1-t1', title: 'Glob', kind: 'search', status: 'completed',
      _meta: { claudeCode: { parentToolUseId: 'call_k1' } } });
    await send({ sessionUpdate: 'tool_call', toolCallId: 'root-t1', title: 'ls', kind: 'execute', status: 'completed' });
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k2', state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-devin') {
    await sendTo(sid, { sessionUpdate: 'tool_call', toolCallId: 'run_subagent:0#a1', title: 'Ran explore subagent Count files in src/shared', kind: 'other', status: 'in_progress',
      rawInput: { title: 'Count files in src/shared', task: 'Count the files under src/shared', profile: 'subagent_explore', is_background: true },
      _meta: { 'cognition.ai/inferenceToolName': 'run_subagent' } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'd1', status: 'in_progress',
      _meta: { 'cognition.ai/subagent_started': { agentId: 'd1', title: 'Count files in src/shared', task: 'Count the files under src/shared', profile: 'Explore', depth: 1, isBackground: true, model: 'SWE-2 High' } } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'run_subagent:0#a1', status: 'completed',
      content: [{ type: 'content', content: { type: 'text', text: 'Background subagent started.' } }],
      _meta: { 'cognition.ai/inferenceToolName': 'run_subagent' } });
    await sendTo(sid, { sessionUpdate: 'tool_call', toolCallId: 'read_subagent:0#b1', title: 'Checked on subagent Count files in src/shared', kind: 'other', status: 'in_progress',
      rawInput: { agent_id: 'd1', block: true, timeout: 120 }, _meta: { 'cognition.ai/inferenceToolName': 'read_subagent' } });
    await sendTo(sid, { sessionUpdate: 'tool_call', toolCallId: 'find:0#c1', title: 'Find files matching `*`', kind: 'search', status: 'in_progress',
      locations: [{ path: '/repo/src/shared' }], rawInput: { query: '*', path: '/repo/src/shared' },
      _meta: { 'cognition.ai/inferenceToolName': 'find_file_by_name', 'cognition.ai/subagent_context': { parentAgentId: 'd1' } } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'find:0#c1', status: 'completed',
      content: [{ type: 'content', content: { type: 'text', text: 'a.ts\nb.ts' } }],
      _meta: { 'cognition.ai/subagent_context': { parentAgentId: 'd1' } } });
    // A child's usage belongs to the child, never the root's context ring
    await sendTo(sid, { sessionUpdate: 'usage_update', used: 4200, size: 100_000,
      _meta: { 'cognition.ai/subagent_context': { parentAgentId: 'd1' } } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'read_subagent:0#b1', status: 'completed',
      content: [{ type: 'content', content: { type: 'text', text: 'subagent finished' } }],
      _meta: { 'cognition.ai/inferenceToolName': 'read_subagent' } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'd1', status: 'completed',
      _meta: { 'cognition.ai/subagent_completed': { agentId: 'd1', success: true, summary: '2 files in src/shared', depth: 1 } } });
    await sendTo(sid, { sessionUpdate: 'usage_update', used: 5000, size: 100_000 });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'src/shared has 2 files' } });
    return { stopReason: 'end_turn' };
  }

  // Devin Fusion: of the sidekick only its tool calls arrive, on the root stream under `sk::` ids, while the lead
  // thinks, speaks and calls its own tools in between
  if (text === 'subagents-fusion') {
    await send({ sessionUpdate: 'tool_call', toolCallId: 'toolu_lead_1', title: 'Read PLAN.md', kind: 'read', status: 'completed' });
    await send({ sessionUpdate: 'tool_call', toolCallId: 'sk::exec:0', title: 'ls src', kind: 'execute', status: 'in_progress' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Working alongside. ' } });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'sk::exec:0', status: 'completed' });
    await send({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'It lists the files.' } });
    await send({ sessionUpdate: 'tool_call', toolCallId: 'sk::read:1', title: 'Read a.ts', kind: 'read', status: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Reviewed the first pass.' } });
    await send({ sessionUpdate: 'tool_call', toolCallId: 'sk::exec:2', title: 'pnpm test', kind: 'execute', status: 'completed' });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-receipt') {
    await send({ sessionUpdate: 'tool_call', toolCallId: '0:tool_01', title: 'Agent', kind: 'other', status: 'pending' });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: '0:tool_01', title: 'Launching explore agent: List src files', status: 'in_progress',
      rawInput: { prompt: 'Read-only task: list every file under src/shared.', description: 'List src files', subagent_type: 'explore' } });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: '0:tool_01', status: 'completed',
      content: [{ type: 'content', content: { type: 'text', text: 'agent_id: agent-0\nactual_subagent_type: explore\nstatus: completed\n\nfound 20 files' } }],
      rawOutput: 'agent_id: agent-0\nactual_subagent_type: explore\nstatus: completed\n\nfound 20 files' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'the explore agent found 20 files' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-native-collision') {
    await announce('c1', { name: 'Child', task: 'child task' });
    await sendTo('c1', { sessionUpdate: 'tool_call', toolCallId: 'shared-id', title: 'child read', kind: 'read', status: 'in_progress' });
    // Each side's call carries its own diff, so a diff-source lookup can tell whose call it found
    await sendTo('c1', { sessionUpdate: 'tool_call_update', toolCallId: 'shared-id', status: 'completed',
      content: [{ type: 'diff', path: '/repo/child.ts', oldText: 'child old\n', newText: 'child new\n' }] });
    // ACP only requires tool ids unique within a session — the root's own call can reuse the same id
    await send({ sessionUpdate: 'tool_call', toolCallId: 'shared-id', title: 'root write', kind: 'edit', status: 'in_progress' });
    await send({ sessionUpdate: 'tool_call_update', toolCallId: 'shared-id', status: 'completed',
      content: [{ type: 'diff', path: '/repo/root.ts', oldText: 'root old\n', newText: 'root new\n' }] });
    await announce('c1', { state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-devin-deep') {
    await sendTo(sid, { sessionUpdate: 'tool_call', toolCallId: 'run_subagent:0#a1', title: 'Ran explore subagent Outer', kind: 'other', status: 'in_progress',
      rawInput: { title: 'Outer', task: 'outer task', profile: 'subagent_explore', is_background: true },
      _meta: { 'cognition.ai/inferenceToolName': 'run_subagent' } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'd1', status: 'in_progress',
      _meta: { 'cognition.ai/subagent_started': { agentId: 'd1', title: 'Outer', task: 'outer task', profile: 'Explore', depth: 1, isBackground: true } } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'run_subagent:0#a1', status: 'completed',
      content: [{ type: 'content', content: { type: 'text', text: 'Background subagent started.' } }],
      _meta: { 'cognition.ai/inferenceToolName': 'run_subagent' } });
    // d2's own content races ahead of its announcement
    await sendTo(sid, { sessionUpdate: 'tool_call', toolCallId: 'deep:1', title: 'deep read', kind: 'read', status: 'in_progress',
      _meta: { 'cognition.ai/subagent_context': { parentAgentId: 'd2' } } });
    // d1 spawning d2: the announcement itself carries the parent link — it is lifecycle, not d1 content
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'd2', status: 'in_progress',
      _meta: { 'cognition.ai/subagent_started': { agentId: 'd2', title: 'Inner', task: 'inner task', depth: 2 },
        'cognition.ai/subagent_context': { parentAgentId: 'd1' } } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'deep:1', status: 'completed',
      _meta: { 'cognition.ai/subagent_context': { parentAgentId: 'd2' } } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'd2', status: 'completed',
      _meta: { 'cognition.ai/subagent_completed': { agentId: 'd2', success: true, summary: 'inner done' },
        'cognition.ai/subagent_context': { parentAgentId: 'd1' } } });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'd1', status: 'completed',
      _meta: { 'cognition.ai/subagent_completed': { agentId: 'd1', success: true, summary: 'outer done' } } });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-late-drop') {
    await announce('c1', { name: 'Fast', task: 'done quickly' });
    await sendTo('c1', { sessionUpdate: 'tool_call', toolCallId: 'c1-t1', title: 'read', kind: 'read', status: 'completed' });
    await announce('c1', { state: 'completed' });
    // The adapter kept flushing the child's stream after its terminal word — all content is dropped
    await sendTo('c1', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'late text' } });
    await sendTo('c1', { sessionUpdate: 'tool_call', toolCallId: 'c1-late', title: 'late tool', kind: 'read', status: 'in_progress' });
    await sendTo('c1', { sessionUpdate: 'usage_update', used: 42, size: 100 });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-claude-rootfirst') {
    // The launch receipt lands before the spawn announcement: the link resolves through pendingLaunches
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'call_k1', status: 'in_progress',
      _meta: { claudeCode: { toolName: 'Agent', toolResponse: { isAsync: true, status: 'async_launched', agentId: 'k1', description: 'Explore shared', resolvedModel: 'x' } } } });
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Explore shared', task: 'map src/shared', capabilities: {} });
    await sendTo('k1', { sessionUpdate: 'tool_call', toolCallId: 'k1-t1', title: 'Glob', kind: 'search', status: 'completed' });
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-claude-upgrade') {
    // Claude's legacy marker makes a nested node on the root call first…
    await sendTo(sid, { sessionUpdate: 'tool_call', toolCallId: 'call_x', title: 'Agent', kind: 'other', status: 'in_progress',
      rawInput: { prompt: 'map src/shared', description: 'Explore shared' },
      _meta: { claudeCode: { subagent: true } } });
    // …then the same delegation also arrives as a native session — the nested node upgrades in place
    await sendExt({ sessionUpdate: 'subagent_spawned', subagentSessionId: 'k1', name: 'Explore shared', task: 'map src/shared', capabilities: {} });
    await sendTo('k1', { sessionUpdate: 'tool_call', toolCallId: 'k1-t1', title: 'Glob', kind: 'search', status: 'completed' });
    await sendTo(sid, { sessionUpdate: 'tool_call_update', toolCallId: 'call_x', status: 'in_progress',
      _meta: { claudeCode: { toolName: 'Agent', toolResponse: { isAsync: true, status: 'async_launched', agentId: 'k1', resolvedModel: 'x' } } } });
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'k1', state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-self') {
    // An announcement naming the announcing session itself must be rejected, not adopted
    await sendExt({ sessionUpdate: 'subagent_update', subagentSessionId: sid, name: 'Self', task: 'impersonate' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-native-termperm') {
    await announce('c1', { name: 'C1', task: 'asks then ends', capabilities: { cancel: true } });
    await sendTo('c1', { sessionUpdate: 'tool_call', toolCallId: 'c1-t1', title: 'read', kind: 'read', status: 'in_progress' });
    const perm = client.request(acp.methods.client.session.requestPermission, {
      sessionId: 'c1',
      toolCall: { toolCallId: 'c1-t1', title: 'Read /repo/a.ts' },
      options: [{ optionId: 'allow', name: 'Allow', kind: 'allow_once' }, { optionId: 'deny', name: 'Deny', kind: 'reject_once' }],
    });
    // The child ends while its card is still up: the host answers the card cancelled (RFD)
    await sendExt({ sessionUpdate: 'subagent_state_update', subagentSessionId: 'c1', state: 'completed' });
    const r = await perm;
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `perm ${r.outcome.outcome}` } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-native-cascade') {
    await announce('c1', { name: 'Outer', task: 'outer task', capabilities: { cancel: true } });
    await sendTo('c1', { sessionUpdate: 'subagent_update', subagentSessionId: 'c1a', name: 'Inner', task: 'inner task' });
    await sendTo('c1a', { sessionUpdate: 'tool_call', toolCallId: 'c1a-t1', title: 'read', kind: 'read', status: 'in_progress' });
    const perm = client.request(acp.methods.client.session.requestPermission, {
      sessionId: 'c1a',
      toolCall: { toolCallId: 'c1a-t1', title: 'Read /repo/b.ts' },
      options: [{ optionId: 'allow', name: 'Allow', kind: 'allow_once' }, { optionId: 'deny', name: 'Deny', kind: 'reject_once' }],
    });
    // Cancelling the parent answers the grandchild's pending card before session/cancel lands here
    await waitCancelled('c1');
    await announce('c1', { state: 'cancelled' });
    await sendTo('c1', { sessionUpdate: 'subagent_update', subagentSessionId: 'c1a', state: 'cancelled' });
    const r = await perm;
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `inner perm ${r.outcome.outcome}` } });
    return { stopReason: 'cancelled' };
  }

  if (text === 'subagents-native-question') {
    await announce('c1', { name: 'Asker', task: 'asks the user' });
    await sendTo('c1', { sessionUpdate: 'tool_call', toolCallId: 'c1-t1', title: 'ask_user_question', kind: 'other', status: 'in_progress',
      rawInput: { questions: [{ header: 'Name', question: 'Which name?', options: [{ label: 'a' }, { label: 'b' }] }] } });
    const r = await client.request(acp.methods.client.elicitation.create, {
      sessionId: 'c1', mode: 'form', toolCallId: 'c1-t1', message: 'Which name?',
      requestedSchema: { type: 'object', required: ['q0'], properties: {
        q0: { type: 'string', title: 'Name', description: 'Which name?', oneOf: [{ const: 'a', title: 'a' }, { const: 'b', title: 'b' }] },
      } },
    });
    await sendTo('c1', { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: JSON.stringify(r) } });
    await announce('c1', { state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'root done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'subagents-generation') {
    // codex reopens a child as <thread>:generation:N after a restart — a new peer id, not a rename;
    // the old generation reports its own terminal state
    await announce('thr:generation:1', { name: 'Worker', task: 'first attempt', capabilities: {} });
    await sendTo('thr:generation:1', { sessionUpdate: 'tool_call', toolCallId: 'g1-t1', title: 'read', kind: 'read', status: 'in_progress' });
    await announce('thr:generation:1', { state: 'failed' });
    await announce('thr:generation:2', { name: 'Worker', task: 'retry after restart', capabilities: {} });
    await sendTo('thr:generation:2', { sessionUpdate: 'tool_call', toolCallId: 'g2-t1', title: 'read', kind: 'read', status: 'completed' });
    await announce('thr:generation:2', { state: 'completed' });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'done' } });
    return { stopReason: 'end_turn' };
  }

  await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `unknown subagent script ${text}` } });
  return { stopReason: 'end_turn' };
}
