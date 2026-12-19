import { AgentInfo } from '../wire/Wire';
import { PairedComputer } from '../remote/Stores';
import { remoteAlias } from '../store/SessionLogic';
import { t } from '../store/L10n';
import { AppModel } from '../store/AppModel';

// Where a session's Acpira engine runs as the phone sees it (apps/ios Logic/RunLocation.swift,
// apps/android logic/RunLocation.kt): a paired computer directly, an SSH folder split across the paired computer and
// the SSH host, or an SSH host's own engine reached through the paired computer.

const SSH_LOCAL_FALLBACK: string[] = ['acpira', 'claude', 'antigravity', 'codex'];

/** Whether an agent on the directly connected engine can run there in an SSH folder (`remote.ts` `canRunHere`) */
export function canRunHere(agent: AgentInfo): boolean {
  return agent.sshLocal !== undefined ? agent.sshLocal : SSH_LOCAL_FALLBACK.includes(agent.id);
}

/** A paired computer's glyph from its `hw.model` (apps/android ui/Pairing.kt computerIcon) */
export function computerGlyph(model: string | undefined): string {
  if (model === undefined) return 'monitor';
  if (model.startsWith('MacBook')) return 'laptop';
  if (model.startsWith('Macmini')) return 'macMini';
  if (model.startsWith('iMac')) return 'monitor';
  if (model.startsWith('MacPro')) return 'pcCase';
  if (model.startsWith('Mac')) return 'laptop';
  return 'monitor';
}

export enum RunLocationKind {
  Direct,
  SshLocal,
  SshRemote
}

export class RunLocation {
  readonly kind: RunLocationKind;
  readonly host: string;
  readonly engineName: string | undefined;
  readonly icon: string;
  readonly via: string | undefined;
  readonly viaIcon: string;
  readonly canTakeOverLocal: boolean;

  constructor(
    kind: RunLocationKind,
    host: string,
    engineName: string | undefined,
    icon: string,
    via: string | undefined,
    viaIcon: string,
    canTakeOverLocal: boolean
  ) {
    this.kind = kind;
    this.host = host;
    this.engineName = engineName;
    this.icon = icon;
    this.via = via;
    this.viaIcon = viaIcon;
    this.canTakeOverLocal = canTakeOverLocal;
  }

  engine(): string {
    return this.engineName ?? t('session.runLocation.local');
  }

  summary(): string {
    if (this.kind === RunLocationKind.Direct) {
      return t('session.runLocation.remoteHint', new Map<string, string>([['host', this.engine()]]));
    }
    if (this.kind === RunLocationKind.SshLocal) {
      if (this.engineName !== undefined) {
        return t('session.runLocation.machineLocalHint',
          new Map<string, string>([['machine', this.engineName], ['host', this.host]]));
      }
      return t('session.runLocation.localHint', new Map<string, string>([['host', this.host]]));
    }
    return t('session.runLocation.remoteHint', new Map<string, string>([['host', this.host]]));
  }

  viaLine(): string | undefined {
    if (this.kind !== RunLocationKind.SshRemote || this.via === undefined) {
      return undefined;
    }
    return t('session.runLocation.via', new Map<string, string>([['machine', this.via]]));
  }

  takeOverLabel(): string {
    if (this.via !== undefined) {
      return t('session.takeOverOn', new Map<string, string>([['machine', this.via]]));
    }
    return t('session.takeOverLocal');
  }
}

/** The paired computer whose wire `model` follows */
export function connectedComputer(model: AppModel): PairedComputer | undefined {
  const pairing = model.pairing;
  if (pairing === undefined) {
    return undefined;
  }
  const cid = model.computer;
  if (cid !== undefined) {
    const found = pairing.computers.find((c: PairedComputer): boolean => c.id === cid);
    if (found !== undefined) {
      return found;
    }
  }
  return pairing.selected;
}

/** Resolves the run location for a session view or summary; undefined for non-SSH sessions without a paired computer */
export function resolveRunLocation(
  cwd: string,
  remoteRun: boolean,
  agent: string,
  agents: AgentInfo[],
  computer: PairedComputer | undefined
): RunLocation | undefined {
  const host = remoteAlias(cwd);
  const name = computer !== undefined && computer.name.length > 0 ? computer.name : undefined;
  const machineIcon = name !== undefined ? computerGlyph(computer?.model) : 'laptop';
  if (host !== undefined) {
    if (remoteRun) {
      const canTakeOver = agents.some((a: AgentInfo): boolean => a.id === agent && canRunHere(a));
      return new RunLocation(RunLocationKind.SshRemote, host, host, 'server', name, machineIcon, canTakeOver);
    }
    return new RunLocation(RunLocationKind.SshLocal, host, name, machineIcon, undefined, machineIcon, false);
  }
  if (name === undefined) {
    return undefined;
  }
  return new RunLocation(RunLocationKind.Direct, '', name, machineIcon, undefined, machineIcon, false);
}
