import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { buildPerfStreamPlan, handlePerfPrompt } from './fakePerfPrompts';

const encoder = new TextEncoder();

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllEnvs();
});

describe('deterministic perf workloads', () => {
  it.each([
    ['stream-append:single', 200, 15, 51200, 'c62aed929dda7c1d97f8889f28247552c23006a549031cd77672a2bfcf16845f'],
    ['stream-append:multi', 200, 15, 51200, 'c62aed929dda7c1d97f8889f28247552c23006a549031cd77672a2bfcf16845f'],
    ['stream-append:rewrite', 100, 15, 25600, 'b3f3b20fb20b39fc98d71fdc8616f7d04fbd86d72647fa62e54b5142d8abc476'],
    ['stream-append:unicode', 200, 15, 63520, '248b79da6ed5c2f56ba91da9f3f94a867f4791e674fd2cb90a87a0c0946100b2'],
    ['stream-interact:markdown', 160, 25, 17565, '7dee45f40d7603f5f3aa71a929ab5fc49948379cb86bcc457d7dca1ce00e44cc'],
  ] as const)('%s pins default count, cadence, UTF-8 bytes and digest', (command, chunks, intervalMs, bytes, sha256) => {
    const plan = buildPerfStreamPlan(`perf:${command}`);
    expect(plan).toMatchObject({ chunks, intervalMs, seed: 1, totalUtf8Bytes: bytes, finalSha256: sha256 });
    expect(plan.steps).toHaveLength(chunks);
    expect(encoder.encode(plan.finalText)).toHaveLength(bytes);
    expect(plan.steps.map(step => step.text).join('')).toBe(plan.finalText);
    const marker = command.endsWith('markdown') ? '[[PERF_MD_END:1]]' : `[[PERF_END:1:${chunks}]]`;
    expect(plan.marker).toBe(marker);
    expect(plan.finalText.endsWith(marker)).toBe(true);
    expect(plan.finalText.split(marker)).toHaveLength(2);
    let cumulative = 0;
    for (const [seq, step] of plan.steps.entries()) {
      const utf8Bytes = encoder.encode(step.text).length;
      cumulative += utf8Bytes;
      expect(step).toMatchObject({ seq, scheduledMs: seq * intervalMs, utf8Bytes, totalUtf8Bytes: cumulative });
      expect(step.updates.at(-1)).toEqual({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: step.text } });
      if (command.startsWith('stream-append:') && !command.endsWith('unicode')) expect(utf8Bytes).toBe(256);
    }
  });

  it('keeps the same payload across single vs multi, with real thought boundaries for every new text block', () => {
    const query = '?chunks=11&chunkBytes=48&seed=9&intervalMs=2';
    const single = buildPerfStreamPlan(`perf:stream-append${query}`);
    const multi = buildPerfStreamPlan(`perf:stream-append:multi${query}&blocks=3`);
    expect(single.textBlocks).toEqual([single.finalText]);
    expect(multi.textBlocks.map(block => block.length)).toEqual([4 * 48, 4 * 48, 3 * 48]);
    expect(multi.finalText).toBe(single.finalText);
    expect(multi.finalText.slice(0, -multi.marker.length)).toMatch(/^[A-Za-z0-9]+$/);
    expect(multi.steps.filter(step => step.updates.some(update => update.sessionUpdate === 'agent_thought_chunk')).map(step => step.seq)).toEqual([4, 8]);
    expect(buildPerfStreamPlan('perf:stream-append:multi').textBlocks).toHaveLength(20);
    expect(buildPerfStreamPlan(`perf:stream-append:single${query}`)).toEqual(single);
    expect(buildPerfStreamPlan(`perf:stream-append${query.replace('seed=9', 'seed=10')}`).finalSha256).not.toBe(single.finalSha256);
  });

  it('truncates and replaces one existing tool block while the same text block keeps appending', () => {
    const plan = buildPerfStreamPlan('perf:stream-append:rewrite?chunks=7');
    const { seq, toolCallId, before, after } = plan.rewrite!;
    expect(seq).toBe(3);
    expect(plan.steps[0]?.updates[0]).toMatchObject({ sessionUpdate: 'tool_call', toolCallId, status: 'in_progress',
      content: [{ type: 'content', content: { type: 'text', text: before } }] });
    expect(plan.steps[seq]?.updates[0]).toEqual({ sessionUpdate: 'tool_call_update', toolCallId,
      content: [{ type: 'content', content: { type: 'text', text: after } }] });
    expect(after.length).toBeLessThan(before.length);
    expect(before.startsWith(after)).toBe(false);
    expect(plan.steps.at(-1)?.updates[0]).toEqual({ sessionUpdate: 'tool_call_update', toolCallId, status: 'completed' });
    expect(plan.textBlocks).toEqual([plan.finalText]);
  });

  it('keeps complete Unicode scalars and complex emoji in the emitted chunks', () => {
    const plan = buildPerfStreamPlan('perf:stream-append:unicode?chunks=3&seed=0');
    for (const { text } of plan.steps) {
      expect(new TextDecoder('utf-8', { fatal: true }).decode(encoder.encode(text))).toBe(text);
      for (const glyph of ['。', '「', '👨‍👩‍👧‍👦', '👍🏿', '👩🏽‍💻', '🇨🇳', '🇨🇦']) expect(text).toContain(glyph);
      expect(text).toMatch(/\p{Script=Han}/u);
    }
  });

  it('streams open Markdown constructs and finishes with predictable links and balanced fences', () => {
    const plan = buildPerfStreamPlan('perf:stream-interact');
    expect(plan.linkCount).toBe(20);
    expect(plan.linkHrefs).toEqual(Array.from({ length: 20 }, (_, i) => `https://example.com/perf/doc-${i}`));
    expect([...plan.finalText.matchAll(/\[参考链接\]\(([^)]+)\)/g)].map(match => match[1])).toEqual(plan.linkHrefs);
    expect(plan.steps[0]?.text).toMatch(/。\*\*逐段记录$/);
    expect(plan.finalText).toContain('）。**这里');
    expect(plan.finalText).toContain('`code_token_19`');
    expect(plan.finalText.match(/^```(ts|rust)$/gm)).toHaveLength(20);
    expect(plan.finalText.match(/^```$/gm)).toHaveLength(20);
    const tiny = buildPerfStreamPlan('perf:stream-interact:markdown?chunks=1&seed=42');
    expect(tiny.finalText).toMatch(/```ts\n[\s\S]*\n```\n\n\[\[PERF_MD_END:42\]\]$/);
    expect(tiny.linkCount).toBe(1);
  });

  it.each([
    'perf:stream-interact:single', 'perf:stream-append:unicode?chunkBytes=100', 'perf:stream-append?chunks=1&chunks=2',
    'perf:stream-append?chunks=1.5', 'perf:stream-append?chunkBytes=2', 'perf:stream-append:multi?chunks=2&blocks=3',
    'perf:stream-append?seed=-1', 'perf:stream-append:rewrite?chunks=2',
  ])('rejects invalid fixture commands: %s', prompt => {
    expect(() => buildPerfStreamPlan(prompt)).toThrow(/perf/i);
  });
});

describe('perf stream sending', () => {
  it('dispatches on the absolute cadence even while the first write is blocked and drains before end_turn', async () => {
    vi.stubEnv('FAKE_PERF_LOG', undefined);
    vi.useFakeTimers({ toFake: ['setTimeout', 'performance'] });
    let release!: () => void;
    const blocked = new Promise<void>(resolve => { release = resolve; });
    const sent: number[] = [];
    let settled = false;
    const start = performance.now();
    const prompt = handlePerfPrompt('perf:stream-append?chunks=4&intervalMs=10', () => {
      sent.push(performance.now() - start);
      return sent.length === 1 ? blocked : Promise.resolve();
    }).then(response => {
      settled = true;
      return response;
    });
    await vi.advanceTimersByTimeAsync(29);
    expect(sent).toEqual([0, 10, 20]);
    await vi.advanceTimersByTimeAsync(1);
    expect(sent).toEqual([0, 10, 20, 30]);
    expect(settled).toBe(false);
    release();
    await expect(prompt).resolves.toEqual({ stopReason: 'end_turn' });
  });

  it('appends NDJSON for measured chunks and a final summary, excluding structural updates', async () => {
    const dir = mkdtempSync(join(tmpdir(), 'perf-log-'));
    try {
      const log = join(dir, 'source.ndjson');
      const prior = '{"prior":true}\n';
      writeFileSync(log, prior);
      vi.stubEnv('FAKE_PERF_LOG', log);
      const prompt = 'perf:stream-append:multi?chunks=3&chunkBytes=48&blocks=2&intervalMs=0&seed=8';
      const plan = buildPerfStreamPlan(prompt);
      const send = vi.fn<Parameters<typeof handlePerfPrompt>[1]>(async () => {});
      await expect(handlePerfPrompt(prompt, send)).resolves.toEqual({ stopReason: 'end_turn' });
      expect(send.mock.calls.map(args => args[0])).toEqual(plan.steps.flatMap(step => step.updates));
      const ndjson = readFileSync(log, 'utf8');
      expect(ndjson.startsWith(prior)).toBe(true);
      const records = ndjson.slice(prior.length).trimEnd().split('\n').map(line => JSON.parse(line));
      const { scenario, variant, chunks, finalSha256, marker, totalUtf8Bytes } = plan;
      expect(records).toHaveLength(chunks + 1);
      for (const { seq, scheduledMs, utf8Bytes, totalUtf8Bytes, blockKind } of plan.steps) {
        expect(records[seq]).toEqual({ seq, scenario, variant, scheduledMs, sentMs: expect.any(Number), utf8Bytes, totalUtf8Bytes, blockKind });
        expect(records[seq].sentMs).toBeGreaterThanOrEqual(scheduledMs);
      }
      expect(records[chunks]).toEqual({ summary: true, scenario, variant, chunks, totalUtf8Bytes, finalSha256, marker, durationMs: expect.any(Number) });
      expect(records[chunks].durationMs).toBeGreaterThanOrEqual(records[chunks - 1].sentMs);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
