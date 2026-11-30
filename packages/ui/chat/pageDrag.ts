import type { DragEvent } from 'react';
import type { Draft } from '@acpira/shared/transcript';

// What a drag begun on the page (a session row, a Files tree row) carries to the composer. The desktop app's WKWebView
// lists "Files" in a page drag's types and may leave a custom format out of them, so the drag's drafts are kept here for
// the composer. The same drafts also ride in the DataTransfer, for a drop in another webview of the same host
const TYPE = 'application/x-acpira-drafts';
let carried: Draft[] | undefined;

// Clears a carry whose dragend never arrived (a source removed mid-drag) on the next press
if (typeof addEventListener === 'function') {
  const drop = () => { carried = undefined; };
  addEventListener('dragend', drop, true);
  addEventListener('pointerdown', drop, true);
}

// `text` is what a drop outside the composer receives (a terminal, an editor, another app); `uris` lets a file drag
// land like an Explorer one wherever a uri-list is read
export function carryDrafts(e: DragEvent, drafts: Draft[], text: string, uris?: string[]) {
  carried = drafts;
  e.dataTransfer.setData(TYPE, JSON.stringify(drafts));
  e.dataTransfer.setData('text/plain', text);
  if (uris?.length) e.dataTransfer.setData('text/uri-list', uris.join('\r\n'));
}

// Whether a drag over the composer carries page drafts; the payload itself is only readable on drop
export function carriesDrafts(dt: DataTransfer | null): boolean {
  return !!carried || !!dt?.types.includes(TYPE);
}

// The drafts a drop carries from the page, if it came from there
export function droppedDrafts(dt: DataTransfer | null): Draft[] | undefined {
  if (carried) return carried;
  const raw = dt?.types.includes(TYPE) ? dt.getData(TYPE) : '';
  if (!raw) return undefined;
  try {
    // Another page's drag: only file links (sessions, project entries) are taken, never payload a page could forge
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return undefined;
    return parsed.flatMap((d: { kind?: unknown; uri?: unknown; name?: unknown }) =>
      d?.kind === 'file' && typeof d.uri === 'string' && typeof d.name === 'string' ? [{ kind: 'file' as const, uri: d.uri, name: d.name }] : []);
  } catch {
    return undefined;
  }
}
