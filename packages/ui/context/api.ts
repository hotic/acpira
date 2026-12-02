import type { ContextContent, ContextRaw, ContextReport } from '@acpira/shared/context';
import type { HostMsg } from '@acpira/shared/protocol';
import { requestTable } from '../requestTable';
import { vscodeApi } from '../vscodeApi';

// A session's context split (@acpira/shared/context), asked of the engine with a seq and answered with the same one
// (bridge_core.rs forwards to the agent). Only an agent that splits its own requests answers with one; for every other
// agent, and from an engine older than these messages (after the timeout), there is none

type ContextReply = Extract<HostMsg, { type: 'sessionContext' | 'sessionContextItem' | 'sessionContextRaw' }>;

const requests = requestTable<ContextReply | undefined>(10000, undefined);

// The page's message switch hands every reply here
export const settleContext = (m: ContextReply) => requests.settle(m.seq, m);

const post = (m: object) => vscodeApi().postMessage(m as never);

// Warm host replies are expendable: mounted consumers hold their own copy. The oldest read goes first.
export class RecentReplies<T> extends Map<string, T> {
  constructor(private limit: number) { super(); }
  override get(key: string): T | undefined {
    const value = super.get(key);
    if (value !== undefined) { this.delete(key); super.set(key, value); }
    return value;
  }
  override set(key: string, value: T): this {
    this.delete(key);
    super.set(key, value);
    if (this.size > this.limit) this.delete(this.keys().next().value!);
    return this;
  }
}

// Approximate retained bytes of acyclic host JSON without making another copy of a large reply.
export function replyBytes(value: unknown): number {
  if (typeof value === 'string') return 16 + 2 * value.length;
  if (!value || typeof value !== 'object') return 8;
  let bytes = 32;
  if (Array.isArray(value)) {
    for (const item of value) bytes += 8 + replyBytes(item);
  } else {
    const record = value as Record<string, unknown>;
    for (const key in record) if (Object.hasOwn(record, key)) bytes += 8 + key.length * 2 + replyBytes(record[key]);
  }
  return bytes;
}

// Summary reports for the ring, which never requests the detailed node tree.
export const lastSplit = new RecentReplies<ContextReport | null>(24);

export const contextApi = {
  async report(sessionId: string, detail = false): Promise<ContextReport | undefined> {
    const m = await requests.ask(seq => post({ type: 'sessionContext', sessionId, seq, ...(detail ? { detail } : {}) }));
    return m?.type === 'sessionContext' ? m.report : undefined;
  },
  async item(sessionId: string, rev: string, id: string): Promise<ContextContent | undefined> {
    const m = await requests.ask(seq => post({ type: 'sessionContextItem', sessionId, rev, id, seq }));
    return m?.type === 'sessionContextItem' ? m.content : undefined;
  },
  async raw(sessionId: string): Promise<{ raw?: ContextRaw; error?: string }> {
    const m = await requests.ask(seq => post({ type: 'sessionContextRaw', sessionId, seq }));
    if (m?.type !== 'sessionContextRaw') return { error: 'timeout' };
    return { ...(m.raw ? { raw: m.raw } : {}), ...(m.error ? { error: m.error } : {}) };
  },
};
