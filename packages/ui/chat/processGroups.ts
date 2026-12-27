import type { AgentBlock, SteerBlock, ToolCallBlock } from '@acpira/shared/transcript';
import { displayFileName, toolFiles, visibleToolContents } from './toolDetails';
import { parseFileLink, type FileLink } from '../markdown/fileLinks';
import { sessionRead, splitSessionTarget, type SessionRead } from '@acpira/shared/sessionLinks';
import { isImageGenTool, isImageResultBlock, isShowVideoTool, isShowWidgetTool, toolImages, toolVideos, toolWidget } from '@acpira/shared/imageTools';
import { computerApp, isComputerTool } from './computerTools';

// One item of a turn's process list: a block on its own, or a run of consecutive reads / edits / session reads / checks
// of one background command under one head.
// `id` names the item for its fold and entrance: a group goes by its first call, so a single call that gains a
// neighbour keeps its identity; unkeyed blocks go by transcript position
export type ProcessItem =
  | { type: 'block'; id: string; block: AgentBlock }
  | { type: 'group'; id: string; kind: GroupKind; blocks: ToolCallBlock[] };
export type GroupKind = 'read' | 'edit' | 'session' | 'wait' | 'computer';

// Failed and cancelled calls stay visible on their own row; a completed read without a file reference has nothing
// to list. Running calls join, so a group grows as the agent works instead of a live row trailing it.
// read_session calls are `other` to the engine; an agent paging through a session reads it in a burst of calls, and a
// group holds one session (`runKey`) so its head names it once and every entry is just the turns read.
// An agent polling a background command checks it again and again (GPT every second); the checks of one command fold
// under one head, its last check's state included: a failed check is the command's own exit
function groupKind(block: AgentBlock): GroupKind | undefined {
  if (block.type !== 'tool_call' || block.asyncTask || isDelegation(block)) return;
  const result: boolean = isImageResultBlock(block);
  if (result) return;
  if (block.verbKey === 'verb.wait' || block.verbKey === 'verb.checkTask') return block.status === 'cancelled' ? undefined : 'wait';
  if (block.status === 'failed' || block.status === 'cancelled') return;
  if (block.verbKey === 'verb.readSession') return 'session';
  // Reads, steps and pictures of one app in a row are one piece of work on it; listing apps names none
  if (isComputerTool(block) && block.verbKey !== 'verb.computerApps') return 'computer';
  if (block.kind === 'read') return block.status !== 'completed' || toolFiles(block).length ? 'read' : undefined;
  if (block.kind === 'edit') return 'edit';
}

// A root tool call that launched a subagent. It never renders as a tool: where its node is placed in the turn, the
// subagent rows take its place (`processParts`), and everywhere else it is left out
export function isDelegation(block: AgentBlock): block is ToolCallBlock & { subagentId: string } {
  return block.type === 'tool_call' && block.subagentId !== undefined;
}

// The process is cut where a steered prompt, delegation or tool result stays in view while the rows around it fold.
// A result's tool row ends the preceding run. A run is keyed by its first item, and back-to-back delegations share one part.
export type FoldPart =
  | { type: 'items'; id: string; items: ProcessItem[] }
  | { type: 'steer'; id: string; block: SteerBlock }
  | { type: 'subagents'; id: string; ids: string[] }
  | { type: 'result'; id: string; block: ToolCallBlock };

// An unfinished image generation has a placeholder even before the tool has returned a file.
export function hasProcessResult(block: ToolCallBlock): boolean {
  if (isShowWidgetTool(block)) return !!toolWidget(block);
  if (isShowVideoTool(block)) return block.status !== 'failed' && toolVideos(block).length > 0;
  const generation = isImageGenTool(block);
  if (generation && (block.status === 'pending' || block.status === 'in_progress')) return true;
  return isImageResultBlock(block) && toolImages(block).length > 0;
}

function sameFoldPart(a: FoldPart, b: FoldPart): boolean {
  if (a.type !== b.type || a.id !== b.id) return false;
  if (a.type === 'steer' || a.type === 'result') return a.block === (b as typeof a).block;
  if (a.type === 'subagents') {
    const bs = b as typeof a;
    if (a.ids.length !== bs.ids.length) return false;
    for (let i = 0; i < a.ids.length; i++) if (a.ids[i] !== bs.ids[i]) return false;
    return true;
  }
  const bi = b as typeof a;
  if (a.items.length !== bi.items.length) return false;
  for (let i = 0; i < a.items.length; i++) if (a.items[i] !== bi.items[i]) return false;
  return true;
}

export function processParts(items: ProcessItem[], prev?: FoldPart[]): FoldPart[] {
  const out: FoldPart[] = [];
  for (const item of items) {
    const last = out[out.length - 1];
    if (item.type === 'block' && item.block.type === 'steer') out.push({ type: 'steer', id: item.id, block: item.block });
    else if (item.type === 'block' && isDelegation(item.block)) {
      if (last?.type === 'subagents') last.ids.push(item.block.subagentId);
      else out.push({ type: 'subagents', id: item.id, ids: [item.block.subagentId] });
    } else {
      if (last?.type === 'items') last.items.push(item);
      else out.push({ type: 'items', id: item.id, items: [item] });
      if (item.type === 'block' && item.block.type === 'tool_call' && hasProcessResult(item.block)) {
        out.push({ type: 'result', id: `result:${item.id}`, block: item.block });
      }
    }
  }
  if (!prev) return out;
  let allSame = prev.length === out.length;
  for (let i = 0; i < out.length; i++) {
    const old = prev[i];
    if (old && sameFoldPart(old, out[i]!)) out[i] = old;
    else allSame = false;
  }
  return allSame ? prev : out;
}

// The entrance name of an item, apart from the ids rows use inside (a thought's own EntranceOnce, a tool's `:tool`)
export const itemEntrance = (id: string) => `item:${id}`;

export function blockItemId(block: AgentBlock, at: number): string {
  if (block.type === 'tool_call') return block.id;
  if (block.type === 'thought' && block.startedAt !== undefined) return `thought:${block.startedAt}`;
  return 'id' in block && typeof block.id === 'string' ? block.id : `at:${at}`;
}

function sameProcessItem(a: ProcessItem, b: ProcessItem): boolean {
  if (a.type !== b.type || a.id !== b.id) return false;
  if (a.type === 'block') return a.block === (b as typeof a).block;
  const bg = b as typeof a;
  if (a.kind !== bg.kind || a.blocks.length !== bg.blocks.length) return false;
  for (let i = 0; i < a.blocks.length; i++) if (a.blocks[i] !== bg.blocks[i]) return false;
  return true;
}

export function groupProcess(blocks: AgentBlock[], prev?: ProcessItem[]): ProcessItem[] {
  let pi = 0;
  let bi = 0;
  if (prev) {
    while (pi < prev.length) {
      const item = prev[pi]!;
      if (item.type === 'block') {
        if (bi >= blocks.length || blocks[bi] !== item.block) break;
        bi++;
      } else {
        const len = item.blocks.length;
        if (bi + len > blocks.length) break;
        let ok = true;
        for (let j = 0; j < len; j++) if (blocks[bi + j] !== item.blocks[j]) { ok = false; break; }
        if (!ok) break;
        bi += len;
      }
      pi++;
    }
    if (bi === blocks.length && pi === prev.length) return prev;
    // Step back one item because the first changed or appended block may merge into it.
    if (pi > 0) {
      pi--;
      const back = prev[pi]!;
      bi -= back.type === 'group' ? back.blocks.length : 1;
    }
  }
  const out: ProcessItem[] = pi > 0 ? prev!.slice(0, pi) : [];
  let run: ToolCallBlock[] = [];
  let runKind: GroupKind | undefined;
  let runAt = 0;
  const flush = () => {
    if (run.length === 1) out.push({ type: 'block', id: blockItemId(run[0]!, runAt), block: run[0]! });
    else if (run.length > 1) out.push({ type: 'group', id: run[0]!.id, kind: runKind!, blocks: run });
    run = [];
  };
  for (let at = bi; at < blocks.length; at++) {
    const block = blocks[at]!;
    const kind = groupKind(block);
    if (kind && kind === runKind && runKey(kind, block as ToolCallBlock) === runKey(kind, run[0]!)) {
      run.push(block as ToolCallBlock);
      continue;
    }
    flush();
    runKind = kind;
    if (kind) { run.push(block as ToolCallBlock); runAt = at; } else out.push({ type: 'block', id: blockItemId(block, at), block });
  }
  flush();
  if (prev && pi < prev.length && pi < out.length && sameProcessItem(prev[pi]!, out[pi]!)) {
    out[pi] = prev[pi]!;
  }
  return out;
}

// The trailing read/edit/session run can still gain a same-kind call until a later block or the turn's end seals it.
// This affects its heading only: its text and shimmer stay continuous, while completed calls keep their real results.
export function continuingToolItem(items: ProcessItem[], live: boolean): string | undefined {
  const tail = live ? items.at(-1) : undefined;
  if (!tail) return;
  const blocks = tail.type === 'group' ? tail.blocks : tail.block.type === 'tool_call' ? [tail.block] : [];
  if (!blocks.length || blocks.some(block => block.observation === 'unknown' || block.background)) return;
  const kind = groupKind(blocks.at(-1)!);
  return kind && kind !== 'wait' ? tail.id : undefined;
}

// Whether an item has finished: none of its calls pending or running, its thought no longer streaming.
// A command parked in the background runs on its own and does not hold its row open
export function itemSettled(item: ProcessItem): boolean {
  return item.type === 'group' ? item.blocks.every(blockSettled) : blockSettled(item.block);
}

export function blockSettled(b: AgentBlock): boolean {
  return b.type === 'thought' ? !b.streaming
    : b.type === 'notice' ? b.retry?.status !== 'in_progress'
    : b.type !== 'tool_call' || !!b.background || (b.status !== 'pending' && b.status !== 'in_progress');
}

// A quick action stays open at least this long after it finished, so it never flicks open and shut
export const DWELL_MS = 900;

export interface FoldInput {
  items: ProcessItem[];
  now: number;
  // The turn is working (or its fold is still settling after it stopped), and the reader wants details opened
  live: boolean;
  autoExpand: boolean;
  // The reader is at the bottom; away from it, what is open stays open
  following: boolean;
  // When each settled item was first seen settled (mutated); the first pass of a mounted turn dates them long ago
  doneAt: Map<string, number>;
  first: boolean;
  // Items the rule had open on the previous pass
  held: ReadonlySet<string>;
  manual: (id: string) => boolean | undefined;
}

// The automatic fold of each process item: the latest item is open while the turn works, a finished one closes once
// the next has started and it has been open DWELL_MS, and an item still running (a parallel call) stays open. A lone
// edit is a diff and never opens on its own: a block of code is too tall to open and close again as the next action
// starts. A manual choice wins. `wake` is when the next close falls due, for a turn whose stream has gone quiet
export function foldStates({ items, now, live, autoExpand, following, doneAt, first, held, manual }: FoldInput) {
  const tail = items.at(-1)?.id;
  const folds = new Map<string, boolean>();
  const open = new Set<string>();
  let wake = Infinity;
  for (const item of items) {
    if (itemSettled(item)) { if (!doneAt.has(item.id)) doneAt.set(item.id, first ? -Infinity : now); } else doneAt.delete(item.id);
    const until = (doneAt.get(item.id) ?? Infinity) + DWELL_MS;
    const diff = item.type === 'block' && item.block.type === 'tool_call' && item.block.kind === 'edit';
    let auto = live && autoExpand && !diff && (item.id === tail || now < until);
    if (auto && item.id !== tail && until !== Infinity) wake = Math.min(wake, until);
    if (!auto && !following && held.has(item.id)) auto = true;
    if (auto) open.add(item.id);
    folds.set(item.id, manual(item.id) ?? auto);
  }
  return { folds, open, wake };
}

export const filePath = (block: ToolCallBlock) => block.locations?.[0]?.path
  ?? visibleToolContents(block).find(c => c.type === 'diff')?.source?.path ?? block.target ?? '';
export const fileName = (block: ToolCallBlock) => displayFileName(filePath(block)) || block.target || '';

// Open only an unambiguous file; a multi-file patch title is not a destination.
export function editReference(blocks: ToolCallBlock[]): FileLink | undefined {
  const paths = [...new Set(blocks.flatMap(block => [
    ...(block.locations ?? []).map(location => location.path),
    ...visibleToolContents(block).flatMap(item => item.type === 'diff' && item.source?.path ? [item.source.path] : []),
  ]))];
  if (paths.length > 1) return;
  const file = paths.length ? { path: paths[0]! } : parseFileLink(blocks[0]?.target ?? '');
  if (!file) return;
  const span = editSpan(blocks);
  const location = blocks.flatMap(block => block.locations ?? []).find(location => location.path === file.path && location.line != null);
  const line = span ? Number(/^L(\d+)/.exec(span)![1]) : location?.line ?? file.line;
  return { path: file.path, ...(line != null ? { line } : {}) };
}

// The files a group names in its head, first-seen order
export function groupNames(blocks: ToolCallBlock[]): string[] {
  return [...new Set(blocks.map(fileName).filter(Boolean))];
}

// What a run must share to stay one group: a session group's session, a wait/check group's verb and task
function runKey(kind: GroupKind, block: ToolCallBlock): string {
  return kind === 'session' ? sessionOf(block) : kind === 'wait' ? `${block.verbKey ?? ''}\0${block.target ?? ''}` : kind === 'computer' ? computerApp(block) ?? '' : '';
}

// The session a read_session call read: its id, else the raw target of a call that named no link
export function sessionOf(block: ToolCallBlock): string {
  return splitSessionTarget(block.target).id ?? block.target ?? '';
}

// A session group's entries: the outline, then one per turn read in turn order, then the reads that name no turns to
// list (open or long ranges). A turn read again, or paged on inside, adds no line. `turns` counts the listed turns
export interface SessionEntry { key: string; read: SessionRead; blocks: ToolCallBlock[] }

export function sessionEntries(blocks: ToolCallBlock[]): { entries: SessionEntry[]; turns: number } {
  const entries = new Map<string, SessionEntry>();
  const add = (key: string, read: SessionRead, block: ToolCallBlock) => {
    const entry = entries.get(key);
    if (entry) entry.blocks.push(block);
    else entries.set(key, { key, read, blocks: [block] });
  };
  for (const block of blocks) {
    const read = sessionRead(splitSessionTarget(block.target).rest);
    if (read.type === 'turns') for (const n of read.turns) add(`turn:${n}`, { type: 'turns', turns: [n] }, block);
    else add(read.type === 'outline' ? 'outline' : read.type === 'from' ? `from:${read.from}` : `span:${read.from}-${read.to}`, read, block);
  }
  const rank = (e: SessionEntry) => e.read.type === 'outline' ? 0 : e.read.type === 'turns' ? 1 : 2;
  const list = [...entries.values()];
  const listed = list.filter(e => e.read.type === 'turns');
  const order = [...list.filter(e => rank(e) === 0), ...listed.sort((a, b) => turnOf(a) - turnOf(b)), ...list.filter(e => rank(e) === 2)];
  return { entries: order, turns: listed.length };
}

const turnOf = (e: SessionEntry) => e.read.type === 'turns' ? e.read.turns[0]! : 0;

// Consecutive edits of one file share an entry, their diffs stacked in call order
export function editEntries(blocks: ToolCallBlock[]): { key: string; blocks: ToolCallBlock[] }[] {
  const entries = new Map<string, ToolCallBlock[]>();
  for (const block of blocks) {
    const key = filePath(block) || block.id;
    const list = entries.get(key);
    if (list) list.push(block);
    else entries.set(key, [block]);
  }
  const out: { key: string; blocks: ToolCallBlock[] }[] = [];
  for (const [key, list] of entries) out.push({ key, blocks: list });
  return out;
}

// First to last changed line over the edits' diffs (added lines, or the removed ones for a pure deletion), e.g. L535–549
export function editSpan(blocks: ToolCallBlock[]): string | undefined {
  let lo = Infinity;
  let hi = -Infinity;
  for (const block of blocks) {
    for (const item of visibleToolContents(block)) {
      if (item.type !== 'diff') continue;
      const adds = item.lines.filter(l => l.kind === 'add' && l.newLine !== undefined).map(l => l.newLine!);
      for (const n of adds.length ? adds : item.lines.filter(l => l.kind === 'del' && l.oldLine !== undefined).map(l => l.oldLine!)) {
        lo = Math.min(lo, n);
        hi = Math.max(hi, n);
      }
    }
  }
  return lo === Infinity ? undefined : lo === hi ? `L${lo}` : `L${lo}–${hi}`;
}

export function diffStatOf(blocks: ToolCallBlock[]): { add: number; del: number } | undefined {
  if (!blocks.some(b => b.diffStat)) return;
  return blocks.reduce((s, b) => ({ add: s.add + (b.diffStat?.add ?? 0), del: s.del + (b.diffStat?.del ?? 0) }), { add: 0, del: 0 });
}

const openItemRowsCache = new WeakMap<ProcessItem, number>();
const closedItemRowsCache = new WeakMap<ProcessItem, number>();

// The rows an item takes in an open process fold: its own row, the entries of an open group or search, the files a
// lone read of several lists under its row. It sizes rows that are not mounted (`ProcessChunks`);
// what it cannot know (an open output, a wrapped line, an image) is corrected when the rows mount
export function itemRows(item: ProcessItem, open: boolean): number {
  const cache = open ? openItemRowsCache : closedItemRowsCache;
  const cached = cache.get(item);
  if (cached !== undefined) return cached;
  let rows: number;
  if (item.type === 'group') {
    if (!open || item.kind === 'wait') rows = 1;
    else rows = 1 + (item.kind === 'read' ? item.blocks.reduce((n, block) => n + Math.max(1, toolFiles(block).length), 0)
      : item.kind === 'session' ? sessionEntries(item.blocks).entries.length
        : item.kind === 'computer' ? item.blocks.length
        : editEntries(item.blocks).length);
  } else {
    const block = item.block;
    if (block.type !== 'tool_call' || (block.kind !== 'read' && block.kind !== 'search')) {
      rows = 1;
    } else {
      // A search lists its hits only while open; a read of one file names it on its own row
      const files = toolFiles(block).length;
      rows = block.kind === 'search' ? (open ? 1 + files : 1) : files > 1 ? 1 + files : 1;
    }
  }
  cache.set(item, rows);
  return rows;
}

// The tool calls of an item, for the context report to find a row that is not mounted (chat/reportLink.ts)
export function itemCalls(item: ProcessItem): string[] {
  return item.type === 'group' ? item.blocks.map(block => block.id) : item.block.type === 'tool_call' ? [item.block.id] : [];
}

// Whether `itemRows` can tell an item's height: rows can be counted, narrative text and cards cannot
export function itemExact(item: ProcessItem): boolean {
  return item.type === 'group' || item.block.type === 'tool_call' || item.block.type === 'thought' || item.block.type === 'compaction';
}

export const isText = (item: ProcessItem | undefined) => item?.type === 'block' && item.block.type === 'text';

// `afterText`: the chunk before it ends in narrative text, which spaces what follows it (chat.css)
export interface ItemChunk { id: string; items: ProcessItem[]; afterText: boolean }

const chunkSizeCache = new WeakMap<ItemChunk[], number>();

function sameChunk(a: ItemChunk, b: ItemChunk): boolean {
  if (a.id !== b.id || a.afterText !== b.afterText || a.items.length !== b.items.length) return false;
  for (let i = 0; i < a.items.length; i++) if (a.items[i] !== b.items[i]) return false;
  return true;
}

// Runs of items of about `size` rows each (groups counted open), cut from the start: a chunk keeps its items while the
// process grows at its end. Narrative text stays with the item before it, so it never opens a chunk: its own spacing
// rule tells the first of a list from the rest
export function chunkItems(items: ProcessItem[], size: number, prev?: ItemChunk[]): ItemChunk[] {
  let ci = 0;
  let ii = 0;
  if (prev && chunkSizeCache.get(prev) === size) {
    while (ci < prev.length) {
      const chunk = prev[ci]!;
      const len = chunk.items.length;
      if (ii + len > items.length) break;
      let ok = true;
      for (let j = 0; j < len; j++) if (items[ii + j] !== chunk.items[j]) { ok = false; break; }
      if (!ok) break;
      ii += len;
      ci++;
    }
    if (ii === items.length && ci === prev.length) return prev;
    // Step back one chunk because trailing items may still fit into it (or narrative text attaches to it).
    if (ci > 0) {
      ci--;
      ii -= prev[ci]!.items.length;
    }
  }
  const out: ItemChunk[] = ci > 0 ? prev!.slice(0, ci) : [];
  let rows = 0;
  for (let at = ii; at < items.length; at++) {
    const item = items[at]!;
    const last = out.length > ci ? out[out.length - 1] : undefined;
    if (last && (rows < size || isText(item))) last.items.push(item);
    else { out.push({ id: item.id, items: [item], afterText: isText(items[at - 1]) }); rows = 0; }
    rows += itemRows(item, true);
  }
  if (prev && ci < prev.length && ci < out.length && sameChunk(prev[ci]!, out[ci]!)) {
    out[ci] = prev[ci]!;
  }
  chunkSizeCache.set(out, size);
  return out;
}
