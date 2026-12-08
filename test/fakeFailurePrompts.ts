import * as acp from '@agentclientprotocol/sdk';

// AIR sessionFailure scripts. They run before the generic "fail" script, whose substring these prompts contain. The
// extension payloads only go to clients that advertised the capability, the same gate the real adapters run through
// clientSupportsAirCapability
export async function failurePrompt(text: string, sid: string, send: (update: acp.SessionUpdate) => Promise<void>, client: acp.AgentContext,
  airCaps: string[]): Promise<acp.PromptResponse | undefined> {
  const air = (cap: 'sessionFailure') => airCaps.includes(cap);
  const failureMeta = (failure: Record<string, unknown>) => ({ _meta: { jetbrains: { air: { version: 1, sessionFailure: failure } } } });
  const sendFailure = (failure: Record<string, unknown>) => client.notify(acp.methods.client.session.update,
    { sessionId: sid, update: { sessionUpdate: 'session_info_update', ...failureMeta(failure) } } as unknown as acp.SessionNotification);

  if (text === 'failure-retry') {
    // codex's retry dance: a warning revision lands first, the turn-ending error bumps the same id
    if (air('sessionFailure'))
      await sendFailure({ id: 'turn-1:error', revision: 1, category: 'service', severity: 'warning', title: 'stream disconnected; retrying', actions: [] });
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'partial work' } });
    return { stopReason: 'end_turn',
      ...(air('sessionFailure') ? failureMeta({ id: 'turn-1:error', revision: 2, category: 'limit', severity: 'error', title: 'Rate limit exceeded', details: 'Try again in a minute', actions: ['retry'] }) : {}) };
  }

  if (text === 'failure-dup') {
    // Same id at the same or a lower revision is a retransmit — ignored; a different id is a different
    // failure even when the text happens to match. Advisory-shaped (category unknown): retry warnings share one row
    if (air('sessionFailure')) {
      await sendFailure({ id: 'dup', revision: 2, category: 'unknown', severity: 'warning', title: 'upstream hiccup', actions: [] });
      await sendFailure({ id: 'dup', revision: 2, category: 'unknown', severity: 'warning', title: 'rewritten', actions: [] });
      await sendFailure({ id: 'dup', revision: 1, category: 'unknown', severity: 'warning', title: 'stale', actions: [] });
      await sendFailure({ id: 'dup-2', revision: 1, category: 'unknown', severity: 'warning', title: 'upstream hiccup', actions: [] });
    }
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'done' } });
    return { stopReason: 'end_turn' };
  }

  if (text === 'failure-login') {
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'working…' } });
    return { stopReason: 'end_turn',
      ...(air('sessionFailure') ? failureMeta({ id: 'auth-1', revision: 1, category: 'access', severity: 'error', title: 'Sign-in expired', actions: ['login'] }) : {}) };
  }

  if (text === 'failure-login-reject') {
    // claude-agent-acp's sign-out: the session-scoped failure rides a session_info_update, then the
    // prompt itself is rejected with a plain internalError ("Preserve legacy codes"), never -32000
    if (air('sessionFailure'))
      await sendFailure({ id: `${sid}:session-error:1`, revision: 1, category: 'access', severity: 'error', title: 'Sign in to continue using Claude.',
        details: 'Failed to authenticate: OAuth session expired and could not be refreshed', actions: ['login'] });
    throw acp.RequestError.internalError();
  }

  if (text === 'failure-idle') {
    await send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'ok' } });
    // A session-scoped failure lands after the turn settled — it synthesizes its own transcript row
    if (air('sessionFailure')) setTimeout(() => {
      void sendFailure({ id: 'sess-1', revision: 1, category: 'connection', severity: 'error', title: 'Connection lost', details: 'upstream went away', actions: ['new_session'] });
    }, 40);
    return { stopReason: 'end_turn' };
  }
  return undefined;
}
