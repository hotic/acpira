import { useSyncExternalStore } from 'react';
import type { PluginMentionSource, PluginRowGroup } from '@acpira/shared/plugins';
import { reuse } from '@acpira/shared/reuse';

// External store for plugin-pushed workspace row groups (`HostMsg::PluginRows`).
// Reference reuse keeps unchanged groups stable across pushes so memoized rows skip re-rendering.

let groups: PluginRowGroup[] = [];
const listeners = new Set<() => void>();

export function setPluginRows(next: PluginRowGroup[]) {
  const reused = reuse(groups, next);
  if (reused === groups) return;
  groups = reused;
  for (const l of listeners) l();
}

export function getPluginRows(): PluginRowGroup[] {
  return groups;
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => { listeners.delete(l); };
};

export function usePluginRows(): PluginRowGroup[] {
  return useSyncExternalStore(subscribe, getPluginRows, getPluginRows);
}

// External store for plugin-pushed `@` mention sources (`HostMsg::PluginMentions`).
let mentionSources: PluginMentionSource[] = [];
const mentionListeners = new Set<() => void>();

export function setPluginMentions(next: PluginMentionSource[]) {
  const reused = reuse(mentionSources, next);
  if (reused === mentionSources) return;
  mentionSources = reused;
  for (const l of mentionListeners) l();
}

export function getPluginMentions(): PluginMentionSource[] {
  return mentionSources;
}

const subscribeMentions = (l: () => void) => {
  mentionListeners.add(l);
  return () => { mentionListeners.delete(l); };
};

export function usePluginMentions(): PluginMentionSource[] {
  return useSyncExternalStore(subscribeMentions, getPluginMentions, getPluginMentions);
}

// Match the engine's `normalize_folder` key so trailing separators never split a project group
export function normalizeFolderKey(folder: string): string {
  const trimmed = folder.trim();
  if (!trimmed || trimmed === '/') return trimmed;
  if (trimmed.length === 3 && trimmed[1] === ':' && (trimmed[2] === '/' || trimmed[2] === '\\')) return trimmed;
  return trimmed.replace(/[/\\]+$/, '');
}
