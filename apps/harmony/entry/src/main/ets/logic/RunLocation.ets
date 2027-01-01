import { AgentInfo, RunDevice, SessionView } from '../wire/Wire';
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

/** Older engines may identify a saved copy only by its standby flag or read-only notice. */
export function sharedDevice(view: SessionView | undefined): RunDevice | undefined {
  if (view === undefined || view.runDevice !== undefined) return view?.runDevice;
  if (view.standbyCopy !== true && !(view.status === 'readonly' && view.errorNote?.key === 'host.sessionCopy')) return undefined;
  return { name: view.errorNote?.params?.['machine'] ?? '', state: 'snapshot' };
}

export interface WatchDraft {
  state: string;
  machine: string;
  canTakeOver: boolean;
}

/** A ready standby can promote on send, but a disk refresh between live frames does not grant control. */
export function watchDraft(view: SessionView | undefined): WatchDraft | undefined {
  if (view === undefined) return undefined;
  const idle = view.status === 'ready' && view.standbyCopy === true && view.runDevice?.state === 'snapshot';
  if (!idle && view.status !== 'readonly') return undefined;
  const device = sharedDevice(view);
  if (device === undefined) return undefined;
  return {
    state: device.state, machine: device.name.trim() || t('host.sessionCopyAnother'),
    canTakeOver: device.state !== 'disconnected' && (view.canTakeOver ?? idle)
  };
}

/** A native lock or an ordinary mirror has its own notice, separate from the watch toolbar. */
export function lockNotice(view: SessionView | undefined): boolean {
  if (view?.status === 'readonly') return sharedDevice(view) === undefined;
  return view?.status === 'error' && view.canTakeOver === true && view.runDevice?.state !== 'disconnected';
}

export function needsTakeOver(view: SessionView | undefined): boolean {
  return view?.status === 'readonly' || watchDraft(view) !== undefined || lockNotice(view);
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
  SshRemote,
  Shared
}

export class RunLocation {
  readonly kind: RunLocationKind;
  readonly host: string;
  readonly engineName: string | undefined;
  readonly icon: string;
  readonly via: string | undefined;
  readonly viaIcon: string;
  readonly canTakeOverLocal: boolean;
  readonly state: string;

  constructor(
    kind: RunLocationKind,
    host: string,
    engineName: string | undefined,
    icon: string,
    via: string | undefined,
    viaIcon: string,
    canTakeOverLocal: boolean,
    state: string = ''
  ) {
    this.kind = kind;
    this.host = host;
    this.engineName = engineName;
    this.icon = icon;
    this.via = via;
    this.viaIcon = viaIcon;
    this.canTakeOverLocal = canTakeOverLocal;
    this.state = state;
  }

  engine(): string {
    return this.engineName ?? t('session.runLocation.local');
  }

  summary(): string {
    if (this.kind === RunLocationKind.Shared) {
      const source = this.host.length > 0 && (this.state === 'live' || this.state === 'control') ?
        t('session.runLocation.machineLocalHint', new Map<string, string>([['machine', this.engine()], ['host', this.host]])) : this.engine();
      return source + t('common.metaSep') + t(`session.follow.${this.state}`);
    }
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
    if (this.via === undefined) {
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
  computer: PairedComputer | undefined,
  device?: RunDevice
): RunLocation | undefined {
  const host = remoteAlias(cwd);
  const name = computer !== undefined && computer.name.length > 0 ? computer.name : undefined;
  const machineIcon = name !== undefined ? computerGlyph(computer?.model) : 'laptop';
  const canTakeOver = remoteRun && host !== undefined && device?.state !== 'disconnected' &&
    agents.some((a: AgentInfo): boolean => a.id === agent && canRunHere(a));
  if (device !== undefined) {
    return new RunLocation(RunLocationKind.Shared, host ?? '', device.name.trim() || t('host.sessionCopyAnother'),
      'laptop', name, machineIcon, canTakeOver, device.state);
  }
  if (host !== undefined) {
    if (remoteRun) {
      return new RunLocation(RunLocationKind.SshRemote, host, host, 'server', name, machineIcon, canTakeOver);
    }
    return new RunLocation(RunLocationKind.SshLocal, host, name, machineIcon, undefined, machineIcon, false);
  }
  if (name === undefined) {
    return undefined;
  }
  return new RunLocation(RunLocationKind.Direct, '', name, machineIcon, undefined, machineIcon, false);
}
