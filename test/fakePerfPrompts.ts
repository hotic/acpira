import { createHash } from 'node:crypto';
import { createWriteStream } from 'node:fs';
import { finished } from 'node:stream/promises';
import type { PromptResponse, SessionUpdate, ToolCallContent } from '@agentclientprotocol/sdk';

export interface PerfStreamChunk {
  seq: number;
  scheduledMs: number;
  text: string;
  utf8Bytes: number;
  totalUtf8Bytes: number;
  blockKind: 'text';
  textBlock: number;
  // Structural updates, if present, precede the measured text append at this slot.
  updates: readonly SessionUpdate[];
}

export interface PerfStreamPlan {
  scenario: 'stream-append' | 'stream-interact';
  variant: 'single' | 'multi' | 'rewrite' | 'unicode' | 'markdown';
  seed: number;
  chunks: number;
  intervalMs: number;
  steps: readonly PerfStreamChunk[];
  textBlocks: readonly string[];
  finalText: string;
  totalUtf8Bytes: number;
  finalSha256: string;
  marker: string;
  linkCount: number;
  linkHrefs: readonly string[];
  rewrite?: { seq: number; toolCallId: string; before: string; after: string };
}

type PerfCommand = Pick<PerfStreamPlan, 'scenario' | 'variant' | 'seed' | 'chunks' | 'intervalMs' | 'marker'> & {
  blocks: number;
  chunkBytes: number;
};

function parsePrompt(prompt: string): PerfCommand {
  const match = /^perf:(stream-append(?::(?:single|multi|rewrite|unicode))?|stream-interact(?::markdown)?)(?:\?([^\r\n#]*))?$/.exec(prompt.trim());
  if (!match?.[1]) throw new Error(`Invalid perf prompt: ${prompt}`);
  const [scenario, namedVariant] = match[1].split(':') as [PerfCommand['scenario'], PerfCommand['variant']?];
  const variant = namedVariant ?? (scenario === 'stream-append' ? 'single' : 'markdown');
  const params = new URLSearchParams(match[2]);
  const integer = (key: string, fallback: number, min: number, max: number): number => {
    const values = params.getAll(key);
    if (values.length === 0) return fallback;
    params.delete(key);
    const raw = values[0] ?? '';
    const value = Number(raw);
    if (values.length !== 1 || !/^\d+$/.test(raw) || value < min || value > max) {
      throw new Error(`Perf parameter ${key} must occur once and be an integer in ${min}..${max}`);
    }
    return value;
  };
  const chunks = integer('chunks', variant === 'rewrite' ? 100 : variant === 'markdown' ? 160 : 200, variant === 'rewrite' ? 3 : 1, 10_000);
  const intervalMs = integer('intervalMs', variant === 'markdown' ? 25 : 15, 0, 60_000);
  const seed = integer('seed', 1, 0, 0xffff_ffff);
  const marker = variant === 'markdown' ? `[[PERF_MD_END:${seed}]]` : `[[PERF_END:${seed}:${chunks}]]`;
  const blocks = variant === 'multi' ? integer('blocks', Math.min(20, chunks), 1, chunks) : 1;
  const fixedBytes = variant !== 'unicode' && variant !== 'markdown';
  const chunkBytes = fixedBytes ? integer('chunkBytes', 256, marker.length, 65_536) : 0;
  if (params.size > 0) throw new Error(`Unsupported perf parameter: ${params.keys().next().value}`);
  if (chunks * chunkBytes > 16 * 1024 * 1024) throw new Error('Fixed-size perf payload exceeds 16 MiB');
  return { scenario, variant, seed, chunks, intervalMs, marker, blocks, chunkBytes };
}

// Mulberry32 uses only specified 32-bit operations, including for seed zero.
function random32(seed: number): () => number {
  return () => {
    seed = (seed + 0x6d2b79f5) >>> 0;
    let value = Math.imul(seed ^ (seed >>> 15), seed | 1);
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
    return (value ^ (value >>> 14)) >>> 0;
  };
}

const ALPHABET = '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz';
const PROSE = [
  '清晨的渡口还笼着薄雾。等第一班船靠岸，岸边的摊主才解开帆布，把刚从竹筐里取出的橘子按大小一层层排开。雨水沿着木棚滴下，落在石阶上的声音盖过了远处的汽笛。',
  '旧地图没有标出堤岸后面那条小路。我们沿着墙根的青苔绕过去，发现一间面向河道的阅览室。窗边的读者合上书，把写满借阅日期的纸卡夹在最后一页。',
  '修钟的师傅说，弹簧不能一下拧到底。每走一刻钟，他就停下来对照窗外广场的大钟，把两只表的差记在账本上，直到第二天早上再回来查看。',
] as const;
const EMOJI = ['👩🏽‍💻', '👨‍👩‍👧‍👦', '👍🏿', '🇨🇳', '🇨🇦', '🧑🏻‍🚀'] as const;

function prose(next: () => number): string {
  return PROSE[next() % PROSE.length]!;
}

function markdownChunks(chunks: number, marker: string, next: () => number): { payload: string[]; linkHrefs: string[] } {
  const payload: string[] = [];
  const linkHrefs: string[] = [];
  // Each section stays valid once complete, even when a small custom chunk count compresses its slots.
  for (let start = 0, i = 0; start < chunks; start += 8, i++) {
    const href = `https://example.com/perf/doc-${i}`;
    linkHrefs.push(href);
    const ts = i % 2 === 0;
    const parts = [
      `${prose(next)}**逐段记录`,
      `（第 ${i + 1} 段）。**这里仍是同一段文字，附上[参考链接`,
      `](${href})，同时保留行内标记 \`code_`,
      `token_${i}\`。${prose(next)}${prose(next)}\n\n`,
      ts ? '```ts\n' : '```rust\n',
      ts ? `const sample_${i}: number[] = [${i}, ${i + 1}, ${i + 2}];\n` : `fn sample_${i}(n: u32) -> u32 {\n`,
      ts ? `const total = sample_${i}.reduce((sum, n) => sum + n, 0);\n` : `    n.saturating_add(${i})\n}\n`,
      '```\n\n',
    ];
    const count = Math.min(parts.length, chunks - start);
    for (let j = 0; j < count; j++) {
      payload.push(parts.slice(Math.floor(j * parts.length / count), Math.floor((j + 1) * parts.length / count)).join(''));
    }
  }
  payload[chunks - 1] += marker;
  return { payload, linkHrefs };
}

const textUpdate = (text: string, sessionUpdate: 'agent_message_chunk' | 'agent_thought_chunk' = 'agent_message_chunk'): SessionUpdate =>
  ({ sessionUpdate, content: { type: 'text', text } });
const toolContent = (text: string): ToolCallContent[] => [{ type: 'content', content: { type: 'text', text } }];

// The digest and byte totals cover agent Markdown concatenated in transcript order, excluding structural ACP updates.
export function buildPerfStreamPlan(prompt: string): PerfStreamPlan {
  const { scenario, variant, seed, chunks, intervalMs, marker, blocks, chunkBytes } = parsePrompt(prompt);
  const next = random32(seed);
  const { payload, linkHrefs } = variant === 'markdown' ? markdownChunks(chunks, marker, next) : {
    payload: Array.from({ length: chunks }, (_, i) => {
      const tail = i === chunks - 1 ? marker : '';
      if (variant === 'unicode') return `${prose(next)}「${i + 1}」：${EMOJI.join('，')}！\n${tail}`;
      let text = '';
      for (let j = 0; j < chunkBytes - tail.length; j++) text += ALPHABET.charAt(next() % ALPHABET.length);
      return text + tail;
    }),
    linkHrefs: [],
  };
  const rewrite = variant === 'rewrite' ? {
    seq: Math.floor(chunks / 2), toolCallId: 'perf-rewrite', before: 'Draft snapshot awaiting additional rows', after: 'Revised',
  } : undefined;
  let totalUtf8Bytes = 0;
  const textBlocks = Array.from({ length: blocks }, () => '');
  const steps = payload.map((text, seq): PerfStreamChunk => {
    const updates: SessionUpdate[] = [];
    const textBlock = Math.floor(seq * blocks / chunks);
    // A nonempty thought seals the preceding text in normalize.rs; the next append starts a new text block.
    if (textBlock !== Math.floor((seq - 1) * blocks / chunks) && seq > 0) updates.push(textUpdate('.', 'agent_thought_chunk'));
    if (rewrite) {
      const { toolCallId, before, after } = rewrite;
      if (seq === 0) updates.push({ sessionUpdate: 'tool_call', toolCallId, kind: 'other', status: 'in_progress', title: 'Render snapshot', content: toolContent(before) });
      // normalize.rs finds the same call; merge_tool in normalize/tool_call.rs replaces its content in place.
      // Replacing a longer, non-prefix value exercises a non-append block patch while agent text keeps streaming.
      if (seq === rewrite.seq) updates.push({ sessionUpdate: 'tool_call_update', toolCallId, content: toolContent(after) });
      if (seq === chunks - 1) updates.push({ sessionUpdate: 'tool_call_update', toolCallId, status: 'completed' });
    }
    updates.push(textUpdate(text));
    textBlocks[textBlock] += text;
    const utf8Bytes = Buffer.byteLength(text, 'utf8');
    totalUtf8Bytes += utf8Bytes;
    return { seq, scheduledMs: seq * intervalMs, text, utf8Bytes, totalUtf8Bytes, blockKind: 'text', textBlock, updates };
  });
  const finalText = textBlocks.join('');
  const finalSha256 = createHash('sha256').update(finalText, 'utf8').digest('hex');
  return { scenario, variant, seed, chunks, intervalMs, steps, textBlocks, finalText, totalUtf8Bytes, finalSha256, marker,
    linkCount: linkHrefs.length, linkHrefs, ...(rewrite ? { rewrite } : {}) };
}

export async function handlePerfPrompt(prompt: string, send: (update: SessionUpdate) => Promise<void>,
  isCancelled: () => boolean = () => false): Promise<PromptResponse> {
  const { scenario, variant, steps, chunks, totalUtf8Bytes, finalSha256, marker } = buildPerfStreamPlan(prompt);
  const log = process.env.FAKE_PERF_LOG ? createWriteStream(process.env.FAKE_PERF_LOG, { flags: 'a' }) : undefined;
  const writeLog = (record: object) => log?.write(`${JSON.stringify(record)}\n`);
  let failure: { error: unknown } | undefined;
  const failed = (error: unknown) => { failure ??= { error }; };
  const logDone = log && finished(log, { cleanup: true });
  void logDone?.catch(failed);
  const writes: Promise<void>[] = [];
  const start = performance.now();
  let cancelled = false;
  try {
    for (const { seq, scheduledMs, utf8Bytes, totalUtf8Bytes, blockKind, updates } of steps) {
      let waitMs: number;
      while ((waitMs = start + scheduledMs - performance.now()) > 0) {
        await new Promise<void>(resolve => setTimeout(resolve, Math.ceil(waitMs)));
      }
      if (failure) break;
      if ((cancelled = isCancelled())) break;
      for (const [i, update] of updates.entries()) {
        // The SDK queues notifications in call order. Time the enqueue, then drain writes before answering the prompt.
        const sentMs = performance.now() - start;
        writes.push(send(update).catch(failed));
        if (i === updates.length - 1) writeLog({ seq, scenario, variant, scheduledMs, sentMs, utf8Bytes, totalUtf8Bytes, blockKind });
      }
    }
    await Promise.all(writes);
    if (failure) throw failure.error;
    if (!cancelled) writeLog({ summary: true, scenario, variant, chunks, totalUtf8Bytes, finalSha256, marker, durationMs: performance.now() - start });
  } finally {
    log?.end();
    await logDone;
  }
  return { stopReason: cancelled ? 'cancelled' : 'end_turn' };
}
