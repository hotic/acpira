import { describe, expect, it } from 'vitest';
import type { AgentBlock, DiffLine, ToolCallBlock } from '@acpira/shared/transcript';
import { DWELL_MS, chunkItems, continuingToolItem, editEntries, editReference, editSpan, foldStates, groupNames, groupProcess, itemRows, itemSettled, processParts, type FoldInput } from '../chat/processGroups';
import { displayFileName, rowImage, splitHit, toolFiles } from '../chat/toolDetails';

const read = (id: string, path: string, status: ToolCallBlock['status'] = 'completed'): ToolCallBlock => ({
  type: 'tool_call', id, kind: 'read', verb: 'Read', status, target: path.split('/').pop(), locations: [{ path }],
});
const diff = (lines: DiffLine[]) => ({ type: 'diff' as const, lines });
const edit = (id: string, path: string, lines: DiffLine[] = []): ToolCallBlock => ({
  type: 'tool_call', id, kind: 'edit', verb: 'Edit', status: 'completed', target: path.split('/').pop(), locations: [{ path }],
  content: diff(lines), diffStat: { add: lines.filter(l => l.kind === 'add').length, del: lines.filter(l => l.kind === 'del').length },
});
const search: ToolCallBlock = { type: 'tool_call', id: 's', kind: 'search', verb: 'Search', status: 'completed', target: 'x' };
const thought: AgentBlock = { type: 'thought', text: 'hm', startedAt: 5 };

describe('process groups', () => {
  it('opens edited files without a preceding read, at the first changed line', () => {
    const block = edit('e', '/repo/my file.ts', [{ kind: 'add', newLine: 42, text: 'added' }]);
    expect(editReference([block])).toEqual({ path: '/repo/my file.ts', line: 42 });
    expect(editReference([block, edit('e2', '/repo/my file.ts', [{ kind: 'del', oldLine: 12, text: 'removed' }])]))
      .toEqual({ path: '/repo/my file.ts', line: 12 });
    expect(editReference([{ ...block, locations: undefined, target: 'edit file', content: {
      type: 'diff', lines: [], source: { path: '/repo/new.ts', oldText: '', newText: 'new' },
    } }])).toEqual({ path: '/repo/new.ts' });
  });

  it('uses stored locations or legacy paths and rejects ambiguous edit destinations', () => {
    const block = edit('e', '/repo/a.ts');
    expect(editReference([{ ...block, locations: [{ path: '/repo/a.ts', line: 9 }] }])).toEqual({ path: '/repo/a.ts', line: 9 });
    expect(editReference([{ ...block, locations: undefined, target: 'src/a.ts:17' }])).toEqual({ path: 'src/a.ts', line: 17 });
    expect(editReference([{ ...block, locations: undefined, target: 'Edited 2 files' }])).toBeUndefined();
    expect(editReference([{ ...block, locations: [{ path: '/repo/a.ts' }, { path: '/repo/b.ts' }] }])).toBeUndefined();
  });

  it('folds consecutive checks of one background command, the failed exit included', () => {
    const wait = (id: string, target: string, status: ToolCallBlock['status'] = 'completed'): ToolCallBlock => ({
      type: 'tool_call', id, kind: 'execute', verb: 'Wait for background command', verbKey: 'verb.wait', status, target, targetMono: true,
    });
    const check = (id: string, target: string): ToolCallBlock => ({
      type: 'tool_call', id, kind: 'other', verb: 'Check background task', verbKey: 'verb.checkTask', status: 'completed', target, targetMono: true,
    });
    const items = groupProcess([wait('w1', 'cargo test'), wait('w2', 'cargo test'), wait('w3', 'cargo test', 'failed'), wait('w4', 'cargo clippy'), search, wait('w5', 'cargo clippy')]);
    expect(items.map(i => [i.type, i.id, i.type === 'group' ? i.blocks.length : undefined])).toEqual([
      ['group', 'w1', 3], ['block', 'w4', undefined], ['block', 's', undefined], ['block', 'w5', undefined],
    ]);
    // Antigravity `manage_task(status)` (`verb.checkTask`) folds consecutive checks of one task and never merges with `verb.wait`
    const mixed = groupProcess([check('c1', 'cargo test'), check('c2', 'cargo test'), wait('w6', 'cargo test')]);
    expect(mixed.map(i => [i.type, i.id, i.type === 'group' ? i.blocks.length : undefined])).toEqual([
      ['group', 'c1', 2], ['block', 'w6', undefined],
    ]);
  });

  it('groups consecutive reads and consecutive edits, keyed by their first call', () => {
    const items = groupProcess([read('r1', '/a.ts'), read('r2', '/b.ts'), search, read('r3', '/c.ts'), thought, edit('e1', '/a.ts'), edit('e2', '/b.ts')]);
    expect(items.map(i => [i.type, i.id, i.type === 'group' ? i.kind : undefined])).toEqual([
      ['group', 'r1', 'read'], ['block', 's', undefined], ['block', 'r3', undefined], ['block', 'thought:5', undefined], ['group', 'e1', 'edit'],
    ]);
  });

  it('lets running calls join and keeps failures and empty reads on their own', () => {
    const empty: ToolCallBlock = { type: 'tool_call', id: 'empty', kind: 'read', verb: 'Read', status: 'completed' };
    const failed = { ...read('f', '/f.ts'), status: 'failed' as const };
    const items = groupProcess([read('r1', '/a.ts'), read('r2', '/b.ts', 'in_progress'), failed, read('r3', '/c.ts'), empty, read('r4', '/d.ts')]);
    expect(items.map(i => i.id)).toEqual(['r1', 'f', 'r3', 'empty', 'r4']);
    expect(items[0]).toMatchObject({ type: 'group', blocks: [{ id: 'r1' }, { id: 'r2' }] });
  });

  it('keeps the trailing read or edit phase across completed-call gaps, sealing it on the next phase or turn end', () => {
    const first = read('r1', '/a.ts');
    const second = read('r2', '/b.ts', 'in_progress');
    expect(continuingToolItem(groupProcess([first]), true)).toBe('r1');
    expect(continuingToolItem(groupProcess([first, second]), true)).toBe('r1');
    expect(continuingToolItem(groupProcess([first, { ...second, status: 'completed' }]), true)).toBe('r1');
    expect(continuingToolItem(groupProcess([first, second, thought]), true)).toBeUndefined();
    expect(continuingToolItem(groupProcess([first, second]), false)).toBeUndefined();
    expect(continuingToolItem(groupProcess([first, edit('e1', '/a.ts'), edit('e2', '/b.ts')]), true)).toBe('e1');
    expect(continuingToolItem(groupProcess([first, { type: 'text', markdown: 'Done.' }]), true)).toBeUndefined();
  });

  it('never holds failures, queued background work, or observation loss as a continuing phase', () => {
    for (const block of [{ ...read('r1', '/a.ts'), status: 'failed' as const },
      { ...read('r1', '/a.ts'), status: 'cancelled' as const },
      { ...read('r1', '/a.ts'), background: true },
      { ...read('r1', '/a.ts'), observation: 'unknown' as const }, search]) {
      expect(continuingToolItem(groupProcess([block]), true)).toBeUndefined();
    }
    const wait: ToolCallBlock = { type: 'tool_call', id: 'w', kind: 'execute', verb: 'Wait', verbKey: 'verb.wait', status: 'completed' };
    expect(continuingToolItem(groupProcess([wait]), true)).toBeUndefined();
  });

  it('merges edits of one file into one entry and names each file once', () => {
    const blocks = [edit('e1', '/src/Turns.tsx'), edit('e2', '/src/prompt.rs'), edit('e3', '/src/Turns.tsx')];
    expect(editEntries(blocks).map(e => [e.key, e.blocks.map(b => b.id)])).toEqual([['/src/Turns.tsx', ['e1', 'e3']], ['/src/prompt.rs', ['e2']]]);
    expect(groupNames(blocks)).toEqual(['Turns.tsx', 'prompt.rs']);
  });

  it('keeps the step number on agy per-step artifacts so reads from different steps stay distinct', () => {
    const a = '/C:/Users/dev/.acpira/plugins/.data/demo-gateway/agy-sessions/s1/.gemini/antigravity-cli/brain/b1/.system_generated/steps/59/media_0.png';
    const b = 'C:\\Users\\dev\\.gemini\\antigravity-cli\\brain\\b1\\.system_generated\\steps\\114\\media_0.png';
    expect(displayFileName(a)).toBe('steps/59/media_0.png');
    expect(displayFileName(b)).toBe('steps/114/media_0.png');
    expect(splitHit(a)).toEqual({ main: 'steps/59/media_0.png' });
    expect(splitHit(`${b}:10–20`)).toEqual({ main: 'steps/114/media_0.png', aside: 'L10–20' });
    expect(groupNames([read('r1', a), read('r2', b)])).toEqual(['steps/59/media_0.png', 'steps/114/media_0.png']);
    const imgA = { blob: 'a.png', mimeType: 'image/png', uri: a };
    const imgB = { blob: 'b.png', mimeType: 'image/png', uri: b };
    expect(rowImage(b, 1, [a, b], [imgA, imgB])).toBe(imgB);
  });

  it('names trailing-slash folders instead of blanking them and extracts persisted Droid JSON search hits', () => {
    expect(displayFileName('/repo/packages/shared/')).toBe('shared');
    expect(displayFileName('C:\\repo\\shared\\')).toBe('shared');
    expect(displayFileName('/')).toBe('/');
    expect(splitHit('/repo/packages/shared/')).toEqual({ main: 'shared' });

    const glob: ToolCallBlock = {
      type: 'tool_call', id: 'g1', kind: 'search', verb: 'Search', status: 'completed', target: 'shared',
      locations: [{ path: '/repo/packages/shared/' }],
      content: { type: 'text', text: '["/repo/packages/shared/i18n/en.ts","/repo/packages/shared/i18n/ja.ts"]' },
    };
    expect(toolFiles(glob)).toEqual(['/repo/packages/shared/i18n/en.ts', '/repo/packages/shared/i18n/ja.ts']);

    const grep: ToolCallBlock = {
      type: 'tool_call', id: 'r1', kind: 'search', verb: 'Search', status: 'completed', target: 'devices',
      locations: [{ path: '/repo/packages/shared/i18n' }],
      content: { type: 'text', text: '[{"path":"/repo/packages/shared/i18n/en.ts","line":12,"text":"x","kind":"match"},{"path":"/repo/packages/shared/i18n/en.ts","line":13,"text":"y","kind":"context"},{"path":"/repo/packages/shared/i18n/ja.ts","line":22,"text":"z","kind":"match"}]' },
    };
    expect(toolFiles(grep)).toEqual(['/repo/packages/shared/i18n/en.ts:12', '/repo/packages/shared/i18n/ja.ts:22']);

    const empty: ToolCallBlock = {
      type: 'tool_call', id: 'r2', kind: 'search', verb: 'Search', status: 'completed', target: 'none',
      locations: [{ path: '/repo/packages/shared' }],
      content: { type: 'text', text: '[]' },
    };
    expect(toolFiles(empty)).toEqual([]);

    const truncated: ToolCallBlock = {
      type: 'tool_call', id: 'r3', kind: 'search', verb: 'Search', status: 'completed', target: 'devices',
      locations: [{ path: '/repo/packages/shared/i18n' }],
      content: { type: 'text', text: '[{"path":"/repo/a.ts","line":5,"text":"a() { return 1; }","kind":"match"},{"path":"/repo/b.ts","line":9,"text":"cut mid' },
    };
    expect(toolFiles(truncated)).toEqual(['/repo/a.ts:5']);

    // A bare trailing-slash directory location on a search call never turns into a blank hit row.
    const runningGlob: ToolCallBlock = {
      type: 'tool_call', id: 'g2', kind: 'search', verb: 'Search', status: 'in_progress', target: '*.ts',
      locations: [{ path: '/repo/packages/shared/' }],
    };
    expect(toolFiles(runningGlob)).toEqual([]);
  });

  it('spans the first to the last changed line, falling back to removed lines for a deletion', () => {
    const a = edit('a', '/t.ts', [{ kind: 'ctx', text: ' x', oldLine: 534, newLine: 534 }, { kind: 'add', text: '+y', newLine: 535 }, { kind: 'add', text: '+z', newLine: 536 }]);
    const b = edit('b', '/t.ts', [{ kind: 'del', text: '-q', oldLine: 549 }, { kind: 'add', text: '+r', newLine: 549 }]);
    expect(editSpan([a, b])).toBe('L535–549');
    expect(editSpan([edit('c', '/t.ts', [{ kind: 'del', text: '-gone', oldLine: 12 }])])).toBe('L12');
    expect(editSpan([edit('d', '/t.ts')])).toBeUndefined();
  });

  describe('folds', () => {
    const run = (blocks: AgentBlock[], over: Partial<FoldInput> = {}) => foldStates({
      items: groupProcess(blocks), now: 1000, live: true, autoExpand: true, following: true,
      doneAt: new Map(), first: false, held: new Set(), manual: () => undefined, ...over,
    });
    const openIds = (r: ReturnType<typeof run>) => [...r.folds].filter(([, open]) => open).map(([id]) => id);
    const reads = [read('r1', '/a.ts'), read('r2', '/b.ts')];

    it('opens the latest item and keeps a just-finished one open for the dwell', () => {
      const doneAt = new Map<string, number>();
      const first = run([...reads, thought], { doneAt, now: 1000 });
      expect(openIds(first)).toEqual(['r1', 'thought:5']);
      expect(first.wake).toBe(1000 + DWELL_MS);
      expect(openIds(run([...reads, thought], { doneAt, now: 1000 + DWELL_MS }))).toEqual(['thought:5']);
    });

    it('dates items finished before the turn mounted long ago, so nothing flashes open', () => {
      expect(openIds(run([...reads, thought], { first: true }))).toEqual(['thought:5']);
    });

    it('keeps a still-running call open and never opens a lone diff', () => {
      const cmd: ToolCallBlock = { type: 'tool_call', id: 'x', kind: 'execute', verb: 'Run', status: 'in_progress' };
      expect(openIds(run([cmd, thought, edit('e', '/a.ts')], { first: true }))).toEqual(['x']);
      // An edit group lists its files like any group
      expect(openIds(run([edit('e1', '/a.ts'), edit('e2', '/b.ts')]))).toEqual(['e1']);
    });

    it('closes everything once the turn is done or details are off, unless chosen by hand', () => {
      expect(openIds(run(reads, { live: false }))).toEqual([]);
      expect(openIds(run(reads, { autoExpand: false }))).toEqual([]);
      expect(openIds(run(reads, { live: false, manual: id => id === 'r1' || undefined }))).toEqual(['r1']);
      expect(openIds(run([...reads, thought], { first: true, manual: id => (id === 'thought:5' ? false : undefined) }))).toEqual([]);
    });

    it('holds what was open while the reader is away from the bottom', () => {
      expect(openIds(run([...reads, thought], { first: true, following: false, held: new Set(['r1']) }))).toEqual(['r1', 'thought:5']);
      expect(openIds(run(reads, { live: false, following: false, held: new Set(['r1']) }))).toEqual(['r1']);
    });
  });

  it('treats a background command and a finished thought as settled', () => {
    const cmd: ToolCallBlock = { type: 'tool_call', id: 'x', kind: 'execute', verb: 'Run', status: 'in_progress' };
    expect(itemSettled({ type: 'block', id: 'x', block: cmd })).toBe(false);
    expect(itemSettled({ type: 'block', id: 'x', block: { ...cmd, background: true } })).toBe(true);
    expect(itemSettled({ type: 'block', id: 't', block: { ...thought, streaming: true } as AgentBlock })).toBe(false);
    expect(itemSettled({ type: 'block', id: 't', block: thought })).toBe(true);
  });
});

describe('process parts', () => {
  const delegate = (id: string, node: string): ToolCallBlock => ({ type: 'tool_call', id, kind: 'read', verb: 'Agent', status: 'in_progress', subagentId: node });

  it('cuts the process at steered prompts and delegations, a parallel launch being one point', () => {
    const steer: AgentBlock = { type: 'steer', id: 'st', text: 'also Esc' };
    const items = groupProcess([thought, delegate('d1', 'n1'), delegate('d2', 'n2'), read('r1', '/a.ts'), steer, read('r2', '/b.ts')]);
    expect(processParts(items).map(part => part.type === 'items' ? part.items.map(item => item.id)
      : part.type === 'subagents' ? part.ids : part.id)).toEqual([['thought:5'], ['n1', 'n2'], ['r1'], 'st', ['r2']]);
  });

  it('keeps each shown result between the folding run ending at its tool row and the next run', () => {
    const first: ToolCallBlock = { ...read('image-a', '/a.png'), verbKey: 'verb.showImage',
      content: { type: 'image', blob: 'a.png', mimeType: 'image/png' } };
    const second: ToolCallBlock = { ...first, id: 'image-b' };
    const parts = processParts(groupProcess([read('r1', '/a.ts'), first, second, thought]));
    expect(parts.map(part => part.type === 'items' ? part.items.map(item => item.id)
      : part.type === 'result' ? part.block.id : part.type)).toEqual([['r1', 'image-a'], 'image-a', ['image-b'], 'image-b', ['thought:5']]);
  });

  it('never groups a delegation with the reads around it, whatever its kind', () => {
    expect(groupProcess([read('r1', '/a.ts'), delegate('d1', 'n1'), read('r2', '/b.ts')]).map(item => item.type)).toEqual(['block', 'block', 'block']);
  });
});

describe('process chunks', () => {
  const run = (id: string): ToolCallBlock => ({ type: 'tool_call', id, kind: 'execute', verb: 'Run', status: 'completed', target: 'ls' });
  const text = (markdown: string): AgentBlock => ({ type: 'text', markdown });
  const ids = (blocks: AgentBlock[], size: number) => chunkItems(groupProcess(blocks), size).map(chunk => chunk.items.map(item => item.id));

  it('counts the rows an item shows: a read of several files lists them, a group or a search only while open', () => {
    const [group] = groupProcess([read('a', '/r/a.ts'), read('b', '/r/b.ts')]);
    expect([itemRows(group!, false), itemRows(group!, true)]).toEqual([1, 3]);
    const [one] = groupProcess([read('a', '/r/a.ts')]);
    expect(itemRows(one!, false)).toBe(1);
    const [many] = groupProcess([{ ...read('a', '/r/a.ts'), locations: [{ path: '/r/a.ts' }, { path: '/r/b.ts' }] }]);
    expect(itemRows(many!, false)).toBe(3);
    const [hits] = groupProcess([{ ...search, locations: [{ path: '/r/a.ts' }, { path: '/r/b.ts' }] }]);
    expect([itemRows(hits!, false), itemRows(hits!, true)]).toEqual([1, 3]);
    expect(itemRows(groupProcess([thought])[0]!, true)).toBe(1);
  });

  it('keeps the earlier chunks as the process grows at its end', () => {
    const blocks = Array.from({ length: 7 }, (_, i) => run(`c${i}`));
    const before = ids(blocks, 3);
    expect(before).toEqual([['c0', 'c1', 'c2'], ['c3', 'c4', 'c5'], ['c6']]);
    expect(ids([...blocks, run('c7'), run('c8'), run('c9')], 3).slice(0, 2)).toEqual(before.slice(0, 2));
  });

  it('never opens a chunk with narrative text, and marks the chunk that follows it', () => {
    const chunks = chunkItems(groupProcess([run('a'), run('b'), text('one'), text('two'), run('c'), run('d'), run('e')]), 2);
    expect(chunks.map(chunk => chunk.items.length)).toEqual([4, 2, 1]);
    expect(chunks.map(chunk => chunk.afterText)).toEqual([false, true, false]);
  });

  it('reuses settled items, parts and chunks incrementally while matching fresh recomputation', () => {
    const step1: AgentBlock[] = [thought, read('r1', '/a.ts'), read('r2', '/b.ts'), run('c1'), run('c2'), run('c3')];
    const items1 = groupProcess(step1);
    const parts1 = processParts(items1);
    const chunks1 = chunkItems(items1, 3);

    // Extending the tail preserves earlier items and chunks by reference.
    const step2: AgentBlock[] = [...step1, run('c4'), run('c5')];
    const items2 = groupProcess(step2, items1);
    expect(items2).toEqual(groupProcess(step2));
    expect(items2[0]).toBe(items1[0]);
    expect(items2[1]).toBe(items1[1]);
    const chunks2 = chunkItems(items2, 3, chunks1);
    expect(chunks2).toEqual(chunkItems(items2, 3));
    expect(chunks2[0]).toBe(chunks1[0]);

    // Appending a same-kind read merges into the trailing read group without mutating the prior group.
    const read1: AgentBlock[] = [thought, read('r1', '/a.ts')];
    const g1 = groupProcess(read1);
    const read2: AgentBlock[] = [...read1, read('r2', '/b.ts')];
    const g2 = groupProcess(read2, g1);
    expect(g2).toEqual(groupProcess(read2));
    expect(g2[0]).toBe(g1[0]);
    expect(g1[1]!.type).toBe('block');
    expect(g2[1]!.type).toBe('group');

    // Replacing a chunk boundary item with narrative text attaches it to the prior chunk identically to a fresh pass.
    const withText: AgentBlock[] = [run('a'), run('b'), run('c'), run('d')];
    const cBefore = chunkItems(groupProcess(withText), 2);
    const replaced: AgentBlock[] = [run('a'), run('b'), text('note'), run('d')];
    const cAfter = chunkItems(groupProcess(replaced), 2, cBefore);
    expect(cAfter).toEqual(chunkItems(groupProcess(replaced), 2));

    // Unchanged earlier FoldParts keep reference identity when a later part grows.
    const steer: AgentBlock = { type: 'steer', id: 's1', text: 'go on' };
    const steered1: AgentBlock[] = [run('a'), steer, run('b')];
    const steeredItems1 = groupProcess(steered1);
    const p1 = processParts(steeredItems1);
    const steered2: AgentBlock[] = [...steered1, run('c')];
    const p2 = processParts(groupProcess(steered2, steeredItems1), p1);
    expect(p2).toEqual(processParts(groupProcess(steered2)));
    expect(p2[0]).toBe(p1[0]);
    expect(p2[1]).toBe(p1[1]);
    expect(processParts(items1, parts1)).toBe(parts1);
  });
});
