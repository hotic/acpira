import { useCallback, useRef, useSyncExternalStore } from 'react';
import type { HostMsg, WebviewMsg } from '@acpira/shared/protocol';
import type { MsgKey } from '@acpira/shared/i18n/core';
import { parseRemoteFolder, type ConnectionOp, type ConnectionState, type ConnectionView, type InboundPeer, type RemoteDirEntry, type SshHost } from '@acpira/shared/remote';
import { vscodeApi } from '../vscodeApi';

// SSH hosts (docs/dev/remote.md) as the pages see them. Pages that offer remote folders (the desktop app, the browser
// harness) ask for the list on start and again whenever the engine comes back; the engine answers with the whole list and
// pushes it again on every change. Until it answers (an engine without the feature never does) the list is undefined and
// nothing about hosts shows

type RemoteReply = Extract<HostMsg, { type: 'connections' | 'sshHosts' | 'remoteDir' }>;

/** A connection state in words (the settings page's dot label, the column's tooltip) */
export const CONNECTION_STATE_NAME: Record<ConnectionState, MsgKey> = {
  off: 'connections.state.off', connecting: 'connections.state.connecting', connected: 'connections.state.connected', error: 'connections.state.error',
};

const post = (m: WebviewMsg) => vscodeApi().postMessage(m);

let connections: ConnectionView[] | undefined;
// The computers reaching this one over SSH; one array for as long as the list holds the same peers, so a host's RTT push
// re-renders nothing that reads it
const NO_PEERS: readonly InboundPeer[] = [];
let inbound: readonly InboundPeer[] = NO_PEERS;
const listeners = new Set<() => void>();
const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l); }; };
const noopSubscribe = () => () => {};
const undefinedSnapshot = () => undefined;

export interface RemoteHostTarget {
  alias: string;
  address?: string;
}

// Derived snapshots cached at module level so RTT pings only notify subscribers whose selected slice actually changed.
let hostLocalAgentsKey = '[]';
let remoteHostTargets: readonly RemoteHostTarget[] | undefined;

function refreshDerivedSnapshots(next: ConnectionView[] | undefined) {
  const nextKey = JSON.stringify((next ?? []).filter(c => c.localAgents).map(c => [c.alias, c.localAgents]));
  if (nextKey !== hostLocalAgentsKey) hostLocalAgentsKey = nextKey;

  if (!next) {
    remoteHostTargets = undefined;
    return;
  }
  const sameTargets = remoteHostTargets !== undefined
    && remoteHostTargets.length === next.length
    && remoteHostTargets.every((t, i) => t.alias === next[i]!.alias && t.address === next[i]!.address);
  if (!sameTargets) {
    remoteHostTargets = next.map(c => ({ alias: c.alias, address: c.address }));
  }
}

/** Read the latest host list imperatively without subscribing a component to RTT pushes. */
export function getConnections(): ConnectionView[] | undefined {
  return connections;
}

/** Subscribe imperatively to host list updates without re-rendering React on every RTT push. */
export function subscribeConnections(listener: () => void): () => void {
  return subscribe(listener);
}

/** Whether this page offers SSH hosts at all: the desktop app, and the harness (test/host-preview/shim.js) */
export function remoteOffered(): boolean {
  if (typeof window === 'undefined') return false;
  const env = window.__acpira;
  return env?.shell === 'desktop' || env?.remote === true;
}

/** Ask for the host list (and its pushes); App calls it on start and after every `init` (an engine that came back) */
export function watchConnections() {
  if (remoteOffered()) post({ type: 'connections' });
}

/** The latest host list; undefined until the engine answered (a server render, the suites' static markup, reads it too) */
const snapshot = () => connections;
export const useConnections = () => useSyncExternalStore(subscribe, snapshot, snapshot);

/** Whether the engine answered with its hosts yet; unchanged across every later push */
const knownSnapshot = () => connections !== undefined;
export const useHostsKnown = () => useSyncExternalStore(subscribe, knownSnapshot, knownSnapshot);

/** The computers reaching this one over SSH right now (the foot's host card) */
const inboundSnapshot = () => inbound;
export const useInbound = () => useSyncExternalStore(subscribe, inboundSnapshot, inboundSnapshot);

/** Serialized per-host `localAgents` overrides; unchanged across SSH RTT pings. */
const hostLocalAgentsSnapshot = () => hostLocalAgentsKey;
export const useHostLocalAgentsKey = () => useSyncExternalStore(subscribe, hostLocalAgentsSnapshot, hostLocalAgentsSnapshot);

/** Host aliases and addresses for menus; ignores RTT and state transitions, and skips subscribing when disabled. */
const remoteHostTargetsSnapshot = () => remoteHostTargets;
export function useRemoteHostTargets(enabled = true): readonly RemoteHostTarget[] | undefined {
  return useSyncExternalStore(
    enabled ? subscribe : noopSubscribe,
    enabled ? remoteHostTargetsSnapshot : undefinedSnapshot,
    enabled ? remoteHostTargetsSnapshot : undefinedSnapshot,
  );
}

/** One host by alias; undefined while the list is not in or does not hold it. Skips subscribing when alias is undefined. */
export function useConnection(alias: string | undefined): ConnectionView | undefined {
  const get = useCallback(() => (alias === undefined ? undefined : connections?.find(c => c.alias === alias)), [alias]);
  return useSyncExternalStore(alias === undefined ? noopSubscribe : subscribe, get, get);
}

/** The host of a folder written `ssh://<alias>/<path>`, when the folder is one. Ignores RTT-only changes. */
export function useFolderHost(folder: string | undefined): { alias: string; view?: ConnectionView } | undefined {
  const remote = folder ? parseRemoteFolder(folder) : undefined;
  const alias = remote?.alias;
  const cached = useRef<{ alias: string; view?: ConnectionView } | undefined>(undefined);
  const get = useCallback(() => {
    if (alias === undefined) return undefined;
    const view = connections?.find(c => c.alias === alias);
    const prev = cached.current;
    if (
      prev
      && prev.alias === alias
      && Boolean(prev.view) === Boolean(view)
      && prev.view?.state === view?.state
      && prev.view?.error?.message === view?.error?.message
    ) {
      return prev;
    }
    const next = { alias, view };
    cached.current = next;
    return next;
  }, [alias]);
  return useSyncExternalStore(alias === undefined ? noopSubscribe : subscribe, get, get);
}

/** Every op answers with a pushed list; a failure also shows the engine's toast */
export function connectionOp(op: ConnectionOp) {
  post({ type: 'connectionOp', op });
}

/** A folder of a host joins the project list, or leaves it */
export function remoteProjectOp(op: 'addProject' | 'removeProject', cwd: string) {
  post({ type: 'categoryOp', op, cwd });
}

// The ~/.ssh/config hosts: one reply answers every caller waiting on it. Reading the file is local and quick
const HOSTS_TIMEOUT = 15000;
export interface SshHostList { hosts: SshHost[]; error?: string }
let hostWaits: ((r: SshHostList) => void)[] = [];
export function listSshHosts(): Promise<SshHostList> {
  return new Promise(resolve => {
    const wait = (r: SshHostList) => resolve(r);
    hostWaits.push(wait);
    setTimeout(() => {
      if (!hostWaits.includes(wait)) return;
      hostWaits = hostWaits.filter(w => w !== wait);
      resolve({ hosts: [], error: 'timeout' });
    }, HOSTS_TIMEOUT);
    if (hostWaits.length === 1) post({ type: 'sshHosts' });
  });
}

// A folder of a host for the folder picker. The engine connects first when it has to (up to a minute), so the wait is longer
const DIR_TIMEOUT = 75000;
export interface RemoteListing { path: string; entries: RemoteDirEntry[]; error?: string }
let dirSeq = 0;
const dirWaits = new Map<number, (r: RemoteListing) => void>();
export function browseRemote(alias: string, path?: string): Promise<RemoteListing> {
  return new Promise(resolve => {
    const seq = ++dirSeq;
    dirWaits.set(seq, resolve);
    setTimeout(() => { if (dirWaits.delete(seq)) resolve({ path: path ?? '', entries: [], error: 'timeout' }); }, DIR_TIMEOUT);
    post({ type: 'remoteDir', alias, ...(path !== undefined ? { path } : {}), seq });
  });
}

/** App's message switch hands every SSH host reply here */
export function deliverRemote(m: RemoteReply) {
  switch (m.type) {
    case 'connections':
      connections = m.connections;
      if (JSON.stringify(m.inbound ?? NO_PEERS) !== JSON.stringify(inbound)) inbound = m.inbound ?? NO_PEERS;
      refreshDerivedSnapshots(m.connections);
      for (const l of listeners) l();
      break;
    case 'sshHosts': {
      const waits = hostWaits;
      hostWaits = [];
      for (const w of waits) w({ hosts: m.hosts, ...(m.error ? { error: m.error } : {}) });
      break;
    }
    case 'remoteDir': {
      const wait = dirWaits.get(m.seq);
      dirWaits.delete(m.seq);
      wait?.({ path: m.path, entries: m.entries, ...(m.error ? { error: m.error } : {}) });
      break;
    }
  }
}
