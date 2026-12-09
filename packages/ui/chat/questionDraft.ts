import { useSyncExternalStore } from 'react';
import type { ImageDraft } from '@acpira/shared/transcript';

export interface Pick {
  options: string[];
  other: boolean;
  text: string;
  images: ImageDraft[];
}

export const EMPTY_PICK: Pick = { options: [], other: false, text: '', images: [] };

interface Draft {
  picks: Record<string, Pick>;
  page: number;
  // A read belongs to the draft, even if the card unmounts before the bytes arrive.
  reading: symbol[];
}

const EMPTY: Draft = { picks: {}, page: 0, reading: [] };
// Webview memory only, like composer drafts. Bound the cache for cards withdrawn while out of view.
const MAX_DRAFTS = 32;
const drafts = new Map<string, Draft>();
const listeners = new Set<() => void>();
const subscribe = (notify: () => void) => { listeners.add(notify); return () => { listeners.delete(notify); }; };
const read = (key: string) => drafts.get(key) ?? EMPTY;

// Question block IDs repeat across sessions and can restart on reopen. Scope root cards to a turn and child cards to a node.
export function questionDraftKey(sessionId: string, blockId: string, owner: string | number): string {
  return `question:${JSON.stringify([sessionId, blockId, owner])}`;
}

export function useQuestionDraft(key: string): Draft {
  return useSyncExternalStore(subscribe, () => read(key), () => EMPTY);
}

export function updateQuestionDraft(key: string, change: (prev: Draft) => Draft): void {
  const prev = read(key);
  const next = change(prev);
  if (next === prev) return;
  drafts.delete(key);
  drafts.set(key, next);
  if (drafts.size > MAX_DRAFTS) drafts.delete(drafts.keys().next().value!);
  for (const notify of listeners) notify();
}

export function clearQuestionDraft(key: string): void {
  if (drafts.delete(key)) for (const notify of listeners) notify();
}
