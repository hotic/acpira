// Pure inline-reference helpers shared by Composer, PromptInput, UserMessage and HistoryEditor.
// Kept DOM-free so unit tests run directly under node.

import { attachmentLabel, lineRangeLabel } from '@acpira/shared/attachments';
import { sessionIdOfLink } from '@acpira/shared/sessionLinks';
import type { Attachment, Draft, SlashCommand } from '@acpira/shared/transcript';
import { commandMarks, promptMarks, sigilLeads, type CommandMark } from './slashCommands';

// Default placement policy for each composer input path (`'inline'` inserts a pill at the caret;
// `'tray'` stages a chip in the top attachment row). Flipping any entry changes that default globally.
export type PlacementTarget = 'inline' | 'tray';
export const DEFAULT_INLINE_PLACEMENT = {
  mention: 'inline' as PlacementTarget,      // `@` picker Enter (Shift+Enter uses the opposite)
  pasteImage: 'inline' as PlacementTarget,   // Pasting an image (`Cmd+V` / HTML `<img>`) into the composer
  dropImage: 'inline' as PlacementTarget,    // Dropping an image (`Draft::Image`) onto the composer
  dropFile: 'tray' as PlacementTarget,       // Dropping non-image files, folders, or workbench items
  externalPush: 'tray' as PlacementTarget,   // Editor "Add to chat", transcript quotes, plugin `ui/composer`
} as const;

// Continuation character classes for boundary checks: ASCII tokens stop cleanly before CJK prose (`用@fileA.md的格式`)
// and sentence-ending `.` / `:` (`Look at @img1.`), while non-ASCII tokens use full Unicode letters so `@审查员` does not
// falsely match `@审查`.
const ASCII_TAIL = /[A-Za-z0-9_/@-]/;
const ASCII_SEP_NEXT = /[A-Za-z0-9_/-]/;
const UNICODE_TAIL = /[\p{L}\p{N}_/@-]/u;
const UNICODE_SEP_NEXT = /[\p{L}\p{N}_/-]/u;

export function continuesToken(token: string, rest: string): boolean {
  const nextChar = rest[0] ?? '';
  if (!nextChar) return false;
  const last = token[token.length - 1] ?? '';
  if (last.charCodeAt(0) < 0x80) {
    if (ASCII_TAIL.test(nextChar)) return true;
    if ((nextChar === '.' || nextChar === ':') && ASCII_SEP_NEXT.test(rest[1] ?? '')) return true;
    return false;
  }
  if (UNICODE_TAIL.test(nextChar)) return true;
  if ((nextChar === '.' || nextChar === ':') && UNICODE_SEP_NEXT.test(rest[1] ?? '')) return true;
  return false;
}

function isPathBearing(a: Draft | Attachment): a is Extract<Draft | Attachment, { kind: 'file' | 'selection' }> {
  if (a.kind === 'selection') return true;
  return a.kind === 'file' && !sessionIdOfLink(a.uri);
}

function pathParts(p: string): string[] {
  return p.replace(/\\/g, '/').split('/').filter(Boolean);
}

function suffixOfPath(parts: readonly string[], depth: number, trailingSlash: boolean): string {
  const slice = parts.slice(Math.max(0, parts.length - depth)).join('/');
  return trailingSlash && slice ? `${slice}/` : slice;
}

function filePathKey(a: Extract<Draft | Attachment, { kind: 'file' | 'selection' }>): string {
  return a.uri || a.name;
}

// Compute the shortest unique path suffix for each file / selection among `items`
// (`apps/web/src/components/settings/billing-summary.tsx` -> `billing-summary.tsx`; colliding basenames expand
// parent directories just enough to stay unambiguous, e.g. `a/index.ts` vs `b/index.ts`).
function disambiguatedPaths(items: readonly (Draft | Attachment)[]): Map<string, string> {
  const entries = new Map<string, { parts: string[]; trailingSlash: boolean; depth: number }>();
  for (const item of items) {
    if (!isPathBearing(item) || !item.name.trim()) continue;
    const key = filePathKey(item);
    if (entries.has(key)) continue;
    const raw = item.name.trim();
    const parts = pathParts(raw);
    if (!parts.length) continue;
    entries.set(key, { parts, trailingSlash: raw.endsWith('/'), depth: 1 });
  }
  let changed = true;
  while (changed) {
    changed = false;
    const byLabel = new Map<string, string[]>();
    for (const [key, info] of entries) {
      const label = suffixOfPath(info.parts, info.depth, info.trailingSlash).toLowerCase();
      const group = byLabel.get(label);
      if (group) group.push(key);
      else byLabel.set(label, [key]);
    }
    for (const group of byLabel.values()) {
      if (group.length < 2) continue;
      for (const key of group) {
        const info = entries.get(key)!;
        if (info.depth < info.parts.length) {
          info.depth += 1;
          changed = true;
        }
      }
    }
  }
  const out = new Map<string, string>();
  for (const [key, info] of entries) {
    out.set(key, suffixOfPath(info.parts, info.depth, info.trailingSlash));
  }
  return out;
}

// Stable identity for deduplicating drafts/attachments across inline references and the top tray
export function draftIdentity(a: Draft | Attachment): string {
  switch (a.kind) {
    case 'file':
      return 'data' in a && a.data
        ? `file-data:${a.name}:${a.data.length}:${a.data.slice(0, 24)}`
        : `file:${a.uri}`;
    case 'selection':
      return `selection:${a.uri}#${a.startLine}-${a.endLine}:${'text' in a ? a.text.slice(0, 64) : ('blob' in a ? a.blob ?? '' : '')}`;
    case 'text':
      if (a.context) return `context:${a.context.sourceId}:${a.name}:${a.context.uri ?? ''}`;
      return `text:${a.name}:${'text' in a ? `${a.text.length}:${a.text.slice(0, 48)}` : ('blob' in a ? a.blob ?? '' : '')}`;
    case 'image':
      return `image:${a.name ?? ''}:${a.mimeType}:${'data' in a ? `${a.data.length}:${a.data.slice(0, 24)}` : ('blob' in a ? a.blob ?? '' : '')}`;
    case 'quote':
      return `quote:${a.text.slice(0, 120)}:${a.comment ?? ''}`;
  }
}

// Full (unshortened) human label for an attachment, kept for backwards-compatible matching
function fullRefLabel(a: Draft | Attachment): string {
  if (a.kind === 'quote') {
    const first = a.text.split(/\r?\n/).map(s => s.trim()).find(Boolean) ?? 'quote';
    const clipped = first.length > 28 ? `${first.slice(0, 27)}…` : first;
    return `Quote: ${clipped}`;
  }
  const base = attachmentLabel(a);
  if (base && base.trim()) return base.trim();
  return a.kind === 'image' ? 'image' : a.kind;
}

// Short human label used to build an inline reference token for any Draft or Attachment.
// Deep file/selection paths collapse to their basename, expanding parent dirs when `peers` contain a same-name file.
export function refLabel(a: Draft | Attachment, peers?: readonly (Draft | Attachment)[]): string {
  if (isPathBearing(a) && a.name.trim()) {
    const short = peers
      ? disambiguatedPaths(peers.includes(a) ? peers : [a, ...peers]).get(filePathKey(a))
      : suffixOfPath(pathParts(a.name.trim()), 1, a.name.trim().endsWith('/'));
    if (short) {
      return a.kind === 'selection' ? `${short} ${lineRangeLabel(a.startLine, a.endLine)}` : short;
    }
  }
  return fullRefLabel(a);
}

// Format a human label as a plain-text inline token:
// - Single-token labels without whitespace or brackets become `@path/to/file.ts`
// - Multi-word labels (selections, quotes, plugin titles with spaces) become `@[Composer.tsx (12-30)]`
export function formatRefToken(label: string): string {
  const clean = label.replace(/[\r\n\t]+/g, ' ').replace(/\s{2,}/g, ' ').trim();
  if (!clean) return '@item';
  if (!/[\s[\]@,]/.test(clean)) return `@${clean}`;
  const safe = clean.replace(/\[/g, '(').replace(/\]/g, ')');
  return `@[${safe}]`;
}

export function draftToken(a: Draft | Attachment, peers?: readonly (Draft | Attachment)[]): string {
  return formatRefToken(refLabel(a, peers));
}

export interface InlineRefSpan<T extends Draft | Attachment = Draft> {
  start: number;
  end: number;
  token: string;
  item: T;
  index: number;
}

// Locate every inline reference token in `text` that matches one of `items`.
// Accepts each file/selection's disambiguated short suffix (`@billing-summary.tsx`, `@a/index.ts`)
// and every longer suffix up to its full path (`@src/a/index.ts`) so tokens stay matched even if a colliding
// sibling is later removed from the tray or across persisted history turns.
export function findInlineRefs<T extends Draft | Attachment>(text: string, items: readonly T[]): InlineRefSpan<T>[] {
  if (!items.length || !text.includes('@')) return [];
  const shortPaths = disambiguatedPaths(items);
  const entries: { item: T; index: number; token: string }[] = [];
  items.forEach((item, index) => {
    if (isPathBearing(item) && item.name.trim()) {
      const raw = item.name.trim();
      const parts = pathParts(raw);
      const trailingSlash = raw.endsWith('/');
      const minShort = shortPaths.get(filePathKey(item));
      const minDepth = minShort ? pathParts(minShort).length : parts.length;
      const seen = new Set<string>();
      for (let depth = Math.max(1, minDepth); depth <= parts.length; depth++) {
        const sub = suffixOfPath(parts, depth, trailingSlash);
        const label = item.kind === 'selection' ? `${sub} ${lineRangeLabel(item.startLine, item.endLine)}` : sub;
        const tok = formatRefToken(label);
        if (!seen.has(tok)) {
          seen.add(tok);
          entries.push({ item, index, token: tok });
        }
      }
      const fullTok = formatRefToken(fullRefLabel(item));
      if (!seen.has(fullTok)) entries.push({ item, index, token: fullTok });
      return;
    }
    entries.push({ item, index, token: formatRefToken(fullRefLabel(item)) });
  });
  entries.sort((a, b) => b.token.length - a.token.length || a.index - b.index);
  const out: InlineRefSpan<T>[] = [];
  for (let i = text.indexOf('@'); i >= 0; i = text.indexOf('@', i + 1)) {
    if (!sigilLeads(text, i)) continue;
    const hit = entries.find(e => {
      if (!text.startsWith(e.token, i)) return false;
      if (e.token.startsWith('@[')) return true;
      return !continuesToken(e.token, text.slice(i + e.token.length));
    });
    if (hit) {
      out.push({ start: i, end: i + hit.token.length, token: hit.token, item: hit.item, index: hit.index });
      i += hit.token.length - 1;
    }
  }
  return out;
}

// Upgrade already-inserted short inline tokens in `text` when adding a new file creates a basename collision
// (e.g. `@index.ts` -> `@a/index.ts` when `src/b/index.ts` is inserted), shifting tracked offsets cleanly.
export function reconcileInlineTokens(
  text: string,
  prevItems: readonly Draft[],
  nextItems: readonly Draft[],
  offsets: readonly number[] = [],
): { text: string; offsets: number[] } {
  if (!prevItems.length || !text.includes('@')) return { text, offsets: [...offsets] };
  const prevShort = disambiguatedPaths(prevItems);
  const nextShort = disambiguatedPaths(nextItems);
  const upgrades = new Map<string, string>();
  for (const item of prevItems) {
    if (!isPathBearing(item)) continue;
    const key = filePathKey(item);
    const prevName = prevShort.get(key);
    const nextName = nextShort.get(key);
    if (!prevName || !nextName || prevName === nextName) continue;
    const oldTok = formatRefToken(item.kind === 'selection' ? `${prevName} ${lineRangeLabel(item.startLine, item.endLine)}` : prevName);
    const newTok = formatRefToken(item.kind === 'selection' ? `${nextName} ${lineRangeLabel(item.startLine, item.endLine)}` : nextName);
    if (oldTok !== newTok) upgrades.set(`${draftIdentity(item)}\n${oldTok}`, newTok);
  }
  if (!upgrades.size) return { text, offsets: [...offsets] };
  const spans = findInlineRefs(text, prevItems);
  let nextText = text;
  const nextOffsets = [...offsets];
  for (let i = spans.length - 1; i >= 0; i--) {
    const s = spans[i]!;
    const replacement = upgrades.get(`${draftIdentity(s.item)}\n${s.token}`);
    if (!replacement) continue;
    nextText = nextText.slice(0, s.start) + replacement + nextText.slice(s.end);
    const delta = replacement.length - (s.end - s.start);
    for (let j = 0; j < nextOffsets.length; j++) {
      if (nextOffsets[j]! >= s.end) nextOffsets[j]! += delta;
      else if (nextOffsets[j]! > s.start) nextOffsets[j] = s.start + replacement.length;
    }
  }
  return { text: nextText, offsets: nextOffsets };
}

// Indices in `items` that appear at least once as an inline reference in `text`
export function referencedIndices(text: string, items: readonly (Draft | Attachment)[]): Set<number> {
  const set = new Set<number>();
  for (const span of findInlineRefs(text, items)) set.add(span.index);
  return set;
}

// Unified composer / user-message marks combining inline references, /commands, and @summons without overlap.
// Every mark's `name` omits its leading sigil so `markRoom(text, marks, i)` keeps exact geometry (`start + name.length + 1 === end`).
export interface UnifiedMark extends CommandMark {
  kind: 'command' | 'summon' | 'reference';
  refIndex?: number;
  token?: string;
}

export function allPromptMarks<T extends Draft | Attachment>(
  commands: readonly SlashCommand[],
  summons: readonly string[],
  refs: readonly InlineRefSpan<T>[],
  text: string,
): UnifiedMark[] {
  const base = promptMarks(commands, summons, text);
  const refMarks: UnifiedMark[] = refs.map(r => ({
    start: r.start,
    name: r.token.slice(1),
    sigil: '@',
    kind: 'reference',
    refIndex: r.index,
    token: r.token,
  }));
  if (!refMarks.length) {
    return base.map(m => ({ ...m, kind: m.sigil === '@' ? 'summon' : 'command' }));
  }
  // An explicit inline reference owns its character span over generic command/summon scans
  const freeBase: UnifiedMark[] = base
    .filter(m => {
      const mEnd = m.start + m.name.length + 1;
      return !refs.some(r => m.start < r.end && mEnd > r.start);
    })
    .map(m => ({ ...m, kind: m.sigil === '@' ? 'summon' : 'command' }));
  return [...refMarks, ...freeBase].sort((a, b) => a.start - b.start);
}

// Insert an inline token at `[offset, replaceEnd)`, padding spaces cleanly around adjacent words
export function insertTokenAt(
  text: string,
  offset: number,
  token: string,
  replaceEnd = offset,
): { text: string; caret: number; start: number; end: number } {
  const clampedStart = Math.max(0, Math.min(offset, text.length));
  const clampedEnd = Math.max(clampedStart, Math.min(replaceEnd, text.length));
  const before = text.slice(0, clampedStart);
  const after = text.slice(clampedEnd);
  const lead = before.length > 0 && !sigilLeads(before, before.length) ? ' ' : '';
  const trail = after.length === 0 || !/^\s/.test(after) ? ' ' : '';
  const start = before.length + lead.length;
  const end = start + token.length;
  const next = `${before}${lead}${token}${trail}${after}`;
  const caret = end + (trail ? 1 : after.startsWith(' ') ? 1 : 0);
  return { text: next, caret, start, end };
}

// Remove an inline reference span cleanly, collapsing any double horizontal space left behind
export function removeSpanAt(text: string, start: number, end: number): { text: string; caret: number } {
  let before = text.slice(0, start);
  let after = text.slice(end);
  if (before.endsWith(' ') && after.startsWith(' ')) {
    after = after.slice(1);
  } else if (before.length === 0 && after.startsWith(' ')) {
    after = after.slice(1);
  } else if (before.endsWith('\n') && after.startsWith(' ')) {
    after = after.slice(1);
  } else if (after.length === 0 && before.endsWith(' ')) {
    before = before.slice(0, -1);
  }
  return { text: before + after, caret: before.length };
}

// Move an inline reference span to another character offset in the same text (for drag-to-reorder)
export function moveSpanTo(
  text: string,
  span: { start: number; end: number; token: string },
  targetOffset: number,
): { text: string; caret: number } {
  if (targetOffset >= span.start && targetOffset <= span.end) {
    return { text, caret: span.end };
  }
  const removed = removeSpanAt(text, span.start, span.end);
  const delta = text.length - removed.text.length;
  const adjusted = targetOffset > span.end ? Math.max(0, targetOffset - delta) : Math.min(targetOffset, removed.text.length);
  const inserted = insertTokenAt(removed.text, adjusted, span.token);
  return { text: inserted.text, caret: inserted.caret };
}

export interface TextSpan {
  start: number;
  end: number;
}

// Find an atomic pill span (`@ref` or `/skill`) affected by keyboard navigation / deletion / move-to-tray
export function adjacentRef<T extends TextSpan>(
  spans: readonly T[],
  caret: number,
  selEnd: number,
  mode: 'before' | 'after' | 'touching',
): T | undefined {
  const collapsed = caret === selEnd;
  if (mode === 'before') {
    if (!collapsed) return undefined;
    return spans.find(s => caret > s.start && caret <= s.end);
  }
  if (mode === 'after') {
    if (!collapsed) return undefined;
    return spans.find(s => caret >= s.start && caret < s.end);
  }
  // `touching`: caret at start/end/inside a pill, or a selection overlapping a pill
  return spans.find(s => (collapsed ? caret >= s.start && caret <= s.end : selEnd > s.start && caret < s.end));
}

// Keep a collapsed textarea caret strictly outside every atomic pill (`@ref` or `/skill`) so the cursor never lands
// inside an image thumbnail or token (via arrow keys, vertical movement, word jump, or mouse click).
export function snapCaret<T extends TextSpan>(
  spans: readonly T[],
  pos: number,
  prevPos?: number,
): number {
  const inside = spans.find(s => pos > s.start && pos < s.end);
  if (!inside) return pos;
  if (prevPos === inside.end) return inside.start;
  if (prevPos === inside.start) return inside.end;
  return pos - inside.start < inside.end - pos ? inside.start : inside.end;
}

// Expand a non-collapsed selection so deletion or copy never splits an atomic pill in half
export function expandSelectionOverRefs<T extends TextSpan>(
  spans: readonly T[],
  start: number,
  end: number,
): { start: number; end: number; spans: T[] } {
  let lo = start;
  let hi = end;
  const hit: T[] = [];
  for (const s of spans) {
    if (s.end > lo && s.start < hi) {
      if (s.start < lo) lo = s.start;
      if (s.end > hi) hi = s.end;
      hit.push(s);
    }
  }
  return { start: lo, end: hi, spans: hit };
}

// True when a sigil token under the caret belongs to an already-bound atomic pill rather than a live query
export function isBoundRefToken<T extends TextSpan>(
  spans: readonly T[],
  spanStart: number,
  caret: number,
): boolean {
  return spans.some(s => s.start === spanStart && caret > s.start && caret <= s.end);
}

// Merge copied text + its backing Draft payloads into a destination composer at `[selStart, selEnd)`,
// renaming colliding pasted images (`@img1` -> `@img2`), disambiguating colliding file basenames across
// both existing and pasted text, and padding boundary spaces only where a bare pill would otherwise fuse.
export function prepareInlinePaste(
  existingText: string,
  existingInline: readonly Draft[],
  existingTray: readonly Draft[],
  pastedText: string,
  pastedDrafts: readonly Draft[],
  selStart: number,
  selEnd: number,
): { text: string; caret: number; inline: Draft[] } {
  const prevAll = [...existingInline, ...existingTray];
  const pastedSpans = findInlineRefs(pastedText, pastedDrafts);
  const renamed = assignUniqueImageNames(pastedDrafts, prevAll);
  let nextInline: Draft[] = [...existingInline];
  for (const d of renamed) nextInline = upsertDraft(nextInline, d);
  const nextAll = [...nextInline, ...existingTray];

  const reconciled = reconcileInlineTokens(existingText, prevAll, nextAll, [selStart, selEnd]);
  const [lo, hi] = reconciled.offsets as [number, number];

  let nextPaste = pastedText;
  for (let i = pastedSpans.length - 1; i >= 0; i--) {
    const s = pastedSpans[i]!;
    const mapped = renamed[s.index];
    if (!mapped) continue;
    const newTok = draftToken(mapped, nextAll);
    if (newTok !== s.token) {
      nextPaste = nextPaste.slice(0, s.start) + newTok + nextPaste.slice(s.end);
    }
  }

  const before = reconciled.text.slice(0, lo);
  const after = reconciled.text.slice(hi);
  const existingSpans = findInlineRefs(reconciled.text, nextAll);
  const flushBefore = existingSpans.some(s => !s.token.startsWith('@[') && s.end === lo);
  const lead = flushBefore && nextPaste.length > 0 && !/^\s/.test(nextPaste) ? ' ' : '';
  const pastedEndSpans = findInlineRefs(nextPaste, nextAll);
  const endsWithBarePill = pastedEndSpans.some(s => !s.token.startsWith('@[') && s.end === nextPaste.length);
  const flushAfter = existingSpans.some(s => s.start === hi);
  const needsTrail = (endsWithBarePill && after.length > 0 && continuesToken(nextPaste, after))
    || (flushAfter && nextPaste.length > 0 && !sigilLeads(nextPaste, nextPaste.length));
  const trail = needsTrail ? ' ' : '';
  const inserted = `${lead}${nextPaste}${trail}`;
  return {
    text: before + inserted + after,
    caret: before.length + lead.length + nextPaste.length,
    inline: nextInline,
  };
}

// Compute boundary-safe padding when typing or pasting plain text flush against an atomic pill (`|@img1` or `@img1|`).
// Returns `undefined` when native insertion already preserves every surrounding pill boundary.
export function padPlainInsert(
  atomicSpans: readonly TextSpan[],
  bareRefSpans: readonly InlineRefSpan<Draft | Attachment>[],
  inserted: string,
  selStart: number,
  selEnd: number,
): { text: string; caretDelta: number } | undefined {
  if (!inserted) return undefined;
  const beforeRef = bareRefSpans.find(s => !s.token.startsWith('@[') && s.end === selStart);
  const lead = beforeRef && continuesToken(beforeRef.token, inserted) ? ' ' : '';
  const afterAtomic = atomicSpans.some(s => s.start === selEnd);
  const trail = afterAtomic && !sigilLeads(inserted, inserted.length) ? ' ' : '';
  if (!lead && !trail) return undefined;
  return { text: `${lead}${inserted}${trail}`, caretDelta: lead.length + inserted.length };
}

// Whether deleting the single space at `pos` would fuse a preceding non-lead character onto an atomic pill (`together @img1` -> `together@img1`)
export function isPillGuardSpace(
  text: string,
  atomicSpans: readonly TextSpan[],
  bareRefSpans: readonly InlineRefSpan<Draft | Attachment>[],
  spacePos: number,
): boolean {
  if (spacePos < 0 || spacePos >= text.length || text[spacePos] !== ' ') return false;
  if (atomicSpans.some(s => s.start === spacePos + 1) && !sigilLeads(text, spacePos)) return true;
  const prevBare = bareRefSpans.find(s => !s.token.startsWith('@[') && s.end === spacePos);
  if (prevBare && continuesToken(prevBare.token, text.slice(spacePos + 1))) return true;
  const prevCmd = atomicSpans.find(s => s.end === spacePos && text[s.start] === '/');
  if (prevCmd && spacePos + 1 < text.length && !/^\s/.test(text.slice(spacePos + 1))) return true;
  return false;
}

// Deduplicated inline drafts currently present in `text`, in order of first appearance
export function activeInlineDrafts(text: string, inline: readonly Draft[]): Draft[] {
  const spans = findInlineRefs(text, inline);
  const seen = new Set<string>();
  const out: Draft[] = [];
  for (const s of spans) {
    const id = draftIdentity(s.item);
    if (!seen.has(id)) {
      seen.add(id);
      out.push(s.item);
    }
  }
  return out;
}

// Combine active inline drafts + top-tray drafts into one deduplicated attachment list for `onSend`
export function combineDraftsForSend(text: string, inline: readonly Draft[], tray: readonly Draft[]): Draft[] {
  const out = activeInlineDrafts(text, inline);
  const seen = new Set(out.map(draftIdentity));
  for (const d of tray) {
    const id = draftIdentity(d);
    if (!seen.has(id)) {
      seen.add(id);
      out.push(d);
    }
  }
  return out;
}

// Append a draft to a list only if no draft with the same identity is already present
export function upsertDraft(list: readonly Draft[], next: Draft): Draft[] {
  const id = draftIdentity(next);
  const idx = list.findIndex(d => draftIdentity(d) === id);
  if (idx >= 0) return list.map((d, i) => (i === idx ? next : d));
  return [...list, next];
}

// Auto-generated OS screenshot names (with spaces/timestamps) and prior `imgN` aliases collapse to compact `imgN`
const AUTO_SCREENSHOT = /^(?:Screenshot|Screen Shot|CleanShot|截屏)\s+\d{4}/i;
const AUTO_IMG_ALIAS = /^img\d+$/i;

// Disambiguate a name colliding with `usedTokens` (case-insensitive) by incrementing `imgN` for auto names
// or inserting `-2`, `-3`, ... before any extension for user-named images
function disambiguateName(base: string | undefined, usedTokens: ReadonlySet<string>): string {
  if (!base || !base.trim() || AUTO_SCREENSHOT.test(base.trim()) || AUTO_IMG_ALIAS.test(base.trim())) {
    for (let n = 1; ; n++) {
      const candidate = `img${n}`;
      if (!usedTokens.has(formatRefToken(candidate).toLowerCase())) return candidate;
    }
  }
  const clean = base.trim();
  if (!usedTokens.has(formatRefToken(clean).toLowerCase())) return clean;
  const dot = clean.lastIndexOf('.');
  const stem = dot > 0 ? clean.slice(0, dot) : clean;
  const ext = dot > 0 ? clean.slice(dot) : '';
  for (let n = 2; ; n++) {
    const candidate = `${stem}-${n}${ext}`;
    if (!usedTokens.has(formatRefToken(candidate).toLowerCase())) return candidate;
  }
}

// Give unnamed clipboard images compact distinct names (`img1`, `img2`, ...) and resolve duplicate image names
// against existing tray/inline drafts so each inline image gets a tight cropped preview box and unambiguous token.
export function assignUniqueImageNames(incoming: readonly Draft[], existing: readonly Draft[]): Draft[] {
  const used = new Set<string>();
  const identities = new Map<string, string>();
  for (const d of existing) {
    const tok = draftToken(d).toLowerCase();
    used.add(tok);
    identities.set(tok, draftIdentity(d));
  }
  return incoming.map(d => {
    if (d.kind !== 'image') {
      used.add(draftToken(d).toLowerCase());
      return d;
    }
    const id = draftIdentity(d);
    const keepName = d.name?.trim() && !AUTO_SCREENSHOT.test(d.name.trim());
    const curTok = keepName ? draftToken(d).toLowerCase() : undefined;
    if (curTok && (!used.has(curTok) || identities.get(curTok) === id)) {
      used.add(curTok);
      identities.set(curTok, id);
      return d;
    }
    const name = disambiguateName(d.name, used);
    const next: Draft = { ...d, name };
    const tok = draftToken(next).toLowerCase();
    used.add(tok);
    identities.set(tok, id);
    return next;
  });
}

// Ensure a single draft has a non-colliding inline token before inserting into text
export function ensureDistinctDraft(draft: Draft, existing: readonly Draft[]): Draft {
  return assignUniqueImageNames([draft], existing)[0]!;
}

// Prefix any staged top-tray skills that are not already present inline as `/skill` command marks
export function prependStagedSkills(text: string, skills: readonly string[], commands: readonly SlashCommand[] = []): string {
  if (!skills.length) return text;
  const inline = new Set(commandMarks(commands, text).map(m => m.name));
  const missing: string[] = [];
  for (const name of skills) {
    if (!name || inline.has(name) || missing.includes(name)) continue;
    missing.push(name);
  }
  if (!missing.length) return text;
  const prefix = missing.map(s => `/${s}`).join(' ');
  return text ? `${prefix} ${text}` : prefix;
}

// Concise preview text for the @ picker preview strip and InlineRefPopover
export function draftPreview(a: Draft | Attachment): string | undefined {
  switch (a.kind) {
    case 'selection':
      return 'text' in a ? a.text.trim().slice(0, 320) : `${a.uri}#L${a.startLine}-${a.endLine}`;
    case 'text': {
      const parts: string[] = [];
      if (a.context?.comment) parts.push(a.context.comment.trim());
      if ('text' in a && a.text.trim()) parts.push(a.text.trim().slice(0, 320));
      else if (a.context?.uri) parts.push(a.context.uri);
      return parts.filter(Boolean).join('\n') || undefined;
    }
    case 'quote':
      return [a.text.trim().slice(0, 240), a.comment?.trim()].filter(Boolean).join('\n— ') || undefined;
    case 'file':
      return a.uri;
    case 'image':
      return a.name ?? a.mimeType;
  }
}

// Compact secondary subtitle describing a draft/attachment's origin
export function draftSubtitle(a: Draft | Attachment): string | undefined {
  switch (a.kind) {
    case 'selection':
      return `${a.name} ${lineRangeLabel(a.startLine, a.endLine)}`;
    case 'text':
      return a.context ? a.context.sourceName : undefined;
    case 'file':
      return a.name;
    case 'quote':
      return a.comment ? a.comment.slice(0, 80) : undefined;
    case 'image':
      return a.mimeType;
  }
}
