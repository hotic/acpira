import { afterEach, beforeAll, expect, it, vi } from 'vitest';
// @ts-expect-error The ArkTS probe has no TypeScript declarations.
import { buildHarmonyBundle } from '../scripts/probe/mobile-perf/harmony.mjs';

let bundle: Awaited<ReturnType<typeof buildHarmonyBundle>>;
beforeAll(async () => {
  bundle = await buildHarmonyBundle();
  return () => bundle.cleanup();
});
afterEach(() => { vi.useRealTimers(); });

it('keeps inline paths separate from explicit links and ordinary code through Markdown layout', async () => {
  const { MarkdownMod, ProseMod } = await bundle.fresh();
  const [block] = MarkdownMod.parseMarkdownCached(
    '`/workspace/app` `src/a.ts:12:4` `file:///workspace/a%20b.ts#L8` `15:52` `example.com` [`a.ts`](src/b.ts)',
  );
  const [cwd, source, encoded, time, domain, explicit] = ProseMod.spanRuns(block.inlines)
    .filter((run: { code: boolean }) => run.code);
  expect(cwd.codeFile().isKnownDirectory('/workspace/app')).toBe(true);
  expect(cwd.codeFile().isKnownDirectory('/workspace/apple')).toBe(false);
  expect(source.codeFile()).toMatchObject({ path: 'src/a.ts', line: 12 });
  expect(encoded.codeFile()).toMatchObject({ path: '/workspace/a b.ts', line: 8 });
  expect(time.codeFile()).toBeUndefined();
  expect(domain.codeFile()).toBeUndefined();
  expect(explicit.codeFile()).toBeUndefined();
  expect(explicit.url).toBe('src/b.ts');
});

it('ignores a previous preview, a late timeout reply and a reply after dismissal', async () => {
  const { AppModelMod, ProseMod, MarkdownMod } = await bundle.fresh();
  vi.useFakeTimers();
  const model = new AppModelMod.AppModel();
  const file = model.chat.file;
  const [block] = MarkdownMod.parseMarkdownCached('`src/a.ts:2`');
  const target = ProseMod.spanRuns(block.inlines)[0].codeFile();
  const post = vi.fn();
  const open = () => {
    file.open(target, 'session', post);
    return post.mock.lastCall![0].seq;
  };
  const reply = (seq: number, text: string) => model.receive({ type: 'projectFile', seq, text });
  const first = open();
  const second = open();
  expect(post).toHaveBeenLastCalledWith({ type: 'projectFile', sessionId: 'session', path: 'src/a.ts', seq: second });
  reply(first, 'stale');
  expect(file.text).toBeUndefined();
  reply(second, 'fresh');
  expect(file.text).toBe('fresh');
  const delayed = open();
  await vi.advanceTimersByTimeAsync(30_000);
  reply(delayed, 'late');
  expect(file.error).toBeTruthy();
  expect(file.text).toBeUndefined();
  const closed = open();
  file.close();
  reply(closed, 'closed');
  expect(file.text).toBeUndefined();
  expect(file.target).toBeUndefined();
});
