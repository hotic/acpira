// Structured clipboard bridge for inline references (`@file`, `@img1`, `@[selection]`, `@[Quote: ...]`, plugin entities).
// Writes clean `text/plain` for external apps, attempts a custom MIME flavor for cross-window paste, and keeps an
// in-memory fallback matched strictly by exact `text/plain` equality so WKWebView (which strips custom pasteboard
// types) still preserves inline drafts across composers, sessions, and sent messages in the same window.

import { MAX_IMAGE_BYTES, MAX_TEXT_BYTES, imageMimeOf } from '@acpira/shared/attachments';
import type { Attachment, Draft } from '@acpira/shared/transcript';

export const INLINE_CLIPBOARD_MIME = 'application/x-acpira-inline-refs';

export type InlineClipboardEntry =
  | { kind: 'draft'; draft: Draft }
  | { kind: 'blob'; attachment: Extract<Attachment, { kind: 'image' | 'text' | 'selection' }>; url: string };

export interface InlineClipboardPayload {
  plain: string;
  entries: InlineClipboardEntry[];
}

// Last in-window copy containing inline references; matched only when pasted `text/plain` equals `plain` verbatim.
let remembered: InlineClipboardPayload | null = null;

export function isDraftShape(v: unknown): v is Draft {
  if (!v || typeof v !== 'object') return false;
  const o = v as Record<string, unknown>;
  switch (o.kind) {
    case 'file': return typeof o.uri === 'string' && typeof o.name === 'string';
    case 'text': return typeof o.name === 'string' && typeof o.text === 'string';
    case 'selection': return typeof o.uri === 'string' && typeof o.name === 'string' && typeof o.startLine === 'number' && typeof o.endLine === 'number' && typeof o.text === 'string';
    case 'image': return typeof o.mimeType === 'string' && typeof o.data === 'string';
    case 'quote': return typeof o.text === 'string';
    default: return false;
  }
}

export function attachmentToClipboardEntry(
  item: Draft | Attachment,
  blobUrl?: (blob: string) => string,
): InlineClipboardEntry | undefined {
  if (isDraftShape(item)) return { kind: 'draft', draft: item };
  if (item.kind === 'file') return { kind: 'draft', draft: { kind: 'file', uri: item.uri, name: item.name } };
  if (item.blob && blobUrl) {
    return { kind: 'blob', attachment: item, url: blobUrl(item.blob) };
  }
  return undefined;
}

export function writeInlineClipboard(dt: DataTransfer | null, plain: string, entries: InlineClipboardEntry[]): void {
  if (!plain || !entries.length) return;
  remembered = { plain, entries };
  if (!dt) return;
  dt.setData('text/plain', plain);
  // Only serialize inline drafts (blobs are resolved within the running window)
  const drafts = entries
    .filter((e): e is Extract<InlineClipboardEntry, { kind: 'draft' }> => e.kind === 'draft')
    .map(e => e.draft);
  if (drafts.length === entries.length) {
    try {
      const json = JSON.stringify({ plain, drafts });
      // Guard against blowing up the pasteboard with massive multi-megabyte JSON copies
      if (json.length <= 4 * 1024 * 1024) dt.setData(INLINE_CLIPBOARD_MIME, json);
    } catch {
      // Fall back to in-memory snapshot
    }
  }
}

export function readInlineClipboard(dt: DataTransfer | null): InlineClipboardPayload | undefined {
  if (!dt) return undefined;
  let raw = '';
  try { raw = dt.getData(INLINE_CLIPBOARD_MIME); } catch { raw = ''; }
  if (raw) {
    try {
      const parsed = JSON.parse(raw) as { plain?: unknown; drafts?: unknown };
      if (typeof parsed.plain === 'string' && Array.isArray(parsed.drafts)) {
        const drafts = parsed.drafts.filter(isDraftShape);
        if (drafts.length) {
          return { plain: parsed.plain, entries: drafts.map(draft => ({ kind: 'draft', draft })) };
        }
      }
    } catch {
      // Ignore malformed external payload
    }
  }
  const plain = dt.getData('text/plain');
  if (remembered && plain && plain === remembered.plain) {
    return remembered;
  }
  return undefined;
}

// Resolve all entries synchronously when every item is already an in-memory Draft
export function syncDraftsOf(entries: readonly InlineClipboardEntry[]): Draft[] | undefined {
  const out: Draft[] = [];
  for (const e of entries) {
    if (e.kind !== 'draft') return undefined;
    out.push(e.draft);
  }
  return out;
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

// Resolve a mix of direct drafts and staged transcript blobs (from copied sent messages) into Drafts
export async function resolveClipboardEntries(entries: readonly InlineClipboardEntry[]): Promise<Draft[]> {
  const out: Draft[] = [];
  for (const e of entries) {
    if (e.kind === 'draft') {
      out.push(e.draft);
      continue;
    }
    try {
      const res = await fetch(e.url);
      if (!res.ok) continue;
      if (e.attachment.kind === 'image') {
        const buf = new Uint8Array(await res.arrayBuffer());
        if (buf.byteLength > MAX_IMAGE_BYTES) continue;
        const mimeType = e.attachment.mimeType || imageMimeOf(e.attachment.name ?? '') || 'image/png';
        out.push({ kind: 'image', mimeType, data: bytesToBase64(buf), name: e.attachment.name });
      } else if (e.attachment.kind === 'text') {
        const text = await res.text();
        if (text.length > MAX_TEXT_BYTES) continue;
        out.push({ kind: 'text', name: e.attachment.name, text, context: e.attachment.context });
      } else if (e.attachment.kind === 'selection') {
        const text = await res.text();
        if (text.length > MAX_TEXT_BYTES) continue;
        out.push({
          kind: 'selection',
          uri: e.attachment.uri,
          name: e.attachment.name,
          startLine: e.attachment.startLine,
          endLine: e.attachment.endLine,
          text,
        });
      }
    } catch {
      // Skip unreadable blob rather than failing the whole paste
    }
  }
  return out;
}
