import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import type { HostMsg } from '@acpira/shared/protocol';
import type { AgentBlock, AgentTurn, SessionView, Turn } from '@acpira/shared/transcript';
import { applySessionPatch, mergeSessionPatches, type SessionPatch } from '@acpira/shared/sessionPatch';
import { applySession } from '@acpira/shared/reuse';
import { SessionViews } from '../packages/ui/sessionViews';
import { Shell } from './sidecarShell';

const text = (markdown: string, streaming?: true): AgentBlock => streaming ? { type: 'text', markdown, streaming } : { type: 'text', markdown };
const user = (id: string): Turn => ({ role: 'user', id, text: id });
const agent = (...md: string[]): Turn => ({ role: 'agent', blocks: md.map(m => text(m)) });

function view(rev: number, turns: Turn[]): SessionView {
  return { id: 's', agent: 'fake', title: 't', cwd: '/w', status: 'ready', running: false, rev, createdAt: 'a', updatedAt: 'b', commands: [], controls: { modes: [], options: [] }, turns };
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

// What the sidecar computes (session_patch.rs), for building patches between arbitrary views in the merge test
function diff(prev: SessionView, next: SessionView, textAppends = false): SessionPatch {
  let keep = 0;
  while (keep < prev.turns.length && keep < next.turns.length && same(prev.turns[keep], next.turns[keep])) keep++;
  const head = { ...next, turns: [] };
  const p: SessionPatch = { id: next.id, base: prev.rev!, view: head, keep, turns: next.turns.slice(keep) };
  const a = prev.turns.at(-1), b = next.turns.at(-1);
  if (keep + 1 === next.turns.length && keep + 1 === prev.turns.length && a?.role === 'agent' && b?.role === 'agent') {
    let kb = 0;
    while (kb < a.blocks.length && kb < b.blocks.length && same(a.blocks[kb], b.blocks[kb])) kb++;
    const old = a.blocks[kb], now = b.blocks[kb];
    if (textAppends && old?.type === 'text' && now?.type === 'text' && now.markdown.startsWith(old.markdown) && now.markdown.length > old.markdown.length) {
      return { ...p, turns: [{ ...b, blocks: [] }], keepBlocks: kb + 1, blocks: b.blocks.slice(kb + 1), textAppend: now.markdown.slice(old.markdown.length) };
    }
    if (kb > 0) return { ...p, turns: [{ ...b, blocks: [] }], keepBlocks: kb, blocks: b.blocks.slice(kb) };
  }
  return p;
}

describe('session patches', () => {
  it('a streamed chunk keeps every earlier turn and block by reference', () => {
    const current = view(1, [user('u1'), agent('a'), user('u2'), agent('x', 'y')]);
    const next = applySessionPatch(current, { id: 's', base: 1, view: view(2, []), keep: 3, turns: [{ role: 'agent', blocks: [] }], keepBlocks: 1, blocks: [text('yz')] })!;
    expect(next.rev).toBe(2);
    expect(next.turns.slice(0, 3).every((t, i) => t === current.turns[i])).toBe(true);
    const last = next.turns[3] as AgentTurn;
    expect(last.blocks[0]).toBe((current.turns[3] as AgentTurn).blocks[0]);
    expect(last.blocks[1]).toEqual(text('yz'));
    // applySession then finds nothing else to rebuild
    expect(applySession(current, next).turns[0]).toBe(current.turns[0]);
  });

  it('a text suffix changes only its block and survives on-screen reference reuse', () => {
    const current = view(1, [user('u1'), agent('a'), user('u2'), agent('x', 'y', '初')]);
    const base = current.turns[3] as AgentTurn;
    const meta = { type: 'text', id: 'reply', streaming: true } as const;
    base.blocks[2] = { ...meta, markdown: '初' };
    const suffix = '続き😀"\\\n\u0000';
    const expected = view(2, [...current.turns.slice(0, 3), { ...base, blocks: [...base.blocks.slice(0, 2), { ...meta, markdown: '初' + suffix }] }]);
    const p: SessionPatch = { id: 's', base: 1, view: view(2, []), keep: 3, turns: [agent()], keepBlocks: 3, textAppend: suffix, blocks: [] };
    const assertPatched = (next: ReturnType<SessionViews['patch']>) => {
      expect(next).toEqual(expected);
      if (!next || next === 'stale') throw new Error('Expected applied patch');
      expect(next.turns.slice(0, 3).every((t, i) => t === current.turns[i])).toBe(true);
      const last = next.turns[3] as AgentTurn;
      expect(last.blocks.slice(0, 2).every((b, i) => b === base.blocks[i])).toBe(true);
      expect(last.blocks[2]).not.toBe(base.blocks[2]);
    };
    assertPatched(applySessionPatch(current, p));
    const views = new SessionViews();
    views.init(current);
    assertPatched(views.patch(p));
    expect(base.blocks[2]).toEqual({ ...meta, markdown: '初' });
  });

  it.each([undefined, '続き😀'])('finishes a kept text block with suffix %s', textAppend => {
    const old = text('start', true);
    const current = { ...view(1, [user('u'), { role: 'agent', blocks: [text('keep'), old] }]), running: true };
    const p: SessionPatch = { ...diff(current, view(2, [user('u'), agent()])), keepBlocks: 2, textAppend, textStreaming: false, blocks: [] };
    const views = new SessionViews();
    views.init(current);
    const next = views.patch(p);
    expect(next).toStrictEqual(view(2, [user('u'), agent('keep', 'start' + (textAppend ?? ''))]));
    if (!next || next === 'stale') throw new Error('Expected applied patch');
    expect(next.turns[0]).toBe(current.turns[0]);
    const blocks = (next.turns[1] as AgentTurn).blocks;
    expect(blocks[0]).toBe((current.turns[1] as AgentTurn).blocks[0]);
    expect(blocks[1]).not.toHaveProperty('streaming');
    expect(old).toHaveProperty('streaming', true);
    const resumed = views.patch({ ...p, base: 2, view: { ...view(3, []), running: true }, textAppend: undefined, textStreaming: true });
    expect(resumed).toStrictEqual({ ...view(3, [user('u'), { role: 'agent', blocks: [text('keep'), text('start' + (textAppend ?? ''), true)] }]), running: true });
  });

  it('stamps an end time without growing the text and rejects invalid stamps', () => {
    const current = view(1, [user('u'), agent('keep', 'done')]);
    const p: SessionPatch = { id: 's', base: 1, view: view(2, []), keep: 1, turns: [agent()], keepBlocks: 2, blocks: [], textEndedAt: 0 };
    const views = new SessionViews();
    views.init(current);
    const next = views.patch(p);
    const before = current.turns[1] as AgentTurn;
    expect(next).toStrictEqual(view(2, [current.turns[0]!, { ...before, blocks: [before.blocks[0]!, { type: 'text', markdown: 'done', endedAt: 0 }] }]));
    if (!next || next === 'stale') throw new Error('Expected applied patch');
    expect(next.turns[0]).toBe(current.turns[0]);
    expect((next.turns[1] as AgentTurn).blocks[0]).toBe(before.blocks[0]);
    expect(before.blocks[1]).not.toHaveProperty('endedAt');
    expect(applySessionPatch(next, { ...p, base: 2, textEndedAt: 1 })).toBeUndefined();
    for (const textEndedAt of [NaN, Infinity, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
      expect(applySessionPatch(current, { ...p, textEndedAt })).toBeUndefined();
    }
  });

  it('rejects suffixes with a bad base, missing or invalid keepBlocks, or a non-text target', () => {
    const base = view(1, [user('u'), { role: 'agent', blocks: [{ type: 'thought', text: 'x' }, text('y')] }]);
    const p: SessionPatch = { ...diff(base, view(2, [user('u'), agent()])), keepBlocks: 2, textAppend: 'z', blocks: [] };
    for (const bad of [{ base: 0 }, { keepBlocks: undefined }, { keepBlocks: 0 }, { keepBlocks: 1 }, { keepBlocks: 3 }, { keepBlocks: 1.5 }]) {
      expect(applySessionPatch(base, { ...p, ...bad })).toBeUndefined();
      expect(applySessionPatch(base, { ...p, textAppend: undefined, textStreaming: false, ...bad })).toBeUndefined();
      expect(applySessionPatch(base, { ...p, textAppend: undefined, textEndedAt: 10, ...bad })).toBeUndefined();
    }
    const views = new SessionViews();
    views.init(base);
    expect(views.patch({ ...p, base: 0 })).toBeUndefined();
    const whole = view(2, [user('u'), agent('fresh')]);
    views.whole(whole);
    expect(views.patch({ ...p, base: 2, view: view(3, []), keepBlocks: 1 })).toEqual(view(3, [user('u'), agent('freshz')]));
  });

  it('a patch against a view the page does not hold does not apply', () => {
    const current = view(5, [user('u1'), agent('a')]);
    const p: SessionPatch = { id: 's', base: 4, view: view(6, []), keep: 1, turns: [agent('b')] };
    expect(applySessionPatch(current, p)).toBeUndefined();
    expect(applySessionPatch(undefined, { ...p, base: 5 })).toBeUndefined();
    expect(applySessionPatch({ ...current, id: 't' }, { ...p, base: 5 })).toBeUndefined();
    expect(applySessionPatch(current, { ...p, base: 5, keep: 3 })).toBeUndefined();
    expect(applySessionPatch(current, { ...p, base: 5, keep: 1, turns: [{ role: 'agent', blocks: [] }], keepBlocks: 4, blocks: [] })).toBeUndefined();
  });

  // Any two chained patches fold into one with the same effect: what the extension's post queue relies on while it is behind
  it('merging two chained patches equals applying them one after the other', () => {
    let seed = 7;
    const rand = (n: number) => { seed = (seed * 1103515245 + 12345) % 2 ** 31; return seed % n; };
    const mutate = (v: SessionView, rev: number): SessionView => {
      const turns = v.turns.slice();
      switch (rand(5)) {
        case 0: turns.push(rand(2) ? user(`u${rev}`) : agent(`n${rev}`)); break;
        case 1: if (turns.length) turns.pop(); break;
        case 2: {
          const last = turns.at(-1);
          if (last?.role === 'agent') turns[turns.length - 1] = { ...last, blocks: [...last.blocks.slice(0, Math.max(0, last.blocks.length - rand(2))), text(`c${rev}`)] };
          else turns.push(agent(`s${rev}`));
          break;
        }
        case 3: if (turns.length) { const i = rand(turns.length); turns[i] = agent(`r${rev}`); } break;
        default: break;
      }
      return view(rev, turns);
    };
    for (let round = 0; round < 400; round++) {
      let v0 = view(1, [user('u1'), agent('a', 'b')]);
      for (let i = rand(4); i > 0; i--) v0 = mutate(v0, 1);
      const v1 = mutate(v0, 2);
      const v2 = mutate(v1, 3);
      const a = diff(v0, v1), b = diff(v1, v2);
      expect(applySessionPatch(v0, a)?.turns).toEqual(v1.turns);
      const merged = mergeSessionPatches(a, b);
      expect(merged, `round ${round}`).toBeDefined();
      expect(applySessionPatch(v0, merged!)?.turns, `round ${round}`).toEqual(v2.turns);
      expect(applySessionPatch(v0, merged!)?.rev).toBe(3);
    }
  });

  it.each([
    { name: 'suffix + same-block suffix', start: ['x', 'a'], middle: ['x', 'ab'], end: ['x', 'abc'], suffix: 'bc', blocks: [] },
    { name: 'block + suffix', start: ['x'], middle: ['x', 'a'], end: ['x', 'ab'], suffix: undefined, blocks: [text('ab')] },
    { name: 'whole turn + suffix', start: [], middle: ['x', 'a'], end: ['x', 'ab'], suffix: undefined, blocks: undefined },
    { name: 'suffix + rewrite of target', start: ['x', 'a'], middle: ['x', 'ab'], end: ['x', 'b'], suffix: undefined, blocks: [text('b')] },
    { name: 'suffix + rewrite before target', start: ['x', 'q', 'a'], middle: ['x', 'q', 'ab'], end: ['x', 'rewrite'], suffix: undefined, blocks: [text('rewrite')] },
    { name: 'suffix + new block', start: ['x', 'a'], middle: ['x', 'ab'], end: ['x', 'ab', 'new'], suffix: 'b', blocks: [text('new')] },
    { name: 'suffix + shortened at target', start: ['x', 'a', 'drop'], middle: ['x', 'ab', 'drop'], end: ['x', 'ab'], suffix: 'b', blocks: [] },
    { name: 'suffix + append to a newly sent block', start: ['x', 'a'], middle: ['x', 'ab', 'new'], end: ['x', 'ab', 'newer'], suffix: 'b', blocks: [text('newer')] },
    { name: 'suffix + append to an earlier kept block', start: ['x', 'q', 'a'], middle: ['x', 'q', 'ab'], end: ['x', 'qr'], suffix: 'r', blocks: [] },
  ])('folds $name', ({ start, middle, end, suffix, blocks }) => {
    const [v0, v1, v2] = [start, middle, end].map((md, i) => view(i + 1, [user('u'), ...(md.length ? [agent(...md)] : [])])) as [SessionView, SessionView, SessionView];
    const a = diff(v0, v1, true), b = diff(v1, v2, true);
    const merged = mergeSessionPatches(a, b)!;
    expect(merged.textAppend).toBe(suffix);
    expect(merged.blocks).toEqual(blocks);
    expect(applySessionPatch(v0, merged)).toEqual(v2);
    expect(applySessionPatch(v0, merged)).toEqual(applySessionPatch(applySessionPatch(v0, a), b));
  });

  it('keeps an earlier suffix while materializing b against a later turn supplied by a', () => {
    const v0 = view(1, [user('u'), agent('a')]);
    const head = view(2, []);
    const a: SessionPatch = { id: 's', base: 1, view: head, keep: 1, turns: [agent(), user('v'), agent('x')], keepBlocks: 1, textAppend: 'b', blocks: [] };
    const b: SessionPatch = { ...a, base: 2, view: view(3, []), keep: 3, turns: [agent()], textAppend: 'y' };
    const merged = mergeSessionPatches(a, b)!;
    expect(merged.textAppend).toBe('b');
    expect(applySessionPatch(v0, merged)).toEqual(view(3, [user('u'), agent('ab'), user('v'), agent('xy')]));
    expect(applySessionPatch(v0, merged)).toEqual(applySessionPatch(applySessionPatch(v0, a), b));
  });

  it.each([
    { name: 'suffix then finish', a: { textAppend: '中' }, b: { textStreaming: false }, flag: false, append: '中' },
    { name: 'finish then suffix', a: { textStreaming: false }, b: { textAppend: '中' }, flag: false, append: '中' },
    { name: 'resume then finish with suffix', a: { textStreaming: true }, b: { textStreaming: false, textAppend: '中' }, flag: false, append: '中' },
    { name: 'finish with suffix then resume', a: { textStreaming: false, textAppend: '中' }, b: { textStreaming: true }, flag: true, append: '中' },
  ])('folds $name on the same text block', ({ a: first, b: second, flag, append }) => {
    const v0 = view(1, [user('u'), { role: 'agent', blocks: [text('x', first.textStreaming === true ? undefined : true)] }]);
    const a: SessionPatch = { id: 's', base: 1, view: view(2, []), keep: 1, turns: [agent()], keepBlocks: 1, blocks: [], ...first };
    const b: SessionPatch = { ...a, ...second, base: 2, view: view(3, []), textAppend: second.textAppend, textStreaming: second.textStreaming };
    const merged = mergeSessionPatches(a, b)!;
    expect(merged.textStreaming).toBe(flag);
    expect(merged.textAppend).toBe(append);
    const result = applySessionPatch(v0, merged);
    expect(result).toStrictEqual(view(3, [user('u'), { role: 'agent', blocks: [text('x' + append, flag ? true : undefined)] }]));
    expect(result).toStrictEqual(applySessionPatch(applySessionPatch(v0, a), b));
  });

  it.each([false, true])('folds an end stamp with an append on the same block (stamp first: %s)', stampFirst => {
    const v0 = view(1, [user('u'), { role: 'agent', blocks: [text('x', true)] }]);
    const stamp = { textEndedAt: 0, textStreaming: false } as const;
    const append = { textAppend: '終' };
    const common = { id: 's', keep: 1, turns: [agent()], keepBlocks: 1, blocks: [] };
    const a: SessionPatch = { ...common, base: 1, view: view(2, []), ...(stampFirst ? stamp : append) };
    const b: SessionPatch = { ...common, base: 2, view: view(3, []), ...(stampFirst ? append : stamp) };
    const merged = mergeSessionPatches(a, b)!;
    expect(merged).toMatchObject({ ...stamp, ...append });
    expect(applySessionPatch(v0, merged)).toStrictEqual(applySessionPatch(applySessionPatch(v0, a), b));
    expect(mergeSessionPatches({ ...a, ...stamp }, { ...b, textEndedAt: 10 })).toBeUndefined();
  });

  it('folds a finish on a block supplied by the first patch, while retaining a finish on an earlier block', () => {
    const v0 = view(1, [user('u'), { role: 'agent', blocks: [text('x', true)] }]);
    const a: SessionPatch = { id: 's', base: 1, view: view(2, []), keep: 1, turns: [agent()], keepBlocks: 1,
      textStreaming: false, textEndedAt: 10, blocks: [text('y', true)] };
    const b: SessionPatch = { ...a, base: 2, view: view(3, []), keepBlocks: 2, textAppend: '中', textEndedAt: 20, blocks: [] };
    const merged = mergeSessionPatches(a, b)!;
    expect(merged.textStreaming).toBe(false);
    expect(merged.textAppend).toBeUndefined();
    expect(merged.textEndedAt).toBe(10);
    expect(merged.blocks).toStrictEqual([{ ...text('y中'), endedAt: 20 }]);
    expect(applySessionPatch(v0, merged)).toStrictEqual(applySessionPatch(applySessionPatch(v0, a), b));
    const rewrite = mergeSessionPatches(a, { ...b, keepBlocks: 0, textAppend: undefined, textStreaming: undefined, textEndedAt: undefined, blocks: [text('rewrite')] })!;
    expect(rewrite.textStreaming).toBeUndefined();
    expect(rewrite.textEndedAt).toBeUndefined();
    expect(applySessionPatch(v0, rewrite)).toStrictEqual(view(3, [user('u'), agent('rewrite')]));
  });

  it('patches that do not chain are not merged', () => {
    const a: SessionPatch = { id: 's', base: 1, view: view(2, []), keep: 0, turns: [] };
    expect(mergeSessionPatches(a, { ...a, base: 5, view: view(6, []) })).toBeUndefined();
    expect(mergeSessionPatches(a, { ...a, id: 't', base: 2 })).toBeUndefined();
  });
});

// Publish controlled running and settled snapshots through the real sidecar bridge, without a timing race at turn end.
const streamView = String.raw`
import { createInterface } from 'node:readline';
const send = m => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');
let caller;
createInterface({ input: process.stdin }).on('line', line => {
  const m = JSON.parse(line);
  if (m.method === 'initialize') return send({ id: m.id, result: { protocolVersion: 1 } });
  if (m.id === 'set') return send({ id: caller, ...(m.error ? { error: m.error } : { result: m.result }) });
  if (m.method !== 'rpc/publish') return;
  caller = m.id;
  const { running, endedAt } = m.params.params;
  const block = { type: 'text', markdown: 'x'.repeat(204800), ...(running ? { streaming: true } : { endedAt }) };
  send({ id: 'set', method: 'view/set', params: { id: 'reply', running, turns: [
    { role: 'user', id: 'u', text: 'Stream reply' },
    { role: 'agent', blocks: [block], ...(running ? {} : { stop: 'end_turn', endedAt }) },
  ] } });
});
`;

// The plugin's frozen snapshot is read-only, directories included.
function makeWritable(dir: string) {
  chmodSync(dir, 0o755);
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) makeWritable(path);
    else if (entry.isFile()) chmodSync(path, 0o644);
  }
}

// The real sidecar: a page that asks for patches rebuilds exactly the view a page taking whole views is sent
describe('session patches over the sidecar', () => {
  const shells: Shell[] = [];
  const dirs: string[] = [];
  afterEach(async () => {
    for (const s of shells.splice(0)) await s.kill();
    for (const d of dirs.splice(0)) {
      const frozen = join(d, 'plugins', '.versions');
      if (existsSync(frozen)) makeWritable(frozen);
      rmSync(d, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
    }
  });

  it('sends a compact settled patch when the last text block loses streaming and gains endedAt', async () => {
    const home = mkdtempSync(join(tmpdir(), 'acpira-text-stamp-'));
    const cwd = mkdtempSync(join(tmpdir(), 'acpira-text-stamp-ws-'));
    dirs.push(home, cwd);
    const plugin = 'stream-view', id = `plugin:${plugin}:reply`;
    const dir = join(home, 'plugins', plugin);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'view.mjs'), streamView);
    writeFileSync(join(dir, 'plugin.json'), JSON.stringify({ schema: 1, id: plugin, version: '1.0.0',
      contributes: { runtime: { command: ['node', 'view.mjs'], methods: ['publish'] } } }));
    const s = new Shell(home, cwd);
    shells.push(s);
    await s.hello();
    for (const viewer of ['P', 'L']) {
      s.send({ type: 'attachView', viewId: viewer, host: 'sidebar' });
      s.view(viewer, { type: 'ready', patches: true, textAppends: viewer === 'P' ? true : undefined });
      await s.hostMsg(viewer, 'init');
    }
    s.view('P', { type: 'pluginAction', action: { op: 'enable', id: plugin } });
    await s.hostMsg('P', 'plugins', m => m.error !== undefined || m.view.plugins.some(p => p.id === plugin && p.enabled))
      .then(m => expect(m.error).toBeUndefined());
    let seq = 0;
    const publish = async (running: boolean, endedAt?: number) => {
      const callId = `call-${seq++}`;
      s.view('P', { type: 'pluginCall', id: callId, plugin, method: 'publish', params: { running, endedAt } });
      return s.hostMsg('P', 'pluginCalled', m => m.id === callId);
    };
    let started = await publish(true);
    for (let i = 0; started.error?.includes('no running process') && i < 40; i++) {
      await new Promise(r => setTimeout(r, 50));
      started = await publish(true);
    }
    expect(started.error).toBeUndefined();
    const bases = await Promise.all(['P', 'L'].map(async viewer => {
      s.view(viewer, { type: 'selectSession', id });
      return (await s.hostMsg(viewer, 'session', m => m.session.id === id && m.session.running)).session;
    }));
    const endedAt = 1_796_832_382_076;
    expect((await publish(false, endedAt)).error).toBeUndefined();
    const finalPatch = (viewer: string) => s.hostMsg(viewer, 'sessionPatch', m => m.patch.id === id && !m.patch.view.running);
    const [compact, legacy] = await Promise.all([finalPatch('P'), finalPatch('L')]);
    expect(compact.patch).toMatchObject({ base: bases[0]!.rev, keep: 1, keepBlocks: 1, blocks: [], textStreaming: false, textEndedAt: endedAt });
    expect(compact.patch).not.toHaveProperty('textAppend');
    for (const field of ['textAppend', 'textStreaming', 'textEndedAt']) expect(legacy.patch).not.toHaveProperty(field);
    const next = applySessionPatch(bases[0], compact.patch);
    expect(next).toBeDefined();
    expect(next).toStrictEqual(applySessionPatch(bases[1], legacy.patch));
    expect(next?.turns.at(-1)).toMatchObject({ stop: 'end_turn', blocks: [{ type: 'text', endedAt, markdown: 'x'.repeat(204800) }] });
    const bytes = Buffer.byteLength(JSON.stringify(compact));
    const legacyBytes = Buffer.byteLength(JSON.stringify(legacy));
    expect(bytes).toBeLessThan(2048);
    expect(legacyBytes).toBeGreaterThan(204800);
    console.info(`Sidecar stamped turn end: ${legacyBytes} -> ${bytes} bytes (sessionPatch message)`);
  }, 20_000);

  it.each([undefined, true])('streams into a long transcript and lands on the same view (textAppends: %s)', async textAppends => {
    const home = mkdtempSync(join(tmpdir(), 'acpira-patch-home-'));
    const cwd = mkdtempSync(join(tmpdir(), 'acpira-patch-ws-'));
    dirs.push(home, cwd);
    const s = new Shell(home, cwd);
    shells.push(s);
    await s.hello();
    // The page as App.tsx keeps it
    let held: SessionView | undefined;
    let resyncs = 0;
    let suffixes = 0;
    let streamingChanges = 0;
    const sizes: { type: string; bytes: number }[] = [];
    // Init and its first patch can arrive in one stdout chunk; listen before ready so neither is missed.
    s.onMessage(m => {
      if (m.type !== 'hostMessage' || m.viewId !== 'P') return;
      const msg: HostMsg = m.message;
      if (msg.type === 'init') held = msg.state.active;
      if (msg.type === 'session') { held = applySession(held, msg.session); sizes.push({ type: 'session', bytes: JSON.stringify(msg).length }); }
      if (msg.type === 'sessionPatch') {
        if (msg.patch.textAppend !== undefined) suffixes++;
        if (msg.patch.textStreaming !== undefined) streamingChanges++;
        sizes.push({ type: 'sessionPatch', bytes: JSON.stringify(msg).length });
        const next = applySessionPatch(held, msg.patch);
        if (next) held = applySession(held, next);
        else { resyncs++; s.view('P', { type: 'resync' }); }
      }
    });
    s.send({ type: 'attachView', viewId: 'P', host: 'sidebar' });
    s.view('P', { type: 'ready', patches: true, textAppends });
    const init = await s.hostMsg('P', 'init');
    const id = init.state.active!.id;
    const idleAt = (turns: number) => () => !!held && held.id === id && !held.running && held.turns.length === turns;
    const until = async (ok: () => boolean) => { for (let i = 0; i < 300 && !ok(); i++) await new Promise(r => setTimeout(r, 50)); expect(ok()).toBe(true); };

    const prompt = textAppends ? 'perf:stream-append:single?chunks=100&chunkBytes=2048&intervalMs=28' : `say:${'x'.repeat(200_000)}`;
    s.view('P', { type: 'send', sessionId: id, text: prompt });
    await until(idleAt(2));
    if (textAppends) {
      const done = await s.hostMsg('P', 'sessionPatch', m => {
        const changed = m.patch.turns[0];
        return !m.patch.view.running && changed?.role === 'agent' && changed.stop === 'end_turn';
      });
      expect(done.patch).toMatchObject({ keepBlocks: 1, blocks: [], textStreaming: 'sealed' });
      expect(done.patch).not.toHaveProperty('textEndedAt');
      const bytes = Buffer.byteLength(JSON.stringify(done));
      expect(bytes).toBeLessThan(20_000);
      console.info(`Sidecar native turn end: ${bytes} bytes (sessionPatch message)`);
    }
    const before = sizes.length;
    s.view('P', { type: 'send', sessionId: id, text: `say:${Array.from({ length: 40 }, (_, i) => `c${i} `).join('||')}` });
    await until(idleAt(4));
    s.view('P', { type: 'send', sessionId: id, text: 'slow' });
    await until(() => held?.turns.length === 6 && ((held.turns.at(-1) as AgentTurn | undefined)?.blocks.some(b => b.type === 'text' && b.markdown.includes('5 ')) ?? false));
    s.view('P', { type: 'stop', sessionId: id });
    await until(idleAt(6));

    const later = sizes.slice(before);
    // how many pushes the 30 ms batch leaves depends on timing; every one of them is a patch
    expect(later.length).toBeGreaterThan(0);
    expect(later.every(x => x.type === 'sessionPatch')).toBe(true);
    // the long history is never sent again while the new turns stream
    expect(Math.max(...later.map(x => x.bytes))).toBeLessThan(50_000);
    expect(resyncs).toBe(0);
    expect(suffixes > 0).toBe(textAppends === true);
    if (!textAppends) expect(streamingChanges).toBe(0);

    // A page taking whole views on the same session, and a resync, both land where the patches did
    s.send({ type: 'attachView', viewId: 'W', host: 'editor', initial: id });
    s.view('W', { type: 'ready', textAppends: true });
    const whole = (await s.hostMsg('W', 'init')).state.active!;
    expect(s.hostMsgs('W').some(m => m.type === 'sessionPatch')).toBe(false);
    expect({ ...held!, rev: 0 }).toEqual({ ...whole, rev: 0 });
    s.view('P', { type: 'resync' });
    const full = await s.hostMsg('P', 'session', m => m.session.id === id && m.session.rev! >= held!.rev!);
    expect(full.session.turns).toEqual(held!.turns);
  });
});
