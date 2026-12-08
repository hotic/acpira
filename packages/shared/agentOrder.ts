import type { AgentId, AgentInfo } from './transcript';
import { parseRemoteFolder } from './remote';

// acpira.agentOrder / acpira.disabledAgents: the order every agent list follows and the agents kept out of the new-session entry points
export interface AgentPrefs {
  order: AgentId[];
  disabled: AgentId[];
}

// Listed ids first in their saved order, the rest (new built-ins, fresh custom agents) keep registry order after them.
// Disabled agents are flagged, never dropped: history, settings and running sessions still need them
export function arrangeAgents<A extends AgentInfo>(list: A[], prefs: AgentPrefs): A[] {
  const rank = new Map(prefs.order.map((id, i) => [id, i]));
  const off = new Set(prefs.disabled);
  const key = (a: A, i: number) => [rank.get(a.id) ?? prefs.order.length, i] as const;
  return list
    .map((a, i) => ({ a: off.has(a.id) ? { ...a, disabled: true } : a, k: key(a, i) }))
    .sort((x, y) => x.k[0] - y.k[0] || x.k[1] - y.k[1])
    .map(x => x.a);
}

// Agents a new-session entry point offers (the plus menu, the default agent picker): switched on and installed. One whose
// CLI is missing counts as off wherever it would be offered and comes back by itself once the CLI is found, so a fresh
// install lists only what the machine has; not probed yet (`available` undefined) still counts as installed
export const launchable = (agents: AgentInfo[]) => agents.filter(a => !a.disabled && a.available !== false);

// Preserve the viewer's order and opt-outs. A host-run agent must also be offered by the executing host.
// The connection's list applies even to local-run sessions; older engines only list agents on a host-owned view.
export function agentsForFolder(agents: AgentInfo[], cwd: string | undefined, host: AgentInfo[] | undefined, localOnSsh: readonly AgentId[] = [], hostOffers?: readonly AgentId[]): AgentInfo[] {
  if (!cwd || !parseRemoteFolder(cwd)) return agents;
  return agents.map(a => {
    if (localOnSsh.includes(a.id)) return a;
    const remote = host?.find(r => r.id === a.id);
    return {
      ...(remote ?? a),
      available: hostOffers ? hostOffers.includes(a.id) : remote ? remote.available : host ? false : undefined,
      disabled: a.disabled || remote?.disabled,
    };
  });
}

// The configured default unless it was switched off or its CLI is missing; then the first enabled installed agent
// (the built-in one leads the registry, so a fresh install lands there). A missing default with nothing installed to
// take over stays, so its error card names it; a switched-off one gives way to any enabled agent.
// An id the list does not know stays as configured (a custom agent not probed yet)
export function pickDefaultAgent(agents: AgentInfo[], preferred: AgentId): AgentId {
  const own = agents.find(a => a.id === preferred);
  if (!own || (!own.disabled && own.available !== false)) return preferred;
  const open = agents.filter(a => !a.disabled);
  const installed = open.find(a => a.available !== false);
  return (installed ?? (own.disabled ? open[0] : undefined))?.id ?? preferred;
}

// Carry `preferred` into `targetCwd` only when the engine that will run it has its CLI: local folders and `localOnSsh`
// agents check this machine's list; an SSH folder on the currently connected host checks `host`; an unprobed SSH host
// returns undefined so that host's own engine picks an installed default instead of opening a missing-CLI error card.
export function pickFolderAgent(
  agents: AgentInfo[],
  preferred: AgentId,
  targetCwd: string | undefined,
  activeCwd: string | undefined,
  host: AgentInfo[] | undefined,
  localOnSsh: readonly AgentId[] = [],
  hostOffers?: readonly AgentId[],
): AgentId | undefined {
  const remote = targetCwd ? parseRemoteFolder(targetCwd) : undefined;
  if (!remote || localOnSsh.includes(preferred)) {
    return launchable(agents).some(a => a.id === preferred && a.available !== false) ? preferred : undefined;
  }
  const activeRemote = activeCwd ? parseRemoteFolder(activeCwd) : undefined;
  const registry = activeRemote?.alias === remote.alias ? host : undefined;
  if (!hostOffers && !registry) return undefined;
  const offered = launchable(agentsForFolder(agents, targetCwd, registry, localOnSsh, hostOffers));
  return (offered.find(a => a.id === preferred) ?? offered[0])?.id;
}

// Move one id to another position of the full visible list; the result is what agentOrder stores
export function moveAgent(ids: AgentId[], id: AgentId, to: number): AgentId[] {
  const from = ids.indexOf(id);
  if (from < 0) return ids;
  const next = ids.filter(x => x !== id);
  next.splice(Math.max(0, Math.min(next.length, to)), 0, id);
  return next;
}
