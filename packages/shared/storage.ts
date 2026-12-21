import type { AgentId } from './transcript';

// The settings page's Storage tab (mirror of rust/crates/acpira-shared/src/storage.rs): what the data directory holds,
// by owner, and the cleanups that are reviewed before they run. Sizes are file lengths in bytes, added up

// The usage bar's segments, in bar order. sessions: the records; attachments: their blob folders; agentLogs: the
// built-in agent's logs a record still drives; reclaimable: the leftovers the Clean leftovers review lists; other:
// everything else under the data root (exports, backups, caches, config, installed agents), size and place only
export type StorageSegmentKind = 'sessions' | 'attachments' | 'agentLogs' | 'reclaimable' | 'other';
export const STORAGE_SEGMENTS: readonly StorageSegmentKind[] = ['sessions', 'attachments', 'agentLogs', 'reclaimable', 'other'];

export interface StorageSegment {
  kind: StorageSegmentKind;
  bytes: number;
  // Sessions for the first three, items for reclaimable, entries for other
  count: number;
}

// One entry of the other segment: a top-level name under the data root and its size
export interface StorageEntry {
  name: string;
  path: string;
  bytes: number;
}

// Why a session cannot be picked for deletion or slimming: pinned by the user, a turn running here, or another window's
// engine drives it (its lease is held elsewhere, or this engine only mirrors it)
export type StorageBlock = 'pinned' | 'running' | 'elsewhere';

export interface StorageSession {
  id: string;
  title: string;
  agent: AgentId;
  cwd: string;
  updatedAt: string;
  // Record + attachments + the built-in agent's log
  bytes: number;
  // Subagent runs kept inside the record
  subagents?: number;
  blocked?: StorageBlock;
  // Open in this engine (a tab or the sidebar shows it): its transcript in memory would write the texts back, so it
  // cannot be slimmed until closed; deleting it is fine
  open?: boolean;
  // What slimming would free; only with the slim detail, absent when the record was not estimated
  slim?: number;
}

// agentLog: a built-in agent log no record drives; engineLog: the log of an engine that is not running; tempFiles:
// built-in agent scratch folders inactive for over 24 hours (recreated automatically if needed); blob: an attachment
// no record names; unreadable: a record that does not parse (hidden from the list); backup: a Shared tab backup older
// than 30 days nothing can put back; legacy: the old globalStorage copy a migration left behind; pluginFiles: an
// uninstalled plugin's folder, versions and compiled output, or versions nothing in effect uses; pluginData: an
// uninstalled plugin's data
export type StorageResidueKind = 'agentLog' | 'engineLog' | 'tempFiles' | 'blob' | 'unreadable' | 'backup' | 'legacy' | 'pluginFiles' | 'pluginData';
export const STORAGE_RESIDUE_KINDS: readonly StorageResidueKind[] = ['agentLog', 'engineLog', 'tempFiles', 'blob', 'unreadable', 'backup', 'legacy', 'pluginFiles', 'pluginData'];

export interface StorageResidue {
  // Stable across scans: the kind and the path
  id: string;
  kind: StorageResidueKind;
  path: string;
  bytes: number;
  modifiedAt: string;
  // Ticked when the review opens: only for leftovers nothing can miss (orphaned agent logs, stopped engines' logs)
  preselected: boolean;
}

// What a storage request adds to the overview: the session list (old sessions and slim reviews), the leftovers, the
// slimming estimates (with sessions)
export type StorageDetail = 'sessions' | 'residue' | 'slim';

export interface StorageView {
  root: string;
  total: number;
  segments: StorageSegment[];
  // Largest first
  other: StorageEntry[];
  scannedAt: string;
  sessions?: StorageSession[];
  residue?: StorageResidue[];
}

export type StorageAction =
  // Soft deletion, the same as the history list's: restorable for 30 s with restoreSessions
  | { kind: 'deleteSessions'; ids: string[] }
  | { kind: 'restoreSessions'; ids: string[] }
  | { kind: 'cleanResidue'; ids: string[] }
  // Drop whole-file diff texts from the records; cannot be undone
  | { kind: 'slimSessions'; ids: string[] }
  // The data root, or a path the view listed, in the OS file manager
  | { kind: 'reveal'; path?: string };

// What an action did: the ids it carried out, the ones it passed over and why (a translated sentence), bytes freed
export interface StorageOutcome {
  action: StorageAction['kind'];
  done: string[];
  skipped: { id: string; reason: string }[];
  freed: number;
}

// Decimal units, as Finder reads sizes (1 KB = 1000 bytes): whole numbers from 10 of a unit up, one decimal below
export function formatBytes(n: number, locale = 'en'): string {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'] as const;
  let v = Math.max(0, n);
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  // Rounding must not print 10.0 (9.96 of a unit) or 1000 (999.6 of a unit): the first goes whole, the second carries over
  if (i > 0 && v < 10 && Math.round(v * 10) / 10 >= 10) v = 10;
  if (v >= 999.5 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  const digits = i === 0 || v >= 10 ? 0 : 1;
  return `${new Intl.NumberFormat(locale, { minimumFractionDigits: digits, maximumFractionDigits: digits }).format(v)} ${units[i]}`;
}
