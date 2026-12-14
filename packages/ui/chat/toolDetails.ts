import { imageMimeOf } from '@acpira/shared/attachments';
import type { ImageRef, ToolCallBlock, ToolContent } from '@acpira/shared/transcript';
import { parseFileLink } from '../markdown/fileLinks';

const EDIT_SUCCESS_RECEIPTS = new Set(['Edit applied successfully.', 'Wrote file successfully.']);
const EMPTY_CONTENTS: ToolContent[] = [];
const EMPTY_FILES: string[] = [];
// Blocks are replaced on mutation (`reuse`/`applySessionPatch`), so per-block derivations can cache by identity.
const visibleContentsCache = new WeakMap<ToolCallBlock, ToolContent[]>();
const toolFilesCache = new WeakMap<ToolCallBlock, string[]>();

// A completed edit row and its diff already confirm success. Keep other output, especially failures, visible.
export function visibleToolContents(block: ToolCallBlock): ToolContent[] {
  const cached = visibleContentsCache.get(block);
  if (cached !== undefined) return cached;
  const items = block.contents ?? (block.content ? [block.content] : EMPTY_CONTENTS);
  const result = block.kind !== 'edit' || block.status !== 'completed'
    ? items
    : items.filter(item => item.type !== 'text' || !EDIT_SUCCESS_RECEIPTS.has(item.text.trim()));
  visibleContentsCache.set(block, result);
  return result;
}

// Which diff of its tool call `items[i]` is, the `nth` the host looks a diff source up by: receipts are the only items
// visibleToolContents drops, so the count matches the host's over `contents` (or `content` alone)
export function diffIndex(items: ToolContent[], i: number): number {
  return items.slice(0, i).filter(item => item.type === 'diff').length;
}

// Strip only a trailing location suffix; preserve drive letters and full paths.
export function fileReference(hit: string): { path: string; line?: number } {
  const match = /^(.+?):(\d+)(?:[–-]\d+)?(?::\d+)?$/.exec(hit);
  return match ? { path: match[1]!, line: Number(match[2]) } : { path: hit };
}

// Only explicit paths become file rows; prose and search patterns are not references.
function fileHit(text: string): string | undefined {
  // ACP resource links commonly return file URIs rather than plain paths.
  if (text.startsWith('file://')) {
    try {
      const uri = new URL(text);
      text = `${uri.host ? `//${uri.host}` : ''}${decodeURIComponent(uri.pathname)}`;
    } catch { return; }
  }
  const hit = /^(.+?):(\d+)(?::\d+)?(?::.*)?$/.exec(text);
  const path = hit?.[1] ?? text;
  if (!/^(?:\.{0,2}\/|[A-Za-z]:[\\/])/.test(path) && !/^[^\s:]+[.][\w-]+$/.test(path)) return;
  return hit ? `${path}:${hit[2]}` : path;
}

// Recover a JSON array of search hits from older persisted Droid transcripts (including arrays clipped at 20 KB).
function parseSearchJsonArray(trimmed: string): unknown[] | undefined {
  if (!trimmed.startsWith('[')) return undefined;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    return Array.isArray(parsed) ? parsed : undefined;
  } catch {
    const sep = trimmed.startsWith('[{') ? '},' : trimmed.startsWith('["') ? '",' : undefined;
    if (!sep) return undefined;
    let end = trimmed.length;
    for (let tries = 0; tries < 8; tries++) {
      const cut = trimmed.lastIndexOf(sep, end - 1);
      if (cut < 1) return undefined;
      try {
        const parsed: unknown = JSON.parse(`${trimmed.slice(0, cut + 1)}]`);
        if (Array.isArray(parsed)) return parsed;
      } catch {
        end = cut;
      }
    }
    return undefined;
  }
}

function jsonSearchHits(text: string): string[] | undefined {
  const parsed = parseSearchJsonArray(text.trim());
  if (!parsed) return undefined;
  if (parsed.length === 0) return [];
  if (parsed.every((v): v is string => typeof v === 'string')) {
    const hits = parsed.map(s => fileHit(s.trim())).filter((h): h is string => h !== undefined);
    return hits.length === parsed.length ? hits : undefined;
  }
  if (parsed.every(v => typeof v === 'object' && v !== null && typeof (v as { path?: unknown }).path === 'string')) {
    const hits: string[] = [];
    for (const item of parsed as { path: string; line?: unknown; kind?: unknown }[]) {
      if (typeof item.kind === 'string' && item.kind !== 'match') continue;
      const base = item.path.trim();
      const ref = typeof item.line === 'number' && Number.isInteger(item.line) && item.line > 0 ? `${base}:${item.line}` : base;
      const hit = fileHit(ref);
      if (hit) hits.push(hit);
    }
    return hits;
  }
  return undefined;
}

// Files without lines: a read of one names no line range
const LINELESS = /\.(?:png|jpe?g|gif|webp|bmp|ico|avif|heic|tiff?|pdf|zip|gz|tgz|wasm|mp[34]|mov|wav|woff2?|ttf|otf)$/i;

export function toolFiles(block: ToolCallBlock): string[] {
  if (block.kind !== 'read' && block.kind !== 'search') return EMPTY_FILES;
  const cached = toolFilesCache.get(block);
  if (cached !== undefined) return cached;
  const files: string[] = [];
  const jsonHits = block.kind === 'search' && block.content?.type === 'text' ? jsonSearchHits(block.content.text) : undefined;
  // Older persisted Droid searches stored the input folder in `locations` beside a JSON hit array; skip that scope entry.
  const skipScopeLocs = jsonHits !== undefined && block.locations?.length === 1 && block.locations[0]!.line == null;
  if (block.locations && !skipScopeLocs) {
    for (const l of block.locations) {
      if (block.kind === 'search' && l.line == null && /[\\/]$/.test(l.path)) continue;
      if (block.kind === 'read' && LINELESS.test(l.path)) {
        files.push(l.path);
        continue;
      }
      const range = block.kind === 'read' && block.readRange?.path === l.path ? block.readRange : undefined;
      if (range) {
        files.push(`${l.path}:${range.start}${range.end !== undefined && range.end !== range.start ? `–${range.end}` : ''}`);
        continue;
      }
      // Claude's Read reports `line: 1` for a whole-file read (images included): where the file starts, not what was read
      files.push(l.line == null || (block.kind === 'read' && l.line <= 1) ? l.path : `${l.path}:${l.line}`);
    }
  }
  if (jsonHits !== undefined) {
    files.push(...jsonHits);
  } else if (block.kind === 'search' && block.content) {
    const lines = block.content.type === 'list' ? block.content.items
      : block.content.type === 'text' ? block.content.text.split('\n') : EMPTY_FILES;
    for (const line of lines) {
      const hit = fileHit(line.trim());
      if (hit) files.push(hit);
    }
  }
  // Older transcripts retained only a target, so expose that reference when available.
  if (!files.length && block.kind === 'read' && block.target) {
    const hit = fileHit(block.target);
    if (hit) files.push(hit);
  }
  const result = files.length === 0 ? EMPTY_FILES : files.length === 1 ? files : [...new Set(files)];
  toolFilesCache.set(block, result);
  return result;
}

export function isLineCount(block: ToolCallBlock): boolean {
  return block.kind === 'read' && block.content?.type === 'text' && /^\s*\d+\s+lines?\s*$/i.test(block.content.text);
}

// `agy` spills per-step MCP media and oversized output into `.system_generated/steps/<N>/<file>`, so every step shares
// the same basename (`media_0.png`, `output.txt`). Keep `steps/<N>/<file>` so consecutive reads stay distinguishable.
const STEP_ARTIFACT = /(?:^|[\\/])\.system_generated[\\/]steps[\\/](\d+)[\\/]([^\\/]+)$/i;

export function displayFileName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, '') || path;
  const step = STEP_ARTIFACT.exec(trimmed);
  if (step) return `steps/${step[1]}/${step[2]}`;
  return trimmed.split(/[\\/]/).pop() || trimmed;
}

export function splitHit(hit: string): { main: string; aside?: string } {
  const line = /^(.+?):(\d+(?:[–-]\d+)?)(?::\d+)?$/.exec(hit);
  if (line) return { main: displayFileName(line[1]!), aside: `L${line[2]}` };
  if (/^(?:\.{0,2}\/|[A-Za-z]:[\\/])/.test(hit)) return { main: displayFileName(hit) };
  try {
    const u = new URL(hit);
    return { main: u.pathname === '/' ? u.host : `${u.host}${u.pathname}`, aside: u.host };
  } catch { return { main: hit }; }
}

// Pair a file row with the call's saved images: the lone image of a lone row, the image whose uri names the row's file,
// the image at the row's place when there is one per row, or the image at its place among the image rows of a mixed read.
export function rowImage(item: string, index: number, items: string[], images?: ImageRef[]): ImageRef | undefined {
  if (!images?.length) return undefined;
  if (items.length === 1 && images.length === 1) return images[0];
  const { main } = splitHit(item);
  const named = images.find(img => {
    if (!img.uri) return false;
    const path = parseFileLink(img.uri)?.path ?? img.uri;
    return img.uri === item || path === item || (Boolean(main) && path.replace(/\\/g, '/').endsWith(`/${main}`));
  });
  if (named) return named;
  if (images.length === items.length) return images[index];
  let imageIndex = -1;
  let imageCount = 0;
  for (let j = 0; j < items.length; j++) {
    const f = fileReference(items[j]!);
    if (f.line === undefined && imageMimeOf(f.path)) {
      if (j === index) imageIndex = imageCount;
      imageCount++;
    }
  }
  return imageIndex >= 0 && imageCount === images.length ? images[imageIndex] : undefined;
}
